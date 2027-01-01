//! Unsigned recurrences with indirect stores. All arithmetic has either an
//! exact integer bound in binary64, or a consumer which only needs low bits.
//! Preflight every address before entering. Never reorder loads and stores:
//! two distinct views can cover the same bytes.
use super::{frame_number, views::Views, Asm, Op, Source, UpdKind};
use crate::value::{JitLayout, TaKind};

#[derive(Clone, Copy)]
enum Fact {
    // At most this nonnegative integer. Machine registers keep its low word.
    Range(u64),
    Index,
    Limit,
    Multiple(u32),
    // Strictly below limit * scale. Also covers a remainder by limit.
    Key(u32),
    // A word with unspecified signedness. Only usable by truncating ops.
    Bits,
}

impl Fact {
    fn max(self) -> Option<u64> {
        match self {
            Self::Range(n) => Some(n),
            Self::Index | Self::Limit => Some(i32::MAX as u64),
            Self::Key(_) => Some(u32::MAX as u64),
            _ => None,
        }
    }
    fn scale(self) -> Option<u32> {
        match self {
            Self::Index => Some(1),
            Self::Multiple(n) | Self::Key(n) => Some(n),
            _ => None,
        }
    }
}

// eax, edx, r10d, r11d hold the expression stack. r8d is the induction
// variable, r9d the recurrence, ecx the exclusive upper bound. xmm3 saves
// the optional remainder across statements. No frame spills in the loop.
const STACK: [u8; 4] = [0, 2, 10, 11];
const WORD: u64 = u32::MAX as u64;

struct View {
    slot: u16,
    scale: u32,
}

pub(super) struct Plan {
    index: u16,
    limit: u16,
    state: u16,
    remainder: Option<u16>,
    views: Vec<View>,
    code: Vec<u8>,
}

fn binary(code: &mut Vec<u8>, opcode: u8, dst: u8, src: u8) {
    code.extend([
        0x40 | (src >> 3) << 2 | (dst >> 3),
        opcode,
        0xc0 | (src & 7) << 3 | (dst & 7),
    ]);
}

impl Plan {
    pub(super) fn parse(source: &Source<'_>, head: usize, jump: usize) -> Option<Self> {
        use Fact::*;
        use Op::*;
        let [LoadLocal(index), LoadLocal(limit), Lt, JumpIfFalse(exit), body @ .., UpdateLocal(i, UpdKind::IncDiscard)] =
            &source.jit_ops()[head..jump]
        else {
            return None;
        };
        if i != index
            || index == limit
            || *exit as usize != jump + 1
            || !body.iter().any(|op| matches!(op, Mod))
            || !body.iter().any(|op| matches!(op, SetElemLocalDrop(_)))
        {
            return None;
        }
        let state = body.iter().find_map(|op| {
            if let StoreLocal(s) = op {
                Some(*s)
            } else {
                None
            }
        })?;
        if state == *index || state == *limit {
            return None;
        }
        let mut plan = Self {
            index: *index,
            limit: *limit,
            state,
            remainder: None,
            views: vec![],
            code: vec![],
        };
        let code = &mut plan.code;
        let mut stack: Vec<Fact> = Vec::new();
        let mut updated = false;
        let mut stores = 0;
        let mut pc = 0;
        while pc < body.len() {
            let op = body[pc];

            pc += 1;
            let depth = stack.len();
            let top = || STACK.get(depth).copied();
            let fact = match op {
                LoadLocal(s) => {
                    let reg = top()?;
                    if s == *index {
                        binary(code, 0x89, reg, 8);
                        Index
                    } else if s == *limit {
                        binary(code, 0x89, reg, 1);
                        Limit
                    } else if s == state {
                        binary(code, 0x89, reg, 9);
                        Range(WORD)
                    } else if Some(s) == plan.remainder {
                        code.extend([0x66, 0x40 | (reg >> 3), 0x0f, 0x7e, 0xd8 | (reg & 7)]);
                        Key(1)
                    } else {
                        return None;
                    }
                }
                Const(k) => {
                    let x = f64::from_bits(source.jit_const_num(k)?);
                    if (x as u32 as f64).to_bits() != x.to_bits() {
                        return None;
                    }
                    let n = x as u32;
                    if matches!(body.get(pc), Some(UShr)) {
                        pc += 1;
                        stack.pop()?;
                        let r = STACK[depth - 1];
                        let shift = (n & 31) as u8;
                        if shift != 0 {
                            code.extend([0x40 | (r >> 3), 0xc1, 0xe8 | (r & 7), shift]);
                        }
                        Range(WORD >> shift)
                    } else {
                        let r = top()?;
                        code.extend([0x40 | (r >> 3), 0xb8 | (r & 7)]);
                        code.extend(n.to_le_bytes());
                        Range(n as u64)
                    }
                }
                StoreLocal(s) if depth == 1 => {
                    let value = stack.pop()?;
                    if s == state
                        && !updated
                        && matches!(body[pc - 2], UShr)
                        && value.max()? <= WORD
                    {
                        updated = true;
                        binary(code, 0x89, 9, 0);
                    } else if updated
                        && plan.remainder.is_none()
                        && ![state, *index, *limit].contains(&s)
                        && matches!(value, Key(1))
                    {
                        code.extend([0x66, 0x0f, 0x6e, 0xd8]);
                        plan.remainder = Some(s);
                    } else {
                        return None;
                    }
                    continue;
                }
                Mod if depth == 2
                    && updated
                    && matches!(&body[pc-3..pc], [LoadLocal(s), LoadLocal(n), Mod] if *s==state && n==limit) =>
                {
                    if !matches!(stack.pop()?, Limit) || stack.pop()?.max()? > WORD {
                        return None;
                    }
                    // The loop is nonempty and the dividend is unsigned.
                    code.extend([0x31, 0xd2, 0xf7, 0xf1, 0x89, 0xd0]);
                    Key(1)
                }
                Dup => {
                    let fact = *stack.last()?;
                    binary(code, 0x89, top()?, STACK[depth - 1]);
                    fact
                }
                ToPropKeyLocal(s)
                    if matches!(body.get(pc..),Some([Dup,GetElemLocal(t),..]) if s==*t)
                        && stack.last()?.scale().is_some() =>
                {
                    continue
                }
                GetElemLocal(s) | SetElemLocalDrop(s) => {
                    let write = matches!(op, SetElemLocalDrop(_));
                    if write {
                        stack.pop()?;
                    }
                    let scale = stack.pop()?.scale()?;
                    let id = match plan.views.iter().position(|v| v.slot == s) {
                        Some(id) => {
                            if (plan.views[id].scale > 1) != (scale > 1) {
                                return None;
                            }
                            plan.views[id].scale = plan.views[id].scale.max(scale);
                            id
                        }
                        None if plan.views.len() < 2 => {
                            plan.views.push(View { slot: s, scale });
                            plan.views.len() - 1
                        }
                        _ => return None,
                    };
                    let key = STACK[stack.len()];
                    let reg = STACK[stack.len() + usize::from(write)];
                    // Unit addressing selects a 32-bit view, scaled addressing
                    // selects bytes. Never mix encodings for a single view.
                    let bytes = scale > 1;

                    let rex = 0x40 | ((reg >> 3) << 2) | ((key >> 3) << 1);
                    code.push(rex);
                    match (write, bytes) {
                        (true, true) => code.push(0x88),
                        (true, false) => code.push(0x89),
                        (false, true) => code.extend([0x0f, 0xb6]),
                        (false, false) => code.push(0x8b),
                    }
                    code.extend([
                        4 | (reg & 7) << 3,
                        (if bytes { 0 } else { 0x80 }) | (key & 7) << 3 | (6 + id as u8),
                    ]);
                    if write {
                        stores += 1;
                        continue;
                    }
                    Bits
                }
                Add | Sub | Mul | BitXor | BitAnd | BitOr => {
                    let right = stack.pop()?;
                    let left = stack.pop()?;
                    let (l, r) = (STACK[depth - 2], STACK[depth - 1]);
                    if matches!(op, Mul) {
                        code.extend([
                            0x40 | (l >> 3) << 2 | (r >> 3),
                            0x0f,
                            0xaf,
                            0xc0 | (l & 7) << 3 | (r & 7),
                        ]);
                        match (left, right) {
                            (Index, Range(k))
                                if (2..=256).contains(&k)
                                    && matches!(body.get(pc - 2), Some(Const(_))) =>
                            {
                                Multiple(k as u32)
                            }
                            _ => Range(left.max()?.checked_mul(right.max()?)?),
                        }
                    } else {
                        binary(
                            code,
                            match op {
                                Add => 1,
                                Sub => 0x29,
                                BitXor => 0x31,
                                BitAnd => 0x21,
                                _ => 9,
                            },
                            l,
                            r,
                        );
                        match (op, left, right) {
                            (Add, Multiple(k), Range(max)) if max < k as u64 => Key(k),
                            (Add, _, _) => Range(left.max()?.checked_add(right.max()?)?),
                            (Sub, _, _) if left.max()? <= WORD && right.max()? <= WORD => Bits,
                            _ => Bits,
                        }
                    }
                }
                _ => return None,
            };
            if matches!(fact,Range(m) if m>(1u64<<53)) {
                return None;
            }
            stack.push(fact);
        }
        let scalars = [Some(*index), Some(*limit), Some(state), plan.remainder];
        if !stack.is_empty()
            || stores == 0
            || !updated
            || plan.remainder.is_none()
            || plan.views.iter().any(|v| scalars.contains(&Some(v.slot)))
        {
            return None;
        }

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
        for (i, v) in self.views.iter().enumerate() {
            views.access(i, Some(v.slot), 0).unwrap();
        }
        // Local receivers only, layout validity checked by caller.
        assert!(views.guard(a, source, layout, None, miss));
        let rem = self.remainder.unwrap();
        // A last-use move can clear the temporary. It is defined before
        // every use, so only check that replacing it needs no destructor.
        a.load_byte_r15(i32::from(rem) * 16);
        a.bytes(&[0x83, 0xf8, 4]);
        a.jcc(0x87, miss);
        for s in [self.index, self.limit, self.state] {
            a.load_byte_r15(i32::from(s) * 16);
            a.bytes(&[0x83, 0xf8, 4]);
            a.jcc(0x85, miss);
        }
        for (s, r) in [(self.index, 8u8), (self.limit, 1), (self.state, 9)] {
            frame_number(a, 0x10, 0, s);
            // Convert via i64 then zero-extend the low 32 and compare back.
            let rex = 0x48 | ((r >> 3) << 2);
            a.bytes(&[0xf2, rex, 0x0f, 0x2c, 0xc0 | (r & 7) << 3]);
            binary(&mut a.code, 0x89, r, r);
            a.bytes(&[
                0xf2,
                0x48 | (r >> 3),
                0x0f,
                0x2a,
                0xc8 | (r & 7),
                0x66,
                0x0f,
                0x2e,
                0xc1,
            ]);
            a.jcc(0x8a, miss);
            a.jcc(0x85, miss);
        }
        a.bytes(&[0x85, 0xc9]); // limit <= i32::MAX
        a.jcc(0x88, miss);
        a.bytes(&[0x41, 0x39, 0xc8]);
        a.jcc(0x83, exit);
        for (i, v) in self.views.iter().enumerate() {
            let base = 6 + i as u8;
            if v.scale == 1 {
                let ok = a.label();
                a.bytes(&[0x80, 0x78 | base, 24, TaKind::U32 as u8]);
                a.jcc(0x84, ok);
                a.bytes(&[0x80, 0x78 | base, 24, TaKind::I32 as u8]);
                a.jcc(0x85, miss);
                a.bind(ok);
            } else {
                a.bytes(&[0x80, 0x78 | base, 24, TaKind::U8 as u8]);
                a.jcc(0x85, miss);
            }
            a.bytes(&[0x48, 0x69, 0xc1]);
            a.bytes(&v.scale.to_le_bytes());
            a.bytes(&[0x48, 0x39, 0x40 | base, 16]);
            a.jcc(0x82, miss);
            if v.scale > 1 {
                a.bytes(&[0x48, 0xc1, 0xe8, 32, 0x48, 0x85, 0xc0]);
                a.jcc(0x85, miss);
            }
            a.bytes(&[0x48, 0x8b, 0x40 | base << 3 | base, 8]);
        }
        let start = a.label();
        let finish = a.label();
        a.bind(start);
        a.bytes(&self.code);
        a.bytes(&[0x41, 0xff, 0xc0, 0x49, 0x8b, 0x84, 0x24]);
        a.bytes(&(crate::jit::JIT_CTX_INTERRUPT_OFF as u32).to_le_bytes());
        a.bytes(&[0x80, 0x38, 0]);
        a.jcc(0x85, finish);
        a.bytes(&[0x41, 0x39, 0xc8]);
        a.jcc(0x82, start);
        a.bind(finish);
        a.mem(&[0x41, 0xc6], 0x87, i32::from(rem) * 16);
        a.bytes(&[4]);
        for (s, r) in [(self.index, 8u8), (self.state, 9), (rem, 0)] {
            if r == 0 {
                a.bytes(&[0x66, 0x0f, 0x7e, 0xd8]);
            }
            a.bytes(&[0xf2, 0x48 | (r >> 3), 0x0f, 0x2a, 0xc0 | (r & 7)]);
            frame_number(a, 0x11, 0, s);
        }
        // Re-enter the ordinary latch for the interrupt poll.
        a.bytes(&[0x41, 0x39, 0xc8]);
        a.jcc(0x82, poll);
        a.jmp(exit);
    }
}
