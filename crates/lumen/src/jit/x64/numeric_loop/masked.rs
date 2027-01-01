//! Counted integer loops over locally constructed views. Prove the maximum
//! address of every access from masks and element widths, including all
//! switch arms. No observable operation, call or speculative exit between
//! the first store and the latch. Aliases retain source order.
use super::{frame_number, views::Views, Asm, Op, Source, UpdKind};
use crate::value::{JitLayout, TaKind};

struct View {
    slot: u16,
    kind: TaKind,
    max: u32,
}
pub(super) struct Plan {
    index: u16,
    limit: u16,
    state: u16,
    temps: Vec<(u16, Fact)>,
    views: Vec<View>,
    code: Vec<u8>,
}
#[derive(Clone, Copy)]
enum Fact {
    View(usize),
    Bounded(u32),
    Signed,
    // More than 32 bits but exact in a Number. Only truncating consumers.
    Low,
}
impl Fact {
    fn index(self) -> Option<u32> {
        match self {
            Self::Bounded(n) if n < i32::MAX as u32 => Some(n),
            _ => None,
        }
    }
    fn exact(self) -> bool {
        matches!(self, Self::Signed) || matches!(self,Self::Bounded(n) if n<=i32::MAX as u32)
    }
}

// rsi,rdi: view bases. r8d: counter, ecx: limit, r9d: carried word.
// r10/r11: first two temporary locals. Further temporaries use XMMs.
// Save the two nonvolatile expression registers outside the whole loop.
const EVAL: [u8; 4] = [0, 2, 3, 14];
fn rr(a: &mut Asm, op: u8, dst: u8, src: u8) {
    let rex = 0x40 | (src >> 3) << 2 | (dst >> 3);
    if rex != 0x40 {
        a.bytes(&[rex]);
    }
    a.bytes(&[op, 0xc0 | (src & 7) << 3 | (dst & 7)]);
}
fn temp(a: &mut Asm, n: usize, r: u8, store: bool) {
    if n < 2 {
        let reg = 10 + n as u8;
        if store {
            rr(a, 0x89, reg, r)
        } else {
            rr(a, 0x89, r, reg)
        }
    } else {
        a.bytes(&[
            0x66,
            0x40 | (r >> 3),
            0x0f,
            if store { 0x6e } else { 0x7e },
            0xc0 | (n as u8) << 3 | (r & 7),
        ]);
    }
}
fn access(
    a: &mut Asm,
    v: &mut View,
    id: usize,
    index: u8,
    max: u32,
    data: u8,
    store: bool,
) -> Option<Fact> {
    v.max = v.max.max(max);
    let scale = match v.kind {
        TaKind::U8 => 0,
        TaKind::U16 => 1,
        TaKind::I32 | TaKind::U32 => 2,
        _ => return None,
    };
    if store && scale == 1 {
        a.bytes(&[0x66]);
    }
    let rex = 0x40 | (data >> 3) << 2 | (index >> 3) << 1;
    if rex != 0x40 || (store && scale == 0 && data >= 4) {
        a.bytes(&[rex]);
    }
    match (store, scale) {
        (false, 0) => a.bytes(&[0x0f, 0xb6]),
        (false, 1) => a.bytes(&[0x0f, 0xb7]),
        (false, _) => a.bytes(&[0x8b]),
        (true, 0) => a.bytes(&[0x88]),
        (true, _) => a.bytes(&[0x89]),
    }
    a.bytes(&[
        (data & 7) << 3 | 4,
        scale << 6 | (index & 7) << 3 | (6 + id as u8),
    ]);
    Some(match v.kind {
        TaKind::U8 => Fact::Bounded(255),
        TaKind::U16 => Fact::Bounded(65535),
        TaKind::U32 => Fact::Bounded(u32::MAX),
        _ => Fact::Signed,
    })
}

impl Plan {
    pub(super) fn parse(source: &Source<'_>, head: usize, jump: usize) -> Option<Self> {
        use Op::*;
        let ops = source.jit_ops();
        let [LoadLocal(index), LoadLocal(limit), Lt, JumpIfFalse(exit), body @ .., StoreLocal(state), UpdateLocal(i, UpdKind::IncDiscard)] =
            &ops[head..jump]
        else {
            return None;
        };
        if index != i
            || index == limit
            || state == index
            || state == limit
            || *exit as usize != jump + 1
            || !body.iter().any(|op| matches!(op, SetElemDrop))
        {
            return None;
        }
        let mut plan = Plan {
            index: *index,
            limit: *limit,
            state: *state,
            temps: vec![],
            views: vec![],
            code: vec![],
        };
        let mut a = Asm::new();
        let labels: Vec<_> = (0..body.len()).map(|_| a.label()).collect();
        let mut targets = vec![false; body.len()];
        let dest = |pc: usize, t: u32| -> Option<usize> {
            let next = (t as usize).checked_sub(head + 4)?;
            (next > pc && next < body.len()).then_some(next)
        };
        for (pc, op) in body.iter().enumerate() {
            if let Jump(t) | JumpIfFalse(t) = op {
                targets[dest(pc, *t)?] = true;
            }
        }
        let mut stack = Vec::<Fact>::new();
        let mut numbers = 0usize;
        let mut branches = false;
        let mut tdz = Vec::new();
        let mut pc = 0;
        while pc < body.len() {
            let op = body[pc];
            if targets[pc] && !stack.is_empty() {
                return None;
            }
            a.bind(labels[pc]);
            pc += 1;
            let top = || EVAL.get(numbers).copied();
            let fact = match op {
                Tdz(s) if !branches && stack.is_empty() => {
                    if [*index, *limit, *state].contains(&s)
                        || plan.temps.iter().any(|t| t.0 == s)
                        || plan.views.iter().any(|v| v.slot == s)
                        || tdz.contains(&s)
                    {
                        return None;
                    }
                    tdz.push(s);
                    continue;
                }
                LoadLocal(s) => {
                    if let Some((n, (_, f))) = plan.temps.iter().enumerate().find(|(_, t)| t.0 == s)
                    {
                        temp(&mut a, n, top()?, false);
                        *f
                    } else if s == *index || s == *limit || s == *state {
                        rr(
                            &mut a,
                            0x89,
                            top()?,
                            if s == *index {
                                8
                            } else if s == *limit {
                                1
                            } else {
                                9
                            },
                        );
                        if s == *state {
                            Fact::Signed
                        } else {
                            Fact::Bounded(i32::MAX as u32)
                        }
                    } else {
                        if tdz.contains(&s) {
                            return None;
                        }
                        let id = if let Some(id) = plan.views.iter().position(|v| v.slot == s) {
                            id
                        } else {
                            if plan.views.len() == 2 {
                                return None;
                            }
                            // A syntactic constructor is a prediction, never a proof.
                            let at = ops[..head]
                                .iter()
                                .rposition(|op| matches!(op,StoreLocal(k) if *k==s))?;
                            if at < 3 || !matches!(ops[at - 1], New(1, _)) {
                                return None;
                            }
                            let kind = source.site(at - 3).integer_ctor?;
                            plan.views.push(View {
                                slot: s,
                                kind,
                                max: 0,
                            });
                            plan.views.len() - 1
                        };
                        stack.push(Fact::View(id));
                        continue;
                    }
                }
                Const(k) => {
                    let x = f64::from_bits(source.jit_const_num(k)?);
                    let n = x as u32;
                    if (n as f64).to_bits() != x.to_bits() {
                        return None;
                    }
                    let next = body.get(pc);
                    if !targets.get(pc).copied().unwrap_or(true)
                        && matches!(next, Some(UShr | BitAnd | BitOr | BitXor | Mul))
                    {
                        let lhs = stack.pop()?;
                        if matches!(lhs, Fact::View(_)) {
                            return None;
                        }
                        numbers = numbers.checked_sub(1)?;
                        let r = EVAL[numbers];
                        a.bind(labels[pc]);
                        pc += 1;
                        match next? {
                            UShr => {
                                let k = (n & 31) as u8;
                                if k != 0 {
                                    a.bytes(&[0x40 | (r >> 3), 0xc1, 0xe8 | (r & 7), k]);
                                }
                                Fact::Bounded(match lhs {
                                    Fact::Bounded(m) => m >> k,
                                    _ => u32::MAX >> k,
                                })
                            }
                            Mul => {
                                if !lhs.exact() || n > (1 << 20) {
                                    return None;
                                }
                                a.bytes(&[0x40 | ((r >> 3) * 5), 0x69, 0xc0 | ((r & 7) * 9)]);
                                a.bytes(&n.to_le_bytes());
                                Fact::Low
                            }
                            kind => {
                                let group = match kind {
                                    BitAnd => 4,
                                    BitOr => 1,
                                    _ => 6,
                                };
                                if n != 0 || !matches!(kind, BitOr | BitXor) {
                                    a.bytes(&[
                                        0x40 | (r >> 3),
                                        0x81,
                                        0xc0 | (group << 3) | (r & 7),
                                    ]);
                                    a.bytes(&n.to_le_bytes());
                                }
                                if matches!(kind, BitAnd) && n <= i32::MAX as u32 {
                                    Fact::Bounded(n)
                                } else {
                                    Fact::Signed
                                }
                            }
                        }
                    } else {
                        let r = top()?;
                        a.bytes(&[0x40 | (r >> 3), 0xb8 | (r & 7)]);
                        a.bytes(&n.to_le_bytes());
                        Fact::Bounded(n)
                    }
                }
                Add | Sub | BitAnd | BitOr | BitXor => {
                    let right = stack.pop()?;
                    let left = stack.pop()?;
                    if matches!(right, Fact::View(_)) || matches!(left, Fact::View(_)) {
                        return None;
                    }
                    numbers = numbers.checked_sub(2)?;
                    rr(
                        &mut a,
                        match op {
                            Add => 1,
                            Sub => 0x29,
                            BitXor => 0x31,
                            BitOr => 9,
                            _ => 0x21,
                        },
                        EVAL[numbers],
                        EVAL[numbers + 1],
                    );
                    if matches!(op, Add | Sub) {
                        if matches!(left, Fact::Low) || matches!(right, Fact::Low) {
                            return None;
                        }
                        Fact::Low
                    } else {
                        Fact::Signed
                    }
                }
                StoreLocal(s) if !branches && stack.len() == 1 && numbers == 1 => {
                    let value = stack.pop()?;
                    if !value.exact()
                        || [*state, *index, *limit].contains(&s)
                        || plan.temps.len() >= 8
                        || plan.temps.iter().any(|t| t.0 == s)
                        || plan.views.iter().any(|v| v.slot == s)
                    {
                        return None;
                    }
                    temp(&mut a, plan.temps.len(), 0, true);
                    plan.temps.push((s, value));
                    numbers = 0;
                    continue;
                }
                ToPropKey if matches!(stack.as_slice(), [.., Fact::View(_), Fact::Bounded(_)]) => {
                    continue
                }
                Dup2 => {
                    let [.., Fact::View(id), Fact::Bounded(n)] = *stack.as_slice() else {
                        return None;
                    };
                    rr(&mut a, 0x89, top()?, EVAL[numbers - 1]);
                    stack.push(Fact::View(id));
                    Fact::Bounded(n)
                }
                GetElem | SetElemDrop => {
                    let store = matches!(op, SetElemDrop);
                    if store && matches!(stack.pop()?, Fact::View(_)) {
                        return None;
                    }
                    let max = stack.pop()?.index()?;
                    let Fact::View(id) = stack.pop()? else {
                        return None;
                    };
                    numbers = numbers.checked_sub(1 + usize::from(store))?;
                    let f = access(
                        &mut a,
                        &mut plan.views[id],
                        id,
                        EVAL[numbers],
                        max,
                        EVAL[numbers + usize::from(store)],
                        store,
                    )?;
                    if store {
                        continue;
                    }
                    f
                }
                StrictEq if numbers == 2 && stack.len() == 2 && stack.iter().all(|f| f.exact()) => {
                    let JumpIfFalse(t) = *body.get(pc)? else {
                        return None;
                    };
                    if targets[pc] {
                        return None;
                    }
                    a.bind(labels[pc]);
                    a.bytes(&[0x39, 0xd0]);
                    a.jcc(0x85, labels[dest(pc, t)?]);
                    pc += 1;
                    stack.clear();
                    numbers = 0;
                    branches = true;
                    continue;
                }
                Jump(t) if stack.is_empty() => {
                    a.jmp(labels[dest(pc - 1, t)?]);
                    branches = true;
                    continue;
                }
                _ => return None,
            };
            numbers += 1;
            stack.push(fact);
        }
        if stack.len() != 1
            || !stack[0].exact()
            || plan.views.is_empty()
            || tdz.iter().any(|s| !plan.temps.iter().any(|t| t.0 == *s))
        {
            return None;
        }
        plan.code = a.finish(&mut [], &mut []);
        Some(plan)
    }

    pub(super) fn emit(
        &self,
        a: &mut Asm,
        source: &Source<'_>,
        layout: &JitLayout,
        miss: usize,
        poll: usize,
        exit: usize,
    ) {
        let mut views = Views::default();
        for (id, v) in self.views.iter().enumerate() {
            views.access(id, Some(v.slot), 0).unwrap();
        }
        assert!(views.guard(a, source, layout, None, miss));
        for (id, v) in self.views.iter().enumerate() {
            let base = 6 + id as u8;
            a.bytes(&[0x80, 0x78 | base, 24, v.kind as u8]);
            a.jcc(0x85, miss);
            a.bytes(&[0x48, 0x81, 0x78 | base, 16]);
            a.bytes(&v.max.to_le_bytes());
            a.jcc(0x86, miss);
            a.bytes(&[0x48, 0x8b, 0x40 | base << 3 | base, 8]);
        }
        for &(s, _) in &self.temps {
            a.load_byte_r15(i32::from(s) * 16);
            a.bytes(&[0x83, 0xf8, 4]);
            a.jcc(0x87, miss);
        }
        for (slot, r) in [(self.index, 8u8), (self.state, 9), (self.limit, 1)] {
            a.load_byte_r15(i32::from(slot) * 16);
            a.bytes(&[0x83, 0xf8, 4]);
            a.jcc(0x85, miss);
            frame_number(a, 0x10, 0, slot);
            // Exact i32, rejecting fractional values, NaNs and negative zero.
            a.bytes(&[
                0xf2,
                0x40 | ((r >> 3) << 2),
                0x0f,
                0x2c,
                0xc0 | (r & 7) << 3,
            ]);
            a.bytes(&[0xf2, 0x40 | (r >> 3), 0x0f, 0x2a, 0xc0 | (r & 7)]);
            a.bytes(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]);
            a.mem(&[0x49, 0x39], 0x87, i32::from(slot) * 16 + 8);
            a.jcc(0x85, miss);
        }
        // The range facts for both induction and bound assume nonnegative inputs.
        a.bytes(&[0x45, 0x85, 0xc0]);
        a.jcc(0x88, miss);
        a.bytes(&[0x41, 0x39, 0xc8]);
        a.jcc(0x8d, exit);
        a.bytes(&[0x53, 0x41, 0x56]);
        let start = a.label();
        let finish = a.label();
        a.bind(start);
        a.bytes(&self.code);
        rr(a, 0x89, 9, 0);
        a.bytes(&[0x41, 0xff, 0xc0, 0x49, 0x8b, 0x84, 0x24]);
        a.bytes(&(crate::jit::JIT_CTX_INTERRUPT_OFF as u32).to_le_bytes());
        a.bytes(&[0x80, 0x38, 0]);
        a.jcc(0x85, finish);
        a.bytes(&[0x41, 0x39, 0xc8]);
        a.jcc(0x8c, start);
        a.bind(finish);
        a.bytes(&[0x41, 0x5e, 0x5b]);
        for (s, r) in [(self.index, 8u8), (self.state, 9)] {
            a.bytes(&[0xf2, 0x41, 0x0f, 0x2a, 0xc0 | (r & 7)]);
            frame_number(a, 0x11, 0, s);
        }
        for (n, &(s, _)) in self.temps.iter().enumerate() {
            temp(a, n, 0, false);
            a.mem(&[0x41, 0xc6], 0x87, i32::from(s) * 16);
            a.bytes(&[4, 0xf2, 0x0f, 0x2a, 0xc0]);
            frame_number(a, 0x11, 0, s);
        }
        a.bytes(&[0x41, 0x39, 0xc8]);
        a.jcc(0x8c, poll);
        a.jmp(exit);
    }
}
