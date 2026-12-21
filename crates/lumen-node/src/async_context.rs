use lumen_host::{ops, AsyncLifecycle, Ctx, OpDecl, PromiseHooks, Value};

pub const OPS: &[OpDecl] = ops![
    "capture" (0) => capture,
    "currentJob" (0) => current_job,
    "exchange" (1) => exchange,
    "setPromiseHooks" (1) => set_promise_hooks,
    "promiseData" (1) => promise_data,
    "setPromiseData" (2) => set_promise_data,
    "trackPromise" (2) => track_promise,
    "trackResource" (2) => track_resource,
    "takeDestroyed" (0) => take_destroyed,
    "takeErrors" (0) => take_errors,
    "setLifecycle" (1) => set_lifecycle,
];

fn arg(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Undefined)
}

fn current_job(ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    Ok(Value::Num(ctx.current_async_job_id() as f64))
}

fn capture(ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    Ok(ctx.capture_async_context())
}

fn exchange(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    Ok(ctx.exchange_async_context(arg(args, 0)))
}

fn set_promise_hooks(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let hooks = arg(args, 0);
    let hooks = PromiseHooks {
        init: ctx.member_get(&hooks, "init")?,
        before: ctx.member_get(&hooks, "before")?,
        after: ctx.member_get(&hooks, "after")?,
        resolve: ctx.member_get(&hooks, "settled")?,
    };
    ctx.set_promise_hooks(hooks);
    Ok(Value::Undefined)
}

fn promise_data(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    Ok(ctx.promise_observer_data(&arg(args, 0)))
}

fn set_promise_data(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    Ok(Value::Bool(
        ctx.set_promise_observer_data(&arg(args, 0), arg(args, 1)),
    ))
}

fn track_promise(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let token = ctx.coerce_number(&arg(args, 1))?;
    Ok(Value::Bool(
        ctx.track_promise_destruction(&arg(args, 0), token),
    ))
}

fn track_resource(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let token = ctx.coerce_number(&arg(args, 1))?;
    Ok(Value::Bool(
        ctx.track_object_destruction(&arg(args, 0), token),
    ))
}

fn take_destroyed(ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    let tokens = ctx
        .take_destroyed_promises()
        .into_iter()
        .map(Value::Num)
        .collect();
    Ok(ctx.make_array(tokens))
}

fn take_errors(ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    let errors = ctx.take_promise_hook_errors();
    Ok(ctx.make_array(errors))
}

fn set_lifecycle(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let hooks = arg(args, 0);
    let lifecycle = AsyncLifecycle {
        init: ctx.member_get(&hooks, "init")?,
        before: ctx.member_get(&hooks, "before")?,
        after: ctx.member_get(&hooks, "after")?,
        destroy: ctx.member_get(&hooks, "destroy")?,
        checkpoint: ctx.member_get(&hooks, "checkpoint")?,
        error: ctx.member_get(&hooks, "error")?,
        rejection: ctx.member_get(&hooks, "rejection")?,
    };
    ctx.enable_async_job_tracking();
    ctx.op_state().put(lifecycle);
    Ok(Value::Undefined)
}
