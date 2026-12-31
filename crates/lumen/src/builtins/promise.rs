//! Split out of builtins/mod.rs (behavior-preserving move).

use super::*;

fn intrinsic(i: &Interp, value: &Value, key: &str) -> bool {
    value
        .as_obj()
        .is_some_and(|o| Rc::ptr_eq(o, &i.extra_protos[key]))
}

fn promise_resolve(i: &mut Interp, ctor: &Value, v: Value) -> Result<Value, Value> {
    let is_intrinsic_ctor = intrinsic(i, ctor, "%PromiseCtor%");
    // A promise whose `constructor` matches the requested constructor is returned unchanged.
    if is_intrinsic_ctor && has_default_constructor(i, &v) {
        return Ok(v);
    }
    if i.is_promise_value(&v) {
        let c = ab(i.get_member(&v, "constructor"))?;
        if same_value(&c, ctor) {
            return Ok(v);
        }
    }
    if is_intrinsic_ctor {
        let promise = i.new_promise();
        i.resolve_promise(&promise, v);
        return Ok(promise);
    }
    // NewPromiseCapability(C): resolution goes through the capability's own resolve.
    let (promise, resolve_fn, _reject_fn) = new_promise_capability_full(i, ctor)?;
    ab(i.call(resolve_fn, Value::Undefined, &[v]))?;
    Ok(promise)
}

// Check only own descriptors on known ordinary objects. A miss must leave
// every observable read (including accessor calls) to the general path.
pub(crate) fn has_default_constructor(i: &Interp, value: &Value) -> bool {
    let Some(o) = value.as_obj() else {
        return false;
    };
    let b = o.borrow();
    let proto = &i.extra_protos["Promise"];
    matches!(b.exotic, Exotic::Promise(_))
        && b.proto.as_ref().is_some_and(|p| Rc::ptr_eq(p, proto))
        && !b.props.contains("constructor")
        && proto
            .borrow()
            .props
            .get("constructor")
            .is_some_and(|p| !p.accessor() && intrinsic(i, &p.value(), "%PromiseCtor%"))
}

fn has_default_species(i: &Interp) -> bool {
    let Some(key) = well_known_key(i, "species") else {
        return false;
    };
    i.extra_protos["%PromiseCtor%"]
        .borrow()
        .props
        .get(&key)
        .filter(|p| p.accessor())
        .and_then(|p| p.getter().cloned())
        .is_some_and(|getter| intrinsic(i, &getter, "%PromiseSpeciesGetter%"))
}

pub(crate) fn default_then(i: &Interp, item: &Value) -> bool {
    has_default_constructor(i, item)
        && !item.as_obj().unwrap().borrow().props.contains("then")
        && i.extra_protos["Promise"]
            .borrow()
            .props
            .get("then")
            .is_some_and(|p| !p.accessor() && intrinsic(i, &p.value(), "%PromiseThen%"))
        && has_default_species(i)
}

/// A fresh promise resolved with a primitive cannot escape before the
/// intrinsic then call if all four property reads are ordinary data reads
/// and the species getter is still the intrinsic one.
pub(crate) fn resolved_then_prototype(i: &Interp, ctor: &Value) -> Option<Gc> {
    let [original, resolve, prototype, then, species] = &i.promise_intrinsics;
    let ctor = ctor.as_obj()?;
    if i.promise_hooks.is_some() || Rc::as_ptr(ctor) != original.as_ptr() || i.multi_realm() {
        return None;
    }
    let proto = prototype.upgrade()?;
    let key = well_known_key(i, "species")?;
    let ctor = ctor.borrow();
    let own = |p: Option<&Property>, expected| {
        p.is_some_and(|p| {
            !p.accessor()
                && p.value()
                    .as_obj()
                    .is_some_and(|o| Rc::as_ptr(o) == expected)
        })
    };
    let valid = {
        let props = &proto.borrow().props;
        own(ctor.props.get("resolve"), resolve.as_ptr())
            && own(props.get("constructor"), original.as_ptr())
            && own(props.get("then"), then.as_ptr())
            && ctor
                .props
                .get(&key)
                .filter(|p| p.accessor())
                .and_then(|p| p.getter())
                .and_then(Value::as_obj)
                .is_some_and(|getter| Rc::as_ptr(getter) == species.as_ptr())
    };
    valid.then_some(proto)
}

/// No method or species lookup on a fresh intrinsic promise may run JS.
#[cfg(lumen_jit)]
pub(crate) fn can_collect_mapped(i: &Interp, ctor: &Value, all: &Value) -> bool {
    i.promise_hooks.is_none()
        && intrinsic(i, all, "%PromiseAll%")
        && resolved_then_prototype(i, ctor).is_some()
}

/// start_loop has proved the original Array values/next protocol. If every
/// element is an already-fulfilled ordinary promise, no JS can run between
/// subscriptions. All jobs enter the queue together, in array order.
fn collect_fulfilled(i: &mut Interp, array: &Value, result: &Value) -> Option<()> {
    use crate::interpreter::{Job, JobHandler};
    let array = array.as_obj()?;
    let len = crate::bytecode::array_destructure::array_length(array)?;
    if !(8..=4096).contains(&len) || i.multi_realm() {
        return None;
    }
    let mut values = Vec::with_capacity(len);
    {
        let input = array.try_borrow().ok()?;
        let proto = &i.extra_protos["Promise"];
        if !input.props.eager_storage()
            || !input.props.all_indexed_data(len, |index, prop| {
                let item = prop.value();
                // Check the shared prototype and species once. Each receiver must
                // still inherit both methods without shadowing either lookup.
                if index == 0 && !default_then(i, &item) {
                    return false;
                }
                let Some(o) = item.as_obj() else { return false };
                let b = o.borrow();
                let Exotic::Promise(p) = &b.exotic else {
                    return false;
                };
                if p.status != 1
                    || !b.proto.as_ref().is_some_and(|x| Rc::ptr_eq(x, proto))
                    || b.props.contains("constructor")
                    || b.props.contains("then")
                {
                    return false;
                }
                values.push(p.value.clone());
                true
            })
        {
            return None;
        }
    }
    let output = make_sparse_array(i, len).ok()?;
    output
        .as_obj()?
        .borrow_mut()
        .props
        .reserve_dense_exact(len, values.iter().all(|v| matches!(v, Value::Num(_))));
    i.microtasks.reserve(len);
    for (index, value) in values.into_iter().enumerate() {
        // The result array is private until the final job resolves the
        // aggregate, including the observable lookup of Array.prototype.then.
        let last = (index + 1 == len).then(|| result.as_obj().unwrap().clone());
        let job = Job {
            handler: JobHandler::Collect(last),
            result: output.clone(),
            value,
            fulfilled: true,
        };
        i.microtasks.push_back(job.in_context(&i.async_context));
    }
    Some(())
}

fn then_constructor(i: &mut Interp, this: &Value) -> Result<Value, Value> {
    if !i.is_promise_value(this) {
        return Err(i.make_error(
            "TypeError",
            "Promise.prototype.then called on a non-Promise",
        ));
    }
    let default_ctor = Value::Obj(i.extra_protos["%PromiseCtor%"].clone());
    if has_default_constructor(i, this) && has_default_species(i) {
        return Ok(default_ctor);
    }
    species_constructor(i, this, &default_ctor)
}

fn perform_then(
    i: &mut Interp,
    this: Value,
    c: Value,
    on_f: Value,
    on_r: Value,
) -> Result<Value, Value> {
    // The intrinsic executor and resolver pair never escape. The reaction job
    // already performs the same resolution (including thenable assimilation).
    if intrinsic(i, &c, "%PromiseCtor%") {
        return Ok(i.promise_then(&this, on_f, on_r));
    }
    let previous_parent = std::mem::replace(&mut i.promise_init_parent, this.clone());
    let capability = new_promise_capability_full(i, &c);
    i.promise_init_parent = previous_parent;
    let (result, res_f, rej_f) = capability?;
    if i.is_promise_value(&result) {
        i.promise_then_into(&this, on_f, on_r, result.clone());
    } else {
        // The constructor produced a promise we don't manage: settle it through the
        // capability's own resolve/reject functions via a native shadow promise.
        let shadow = i.new_promise();
        i.promise_then_into(&this, on_f, on_r, shadow.clone());
        let dummy = i.new_promise();
        i.promise_then_into(&shadow, res_f, rej_f, dummy);
    }
    Ok(result)
}

pub(super) fn install_promise(it: &mut Interp) {
    let proto = Object::new(Some(it.object_proto.clone()));
    it.extra_protos.insert("Promise", proto.clone());
    if let Some(key) = to_string_tag_key(it) {
        proto.borrow_mut().props.insert(
            key,
            Property::data(Value::str("Promise"), false, false, true),
        );
    }
    it.def_method(&proto, "then", 2, |i, this, a| {
        let c = then_constructor(i, &this)?;
        perform_then(i, this, c, arg(a, 0), arg(a, 1))
    });
    it.def_method(&proto, "catch", 1, |i, this, a| {
        // Catch is `this.then(undefined, onRejected)` through the actual then method.
        let then = ab(i.get_member(&this, "then"))?;
        ab(i.call(then, this.clone(), &[Value::Undefined, arg(a, 0)]))
    });
    it.def_method(&proto, "finally", 1, |i, this, a| {
        if !matches!(this, Value::Obj(_)) {
            return Err(i.make_error("TypeError", "Promise.prototype.finally on non-object"));
        }
        let default_ctor = ab(i.get_member(&Value::Obj(i.global.clone()), "Promise"))?;
        let c = species_constructor(i, &this, &default_ctor)?;
        let then = ab(i.get_member(&this, "then"))?;
        if !then.is_callable() {
            return Err(i.make_error("TypeError", "then is not callable"));
        }
        let on_finally = arg(a, 0);
        // A non-callable onFinally is passed to `then` on both paths unchanged.
        if !on_finally.is_callable() {
            return ab(i.call(then, this.clone(), &[on_finally.clone(), on_finally]));
        }
        // Otherwise wrap it so the original value/reason passes through after onFinally runs.
        let then_finally = make_bound(i, pf_then_finally, vec![on_finally.clone(), c.clone()]);
        let catch_finally = make_bound(i, pf_catch_finally, vec![on_finally, c]);
        ab(i.call(then, this.clone(), &[then_finally, catch_finally]))
    });

    let ctor = it.make_native("Promise", 1, |i, this, a| {
        if !i.constructing {
            return Err(i.make_error("TypeError", "Promise constructor requires 'new'"));
        }
        let executor = arg(a, 0);
        if !executor.is_callable() {
            return Err(i.make_error("TypeError", "Promise resolver is not a function"));
        }
        let parent = std::mem::take(&mut i.promise_init_parent);
        // A native super() call already has the subclass instance. Initialize that identity
        // before running hooks or the executor so neither observes a temporary promise.
        let promise = if let Value::Obj(object) = this {
            object.borrow_mut().exotic = Exotic::Promise(Box::default());
            Value::Obj(object)
        } else {
            Value::Obj(Object::new_with_parts(
                i.extra_protos.get("Promise").cloned(),
                Props::with_capacity(0),
                Exotic::Promise(Box::default()),
            ))
        };
        // OrdinaryCreateFromConstructor: newTarget's prototype (its getter may throw).
        if let (Value::Obj(p), nt @ Value::Obj(_)) = (&promise, &i.new_target.clone()) {
            match ab(i.get_member(nt, "prototype"))? {
                Value::Obj(proto) => p.borrow_mut().proto = Some(proto),
                _ => {
                    if let Some(proto) = ctor_realm_proto(i, &nt.clone(), "Promise")? {
                        p.borrow_mut().proto = Some(proto);
                    }
                }
            }
        }
        if i.promise_hooks.is_some() {
            i.run_promise_hook(crate::interpreter::PromiseHook::Init, &promise, &parent);
        }
        let (res, rej) = i.make_resolver_pair(&promise);
        if let Err(Abrupt::Throw(e)) = i.call(executor, Value::Undefined, &[res, rej.clone()]) {
            // The catch goes through the reject RESOLVER: a no-op once resolve/reject ran.
            let _ = i.call(rej, Value::Undefined, &[e]);
        }
        Ok(promise)
    });
    ctor.borrow_mut().props.insert(
        "prototype",
        Property::data(Value::Obj(proto.clone()), false, false, false),
    );
    proto
        .borrow_mut()
        .props
        .insert("constructor", Property::builtin(Value::Obj(ctor.clone())));
    it.def_method(&ctor, "withResolvers", 0, |i, t, _a| {
        if !matches!(t, Value::Obj(_)) {
            return Err(i.make_error("TypeError", "Promise.withResolvers called on a non-object"));
        }
        // A custom constructor can return an existing promise. Only expose
        // its own capability functions, never new resolvers for that promise.
        let (promise, resolve, reject) = new_promise_capability_full(i, &t)?;
        let obj = i.new_object();
        set_data(&obj, "promise", promise);
        set_data(&obj, "resolve", resolve);
        set_data(&obj, "reject", reject);
        Ok(Value::Obj(obj))
    });
    it.def_method(&ctor, "resolve", 1, |i, t, a| {
        // `this` must be a constructor object; PromiseResolve(this, v).
        if !matches!(t, Value::Obj(_)) {
            return Err(i.make_error("TypeError", "Promise.resolve called on a non-object"));
        }
        promise_resolve(i, &t, arg(a, 0))
    });
    it.def_method(&ctor, "reject", 1, |i, t, a| {
        if !matches!(t, Value::Obj(_)) {
            return Err(i.make_error("TypeError", "Promise.reject called on a non-object"));
        }
        // NewPromiseCapability(C): rejection goes through the capability's own reject.
        let (promise, _resolve_fn, reject_fn) = new_promise_capability_full(i, &t)?;
        ab(i.call(reject_fn, Value::Undefined, &[arg(a, 0)]))?;
        Ok(promise)
    });
    it.def_method(&ctor, "all", 1, |i, t, a| {
        // NewPromiseCapability(C): resolve/reject route through C's own capability so a subclass or
        // foreign Promise constructor works, not just the native machinery.
        let (result, resolve_fn, reject_fn) = match new_promise_capability_full(i, &t) {
            Ok(c) => c,
            Err(e) => return Err(e),
        };
        // GetPromiseResolve and the iteration may throw — those reject via the capability.
        let promise_resolve = match get_promise_resolve(i, &t) {
            Ok(r) => r,
            Err(e) => {
                let _ = i.call(reject_fn, Value::Undefined, &[e]);
                return Ok(result);
            }
        };
        // Iterate lazily so a throwing C.resolve / `.then` closes the iterator (IteratorClose).
        use crate::bytecode::array_iterator_step;
        let mut slots = match array_iterator_step::start_loop(i, arg(a, 0)) {
            Ok((iter, next)) => [iter, next],
            Err(e) => {
                let reason = crate::interpreter::abrupt_value(e);
                let _ = i.call(reject_fn, Value::Undefined, &[reason]);
                return Ok(result);
            }
        };
        // Promise hooks observe the promise each `then` call derives, which the native
        // subscriptions below skip.
        let native = intrinsic(i, &t, "%PromiseCtor%") && i.promise_hooks.is_none();
        let native_resolve = native && intrinsic(i, &promise_resolve, "%PromiseResolve%");
        if native_resolve
            && matches!(slots[0], Value::Num(_))
            && collect_fulfilled(i, &slots[1], &result).is_some()
        {
            return Ok(result);
        }
        let results = i.make_array(vec![]);
        let state = i.new_object();
        set_internal(&state, "__results", results.clone());
        set_internal(&state, "__resolve", resolve_fn.clone());
        if native {
            set_internal(&state, "__reject", reject_fn.clone());
        }
        // remainingElementsCount starts at 1; each element increments, the loop end decrements once.
        set_internal(&state, "__remaining", Value::Num(1.0));
        let mut idx = 0usize;
        loop {
            let step = match array_iterator_step::step(i, &mut slots, 0, 1) {
                Some(value) => Ok(value),
                None => i.iterator_step(&slots[0], &slots[1]),
            };
            let item = match step {
                Ok(Some(v)) => v,
                Ok(None) => break,
                Err(e) => {
                    // A throw from the iterator marks it done — no IteratorClose.
                    let _ = i.call(
                        reject_fn.clone(),
                        Value::Undefined,
                        &[crate::interpreter::abrupt_value(e)],
                    );
                    return Ok(result);
                }
            };
            promise_all_adjust(&state, 1.0);
            // Recheck after every iterator step. A custom iterator may mutate
            // any of these properties between two consecutive inputs.
            if native_resolve && default_then(i, &item) {
                i.attach_reaction(
                    &item,
                    crate::interpreter::Reaction::All {
                        state: state.clone(),
                        index: idx,
                    },
                );
                idx += 1;
                continue;
            }
            let subscribe = || -> Result<(), Abrupt> {
                let p = i.call(promise_resolve.clone(), t.clone(), &[item])?;
                let then = i.get_member(&p, "then")?;
                // Only the intrinsic then with intrinsic species has an unobservable
                // return promise. Read species once even when it selects a subclass.
                let species = if native && intrinsic(i, &then, "%PromiseThen%") {
                    let c = then_constructor(i, &p).map_err(Abrupt::Throw)?;
                    if intrinsic(i, &c, "%PromiseCtor%") {
                        i.attach_reaction(
                            &p,
                            crate::interpreter::Reaction::All {
                                state: state.clone(),
                                index: idx,
                            },
                        );
                        return Ok(());
                    }
                    Some(c)
                } else {
                    None
                };
                let already = i.new_object();
                set_internal(&already, "__called", Value::Bool(false));
                let on_f = make_bound(
                    i,
                    promise_all_element,
                    vec![
                        Value::Obj(state.clone()),
                        Value::Num(idx as f64),
                        Value::Obj(already),
                    ],
                );
                if let Some(c) = species {
                    perform_then(i, p, c, on_f, reject_fn.clone()).map_err(Abrupt::Throw)?;
                } else {
                    i.call(then, p, &[on_f, reject_fn.clone()])?;
                }
                Ok(())
            };
            if let Err(e) = subscribe() {
                i.iterator_close(&array_iterator_step::for_close(i, &slots, 0));
                let _ = i.call(
                    reject_fn.clone(),
                    Value::Undefined,
                    &[crate::interpreter::abrupt_value(e)],
                );
                return Ok(result);
            }
            idx += 1;
        }
        // The values array's length is the element count (CreateDataProperty set each index).
        ab(i.set_member(&results, "length", Value::Num(idx as f64)))?;
        if promise_all_adjust(&state, -1.0) == 0.0 {
            capability_resolve_or_reject(i, resolve_fn, reject_fn, results);
        }
        Ok(result)
    });
    it.def_method(&ctor, "race", 1, |i, t, a| {
        // Race settles the result promise with the first element to settle, through C's capability.
        let (result, resolve_fn, reject_fn) = match new_promise_capability_full(i, &t) {
            Ok(c) => c,
            Err(e) => return Err(e),
        };
        let promise_resolve = match get_promise_resolve(i, &t) {
            Ok(r) => r,
            Err(e) => {
                let _ = i.call(reject_fn, Value::Undefined, &[e]);
                return Ok(result);
            }
        };
        let (iter, next) = match i.get_iterator(&arg(a, 0)) {
            Ok(it) => it,
            Err(e) => {
                let reason = crate::interpreter::abrupt_value(e);
                let _ = i.call(reject_fn, Value::Undefined, &[reason]);
                return Ok(result);
            }
        };
        loop {
            let item = match i.iterator_step(&iter, &next) {
                Ok(Some(v)) => v,
                Ok(None) => break,
                Err(e) => {
                    let _ = i.call(
                        reject_fn.clone(),
                        Value::Undefined,
                        &[crate::interpreter::abrupt_value(e)],
                    );
                    return Ok(result);
                }
            };
            let p = match i.call(promise_resolve.clone(), t.clone(), &[item]) {
                Ok(p) => p,
                Err(e) => {
                    i.iterator_close(&iter);
                    let _ = i.call(
                        reject_fn.clone(),
                        Value::Undefined,
                        &[crate::interpreter::abrupt_value(e)],
                    );
                    return Ok(result);
                }
            };
            let then = match i.get_member(&p, "then") {
                Ok(t) => t,
                Err(e) => {
                    i.iterator_close(&iter);
                    let _ = i.call(
                        reject_fn.clone(),
                        Value::Undefined,
                        &[crate::interpreter::abrupt_value(e)],
                    );
                    return Ok(result);
                }
            };
            if let Err(e) = i.call(then, p, &[resolve_fn.clone(), reject_fn.clone()]) {
                i.iterator_close(&iter);
                let _ = i.call(
                    reject_fn.clone(),
                    Value::Undefined,
                    &[crate::interpreter::abrupt_value(e)],
                );
                return Ok(result);
            }
        }
        Ok(result)
    });
    it.def_method(&ctor, "allSettled", 1, |i, t, a| {
        let (result, resolve_fn, reject_fn) = match new_promise_capability_full(i, &t) {
            Ok(c) => c,
            Err(e) => return Err(e),
        };
        let promise_resolve = match get_promise_resolve(i, &t) {
            Ok(r) => r,
            Err(e) => {
                let _ = i.call(reject_fn, Value::Undefined, &[e]);
                return Ok(result);
            }
        };
        let (iter, next) = match i.get_iterator(&arg(a, 0)) {
            Ok(it) => it,
            Err(e) => {
                let reason = crate::interpreter::abrupt_value(e);
                let _ = i.call(reject_fn, Value::Undefined, &[reason]);
                return Ok(result);
            }
        };
        let results = i.make_array(vec![]);
        let state = i.new_object();
        set_internal(&state, "__results", results.clone());
        set_internal(&state, "__remaining", Value::Num(1.0));
        let mut idx = 0usize;
        loop {
            let item = match i.iterator_step(&iter, &next) {
                Ok(Some(v)) => v,
                Ok(None) => break,
                Err(e) => {
                    let _ = i.call(
                        reject_fn.clone(),
                        Value::Undefined,
                        &[crate::interpreter::abrupt_value(e)],
                    );
                    return Ok(result);
                }
            };
            let rem_v = ab(i.get_member(&Value::Obj(state.clone()), "__remaining"))?;
            let rem = ab(i.to_number(&rem_v))?;
            set_internal(&state, "__remaining", Value::Num(rem + 1.0));
            let p = match i.call(promise_resolve.clone(), t.clone(), &[item]) {
                Ok(p) => p,
                Err(e) => {
                    i.iterator_close(&iter);
                    let _ = i.call(
                        reject_fn.clone(),
                        Value::Undefined,
                        &[crate::interpreter::abrupt_value(e)],
                    );
                    return Ok(result);
                }
            };
            // The fulfill and reject element functions for one index share one [[AlreadyCalled]].
            let already = i.new_object();
            set_internal(&already, "__called", Value::Bool(false));
            let on_f = make_bound(
                i,
                promise_settled_fulfill,
                vec![
                    Value::Obj(state.clone()),
                    Value::Num(idx as f64),
                    Value::Obj(already.clone()),
                    resolve_fn.clone(),
                ],
            );
            let on_r = make_bound(
                i,
                promise_settled_reject,
                vec![
                    Value::Obj(state.clone()),
                    Value::Num(idx as f64),
                    Value::Obj(already),
                    resolve_fn.clone(),
                ],
            );
            let then = match i.get_member(&p, "then") {
                Ok(t) => t,
                Err(e) => {
                    i.iterator_close(&iter);
                    let _ = i.call(
                        reject_fn.clone(),
                        Value::Undefined,
                        &[crate::interpreter::abrupt_value(e)],
                    );
                    return Ok(result);
                }
            };
            if let Err(e) = i.call(then, p, &[on_f, on_r]) {
                i.iterator_close(&iter);
                let _ = i.call(
                    reject_fn.clone(),
                    Value::Undefined,
                    &[crate::interpreter::abrupt_value(e)],
                );
                return Ok(result);
            }
            idx += 1;
        }
        ab(i.set_member(&results, "length", Value::Num(idx as f64)))?;
        let rem_v = ab(i.get_member(&Value::Obj(state.clone()), "__remaining"))?;
        let rem = ab(i.to_number(&rem_v))?;
        set_internal(&state, "__remaining", Value::Num(rem - 1.0));
        if rem - 1.0 == 0.0 {
            capability_resolve_or_reject(i, resolve_fn, reject_fn, results);
        }
        Ok(result)
    });
    it.def_method(&ctor, "any", 1, |i, t, a| {
        let (result, resolve_fn, reject_fn) = match new_promise_capability_full(i, &t) {
            Ok(c) => c,
            Err(e) => return Err(e),
        };
        let promise_resolve = match get_promise_resolve(i, &t) {
            Ok(r) => r,
            Err(e) => {
                let _ = i.call(reject_fn, Value::Undefined, &[e]);
                return Ok(result);
            }
        };
        let (iter, next) = match i.get_iterator(&arg(a, 0)) {
            Ok(it) => it,
            Err(e) => {
                let reason = crate::interpreter::abrupt_value(e);
                let _ = i.call(reject_fn, Value::Undefined, &[reason]);
                return Ok(result);
            }
        };
        let errors = i.make_array(vec![]);
        let state = i.new_object();
        set_internal(&state, "__errors", errors.clone());
        set_internal(&state, "__remaining", Value::Num(1.0));
        let mut idx = 0usize;
        loop {
            let item = match i.iterator_step(&iter, &next) {
                Ok(Some(v)) => v,
                Ok(None) => break,
                Err(e) => {
                    let _ = i.call(
                        reject_fn.clone(),
                        Value::Undefined,
                        &[crate::interpreter::abrupt_value(e)],
                    );
                    return Ok(result);
                }
            };
            let rem_v = ab(i.get_member(&Value::Obj(state.clone()), "__remaining"))?;
            let rem = ab(i.to_number(&rem_v))?;
            set_internal(&state, "__remaining", Value::Num(rem + 1.0));
            let p = match i.call(promise_resolve.clone(), t.clone(), &[item]) {
                Ok(p) => p,
                Err(e) => {
                    i.iterator_close(&iter);
                    let _ = i.call(
                        reject_fn.clone(),
                        Value::Undefined,
                        &[crate::interpreter::abrupt_value(e)],
                    );
                    return Ok(result);
                }
            };
            let already = i.new_object();
            set_internal(&already, "__called", Value::Bool(false));
            let on_r = make_bound(
                i,
                promise_any_reject,
                vec![
                    Value::Obj(state.clone()),
                    Value::Num(idx as f64),
                    Value::Obj(already),
                    reject_fn.clone(),
                ],
            );
            let then = match i.get_member(&p, "then") {
                Ok(t) => t,
                Err(e) => {
                    i.iterator_close(&iter);
                    let _ = i.call(
                        reject_fn.clone(),
                        Value::Undefined,
                        &[crate::interpreter::abrupt_value(e)],
                    );
                    return Ok(result);
                }
            };
            // First fulfillment resolves the result (its [[AlreadyResolved]] lives in resolve_fn).
            if let Err(e) = i.call(then, p, &[resolve_fn.clone(), on_r]) {
                i.iterator_close(&iter);
                let _ = i.call(
                    reject_fn.clone(),
                    Value::Undefined,
                    &[crate::interpreter::abrupt_value(e)],
                );
                return Ok(result);
            }
            idx += 1;
        }
        ab(i.set_member(&errors, "length", Value::Num(idx as f64)))?;
        let rem_v = ab(i.get_member(&Value::Obj(state.clone()), "__remaining"))?;
        let rem = ab(i.to_number(&rem_v))?;
        set_internal(&state, "__remaining", Value::Num(rem - 1.0));
        if rem - 1.0 == 0.0 {
            let agg = make_aggregate_error(i, errors)?;
            let _ = i.call(reject_fn, Value::Undefined, &[agg]);
        }
        Ok(result)
    });
    it.def_method(&ctor, "allKeyed", 1, |i, t, a| {
        promise_keyed_combinator(i, t, arg(a, 0), false)
    });
    it.def_method(&ctor, "allSettledKeyed", 1, |i, t, a| {
        promise_keyed_combinator(i, t, arg(a, 0), true)
    });
    it.def_method(&ctor, "try", 1, |i, t, a| {
        if !matches!(t, Value::Obj(_)) {
            return Err(i.make_error("TypeError", "Promise.try called on a non-object"));
        }
        // Run the callback before constructing a capability. PromiseResolve can
        // reuse a matching promise without invoking the constructor at all.
        match ab(i.call(arg(a, 0), Value::Undefined, a.get(1..).unwrap_or_default())) {
            Ok(v) => promise_resolve(i, &t, v),
            Err(e) => {
                let (promise, _, reject) = new_promise_capability_full(i, &t)?;
                ab(i.call(reject, Value::Undefined, &[e]))?;
                Ok(promise)
            }
        }
    });
    install_species(it, &ctor);
    #[cfg(lumen_jit)]
    {
        let all = ctor.borrow().props.get("all").unwrap().value();
        it.extra_protos
            .insert("%PromiseAll%", all.as_obj().unwrap().clone());
    }
    let then = proto.borrow().props.get("then").unwrap().value();
    it.extra_protos
        .insert("%PromiseThen%", then.as_obj().unwrap().clone());
    it.extra_protos.insert("%PromiseCtor%", ctor.clone());
    let resolve = ctor.borrow().props.get("resolve").unwrap().value();
    it.extra_protos
        .insert("%PromiseResolve%", resolve.as_obj().unwrap().clone());
    if let Some(key) = well_known_key(it, "species") {
        let ctor = ctor.borrow();
        let getter = ctor.props.get(&key).unwrap().getter().unwrap().clone();
        it.extra_protos
            .insert("%PromiseSpeciesGetter%", getter.as_obj().unwrap().clone());
    }
    it.promise_intrinsics = [
        Rc::downgrade(&ctor),
        Rc::downgrade(resolve.as_obj().unwrap()),
        Rc::downgrade(&proto),
        Rc::downgrade(then.as_obj().unwrap()),
        it.extra_protos
            .get("%PromiseSpeciesGetter%")
            .map(Rc::downgrade)
            .unwrap_or_default(),
    ];
    set_builtin(&it.global, "Promise", Value::Obj(ctor));
}

#[cfg(test)]
mod tests {
    use crate::{interpreter::JobHandler, Completion, Engine};

    #[test]
    fn fulfilled_array_keeps_all_jobs_and_assimilates_on_last() {
        let mut engine = Engine::new();
        let program = crate::parser::parse_script(
            r#"
            var log = [];
            var inputs = Array.from({length: 12}, (_, n) => Promise.resolve(n));
            Promise.all(inputs).then(x => log.push(x));
            Object.defineProperty(Array.prototype, "then", {get() {
                log.push(this.join("-"));
                return resolve => resolve("adopted");
            }});
            Promise.resolve().then(() => log.push("other"));
            "#,
            false,
        )
        .unwrap_or_else(|e| panic!("{}", e.message));
        let i = &mut engine.interp;
        assert!(i.run_program(&program).is_ok());
        assert_eq!(i.microtasks.len(), 13);
        for index in 0..12 {
            let job = i.microtasks.pop_front().unwrap();
            if std::env::var_os("LUMEN_NO_ARRAY_ITERATOR_STEP").is_none() {
                assert!(
                    matches!(&job.handler, JobHandler::Collect(last) if last.is_some() == (index == 11))
                );
            }
            i.run_job(job, false);
            i.gc_collect();
        }
        i.drain_microtasks();
        assert!(matches!(engine.eval("log.join(',')", false).unwrap(),
            Completion::Value(s) if s == "0-1-2-3-4-5-6-7-8-9-10-11,other,adopted"));
    }

    #[test]
    fn late_shadowed_then_and_rejection_do_not_partially_subscribe() {
        let mut engine = Engine::new();
        engine
            .eval(
                r#"
            var log = [];
            var inputs = Array.from({length: 10}, (_, n) => Promise.resolve(n));
            Object.defineProperty(inputs[8], 'then', {get() {
                log.push('read');
                return (f, r) => { f(42); f(99); };
            }});
            Promise.all(inputs).then(a => log.push(a.join('/')));
            inputs[9] = Promise.reject('bad');
            Promise.all(inputs).catch(reason => log.push(reason));
        "#,
                false,
            )
            .unwrap();
        assert!(engine.interp.unhandled_rejections.is_empty());
        assert!(matches!(engine.eval("log.join(',')", false).unwrap(),
            Completion::Value(s) if s == "read,read,0/1/2/3/4/5/6/7/42/9,bad"));
    }
}
