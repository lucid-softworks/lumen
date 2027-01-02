use lumen_host::{ops, AsyncLifecycle, Ctx, MicrotaskReporter, OpDecl, PromiseHooks, Value};

pub const OPS: &[OpDecl] = ops![
    "capture" (0) => capture,
    "currentJob" (0) => current_job,
    "inMicrotaskCheckpoint" (0) => in_microtask_checkpoint,
    "microtaskCheckpoint" (0) => microtask_checkpoint,
    "exchange" (1) => exchange,
    "queueMicrotask" (1) => queue_microtask,
    "reportPromiseHookError" (1) => report_promise_hook_error,
    "setPromiseHooks" (1) => set_promise_hooks,
    "promiseData" (1) => promise_data,
    "setPromiseData" (2) => set_promise_data,
    "trackPromise" (2) => track_promise,
    "trackResource" (2) => track_resource,
    "takeDestroyed" (0) => take_destroyed,
    "takeErrors" (0) => take_errors,
    "setLifecycle" (1) => set_lifecycle,
    "setLifecycleObserving" (1) => set_lifecycle_observing,
];

fn arg(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Undefined)
}

fn current_job(ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    Ok(Value::Num(ctx.current_async_job_id() as f64))
}

// Node evaluates ES modules in a promise job. Lumen may enter the module
// body directly before its first await, outside a tracked microtask.
fn in_microtask_checkpoint(ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    Ok(Value::Bool(
        ctx.current_async_job_id() != 0 || ctx.evaluating_module(),
    ))
}

fn microtask_checkpoint(ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    Ok(Value::Num(ctx.current_microtask_checkpoint() as f64))
}

fn capture(ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    Ok(ctx.capture_async_context())
}

fn exchange(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    Ok(ctx.exchange_async_context(arg(args, 0)))
}

/// Schedule a raw microtask for deferred engine hook exceptions. This deliberately does not
/// create an async resource, so reporting a hook error cannot be observed as a new resource.
fn queue_microtask(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let callback = arg(args, 0);
    if !callback.is_callable() {
        return Err(ctx.make_error("TypeError", "queueMicrotask expects a function"));
    }
    let report = ctx
        .op_state()
        .get::<MicrotaskReporter>()
        .map(|reporter| reporter.0.clone())
        .unwrap_or(Value::Undefined);
    ctx.enqueue_microtask_for_host(callback, report);
    Ok(Value::Undefined)
}

struct ReportingPromiseHookError;

fn report_promise_hook_error(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let report = ctx
        .op_state()
        .get::<MicrotaskReporter>()
        .map(|reporter| reporter.0.clone());
    if let Some(report) = report {
        // An async exception listener can itself trigger the same throwing hook.
        // Suppress only nested reports in this runtime, even if the reporter throws.
        if ctx.op_state().get::<ReportingPromiseHookError>().is_some() {
            return Ok(Value::Undefined);
        }
        ctx.op_state().put(ReportingPromiseHookError);
        let _ = ctx.invoke(report, Value::Undefined, &[arg(args, 0)]);
        ctx.op_state().take::<ReportingPromiseHookError>();
    }
    Ok(Value::Undefined)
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
        observing: false,
    };
    ctx.enable_async_job_tracking();
    ctx.op_state().put(lifecycle);
    Ok(Value::Undefined)
}

fn set_lifecycle_observing(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let observing = matches!(args.first(), Some(Value::Bool(true)));
    if let Some(lifecycle) = ctx.op_state().get_mut::<AsyncLifecycle>() {
        lifecycle.observing = observing;
    }
    Ok(Value::Undefined)
}
