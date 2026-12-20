//! Split out of builtins/mod.rs (behavior-preserving move).

use super::*;

fn make_proxy(i: &mut Interp, target: Value, handler: Value) -> Result<Value, Value> {
    let callable = target.is_callable();
    let constructor = callable && is_constructor_value(&target);
    let (Value::Obj(target), Value::Obj(handler)) = (target, handler) else {
        return Err(i.make_error(
            "TypeError",
            "Cannot create proxy with a non-object as target or handler",
        ));
    };
    let proto = target.borrow().proto.clone();
    let slots = ProxySlots {
        target,
        handler: Some(handler),
    };
    let obj = Object::new_with_parts(proto, Props::default(), Exotic::Proxy(Box::new(slots)));
    if callable {
        let mut proxy = obj.borrow_mut();
        proxy.call = Callable::Native(proxy_uncallable);
        proxy.is_constructor = constructor;
    }
    i.inline_ic_safe.set(false);
    obj.borrow().ic_plain.set(false);
    i.proxies.insert(Rc::as_ptr(&obj) as usize, obj.clone());
    Ok(Value::Obj(obj))
}

fn revoke_proxy(i: &mut Interp, _this: Value, a: &[Value]) -> Result<Value, Value> {
    if let Value::Obj(o) = arg(a, 0) {
        if let Exotic::Proxy(slots) = &mut o.borrow_mut().exotic {
            i.inline_ic_safe.set(false);
            slots.handler = None;
        }
    }
    Ok(Value::Undefined)
}

pub(super) fn install_proxy(it: &mut Interp) {
    let ctor = it.make_native("Proxy", 2, |i, _t, a| {
        if !i.constructing {
            return Err(i.make_error("TypeError", "Constructor Proxy requires 'new'"));
        }
        make_proxy(i, arg(a, 0), arg(a, 1))
    });
    ctor.borrow_mut().is_constructor = true; // Proxy is a constructor but has no `.prototype`
    it.def_method(&ctor, "revocable", 2, |i, _t, a| {
        let proxy = make_proxy(i, arg(a, 0), arg(a, 1))?;
        let revoke = make_bound(i, revoke_proxy, vec![proxy.clone()]);
        // The revocation function has own `length` (0) then `name` ("") like a built-in function.
        if let Value::Obj(ro) = &revoke {
            ro.borrow_mut().props.insert(
                "length",
                Property::data(Value::Num(0.0), false, false, true),
            );
            ro.borrow_mut()
                .props
                .insert("name", Property::data(Value::str(""), false, false, true));
        }
        let result = i.new_object();
        set_data(&result, "proxy", proxy);
        set_data(&result, "revoke", revoke);
        Ok(Value::Obj(result))
    });
    set_builtin(&it.global, "Proxy", Value::Obj(ctor));
}
