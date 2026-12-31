//! Straight-line field initialization inside arbitrary functions. Every
//! store must be a proven creation on the same ordinary receiver. No
//! getter, setter or other JS can run between validation and commit.
use super::{Op, Value, IC_CREATE};
use crate::value::{Exotic, Property};
use std::rc::Rc;

const LIMIT: usize = crate::value::Props::PLAIN_FIELD_LIMIT;

fn store(op: Op) -> Option<(Option<u16>, u32, u32)> {
    match op {
        Op::SetPropThisDrop(name, cache) => Some((None, name, cache)),
        Op::SetPropLocalDrop(slot, name, cache) => Some((Some(slot), name, cache)),
        _ => None,
    }
}

pub(crate) fn candidate(ops: &[Op], pc: usize) -> Option<usize> {
    let (receiver, _, _) = store(*ops.get(pc + 1)?)?;
    let mut n = 0;
    for pair in ops[pc..].as_chunks::<2>().0.iter().take(LIMIT) {
        if !matches!(pair[0], Op::Const(_) | Op::LoadLocal(_) | Op::Undef)
            || !store(pair[1]).is_some_and(|(r, _, _)| r == receiver)
        {
            break;
        }
        n += 1;
    }
    (n >= 2 && pc + 2 * n < ops.len()).then_some(pc + 2 * n)
}

// The emitter passes a range checked by candidate in the executing chunk.
// A zero return leaves all slots, stack entries and properties untouched.
pub(crate) unsafe extern "C" fn enter(raw: *mut crate::jit::JitCtx, pc: u32, n: u32) -> u32 {
    let ctx = unsafe { &*raw };
    if ctx.slots_packed {
        return 0;
    }
    let chunk = unsafe { &*ctx.chunk };
    let ops = &chunk.ops[pc as usize..pc as usize + n as usize * 2];
    let local = |s: u16| unsafe { &*ctx.slots.add(s as usize) };
    let receiver = store(ops[1])
        .unwrap()
        .0
        .map_or_else(|| unsafe { &*ctx.this_raw }, local);
    let Value::Obj(obj) = receiver else { return 0 };
    let mut b = obj.borrow_mut();
    if !b.extensible
        || !b.ic_plain.get()
        || !matches!(b.exotic, Exotic::None)
        || !b.props.can_append_plain_run(n as usize)
    {
        return 0;
    }
    let epoch = crate::value::proto_epoch();
    if epoch == u32::MAX {
        return 0;
    }
    let proto = b.proto.as_ref().map_or(0, |p| Rc::as_ptr(p) as usize);
    let mut shape = b.props.shape();
    let mut fields = [None; LIMIT];
    for (field, pair) in fields.iter_mut().zip(ops.as_chunks::<2>().0) {
        let (_, name, cache) = store(pair[1]).unwrap();
        // A rarer receiver shape can displace the hot transition from
        // the first way. Match the whole chain against live entries.
        let start = cache as usize;
        let transition = |st: super::IcState| {
            (st.depth == IC_CREATE
                && st.recv_shape == shape
                && st.mid_shape == epoch
                && ((u64::from(st.mid2_shape) << 32) | u64::from(st.slot)) as usize == proto)
                .then_some(st.holder_shape)
        };
        let ways = &chunk.caches[start..start + super::PROP_IC_WAYS];
        let Some(next) = ways
            .iter()
            .find_map(|way| transition(way.get()))
            .or_else(|| {
                // Keep the overflow probe off the common monomorphic path.
                unsafe { &*ctx.interp }
                    .creation_candidate(shape, &chunk.names[name as usize], proto)
                    .and_then(transition)
            })
        else {
            return 0;
        };
        let value = match pair[0] {
            Op::Const(k) => &chunk.consts[k as usize],
            Op::LoadLocal(s) => local(s),
            Op::Undef => &Value::Undefined,
            _ => unreachable!(),
        };
        if matches!(value, Value::Empty) {
            return 0;
        }
        shape = next;
        *field = Some((&chunk.names[name as usize], value));
    }
    for (name, value) in fields.into_iter().take(n as usize).flatten() {
        b.props
            .append_proven_plain(name.clone(), Property::plain(value.clone()));
    }
    b.props.finish_proven_plain_shape(shape);
    1
}
