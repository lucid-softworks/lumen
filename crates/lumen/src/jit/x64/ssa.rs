//! Straight-line numeric SSA for whole functions and guarded inline bodies.
//! No instruction may call JS. Every speculative check precedes the commit,
//! so deoptimization just falls through to the original bytecode templates.
//! Object identities stay virtual only when every use is a known own read.
use super::{Asm, Op, Source};

type Id = usize;

#[derive(Clone, Copy, PartialEq)]
enum Node {
    Local(u16),
    Argument(i32),
    Constant(u64),
    Field(Option<Id>, u32, usize),
    Binary(u8, Id, Id),
}

#[derive(Clone, Copy)]
enum Value {
    Number(Id),
    Object(usize),
}

#[derive(Default)]
struct Graph {
    nodes: Vec<Node>,
    locals: Vec<(u16, Value)>,
    objects: Vec<Vec<(String, Id)>>,
    receivers: Vec<Id>,
    numbers: Vec<Id>,
}

impl Graph {
    // Exact value numbering only. Do not reassociate floating point operations.
    fn intern(&mut self, node: Node) -> Id {
        if let Some(id) = self.nodes.iter().position(|n| *n == node) {
            return id;
        }
        self.nodes.push(node);
        self.nodes.len() - 1
    }

    fn get(&self, slot: u16) -> Option<Value> {
        self.locals
            .iter()
            .rev()
            .find(|(s, _)| *s == slot)
            .map(|x| x.1)
    }

    fn field(&mut self, source: &Source<'_>, pc: usize, slot: Option<Id>, name: u32) -> Option<Id> {
        if let Some(s) = slot {
            if self.numbers.contains(&s) {
                return None;
            }
            self.receivers.push(s);
        }
        if let Some(id) = self
            .nodes
            .iter()
            .position(|node| matches!(node, Node::Field(s,k,_) if *s==slot && *k==name))
        {
            return Some(id);
        }
        Some(self.intern(Node::Field(slot, name, source.site(pc).cache)))
    }

    fn parse(&mut self, source: &Source<'_>, start: usize, inline: bool) -> Option<(Id, usize)> {
        let mut stack = Vec::new();
        let mut declared = Vec::new();
        for (pc, &op) in source.jit_ops().iter().enumerate().skip(start).take(64) {
            let id = match op {
                Op::Tdz(s) => {
                    if self.get(s).is_some() {
                        return None;
                    }
                    declared.push(s);
                    continue;
                }
                Op::LoadLocal(s) => {
                    let Value::Number(id) = self.get(s)? else {
                        return None;
                    };
                    if matches!(self.nodes[id], Node::Local(_) | Node::Argument(_)) {
                        if self.receivers.contains(&id) {
                            return None;
                        }
                        self.numbers.push(id);
                    }
                    id
                }
                Op::StoreLocal(s) => {
                    // Inline temporaries must be private to this splice.
                    if inline && !declared.contains(&s) && self.get(s).is_none() {
                        return None;
                    }
                    self.locals.push((s, stack.pop()?));
                    continue;
                }
                Op::Const(k) => self.intern(Node::Constant(source.jit_const_num(k)?)),
                Op::MakeObject(first, count, template) if template != u32::MAX && count <= 12 => {
                    let Source::Live(chunk) = source else {
                        return None;
                    };
                    let base = stack.len().checked_sub(count as usize)?;
                    let mut fields = Vec::new();
                    for (i, v) in stack.drain(base..).enumerate() {
                        let Value::Number(id) = v else { return None };
                        fields.push((chunk.jit_name(first + i as u32).to_owned(), id));
                    }
                    stack.push(Value::Object(self.objects.len()));
                    self.objects.push(fields);
                    continue;
                }
                Op::GetPropThis(key, _) if !inline => self.field(source, pc, None, key)?,
                Op::GetPropLocal(s, key, _) => match self.get(s)? {
                    Value::Object(obj) => {
                        let Source::Live(chunk) = source else {
                            return None;
                        };
                        self.objects[obj]
                            .iter()
                            .find(|(k, _)| k == chunk.jit_name(key))?
                            .1
                    }
                    Value::Number(id)
                        if matches!(self.nodes[id], Node::Local(_) | Node::Argument(_)) =>
                    {
                        self.field(source, pc, Some(id), key)?
                    }
                    _ => return None,
                },
                Op::Add | Op::Sub | Op::Mul | Op::Div => {
                    let Value::Number(r) = stack.pop()? else {
                        return None;
                    };
                    let Value::Number(l) = stack.pop()? else {
                        return None;
                    };
                    let op = match op {
                        Op::Add => 0x58,
                        Op::Sub => 0x5c,
                        Op::Mul => 0x59,
                        _ => 0x5e,
                    };
                    self.intern(Node::Binary(op, l, r))
                }
                Op::Return | Op::Jump(_) if stack.len() == 1 => {
                    let Value::Number(result) = stack[0] else {
                        return None;
                    };
                    return match op {
                        Op::Return if !inline => Some((result, pc)),
                        Op::Jump(t)
                            if inline
                                && t as usize > pc
                                && (t as usize) < source.jit_ops().len() =>
                        {
                            Some((result, t as usize))
                        }
                        _ => None,
                    };
                }
                _ => return None,
            };
            stack.push(Value::Number(id));
        }
        None
    }

    // Walk backwards to prune dead expressions and compute last uses. Reuse
    // a dying left operand for SSE's two-address arithmetic instructions.
    fn allocate(&self, result: Id) -> Option<Vec<Option<u8>>> {
        let mut last = vec![None; self.nodes.len()];
        last[result] = Some(self.nodes.len());
        for (i, &node) in self.nodes.iter().enumerate().rev() {
            if last[i].is_some() {
                if let Node::Binary(_, l, r) = node {
                    last[l].get_or_insert(i);
                    last[r].get_or_insert(i);
                }
            }
        }
        let mut regs = vec![None; last.len()];
        let mut end = [0; 6];
        for (i, &node) in self.nodes.iter().enumerate() {
            let Some(until) = last[i] else { continue };
            let reuse = match node {
                Node::Binary(_, l, _) if last[l] == Some(i) => regs[l],
                _ => None,
            };
            let reg = reuse.or_else(|| end.iter().position(|&e| e <= i).map(|n| n as u8))?;
            end[reg as usize] = until + 1;
            regs[i] = Some(reg);
        }
        Some(regs)
    }

    fn emit(
        &self,
        a: &mut Asm,
        pcs: &[usize],
        result: Id,
        exit: usize,
        call: Option<(u16, bool, i32)>,
        layout: &crate::value::JitLayout,
    ) {
        let Some(regs) = self.allocate(result) else {
            return;
        };
        // A dead property read could still invoke a getter on a miss.
        // Require a live guard for every such read, or decline the region.
        if self
            .nodes
            .iter()
            .enumerate()
            .any(|(i, n)| matches!(n, Node::Field(..)) && regs[i].is_none())
        {
            return;
        }
        let Some(offsets) = super::prop_probe_offsets(layout) else {
            return;
        };
        let slow = a.label();
        // Even dead arithmetic must guard inputs. Coercion may run arbitrary JS.
        for (id, &node) in self.nodes.iter().enumerate() {
            match node {
                Node::Local(s) => {
                    a.load_byte_r15(i32::from(s) * 16);
                    a.bytes(&[0x83, 0xf8, if self.receivers.contains(&id) { 8 } else { 4 }]);
                }
                Node::Argument(off) => {
                    a.cmp_byte_r13(off, if self.receivers.contains(&id) { 8 } else { 4 })
                }
                _ => continue,
            }
            a.jcc(0x85, slow);
        }
        for (i, &node) in self.nodes.iter().enumerate() {
            let Some(dst) = regs[i] else { continue };
            match node {
                Node::Local(s) => {
                    a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x87 | dst << 3]);
                    a.bytes(&(i32::from(s) * 16 + 8).to_le_bytes());
                }
                Node::Argument(off) => {
                    a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x85 | dst << 3]);
                    a.bytes(&(off + 8).to_le_bytes());
                }
                Node::Field(slot, _, cache) => {
                    let stack = match slot.map(|id| self.nodes[id]) {
                        Some(Node::Argument(off)) => Some(off),
                        Some(Node::Local(s)) => {
                            a.bytes(&[0x4d, 0x8b, 0x9f]);
                            a.bytes(&(16 * i32::from(s) + 8).to_le_bytes());
                            None
                        }
                        None => {
                            a.bytes(&[0x49, 0x8b, 0x44, 0x24, 0x30, 0x80, 0x38, 8]);
                            a.jcc(0x85, slow);
                            a.bytes(&[0x4c, 0x8b, 0x58, 8]);
                            None
                        }
                        _ => unreachable!(),
                    };
                    super::numeric_call::field(a, layout, offsets, cache, stack, dst, slow);
                }
                Node::Constant(bits) => super::numeric_loop::constant(a, dst, bits),
                Node::Binary(op, l, r) => {
                    let lhs = regs[l].unwrap();
                    if dst != lhs {
                        a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | dst << 3 | lhs]);
                    }
                    a.bytes(&[0xf2, 0x0f, op, 0xc0 | dst << 3 | regs[r].unwrap()]);
                }
            }
        }
        // Only now are all data-property and numeric guards complete. Never
        // adjust a count until every owner can be released without destruction.
        let mut out = 0;
        if let Some((argc, receiver, strong)) = call {
            let callee = -(i32::from(argc) + 1) * 16;
            out = callee - i32::from(receiver) * 16;
            let mut owners = vec![callee];
            for (id, node) in self.nodes.iter().enumerate() {
                if let Node::Argument(off) = *node {
                    if self.receivers.contains(&id) {
                        owners.push(off);
                    }
                }
            }
            if receiver && !owners.contains(&out) {
                a.cmp_byte_r13(out, 4);
                a.jcc(0x87, slow);
            }
            for (i, &offset) in owners.iter().enumerate() {
                a.load_pair_r13(offset);
                a.bytes(&[0x48, 0x83, 0xba]);
                a.bytes(&strong.to_le_bytes());
                a.bytes(&[1]);
                a.jcc(0x86, slow);
                for &prior in &owners[..i] {
                    a.bytes(&[0x49, 0x39, 0x95]);
                    a.bytes(&(prior + 8).to_le_bytes());
                    a.jcc(0x84, slow); // aliases use ordinary binding and cleanup
                }
            }
            for offset in owners {
                a.load_pair_r13(offset);
                a.bytes(&[0x48, 0xff, 0x8a]);
                a.bytes(&strong.to_le_bytes());
            }
        }
        a.bytes(&[0x49, 0xc7, 0x85]);
        a.bytes(&out.to_le_bytes());
        a.bytes(&4u32.to_le_bytes());
        a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x85 | regs[result].unwrap() << 3]);
        a.bytes(&(out + 8).to_le_bytes());
        a.bytes(&[0x49, 0x81, 0xc5]);
        a.bytes(&(out + 16).to_le_bytes());
        a.jmp(pcs[exit]);
        a.bind(slow);
    }
}

pub(super) fn function(
    a: &mut Asm,
    source: &Source<'_>,
    pcs: &[usize],
    layout: &crate::value::JitLayout,
) {
    let Source::Live(chunk) = source else { return };
    let (argc, _) = chunk.jit_frame();
    if argc > 8
        || pcs.len() > 64
        || !chunk.jit_no_activation()
        || !chunk.jit_var_force_resets().is_empty()
    {
        return;
    }
    let mut g = Graph::default();
    for s in 0..argc as u16 {
        let id = g.intern(Node::Local(s));
        g.locals.push((s, Value::Number(id)));
    }
    if let Some((result, exit)) = g.parse(source, 0, false) {
        if !g.objects.is_empty()
            || g.nodes
                .iter()
                .filter(|n| matches!(n, Node::Binary(..)))
                .count()
                >= 2
        {
            g.emit(a, pcs, result, exit, None, layout);
        }
    }
}

pub(super) fn inline(
    a: &mut Asm,
    source: &Source<'_>,
    pcs: &[usize],
    pc: usize,
    argc: u16,
    strong: i32,
    layout: &crate::value::JitLayout,
) {
    let ops = source.jit_ops();
    let mut g = Graph::default();
    let mut at = pc + 1;
    for i in 0..argc {
        let Some(&Op::StoreLocal(s)) = ops.get(at) else {
            return;
        };
        let id = g.intern(Node::Argument(-16 * (i32::from(i) + 1)));
        g.locals.push((s, Value::Number(id)));
        at += 1;
    }
    if !matches!(ops.get(at), Some(Op::Pop)) {
        return;
    }
    at += 1;
    let receiver = match ops.get(at) {
        Some(Op::Pop) => true,
        Some(&Op::StoreLocal(s)) => {
            let id = g.intern(Node::Argument(-16 * (i32::from(argc) + 2)));
            g.locals.push((s, Value::Number(id)));
            true
        }
        _ => false,
    };
    at += usize::from(receiver);
    if let Some((result, exit)) = g.parse(source, at, true) {
        // Only jump to the join after the ordinary call, never into a branch
        // inside the splice. The identity and environment checks ran first.
        let Op::InlineGuard(_, miss) = ops[pc] else {
            return;
        };
        if exit > miss as usize
            && matches!(
                (receiver, ops[exit - 1]),
                (false, Op::Call(..)) | (true, Op::CallWithThis(..))
            )
        {
            g.emit(a, pcs, result, exit, Some((argc, receiver, strong)), layout);
        }
    }
}
