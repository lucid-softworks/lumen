//! Collection installation and constructors; storage and method families have separate owners.

use super::collection_data::{CollectionData, CollectionKind};
use super::{ab, new_from_ctor, set_to_string_tag, step_iter_with};
use crate::interpreter::Interp;
use crate::value::{NativeFn, Object, Value};
use std::rc::Rc;

pub(super) mod brand;
pub(crate) mod insert;
mod iteration;
pub(crate) mod lookup;
mod set_methods;
mod strong;
mod weak;
use iteration::{map_iter_next, set_iter_next};
use set_methods::install_set_methods;
use strong::{install_map_like, install_map_methods};
use weak::install_weak;

pub(super) fn install_collections(it: &mut Interp) {
    // %MapIteratorPrototype% / %SetIteratorPrototype%: distinct iterator prototypes (proto is
    // %IteratorPrototype%) with the right @@toStringTag and a live `next`.
    for (key, tag, intrinsic, next) in [
        (
            "%MapIteratorPrototype%",
            "Map Iterator",
            "%MapIteratorNext%",
            map_iter_next as NativeFn,
        ),
        (
            "%SetIteratorPrototype%",
            "Set Iterator",
            "%SetIteratorNext%",
            set_iter_next,
        ),
    ] {
        let proto = Object::new(it.extra_protos.get("%IteratorPrototype%").cloned());
        set_to_string_tag(it, &proto, tag);
        it.def_method(&proto, "next", 0, next);
        if let Some(Value::Obj(next)) = proto.borrow().props.get("next").map(|p| p.value()) {
            it.extra_protos.insert(intrinsic, next);
        }
        it.extra_protos.insert(key, proto);
    }
    install_map_like(it, "Map", false, map_ctor);
    install_map_like(it, "Set", true, set_ctor);
    install_weak(it, "WeakMap", false, weakmap_ctor);
    install_weak(it, "WeakSet", true, weakset_ctor);
    install_set_methods(it);
    install_map_methods(it);
}

// Non-capturing constructor entry points (native fns must be bare `fn` pointers).
fn map_ctor(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    collection_ctor(i, a, CollectionKind::Map)
}
fn set_ctor(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    collection_ctor(i, a, CollectionKind::Set)
}
fn weakmap_ctor(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    collection_ctor(i, a, CollectionKind::WeakMap)
}
fn weakset_ctor(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    collection_ctor(i, a, CollectionKind::WeakSet)
}

// Probe only after Get(set, "add"). A miss must leave the source untouched:
// the ordinary iterator loop below owns all observable reads and IteratorClose.
fn dense_set_values(i: &mut Interp, src: &Value, add: &Value) -> Option<Vec<Value>> {
    use crate::bytecode::array_destructure::{plain_lookup, try_collect};

    if i.execution_control.is_some()
        || i.interrupt.is_some()
        || !Rc::ptr_eq(add.as_obj()?, i.extra_protos.get("%SetAdd%")?)
    {
        return None;
    }
    let key = super::well_known_key(i, "iterator")?;
    let method = plain_lookup(src.as_obj()?, &key)??;
    let values = try_collect(i, src, &method)?;
    // One values() call, a next/add pair per element and the final done step.
    // try_collect bounds the length by MAX_ARRAY_OP_LEN.
    i.try_batch_calls(2 * values.len() as u32 + 2)
        .then_some(values)
}

fn collection_ctor(i: &mut Interp, args: &[Value], kind: CollectionKind) -> Result<Value, Value> {
    if !i.constructing {
        return Err(i.make_error("TypeError", "Constructor requires 'new'"));
    }
    let name = kind.name();
    let is_set = matches!(kind, CollectionKind::Set | CollectionKind::WeakSet);
    let obj = new_from_ctor(i, name)?;
    let ptr = Rc::as_ptr(&obj) as usize;
    i.gc_pin(&obj);
    i.map_data.insert(ptr, CollectionData::new(kind));
    let mv = Value::Obj(obj);
    if let Some(src) = args.first() {
        if !matches!(src, Value::Undefined | Value::Null) {
            let add_fn = ab(i.get_member(&mv, if is_set { "add" } else { "set" }))?;
            if !add_fn.is_callable() {
                return Err(i.make_error("TypeError", "adder is not callable"));
            }
            if kind == CollectionKind::Set {
                if let Some(values) = dense_set_values(i, src, &add_fn) {
                    let data = i.map_data.get_mut(&ptr).expect("new Set");
                    for key in values {
                        insert::insert_set_key(data, key);
                    }
                    return Ok(mv);
                }
            }
            // Step the source lazily: an error while processing an entry closes the iterator.
            let (iter, next) = ab(i.get_iterator(src))?;
            loop {
                let item = match step_iter_with(i, &iter, &next)? {
                    Some(v) => v,
                    None => break,
                };
                let step = if is_set {
                    i.call(add_fn.clone(), mv.clone(), &[item])
                } else if !matches!(item, Value::Obj(_)) {
                    Err(crate::interpreter::Abrupt::Throw(i.make_error(
                        "TypeError",
                        "iterator value is not an entry object",
                    )))
                } else {
                    i.get_member(&item, "0")
                        .and_then(|k| i.get_member(&item, "1").map(|v| (k, v)))
                        .and_then(|(k, v)| i.call(add_fn.clone(), mv.clone(), &[k, v]))
                };
                if let Err(e) = step {
                    i.iterator_close(&iter);
                    return Err(crate::interpreter::abrupt_value(e));
                }
            }
        }
    }
    Ok(mv)
}

/// Count the live (non-tombstone) entries of a collection.
fn coll_live_len(i: &Interp, ptr: usize) -> usize {
    i.map_data.get(&ptr).map(CollectionData::len).unwrap_or(0)
}

/// CoerceKey for Map/Set: `-0` is canonicalized to `+0` so a stored key (and any key handed to a
/// callback or iterated) is `+0`, per spec.
fn canonicalize_map_key(k: Value) -> Value {
    match k {
        Value::Num(n) if n == 0.0 && n.is_sign_negative() => Value::Num(0.0),
        other => other,
    }
}

pub(crate) fn intrinsic(native: usize) -> u8 {
    let read = lookup::intrinsic(native);
    if read != 0 {
        read
    } else {
        insert::intrinsic(native)
    }
}
