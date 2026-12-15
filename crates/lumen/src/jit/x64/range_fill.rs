//! Propagate an induction variable's interval through forward branches.
//! A path with invariant reads and one contiguous append can commit its
//! entire interval. Resume ordinary execution at the first unproven index.
use super::{Asm, Op, Source, UpdKind};
use crate::{
    interpreter::Interp,
    jit::JitCtx,
    value::{Exotic, Property, Value},
};
use std::rc::Rc;

#[cfg(test)]
thread_local! {static FILLED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };}

pub(super) fn emit(a: &mut Asm, source: &Source<'_>, head: usize, jump: usize) -> bool {
    let ops = source.jit_ops();
    let Some(
        [Op::LoadLocal(i), Op::Const(_) | Op::LoadLocal(_), Op::Lt | Op::Le, Op::JumpIfFalse(_), body @ .., Op::UpdateLocal(j, UpdKind::IncDiscard)],
    ) = ops.get(head..jump)
    else {
        return false;
    };
    if i != j
        || !matches!(ops.get(jump),Some(Op::Jump(t)) if *t as usize == head)
        || !body
            .iter()
            .any(|op| matches!(op, Op::SetElemDrop | Op::SetElemLocalDrop(_)))
        || !body.iter().any(|op| matches!(op, Op::JumpIfFalse(_)))
    {
        return false;
    }
    a.bytes(&[0x4c, 0x89, 0xe7, 0xbe]); // rdi = context, esi = header
    a.bytes(&(head as u32).to_le_bytes());
    a.bytes(&[0xba]);
    a.bytes(&(jump as u32).to_le_bytes());
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(run as *const () as usize).to_le_bytes());
    a.bytes(&[0xff, 0xd0]);
    true
}

// Only ordinary named data properties can be invariant across the
// append. No holder in this chain can itself be the destination array.
fn field(interp: &Interp, receiver: &Value, name: &str) -> Option<Value> {
    if crate::value::canonical_index(name).is_some() {
        return None;
    }
    let Value::Obj(mut obj) = receiver.clone() else {
        return None;
    };
    for _ in 0..4 {
        if !interp.ordinary_get_ptr(Rc::as_ptr(&obj) as usize) {
            return None;
        }
        let next = {
            let b = obj.try_borrow().ok()?;
            if !b.ic_plain.get() || !matches!(b.exotic, Exotic::None) {
                return None;
            }
            if let Some(p) = b.props.get(name) {
                return (!p.accessor()).then(|| p.value());
            }
            b.proto.clone()?
        };
        obj = next;
    }
    None
}

enum Input {
    Counter,
    Invariant(Value),
}
impl Input {
    fn value(self) -> Option<Value> {
        match self {
            Self::Invariant(v) if !matches!(v, Value::Empty) => Some(v),
            _ => None,
        }
    }
}

unsafe extern "C" fn run(ctx: &JitCtx, head: u32, jump: u32) {
    if ctx.slots_packed || ctx.opstat_enabled {
        return;
    }
    let chunk = &*ctx.chunk;
    let ops = chunk.jit_ops();
    let head = head as usize;
    let update = jump as usize - 1;
    let Op::LoadLocal(index) = ops[head] else {
        return;
    };
    let counter = ctx.slots.add(index as usize);
    let Value::Num(n) = *counter else { return };
    let mut start = n as usize;
    if start as f64 != n || start >= crate::interpreter::MAX_ARRAY_OP_LEN {
        return;
    }
    let interp = &*ctx.interp;
    let slot = |s: u16| (&*ctx.slots.add(s as usize)).clone();
    let mut stack = Vec::with_capacity(6);
    // Limit work for long chains of short intervals. An ordinary back
    // edge bypasses this probe after either partial progress or a miss.
    for _ in 0..64 {
        let mut end = crate::interpreter::MAX_ARRAY_OP_LEN;
        let mut pc = head;
        let mut store = None;
        for _ in 0..128 {
            if pc == update {
                break;
            }
            if pc > update {
                return;
            }
            let op = ops[pc];
            pc += 1;
            let mut branch = |target: u32| {
                if (target as usize) < pc || (target as usize) > update {
                    return false;
                }
                pc = target as usize;
                true
            };
            use Input::{Counter, Invariant};
            match op {
                Op::LoadLocal(s) if s == index => stack.push(Counter),
                Op::LoadLocal(s) => {
                    let v = slot(s);
                    if matches!(v, Value::Empty) {
                        return;
                    }
                    stack.push(Invariant(v));
                }
                Op::Const(k) => {
                    let Some(bits) = chunk.jit_const_num(k) else {
                        return;
                    };
                    stack.push(Invariant(Value::Num(f64::from_bits(bits))));
                }
                Op::GetPropThis(key, _) | Op::GetPropLocal(_, key, _) => {
                    let recv = if let Op::GetPropLocal(s, ..) = op {
                        if s == index {
                            return;
                        }
                        slot(s)
                    } else {
                        (*ctx.this_raw).clone()
                    };
                    let Some(v) = field(interp, &recv, chunk.jit_name(key)) else {
                        return;
                    };
                    stack.push(Invariant(v));
                }
                Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                    let Some(Invariant(Value::Num(k))) = stack.pop() else {
                        return;
                    };
                    let Some(Counter) = stack.pop() else { return };
                    if !k.is_finite() {
                        return;
                    }
                    let boundary = if matches!(op, Op::Le | Op::Gt) {
                        k.floor() + 1.0
                    } else {
                        k.ceil()
                    };
                    let lower = (start as f64) < boundary;
                    if lower {
                        end = end.min(boundary as usize);
                    }
                    stack.push(Invariant(Value::Bool(
                        lower == matches!(op, Op::Le | Op::Lt),
                    )));
                }
                Op::JumpIfFalse(target)
                | Op::JumpIfFalsePeek(target)
                | Op::JumpIfTruePeek(target) => {
                    let Some(Invariant(Value::Bool(flag))) = stack.last() else {
                        return;
                    };
                    let take = *flag == matches!(op, Op::JumpIfTruePeek(_));
                    if matches!(op, Op::JumpIfFalse(_)) {
                        stack.pop();
                    }
                    if take && !branch(target) {
                        return;
                    }
                }
                Op::Jump(target) => {
                    if !branch(target) {
                        return;
                    }
                }
                Op::Not => {
                    let Some(Invariant(Value::Bool(flag))) = stack.pop() else {
                        return;
                    };
                    stack.push(Invariant(Value::Bool(!flag)));
                }
                Op::Pop => {
                    if stack.pop().is_none() {
                        return;
                    }
                }
                Op::SetElemDrop | Op::SetElemLocalDrop(_) if store.is_none() => {
                    let Some(v) = stack.pop().and_then(Input::value) else {
                        return;
                    };
                    let Some(Counter) = stack.pop() else { return };
                    let dest = if let Op::SetElemLocalDrop(s) = op {
                        if s == index {
                            return;
                        }
                        slot(s)
                    } else {
                        let Some(obj) = stack.pop().and_then(Input::value) else {
                            return;
                        };
                        obj
                    };
                    let Value::Obj(obj) = dest else { return };
                    store = Some((obj, v));
                }
                _ => return,
            }
        }
        let Some((obj, v)) = store else { return };
        if pc != update
            || !stack.is_empty()
            || end <= start
            || !interp.array_prototypes_unshadowed()
        {
            return;
        }
        let Ok(mut array) = obj.try_borrow_mut() else {
            return;
        };
        if !array.ic_plain.get()
            || !matches!(array.exotic, Exotic::Array)
            || !array.extensible
            || !matches!(&array.proto,Some(p) if Rc::ptr_eq(p,&interp.array_proto))
            || array
                .props
                .extend_packed_at(
                    Some(start),
                    std::iter::repeat_n(Property::plain(v), end - start),
                )
                .is_none()
        {
            return;
        }
        #[cfg(test)]
        FILLED.set(FILLED.get() + end - start);
        *counter = Value::Num(end as f64);
        start = end;
    }
}

#[test]
fn commits_only_proven_intervals() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut e = Engine::new();
    e.set_tier(Tier::Jit);
    e.set_tier_threshold(0);
    FILLED.set(0);
    let result = e
        .eval(
            r#"
        function fill(n) {
            var i=0;
            for(; i<n; i++) {
                if(i<177.5) this.out[i]=this.a;
                else if(i<=300) this.out[i]=this.flag?this.b:this.a;
                else this.out[i]=this.c;
            }
            return i;
        }
        let proto={a:{},b:function(){},fill};
        let x=Object.create(proto);
        x.out=[]; x.flag=true;
        let reads=0;
        Object.defineProperty(x,'c',{get(){
            if(this.out.length!==301+reads++) throw 'order';
            return this.out;
        }});
        if(x.fill(412)!==412 || reads!==111 || x.out.length!==412 ||
            x.out[177]!==proto.a || x.out[178]!==proto.b || x.out[300]!==proto.b ||
            x.out[301]!==x.out) throw 'identity';
        'passed'
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result, Completion::Value(s) if s=="passed"));
    assert_eq!(FILLED.get(), 301);
}
