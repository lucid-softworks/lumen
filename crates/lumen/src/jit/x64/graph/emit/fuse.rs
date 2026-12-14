//! Fuse contiguous bytecodes within a basic block. The operand stack is
//! materialized only when the result is live across a boundary.
use super::*;
use Op::*;
// r10d/r11d hold the backing array and current index on a single-entry
// counted loop. Generic graph operations use neither register. Calls and
// nested indexed loops cancel the shortcut before the latch is emitted.
pub(super) struct Induction {
    latch: usize,
    label: usize,
    index: u16,
}
impl Emitter<'_> {
    pub(super) fn fuse(
        &mut self,
        c: &Chunk,
        ops: &[Op],
        sp: i32,
        propagate: usize,
        pc: usize,
        pcs: &[usize],
    ) -> Option<Option<usize>> {
        // StoreLocal and the indexed helpers leave their result in eax.
        // Only forward along fallthrough inside the same basic block.
        let forwarded = self.forwarded.take().filter(|&(at, _)| at == pc);
        let load_first = |e: &mut Self, slot| {
            if forwarded != Some((pc, slot)) {
                e.load(local(slot));
            }
        };
        if self.induction.as_ref().is_some_and(|l| l.latch == pc) {
            let l = self.induction.take()?;
            // The previous index was below a private array length, itself
            // bounded by the arena. Preserve the final index on loop exit.
            self.a.bytes(&[0x41, 0xff, 0xc3, 0x44, 0x89, 0xd9]);
            self.a.mem(&[0x89], 0x8f, local(l.index));
            self.a.bytes(&[0x41, 0xff, 0xcd]);
            self.fail(0x84);
            self.a.bytes(&[0x44, 0x89, 0xd0]);
            self.a.jmp(l.label);
            return Some(Some(2));
        }
        if let Some(n) = self.compare_fields(c, ops, pc, pcs, sp) {
            return Some(Some(n));
        }
        if let Some(n) = self.guarded_pop(c, ops, pc, pcs) {
            return Some(Some(n));
        }
        if let Some(n) = self.indexed_read(c, ops, pc, pcs) {
            return Some(Some(n));
        }
        if let [LoadLocal(x), LoadLocal(y), op @ (EqEq | NotEq), JumpIfFalsePeek(t), Pop, ..] = ops
        {
            if let Some(JumpIfFalse(to)) = c.jit_ops().get(*t as usize) {
                if *t as usize > pc + 4 && *to as usize > pc + 4 {
                    load_first(self, *x);
                    self.load_c(local(*y));
                    self.cmp(NULL);
                    self.fail(0x8c);
                    self.a.bytes(&[0x81, 0xf9]);
                    self.imm(NULL);
                    self.fail(0x8c);
                    self.a.bytes(&[0x39, 0xc8]);
                    self.a.jcc(
                        if matches!(op, EqEq) { 0x85 } else { 0x84 },
                        pcs[*to as usize],
                    );
                    return Some(Some(5));
                }
            }
        }
        let mut count = 1;
        if let [LoadName(n, _), New(0, _), ..] = ops {
            if self.empty_constructor(c.jit_name(*n)).is_some() {
                count = 2
            }
        }
        if let [LoadName(n, _), GetProp(p, _), ..] = ops {
            if let Some(addr) = self.m.global_field(c.jit_name(*n), c.jit_name(*p)) {
                self.global(0x8b, addr);
                self.cmp(MISS);
                self.fail(0x84);
                count = 2;
            }
        }
        if count == 1 {
            match ops[0] {
                LoadLocal(s) => load_first(self, s),
                LoadThis => self.load(0),
                GetPropThis(n, _) => {
                    self.load(0);
                    let key = c.jit_name(n);
                    if self.record_receiver && self.m.field(key) && key != "length" {
                        self.heap(0x8b, 7, self.m.offset(key)?);
                        self.cmp(MISS);
                        self.fail(0x84)
                    } else {
                        self.get(key)?
                    }
                }
                GetPropLocal(s, n, _) => {
                    load_first(self, s);
                    self.get(c.jit_name(n))?
                }
                LoadName(n, _) => {
                    let key = c.jit_name(n);
                    let off = self.m.globals[key];
                    if self.m.output.as_deref() == Some(key) {
                        self.global(0x8b, 0);
                        self.cmp(MISS);
                        self.fail(0x84)
                    } else if off == MISS {
                        return Some(None);
                    } else {
                        self.global(0x8b, off)
                    }
                }
                Const(k) => {
                    let Some(v) = word(c.graph_const(k)) else {
                        return Some(None);
                    };
                    self.a.bytes(&[0xb8]);
                    self.imm(v)
                }
                _ => return Some(None),
            }
        }
        while let Some(GetProp(n, _)) = ops.get(count) {
            self.get(c.jit_name(*n))?;
            count += 1;
        }
        if let Some(&method @ GetMethod(n, _)) = ops.get(count) {
            let key = c.jit_name(n);
            let arg = match ops.get(count + 1..) {
                Some([CallWithThis(0, _), ..]) => Some(None),
                Some([LoadLocal(s), CallWithThis(1, _), ..]) => Some(Some(local(*s))),
                Some([LoadThis, CallWithThis(1, _), ..]) => Some(Some(0)),
                _ => None,
            };
            if let Some(arg) = arg.filter(|_| !self.m.field(key) && key != "length") {
                let targets = self.candidates(c, Some(method));
                if !targets.is_empty()
                    && targets
                        .iter()
                        .all(|j| matches!(self.m.bodies[*j], Some(Body::Js(_))))
                {
                    self.cmp(REF);
                    self.fail(0x8c);
                    let done = self.a.label();
                    let owners: Vec<_> = (1..self.m.objects.len())
                        .filter(|&n| targets.iter().any(|&t| self.m.resolve(n, key) == id(t)))
                        .collect();
                    let by_class = owners.len() == targets.len();
                    self.a.bytes(&[0x41, 0x8b, 0x14, 7]); // edx=class
                    if !by_class {
                        self.a.bytes(&[0x41, 0x8b, 0x94, 0x17]);
                        self.imm(self.m.offset(key)?);
                    }
                    let last = targets.len() - 1;
                    for (pos, j) in targets.into_iter().enumerate() {
                        let next = self.a.label();
                        let expected = if by_class {
                            id(*owners.iter().find(|&&n| self.m.resolve(n, key) == id(j))?)
                        } else {
                            id(j)
                        };
                        self.a.bytes(&[0x81, 0xfa]);
                        self.imm(expected);
                        self.a.jcc(0x85, if pos == last { self.miss } else { next });
                        let Some(Body::Js(f)) = &self.m.bodies[j] else {
                            unreachable!()
                        };
                        let after = count + 2 + usize::from(arg.is_some());
                        // A shared condition may itself be a block entry.
                        // Branch directly on this edge only, leaving the
                        // original condition available to other predecessors.
                        let record = self
                            .m
                            .resolve(((self.m.array - REF) / STRIDE) as usize, key)
                            != id(j);
                        if let Some(JumpIfFalse(t)) = c.jit_ops().get(pc + after) {
                            if *t as usize > pc + after
                                && pc + after + 1 < pcs.len()
                                && self.predicate(f, pcs[*t as usize], record)?
                            {
                                self.a.jmp(pcs[pc + after + 1]);
                                self.a.bind(next);
                                continue;
                            }
                        }
                        if !self.leaf(f, arg, record)? {
                            self.store(sp);
                            if let Some(offset) = arg {
                                self.load(offset);
                                self.store(sp + 4)
                            }
                            self.user_call(j, sp, usize::from(arg.is_some()), propagate)?;
                        }
                        if pos != last {
                            self.a.jmp(done);
                        }
                        self.a.bind(next)
                    }
                    self.a.bind(done);
                    count += 2 + usize::from(arg.is_some());
                    while let Some(GetProp(n, _)) = ops.get(count) {
                        self.get(c.jit_name(*n))?;
                        count += 1;
                    }
                }
            }
        }
        let branch = match &ops[count..] {
            [op @ (Lt | Le | Gt | Ge | EqEq | NotEq), JumpIfFalse(t), ..] => Some((op, t, 2)),
            [op @ (Lt | Le | Gt | Ge | EqEq | NotEq), JumpIfFalsePeek(t), Pop, ..]
                if *t as usize > pc + count + 2 =>
            {
                match c.jit_ops().get(*t as usize) {
                    Some(JumpIfFalse(x)) => Some((op, x, 3)),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some((op, t, len)) = branch {
            if (*t as usize) > pc + count + 1 {
                self.load_c(sp - 4);
                if matches!(op, EqEq | NotEq) {
                    let common = self.a.label();
                    let nonnum = self.a.label();
                    self.cmp(INT);
                    self.a.jcc(0x8d, nonnum);
                    self.a.bytes(&[0x81, 0xf9]);
                    self.imm(INT);
                    self.fail(0x8d);
                    self.a.jmp(common);
                    self.a.bind(nonnum);
                    // Object identity and null comparisons. Undefined must
                    // use the normal path when compared loosely with null.
                    for r in [0, 1] {
                        self.a.bytes(&[0x81, 0xf8 | r]);
                        self.imm(NULL);
                        self.fail(0x8c);
                    }
                    self.a.bind(common);
                } else {
                    self.cmp(INT);
                    self.fail(0x8d);
                    self.a.bytes(&[0x81, 0xf9]);
                    self.imm(INT);
                    self.fail(0x8d);
                }
                self.a.bytes(&[0x39, 0xc1]);
                self.a.jcc(
                    match op {
                        Lt => 0x8d,
                        Le => 0x8f,
                        Gt => 0x8e,
                        Ge => 0x8c,
                        EqEq => 0x85,
                        _ => 0x84,
                    },
                    pcs[*t as usize],
                );
                return Some(Some(count + len));
            }
        }
        match ops.get(count) {
            Some(JumpIfFalse(t)) if *t as usize > pc + count => {
                self.a.bytes(&[0x85, 0xc0]);
                self.a.jcc(0x84, pcs[*t as usize]);
                self.a.bytes(&[0x2d]);
                self.imm(FALSE);
                self.a.bytes(&[0x83, 0xf8, 3]);
                self.a.jcc(0x86, pcs[*t as usize]);
                count += 1
            }
            Some(StoreLocal(s)) => {
                self.store(local(*s));
                count += 1;
                if count < ops.len() {
                    self.forwarded = Some((pc + count, *s));
                }
            }
            Some(Pop) => count += 1,
            Some(Return) => {
                self.a.bytes(&[0xf8, 0xc3]);
                count += 1
            }
            Some(SetPropThisDrop(n, _) | SetPropLocalDrop(_, n, _)) => {
                self.a.bytes(&[0x89, 0xc1]);
                self.load(if let SetPropLocalDrop(s, ..) = ops[count] {
                    local(s)
                } else {
                    0
                });
                self.invalidate(Some(self.m.offset(c.jit_name(*n))?));
                if !self.record_receiver || !matches!(ops[count], SetPropThisDrop(..)) {
                    self.writable();
                }
                self.heap(0x89, 7, self.m.offset(c.jit_name(*n))?);
                count += 1
            }
            _ => self.store(sp),
        }
        Some(Some(count))
    }

    // An object wrapping an empty array can be allocated with two
    // bumps and a direct initial store. Both constructor references
    // are protected by the global identity guards.
    fn empty_constructor(&mut self, name: &str) -> Option<()> {
        let binding = |name: &str| {
            let off = *self.m.globals.get(name)?;
            if off == MISS {
                return None;
            }
            let id = self.m.arena[off as usize / 4];
            Some((id, *self.m.constructors.get(&id)?))
        };
        let (id, class) = binding(name)?;
        if class == self.m.array {
            self.allocate(class, true);
            return Some(());
        }
        let Some(Body::Js(c)) = &self.m.bodies[((id - REF) / STRIDE) as usize] else {
            return None;
        };
        let [LoadName(n, _), New(0, _), SetPropThisDrop(k, _), ReturnUndef] = c.jit_ops() else {
            return None;
        };
        let (_, array) = binding(c.jit_name(*n))?;
        if array != self.m.array {
            return None;
        }
        let field = self.m.offset(c.jit_name(*k))?;
        self.allocate(array, true);
        self.a.bytes(&[0x89, 0xc1]);
        self.allocate(class, false);
        self.heap(0x89, 7, field);
        Some(())
    }

    // Dispatch just checked the reference and the resolved method.
    // When Array.prototype cannot select this target, both fresh and
    // linked receivers have ordinary field offsets.
    fn receiver_get(&mut self, key: &str, record: bool) -> Option<()> {
        if record && self.m.field(key) && key != "length" {
            self.heap(0x8b, 7, self.m.offset(key)?);
            self.cmp(MISS);
            self.fail(0x84);
            Some(())
        } else {
            self.get(key)
        }
    }

    // Lower a numeric predicate used as a branch directly to flags.
    fn predicate(&mut self, c: &Chunk, otherwise: usize, record: bool) -> Option<bool> {
        let [GetPropThis(n, _), LoadName(g, _), GetProp(p, _), op @ (EqEq | NotEq), Return, ReturnUndef] =
            c.jit_ops()
        else {
            return Some(false);
        };
        let Some(off) = self.m.global_field(c.jit_name(*g), c.jit_name(*p)) else {
            return Some(false);
        };
        self.receiver_get(c.jit_name(*n), record)?;
        self.cmp(INT);
        self.fail(0x8d);
        self.a.bytes(&[0x41, 0x8b, 0x8f]);
        self.imm(REF + off);
        self.a.bytes(&[0x81, 0xf9]);
        self.imm(INT);
        self.fail(0x8d);
        self.a.bytes(&[0x39, 0xc8]);
        self.a
            .jcc(if matches!(op, EqEq) { 0x85 } else { 0x84 }, otherwise);
        Some(true)
    }
    fn array_method(&self, key: &str, push: bool) -> bool {
        let val = self
            .m
            .resolve(((self.m.array - REF) / STRIDE) as usize, key);
        if !(REF..FRESH).contains(&val) || key == "length" || self.m.field(key) {
            return false;
        }
        matches!(
            (&self.m.bodies[((val - REF) / STRIDE) as usize], push),
            (Some(Body::Push), true) | (Some(Body::Pop), false)
        )
    }

    fn leaf(&mut self, c: &Chunk, arg: Option<i32>, record: bool) -> Option<bool> {
        match c.jit_ops() {
            [ReturnUndef] => {
                self.a.bytes(&[0xb8]);
                self.imm(UNDEF)
            }
            [Const(k), Return, ReturnUndef] => {
                let Some(v) = word(c.graph_const(*k)) else {
                    return Some(false);
                };
                self.a.bytes(&[0xb8]);
                self.imm(v)
            }
            [GetPropThis(n, _), Return, ReturnUndef] => {
                self.receiver_get(c.jit_name(*n), record)?
            }
            [GetPropThis(n, _), GetProp(m, _), Return, ReturnUndef] => {
                self.receiver_get(c.jit_name(*n), record)?;
                self.get(c.jit_name(*m))?
            }
            [GetPropThis(n, _), LoadLocal(0), GetElem, Return, ReturnUndef]
                if arg.is_some() && c.jit_frame().0 == 1 =>
            {
                self.receiver_get(c.jit_name(*n), record)?;
                self.array_check();
                self.load_c(arg?);
                self.a.bytes(&[0x41, 0x3b, 0x4c, 7, 4]);
                self.fail(0x83);
                self.heap(0x8b, 7, 12);
                self.a.bytes(&[0x8d, 4, 0x88]);
                self.heap(0x8b, 7, 0);
            }
            [GetPropThis(n, _), GetMethod(k, _), LoadLocal(0), CallWithThis(1, _), Pop, ReturnUndef]
                if arg.is_some()
                    && c.jit_frame().0 == 1
                    && self.array_method(c.jit_name(*k), true) =>
            {
                self.receiver_get(c.jit_name(*n), record)?;
                self.push(arg?);
                self.a.bytes(&[0xb8]);
                self.imm(UNDEF);
            }
            [GetPropThis(n, _), GetMethod(k, _), CallWithThis(0, _), Return, ReturnUndef]
                if self.array_method(c.jit_name(*k), false) =>
            {
                self.receiver_get(c.jit_name(*n), record)?;
                self.pop();
            }
            [GetPropThis(n, _), LoadName(g, _), GetProp(p, _), op @ (EqEq | NotEq), Return, ReturnUndef] =>
            {
                let Some(off) = self.m.global_field(c.jit_name(*g), c.jit_name(*p)) else {
                    return Some(false);
                };
                self.receiver_get(c.jit_name(*n), record)?;
                self.cmp(INT);
                self.fail(0x8d);
                self.a.bytes(&[0x41, 0x8b, 0x8f]);
                self.imm(REF + off);
                self.a.bytes(&[0x81, 0xf9]);
                self.imm(INT);
                self.fail(0x8d);
                self.a.bytes(&[0x39, 0xc8]);
                self.boolean(if matches!(op, EqEq) { 0x94 } else { 0x95 });
            }
            _ => {
                let Some(sel) = visit::Select::plan(self.m, c) else {
                    return Some(false);
                };
                self.writable();
                self.a.bytes(&[0x41, 0x8b, 0x8c, 7]);
                self.imm(sel.test.field);
                self.number(1);
                self.a.bytes(&[0x41, 0x8b, 0x97]);
                self.imm(REF + sel.test.compare);
                self.a.bytes(&[0x81, 0xfa]);
                self.imm(INT);
                self.fail(0x8d);
                self.a.bytes(&[0x39, 0xd1, 0x41, 0x8b, 0x8c, 7]);
                self.imm(sel.arms[0]);
                self.a.bytes(&[0x41, 0x0f, 0x45, 0x8c, 7]);
                self.imm(sel.arms[1]);
                self.a.bytes(&[0x89, 0xc8]);
                self.cmp(MISS);
                self.fail(0x84)
            }
        }
        Some(true)
    }
}

impl Emitter<'_> {
    // Recognize an indexed read immediately dominated by a length check.
    // Both accessors must read the same array on the same receiver.
    fn indexed_read(&mut self, c: &Chunk, ops: &[Op], pc: usize, pcs: &[usize]) -> Option<usize> {
        let [LoadLocal(i), receiver @ (LoadLocal(_) | GetPropLocal(..)), size @ GetMethod(s, _), CallWithThis(0, _), Lt, JumpIfFalse(t), again, at @ GetMethod(a, _), LoadLocal(k), CallWithThis(1, _), StoreLocal(dest), ..] =
            ops
        else {
            return None;
        };
        let (slot, field) = match (receiver, again) {
            (LoadLocal(x), LoadLocal(y)) if x == y => (*x, None),
            (GetPropLocal(x, p, _), GetPropLocal(y, q, _)) if x == y && p == q => {
                (*x, Some(c.jit_name(*p)))
            }
            _ => return None,
        };
        if i != k || *t as usize <= pc + 5 {
            return None;
        }
        let (s, a) = (c.jit_name(*s), c.jit_name(*a));
        if self.m.field(s) || self.m.field(a) || s == "length" || a == "length" {
            return None;
        }
        let (get_s, get_a) = (
            self.candidates(c, Some(*size)),
            self.candidates(c, Some(*at)),
        );
        let (idx_s,idx_a)=(*get_s.iter().find(|&&j|matches!(&self.m.bodies[j],Some(Body::Js(f)) if matches!(f.jit_ops(),[GetPropThis(..),GetProp(..),Return,ReturnUndef])))?,
            *get_a.iter().find(|&&j|matches!(&self.m.bodies[j],Some(Body::Js(f)) if f.jit_frame().0==1&&matches!(f.jit_ops(),[GetPropThis(..),LoadLocal(0),GetElem,Return,ReturnUndef])))?);
        let (Some(Body::Js(f)), Some(Body::Js(g))) = (&self.m.bodies[idx_s], &self.m.bodies[idx_a])
        else {
            return None;
        };
        let (GetPropThis(x, _), GetProp(y, _), GetPropThis(z, _)) =
            (f.jit_ops()[0], f.jit_ops()[1], g.jit_ops()[0])
        else {
            return None;
        };
        let key = f.jit_name(x);
        if f.jit_name(y) != "length"
            || key != g.jit_name(z)
            || !self.m.field(key)
            || key == "length"
        {
            return None;
        }
        let class = (1..self.m.objects.len()).find(|&j| {
            id(j) != self.m.array
                && self.m.resolve(j, s) == id(idx_s)
                && self.m.resolve(j, a) == id(idx_a)
        })?;
        self.load(local(slot));
        if let Some(name) = field {
            self.get(name).unwrap()
        }
        self.cmp(FRESH);
        self.fail(0x8c);
        self.a.bytes(&[0x41, 0x81, 0x3c, 7]);
        self.imm(id(class));
        self.fail(0x85);
        self.heap(0x8b, 7, self.m.offset(key).unwrap());
        self.array_check();
        self.load_c(local(*i));
        self.a.bytes(&[0x81, 0xf9]);
        self.imm(INT);
        self.fail(0x83);
        self.induction = None;
        let end = *t as usize;
        if self.trace.is_none()
            && self.probe.is_none()
            && end >= pc + 13
            && slot != *i
            && matches!(c.jit_ops().get(end-2..end),Some([UpdateLocal(x,UpdKind::IncDiscard),Jump(to)]) if x==i && *to as usize==pc)
            && c.jit_ops().iter().enumerate().all(|(at, op)| {
                let body = (pc..end - 2).contains(&at);
                match *op {
                    Jump(to) | JumpIfFalse(to) | JumpIfFalsePeek(to) | JumpIfTruePeek(to) => {
                        let to = to as usize;
                        to <= pc || to >= end || (body && to < end - 1)
                    }
                    StoreLocal(x) | UpdateLocal(x, _) if body => x != slot && x != *i,
                    SetProp(..) | SetPropDrop(..) | SetPropThisDrop(..) | SetPropLocalDrop(..)
                    | UpdateProp(..)
                        if body =>
                    {
                        false
                    }
                    _ => true,
                }
            })
        {
            let label = self.a.label();
            self.a.bytes(&[0x41, 0x89, 0xc2, 0x41, 0x89, 0xcb]);
            self.a.bind(label);
            self.induction = Some(Induction {
                latch: end - 2,
                label,
                index: *i,
            });
        }
        // Array element writes and pushes can alias this array. Both
        // the length and the data pointer must stay inside the loop.
        self.a.bytes(&[0x41, 0x3b, 0x4c, 7, 4]);
        self.a.jcc(0x83, pcs[*t as usize]);
        self.heap(0x8b, 7, 12);
        self.a.bytes(&[0x8d, 4, 0x88]);
        self.heap(0x8b, 7, 0);
        self.store(local(*dest));
        if ops.len() > 11 {
            self.forwarded = Some((pc + 11, *dest))
        }
        Some(11)
    }
}

impl Emitter<'_> {
    // Guard a length test and a pop on the same backing array together.
    fn guarded_pop(&mut self, c: &Chunk, ops: &[Op], pc: usize, pcs: &[usize]) -> Option<usize> {
        let [LoadLocal(i), GetMethod(s, _), CallWithThis(0, _), Const(zero), Gt, JumpIfFalse(t), LoadLocal(k), GetMethod(a, _), CallWithThis(0, _), StoreLocal(dest), ..] =
            ops
        else {
            return None;
        };
        if i != k || *t as usize <= pc + 5 || word(c.graph_const(*zero))? != 0 {
            return None;
        }
        let (s, a) = (c.jit_name(*s), c.jit_name(*a));
        if self.m.field(s) || self.m.field(a) || s == "length" || a == "length" {
            return None;
        }
        for &class in self.m.constructors.values() {
            if class == self.m.array {
                continue;
            }
            let (Some(f), Some(g)) = (self.m.method(class, s), self.m.method(class, a)) else {
                continue;
            };
            let (
                [GetPropThis(x, _), GetProp(y, _), Return, ReturnUndef],
                [GetPropThis(z, _), GetMethod(p, _), CallWithThis(0, _), Return, ReturnUndef],
            ) = (f.jit_ops(), g.jit_ops())
            else {
                continue;
            };
            let key = f.jit_name(*x);
            if f.jit_name(*y) != "length"
                || key != g.jit_name(*z)
                || !self.m.field(key)
                || key == "length"
                || !self.array_method(g.jit_name(*p), false)
            {
                continue;
            }
            self.load(local(*i));
            self.cmp(FRESH);
            self.fail(0x8c);
            self.a.bytes(&[0x41, 0x81, 0x3c, 7]);
            self.imm(class);
            self.fail(0x85);
            self.heap(0x8b, 7, self.m.offset(key).unwrap());
            self.array_check();
            self.a.bytes(&[0x41, 0x8b, 0x4c, 7, 4, 0x85, 0xc9]);
            self.a.jcc(0x84, pcs[*t as usize]);
            self.invalidate(None);
            self.a.bytes(&[0x41, 0xff, 0x4c, 7, 4]);
            self.heap(0x8b, 7, 12);
            self.a.bytes(&[0x8d, 0x44, 0x88, 0xfc]);
            self.heap(0x8b, 7, 0);
            self.store(local(*dest));
            if ops.len() > 10 {
                self.forwarded = Some((pc + 10, *dest))
            }
            return Some(10);
        }
        None
    }
}

impl Emitter<'_> {
    // Resolve a method on a guarded global object, including a selector
    // implemented using a comparator on that same object.
    fn compare_fields(
        &mut self,
        c: &Chunk,
        ops: &[Op],
        pc: usize,
        pcs: &[usize],
        sp: i32,
    ) -> Option<usize> {
        let [LoadName(base, _), GetMethod(method, _), rest @ ..] = ops else {
            return None;
        };
        let off = *self.m.globals.get(c.jit_name(*base))?;
        if off == MISS {
            return None;
        }
        let obj = self.m.arena[off as usize / 4];
        if !(REF..FRESH).contains(&obj) {
            return None;
        }
        let lookup = |key: &str| {
            if key == "length" {
                None
            } else {
                self.m.method(obj, key)
            }
        };
        let mut f = lookup(c.jit_name(*method))?;
        if f.jit_frame().0 != 2 {
            return None;
        }
        let mut select = false;
        if let [LoadThis, GetMethod(k, _), LoadLocal(0), LoadLocal(1), CallWithThis(2, _), JumpIfFalse(8), LoadLocal(0), Jump(9), LoadLocal(1), Return, ReturnUndef] =
            f.jit_ops()
        {
            f = lookup(f.jit_name(*k))?;
            select = true;
        }
        let [GetPropLocal(0, x, _), GetPropLocal(1, y, _), op @ (Lt | Gt), Return, ReturnUndef] =
            f.jit_ops()
        else {
            return None;
        };
        if f.jit_frame().0 != 2 || f.jit_name(*x) == "length" || f.jit_name(*y) == "length" {
            return None;
        }
        let mut pos = 0;
        let mut args = vec![];
        for _ in 0..2 {
            let (slot, n) = match rest.get(pos)? {
                GetPropThis(n, _) => (0, *n),
                GetPropLocal(s, n, _) => (local(*s), *n),
                _ => return None,
            };
            pos += 1;
            let mut path = vec![c.jit_name(n)];
            while let Some(GetProp(k, _)) = rest.get(pos) {
                path.push(c.jit_name(*k));
                pos += 1
            }
            args.push((slot, path))
        }
        if !matches!(rest.get(pos), Some(CallWithThis(2, _))) {
            return None;
        }
        let mut count = 3 + pos;
        for (idx, (slot, path)) in args.into_iter().enumerate() {
            self.load(slot);
            for key in path {
                self.get(key).unwrap()
            }
            self.a.bytes(&[0x8d, 0x90]);
            self.imm(-REF);
            self.a.bytes(&[0x81, 0xfa]);
            self.imm(FRESH - REF);
            self.fail(0x83);
            if idx == 0 {
                self.a.bytes(&[0x89, 0xc1])
            }
        }
        self.a.bytes(&[0x41, 0x8b, 0x94, 0x0f]);
        self.imm(self.m.offset(f.jit_name(*x)).unwrap());
        self.a.bytes(&[0x45, 0x8b, 0x84, 7]);
        self.imm(self.m.offset(f.jit_name(*y)).unwrap());
        self.a.bytes(&[0x81, 0xfa]);
        self.imm(INT);
        self.fail(0x8d);
        self.a.bytes(&[0x41, 0x81, 0xf8]);
        self.imm(INT);
        self.fail(0x8d);
        self.a.bytes(&[0x44, 0x39, 0xc2]);
        if select {
            self.a
                .bytes(&[0x0f, if matches!(op, Lt) { 0x4c } else { 0x4f }, 0xc1])
        } else {
            if let Some(JumpIfFalse(t)) = ops.get(count) {
                if *t as usize > pc + count {
                    self.a
                        .jcc(if matches!(op, Lt) { 0x8d } else { 0x8e }, pcs[*t as usize]);
                    return Some(count + 1);
                }
            }
            self.boolean(if matches!(op, Lt) { 0x9c } else { 0x9f })
        }
        if let Some(SetPropLocalDrop(s, n, _)) = ops.get(count) {
            self.a.bytes(&[0x89, 0xc1]);
            self.load(local(*s));
            self.writable();
            let off = self.m.offset(c.jit_name(*n)).unwrap();
            self.invalidate(Some(off));
            self.heap(0x89, 7, off);
            count += 1
        } else {
            self.store(sp)
        }
        Some(count)
    }
}
