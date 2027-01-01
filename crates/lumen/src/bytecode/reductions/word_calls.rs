//! Turn a small table of proven pure unary integer methods into word
//! operations for a counted loop. Recheck every target and receiver field
//! on entry. A conditional update ends the interval *before* that iteration:
//! the ordinary body executes it and subsequent entry sees the new table.
use super::{Chunk, Op, UpdKind};
use crate::{
    interpreter::{Interp, MAX_EVAL_DEPTH},
    value::{Callable, Exotic, Object, Value},
};
use std::rc::Rc;

fn word(n: f64) -> Option<i32> {
    let x = n as i32;
    (n.to_bits() == (x as f64).to_bits()).then_some(x)
}
fn literal(c: &Chunk, k: u32) -> Option<i32> {
    word(f64::from_bits(c.jit_const_num(k)?))
}

// Each entry maps x to (x ^ flip) + offset modulo 2^32. The source
// arithmetic is exact in binary64 before its explicit integer coercion.
#[derive(Clone, Copy, Default)]
struct Transform {
    flip: i32,
    offset: i32,
}

fn transform(i: &Interp, table: &Object, k: u32) -> Option<Transform> {
    use Op::*;
    let entry = table.props.get_index(k)?;
    if entry.accessor() {
        return None;
    }
    let Value::Obj(f) = entry.value() else {
        return None;
    };
    let address = Rc::as_ptr(&f) as usize;
    if i.class_info.contains_key(&address) || !i.ordinary_get_ptr(address) {
        return None;
    }
    let obj = f.try_borrow().ok()?;
    let Callable::User(user) = &obj.call else {
        return None;
    };
    let func = &user.func;
    if func.is_generator || func.is_async || func.is_arrow {
        return None;
    }
    let c = func.code.get()?.as_ref()?;
    if c.n_params() != 1 || !c.simple_params() {
        return None;
    }
    let [lhs, rhs, op, rest @ ..] = c.jit_ops() else {
        return None;
    };
    let (constant, reverse) = match (lhs, rhs) {
        (LoadLocal(0), v) => (v, false),
        (v, LoadLocal(0)) => (v, true),
        _ => return None,
    };
    let constant = match constant {
        GetPropThis(n, _) => {
            let p = table.props.get(c.jit_name(*n))?;
            if p.accessor() {
                return None;
            }
            word(p.value().as_num_opt()?)?
        }
        Const(k) => literal(c, *k)?,
        _ => return None,
    };
    match rest {
        [Const(z), BitOr, Return, ReturnUndef] if literal(c, *z)? == 0 => {}
        [Return, ReturnUndef] if matches!(op, BitXor) => {}
        _ => return None,
    }
    let (flip, offset) = match op {
        Add => (0, constant),
        Sub if reverse => (-1, constant.wrapping_add(1)),
        Sub => (0, constant.wrapping_neg()),
        BitXor => (constant, 0),
        _ => return None,
    };
    Some(Transform { flip, offset })
}

#[derive(Clone, Copy)]
enum Expr {
    Index,
    State,
    Sum,
    Difference,
    Xor,
}
impl Expr {
    fn parse(ops: &[Op], s: u16, i: u16) -> Option<Self> {
        use Op::*;
        match ops {
            [LoadLocal(x)] if *x == s => Some(Self::State),
            [LoadLocal(x)] if *x == i => Some(Self::Index),
            [LoadLocal(x), LoadLocal(y), op] if (*x, *y) == (s, i) || (*x, *y) == (i, s) => {
                match op {
                    Add => Some(Self::Sum),
                    BitXor => Some(Self::Xor),
                    Sub if *x == s => Some(Self::Difference),
                    _ => None,
                }
            }
            _ => None,
        }
    }
    #[inline]
    fn get(self, s: i32, i: i32) -> i32 {
        match self {
            Self::Index => i,
            Self::State => s,
            Self::Sum => s.wrapping_add(i),
            Self::Difference => s.wrapping_sub(i),
            Self::Xor => s ^ i,
        }
    }
}

pub(super) fn advance(
    interp: &Interp,
    c: &Chunk,
    slots: &mut [Value],
    head: usize,
    jump: usize,
) -> Option<()> {
    use Op::*;
    let [LoadLocal(index), LoadLocal(limit), Lt, JumpIfFalse(exit), mut_body @ .., CallWithThis(1, _), StoreLocal(state), UpdateLocal(counter, UpdKind::IncDiscard)] =
        c.jit_ops().get(head..jump)?
    else {
        return None;
    };
    if index != counter
        || index == state
        || state == limit
        || limit == index
        || *exit as usize != jump + 1
        || interp.multi_realm()
        || interp.depth + 1 >= MAX_EVAL_DEPTH
        || interp.constructing
    {
        return None;
    }
    let number = |s: u16| word(slots.get(s as usize)?.as_num_opt()?);
    let mut at = number(*index)?;
    let mut acc = number(*state)?;
    let mut end = number(*limit)?;
    if end <= at {
        return None;
    }
    let mut body = mut_body;
    if let [LoadLocal(i), rest @ ..] = body {
        if i == index {
            let (stop, target, prefix) = match rest {
                [Const(k), StrictEq, JumpIfFalse(t), ..] => (literal(c, *k)?, *t, 4),
                [LoadLocal(s), Const(k), Shr, StrictEq, JumpIfFalse(t), ..]
                    if s != index && s != state =>
                {
                    (number(*s)? >> (literal(c, *k)? & 31), *t, 6)
                }
                _ => return None,
            };
            let skip = (target as usize).checked_sub(head + 4)?;
            if skip < prefix {
                return None;
            }
            if stop >= at {
                end = end.min(stop);
            }
            body = body.get(skip..)?;
        }
    }
    let [LoadLocal(receiver), rest @ ..] = body else {
        return None;
    };
    let call = rest.iter().position(|o| matches!(o, GetMethodElem))?;
    let [key @ .., Const(k), BitAnd] = &rest[..call] else {
        return None;
    };
    let mask = usize::try_from(literal(c, *k)?).ok()?;
    if mask >= 64 || at >= end {
        return None;
    }
    let arg = Expr::parse(&rest[call + 1..], *state, *index)?;
    let key = Expr::parse(key, *state, *index)?;
    let mut table = [Transform::default(); 64];
    {
        let o = slots.get(*receiver as usize)?.as_obj()?;
        if !interp.ordinary_get_ptr(Rc::as_ptr(o) as usize) {
            return None;
        }
        let array = o.try_borrow().ok()?;
        if !array.ic_plain.get() || !matches!(array.exotic, Exotic::Array) {
            return None;
        }
        for (k, item) in table[..=mask].iter_mut().enumerate() {
            if k & !mask == 0 {
                *item = transform(interp, &array, k as u32)?;
            }
        }
    }
    while at < end && !interp.is_interrupted() {
        let next = end.min(at.saturating_add(256));
        while at < next {
            let op = table[key.get(acc, at) as usize & mask];
            acc = (arg.get(acc, at) ^ op.flip).wrapping_add(op.offset);
            at += 1;
        }
    }
    slots[*index as usize] = Value::Num(at as f64);
    slots[*state as usize] = Value::Num(acc as f64);
    Some(())
}
