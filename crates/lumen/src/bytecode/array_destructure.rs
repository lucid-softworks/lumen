//! Scalar replacement of an effect-free, bounded Array binding iterator walk.
use crate::{
    interpreter::Interp,
    value::{Exotic, Gc, Value},
};
use std::rc::Rc;

// extra_protos is already rooted, saved and restored with the active realm. These
// private entries retain original method identities even after JS replaces properties.
const VALUES: &str = "%DestructureArrayValuesIntrinsic%";
const NEXT: &str = "%DestructureArrayNextIntrinsic%";
const LIMIT: usize = 16;

pub(super) fn original_next(i: &Interp) -> Option<&Gc> {
    i.extra_protos.get(NEXT)
}

pub(super) fn original_values(i: &Interp) -> Option<&Gc> {
    i.extra_protos.get(VALUES)
}

pub(crate) fn remember_next(i: &mut Interp, proto: &Gc) {
    if let Some(Value::Obj(next)) = proto.borrow().props.get("next").map(|p| p.value()) {
        i.extra_protos.insert(NEXT, next);
    }
}

/// Realm initialization only; disabled realms never enter the scalar replacement.
pub(crate) fn remember_values(i: &mut Interp, values: &Value) {
    if std::env::var_os("LUMEN_NO_ARRAY_DESTRUCTURE").is_none() {
        if let Value::Obj(values) = values {
            i.extra_protos.insert(VALUES, values.clone());
        }
    }
}

/// None is a pure miss: the caller still owns the original input, and must run
/// the complete existing DestructureArr opcode, including its IteratorClose.
pub(crate) fn try_dense(i: &Interp, input: &Value, count: u16) -> Option<Vec<Value>> {
    let mut outputs = Vec::new();
    try_dense_into(i, input, count, |value| outputs.push(value))?;
    Some(outputs)
}

/// Emit directly to the operand stack after the entire walk is proven
/// effect-free. The sink may only move values, never run JavaScript.
pub(super) fn try_dense_into(
    i: &Interp,
    input: &Value,
    count: u16,
    mut emit: impl FnMut(Value),
) -> Option<()> {
    let count = usize::from(count);
    if count > LIMIT {
        return None;
    }
    let values = i.extra_protos.get(VALUES)?;
    let next = i.extra_protos.get(NEXT)?;
    let Value::Obj(array) = input else {
        return None;
    };
    let len = array_length(array)?;
    let key = crate::builtins::well_known_key(i, "iterator")?;
    if !identity(plain_lookup(array, &key)??, values) {
        return None;
    }
    let proto = i.extra_protos.get("%ArrayIteratorPrototype%")?;
    if !identity(plain_lookup(proto, "next")??, next) {
        return None;
    }
    // Exactly count==len still closes: no subsequent exhausted step occurred.
    if count <= len
        && !matches!(
            plain_lookup(proto, "return")?,
            None | Some(Value::Undefined | Value::Null)
        )
    {
        return None;
    }
    let b = array.borrow();
    let yielded = count.min(len);
    // Keep the verified descriptors, so no second lookup or fallible
    // operation remains after the first stack write.
    let mut props = [None; LIMIT];
    for (index, slot) in props[..yielded].iter_mut().enumerate() {
        let p = b.props.get_index(index as u32)?;
        if p.accessor() || p.is_hole() {
            return None;
        }
        *slot = Some(p);
    }
    for slot in &props[..count] {
        emit(slot.map_or(Value::Undefined, |p| p.value()));
    }
    #[cfg(test)]
    SUCCESSES.with(|n| n.set(n.get() + 1));
    Some(())
}

/// GetMethod may have changed the array or its iterator prototype.
/// Check both now, without reading @@iterator again. The caller must
/// verify every element is an own data property before skipping iteration.
pub(crate) fn intrinsic_values_len(i: &Interp, array: &Gc, method: &Value) -> Option<usize> {
    if !Rc::ptr_eq(method.as_obj()?, original_values(i)?)
        || i.depth + 1 >= crate::interpreter::MAX_EVAL_DEPTH
        || !i.ordinary_get_ptr(Rc::as_ptr(array) as usize)
    {
        return None;
    }
    let len = array_length(array)?;
    let proto = i.extra_protos.get("%ArrayIteratorPrototype%")?;
    identity(plain_lookup(proto, "next")??, original_next(i)?).then_some(len)
}

/// Collect an intrinsic values iterator to exhaustion. No IteratorClose
/// is needed because dense_range only accepts own data properties.
pub(crate) fn try_collect(i: &Interp, input: &Value, method: &Value) -> Option<Vec<Value>> {
    let array = input.as_obj()?;
    let len = intrinsic_values_len(i, array, method)?;
    if len > crate::interpreter::MAX_ARRAY_OP_LEN {
        return None;
    }
    array.borrow().props.dense_range(0, len)
}

pub(crate) fn literal_iterator(i: &Interp) -> Option<Rc<str>> {
    let key = crate::builtins::well_known_key(i, "iterator")?;
    let proto = i.extra_protos.get("%ArrayIteratorPrototype%")?;
    if !identity(plain_lookup(&i.array_proto, &key)??, original_values(i)?)
        || !identity(plain_lookup(proto, "next")??, original_next(i)?)
        || !matches!(
            plain_lookup(proto, "return")?,
            None | Some(Value::Undefined | Value::Null)
        )
    {
        return None;
    }
    Some(key)
}

pub(super) fn assign_pair(
    i: &mut Interp,
    chunk: &super::Chunk,
    slots: &mut [Value],
    targets: [u16; 2],
    values: [Value; 2],
) -> Result<(), crate::interpreter::Abrupt> {
    if targets
        .iter()
        .all(|&s| !matches!(slots[s as usize], Value::Empty))
        && literal_iterator(i).is_some()
    {
        for (s, v) in targets.into_iter().zip(values) {
            slots[s as usize] = v;
        }
        return Ok(());
    }
    // A replacement iterator can retain the literal, stop early or throw after
    // the first store. Only a failed store closes in throw mode.
    let array = i.make_array(Vec::from(values));
    let (iter, next) = i.get_iterator(&array)?;
    let mut done = false;
    for s in targets.map(usize::from) {
        let value = if done {
            None
        } else {
            i.iterator_step(&iter, &next)?
        };
        done = value.is_none();
        if matches!(slots[s], Value::Empty) {
            let err = i.throw(
                "ReferenceError",
                format!(
                    "cannot access '{}' before initialization",
                    chunk.slot_names[s]
                ),
            );
            if !done {
                i.iterator_close(&iter);
            }
            return Err(err);
        }
        slots[s] = value.unwrap_or(Value::Undefined);
    }
    if !done {
        i.iterator_close_normal(&iter)?;
    }
    Ok(())
}

/// Read an ordinary array of own, exact signed integers without invoking JS.
#[cfg(lumen_jit)]
pub(super) fn dense_integers<'a>(b: &'a crate::value::Object, proto: &Gc) -> Option<&'a [f64]> {
    if !matches!(b.exotic, Exotic::Array)
        || !b.ic_plain.get()
        || !Rc::ptr_eq(b.proto.as_ref()?, proto)
    {
        return None;
    }
    let length = b.props.get("length")?;
    let data = b.props.int_slice()?;
    (!length.accessor() && matches!(length.value(), Value::Num(n) if n == data.len() as f64))
        .then_some(data)
}

/// Share the realm checks across a non-reentrant walk of ordinary array pairs.
#[cfg(lumen_jit)]
pub(crate) struct PairReader<'a> {
    proto: &'a Gc,
    key: Rc<str>,
}

#[cfg(lumen_jit)]
impl<'a> PairReader<'a> {
    pub(crate) fn new(i: &'a Interp) -> Option<Self> {
        let key = literal_iterator(i)?;
        Some(Self {
            proto: &i.array_proto,
            key,
        })
    }

    pub(crate) fn integers<'b>(&self, b: &'b crate::value::Object) -> Option<&'b [f64]> {
        if b.props.get(&self.key).is_some() {
            return None;
        }
        dense_integers(b, self.proto)
    }

    pub(crate) fn read(&self, input: &Value) -> Option<[Value; 2]> {
        let Value::Obj(array) = input else {
            return None;
        };
        let b = array.try_borrow().ok()?;
        if !matches!(b.exotic, Exotic::Array)
            || !b.ic_plain.get()
            || !Rc::ptr_eq(b.proto.as_ref()?, self.proto)
            || b.props.get(&self.key).is_some()
        {
            return None;
        }
        // An ordinary Array with its own element 1 has length >= 2.
        let first = b.props.get_index(0)?;
        let second = b.props.get_index(1)?;
        if first.accessor() || second.accessor() {
            return None;
        }
        Some([first.value(), second.value()])
    }
}

pub(crate) fn array_length(array: &Gc) -> Option<usize> {
    let b = array.borrow();
    if !matches!(b.exotic, Exotic::Array) || !b.ic_plain.get() {
        return None;
    }
    let p = b.props.length_property()?;
    if p.accessor() {
        return None;
    }
    let Value::Num(n) = p.value() else {
        return None;
    };
    if f64::from(n as u32) != n {
        return None;
    }
    Some(n as usize)
}

fn identity(actual: Value, expected: &Gc) -> bool {
    matches!(actual, Value::Obj(o) if Rc::ptr_eq(&o, expected))
}

/// Outer None means unsafe lookup; inner None means proven absent through null.
pub(crate) fn plain_lookup(start: &Gc, name: &str) -> Option<Option<Value>> {
    let mut current = Some(start.clone());
    for _ in 0..8 {
        let Some(object) = current else {
            return Some(None);
        };
        let b = object.borrow();
        // All callers use named non-index keys (symbol iterator, next, return).
        // Arrays, including Array.prototype, have ordinary own lookup for these.
        if !b.ic_plain.get() || !matches!(b.exotic, Exotic::None | Exotic::Array) {
            return None;
        }
        if let Some(p) = b.props.get(name) {
            return if p.accessor() {
                None
            } else {
                Some(Some(p.value()))
            };
        }
        current = b.proto.clone();
    }
    None
}

#[cfg(test)]
thread_local! { static SUCCESSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    #[test]
    fn interpreted_lexical_pairs_respect_custom_close_and_default_side_effects() {
        let mut engine = Engine::new();
        engine.set_tier(Tier::Interp);
        super::SUCCESSES.with(|n| n.set(0));
        let result = engine
            .eval(
                r#"
            const [a,b] = [1,2];
            const source = [undefined,3];
            const [x = (source[1] = 4), y] = source;
            const proto = Object.getPrototypeOf([].values());
            let closes = 0;
            proto.return = function() { closes++; return {}; };
            const [c,d] = [5,6];
            if (a+b !== 3 || x !== 4 || y !== 4 || c+d !== 11 || closes !== 1) throw "pair";
            "passed"
        "#,
                false,
            )
            .unwrap();
        assert!(matches!(result, Completion::Value(v) if v == "passed"));
        let enabled = std::env::var_os("LUMEN_NO_ARRAY_DESTRUCTURE").is_none();
        assert_eq!(super::SUCCESSES.with(|n| n.get()), usize::from(enabled));
    }

    #[test]
    fn pair_assignment_order_and_abrupt_completions() {
        check(
            r#"
            function swap(a,b){[a,b]=[b,a];return a*10+b}
            function duplicate(a){[a,a]=[a+1,a+2];return a}
            function partial(){
                let a=1,b=2;
                try {[a,b]=[3,4]} catch(e) {return a*10+b}
                return 0
            }
            function tdz(){
                let a=1;
                try {[a,b]=[3,4]} catch(e) {return e instanceof ReferenceError && a===3}
                let b;
            }
            assert(swap(4,8)===84 && duplicate(1)===3 && tdz());
            function fail(){throw 9}
            function rhs(a,b){
                try {[a,b]=[a++,fail()]} catch(e) {return a*10+b}
            }
            assert(rhs(1,4)===24);
            let log='';
            function left(){log+='L';return 3}
            function right(){
                log+='R';
                Array.prototype[Symbol.iterator]=function(){
                    log+='I'+this[0]+this[1];
                    let k=0;
                    return {next(){log+='N';return {value:++k}},return(){log+='C';return {}}}
                };
                return 4
            }
            function order(){let a,b;[a,b]=[left(),right()];return a*10+b}
            assert(order()===12 && log==='LRI34NNC');
            let closed=0;
            Array.prototype[Symbol.iterator]=function(){
                let k=0;
                return {next(){if(k++)throw 9;return {value:7}},return(){closed++;return {}}}
            };
            assert(partial()===72 && closed===0);
            Array.prototype[Symbol.iterator]=function(){
                return {next(){return {value:5}},return(){closed++;throw 8}}
            };
            assert(partial()===55 && closed===1);
            Array.prototype[Symbol.iterator]=function(){
                let k=0;
                return {next(){return {value:++k,done:k>1}},return(){closed++;return {}}}
            };
            assert(duplicate(2)===undefined && closed===1);
            "#,
            0,
        );
    }

    #[test]
    fn pair_assignment_closes_inner_then_outer_on_abrupt_exit() {
        check(
            r#"
            let log='';
            const proto=Object.getPrototypeOf([].values());
            proto.return=function(){
                log+='I';
                throw 7
            };
            const source={
                [Symbol.iterator](){
                    return {
                        next(){return {value:4}},
                        return(){log+='O';throw 9}
                    }
                }
            };
            function run(xs){
                let a=2,b=3;
                try {for (const x of xs) [a,b]=[b,(a+x)%17]}
                catch(e){return 100*a+10*b+e}
            }
            assert(run(source)===367 && log==='IO');
            "#,
            0,
        );
    }

    fn check(source: &str, expected: usize) {
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            super::SUCCESSES.with(|n| n.set(0));
            let source = format!("function assert(v){{if(!v)throw new Error('dense destructure');}} {source}; 'passed'");
            match engine.eval(&source, false).unwrap() {
                Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
            if tier != Tier::Interp && std::env::var_os("LUMEN_NO_ARRAY_DESTRUCTURE").is_none() {
                assert_eq!(
                    super::SUCCESSES.with(|n| n.get()),
                    expected,
                    "{tier:?}: actual scalar replacements"
                );
            } else {
                assert_eq!(super::SUCCESSES.with(|n| n.get()), 0);
            }
        }
    }

    #[test]
    fn zero_short_exact_and_long_patterns_copy_owned_outputs() {
        check(
            r#"
            function empty(a){var []=a;return 1;}
            function one(a){var [x]=a;return x;}
            function pair(a){var [x,y]=a;return x===undefined?0:y===undefined?x:x+y;}
            function three(a){var [x,y,z]=a;return z;}
            assert(empty([])===1&&empty([1])===1);
            assert(one([])===undefined&&one([3])===3&&one([3,4])===3);
            assert(pair([])===0&&pair([2])===2&&pair([2,3])===5&&pair([2,3,4])===5);
            assert(three([1,2])===undefined&&three([1,2,3])===3);
            function owned(a){var [x,y]=a;$262.gc();return x===y&&x.value===9;}
            var object={value:9};assert(owned([object,object]));
        "#,
            12,
        );
    }

    #[test]
    fn custom_next_iterator_and_return_keep_protocol_observations() {
        check(
            r#"
            function pair(a){var [x,y]=a;return x+y;}
            function three(a){var [x,y,z]=a;return z;}
            assert(pair([2,3])===5);
            var proto=Object.getPrototypeOf([].values()),originalNext=proto.next,steps=0,closed=0;
            proto.next=function(){steps++;return {done:false,value:7};};
            proto.return=function(){closed++;return {};};
            assert(pair([2,3])===14&&steps===2&&closed===1);
            proto.next=originalNext;
            assert(pair([2,3])===5&&closed===2);
            assert(three([2,3])===undefined&&closed===2);
            delete proto.return;
            var originalValues=Array.prototype.values,originalIterator=Array.prototype[Symbol.iterator];
            function custom(){return {next:function(){return {done:false,value:4};},return:function(){closed++;return {};}};}
            Array.prototype.values=custom;Array.prototype[Symbol.iterator]=custom;
            assert(pair([2,3])===8&&closed===3);
            Array.prototype.values=originalValues;Array.prototype[Symbol.iterator]=originalIterator;
            var getters=0,a=[2,3];Object.defineProperty(a,'0',{get:function(){getters++;return 5;}});
            assert(pair(a)===8&&getters===1);
            var proxy=new Proxy([2,3],{get:function(t,k){return t[k];}});assert(pair(proxy)===5);
        "#,
            2,
        );
    }

    #[test]
    fn getters_holes_and_empty_close_are_never_suppressed() {
        check(
            r#"
            function empty(a){var []=a;return 1;}
            function pair(a){var [x,y]=a;return x+y;}
            function three(a){var [x,y,z]=a;return z;}
            assert(pair([2,3])===5);
            var proto=Object.getPrototypeOf([].values()),closed=0;
            Object.defineProperty(proto,'return',{get:function(){closed++;return undefined;},configurable:true});
            assert(empty([])===1&&closed===1);
            assert(pair([2,3])===5&&closed===2);
            assert(three([2,3])===undefined&&closed===2);
            delete proto.return;
            var oldNext=proto.next,reads=0;
            Object.defineProperty(proto,'next',{get:function(){reads++;return oldNext;},configurable:true});
            assert(empty([])===1&&reads===1);
            Object.defineProperty(proto,'next',{value:oldNext,writable:true,configurable:true});
            var a=[2,3],iterator=Array.prototype[Symbol.iterator];
            Object.defineProperty(a,Symbol.iterator,{get:function(){reads++;return iterator;}});
            assert(pair(a)===5&&reads===2);
            a=[,3];var parent=Object.create(Array.prototype);
            Object.defineProperty(parent,'0',{get:function(){reads++;return 5;}});Object.setPrototypeOf(a,parent);
            assert(pair(a)===8&&reads===3);
        "#,
            2,
        );
    }
    #[test]
    fn foreign_intrinsics_and_invalid_close_keep_original_identity() {
        check(
            r#"
            function pair(a){var [x,y]=a;return x+y;}
            assert(pair([2,3])===5);
            var realm=$262.createRealm(),foreign=realm.global.Array(2,3);
            assert(pair(foreign)===5);
            var localIterator=Array.prototype[Symbol.iterator];
            Array.prototype[Symbol.iterator]=realm.global.Array.prototype[Symbol.iterator];
            assert(pair([2,3])===5);
            Array.prototype[Symbol.iterator]=localIterator;
            $262.gc();assert(pair([2,3])===5);
            var proto=Object.getPrototypeOf([].values()),closed=0;
            proto.return=function(){closed++;return 0;};
            var threw=false;try{pair([2,3]);}catch(e){threw=e.name==='TypeError';}
            assert(threw&&closed===1);delete proto.return;
            "#,
            2,
        );
    }

    #[test]
    fn explicit_undefined_and_skipped_elements_stay_distinct_from_holes() {
        check(
            r#"
            function pair(a){var [x,y]=a;return x===undefined&&y===3;}
            function skip(a){var [x,,z]=a;return x+z;}
            assert(pair([undefined,3]));assert(pair([,3]));
            assert(skip([2,99,3])===5);
            var reads=0,a=[2,99,3];
            Object.defineProperty(a,'1',{get:function(){reads++;return 99;}});
            assert(skip(a)===5&&reads===1);
            "#,
            2,
        );
    }
    #[test]
    fn element_getters_can_change_later_values_and_close_during_gc() {
        check(
            r#"
            var log='',proto=Object.getPrototypeOf([].values());
            function pair(a){var [x,y]=a;log+='body,';$262.gc();return x.v+y.v;}
            assert(pair([{v:2},{v:3}])===5);log='';
            var a=[0,0];Object.defineProperty(a,'0',{get:function(){
                log+='first,';
                Object.defineProperty(a,'1',{get:function(){log+='second,';$262.gc();return {v:7};},configurable:true});
                Object.defineProperty(proto,'return',{get:function(){
                    log+='return-get,';return function(){log+='return-call,';$262.gc();return {};};
                },configurable:true});
                $262.gc();return {v:5};
            }});
            assert(pair(a)===12&&log==='first,second,return-get,return-call,body,');
            delete proto.return;log='';assert(pair([{v:2},{v:3}])===5);
            "#,
            2,
        );
    }

    #[test]
    fn late_miss_never_emits_partial_stack_values() {
        check(
            r#"
            function scan(a) {
                var [a0,a1,a2,a3,a4,a5,a6,a7,a8,a9,b0,b1,b2,b3,b4,b5] = a;
                $262.gc();
                return a0.v + a8.v + (b5 === undefined ? 0 : b5.v);
            }
            const items = Array.from({length:16},(_,i)=>({v:i+1}));
            assert(scan(items)===26);
            let calls=0;
            Object.defineProperty(items,15,{get(){
                calls++; items[0]={v:100}; $262.gc(); return {v:30};
            },configurable:true});
            assert(scan(items)===40 && calls===1);
            items.length=9;
            assert(scan(items)===109);
            "#,
            2,
        );
    }
}
