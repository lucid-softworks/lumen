//! Forward an emitter's argument slice directly to listeners.
//! The JS module owns key coercion and error reporting.

use lumen_host::{Ctx, Value};

struct EventHooks {
    lookup: Value,
    unhandled: Value,
    capture: Value,
    error_listeners: Value,
}

pub(super) fn make_emit(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let [lookup, unhandled, capture, error_listeners] = args else {
        return Err(ctx.make_error("TypeError", "Expected event hooks"));
    };
    ctx.op_state().put(EventHooks {
        lookup: lookup.clone(),
        unhandled: unhandled.clone(),
        capture: capture.clone(),
        error_listeners: error_listeners.clone(),
    });
    Ok(Value::Obj(ctx.make_native("emit", 1, emit)))
}

fn emit(ctx: &mut Ctx, target: Value, args: &[Value]) -> Result<Value, Value> {
    let (event, payload) = args.split_first().unwrap_or((&Value::Undefined, &[]));
    let events = ctx.member_get(&target, "_events")?;
    let handler = match (&events, event) {
        (Value::Undefined, _) => Value::Undefined,
        (_, Value::Str(name)) => ctx.member_get(&events, name)?,
        _ => {
            let lookup = ctx.op_state().get::<EventHooks>().unwrap().lookup.clone();
            ctx.invoke(lookup, events, std::slice::from_ref(event))?
        }
    };
    if matches!(handler, Value::Undefined) {
        if !matches!(event, Value::Str(s) if &**s == "error") {
            return Ok(Value::Bool(false));
        }
        let unhandled = ctx
            .op_state()
            .get::<EventHooks>()
            .unwrap()
            .unhandled
            .clone();
        return ctx.invoke(unhandled, target, payload);
    }
    if handler.is_callable() {
        invoke_listener(ctx, &target, handler, payload)?;
    } else {
        // Only legacy pipe error pairs need live iteration. Other events
        // take a snapshot before any listener can change the table.
        let snapshot = if matches!(event, Value::Str(s) if &**s == "error") {
            ctx.op_state()
                .get::<EventHooks>()
                .unwrap()
                .error_listeners
                .clone()
        } else {
            ctx.member_get(&handler, "slice")?
        };
        let listeners = ctx.invoke(snapshot, handler, &[])?;
        let mut index = 0usize;
        loop {
            let length = ctx.member_get(&listeners, "length")?;
            let length = match length {
                Value::Num(n) => n,
                other => ctx.coerce_number(&other)?,
            };
            if length.is_nan() || index as f64 >= length {
                break;
            }
            let listener = ctx.member_get_index(&listeners, index)?;
            invoke_listener(ctx, &target, listener, payload)?;
            index += 1;
        }
    }
    Ok(Value::Bool(true))
}

// Never hold a registry borrow across JS calls. A handler can replace the
// events table, emit recursively or trigger collection.
fn invoke_listener(
    ctx: &mut Ctx,
    target: &Value,
    handler: Value,
    payload: &[Value],
) -> Result<(), Value> {
    let result = ctx.invoke(handler, target.clone(), payload)?;
    if !matches!(result, Value::Null | Value::Undefined) {
        let capture = ctx.op_state().get::<EventHooks>().unwrap().capture.clone();
        ctx.invoke(capture, target.clone(), &[result])?;
    }
    Ok(())
}
