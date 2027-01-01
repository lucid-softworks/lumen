//! The built-in objects and global functions. This is the realm: a freshly-constructed [`Interp`]
//! calls [`install`] to populate `globalThis`, the standard constructors/prototypes, `Math`, and
//! the global functions. The set grows as the test262 score climbs — it is intentionally a subset.

use crate::interpreter::{Abrupt, Interp, MAX_ARRAY_OP_LEN, MAX_BUFFER_BYTES, MAX_STR_LEN};
use crate::value::*;
use std::cmp::Ordering;
use std::rc::Rc;

// Per-object modules split out of this file (behavior-preserving). Shared helpers remain here and
// are reachable from each submodule via `use super::*`.
mod array_iterator;
mod atomics;
pub(crate) mod capture_cache;
pub(crate) mod collection_data;
mod collections;
use collections::brand::{coll_ptr, coll_ptr_kind};
pub(crate) use collections::{
    insert as collection_insert, intrinsic as collection_intrinsic, lookup as collection_lookup,
};
mod dataview;
mod date;
mod disposable;
mod errors;
mod function_proto;
mod globals;
mod greek_upper;
mod host;
pub(crate) mod json;
mod math;
#[cfg(lumen_jit)]
pub(crate) use math::scalar;
mod primitives;
pub(crate) use primitives::{nf_bigint, nf_number};
pub(crate) mod promise;
mod proxy;
mod reflect;
mod regexp;
mod shadowrealm;
mod string_code_point;
mod string_substring;
#[cfg(feature = "embed")]
mod structured_clone;
pub(crate) use string_code_point::nf_code_point_at;
pub(crate) use string_substring::{ascii_substring, nf_string_substring};
mod typedarray;
mod weakrefs;

pub(crate) use function_proto::nf_function_call;
#[cfg(lumen_jit)]
pub(crate) use math::{
    nf_math_abs, nf_math_atan2, nf_math_cos, nf_math_max, nf_math_pow, nf_math_sin,
};
pub(crate) use math::{nf_math_floor, nf_math_imul, nf_math_random, nf_math_sqrt};

/// `args[i]` or `undefined`.
fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Value::Undefined)
}

/// Map an `Abrupt` (which, from inside a native function, can only be a `Throw`) to its value so it
/// fits the native `Result<_, Value>` contract.
fn ab<T>(r: Result<T, Abrupt>) -> Result<T, Value> {
    r.map_err(|a| match a {
        Abrupt::Throw(v) => v,
        _ => Value::Undefined,
    })
}

/// The default `Function.prototype[@@hasInstance]` intrinsic. Kept as a named native so the
/// `instanceof` fast path can recognize the unmodified intrinsic by function identity and call
/// `OrdinaryHasInstance` directly, without building a second native-call frame.
pub(crate) fn default_has_instance(
    i: &mut Interp,
    this: Value,
    a: &[Value],
) -> Result<Value, Value> {
    Ok(Value::Bool(ab(i.ordinary_has_instance(&this, &arg(a, 0)))?))
}

/// `Function.prototype.apply` is named so the JIT call cache can recognize the unmodified
/// intrinsic and bypass this native frame for the common dense-arguments → compiled-function
/// case. The JIT helper falls back to this exact implementation whenever its guards do not hold.
pub(crate) fn nf_function_apply(
    i: &mut Interp,
    this: Value,
    args: &[Value],
) -> Result<Value, Value> {
    let this_arg = arg(args, 0);
    let list = match arg(args, 1) {
        Value::Undefined | Value::Null => Vec::new(),
        Value::Obj(o) => {
            let len = ab(i.checked_array_len(&o))?;
            let mut v = Vec::with_capacity(len);
            let direct_dense = i.ordinary_get_ptr(Rc::as_ptr(&o) as usize)
                && !i.mapped_arguments.contains_key(&(Rc::as_ptr(&o) as usize));
            for k in 0..len {
                // Arrays and unmapped arguments objects overwhelmingly contain plain own dense
                // entries. Read those by slot: the generic path allocates a decimal key and walks
                // the prototype chain for every argument. Holes, accessors, proxies, typed
                // arrays, and mapped arguments retain full [[Get]] semantics.
                let own = direct_dense.then(|| {
                    let b = o.borrow();
                    b.props
                        .get_index(k as u32)
                        .filter(|p| !p.accessor())
                        .map(|p| p.value())
                });
                match own.flatten() {
                    Some(value) => v.push(value),
                    None => v.push(ab(i.get_member(&Value::Obj(o.clone()), &k.to_string()))?),
                }
            }
            v
        }
        _ => return Err(i.make_error("TypeError", "apply: argument list must be array-like")),
    };
    ab(i.call(this, this_arg, &list))
}

fn this_obj(this: &Value) -> Option<Gc> {
    this.as_obj().cloned()
}

/// The newTarget realm's %RegExp.prototype% (GetFunctionRealm fallback for RegExp construction).
pub(crate) fn regexp_realm_proto(i: &mut Interp, nt: &Value) -> Result<Option<Gc>, Value> {
    ctor_realm_proto(i, nt, "RegExp")
}

/// Set(O, P, V, true): perform [[Set]] and throw a TypeError if it returns false, matching the
/// spec's `Set(..., Throw=true)` used by Array mutators regardless of the surrounding strict mode.
fn set_throw(i: &mut Interp, base: &Value, key: &str, value: Value) -> Result<(), Value> {
    // Overwriting an existing own writable data property (the shape of every hot builtin write,
    // e.g. a RegExp's `lastIndex` after each exec) needs none of the [[Set]] machinery.
    if let Value::Obj(o) = base {
        if matches!(o.borrow().exotic, crate::value::Exotic::None)
            && i.ordinary_get_ptr(Rc::as_ptr(o) as usize)
        {
            let mut b = o.borrow_mut();
            if let Some(p) = b.props.get_mut(key) {
                if !p.accessor() && p.writable() {
                    p.set_value(value);
                    return Ok(());
                }
            }
        }
    }
    let ok = ab(i.set_member_recv(base, key, value, base.clone()))?;
    if !ok {
        return Err(i.make_error(
            "TypeError",
            format!("Cannot assign to read only property '{key}'"),
        ));
    }
    Ok(())
}

/// Define an internal-slot-style data property: writable, non-enumerable, non-configurable.
fn set_internal(obj: &Gc, key: &str, v: Value) {
    obj.borrow_mut()
        .props
        .insert(key, Property::data(v, true, false, false));
}

/// ToDateTimeOptions default for toLocaleDateString/toLocaleTimeString: when `options` is undefined,
/// supply the date-only or time-only component defaults; otherwise pass the options through.
fn date_style_default(i: &mut Interp, options: &Value, date: bool) -> Result<Value, Value> {
    // ToDateTimeOptions(options, required, defaults) for toLocaleDateString(date)/toLocaleTimeString(time):
    // add the dimension's numeric defaults unless a component of that dimension (or a dateStyle/
    // timeStyle) is already present. The user's other-dimension components are kept (via the proto chain).
    let user_obj = match options {
        Value::Undefined => None,
        Value::Obj(o) => Some(o.clone()),
        _ => return Err(i.make_error("TypeError", "options must be an object")),
    };
    let dim: &[&str] = if date {
        &["weekday", "year", "month", "day"]
    } else {
        &[
            "dayPeriod",
            "hour",
            "minute",
            "second",
            "fractionalSecondDigits",
        ]
    };
    let mut need = true;
    if user_obj.is_some() {
        for k in dim.iter().chain(["dateStyle", "timeStyle"].iter()) {
            if !matches!(ab(i.get_member(options, k))?, Value::Undefined) {
                need = false;
                break;
            }
        }
    }
    let o = i.new_object();
    if let Some(uo) = &user_obj {
        o.borrow_mut().proto = Some(uo.clone());
    }
    if need {
        let defs: &[&str] = if date {
            &["year", "month", "day"]
        } else {
            &["hour", "minute", "second"]
        };
        for k in defs {
            set_data(&o, k, Value::str("numeric"));
        }
    }
    Ok(Value::Obj(o))
}

/// ToDateTimeOptions(options, "any", "all") for toLocaleString: add both date and time numeric
/// defaults unless the caller already requested a date/time component or a dateStyle/timeStyle.
fn date_all_default(i: &mut Interp, options: &Value) -> Result<Value, Value> {
    let user_obj = match options {
        Value::Undefined => None,
        Value::Obj(o) => Some(o.clone()),
        _ => return Err(i.make_error("TypeError", "options must be an object")),
    };
    let mut need = true;
    if user_obj.is_some() {
        for k in [
            "weekday",
            "year",
            "month",
            "day",
            "dayPeriod",
            "hour",
            "minute",
            "second",
            "fractionalSecondDigits",
            "dateStyle",
            "timeStyle",
        ] {
            if !matches!(ab(i.get_member(options, k))?, Value::Undefined) {
                need = false;
                break;
            }
        }
    }
    let o = i.new_object();
    if let Some(uo) = &user_obj {
        o.borrow_mut().proto = Some(uo.clone());
    }
    if need {
        for k in ["year", "month", "day", "hour", "minute", "second"] {
            set_data(&o, k, Value::str("numeric"));
        }
    }
    Ok(Value::Obj(o))
}

/// [`intl_delegate`] without ECMA-402: the `toLocale*`/`localeCompare` surface must still exist
/// (it's ECMA-262), so degrade the way engines built without i18n do — the locale-independent
/// equivalents. Services with no reasonable 262-only fallback report the missing feature.
#[cfg(not(feature = "intl"))]
pub(crate) fn intl_delegate(
    i: &mut Interp,
    service: &str,
    _locales: Value,
    _options: Value,
    method: &str,
    call_args: &[Value],
) -> Result<Value, Value> {
    match (service, method) {
        // String.prototype.localeCompare → code-unit order (the spec's only hard requirement
        // is a consistent total order over equal/before/after).
        ("Collator", "compare") => {
            let a = ab(i.to_string(&arg(call_args, 0)))?;
            let b = ab(i.to_string(&arg(call_args, 1)))?;
            Ok(Value::Num(match crate::jstr::cmp_units(&a, &b) {
                std::cmp::Ordering::Less => -1.0,
                std::cmp::Ordering::Equal => 0.0,
                std::cmp::Ordering::Greater => 1.0,
            }))
        }
        // Number/BigInt.prototype.toLocaleString → ToString.
        ("NumberFormat", "format") => Ok(Value::Str(ab(i.to_string(&arg(call_args, 0)))?)),
        // Date.prototype.toLocale{,Date,Time}String → the plain toString rendering.
        ("DateTimeFormat", "format") => {
            let t = match arg(call_args, 0) {
                Value::Num(t) => t,
                other => ab(i.to_number(&other))?,
            };
            Ok(Value::from_string(date::date_to_string(t)))
        }
        _ => Err(i.make_error(
            "TypeError",
            format!("Intl.{service} is unavailable: lumen was built without the `intl` feature"),
        )),
    }
}

/// Construct `Intl.<service>(locales, options)` and invoke `method(args…)` on it. Used to route the
/// `toLocale*`/`localeCompare` methods through the Intl services now that they exist.
#[cfg(feature = "intl")]
pub(crate) fn intl_delegate(
    i: &mut Interp,
    service: &str,
    locales: Value,
    options: Value,
    method: &str,
    call_args: &[Value],
) -> Result<Value, Value> {
    // Use the cached intrinsic (immune to tainted Intl globals), falling back to the global.
    let ctor = match i.extra_protos.get(format!("%Intl.{service}%").as_str()) {
        Some(c) => Value::Obj(c.clone()),
        None => {
            let intl = ab(i.get_member(&Value::Obj(i.global.clone()), "Intl"))?;
            ab(i.get_member(&intl, service))?
        }
    };
    let inst = ab(i.construct(ctor, &[locales, options]))?;
    let f = ab(i.get_member(&inst, method))?;
    ab(i.call(f, inst, call_args))
}

/// Proxy `[[OwnPropertyKeys]]`: the trap result (must be a list of strings/symbols) or the target's
/// own keys.
pub(crate) fn proxy_own_keys(
    i: &mut Interp,
    target: &Value,
    handler: &Value,
) -> Result<Vec<Value>, Value> {
    let trap = ab(i.get_member(handler, "ownKeys"))?;
    if matches!(trap, Value::Undefined | Value::Null) {
        // Forward to the target's [[OwnPropertyKeys]] (recursing for a proxy target).
        if let Some((t2, h2)) = proxy_pair(i, target) {
            return proxy_own_keys(i, &t2, &h2);
        }
        return Ok(match target {
            Value::Obj(t) => {
                // OrdinaryOwnPropertyKeys order: array-index keys ascending, then other string keys in
                // insertion order, then symbol keys (as their Symbol values) in insertion order.
                ordinary_own_keys_ordered(i, t)
                    .into_iter()
                    .map(|k| i.sym_from_key(&k).unwrap_or_else(|| Value::from_string(k)))
                    .collect()
            }
            _ => Vec::new(),
        });
    }
    if !trap.is_callable() {
        return Err(i.make_error("TypeError", "proxy 'ownKeys' trap is not callable"));
    }
    if trap.is_callable() {
        let res = ab(i.call(trap, handler.clone(), std::slice::from_ref(target)))?;
        if !matches!(res, Value::Obj(_)) {
            return Err(i.make_error("TypeError", "ownKeys trap must return an array-like object"));
        }
        let keys = ab(i.create_key_list_from_arraylike(&res))?;
        let mut key_strs: Vec<String> = Vec::with_capacity(keys.len());
        for k in &keys {
            key_strs.push(ab(i.to_property_key(k))?);
        }
        // No duplicate keys.
        let result_set: std::collections::HashSet<&str> =
            key_strs.iter().map(|s| s.as_str()).collect();
        if result_set.len() != key_strs.len() {
            return Err(i.make_error("TypeError", "ownKeys trap result has duplicate keys"));
        }
        // Invariants relative to the target's own keys / extensibility.
        if let Value::Obj(t) = target {
            let extensible = js_is_extensible(i, target)?;
            let keys = if let Some((t2, h2)) = proxy_pair(i, target) {
                proxy_own_keys(i, &t2, &h2)?
            } else {
                ordinary_own_keys_ordered(i, t)
                    .into_iter()
                    .map(|k| i.sym_from_key(&k).unwrap_or_else(|| Value::from_string(k)))
                    .collect()
            };
            let mut target_keys = Vec::with_capacity(keys.len());
            for key in keys {
                let k = ab(i.to_property_key(&key))?;
                let desc = own_property_descriptor(i, t, &k)?;
                let configurable = if matches!(desc, Value::Undefined) {
                    true
                } else {
                    let flag = ab(i.get_member(&desc, "configurable"))?;
                    i.to_boolean(&flag)
                };
                target_keys.push((k, configurable));
            }
            for (tk, conf) in &target_keys {
                if !conf && !result_set.contains(tk.as_str()) {
                    return Err(i.make_error(
                        "TypeError",
                        "ownKeys trap omitted a non-configurable target key",
                    ));
                }
            }
            if !extensible {
                for (tk, _) in &target_keys {
                    if !result_set.contains(tk.as_str()) {
                        return Err(i.make_error(
                            "TypeError",
                            "ownKeys trap omitted a key of a non-extensible target",
                        ));
                    }
                }
                if key_strs.len() != target_keys.len() {
                    return Err(i.make_error(
                        "TypeError",
                        "ownKeys trap added a key to a non-extensible target",
                    ));
                }
            }
        }
        Ok(keys)
    } else if let Value::Obj(t) = target {
        Ok(t.borrow()
            .props
            .keys()
            .into_iter()
            .map(|k| Value::Str(k.into()))
            .collect())
    } else {
        Ok(Vec::new())
    }
}

/// Proxy `[[GetPrototypeOf]]`: call the trap or forward to the target.
/// `[[IsExtensible]]`, proxy-aware (recurses into a proxy target, enforcing the trap invariant).
fn js_is_extensible(i: &mut Interp, obj: &Value) -> Result<bool, Value> {
    if let Some((target, handler)) = proxy_pair(i, obj) {
        if matches!(handler, Value::Null) {
            return Err(i.make_error("TypeError", "proxy is revoked"));
        }
        let trap = ab(i.get_member(&handler, "isExtensible"))?;
        if matches!(trap, Value::Undefined | Value::Null) {
            return js_is_extensible(i, &target);
        }
        if !trap.is_callable() {
            return Err(i.make_error("TypeError", "proxy 'isExtensible' trap is not callable"));
        }
        let res = ab(i.call(trap, handler, std::slice::from_ref(&target)))?;
        let result = i.to_boolean(&res);
        if result != js_is_extensible(i, &target)? {
            return Err(i.make_error("TypeError", "proxy 'isExtensible' must match the target"));
        }
        return Ok(result);
    }
    Ok(matches!(obj, Value::Obj(o) if o.borrow().extensible))
}

/// `[[SetPrototypeOf]]`, proxy-aware. Returns whether the operation succeeded (Reflect-style).
fn js_set_prototype_of(i: &mut Interp, obj: &Value, proto: &Value) -> Result<bool, Value> {
    let o = match obj {
        Value::Obj(o) => o.clone(),
        _ => return Ok(true),
    };
    if let Some((target, handler)) = proxy_pair(i, obj) {
        if matches!(handler, Value::Null) {
            return Err(i.make_error("TypeError", "proxy is revoked"));
        }
        let trap = ab(i.get_member(&handler, "setPrototypeOf"))?;
        if matches!(trap, Value::Undefined | Value::Null) {
            return js_set_prototype_of(i, &target, proto);
        }
        if !trap.is_callable() {
            return Err(i.make_error("TypeError", "proxy 'setPrototypeOf' trap is not callable"));
        }
        let res = ab(i.call(trap, handler, &[target.clone(), proto.clone()]))?;
        if !i.to_boolean(&res) {
            return Ok(false);
        }
        // Invariant: a non-extensible target's prototype can't be changed.
        if !js_is_extensible(i, &target)? {
            let cur = js_get_prototype_of(i, &target)?;
            if !i.strict_equals(proto, &cur) {
                return Err(i.make_error(
                    "TypeError",
                    "proxy 'setPrototypeOf' changed a non-extensible target's prototype",
                ));
            }
        }
        return Ok(true);
    }
    // Ordinary [[SetPrototypeOf]].
    let cur = o
        .borrow()
        .proto
        .clone()
        .map(Value::Obj)
        .unwrap_or(Value::Null);
    if i.strict_equals(proto, &cur) {
        return Ok(true);
    }
    // %Object.prototype% is an immutable-prototype exotic object: any actual change fails.
    if Rc::ptr_eq(&o, &i.object_proto) {
        return Ok(false);
    }
    if !o.borrow().extensible {
        return Ok(false);
    }
    // Cycle check: refuse if `o` already lies on the candidate prototype's chain (walking stops at
    // any proxy, whose [[GetPrototypeOf]] may be non-deterministic).
    let mut p = proto.clone();
    while let Value::Obj(po) = &p {
        if Rc::ptr_eq(po, &o) {
            return Ok(false);
        }
        if proxy_pair(i, &p).is_some() {
            break;
        }
        let next = po.borrow().proto.clone();
        p = match next {
            Some(n) => Value::Obj(n),
            None => break,
        };
    }
    // Any successful prototype swap invalidates every property-creation inline cache: a chain
    // that was proven clean at fill time may now route through different objects.
    crate::value::bump_proto_epoch();
    o.borrow_mut().proto = match proto {
        Value::Obj(p) => Some(p.clone()),
        _ => None,
    };
    Ok(true)
}

fn ta_byteoffset_get(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    let (info, _) = ta_receiver(i, &this)?;
    Ok(Value::Num(if i.ta_len(&info).is_none() {
        0.0
    } else {
        info.offset as f64
    }))
}

/// A proxy's own enumerable string keys (for Object.keys/values/entries): the ownKeys trap result
/// filtered by each key's [[GetOwnProperty]] enumerable flag.
pub(crate) fn proxy_enum_string_keys(i: &mut Interp, proxy: &Value) -> Result<Vec<Value>, Value> {
    let (target, handler) = proxy_pair(i, proxy).unwrap();
    let keys = proxy_own_keys(i, &target, &handler)?;
    let mut out = Vec::new();
    for k in keys {
        if let Value::Str(ks) = &k {
            if proxy_key_enumerable(i, &target, &handler, ks)? {
                out.push(k);
            }
        }
    }
    Ok(out)
}

/// `[[PreventExtensions]]`, proxy-aware. Returns whether it succeeded.
fn js_prevent_extensions(i: &mut Interp, obj: &Value) -> Result<bool, Value> {
    if let Some((target, handler)) = proxy_pair(i, obj) {
        if matches!(handler, Value::Null) {
            return Err(i.make_error("TypeError", "proxy is revoked"));
        }
        let trap = ab(i.get_member(&handler, "preventExtensions"))?;
        if matches!(trap, Value::Undefined | Value::Null) {
            return js_prevent_extensions(i, &target);
        }
        if !trap.is_callable() {
            return Err(i.make_error(
                "TypeError",
                "proxy 'preventExtensions' trap is not callable",
            ));
        }
        let res = ab(i.call(trap, handler, std::slice::from_ref(&target)))?;
        let ok = i.to_boolean(&res);
        // Invariant: a true result requires the target to actually be non-extensible.
        if ok && js_is_extensible(i, &target)? {
            return Err(i.make_error(
                "TypeError",
                "proxy 'preventExtensions' reported success but the target is extensible",
            ));
        }
        return Ok(ok);
    }
    if let Value::Obj(o) = obj {
        // TypedArray [[PreventExtensions]] refuses unless IsTypedArrayFixedLength: length-tracking
        // views, and any view over a resizable (non-shared) buffer, can change length.
        if let Some(info) = ta_info(i, o) {
            let resizable = Rc::as_ptr(o) as usize;
            let resizable = i
                .typed_arrays
                .backing(&resizable)
                .and_then(|b| match b {
                    crate::interpreter::buffers::Backing::Private(_) => None,
                    crate::interpreter::buffers::Backing::Published(v) => Some(v),
                })
                .is_some_and(|b| matches!(b.borrow().buffer_limits(), Some((_, true))));
            let shared = i.shared_buffers.contains_key(&info.buffer);
            if info.track || (resizable && !shared) {
                return Ok(false);
            }
        }
        o.borrow_mut().extensible = false;
    }
    Ok(true)
}

fn proxy_get_prototype(i: &mut Interp, target: &Value, handler: &Value) -> Result<Value, Value> {
    let trap = ab(i.get_member(handler, "getPrototypeOf"))?;
    if matches!(trap, Value::Undefined | Value::Null) {
        // Forward to the target's [[GetPrototypeOf]] (recursing for a proxy target).
        return js_get_prototype_of(i, target);
    }
    if !trap.is_callable() {
        return Err(i.make_error("TypeError", "proxy 'getPrototypeOf' trap is not callable"));
    }
    if trap.is_callable() {
        let res = ab(i.call(trap, handler.clone(), std::slice::from_ref(target)))?;
        if !matches!(res, Value::Obj(_) | Value::Null) {
            return Err(i.make_error(
                "TypeError",
                "getPrototypeOf trap must return an object or null",
            ));
        }
        // Step 9: IsExtensible(target) runs unconditionally (its trap is observable and may
        // throw); a non-extensible target pins the reported prototype to the real one (via the
        // target's own [[GetPrototypeOf]], which may itself be a trap).
        let extensible = js_is_extensible(i, target)?;
        if !extensible {
            let actual = js_get_prototype_of(i, target)?;
            if !i.strict_equals(&res, &actual) {
                return Err(i.make_error(
                    "TypeError",
                    "getPrototypeOf trap result differs from a non-extensible target's prototype",
                ));
            }
        }
        Ok(res)
    } else if let Value::Obj(t) = target {
        Ok(t.borrow()
            .proto
            .clone()
            .map(Value::Obj)
            .unwrap_or(Value::Null))
    } else {
        Ok(Value::Null)
    }
}

fn ta_length_get(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    let (info, _) = ta_receiver(i, &this)?;
    Ok(Value::Num(i.ta_len(&info).unwrap_or(0) as f64))
}

fn ta_buffer_get(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    let _ = ta_receiver(i, &this)?;
    let ptr = map_ptr(&this).unwrap();
    Ok(view_buffer(i, ptr))
}

pub(crate) fn view_buffer(i: &mut Interp, ptr: usize) -> Value {
    use crate::interpreter::buffers::Backing;
    let buffer = match i.typed_arrays.backing(&ptr) {
        None => return Value::Undefined,
        Some(Backing::Published(v)) => return Value::Obj(v.clone()),
        Some(Backing::Private(o)) => o.clone(),
    };
    // No JS can access this object until the brand and independent
    // lifetime are installed. Subarrays and later getters share it.
    let bytes = i.array_buffers[&(Rc::as_ptr(&buffer) as usize)].len();
    i.gc_pin(&buffer);
    buffer.borrow_mut().exotic = Exotic::ArrayBuffer {
        max_byte_length: bytes,
        resizable: false,
    };
    i.typed_arrays.publish(ptr, buffer.clone());
    Value::Obj(buffer)
}

/// If `v` is a Proxy, its (target, handler) pair.
pub(crate) fn proxy_pair(i: &Interp, v: &Value) -> Option<(Value, Value)> {
    if let Value::Obj(o) = v {
        i.proxy_at(o)
    } else {
        None
    }
}

fn ta_bytelength_get(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    let (info, _) = ta_receiver(i, &this)?;
    Ok(Value::Num(
        (i.ta_len(&info).unwrap_or(0) * info.kind.elsize()) as f64,
    ))
}

/// `[[GetPrototypeOf]]`, proxy-aware.
pub(crate) fn js_get_prototype_of(i: &mut Interp, obj: &Value) -> Result<Value, Value> {
    if let Some((target, handler)) = proxy_pair(i, obj) {
        if matches!(handler, Value::Null) {
            return Err(i.make_error("TypeError", "proxy is revoked"));
        }
        return proxy_get_prototype(i, &target, &handler);
    }
    Ok(match obj {
        Value::Obj(o) => o
            .borrow()
            .proto
            .clone()
            .map(Value::Obj)
            .unwrap_or(Value::Null),
        _ => Value::Null,
    })
}

/// Proxy `[[DefineOwnProperty]]`: call the trap (ToBoolean its result) or forward to the target.
/// Proxy `[[GetOwnProperty]]`: the trap result as a descriptor object (or undefined), enforcing the
/// absent-property invariant; a missing trap forwards to the target (recursing for a proxy target).
/// Trap-aware HasOwnProperty (for CopyNameAndLength across realm boundaries).
pub(crate) fn has_own_property_trapped(
    i: &mut Interp,
    v: &Value,
    key: &str,
) -> Result<bool, Value> {
    if let Some((t, h)) = proxy_pair(i, v) {
        return Ok(!matches!(
            proxy_gopd_value(i, &t, &h, key)?,
            Value::Undefined
        ));
    }
    Ok(matches!(v, Value::Obj(o) if o.borrow().props.contains(key)))
}

/// `[[GetOwnProperty]]` as a descriptor object (or undefined), through the exotic behavior of
/// mapped arguments, typed arrays, proxies, and module namespaces.
fn own_property_descriptor(i: &mut Interp, o: &Gc, key: &str) -> Result<Value, Value> {
    Ok(match own_property_record(i, o, key)? {
        Some(prop) => descriptor_from_prop(i, prop),
        None => Value::Undefined,
    })
}

/// `[[GetOwnProperty]]` as a complete descriptor record, for internal checks that must not read
/// the fields back through an observable object.
fn own_property_record(i: &mut Interp, o: &Gc, key: &str) -> Result<Option<Property>, Value> {
    // A mapped arguments index reports the live parameter value.
    if let Some(v) = i.mapped_arg_value(Rc::as_ptr(o) as usize, key) {
        if let Some(p) = o.borrow_mut().props.get_mut(key) {
            p.set_value(v);
        }
    }
    // A TypedArray canonical numeric index is an own data property reading from the buffer; a
    // canonical-but-out-of-range index has no own property (a non-canonical key like "1.0" or
    // "+1" is an ordinary property, handled below).
    if let Some(info) = ta_info(i, o) {
        if i.canonical_numeric_index(key).is_some() {
            return Ok(match i.ta_index_kind(&info, key) {
                TaIndex::Element(idx) => {
                    let val = i.ta_read(&info, idx);
                    let mutable = !i.immutable_buffers.contains(&info.buffer);
                    Some(Property::data(val, mutable, true, mutable))
                }
                _ => None,
            });
        }
    }
    if let Some((target, handler)) = proxy_pair(i, &Value::Obj(o.clone())) {
        return proxy_gopd_record(i, &target, &handler, key);
    }
    let ptr = Rc::as_ptr(o) as usize;
    if i.is_namespace(ptr) {
        if let Some(res) = i.namespace_own_property(ptr, key) {
            return ab(res).map(Some);
        }
    }
    Ok(i.own_property(o, key))
}

pub(crate) fn proxy_gopd_value(
    i: &mut Interp,
    target: &Value,
    handler: &Value,
    key: &str,
) -> Result<Value, Value> {
    Ok(match proxy_gopd_record(i, target, handler, key)? {
        Some(prop) => descriptor_from_prop(i, prop),
        None => Value::Undefined,
    })
}

fn proxy_gopd_record(
    i: &mut Interp,
    target: &Value,
    handler: &Value,
    key: &str,
) -> Result<Option<Property>, Value> {
    if matches!(handler, Value::Null) {
        return Err(i.make_error("TypeError", "proxy is revoked"));
    }
    let trap = ab(i.get_member(handler, "getOwnPropertyDescriptor"))?;
    let Value::Obj(t) = target else {
        return Ok(None);
    };
    if matches!(trap, Value::Undefined | Value::Null) {
        return own_property_record(i, t, key);
    }
    if !trap.is_callable() {
        return Err(i.make_error(
            "TypeError",
            "proxy 'getOwnPropertyDescriptor' trap is not callable",
        ));
    }
    let key_val = i.sym_from_key(key).unwrap_or_else(|| Value::str(key));
    let res = ab(i.call(trap, handler.clone(), &[target.clone(), key_val]))?;
    if !matches!(res, Value::Undefined | Value::Obj(_)) {
        return Err(i.make_error(
            "TypeError",
            "getOwnPropertyDescriptor trap must return an object or undefined",
        ));
    }
    let target_prop = own_property_record(i, t, key)?;
    if matches!(res, Value::Undefined) {
        // The trap may report a property absent only if the target permits it.
        if let Some(p) = target_prop {
            if !p.configurable() {
                return Err(i.make_error(
                    "TypeError",
                    "gOPD trap reported undefined for a non-configurable property",
                ));
            }
            if !js_is_extensible(i, target)? {
                return Err(i.make_error(
                    "TypeError",
                    "gOPD trap reported undefined for a non-extensible target's property",
                ));
            }
        }
        return Ok(None);
    }
    // The target is observed before the trap result: converting the result can run getters that
    // change the target.
    let extensible = js_is_extensible(i, target)?;
    // Absent fields count as their defaults, so an empty result is non-configurable.
    let reported = complete_descriptor(ab(build_partial(i, &res))?);
    let Some(p) = target_prop else {
        // A property the target lacks may be reported only on an extensible target, and only as
        // configurable.
        if !extensible {
            return Err(i.make_error(
                "TypeError",
                "gOPD trap reported a property missing from a non-extensible target",
            ));
        }
        if !reported.configurable() {
            return Err(i.make_error(
                "TypeError",
                "gOPD trap reported a non-configurable descriptor the target lacks",
            ));
        }
        return Ok(Some(reported));
    };
    if p.configurable() {
        if !reported.configurable() {
            return Err(i.make_error(
                "TypeError",
                "gOPD trap reported non-configurable for a configurable target property",
            ));
        }
        return Ok(Some(reported));
    }
    // A non-configurable target property pins the reported descriptor: configurability,
    // enumerability and the data/accessor shape must all match (IsCompatiblePropertyDescriptor).
    if reported.configurable() {
        return Err(i.make_error(
            "TypeError",
            format!(
                "proxy can't report an existing non-configurable property '{key}' as configurable"
            ),
        ));
    }
    if reported.enumerable() != p.enumerable() {
        return Err(i.make_error(
            "TypeError",
            format!("proxy can't report a different 'enumerable' for '{key}' when the target property is not configurable"),
        ));
    }
    if reported.accessor() != p.accessor() {
        return Err(i.make_error(
            "TypeError",
            format!("proxy can't report a differently-shaped descriptor for the non-configurable property '{key}'"),
        ));
    }
    if p.accessor() {
        let same_fn = |a: Option<&Value>, b: Option<&Value>| {
            same_value(
                a.unwrap_or(&Value::Undefined),
                b.unwrap_or(&Value::Undefined),
            )
        };
        if !same_fn(reported.getter(), p.getter()) {
            return Err(i.make_error(
                "TypeError",
                format!(
                    "proxy must report the same getter for the non-configurable property '{key}'"
                ),
            ));
        }
        if !same_fn(reported.setter(), p.setter()) {
            return Err(i.make_error(
                "TypeError",
                format!(
                    "proxy must report the same setter for the non-configurable property '{key}'"
                ),
            ));
        }
    } else if p.writable() {
        if !reported.writable() {
            return Err(i.make_error(
                "TypeError",
                "gOPD trap reported non-writable for a writable target property",
            ));
        }
    } else {
        if reported.writable() {
            return Err(i.make_error(
                "TypeError",
                format!("proxy can't report a non-configurable, non-writable property '{key}' as writable"),
            ));
        }
        if !same_value(&reported.value(), &p.value()) {
            return Err(i.make_error(
                "TypeError",
                format!("proxy must report the same value for the non-writable, non-configurable property '{key}'"),
            ));
        }
    }
    Ok(Some(reported))
}

fn proxy_key_enumerable(
    i: &mut Interp,
    target: &Value,
    handler: &Value,
    key: &str,
) -> Result<bool, Value> {
    Ok(proxy_gopd_record(i, target, handler, key)?.is_some_and(|p| p.enumerable()))
}

fn proxy_define_property(
    i: &mut Interp,
    target: &Value,
    handler: &Value,
    key: &str,
    desc: &Value,
) -> Result<bool, Abrupt> {
    proxy_define_property_input(i, target, handler, key, DescriptorInput::Object(desc))
}

fn proxy_define_property_input(
    i: &mut Interp,
    target: &Value,
    handler: &Value,
    key: &str,
    desc: DescriptorInput<'_>,
) -> Result<bool, Abrupt> {
    let trap = i.get_member(handler, "defineProperty")?;
    if matches!(trap, Value::Undefined | Value::Null) {
        if let Some((t2, h2)) = proxy_pair(i, target) {
            return proxy_define_property_input(i, &t2, &h2, key, desc);
        }
        return if let Value::Obj(t) = target {
            define_own_property_input(i, t, key, desc)
        } else {
            Ok(false)
        };
    }
    if !trap.is_callable() {
        return Err(i.throw("TypeError", "proxy 'defineProperty' trap is not callable"));
    }
    let key_val = i.sym_from_key(key).unwrap_or_else(|| Value::str(key));
    // The trap receives FromPropertyDescriptor(desc): a fresh object holding only the present
    // fields, in the spec's order (value, writable, get, set, enumerable, configurable).
    let pd = desc.read(i)?;
    let norm = i.new_object();
    if let Some(v) = &pd.value {
        set_data(&norm, "value", v.clone());
    }
    if let Some(w) = pd.writable {
        set_data(&norm, "writable", Value::Bool(w));
    }
    if let Some(g) = &pd.get {
        set_data(&norm, "get", g.clone());
    }
    if let Some(st) = &pd.set {
        set_data(&norm, "set", st.clone());
    }
    if let Some(e) = pd.enumerable {
        set_data(&norm, "enumerable", Value::Bool(e));
    }
    if let Some(c) = pd.configurable {
        set_data(&norm, "configurable", Value::Bool(c));
    }
    let res = i.call(
        trap,
        handler.clone(),
        &[target.clone(), key_val, Value::Obj(norm)],
    )?;
    if !i.to_boolean(&res) {
        return Ok(false);
    }
    // Invariants relative to the target's existing property and extensibility.
    let setting_config_false = matches!(pd.configurable, Some(false));
    if let Value::Obj(t) = target {
        let tprop = i.own_property(t, key);
        let extensible = t.borrow().extensible;
        match tprop {
            None => {
                if !extensible {
                    return Err(i.throw(
                        "TypeError",
                        "proxy 'defineProperty' added a property to a non-extensible target",
                    ));
                }
                if setting_config_false {
                    return Err(i.throw(
                        "TypeError",
                        "proxy 'defineProperty' defined a non-configurable property the target lacks",
                    ));
                }
            }
            Some(p) => {
                if setting_config_false && p.configurable() {
                    return Err(i.throw(
                        "TypeError",
                        "proxy 'defineProperty' made a configurable target property non-configurable",
                    ));
                }
                // IsCompatiblePropertyDescriptor: a non-configurable target property can't be
                // redefined as configurable, change enumerability, or switch shape.
                if !p.configurable() && matches!(pd.configurable, Some(true)) {
                    return Err(i.throw(
                        "TypeError",
                        "proxy 'defineProperty' made a non-configurable target property configurable",
                    ));
                }
                if !p.configurable() {
                    if let Some(e) = pd.enumerable {
                        if e != p.enumerable() {
                            return Err(i.throw(
                                "TypeError",
                                format!("proxy can't report a different 'enumerable' for '{key}' when the target property is not configurable"),
                            ));
                        }
                    }
                    let rep_acc = pd.get.is_some() || pd.set.is_some();
                    let rep_data = pd.value.is_some() || pd.writable.is_some();
                    if (rep_acc && !p.accessor()) || (rep_data && p.accessor()) {
                        return Err(i.throw(
                            "TypeError",
                            format!("proxy can't change the descriptor shape of the non-configurable property '{key}'"),
                        ));
                    }
                    if p.accessor() {
                        let same_fn = |a: &Option<Value>, b: &Option<Value>| match (a, b) {
                            (Some(x), Some(y)) => same_value(x, y),
                            (None, None) => true,
                            (Some(x), None) | (None, Some(x)) => matches!(x, Value::Undefined),
                        };
                        if pd.get.is_some() && !same_fn(&pd.get, &p.getter().cloned()) {
                            return Err(i.throw(
                                "TypeError",
                                format!("proxy must define the same getter for the non-configurable property '{key}'"),
                            ));
                        }
                        if pd.set.is_some() && !same_fn(&pd.set, &p.setter().cloned()) {
                            return Err(i.throw(
                                "TypeError",
                                format!("proxy must define the same setter for the non-configurable property '{key}'"),
                            ));
                        }
                    }
                }
                if !p.configurable() && !p.accessor() && !p.writable() {
                    if matches!(pd.writable, Some(true)) {
                        return Err(i.throw(
                            "TypeError",
                            "proxy 'defineProperty' made a non-writable property writable",
                        ));
                    }
                    // A non-configurable, non-writable data property's value can't be changed.
                    if let Some(v) = &pd.value {
                        if !i.strict_equals(v, &p.value()) {
                            return Err(i.throw(
                                "TypeError",
                                "proxy 'defineProperty' changed a non-configurable non-writable value",
                            ));
                        }
                    }
                }
                // Step 16.c: a non-configurable *writable* data target can't be reported non-writable.
                if !p.configurable()
                    && !p.accessor()
                    && p.writable()
                    && matches!(pd.writable, Some(false))
                {
                    return Err(i.throw(
                        "TypeError",
                        "proxy 'defineProperty' reported a non-configurable writable property as non-writable",
                    ));
                }
            }
        }
    }
    Ok(true)
}

/// `(info, detached)` for a TypedArray receiver, or a TypeError (brand check for the meta getters).
fn ta_receiver(i: &mut Interp, this: &Value) -> Result<(crate::value::TaInfo, bool), Value> {
    let ptr = map_ptr(this).filter(|p| i.typed_arrays.contains_key(p));
    match ptr {
        Some(p) => {
            let info = i.typed_arrays[&p];
            Ok((info, !i.array_buffers.contains_key(&info.buffer)))
        }
        None => Err(i.make_error(
            "TypeError",
            "TypedArray.prototype accessor called on a non-TypedArray",
        )),
    }
}

/// RequireObjectCoercible for an `Array.prototype` method receiver (null/undefined → TypeError).
fn arr_require_coercible(i: &mut Interp, this: &Value) -> Result<(), Value> {
    if matches!(this, Value::Undefined | Value::Null) {
        return Err(i.make_error(
            "TypeError",
            "Array.prototype method called on null or undefined",
        ));
    }
    Ok(())
}

/// TypedArray info for `o`, if it is one.
pub(crate) fn ta_info(i: &Interp, o: &Gc) -> Option<crate::value::TaInfo> {
    i.typed_arrays.get(&(Rc::as_ptr(o) as usize)).copied()
}

/// ToObject for an `Object.*` argument: an object is returned as-is, a primitive is boxed to its
/// wrapper object, and null/undefined throw a TypeError.
fn to_object_arg(i: &mut Interp, v: Value, method: &str) -> Result<Gc, Value> {
    match v {
        Value::Obj(o) => Ok(o),
        Value::Undefined | Value::Null => {
            Err(i.make_error("TypeError", format!("{method} called on null or undefined")))
        }
        other => match box_primitive(i, other) {
            Value::Obj(o) => Ok(o),
            _ => Err(i.make_error("TypeError", "ToObject failed")),
        },
    }
}

/// A Promise combinator (`Promise.all`/`race`/…) requires `this` to be a constructor.
/// ToObject for a generic `Array.prototype` method receiver: primitives are boxed (so the method
/// reads the inherited array-like properties), null/undefined throw.
fn arr_to_object(i: &mut Interp, this: &Value) -> Result<Gc, Value> {
    to_object_arg(i, this.clone(), "Array.prototype method")
}

/// Set(to, key, value) with Throw=true, for Object.assign: a non-writable data property or a
/// setter-less accessor (own or inherited along the chain) makes the assignment throw a TypeError.
fn assign_set(i: &mut Interp, to: &Value, key: &str, value: Value) -> Result<(), Value> {
    // Set(to, key, value, true): a false [[Set]] throws even in sloppy mode (read-only
    // properties, and property creation on a non-extensible/sealed target).
    set_throw(i, to, key, value)
}

/// IsArray, seeing through proxies (a Proxy whose target is an Array is itself an Array).
pub(crate) fn json_is_array(i: &mut Interp, v: &Value) -> Result<bool, Value> {
    if let Some((target, handler)) = proxy_pair(i, v) {
        if matches!(handler, Value::Null) {
            return Err(i.make_error("TypeError", "Cannot perform IsArray on a revoked Proxy"));
        }
        return json_is_array(i, &target);
    }
    Ok(matches!(v, Value::Obj(o) if matches!(o.borrow().exotic, Exotic::Array)))
}

/// EnumerableOwnProperties for Object.values/entries: for each own string key (in order), do
/// [[GetOwnProperty]] then — if enumerable — [[Get]] the value, interleaved per key (matters for the
/// observable trap order on proxies). `entries` controls value vs `[key, value]` output.
fn enumerable_own_value_list(i: &mut Interp, o: &Value, entries: bool) -> Result<Value, Value> {
    let mut out = Vec::new();
    if let Some((t, h)) = proxy_pair(i, o) {
        for k in proxy_own_keys(i, &t, &h)? {
            if let Value::Str(ks) = &k {
                if proxy_key_enumerable(i, &t, &h, ks)? {
                    let v = ab(i.get_member(o, ks))?;
                    out.push(if entries {
                        i.make_array(vec![Value::Str(ks.clone()), v])
                    } else {
                        v
                    });
                }
            }
        }
    } else if let Some(info) = o.as_obj().and_then(|obj| ta_info(i, obj)) {
        // A TypedArray's enumerable own properties are its integer indices (plus any expandos).
        let n = i.ta_len(&info).unwrap_or(0);
        for idx in 0..n {
            let v = i.ta_read(&info, idx);
            out.push(if entries {
                i.make_array(vec![Value::from_string(idx.to_string()), v])
            } else {
                v
            });
        }
        let expandos: Vec<Rc<str>> = o
            .as_obj()
            .map(|obj| {
                obj.borrow()
                    .props
                    .ordered_keys()
                    .into_iter()
                    .filter(|k| {
                        !Interp::is_sym_key(k) && k.parse::<usize>().is_err()
                    })
                    .collect()
            })
            .unwrap_or_default();
        for k in expandos {
            let enumerable = o
                .as_obj()
                .and_then(|obj| obj.borrow().props.get(&k).map(|p| p.enumerable()));
            if enumerable == Some(true) {
                let v = ab(i.get_member(o, &k))?;
                out.push(if entries {
                    i.make_array(vec![Value::Str(k.clone().into()), v])
                } else {
                    v
                });
            }
        }
    } else {
        if let Some(obj) = o.as_obj() {
            let b = obj.borrow();
            if b.ic_plain.get() && matches!(b.exotic, Exotic::None) {
                // Preflight the entire list. Even one getter could change
                // the descriptors of later keys or remove them altogether.
                if let Some(named) = b.props.enumerable_named() {
                    if named.clone().all(|(_, _, p)| !p.accessor()) {
                        let values = named
                            .map(|(slot, key, p)| {
                                if entries {
                                    i.make_entry_pair(
                                        Value::Str(b.props.enumeration_string(slot, key)),
                                        p.value(),
                                    )
                                } else {
                                    p.value()
                                }
                            })
                            .collect();
                        return Ok(i.make_array(values));
                    }
                }
            }
        }
        // EnumerableOwnProperties: snapshot the key list, but re-read each property's descriptor
        // just before its Get — a getter may delete or hide keys not yet visited.
        let keys: Vec<Rc<str>> = o
            .as_obj()
            .map(|obj| {
                obj.borrow()
                    .props
                    .ordered_keys()
                    .into_iter()
                    .filter(|k| !Interp::is_sym_key(k))
                    .collect()
            })
            .unwrap_or_default();
        for k in keys {
            let live = o
                .as_obj()
                .and_then(|obj| obj.borrow().props.get(&k).map(|p| p.enumerable()));
            if live != Some(true) {
                continue;
            }
            let v = ab(i.get_member(o, &k))?;
            out.push(if entries {
                i.make_array(vec![Value::Str(k.into()), v])
            } else {
                v
            });
        }
    }
    Ok(i.make_array(out))
}

fn global_fn(it: &Interp, name: &str, len: usize, f: NativeFn) {
    let func = it.make_native(name, len, f);
    set_builtin(&it.global, name, Value::Obj(func));
}

// ---------------------------------------------------------------------------------------------
// Function.prototype
// ---------------------------------------------------------------------------------------------

/// CreateDataPropertyOrThrow: like `json_create_data_prop` but a false [[DefineOwnProperty]]
/// result (e.g. a non-extensible target) throws a TypeError instead of being ignored.
fn json_create_data_prop_or_throw(
    i: &mut Interp,
    holder: &Value,
    key: &str,
    v: Value,
) -> Result<(), Value> {
    let ok = ab(create_data_property(i, holder, key, v))?;
    if !ok {
        return Err(i.make_error("TypeError", "cannot create data property"));
    }
    Ok(())
}

/// OrdinarySet(target, key, value, receiver): walks target's prototype chain to find the controlling
/// descriptor, then applies the result on `receiver` (which may differ from `target`). Returns the
/// success boolean. Proxies on the chain fall back to the receiver-less [[Set]].
fn reflect_ordinary_set(
    i: &mut Interp,
    target: &Value,
    key: &str,
    value: Value,
    receiver: &Value,
) -> Result<bool, Value> {
    // Integer-indexed exotic [[Set]]: a canonical numeric index on a TypedArray is handled by
    // TypedArraySetElement (which coerces the value unconditionally, writing only when the index is
    // in range) and never falls back to creating an ordinary shadowing property.
    // A module namespace exotic object's [[Set]] always returns false.
    if let Value::Obj(o) = target {
        if i.is_namespace(Rc::as_ptr(o) as usize) {
            return Ok(false);
        }
    }
    let mut current = target.clone();
    loop {
        if proxy_pair(i, &current).is_some() {
            // A proxy's [[Set]] returns its own success boolean (via the trap or a forwarded [[Set]]).
            return ab(i.set_member_recv(&current, key, value, receiver.clone()));
        }
        // Integer-indexed exotic [[Set]] — applies to the target or any TypedArray reached along
        // the prototype chain. With the TypedArray itself as receiver, TypedArraySetElement
        // coerces unconditionally and writes only in-range; with a foreign receiver, a valid
        // index acts as a writable data property (created on the receiver) and a canonical
        // non-index is an inert success.
        if let Some(info) = map_ptr(&current).and_then(|p| i.typed_arrays.get(&p).copied()) {
            if i.canonical_numeric_index(key).is_some() {
                if i.immutable_buffers.contains(&info.buffer) {
                    return Ok(false);
                }
                let same = matches!((&current, receiver), (Value::Obj(a), Value::Obj(b)) if Rc::ptr_eq(a, b));
                if same {
                    if info.kind.is_bigint() {
                        let n = ab(i.to_bigint(&value))?;
                        if let TaIndex::Element(idx) = i.ta_index_kind(&info, key) {
                            i.ta_write_bigint(&info, idx, n.to_i128_wrapping());
                        }
                    } else {
                        let n = ab(i.to_number(&value))?;
                        if let TaIndex::Element(idx) = i.ta_index_kind(&info, key) {
                            i.ta_write(&info, idx, n);
                        }
                    }
                    return Ok(true);
                }
                match i.ta_index_kind(&info, key) {
                    TaIndex::Exotic => return Ok(true),
                    TaIndex::Element(_) => {
                        return reflect_define_on_receiver(i, receiver, key, value);
                    }
                    TaIndex::Ordinary => {}
                }
            }
        }
        let obj = match &current {
            Value::Obj(o) => o.clone(),
            _ => return Ok(false),
        };
        let own = obj.borrow().props.get(key).cloned();
        match own {
            Some(p) if p.accessor() => {
                return match p.setter().cloned() {
                    Some(setter) if setter.is_callable() => {
                        ab(i.call(setter, receiver.clone(), &[value]))?;
                        Ok(true)
                    }
                    _ => Ok(false),
                };
            }
            Some(p) => {
                if !p.writable() {
                    return Ok(false);
                }
                return reflect_define_on_receiver(i, receiver, key, value);
            }
            None => {
                let proto = obj.borrow().proto.clone();
                match proto {
                    Some(pp) => current = Value::Obj(pp),
                    None => return reflect_define_on_receiver(i, receiver, key, value),
                }
            }
        }
    }
}

/// Apply a writable data assignment to `receiver`: update an existing writable data property, or
/// CreateDataProperty when absent (respecting extensibility); accessor/non-writable existing → false.
pub(crate) fn reflect_define_on_receiver(
    i: &mut Interp,
    receiver: &Value,
    key: &str,
    value: Value,
) -> Result<bool, Value> {
    if proxy_pair(i, receiver).is_some() {
        let (target, handler) = proxy_pair(i, receiver).unwrap();
        // OrdinarySetWithOwnDescriptor: the receiver's [[GetOwnProperty]] runs first (its trap is
        // observable); an existing accessor or non-writable property rejects, an existing data
        // property is redefined with just {value}, and an absent one gets CreateDataProperty.
        let existing = proxy_gopd_value(i, &target, &handler, key)?;
        let desc = i.new_object();
        if let Value::Obj(d) = &existing {
            let (is_accessor, writable) = {
                let db = d.borrow();
                (
                    db.props.contains("get") || db.props.contains("set"),
                    matches!(
                        db.props.get("writable").map(|p| p.value()),
                        Some(Value::Bool(true))
                    ),
                )
            };
            if is_accessor || !writable {
                return Ok(false);
            }
            set_data(&desc, "value", value);
        } else {
            set_data(&desc, "value", value);
            set_data(&desc, "writable", Value::Bool(true));
            set_data(&desc, "enumerable", Value::Bool(true));
            set_data(&desc, "configurable", Value::Bool(true));
        }
        return ab(proxy_define_property(
            i,
            &target,
            &handler,
            key,
            &Value::Obj(desc),
        ));
    }
    let ro = match receiver {
        Value::Obj(o) => o.clone(),
        _ => return Ok(false),
    };
    // A TypedArray receiver's integer index is written through its exotic [[DefineOwnProperty]]
    // (CreateDataProperty semantics), not stored as an ordinary property.
    if let Some(info) = ta_info(i, &ro) {
        if i.canonical_numeric_index(key).is_some() {
            return match i.ta_index_kind(&info, key) {
                TaIndex::Element(idx) => {
                    ab(i.ta_store(&info, idx, &value))?;
                    Ok(true)
                }
                _ => Ok(false),
            };
        }
    }
    // An Array receiver's `length` (and index writes) go through the exotic [[Set]] semantics
    // (double coercion, RangeError, truncation) rather than a raw property write.
    if matches!(ro.borrow().exotic, Exotic::Array) {
        let saved = i.strict;
        i.strict = false;
        let r = i.set_member_recv(&Value::Obj(ro.clone()), key, value, Value::Obj(ro.clone()));
        i.strict = saved;
        return ab(r);
    }
    let existing = ro.borrow().props.get(key).cloned();
    match existing {
        Some(ep) if ep.accessor() || !ep.writable() => Ok(false),
        Some(_) => {
            ro.borrow_mut().props.get_mut(key).unwrap().set_value(value);
            Ok(true)
        }
        None => {
            if !ro.borrow().extensible {
                return Ok(false);
            }
            ro.borrow_mut()
                .props
                .insert(key, Property::data(value, true, true, true));
            Ok(true)
        }
    }
}

/// OrdinaryGet(target, key, receiver): walk target's chain; a data property returns its value, an
/// accessor invokes its getter with `receiver` as `this`. Proxies on the chain fall back to the
/// receiver-less [[Get]].
pub(crate) fn reflect_ordinary_get(
    i: &mut Interp,
    target: &Value,
    key: &str,
    receiver: &Value,
) -> Result<Value, Value> {
    let mut current = target.clone();
    loop {
        if proxy_pair(i, &current).is_some() {
            // A proxy's [[Get]](P, Receiver) threads the explicit receiver.
            return ab(i.get_member_recv(&current, key, receiver.clone()));
        }
        let obj = match &current {
            Value::Obj(o) => o.clone(),
            _ => return Ok(Value::Undefined),
        };
        // A deferred namespace on the chain triggers its module's evaluation before the read.
        ab(i.defer_trigger(&obj, Some(key)))?;
        // A module namespace's [[Get]] reads the export's live value (throwing for a TDZ binding).
        let ptr = Rc::as_ptr(&obj) as usize;
        if i.is_namespace(ptr) {
            if let Some(res) = i.namespace_own_property(ptr, key) {
                return Ok(ab(res)?.into_value());
            }
        }
        // A TypedArray's integer-indexed elements are own properties; a canonical-numeric
        // non-index short-circuits to undefined without consulting the prototype chain.
        if let Some(info) = i.typed_arrays.get(&ptr).copied() {
            match i.ta_index_kind(&info, key) {
                TaIndex::Element(idx) => return Ok(i.ta_read(&info, idx)),
                TaIndex::Exotic => return Ok(Value::Undefined),
                TaIndex::Ordinary => {}
            }
        }
        if let Some(value) = i.activation_property(&obj, key) {
            return Ok(value);
        }
        let own = obj.borrow().props.get(key).cloned();
        match own {
            Some(p) if p.accessor() => {
                return match p.getter().cloned() {
                    Some(g) if g.is_callable() => ab(i.call(g, receiver.clone(), &[])),
                    _ => Ok(Value::Undefined),
                };
            }
            Some(p) => return Ok(p.into_value()),
            None => {
                let proto = obj.borrow().proto.clone();
                match proto {
                    Some(pp) => current = Value::Obj(pp),
                    None => return Ok(Value::Undefined),
                }
            }
        }
    }
}

/// DeletePropertyOrThrow uses the same [[Delete]] as a strict delete expression.
/// A comparator or getter may have changed which indices exist.
fn delete_or_throw(i: &mut Interp, holder: &Value, key: &str) -> Result<(), Value> {
    ab(i.delete_prop_with(holder, key, true))?;
    Ok(())
}

fn set_internal_obj(target: &Value, key: &str, v: Value) {
    if let Value::Obj(o) = target {
        o.borrow_mut()
            .props
            .insert(key, Property::data(v, true, false, false));
    }
}

fn make_aggregate_error(i: &mut Interp, errors: Value) -> Result<Value, Value> {
    let ctor = ab(i.get_member(&Value::Obj(i.global.clone()), "AggregateError"))?;
    ab(i.construct(ctor, &[errors]))
}

/// `Promise.resolve(x)` as a value helper (returns existing promises unchanged).
fn promise_resolve_value(i: &mut Interp, v: Value) -> Value {
    if i.is_promise_value(&v) {
        return v;
    }
    let p = i.new_promise();
    i.resolve_promise(&p, v);
    p
}

/// Sentinel call slot for a function-targeted proxy, so `is_callable()` is true; the actual
/// dispatch happens in `call_inner`/`construct_inner` via the proxies table (this never runs).
fn proxy_uncallable(i: &mut Interp, _t: Value, _a: &[Value]) -> Result<Value, Value> {
    Err(i.make_error("TypeError", "proxy call dispatch error"))
}

/// OrdinaryCreateFromConstructor: a new object whose [[Prototype]] is `new.target.prototype` when
/// that's an object (subclassing / Reflect.construct), else the named intrinsic prototype. Safe to
/// call from any native constructor: outside a `new`, `new_target` is Undefined so the default wins.
/// CanBeHeldWeakly: an object, or a non-registered (collectable) symbol.
fn can_be_held_weakly(i: &Interp, v: &Value) -> bool {
    match v {
        Value::Obj(_) => true,
        Value::Sym(s) => {
            let _ = i;
            !crate::interpreter::sym_for_contains(s)
        }
        _ => false,
    }
}

/// Decode (sec-decodeuri-decode): percent-escapes become bytes, validated as strict UTF-8 per
/// sequence (a bad hex digit, truncated escape, stray continuation byte, overlong form, encoded
/// surrogate, or > U+10FFFF is a URIError -> None). An escape whose decoded octet is an ASCII
/// character in `preserve` (decodeURI's reservedSet) keeps its original `%XX` text instead.
fn uri_decode(s: &str, preserve: &str) -> Option<String> {
    fn hex_at(bytes: &[u8], i: usize) -> Option<u8> {
        if i + 2 >= bytes.len() || bytes[i] != b'%' {
            return None;
        }
        let h = (bytes[i + 1] as char).to_digit(16)?;
        let l = (bytes[i + 2] as char).to_digit(16)?;
        Some((h * 16 + l) as u8)
    }
    let bytes = s.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            let c = s[i..].chars().next()?;
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        let start = i;
        let b0 = hex_at(bytes, i)?;
        i += 3;
        if b0 < 0x80 {
            let c = b0 as char;
            if preserve.contains(c) {
                out.push_str(&s[start..i]);
            } else {
                out.push(c);
            }
            continue;
        }
        let cont = match b0 {
            0xC2..=0xDF => 1,
            0xE0..=0xEF => 2,
            0xF0..=0xF4 => 3,
            _ => return None,
        };
        let mut buf = [b0, 0, 0, 0];
        for k in 0..cont {
            let bc = hex_at(bytes, i)?;
            if bc & 0xC0 != 0x80 {
                return None;
            }
            buf[k + 1] = bc;
            i += 3;
        }
        let decoded = std::str::from_utf8(&buf[..cont + 1]).ok()?;
        for c in decoded.chars() {
            let cp = c as u32;
            if cp >= crate::jstr::SMUGGLE_BASE {
                // A real code point in the lone-surrogate smuggle range must take the
                // engine's smuggled-pair representation (see jstr).
                out.push_str(&crate::jstr::from_code_points(&[cp]));
            } else {
                out.push(c);
            }
        }
    }
    Some(out)
}

// ---------------------------------------------------------------------------------------------
// ArrayBuffer + TypedArrays. Backing bytes live in `Interp::array_buffers`; each view's state in
// `Interp::typed_arrays`. Integer-index get/set is wired in `get_member`/`set_member`; the named
// metadata (length/byteLength/byteOffset/buffer/BYTES_PER_ELEMENT) is stored as real own props.
// ---------------------------------------------------------------------------------------------

/// SetIntegrityLevel(obj, frozen?): PreventExtensions then make every own property non-configurable
/// (and, when freezing, non-writable for data properties), all through trap-aware operations.
fn set_integrity_level(i: &mut Interp, obj: &Value, freeze: bool) -> Result<bool, Value> {
    if !matches!(obj, Value::Obj(_)) {
        return Ok(true);
    }
    if !js_prevent_extensions(i, obj)? {
        return Ok(false);
    }
    // TypedArray elements can never be made non-configurable (or non-writable), so sealing or
    // freezing any view that currently has elements fails at the first DefinePropertyOrThrow.
    if let Value::Obj(o) = obj {
        if let Some(info) = ta_info(i, o) {
            if i.ta_len(&info).unwrap_or(0) > 0 {
                return Ok(false);
            }
        }
    }
    // Array integrity changes neither add properties nor change length.
    // Direct arrays have no traps, so no descriptor objects are needed.
    if let Value::Obj(o) = obj {
        let mut object = o.borrow_mut();
        if matches!(object.exotic, crate::value::Exotic::Array) {
            object.props.set_array_integrity(freeze);
            return Ok(true);
        }
    }
    let proxy = proxy_pair(i, obj);
    let keys: Vec<String> = if let Some((t, h)) = &proxy {
        let mut ks = Vec::new();
        for k in proxy_own_keys(i, t, h)? {
            ks.push(ab(i.to_property_key(&k))?);
        }
        ks
    } else {
        obj.as_obj()
            .unwrap()
            .borrow()
            .props
            .ordered_keys()
            .iter()
            .filter(|k| !Interp::is_private_key(k))
            .map(|k| k.to_string())
            .collect()
    };
    for key in keys {
        // Only freezing reads the current descriptor, and a key a trap reports as absent is skipped.
        let mut writable = None;
        if freeze {
            let is_accessor = if let Some((t, h)) = &proxy {
                match proxy_gopd_value(i, t, h, &key)? {
                    Value::Obj(d) => d.borrow().props.contains("get"),
                    _ => continue,
                }
            } else {
                obj.as_obj()
                    .unwrap()
                    .borrow()
                    .props
                    .get(&key)
                    .is_some_and(|p| p.accessor())
            };
            writable = (!is_accessor).then_some(false);
        }
        // An internal record: a descriptor object would also pick up fields inherited from
        // Object.prototype.
        let desc = PartialDesc {
            writable,
            configurable: Some(false),
            ..PartialDesc::default()
        };
        let input = DescriptorInput::Internal(&desc);
        let ok = if let Some((t, h)) = &proxy {
            ab(proxy_define_property_input(i, t, h, &key, input))?
        } else {
            ab(define_own_property_input(
                i,
                obj.as_obj().unwrap(),
                &key,
                input,
            ))?
        };
        if !ok {
            return Err(i.make_error("TypeError", "could not set the object's integrity level"));
        }
    }
    Ok(true)
}

pub(crate) fn new_from_ctor(i: &mut Interp, default_proto: &str) -> Result<Gc, Value> {
    let proto = match &i.new_target {
        nt @ Value::Obj(_) => match ab(i.get_member(&nt.clone(), "prototype"))? {
            Value::Obj(p) => Some(p),
            // The constructor's `prototype` isn't an object — use its realm's intrinsic
            // (GetFunctionRealm, which throws for a proxy revoked mid-construct — the
            // `prototype` getter may have revoked it).
            _ => ctor_realm_proto(i, &i.new_target.clone(), default_proto)?
                .or_else(|| i.extra_protos.get(default_proto).cloned()),
        },
        _ => i.extra_protos.get(default_proto).cloned(),
    };
    Ok(Object::new(proto))
}

/// Encode (sec-encodeuri-encode): per character; a lone (smuggled) surrogate is a URIError
/// (`None`).
fn uri_encode(s: &str, keep: &str) -> Option<String> {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(mut c) = chars.next() {
        if crate::jstr::smuggled(c).is_some() {
            // A smuggled pair encodes a real smuggle-range character; a lone one is malformed.
            let real = chars.peek().and_then(|&n| crate::jstr::paired_char(c, n))?;
            chars.next();
            c = real;
        }
        if c.is_ascii()
            && (c.is_ascii_alphanumeric() || "-_.!~*'()".contains(c) || keep.contains(c))
        {
            out.push(c);
        } else {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0f) as usize] as char);
            }
        }
    }
    Some(out)
}

/// ObjectDefineProperties(O, Properties): ToObject(Properties), then for each *enumerable* own key
/// (string or symbol, proxy-aware) collect its descriptor object, then DefinePropertyOrThrow each on
/// O (which may itself be a proxy).
fn object_define_properties(
    i: &mut Interp,
    o: &Value,
    props_arg: Value,
    who: &str,
) -> Result<(), Value> {
    let props = Value::Obj(to_object_arg(i, props_arg, who)?);
    // Convert each enumerable own key's descriptor as it is read, so a later getter can't change an
    // earlier one. All of this precedes any define.
    let mut descs: Vec<(String, PartialDesc)> = Vec::new();
    if let Some((t, h)) = proxy_pair(i, &props) {
        let mut keys = Vec::new();
        for k in proxy_own_keys(i, &t, &h)? {
            keys.push(ab(i.to_property_key(&k))?);
        }
        for key in keys {
            let d = proxy_gopd_value(i, &t, &h, &key)?;
            if !matches!(d, Value::Obj(_)) {
                continue;
            }
            let enumerable = ab(i.get_member(&d, "enumerable"))?;
            if i.to_boolean(&enumerable) {
                let desc_obj = ab(i.get_member(&props, &key))?;
                descs.push((key, ab(build_partial(i, &desc_obj))?));
            }
        }
    } else {
        // This includes the elements of a typed array, which aren't in its property map.
        let source = props.as_obj().unwrap();
        let ta = ta_info(i, source);
        for key in untrapped_own_keys(i, source, ta.as_ref()) {
            if Interp::is_private_key(&key) {
                continue;
            }
            if let Some(desc_obj) = ab(enumerable_own_value(i, &props, source, ta.as_ref(), &key))?
            {
                descs.push((key.to_string(), ab(build_partial(i, &desc_obj))?));
            }
        }
    }
    for (key, desc) in &descs {
        let desc = DescriptorInput::Internal(desc);
        let ok = if let Some((t, h)) = proxy_pair(i, o) {
            ab(proxy_define_property_input(i, &t, &h, key, desc))?
        } else {
            ab(define_own_property_input(i, o.as_obj().unwrap(), key, desc))?
        };
        if !ok {
            return Err(i.make_error("TypeError", "cannot define property"));
        }
    }
    Ok(())
}

/// CreateListFromArrayLike: the object must be array-like (TypeError otherwise); reads `length`
/// (ToLength) then the indexed elements in order. Used by Reflect.apply/construct.
fn create_list_from_array_like(i: &mut Interp, v: &Value) -> Result<Vec<Value>, Value> {
    let o = match v {
        Value::Obj(o) => o.clone(),
        _ => {
            return Err(i.make_error(
                "TypeError",
                "CreateListFromArrayLike called on a non-object",
            ));
        }
    };
    let len = ab(i.to_length(&o))?;
    let mut out = Vec::with_capacity(len.min(1024));
    for k in 0..len {
        out.push(ab(i.get_member(v, &k.to_string()))?);
    }
    Ok(out)
}

/// GetFunctionRealm-style lookup: when `new.target`'s `prototype` isn't an object, the instance's
/// [[Prototype]] is `new.target`'s realm's intrinsic. The realm is identified by which registered
/// realm's `Function.prototype` lies on `new.target`'s own prototype chain.
/// GetFunctionRealm-backed intrinsic lookup for OrdinaryCreateFromConstructor's fallback: a
/// revoked proxy on the newTarget chain is a TypeError (the spec's GetFunctionRealm throws).
fn ctor_realm_proto(i: &mut Interp, nt: &Value, default_proto: &str) -> Result<Option<Gc>, Value> {
    let Some(o) = nt.as_obj() else {
        return Ok(None);
    };
    let mut ntobj: Gc = o.clone();
    // GetFunctionRealm unwraps bound functions and (unrevoked) proxies to their targets.
    for _ in 0..64 {
        if let Some((target, handler)) = i.proxy_at(&ntobj) {
            if matches!(handler, Value::Null) {
                return Err(i.make_error("TypeError", "cannot get the realm of a revoked proxy"));
            }
            match target {
                Value::Obj(t) => {
                    ntobj = t;
                    continue;
                }
                _ => return Ok(None),
            }
        }
        let bound = match &ntobj.borrow().call {
            Callable::Bound(bound) => Some(bound.target.clone()),
            _ => None,
        };
        match bound {
            Some(t) => ntobj = t,
            None => break,
        }
    }
    let Some(g) = i.callee_realm_global(&ntobj) else {
        return Ok(None);
    };
    let Some(rs) = i.realms.get(&g) else {
        return Ok(None);
    };
    // Core intrinsics live in named fields; errors in error_protos; the rest in extra_protos.
    Ok(match default_proto {
        "Object" => Some(rs.object_proto.clone()),
        "Array" => Some(rs.array_proto.clone()),
        "Function" => Some(rs.function_proto.clone()),
        "String" => Some(rs.string_proto.clone()),
        "Number" => Some(rs.number_proto.clone()),
        "Boolean" => Some(rs.boolean_proto.clone()),
        "Symbol" => Some(rs.symbol_proto.clone()),
        other => rs
            .error_protos
            .get(other)
            .cloned()
            .or_else(|| rs.extra_protos.get(other).cloned()),
    })
}

/// AdvanceStringIndex over UNIT offsets: one code unit, or a whole surrogate pair in unicode mode.
fn advance_string_index(index: usize, s: &str, unicode: bool) -> usize {
    if !unicode {
        return index + 1;
    }
    let units = crate::jstr::units(s);
    if index + 1 < units.len()
        && (0xD800..0xDC00).contains(&(units[index] as u32))
        && (0xDC00..0xE000).contains(&(units[index + 1] as u32))
    {
        index + 2
    } else {
        index + 1
    }
}

/// RegExpExec(R, S): call `R.exec` if it is callable (validating the result is an Object or null),
/// otherwise fall back to the built-in `RegExp.prototype.exec` (which requires a real RegExp).
fn regexp_exec_abstract(i: &mut Interp, r: &Value, s: crate::lstr::LStr) -> Result<Value, Value> {
    let exec = ab(i.get_member(r, "exec"))?;
    if exec.is_callable() {
        let res = ab(i.call(exec, r.clone(), &[Value::Str(s)]))?;
        if !matches!(res, Value::Obj(_) | Value::Null) {
            return Err(i.make_error(
                "TypeError",
                "RegExp exec method returned something other than an Object or null",
            ));
        }
        return Ok(res);
    }
    if map_ptr(r).map(|p| i.regexps.contains_key(&p)) != Some(true) {
        return Err(i.make_error("TypeError", "exec called on a non-RegExp object"));
    }
    regexp_exec(i, r.clone(), &[Value::Str(s)])
}

fn regexp_exhausted(i: &Interp) -> Value {
    i.make_error("RangeError", "regular expression execution limit exceeded")
}

/// All non-overlapping matches as capture spans in element indices.
fn regex_find_all(
    re: &crate::regex::Regex,
    text: &crate::regex::ReText,
) -> Result<Vec<Vec<Option<(usize, usize)>>>, crate::regex::Exhausted> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos <= text.len() {
        match re.exec_text_shared(text, pos)? {
            None => break,
            Some(caps) => {
                let (a, b) = caps[0].unwrap();
                pos = if b > a { b } else { b + 1 };
                out.push(caps.as_ref().to_vec());
                if out.len() > MAX_ARRAY_OP_LEN {
                    break;
                }
            }
        }
    }
    Ok(out)
}

/// ToLength of a value (clamped to a non-negative integer).
fn to_length_val(i: &mut Interp, v: &Value) -> Result<usize, Value> {
    let n = ab(i.to_number(v))?;
    Ok(if n.is_nan() || n < 0.0 {
        0usize
    } else {
        n.min(9_007_199_254_740_991.0) as usize
    })
}

/// `RegExp.prototype.exec`: returns the match array (with `index`/`input`) or `null`, advancing
/// `lastIndex` for global/sticky regexes.
pub(crate) fn regexp_exec(i: &mut Interp, this: Value, args: &[Value]) -> Result<Value, Value> {
    let ptr = map_ptr(&this).ok_or_else(|| i.make_error("TypeError", "exec on non-RegExp"))?;
    if !i.regexps.contains_key(&ptr) {
        return Err(i.make_error("TypeError", "exec on non-RegExp"));
    }
    let input = ab(i.to_string(&arg(args, 0)))?;
    // lastIndex is read (and length-coerced) unconditionally; it only *steers* the match when
    // the regexp is global or sticky. Its valueOf can recompile the regexp (`compile()`), so the
    // matcher slot is only sampled afterwards. Reading an own non-accessor `lastIndex` (its
    // invariable shape — it is non-configurable) skips the [[Get]] machinery.
    let li = {
        let own = match &this {
            Value::Obj(o) => {
                let b = o.borrow();
                b.props
                    .get("lastIndex")
                    .filter(|p| !p.accessor())
                    .map(|p| p.value())
            }
            _ => None,
        };
        match own {
            Some(v) => v,
            None => ab(i.get_member(&this, "lastIndex"))?,
        }
    };
    let read_units = to_length_val(i, &li)?;
    let re = i
        .regexps
        .get(&ptr)
        .cloned()
        .ok_or_else(|| i.make_error("TypeError", "exec on non-RegExp"))?;
    if re.rejects_start(&input) {
        if re.global || re.sticky {
            set_throw(i, &this, "lastIndex", Value::Num(0.0))?;
        }
        return Ok(Value::Null);
    }
    // Elements are code units (non-unicode) or code points (u/v); JS-visible indices are units.
    let text = i.re_text(re.unicode, &input);
    let use_last = re.global || re.sticky;
    let last_units = if use_last { read_units } else { 0 };
    if last_units > text.unit_index(text.len()) {
        if use_last {
            set_throw(i, &this, "lastIndex", Value::Num(0.0))?;
        }
        return Ok(Value::Null);
    }
    let last = text.elem_at_unit(last_units);
    match i
        .regexp_captures
        .exec(&re, &text, last, true)
        .map_err(|_| regexp_exhausted(i))?
    {
        None => {
            if use_last {
                set_throw(i, &this, "lastIndex", Value::Num(0.0))?;
            }
            Ok(Value::Null)
        }
        Some((caps, template)) => {
            let (start, end) = caps[0].unwrap();
            if use_last {
                set_throw(
                    i,
                    &this,
                    "lastIndex",
                    Value::Num(text.unit_index(end) as f64),
                )?;
            }
            update_regexp_legacy_statics(i, &re, &caps, &text, &input);
            let result = match template {
                Some(template) => Value::Obj(Object::new_with_parts(
                    Some(i.array_proto.clone()),
                    template.instantiate_array_literal(),
                    Exotic::Array,
                )),
                None => i.make_array(capture_cache::items(&text, &caps).collect()),
            };
            // `groups`: a null-prototype object of named captures, or undefined if there are none.
            let groups = if re.names.is_empty() {
                Value::Undefined
            } else {
                let g = i.new_object();
                g.borrow_mut().proto = None;
                // One property per name, in first-occurrence order; for duplicate names the value
                // comes from whichever same-named group actually matched (else undefined).
                let mut seen: Vec<&str> = Vec::new();
                for (name, _) in &re.names {
                    if seen.contains(&name.as_str()) {
                        continue;
                    }
                    seen.push(name.as_str());
                    let v = re
                        .names
                        .iter()
                        .filter(|(n, _)| n == name)
                        .find_map(|(_, idx)| caps.get(*idx).copied().flatten())
                        .map(|(a, b)| Value::Str(text.capture_string(a, b)))
                        .unwrap_or(Value::Undefined);
                    set_data(&g, name, v);
                }
                Value::Obj(g)
            };
            // `indices` (the `d` flag): [start, end] pairs per capture (undefined if unmatched),
            // plus a null-prototype `groups` of the same for named captures.
            let indices = if re.flags.contains('d') {
                let pair = |i: &mut Interp, span: Option<(usize, usize)>| match span {
                    Some((a, b)) => i.make_array(vec![
                        Value::Num(text.unit_index(a) as f64),
                        Value::Num(text.unit_index(b) as f64),
                    ]),
                    None => Value::Undefined,
                };
                let mut idx_items = Vec::with_capacity(re.ngroups + 1);
                for g in 0..=re.ngroups {
                    let span = caps.get(g).copied().flatten();
                    idx_items.push(pair(i, span));
                }
                let igroups = if re.names.is_empty() {
                    Value::Undefined
                } else {
                    let g = i.new_object();
                    g.borrow_mut().proto = None;
                    let mut seen: Vec<String> = Vec::new();
                    for (name, _) in &re.names {
                        if seen.iter().any(|s| s == name) {
                            continue;
                        }
                        seen.push(name.clone());
                        // A name aliases the participating numbered pair, even across alternatives.
                        let v = re
                            .names
                            .iter()
                            .filter(|(n, _)| n == name)
                            .filter_map(|(_, idx)| idx_items.get(*idx))
                            .find(|pair| !matches!(pair, Value::Undefined))
                            .cloned()
                            .unwrap_or(Value::Undefined);
                        set_data(&g, name, v);
                    }
                    Value::Obj(g)
                };
                let arr = i.make_array(idx_items);
                if let Value::Obj(o) = &arr {
                    set_data(o, "groups", igroups);
                }
                Some(arr)
            } else {
                None
            };
            if let Value::Obj(o) = &result {
                o.borrow_mut().props.init_regexp_result(
                    &i.regexp_result_layout,
                    [
                        Value::Num(text.unit_index(start) as f64),
                        Value::Str(input),
                        groups,
                    ],
                );
                if let Some(ind) = indices {
                    set_data(o, "indices", ind);
                }
            }
            Ok(result)
        }
    }
}

/// Allocation-free `RegExp.prototype.exec` for a JIT call whose result is immediately discarded.
/// Returns `None` unless every potentially observable coercion/property operation is proven to be
/// the ordinary built-in shape, in which case all matcher side effects (lastIndex and the legacy
/// RegExp statics) are preserved.
pub(crate) fn regexp_exec_discard_fast(
    i: &mut Interp,
    this: &Value,
    input: &crate::lstr::LStr,
) -> Option<Result<bool, Value>> {
    let Value::Obj(obj) = this else {
        return None;
    };
    let re = direct_exec_program(i, obj)?;
    Some(regexp_exec_discard_direct(i, obj, &re, input))
}

/// Check the method lookup as well as the object's internal matcher and lastIndex.
/// Callers must check the realm's prototype exec identity before using this.
pub(crate) fn inherited_exec_program(i: &Interp, obj: &Gc) -> Option<Rc<crate::regex::Regex>> {
    let re = direct_exec_program(i, obj)?;
    let b = obj.borrow();
    if b.props.contains("exec") || !Rc::ptr_eq(b.proto.as_ref()?, i.extra_protos.get("RegExp")?) {
        return None;
    }
    Some(re)
}

fn direct_exec_program(i: &Interp, obj: &Gc) -> Option<Rc<crate::regex::Regex>> {
    let ptr = Rc::as_ptr(obj) as usize;
    let re = i.regexps.get(&ptr)?.clone();
    {
        let b = obj.borrow();
        if !matches!(b.exotic, Exotic::None) {
            return None;
        }
        let p = b.props.get("lastIndex")?;
        if p.accessor() || !p.writable() {
            return None;
        }
        match p.value() {
            Value::Num(n) if n.is_finite() && n >= 0.0 && n.fract() == 0.0 => {}
            _ => return None,
        }
    }
    Some(re)
}

/// Committed half of [`regexp_exec_discard_fast`] for a caller that has already proven the
/// direct ordinary RegExp object and pinned its matcher. No JavaScript runs during this routine,
/// so a structural loop helper can validate those guards once and reuse them for every subject.
pub(crate) fn regexp_exec_discard_direct(
    i: &mut Interp,
    obj: &Gc,
    re: &Rc<crate::regex::Regex>,
    input: &crate::lstr::LStr,
) -> Result<bool, Value> {
    let use_last = re.global || re.sticky;
    let read_units = if use_last {
        let b = obj.borrow();
        match b
            .props
            .get("lastIndex")
            .expect("direct regexp lastIndex")
            .value()
        {
            Value::Num(n) => n as usize,
            _ => unreachable!("direct regexp lastIndex guard"),
        }
    } else {
        0
    };
    // A failed non-stateful search has no captures or lastIndex to
    // update. Skip subject preparation for exact dictionary misses.
    if !use_last && re.matches_word(input) == Some(false) {
        return Ok(false);
    }
    let text = i.re_text(re.unicode, input);
    let last_units = if use_last { read_units } else { 0 };
    let set_last = |n: usize| {
        let mut b = obj.borrow_mut();
        let p = b.props.get_mut("lastIndex").expect("guarded lastIndex");
        p.set_value(Value::Num(n as f64));
    };
    if last_units > text.unit_index(text.len()) {
        if use_last {
            set_last(0);
        }
        return Ok(false);
    }
    let last = text.elem_at_unit(last_units);
    Ok(
        match re
            .find_text_shared(&text, last)
            .map_err(|_| regexp_exhausted(i))?
        {
            None => {
                if use_last {
                    set_last(0);
                }
                false
            }
            Some(whole @ (_, end)) => {
                if use_last {
                    set_last(text.unit_index(end));
                }
                update_regexp_legacy_statics_lazy(i, re, whole, last, &text, input);
                true
            }
        },
    )
}

/// Whether a fresh RegExp literal's inherited `exec` lookup is the untouched intrinsic. A fused
/// JIT expression checks this at the original GetMethod point; any customization executes the
/// ordinary allocation/property/call sequence.
pub(crate) fn regexp_literal_exec_is_canonical(i: &Interp) -> bool {
    i.extra_protos
        .get("RegExp")
        .and_then(|proto| {
            let p = proto.borrow();
            p.props
                .get("exec")
                .filter(|property| !property.accessor())
                .map(Property::value)
        })
        .is_some_and(|value| {
            matches!(
                value,
                Value::Obj(ref function)
                    if matches!(
                        function.borrow().call,
                        Callable::Native(native)
                            if native as usize == regexp_exec as *const () as usize
                    )
            )
        })
}

/// A fresh, nonescaping literal has lastIndex zero and no own methods.
/// Read both descriptors live. Any accessor, replacement or realm switch
/// needs the actual receiver and the ordinary RegExpExec protocol.
pub(crate) fn literal_test_is_canonical(i: &Interp) -> bool {
    if i.multi_realm() || i.constructing || !regexp_literal_exec_is_canonical(i) {
        return false;
    }
    let proto = i.extra_protos["RegExp"].borrow();
    proto.props.get("test").is_some_and(|p| {
        !p.accessor()
            && matches!(p.value(), Value::Obj(f)
            if matches!(f.borrow().call, Callable::Native(n)
                if n as usize == regexp::regexp_test as *const () as usize))
    })
}

pub(crate) fn test_literal(
    i: &mut Interp,
    re: &Rc<crate::regex::Regex>,
    input: &crate::lstr::LStr,
) -> Result<bool, crate::regex::Exhausted> {
    // For short ASCII text, element and UTF-16 indices coincide. Search
    // the existing bytes without retaining every streaming input in the
    // prepared-subject table. Legacy captures can be reconstructed lazily.
    if input.ascii_hint() && input.len() <= 64 {
        let text = crate::regex::ReText::new_rc(re.unicode, input);
        if let Some(whole) = re.exec_text_shared(&text, 0)?.and_then(|caps| caps[0]) {
            publish_legacy_match(i, re, whole, 0, None, input);
            return Ok(true);
        }
    } else {
        let text = i.re_text(re.unicode, input);
        if let Some(whole) = re.find_text_shared(&text, 0)? {
            update_regexp_legacy_statics_lazy(i, re, whole, 0, &text, input);
            return Ok(true);
        }
    }
    Ok(false)
}

/// Execute the matcher side of a fresh RegExp literal whose `exec` result and wrapper identity
/// are both dead. The immutable program is still shared by source/flags, every subject is
/// actually matched, and successful captures update the realm's legacy RegExp statics.
pub(crate) fn regexp_literal_exec_discard(
    i: &mut Interp,
    re: &Rc<crate::regex::Regex>,
    input: &crate::lstr::LStr,
) -> Result<(), Abrupt> {
    let text = i.re_text(re.unicode, input);
    if let Some(whole) = re
        .find_text_shared(&text, 0)
        .map_err(|_| Abrupt::Throw(regexp_exhausted(i)))?
    {
        update_regexp_legacy_statics_lazy(i, re, whole, 0, &text, input);
    }
    Ok(())
}

/// Live builtin-identity guards for a fused dead-result
/// `string.replace(/literal/, "constant")`. Raw data-property reads are intentionally
/// side-effect-free; an accessor or override declines to the ordinary observable path.
pub(crate) fn regexp_literal_replace_is_canonical(i: &Interp) -> bool {
    let string_replace = i
        .string_proto
        .borrow()
        .props
        .get("replace")
        .filter(|property| !property.accessor())
        .map(Property::value)
        .is_some_and(|value| {
            matches!(
                value,
                Value::Obj(ref function)
                    if matches!(
                        function.borrow().call,
                        Callable::Native(native)
                            if native as usize == nf_string_replace as *const () as usize
                    )
            )
        });
    string_replace && regexp_replace_method_is_canonical(i)
}

/// Only the RegExp side of the protocol matters once String.prototype.replace
/// has been entered (including calls via a saved reference to that builtin).
fn regexp_replace_method_is_canonical(i: &Interp) -> bool {
    if !regexp::literal_match_dependencies_canonical(i) {
        return false;
    }
    let Some(key) = well_known_key(i, "replace") else {
        return false;
    };
    i.extra_protos
        .get("RegExp")
        .and_then(|proto| {
            let p = proto.borrow();
            p.props
                .get(&key)
                .filter(|property| !property.accessor())
                .map(Property::value)
        })
        .is_some_and(|value| {
            matches!(
                value,
                Value::Obj(ref function)
                    if matches!(
                        function.borrow().call,
                        Callable::Native(native)
                            if native as usize
                                == regexp::re_sym_replace as *const () as usize
                    )
            )
        })
}

/// Execute all matching side effects of a fresh literal used by a dead-result string replace.
/// Replacement construction itself is unobservable once its already-string value and the
/// builtin identities are proven; matching, global iteration, empty-match advancement, and
/// legacy RegExp statics remain live.
pub(crate) fn regexp_literal_replace_discard(
    i: &mut Interp,
    re: &Rc<crate::regex::Regex>,
    input: &crate::lstr::LStr,
) -> Result<(), Abrupt> {
    regexp_discard_matches(i, re, input, re.global).map_err(Abrupt::Throw)
}

/// With no callbacks or intermediate observers only the final success updates legacy statics.
pub(crate) fn regexp_discard_matches(
    i: &mut Interp,
    re: &Rc<crate::regex::Regex>,
    input: &crate::lstr::LStr,
    global: bool,
) -> Result<(), Value> {
    if re.rejects_start(input) {
        return Ok(());
    }
    let text = i.re_text(re.unicode, input);
    if let Some((whole, search_start)) =
        last_match_span(re, &text, global).map_err(|_| regexp_exhausted(i))?
    {
        update_regexp_legacy_statics_lazy(i, re, whole, search_start, &text, input);
    }
    Ok(())
}

/// The search offset is needed to reconstruct captures on a later legacy static read.
pub(crate) fn last_match_span(
    re: &crate::regex::Regex,
    text: &crate::regex::ReText,
    global: bool,
) -> crate::regex::Search<((usize, usize), usize)> {
    let mut position = 0;
    let mut last = None;
    while let Some((start, end)) = re.find_text_shared(text, position)? {
        last = Some(((start, end), position));
        if !global || (start == end && end == text.len()) {
            break;
        }
        position = end + usize::from(start == end);
    }
    Ok(last)
}

/// Live builtin-identity guards for a dead-result `string.match(/literal/)` fusion.
pub(crate) fn regexp_literal_match_is_canonical(i: &Interp) -> bool {
    let string_match = i
        .string_proto
        .borrow()
        .props
        .get("match")
        .filter(|property| !property.accessor())
        .map(Property::value)
        .is_some_and(|value| {
            matches!(
                value,
                Value::Obj(ref function)
                    if matches!(
                        function.borrow().call,
                        Callable::Native(native)
                            if native as usize == nf_string_match as *const () as usize
                    )
            )
        });
    if !string_match || !regexp::literal_match_dependencies_canonical(i) {
        return false;
    }
    let Some(key) = well_known_key(i, "match") else {
        return false;
    };
    i.extra_protos
        .get("RegExp")
        .and_then(|proto| {
            let p = proto.borrow();
            p.props
                .get(&key)
                .filter(|property| !property.accessor())
                .map(Property::value)
        })
        .is_some_and(|value| {
            matches!(
                value,
                Value::Obj(ref function)
                    if matches!(
                        function.borrow().call,
                        Callable::Native(native)
                            if native as usize
                                == regexp::re_sym_match as *const () as usize
                    )
            )
        })
}

/// Run the real matcher for a fresh RegExp literal used by a dead-result `String#match`.
/// The result array and wrapper are unobservable, but global iteration and legacy statics are
/// preserved.
pub(crate) fn regexp_literal_match_discard(
    i: &mut Interp,
    re: &Rc<crate::regex::Regex>,
    input: &crate::lstr::LStr,
) -> Result<(), Abrupt> {
    regexp_literal_replace_discard(i, re, input)
}

/// Allocation-free dead-result `String.prototype.replace` for the direct ordinary RegExp case.
/// The raw property checks are side-effect-free; any customization declines to the exact builtin.
pub(crate) fn string_replace_discard_fast(
    i: &mut Interp,
    input: &Value,
    search: &Value,
    replacement: &Value,
) -> Option<Result<Value, Value>> {
    let (Value::Str(input), Value::Obj(obj), Value::Str(_)) = (input, search, replacement) else {
        return None;
    };
    let re = direct_replace_program(i, obj)?;
    if !regexp_literal_replace_is_canonical(i) {
        return None;
    }
    Some(regexp::re_sym_replace_discard_direct(i, obj, &re, input))
}

pub(crate) fn direct_replace_program(i: &Interp, obj: &Gc) -> Option<Rc<crate::regex::Regex>> {
    direct_replace_target(i, obj).map(|(re, _)| re)
}

/// Return the program and its initial UTF-16 offset for ordinary @@replace.
fn direct_replace_target(i: &Interp, obj: &Gc) -> Option<(Rc<crate::regex::Regex>, usize)> {
    let ptr = Rc::as_ptr(obj) as usize;
    let re = i.regexps.get(&ptr)?.clone();
    let proto = i.extra_protos.get("RegExp")?;
    let first = {
        let b = obj.borrow();
        if !matches!(b.exotic, Exotic::None)
            || b.proto.as_ref().is_none_or(|p| !Rc::ptr_eq(p, proto))
        {
            return None;
        }
        // A fresh RegExp has a single named property, lastIndex. Once we
        // have found it, a second entry is necessary for any own override.
        let last = b.props.get("lastIndex")?;
        if b.props.entry_at(1).is_some()
            && (b.props.contains(&well_known_key(i, "replace")?)
                || [
                    "exec",
                    "flags",
                    "hasIndices",
                    "global",
                    "ignoreCase",
                    "multiline",
                    "dotAll",
                    "unicode",
                    "unicodeSets",
                    "sticky",
                ]
                .iter()
                .any(|name| b.props.contains(name)))
        {
            return None;
        }
        if last.accessor() || !last.writable() {
            return None;
        }
        // RegExpBuiltinExec coerces lastIndex even when a non-sticky
        // match starts at zero. Only global replace resets it first.
        if re.global {
            0
        } else {
            let Value::Num(n) = last.value() else {
                return None;
            };
            if !n.is_finite() || n < 0.0 || n.fract() != 0.0 {
                return None;
            }
            if re.sticky {
                n as usize
            } else {
                0
            }
        }
    };
    Some((re, first))
}

pub(crate) use regexp::{direct_split_program, discard_split_matches, literal_split_dependencies};

/// Allocation-free dead-result `String.prototype.split` for a direct ordinary RegExp separator.
/// The child routine validates every protocol/species/flag dependency before touching state.
pub(crate) fn string_split_discard_fast(
    i: &mut Interp,
    input: &Value,
    separator: &Value,
    limit: &Value,
) -> Option<Result<Value, Value>> {
    regexp::re_sym_split_discard_fast(i, input, separator, limit)
}

/// Refresh the %RegExp% constructor's legacy static state after a successful RegExpBuiltinExec.
/// Record a successful match for the legacy `RegExp.$1`-style statics — deferred: the 14 strings
/// (including full left/right-context copies of the subject) only materialize when one of the
/// accessors actually reads them (`flush_regexp_legacy`). A pending match for a *different*
/// realm's constructor flushes first so its statics aren't lost.
pub(crate) fn update_regexp_legacy_statics(
    i: &mut Interp,
    re: &crate::regex::Regex,
    caps: &[Option<(usize, usize)>],
    text: &Rc<crate::regex::ReText>,
    input: &crate::lstr::LStr,
) {
    let ctor = match i.extra_protos.get("%RegExpCtor%") {
        Some(c) => c.clone(),
        None => return,
    };
    if let Some(prev) = &i.regexp_last {
        if !Rc::ptr_eq(&prev.ctor, &ctor) {
            flush_regexp_legacy(i);
        }
    }
    if let Some(previous) = i
        .regexp_last
        .as_mut()
        .filter(|previous| Rc::ptr_eq(&previous.ctor, &ctor))
    {
        previous.input = input.clone();
        previous.text = Some(text.clone());
        previous.caps.clear();
        previous.caps.extend_from_slice(caps);
        previous.ngroups = re.ngroups;
        previous.lazy_captures = None;
        return;
    }
    i.regexp_last = Some(crate::interpreter::RegexpLastMatch {
        ctor,
        input: input.clone(),
        text: Some(text.clone()),
        caps: caps.to_vec(),
        ngroups: re.ngroups,
        lazy_captures: None,
    });
}

pub(crate) fn update_regexp_legacy_statics_lazy(
    i: &mut Interp,
    re: &Rc<crate::regex::Regex>,
    whole: (usize, usize),
    search_start: usize,
    text: &Rc<crate::regex::ReText>,
    input: &crate::lstr::LStr,
) {
    publish_legacy_match(i, re, whole, search_start, Some(text.clone()), input)
}

/// A UTF-16 search already has unit offsets. Preparing another matching
/// representation can wait until a legacy accessor actually needs slices.
pub(crate) fn publish_legacy_match(
    i: &mut Interp,
    re: &Rc<crate::regex::Regex>,
    whole: (usize, usize),
    search_start: usize,
    text: Option<Rc<crate::regex::ReText>>,
    input: &crate::lstr::LStr,
) {
    let ctor = match i.extra_protos.get("%RegExpCtor%") {
        Some(c) => c.clone(),
        None => return,
    };
    if let Some(prev) = &i.regexp_last {
        if !Rc::ptr_eq(&prev.ctor, &ctor) {
            flush_regexp_legacy(i);
        }
    }
    if let Some(previous) = i
        .regexp_last
        .as_mut()
        .filter(|previous| Rc::ptr_eq(&previous.ctor, &ctor))
    {
        previous.input = input.clone();
        previous.text = text;
        previous.caps.clear();
        previous.caps.push(Some(whole));
        previous.ngroups = re.ngroups;
        previous.lazy_captures = Some((re.clone(), search_start));
        return;
    }
    i.regexp_last = Some(crate::interpreter::RegexpLastMatch {
        ctor,
        input: input.clone(),
        text,
        caps: vec![Some(whole)],
        ngroups: re.ngroups,
        lazy_captures: Some((re.clone(), search_start)),
    });
}

/// Materialize the pending legacy-statics match (if any) into its constructor's hidden props.
/// Called by the `RegExp.$1`/`lastMatch`/… accessors before they read.
pub(super) fn flush_regexp_legacy(i: &mut Interp) {
    let Some(mut m) = i.regexp_last.take() else {
        return;
    };
    let text = m.text.unwrap_or_else(|| i.re_text(false, &m.input));
    if let Some((re, start)) = m.lazy_captures.take() {
        // Replay a previously successful search with identical input and budget.
        if let Ok(Some(captures)) = re.exec_text_shared(&text, start) {
            m.caps.clear();
            m.caps.extend_from_slice(&captures);
        }
    }
    let (caps, ctor) = (&m.caps, &m.ctor);
    let put = |k: &'static str, v: String| {
        ctor.borrow_mut()
            .props
            .insert(k, Property::data(Value::from_string(v), true, false, false));
    };
    let (start, end) = caps[0].unwrap();
    put("__legacy_input", m.input.to_string());
    put("__legacy_lastMatch", text.slice(start, end));
    put("__legacy_leftContext", text.slice(0, start));
    put("__legacy_rightContext", text.slice(end, text.len()));
    let cap_str = |k: usize| {
        caps.get(k)
            .copied()
            .flatten()
            .map(|(a, b)| text.slice(a, b))
            .unwrap_or_default()
    };
    put(
        "__legacy_lastParen",
        if m.ngroups >= 1 {
            cap_str(m.ngroups)
        } else {
            String::new()
        },
    );
    const DOLLARS: [&str; 9] = [
        "__legacy_$1",
        "__legacy_$2",
        "__legacy_$3",
        "__legacy_$4",
        "__legacy_$5",
        "__legacy_$6",
        "__legacy_$7",
        "__legacy_$8",
        "__legacy_$9",
    ];
    for (k, slot) in DOLLARS.iter().enumerate() {
        put(slot, cap_str(k + 1));
    }
}

/// ToIndex: a non-negative integer in [0, 2^53-1]; anything else is a RangeError.
fn to_index(i: &mut Interp, v: &Value) -> Result<usize, Value> {
    let n = ab(i.to_number(v))?;
    let n = if n.is_nan() { 0.0 } else { n.trunc() };
    if !(0.0..=9007199254740991.0).contains(&n) {
        return Err(i.make_error("RangeError", "index out of range"));
    }
    Ok(n as usize)
}

pub fn install(it: &mut Interp) {
    // Primitive globals.
    let g = it.global.clone();
    // The global value properties are { writable:false, enumerable:false, configurable:false }.
    for (name, val) in [
        ("undefined", Value::Undefined),
        ("NaN", Value::Num(f64::NAN)),
        ("Infinity", Value::Num(f64::INFINITY)),
    ] {
        g.borrow_mut()
            .props
            .insert(name, Property::data(val, false, false, false));
    }
    set_builtin(&g, "globalThis", Value::Obj(g.clone()));

    function_proto::install_function_proto(it);
    install_object(it);
    // Symbol before Array/String so `Symbol.iterator` exists when they define `@@iterator`.
    primitives::install_symbol(it);
    // After Symbol so the intrinsics' @@toStringTag resolves.
    function_proto::install_generator_function_ctors(it);
    // Function.prototype[@@hasInstance] (default OrdinaryHasInstance) — installed after Symbol so the
    // well-known key exists; non-writable/non-configurable.
    if let Some(key) = well_known_key(it, "hasInstance") {
        let f = it.make_native("[Symbol.hasInstance]", 1, default_has_instance);
        it.function_proto
            .borrow_mut()
            .props
            .insert(key, Property::data(Value::Obj(f), false, false, false));
    }
    install_iterator(it);
    install_array(it);
    install_string(it);
    primitives::install_number(it);
    primitives::install_boolean(it);
    primitives::install_bigint(it);
    math::install_math(it);
    errors::install_errors(it);
    reflect::install_reflect(it);
    proxy::install_proxy(it);
    promise::install_promise(it);
    json::install_json(it);
    collections::install_collections(it);
    date::install_date(it);
    typedarray::install_typed_arrays(it);
    dataview::install_dataview(it);
    typedarray::install_shared_array_buffer(it);
    regexp::install_regexp(it);
    #[cfg(lumen_x64)]
    crate::bytecode::string_fold::remember(it);
    globals::install_globals(it);
    globals::install_console(it);
    host::install_host(it);
    atomics::install_atomics(it);
    weakrefs::install_weak_refs(it);
    disposable::install_disposable_stack(it);
    shadowrealm::install_shadow_realm(it);
    #[cfg(feature = "temporal")]
    crate::temporal::install(it);
    #[cfg(feature = "intl")]
    crate::intl::install(it);
}

/// Whether a value is a constructor: a callable with an own `prototype` (built-in ctors / user
/// non-arrow functions, which also set is_constructor) — matching the `new` constructability rule.
fn is_constructor_value(v: &Value) -> bool {
    matches!(v, Value::Obj(o) if {
        let b = o.borrow();
        match &b.call {
            Callable::None => false,
            // A user function's constructability is determined by its shape: arrows, methods,
            // generators and async functions are never constructors (a generator still has a
            // `prototype` property, so the fallback below would misclassify it).
            Callable::User(user) => {
                !user.func.is_arrow
                    && !user.func.is_method
                    && !user.func.is_generator
                    && !user.func.is_async
            }
            _ => b.is_constructor || b.props.contains("prototype"),
        }
    })
}

/// Install the `get [Symbol.species]` accessor (returns the receiver `this`) on a constructor.
fn install_species(it: &Interp, ctor: &Gc) {
    if let Some(key) = well_known_key(it, "species") {
        let getter = it.make_native("get [Symbol.species]", 0, nf_species_getter);
        ctor.borrow_mut().props.insert(
            key,
            Property::accessor_prop(Some(Value::Obj(getter)), None, false, true),
        );
    }
}

fn nf_species_getter(_i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    Ok(this)
}

/// The internal property key for a well-known `Symbol.<name>`.
pub(crate) fn well_known_key(it: &Interp, name: &str) -> Option<Rc<str>> {
    // `install_symbol` mints these in this fixed order. Protocol dispatch is hot enough that a
    // name scan here (notably every `instanceof`) is visible in native profiles.
    let index = match name {
        "iterator" => 0,
        "asyncIterator" => 1,
        "hasInstance" => 2,
        "isConcatSpreadable" => 3,
        "match" => 4,
        "matchAll" => 5,
        "replace" => 6,
        "search" => 7,
        "species" => 8,
        "split" => 9,
        "toPrimitive" => 10,
        "toStringTag" => 11,
        "unscopables" => 12,
        "dispose" => 13,
        "asyncDispose" => 14,
        "metadata" => 15,
        _ => return None,
    };
    it.wk_syms.get(index).and_then(|(n, _, key)| {
        debug_assert_eq!(*n, name);
        (*n == name).then(|| key.clone())
    })
}

fn map_ptr(this: &Value) -> Option<usize> {
    this.as_obj().map(|o| Rc::as_ptr(o) as usize)
}

/// ArraySpeciesCreate(originalArray, length): build the result array for a method like map/filter,
/// honoring `this.constructor[@@species]`; for an ordinary array (or no species) it's a plain array.
fn make_sparse_array(i: &mut Interp, len: usize) -> Result<Value, Value> {
    // ArrayCreate: a length past 2^32-1 is a RangeError. (Compared as u64: usize is 32-bit on
    // wasm32, where the comparison would be vacuous.)
    if len as u64 > 4294967295 {
        return Err(i.make_error("RangeError", "invalid array length"));
    }
    let arr = i.make_array(Vec::new());
    if let Value::Obj(o) = &arr {
        o.borrow_mut().props.insert(
            "length",
            crate::value::Property::data(Value::Num(len as f64), true, false, false),
        );
    }
    Ok(arr)
}

fn array_species_create(i: &mut Interp, original: &Value, len: usize) -> Result<Value, Value> {
    array_species_result(i, original, len).map(|(result, _)| result)
}

// Only the default path guarantees a fresh, unexposed target. A custom
// species can return a proxy or even the source array itself.
fn array_species_result(
    i: &mut Interp,
    original: &Value,
    len: usize,
) -> Result<(Value, bool), Value> {
    match custom_array_species(i, original, len)? {
        Some(result) => Ok((result, false)),
        None => make_sparse_array(i, len).map(|v| (v, true)),
    }
}

/// Run every observable species lookup and construction exactly once. None
/// means ArrayCreate in the current realm, with no user-visible result yet.
fn custom_array_species(
    i: &mut Interp,
    original: &Value,
    len: usize,
) -> Result<Option<Value>, Value> {
    // IsArray pierces proxies (a proxy over an array is an array).
    if !json_is_array(i, original)? {
        return Ok(None);
    }
    let mut c = ab(i.get_member(original, "constructor"))?;
    // A constructor that is another realm's %Array% counts as the default (its @@species is
    // never read).
    if is_constructor_value(&c) {
        if let Value::Obj(co) = &c {
            let foreign_array = i.realms.values().any(|rs| {
                matches!(
                    rs.global.borrow().props.get("Array").map(|p| p.value()),
                    Some(Value::Obj(ac)) if Rc::ptr_eq(&ac, co)
                        && !Rc::ptr_eq(&rs.global, &i.global)
                )
            });
            if foreign_array {
                return Ok(None);
            }
        }
    }
    if matches!(&c, Value::Obj(_)) {
        if let Some(key) = well_known_key(i, "species") {
            c = ab(i.get_member(&c, &key))?;
        }
        if matches!(c, Value::Null) {
            c = Value::Undefined;
        }
    }
    if matches!(c, Value::Undefined) {
        return Ok(None);
    }
    let array_ctor = i.global.borrow().props.get("Array").map(|p| p.value());
    if let (Value::Obj(s), Some(Value::Obj(ac))) = (&c, &array_ctor) {
        if Rc::ptr_eq(s, ac) {
            return Ok(None);
        }
    }
    if !is_constructor_value(&c) {
        return Err(i.make_error("TypeError", "Array @@species is not a constructor"));
    }
    ab(i.construct(c, &[Value::Num(len as f64)])).map(Some)
}

// Validate the entire interval after all observable coercion and species
// lookups. Holes, accessors and proxies need the ordinary HasProperty/Get
// sequence. A failed probe has performed no observable operations.
fn own_array_values(i: &Interp, o: &Gc, start: usize, count: usize) -> Option<Vec<Value>> {
    if count == 0
        || count > MAX_ARRAY_OP_LEN
        || start.checked_add(count)? > u32::MAX as usize
        || !i.ordinary_get_ptr(Rc::as_ptr(o) as usize)
    {
        return None;
    }
    let b = o.try_borrow().ok()?;
    if !b.ic_plain.get() || !matches!(b.exotic, Exotic::Array) {
        return None;
    }
    b.props.dense_range(start, count)
}

/// After default species selection, copy dense arrays directly into one new
/// array. No observable reads are allowed here: a later miss must be able to
/// restart IsConcatSpreadable on the receiver without repeating side effects.
fn concat_dense_arrays(i: &Interp, recv: &Value, args: &[Value]) -> Option<Value> {
    let spread = well_known_key(i, "isConcatSpreadable")?;
    let mut values = Vec::new();
    for item in std::iter::once(recv).chain(args) {
        let obj = item.as_obj()?;
        if !matches!(Interp::plain_data_read(obj, &spread, 2)?, Value::Undefined) {
            return None;
        }
        let b = obj.borrow();
        if !matches!(b.exotic, Exotic::Array) || !i.ordinary_get_ptr(Rc::as_ptr(obj) as usize) {
            return None;
        }
        let Value::Num(len) = b.props.length_property()?.value() else {
            return None;
        };
        let len = len as usize;
        if len > MAX_ARRAY_OP_LEN - values.len() {
            return None;
        }
        if len != 0 {
            let part = b.props.dense_range(0, len)?;
            if values.is_empty() {
                values = part;
            } else {
                values.extend(part);
            }
        }
    }
    Some(i.make_array(values))
}

/// Own enumerable string keys in spec [[OwnPropertyKeys]] order (array-index ascending first).
fn ordered_enum_keys(o: &Gc) -> Vec<crate::lstr::LStr> {
    let b = o.borrow();
    if let Some(named) = b.props.enumerable_named() {
        return named
            .map(|(slot, key, _)| b.props.enumeration_string(slot, key))
            .collect();
    }
    b.props
        .ordered_keys()
        .into_iter()
        .filter(|k| {
            !Interp::is_sym_key(k) && b.props.get(k).map(|p| p.enumerable()).unwrap_or(false)
        })
        .map(Into::into)
        .collect()
}

impl Interp {
    /// Return Object.keys in enumeration order without building a JS array.
    /// Proxy traps and module namespace errors are observable as in Object.keys.
    pub fn enumerable_own_keys(&mut self, value: &Value) -> Result<Vec<Value>, Value> {
        let i = self;
        let o = to_object_arg(i, value.clone(), "Object.keys")?;
        ab(i.defer_trigger(&o, None))?;
        if proxy_pair(i, &Value::Obj(o.clone())).is_some() {
            return proxy_enum_string_keys(i, &Value::Obj(o.clone()));
        }
        // A TypedArray's enumerable own keys are its integer indices plus string expandos.
        if let Some(info) = ta_info(i, &o) {
            let n = i.ta_len(&info).unwrap_or(0);
            let mut keys: Vec<Value> = (0..n).map(|k| Value::from_string(k.to_string())).collect();
            for k in ordered_enum_keys(&o) {
                if k.parse::<usize>().is_err() {
                    keys.push(Value::Str(k));
                }
            }
            return Ok(keys);
        }
        let names = ordered_enum_keys(&o);
        // A module namespace's Object.keys reads each binding's [[GetOwnProperty]], throwing for an
        // uninitialized export.
        let ptr = Rc::as_ptr(&o) as usize;
        if i.is_namespace(ptr) {
            for k in &names {
                if let Some(res) = i.namespace_own_property(ptr, k) {
                    ab(res)?;
                }
            }
        }
        Ok(names.into_iter().map(Value::Str).collect())
    }

    /// Snapshot a Map's internal entries in insertion order without invoking
    /// user-defined iterators. Reject non-Maps, including weak collections.
    #[cfg(feature = "embed")]
    pub fn map_entries(&self, value: &Value) -> Result<Vec<(Value, Value)>, Value> {
        let ptr = collections::brand::coll_ptr_kind(self, value, Some("Map"))?;
        Ok(self.map_data[&ptr].iter().cloned().collect())
    }
}

/// The property key for `@@toStringTag` (`Symbol.toStringTag`), if Symbol is installed.
pub(crate) fn to_string_tag_key(i: &Interp) -> Option<String> {
    let sym = i.global.borrow().props.get("Symbol").map(|p| p.value())?;
    if let Value::Obj(o) = sym {
        if let Some(p) = o.borrow().props.get("toStringTag") {
            if let Value::Sym(d) = p.value() {
                return Some(Interp::sym_key(&d));
            }
        }
    }
    None
}

/// Install a non-enumerable, configurable `@@toStringTag` data property.
pub(crate) fn set_to_string_tag(i: &Interp, obj: &Gc, tag: &str) {
    if let Some(key) = to_string_tag_key(i) {
        obj.borrow_mut().props.insert(
            key,
            Property::data(Value::from_string(tag.to_string()), false, false, true),
        );
    }
}

/// The Object.prototype.toString builtin tag for `this` (the `[object <tag>]` body without an
/// overriding `@@toStringTag`).
fn builtin_tag(i: &Interp, this: &Value) -> &'static str {
    match this {
        Value::Num(_) => "Number",
        Value::Str(_) => "String",
        Value::Bool(_) => "Boolean",
        Value::Obj(o) => {
            let b = o.borrow();
            if matches!(b.exotic, Exotic::Array) {
                "Array"
            } else if matches!(b.exotic, Exotic::Arguments) {
                "Arguments"
            } else if !matches!(b.call, Callable::None) {
                "Function"
            } else if matches!(b.exotic, Exotic::Error(_)) {
                "Error"
            } else if matches!(b.exotic, Exotic::BoolWrap(_)) {
                "Boolean"
            } else if matches!(b.exotic, Exotic::NumWrap(_)) {
                "Number"
            } else if matches!(b.exotic, Exotic::StrWrap(_)) {
                "String"
            } else if matches!(b.exotic, Exotic::Date(_)) {
                "Date"
            } else if i.regexps.contains_key(&(Rc::as_ptr(o) as usize)) {
                "RegExp"
            } else {
                "Object"
            }
        }
        _ => "Object",
    }
}

/// A bound handler `(target, this=Undefined, [bound...])` used to thread per-element state into a
/// `Promise.all` reaction without closures.
fn make_bound(i: &Interp, target: NativeFn, bound_args: Vec<Value>) -> Value {
    make_bound_len(i, target, bound_args, 1.0)
}

/// Like [`make_bound`] but with an explicit observable `length`. These internal closures are
/// anonymous built-in functions, so they carry own `name` (the empty string) and `length` data
/// properties (both non-writable, non-enumerable, configurable), which test262's verifyProperty checks.
pub(crate) fn make_bound_len(
    i: &Interp,
    target: NativeFn,
    bound_args: Vec<Value>,
    length: f64,
) -> Value {
    let t = i.make_native("", 1, target);
    let obj = Object::new(Some(i.function_proto.clone()));
    {
        let mut b = obj.borrow_mut();
        b.call = Callable::bound(t, Value::Undefined, bound_args);
        b.props.insert(
            "length",
            Property::data(Value::Num(length), false, false, true),
        );
        b.props
            .insert("name", Property::data(Value::str(""), false, false, true));
    }
    Value::Obj(obj)
}

/// The executor passed to `new C(executor)` inside NewPromiseCapability: capture the resolve/reject
/// functions (and reject a second invocation). `args = [cap, resolve, reject]`.
fn capability_executor(i: &mut Interp, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let cap = arg(args, 0);
    let already = !matches!(ab(i.get_member(&cap, "__resolve"))?, Value::Undefined)
        || !matches!(ab(i.get_member(&cap, "__reject"))?, Value::Undefined);
    if already {
        return Err(i.make_error("TypeError", "promise capability executor already invoked"));
    }
    set_internal_obj(&cap, "__resolve", arg(args, 1));
    set_internal_obj(&cap, "__reject", arg(args, 2));
    Ok(Value::Undefined)
}

/// `Promise.prototype.finally` helpers: the value/reason pass-through thunks and the then/catch
/// reactions that run `onFinally` then forward the original settlement.
fn pf_return(_i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    Ok(arg(a, 0))
}
fn pf_throw(_i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    Err(arg(a, 0))
}
fn pf_then_finally(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    // bound args [onFinally, C]; called with (value)
    let (on_finally, c, value) = (arg(a, 0), arg(a, 1), arg(a, 2));
    let result = ab(i.call(on_finally, Value::Undefined, &[]))?;
    let resolve = ab(i.get_member(&c, "resolve"))?;
    let p = ab(i.call(resolve, c.clone(), &[result]))?;
    let thunk = make_bound_len(i, pf_return, vec![value], 0.0);
    let then = ab(i.get_member(&p, "then"))?;
    ab(i.call(then, p, &[thunk]))
}
fn pf_catch_finally(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let (on_finally, c, reason) = (arg(a, 0), arg(a, 1), arg(a, 2));
    let result = ab(i.call(on_finally, Value::Undefined, &[]))?;
    let resolve = ab(i.get_member(&c, "resolve"))?;
    let p = ab(i.call(resolve, c.clone(), &[result]))?;
    let thrower = make_bound_len(i, pf_throw, vec![reason], 0.0);
    let then = ab(i.get_member(&p, "then"))?;
    ab(i.call(then, p, &[thrower]))
}

/// SpeciesConstructor(O, defaultCtor): O.constructor[@@species], or the default.
fn species_constructor(i: &mut Interp, obj: &Value, default_ctor: &Value) -> Result<Value, Value> {
    let c = ab(i.get_member(obj, "constructor"))?;
    if matches!(c, Value::Undefined) {
        return Ok(default_ctor.clone());
    }
    if !matches!(c, Value::Obj(_)) {
        return Err(i.make_error("TypeError", "constructor is not an object"));
    }
    let species = match well_known_key(i, "species") {
        Some(k) => ab(i.get_member(&c, &k))?,
        None => Value::Undefined,
    };
    if matches!(species, Value::Undefined | Value::Null) {
        return Ok(default_ctor.clone());
    }
    if !is_constructor_value(&species) {
        return Err(i.make_error("TypeError", "@@species is not a constructor"));
    }
    Ok(species)
}

/// GetPromiseResolve(C): read `C.resolve` once, requiring it to be callable.
fn get_promise_resolve(i: &mut Interp, ctor: &Value) -> Result<Value, Value> {
    let r = ab(i.get_member(ctor, "resolve"))?;
    if !r.is_callable() {
        return Err(i.make_error(
            "TypeError",
            "Promise combinator: this.resolve is not callable",
        ));
    }
    Ok(r)
}

/// PromiseResolveThenableJob: a microtask handler that invokes `then.call(thenable, res, rej)`,
/// rejecting through `rej` if the call throws.
pub(crate) fn make_thenable_job(
    i: &mut Interp,
    then: Value,
    thenable: Value,
    res: Value,
    rej: Value,
) -> Value {
    make_bound(i, thenable_job_run, vec![then, thenable, res, rej])
}

fn thenable_job_run(i: &mut Interp, _t: Value, args: &[Value]) -> Result<Value, Value> {
    let then = arg(args, 0);
    let thenable = arg(args, 1);
    let res = arg(args, 2);
    let rej = arg(args, 3);
    if let Err(e) = ab(i.call(then, thenable, &[res, rej.clone()])) {
        let _ = i.call(rej, Value::Undefined, &[e]);
    }
    Ok(Value::Undefined)
}

/// The combinators' final `Call(capability.[[Resolve]])`: an abrupt completion rejects the
/// capability instead of being swallowed (IfAbruptRejectPromise).
fn capability_resolve_or_reject(i: &mut Interp, resolve_fn: Value, reject_fn: Value, v: Value) {
    if let Err(e) = i.call(resolve_fn, Value::Undefined, &[v]) {
        let reason = crate::interpreter::abrupt_value(e);
        let _ = i.call(reject_fn, Value::Undefined, &[reason]);
    }
}

fn new_promise_capability_full(
    i: &mut Interp,
    ctor: &Value,
) -> Result<(Value, Value, Value), Value> {
    if !ctor.is_callable() {
        return Err(i.make_error(
            "TypeError",
            "NewPromiseCapability: receiver is not a constructor",
        ));
    }
    let cap = i.new_object();
    // GetCapabilitiesExecutor is an anonymous built-in function of length 2.
    let executor = make_bound_len(i, capability_executor, vec![Value::Obj(cap.clone())], 2.0);
    let promise = ab(i.construct(ctor.clone(), &[executor]))?;
    let resolve = ab(i.get_member(&Value::Obj(cap.clone()), "__resolve"))?;
    let reject = ab(i.get_member(&Value::Obj(cap.clone()), "__reject"))?;
    if !resolve.is_callable() || !reject.is_callable() {
        return Err(i.make_error("TypeError", "promise capability functions are not callable"));
    }
    Ok((promise, resolve, reject))
}

// The shared record is internal and its counter is always an own numeric
// data property. Exposed callbacks may run synchronously during iteration.
fn promise_all_adjust(state: &Gc, delta: f64) -> f64 {
    let mut record = state.borrow_mut();
    let count = record.props.get_mut("__remaining").unwrap();
    let Value::Num(n) = count.value() else {
        unreachable!()
    };
    count.set_value(Value::Num(n + delta));
    n + delta
}

/// Intrinsic reactions run once, so only the exposed callback needs [[AlreadyCalled]].
pub(crate) fn promise_all_job(
    i: &mut Interp,
    state: Value,
    index: usize,
    value: Value,
    fulfilled: bool,
) {
    if fulfilled {
        let _ = promise_all_record(i, state, index, value);
    } else {
        let callback = state
            .as_obj()
            .unwrap()
            .borrow()
            .props
            .get("__reject")
            .unwrap()
            .value();
        let _ = i.call(callback, Value::Undefined, &[value]);
    }
}

fn promise_all_element(i: &mut Interp, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let state = arg(args, 0);
    let idx = ab(i.to_number(&arg(args, 1)))? as usize;
    let already = arg(args, 2);
    let value = arg(args, 3);
    // [[AlreadyCalled]]: a second settlement of the same element is a no-op.
    if let Value::Obj(o) = &already {
        if matches!(
            o.borrow().props.get("__called").map(|p| p.value()),
            Some(Value::Bool(true))
        ) {
            return Ok(Value::Undefined);
        }
        set_internal(o, "__called", Value::Bool(true));
    }
    promise_all_record(i, state, idx, value)
}

fn promise_all_record(
    i: &mut Interp,
    state: Value,
    idx: usize,
    value: Value,
) -> Result<Value, Value> {
    let state = state.as_obj().unwrap();
    let results = state.borrow().props.get("__results").unwrap().value();
    // CreateDataProperty bypasses inherited setters. Out-of-order sparse
    // arrivals may need the general insertion path.
    let mut array = results.as_obj().unwrap().borrow_mut();
    let prop = Property::plain(value);
    if let Err(prop) = array.props.try_define_dense_element(idx as u32, prop) {
        array.props.insert(idx.to_string(), prop);
    }
    drop(array);
    if promise_all_adjust(state, -1.0) == 0.0 {
        let resolve_fn = state.borrow().props.get("__resolve").unwrap().value();
        ab(i.call(resolve_fn, Value::Undefined, &[results]))?;
    }
    Ok(Value::Undefined)
}

/// Promise.allKeyed / Promise.allSettledKeyed (the await-dictionary proposal): iterate the
/// input object's enumerable own string keys ([[OwnPropertyKeys]] + [[GetOwnProperty]]), resolve
/// each value through C.resolve, and settle with a key-ordered plain result object.
fn promise_keyed_combinator(
    i: &mut Interp,
    t: Value,
    input: Value,
    settled: bool,
) -> Result<Value, Value> {
    let (result, resolve_fn, reject_fn) = new_promise_capability_full(i, &t)?;
    macro_rules! reject_with {
        ($e:expr) => {{
            let e = $e;
            let _ = i.call(reject_fn.clone(), Value::Undefined, &[e]);
            return Ok(result);
        }};
    }
    let promise_resolve = match get_promise_resolve(i, &t) {
        Ok(r) => r,
        Err(e) => reject_with!(e),
    };
    if !matches!(input, Value::Obj(_)) {
        reject_with!(i.make_error("TypeError", "argument must be an object"));
    }
    // allKeys = ? input.[[OwnPropertyKeys]](); keep enumerable string keys (GetOwnProperty each).
    let keys: Vec<String> = {
        let attempt = (|i: &mut Interp| -> Result<Vec<String>, Value> {
            let mut out = Vec::new();
            if let Some((target, handler)) = proxy_pair(i, &input) {
                for k in proxy_own_keys(i, &target, &handler)? {
                    let Value::Str(ks) = &k else { continue };
                    let desc = proxy_gopd_value(i, &target, &handler, ks)?;
                    if matches!(desc, Value::Obj(_)) {
                        let en = ab(i.get_member(&desc, "enumerable"))?;
                        if i.to_boolean(&en) {
                            out.push(ks.to_string());
                        }
                    }
                }
            } else if let Value::Obj(o) = &input {
                // Enumerable own keys — strings AND symbols, in [[OwnPropertyKeys]] order.
                let borrowed = o.borrow();
                let mut strs: Vec<String> = Vec::new();
                let mut syms: Vec<String> = Vec::new();
                for k in borrowed.props.ordered_keys() {
                    let Some(p) = borrowed.props.get(&k) else {
                        continue;
                    };
                    if !p.enumerable() {
                        continue;
                    }
                    if Interp::is_sym_key(&k) {
                        syms.push(k.to_string());
                    } else {
                        strs.push(k.to_string());
                    }
                }
                out.extend(strs);
                out.extend(syms);
            }
            Ok(out)
        })(i);
        match attempt {
            Ok(k) => k,
            Err(e) => reject_with!(e),
        }
    };
    let state = i.new_object();
    let values = i.make_array(vec![Value::Undefined; keys.len()]);
    let keys_arr = i.make_array(keys.iter().map(|k| Value::from_string(k.clone())).collect());
    set_internal(&state, "__values", values);
    set_internal(&state, "__keys", keys_arr);
    set_internal(&state, "__remaining", Value::Num(1.0));
    for (idx, key) in keys.iter().enumerate() {
        let value = match ab(i.get_member(&input, key)) {
            Ok(v) => v,
            Err(e) => reject_with!(e),
        };
        let rem_v = ab(i.get_member(&Value::Obj(state.clone()), "__remaining"))?;
        let rem = ab(i.to_number(&rem_v))?;
        set_internal(&state, "__remaining", Value::Num(rem + 1.0));
        let p = match i.call(promise_resolve.clone(), t.clone(), &[value]) {
            Ok(p) => p,
            Err(e) => reject_with!(crate::interpreter::abrupt_value(e)),
        };
        let already = i.new_object();
        set_internal(&already, "__called", Value::Bool(false));
        let mk = |i: &mut Interp, f: NativeFn| {
            make_bound(
                i,
                f,
                vec![
                    Value::Obj(state.clone()),
                    Value::Num(idx as f64),
                    Value::Obj(already.clone()),
                    resolve_fn.clone(),
                ],
            )
        };
        let (on_f, on_r) = if settled {
            (mk(i, promise_keyed_settle_f), mk(i, promise_keyed_settle_r))
        } else {
            (mk(i, promise_keyed_element), reject_fn.clone())
        };
        let then = match i.get_member(&p, "then") {
            Ok(t) => t,
            Err(e) => reject_with!(crate::interpreter::abrupt_value(e)),
        };
        if let Err(e) = i.call(then, p, &[on_f, on_r]) {
            reject_with!(crate::interpreter::abrupt_value(e));
        }
    }
    let rem_v = ab(i.get_member(&Value::Obj(state.clone()), "__remaining"))?;
    let rem = ab(i.to_number(&rem_v))?;
    set_internal(&state, "__remaining", Value::Num(rem - 1.0));
    if rem - 1.0 == 0.0 {
        let out = promise_keyed_result(i, &Value::Obj(state.clone()))?;
        capability_resolve_or_reject(i, resolve_fn, reject_fn, out);
    }
    Ok(result)
}

/// Assemble the keyed combinator's result: a plain object with the recorded values in key order.
fn promise_keyed_result(i: &mut Interp, state: &Value) -> Result<Value, Value> {
    let keys = ab(i.get_member(state, "__keys"))?;
    let values = ab(i.get_member(state, "__values"))?;
    let len = match ab(i.get_member(&keys, "length"))? {
        Value::Num(n) => n as usize,
        _ => 0,
    };
    let out = i.new_object();
    out.borrow_mut().proto = None; // the keyed result is a null-prototype object
    for k in 0..len {
        let kv = ab(i.get_member(&keys, &k.to_string()))?;
        let key = ab(i.to_string(&kv))?;
        let v = ab(i.get_member(&values, &k.to_string()))?;
        set_data(&out, &key, v);
    }
    Ok(Value::Obj(out))
}

/// Shared element bookkeeping for the keyed combinators. `payload` is what lands in the values
/// slot; the last settlement assembles and resolves the keyed result.
fn promise_keyed_record(i: &mut Interp, args: &[Value], payload: Value) -> Result<Value, Value> {
    let state = arg(args, 0);
    let idx = ab(i.to_number(&arg(args, 1)))? as usize;
    let already = arg(args, 2);
    let resolve_fn = arg(args, 3);
    if let Value::Obj(o) = &already {
        if matches!(
            o.borrow().props.get("__called").map(|p| p.value()),
            Some(Value::Bool(true))
        ) {
            return Ok(Value::Undefined);
        }
        set_internal(o, "__called", Value::Bool(true));
    }
    let values = ab(i.get_member(&state, "__values"))?;
    if let Value::Obj(o) = &values {
        crate::value::set_data(o, &idx.to_string(), payload);
    }
    let rem_v = ab(i.get_member(&state, "__remaining"))?;
    let rem = ab(i.to_number(&rem_v))? - 1.0;
    ab(i.set_member(&state, "__remaining", Value::Num(rem)))?;
    if rem == 0.0 {
        let out = promise_keyed_result(i, &state)?;
        ab(i.call(resolve_fn, Value::Undefined, &[out]))?;
    }
    Ok(Value::Undefined)
}

fn promise_keyed_element(i: &mut Interp, _t: Value, args: &[Value]) -> Result<Value, Value> {
    let payload = arg(args, 4);
    promise_keyed_record(i, args, payload)
}

fn promise_keyed_settle(i: &mut Interp, args: &[Value], fulfilled: bool) -> Result<Value, Value> {
    let value = arg(args, 4);
    let status = i.new_object();
    set_data(
        &status,
        "status",
        Value::str(if fulfilled { "fulfilled" } else { "rejected" }),
    );
    set_data(&status, if fulfilled { "value" } else { "reason" }, value);
    promise_keyed_record(i, args, Value::Obj(status))
}

fn promise_keyed_settle_f(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    promise_keyed_settle(i, a, true)
}
fn promise_keyed_settle_r(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    promise_keyed_settle(i, a, false)
}

fn promise_settled(i: &mut Interp, args: &[Value], fulfilled: bool) -> Result<Value, Value> {
    let state = arg(args, 0);
    let idx = ab(i.to_number(&arg(args, 1)))? as usize;
    let already = arg(args, 2);
    let resolve_fn = arg(args, 3);
    let value = arg(args, 4);
    // The fulfill and reject functions for one index share this [[AlreadyCalled]] record.
    if let Value::Obj(o) = &already {
        if matches!(
            o.borrow().props.get("__called").map(|p| p.value()),
            Some(Value::Bool(true))
        ) {
            return Ok(Value::Undefined);
        }
        set_internal(o, "__called", Value::Bool(true));
    }
    let status = i.new_object();
    set_data(
        &status,
        "status",
        Value::str(if fulfilled { "fulfilled" } else { "rejected" }),
    );
    set_data(&status, if fulfilled { "value" } else { "reason" }, value);
    let results = ab(i.get_member(&state, "__results"))?;
    if let Value::Obj(o) = &results {
        crate::value::set_data(o, &idx.to_string(), Value::Obj(status));
    }
    let rem_v = ab(i.get_member(&state, "__remaining"))?;
    let rem = ab(i.to_number(&rem_v))? - 1.0;
    ab(i.set_member(&state, "__remaining", Value::Num(rem)))?;
    if rem == 0.0 {
        ab(i.call(resolve_fn, Value::Undefined, &[results]))?;
    }
    Ok(Value::Undefined)
}
fn promise_settled_fulfill(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    promise_settled(i, a, true)
}
fn promise_settled_reject(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    promise_settled(i, a, false)
}
fn promise_any_reject(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let state = arg(a, 0);
    let idx = ab(i.to_number(&arg(a, 1)))? as usize;
    let already = arg(a, 2);
    let reject_fn = arg(a, 3);
    let reason = arg(a, 4);
    if let Value::Obj(o) = &already {
        if matches!(
            o.borrow().props.get("__called").map(|p| p.value()),
            Some(Value::Bool(true))
        ) {
            return Ok(Value::Undefined);
        }
        set_internal(o, "__called", Value::Bool(true));
    }
    let errors = ab(i.get_member(&state, "__errors"))?;
    ab(i.set_member(&errors, &idx.to_string(), reason))?;
    let rem_v = ab(i.get_member(&state, "__remaining"))?;
    let rem = ab(i.to_number(&rem_v))? - 1.0;
    ab(i.set_member(&state, "__remaining", Value::Num(rem)))?;
    if rem == 0.0 {
        let agg = make_aggregate_error(i, errors)?;
        ab(i.call(reject_fn, Value::Undefined, &[agg]))?;
    }
    Ok(Value::Undefined)
}
// Keep existing strings borrowed from the call arguments. Coercion of other
// keys can execute user code, so do it at the original operation's step.
fn property_key_arg<'a>(
    i: &mut Interp,
    args: &'a [Value],
    index: usize,
) -> Result<std::borrow::Cow<'a, str>, Value> {
    ab(i.property_key_view(args.get(index).unwrap_or(&Value::Undefined)))
}

fn install_object(it: &mut Interp) {
    let op = it.object_proto.clone();
    it.def_method(&op, "hasOwnProperty", 1, |i, this, args| {
        let key = property_key_arg(i, args, 0)?;
        let o = to_object_arg(i, this, "Object.prototype.hasOwnProperty")?;
        Ok(Value::Bool(has_own_property(i, &o, &key)?))
    });
    // Annex B __defineGetter__/__defineSetter__/__lookupGetter__/__lookupSetter__.
    fn define_accessor(
        i: &mut Interp,
        this: &Value,
        args: &[Value],
        is_get: bool,
    ) -> Result<Value, Value> {
        let name = if is_get {
            "__defineGetter__"
        } else {
            "__defineSetter__"
        };
        let o = to_object_arg(i, this.clone(), name)?;
        let f = arg(args, 1);
        if !f.is_callable() {
            return Err(i.make_error("TypeError", "accessor must be a function"));
        }
        // DefinePropertyOrThrow with { get/set: f, enumerable: true, configurable: true }.
        let desc = i.new_object();
        set_data(&desc, if is_get { "get" } else { "set" }, f);
        set_data(&desc, "enumerable", Value::Bool(true));
        set_data(&desc, "configurable", Value::Bool(true));
        let key = property_key_arg(i, args, 0)?;
        let ov = Value::Obj(o.clone());
        let ok = if let Some((t, h)) = proxy_pair(i, &ov) {
            ab(proxy_define_property(i, &t, &h, &key, &Value::Obj(desc)))?
        } else {
            ab(define_own_property(i, &o, &key, &Value::Obj(desc)))?
        };
        if !ok {
            return Err(i.make_error("TypeError", format!("cannot define accessor '{key}'")));
        }
        Ok(Value::Undefined)
    }
    fn lookup_accessor(
        i: &mut Interp,
        this: &Value,
        args: &[Value],
        is_get: bool,
    ) -> Result<Value, Value> {
        let name = if is_get {
            "__lookupGetter__"
        } else {
            "__lookupSetter__"
        };
        let o = to_object_arg(i, this.clone(), name)?;
        let key = property_key_arg(i, args, 0)?;
        let mut cur = Value::Obj(o);
        loop {
            // [[GetOwnProperty]] goes through a proxy's trap, propagating abrupt completions.
            if let Some((t, h)) = proxy_pair(i, &cur) {
                let desc = proxy_gopd_value(i, &t, &h, &key)?;
                if let Value::Obj(d) = &desc {
                    let is_accessor =
                        d.borrow().props.contains("get") || d.borrow().props.contains("set");
                    if !is_accessor {
                        return Ok(Value::Undefined);
                    }
                    return ab(i.get_member(&desc, if is_get { "get" } else { "set" }));
                }
            } else if let Value::Obj(co) = &cur {
                if let Some(p) = co.borrow().props.get(&key) {
                    if p.accessor() {
                        let f = if is_get {
                            p.getter().cloned()
                        } else {
                            p.setter().cloned()
                        };
                        return Ok(f.unwrap_or(Value::Undefined));
                    }
                    return Ok(Value::Undefined);
                }
            }
            cur = js_get_prototype_of(i, &cur)?;
            if !matches!(cur, Value::Obj(_)) {
                return Ok(Value::Undefined);
            }
        }
    }
    it.def_method(&op, "__defineGetter__", 2, |i, this, a| {
        define_accessor(i, &this, a, true)
    });
    it.def_method(&op, "__defineSetter__", 2, |i, this, a| {
        define_accessor(i, &this, a, false)
    });
    it.def_method(&op, "__lookupGetter__", 1, |i, this, a| {
        lookup_accessor(i, &this, a, true)
    });
    it.def_method(&op, "__lookupSetter__", 1, |i, this, a| {
        lookup_accessor(i, &this, a, false)
    });
    it.def_method(&op, "isPrototypeOf", 1, |i, this, args| {
        let v = arg(args, 0);
        if !matches!(v, Value::Obj(_)) {
            return Ok(Value::Bool(false));
        }
        let me = to_object_arg(i, this, "Object.prototype.isPrototypeOf")?;
        let mut cur = js_get_prototype_of(i, &v)?;
        loop {
            match &cur {
                Value::Obj(o) if Rc::ptr_eq(o, &me) => return Ok(Value::Bool(true)),
                Value::Obj(_) => {}
                _ => return Ok(Value::Bool(false)),
            }
            cur = js_get_prototype_of(i, &cur)?;
        }
    });
    it.def_method(&op, "propertyIsEnumerable", 1, |i, this, args| {
        let key = property_key_arg(i, args, 0)?;
        let o = to_object_arg(i, this, "Object.prototype.propertyIsEnumerable")?;
        // Typed array elements are enumerable even when the buffer is immutable.
        if let Some(info) = ta_info(i, &o) {
            match i.ta_index_kind(&info, &key) {
                TaIndex::Element(_) => return Ok(Value::Bool(true)),
                TaIndex::Exotic => return Ok(Value::Bool(false)),
                TaIndex::Ordinary => {}
            }
        }
        let ptr = Rc::as_ptr(&o) as usize;
        if i.is_namespace(ptr) {
            if let Some(res) = i.namespace_own_property(ptr, &key) {
                ab(res)?;
                return Ok(Value::Bool(true));
            }
        }
        // A proxy reads [[GetOwnProperty]]'s enumerable flag through its trap.
        if let Some((target, handler)) = proxy_pair(i, &Value::Obj(o.clone())) {
            let desc = proxy_gopd_value(i, &target, &handler, &key)?;
            let e = match desc {
                Value::Undefined => false,
                d => {
                    let ev = ab(i.get_member(&d, "enumerable"))?;
                    i.to_boolean(&ev)
                }
            };
            return Ok(Value::Bool(e));
        }
        let e = o
            .borrow()
            .props
            .get(&key)
            .map(|p| p.enumerable())
            .unwrap_or(false);
        Ok(Value::Bool(e))
    });
    it.def_method(&op, "toString", 0, |i, this, _args| {
        if matches!(this, Value::Undefined) {
            return Ok(Value::str("[object Undefined]"));
        }
        if matches!(this, Value::Null) {
            return Ok(Value::str("[object Null]"));
        }
        // IsArray pierces proxies (a revoked proxy throws).
        let builtin = if json_is_array(i, &this)? {
            "Array"
        } else {
            builtin_tag(i, &this)
        };
        let tag = match to_string_tag_key(i) {
            Some(key) => match ab(i.get_member(&this, &key))? {
                Value::Str(s) => s.to_string(),
                _ => builtin.to_string(),
            },
            None => builtin.to_string(),
        };
        Ok(Value::str(format!("[object {tag}]")))
    });
    it.def_method(&op, "valueOf", 0, |i, this, _args| {
        to_object_arg(i, this, "Object.prototype.valueOf").map(Value::Obj)
    });
    // Object.prototype.toLocaleString(): the default just invokes `this.toString()`.
    it.def_method(&op, "toLocaleString", 0, |i, this, _args| {
        let to_string = ab(i.get_member(&this, "toString"))?;
        if !to_string.is_callable() {
            return Err(i.make_error("TypeError", "toString is not callable"));
        }
        ab(i.call(to_string, this, &[]))
    });
    // Object.prototype.__proto__ — an accessor (Annex B) over [[GetPrototypeOf]]/[[SetPrototypeOf]].
    {
        let getter = it.make_native("get __proto__", 0, |i, this, _| {
            // RequireObjectCoercible, then ToObject before reading the prototype.
            let o = to_object_arg(i, this, "get __proto__")?;
            js_get_prototype_of(i, &Value::Obj(o))
        });
        let setter = it.make_native("set __proto__", 1, |i, this, args| {
            if matches!(this, Value::Undefined | Value::Null) {
                return Err(i.make_error("TypeError", "__proto__ set on null or undefined"));
            }
            let v = arg(args, 0);
            // Only an Object receiver with an Object/Null value actually changes the prototype;
            // everything else is a silent no-op.
            if matches!(&this, Value::Obj(_))
                && matches!(v, Value::Obj(_) | Value::Null)
                && !js_set_prototype_of(i, &this, &v)?
            {
                return Err(i.make_error("TypeError", "cyclic __proto__ value"));
            }
            Ok(Value::Undefined)
        });
        op.borrow_mut().props.insert(
            "__proto__",
            Property::accessor_prop(
                Some(Value::Obj(getter)),
                Some(Value::Obj(setter)),
                false,
                true,
            ),
        );
    }

    let ctor = it.make_native("Object", 1, |i, _this, args| {
        // `new Object()` with a newTarget other than %Object% itself (a subclass or a
        // Reflect.construct target): OrdinaryCreateFromConstructor(newTarget, %Object.prototype%).
        if i.constructing {
            if let Value::Obj(nt) = i.new_target.clone() {
                let is_self = matches!(
                    i.extra_protos.get("%ObjectCtor%"),
                    Some(c) if Rc::ptr_eq(c, &nt)
                );
                if !is_self {
                    let proto = match ab(i.get_member(&Value::Obj(nt.clone()), "prototype"))? {
                        Value::Obj(p) => Some(p),
                        _ => ctor_realm_proto(i, &Value::Obj(nt), "Object")?
                            .or_else(|| Some(i.object_proto.clone())),
                    };
                    return Ok(Value::Obj(Object::new(proto)));
                }
            }
        }
        Ok(match arg(args, 0) {
            Value::Undefined | Value::Null => Value::Obj(i.new_object()),
            Value::Obj(o) => Value::Obj(o),
            // ToObject of a primitive yields its wrapper object.
            other => box_primitive(i, other),
        })
    });
    it.extra_protos.insert("%ObjectCtor%", ctor.clone());
    ctor.borrow_mut().props.insert(
        "prototype",
        Property::data(Value::Obj(op.clone()), false, false, false),
    );
    op.borrow_mut()
        .props
        .insert("constructor", Property::builtin(Value::Obj(ctor.clone())));

    it.def_method(&ctor, "hasOwn", 2, nf_object_has_own);
    it.def_method(&ctor, "groupBy", 2, |i, _this, args| {
        let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
        group_by(i, args, "Object.groupBy", |i, key, el| {
            let key = ab(i.to_property_key(&key))?;
            match groups.iter_mut().find(|(k, _)| *k == key) {
                Some(g) => g.1.push(el),
                None => groups.push((key, vec![el])),
            }
            Ok(())
        })?;
        let result = i.new_object();
        result.borrow_mut().proto = None; // groupBy returns a null-prototype object
        for (k, v) in groups {
            let arr = i.make_array(v);
            result.borrow_mut().props.insert(k, Property::plain(arr));
        }
        Ok(Value::Obj(result))
    });
    it.def_method(&ctor, "keys", 1, |i, _this, args| {
        let keys = i.enumerable_own_keys(&arg(args, 0))?;
        Ok(i.make_array(keys))
    });
    it.def_method(&ctor, "getOwnPropertyNames", 1, |i, _this, args| {
        let o = to_object_arg(i, arg(args, 0), "Object.getOwnPropertyNames")?;
        ab(i.defer_trigger(&o, None))?;
        if let Some((target, handler)) = proxy_pair(i, &Value::Obj(o.clone())) {
            let keys = proxy_own_keys(i, &target, &handler)?;
            let strs: Vec<Value> = keys
                .into_iter()
                .filter(|k| matches!(k, Value::Str(_)))
                .collect();
            return Ok(i.make_array(strs));
        }
        // A TypedArray's own keys are its integer indices, then any string expandos (the
        // length/buffer/... metadata are inherited, not own).
        if let Some(info) = ta_info(i, &o) {
            let n = i.ta_len(&info).unwrap_or(0);
            let mut keys: Vec<Value> = (0..n).map(|k| Value::from_string(k.to_string())).collect();
            for k in o.borrow().props.keys() {
                if !Interp::is_sym_key(&k) && k.parse::<usize>().is_err() {
                    keys.push(Value::Str(k.into()));
                }
            }
            return Ok(i.make_array(keys));
        }
        // Spec order: array-index keys ascending, then other string keys in insertion order.
        let keys: Vec<Value> = o
            .borrow()
            .props
            .ordered_keys()
            .into_iter()
            .filter(|k| !Interp::is_sym_key(k) && !Interp::is_private_key(k))
            .map(|k| Value::Str(k.into()))
            .collect();
        Ok(i.make_array(keys))
    });
    it.def_method(&ctor, "getOwnPropertySymbols", 1, |i, _this, args| {
        // ToObject coerces primitives (and throws for null/undefined).
        let o = to_object_arg(i, arg(args, 0), "Object.getOwnPropertySymbols")?;
        ab(i.defer_trigger(&o, None))?;
        let ov = Value::Obj(o.clone());
        // A proxy's symbol keys come from its [[OwnPropertyKeys]] trap.
        if let Some((target, handler)) = proxy_pair(i, &ov) {
            let syms: Vec<Value> = proxy_own_keys(i, &target, &handler)?
                .into_iter()
                .filter(|k| matches!(k, Value::Sym(_)))
                .collect();
            return Ok(i.make_array(syms));
        }
        let syms: Vec<Value> = o
            .borrow()
            .props
            .ordered_keys()
            .into_iter()
            .filter(|k| Interp::is_sym_key(k))
            .filter_map(|k| i.sym_from_key(&k))
            .collect();
        Ok(i.make_array(syms))
    });
    it.def_method(&ctor, "getPrototypeOf", 1, |i, _this, args| {
        match arg(args, 0) {
            Value::Obj(o) => {
                if let Some((target, handler)) = proxy_pair(i, &Value::Obj(o.clone())) {
                    return proxy_get_prototype(i, &target, &handler);
                }
                Ok(o.borrow()
                    .proto
                    .clone()
                    .map(Value::Obj)
                    .unwrap_or(Value::Null))
            }
            // ToObject coerces a primitive (Object.getPrototypeOf('') → String.prototype).
            Value::Undefined | Value::Empty | Value::Null => {
                Err(i.make_error("TypeError", "called on null or undefined"))
            }
            Value::Str(_) => Ok(Value::Obj(i.string_proto.clone())),
            Value::Num(_) => Ok(Value::Obj(i.number_proto.clone())),
            Value::Bool(_) => Ok(Value::Obj(i.boolean_proto.clone())),
            Value::Sym(_) => Ok(Value::Obj(i.symbol_proto.clone())),
            Value::BigInt(_) => Ok(i
                .extra_protos
                .get("BigInt")
                .cloned()
                .map(Value::Obj)
                .unwrap_or(Value::Null)),
        }
    });
    it.def_method(&ctor, "setPrototypeOf", 2, |i, _this, args| {
        let proto = arg(args, 1);
        if !matches!(proto, Value::Obj(_) | Value::Null) {
            return Err(i.make_error(
                "TypeError",
                "Object prototype may only be an Object or null",
            ));
        }
        if matches!(arg(args, 0), Value::Undefined | Value::Null) {
            return Err(i.make_error(
                "TypeError",
                "Object.setPrototypeOf called on null or undefined",
            ));
        }
        let obj = arg(args, 0);
        // Object.setPrototypeOf throws if [[SetPrototypeOf]] returns false.
        if !js_set_prototype_of(i, &obj, &proto)? {
            return Err(i.make_error("TypeError", "could not set prototype"));
        }
        Ok(obj)
    });
    it.def_method(&ctor, "create", 2, |i, _this, args| {
        let proto = match arg(args, 0) {
            Value::Obj(o) => Some(o),
            Value::Null => None,
            _ => {
                return Err(i.make_error("TypeError", "Object.create proto must be object or null"));
            }
        };
        let obj = Object::new(proto);
        // Object.create(O, Properties): when Properties is not undefined, ObjectDefineProperties.
        let props_arg = arg(args, 1);
        if !matches!(props_arg, Value::Undefined) {
            object_define_properties(i, &Value::Obj(obj.clone()), props_arg, "Object.create")?;
        }
        Ok(Value::Obj(obj))
    });
    it.def_method(&ctor, "defineProperty", 3, |i, _this, args| {
        let o = match arg(args, 0) {
            Value::Obj(o) => o,
            _ => {
                return Err(i.make_error("TypeError", "Object.defineProperty called on non-object"));
            }
        };
        let key = property_key_arg(i, args, 1)?;
        let holder = Value::Obj(o);
        if !ab(define_property_from_object(i, &holder, &key, &arg(args, 2)))? {
            let message = if proxy_pair(i, &holder).is_some() {
                "proxy defineProperty returned a falsish value"
            } else {
                "Cannot redefine property"
            };
            return Err(i.make_error("TypeError", message));
        }
        Ok(holder)
    });
    it.def_method(&ctor, "getOwnPropertyDescriptor", 2, |i, _this, args| {
        // ToObject coerces a primitive target (and throws for null/undefined).
        let o = to_object_arg(i, arg(args, 0), "Object.getOwnPropertyDescriptor")?;
        let key = property_key_arg(i, args, 1)?;
        ab(i.defer_trigger(&o, Some(&key)))?;
        if Interp::is_private_key(&key) {
            return Ok(Value::Undefined); // private-name slot is not an own property
        }
        own_property_descriptor(i, &o, &key)
    });
    it.def_method(&ctor, "getOwnPropertyDescriptors", 1, |i, _this, args| {
        // ToObject coerces primitives (and throws for null/undefined).
        let o = to_object_arg(i, arg(args, 0), "Object.getOwnPropertyDescriptors")?;
        let ov = Value::Obj(o.clone());
        let result = i.new_object();
        // A proxy goes through its [[OwnPropertyKeys]]/[[GetOwnProperty]] traps, in order.
        if let Some((target, handler)) = proxy_pair(i, &ov) {
            for k in proxy_own_keys(i, &target, &handler)? {
                let key = ab(i.to_property_key(&k))?;
                let desc = proxy_gopd_value(i, &target, &handler, &key)?;
                if !matches!(desc, Value::Undefined) {
                    result
                        .borrow_mut()
                        .props
                        .insert(key.as_str(), Property::plain(desc));
                }
            }
            return Ok(Value::Obj(result));
        }
        let ta = ta_info(i, &o);
        for key in untrapped_own_keys(i, &o, ta.as_ref()) {
            let prop = if ta.is_some() {
                own_property_record(i, &o, &key)?
            } else {
                i.own_property(&o, &key)
            };
            if let Some(p) = prop {
                let d = descriptor_from_prop(i, p);
                result
                    .borrow_mut()
                    .props
                    .insert(key.as_ref(), Property::plain(d));
            }
        }
        Ok(Value::Obj(result))
    });
    it.def_method(&ctor, "freeze", 1, |i, _this, args| {
        let o = arg(args, 0);
        if matches!(o, Value::Obj(_)) && !set_integrity_level(i, &o, true)? {
            return Err(i.make_error("TypeError", "Object.freeze could not freeze the object"));
        }
        Ok(o)
    });
    it.def_method(&ctor, "preventExtensions", 1, |i, _this, args| {
        let obj = arg(args, 0);
        if matches!(obj, Value::Obj(_)) && !js_prevent_extensions(i, &obj)? {
            return Err(i.make_error("TypeError", "could not prevent extensions"));
        }
        Ok(obj)
    });
    it.def_method(&ctor, "isExtensible", 1, |i, _this, args| {
        let obj = arg(args, 0);
        // Object.isExtensible returns false for a non-object (ES2015+).
        if !matches!(obj, Value::Obj(_)) {
            return Ok(Value::Bool(false));
        }
        Ok(Value::Bool(js_is_extensible(i, &obj)?))
    });
    it.def_method(&ctor, "assign", 2, |i, _this, args| {
        // ToObject(target) — throws a TypeError for null/undefined.
        let to = to_object_arg(i, arg(args, 0), "Object.assign")?;
        let to_val = Value::Obj(to);
        for src in args.iter().skip(1) {
            if matches!(src, Value::Undefined | Value::Null) {
                continue;
            }
            let from = Value::Obj(to_object_arg(i, src.clone(), "Object.assign")?);
            if let Some((t, h)) = proxy_pair(i, &from) {
                // Proxy source: enumerate all own keys (string + symbol) via the traps, copying each
                // enumerable one.
                for key in proxy_own_keys(i, &t, &h)? {
                    let pk = ab(i.to_property_key(&key))?;
                    if proxy_key_enumerable(i, &t, &h, &pk)? {
                        let v = ab(i.get_member(&from, &pk))?;
                        assign_set(i, &to_val, &pk, v)?;
                    }
                }
                continue;
            }
            let o = from.as_obj().unwrap();
            // Snapshot keys, not attributes: a getter or target setter can change a later key.
            let ta = ta_info(i, o);
            for k in untrapped_own_keys(i, o, ta.as_ref()) {
                if let Some(v) = ab(enumerable_own_value(i, &from, o, ta.as_ref(), &k))? {
                    assign_set(i, &to_val, &k, v)?;
                }
            }
        }
        Ok(to_val)
    });
    it.def_method(&ctor, "is", 2, |_i, _this, args| {
        Ok(Value::Bool(same_value(&arg(args, 0), &arg(args, 1))))
    });
    it.def_method(&ctor, "values", 1, |i, _this, args| {
        let o = to_object_arg(i, arg(args, 0), "Object.values")?;
        ab(i.defer_trigger(&o, None))?;
        enumerable_own_value_list(i, &Value::Obj(o), false)
    });
    it.def_method(&ctor, "entries", 1, |i, _this, args| {
        let o = to_object_arg(i, arg(args, 0), "Object.entries")?;
        ab(i.defer_trigger(&o, None))?;
        enumerable_own_value_list(i, &Value::Obj(o), true)
    });
    it.def_method(&ctor, "fromEntries", 1, |i, _this, args| {
        // RequireObjectCoercible(iterable).
        let iterable = arg(args, 0);
        if matches!(iterable, Value::Undefined | Value::Null) {
            return Err(i.make_error(
                "TypeError",
                "Object.fromEntries called on null or undefined",
            ));
        }
        let obj = i.new_object();
        // Lazily step the iterator; an abrupt completion while processing an entry closes it.
        let (iter, next) = ab(i.get_iterator(&iterable))?;
        loop {
            let entry = match ab(i.iterator_step(&iter, &next))? {
                Some(v) => v,
                None => break,
            };
            let processed = (|i: &mut Interp| -> Result<(), Value> {
                // Each entry must be an Object; keys/values are added via CreateDataPropertyOnObject,
                // which defines a plain data property and never invokes inherited setters.
                if !matches!(entry, Value::Obj(_)) {
                    return Err(
                        i.make_error("TypeError", "Object.fromEntries entry is not an object")
                    );
                }
                let k = ab(i.get_member(&entry, "0"))?;
                let v = ab(i.get_member(&entry, "1"))?;
                let key = ab(i.to_property_key(&k))?;
                obj.borrow_mut()
                    .props
                    .insert(key.as_str(), Property::data(v, true, true, true));
                Ok(())
            })(i);
            if let Err(e) = processed {
                i.iterator_close(&iter);
                return Err(e);
            }
        }
        Ok(Value::Obj(obj))
    });
    it.def_method(&ctor, "defineProperties", 2, |i, _this, args| {
        let o = arg(args, 0);
        if !matches!(o, Value::Obj(_)) {
            return Err(i.make_error("TypeError", "Object.defineProperties on non-object"));
        }
        object_define_properties(i, &o, arg(args, 1), "Object.defineProperties")?;
        Ok(o)
    });
    it.def_method(&ctor, "seal", 1, |i, _this, args| {
        let o = arg(args, 0);
        if matches!(o, Value::Obj(_)) && !set_integrity_level(i, &o, false)? {
            return Err(i.make_error("TypeError", "Object.seal could not seal the object"));
        }
        Ok(o)
    });
    it.def_method(&ctor, "isSealed", 1, |i, _this, args| {
        Ok(Value::Bool(test_integrity_level(i, &arg(args, 0), false)?))
    });
    it.def_method(&ctor, "isFrozen", 1, |i, _this, args| {
        Ok(Value::Bool(test_integrity_level(i, &arg(args, 0), true)?))
    });

    set_builtin(&it.global, "Object", Value::Obj(ctor));
}

/// Named entry so the bytecode call cache can recognize and specialize `Object.hasOwn`.
pub(crate) fn nf_object_has_own(
    i: &mut Interp,
    _this: Value,
    args: &[Value],
) -> Result<Value, Value> {
    let o = to_object_arg(i, arg(args, 0), "Object.hasOwn")?;
    let key = property_key_arg(i, args, 1)?;
    Ok(Value::Bool(has_own_property(i, &o, &key)?))
}

/// HasOwnProperty, through the exotic [[GetOwnProperty]] of proxies, typed arrays, and module
/// namespaces.
pub(crate) fn has_own_property(i: &mut Interp, o: &Gc, key: &str) -> Result<bool, Value> {
    // A private-name slot (`#x`) is never an observable own property.
    if Interp::is_private_key(key) {
        return Ok(false);
    }
    // A TypedArray index in range is an own property even though it isn't in the property map;
    // a canonical-numeric non-index is never an own property.
    if let Some(info) = ta_info(i, o) {
        match i.ta_index_kind(&info, key) {
            crate::value::TaIndex::Element(_) => return Ok(true),
            crate::value::TaIndex::Exotic => return Ok(false),
            crate::value::TaIndex::Ordinary => {}
        }
    }
    // A proxy's [[GetOwnProperty]] goes through its trap (recursing for a proxy target).
    if let Some((target, handler)) = proxy_pair(i, &Value::Obj(o.clone())) {
        let desc = proxy_gopd_value(i, &target, &handler, key)?;
        return Ok(!matches!(desc, Value::Undefined));
    }
    // A module namespace's [[GetOwnProperty]] reads live and throws for an uninitialized export.
    let ptr = Rc::as_ptr(o) as usize;
    if i.is_namespace(ptr) {
        if let Some(res) = i.namespace_own_property(ptr, key) {
            ab(res)?;
            return Ok(true);
        }
    }
    let has = o.borrow().props.contains(key);
    Ok(has)
}

/// TestIntegrityLevel: extensibility plus per-key configurability (and, for frozen, data-property
/// writability), through the proxy [[IsExtensible]]/[[OwnPropertyKeys]]/[[GetOwnProperty]] traps.
fn test_integrity_level(i: &mut Interp, v: &Value, frozen: bool) -> Result<bool, Value> {
    if !matches!(v, Value::Obj(_)) {
        return Ok(true);
    }
    if js_is_extensible(i, v)? {
        return Ok(false);
    }
    // A TypedArray's in-bounds elements are always configurable and writable, so a view with any
    // elements is never sealed or frozen.
    if let Value::Obj(o) = v {
        if let Some(info) = ta_info(i, o) {
            if i.ta_len(&info).unwrap_or(0) > 0 {
                return Ok(false);
            }
        }
    }
    if let Some((t, h)) = proxy_pair(i, v) {
        for k in proxy_own_keys(i, &t, &h)? {
            let key = ab(i.to_property_key(&k))?;
            let desc = proxy_gopd_value(i, &t, &h, &key)?;
            let d = match &desc {
                Value::Obj(d) => d.clone(),
                _ => continue,
            };
            let c = ab(i.get_member(&desc, "configurable"))?;
            if i.to_boolean(&c) {
                return Ok(false);
            }
            if frozen && d.borrow().props.contains("value") {
                let w = ab(i.get_member(&desc, "writable"))?;
                if i.to_boolean(&w) {
                    return Ok(false);
                }
            }
        }
        return Ok(true);
    }
    let o = v.as_obj().unwrap();
    // Private fields are invisible to integrity levels (they stay mutable on a frozen object).
    let ok = o.borrow().props.integrity_ok(frozen);
    Ok(ok)
}

/// Build a property descriptor from a JS descriptor object.
/// Build a descriptor object (`{value, writable, enumerable, configurable}` or `{get, set, ...}`).
fn descriptor_from_prop(i: &mut Interp, mut p: Property) -> Value {
    let d = i.new_object();
    if p.accessor() {
        set_data(&d, "get", p.getter().cloned().unwrap_or(Value::Undefined));
        set_data(&d, "set", p.setter().cloned().unwrap_or(Value::Undefined));
    } else {
        set_data(&d, "value", p.take_value());
        set_data(&d, "writable", Value::Bool(p.writable()));
    }
    set_data(&d, "enumerable", Value::Bool(p.enumerable()));
    set_data(&d, "configurable", Value::Bool(p.configurable()));
    Value::Obj(d)
}

/// A property descriptor with only the explicitly-present fields populated.
#[derive(Default, Clone)]
struct PartialDesc {
    value: Option<Value>,
    get: Option<Value>,
    set: Option<Value>,
    writable: Option<bool>,
    enumerable: Option<bool>,
    configurable: Option<bool>,
}
/// Internal abstract operations already have a descriptor record. Only public descriptor
/// objects run ToPropertyDescriptor; proxy traps still receive a fresh observable object.
#[derive(Clone, Copy)]
enum DescriptorInput<'a> {
    Object(&'a Value),
    Internal(&'a PartialDesc),
}

impl<'a> DescriptorInput<'a> {
    fn read(self, i: &mut Interp) -> Result<std::borrow::Cow<'a, PartialDesc>, Abrupt> {
        match self {
            Self::Object(value) => build_partial(i, value).map(std::borrow::Cow::Owned),
            Self::Internal(desc) => Ok(std::borrow::Cow::Borrowed(desc)),
        }
    }
}

fn create_data_property(
    i: &mut Interp,
    holder: &Value,
    key: &str,
    value: Value,
) -> Result<bool, Abrupt> {
    let desc = PartialDesc {
        value: Some(value),
        writable: Some(true),
        enumerable: Some(true),
        configurable: Some(true),
        ..PartialDesc::default()
    };
    define_property_input(i, holder, key, DescriptorInput::Internal(&desc))
}

/// `Object.defineProperty` and `Reflect.defineProperty`: ToPropertyDescriptor finishes before
/// [[DefineOwnProperty]] looks at the object, so a getter on `desc` can still revoke a proxy.
fn define_property_from_object(
    i: &mut Interp,
    holder: &Value,
    key: &str,
    desc: &Value,
) -> Result<bool, Abrupt> {
    let desc = build_partial(i, desc)?;
    define_property_input(i, holder, key, DescriptorInput::Internal(&desc))
}

fn define_property_input(
    i: &mut Interp,
    holder: &Value,
    key: &str,
    input: DescriptorInput<'_>,
) -> Result<bool, Abrupt> {
    if let Some((target, handler)) = proxy_pair(i, holder) {
        proxy_define_property_input(i, &target, &handler, key, input)
    } else if let Value::Obj(object) = holder {
        define_own_property_input(i, object, key, input)
    } else {
        Ok(false)
    }
}

/// CompletePropertyDescriptor: fill in default attributes for a partial descriptor.
fn complete_descriptor(pd: PartialDesc) -> Property {
    if pd.is_accessor() {
        Property::accessor_prop(
            Some(pd.get.unwrap_or(Value::Undefined)),
            Some(pd.set.unwrap_or(Value::Undefined)),
            pd.enumerable.unwrap_or(false),
            pd.configurable.unwrap_or(false),
        )
    } else {
        Property::data(
            pd.value.unwrap_or(Value::Undefined),
            pd.writable.unwrap_or(false),
            pd.enumerable.unwrap_or(false),
            pd.configurable.unwrap_or(false),
        )
    }
}
impl PartialDesc {
    fn is_accessor(&self) -> bool {
        self.get.is_some() || self.set.is_some()
    }
    fn is_data(&self) -> bool {
        self.value.is_some() || self.writable.is_some()
    }
}

/// Collect descriptor fields without a separate prototype walk for each one.
/// Only plain data reads are safe to reorder. On an accessor or exotic object
/// restart with ordered HasProperty/Get before invoking any user code.
fn data_descriptor_fields(i: &Interp, obj: &Gc) -> Option<PartialDesc> {
    let mut fields = PartialDesc::default();
    let mut current = Some(obj.clone());
    for _ in 0..3 {
        let Some(object) = current else {
            return Some(fields);
        };
        let b = object.borrow();
        if !b.ic_plain.get() || !matches!(b.exotic, Exotic::None) || b.props.entry_at(16).is_some()
        {
            return None;
        }
        for (name, prop) in b.props.iter() {
            let read = || (!prop.accessor()).then(|| prop.value());
            match &**name {
                "enumerable" if fields.enumerable.is_none() => {
                    fields.enumerable = Some(i.to_boolean(&read()?))
                }
                "configurable" if fields.configurable.is_none() => {
                    fields.configurable = Some(i.to_boolean(&read()?))
                }
                "writable" if fields.writable.is_none() => {
                    fields.writable = Some(i.to_boolean(&read()?))
                }
                "value" if fields.value.is_none() => fields.value = Some(read()?),
                "get" if fields.get.is_none() => fields.get = Some(read()?),
                "set" if fields.set.is_none() => fields.set = Some(read()?),
                _ => {}
            }
        }
        current = b.proto.clone();
    }
    None
}

/// Read + validate a descriptor object into a PartialDesc (ToPropertyDescriptor).
fn build_partial(i: &mut Interp, desc: &Value) -> Result<PartialDesc, Abrupt> {
    let o = match desc {
        Value::Obj(o) => o.clone(),
        _ => return Err(i.throw("TypeError", "Property description must be an object")),
    };
    let fields = if let Some(fields) = data_descriptor_fields(i, &o) {
        fields
    } else {
        // ToPropertyDescriptor reads each field with HasProperty/Get (both trap-aware — the
        // descriptor may itself be a proxy), in the spec's field order: enumerable, configurable,
        // value, writable, get, set.
        // A plain data lookup proves both presence and value. Check each field only
        // when its turn arrives, since a preceding getter can change the prototype.
        let field = |i: &mut Interp, key: &str| -> Result<Option<Value>, Abrupt> {
            if let Some(result) = crate::bytecode::array_destructure::plain_lookup(&o, key) {
                return Ok(result);
            }
            if i.js_has_property(desc, key)? {
                return i.get_member(desc, key).map(Some);
            }
            Ok(None)
        };
        let enumerable = field(i, "enumerable")?.map(|v| i.to_boolean(&v));
        let configurable = field(i, "configurable")?.map(|v| i.to_boolean(&v));
        let value = field(i, "value")?;
        let writable = field(i, "writable")?.map(|v| i.to_boolean(&v));
        let get = field(i, "get")?;
        let set = field(i, "set")?;
        PartialDesc {
            value,
            get,
            set,
            writable,
            enumerable,
            configurable,
        }
    };
    let PartialDesc {
        value,
        get,
        set,
        writable,
        ..
    } = &fields;
    if (get.is_some() || set.is_some()) && (value.is_some() || writable.is_some()) {
        return Err(i.throw(
            "TypeError",
            "Invalid property descriptor. Cannot both specify accessors and a value or writable attribute",
        ));
    }
    if let Some(g) = get {
        if !matches!(g, Value::Undefined) && !g.is_callable() {
            return Err(i.throw("TypeError", "Getter must be a function"));
        }
    }
    if let Some(s) = set {
        if !matches!(s, Value::Undefined) && !s.is_callable() {
            return Err(i.throw("TypeError", "Setter must be a function"));
        }
    }
    Ok(fields)
}

/// `Number.prototype.toPrecision(p)`: `p` significant digits, fixed or exponential per the exponent.
fn to_precision(n: f64, p: usize) -> String {
    if n == 0.0 {
        return if p == 1 {
            "0".to_string()
        } else {
            format!("0.{}", "0".repeat(p - 1))
        };
    }
    let neg = n < 0.0;
    // `p` significant digits via scientific notation (`d.ddde±E`, the mantissa has exactly `p` digits).
    // `format!` rounds an exact tie to even instead of up. A tie has a 5 as its one further digit.
    let sci = if format!("{:.*e}", p, n.abs()).contains("5e") {
        to_exponential(n.abs(), p - 1, false)
    } else {
        format!("{:.*e}", p - 1, n.abs())
    };
    let (mantissa, exp_str) = sci.split_once('e').unwrap();
    let e: i32 = exp_str.parse().unwrap();
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let body = if e < -6 || e >= p as i32 {
        let sign = if e >= 0 { "+" } else { "-" };
        if p == 1 {
            format!("{}e{}{}", digits, sign, e.abs())
        } else {
            format!("{}.{}e{}{}", &digits[..1], &digits[1..], sign, e.abs())
        }
    } else if e >= 0 {
        let ip = (e + 1) as usize;
        if ip >= p {
            digits
        } else {
            format!("{}.{}", &digits[..ip], &digits[ip..])
        }
    } else {
        format!("0.{}{}", "0".repeat((-e - 1) as usize), digits)
    };
    if neg {
        format!("-{body}")
    } else {
        body
    }
}

fn opt_norm(v: Option<Value>) -> Option<Value> {
    v.filter(|x| !matches!(x, Value::Undefined))
}

/// OrdinaryDefineOwnProperty with the non-configurable / non-extensible invariant checks.
/// Deferred-namespace trigger for builtin MOP entry points (`None` key = key-less operations
/// like [[OwnPropertyKeys]], which always trigger).
fn defer_trigger_v(i: &mut Interp, v: &Value, key: Option<&str>) -> Result<(), Value> {
    if let Value::Obj(o) = v {
        ab(i.defer_trigger(o, key))?;
    }
    Ok(())
}

fn define_own_property(i: &mut Interp, o: &Gc, key: &str, desc: &Value) -> Result<bool, Abrupt> {
    define_own_property_input(i, o, key, DescriptorInput::Object(desc))
}

fn define_own_property_input(
    i: &mut Interp,
    o: &Gc,
    key: &str,
    desc: DescriptorInput<'_>,
) -> Result<bool, Abrupt> {
    i.defer_trigger(o, Some(key))?;
    let d = desc.read(i)?;
    // ArgumentsExoticObject [[DefineOwnProperty]]: sync the live parameter value into the
    // ordinary property first; after a successful ordinary define, a plain value write goes
    // through the map, and only an accessor or writable:false severs the alias.
    let args_ptr = Rc::as_ptr(o) as usize;
    let mapped = i.mapped_arg_name(args_ptr, key).is_some();
    if mapped {
        if let Some(cur) = i.mapped_arg_value(args_ptr, key) {
            if let Some(p) = o.borrow_mut().props.get_mut(key) {
                p.set_value(cur);
            }
        }
        let allowed = define_own_property_ordinary(i, o, key, &d)?;
        if !allowed {
            return Ok(false);
        }
        if d.is_accessor() {
            i.unmap_argument(args_ptr, key);
        } else {
            if let Some(v) = d.value.clone() {
                i.mapped_arg_write(args_ptr, key, v);
            }
            if d.writable == Some(false) {
                i.unmap_argument(args_ptr, key);
            }
        }
        return Ok(true);
    }
    define_own_property_ordinary(i, o, key, &d)
}

fn define_own_property_ordinary(
    i: &mut Interp,
    o: &Gc,
    key: &str,
    d: &PartialDesc,
) -> Result<bool, Abrupt> {
    let d = d.clone();
    // Module namespace [[DefineOwnProperty]]: a String key is only redefinable to a descriptor that
    // matches the export's fixed shape (writable, enumerable, non-configurable, same value); adding
    // a new String key fails. Symbol keys fall through to the ordinary algorithm.
    let ptr = Rc::as_ptr(o) as usize;
    if i.is_namespace(ptr) && !Interp::is_sym_key(key) {
        return match i.namespace_own_property(ptr, key) {
            Some(res) => {
                let cur = res?;
                let ok = d.configurable != Some(true)
                    && d.enumerable != Some(false)
                    && !d.is_accessor()
                    && d.writable != Some(false)
                    && match &d.value {
                        Some(v) => same_value(v, &cur.value()),
                        None => true,
                    };
                Ok(ok)
            }
            None => Ok(false),
        };
    }
    // TypedArray indices are backed by the buffer, never the ordinary property map.
    if let Some(info) = ta_info(i, o) {
        match i.ta_index_kind(&info, key) {
            crate::value::TaIndex::Element(idx) => {
                if i.immutable_buffers.contains(&info.buffer) {
                    // Only a compatible no-op is allowed. Compare before any element coercion.
                    return Ok(!d.is_accessor()
                        && d.configurable != Some(true)
                        && d.enumerable != Some(false)
                        && d.writable != Some(true)
                        && d.value
                            .as_ref()
                            .is_none_or(|v| same_value(v, &i.ta_read(&info, idx))));
                }
                if d.is_accessor()
                    || d.configurable == Some(false)
                    || d.enumerable == Some(false)
                    || d.writable == Some(false)
                {
                    return Ok(false);
                }
                if let Some(v) = d.value.clone() {
                    i.ta_store(&info, idx, &v)?;
                }
                return Ok(true);
            }
            crate::value::TaIndex::Exotic => return Ok(false),
            crate::value::TaIndex::Ordinary => {}
        }
    }
    let is_array = {
        let object = o.borrow();
        // Descriptor changes can invalidate a chain proof without changing its shape. Cache
        // fills mark every visited prototype; unrelated objects need no invalidation. Exotic
        // side-table objects handled above cannot participate in those proofs.
        object.props.note_descriptor_change();
        matches!(object.exotic, crate::value::Exotic::Array)
    };
    // Array exotic [[DefineOwnProperty]]: `length` and array indices have special rules.
    if is_array && key == "length" {
        return array_set_length(i, o, &d);
    }
    let array_index = if is_array {
        key.parse::<u32>().ok().filter(|&n| n < 4294967295)
    } else {
        None
    };
    if let Some(idx) = array_index {
        // Adding an index at or past a non-writable `length` is rejected.
        let len = i.array_length(o);
        if idx as usize >= len
            && !o
                .borrow()
                .props
                .get("length")
                .map(|p| p.writable())
                .unwrap_or(true)
        {
            return Ok(false);
        }
    }
    let existing = i.own_property(o, key);

    let mut cur = match existing {
        None => {
            if !o.borrow().extensible {
                return Ok(false);
            }
            let prop = if d.is_accessor() {
                Property::accessor_prop(
                    opt_norm(d.get),
                    opt_norm(d.set),
                    d.enumerable.unwrap_or(false),
                    d.configurable.unwrap_or(false),
                )
            } else {
                Property::data(
                    d.value.unwrap_or(Value::Undefined),
                    d.writable.unwrap_or(false),
                    d.enumerable.unwrap_or(false),
                    d.configurable.unwrap_or(false),
                )
            };
            o.borrow_mut().props.insert(key, prop);
            grow_array_length(i, o, array_index);
            return Ok(true);
        }
        Some(p) => p,
    };
    // Redefining an existing property: a non-configurable property restricts what may change.
    if !cur.configurable() {
        if d.configurable == Some(true) {
            return Ok(false);
        }
        if let Some(e) = d.enumerable {
            if e != cur.enumerable() {
                return Ok(false);
            }
        }
        if d.is_accessor() != cur.accessor() && (d.is_accessor() || d.is_data()) {
            return Ok(false);
        }
        if cur.accessor() {
            if let Some(g) = &d.get {
                if !same_value(g, cur.getter().unwrap_or(&Value::Undefined)) {
                    return Ok(false);
                }
            }
            if let Some(s) = &d.set {
                if !same_value(s, cur.setter().unwrap_or(&Value::Undefined)) {
                    return Ok(false);
                }
            }
        } else if !cur.writable() {
            if d.writable == Some(true) {
                return Ok(false);
            }
            if let Some(v) = &d.value {
                if !same_value(v, &cur.value()) {
                    return Ok(false);
                }
            }
        }
    }
    if !cur.configurable() && !cur.accessor() && !cur.writable() {
        // Nothing can change. A function's `arguments` and `caller` must keep their placeholder.
        return Ok(true);
    }
    // Apply the present fields.
    if d.is_accessor() {
        cur.set_accessor(true);
        cur.set_value(Value::Undefined);
        cur.set_writable(false);
        if let Some(g) = d.get {
            cur.set_getter(opt_norm(Some(g)));
        }
        if let Some(s) = d.set {
            cur.set_setter(opt_norm(Some(s)));
        }
    } else if d.is_data() || !cur.accessor() {
        if cur.accessor() {
            cur.clear_accessors();
            cur.set_accessor(false);
            cur.set_value(Value::Undefined);
            cur.set_writable(false);
        }
        if let Some(v) = d.value {
            cur.set_value(v);
        }
        if let Some(w) = d.writable {
            cur.set_writable(w);
        }
    }
    if let Some(e) = d.enumerable {
        cur.set_enumerable(e);
    }
    if let Some(c) = d.configurable {
        cur.set_configurable(c);
    }
    o.borrow_mut().props.insert(key, cur);
    grow_array_length(i, o, array_index);
    Ok(true)
}

/// After defining an array index, grow `length` to `index + 1` if the index reached past the end.
fn grow_array_length(i: &mut Interp, o: &Gc, array_index: Option<u32>) {
    if let Some(idx) = array_index {
        if idx as usize >= i.array_length(o) {
            let writable = o
                .borrow()
                .props
                .get("length")
                .map(|p| p.writable())
                .unwrap_or(true);
            o.borrow_mut().props.insert(
                "length",
                Property::data(Value::Num((idx as f64) + 1.0), writable, false, false),
            );
        }
    }
}

/// Array exotic `length` define: validate the new length is a valid uint32, honor a non-writable
/// `length`, and drop the now-out-of-range index properties.
fn array_set_length(i: &mut Interp, o: &Gc, d: &PartialDesc) -> Result<bool, Abrupt> {
    let new_len = match &d.value {
        None => {
            // `length` is a non-configurable, non-enumerable data property.
            if d.is_accessor()
                || matches!(d.configurable, Some(true))
                || matches!(d.enumerable, Some(true))
            {
                return Ok(false);
            }
            let len_writable = o
                .borrow()
                .props
                .get("length")
                .map(|p| p.writable())
                .unwrap_or(true);
            // No value: only a writable change.
            if let Some(w) = d.writable {
                if !len_writable && w {
                    return Ok(false); // can't make a non-writable length writable again
                }
                let cur = i.array_length(o) as f64;
                o.borrow_mut()
                    .props
                    .insert("length", Property::data(Value::Num(cur), w, false, false));
            }
            return Ok(true);
        }
        Some(v) => {
            // ArraySetLength coerces first — ToUint32(value) then ToNumber(value), both
            // observable — and a mismatch (fraction, negative, ≥ 2^32) is a RangeError before
            // any attribute validation.
            let n1 = i.to_number(v)?;
            let new_len: u32 = if n1.is_nan() || n1.is_infinite() || n1 == 0.0 {
                0
            } else {
                (n1.trunc() as i64 as u64 & 0xFFFF_FFFF) as u32
            };
            let number_len = i.to_number(v)?;
            let same = if number_len == 0.0 {
                new_len == 0
            } else {
                (new_len as f64) == number_len
            };
            if !same {
                return Err(i.throw("RangeError", "Invalid array length"));
            }
            new_len as usize
        }
    };
    // Now the ordinary-define validation against the current `length`.
    if d.is_accessor() || matches!(d.configurable, Some(true)) || matches!(d.enumerable, Some(true))
    {
        return Ok(false);
    }
    let len_writable = o
        .borrow()
        .props
        .get("length")
        .map(|p| p.writable())
        .unwrap_or(true);
    let old_len = i.array_length(o);
    if !len_writable && (new_len != old_len || matches!(d.writable, Some(true))) {
        return Ok(false);
    }
    let writable = d.writable.unwrap_or(len_writable);
    if new_len < old_len {
        // ArraySetLength deletes elements from the top down; a non-configurable element blocks the
        // shrink, so length only drops to just past it and the operation reports failure.
        let mut indices: Vec<usize> = o
            .borrow()
            .props
            .keys()
            .iter()
            .filter_map(|k| k.parse::<usize>().ok())
            .filter(|&idx| idx >= new_len)
            .collect();
        indices.sort_unstable_by(|a, b| b.cmp(a));
        for idx in indices {
            let configurable = o
                .borrow()
                .props
                .get(&idx.to_string())
                .map(|p| p.configurable())
                .unwrap_or(true);
            if configurable {
                o.borrow_mut().props.remove(&idx.to_string());
            } else {
                // Stop here: length settles at idx+1; length stays writable unless explicitly frozen.
                o.borrow_mut().props.insert(
                    "length",
                    Property::data(Value::Num((idx + 1) as f64), writable, false, false),
                );
                return Ok(false);
            }
        }
    }
    o.borrow_mut().props.insert(
        "length",
        Property::data(Value::Num(new_len as f64), writable, false, false),
    );
    Ok(true)
}

pub(crate) fn same_value_pub(a: &Value, b: &Value) -> bool {
    same_value(a, b)
}
/// ToObject on a primitive (for sloppy-mode `this` coercion). Objects pass through.
pub(crate) fn box_primitive_pub(i: &mut Interp, v: Value) -> Value {
    box_primitive(i, v)
}
fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Num(x), Value::Num(y)) => {
            if x.is_nan() && y.is_nan() {
                return true;
            }
            if *x == 0.0 && *y == 0.0 {
                return x.is_sign_negative() == y.is_sign_negative();
            }
            x == y
        }
        (Value::Undefined, Value::Undefined) => true,
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::BigInt(x), Value::BigInt(y)) => x == y,
        (Value::Sym(x), Value::Sym(y)) => Rc::ptr_eq(x, y),
        (Value::Obj(x), Value::Obj(y)) => Rc::ptr_eq(x, y),
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------------
// Array
// ---------------------------------------------------------------------------------------------

fn install_array(it: &mut Interp) {
    let ap = it.array_proto.clone();
    ap.borrow().props.mark_array();
    ap.borrow_mut().exotic = Exotic::Array;
    ap.borrow_mut().props.insert(
        "length",
        Property::data(Value::Num(0.0), true, false, false),
    );
    // %Array.prototype% [@@unscopables]: a null-prototype object naming the `with`-transparent
    // methods; { writable: false, enumerable: false, configurable: true }.
    if let Some(key) = well_known_key(it, "unscopables") {
        let un = Object::new(None);
        for name in [
            "at",
            "copyWithin",
            "entries",
            "fill",
            "find",
            "findIndex",
            "findLast",
            "findLastIndex",
            "flat",
            "flatMap",
            "includes",
            "keys",
            "toReversed",
            "toSorted",
            "toSpliced",
            "values",
        ] {
            un.borrow_mut()
                .props
                .insert(name, Property::data(Value::Bool(true), true, true, true));
        }
        ap.borrow_mut()
            .props
            .insert(key, Property::data(Value::Obj(un), false, false, true));
    }

    it.def_method(&ap, "push", 1, nf_array_push);
    it.def_method(&ap, "pop", 0, nf_array_pop);
    install_array_rest(it, &ap);
    #[cfg(lumen_jit)]
    crate::bytecode::array_fold::remember(it, &ap);
}

/// Join dense own string elements directly. A hole, accessor or value
/// requiring conversion must return to ordered Get/ToString. Until then no
/// user code can observe these reads, so restarting at zero is safe.
fn join_dense_strings(i: &Interp, o: &Gc, len: usize, sep: &str) -> Option<String> {
    let array = o.borrow();
    if !matches!(array.exotic, Exotic::Array) || !i.ordinary_get_ptr(Rc::as_ptr(o) as usize) {
        return None;
    }
    let mut out = String::new();
    for k in 0..len {
        let prop = array.props.get_index(k as u32)?;
        if prop.accessor() {
            return None;
        }
        let Value::Str(piece) = prop.value() else {
            return None;
        };
        if out
            .len()
            .saturating_add(piece.len())
            .saturating_add(sep.len())
            > MAX_STR_LEN
        {
            return None;
        }
        if k != 0 {
            out.push_str(sep);
        }
        out.push_str(&piece);
    }
    Some(out)
}

/// Run `join` on `o`, or return an empty string when `o` is already being joined, so that an
/// array that contains itself can be converted to a string.
fn join_acyclic(
    i: &mut Interp,
    o: &Gc,
    join: impl FnOnce(&mut Interp) -> Result<Value, Value>,
) -> Result<Value, Value> {
    let ptr = Rc::as_ptr(o) as usize;
    if i.joining.contains(&ptr) {
        return Ok(Value::str(""));
    }
    i.joining.push(ptr);
    let result = join(i);
    i.joining.pop();
    result
}

pub(crate) fn nf_array_join(i: &mut Interp, this: Value, args: &[Value]) -> Result<Value, Value> {
    let o = arr_to_object(i, &this)?;
    let ov = Value::Obj(o.clone());
    let len = ab(i.checked_array_len(&o))?;
    let sep = match arg(args, 0) {
        Value::Undefined => ",".to_string(),
        v => ab(i.to_string(&v))?.to_string(),
    };
    if let Some(out) = join_dense_strings(i, &o, len, &sep) {
        return Ok(Value::from_string(
            crate::jstr::canonicalize(&out).unwrap_or(out),
        ));
    }
    join_acyclic(i, &o, |i| {
        let mut parts = Vec::with_capacity(len);
        for k in 0..len {
            let v = ab(i.get_member(&ov, &k.to_string()))?;
            parts.push(match v {
                Value::Undefined | Value::Null => String::new(),
                other => ab(i.to_string(&other))?.to_string(),
            });
        }
        let out = parts.join(&sep);
        Ok(Value::from_string(
            crate::jstr::canonicalize(&out).unwrap_or(out),
        ))
    })
}

pub(crate) fn nf_array_push(i: &mut Interp, this: Value, args: &[Value]) -> Result<Value, Value> {
    let o = arr_to_object(i, &this)?;
    // Dense fast path: a plain array whose `length` is a writable own data property and
    // whose tail is exactly the dense frontier appends in place — no key strings, no
    // existence scans, no observable coercions (a whole-number own `length` needs none).
    if matches!(o.borrow().exotic, Exotic::Array)
        && o.borrow().extensible
        && i.ordinary_get_ptr(Rc::as_ptr(&o) as usize)
        && i.array_append_unshadowed(&o)
    {
        let mut b = o.borrow_mut();
        let len = match b.props.length_property() {
            Some(p) if !p.accessor() && p.writable() => match p.value() {
                Value::Num(n) if n.trunc() == n && (0.0..=u32::MAX as f64).contains(&n) => {
                    Some(n as u32)
                }
                _ => None,
            },
            _ => None,
        };
        if let Some(mut len) = len {
            if (len as u64 + args.len() as u64) <= u32::MAX as u64 {
                let mut ok = true;
                for a in args {
                    if b.props.append_element(len, Property::plain(a.clone())) {
                        len += 1;
                    } else {
                        ok = false;
                        break;
                    }
                }
                // Sync length up to what actually landed (partial success still moved it).
                if !matches!(b.props.length_property().map(|p| p.value()),
                             Some(Value::Num(n)) if n == len as f64)
                {
                    let s = b.props.slot_of("length").unwrap();
                    b.props
                        .entry_at_mut(s)
                        .unwrap()
                        .1
                        .set_value(Value::Num(len as f64));
                }
                if ok {
                    return Ok(Value::Num(len as f64));
                }
            }
        }
    }
    let ov = Value::Obj(o.clone());
    // `push` only writes at the tail, so a huge array-like length is fine (use ToLength, not the
    // engine's materialization cap).
    let mut len = ab(i.to_length(&o))? as u64;
    // The resulting length may not exceed 2^53-1.
    if len + args.len() as u64 > 9007199254740991 {
        return Err(i.make_error("TypeError", "push would exceed the maximum array length"));
    }
    for a in args {
        set_throw(i, &ov, &len.to_string(), a.clone())?;
        len += 1;
    }
    // Generic objects don't auto-track length the way arrays do, so set it explicitly.
    set_throw(i, &ov, "length", Value::Num(len as f64))?;
    Ok(Value::Num(len as f64))
}

pub(crate) fn nf_array_pop(i: &mut Interp, this: Value, _args: &[Value]) -> Result<Value, Value> {
    let o = arr_to_object(i, &this)?;
    // Dense fast path (mirror of push's): take the last element straight off the entries
    // tail — no key strings, no hash lookups, and crucially NO shape reset, so the array's
    // inline caches survive a pop (stack-discipline arrays live on push/pop).
    if matches!(o.borrow().exotic, Exotic::Array) && i.ordinary_get_ptr(Rc::as_ptr(&o) as usize) {
        let mut b = o.borrow_mut();
        let len = match b.props.length_property() {
            Some(p) if !p.accessor() && p.writable() => match p.value() {
                Value::Num(n) if n.trunc() == n && (1.0..=u32::MAX as f64).contains(&n) => {
                    Some(n as u32)
                }
                _ => None,
            },
            _ => None,
        };
        if let Some(len) = len {
            if let Some(v) = b.props.pop_last_element(len - 1) {
                let s = b.props.slot_of("length").unwrap();
                b.props
                    .entry_at_mut(s)
                    .unwrap()
                    .1
                    .set_value(Value::Num((len - 1) as f64));
                return Ok(v);
            }
        }
    }
    let ov = Value::Obj(o.clone());
    // `pop` only touches the last index, so a huge array-like length is fine (use ToLength).
    let len = ab(i.to_length(&o))?;
    if len == 0 {
        set_throw(i, &ov, "length", Value::Num(0.0))?;
        return Ok(Value::Undefined);
    }
    let last = ab(i.get_member(&ov, &(len - 1).to_string()))?;
    delete_or_throw(i, &ov, &(len - 1).to_string())?;
    set_throw(i, &ov, "length", Value::Num((len - 1) as f64))?;
    Ok(last)
}

/// JIT-only ownership-transfer form of the one-argument dense `Array#push` case.
///
/// `Err(value)` means no mutation occurred and hands the argument back to the caller for the
/// exact generic builtin path. `Ok(length)` means the argument's ownership moved into the array.
pub(crate) fn jit_array_push_one(i: &mut Interp, o: &Gc, value: Value) -> Result<Value, Value> {
    if !matches!(o.borrow().exotic, Exotic::Array)
        || !o.borrow().extensible
        || !i.ordinary_get_ptr(Rc::as_ptr(o) as usize)
        || !i.array_append_unshadowed(o)
    {
        return Err(value);
    }
    let mut b = o.borrow_mut();
    let len = match b.props.length_property() {
        Some(p) if !p.accessor() && p.writable() => match p.value() {
            Value::Num(n) if n.trunc() == n && (0.0..u32::MAX as f64).contains(&n) => n as u32,
            _ => return Err(value),
        },
        _ => return Err(value),
    };
    match b.props.try_append_element(len, Property::plain(value)) {
        Ok(()) => {
            let next = len + 1;
            let slot = b.props.slot_of("length").unwrap();
            b.props
                .entry_at_mut(slot)
                .unwrap()
                .1
                .set_value(Value::Num(next as f64));
            Ok(Value::Num(next as f64))
        }
        Err(prop) => Err(prop.into_value()),
    }
}

/// JIT-only dense `Array#pop` form. `None` is a guard miss with no mutation.
pub(crate) fn jit_array_pop(i: &Interp, o: &Gc) -> Option<Value> {
    if !matches!(o.borrow().exotic, Exotic::Array) || !i.ordinary_get_ptr(Rc::as_ptr(o) as usize) {
        return None;
    }
    let mut b = o.borrow_mut();
    let len = match b.props.length_property() {
        Some(p) if !p.accessor() && p.writable() => match p.value() {
            Value::Num(n) if n.trunc() == n && (0.0..=u32::MAX as f64).contains(&n) => n as u32,
            _ => return None,
        },
        _ => return None,
    };
    if len == 0 {
        return Some(Value::Undefined);
    }
    let value = b.props.pop_last_element(len - 1)?;
    let slot = b.props.slot_of("length").unwrap();
    b.props
        .entry_at_mut(slot)
        .unwrap()
        .1
        .set_value(Value::Num((len - 1) as f64));
    Some(value)
}

pub(crate) fn nf_array_concat(i: &mut Interp, this: Value, args: &[Value]) -> Result<Value, Value> {
    // ToObject(this): a primitive receiver is boxed (and spread/appended as its wrapper).
    let recv = Value::Obj(arr_to_object(i, &this)?);
    let (result, fresh) = match custom_array_species(i, &recv, 0)? {
        Some(result) => (result, false),
        None => {
            if let Some(result) = concat_dense_arrays(i, &recv, args) {
                return Ok(result);
            }
            (i.make_array(Vec::new()), true)
        }
    };
    let mut n = 0u64;
    for v in std::iter::once(&recv).chain(args) {
        // IsConcatSpreadable: @@isConcatSpreadable if defined, else IsArray.
        let spreadable = if let Value::Obj(_) = v {
            let key = well_known_key(i, "isConcatSpreadable");
            let flag = match &key {
                Some(k) => ab(i.get_member(v, k))?,
                None => Value::Undefined,
            };
            match flag {
                Value::Undefined => json_is_array(i, v)?,
                other => i.to_boolean(&other),
            }
        } else {
            false
        };
        if spreadable {
            let len = ab(i.to_length(&match v {
                Value::Obj(o) => o.clone(),
                _ => unreachable!(),
            }))? as u64;
            if n + len > 9007199254740991 {
                return Err(i.make_error("TypeError", "concat result is too long"));
            }
            if fresh && n + len <= MAX_ARRAY_OP_LEN as u64 {
                if let Some(values) = own_array_values(i, v.as_obj().unwrap(), 0, len as usize) {
                    let mut out = result.as_obj().unwrap().borrow_mut();
                    if matches!(out.props.length_property().map(|p| p.value()), Some(Value::Num(x)) if x == n as f64)
                        && out.props.extend_packed_array(values).is_some()
                    {
                        n += len;
                        continue;
                    }
                }
            }
            for k in 0..len {
                let key = k.to_string();
                if ab(i.js_has_property(v, &key))? {
                    let elem = ab(i.get_member(v, &key))?;
                    cdp_or_throw(i, &result, &n.to_string(), elem)?;
                }
                n += 1; // increment for holes too, preserving their position
            }
        } else {
            if n >= 9007199254740991 {
                return Err(i.make_error("TypeError", "concat result is too long"));
            }
            cdp_or_throw(i, &result, &n.to_string(), v.clone())?;
            n += 1;
        }
    }
    set_length_throw(i, &result, n as f64)?;
    Ok(result)
}

pub(crate) fn nf_array_is_array(
    i: &mut Interp,
    _this: Value,
    args: &[Value],
) -> Result<Value, Value> {
    // IsArray unwraps Proxies: a proxy of an array is an array (a revoked proxy throws).
    // Only proxies require walking a target chain. Borrow the common
    // argument directly, leaving revoked proxies on the throwing path.
    let Some(Value::Obj(object)) = args.first() else {
        return Ok(Value::Bool(false));
    };
    if object.borrow().ic_plain.get() {
        return Ok(Value::Bool(matches!(object.borrow().exotic, Exotic::Array)));
    }
    let mut v = arg(args, 0);
    loop {
        match &v {
            Value::Obj(o) if matches!(o.borrow().exotic, Exotic::Array) => {
                return Ok(Value::Bool(true));
            }
            Value::Obj(_) => match proxy_pair(i, &v) {
                Some((_, Value::Null)) => {
                    return Err(i.make_error("TypeError", "proxy is revoked"));
                }
                Some((target, _)) => v = target,
                None => return Ok(Value::Bool(false)),
            },
            _ => return Ok(Value::Bool(false)),
        }
    }
}

fn install_array_rest(it: &mut Interp, ap: &Gc) {
    it.def_method(ap, "shift", 0, |i, this, _args| {
        let o = arr_to_object(i, &this)?;
        let ov = Value::Obj(o.clone());
        let len = ab(i.checked_array_len(&o))?;
        if len == 0 {
            set_throw(i, &ov, "length", Value::Num(0.0))?;
            return Ok(Value::Undefined);
        }
        if matches!(o.borrow().exotic, Exotic::Array) && i.ordinary_get_ptr(Rc::as_ptr(&o) as usize)
        {
            if let Some(first) = o.borrow_mut().props.shift_packed(len) {
                return Ok(first);
            }
        }
        let first = ab(i.get_member(&ov, "0"))?;
        for k in 1..len {
            let from = k.to_string();
            let to = (k - 1).to_string();
            if ab(i.js_has_property(&ov, &from))? {
                let v = ab(i.get_member(&ov, &from))?;
                set_throw(i, &ov, &to, v)?;
            } else {
                delete_or_throw(i, &ov, &to)?;
            }
        }
        delete_or_throw(i, &ov, &(len - 1).to_string())?;
        set_throw(i, &ov, "length", Value::Num((len - 1) as f64))?;
        Ok(first)
    });
    it.def_method(ap, "unshift", 1, |i, this, args| {
        let o = arr_to_object(i, &this)?;
        let ov = Value::Obj(o.clone());
        let len = ab(i.to_length(&o))? as u64;
        let n = args.len() as u64;
        if n > 0 {
            if len + n > 9007199254740991 {
                return Err(i.make_error("TypeError", "unshift result is too long"));
            }
            if len + n <= MAX_ARRAY_OP_LEN as u64
                && try_dense_splice(i, &o, len as usize, 0, 0, args)
            {
                return Ok(Value::Num((len + n) as f64));
            }
            for k in (0..len).rev() {
                let from = k.to_string();
                let to = (k + n).to_string();
                if ab(i.js_has_property(&ov, &from))? {
                    let v = ab(i.get_member(&ov, &from))?;
                    set_throw(i, &ov, &to, v)?;
                } else {
                    delete_or_throw(i, &ov, &to)?;
                }
            }
            for (idx, a) in args.iter().enumerate() {
                set_throw(i, &ov, &idx.to_string(), a.clone())?;
            }
        }
        set_throw(i, &ov, "length", Value::Num((len + n) as f64))?;
        Ok(Value::Num((len + n) as f64))
    });
    it.def_method(ap, "slice", 2, |i, this, args| {
        let o = arr_to_object(i, &this)?;
        // The total length may be near 2^53 for an array-like; only the copied span (end-start) is
        // bounded by the engine's materialization cap.
        let len = ab(i.to_length(&o))? as i64;
        let start = norm_index(ab(i.to_number(&arg(args, 0)))?, len);
        let end = match arg(args, 1) {
            Value::Undefined => len,
            v => norm_index(ab(i.to_number(&v))?, len),
        };
        let count = (end - start).max(0) as usize;
        let ov = Value::Obj(o.clone());
        let result = match custom_array_species(i, &ov, count)? {
            Some(result) => result,
            None => {
                // Argument coercion and species getters may have changed the
                // source. Validate live slots only after those calls return.
                // A hole-free numeric mirror proves ordinary own data reads.
                // Copy directly into packed slots, without per-index keys or
                // an intermediate Vec<Value>. Recheck after species lookup.
                if Interp::compact_builtin_arrays()
                    && count > 0
                    && count <= MAX_ARRAY_OP_LEN
                    && end <= u32::MAX as i64
                    && i.ordinary_get_ptr(Rc::as_ptr(&o) as usize)
                {
                    let b = o.borrow();
                    if b.ic_plain.get() && matches!(b.exotic, Exotic::Array) {
                        if let Some(nums) = b.props.numeric_prefix(end as usize) {
                            let values = nums[start as usize..].iter().copied().map(Value::Num);
                            return Ok(Value::Obj(Object::new_with_parts(
                                Some(i.array_proto.clone()),
                                Props::packed_builtin_array(values),
                                Exotic::Array,
                            )));
                        }
                    }
                }
                if let Some(values) = own_array_values(i, &o, start as usize, count) {
                    return Ok(i.make_array(values));
                }
                make_sparse_array(i, count)?
            }
        };
        let mut k = start;
        let mut to = 0usize;
        while k < end {
            let key = k.to_string();
            // Preserve holes: only copy indices the source actually has (HasProperty).
            if ab(i.js_has_property(&ov, &key))? {
                let v = ab(i.get_member(&ov, &key))?;
                cdp_or_throw(i, &result, &to.to_string(), v)?;
            }
            k += 1;
            to += 1;
        }
        set_length_throw(i, &result, to as f64)?;
        Ok(result)
    });
    it.def_method(ap, "indexOf", 1, |i, this, args| {
        let o = arr_to_object(i, &this)?;
        let len = ab(i.to_length(&o))?;
        if len == 0 {
            // The length check precedes the fromIndex coercion.
            return Ok(Value::Num(-1.0));
        }
        let target = arg(args, 0);
        let from = match arg(args, 1) {
            Value::Undefined => 0usize,
            v => {
                let n = ab(i.to_number(&v))?;
                if n == f64::INFINITY {
                    return Ok(Value::Num(-1.0));
                }
                let n = if n.is_nan() { 0.0 } else { n.trunc() };
                if n >= 0.0 {
                    n as usize
                } else {
                    (len as f64 + n).max(0.0) as usize
                }
            }
        };
        #[cfg(lumen_jit)]
        if direct_search_array(i, &o) {
            if let Some(hit) =
                crate::bytecode::array_search::numeric_index(&o, &target, from, len, false)
            {
                return Ok(Value::Num(hit.map_or(-1.0, |k| k as f64)));
            }
        }
        let ov = Value::Obj(o.clone());
        for k in from..len {
            if !ab(i.js_has_property(&ov, &k.to_string()))? {
                continue; // indexOf skips holes
            }
            let v = ab(i.get_member(&ov, &k.to_string()))?;
            if i.strict_equals(&v, &target) {
                return Ok(Value::Num(k as f64));
            }
        }
        Ok(Value::Num(-1.0))
    });
    it.def_method(ap, "includes", 1, |i, this, args| {
        let o = arr_to_object(i, &this)?;
        let len = ab(i.to_length(&o))? as i64;
        if len == 0 {
            // The length check precedes the fromIndex coercion.
            return Ok(Value::Bool(false));
        }
        let target = arg(args, 0);
        let mut k = match arg(args, 1) {
            Value::Undefined => 0i64,
            v => {
                let n = ab(i.to_number(&v))?;
                if n == f64::INFINITY {
                    return Ok(Value::Bool(false));
                }
                // Truncate before the sign check: -0.5 is 0, not an offset from the end.
                let n = n.trunc();
                if n == f64::NEG_INFINITY || n.is_nan() {
                    0
                } else if n >= 0.0 {
                    n as i64
                } else {
                    (len + n as i64).max(0)
                }
            }
        };
        let ov = Value::Obj(o.clone());
        let direct = direct_search_array(i, &o);
        #[cfg(lumen_jit)]
        if direct {
            if let Some(hit) = crate::bytecode::array_search::numeric_index(
                &o,
                &target,
                k as usize,
                len as usize,
                true,
            ) {
                return Ok(Value::Bool(hit.is_some()));
            }
        }
        while k < len {
            let v = match direct.then(|| own_search_element(&o, k as usize)).flatten() {
                Some(v) => v,
                None => ab(i.get_member(&ov, &k.to_string()))?,
            };
            if same_value_zero(&v, &target) {
                return Ok(Value::Bool(true));
            }
            k += 1;
        }
        Ok(Value::Bool(false))
    });
    it.def_method(ap, "join", 1, nf_array_join);
    it.def_method(ap, "concat", 1, nf_array_concat);
    it.def_method(ap, "forEach", 1, |i, this, args| {
        let o = arr_to_object(i, &this)?;
        let len = ab(i.to_length(&o))?;
        let cb = arg(args, 0);
        if !cb.is_callable() {
            return Err(i.make_error(
                "TypeError",
                "Array.prototype.forEach callback is not callable",
            ));
        }
        let cb_this = arg(args, 1);
        let ov = Value::Obj(o.clone());
        for k in 0..len {
            if !ab(i.js_has_property(&ov, &k.to_string()))? {
                continue; // skip array holes
            }
            let v = ab(i.get_member(&ov, &k.to_string()))?;
            ab(i.call(
                cb.clone(),
                cb_this.clone(),
                &[v, Value::Num(k as f64), ov.clone()],
            ))?;
        }
        Ok(Value::Undefined)
    });
    it.def_method(ap, "map", 1, |i, this, args| {
        let o = arr_to_object(i, &this)?;
        let len = ab(i.to_length(&o))?;
        let cb = arg(args, 0);
        if !cb.is_callable() {
            return Err(i.make_error("TypeError", "Array.prototype.map callback is not callable"));
        }
        let cb_this = arg(args, 1);
        let ov = Value::Obj(o.clone());
        let (result, fresh) = array_species_result(i, &this, len)?;
        let direct = matches!(o.borrow().exotic, Exotic::Array)
            && i.ordinary_get_ptr(Rc::as_ptr(&o) as usize);
        let mut dense = fresh;
        let unary = i.unary_map_arrow(&cb);
        if !unary && fresh && direct {
            if let Some(mapped) = crate::bytecode::promise_arrow::map(i, &cb, &o, len, &result) {
                return ab(mapped);
            }
        }
        if unary && fresh && direct {
            if let Some(mapped) = crate::bytecode::map_literal::run(i, &cb, &o, len, &result) {
                return ab(mapped);
            }
        }
        for k in 0..len {
            // The callback can change later elements. Read just this own data
            // slot and release the borrow before running any user code.
            let own = if direct {
                o.borrow()
                    .props
                    .get_index(k as u32)
                    .filter(|p| !p.accessor())
                    .map(Property::value)
            } else {
                None
            };
            let v = match own {
                Some(v) => v,
                None => {
                    let key = k.to_string();
                    if !ab(i.js_has_property(&ov, &key))? {
                        dense = false;
                        continue;
                    }
                    ab(i.get_member(&ov, &key))?
                }
            };
            let mapped = if unary {
                ab(i.call_unary_map_arrow(&cb, v))?
            } else {
                ab(i.call(
                    cb.clone(),
                    cb_this.clone(),
                    &[v, Value::Num(k as f64), ov.clone()],
                ))?
            };
            // Only an unexposed ArrayCreate result with no skipped indices
            // can append directly. Its final length was installed up front.
            if dense {
                let mut out = result.as_obj().unwrap().borrow_mut();
                if k == 0 {
                    // Bound speculative storage for sparse or very long inputs.
                    out.props
                        .reserve_dense_exact(len.min(4096), matches!(mapped, Value::Num(_)));
                }
                out.props.push_dense(Property::plain(mapped));
            } else {
                json_create_data_prop_or_throw(i, &result, &k.to_string(), mapped)?;
            }
        }
        Ok(result)
    });
    it.def_method(ap, "filter", 1, |i, this, args| {
        let o = arr_to_object(i, &this)?;
        let len = ab(i.to_length(&o))?;
        let cb = arg(args, 0);
        if !cb.is_callable() {
            return Err(i.make_error(
                "TypeError",
                "Array.prototype.filter callback is not callable",
            ));
        }
        let cb_this = arg(args, 1);
        let ov = Value::Obj(o.clone());
        let result = array_species_create(i, &this, 0)?;
        let mut to = 0usize;
        for k in 0..len {
            if !ab(i.js_has_property(&ov, &k.to_string()))? {
                continue;
            }
            let v = ab(i.get_member(&ov, &k.to_string()))?;
            let keep = ab(i.call(
                cb.clone(),
                cb_this.clone(),
                &[v.clone(), Value::Num(k as f64), ov.clone()],
            ))?;
            if i.to_boolean(&keep) {
                json_create_data_prop_or_throw(i, &result, &to.to_string(), v)?;
                to += 1;
            }
        }
        Ok(result)
    });
    it.def_method(ap, "reduce", 1, |i, this, args| {
        let o = arr_to_object(i, &this)?;
        let len = ab(i.to_length(&o))?;
        let cb = arg(args, 0);
        if !cb.is_callable() {
            return Err(i.make_error(
                "TypeError",
                "Array.prototype.reduce callback is not callable",
            ));
        }
        #[cfg(lumen_jit)]
        if let Some(sum) = crate::bytecode::array_fold::dense_sum(i, &o, len, args) {
            return Ok(Value::Num(sum));
        }
        let ov = Value::Obj(o.clone());
        let mut k = 0;
        let mut acc;
        if args.len() >= 2 {
            acc = arg(args, 1);
        } else {
            // Seed with the first present element (holes are skipped).
            loop {
                if k >= len {
                    return Err(
                        i.make_error("TypeError", "Reduce of empty array with no initial value")
                    );
                }
                if ab(i.js_has_property(&ov, &k.to_string()))? {
                    acc = ab(i.get_member(&ov, &k.to_string()))?;
                    k += 1;
                    break;
                }
                k += 1;
            }
        }
        while k < len {
            if ab(i.js_has_property(&ov, &k.to_string()))? {
                let v = ab(i.get_member(&ov, &k.to_string()))?;
                acc = ab(i.call(
                    cb.clone(),
                    Value::Undefined,
                    &[acc, v, Value::Num(k as f64), ov.clone()],
                ))?;
            }
            k += 1;
        }
        Ok(acc)
    });
    it.def_method(ap, "reverse", 0, |i, this, _args| {
        let o = arr_to_object(i, &this)?;
        let ov = Value::Obj(o.clone());
        let len = ab(i.to_length(&o))?;
        for k in 0..len / 2 {
            let lower = k.to_string();
            let upper = (len - 1 - k).to_string();
            // HasProperty/Get the two ends, then swap — preserving holes (a hole moves as a
            // DeletePropertyOrThrow).
            let lower_val = if ab(i.js_has_property(&ov, &lower))? {
                Some(ab(i.get_member(&ov, &lower))?)
            } else {
                None
            };
            let upper_val = if ab(i.js_has_property(&ov, &upper))? {
                Some(ab(i.get_member(&ov, &upper))?)
            } else {
                None
            };
            match (lower_val, upper_val) {
                (Some(lv), Some(uv)) => {
                    set_throw(i, &ov, &lower, uv)?;
                    set_throw(i, &ov, &upper, lv)?;
                }
                (None, Some(uv)) => {
                    set_throw(i, &ov, &lower, uv)?;
                    delete_or_throw(i, &ov, &upper)?;
                }
                (Some(lv), None) => {
                    delete_or_throw(i, &ov, &lower)?;
                    set_throw(i, &ov, &upper, lv)?;
                }
                (None, None) => {}
            }
        }
        Ok(ov)
    });
    it.def_method(ap, "toString", 0, |i, this, _args| {
        let ov = Value::Obj(arr_to_object(i, &this)?);
        let join = ab(i.get_member(&ov, "join"))?;
        if join.is_callable() {
            ab(i.call(join, ov, &[]))
        } else {
            // Fall back to the %Object.prototype.toString% INTRINSIC semantics (the live
            // Object.prototype.toString may have been deleted or replaced). IsArray pierces
            // proxies (and throws on a revoked one).
            let builtin = if json_is_array(i, &ov)? {
                "Array"
            } else {
                builtin_tag(i, &ov)
            };
            let tag = match to_string_tag_key(i) {
                Some(key) => match ab(i.get_member(&ov, &key))? {
                    Value::Str(s) => s.to_string(),
                    _ => builtin.to_string(),
                },
                None => builtin.to_string(),
            };
            Ok(Value::str(format!("[object {tag}]")))
        }
    });
    it.def_method(ap, "toLocaleString", 0, |i, this, args| {
        let o = arr_to_object(i, &this)?;
        let ov = Value::Obj(o.clone());
        let len = ab(i.checked_array_len(&o))?;
        join_acyclic(i, &o, |i| {
            let mut out = String::new();
            for k in 0..len {
                if k > 0 {
                    out.push(',');
                }
                let el = ab(i.get_member(&ov, &k.to_string()))?;
                if !matches!(el, Value::Undefined | Value::Null) {
                    // ToString(? Invoke(element, "toLocaleString", « locales, options »)).
                    let tls = ab(i.get_member(&el, "toLocaleString"))?;
                    if !tls.is_callable() {
                        return Err(i.make_error("TypeError", "toLocaleString is not a function"));
                    }
                    let s = ab(i.call(tls, el, &[arg(args, 0), arg(args, 1)]))?;
                    out.push_str(&ab(i.to_string(&s))?);
                }
            }
            Ok(Value::from_string(out))
        })
    });
    it.def_method(ap, "at", 1, |i, this, args| {
        let o = arr_to_object(i, &this)?;
        // Relative indexing only reads one property, even when length exceeds host storage.
        let len = ab(i.to_length_number(&o))? as i64;
        let mut idx = ab(i.to_number(&arg(args, 0)))? as i64;
        if idx < 0 {
            idx += len;
        }
        if idx < 0 || idx >= len {
            return Ok(Value::Undefined);
        }
        ab(i.get_member(&Value::Obj(o.clone()), &idx.to_string()))
    });
    it.def_method(ap, "find", 1, |i, this, args| {
        array_find(i, this, args, true, false)
    });
    it.def_method(ap, "findIndex", 1, |i, this, args| {
        array_find(i, this, args, false, false)
    });
    it.def_method(ap, "findLast", 1, |i, this, args| {
        array_find(i, this, args, true, true)
    });
    it.def_method(ap, "findLastIndex", 1, |i, this, args| {
        array_find(i, this, args, false, true)
    });
    it.def_method(ap, "some", 1, |i, this, args| {
        array_some_every(i, this, args, false)
    });
    it.def_method(ap, "every", 1, |i, this, args| {
        array_some_every(i, this, args, true)
    });
    it.def_method(ap, "fill", 1, |i, this, args| {
        let o = arr_to_object(i, &this)?;
        let len = ab(i.to_length(&o))? as i64;
        let v = arg(args, 0);
        let start = norm_index(ab(i.to_number(&arg(args, 1)))?, len);
        let end = match arg(args, 2) {
            Value::Undefined => len,
            x => norm_index(ab(i.to_number(&x))?, len),
        };
        // A real Array's filled span is bounded by the engine cap (it materializes one property
        // per index); a generic array-like iterates lazily — its accessors typically throw or
        // the per-op caps stop runaway growth.
        if matches!(o.borrow().exotic, Exotic::Array)
            && (end - start).max(0) as usize > MAX_ARRAY_OP_LEN
        {
            return Err(i.make_error("RangeError", "array length exceeds engine limit"));
        }
        let ov = Value::Obj(o.clone());
        for k in start..end {
            set_throw(i, &ov, &k.to_string(), v.clone())?;
        }
        Ok(ov)
    });
    it.def_method(ap, "lastIndexOf", 1, |i, this, args| {
        let o = arr_to_object(i, &this)?;
        let len = ab(i.to_length(&o))? as i64;
        if len == 0 {
            return Ok(Value::Num(-1.0));
        }
        let target = arg(args, 0);
        // fromIndex (default len-1): the highest index to search from, going backward.
        let mut k = if args.len() > 1 {
            let n = ab(i.to_number(&arg(args, 1)))?;
            if n == f64::NEG_INFINITY {
                return Ok(Value::Num(-1.0));
            }
            let n = if n.is_nan() { 0 } else { n.trunc() as i64 };
            if n >= 0 {
                n.min(len - 1)
            } else {
                len + n
            }
        } else {
            len - 1
        };
        let ov = Value::Obj(o.clone());
        while k >= 0 {
            if ab(i.js_has_property(&ov, &k.to_string()))? {
                let v = ab(i.get_member(&ov, &k.to_string()))?;
                if i.strict_equals(&v, &target) {
                    return Ok(Value::Num(k as f64));
                }
            }
            k -= 1;
        }
        Ok(Value::Num(-1.0))
    });
    it.def_method(ap, "flat", 0, |i, this, args| {
        let o = arr_to_object(i, &this)?;
        let source_len = ab(i.to_length(&o))?;
        // ToIntegerOrInfinity(depth); undefined defaults to 1.
        let depth = match arg(args, 0) {
            Value::Undefined => 1i64,
            v => {
                let n = ab(i.to_number(&v))?;
                if n.is_nan() || n <= 0.0 {
                    0
                } else if n == f64::INFINITY {
                    i64::MAX
                } else {
                    n as i64
                }
            }
        };
        let a = array_species_create(i, &this, 0)?;
        let ov = Value::Obj(o.clone());
        flatten_into(i, &a, &ov, source_len, 0, depth, None, &Value::Undefined)?;
        Ok(a)
    });
    it.def_method(ap, "flatMap", 1, |i, this, args| {
        let o = arr_to_object(i, &this)?;
        let len = ab(i.to_length(&o))?;
        let cb = arg(args, 0);
        if !cb.is_callable() {
            return Err(i.make_error(
                "TypeError",
                "Array.prototype.flatMap mapper is not callable",
            ));
        }
        let cb_this = arg(args, 1);
        let a = array_species_create(i, &this, 0)?;
        let ov = Value::Obj(o.clone());
        flatten_into(i, &a, &ov, len, 0, 1, Some(&cb), &cb_this)?;
        Ok(a)
    });
    it.def_method(ap, "splice", 2, array_splice);
    it.def_method(ap, "sort", 1, |i, this, args| {
        let cmp = arg(args, 0);
        if !matches!(cmp, Value::Undefined) && !cmp.is_callable() {
            return Err(i.make_error(
                "TypeError",
                "the comparator must be a function or undefined",
            ));
        }
        let o = arr_to_object(i, &this)?;
        let len = ab(i.checked_array_len(&o))?;
        if len <= 1 {
            return Ok(Value::Obj(o));
        }
        // SortIndexedProperties: read only the present indices (holes are skipped, not read).
        let mut items = Vec::new();
        for k in 0..len {
            if ab(i.js_has_property(&this, &k.to_string()))? {
                items.push(ab(i.get_member(&this, &k.to_string()))?);
            }
        }
        let item_count = items.len();
        merge_sort(i, &mut items, &cmp)?;
        let ov = Value::Obj(o);
        // Set(O, k, v, true): a failed write (non-writable element) always throws.
        for (k, v) in items.into_iter().enumerate() {
            let ok = ab(i.set_member_recv(&ov, &k.to_string(), v, ov.clone()))?;
            if !ok {
                return Err(i.make_error(
                    "TypeError",
                    format!("cannot assign to read-only element {k}"),
                ));
            }
        }
        // Vacated trailing indices (originally holes, or beyond the present count) are deleted
        // in ascending order through [[Delete]] (a proxy's deleteProperty trap observes each).
        for k in item_count..len {
            delete_or_throw(i, &ov, &k.to_string())?;
        }
        Ok(ov)
    });
    // ----- change-array-by-copy (return a new Array, leave the receiver untouched) -----
    it.def_method(ap, "toReversed", 0, |i, this, _| {
        let o = arr_to_object(i, &this)?;
        let ov = Value::Obj(o.clone());
        let len = ab(i.checked_array_len(&o))?;
        // Elements are read from the end down (from = len - k - 1) into ascending targets.
        let mut items = Vec::with_capacity(len);
        for k in 0..len {
            items.push(ab(i.get_member(&ov, &(len - k - 1).to_string()))?);
        }
        Ok(i.make_array(items))
    });
    it.def_method(ap, "toSorted", 1, |i, this, args| {
        // The comparator is validated before the receiver is read.
        let cmp = arg(args, 0);
        if !matches!(cmp, Value::Undefined) && !cmp.is_callable() {
            return Err(i.make_error("TypeError", "comparator is not callable"));
        }
        let o = arr_to_object(i, &this)?;
        let ov = Value::Obj(o.clone());
        let len = ab(i.checked_array_len(&o))?;
        let mut items = Vec::with_capacity(len);
        for k in 0..len {
            items.push(ab(i.get_member(&ov, &k.to_string()))?);
        }
        merge_sort(i, &mut items, &cmp)?;
        Ok(i.make_array(items))
    });
    it.def_method(ap, "with", 2, |i, this, args| {
        let o = arr_to_object(i, &this)?;
        let ov = Value::Obj(o.clone());
        let len = ab(i.checked_array_len(&o))? as i64;
        // ToIntegerOrInfinity truncates first (so -0.5 → 0), then negatives count from the end.
        let rel = ab(i.to_number(&arg(args, 0)))?;
        let rel = if rel.is_nan() { 0.0 } else { rel.trunc() };
        let idx = if rel < 0.0 {
            len + rel as i64
        } else {
            rel as i64
        };
        if idx < 0 || idx >= len {
            return Err(i.make_error("RangeError", "invalid index"));
        }
        // The replaced index is never read.
        let mut items = Vec::with_capacity(len as usize);
        for k in 0..len {
            if k == idx {
                items.push(arg(args, 1));
            } else {
                items.push(ab(i.get_member(&ov, &k.to_string()))?);
            }
        }
        Ok(i.make_array(items))
    });
    it.def_method(ap, "toSpliced", 2, |i, this, args| {
        let o = arr_to_object(i, &this)?;
        let ov = Value::Obj(o.clone());
        let len = ab(i.to_length(&o))? as u64;
        let start = norm_index(ab(i.to_number(&arg(args, 0)))?, len as i64) as u64;
        // No start → skip 0; start but no deleteCount → delete through the end.
        let del = if args.is_empty() {
            0
        } else if args.len() < 2 {
            len - start
        } else {
            let d = ab(i.to_number(&arg(args, 1)))?;
            let d = if d.is_nan() { 0.0 } else { d.trunc().max(0.0) };
            (d.min((len - start) as f64)) as u64
        };
        let inserts: Vec<Value> = args.iter().skip(2).cloned().collect();
        let new_len = len - del + inserts.len() as u64;
        if new_len > 9007199254740991 {
            return Err(i.make_error("TypeError", "toSpliced result is too long"));
        }
        if new_len as usize > MAX_ARRAY_OP_LEN {
            return Err(i.make_error("RangeError", "array length exceeds engine limit"));
        }
        // The discarded span is never read.
        let mut items = Vec::with_capacity(new_len as usize);
        for k in 0..start {
            items.push(ab(i.get_member(&ov, &k.to_string()))?);
        }
        items.extend(inserts);
        for k in (start + del)..len {
            items.push(ab(i.get_member(&ov, &k.to_string()))?);
        }
        Ok(i.make_array(items))
    });
    it.def_method(ap, "reduceRight", 1, |i, this, args| {
        let o = arr_to_object(i, &this)?;
        let len = ab(i.to_length(&o))?;
        let cb = arg(args, 0);
        if !cb.is_callable() {
            return Err(i.make_error(
                "TypeError",
                "Array.prototype.reduceRight callback is not callable",
            ));
        }
        let ov = Value::Obj(o.clone());
        let mut acc;
        let mut k = len as i64 - 1;
        if args.len() >= 2 {
            acc = arg(args, 1);
        } else {
            // Seed with the last present element (holes are skipped).
            loop {
                if k < 0 {
                    return Err(
                        i.make_error("TypeError", "Reduce of empty array with no initial value")
                    );
                }
                if ab(i.js_has_property(&ov, &k.to_string()))? {
                    acc = ab(i.get_member(&ov, &k.to_string()))?;
                    k -= 1;
                    break;
                }
                k -= 1;
            }
        }
        while k >= 0 {
            if ab(i.js_has_property(&ov, &k.to_string()))? {
                let v = ab(i.get_member(&ov, &k.to_string()))?;
                acc = ab(i.call(
                    cb.clone(),
                    Value::Undefined,
                    &[acc, v, Value::Num(k as f64), ov.clone()],
                ))?;
            }
            k -= 1;
        }
        Ok(acc)
    });
    it.def_method(ap, "copyWithin", 2, |i, this, args| {
        let o = arr_to_object(i, &this)?;
        let ov = Value::Obj(o.clone());
        let len = ab(i.to_length(&o))? as i64;
        let target = norm_index(ab(i.to_number(&arg(args, 0)))?, len);
        let start = norm_index(ab(i.to_number(&arg(args, 1)))?, len);
        let end = match arg(args, 2) {
            Value::Undefined => len,
            v => norm_index(ab(i.to_number(&v))?, len),
        };
        // Copy element by element (backwards when the ranges overlap that way), with live
        // HasProperty/Get/Set and DeletePropertyOrThrow for source holes.
        let mut count = (end - start).min(len - target).max(0);
        let (mut from, mut to, dir) = if start < target && target < start + count {
            (start + count - 1, target + count - 1, -1i64)
        } else {
            (start, target, 1i64)
        };
        while count > 0 {
            let fk = from.to_string();
            let tk = to.to_string();
            if ab(i.js_has_property(&ov, &fk))? {
                let v = ab(i.get_member(&ov, &fk))?;
                set_throw(i, &ov, &tk, v)?;
            } else {
                delete_or_throw(i, &ov, &tk)?;
            }
            from += dir;
            to += dir;
            count -= 1;
        }
        Ok(ov)
    });
    it.def_method(ap, "values", 0, |i, this, _| {
        arr_require_coercible(i, &this)?;
        Ok(make_array_iterator(i, this, 0))
    });
    it.def_method(ap, "keys", 0, |i, this, _| {
        arr_require_coercible(i, &this)?;
        Ok(make_array_iterator(i, this, 1))
    });
    it.def_method(ap, "entries", 0, |i, this, _| {
        arr_require_coercible(i, &this)?;
        Ok(make_array_iterator(i, this, 2))
    });
    // `arr[Symbol.iterator]` is `Array.prototype.values`.
    if let Some(sym) = it.iterator_sym.clone() {
        let values_fn = ap.borrow().props.get("values").map(|p| p.value()).unwrap();
        if let Value::Obj(ref values_obj) = values_fn {
            it.extra_protos.insert("%ArrayValues%", values_obj.clone());
        }
        crate::bytecode::array_destructure::remember_values(it, &values_fn);
        ap.borrow_mut()
            .props
            .insert(Interp::sym_key(&sym), Property::builtin(values_fn));
    }

    let ctor = it.make_native("Array", 1, nf_array_ctor);
    ctor.borrow_mut().props.insert(
        "prototype",
        Property::data(Value::Obj(ap.clone()), false, false, false),
    );
    ap.borrow_mut()
        .props
        .insert("constructor", Property::builtin(Value::Obj(ctor.clone())));
    it.def_method(&ctor, "isArray", 1, nf_array_is_array);
    it.def_method(&ctor, "of", 0, |i, this, args| {
        // If `this` is a constructor, build the result via `new this(len)`; else a plain Array.
        let len = args.len();
        let arr = if is_constructor_value(&this) {
            ab(i.construct(this.clone(), &[Value::Num(len as f64)]))?
        } else {
            i.make_array(Vec::new())
        };
        for (k, v) in args.iter().enumerate() {
            cdp_or_throw(i, &arr, &k.to_string(), v.clone())?;
        }
        set_length_throw(i, &arr, len as f64)?;
        Ok(arr)
    });
    it.def_method(&ctor, "from", 1, |i, this, args| {
        let source = arg(args, 0);
        let mapfn = arg(args, 1);
        let this_arg = arg(args, 2);
        if !matches!(mapfn, Value::Undefined) && !mapfn.is_callable() {
            return Err(i.make_error("TypeError", "Array.from: mapFn is not callable"));
        }
        // GetMethod(items, @@iterator): a throwing getter propagates; non-callable non-nullish
        // is a TypeError.
        let iter_method = match well_known_key(i, "iterator") {
            Some(k) if !matches!(source, Value::Undefined | Value::Null) => {
                ab(i.get_member(&source, &k))?
            }
            _ => Value::Undefined,
        };
        if !matches!(iter_method, Value::Undefined | Value::Null) && !iter_method.is_callable() {
            return Err(i.make_error("TypeError", "@@iterator is not callable"));
        }
        let use_ctor = i.value_is_constructor(&this);
        if iter_method.is_callable() {
            // Iterator path: the target is constructed BEFORE iteration (constructor errors
            // propagate as-is), then elements are defined one at a time; a map/define failure
            // closes the iterator.
            let arr = if use_ctor {
                ab(i.construct(this, &[]))?
            } else {
                i.make_array(Vec::new())
            };
            let iter = ab(i.call(iter_method, source.clone(), &[]))?;
            let next = ab(i.get_member(&iter, "next"))?;
            let mut k = 0u64;
            loop {
                let res = ab(i.call(next.clone(), iter.clone(), &[]))?;
                if !matches!(res, Value::Obj(_)) {
                    return Err(i.make_error("TypeError", "iterator result is not an object"));
                }
                let done = ab(i.get_member(&res, "done"))?;
                if i.to_boolean(&done) {
                    break;
                }
                let raw = ab(i.get_member(&res, "value"))?;
                let step = (|i: &mut Interp| -> Result<(), Value> {
                    let v = if mapfn.is_callable() {
                        ab(i.call(
                            mapfn.clone(),
                            this_arg.clone(),
                            &[raw, Value::Num(k as f64)],
                        ))?
                    } else {
                        raw
                    };
                    cdp_or_throw(i, &arr, &k.to_string(), v)
                })(i);
                if let Err(e) = step {
                    i.iterator_close(&iter);
                    return Err(e);
                }
                k += 1;
            }
            set_length_throw(i, &arr, k as f64)?;
            return Ok(arr);
        }
        // Array-like path: ToObject, read length, construct with «len», then per-index Get
        // (lazily, so mutations during mapping are observed).
        let o = to_object_arg(i, source.clone(), "Array.from")?;
        let ov = Value::Obj(o.clone());
        let len = ab(i.to_length(&o))?;
        let arr = if use_ctor {
            ab(i.construct(this, &[Value::Num(len as f64)]))?
        } else {
            if len as u64 > 4294967295 {
                return Err(i.make_error("RangeError", "invalid array length"));
            }
            i.make_array(Vec::new())
        };
        for k in 0..len {
            let raw = ab(i.get_member(&ov, &k.to_string()))?;
            let v = if mapfn.is_callable() {
                ab(i.call(
                    mapfn.clone(),
                    this_arg.clone(),
                    &[raw, Value::Num(k as f64)],
                ))?
            } else {
                raw
            };
            cdp_or_throw(i, &arr, &k.to_string(), v)?;
        }
        set_length_throw(i, &arr, len as f64)?;
        Ok(arr)
    });
    it.def_method(&ctor, "fromAsync", 1, array_from_async);
    install_species(it, &ctor);
    set_builtin(&it.global, "Array", Value::Obj(ctor));
}

pub(crate) fn nf_array_ctor(i: &mut Interp, _this: Value, args: &[Value]) -> Result<Value, Value> {
    // GetPrototypeFromConstructor precedes the single-number length check. A
    // throwing prototype getter takes precedence over an invalid array length.
    let proto = match i.new_target.clone() {
        nt @ Value::Obj(_) if i.constructing => match ab(i.get_member(&nt, "prototype"))? {
            Value::Obj(p) => Some(p),
            _ => ctor_realm_proto(i, &nt, "Array")?,
        },
        _ => None,
    };
    let a = if args.len() == 1 && matches!(args[0], Value::Num(_)) {
        // `new Array(len)` sets length without materializing elements; the length setter
        // validates that it is a valid uint32 (else RangeError: Invalid array length).
        let a = i.make_array(Vec::new());
        ab(i.set_member(&a, "length", args[0].clone()))?;
        #[cfg(all(
            target_arch = "aarch64",
            any(target_os = "macos", target_os = "linux", target_os = "windows")
        ))]
        if let (Value::Obj(o), Value::Num(n)) = (&a, &args[0]) {
            // Tiny fixed-length work arrays are commonly filled immediately. Keyless Empty
            // slots preserve hole semantics while avoiding four separate key/entry
            // allocations for cases such as `new Array(4)`.
            o.borrow_mut().props.reserve_small_holes(*n as usize);
        }
        a
    } else {
        i.make_array(args.to_vec())
    };
    if let (Value::Obj(o), Some(p)) = (&a, proto) {
        if !Rc::ptr_eq(&p, &i.array_proto) {
            o.borrow_mut().proto = Some(p);
        }
    }
    Ok(a)
}

fn direct_search_array(i: &Interp, o: &Gc) -> bool {
    matches!(o.borrow().exotic, Exotic::Array) && i.ordinary_get_ptr(Rc::as_ptr(o) as usize)
}

fn own_search_element(o: &Gc, k: usize) -> Option<Value> {
    o.borrow()
        .props
        .get_index(u32::try_from(k).ok()?)
        .filter(|p| !p.accessor())
        .map(Property::value)
}

fn array_find(
    i: &mut Interp,
    this: Value,
    args: &[Value],
    want_value: bool,
    from_last: bool,
) -> Result<Value, Value> {
    let o = arr_to_object(i, &this)?;
    let ov = Value::Obj(o.clone());
    let len = ab(i.to_length(&o))?;
    let cb = arg(args, 0);
    if !cb.is_callable() {
        return Err(i.make_error("TypeError", "predicate is not callable"));
    }
    let cb_this = arg(args, 1);
    let direct = direct_search_array(i, &o);
    let unary = i.unary_map_arrow(&cb);
    if direct && unary {
        if let Some(hit) = crate::bytecode::array_search::search(i, &o, &cb, len, from_last, false)
        {
            return Ok(match hit {
                Some((_, v)) if want_value => v,
                Some((k, _)) => Value::Num(k as f64),
                None if want_value => Value::Undefined,
                None => Value::Num(-1.0),
            });
        }
    }
    for step in 0..len {
        let k = if from_last { len - 1 - step } else { step };
        let v = match direct.then(|| own_search_element(&o, k)).flatten() {
            Some(v) => v,
            None => ab(i.get_member(&ov, &k.to_string()))?,
        };
        let r = if unary {
            ab(i.call_unary_map_arrow(&cb, v.clone()))?
        } else {
            ab(i.call(
                cb.clone(),
                cb_this.clone(),
                &[v.clone(), Value::Num(k as f64), ov.clone()],
            ))?
        };
        if i.to_boolean(&r) {
            return Ok(if want_value { v } else { Value::Num(k as f64) });
        }
    }
    Ok(if want_value {
        Value::Undefined
    } else {
        Value::Num(-1.0)
    })
}

fn array_some_every(
    i: &mut Interp,
    this: Value,
    args: &[Value],
    every: bool,
) -> Result<Value, Value> {
    let o = arr_to_object(i, &this)?;
    let len = ab(i.to_length(&o))?;
    let cb = arg(args, 0);
    if !cb.is_callable() {
        return Err(i.make_error("TypeError", "predicate is not callable"));
    }
    let cb_this = arg(args, 1);
    let ov = Value::Obj(o.clone());
    let direct = direct_search_array(i, &o);
    let unary = i.unary_map_arrow(&cb);
    if direct && unary {
        if let Some(hit) = crate::bytecode::array_search::search(i, &o, &cb, len, false, every) {
            return Ok(Value::Bool(hit.is_some() != every));
        }
    }
    for k in 0..len {
        let v = match direct.then(|| own_search_element(&o, k)).flatten() {
            Some(v) => v,
            None => {
                let key = k.to_string();
                if !ab(i.js_has_property(&ov, &key))? {
                    continue;
                }
                ab(i.get_member(&ov, &key))?
            }
        };
        let r = if unary {
            ab(i.call_unary_map_arrow(&cb, v))?
        } else {
            ab(i.call(
                cb.clone(),
                cb_this.clone(),
                &[v, Value::Num(k as f64), ov.clone()],
            ))?
        };
        let b = i.to_boolean(&r);
        if every && !b {
            return Ok(Value::Bool(false));
        }
        if !every && b {
            return Ok(Value::Bool(true));
        }
    }
    Ok(Value::Bool(every))
}

/// FlattenIntoArray: write `source`'s (mapped, one-level-per-depth flattened) elements onto
/// `target` starting at `start`, via CreateDataPropertyOrThrow. Returns the next target index.
#[allow(clippy::too_many_arguments)]
fn flatten_into(
    i: &mut Interp,
    target: &Value,
    source: &Value,
    source_len: usize,
    start: usize,
    depth: i64,
    mapper: Option<&Value>,
    mapper_this: &Value,
) -> Result<usize, Value> {
    let mut target_index = start;
    for k in 0..source_len {
        if !ab(i.js_has_property(source, &k.to_string()))? {
            continue; // FlattenIntoArray skips holes
        }
        let mut element = ab(i.get_member(source, &k.to_string()))?;
        if let Some(m) = mapper {
            element = ab(i.call(
                m.clone(),
                mapper_this.clone(),
                &[element, Value::Num(k as f64), source.clone()],
            ))?;
        }
        if depth > 0 && json_is_array(i, &element)? {
            let len_val = ab(i.get_member(&element, "length"))?;
            let el_len = to_length_val(i, &len_val)?;
            target_index = flatten_into(
                i,
                target,
                &element,
                el_len,
                target_index,
                depth - 1,
                None,
                &Value::Undefined,
            )?;
        } else {
            // Compared as u64: usize is 32-bit on wasm32, where 2^53 - 1 overflows the type.
            if target_index as u64 >= 9_007_199_254_740_991 {
                return Err(i.make_error("TypeError", "flattened array length exceeds 2^53 - 1"));
            }
            json_create_data_prop_or_throw(i, target, &target_index.to_string(), element)?;
            target_index += 1;
        }
    }
    Ok(target_index)
}

fn try_dense_splice(
    i: &Interp,
    o: &Gc,
    len: usize,
    start: usize,
    delete_count: usize,
    items: &[Value],
) -> bool {
    if i.ordinary_get_ptr(Rc::as_ptr(o) as usize) && i.array_prototypes_unshadowed() {
        let mut array = o.borrow_mut();
        if matches!(array.exotic, Exotic::Array)
            && array.extensible
            && array
                .proto
                .as_ref()
                .is_some_and(|p| Rc::ptr_eq(p, &i.array_proto))
            && array
                .props
                .splice_dense(len, start, delete_count, items.iter().cloned())
                .is_some()
        {
            return true;
        }
    }
    false
}

fn array_splice(i: &mut Interp, this: Value, args: &[Value]) -> Result<Value, Value> {
    let o = arr_to_object(i, &this)?;
    let ov = Value::Obj(o.clone());
    // The total length may be near 2^53 for an array-like; only the elements actually moved are
    // bounded by the engine's materialization cap.
    let len = ab(i.to_length(&o))? as i64;
    let start = norm_index(ab(i.to_number(&arg(args, 0)))?, len);
    let delete_count = if args.is_empty() {
        0
    } else if args.len() < 2 {
        len - start
    } else {
        (ab(i.to_number(&arg(args, 1)))? as i64).clamp(0, len - start)
    };
    let items = args.get(2..).unwrap_or_default();
    // A result length past 2^53-1 is a TypeError (before any mutation or species construction).
    if (len - delete_count + items.len() as i64) as u64 > 9007199254740991 {
        return Err(i.make_error("TypeError", "splice result is too long"));
    }
    // The removed array (ArraySpeciesCreate) preserves holes via HasProperty.
    let removed = array_species_create(i, &this, delete_count.max(0) as usize)?;
    for k in 0..delete_count {
        let from = (start + k).to_string();
        if ab(i.js_has_property(&ov, &from))? {
            let v = ab(i.get_member(&ov, &from))?;
            json_create_data_prop_or_throw(i, &removed, &k.to_string(), v)?;
        }
    }
    ab(i.set_member(&removed, "length", Value::Num(delete_count as f64)))?;
    // Species, getters and result setters can all mutate the receiver. Prove
    // the current layout only after the last potentially observable call.
    if try_dense_splice(
        i,
        &o,
        len as usize,
        start as usize,
        delete_count as usize,
        items,
    ) {
        return Ok(removed);
    }
    let item_count = items.len() as i64;
    // Shift the trailing elements (preserving holes) to open or close the gap.
    if item_count < delete_count {
        for k in start..(len - delete_count) {
            let from = (k + delete_count).to_string();
            let to = (k + item_count).to_string();
            if ab(i.js_has_property(&ov, &from))? {
                let v = ab(i.get_member(&ov, &from))?;
                set_throw(i, &ov, &to, v)?;
            } else {
                delete_or_throw(i, &ov, &to)?;
            }
        }
        for k in ((len - delete_count + item_count)..len).rev() {
            delete_or_throw(i, &ov, &k.to_string())?;
        }
    } else if item_count > delete_count {
        for k in ((start + 1)..=(len - delete_count)).rev() {
            let from = (k + delete_count - 1).to_string();
            let to = (k + item_count - 1).to_string();
            if ab(i.js_has_property(&ov, &from))? {
                let v = ab(i.get_member(&ov, &from))?;
                set_throw(i, &ov, &to, v)?;
            } else {
                delete_or_throw(i, &ov, &to)?;
            }
        }
    }
    for (off, v) in items.iter().enumerate() {
        set_throw(i, &ov, &(start + off as i64).to_string(), v.clone())?;
    }
    set_throw(
        i,
        &ov,
        "length",
        Value::Num((len - delete_count + item_count) as f64),
    )?;
    Ok(removed)
}

fn merge_sort(i: &mut Interp, items: &mut [Value], cmp: &Value) -> Result<(), Value> {
    merge_sort_by(items, |a, b| {
        Ok(compare_values(i, cmp, a, b)? == Ordering::Greater)
    })
}

/// Stable sort of a private snapshot. The caller writes back only on success.
/// Keep the split and comparison order observable by JS comparators.
fn merge_sort_by(
    items: &mut [Value],
    mut greater: impl FnMut(&Value, &Value) -> Result<bool, Value>,
) -> Result<(), Value> {
    fn sort(
        items: &mut [Value],
        scratch: &mut Vec<Value>,
        greater: &mut impl FnMut(&Value, &Value) -> Result<bool, Value>,
    ) -> Result<(), Value> {
        if items.len() < 2 {
            return Ok(());
        }
        if let [a, b] = items {
            if greater(a, b)? {
                std::mem::swap(a, b);
            }
            return Ok(());
        }
        let mid = items.len() / 2;
        let (left, right) = items.split_at_mut(mid);
        sort(left, scratch, greater)?;
        sort(right, scratch, greater)?;

        // Moving out the left run opens exactly enough space for the merge.
        // The write cursor stays behind the unread right run until the left
        // run is exhausted, when any remaining right elements are in place.
        scratch.extend(left.iter_mut().map(std::mem::take));
        let (mut out, mut right) = (0, mid);
        for value in scratch.drain(..) {
            while right < items.len() && greater(&value, &items[right])? {
                items.swap(out, right);
                out += 1;
                right += 1;
            }
            items[out] = value;
            out += 1;
        }
        Ok(())
    }

    let capacity = if items.len() > 2 { items.len() / 2 } else { 0 };
    let mut scratch = Vec::with_capacity(capacity);
    sort(items, &mut scratch, &mut greater)
}

fn compare_values(i: &mut Interp, cmp: &Value, a: &Value, b: &Value) -> Result<Ordering, Value> {
    // `undefined` always sorts to the end.
    match (matches!(a, Value::Undefined), matches!(b, Value::Undefined)) {
        (true, true) => return Ok(Ordering::Equal),
        (true, false) => return Ok(Ordering::Greater),
        (false, true) => return Ok(Ordering::Less),
        _ => {}
    }
    if cmp.is_callable() {
        let r = ab(i.call(cmp.clone(), Value::Undefined, &[a.clone(), b.clone()]))?;
        let n = ab(i.to_number(&r))?;
        Ok(if n < 0.0 {
            Ordering::Less
        } else if n > 0.0 {
            Ordering::Greater
        } else {
            Ordering::Equal
        })
    } else {
        let sa = ab(i.to_string(a))?;
        let sb = ab(i.to_string(b))?;
        Ok(sa.as_ref().cmp(sb.as_ref()))
    }
}

/// A native that returns its `this` — the `@@iterator` of an iterator object is itself.
fn return_this(_i: &mut Interp, this: Value, _args: &[Value]) -> Result<Value, Value> {
    Ok(this)
}

fn install_iterator(it: &mut Interp) {
    // %IteratorPrototype%: the common prototype of all built-in iterators; `[@@iterator]()` is the
    // identity function so an iterator is itself iterable.
    let proto = Object::new(Some(it.object_proto.clone()));
    it.extra_protos.insert("%IteratorPrototype%", proto.clone());
    if let Some(sym) = it.iterator_sym.clone() {
        let f = it.make_native("[Symbol.iterator]", 0, return_this);
        proto
            .borrow_mut()
            .props
            .insert(Interp::sym_key(&sym), Property::builtin(Value::Obj(f)));
    }
    // Iterator-helper methods on %IteratorPrototype%.
    it.def_method(&proto, "map", 1, |i, t, a| make_iter_helper(i, t, "map", a));
    it.def_method(&proto, "filter", 1, |i, t, a| {
        make_iter_helper(i, t, "filter", a)
    });
    it.def_method(&proto, "take", 1, |i, t, a| {
        make_iter_helper(i, t, "take", a)
    });
    it.def_method(&proto, "drop", 1, |i, t, a| {
        make_iter_helper(i, t, "drop", a)
    });
    it.def_method(&proto, "chunks", 1, |i, t, a| {
        make_iter_helper(i, t, "chunks", a)
    });
    it.def_method(&proto, "windows", 1, |i, t, a| {
        make_iter_helper(i, t, "windows", a)
    });
    it.def_method(&proto, "flatMap", 1, |i, t, a| {
        make_iter_helper(i, t, "flatMap", a)
    });
    it.def_method(&proto, "toArray", 0, |i, this, _| {
        require_iterator_object(i, &this)?;
        let next = ab(i.get_member(&this, "next"))?;
        let mut out = Vec::new();
        while let Some(v) = step_iter_with(i, &this, &next)? {
            out.push(v);
        }
        Ok(i.make_array(out))
    });
    it.def_method(&proto, "join", 1, |i, this, a| {
        require_iterator_object(i, &this)?;
        // Only coercion failures close the source, not errors from the iterator protocol.
        let stringify =
            |i: &mut Interp, v: &Value| ab(i.to_string(v)).inspect_err(|_| i.iterator_close(&this));
        let sep = match arg(a, 0) {
            Value::Undefined => ",".into(),
            v => stringify(i, &v)?,
        };
        let next = ab(i.get_member(&this, "next"))?;
        let mut out = String::new();
        let mut first = true;
        while let Some(v) = step_iter_with(i, &this, &next)? {
            let part = match v {
                Value::Null | Value::Undefined => "".into(),
                _ => stringify(i, &v)?,
            };
            let prefix = if first { "" } else { sep.as_str() };
            if out.len() + prefix.len() + part.len() > MAX_STR_LEN {
                i.iterator_close(&this);
                return Err(i.make_error("RangeError", "Invalid string length"));
            }
            out.push_str(prefix);
            out.push_str(&part);
            first = false;
        }
        Ok(Value::from_string(
            crate::jstr::canonicalize(&out).unwrap_or(out),
        ))
    });
    it.def_method(&proto, "forEach", 1, |i, this, a| {
        require_iterator_object(i, &this)?;
        let f = arg(a, 0);
        if !f.is_callable() {
            // Closes the underlying iterator without reading `next`; the TypeError wins.
            i.iterator_close(&this);
            return Err(i.make_error(
                "TypeError",
                "Iterator.prototype.forEach argument is not callable",
            ));
        }
        let next = ab(i.get_member(&this, "next"))?;
        let mut k = 0.0;
        while let Some(v) = step_iter_with(i, &this, &next)? {
            if let Err(e) = i.call(f.clone(), Value::Undefined, &[v, Value::Num(k)]) {
                i.iterator_close(&this);
                return Err(crate::interpreter::abrupt_value(e));
            }
            k += 1.0;
        }
        Ok(Value::Undefined)
    });
    it.def_method(&proto, "reduce", 1, |i, this, a| {
        require_iterator_object(i, &this)?;
        let f = arg(a, 0);
        if !f.is_callable() {
            // Closes the underlying iterator without reading `next`; the TypeError wins.
            i.iterator_close(&this);
            return Err(i.make_error("TypeError", "reducer is not callable"));
        }
        let next = ab(i.get_member(&this, "next"))?;
        let mut acc;
        let mut k = 0.0;
        if a.len() >= 2 {
            acc = arg(a, 1);
        } else {
            acc = match step_iter_with(i, &this, &next)? {
                Some(v) => v,
                None => {
                    return Err(i.make_error(
                        "TypeError",
                        "Reduce of empty iterator with no initial value",
                    ));
                }
            };
            k = 1.0;
        }
        while let Some(v) = step_iter_with(i, &this, &next)? {
            acc = match i.call(f.clone(), Value::Undefined, &[acc, v, Value::Num(k)]) {
                Ok(r) => r,
                Err(e) => {
                    i.iterator_close(&this);
                    return Err(crate::interpreter::abrupt_value(e));
                }
            };
            k += 1.0;
        }
        Ok(acc)
    });
    it.def_method(&proto, "some", 1, |i, t, a| iter_some_every(i, t, a, true));
    it.def_method(&proto, "every", 1, |i, t, a| {
        iter_some_every(i, t, a, false)
    });
    it.def_method(&proto, "includes", 1, |i, this, a| {
        require_iterator_object(i, &this)?;
        let target = arg(a, 0);
        // Validate without coercion before GetIteratorDirect reads next.
        let mut remaining = match arg(a, 1) {
            Value::Undefined => 0.0,
            Value::Num(n) if n.is_infinite() || n.fract() == 0.0 => n,
            _ => {
                i.iterator_close(&this);
                return Err(i.make_error("TypeError", "invalid skippedElements argument"));
            }
        };
        if remaining < 0.0 || (remaining.is_finite() && remaining > 9_007_199_254_740_991.0) {
            i.iterator_close(&this);
            return Err(i.make_error("RangeError", "skippedElements is out of range"));
        }
        let next = ab(i.get_member(&this, "next"))?;
        // IteratorStepValue reads even skipped values. Infinity skips until exhaustion.
        while let Some(value) = step_iter_with(i, &this, &next)? {
            if remaining > 0.0 {
                remaining -= 1.0;
            } else if same_value_zero(&value, &target) {
                ab(i.iterator_close_normal(&this))?;
                return Ok(Value::Bool(true));
            }
        }
        Ok(Value::Bool(false))
    });
    it.def_method(&proto, "find", 1, |i, this, a| {
        require_iterator_object(i, &this)?;
        let f = arg(a, 0);
        if !f.is_callable() {
            // Closes the underlying iterator without reading `next`; the TypeError wins.
            i.iterator_close(&this);
            return Err(i.make_error("TypeError", "predicate is not callable"));
        }
        let next = ab(i.get_member(&this, "next"))?;
        let mut k = 0.0;
        while let Some(v) = step_iter_with(i, &this, &next)? {
            let r = match i.call(f.clone(), Value::Undefined, &[v.clone(), Value::Num(k)]) {
                Ok(r) => r,
                Err(e) => {
                    i.iterator_close(&this);
                    return Err(crate::interpreter::abrupt_value(e));
                }
            };
            if i.to_boolean(&r) {
                ab(i.iterator_close_normal(&this))?;
                return Ok(v);
            }
            k += 1.0;
        }
        Ok(Value::Undefined)
    });

    // Iterator.prototype[@@dispose]: close the iterator (calls its return method).
    if let Some(key) = well_known_key(it, "dispose") {
        let disp = it.make_native("[Symbol.dispose]", 0, |i, this, _a| {
            i.iterator_close(&this);
            Ok(Value::Undefined)
        });
        proto
            .borrow_mut()
            .props
            .insert(key, Property::builtin(Value::Obj(disp)));
    }

    // %WrapForValidIteratorPrototype%: the prototype of Iterator.from's wrappers.
    {
        let wrap_proto = Object::new(Some(proto.clone()));
        fn wrap_slot(this: &Value, key: &str) -> Option<Value> {
            // [[Iterated]] internal-slot access: read own properties directly (no observable get).
            let o = this.as_obj()?;
            let v = o.borrow().helper_slots()?.get(key).map(|p| p.value());
            v.filter(|v| !matches!(v, Value::Undefined))
        }
        it.def_method(&wrap_proto, "next", 0, |i, this, _a| {
            let Some(iter) = wrap_slot(&this, "wrap_iter") else {
                return Err(i.make_error("TypeError", "next called on an incompatible receiver"));
            };
            let nx = wrap_slot(&this, "wrap_next").unwrap_or(Value::Undefined);
            ab(i.call(nx, iter, &[]))
        });
        it.def_method(&wrap_proto, "return", 0, |i, this, _a| {
            let Some(iter) = wrap_slot(&this, "wrap_iter") else {
                return Err(i.make_error("TypeError", "return called on an incompatible receiver"));
            };
            // GetMethod(iterator, "return"); its result is returned as-is.
            let rm = ab(i.get_member(&iter, "return"))?;
            if matches!(rm, Value::Undefined | Value::Null) {
                return Ok(iter_result(i, Value::Undefined, true));
            }
            if !rm.is_callable() {
                return Err(i.make_error("TypeError", "iterator return is not callable"));
            }
            ab(i.call(rm, iter, &[]))
        });
        it.extra_protos
            .insert("%WrapForValidIteratorPrototype%", wrap_proto);
    }

    // %IteratorHelperPrototype%: the shared prototype of every lazy iterator
    // helper (so cross-realm helpers interoperate — the methods live here, not per-object).
    {
        let helper_proto = Object::new(Some(proto.clone()));
        it.def_method(&helper_proto, "next", 0, iter_helper_next);
        it.def_method(&helper_proto, "return", 0, iter_helper_return);
        set_to_string_tag(it, &helper_proto, "Iterator Helper");
        it.extra_protos
            .insert("%IteratorHelperPrototype%", helper_proto);
    }

    let ctor = it.make_native("Iterator", 0, |i, t, _a| {
        // Abstract: NewTarget must be present and must not be %Iterator% itself.
        let nt = i.new_target.clone();
        let is_self = match (&nt, i.extra_protos.get("%IteratorCtorMarker%")) {
            (Value::Obj(a), Some(b)) => Rc::ptr_eq(a, b),
            _ => false,
        };
        if !i.constructing || matches!(nt, Value::Undefined) || is_self {
            return Err(i.make_error(
                "TypeError",
                "Abstract class Iterator not directly constructable",
            ));
        }
        // `super()` from a subclass arrives with the instance already created.
        if matches!(t, Value::Obj(_)) {
            return Ok(t);
        }
        // OrdinaryCreateFromConstructor: a newTarget whose `prototype` is not an object falls
        // back to the newTarget realm's %Iterator.prototype%.
        let proto = match ab(i.get_member(&nt, "prototype"))? {
            Value::Obj(p) => Some(p),
            _ => ctor_realm_proto(i, &nt, "%IteratorPrototype%")?
                .or_else(|| i.extra_protos.get("%IteratorPrototype%").cloned()),
        };
        Ok(Value::Obj(Object::new(proto)))
    });
    ctor.borrow_mut().is_constructor = true;
    it.extra_protos.insert("%IteratorCtorMarker%", ctor.clone());
    it.def_method(&ctor, "from", 1, |i, _t, a| {
        let v = arg(a, 0);
        // GetIteratorFlattenable (strings allowed): a string/iterable via @@iterator, or an iterator
        // used directly. If the result already inherits %Iterator.prototype%, return it; else wrap it.
        let iter = get_iterator_flattenable(i, &v, true)?;
        // GetIteratorDirect's `next` get happens before the OrdinaryHasInstance walk, whose
        // [[GetPrototypeOf]] a proxy observes.
        let next = ab(i.get_member(&iter, "next"))?;
        let iter_proto = i.extra_protos.get("%IteratorPrototype%").cloned();
        let mut inherits = false;
        let mut cur = iter.clone();
        loop {
            let p = js_get_prototype_of(i, &cur)?;
            match p {
                Value::Obj(pp) => {
                    if iter_proto.as_ref().is_some_and(|ip| Rc::ptr_eq(&pp, ip)) {
                        inherits = true;
                        break;
                    }
                    cur = Value::Obj(pp);
                }
                _ => break,
            }
        }
        if inherits {
            return Ok(iter);
        }
        // Wrap: a %WrapForValidIteratorPrototype% object forwarding next/return to `iter`.
        let obj = Object::iterator_helper(
            i.extra_protos
                .get("%WrapForValidIteratorPrototype%")
                .cloned(),
        );
        set_helper_slot(&obj, "wrap_iter", iter);
        set_helper_slot(&obj, "wrap_next", next);
        Ok(Value::Obj(obj))
    });
    it.def_method(&ctor, "zip", 1, |i, _t, a| iterator_zip(i, a, false));
    it.def_method(&ctor, "zipKeyed", 1, |i, _t, a| iterator_zip(i, a, true));
    it.def_method(&ctor, "concat", 0, |i, _t, a| {
        // Each argument must be an object; capture its @@iterator method now, in order.
        let iter_key = i
            .iterator_sym
            .clone()
            .map(|s| Interp::sym_key(&s))
            .unwrap_or_default();
        let mut items = Vec::new();
        let mut methods = Vec::new();
        for v in a {
            if !matches!(v, Value::Obj(_)) {
                return Err(i.make_error("TypeError", "Iterator.concat argument is not an object"));
            }
            let m = ab(i.get_member(v, &iter_key))?;
            if !m.is_callable() {
                return Err(i.make_error("TypeError", "Iterator.concat argument is not iterable"));
            }
            items.push(v.clone());
            methods.push(m);
        }
        let obj = Object::iterator_helper(i.extra_protos.get("%IteratorHelperPrototype%").cloned());
        set_helper_slot(&obj, "cc_items", i.make_array(items));
        set_helper_slot(&obj, "cc_methods", i.make_array(methods));
        set_helper_slot(&obj, "cc_idx", Value::Num(0.0));
        set_helper_slot(&obj, "ih_kind", Value::str("concat"));
        set_helper_slot(&obj, "ih_done", Value::Bool(false));
        // The active source is opened lazily and replaced as each input finishes.
        set_helper_slot(&obj, "ih_src", Value::Undefined);
        set_helper_slot(&obj, "ih_next", Value::Undefined);
        Ok(Value::Obj(obj))
    });
    ctor.borrow_mut().props.insert(
        "prototype",
        Property::data(Value::Obj(proto.clone()), false, false, false),
    );
    // Iterator.prototype.constructor and [@@toStringTag] are accessor pairs: the getter yields
    // the value; the setter throws for the prototype itself as receiver but defines an own data
    // property on any other receiver (SetterThatIgnoresPrototypeProperties).
    {
        it.extra_protos
            .insert("%IteratorProtoMarker%", proto.clone());
        let getter_ctor = it.make_native("get constructor", 0, |i, _t, _a| {
            Ok(i.global
                .borrow()
                .props
                .get("Iterator")
                .map(|p| p.value())
                .unwrap_or(Value::Undefined))
        });
        let getter_tag = it.make_native("get [Symbol.toStringTag]", 0, |_i, _t, _a| {
            Ok(Value::str("Iterator"))
        });
        let set_ctor = it.make_native("set constructor", 1, |i, this, a| {
            iterator_proto_weird_set(i, this, arg(a, 0), "constructor")
        });
        let set_tag = it.make_native("set [Symbol.toStringTag]", 1, |i, this, a| {
            let key = to_string_tag_key(i).unwrap_or_default();
            iterator_proto_weird_set(i, this, arg(a, 0), &key)
        });
        let acc = |get: Gc, set: Gc| {
            Property::accessor_prop(Some(Value::Obj(get)), Some(Value::Obj(set)), false, true)
        };
        proto
            .borrow_mut()
            .props
            .insert("constructor", acc(getter_ctor, set_ctor));
        if let Some(tag) = to_string_tag_key(it) {
            proto
                .borrow_mut()
                .props
                .insert(tag, acc(getter_tag, set_tag));
        }
    }
    set_builtin(&it.global, "Iterator", Value::Obj(ctor));

    // %ArrayIteratorPrototype%: the intermediate prototype of Array iterators (its own [[Prototype]]
    // is %IteratorPrototype%), so getPrototypeOf(getPrototypeOf(arrIter)) lands on %IteratorPrototype%.
    let arr_iter_proto = Object::new(it.extra_protos.get("%IteratorPrototype%").cloned());
    set_to_string_tag(it, &arr_iter_proto, "Array Iterator");
    let array_next: NativeFn = if std::env::var_os("LUMEN_NO_ARRAY_ITERATOR_STATE").is_some() {
        array_iterator::baseline
    } else {
        array_iterator::fast
    };
    it.def_method(&arr_iter_proto, "next", 0, array_next);
    crate::bytecode::array_destructure::remember_next(it, &arr_iter_proto);
    crate::bytecode::array_iterator_step::install(it);
    it.extra_protos
        .insert("%ArrayIteratorPrototype%", arr_iter_proto);

    // %StringIteratorPrototype%: the prototype of `String.prototype[@@iterator]()` iterators, which
    // walk the string lazily by code point.
    let str_iter_proto = Object::new(it.extra_protos.get("%IteratorPrototype%").cloned());
    set_to_string_tag(it, &str_iter_proto, "String Iterator");
    it.def_method(&str_iter_proto, "next", 0, string_iter_next);
    it.extra_protos
        .insert("%StringIteratorPrototype%", str_iter_proto);

    // %RegExpStringIteratorPrototype%: the prototype of the iterator returned by
    // `RegExp.prototype[@@matchAll]` and `String.prototype.matchAll`.
    let rsi_proto = Object::new(it.extra_protos.get("%IteratorPrototype%").cloned());
    set_to_string_tag(it, &rsi_proto, "RegExp String Iterator");
    it.def_method(&rsi_proto, "next", 0, regexp_string_iterator_next);
    it.extra_protos
        .insert("%RegExpStringIteratorPrototype%", rsi_proto);

    // %AsyncIteratorPrototype%: [@@asyncIterator]() returns this, plus [@@asyncDispose] (which calls
    // the iterator's return()). The prototype of every built-in async iterator.
    let async_iter_proto = Object::new(Some(it.object_proto.clone()));
    if let Some(k) = well_known_key(it, "asyncIterator") {
        let f = it.make_native("[Symbol.asyncIterator]", 0, return_this);
        async_iter_proto
            .borrow_mut()
            .props
            .insert(k, Property::builtin(Value::Obj(f)));
    }
    if let Some(k) = well_known_key(it, "asyncDispose") {
        let f = it.make_native("[Symbol.asyncDispose]", 0, async_dispose_via_return);
        async_iter_proto
            .borrow_mut()
            .props
            .insert(k, Property::builtin(Value::Obj(f)));
    }
    it.extra_protos
        .insert("%AsyncIteratorPrototype%", async_iter_proto.clone());

    // %GeneratorPrototype% (proto %IteratorPrototype%) and %AsyncGeneratorPrototype% (proto
    // %AsyncIteratorPrototype%): the [[Prototype]] of a generator function's `.prototype`, carrying
    // next/return/throw (which brand-check the receiver via the generators table).
    let gen_proto = Object::new(it.extra_protos.get("%IteratorPrototype%").cloned());
    set_to_string_tag(it, &gen_proto, "Generator");
    it.def_method(&gen_proto, "next", 1, generator_next);
    it.def_method(&gen_proto, "return", 1, generator_return);
    it.def_method(&gen_proto, "throw", 1, generator_throw);
    // %Generator% (= %GeneratorFunction.prototype%) .prototype === %GeneratorPrototype%, and the
    // latter's .constructor points back — both { writable: false, enumerable: false, configurable: true }.
    link_generator_proto(it, "%GeneratorFunction.prototype%", &gen_proto);
    it.extra_protos.insert("%GeneratorPrototype%", gen_proto);
    let async_gen_proto = Object::new(Some(async_iter_proto));
    set_to_string_tag(it, &async_gen_proto, "AsyncGenerator");
    it.def_method(&async_gen_proto, "next", 1, async_generator_next);
    it.def_method(&async_gen_proto, "return", 1, async_generator_return);
    it.def_method(&async_gen_proto, "throw", 1, async_generator_throw);
    link_generator_proto(it, "%AsyncGeneratorFunction.prototype%", &async_gen_proto);
    it.extra_protos
        .insert("%AsyncGeneratorPrototype%", async_gen_proto);
}

/// Wire the `.prototype` ↔ `.constructor` pair between a `%(Async)GeneratorFunction.prototype%`
/// intrinsic (`%Generator%`/`%AsyncGenerator%`) and its instance prototype.
fn link_generator_proto(it: &mut Interp, gen_ctor_key: &str, inst_proto: &Gc) {
    let Some(gen_ctor) = it.extra_protos.get(gen_ctor_key).cloned() else {
        return;
    };
    gen_ctor.borrow_mut().props.insert(
        "prototype",
        Property::data(Value::Obj(inst_proto.clone()), false, false, true),
    );
    inst_proto.borrow_mut().props.insert(
        "constructor",
        Property::data(Value::Obj(gen_ctor), false, false, true),
    );
}

/// %AsyncIteratorPrototype%[@@asyncDispose]: return a promise that runs the iterator's `return()`
/// (if any) and resolves to undefined.
fn async_dispose_via_return(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    // %AsyncIteratorPrototype%[@@asyncDispose]: every failure — a throwing `return` getter, a
    // throwing call, or a rejected result — surfaces as a rejection of the returned promise, and a
    // fulfilled result is discarded (the promise fulfills with undefined).
    let promise = i.new_promise();
    let ret = match i.get_member(&this, "return") {
        Ok(v) => v,
        Err(e) => {
            let reason = crate::interpreter::abrupt_value(e);
            i.reject_promise(&promise, reason);
            return Ok(promise);
        }
    };
    if !ret.is_callable() {
        i.resolve_promise(&promise, Value::Undefined);
        return Ok(promise);
    }
    // Spec step 6.a: Call(return, O, « ») — no arguments (observable via arguments.length).
    match i.call(ret, this, &[]) {
        Ok(v) => {
            let inner = promise_resolve_value(i, v);
            let on_f = make_bound_len(i, dispose_settle_fulfil, vec![promise.clone()], 1.0);
            let on_r = make_bound_len(i, dispose_settle_reject, vec![promise.clone()], 1.0);
            i.promise_then(&inner, on_f, on_r);
        }
        Err(e) => {
            let reason = crate::interpreter::abrupt_value(e);
            i.reject_promise(&promise, reason);
        }
    }
    Ok(promise)
}

/// Reaction for [@@asyncDispose]: the awaited `return()` result fulfilled — fulfil the dispose
/// promise (`args[0]`) with undefined, dropping the value.
fn dispose_settle_fulfil(i: &mut Interp, _t: Value, args: &[Value]) -> Result<Value, Value> {
    i.resolve_promise(&arg(args, 0), Value::Undefined);
    Ok(Value::Undefined)
}

/// Reaction for [@@asyncDispose]: the awaited `return()` result rejected — reject the dispose
/// promise (`args[0]`) with the same reason (`args[1]`).
fn dispose_settle_reject(i: &mut Interp, _t: Value, args: &[Value]) -> Result<Value, Value> {
    i.reject_promise(&arg(args, 0), arg(args, 1));
    Ok(Value::Undefined)
}

/// CreateRegExpStringIterator: a lazy iterator over a regex's matches in a string. Its state lives in
/// internal slots; `next` drives it via RegExpExec.
fn create_regexp_string_iterator(
    i: &Interp,
    matcher: Value,
    s: Rc<str>,
    global: bool,
    unicode: bool,
) -> Value {
    let obj = Object::iterator_helper(
        i.extra_protos
            .get("%RegExpStringIteratorPrototype%")
            .cloned(),
    );
    set_helper_slot(&obj, "rsi_regexp", matcher);
    set_helper_slot(&obj, "rsi_string", Value::Str(s.into()));
    set_helper_slot(&obj, "rsi_global", Value::Bool(global));
    set_helper_slot(&obj, "rsi_unicode", Value::Bool(unicode));
    set_helper_slot(&obj, "rsi_done", Value::Bool(false));
    Value::Obj(obj)
}

fn regexp_string_iterator_next(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    let o = match &this {
        Value::Obj(o) if has_helper_slot(&this, "rsi_regexp") => o.clone(),
        _ => return Err(i.make_error("TypeError", "next called on a non-RegExp-String-Iterator")),
    };
    if matches!(helper_slot(&this, "rsi_done"), Value::Bool(true)) {
        return Ok(i.iter_result_obj(Value::Undefined, true));
    }
    let r = helper_slot(&this, "rsi_regexp");
    let s = match helper_slot(&this, "rsi_string") {
        Value::Str(s) => s,
        _ => crate::lstr::LStr::from(""),
    };
    let global = matches!(helper_slot(&this, "rsi_global"), Value::Bool(true));
    let unicode = matches!(helper_slot(&this, "rsi_unicode"), Value::Bool(true));
    let m = regexp_exec_abstract(i, &r, s.clone())?;
    if matches!(m, Value::Null) {
        set_helper_slot(&o, "rsi_done", Value::Bool(true));
        return Ok(i.iter_result_obj(Value::Undefined, true));
    }
    if global {
        let m0_v = ab(i.get_member(&m, "0"))?;
        let m0 = ab(i.to_string(&m0_v))?;
        if m0.is_empty() {
            let li_v = ab(i.get_member(&r, "lastIndex"))?;
            let li = to_length_val(i, &li_v)?;
            let next = advance_string_index(li, &s, unicode);
            ab(i.set_member(&r, "lastIndex", Value::Num(next as f64)))?;
        }
    } else {
        set_helper_slot(&o, "rsi_done", Value::Bool(true));
    }
    Ok(i.iter_result_obj(m, false))
}

/// `Array.fromAsync(source, mapFn?, thisArg?)`: build an array from a sync/async iterable or an
/// array-like, awaiting each element, and return a promise of the result. lumen drains microtasks
/// synchronously, so the whole thing runs eagerly and settles the returned promise.
fn array_from_async(i: &mut Interp, this: Value, a: &[Value]) -> Result<Value, Value> {
    // Array.fromAsync runs as a genuine async coroutine: it executes synchronously up to the
    // first await, then parks, so concurrent mutations of the input interleave per spec.
    let promise = i.new_promise();
    let source = arg(a, 0);
    let mapfn = arg(a, 1);
    let this_arg = arg(a, 2);
    let body: Box<dyn FnOnce(&mut Interp) -> crate::coroutine::Suspend> = Box::new(
        move |i: &mut Interp| match from_async_body(i, this, source, mapfn, this_arg) {
            Ok(v) => crate::coroutine::Suspend::Done(v),
            Err(e) => crate::coroutine::Suspend::Throw(e),
        },
    );
    let coro = match crate::coroutine::spawn_coroutine(i, crate::coroutine::SendBody(body)) {
        Ok(c) => c,
        Err(_) => {
            // No threads (wasm32): reject the returned promise rather than trapping.
            let e = i.make_error("Error", crate::coroutine::UNSUPPORTED_MSG);
            i.reject_promise(&promise, e);
            return Ok(promise);
        }
    };
    if let Value::Obj(o) = &promise {
        let key = Rc::as_ptr(o) as usize;
        i.generators.insert(key, coro);
        i.drive_async(
            key,
            promise.clone(),
            crate::coroutine::Resume::Next(Value::Undefined),
            false,
        );
    }
    Ok(promise)
}

/// Await inside the fromAsync coroutine: parks until the value settles.
fn fa_await(i: &mut Interp, v: Value) -> Result<Value, Value> {
    match crate::coroutine::coroutine_await(i, v) {
        crate::coroutine::Resume::Next(x) => Ok(x),
        crate::coroutine::Resume::Throw(e) => Err(e),
        crate::coroutine::Resume::Return(x) => Ok(x),
    }
}

fn from_async_body(
    i: &mut Interp,
    this: Value,
    source: Value,
    mapfn: Value,
    this_arg: Value,
) -> Result<Value, Value> {
    if !matches!(mapfn, Value::Undefined) && !mapfn.is_callable() {
        return Err(i.make_error("TypeError", "Array.fromAsync: mapFn is not callable"));
    }
    let use_ctor = i.value_is_constructor(&this);
    // Prefer @@asyncIterator, then a sync iterator; otherwise treat `source` as array-like.
    // GetMethod: a present-but-non-callable @@asyncIterator/@@iterator is a TypeError.
    let get_method = |i: &mut Interp, key: &str| -> Result<Value, Value> {
        let m = match well_known_key(i, key) {
            Some(k) if !matches!(source, Value::Undefined | Value::Null) => {
                ab(i.get_member(&source, &k))?
            }
            _ => Value::Undefined,
        };
        if matches!(m, Value::Undefined | Value::Null) {
            Ok(Value::Undefined)
        } else if !m.is_callable() {
            Err(i.make_error("TypeError", "iterator method is not callable"))
        } else {
            Ok(m)
        }
    };
    let async_it = get_method(i, "asyncIterator")?;
    let sync_it = if async_it.is_callable() {
        Value::Undefined
    } else {
        get_method(i, "iterator")?
    };
    // AsyncIteratorClose/IteratorClose with a throw completion: errors are swallowed.
    let close_iter = |i: &mut Interp, iter: &Value, is_async: bool| {
        if !is_async {
            i.iterator_close(iter);
            return;
        }
        if let Ok(ret) = i.get_member(iter, "return") {
            if ret.is_callable() {
                if let Ok(r) = i.call(ret, iter.clone(), &[]) {
                    let _ = fa_await(i, r);
                }
            }
        }
    };
    if async_it.is_callable() || sync_it.is_callable() {
        let is_async = async_it.is_callable();
        // A constructor receiver builds the result via `new C()`; else a plain array.
        let arr = if use_ctor {
            ab(i.construct(this.clone(), &[]))?
        } else {
            i.make_array(Vec::new())
        };
        let method = if is_async { async_it } else { sync_it };
        let iter = ab(i.call(method, source.clone(), &[]))?;
        let next = ab(i.get_member(&iter, "next"))?;
        let mut k = 0u64;
        loop {
            // Step errors (next call / result shape / done read) reject without closing.
            let res = ab(i.call(next.clone(), iter.clone(), &[]))?;
            let res = if is_async { fa_await(i, res)? } else { res };
            if !matches!(res, Value::Obj(_)) {
                return Err(i.make_error("TypeError", "iterator result is not an object"));
            }
            let done = ab(i.get_member(&res, "done"))?;
            if i.to_boolean(&done) {
                break;
            }
            let raw = ab(i.get_member(&res, "value"))?;
            // A sync iterator's value is awaited (async-from-sync); an async iterator's value is
            // used as-is. Mapping results are always awaited. Failures close the iterator.
            let step = (|i: &mut Interp| -> Result<Value, Value> {
                let mut v = if is_async { raw } else { fa_await(i, raw)? };
                if mapfn.is_callable() {
                    let mapped =
                        ab(i.call(mapfn.clone(), this_arg.clone(), &[v, Value::Num(k as f64)]))?;
                    v = fa_await(i, mapped)?;
                }
                Ok(v)
            })(i);
            let v = match step {
                Ok(v) => v,
                Err(e) => {
                    close_iter(i, &iter, is_async);
                    return Err(e);
                }
            };
            if let Err(e) = cdp_or_throw(i, &arr, &k.to_string(), v) {
                close_iter(i, &iter, is_async);
                return Err(e);
            }
            k += 1;
        }
        set_length_throw(i, &arr, k as f64)?;
        Ok(arr)
    } else {
        // Not (async/sync) iterable: treat as array-like. ToObject wraps primitives
        // (a number/boolean/symbol/bigint has no `length`, yielding an empty array);
        // null/undefined throw a TypeError.
        let o = to_object_arg(i, source.clone(), "Array.fromAsync")?;
        let ov = Value::Obj(o.clone());
        let len = ab(i.to_length(&o))?;
        let arr = if use_ctor {
            ab(i.construct(this.clone(), &[Value::Num(len as f64)]))?
        } else {
            if len as u64 > 4294967295 {
                return Err(i.make_error("RangeError", "invalid array length"));
            }
            i.make_array(Vec::new())
        };
        for k in 0..len {
            let raw = ab(i.get_member(&ov, &k.to_string()))?;
            let mut v = fa_await(i, raw)?;
            if mapfn.is_callable() {
                let mapped =
                    ab(i.call(mapfn.clone(), this_arg.clone(), &[v, Value::Num(k as f64)]))?;
                v = fa_await(i, mapped)?;
            }
            cdp_or_throw(i, &arr, &k.to_string(), v)?;
        }
        set_length_throw(i, &arr, len as f64)?;
        Ok(arr)
    }
}

/// CreateDataPropertyOrThrow (trap-aware for proxy targets).
pub(crate) fn cdp_or_throw(
    i: &mut Interp,
    target: &Value,
    key: &str,
    v: Value,
) -> Result<(), Value> {
    defer_trigger_v(i, target, Some(key))?;
    let Value::Obj(o) = target else {
        return Err(i.make_error("TypeError", "cannot define a property on a non-object"));
    };
    // Fast path: a fresh element on a plain, extensible Array with writable length skips the
    // descriptor-object round trip (this is the hot loop of from/map/filter/slice/concat).
    if !i.proxies.contains_key(&(Rc::as_ptr(o) as usize)) {
        let fast = {
            let b = o.borrow();
            matches!(b.exotic, Exotic::Array)
                && b.extensible
                && !b.props.contains(key)
                && b.props.get("length").map(|p| p.writable()).unwrap_or(true)
        };
        if fast {
            if let Ok(idx) = key.parse::<u64>() {
                if idx < 4294967295 {
                    let len = i.array_length(o);
                    o.borrow_mut()
                        .props
                        .insert(key, Property::data(v, true, true, true));
                    if idx as usize >= len {
                        o.borrow_mut().props.insert(
                            "length",
                            Property::data(Value::Num((idx + 1) as f64), true, false, false),
                        );
                    }
                    return Ok(());
                }
            }
        }
    }
    let desc = i.new_object();
    set_data(&desc, "value", v);
    set_data(&desc, "writable", Value::Bool(true));
    set_data(&desc, "enumerable", Value::Bool(true));
    set_data(&desc, "configurable", Value::Bool(true));
    let r = if let Some((t, h)) = proxy_pair(i, target) {
        proxy_define_property(i, &t, &h, key, &Value::Obj(desc))
    } else {
        define_own_property(i, o, key, &Value::Obj(desc))
    };
    match r {
        Ok(true) => Ok(()),
        Ok(false) => Err(i.make_error("TypeError", format!("cannot define element '{key}'"))),
        Err(a) => Err(crate::interpreter::abrupt_value(a)),
    }
}

/// Set(A, "length", n, true): setter errors propagate, a refused write is a TypeError (via the
/// strict-mode write semantics).
fn set_length_throw(i: &mut Interp, arr: &Value, n: f64) -> Result<(), Value> {
    let saved = i.strict;
    i.strict = true;
    let r = i.set_member(arr, "length", Value::Num(n));
    i.strict = saved;
    r.map_err(crate::interpreter::abrupt_value)
}

fn iter_some_every(i: &mut Interp, this: Value, a: &[Value], want: bool) -> Result<Value, Value> {
    require_iterator_object(i, &this)?;
    let f = arg(a, 0);
    if !f.is_callable() {
        // Closes the underlying iterator without reading `next`; the TypeError wins.
        i.iterator_close(&this);
        return Err(i.make_error("TypeError", "predicate is not callable"));
    }
    let next = ab(i.get_member(&this, "next"))?;
    let mut k = 0.0;
    while let Some(v) = step_iter_with(i, &this, &next)? {
        let r = match i.call(f.clone(), Value::Undefined, &[v, Value::Num(k)]) {
            Ok(r) => r,
            Err(e) => {
                i.iterator_close(&this);
                return Err(crate::interpreter::abrupt_value(e));
            }
        };
        if i.to_boolean(&r) == want {
            ab(i.iterator_close_normal(&this))?;
            return Ok(Value::Bool(want));
        }
        k += 1.0;
    }
    Ok(Value::Bool(!want))
}

/// Step an iterator object (`this`) once: `Some(value)` or `None` when done.
/// GetIteratorDirect's receiver check: an Iterator.prototype helper requires an Object `this`.
fn require_iterator_object(i: &Interp, this: &Value) -> Result<(), Value> {
    if matches!(this, Value::Obj(_)) {
        Ok(())
    } else {
        Err(i.make_error("TypeError", "Iterator method called on a non-object"))
    }
}

/// IteratorStep uses the captured next method and checks done without reading value.
fn step_result_with(i: &mut Interp, src: &Value, next: &Value) -> Result<Option<Value>, Value> {
    if !next.is_callable() {
        return Err(i.make_error("TypeError", "iterator.next is not a function"));
    }
    let res = ab(i.call(next.clone(), src.clone(), &[]))?;
    if !matches!(res, Value::Obj(_)) {
        return Err(i.make_error("TypeError", "iterator result is not an object"));
    }
    let done = ab(i.get_member(&res, "done"))?;
    Ok((!i.to_boolean(&done)).then_some(res))
}

/// IteratorStepValue reads value only when the caller consumes a non-done result.
fn step_iter_with(i: &mut Interp, src: &Value, next: &Value) -> Result<Option<Value>, Value> {
    step_result_with(i, src, next)?
        .map(|res| ab(i.get_member(&res, "value")))
        .transpose()
}

/// Build a lazy iterator helper wrapping `source`.
fn make_iter_helper(
    i: &mut Interp,
    source: Value,
    kind: &str,
    args: &[Value],
) -> Result<Value, Value> {
    let f = arg(args, 0);
    // GetIteratorDirect requires an Object receiver (checked before the callable/limit checks).
    if !matches!(source, Value::Obj(_)) {
        return Err(i.make_error("TypeError", "Iterator helper called on a non-object"));
    }
    if matches!(kind, "map" | "filter" | "flatMap") && !f.is_callable() {
        // A non-callable mapper/predicate still closes the underlying iterator.
        i.iterator_close(&source);
        return Err(i.make_error("TypeError", "Iterator helper argument is not callable"));
    }
    // Validate without coercion before reading next. An invalid size closes the source.
    if matches!(kind, "chunks" | "windows") {
        let size = match f {
            Value::Num(n) if n.fract() == 0.0 => n,
            _ => {
                i.iterator_close(&source);
                return Err(i.make_error("TypeError", "size must be an integral number"));
            }
        };
        if !(1.0..=u32::MAX as f64).contains(&size) {
            i.iterator_close(&source);
            return Err(i.make_error("RangeError", "size is out of range"));
        }
    }
    let allow_partial = if kind == "windows" {
        match arg(args, 1) {
            Value::Undefined => false,
            Value::Str(s) if s.as_str() == "only-full" => false,
            Value::Str(s) if s.as_str() == "allow-partial" => true,
            _ => {
                i.iterator_close(&source);
                return Err(i.make_error("TypeError", "invalid undersized window mode"));
            }
        }
    } else {
        false
    };
    // Validate take/drop before reading next. Positive infinity is allowed, and
    // negative fractions between -1 and 0 truncate to a valid zero limit.
    let limit = if matches!(kind, "take" | "drop") {
        let raw = match i.to_number(&f) {
            Ok(n) => n,
            Err(e) => {
                i.iterator_close(&source);
                return Err(crate::interpreter::abrupt_value(e));
            }
        };
        if raw.is_nan() || raw.trunc() < 0.0 || (raw.is_finite() && raw > 9_007_199_254_740_991.0) {
            i.iterator_close(&source);
            return Err(i.make_error("RangeError", "iterator limit is out of range"));
        }
        Some(raw.trunc())
    } else {
        None
    };
    let proto = i
        .extra_protos
        .get("%IteratorHelperPrototype%")
        .or_else(|| i.extra_protos.get("%IteratorPrototype%"))
        .cloned();
    let obj = Object::iterator_helper(proto);
    // GetIteratorDirect: read the source's `next` method exactly once, now.
    let next = ab(i.get_member(&source, "next"))?;
    set_helper_slot(&obj, "ih_next", next);
    set_helper_slot(&obj, "ih_src", source);
    set_helper_slot(&obj, "ih_kind", Value::str(kind));
    set_helper_slot(&obj, "ih_fn", f.clone());
    if kind == "windows" {
        set_helper_slot(&obj, "ih_partial", Value::Bool(allow_partial));
        set_helper_slot(&obj, "ih_tail", Value::Undefined);
    }
    if let Some(n) = limit {
        set_helper_slot(&obj, "ih_n", Value::Num(n));
        set_helper_slot(&obj, "ih_started", Value::Bool(false));
    }
    set_helper_slot(&obj, "ih_count", Value::Num(0.0));
    set_helper_slot(&obj, "ih_done", Value::Bool(false));
    Ok(Value::Obj(obj))
}

/// %IteratorHelperPrototype%.return: closes the underlying iterator once.
fn iter_helper_return(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    if has_helper_slot(&this, "zip_iters") {
        return zip_return(i, this);
    }
    if !has_helper_slot(&this, "ih_kind") {
        return Err(i.make_error("TypeError", "return called on an incompatible receiver"));
    }
    let running = helper_slot(&this, "ih_running");
    if i.to_boolean(&running) {
        return Err(i.make_error("TypeError", "iterator helper is already running"));
    }
    let done = helper_slot(&this, "ih_done");
    if !i.to_boolean(&done) {
        let o = this.as_obj().unwrap().clone();
        let started = helper_slot(&this, "ih_gstarted");
        let started = i.to_boolean(&started);
        if started {
            // Suspended at a yield: the close runs in the executing state.
            set_helper_slot(&o, "ih_running", Value::Bool(true));
        } else {
            // Suspended-start: the generator completes before the close.
            set_helper_slot(&o, "ih_done", Value::Bool(true));
        }
        let res = (|i: &mut Interp| -> Result<(), Value> {
            // A helper suspended inside a flatMap inner iterator closes it first.
            let inner = helper_slot(&this, "ih_inner");
            if matches!(inner, Value::Obj(_)) {
                ab(i.iterator_close_normal(&inner))?;
            }
            let src = helper_slot(&this, "ih_src");
            // A concat helper returned before its first next() has no open source.
            if !matches!(src, Value::Undefined) {
                ab(i.iterator_close_normal(&src))?;
            }
            Ok(())
        })(i);
        if started {
            set_helper_slot(&o, "ih_running", Value::Bool(false));
            set_helper_slot(&o, "ih_done", Value::Bool(true));
        }
        res?;
    }
    Ok(iter_result(i, Value::Undefined, true))
}

/// SetterThatIgnoresPrototypeProperties: assigning through Iterator.prototype's accessor throws
/// when the receiver IS the prototype, else creates an own data property on the receiver.
fn iterator_proto_weird_set(
    i: &mut Interp,
    this: Value,
    v: Value,
    key: &str,
) -> Result<Value, Value> {
    if let (Some(h), Value::Obj(t)) = (i.extra_protos.get("%IteratorProtoMarker%"), &this) {
        if Rc::ptr_eq(h, t) {
            return Err(i.make_error(
                "TypeError",
                "cannot assign to a property of Iterator.prototype",
            ));
        }
    }
    match &this {
        Value::Obj(o) => {
            o.borrow_mut()
                .props
                .insert(key, Property::data(v, true, true, true));
            Ok(Value::Undefined)
        }
        _ => Err(i.make_error("TypeError", "cannot create property on a primitive")),
    }
}

/// Read an iterator's internal slot, or undefined. Slots are kept apart from the object's
/// properties, so no property key can reach them.
fn helper_slot(this: &Value, key: &str) -> Value {
    this.as_obj()
        .and_then(|o| o.borrow().helper_slots()?.get(key).map(|p| p.value()))
        .unwrap_or(Value::Undefined)
}

fn has_helper_slot(this: &Value, key: &str) -> bool {
    this.as_obj()
        .is_some_and(|o| o.borrow().helper_slots().is_some_and(|s| s.contains(key)))
}

fn set_helper_slot(obj: &Gc, key: &str, v: Value) {
    if let Exotic::IteratorHelper(slots) = &mut obj.borrow_mut().exotic {
        slots.insert(key, Property::data(v, true, false, false));
    }
}

fn iter_result(i: &mut Interp, value: Value, done: bool) -> Value {
    i.iter_result_obj(value, done)
}

/// `Iterator.zip` / `Iterator.zipKeyed`: validate options, open every input iterator eagerly
/// (closing already-open ones, in reverse order, if anything goes wrong), then step them in
/// lockstep per the mode (shortest/longest/strict) with `padding` filling exhausted inputs.
fn iterator_zip(i: &mut Interp, a: &[Value], keyed: bool) -> Result<Value, Value> {
    let input = arg(a, 0);
    if !matches!(input, Value::Obj(_)) {
        return Err(i.make_error("TypeError", "Iterator.zip input is not an object"));
    }
    // GetOptionsObject + mode: undefined -> "shortest"; anything else must be one of the three
    // mode strings exactly (no coercion) or it's a TypeError.
    let options = arg(a, 1);
    let mode = match &options {
        Value::Undefined => "shortest".to_string(),
        Value::Obj(_) => match ab(i.get_member(&options, "mode"))? {
            Value::Undefined => "shortest".to_string(),
            Value::Str(m) if matches!(&*m.to_string(), "shortest" | "longest" | "strict") => {
                m.to_string()
            }
            _ => return Err(i.make_error("TypeError", "invalid Iterator.zip mode")),
        },
        _ => return Err(i.make_error("TypeError", "Iterator.zip options is not an object")),
    };
    // The padding option is read (and type-checked) before the inputs are opened.
    let padding_value = if mode == "longest" && matches!(&options, Value::Obj(_)) {
        let p = ab(i.get_member(&options, "padding"))?;
        if !matches!(p, Value::Undefined | Value::Obj(_)) {
            return Err(i.make_error("TypeError", "Iterator.zip padding is not an object"));
        }
        p
    } else {
        Value::Undefined
    };
    // Open the inputs in order, GetIteratorFlattenable each as it is read.
    let mut keys: Vec<String> = Vec::new();
    let mut iters: Vec<Value> = Vec::new();
    let mut nexts: Vec<Value> = Vec::new();
    let open_one = |i: &mut Interp,
                    v: &Value,
                    iters: &mut Vec<Value>,
                    nexts: &mut Vec<Value>|
     -> Result<(), Value> {
        let iter = get_iterator_flattenable(i, v, false)?;
        let next = ab(i.get_member(&iter, "next"))?;
        iters.push(iter);
        nexts.push(next);
        Ok(())
    };
    // IteratorCloseAll during setup: close the open inputs in reverse order, swallowing close
    // errors (the pending error wins), optionally ending with the outer iterables iterator.
    let close_setup = |i: &mut Interp, iters: &[Value], also: Option<&Value>| {
        for it in iters.iter().rev() {
            i.iterator_close(it);
        }
        if let Some(it) = also {
            i.iterator_close(it);
        }
    };
    if keyed {
        // zipKeyed: each own enumerable non-undefined-valued key of `iterables` is an input.
        let all_keys: Vec<String> = if let Some((t, h)) = proxy_pair(i, &input) {
            let mut ks = Vec::new();
            for k in proxy_own_keys(i, &t, &h)? {
                ks.push(ab(i.to_property_key(&k))?);
            }
            ks
        } else {
            let o = input.as_obj().unwrap();
            ordinary_own_keys_ordered(i, o)
        };
        for k in all_keys {
            // [[GetOwnProperty]] fresh per key: skip missing or non-enumerable properties.
            let enumerable = if let Some((t, h)) = proxy_pair(i, &input) {
                match proxy_gopd_value(i, &t, &h, &k) {
                    Ok(Value::Undefined) => false,
                    Ok(d) => {
                        let ev = ab(i.get_member(&d, "enumerable"))?;
                        i.to_boolean(&ev)
                    }
                    Err(e) => {
                        close_setup(i, &iters, None);
                        return Err(e);
                    }
                }
            } else {
                input
                    .as_obj()
                    .and_then(|o| o.borrow().props.get(&k).map(|p| p.enumerable()))
                    .unwrap_or(false)
            };
            if !enumerable {
                continue;
            }
            let v = match ab(i.get_member(&input, &k)) {
                Ok(v) => v,
                Err(e) => {
                    close_setup(i, &iters, None);
                    return Err(e);
                }
            };
            if matches!(v, Value::Undefined) {
                continue;
            }
            if let Err(e) = open_one(i, &v, &mut iters, &mut nexts) {
                close_setup(i, &iters, None);
                return Err(e);
            }
            keys.push(k);
        }
    } else {
        // zip: step the iterable-of-iterables, opening each input as it is produced. An error
        // opening one closes the already-open inputs (reverse) and then the iterables iterator.
        let (input_iter, input_next) = ab(i.get_iterator(&input))?;
        loop {
            match step_iter_with(i, &input_iter, &input_next) {
                Ok(None) => break,
                Ok(Some(v)) => {
                    if let Err(e) = open_one(i, &v, &mut iters, &mut nexts) {
                        close_setup(i, &iters, Some(&input_iter));
                        return Err(e);
                    }
                }
                Err(e) => {
                    // The failed step already finished the iterables iterator; only the
                    // open inputs are closed.
                    close_setup(i, &iters, None);
                    return Err(e);
                }
            }
        }
    }
    let n_iters = iters.len();
    // `longest` padding, aligned with the inputs: zip iterates the padding iterable at most
    // iterCount times (it may be infinite); zipKeyed reads padding[key] per input key.
    let mut padding = vec![Value::Undefined; n_iters];
    if mode == "longest" && !matches!(padding_value, Value::Undefined) {
        if keyed {
            for (j, k) in keys.iter().enumerate() {
                match ab(i.get_member(&padding_value, k)) {
                    Ok(v) => padding[j] = v,
                    Err(e) => {
                        close_setup(i, &iters, None);
                        return Err(e);
                    }
                }
            }
        } else {
            let (pit, pnext) = match ab(i.get_iterator(&padding_value)) {
                Ok(p) => p,
                Err(e) => {
                    close_setup(i, &iters, None);
                    return Err(e);
                }
            };
            let mut using = true;
            for slot in padding.iter_mut().take(n_iters) {
                if !using {
                    break;
                }
                match step_iter_with(i, &pit, &pnext) {
                    Ok(Some(v)) => *slot = v,
                    Ok(None) => using = false,
                    Err(e) => {
                        close_setup(i, &iters, None);
                        return Err(e);
                    }
                }
            }
            if using {
                // The padding iterator wasn't exhausted: close it (normal completion).
                if let Err(e) = i.iterator_close_normal(&pit) {
                    let e = crate::interpreter::abrupt_value(e);
                    close_setup(i, &iters, None);
                    return Err(e);
                }
            }
        }
    }

    let obj = Object::iterator_helper(
        i.extra_protos
            .get("%IteratorHelperPrototype%")
            .or_else(|| i.extra_protos.get("%IteratorPrototype%"))
            .cloned(),
    );
    set_helper_slot(&obj, "zip_iters", i.make_array(iters));
    set_helper_slot(&obj, "zip_nexts", i.make_array(nexts));
    set_helper_slot(
        &obj,
        "zip_state",
        i.make_array(vec![Value::Bool(false); n_iters]),
    );
    set_helper_slot(&obj, "zip_mode", Value::from_string(mode.clone()));
    set_helper_slot(&obj, "zip_pad", i.make_array(padding));
    set_helper_slot(&obj, "zip_finished", Value::Bool(false));
    if keyed {
        let karr = i.make_array(keys.into_iter().map(Value::from_string).collect());
        set_helper_slot(&obj, "zip_keys", karr);
    }
    Ok(Value::Obj(obj))
}

/// Snapshot the keys of a non-proxy object, including the virtual integer indices of a typed
/// array. Keep only the initial bounds, not the element values: user code can resize the buffer
/// between copying two keys. Stored keys are already ordered (indices, strings, then symbols).
pub(crate) fn untrapped_own_keys(
    i: &Interp,
    o: &Gc,
    ta: Option<&TaInfo>,
) -> impl Iterator<Item = Rc<str>> {
    let mut stored = o.borrow().props.ordered_keys();
    let len = ta.map_or(0, |info| {
        stored.retain(|k| i.canonical_numeric_index(k).is_none());
        i.ta_len(info).unwrap_or(0)
    });
    (0..len).map(|idx| Rc::from(idx.to_string())).chain(stored)
}

/// Read an enumerable own property at the time it is visited. A target setter may have
/// invalidated a later element, or a getter may have deleted or hidden an expando.
pub(crate) fn enumerable_own_value(
    i: &mut Interp,
    source: &Value,
    o: &Gc,
    ta: Option<&TaInfo>,
    key: &str,
) -> Result<Option<Value>, Abrupt> {
    if let Some(info) = ta {
        match i.ta_index_kind(info, key) {
            TaIndex::Element(idx) => return Ok(Some(i.ta_read(info, idx))),
            TaIndex::Exotic => return Ok(None),
            TaIndex::Ordinary => {}
        }
    }
    if o.borrow().props.get(key).is_some_and(|p| p.enumerable()) {
        i.get_member(source, key).map(Some)
    } else {
        Ok(None)
    }
}

fn ordinary_own_keys_ordered(i: &Interp, o: &Gc) -> Vec<String> {
    untrapped_own_keys(i, o, ta_info(i, o).as_ref())
        .map(|key| key.to_string())
        .collect()
}

/// IteratorCloseAll over the zip iterator's still-open inputs, in reverse order. With a pending
/// error (`err`) all close errors are swallowed and the pending error is returned; on a normal
/// completion the first close error wins (later closes still run but are swallowed).
fn zip_close_open(i: &mut Interp, this: &Value, err: Option<Value>) -> Result<(), Value> {
    let iters = helper_slot(this, "zip_iters");
    let state = helper_slot(this, "zip_state");
    let n = match &iters {
        Value::Obj(o) => i.array_length(o),
        _ => 0,
    };
    let mut pending = err;
    for j in (0..n).rev() {
        let closed = ab(i.get_member(&state, &j.to_string()))?;
        if i.to_boolean(&closed) {
            continue;
        }
        ab(i.set_member(&state, &j.to_string(), Value::Bool(true)))?;
        let it = ab(i.get_member(&iters, &j.to_string()))?;
        if pending.is_some() {
            i.iterator_close(&it);
        } else if let Err(e) = i.iterator_close_normal(&it) {
            pending = Some(crate::interpreter::abrupt_value(e));
        }
    }
    match pending {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// %IteratorHelperPrototype%.return for zip: close every still-open input in reverse order. The
/// close runs in the executing state, and the first close error wins (later ones are swallowed).
fn zip_return(i: &mut Interp, this: Value) -> Result<Value, Value> {
    let finished = helper_slot(&this, "zip_finished");
    if i.to_boolean(&finished) {
        return Ok(iter_result(i, Value::Undefined, true));
    }
    let running = helper_slot(&this, "zip_running");
    if i.to_boolean(&running) {
        return Err(i.make_error("TypeError", "Iterator.zip iterator is already running"));
    }
    let o = this.as_obj().unwrap().clone();
    let started = helper_slot(&this, "zip_started");
    let res = if i.to_boolean(&started) {
        // Suspended at a yield: the close runs in the executing state and the
        // generator completes afterwards.
        set_helper_slot(&o, "zip_running", Value::Bool(true));
        let res = zip_close_open(i, &this, None);
        set_helper_slot(&o, "zip_running", Value::Bool(false));
        set_helper_slot(&o, "zip_finished", Value::Bool(true));
        res
    } else {
        // Suspended-start: the generator completes first, then the inputs close
        // (reentrant next/return during the close see the completed state).
        set_helper_slot(&o, "zip_finished", Value::Bool(true));
        zip_close_open(i, &this, None)
    };
    res?;
    Ok(iter_result(i, Value::Undefined, true))
}

fn zip_next(i: &mut Interp, this: Value) -> Result<Value, Value> {
    // GeneratorValidate: re-entering the running zip iterator throws.
    let running = helper_slot(&this, "zip_running");
    if i.to_boolean(&running) {
        return Err(i.make_error("TypeError", "Iterator.zip iterator is already running"));
    }
    let finished = helper_slot(&this, "zip_finished");
    if i.to_boolean(&finished) {
        return Ok(iter_result(i, Value::Undefined, true));
    }
    let Some(o) = this.as_obj().cloned() else {
        return Err(i.make_error("TypeError", "next called on an incompatible receiver"));
    };
    set_helper_slot(&o, "zip_started", Value::Bool(true));
    set_helper_slot(&o, "zip_running", Value::Bool(true));
    let res = zip_step(i, this);
    set_helper_slot(&o, "zip_running", Value::Bool(false));
    let done = match &res {
        Err(_) => true,
        Ok(r) => matches!(r, Value::Obj(ro) if matches!(
            ro.borrow().props.get("done").map(|p| p.value()),
            Some(Value::Bool(true))
        )),
    };
    if done {
        set_helper_slot(&o, "zip_finished", Value::Bool(true));
    }
    res
}

/// One lockstep round of the zip closure.
fn zip_step(i: &mut Interp, this: Value) -> Result<Value, Value> {
    let iters = helper_slot(&this, "zip_iters");
    let nexts = helper_slot(&this, "zip_nexts");
    let state = helper_slot(&this, "zip_state");
    let pad = helper_slot(&this, "zip_pad");
    let mode_v = helper_slot(&this, "zip_mode");
    let mode = ab(i.to_string(&mode_v))?.to_string();
    let n = match &iters {
        Value::Obj(o) => i.array_length(o),
        _ => 0,
    };
    if n == 0 {
        return Ok(iter_result(i, Value::Undefined, true));
    }
    let mark = |i: &mut Interp, state: &Value, j: usize| -> Result<(), Value> {
        ab(i.set_member(state, &j.to_string(), Value::Bool(true)))
    };
    let mut values = vec![Value::Undefined; n];
    for j in 0..n {
        let closed = ab(i.get_member(&state, &j.to_string()))?;
        if i.to_boolean(&closed) {
            // An exhausted input in `longest` mode contributes its padding value.
            values[j] = ab(i.get_member(&pad, &j.to_string()))?;
            continue;
        }
        let it = ab(i.get_member(&iters, &j.to_string()))?;
        let nx = ab(i.get_member(&nexts, &j.to_string()))?;
        match step_iter_with(i, &it, &nx) {
            Ok(Some(v)) => values[j] = v,
            Ok(None) => {
                mark(i, &state, j)?;
                match mode.as_str() {
                    "shortest" => {
                        zip_close_open(i, &this, None)?;
                        return Ok(iter_result(i, Value::Undefined, true));
                    }
                    "strict" => {
                        if j != 0 {
                            let e = i.make_error(
                                "TypeError",
                                "Iterator.zip strict: input iterators have different lengths",
                            );
                            return Err(zip_close_open(i, &this, Some(e)).unwrap_err());
                        }
                        // The first input finished: every other input must be done too
                        // (checked with IteratorStep — `done` is read, values are not).
                        for k in 1..n {
                            let kit = ab(i.get_member(&iters, &k.to_string()))?;
                            let knx = ab(i.get_member(&nexts, &k.to_string()))?;
                            let res = (|i: &mut Interp| -> Result<bool, Value> {
                                if !knx.is_callable() {
                                    return Err(i.make_error(
                                        "TypeError",
                                        "iterator.next is not a function",
                                    ));
                                }
                                let r = ab(i.call(knx.clone(), kit.clone(), &[]))?;
                                if !matches!(r, Value::Obj(_)) {
                                    return Err(i.make_error(
                                        "TypeError",
                                        "iterator result is not an object",
                                    ));
                                }
                                let d = ab(i.get_member(&r, "done"))?;
                                Ok(i.to_boolean(&d))
                            })(i);
                            match res {
                                Err(e) => {
                                    mark(i, &state, k)?;
                                    return Err(zip_close_open(i, &this, Some(e)).unwrap_err());
                                }
                                Ok(true) => mark(i, &state, k)?,
                                Ok(false) => {
                                    let e = i.make_error(
                                        "TypeError",
                                        "Iterator.zip strict: input iterators have different lengths",
                                    );
                                    return Err(zip_close_open(i, &this, Some(e)).unwrap_err());
                                }
                            }
                        }
                        return Ok(iter_result(i, Value::Undefined, true));
                    }
                    _ => {
                        // longest: exhausted inputs are padded; finish when all are done.
                        values[j] = ab(i.get_member(&pad, &j.to_string()))?;
                        let mut any_open = false;
                        for k in 0..n {
                            let c = ab(i.get_member(&state, &k.to_string()))?;
                            if !i.to_boolean(&c) {
                                any_open = true;
                                break;
                            }
                        }
                        if !any_open {
                            return Ok(iter_result(i, Value::Undefined, true));
                        }
                    }
                }
            }
            Err(e) => {
                mark(i, &state, j)?;
                return Err(zip_close_open(i, &this, Some(e)).unwrap_err());
            }
        }
    }
    // finishResults: zip yields an Array; zipKeyed a null-prototype object keyed like the input.
    let keys = helper_slot(&this, "zip_keys");
    let result = if matches!(keys, Value::Obj(_)) {
        let o = Object::new(None);
        for (j, v) in values.into_iter().enumerate() {
            let k = ab(i.get_member(&keys, &j.to_string()))?;
            let k = match k {
                Value::Str(s) => s.to_string(),
                other => ab(i.to_string(&other))?.to_string(),
            };
            o.borrow_mut()
                .props
                .insert(k, Property::data(v, true, true, true));
        }
        Value::Obj(o)
    } else {
        i.make_array(values)
    };
    Ok(iter_result(i, result, false))
}

/// `Iterator.concat`'s iterator: opens each captured iterable in order and yields its values.
fn concat_step(i: &mut Interp, this: Value) -> Result<Value, Value> {
    loop {
        let cur = helper_slot(&this, "ih_src");
        if matches!(cur, Value::Undefined) {
            // Open the next item's iterator (or finish).
            let idx = helper_slot(&this, "cc_idx");
            let idx = ab(i.to_number(&idx))? as usize;
            let methods = helper_slot(&this, "cc_methods");
            let mlen = match &methods {
                Value::Obj(o) => i.array_length(o),
                _ => 0,
            };
            if idx >= mlen {
                return Ok(iter_result(i, Value::Undefined, true));
            }
            let items = helper_slot(&this, "cc_items");
            let item = ab(i.get_member(&items, &idx.to_string()))?;
            let method = ab(i.get_member(&methods, &idx.to_string()))?;
            let iter = ab(i.call(method, item, &[]))?;
            if !matches!(iter, Value::Obj(_)) {
                return Err(i.make_error("TypeError", "@@iterator did not return an object"));
            }
            let next = ab(i.get_member(&iter, "next"))?;
            set_helper_slot(this.as_obj().unwrap(), "ih_src", iter);
            set_helper_slot(this.as_obj().unwrap(), "ih_next", next);
            set_helper_slot(
                this.as_obj().unwrap(),
                "cc_idx",
                Value::Num((idx + 1) as f64),
            );
        }
        let cur = helper_slot(&this, "ih_src");
        let next = helper_slot(&this, "ih_next");
        match step_iter_with(i, &cur, &next)? {
            Some(v) => return Ok(iter_result(i, v, false)),
            None => set_helper_slot(this.as_obj().unwrap(), "ih_src", Value::Undefined),
        }
    }
}

/// GetIteratorFlattenable returning the iterator object: a string (when allowed) or an object's
/// @@iterator, or the object itself when it has no @@iterator (it's already an iterator).
fn get_iterator_flattenable(
    i: &mut Interp,
    v: &Value,
    allow_strings: bool,
) -> Result<Value, Value> {
    if !(matches!(v, Value::Obj(_)) || (allow_strings && matches!(v, Value::Str(_)))) {
        return Err(i.make_error("TypeError", "value is not iterable"));
    }
    let iter_key = i
        .iterator_sym
        .clone()
        .map(|s| Interp::sym_key(&s))
        .unwrap_or_default();
    let itf = ab(i.get_member(v, &iter_key))?;
    let iter = if matches!(itf, Value::Undefined | Value::Null) {
        v.clone()
    } else if itf.is_callable() {
        ab(i.call(itf, v.clone(), &[]))?
    } else {
        return Err(i.make_error("TypeError", "@@iterator is not callable"));
    };
    if !matches!(iter, Value::Obj(_)) {
        return Err(i.make_error("TypeError", "iterator is not an object"));
    }
    Ok(iter)
}

fn iter_helper_next(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    // Brand check: only real iterator-helper objects carry the [[UnderlyingIterator]] slots (a
    // generator also inherits from %IteratorPrototype% but must be rejected here).
    if has_helper_slot(&this, "zip_iters") {
        return zip_next(i, this);
    }
    if !has_helper_slot(&this, "ih_kind") {
        return Err(i.make_error("TypeError", "next called on an incompatible receiver"));
    }
    // GeneratorValidate: re-entering a running helper throws.
    let running = helper_slot(&this, "ih_running");
    if i.to_boolean(&running) {
        return Err(i.make_error("TypeError", "iterator helper is already running"));
    }
    // A helper that has already finished stays done (and never re-touches the source).
    let done = helper_slot(&this, "ih_done");
    if i.to_boolean(&done) {
        return Ok(iter_result(i, Value::Undefined, true));
    }
    let Some(o) = this.as_obj().cloned() else {
        return Err(i.make_error("TypeError", "next called on an incompatible receiver"));
    };
    set_helper_slot(&o, "ih_gstarted", Value::Bool(true));
    set_helper_slot(&o, "ih_running", Value::Bool(true));
    let res = iter_helper_step(i, this);
    set_helper_slot(&o, "ih_running", Value::Bool(false));
    // Any completion — a done result or a throw — moves the helper to the completed state.
    let finished = match &res {
        Err(_) => true,
        Ok(r) => matches!(r, Value::Obj(ro) if matches!(
            ro.borrow().props.get("done").map(|p| p.value()),
            Some(Value::Bool(true))
        )),
    };
    if finished {
        set_helper_slot(&o, "ih_done", Value::Bool(true));
    }
    res
}

fn iter_helper_step(i: &mut Interp, this: Value) -> Result<Value, Value> {
    let kind_v = helper_slot(&this, "ih_kind");
    let kind = ab(i.to_string(&kind_v))?;
    if &*kind == "concat" {
        return concat_step(i, this);
    }
    let src = helper_slot(&this, "ih_src");
    let inext = helper_slot(&this, "ih_next");
    let f = helper_slot(&this, "ih_fn");
    let count_v = helper_slot(&this, "ih_count");
    let count = ab(i.to_number(&count_v))?;
    match &*kind {
        "map" => match step_iter_with(i, &src, &inext)? {
            None => Ok(iter_result(i, Value::Undefined, true)),
            Some(v) => {
                let mv = match i.call(f, Value::Undefined, &[v, Value::Num(count)]) {
                    Ok(r) => r,
                    Err(e) => {
                        i.iterator_close(&src);
                        return Err(crate::interpreter::abrupt_value(e));
                    }
                };
                set_helper_slot(
                    this.as_obj().unwrap(),
                    "ih_count",
                    Value::Num(count + 1.0),
                );
                Ok(iter_result(i, mv, false))
            }
        },
        "filter" => {
            let mut k = count;
            loop {
                match step_iter_with(i, &src, &inext)? {
                    None => return Ok(iter_result(i, Value::Undefined, true)),
                    Some(v) => {
                        let r = match i.call(
                            f.clone(),
                            Value::Undefined,
                            &[v.clone(), Value::Num(k)],
                        ) {
                            Ok(r) => r,
                            Err(e) => {
                                i.iterator_close(&src);
                                return Err(crate::interpreter::abrupt_value(e));
                            }
                        };
                        k += 1.0;
                        if i.to_boolean(&r) {
                            set_helper_slot(this.as_obj().unwrap(), "ih_count", Value::Num(k));
                            return Ok(iter_result(i, v, false));
                        }
                    }
                }
            }
        }
        "take" => {
            let nv = helper_slot(&this, "ih_n");
            let n = ab(i.to_number(&nv))?;
            if count >= n {
                set_helper_slot(this.as_obj().unwrap(), "ih_done", Value::Bool(true));
                ab(i.iterator_close_normal(&src))?;
                return Ok(iter_result(i, Value::Undefined, true));
            }
            set_helper_slot(
                this.as_obj().unwrap(),
                "ih_count",
                Value::Num(count + 1.0),
            );
            match step_iter_with(i, &src, &inext)? {
                None => Ok(iter_result(i, Value::Undefined, true)),
                Some(v) => Ok(iter_result(i, v, false)),
            }
        }
        "chunks" | "windows" => {
            let size = ab(i.to_number(&f))? as usize;
            let windows = &*kind == "windows";
            let obj = this.as_obj().unwrap();
            // Keep the overlap separate from the array exposed to the caller.
            let mut group = Vec::new();
            let mut partial = !windows;
            if windows {
                let tail = helper_slot(&this, "ih_tail");
                if let Value::Obj(_) = tail {
                    set_helper_slot(obj, "ih_tail", Value::Undefined);
                    group = create_list_from_array_like(i, &tail)?;
                } else {
                    // Only a source shorter than the first window can yield a partial.
                    partial = matches!(helper_slot(&this, "ih_partial"), Value::Bool(true));
                }
            }
            // Grow as values arrive, even for sizes up to 2^32 - 1.
            while group.len() < size {
                let Some(value) = step_iter_with(i, &src, &inext)? else {
                    set_helper_slot(obj, "ih_done", Value::Bool(true));
                    if !partial || group.is_empty() {
                        return Ok(iter_result(i, Value::Undefined, true));
                    }
                    break;
                };
                group.push(value);
            }
            if windows && group.len() == size && size > 1 {
                set_helper_slot(obj, "ih_tail", i.make_array(group[1..].to_vec()));
            }
            let array = i.make_array(group);
            Ok(iter_result(i, array, false))
        }
        "drop" => {
            let started_v = helper_slot(&this, "ih_started");
            let started = i.to_boolean(&started_v);
            if !started {
                let nv = helper_slot(&this, "ih_n");
                let n = ab(i.to_number(&nv))? as usize;
                for _ in 0..n {
                    if step_result_with(i, &src, &inext)?.is_none() {
                        // Exhausted while skipping: the helper completes here — no further
                        // step of the underlying iterator.
                        let o = this.as_obj().unwrap();
                        set_helper_slot(o, "ih_started", Value::Bool(true));
                        set_helper_slot(o, "ih_done", Value::Bool(true));
                        return Ok(iter_result(i, Value::Undefined, true));
                    }
                }
                set_helper_slot(this.as_obj().unwrap(), "ih_started", Value::Bool(true));
            }
            match step_iter_with(i, &src, &inext)? {
                None => Ok(iter_result(i, Value::Undefined, true)),
                Some(v) => Ok(iter_result(i, v, false)),
            }
        }
        "flatMap" => {
            let mut c = count;
            loop {
                // Drain the active inner iterator first (lazily — it may be infinite).
                let inner = helper_slot(&this, "ih_inner");
                if matches!(inner, Value::Obj(_)) {
                    let inext = helper_slot(&this, "ih_inner_next");
                    match step_iter_with(i, &inner, &inext) {
                        Ok(Some(v)) => return Ok(iter_result(i, v, false)),
                        Ok(None) => {
                            set_helper_slot(this.as_obj().unwrap(), "ih_inner", Value::Undefined);
                            continue;
                        }
                        Err(e) => {
                            // An abrupt inner step closes the outer iterator with the same error.
                            i.iterator_close(&src);
                            return Err(e);
                        }
                    }
                }
                // Refill: map the next outer value to an iterable and open it.
                match step_iter_with(i, &src, &inext)? {
                    None => return Ok(iter_result(i, Value::Undefined, true)),
                    Some(v) => {
                        let mapped = match i.call(f.clone(), Value::Undefined, &[v, Value::Num(c)])
                        {
                            Ok(m) => m,
                            Err(e) => {
                                i.iterator_close(&src);
                                return Err(crate::interpreter::abrupt_value(e));
                            }
                        };
                        c += 1.0;
                        set_helper_slot(this.as_obj().unwrap(), "ih_count", Value::Num(c));
                        // GetIteratorFlattenable (reject primitives), fetching `next` once.
                        let opened = (|i: &mut Interp| -> Result<(Value, Value), Value> {
                            let it = get_iterator_flattenable(i, &mapped, false)?;
                            let n = ab(i.get_member(&it, "next"))?;
                            Ok((it, n))
                        })(i);
                        match opened {
                            Ok((it, n)) => {
                                set_helper_slot(this.as_obj().unwrap(), "ih_inner", it);
                                set_helper_slot(this.as_obj().unwrap(), "ih_inner_next", n);
                            }
                            Err(e) => {
                                i.iterator_close(&src);
                                return Err(e);
                            }
                        }
                    }
                }
            }
        }
        _ => Ok(iter_result(i, Value::Undefined, true)),
    }
}

/// Build an Array Iterator over `target`. `kind`: 0 = values, 1 = keys, 2 = [key, value] entries.
fn make_array_iterator(i: &mut Interp, target: Value, kind: u8) -> Value {
    make_array_iterator_at(i, target, kind, 0)
}

pub(crate) fn make_array_iterator_at(i: &Interp, target: Value, kind: u8, index: u32) -> Value {
    let proto = i
        .extra_protos
        .get("%ArrayIteratorPrototype%")
        .cloned()
        .or_else(|| i.extra_protos.get("%IteratorPrototype%").cloned());
    let state = ArrayIterator {
        target,
        index: index as usize,
        kind,
    };
    Value::Obj(Object::new_with_parts(
        proto,
        Props::default(),
        Exotic::ArrayIterator(Box::new(state)),
    ))
}

/// `next()` for a String Iterator: advance one code point through the iterated string. The
/// `si_str` slot doubles as the brand check.
fn string_iter_next(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    let o = match &this {
        Value::Obj(o) if has_helper_slot(&this, "si_str") => o.clone(),
        _ => {
            return Err(i.make_error(
                "TypeError",
                "String Iterator next called on an incompatible receiver",
            ));
        }
    };
    let s = match helper_slot(&this, "si_str") {
        Value::Str(s) => s,
        _ => return Ok(i.iter_result_obj(Value::Undefined, true)),
    };
    let idx = match helper_slot(&this, "si_index") {
        Value::Num(n) => n as usize,
        _ => 0,
    };
    let mut rest = s[idx.min(s.len())..].chars();
    let Some(ch) = rest.next() else {
        // Exhausted: clear the string so the iterator stays done.
        set_helper_slot(&o, "si_str", Value::Undefined);
        return Ok(i.iter_result_obj(Value::Undefined, true));
    };
    // A smuggled surrogate pair is one code point: yield both scalars together.
    if let Some(next) = rest.next() {
        if crate::jstr::paired_char(ch, next).is_some() {
            let end = idx + ch.len_utf8() + next.len_utf8();
            set_helper_slot(&o, "si_index", Value::Num(end as f64));
            return Ok(i.iter_result_obj(Value::str(&s[idx..end]), false));
        }
    }
    set_helper_slot(&o, "si_index", Value::Num((idx + ch.len_utf8()) as f64));
    Ok(i.iter_result_obj(Value::str(ch), false))
}

/// `next()` for a generator object built by `make_generator`: walk the buffered values, then throw
/// any stored error, then return `{ value: <return>, done: true }`.
/// Drive a generator's coroutine with a resume signal, returning its `{value, done}` (or propagating
/// a throw). The generators map doubles as the brand check.
fn drive_generator(
    i: &mut Interp,
    this: &Value,
    signal: crate::coroutine::Resume,
) -> Result<Value, Value> {
    use crate::coroutine::{Resume, Suspend};
    let key = match this {
        Value::Obj(o) => Rc::as_ptr(o) as usize,
        _ => return Err(i.make_error("TypeError", "Generator method called on a non-generator")),
    };
    let mut coro = match i.generators.remove(&key) {
        Some(c) => c,
        None => return Err(i.make_error("TypeError", "Generator method called on a non-generator")),
    };
    if coro.done() {
        i.generators.insert(key, coro);
        return match signal {
            Resume::Throw(e) => Err(e),
            Resume::Return(v) => Ok(iter_result(i, v, true)),
            Resume::Next(_) => Ok(iter_result(i, Value::Undefined, true)),
        };
    }
    let suspend = coro.resume(i, signal);
    i.generators.insert(key, coro);
    // A `yield*` forwards the inner iterator's result object unwrapped.
    let raw = std::mem::take(&mut i.yield_raw_result);
    match suspend {
        Suspend::Yield(v) if raw && matches!(v, Value::Obj(_)) => Ok(v),
        Suspend::Yield(v) => Ok(iter_result(i, v, false)),
        Suspend::Done(v) => Ok(iter_result(i, v, true)),
        Suspend::Throw(e) => Err(e),
        Suspend::Await(_) => Err(i.make_error("TypeError", "await in a non-async generator")),
    }
}

pub(crate) fn generator_next(i: &mut Interp, this: Value, args: &[Value]) -> Result<Value, Value> {
    drive_generator(i, &this, crate::coroutine::Resume::Next(arg(args, 0)))
}

/// `gen.return(v)`: inject a return completion at the suspended `yield` (runs any `finally`).
pub(crate) fn generator_return(
    i: &mut Interp,
    this: Value,
    args: &[Value],
) -> Result<Value, Value> {
    drive_generator(i, &this, crate::coroutine::Resume::Return(arg(args, 0)))
}

/// `gen.throw(e)`: inject a throw at the suspended `yield`.
pub(crate) fn generator_throw(i: &mut Interp, this: Value, args: &[Value]) -> Result<Value, Value> {
    drive_generator(i, &this, crate::coroutine::Resume::Throw(arg(args, 0)))
}
fn async_gen_drive(
    i: &mut Interp,
    this: &Value,
    signal: crate::coroutine::Resume,
) -> Result<Value, Value> {
    let r = i.new_promise();
    match this {
        // Brand check: the receiver must be an actual async generator instance; a mismatch
        // rejects the returned promise rather than throwing.
        Value::Obj(o) if i.async_gens.contains(&(Rc::as_ptr(o) as usize)) => {
            i.drive_async_gen(Rc::as_ptr(o) as usize, r.clone(), signal)
        }
        _ => {
            let e = i.make_error(
                "TypeError",
                "AsyncGenerator method called on an incompatible receiver",
            );
            i.reject_promise(&r, e);
        }
    }
    Ok(r)
}
pub(crate) fn async_generator_next(
    i: &mut Interp,
    this: Value,
    a: &[Value],
) -> Result<Value, Value> {
    async_gen_drive(i, &this, crate::coroutine::Resume::Next(arg(a, 0)))
}
pub(crate) fn async_generator_return(
    i: &mut Interp,
    this: Value,
    a: &[Value],
) -> Result<Value, Value> {
    async_gen_drive(i, &this, crate::coroutine::Resume::Return(arg(a, 0)))
}
pub(crate) fn async_generator_throw(
    i: &mut Interp,
    this: Value,
    a: &[Value],
) -> Result<Value, Value> {
    async_gen_drive(i, &this, crate::coroutine::Resume::Throw(arg(a, 0)))
}
/// Microtask reactions that re-drive an async generator when an awaited value settles. `args` is
/// `[keyMarker, resultPromise, settledValue]`.
pub(crate) fn async_gen_react_fulfil(
    i: &mut Interp,
    _t: Value,
    a: &[Value],
) -> Result<Value, Value> {
    let key = match arg(a, 0) {
        Value::Num(n) => n as usize,
        _ => return Ok(Value::Undefined),
    };
    i.drive_async_gen_inner(key, arg(a, 1), crate::coroutine::Resume::Next(arg(a, 2)));
    Ok(Value::Undefined)
}
pub(crate) fn async_gen_react_reject(
    i: &mut Interp,
    _t: Value,
    a: &[Value],
) -> Result<Value, Value> {
    let key = match arg(a, 0) {
        Value::Num(n) => n as usize,
        _ => return Ok(Value::Undefined),
    };
    i.drive_async_gen_inner(key, arg(a, 1), crate::coroutine::Resume::Throw(arg(a, 2)));
    Ok(Value::Undefined)
}
/// AsyncGeneratorAwaitReturn settled: complete the generator and settle the request promise.
/// `args` is `[keyMarker, resultPromise, settledValue]`.
pub(crate) fn async_gen_return_fulfil(
    i: &mut Interp,
    _t: Value,
    a: &[Value],
) -> Result<Value, Value> {
    let key = match arg(a, 0) {
        Value::Num(n) => n as usize,
        _ => return Ok(Value::Undefined),
    };
    let (r, x) = (arg(a, 1), arg(a, 2));
    if let Some(mut coro) = i.generators.remove(&key) {
        if !coro.done() {
            let _ = coro.resume(i, crate::coroutine::Resume::Return(x.clone()));
        }
        i.generators.insert(key, coro);
    }
    let res = i.iter_result_obj(x, true);
    i.resolve_promise(&r, res);
    i.finish_async_gen_step(key);
    Ok(Value::Undefined)
}
pub(crate) fn async_gen_return_reject(
    i: &mut Interp,
    _t: Value,
    a: &[Value],
) -> Result<Value, Value> {
    let key = match arg(a, 0) {
        Value::Num(n) => n as usize,
        _ => return Ok(Value::Undefined),
    };
    let (r, e) = (arg(a, 1), arg(a, 2));
    if let Some(mut coro) = i.generators.remove(&key) {
        if !coro.done() {
            let _ = coro.resume(i, crate::coroutine::Resume::Throw(e.clone()));
        }
        i.generators.insert(key, coro);
    }
    i.reject_promise(&r, e);
    i.finish_async_gen_step(key);
    Ok(Value::Undefined)
}
pub(crate) fn async_iterator_key(i: &Interp) -> Option<Rc<str>> {
    well_known_key(i, "asyncIterator")
}

fn norm_index(n: f64, len: i64) -> i64 {
    // ToIntegerOrInfinity: NaN maps to 0 (undefined args are handled by callers).
    if n.is_nan() {
        return 0;
    }
    let i = if n.is_infinite() {
        if n > 0.0 {
            len
        } else {
            -len - 1
        }
    } else {
        n as i64
    };
    if i < 0 {
        (len + i).max(0)
    } else {
        i.min(len)
    }
}

/// GroupBy: call the callback for each value as the iterator produces it and pass the key and the
/// value to `add`. An error from the callback or from `add` closes the iterator.
fn group_by(
    i: &mut Interp,
    args: &[Value],
    name: &str,
    mut add: impl FnMut(&mut Interp, Value, Value) -> Result<(), Value>,
) -> Result<(), Value> {
    use crate::bytecode::array_iterator_step;
    let (items, cb) = (arg(args, 0), arg(args, 1));
    if !cb.is_callable() {
        return Err(i.make_error("TypeError", format!("{name} callback is not callable")));
    }
    let (iter, next) = ab(match items {
        Value::Obj(_) => array_iterator_step::start_loop(i, items),
        _ => i.get_iterator_protocol(&items),
    })?;
    let mut slots = [iter, next];
    let mut index = 0;
    loop {
        let step = match array_iterator_step::step(i, &mut slots, 0, 1) {
            Some(value) => value,
            None => ab(i.iterator_step(&slots[0], &slots[1]))?,
        };
        let Some(value) = step else { return Ok(()) };
        let added = if index < crate::interpreter::MAX_ARRAY_OP_LEN {
            let call_args = [value.clone(), Value::Num(index as f64)];
            ab(i.call(cb.clone(), Value::Undefined, &call_args)).and_then(|key| add(i, key, value))
        } else {
            Err(i.make_error("RangeError", "iterator produced too many values"))
        };
        if let Err(e) = added {
            i.iterator_close(&array_iterator_step::for_close(i, &slots, 0));
            return Err(e);
        }
        index += 1;
    }
}

fn same_value_zero(a: &Value, b: &Value) -> bool {
    if let (Value::Num(x), Value::Num(y)) = (a, b) {
        if x.is_nan() && y.is_nan() {
            return true;
        }
    }
    match (a, b) {
        (Value::Num(x), Value::Num(y)) => x == y,
        _ => same_value(a, b),
    }
}

// ---------------------------------------------------------------------------------------------
// String / Number / Boolean / Math / errors / globals
// ---------------------------------------------------------------------------------------------

/// Canonicalize the locale argument to toLocale{Lower,Upper}Case and return its language subtag
/// (lowercased), or `None` when no locale was supplied. Invalid locales throw RangeError.
#[cfg(feature = "intl")]
fn locale_case_lang(i: &mut Interp, locales: &Value) -> Result<Option<String>, Value> {
    let list = crate::intl::canonicalize_locale_list(i, locales)?;
    Ok(list
        .first()
        .and_then(|l| l.split('-').next())
        .map(|s| s.to_ascii_lowercase()))
}

/// Without ECMA-402 the locale argument is ignored: default (root) case mapping.
#[cfg(not(feature = "intl"))]
fn locale_case_lang(_i: &mut Interp, _locales: &Value) -> Result<Option<String>, Value> {
    Ok(None)
}

/// Language-sensitive lowercasing. Turkish/Azeri map the dotted/dotless I pair specially; all other
/// languages use the default Unicode mapping.
/// The canonical combining class used by the SpecialCasing conditions (0 = base).
fn ccc(cp: u32) -> u8 {
    crate::unicode_norm_impl::ccc(cp)
}

/// From `chars[k+1..]`, the index of a COMBINING DOT ABOVE reachable across marks of combining
/// class other than 0/230 (the SpecialCasing After_I / After_Soft_Dotted scan), if any.
fn absorbable_dot_above(chars: &[char], k: usize) -> Option<usize> {
    let mut j = k + 1;
    while let Some(&m) = chars.get(j) {
        if m == '\u{0307}' {
            return Some(j);
        }
        match ccc(m as u32) {
            0 | 230 => return None,
            _ => j += 1,
        }
    }
    None
}

/// SpecialCasing More_Above: `chars[k]` is followed by a class-230 mark with no intervening
/// class 0/230 character.
fn more_above(chars: &[char], k: usize) -> bool {
    let mut j = k + 1;
    while let Some(&m) = chars.get(j) {
        match ccc(m as u32) {
            230 => return true,
            0 => return false,
            _ => j += 1,
        }
    }
    false
}

/// Unicode Soft_Dotted (the subset with lowercase dots that interact with case mapping).
fn is_soft_dotted(cp: u32) -> bool {
    matches!(
        cp,
        0x69 | 0x6A
            | 0x12F
            | 0x249
            | 0x268
            | 0x29D
            | 0x2B2
            | 0x3F3
            | 0x456
            | 0x458
            | 0x1D62
            | 0x1D96
            | 0x1DA4
            | 0x1DA8
            | 0x1E2D
            | 0x1ECB
            | 0x2071
            | 0x2148..=0x2149
            | 0x2C7C
            | 0x1D422..=0x1D423
            | 0x1D456..=0x1D457
            | 0x1D48A..=0x1D48B
            | 0x1D4BE..=0x1D4BF
            | 0x1D4F2..=0x1D4F3
            | 0x1D526..=0x1D527
            | 0x1D55A..=0x1D55B
            | 0x1D58E..=0x1D58F
            | 0x1D5C2..=0x1D5C3
            | 0x1D5F6..=0x1D5F7
            | 0x1D62A..=0x1D62B
            | 0x1D65E..=0x1D65F
            | 0x1D692..=0x1D693
            | 0x1DF1A
            | 0x1E04C..=0x1E04D
            | 0x1E068
    )
}

fn locale_lower(s: &str, lang: Option<&str>) -> String {
    match lang {
        Some("tr") | Some("az") => {
            let chars: Vec<char> = s.chars().collect();
            let mut out = String::with_capacity(s.len());
            let mut k = 0;
            while k < chars.len() {
                match chars[k] {
                    '\u{0130}' => out.push('i'), // İ → i
                    'I' => {
                        // After_I: a following combining dot above (reachable across non-0/230
                        // marks) is absorbed and I lowercases dotted; otherwise → dotless ı.
                        if let Some(dj) = absorbable_dot_above(&chars, k) {
                            out.push('i');
                            for &m in &chars[k + 1..dj] {
                                out.push(m);
                            }
                            k = dj;
                        } else {
                            out.push('\u{0131}');
                        }
                    }
                    c => out.extend(c.to_lowercase()),
                }
                k += 1;
            }
            out
        }
        Some("lt") => {
            // Lithuanian retains the dot above a lowercased I/J/Į when further above-marks
            // follow, and bakes it into the dotted-accent capitals.
            let chars: Vec<char> = s.chars().collect();
            let mut out = String::with_capacity(s.len());
            for (k, &c) in chars.iter().enumerate() {
                match c {
                    'I' if more_above(&chars, k) => out.push_str("i\u{0307}"),
                    'J' if more_above(&chars, k) => out.push_str("j\u{0307}"),
                    '\u{012E}' if more_above(&chars, k) => out.push_str("\u{012F}\u{0307}"),
                    '\u{00CC}' => out.push_str("i\u{0307}\u{0300}"),
                    '\u{00CD}' => out.push_str("i\u{0307}\u{0301}"),
                    '\u{0128}' => out.push_str("i\u{0307}\u{0303}"),
                    c => out.extend(c.to_lowercase()),
                }
            }
            out
        }
        _ => s.to_lowercase(),
    }
}

/// Language-sensitive uppercasing (Turkish/Azeri dotted-I, Lithuanian dot-above removal, Greek
/// accent removal).
fn locale_upper(s: &str, lang: Option<&str>) -> String {
    match lang {
        Some("el") => greek_upper::to_upper(s),
        Some("tr") | Some("az") => {
            let mut out = String::with_capacity(s.len());
            for c in s.chars() {
                match c {
                    'i' => out.push('\u{0130}'), // i → İ
                    '\u{0131}' => out.push('I'), // ı → I
                    c => out.extend(c.to_uppercase()),
                }
            }
            out
        }
        Some("lt") => {
            // A combining dot above after a soft-dotted base disappears when uppercasing.
            let chars: Vec<char> = s.chars().collect();
            let mut out = String::with_capacity(s.len());
            let mut k = 0;
            while k < chars.len() {
                let c = chars[k];
                out.extend(c.to_uppercase());
                if is_soft_dotted(c as u32) {
                    if let Some(dj) = absorbable_dot_above(&chars, k) {
                        for &m in &chars[k + 1..dj] {
                            out.push(m);
                        }
                        k = dj;
                    }
                }
                k += 1;
            }
            out
        }
        _ => s.to_uppercase(),
    }
}

/// `String.prototype.charCodeAt` (named: the JIT's call-IC fill compares the fn pointer to
/// tag intrinsic entries — see `bytecode::INTRINSIC_ASCII_CODE_UNIT`).
pub(crate) fn nf_char_code_at(
    i: &mut crate::interpreter::Interp,
    this: Value,
    args: &[Value],
) -> Result<Value, Value> {
    let s = this_string(i, &this)?;
    let n = ab(i.to_number(&arg(args, 0)))?;
    Ok(i.char_code_at_number(&s, n))
}

/// `String.prototype.charAt` (named so the JIT call IC can prove and tag its exact identity).
pub(crate) fn nf_char_at(
    i: &mut crate::interpreter::Interp,
    this: Value,
    args: &[Value],
) -> Result<Value, Value> {
    let s = this_string(i, &this)?;
    let n = ab(i.to_number(&arg(args, 0)))?;
    let idx = if n.is_nan() { 0.0 } else { n.trunc() };
    if idx < 0.0 || !idx.is_finite() {
        return Ok(Value::str(""));
    }
    Ok(match i.unit_at(&s, idx as usize) {
        Some(u) => Value::Str(crate::jstr::unit_lstr(u)),
        None => Value::str(""),
    })
}

pub(crate) fn nf_string_concat(
    i: &mut Interp,
    this: Value,
    args: &[Value],
) -> Result<Value, Value> {
    let mut s = match this {
        Value::Str(s) => s,
        _ => this_string(i, &this)?,
    };
    for a in args {
        // Borrow primitive strings or format exact integers on the stack.
        // Other arguments still undergo observable ToString in order.
        let mut buf = [0; 11];
        let converted;
        let suffix = match a {
            Value::Str(text) => Some(text.as_str()),
            Value::Num(n) => crate::jstr::integer_digits(*n, &mut buf),
            _ => None,
        };
        let suffix = match suffix {
            Some(text) => text,
            None => {
                converted = ab(i.to_string(a))?;
                converted.as_str()
            }
        };
        if crate::jstr::needs_join_fixup(&s, suffix) {
            s = crate::jstr::concat(&s, suffix).into();
        } else if !s.append_in_place(suffix) {
            s = s.concat_grown(suffix);
        }
        if s.len() > MAX_STR_LEN {
            return Err(i.make_error("RangeError", "Invalid string length"));
        }
    }
    Ok(Value::Str(s))
}

/// RequireObjectCoercible(this), then ToString(this). String wrappers take the generic path:
/// their `@@toPrimitive`, `toString` and `valueOf` are observable and can be overridden.
fn this_string(i: &mut Interp, this: &Value) -> Result<crate::lstr::LStr, Value> {
    match this {
        Value::Str(s) => Ok(s.clone()),
        // String.prototype methods RequireObjectCoercible(this): null/undefined → TypeError.
        Value::Undefined | Value::Null => Err(i.make_error(
            "TypeError",
            "String.prototype method called on null or undefined",
        )),
        _ => ab(i.to_string(this)),
    }
}

/// ECMAScript WhiteSpace + LineTerminator excludes NEL (U+0085) and includes BOM (U+FEFF).
fn is_js_ws(c: char) -> bool {
    (c != '\u{0085}' && c.is_whitespace()) || c == '\u{FEFF}'
}

/// IsRegExp(arg): true if it has a truthy `@@match`, or (fallback) is a compiled RegExp object.
fn arg_is_regexp(i: &mut Interp, v: &Value) -> Result<bool, Value> {
    if let Value::Obj(o) = v {
        if let Some(k) = well_known_key(i, "match") {
            let m = ab(i.get_member(v, &k))?;
            if !matches!(m, Value::Undefined | Value::Null) {
                return Ok(i.to_boolean(&m));
            }
        }
        return Ok(i.regexps.contains_key(&(Rc::as_ptr(o) as usize)));
    }
    Ok(false)
}

/// ToIntegerOrInfinity of an optional position argument, clamped to `[0, len]`.
fn str_clamp_pos(i: &mut Interp, v: Option<&Value>, len: i64) -> Result<usize, Value> {
    let n = match v {
        Some(v) if !matches!(v, Value::Undefined) => ab(i.to_number(v))?,
        _ => 0.0,
    };
    let n = if n.is_nan() { 0 } else { n.trunc() as i64 };
    Ok(n.clamp(0, len) as usize)
}

// With primitive operands and a known ASCII receiver there are no hooks
// to invoke and byte offsets coincide with UTF-16 indices. An omitted or
// NaN position starts a reverse search at the end and a forward one at 0.
fn ascii_search<const REVERSE: bool>(receiver: &Value, args: &[Value]) -> Option<Value> {
    let (Value::Str(s), Some(Value::Str(needle))) = (receiver, args.first()) else {
        return None;
    };
    if !s.ascii_hint() {
        return None;
    }
    let pos = match args.get(1) {
        Some(Value::Num(n)) if !n.is_nan() => (*n as usize).min(s.len()),
        None | Some(Value::Undefined | Value::Num(_)) => {
            if REVERSE {
                s.len()
            } else {
                0
            }
        }
        _ => return None,
    };
    let found = if REVERSE {
        let prefix = &s[..pos.saturating_add(needle.len()).min(s.len())];
        if needle.len() == 1 {
            prefix.rfind(needle.as_bytes()[0] as char)
        } else {
            prefix.rfind(&**needle)
        }
    } else {
        let suffix = &s[pos..];
        let offset = if needle.len() == 1 {
            suffix.find(needle.as_bytes()[0] as char)
        } else {
            suffix.find(&**needle)
        };
        offset.map(|n| n + pos)
    };
    Some(Value::Num(found.map_or(-1.0, |n| n as f64)))
}

/// CreateHTML (Annex B): wrap the coerced `this` string in `<tag attr="value">…</tag>`.
fn create_html(
    i: &mut Interp,
    this: Value,
    tag: &str,
    attr: &str,
    value: &Value,
) -> Result<Value, Value> {
    let s = this_string(i, &this)?;
    let mut p = format!("<{tag}");
    if !attr.is_empty() {
        let v = ab(i.to_string(value))?;
        p.push_str(&format!(" {attr}=\"{}\"", v.replace('"', "&quot;")));
    }
    Ok(Value::from_string(format!("{p}>{s}</{tag}>")))
}

pub(crate) fn nf_string_replace(
    i: &mut Interp,
    this: Value,
    args: &[Value],
) -> Result<Value, Value> {
    if matches!(this, Value::Undefined | Value::Null) {
        return Err(i.make_error(
            "TypeError",
            "String.prototype.replace called on null or undefined",
        ));
    }
    // Two primitive strings require no observable coercions. Check the live
    // symbol method, flags and exec before committing to the matcher.
    if let (Value::Str(input), [search @ Value::Obj(obj), Value::Str(replacement), ..]) =
        (&this, args)
    {
        if !i.multi_realm()
            && i.depth + 3 < crate::interpreter::MAX_EVAL_DEPTH
            && !replacement.contains('$')
        {
            if let Some((re, first)) =
                direct_replace_target(i, obj).filter(|_| regexp_replace_method_is_canonical(i))
            {
                // Preserve the skipped native call's allocation-limit check
                // before the first observable lastIndex write.
                ab(i.gc_check_amortized())?;
                if re.global {
                    set_throw(i, search, "lastIndex", Value::Num(0.0))?;
                }
                return regexp::replace_literal(i, obj, &re, first, input, replacement);
            }
        }
    }
    // An object search value with a @@replace method handles the operation.
    let search = arg(args, 0);
    if matches!(search, Value::Obj(_)) {
        if let Some(key) = well_known_key(i, "replace") {
            let replacer = ab(i.get_member(&search, &key))?;
            if !matches!(replacer, Value::Undefined | Value::Null) {
                if !replacer.is_callable() {
                    return Err(i.make_error("TypeError", "@@replace is not callable"));
                }
                return ab(i.call(replacer, search.clone(), &[this.clone(), arg(args, 1)]));
            }
        }
    }
    let s = this_string(i, &this)?;
    let pat = ab(i.to_string(&arg(args, 0)))?;
    let repl = prep_repl(i, &arg(args, 1))?;
    if crate::jstr::search_can_split_pair(&s, &pat) {
        return replace_units(i, &repl, &pat, &s, false, MAX_STR_LEN);
    }
    match s.find(pat.as_ref()) {
        None => Ok(Value::Str(s)),
        Some(pos) => {
            let matched = &s[pos..pos + pat.len()];
            let rep = string_replacement(i, &repl, matched, &s, MatchAt::Byte(pos))?;
            Ok(joined_string(format!(
                "{}{}{}",
                &s[..pos],
                rep,
                &s[pos + pat.len()..]
            )))
        }
    }
}

pub(crate) fn nf_string_match(i: &mut Interp, this: Value, a: &[Value]) -> Result<Value, Value> {
    // RequireObjectCoercible(this), then dispatch to an Object regexp's @@match.
    if matches!(this, Value::Undefined | Value::Null) {
        return Err(i.make_error(
            "TypeError",
            "String.prototype.match called on null or undefined",
        ));
    }
    let regexp = arg(a, 0);
    // A plain non-global RegExp with just its own lastIndex cannot
    // override @@match, flags or exec. Guard all inherited getters live.
    // Keep RegExpBuiltinExec for captures, sticky updates and legacy statics.
    if let (Value::Str(_), Value::Obj(o)) = (&this, &regexp) {
        if !i.multi_realm()
            && i.depth + 3 < crate::interpreter::MAX_EVAL_DEPTH
            && o.borrow().props.observed_instance_capacity() == 1
            && inherited_exec_program(i, o).is_some_and(|re| !re.global)
            && regexp_literal_match_is_canonical(i)
        {
            return regexp_exec(i, regexp, &[this]);
        }
    }
    if matches!(regexp, Value::Obj(_)) {
        if let Some(key) = well_known_key(i, "match") {
            let matcher = ab(i.get_member(&regexp, &key))?;
            if !matches!(matcher, Value::Undefined | Value::Null) {
                if !matcher.is_callable() {
                    return Err(i.make_error("TypeError", "@@match is not callable"));
                }
                return ab(i.call(matcher, regexp.clone(), std::slice::from_ref(&this)));
            }
        }
    }
    // Otherwise build a RegExp from the argument and invoke its @@match.
    let s = this_string(i, &this)?;
    let pattern = if matches!(regexp, Value::Undefined) {
        String::new()
    } else {
        ab(i.to_string(&regexp))?.to_string()
    };
    let rx = ab(i.make_regexp(&pattern, ""))?;
    let key = well_known_key(i, "match").unwrap();
    let matcher = ab(i.get_member(&rx, &key))?;
    ab(i.call(matcher, rx, &[Value::Str(s)]))
}

pub(crate) fn nf_string_split(i: &mut Interp, this: Value, args: &[Value]) -> Result<Value, Value> {
    // RequireObjectCoercible(this), then dispatch to an Object separator's @@split.
    if matches!(this, Value::Undefined | Value::Null) {
        return Err(i.make_error(
            "TypeError",
            "String.prototype.split called on null or undefined",
        ));
    }
    let separator = arg(args, 0);
    if matches!(separator, Value::Obj(_)) {
        if let Some(key) = well_known_key(i, "split") {
            let splitter = ab(i.get_member(&separator, &key))?;
            if !matches!(splitter, Value::Undefined | Value::Null) {
                if !splitter.is_callable() {
                    return Err(i.make_error("TypeError", "@@split is not callable"));
                }
                return ab(i.call(splitter, separator.clone(), &[this.clone(), arg(args, 1)]));
            }
        }
    }
    let s = this_string(i, &this)?;
    if s.len() > MAX_ARRAY_OP_LEN {
        return Err(i.make_error("RangeError", "string too large to split in this engine"));
    }
    // `limit` (ToUint32) caps the number of pieces; 0 → empty result — but ToString of the
    // separator is observable BEFORE the zero-limit shortcut.
    let limit = match arg(args, 1) {
        Value::Undefined => u32::MAX as usize,
        v => {
            let n = ab(i.to_number(&v))?;
            to_uint32(n) as usize
        }
    };
    let is_live_regexp =
        matches!(&arg(args, 0), Value::Obj(o) if i.regexps.contains_key(&(Rc::as_ptr(o) as usize)));
    let sep_str: Option<Rc<str>> = match &arg(args, 0) {
        Value::Undefined => None,
        _ if is_live_regexp => None,
        v => Some(ab(i.to_string(v))?.into()),
    };
    if limit == 0 {
        return Ok(i.make_array(Vec::new()));
    }
    // Regex separator: split on each match (group captures are inserted between pieces).
    if let Value::Obj(o) = &arg(args, 0) {
        if i.regexps.contains_key(&(Rc::as_ptr(o) as usize)) {
            let re = i.regexps[&(Rc::as_ptr(o) as usize)].clone();
            let text = i.re_text(re.unicode, &s);
            let mut parts = Vec::new();
            let mut last = 0;
            'outer: for caps in regex_find_all(&re, &text).map_err(|_| regexp_exhausted(i))? {
                let (a, b) = caps[0].unwrap();
                // Skip a zero-width match at the very start or end of the string.
                if a == b && (b == 0 || a >= text.len()) {
                    continue;
                }
                parts.push(Value::from_string(text.slice(last, a)));
                if parts.len() >= limit {
                    break;
                }
                for g in 1..=re.ngroups {
                    parts.push(match caps[g] {
                        Some((x, y)) => Value::from_string(text.slice(x, y)),
                        None => Value::Undefined,
                    });
                    if parts.len() >= limit {
                        break 'outer;
                    }
                }
                last = b;
            }
            if parts.len() < limit {
                parts.push(Value::from_string(text.slice(last, text.len())));
            }
            parts.truncate(limit);
            return Ok(i.make_array(parts));
        }
    }
    match sep_str {
        None => Ok(i.make_array(vec![Value::Str(s)])),
        Some(sep) => {
            // Splitting on "" yields one piece per UTF-16 code unit (a surrogate pair
            // becomes its two lone halves).
            let parts: Vec<Value> = if sep.is_empty() {
                crate::jstr::units(&s)
                    .into_iter()
                    .take(limit)
                    .map(|u| Value::Str(crate::jstr::unit_lstr(u)))
                    .collect()
            } else if crate::jstr::search_can_split_pair(&s, &sep) {
                let (text, needle) = (crate::jstr::units(&s), crate::jstr::units(&sep));
                let piece = |units: &[u16]| Value::from_string(crate::jstr::from_units(units));
                let mut parts = Vec::new();
                let mut last = 0;
                for at in crate::jstr::unit_matches(&text, &needle) {
                    parts.push(piece(&text[last..at]));
                    last = at + needle.len();
                    if parts.len() >= limit {
                        return Ok(i.make_array(parts));
                    }
                }
                parts.push(piece(&text[last..]));
                parts
            } else {
                s.split(sep.as_ref()).take(limit).map(Value::str).collect()
            };
            Ok(i.make_array(parts))
        }
    }
}

pub(crate) fn nf_string_ctor(i: &mut Interp, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let s = match args.first() {
        None => Value::str(""),
        // `String(sym)` stringifies a symbol to its descriptive string; `new String(sym)`
        // instead throws (via ToString below).
        Some(Value::Sym(s)) if !i.constructing => Value::from_string(format!(
            "Symbol({})",
            s.description.as_deref().unwrap_or("")
        )),
        Some(v) => Value::Str(ab(i.to_string(v))?),
    };
    maybe_box(i, s)
}

pub(crate) fn nf_from_char_code(
    i: &mut Interp,
    _this: Value,
    args: &[Value],
) -> Result<Value, Value> {
    // The common single-unit case also shares charAt's ASCII storage.
    let unit = |n: f64| {
        if (0.0..65536.0).contains(&n) {
            n as u16
        } else {
            to_uint32(n) as u16
        }
    };
    if let [arg] = args {
        let n = ab(i.to_number(arg))?;
        return Ok(Value::Str(crate::jstr::unit_lstr(unit(n))));
    }
    let mut units = Vec::with_capacity(args.len());
    for a in args {
        units.push(unit(ab(i.to_number(a))?));
    }
    // UTF-16 decode: a surrogate pair combines into one code point; a lone half is smuggled
    // (see `jstr`), so the resulting string round-trips its exact unit sequence.
    Ok(Value::from_string(crate::jstr::from_units(&units)))
}

fn install_string(it: &mut Interp) {
    let sp = it.string_proto.clone();
    // String.prototype[@@iterator]: a lazy String Iterator over the receiver, by code point.
    if let Some(sym) = it.iterator_sym.clone() {
        let f = it.make_native("[Symbol.iterator]", 0, |i, this, _| {
            let s = this_string(i, &this)?;
            let obj =
                Object::iterator_helper(i.extra_protos.get("%StringIteratorPrototype%").cloned());
            set_helper_slot(&obj, "si_str", Value::Str(s));
            set_helper_slot(&obj, "si_index", Value::Num(0.0));
            Ok(Value::Obj(obj))
        });
        sp.borrow_mut()
            .props
            .insert(Interp::sym_key(&sym), Property::builtin(Value::Obj(f)));
    }
    it.def_method(&sp, "toString", 0, |i, this, _| string_this_value(i, &this));
    it.def_method(&sp, "valueOf", 0, |i, this, _| string_this_value(i, &this));
    it.def_method(&sp, "charAt", 1, nf_char_at);
    it.def_method(&sp, "charCodeAt", 1, nf_char_code_at);
    it.def_method(&sp, "indexOf", 1, |i, this, args| {
        if let Some(found) = ascii_search::<false>(&this, args) {
            return Ok(found);
        }
        let s = this_string(i, &this)?;
        let needle = ab(i.to_string(&arg(args, 0)))?;
        if let crate::interpreter::StrUnits::Ascii = i.units_of(&s) {
            // Byte index == unit index; a non-ASCII needle simply can't occur.
            let pos = str_clamp_pos(i, args.get(1), s.len() as i64)?.min(s.len());
            let r = s[pos..].find(&*needle).map(|k| (pos + k) as f64);
            return Ok(Value::Num(r.unwrap_or(-1.0)));
        }
        let chars = i.units_full(&s);
        let nchars = i.units_full(&needle);
        let len = chars.len() as i64;
        let pos = str_clamp_pos(i, args.get(1), len)?;
        let nlen = nchars.len();
        let result = (pos..=chars.len())
            .find(|&start| start + nlen <= chars.len() && chars[start..start + nlen] == nchars[..]);
        Ok(Value::Num(result.map(|r| r as f64).unwrap_or(-1.0)))
    });
    it.def_method(&sp, "lastIndexOf", 1, |i, this, args| {
        if let Some(found) = ascii_search::<true>(&this, args) {
            return Ok(found);
        }
        let s = this_string(i, &this)?;
        let needle = ab(i.to_string(&arg(args, 0)))?;
        // Optional `position`: search for the last occurrence starting at or before it.
        let position = ab(i.to_number(&arg(args, 1)))?;
        // Unlike indexOf, NaN (including an omitted position) means +Infinity.
        let limit = if position.is_nan() {
            usize::MAX
        } else {
            position as usize
        };
        // Position bounds the start of the match, so include the whole needle
        // in the searchable prefix. ASCII byte offsets are UTF-16 offsets.
        let found = match i.units_of(&s) {
            crate::interpreter::StrUnits::Ascii => {
                let end = limit.saturating_add(needle.len()).min(s.len());
                s[..end].rfind(&*needle)
            }
            crate::interpreter::StrUnits::Units(chars) => {
                let units = i.units_full(&needle);
                if units.is_empty() {
                    Some(limit.min(chars.len()))
                } else {
                    let end = limit.saturating_add(units.len()).min(chars.len());
                    chars[..end].windows(units.len()).rposition(|w| w == *units)
                }
            }
        };
        Ok(Value::Num(found.map_or(-1.0, |n| n as f64)))
    });
    it.def_method(&sp, "toLocaleLowerCase", 0, |i, this, args| {
        let s = this_string(i, &this)?;
        let lang = locale_case_lang(i, &arg(args, 0))?;
        Ok(Value::from_string(locale_lower(&s, lang.as_deref())))
    });
    it.def_method(&sp, "toLocaleUpperCase", 0, |i, this, args| {
        let s = this_string(i, &this)?;
        let lang = locale_case_lang(i, &arg(args, 0))?;
        Ok(Value::from_string(locale_upper(&s, lang.as_deref())))
    });
    it.def_method(&sp, "normalize", 0, |i, this, args| {
        let s = this_string(i, &this)?;
        let form = match arg(args, 0) {
            Value::Undefined => "NFC".to_string(),
            v => ab(i.to_string(&v))?.to_string(),
        };
        if !matches!(form.as_str(), "NFC" | "NFD" | "NFKC" | "NFKD") {
            return Err(i.make_error(
                "RangeError",
                "The normalization form should be one of NFC, NFD, NFKC, NFKD",
            ));
        }
        let cps = crate::jstr::code_points(&s);
        let out = crate::unicode_norm_impl::normalize(&cps, &form);
        Ok(Value::from_string(crate::jstr::from_code_points(&out)))
    });
    // For these three searches an ASCII needle at the default boundary can
    // use UTF-8 directly even in mixed text. It cannot split a multibyte scalar.
    it.def_method(&sp, "includes", 1, |i, this, args| {
        let s = this_string(i, &this)?;
        if arg_is_regexp(i, &arg(args, 0))? {
            return Err(i.make_error("TypeError", "argument must not be a regular expression"));
        }
        let needle = ab(i.to_string(&arg(args, 0)))?;
        if needle.ascii_hint() && matches!(args.get(1), None | Some(Value::Undefined)) {
            return Ok(Value::Bool(s.contains(&*needle)));
        }
        if s.ascii_hint() {
            let pos = str_clamp_pos(i, args.get(1), s.len() as i64)?;
            return Ok(Value::Bool(s[pos..].contains(&*needle)));
        }
        let chars = i.units_full(&s);
        let len = chars.len() as i64;
        let pos = str_clamp_pos(i, args.get(1), len)?;
        let nchars = i.units_full(&needle);
        let found = (pos..=chars.len())
            .any(|k| k + nchars.len() <= chars.len() && chars[k..k + nchars.len()] == nchars[..]);
        Ok(Value::Bool(found))
    });
    it.def_method(&sp, "startsWith", 1, |i, this, args| {
        let s = this_string(i, &this)?;
        if arg_is_regexp(i, &arg(args, 0))? {
            return Err(i.make_error("TypeError", "argument must not be a regular expression"));
        }
        let needle = ab(i.to_string(&arg(args, 0)))?;
        if needle.ascii_hint() && matches!(args.get(1), None | Some(Value::Undefined)) {
            return Ok(Value::Bool(s.starts_with(&*needle)));
        }
        if s.ascii_hint() {
            let pos = str_clamp_pos(i, args.get(1), s.len() as i64)?;
            return Ok(Value::Bool(s[pos..].starts_with(&*needle)));
        }
        let chars = i.units_full(&s);
        let len = chars.len() as i64;
        let pos = str_clamp_pos(i, args.get(1), len)?;
        let nchars = i.units_full(&needle);
        Ok(Value::Bool(
            pos + nchars.len() <= chars.len() && chars[pos..pos + nchars.len()] == nchars[..],
        ))
    });
    it.def_method(&sp, "endsWith", 1, |i, this, args| {
        let s = this_string(i, &this)?;
        if arg_is_regexp(i, &arg(args, 0))? {
            return Err(i.make_error("TypeError", "argument must not be a regular expression"));
        }
        let needle = ab(i.to_string(&arg(args, 0)))?;
        if needle.ascii_hint() && matches!(args.get(1), None | Some(Value::Undefined)) {
            return Ok(Value::Bool(s.ends_with(&*needle)));
        }
        let len = i.str_len(&s) as i64;
        // endsWith's optional argument is the END position (default = length).
        let end = match args.get(1) {
            Some(v) if !matches!(v, Value::Undefined) => str_clamp_pos(i, Some(v), len)?,
            _ => len as usize,
        };
        if s.ascii_hint() {
            return Ok(Value::Bool(s[..end].ends_with(&*needle)));
        }
        let chars = i.units_full(&s);
        let nchars = i.units_full(&needle);
        Ok(Value::Bool(
            end >= nchars.len() && chars[end - nchars.len()..end] == nchars[..],
        ))
    });
    it.def_method(&sp, "slice", 2, nf_string_slice);
    string_substring::install(it, &sp);
    // Annex B B.2.3.1 String.prototype.substr(start, length).
    it.def_method(&sp, "substr", 2, |i, this, args| {
        let s = this_string(i, &this)?;
        let chars = i.units_full(&s);
        let size = chars.len() as i64;
        let n = ab(i.to_number(&arg(args, 0)))?;
        // ToIntegerOrInfinity truncates first, so -0.5 is +0, not a from-the-end index.
        let n = n.trunc();
        let mut start = if n.is_nan() {
            0
        } else if n < 0.0 {
            (size + n as i64).max(0)
        } else {
            (n as i64).min(size)
        };
        let len = match arg(args, 1) {
            Value::Undefined => size,
            v => {
                let l = ab(i.to_number(&v))?;
                if l.is_nan() {
                    0
                } else {
                    (l as i64).max(0)
                }
            }
        };
        let count = len.min(size - start).max(0);
        if count <= 0 {
            return Ok(Value::from_string(String::new()));
        }
        if start < 0 {
            start = 0;
        }
        Ok(Value::from_string(crate::jstr::from_units(
            &chars[start as usize..(start + count) as usize],
        )))
    });
    // Annex B B.2.3 HTML-wrapper methods (CreateHTML): each wraps the string in a tag.
    it.def_method(&sp, "anchor", 1, |i, t, a| {
        create_html(i, t, "a", "name", &arg(a, 0))
    });
    it.def_method(&sp, "link", 1, |i, t, a| {
        create_html(i, t, "a", "href", &arg(a, 0))
    });
    it.def_method(&sp, "fontcolor", 1, |i, t, a| {
        create_html(i, t, "font", "color", &arg(a, 0))
    });
    it.def_method(&sp, "fontsize", 1, |i, t, a| {
        create_html(i, t, "font", "size", &arg(a, 0))
    });
    it.def_method(&sp, "big", 0, |i, t, _| {
        create_html(i, t, "big", "", &Value::Undefined)
    });
    it.def_method(&sp, "blink", 0, |i, t, _| {
        create_html(i, t, "blink", "", &Value::Undefined)
    });
    it.def_method(&sp, "bold", 0, |i, t, _| {
        create_html(i, t, "b", "", &Value::Undefined)
    });
    it.def_method(&sp, "fixed", 0, |i, t, _| {
        create_html(i, t, "tt", "", &Value::Undefined)
    });
    it.def_method(&sp, "italics", 0, |i, t, _| {
        create_html(i, t, "i", "", &Value::Undefined)
    });
    it.def_method(&sp, "small", 0, |i, t, _| {
        create_html(i, t, "small", "", &Value::Undefined)
    });
    it.def_method(&sp, "strike", 0, |i, t, _| {
        create_html(i, t, "strike", "", &Value::Undefined)
    });
    it.def_method(&sp, "sub", 0, |i, t, _| {
        create_html(i, t, "sub", "", &Value::Undefined)
    });
    it.def_method(&sp, "sup", 0, |i, t, _| {
        create_html(i, t, "sup", "", &Value::Undefined)
    });
    it.def_method(&sp, "toUpperCase", 0, |i, this, _| {
        Ok(Value::from_string(this_string(i, &this)?.to_uppercase()))
    });
    it.def_method(&sp, "toLowerCase", 0, |i, this, _| {
        Ok(Value::from_string(this_string(i, &this)?.to_lowercase()))
    });
    it.def_method(&sp, "isWellFormed", 0, |i, this, _| {
        let s = this_string(i, &this)?;
        Ok(Value::Bool(!crate::jstr::has_lone_surrogate(&s)))
    });
    it.def_method(&sp, "toWellFormed", 0, |i, this, _| {
        let s = this_string(i, &this)?;
        Ok(match crate::jstr::replace_lone_surrogates(&s) {
            Some(fixed) => Value::from_string(fixed),
            None => Value::Str(s),
        })
    });
    it.def_method(&sp, "trim", 0, |i, this, _| {
        Ok(Value::from_string(
            this_string(i, &this)?.trim_matches(is_js_ws).to_string(),
        ))
    });
    it.def_method(&sp, "localeCompare", 1, |i, this, args| {
        // RequireObjectCoercible + ToString this, then delegate to Intl.Collator.
        let a = Value::Str(this_string(i, &this)?);
        let b = Value::Str(ab(i.to_string(&arg(args, 0)))?);
        intl_delegate(
            i,
            "Collator",
            arg(args, 1),
            arg(args, 2),
            "compare",
            &[a, b],
        )
    });
    it.def_method(&sp, "toLocaleString", 0, |i, this, _| {
        Ok(Value::Str(this_string(i, &this)?))
    });
    it.def_method(&sp, "concat", 1, nf_string_concat);
    it.def_method(&sp, "repeat", 1, |i, this, args| {
        let s = this_string(i, &this)?;
        let n = ab(i.to_number(&arg(args, 0)))?.trunc();
        if n < 0.0 || n.is_infinite() {
            return Err(i.make_error("RangeError", "invalid count value"));
        }
        let count = n as usize;
        if s.len().saturating_mul(count) > MAX_STR_LEN {
            return Err(i.make_error("RangeError", "Invalid string length"));
        }
        let out = s.repeat(count);
        Ok(Value::from_string(
            crate::jstr::canonicalize(&out).unwrap_or(out),
        ))
    });
    it.def_method(&sp, "split", 2, nf_string_split);
    it.def_method(&sp, "at", 1, |i, this, args| {
        let s = this_string(i, &this)?;
        let len = i.str_len(&s) as i64;
        let mut idx = ab(i.to_number(&arg(args, 0)))? as i64;
        if idx < 0 {
            idx += len;
        }
        Ok(if idx < 0 || idx >= len {
            Value::Undefined
        } else {
            match i.unit_at(&s, idx as usize) {
                Some(u) => Value::Str(crate::jstr::unit_lstr(u)),
                None => Value::Undefined,
            }
        })
    });
    it.def_method(&sp, "codePointAt", 1, nf_code_point_at);
    it.def_method(&sp, "trimStart", 0, |i, this, _| {
        Ok(Value::from_string(
            this_string(i, &this)?
                .trim_start_matches(is_js_ws)
                .to_string(),
        ))
    });
    it.def_method(&sp, "trimEnd", 0, |i, this, _| {
        Ok(Value::from_string(
            this_string(i, &this)?
                .trim_end_matches(is_js_ws)
                .to_string(),
        ))
    });
    // Annex B aliases: trimLeft/trimRight ARE trimStart/trimEnd (same function objects).
    for (alias, target) in [("trimLeft", "trimStart"), ("trimRight", "trimEnd")] {
        let p = sp.borrow().props.get(target).cloned();
        if let Some(p) = p {
            sp.borrow_mut().props.insert(alias, p);
        }
    }
    it.def_method(&sp, "padStart", 1, |i, this, args| {
        string_pad(i, this, args, true)
    });
    it.def_method(&sp, "padEnd", 1, |i, this, args| {
        string_pad(i, this, args, false)
    });
    it.def_method(&sp, "match", 1, nf_string_match);
    it.def_method(&sp, "search", 1, |i, this, a| {
        // RequireObjectCoercible(this), then dispatch to an Object regexp's @@search.
        if matches!(this, Value::Undefined | Value::Null) {
            return Err(i.make_error(
                "TypeError",
                "String.prototype.search called on null or undefined",
            ));
        }
        let regexp = arg(a, 0);
        if matches!(regexp, Value::Obj(_)) {
            if let Some(key) = well_known_key(i, "search") {
                let searcher = ab(i.get_member(&regexp, &key))?;
                if !matches!(searcher, Value::Undefined | Value::Null) {
                    if !searcher.is_callable() {
                        return Err(i.make_error("TypeError", "@@search is not callable"));
                    }
                    return ab(i.call(searcher, regexp.clone(), std::slice::from_ref(&this)));
                }
            }
        }
        // Otherwise build a RegExp from the argument and invoke its @@search.
        let s = this_string(i, &this)?;
        let pattern = if matches!(regexp, Value::Undefined) {
            String::new()
        } else {
            ab(i.to_string(&regexp))?.to_string()
        };
        let rx = ab(i.make_regexp(&pattern, ""))?;
        let key = well_known_key(i, "search").unwrap();
        let searcher = ab(i.get_member(&rx, &key))?;
        ab(i.call(searcher, rx, &[Value::Str(s)]))
    });
    it.def_method(&sp, "matchAll", 1, |i, this, a| {
        // RequireObjectCoercible(this).
        if matches!(this, Value::Undefined | Value::Null) {
            return Err(i.make_error(
                "TypeError",
                "String.prototype.matchAll called on null or undefined",
            ));
        }
        let regexp = arg(a, 0);
        if !matches!(regexp, Value::Undefined | Value::Null) {
            // A RegExp argument must be global; then dispatch to its @@matchAll if present.
            if arg_is_regexp(i, &regexp)? {
                let flags = ab(i.get_member(&regexp, "flags"))?;
                if matches!(flags, Value::Undefined | Value::Null) {
                    return Err(i.make_error("TypeError", "regexp.flags is null or undefined"));
                }
                let fs = ab(i.to_string(&flags))?;
                if !fs.contains('g') {
                    return Err(i.make_error(
                        "TypeError",
                        "String.prototype.matchAll called with a non-global RegExp",
                    ));
                }
            }
            // Only an Object's @@matchAll is consulted; a primitive goes to the string path.
            if matches!(regexp, Value::Obj(_)) {
                if let Some(key) = well_known_key(i, "matchAll") {
                    let matcher = ab(i.get_member(&regexp, &key))?;
                    if !matches!(matcher, Value::Undefined | Value::Null) {
                        if !matcher.is_callable() {
                            return Err(i.make_error("TypeError", "@@matchAll is not callable"));
                        }
                        return ab(i.call(matcher, regexp.clone(), std::slice::from_ref(&this)));
                    }
                }
            }
        }
        // Otherwise build a global RegExp from the argument and invoke its @@matchAll.
        let s = this_string(i, &this)?;
        let pattern = if matches!(regexp, Value::Undefined) {
            String::new()
        } else {
            ab(i.to_string(&regexp))?.to_string()
        };
        let rx = ab(i.make_regexp(&pattern, "g"))?;
        let key = well_known_key(i, "matchAll").unwrap();
        let matcher = ab(i.get_member(&rx, &key))?;
        ab(i.call(matcher, rx, &[Value::Str(s)]))
    });
    it.def_method(&sp, "replace", 2, nf_string_replace);
    it.def_method(&sp, "replaceAll", 2, |i, this, args| {
        // RequireObjectCoercible(this) — but keep the raw receiver O for @@replace, which runs
        // BEFORE ToString(this).
        if matches!(this, Value::Undefined | Value::Null) {
            return Err(i.make_error(
                "TypeError",
                "String.prototype.replaceAll called on null or undefined",
            ));
        }
        let search = arg(args, 0);
        // Only an *Object* searchValue is inspected for regexp-ness / @@replace; a primitive's
        // Symbol.replace is never accessed.
        if matches!(search, Value::Obj(_)) {
            // A RegExp search value must be global: read `flags`, require it coercible, and check
            // for "g" — a non-global (or missing-flags) regexp is a TypeError.
            if arg_is_regexp(i, &search)? {
                let flags = ab(i.get_member(&search, "flags"))?;
                if matches!(flags, Value::Undefined | Value::Null) {
                    return Err(i.make_error("TypeError", "regexp flags is null or undefined"));
                }
                let flags_str = ab(i.to_string(&flags))?;
                if !flags_str.contains('g') {
                    return Err(i.make_error(
                        "TypeError",
                        "replaceAll must be called with a global RegExp",
                    ));
                }
            }
            // GetMethod(search, @@replace): if present, delegate with the raw receiver O.
            if let Some(key) = well_known_key(i, "replace") {
                let replacer = ab(i.get_member(&search, &key))?;
                if !matches!(replacer, Value::Undefined | Value::Null) {
                    if !replacer.is_callable() {
                        return Err(i.make_error("TypeError", "@@replace is not callable"));
                    }
                    return ab(i.call(replacer, search.clone(), &[this.clone(), arg(args, 1)]));
                }
            }
        }
        let s = this_string(i, &this)?;
        let pat = ab(i.to_string(&arg(args, 0)))?;
        // ToString(replaceValue) happens exactly once, before any matching.
        let repl = prep_repl(i, &arg(args, 1))?;
        if crate::jstr::search_can_split_pair(&s, &pat) {
            return replace_units(i, &repl, &pat, &s, true, MAX_STR_LEN);
        }
        if pat.is_empty() {
            // An empty search matches at every position: insert the replacement between each char.
            let mut out = String::new();
            let mut byte = 0usize;
            for ch in s.chars() {
                out.push_str(&string_replacement(i, &repl, "", &s, MatchAt::Byte(byte))?);
                out.push(ch);
                byte += ch.len_utf8();
            }
            out.push_str(&string_replacement(i, &repl, "", &s, MatchAt::Byte(byte))?);
            return Ok(joined_string(out));
        }
        let mut out = String::new();
        let mut rest = s.as_str();
        let Some(mut pos) = rest.find(pat.as_ref()) else {
            return Ok(Value::Str(s));
        };
        let mut base = 0usize;
        loop {
            out.push_str(&rest[..pos]);
            let rep = string_replacement(i, &repl, pat.as_ref(), &s, MatchAt::Byte(base + pos))?;
            out.push_str(&rep);
            rest = &rest[pos + pat.len()..];
            base += pos + pat.len();
            match rest.find(pat.as_ref()) {
                Some(next) => pos = next,
                None => break,
            }
        }
        out.push_str(rest);
        Ok(joined_string(out))
    });

    let ctor = it.make_native("String", 1, nf_string_ctor);
    ctor.borrow_mut().props.insert(
        "prototype",
        Property::data(Value::Obj(sp.clone()), false, false, false),
    );
    sp.borrow_mut()
        .props
        .insert("constructor", Property::builtin(Value::Obj(ctor.clone())));
    it.def_method(&ctor, "fromCharCode", 1, nf_from_char_code);
    it.def_method(&ctor, "raw", 1, |i, _this, args| {
        let template = arg(args, 0);
        let raw = ab(i.get_member(&template, "raw"))?;
        let raw_obj = to_object_arg(i, raw, "String.raw")?;
        let len = ab(i.to_length(&raw_obj))?;
        let raw = Value::Obj(raw_obj);
        let mut out = String::new();
        for k in 0..len {
            let seg = ab(i.get_member(&raw, &k.to_string()))?;
            out.push_str(&ab(i.to_string(&seg))?);
            if k + 1 < len {
                if let Some(sub) = args.get(k + 1) {
                    out.push_str(&ab(i.to_string(sub))?);
                }
            }
        }
        // A high surrogate ending one part and a low one starting the next form a character.
        Ok(Value::from_string(
            crate::jstr::canonicalize(&out).unwrap_or(out),
        ))
    });
    it.def_method(&ctor, "fromCodePoint", 1, |i, _this, args| {
        let mut s = String::new();
        for a in args {
            let n = ab(i.to_number(a))?;
            // Each argument must be an integer code point in [0, 0x10FFFF].
            if !n.is_finite() || n.fract() != 0.0 || n < 0.0 || n > 0x10FFFF as f64 {
                return Err(i.make_error("RangeError", "Invalid code point"));
            }
            let cp = n as u32;
            if (0xD800..0xE000).contains(&cp) {
                // A lone surrogate is a valid argument: smuggle it (see `jstr`).
                s.push(crate::jstr::smuggle(cp as u16));
            } else if cp >= crate::jstr::SMUGGLE_BASE {
                // A smuggle-range character is canonically its smuggled pair.
                let hi = 0xD800 + ((cp - 0x10000) >> 10);
                let lo = 0xDC00 + ((cp - 0x10000) & 0x3FF);
                s.push(crate::jstr::smuggle(hi as u16));
                s.push(crate::jstr::smuggle(lo as u16));
            } else {
                s.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
            }
        }
        Ok(Value::from_string(s))
    });
    set_builtin(&it.global, "String", Value::Obj(ctor));
}

/// Named entry so the bytecode call cache can recognize and specialize ASCII string slicing.
pub(crate) fn nf_string_slice(i: &mut Interp, this: Value, args: &[Value]) -> Result<Value, Value> {
    let s = this_string(i, &this)?;
    let crate::interpreter::StrUnits::Units(chars) = i.units_of(&s) else {
        let len = s.len() as i64;
        let start = norm_index(ab(i.to_number(&arg(args, 0)))?, len);
        let end = match arg(args, 1) {
            Value::Undefined => len,
            v => norm_index(ab(i.to_number(&v))?, len),
        };
        return Ok(if start < end {
            Value::str(&s[start as usize..end as usize])
        } else {
            Value::str("")
        });
    };
    let len = chars.len() as i64;
    let start = norm_index(ab(i.to_number(&arg(args, 0)))?, len);
    let end = match arg(args, 1) {
        Value::Undefined => len,
        v => norm_index(ab(i.to_number(&v))?, len),
    };
    if start >= end {
        return Ok(Value::str(""));
    }
    // Copy the stored UTF-8 when both boundaries fall between characters; only a boundary inside a
    // surrogate pair needs the code units. The byte scan walks from the start of the string, so a
    // short slice deep inside a long string stays on the cached units (`byte_slice_pays`).
    if crate::jstr::byte_slice_pays(start as usize, end as usize) {
        if let Some((a, b)) = crate::jstr::unit_range_bytes(&s, start as usize, end as usize) {
            return Ok(Value::str(&s[a..b]));
        }
    }
    Ok(Value::from_string(crate::jstr::from_units(
        &chars[start as usize..end as usize],
    )))
}

/// Box a Number/String/Boolean primitive into a wrapper object (right prototype + exotic). Other
/// values pass through unchanged (Symbol/BigInt wrappers are not modeled yet).
fn box_primitive(i: &mut Interp, v: Value) -> Value {
    let (proto, exotic) = match &v {
        Value::Num(n) => (i.number_proto.clone(), Exotic::NumWrap(*n)),
        Value::Bool(b) => (i.boolean_proto.clone(), Exotic::BoolWrap(*b)),
        Value::Str(s) => (i.string_proto.clone(), Exotic::str_wrap(s.clone())),
        Value::Sym(s) => (i.symbol_proto.clone(), Exotic::SymWrap(s.clone())),
        Value::BigInt(n) => match i.extra_protos.get("BigInt").cloned() {
            Some(p) => (p, Exotic::bigint_wrap(n.clone())),
            None => return v,
        },
        _ => return v,
    };
    let obj = Object::new(Some(proto));
    // A String exotic object exposes each character as an own, enumerable, non-writable,
    // non-configurable index property, plus a non-enumerable `length`.
    if let Exotic::StrWrap(s) = &exotic {
        let units = crate::jstr::units(s);
        let mut b = obj.borrow_mut();
        for (idx, u) in units.iter().enumerate() {
            b.props.insert(
                idx.to_string().as_str(),
                Property::data(Value::Str(crate::jstr::unit_lstr(*u)), false, true, false),
            );
        }
        b.props.insert(
            "length",
            Property::data(Value::Num(units.len() as f64), false, false, false),
        );
    }
    obj.borrow_mut().exotic = exotic;
    Value::Obj(obj)
}

/// Box only when a wrapper constructor is invoked via `new` (`new Number(x)` boxes, `Number(x)` does
/// not). The instance prototype honors newTarget (OrdinaryCreateFromConstructor), falling back to
/// newTarget's *realm's* intrinsic when its `prototype` isn't an object.
fn maybe_box(i: &mut Interp, v: Value) -> Result<Value, Value> {
    if !i.constructing {
        return Ok(v);
    }
    let boxed = box_primitive(i, v);
    let nt = i.new_target.clone();
    if let (Value::Obj(o), Value::Obj(_)) = (&boxed, &nt) {
        let key = match o.borrow().exotic {
            Exotic::NumWrap(_) => "Number",
            Exotic::BoolWrap(_) => "Boolean",
            Exotic::StrWrap(_) => "String",
            _ => "",
        };
        if !key.is_empty() {
            match i.get_member(&nt, "prototype") {
                Ok(Value::Obj(p)) => o.borrow_mut().proto = Some(p),
                Ok(_) => {
                    if let Some(p) = ctor_realm_proto(i, &nt, key)? {
                        o.borrow_mut().proto = Some(p);
                    }
                }
                Err(e) => return Err(crate::interpreter::abrupt_value(e)),
            }
        }
    }
    Ok(boxed)
}

fn string_pad(i: &mut Interp, this: Value, args: &[Value], at_start: bool) -> Result<Value, Value> {
    let s = this_string(i, &this)?.to_string();
    let target = ab(i.to_number(&arg(args, 0)))? as usize;
    let cur = crate::jstr::unit_len(&s);
    if cur >= target {
        return Ok(Value::from_string(s));
    }
    let pad = match arg(args, 1) {
        Value::Undefined => " ".to_string(),
        v => ab(i.to_string(&v))?.to_string(),
    };
    if pad.is_empty() {
        return Ok(Value::from_string(s));
    }
    // The limit is in bytes, and a string takes at least one for each unit. This bounds what the
    // filler can take before it is built. Its exact size is checked after that.
    if target > MAX_STR_LEN {
        return Err(i.make_error("RangeError", "Invalid string length"));
    }
    let need = target - cur;
    let pad_units = crate::jstr::units(&pad);
    let fill_units: Vec<u16> = pad_units.iter().copied().cycle().take(need).collect();
    let fill = crate::jstr::from_units(&fill_units);
    if fill.len() + s.len() > MAX_STR_LEN {
        return Err(i.make_error("RangeError", "Invalid string length"));
    }
    Ok(Value::from_string(if at_start {
        format!("{fill}{s}")
    } else {
        format!("{s}{fill}")
    }))
}

/// Compute the replacement text for String.prototype.replace/replaceAll. A function replacer is
/// called with (match, position, whole-string); otherwise `$&` etc. patterns are honored minimally.
/// thisStringValue: a String primitive or wrapper; anything else is a TypeError (the
/// String.prototype toString/valueOf methods are not generic).
fn string_this_value(i: &mut Interp, this: &Value) -> Result<Value, Value> {
    match this {
        Value::Str(s) => Ok(Value::Str(s.clone())),
        Value::Obj(o) => match &o.borrow().exotic {
            Exotic::StrWrap(s) => Ok(Value::Str((**s).clone())),
            _ => Err(i.make_error("TypeError", "not a String object")),
        },
        _ => Err(i.make_error("TypeError", "not a String object")),
    }
}

/// A prepared replacement: the non-callable form is ToString'd exactly once, up front.
enum Repl {
    Fn(Value),
    Text(Rc<str>),
}

fn prep_repl(i: &mut Interp, v: &Value) -> Result<Repl, Value> {
    if v.is_callable() {
        Ok(Repl::Fn(v.clone()))
    } else {
        Ok(Repl::Text(ab(i.to_string(v))?.into()))
    }
}

/// A string assembled from pieces, where a trailing high surrogate can meet a leading low one.
fn joined_string(out: String) -> Value {
    Value::from_string(crate::jstr::canonicalize(&out).unwrap_or(out))
}

/// Where a literal search matched: a byte offset, or a code-unit offset for a match that can
/// start or end inside a surrogate pair.
#[derive(Clone, Copy)]
enum MatchAt<'a> {
    Byte(usize),
    Unit(&'a [u16], usize),
}

/// String.prototype.replace/replaceAll over code units, for searches that can split a pair. A
/// result over `max_len` stored bytes is a RangeError, raised before the buffer grows past it.
fn replace_units(
    i: &mut Interp,
    repl: &Repl,
    search: &str,
    whole: &crate::lstr::LStr,
    all: bool,
    max_len: usize,
) -> Result<Value, Value> {
    let (text, needle) = (crate::jstr::units(whole), crate::jstr::units(search));
    let mut out: Vec<u16> = Vec::with_capacity(text.len());
    let mut stored = 0usize;
    let mut push = |i: &mut Interp, piece: &[u16]| {
        stored += crate::jstr::stored_len_after(out.last().copied(), piece);
        if stored > max_len {
            return Err(i.make_error("RangeError", "Invalid string length"));
        }
        out.extend_from_slice(piece);
        Ok(())
    };
    let mut last = 0;
    let count = if all { usize::MAX } else { 1 };
    for at in crate::jstr::unit_matches(&text, &needle).take(count) {
        push(i, &text[last..at])?;
        let rep = string_replacement(i, repl, search, whole, MatchAt::Unit(&text, at))?;
        push(i, &crate::jstr::units(&rep))?;
        last = at + needle.len();
    }
    push(i, &text[last..])?;
    Ok(Value::from_string(crate::jstr::from_units(&out)))
}

fn string_replacement(
    i: &mut Interp,
    repl: &Repl,
    matched: &str,
    whole: &crate::lstr::LStr,
    at: MatchAt<'_>,
) -> Result<String, Value> {
    if let Repl::Fn(f) = repl {
        // The callback's position argument counts UTF-16 code units, not bytes.
        let unit_pos = match at {
            MatchAt::Byte(pos) => crate::jstr::unit_len(&whole[..pos.min(whole.len())]),
            MatchAt::Unit(_, pos) => pos,
        };
        let r = ab(i.call(
            f.clone(),
            Value::Undefined,
            &[
                Value::str(matched),
                Value::Num(unit_pos as f64),
                Value::Str(whole.clone()),
            ],
        ))?;
        return Ok(ab(i.to_string(&r))?.to_string());
    }
    {
        let template = match repl {
            Repl::Text(t) => t.clone(),
            Repl::Fn(_) => unreachable!(),
        };
        // GetSubstitution for a string match: $$ → $, $& → match, $` → preceding, $' → following.
        // (No captures, so $n and $<name> stay literal.) Growth past the engine's string
        // ceiling dies as a RangeError, not an OOM.
        let tchars: Vec<char> = template.chars().collect();
        let mut out = String::new();
        let mut k = 0;
        while k < tchars.len() {
            if tchars[k] == '$' && k + 1 < tchars.len() {
                match tchars[k + 1] {
                    '$' => {
                        out.push('$');
                        k += 2;
                        continue;
                    }
                    '&' => {
                        out.push_str(matched);
                        k += 2;
                        continue;
                    }
                    '`' => {
                        match at {
                            MatchAt::Byte(pos) => out.push_str(&whole[..pos.min(whole.len())]),
                            MatchAt::Unit(text, pos) => {
                                crate::jstr::append_units(&mut out, &text[..pos])
                            }
                        }
                        k += 2;
                        continue;
                    }
                    '\'' => {
                        match at {
                            MatchAt::Byte(pos) => {
                                out.push_str(whole.get(pos + matched.len()..).unwrap_or(""))
                            }
                            MatchAt::Unit(text, pos) => {
                                let end = pos + crate::jstr::unit_len(matched);
                                crate::jstr::append_units(&mut out, &text[end..])
                            }
                        }
                        k += 2;
                        continue;
                    }
                    _ => {}
                }
            }
            out.push(tchars[k]);
            k += 1;
        }
        Ok(out)
    }
}

fn to_uint32(n: f64) -> u32 {
    if !n.is_finite() || n == 0.0 {
        return 0;
    }
    n.trunc().rem_euclid(4294967296.0) as u32
}

/// A small deterministic PRNG for `Math.random` (lumen has no entropy source; tests only check the
/// `[0, 1)` range, not distribution).
pub(crate) extern "C" fn next_random() -> f64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static STATE: AtomicU64 = AtomicU64::new(0x2545_F491_4F6C_DD1D);
    let mut x = STATE.load(Ordering::Relaxed);
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    STATE.store(x, Ordering::Relaxed);
    (x >> 11) as f64 / (1u64 << 53) as f64
}

fn this_number(i: &mut Interp, this: &Value) -> Result<f64, Value> {
    // thisNumberValue: only a Number primitive or Number wrapper is acceptable.
    match this {
        Value::Num(n) => Ok(*n),
        Value::Obj(o) => match o.borrow().exotic {
            Exotic::NumWrap(n) => Ok(n),
            _ => Err(i.make_error("TypeError", "Number method called on incompatible receiver")),
        },
        _ => Err(i.make_error("TypeError", "Number method called on incompatible receiver")),
    }
}

/// Number.prototype.toExponential's digit selection: the exact decimal expansion of the binary
/// value, rounded to `f` fraction digits with ties away from zero (the spec's "larger n").
/// `shortest` (fractionDigits undefined) picks the minimal digits that round-trip.
fn to_exponential(x: f64, f: usize, shortest: bool) -> String {
    // The sign follows x < 0 exclusively; `+ 0.0` then clears a negative zero so it formats as "0".
    let (sign, x) = if x < 0.0 { ("-", -x) } else { ("", x + 0.0) };
    let fmt_exp = |exp: i32| format!("e{}{}", if exp < 0 { '-' } else { '+' }, exp.abs());
    if shortest {
        let s = format!("{x:e}");
        let (m, e) = s.split_once('e').unwrap();
        let exp: i32 = e.parse().unwrap();
        return format!("{sign}{m}{}", fmt_exp(exp));
    }
    if x == 0.0 {
        let m = if f == 0 {
            "0".to_string()
        } else {
            format!("0.{}", "0".repeat(f))
        };
        return format!("{sign}{m}e+0");
    }
    // 780 fraction digits is past the longest exact decimal expansion of any f64 mantissa, so the
    // digits (including everything after the rounding point) are exact.
    let s = format!("{x:.780e}");
    let (m, e) = s.split_once('e').unwrap();
    let mut exp: i32 = e.parse().unwrap();
    let mut digits: Vec<u8> = m
        .bytes()
        .filter(|b| b.is_ascii_digit())
        .map(|b| b - b'0')
        .collect();
    if digits.len() > f + 1 && digits[f + 1] >= 5 {
        let mut k = f + 1;
        loop {
            if k == 0 {
                digits.insert(0, 1);
                exp += 1;
                break;
            }
            k -= 1;
            if digits[k] == 9 {
                digits[k] = 0;
            } else {
                digits[k] += 1;
                break;
            }
        }
    }
    digits.truncate(f + 1);
    while digits.len() < f + 1 {
        digits.push(0);
    }
    let ds: String = digits.iter().map(|d| (d + b'0') as char).collect();
    let m = if f == 0 {
        ds
    } else {
        format!("{}.{}", &ds[..1], &ds[1..])
    };
    format!("{sign}{m}{}", fmt_exp(exp))
}

#[test]
fn array_copy_observes_species_holes_and_accessors() {
    let mut e = crate::Engine::new();
    e.eval(r#"
        var a=[1,2,3], seen=[];
        var copy=a.slice({valueOf(){a[0]=8;return 0}});
        if(copy.join()!=="8,2,3")throw 1;
        a.constructor={get [Symbol.species](){a[1]=7;return undefined}};
        if(a.slice(1).join()!=="7,3")throw 2;
        var b=[2,3];
        Object.defineProperty(b,Symbol.isConcatSpreadable,{get(){a[0]=0;b[1]=9;return true}});
        if(a.concat(b).join()!=="8,7,3,2,9")throw 3;
        Object.defineProperty(b,0,{get(){delete b[1];return 4}});
        var c=[,1].concat(b,[6]);
        if(0 in c || 3 in c || c.length!==5 || c[2]!==4 || c[4]!==6)throw 4;
        var target=new Proxy({}, {defineProperty(o,k,d){seen.push(k);return Reflect.defineProperty(o,k,d)}});
        a.constructor={[Symbol.species]:function(){return target}};
        if(a.slice()!==target || seen.join()!=="0,1,2,length")throw 5;
        a.constructor={[Symbol.species]:function(){return a}};
        if(a.slice(1)!==a || a.join()!=="7,3")throw 6;
        var keys=[];
        keys["4294967295"]=1;keys["01"]=2;keys["9999999999"]=3;
        if(keys.length!==0)throw 7;
        keys["4294967294"]=4;
        if(keys.length!==4294967295)throw 8;
    "#,false).unwrap();
}

#[cfg(test)]
mod replace_units_tests {
    use super::{replace_units, Repl, Value};
    use crate::interpreter::Interp;

    #[test]
    fn combined_replacements_stop_at_the_string_limit() {
        let mut i = Interp::new();
        let realm = Value::Obj(i.global.clone());
        let Ok(callback) = i.eval_in_realm(&realm, "(() => 'abc')") else {
            panic!("callback did not evaluate");
        };
        let whole = crate::lstr::LStr::from("😀😀😀");
        // Each low half becomes "abc": three stored high halves (4 bytes) and three "abc".
        for repl in [Repl::Text("abc".into()), Repl::Fn(callback)] {
            let mut run = |max| replace_units(&mut i, &repl, "\u{10fe00}", &whole, true, max);
            match run(21) {
                Ok(Value::Str(s)) => assert_eq!(s.len(), 21),
                _ => panic!("a result at the limit must fit"),
            }
            assert!(run(20).is_err());
        }
        // Halves that join take one character's four bytes, not eight.
        let joined = Repl::Text("\u{10fe01}".into());
        let mut run = |max| replace_units(&mut i, &joined, "\u{10fe00}", &whole, true, max);
        assert!(matches!(run(12), Ok(Value::Str(s)) if s.as_str() == "😁😁😁"));
        assert!(run(11).is_err());
    }
}
