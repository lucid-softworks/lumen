//! Shared by the bytecode interpreter and both native backends. Sample
//! at the latch to warm lookup sites and bound the cost of failed guards.
use super::{Chunk, Env, Interp, Op, UpdKind, Value};
mod record_fold;
mod word_calls;

#[cfg(lumen_jit)]
pub(crate) fn candidate(ops: &[Op]) -> Option<(u16, u8, u8)> {
    use Op::*;
    let [LoadLocal(index), body @ .., last, StoreLocal(_), UpdateLocal(k, UpdKind::IncDiscard)] =
        ops
    else {
        return None;
    };
    if k != index || body.len() > 196 {
        return None;
    }
    match last {
        #[cfg(feature = "embed")]
        Add if body.len() <= 128 && body.iter().any(|op| matches!(op, New(1, _))) => {
            Some((*index, 31, 1))
        }
        Add if body.iter().any(|op| matches!(op, GetElem))
            && body
                .iter()
                .any(|op| matches!(op, CallWithThis(..) | GetPropLocal(..))) =>
        {
            Some((*index, 255, 0))
        }
        CallWithThis(1, _) if body.iter().any(|op| matches!(op, GetMethodElem)) => {
            Some((*index, 63, 0))
        }
        _ => None,
    }
}

pub(crate) fn advance(
    i: &Interp,
    c: &Chunk,
    env: Option<&Env>,
    slots: &mut [Value],
    head: usize,
    jump: usize,
) {
    use Op::*;
    let Some(
        [LoadLocal(index), body @ .., last, StoreLocal(_), UpdateLocal(k, UpdKind::IncDiscard)],
    ) = c.jit_ops().get(head..jump)
    else {
        return;
    };
    if index != k || body.len() > 196 || i.execution_control.is_some() {
        return;
    }
    let Some(Value::Num(n)) = slots.get(*index as usize) else {
        return;
    };
    let n = *n as i32;
    match last {
        #[cfg(feature = "embed")]
        Add if n & 31 == 1
            && body.len() <= 128
            && body.iter().any(|op| matches!(op, New(1, _))) =>
        {
            if let Some(env) = env {
                let _ = super::text_index::reduce(i, c, env, slots, head, jump);
            }
        }
        Add if n & 255 == 0 && body.iter().any(|op| matches!(op, GetElem)) => {
            if let Some(env) = env {
                let _ = record_fold::advance(i, env, c, slots, head, jump);
            }
        }
        CallWithThis(1, _) if n & 63 == 0 => {
            let _ = word_calls::advance(i, c, slots, head, jump);
        }
        _ => {}
    }
}
