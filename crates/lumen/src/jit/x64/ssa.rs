//! Straight-line numeric SSA for whole functions and guarded inline bodies.
//! No instruction may call JS. Every speculative check precedes the commit,
//! so deoptimization just falls through to the original bytecode templates.
//! Object identities stay virtual only when every use is a known own read.
use super::{Asm, Op, Source};

#[cfg(not(windows))]
#[path = "ssa/stencil.rs"]
pub(super) mod stencil;
#[cfg(not(windows))]
#[path = "ssa/updates.rs"]
mod updates;

type Id = usize;

// Only operand-free binary operations belong here. Use a compact index
// so value numbering can compare nodes without comparing arbitrary Ops.
const BITWISE: [Op; 6] = [
    Op::BitAnd,
    Op::BitOr,
    Op::BitXor,
    Op::Shl,
    Op::Shr,
    Op::UShr,
];

#[derive(Clone, Copy, PartialEq)]
enum Node {
    #[cfg(not(windows))]
    Element(i32),
    Local(u16),
    Argument(i32),
    Constant(u64),
    Field(Option<Id>, u32, usize),
    Binary(u8, Id, Id),
    Bitwise(usize, Id, Id),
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
                Op::BitAnd | Op::BitOr | Op::BitXor | Op::Shl | Op::Shr | Op::UShr => {
                    let Value::Number(r) = stack.pop()? else {
                        return None;
                    };
                    let Value::Number(l) = stack.pop()? else {
                        return None;
                    };
                    let index = BITWISE
                        .iter()
                        .position(|b| std::mem::discriminant(b) == std::mem::discriminant(&op))?;
                    self.intern(Node::Bitwise(index, l, r))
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
        self.allocate_many::<6>(&[result])
    }

    fn allocate_many<const N: usize>(&self, results: &[Id]) -> Option<Vec<Option<u8>>> {
        let mut last = vec![None; self.nodes.len()];
        for &result in results {
            last[result] = Some(self.nodes.len());
        }
        for (i, &node) in self.nodes.iter().enumerate().rev() {
            if last[i].is_some() {
                if let Node::Binary(_, l, r) | Node::Bitwise(_, l, r) = node {
                    last[l].get_or_insert(i);
                    last[r].get_or_insert(i);
                }
            }
        }
        let mut regs = vec![None; last.len()];
        let mut end = [0; N];
        for (i, &node) in self.nodes.iter().enumerate() {
            let Some(until) = last[i] else { continue };
            let reuse = match node {
                Node::Binary(_, l, _) | Node::Bitwise(_, l, _) if last[l] == Some(i) => regs[l],
                _ => None,
            };
            let reg = reuse.or_else(|| end.iter().position(|&e| e <= i).map(|n| n as u8))?;
            end[reg as usize] = until + 1;
            regs[i] = Some(reg);
        }
        Some(regs)
    }

    fn emit_values(
        &self,
        a: &mut Asm,
        regs: &[Option<u8>],
        layout: &crate::value::JitLayout,
        offsets: [i32; 11],
        slow: usize,
    ) {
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
                #[cfg(not(windows))]
                Node::Element(_) => unreachable!(),
                Node::Constant(bits) => super::numeric_loop::constant(a, dst, bits),
                Node::Bitwise(index, l, r) => {
                    a.checked_bitop(
                        &BITWISE[index],
                        regs[l].unwrap(),
                        regs[r].unwrap(),
                        dst,
                        slow,
                    );
                }
                Node::Binary(op, l, r) => {
                    let lhs = regs[l].unwrap();
                    if dst != lhs {
                        a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | dst << 3 | lhs]);
                    }
                    a.bytes(&[0xf2, 0x0f, op, 0xc0 | dst << 3 | regs[r].unwrap()]);
                }
            }
        }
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
        self.emit_values(a, &regs, layout, offsets, slow);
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
    if argc > 8 || pcs.len() > 64 || !chunk.jit_no_activation() {
        return;
    }
    let mut g = Graph::default();
    #[cfg(not(windows))]
    if updates::emit(a, source, pcs, argc as u16, layout).is_some() {
        return;
    }
    for s in 0..argc as u16 {
        let id = g.intern(Node::Local(s));
        g.locals.push((s, Value::Number(id)));
    }
    if let Some((result, exit)) = g.parse(source, 0, false) {
        if !g.objects.is_empty()
            || g.nodes
                .iter()
                .filter(|n| matches!(n, Node::Binary(..) | Node::Bitwise(..)))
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

/// Pure numeric inline body whose arguments already occupy consecutive XMM
/// registers or local slots. The loop checks the callee before entry.
pub(super) struct LoopExpr {
    graph: Graph,
    regs: Vec<Option<u8>>,
    result: Id,
    pub argc: u8,
    pub width: u8,
    pub exit: usize,
}

impl LoopExpr {
    pub fn parse(source: &Source<'_>, pc: usize, method: Option<(u16, u16)>) -> Option<Self> {
        let ops = source.jit_ops();
        let Op::InlineGuard(_, miss) = ops[pc] else {
            return None;
        };
        let guard = source.site(pc).guard?;
        if (guard.check_this && method.is_none())
            || !(1..=6).contains(&guard.argc)
            || (method.is_some() && guard.argc != 1)
        {
            return None;
        }
        let argc = guard.argc as usize;
        let mut graph = Graph::default();
        // Stores pop the arguments in reverse. Intern in source order so
        // register allocation agrees with the loop expression stack.
        for i in 0..argc {
            let Op::StoreLocal(s) = *ops.get(pc + argc - i)? else {
                return None;
            };
            let id =
                graph.intern(method.map_or(Node::Argument(i as i32), |(_, arg)| Node::Local(arg)));
            graph.locals.push((s, Value::Number(id)));
        }
        let at = pc + argc + 1;
        match (method, ops.get(at..at + 2)?) {
            (None, [Op::Pop, Op::Pop]) => {}
            (Some((receiver, _)), [Op::Pop, Op::StoreLocal(s)]) => {
                let id = graph.intern(Node::Local(receiver));
                graph.locals.push((*s, Value::Number(id)));
            }
            _ => return None,
        }
        let (result, exit) = graph.parse(source, at + 2, true)?;
        // Loop expressions cannot yet resume a failed conversion inside
        // an inlined call. Leave them to the guarded straight-line path.
        if graph.nodes.iter().any(|n| matches!(n, Node::Bitwise(..))) {
            return None;
        }
        if exit != miss as usize + 1
            || !matches!(ops[exit-1], Op::CallWithThis(n, _) if n == guard.argc)
            || (method.is_none() && !graph.receivers.is_empty())
        {
            return None;
        }
        let regs = graph.allocate(result)?;
        if method.is_none() && (0..argc).any(|i| regs[i] != Some(i as u8)) {
            return None;
        }
        // A method may use its receiver only for own data reads. Never
        // discard an unguarded read, even if its value is dead.
        if method.is_some()
            && (graph.numbers.iter().any(|&id| id != 0)
                || graph
                    .nodes
                    .iter()
                    .enumerate()
                    .any(|(i, n)| matches!(n, Node::Field(..)) && regs[i].is_none()))
        {
            return None;
        }
        let width = regs.iter().flatten().max()? + 1;
        Some(Self {
            graph,
            regs,
            result,
            argc: argc as u8,
            width,
            exit,
        })
    }

    pub fn invariant(&self) -> bool {
        self.graph.numbers.is_empty()
    }

    pub fn fields(&self) -> usize {
        self.graph
            .nodes
            .iter()
            .filter(|n| matches!(n, Node::Field(..)))
            .count()
    }

    /// If all inputs are invariant, guard and compute the entire result once.
    /// Otherwise hoist only the receiver fields above the expression stack.
    pub fn prepare_method(
        &self,
        a: &mut Asm,
        layout: &crate::value::JitLayout,
        offsets: [i32; 11],
        miss: usize,
        home: u8,
    ) {
        if self.invariant() {
            self.graph.emit_values(a, &self.regs, layout, offsets, miss);
            a.bytes(&[
                0x66,
                0x0f,
                0x28,
                0xc0 | home << 3 | self.regs[self.result].unwrap(),
            ]);
        } else {
            let mut dst = home;
            for node in &self.graph.nodes {
                if let Node::Field(Some(id), _, cache) = *node {
                    let Node::Local(slot) = self.graph.nodes[id] else {
                        unreachable!()
                    };
                    a.load_byte_r15(16 * i32::from(slot));
                    a.bytes(&[0x83, 0xf8, 8]);
                    a.jcc(0x85, miss);
                    a.bytes(&[0x4d, 0x8b, 0x9f]);
                    a.bytes(&(16 * i32::from(slot) + 8).to_le_bytes());
                    super::numeric_call::field(a, layout, offsets, cache, None, dst, miss);
                    dst -= 1;
                }
            }
        }
    }

    pub fn emit(&self, a: &mut Asm, base: u8, method: Option<(u8, u8)>) {
        if let Some((home, _)) = method {
            if self.invariant() {
                a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | base << 3 | home]);
                return;
            }
        }
        let mut field = 0;
        let reg = |id: Id| base + self.regs[id].unwrap();
        for (id, &node) in self.graph.nodes.iter().enumerate() {
            if self.regs[id].is_none() {
                continue;
            }
            let dst = reg(id);
            match node {
                Node::Argument(_) => {}
                Node::Local(_) => a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | dst << 3 | method.unwrap().1]),
                Node::Field(..) => {
                    a.bytes(&[
                        0x66,
                        0x0f,
                        0x28,
                        0xc0 | dst << 3 | (method.unwrap().0 - field),
                    ]);
                    field += 1;
                }
                #[cfg(not(windows))]
                Node::Element(_) => unreachable!(),
                Node::Constant(bits) => super::numeric_loop::constant(a, dst, bits),
                Node::Bitwise(..) => unreachable!(),
                Node::Binary(op, l, r) => {
                    if dst != reg(l) {
                        a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | dst << 3 | reg(l)]);
                    }
                    a.bytes(&[0xf2, 0x0f, op, 0xc0 | dst << 3 | reg(r)]);
                }
            }
        }
        if reg(self.result) != base {
            a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | base << 3 | reg(self.result)]);
        }
    }
}
