//! Elide array iterator allocations while preserving the original protocol on escape.
use crate::{
    interpreter::Interp,
    value::{Exotic, Value},
};
use std::rc::Rc;

const ENABLED_NEXT: &str = "%ArrayIteratorStepIntrinsic%";

/// Independent realm-time selection; Array destructuring may be disabled separately.
pub(crate) fn install(i: &mut Interp) {
    if std::env::var_os("LUMEN_NO_ARRAY_ITERATOR_STEP").is_none() {
        if let Some(next) = super::array_destructure::original_next(i).cloned() {
            i.extra_protos.insert(ENABLED_NEXT, next);
        }
    }
}

// GetIterator requires an object. A number in its private slot therefore
// unambiguously encodes the next index, with the array rooted in the adjacent
// slot. Only the realm's original values and next can create this state.
// Neither exposes the iterator to JS until IteratorClose.
pub(super) fn start(
    chunk: &super::Chunk,
    i: &mut Interp,
    input: Value,
) -> Result<(Value, Value), crate::interpreter::Abrupt> {
    // Opt-in iterator feedback observes the native exhaustion call.
    if chunk.iterator_entry_feedback.is_some() {
        return i.get_iterator(&input);
    }
    start_loop(i, input)
}

pub(crate) fn start_loop(
    i: &mut Interp,
    input: Value,
) -> Result<(Value, Value), crate::interpreter::Abrupt> {
    if can_defer(i, &input).is_some() {
        return Ok((Value::Num(0.0), input));
    }
    i.get_iterator(&input)
}

fn can_defer(i: &Interp, input: &Value) -> Option<()> {
    use super::array_destructure::{original_values, plain_lookup};
    let array = input.as_obj()?;
    if i.depth + 1 >= crate::interpreter::MAX_EVAL_DEPTH
        || !matches!(array.borrow().exotic, Exotic::Array)
        || !i.ordinary_get_ptr(Rc::as_ptr(array) as usize)
    {
        return None;
    }
    let key = crate::builtins::well_known_key(i, "iterator")?;
    let method = plain_lookup(array, &key)??;
    if !Rc::ptr_eq(method.as_obj()?, original_values(i)?) {
        return None;
    }
    let proto = i.extra_protos.get("%ArrayIteratorPrototype%")?;
    let next = plain_lookup(proto, "next")??;
    Rc::ptr_eq(next.as_obj()?, i.extra_protos.get(ENABLED_NEXT)?).then_some(())
}

pub(crate) fn for_close(i: &Interp, slots: &[Value], slot: u16) -> Value {
    let s = slot as usize;
    match slots[s] {
        Value::Num(index) => {
            crate::builtins::make_array_iterator_at(i, slots[s + 1].clone(), 0, index as u32)
        }
        ref iterator => iterator.clone(),
    }
}

// Outer None requests the protocol path. Inner None signals exhaustion.
pub(crate) fn step(i: &Interp, slots: &mut [Value], it: u16, next: u16) -> Option<Option<Value>> {
    let (s, n) = (it as usize, next as usize);
    if !matches!(slots[s], Value::Num(_)) {
        return try_yield(i, &slots[s], &slots[n]).map(Some);
    }
    if let Some(result) = deferred_step(slots, it, next) {
        return Some(result);
    }
    // A hole or getter can run arbitrary JS. Resume at this index with
    // the captured intrinsic, even if the body has replaced prototype.next.
    slots[s] = for_close(i, slots, it);
    slots[n] = Value::Obj(i.extra_protos[ENABLED_NEXT].clone());
    None
}

/// Dedicated helper for wide JIT frames. On a miss the original opcode
/// still owns both slots and performs all iterator protocol operations.
///
/// # Safety
/// Same stack and frame requirements as `jit_exec`. IterStepL reserves
/// two output slots for the value and the continue flag.
pub(crate) unsafe extern "C" fn jit_step(
    ctx: *mut crate::jit::JitCtx,
    pc: u32,
    sp: *mut Value,
) -> crate::jit::SpFlag {
    let frame = unsafe { &mut *ctx };
    if !frame.slots_packed && !frame.opstat_enabled {
        let chunk = unsafe { &*frame.chunk };
        let super::Op::IterStepL(it, next) = chunk.ops[pc as usize] else {
            unreachable!("expected iterator step")
        };
        let slots = unsafe { std::slice::from_raw_parts_mut(frame.slots, frame.n_slots) };
        if let Some(value) = deferred_step(slots, it, next) {
            // This path cannot call JS, throw or collect. Preserve inline
            // frame location tracking just as the generic helper does.
            unsafe { chunk.record_jit_inline_location(frame, pc as usize) };
            let more = value.is_some();
            unsafe {
                sp.write(value.unwrap_or(Value::Undefined));
                sp.add(1).write(Value::Bool(more));
                return crate::jit::SpFlag {
                    sp: sp.add(2),
                    flag: 0,
                };
            }
        }
    }
    unsafe { super::jit_exec(ctx, pc, sp) }
}

/// The iterator and array are both rooted in the frame. A miss leaves
/// both slots untouched for the full protocol, including IteratorClose.
#[inline(always)]
fn deferred_step(slots: &mut [Value], it: u16, next: u16) -> Option<Option<Value>> {
    let (s, n) = (it as usize, next as usize);
    let Value::Num(index) = slots[s] else {
        return None;
    };
    debug_assert_eq!(s + 1, n);
    let array = slots[n].as_obj().expect("deferred array");
    let result = own_array_step(array, index as u32)?;
    if result.is_some() {
        slots[s] = Value::Num(index + 1.0);
        #[cfg(test)]
        SUCCESSES.with(|n| n.set(n.get() + 1));
    } else {
        slots[n] = Value::Undefined;
    }
    Some(result)
}

/// Some is a yielded owned value, including Undefined. None has no visible effects:
/// execute the original iterator_step. Exhaustion deliberately remains on that path.
fn try_yield(i: &Interp, iterator: &Value, captured_next: &Value) -> Option<Value> {
    let expected = i.extra_protos.get(ENABLED_NEXT)?;
    if !matches!(captured_next, Value::Obj(actual) if Rc::ptr_eq(actual, expected)) {
        return None;
    }
    let Value::Obj(object) = iterator else {
        return None;
    };
    let (target, index) = {
        let b = object.borrow();
        if !matches!(b.exotic, Exotic::None) || !b.ic_plain.get() {
            return None;
        }
        let kind = b.props.get("__ai_kind")?;
        if kind.accessor() || !matches!(kind.value(), Value::Num(0.0)) {
            return None;
        }
        let p = b.props.get("__ai_index")?;
        if p.accessor() || !p.writable() {
            return None;
        }
        let Value::Num(index) = p.value() else {
            return None;
        };
        if !index.is_finite() || index < 0.0 || index.fract() != 0.0 || index >= u32::MAX as f64 {
            return None;
        }
        let p = b.props.get("__ai_target")?;
        if p.accessor() {
            return None;
        }
        let Value::Obj(target) = p.value() else {
            return None;
        };
        (target, index as u32)
    };
    let value = own_array_step(&target, index)??;
    // All preflight is pure; no user code or GC occurred. Recheck on the mutable
    // borrow anyway, and never fall back after replacing this Number with Number.
    {
        let mut b = object.borrow_mut();
        if !matches!(b.exotic, Exotic::None) || !b.ic_plain.get() {
            return None;
        }
        let p = b.props.get_mut("__ai_index")?;
        if p.accessor() || !p.writable() || !matches!(p.value(), Value::Num(_)) {
            return None;
        }
        p.set_value(Value::Num(f64::from(index) + 1.0));
    }
    #[cfg(test)]
    SUCCESSES.with(|n| n.set(n.get() + 1));
    Some(value)
}

#[inline(always)]
fn own_array_step(target: &crate::value::Gc, index: u32) -> Option<Option<Value>> {
    let b = target.borrow();
    if !matches!(b.exotic, Exotic::Array) || !b.ic_plain.get() {
        return None;
    }
    // An Array exotic cannot have an own index at or beyond its length.
    // Probe live storage first, so only misses need to distinguish a hole
    // (resume the full protocol) from exhaustion. Accessors also resume.
    if let Some(element) = b.props.get_index(index) {
        if element.accessor() || element.is_hole() {
            return None;
        }
        return Some(Some(element.value()));
    }
    let length = b.props.length_property()?;
    if length.accessor() {
        return None;
    }
    // Non-number packed tags are NaNs and fail the exact u32 round trip.
    let length = f64::from_bits(length.packed_bits());
    (f64::from(length as u32) == length && f64::from(index) >= length).then_some(None)
}

#[cfg(test)]
thread_local! { static SUCCESSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    fn check(source: &str, hits: usize) {
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            super::SUCCESSES.with(|n| n.set(0));
            let source = format!("function assert(v){{if(!v)throw new Error('iterator yielded step');}} {source}; 'passed'");
            match engine.eval(&source, false).unwrap() {
                Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
            let expected = if std::env::var_os("LUMEN_NO_ARRAY_ITERATOR_STEP").is_some() {
                0
            } else {
                hits
            };
            assert_eq!(
                super::SUCCESSES.with(|n| n.get()),
                expected,
                "{tier:?}: yielded successes"
            );
        }
    }

    #[test]
    fn deferred_close_exposes_the_correct_position_even_after_nested_loops() {
        check(
            r#"
            var proto=Object.getPrototypeOf([].values()), next=proto.next, log='';
            function scan(a,b,fail) {
                outer: for(var x of a) {
                    for(var y of b) {
                        proto.return=function(){log+=next.call(this).value;return {};};
                        if(fail)throw 'body';
                        break outer;
                    }
                }
            }
            scan([1,2],[3,4],false);
            var error;try{scan([5,6],[7,8],true);}catch(e){error=e;}
            delete proto.return;
            assert(log==='4286'&&error==='body');
        "#,
            4,
        );
    }

    #[test]
    fn close_after_getter_fallback_uses_the_advanced_iterator() {
        check(
            r#"
            var proto=Object.getPrototypeOf([].values()), next=proto.next;
            var reads=0, closed=0, remaining;
            function scan(a) {
                for (const row of a) {
                    if (row === 1) {
                        Object.defineProperty(a, 1, {get(){reads++;return 2;}});
                        proto.next=function(){throw 'replacement';};
                        proto.return=function(){closed++;remaining=next.call(this).value;return {};};
                    } else break;
                }
            }
            scan([1,0,3]);
            proto.next=next;
            delete proto.return;
            assert(reads===1 && closed===1 && remaining===3);
        "#,
            1,
        );
    }

    #[test]
    fn deferred_getter_resumes_with_the_original_next() {
        check(
            r#"
            var proto=Object.getPrototypeOf([].values()),next=proto.next,reads=0;
            function scan(a){var sum=0;for(var x of a){
                sum+=x;
                if(x===1){
                    proto.next=function(){throw 'replacement';};
                    Object.defineProperty(a,1,{get:function(){reads++;return 2;}});
                }
            }return sum;}
            assert(scan([1,0,3])===6&&reads===1);
            proto.next=next;
        "#,
            2,
        );
    }

    #[test]
    fn dense_values_keep_captured_next_after_prototype_replacement() {
        check(
            r#"
            var proto=Object.getPrototypeOf([].values()),saved=proto.next,custom=0;
            function scan(a){var sum=0;for(var x of a){
                sum+=x;proto.next=function(){custom++;return {done:true};};
            }return sum;}
            assert(scan([1,2,3])===6&&custom===0);proto.next=saved;
        "#,
            3,
        );
    }

    #[test]
    fn body_growth_shrink_holes_and_proxy_use_each_steps_live_state() {
        check(
            r#"
            function changing(a){var sum=0;for(var x of a){sum+=x;if(x===1)a.push(4);if(x===2)a.length=2;}return sum;}
            assert(changing([1,2,3])===3);
            function sum(a){var total=0;for(var x of a)total+=x;return total;}
            var a=[,2],reads=0,parent=Object.create(Array.prototype);
            Object.defineProperty(parent,'0',{get:function(){reads++;return 5;}});Object.setPrototypeOf(a,parent);
            assert(sum(a)===7&&reads===1);
            var traps=0,proxy=new Proxy([3,4],{get:function(t,k){traps++;return t[k];}});
            assert(sum(proxy)===7&&traps>0);
        "#,
            3,
        );
    }

    #[test]
    fn close_and_abort_observe_real_iterator_and_new_return_method() {
        check(
            r#"
            var iter,source,closed=0,seen;
            function scan(fail){for(var x of source){
                iter.return=function(){closed++;seen=this;return {};};
                if(fail)throw 'original';break;
            }}
            iter=[1,2].values();source={ [Symbol.iterator]:function(){return iter;} };
            scan(false);assert(closed===1&&seen===iter&&iter.__ai_index===1);
            iter=[3,4].values();var error='';try{scan(true);}catch(e){error=e;}
            assert(error==='original'&&closed===2&&seen===iter&&iter.__ai_index===1);
        "#,
            2,
        );
    }

    #[test]
    fn readonly_state_and_length_getter_fallback_do_not_replay_steps() {
        check(
            r#"
            var iter=[1,2,3].values(),source={ [Symbol.iterator]:function(){return iter;} };
            function scan(a){var sum=0,n=0;for(var x of a){
                sum+=x;n++;if(n===1)Object.defineProperty(iter,'__ai_index',{writable:false});if(n===2)break;
            }return sum;}
            assert(scan(source)===3&&iter.__ai_index===1);
            var lengths=0,target={0:7,get length(){lengths++;return 1;}};
            iter=Array.prototype.values.call(target);
            function drain(a){var sum=0;for(var x of a)sum+=x;return sum;}
            assert(drain(source)===7&&lengths===2);
        "#,
            1,
        );
    }

    #[test]
    fn undefined_yields_and_aliased_objects_survive_gc_before_exhaustion() {
        check(
            r#"
            function scan(a){var count=0,seen;for(var x of a){
                count++;$262.gc();
                if(count===1)assert(x===undefined);
                else if(count===2){seen=x;assert(x.value===9);}
                else assert(x===seen&&x.value===9);
            }return count;}
            var object={value:9};assert(scan([undefined,object,object])===3);
        "#,
            3,
        );
    }

    #[test]
    fn body_installed_element_getter_falls_back_once_then_resumes_fast_steps() {
        check(
            r#"
            var reads=0;
            function scan(a){var sum=0;for(var x of a){
                sum+=x;if(x===1)Object.defineProperty(a,'1',{get:function(){reads++;$262.gc();return 2;},configurable:true});
            }return sum;}
            assert(scan([1,2,3,4])===10&&reads===1);
        "#,
            3,
        );
    }

    #[test]
    fn foreign_intrinsic_captured_next_uses_the_checked_path() {
        check(
            r#"
            var other=$262.createRealm().global;
            var foreignNext=other.eval('Object.getPrototypeOf([].values()).next');
            var localNext=Object.getPrototypeOf([].values()).next;assert(foreignNext!==localNext);
            var iterator=[3,4].values();iterator.next=foreignNext;
            var source={ [Symbol.iterator]:function(){return iterator;} };
            function scan(a){var sum=0;for(var x of a)sum+=x;return sum;}
            assert(scan(source)===7&&iterator.__ai_index===2);
        "#,
            0,
        );
    }

    #[test]
    fn configurable_index_setter_runs_once_then_data_state_resumes_fast() {
        check(
            r#"
            var originalNext=Object.getPrototypeOf([].values()).next;
            var iterator={__ai_kind:0,__ai_index:0,__ai_target:[1,2,3],next:originalNext};
            var source={ [Symbol.iterator]:function(){return iterator;} },backing=1,sets=0,gets=0;
            function scan(a){var sum=0;for(var x of a){
                sum+=x;
                if(x===1)Object.defineProperty(iterator,'__ai_index',{
                    get:function(){gets++;return backing;},
                    set:function(v){sets++;backing=v;},configurable:true
                });
                if(x===2)Object.defineProperty(iterator,'__ai_index',{value:backing,writable:true,configurable:true});
            }return sum;}
            assert(scan(source)===6&&sets===1&&gets===1&&iterator.__ai_index===3);
        "#,
            2,
        );
    }
}
