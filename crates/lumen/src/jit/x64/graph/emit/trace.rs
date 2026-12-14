//! Trace bounded, allocation-free method loops over a fresh object graph.
//! Each edge represents a checked branch or a checked address. Only the
//! addressing is specialized, never the result of an iteration.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use Op::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Arg {
    Imm(i32),
    Cell(i32),
    Tmp(usize),
}
#[derive(Clone, Copy)]
struct Val(i32, Arg);
fn imm(n: i32) -> Val {
    Val(n, Arg::Imm(n))
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Bin {
    Add,
    And,
    Or,
    Xor,
    Shr,
    Eq,
    Ne,
    Lt,
    Gt,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    Calc(Bin, Arg, Arg),
    Guard(Arg, i32),
    Store(i32, Arg),
    Again,
    Done,
}
#[derive(Default)]
struct Tree {
    edges: Vec<(Step, usize)>,
    hits: usize,
}
pub(in super::super) struct Plan {
    pub method: usize,
    pub head: usize,
    receiver: i32,
    cursor: i32,
    initial: BTreeMap<i32, i32>,
    written: BTreeSet<i32>,
    numeric: BTreeSet<i32>,
    paths: Vec<Tree>,
    depth: usize,
}
struct Recorder<'a> {
    m: &'a Model,
    data: Vec<i32>,
    plan: Plan,
    node: usize,
    budget: usize,
    temps: usize,
    values: BTreeMap<i32, Arg>,
}
impl Recorder<'_> {
    fn emit(&mut self, step: Step) -> Option<()> {
        let paths = &mut self.plan.paths;
        let next = if let Some((_, next)) = paths[self.node].edges.iter().find(|(s, _)| *s == step)
        {
            *next
        } else {
            if paths.len() >= 16384 {
                return None;
            }
            let n = paths.len();
            paths[self.node].edges.push((step, n));
            paths.push(Tree::default());
            n
        };
        self.node = next;
        paths[next].hits += 1;
        Some(())
    }
    fn exact(&mut self, v: Val) -> Option<i32> {
        if !matches!(v.1, Arg::Imm(_)) {
            self.emit(Step::Guard(v.1, v.0))?
        }
        Some(v.0)
    }
    fn read(&mut self, addr: i32) -> Option<Val> {
        let v = *self.data.get(((addr - REF) / 4) as usize)?;
        if matches!(v, MISS | TEXT | EMPTY | UNDEF) {
            return None;
        }
        self.plan.initial.entry(addr).or_insert(v);
        Some(Val(
            v,
            self.values.get(&addr).copied().unwrap_or(Arg::Cell(addr)),
        ))
    }
    fn write(&mut self, addr: i32, v: Val) -> Option<()> {
        if addr < FRESH || addr >= self.plan.cursor {
            return None;
        }
        // Comparison temporaries are only consumed by control flow. This
        // leaves arithmetic as the only producer of stored temporaries.
        if matches!(v.1, Arg::Tmp(_)) && !(-INT..INT).contains(&v.0) {
            return None;
        }
        let slot = self.data.get_mut(((addr - REF) / 4) as usize)?;
        self.plan.initial.entry(addr).or_insert(*slot);
        *slot = v.0;
        self.plan.written.insert(addr);
        self.values.insert(addr, v.1);
        self.emit(Step::Store(addr, v.1))
    }
    fn field(&mut self, obj: Val, key: &str, write: bool) -> Option<i32> {
        let mut base = self.exact(obj)?;
        if !(FRESH..self.plan.cursor).contains(&base) {
            return None;
        }
        if key == "length" {
            return (!write && base & 4 != 0).then_some(base + 4);
        }
        if !self.m.field(key) {
            if write {
                return None;
            }
            base = self.read(base)?.0;
        } else if base & 4 != 0 {
            return None;
        }
        Some(base + self.m.offset(key)?)
    }
    fn elem(&mut self, obj: Val, idx: Val) -> Option<i32> {
        let base = self.exact(obj)?;
        if !(FRESH..self.plan.cursor).contains(&base) || base & 4 == 0 {
            return None;
        }
        let k = self.exact(idx)?;
        if !(0..self.read(base + 4)?.0).contains(&k) {
            return None;
        }
        Some(self.read(base + 12)?.0 + k * 4)
    }
    fn calc(&mut self, op: Bin, a: Val, b: Val) -> Option<Val> {
        let (x, y) = (a.0, b.0);
        if x == UNDEF || y == UNDEF {
            return None;
        }
        let num = |n| (-INT..INT).contains(&n);
        let v = match op {
            Bin::Eq | Bin::Ne if x == NULL || y == NULL || (num(x) && num(y)) => {
                if (x == y) == (op == Bin::Eq) {
                    TRUE
                } else {
                    FALSE
                }
            }
            _ if !num(x) || !num(y) => return None,
            Bin::Add => x + y,
            Bin::And => x & y,
            Bin::Or => x | y,
            Bin::Xor => x ^ y,
            Bin::Shr => x >> (y & 31),
            Bin::Lt => {
                if x < y {
                    TRUE
                } else {
                    FALSE
                }
            }
            Bin::Gt => {
                if x > y {
                    TRUE
                } else {
                    FALSE
                }
            }
            _ => return None,
        };
        if !num(v) && v != TRUE && v != FALSE {
            return None;
        }
        self.emit(Step::Calc(op, a.1, b.1))?;
        let t = self.temps;
        self.temps += 1;
        Some(Val(v, Arg::Tmp(t)))
    }
    fn run(&mut self, c: &Chunk, this: Val, args: &[Val], depth: usize) -> Option<Val> {
        if depth > 12 || args.len() != c.jit_frame().0 {
            return None;
        }
        self.plan.depth = self.plan.depth.max(depth);
        let mut locals = [imm(UNDEF); 64];
        locals[..args.len()].copy_from_slice(args);
        let mut stack = Vec::with_capacity(12);
        let mut pc = if depth == 0 { self.plan.head } else { 0 };
        let mut start = self.budget;
        loop {
            self.budget = self.budget.checked_sub(1)?;
            if start - self.budget > 1024 {
                return None;
            }
            let op = *c.jit_ops().get(pc)?;
            pc += 1;
            match op {
                Const(k) => {
                    let v = word(c.graph_const(k))?;
                    if matches!(v, TEXT | EMPTY | UNDEF) {
                        return None;
                    }
                    stack.push(imm(v))
                }
                LoadThis => stack.push(this),
                LoadLocal(s) => stack.push(*locals.get(s as usize)?),
                StoreLocal(s) => *locals.get_mut(s as usize)? = stack.pop()?,
                Pop => {
                    stack.pop()?;
                }
                Dup => stack.push(*stack.last()?),
                LoadName(n, _) => {
                    let off = *self.m.globals.get(c.jit_name(n))?;
                    if off == MISS {
                        return None;
                    }
                    stack.push(self.read(REF + off)?)
                }
                GetProp(n, _) | GetPropThis(n, _) | GetPropLocal(_, n, _) | GetMethod(n, _) => {
                    let obj = match op {
                        GetPropThis(..) => this,
                        GetPropLocal(s, ..) => *locals.get(s as usize)?,
                        GetMethod(..) => *stack.last()?,
                        _ => stack.pop()?,
                    };
                    let addr = self.field(obj, c.jit_name(n), false)?;
                    stack.push(self.read(addr)?)
                }
                SetPropThisDrop(n, _) | SetPropLocalDrop(_, n, _) | SetPropDrop(n, _) => {
                    let v = stack.pop()?;
                    let obj = match op {
                        SetPropThisDrop(..) => this,
                        SetPropLocalDrop(s, ..) => *locals.get(s as usize)?,
                        _ => stack.pop()?,
                    };
                    let addr = self.field(obj, c.jit_name(n), true)?;
                    self.write(addr, v)?
                }
                GetElem | SetElemDrop => {
                    let v = if matches!(op, SetElemDrop) {
                        Some(stack.pop()?)
                    } else {
                        None
                    };
                    let idx = stack.pop()?;
                    let addr = self.elem(stack.pop()?, idx)?;
                    if let Some(v) = v {
                        self.write(addr, v)?
                    } else {
                        stack.push(self.read(addr)?)
                    }
                }
                UpdateProp(n, _, k) => {
                    let addr = self.field(stack.pop()?, c.jit_name(n), true)?;
                    let v = self.read(addr)?;
                    let delta = match k {
                        UpdKind::IncDiscard => 1,
                        UpdKind::DecDiscard => -1,
                        _ => return None,
                    };
                    let x = self.calc(Bin::Add, v, imm(delta))?;
                    self.write(addr, x)?
                }
                UpdateLocal(s, UpdKind::IncDiscard) => {
                    let v = locals.get_mut(s as usize)?;
                    *v = self.calc(Bin::Add, *v, imm(1))?;
                }
                Add | BitAnd | BitOr | BitXor | Shr | EqEq | NotEq | Lt | Gt => {
                    let b = stack.pop()?;
                    let a = stack.pop()?;
                    let kind = match op {
                        Add => Bin::Add,
                        BitAnd => Bin::And,
                        BitOr => Bin::Or,
                        BitXor => Bin::Xor,
                        Shr => Bin::Shr,
                        EqEq => Bin::Eq,
                        NotEq => Bin::Ne,
                        Lt => Bin::Lt,
                        _ => Bin::Gt,
                    };
                    stack.push(self.calc(kind, a, b)?)
                }
                CallWithThis(n, _) => {
                    let first = stack.len().checked_sub(n as usize)?;
                    let target = self.exact(*stack.get(first.checked_sub(1)?)?)?;
                    if !(REF..FRESH).contains(&target) || (target - REF) % STRIDE != 0 {
                        return None;
                    }
                    let Some(Body::Js(f)) =
                        self.m.bodies.get(((target - REF) / STRIDE) as usize)?
                    else {
                        return None;
                    };
                    let receiver = *stack.get(first.checked_sub(2)?)?;
                    let v = self.run(f, receiver, &stack[first..], depth + 1)?;
                    stack.truncate(first - 2);
                    stack.push(v);
                }
                JumpIfFalse(to) | JumpIfTruePeek(to) => {
                    let cond = if matches!(op, JumpIfFalse(_)) {
                        stack.pop()?
                    } else {
                        *stack.last()?
                    };
                    let n = self.exact(cond)?;
                    if !matches!(n, TRUE | FALSE) {
                        return None;
                    }
                    if (n == TRUE) == matches!(op, JumpIfTruePeek(_)) {
                        pc = to as usize
                    }
                }
                Jump(to) => {
                    pc = to as usize;
                    if depth == 0 && pc == self.plan.head {
                        if !stack.is_empty() {
                            return None;
                        }
                        self.emit(Step::Again)?;
                        self.node = 0;
                        self.temps = 0;
                        self.values.clear();
                        start = self.budget;
                    }
                }
                Return if depth != 0 => return stack.pop(),
                ReturnUndef => {
                    if depth == 0 {
                        self.emit(Step::Done)?
                    }
                    return Some(imm(UNDEF));
                }
                _ => return None,
            }
        }
    }
}

pub(in super::super) fn plan(m: &Model, root: &Chunk, log: bool) -> Option<Plan> {
    if root.jit_frame().0 != 0
        || m.output.is_some()
        || std::env::var_os("LUMEN_JIT_NO_TRACE").is_some()
    {
        return None;
    }
    for (j, b) in m.bodies.iter().enumerate() {
        let Some(Body::Js(c)) = b else { continue };
        if c.jit_frame() != (0, 0) || !c.uses_this() {
            continue;
        }
        let ops = c.jit_ops();
        let [.., Jump(head), ReturnUndef] = ops else {
            continue;
        };
        let head = *head as usize;
        if head >= ops.len() - 2 || Cfg::build(c).ok()?.stack_depth_at(head) != Some(0) {
            continue;
        }
        // Capture a private snapshot at the loop header. This probe can only
        // execute the same bounded graph instructions as a regular entry.
        let bytes = super::generate(m, root, false, Some((j, head)), None, None)?;
        let mut data = m.arena.clone();
        data[2] = 0;
        data[3] = MISS;
        data[((END - REF) / 4) as usize] = UNDEF;
        // SAFETY: as for Code::run, the generated entry operates only on
        // this private arena. No allocation or reference escapes the probe.
        let ptr = unsafe { sys::alloc_exec(bytes.as_ptr(), bytes.len()) };
        if ptr.is_null() {
            return None;
        }
        unsafe {
            let probe: unsafe extern "C" fn(*mut i32) -> i32 = std::mem::transmute(ptr);
            probe(data.as_mut_ptr());
            sys::free_exec(ptr, bytes.len());
        }
        if data[3] != TRUE || !(FRESH..=END).contains(&data[2]) {
            return None;
        }
        let receiver = data[1];
        let cursor = data[2];
        let plan = Plan {
            method: j,
            head,
            receiver,
            cursor,
            initial: Default::default(),
            written: Default::default(),
            numeric: Default::default(),
            paths: vec![Tree::default()],
            depth: 0,
        };
        let mut r = Recorder {
            m,
            data,
            plan,
            node: 0,
            budget: 2_000_000,
            temps: 0,
            values: Default::default(),
        };
        let result = r.run(c, imm(receiver), &[], 0);
        if log {
            eprintln!(
                "[graph] trace nodes {} budget {} complete {}",
                r.plan.paths.len(),
                r.budget,
                result.is_some()
            )
        }
        result?;
        // Prove integer cells by induction over all recorded stores. Side
        // exits abandon the arena, so unrecorded edges never reach a backedge.
        let p = &mut r.plan;
        p.numeric = p
            .initial
            .iter()
            .filter_map(|(&k, &v)| (-INT..INT).contains(&v).then_some(k))
            .collect();
        loop {
            let n = p.numeric.len();
            for node in &p.paths {
                for &(step, _) in &node.edges {
                    if let Step::Store(k, v) = step {
                        let numeric = match v {
                            Arg::Cell(a) => p.numeric.contains(&a),
                            Arg::Imm(n) => (-INT..INT).contains(&n),
                            Arg::Tmp(_) => true,
                        };
                        if !numeric {
                            p.numeric.remove(&k);
                        }
                    }
                }
            }
            if n == p.numeric.len() {
                break;
            }
        }
        return Some(r.plan);
    }
    None
}

#[derive(Clone, Default)]
struct State {
    temps: Vec<Arg>,
    stores: BTreeMap<i32, Arg>,
    known: Vec<(Arg, i32)>,
    cmp: Option<(usize, u8)>,
}
impl State {
    fn resolve(&self, p: &Plan, a: Arg) -> Arg {
        let v = match a {
            Arg::Cell(k) if !p.written.contains(&k) => Arg::Imm(p.initial[&k]),
            Arg::Tmp(t) => self.temps[t],
            other => other,
        };
        for &(a, x) in self.known.iter().rev() {
            if v == a {
                return Arg::Imm(x);
            }
        }
        v
    }
}
struct Headers {
    top: usize,
    cell: Option<i32>,
    targets: BTreeMap<i32, (usize, usize)>,
}
impl Emitter<'_> {
    fn read_arg(&mut self, x: Arg, reg: u8) {
        match x {
            Arg::Imm(n) => {
                self.a.bytes(&[0xb8 + reg]);
                self.imm(n)
            }
            Arg::Cell(addr) => {
                self.a.bytes(&[0x41, 0x8b, 0x87 + reg * 8]);
                self.imm(addr)
            }
            Arg::Tmp(t) => self.a.mem(&[0x8b], 0x87 + reg * 8, 4 + 4 * t as i32),
        }
    }
    fn trace_cmp(&mut self, x: Arg, n: i32) {
        if let Arg::Cell(addr) = x {
            self.a.bytes(&[0x41, 0x81, 0xbf]);
            self.imm(addr);
            self.imm(n)
        } else {
            self.read_arg(x, 0);
            self.cmp(n)
        }
    }
    fn trace_calc(
        &mut self,
        p: &Plan,
        s: &mut State,
        op: Bin,
        a: Arg,
        b: Arg,
        branch: bool,
    ) -> Option<()> {
        let a = s.resolve(p, a);
        let b = s.resolve(p, b);
        let t = s.temps.len();
        if t >= 96 {
            return None;
        }
        let eq = matches!(op, Bin::Eq | Bin::Ne);
        let null = eq && (a == Arg::Imm(NULL) || b == Arg::Imm(NULL));
        if let (Arg::Imm(x), Arg::Imm(y)) = (a, b) {
            let v = match op {
                Bin::Add => x.checked_add(y)?,
                Bin::And => x & y,
                Bin::Or => x | y,
                Bin::Xor => x ^ y,
                Bin::Shr => x >> (y & 31),
                Bin::Lt | Bin::Gt | Bin::Eq | Bin::Ne => {
                    let yes = match op {
                        Bin::Lt => x < y,
                        Bin::Gt => x > y,
                        Bin::Eq => x == y,
                        _ => x != y,
                    };
                    if yes {
                        TRUE
                    } else {
                        FALSE
                    }
                }
            };
            s.temps.push(Arg::Imm(v));
            return Some(());
        }
        if null {
            self.read_arg(if a == Arg::Imm(NULL) { b } else { a }, 0);
            self.a.bytes(&[0x2d]);
            self.imm(UNDEF);
            self.cmp(1);
        } else {
            self.read_arg(a, 0);
            if matches!(a,Arg::Cell(k) if !p.numeric.contains(&k)) {
                self.number(0)
            }
            self.read_arg(b, 1);
            if matches!(b,Arg::Cell(k) if !p.numeric.contains(&k)) {
                self.number(1)
            }
        }
        match op {
            Bin::Add => {
                self.a.bytes(&[0x01, 0xc8]);
                self.number(0)
            }
            Bin::And => self.a.bytes(&[0x21, 0xc8]),
            Bin::Or => self.a.bytes(&[0x09, 0xc8]),
            Bin::Xor => self.a.bytes(&[0x31, 0xc8]),
            Bin::Shr => self.a.bytes(&[0xd3, 0xf8]),
            _ => {
                if !null {
                    self.a.bytes(&[0x39, 0xc8]);
                }
                let cc = match op {
                    Bin::Eq if null => 0x86,
                    Bin::Ne if null => 0x87,
                    Bin::Eq => 0x84,
                    Bin::Ne => 0x85,
                    Bin::Lt => 0x8c,
                    _ => 0x8f,
                };
                if !branch {
                    return None;
                }
                s.cmp = Some((t, cc));
                s.temps.push(Arg::Tmp(t));
                return Some(());
            }
        }
        self.store(4 + 4 * t as i32);
        s.temps.push(Arg::Tmp(t));
        Some(())
    }
    fn trace_commit(&mut self, s: &State) {
        // Preserve simultaneous assignments, including cycles, before
        // overwriting any live source slot.
        let mut copies = vec![];
        for (&addr, &v) in &s.stores {
            if let Arg::Cell(k) = v {
                if k != addr && s.stores.contains_key(&k) {
                    self.read_arg(v, 0);
                    self.a.bytes(&[0x50]);
                    copies.push(addr);
                }
            }
        }
        for (&addr, &v) in &s.stores {
            if copies.contains(&addr) || v == Arg::Cell(addr) {
                continue;
            }
            if let Arg::Imm(n) = v {
                self.a.bytes(&[0x41, 0xc7, 0x87]);
                self.imm(addr);
                self.imm(n);
            } else {
                self.read_arg(v, 0);
                self.global(0x89, addr - REF)
            }
        }
        for addr in copies.into_iter().rev() {
            self.a.bytes(&[0x58]);
            self.global(0x89, addr - REF)
        }
    }
    fn trace_path(
        &mut self,
        p: &Plan,
        mut s: State,
        mut node: usize,
        headers: &Headers,
        depth: usize,
    ) -> Option<()> {
        if depth > 64 {
            return None;
        }
        loop {
            if let Some(&(_, label)) = headers.targets.values().find(|(n, _)| *n == node) {
                self.a.bind(label);
            }
            let edges = &p.paths[node].edges;
            if edges.is_empty() {
                return None;
            }
            if let Step::Guard(a, _) = edges[0].0 {
                let val = s.resolve(p, a);
                if let Arg::Imm(n) = val {
                    node = edges.iter().find(|(op, _)| *op == Step::Guard(a, n))?.1;
                    continue;
                }
                let cmp = s.cmp.take();
                let mut arms = edges.clone();
                arms.sort_by_key(|(_, i)| std::cmp::Reverse(p.paths[*i].hits));
                for (i, (step, next)) in arms.iter().enumerate() {
                    let Step::Guard(key, n) = *step else {
                        return None;
                    };
                    if key != a {
                        return None;
                    }
                    let skip = self.a.label();
                    if let Some((t, cc)) = cmp {
                        if a != Arg::Tmp(t) || !matches!(n, TRUE | FALSE) {
                            return None;
                        }
                        if i == 0 {
                            self.a.jcc(if n == TRUE { cc ^ 1 } else { cc }, skip)
                        }
                    } else {
                        self.trace_cmp(val, n);
                        self.a.jcc(0x85, skip);
                    }
                    let mut child = s.clone();
                    child.known.push((val, n));
                    self.trace_path(p, child, *next, headers, depth + 1)?;
                    self.a.bind(skip);
                }
                self.a.jmp(self.miss);
                return Some(());
            }
            let [(step, next)] = edges.as_slice() else {
                return None;
            };
            node = *next;
            match *step {
                Step::Calc(op, a, b) => {
                    let branch = matches!(p.paths[node].edges.first(),Some((Step::Guard(Arg::Tmp(t),_),_)) if *t==s.temps.len());
                    self.trace_calc(p, &mut s, op, a, b, branch)?;
                }
                Step::Store(k, x) => {
                    s.stores.insert(k, s.resolve(p, x));
                }
                Step::Again | Step::Done => {
                    self.trace_commit(&s);
                    if *step == Step::Again {
                        let label = headers
                            .cell
                            .and_then(|k| {
                                let x = s.stores.get(&k).copied().unwrap_or(Arg::Cell(k));
                                let Arg::Imm(n) = s.resolve(p, x) else {
                                    return None;
                                };
                                Some(headers.targets.get(&n)?.1)
                            })
                            .unwrap_or(headers.top);
                        self.a.bytes(&[0x41, 0xff, 0xcd]);
                        self.fail(0x84);
                        self.a.jmp(label)
                    } else {
                        self.a.bytes(&[0xb8]);
                        self.imm(UNDEF);
                        self.a.bytes(&[0xf8, 0xc3]);
                    }
                    return Some(());
                }
                Step::Guard(..) => return None,
            }
        }
    }
    pub(super) fn trace_loop(&mut self, p: &Plan) -> Option<()> {
        // Depth and scratch space must fit the same bounded frame as the
        // ordinary calls replaced by this trace.
        self.a.bytes(&[0x41, 0x83, 0xfc, p.depth as u8 + 1]);
        self.fail(0x82);
        self.load(0);
        self.cmp(p.receiver);
        self.fail(0x85);
        self.a.bytes(&[0x41, 0x81, 0xfe]);
        self.imm(p.cursor);
        self.fail(0x85);
        for (&k, &v) in &p.initial {
            self.trace_cmp(Arg::Cell(k), v);
            self.fail(0x85)
        }
        // Thread a known next receiver directly to its checked path when
        // the loop starts with a null test followed by a dereference.
        let mut headers = Headers {
            top: self.a.label(),
            cell: None,
            targets: Default::default(),
        };
        if let [(Step::Calc(Bin::Ne, Arg::Cell(k), Arg::Imm(NULL)), test)] =
            p.paths[0].edges.as_slice()
        {
            if let Some((_, dispatch)) = p.paths[*test]
                .edges
                .iter()
                .find(|(op, _)| *op == Step::Guard(Arg::Tmp(0), TRUE))
            {
                for &(op, next) in &p.paths[*dispatch].edges {
                    if let Step::Guard(Arg::Cell(key), n) = op {
                        if key == *k && n >= FRESH && p.written.contains(k) {
                            headers.cell = Some(key);
                            headers.targets.insert(n, (next, self.a.label()));
                        }
                    }
                }
            }
        }
        self.a.bind(headers.top);
        self.trace_path(p, State::default(), 0, &headers, 0)
    }
}
