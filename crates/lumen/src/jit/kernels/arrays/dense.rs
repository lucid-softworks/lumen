//! Transactional floating-point loops. Lower stack expressions to a small
//! value-numbered graph. Every control transfer must have an empty stack,
//! apart from a short-circuit boolean consumed by another branch.
use super::{Asm, Guards, JitCtx, Op, Pins, Source, UpdKind, Value};
#[cfg(lumen_x64)]
#[path = "dense/code.rs"]
mod code;
#[cfg(lumen_x64)]
#[path = "dense/invariants.rs"]
mod invariants;
#[cfg(lumen_x64)]
#[path = "dense/pack.rs"]
mod pack;
#[path = "dense/runtime.rs"]
mod runtime;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Root {
    Local(u16),
    Name(u32, u32),
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Unknown,
    Int,
    Float,
    Array(bool),
    Rows,
    Abs(u32),
}

struct Input {
    root: Root,
    kind: Kind,
    output: bool,
    required: bool,
}

#[derive(Default)]
pub(in crate::jit) struct Plan(Vec<Input>);
impl Plan {
    fn input(&mut self, root: Root) -> usize {
        if let Some(id) = self.0.iter().position(|i| {
            i.root == root || matches!((root,i.root),(Root::Name(a,_),Root::Name(b,_)) if a==b)
        }) {
            return id;
        }
        self.0.push(Input {
            root,
            kind: Kind::Unknown,
            output: false,
            required: false,
        });
        self.0.len() - 1
    }
    fn guard(&mut self, id: usize, kind: Kind) -> Option<()> {
        let i = &mut self.0[id];
        i.kind = match (i.kind, kind) {
            (Kind::Unknown, k) => k,
            (Kind::Array(a), Kind::Array(b)) => Kind::Array(a || b),
            (a, b) if a == b => a,
            _ => return None,
        };
        Some(())
    }
}

type Id = usize;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Expr {
    Input(Id),
    Const(u64),
    Binary(u8, Id, Id),
    Read(Id, Id),
    Abs(Id),
    Method(Id, u32),
    Compare(u8, Id, Id),
}
#[derive(Clone, Copy)]
enum Action {
    Assign(Id, Id),
    Update(Id, i8),
    Write(Id, Id, Id),
    Branch(u8, Id, Id, usize),
    Jump(usize),
}
struct Statement {
    pc: usize,
    action: Action,
    reads: u64,
    mark: bool,
}
#[derive(Default)]
struct Graph {
    plan: Plan,
    expressions: Vec<Expr>,
    statements: Vec<Statement>,
}
impl Graph {
    fn intern(&mut self, x: Expr) -> Id {
        if let Some(i) = self.expressions.iter().position(|&e| e == x) {
            return i;
        }
        self.expressions.push(x);
        self.expressions.len() - 1
    }
    fn root(&mut self, r: Root) -> Id {
        let id = self.plan.input(r);
        self.intern(Expr::Input(id))
    }
    fn parse(s: &Source<'_>, head: usize, end: usize) -> Option<Self> {
        use Op::*;
        let ops = s.jit_ops().get(head..=end)?;
        if ops.len() > 512
            || !ops.iter().any(|op| matches!(op, GetElem | GetElemLocal(_)))
            || !ops
                .iter()
                .any(|op| matches!(op,Jump(t) if *t as usize>head))
        {
            return None;
        }
        let mut g = Self::default();
        for op in ops {
            if let StoreLocal(k) | UpdateLocal(k, _) = *op {
                let id = g.plan.input(Root::Local(k));
                g.plan.0[id].output = true;
                if matches!(op, UpdateLocal(..)) {
                    g.plan.guard(id, Kind::Int)?;
                }
            }
        }
        for i in &mut g.plan.0 {
            if i.kind == Kind::Unknown {
                i.kind = Kind::Float
            }
        }
        let mut stack = vec![];
        let mut start = head;
        let mut skip = false;
        let target = |t: u32| {
            (head..=end + 1)
                .contains(&(t as usize))
                .then_some(t as usize)
        };
        let mut reads = 0u64;

        for (n, &op) in ops.iter().enumerate() {
            let pc = head + n;
            if skip {
                skip = false;
                start = pc + 1;
                continue;
            }

            let action = match op {
                LoadLocal(_)
                | LoadName(..)
                | Const(_)
                | Add
                | Sub
                | Mul
                | Div
                | GetElem
                | GetElemLocal(_)
                | GetMethod(..)
                | CallWithThis(1, _)
                | Lt
                | Le
                | Gt
                | Ge => {
                    let e = match op {
                        LoadLocal(k) => {
                            let id = g.plan.input(Root::Local(k));
                            if id >= 64 {
                                return None;
                            }
                            reads |= 1 << id;
                            Expr::Input(id)
                        }
                        LoadName(k, c) => Expr::Input(g.plan.input(Root::Name(k, c))),
                        Const(k) => Expr::Const(s.jit_const_num(k)?),
                        GetMethod(key, _) => {
                            let Expr::Input(id) = g.expressions[stack.pop()?] else {
                                return None;
                            };
                            Expr::Method(id, key)
                        }
                        CallWithThis(1, _) => {
                            let arg = stack.pop()?;
                            let Expr::Method(id, key) = g.expressions[stack.pop()?] else {
                                return None;
                            };
                            g.plan.guard(id, Kind::Abs(key))?;
                            Expr::Abs(arg)
                        }
                        GetElemLocal(k) => Expr::Read(g.root(Root::Local(k)), stack.pop()?),
                        _ => {
                            let b = stack.pop()?;
                            let a = stack.pop()?;
                            match op {
                                GetElem => Expr::Read(a, b),
                                Add => Expr::Binary(0x58, a, b),
                                Sub => Expr::Binary(0x5c, a, b),
                                Mul => Expr::Binary(0x59, a, b),
                                Div => Expr::Binary(0x5e, a, b),
                                Lt => Expr::Compare(0x8c, a, b),
                                Le => Expr::Compare(0x8e, a, b),
                                Gt => Expr::Compare(0x8f, a, b),
                                Ge => Expr::Compare(0x8d, a, b),
                                _ => return None,
                            }
                        }
                    };
                    stack.push(g.intern(e));
                    continue;
                }
                StoreLocal(k) => Action::Assign(g.plan.input(Root::Local(k)), stack.pop()?),
                UpdateLocal(k, kind @ (UpdKind::IncDiscard | UpdKind::DecDiscard)) => {
                    let id = g.plan.input(Root::Local(k));
                    reads |= 1u64.checked_shl(id as u32)?;
                    Action::Update(
                        id,
                        if matches!(kind, UpdKind::IncDiscard) {
                            1
                        } else {
                            -1
                        },
                    )
                }
                SetElemDrop | SetElemLocalDrop(_) => {
                    let v = stack.pop()?;
                    let index = stack.pop()?;
                    let a = if let SetElemLocalDrop(k) = op {
                        g.plan.input(Root::Local(k))
                    } else {
                        let Expr::Input(id) = g.expressions[stack.pop()?] else {
                            return None;
                        };
                        id
                    };
                    g.plan.guard(a, Kind::Array(true))?;
                    Action::Write(a, index, v)
                }
                Jump(t) => Action::Jump(target(t)?),
                JumpIfFalse(t) | JumpIfTruePeek(t) | JumpIfFalsePeek(t) => {
                    let Expr::Compare(cc, a, b) = g.expressions[stack.pop()?] else {
                        return None;
                    };
                    let mut to = target(t)?;
                    let truth = matches!(op, JumpIfTruePeek(_));
                    if !matches!(op, JumpIfFalse(_)) {
                        if !matches!(ops.get(n + 1), Some(Pop)) {
                            return None;
                        }
                        let JumpIfFalse(dest) = *ops.get(to - head)? else {
                            return None;
                        };
                        to = if truth { to + 1 } else { target(dest)? };
                        skip = true;
                    }
                    Action::Branch(if truth { cc } else { cc ^ 1 }, a, b, to)
                }
                _ => return None,
            };
            if !stack.is_empty() || g.plan.0.len() > 64 {
                return None;
            }
            g.statements.push(Statement {
                pc: start,
                action,
                reads,
                mark: false,
            });
            reads = 0;
            start = pc + 1;
        }
        if !stack.is_empty() || !matches!(g.statements.last()?.action,Action::Jump(t) if t==head) {
            return None;
        }
        g.simplify();
        g.definitions(end + 1)?;
        Some(g)
    }

    // Thread forward jumps and invert branch-over-jump to leave the
    // fallthrough block contiguous. Never bypass a budgeted backedge.
    fn simplify(&mut self) {
        for n in 0..self.statements.len() {
            let Action::Branch(cc, l, r, t) = self.statements[n].action else {
                continue;
            };
            if let Some(Action::Jump(to)) =
                self.statements.iter().find(|s| s.pc == t).map(|s| s.action)
            {
                if to > t {
                    self.statements[n].action = Action::Branch(cc, l, r, to);
                }
            }
        }
        for n in (0..self.statements.len().saturating_sub(2)).rev() {
            let Action::Branch(cc, l, r, t) = self.statements[n].action else {
                continue;
            };
            let Action::Jump(to) = self.statements[n + 1].action else {
                continue;
            };
            let next = self.statements[n + 1].pc;
            if t == self.statements[n + 2].pc
                && to > next
                && !self
                    .statements
                    .iter()
                    .any(|s| matches!(s.action,Action::Jump(d)|Action::Branch(_,_,_,d) if d==next))
            {
                self.statements[n].action = Action::Branch(cc ^ 1, l, r, to);
                self.statements.remove(n + 1);
            }
        }
    }
    // A slot may be undefined on entry or untouched on exit. Require a
    // numeric input only for reads reachable before an assignment. Mark
    // first definitions so that zero-trip loops preserve the old value.
    fn definitions(&mut self, exit: usize) -> Option<()> {
        let mut incoming = vec![None; self.statements.len() + 1];
        incoming[0] = Some(0u64);
        let mut pending = vec![0];
        while let Some(n) = pending.pop() {
            let Some(st) = self.statements.get_mut(n) else {
                continue;
            };
            let mut defined = incoming[n]?;
            for (id, i) in self.plan.0.iter_mut().enumerate() {
                if st.reads & !defined & (1 << id) != 0 {
                    i.required = true;
                }
            }
            if let Action::Assign(id, _) = st.action {
                st.mark |= defined & (1 << id) == 0;
                defined |= 1 << id;
            }
            let mut visit = |next: usize| {
                let bits = incoming[next].unwrap_or(u64::MAX) & defined;
                if incoming[next] != Some(bits) {
                    incoming[next] = Some(bits);
                    pending.push(next)
                }
            };
            if !matches!(st.action, Action::Jump(_)) {
                visit(n + 1)
            }
            if let Action::Jump(t) | Action::Branch(_, _, _, t) = st.action {
                if t != exit {
                    visit(self.statements.binary_search_by_key(&t, |s| s.pc).ok()?);
                }
            }
        }
        Some(())
    }
}

// One descriptor per input. The payload holds a scalar or a pointer to
// private doubles (a table of row pointers for two-dimensional reads).
#[derive(Default)]
#[repr(C)]
struct Slot {
    payload: u64,
    len: u32,
    columns: u32,
    assigned: u32,
    vector_len: u32,
}

#[cfg(lumen_arm64)]
#[path = "dense/arm64.rs"]
mod arm64;
#[cfg(lumen_arm64)]
pub(super) fn emit(
    a: &mut Asm,
    s: &Source<'_>,
    pcs: &[usize],
    head: usize,
    end: usize,
    pins: &mut Pins,
) -> bool {
    // Leave a single loop to the existing ARM64 numeric CFG backend.
    if !s.jit_ops()[head..end]
        .iter()
        .enumerate()
        .any(|(i, op)| matches!(op,Op::Jump(t) if *t as usize <= head+i))
    {
        return false;
    }
    let Some(mut g) = Graph::parse(s, head, end) else {
        return false;
    };
    let Some(words) = arm64::compile(&mut g, end + 1) else {
        return false;
    };
    let pin = Box::new(Guards::Dense(g.plan));
    super::enter(
        a,
        &*pin as *const Guards as u64,
        runtime::run as *const () as u64,
        pcs[end + 1],
        None,
        words,
    );
    pins.push(pin);
    true
}

#[cfg(lumen_x64)]
pub(super) fn emit(
    a: &mut Asm,
    s: &Source<'_>,
    pcs: &[usize],
    head: usize,
    end: usize,
    pins: &mut Pins,
) -> bool {
    let Some(mut graph) = Graph::parse(s, head, end) else {
        return false;
    };
    let Some(bytes) = code::compile(&mut graph, end + 1) else {
        return false;
    };
    let pin = Box::new(Guards::Dense(graph.plan));
    a.bytes(&[0x4c, 0x89, 0xe7, 0x48, 0xbe]);
    a.bytes(&(&*pin as *const Guards as usize).to_le_bytes());
    a.bytes(&[0x48, 0x8d, 0x15]);
    a.bytes(&17i32.to_le_bytes());
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(runtime::run as *const () as usize).to_le_bytes());
    a.bytes(&[0xff, 0xd0, 0xe9]);
    a.bytes(&(bytes.len() as i32).to_le_bytes());
    a.bytes(&bytes);
    a.bytes(&[0x84, 0xc0]);
    a.jcc(0x85, pcs[end + 1]);
    pins.push(pin);
    true
}

#[cfg(test)]
thread_local! {static HITS:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};}

#[cfg(test)]
#[path = "dense/tests.rs"]
mod tests;
