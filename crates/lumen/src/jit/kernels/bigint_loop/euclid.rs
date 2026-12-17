//! Eliminate temporary BigInt allocations in Euclidean remainder loops.
use super::{index, limb, JsBigInt, Op, UpdKind, Value};
use crate::{bytecode::array_destructure::PairReader, jit::JitCtx, value::Exotic};

pub(super) fn slots(ops: &[Op], exit: usize) -> Option<(u16, u16, u16, u32)> {
    let [Op::LoadLocal(b), Op::Const(k), Op::StrictNotEq, Op::JumpIfFalse(end), body @ ..] = ops
    else {
        return None;
    };
    let body = match body {
        [Op::Tdz(t), rest @ ..] if matches!(rest.get(3),Some(Op::StoreLocal(s)) if t==s) => rest,
        _ => body,
    };
    let [Op::LoadLocal(a), Op::LoadLocal(y), Op::Mod, Op::StoreLocal(temp), Op::LoadLocal(z), Op::StoreLocal(lhs), Op::LoadLocal(r), Op::StoreLocal(rhs)] =
        body
    else {
        return None;
    };
    (*end as usize == exit
        && a == lhs
        && b == rhs
        && b == y
        && b == z
        && r == temp
        && a != b
        && a != r
        && b != r)
        .then_some((*a, *b, *r, *k))
}

pub(super) fn run(locals: &mut [Value], (a, b, r, _): (u16, u16, u16, u32)) -> Option<()> {
    let x = limb(&locals[a as usize])?;
    let y = limb(&locals[b as usize])?;
    if y == 0 {
        return None;
    }
    let x = BinaryGcd::new(x, y).finish();
    let zero = Value::BigInt(JsBigInt::zero());
    locals[a as usize] = Value::BigInt(JsBigInt::from_u64(x));
    locals[b as usize] = zero.clone();
    locals[r as usize] = zero;
    Some(())
}

// Binary GCD avoids a chain of dependent integer divisions. Both algorithms
// finish with (gcd,0) and a zero temporary whenever the second input was nonzero.
struct BinaryGcd {
    a: u64,
    b: u64,
    common: u32,
}

impl BinaryGcd {
    #[inline]
    fn new(a: u64, b: u64) -> Self {
        if a == 0 || b == 0 {
            return Self {
                a: a | b,
                b: a | b,
                common: 0,
            };
        }
        Self {
            a: a >> a.trailing_zeros(),
            b: b >> b.trailing_zeros(),
            common: (a | b).trailing_zeros(),
        }
    }

    #[inline]
    fn step(&mut self) {
        // Negation preserves trailing zeros. Start the count without
        // waiting for the absolute difference.
        let shift = self.a.wrapping_sub(self.b).trailing_zeros();
        let delta = self.a.abs_diff(self.b);
        self.a = self.a.min(self.b);
        self.b = delta >> shift;
    }

    #[inline]
    fn finish(mut self) -> u64 {
        while self.a != self.b {
            self.step();
        }
        self.a << self.common
    }
}

// A packed-array reduction can share the iterator protocol proof across
// elements, keeping the reduction and its Euclidean subloop unboxed. All
// guards precede publication, including those for the last pair.
pub(super) unsafe fn reduce(
    ctx: &JitCtx,
    locals: &mut [Value],
    head: usize,
    jump: usize,
) -> Option<()> {
    let chunk = &*ctx.chunk;
    let ops = &chunk.jit_ops()[head..jump];
    let [Op::LoadLocal(i), array, Op::GetProp(key, _), Op::Lt, Op::JumpIfFalse(exit), rest @ ..] =
        ops
    else {
        return None;
    };
    if *exit as usize != jump + 1 || chunk.jit_name(*key) != "length" {
        return None;
    }
    let (rest, decl) = match rest {
        [Op::Tdz(a), Op::Tdz(b), body @ ..] => (body, Some((a, b))),
        _ => (rest, None),
    };
    let [source, Op::LoadLocal(j), Op::GetElem, Op::DestructureArr(2), Op::StoreLocal(b), Op::StoreLocal(a), body @ ..] =
        rest
    else {
        return None;
    };
    if i != j || decl.is_some_and(|p| p != (a, b)) {
        return None;
    }
    let inner = jump - body.len();
    let back = body
        .iter()
        .position(|op| matches!(op, Op::Jump(p) if *p as usize==inner))?;
    let (x, y, r, k) = slots(&body[..back], inner + back + 1)?;
    if x != *a || y != *b || limb(chunk.graph_const(k))? != 0 {
        return None;
    }
    let (fold, step) = match &body[back + 1..] {
        [fold @ .., Op::UpdateLocal(s, UpdKind::IncDiscard)] if s == i => (fold, 1),
        [fold @ .., Op::LoadLocal(s), Op::Const(k), Op::Add, Op::StoreLocal(t)]
            if s == i && t == i =>
        {
            (fold, index(chunk.graph_const(*k))?)
        }
        _ => return None,
    };
    let [Op::LoadLocal(sum), scale @ .., Op::LoadLocal(value), combine, Op::StoreLocal(dst)] = fold
    else {
        return None;
    };
    if sum != dst || value != a || step == 0 {
        return None;
    }
    let factor = match scale {
        [] => 1,
        [Op::Const(c), Op::Mul] => limb(chunk.graph_const(*c))?,
        _ => return None,
    };
    let modified = [*i, *sum, *a, *b, r];
    for (n, s) in modified.iter().enumerate() {
        if modified[..n].contains(s) {
            return None;
        }
    }
    let array = match (array, source) {
        (Op::LoadName(n, cache), Op::LoadName(m, _)) if n == m => super::name(ctx, *cache)?,
        (Op::LoadLocal(s), Op::LoadLocal(t)) if s == t && !modified.contains(s) => {
            locals[*s as usize].clone()
        }
        _ => return None,
    };
    let Value::Obj(array) = array else {
        return None;
    };
    let object = array.try_borrow().ok()?;
    if !matches!(object.exotic, Exotic::Array) || !object.ic_plain.get() {
        return None;
    }
    let length = object.props.length_property()?;
    if length.accessor() {
        return None;
    }
    let end = index(&length.value())?;
    let mut pos = index(&locals[*i as usize])?;
    if pos >= end || (end - pos) / step > 65536 {
        return None;
    }
    let reader = PairReader::new(&*ctx.interp)?;
    let mut total = limb(&locals[*sum as usize])?;
    let mut used_temp = false;
    let mut read = |pos| {
        let p = object.props.get_index(pos)?;
        if p.accessor() {
            return None;
        }
        let [left, right] = reader.read(&p.value())?;
        let (u, v) = (limb(&left)?, limb(&right)?);
        used_temp |= v != 0;
        Some(BinaryGcd::new(u, v))
    };
    let fold = |total: u64, value| {
        let scaled = total.checked_mul(factor)?;
        match combine {
            Op::Add => scaled.checked_add(value),
            Op::BitXor => Some(scaled ^ value),
            Op::Mul => scaled.checked_mul(value),
            _ => None,
        }
    };
    let mut last;
    loop {
        let mut first = read(pos)?;
        pos = pos.checked_add(step)?;
        if pos >= end {
            last = first.finish();
            total = fold(total, last)?;
            break;
        }
        // Run two independent dependency chains together, preserving fold order.
        let mut second = read(pos)?;
        while first.a != first.b && second.a != second.b {
            first.step();
            second.step();
        }
        last = second.finish();
        total = fold(fold(total, first.finish())?, last)?;
        pos = pos.checked_add(step)?;
        if pos >= end {
            break;
        }
    }
    locals[*sum as usize] = Value::BigInt(JsBigInt::from_u64(total));
    locals[*i as usize] = Value::Num(pos as f64);
    locals[*a as usize] = Value::BigInt(JsBigInt::from_u64(last));
    let zero = Value::BigInt(JsBigInt::zero());
    locals[*b as usize] = zero.clone();
    if used_temp {
        locals[r as usize] = zero;
    }
    Some(())
}
