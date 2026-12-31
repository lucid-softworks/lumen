//! Array Iterator `next`; target reads retain existing semantics.
use super::{ab, map_ptr};
use crate::{interpreter::Interp, value::Value};

pub(super) fn fast(i: &mut Interp, this: Value, args: &[Value]) -> Result<Value, Value> {
    next::<true>(i, this, args)
}
pub(super) fn baseline(i: &mut Interp, this: Value, args: &[Value]) -> Result<Value, Value> {
    next::<false>(i, this, args)
}

fn next<const FAST: bool>(i: &mut Interp, this: Value, _args: &[Value]) -> Result<Value, Value> {
    // Brand check: the receiver must carry the Array Iterator internal slots.
    let state = this
        .as_obj()
        .and_then(|o| o.borrow().array_iterator().cloned());
    let (Some(iterator), Some(state)) = (this.as_obj(), state) else {
        return Err(i.make_error(
            "TypeError",
            "Array Iterator next called on an incompatible receiver",
        ));
    };
    let (target, idx) = (state.target, state.index);
    // An exhausted iterator clears its target so it stays done even if the source later grows.
    if matches!(target, Value::Undefined) {
        return Ok(i.iter_result_obj(Value::Undefined, true));
    }
    // Reading the length can run JS that advances this iterator. The index read above still wins.
    let len = target_len(i, &target)?;
    if let Some(state) = iterator.borrow_mut().array_iterator_mut() {
        if idx >= len {
            state.target = Value::Undefined;
        } else {
            state.index = idx + 1;
        }
    }
    if idx >= len {
        return Ok(i.iter_result_obj(Value::Undefined, true));
    }
    if state.kind == 1 {
        return Ok(i.iter_result_obj(Value::Num(idx as f64), false));
    }
    // An own-data miss always falls through to the existing observable property read.
    let own = match &target {
        Value::Obj(object) if FAST && object.borrow().ic_plain.get() => {
            i.fast_get_elem(object, idx as f64)
        }
        _ => None,
    };
    let elem = match own {
        Some(value) => value,
        None => ab(i.get_member(&target, &idx.to_string()))?,
    };
    let value = if state.kind == 2 {
        i.make_array(vec![Value::Num(idx as f64), elem])
    } else {
        elem
    };
    Ok(i.iter_result_obj(value, false))
}

fn target_len(i: &mut Interp, target: &Value) -> Result<usize, Value> {
    Ok(
        if let Some(info) = map_ptr(target).and_then(|p| i.typed_arrays.get(&p).copied()) {
            match i.ta_len(&info) {
                Some(l) => l,
                None => return Err(i.make_error("TypeError", "TypedArray is out of bounds")),
            }
        } else {
            match target {
                // LengthOfArrayLike through [[Get]], so a proxy target's traps are honored.
                Value::Obj(_) => {
                    let lv = ab(i.get_member(target, "length"))?;
                    let n = ab(i.to_number(&lv))?;
                    if n.is_nan() || n <= 0.0 {
                        0
                    } else {
                        n.min(9007199254740991.0) as usize
                    }
                }
                Value::Str(s) => crate::jstr::unit_len(s),
                _ => 0,
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    fn check(source: &str) {
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            let script = format!("function assert(v){{if(!v)throw new Error('iterator state');}} var values=Array.prototype.values,next=Object.getPrototypeOf([].values()).next; {source}; 'passed'");
            match engine.eval(&script, false).unwrap() {
                Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        }
    }

    #[test]
    fn ordinary_values_exhaustion_and_proxy_target_keep_fetch_order() {
        check(
            r#"
            var it=[10,20].values();
            assert(it.next().value===10);assert(it.next().value===20);
            assert(it.next().done);assert(it.next().done);
            var log='';var target=new Proxy({0:5,length:1},{get:function(t,k){log+=k+',';return t[k];}});
            it=Array.prototype.keys.call(target);
            assert(it.next().value===0&&log==='length,');
        "#,
        );
    }

    #[test]
    fn element_reads_preserve_holes_accessors_and_payloads() {
        check(
            r#"
            var payload={},array=[-0,NaN,payload,undefined],it=array.values();
            assert(Object.is(it.next().value,-0));assert(Number.isNaN(it.next().value));
            assert(it.next().value===payload);assert(it.next().value===undefined);
            var reads=0,proto=Object.create(Array.prototype);
            Object.defineProperty(proto,'0',{get:function(){reads++;return payload;}});
            array=new Array(2);Object.setPrototypeOf(array,proto);it=values.call(array);
            assert(it.next().value===payload&&reads===1);assert(it.next().value===undefined);
            array=[1];Object.defineProperty(array,'0',{get:function(){reads++;$262.gc();return payload;}});
            assert(array.values().next().value===payload&&reads===2);
            assert(values.call({0:payload,length:1}).next().value===payload);
        "#,
        );
    }

    #[test]
    fn length_getter_mutations_are_seen_by_the_element_read() {
        check(
            r#"
            var log='',target={0:4,get length(){
                log+='L';
                Object.defineProperty(target,'0',{get:function(){log+='G';$262.gc();return 8;}});
                return 1;
            }};
            assert(values.call(target).next().value===8&&log==='LG');
        "#,
        );
    }

    #[test]
    fn a_throwing_element_read_still_advances_the_iterator() {
        check(
            r#"
            var sentinel={},it=values.call({length:2,get 0(){throw sentinel;},1:5}),threw=false;
            try{it.next();}catch(e){threw=e===sentinel;}
            assert(threw&&it.next().value===5&&it.next().done);
        "#,
        );
    }

    #[test]
    fn reentrant_length_getter_preserves_both_saved_indices() {
        check(
            r#"
            var active=false,inner,lengths=0,it=values.call({0:6,1:7,get length(){
                lengths++;if(!active){active=true;inner=it.next();}return 2;
            }});
            var r=it.next();
            assert(inner.value===6&&r.value===6&&lengths===2&&it.next().value===7);
        "#,
        );
    }

    #[test]
    fn typed_array_detach_and_fixed_view_shrink_recheck_length() {
        check(
            r#"
            var ta=new Uint8Array(2);ta[0]=9;ta[1]=8;var it=values.call(ta);
            assert(it.next().value===9);$262.detachArrayBuffer(ta.buffer);
            var threw=false;try{it.next();}catch(e){threw=e.name==='TypeError';}assert(threw);
            var buffer=new ArrayBuffer(4,{maxByteLength:8});ta=new Uint8Array(buffer,0,4);ta[0]=7;
            it=values.call(ta);assert(it.next().value===7);buffer.resize(1);
            threw=false;try{it.next();}catch(e){threw=e.name==='TypeError';}assert(threw);
        "#,
        );
    }

    #[test]
    fn receivers_without_the_internal_slots_are_rejected() {
        check(
            r#"
            var traps=0,it=[1].values();
            var proxy=new Proxy(it,{get:function(t,k){traps++;return t[k];}});
            [proxy,Object.create(it),{__ai_target:[1],__ai_kind:0,__ai_index:0},{},1].forEach(function(receiver){
                var threw=false;try{next.call(receiver);}catch(e){threw=e.name==='TypeError';}
                assert(threw&&traps===0);
            });
            assert(it.next().value===1);
        "#,
        );
    }

    #[test]
    fn long_chains_of_iterators_are_collected_and_dropped() {
        check(
            r#"
            var chain=[];for(var n=0;n<100000;n++)chain=values.call(chain);
            $262.gc();assert(chain.next().done);chain=null;
            // An ordinary property can hold the target too.
            chain=[];for(n=0;n<100000;n++){var it=values.call(chain);it.extra=chain;chain=it;}
            it=chain=null;$262.gc();
            var target=[1];it=target.values();target.push(it);it=target=null;$262.gc();
        "#,
        );
    }
}
