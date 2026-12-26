use crate::{Ctx, Value};
use std::rc::Rc;

/// The runtime's stable callback-error reporter (captured before user code can replace globals).
/// Shared so host extensions can schedule raw microtasks through the same reporting path.
pub struct MicrotaskReporter(pub Value);

/// Optional runtime resource notifications, independent of Node.js. `init(type)` returns an
/// opaque resource passed to before/after/destroy. The runtime calls checkpoint outside GC.
#[derive(Clone, Default)]
pub struct AsyncLifecycle {
    pub init: Value,
    pub before: Value,
    pub after: Value,
    pub destroy: Value,
    pub checkpoint: Value,
    pub error: Value,
    pub rejection: Value,
    /// Set by the embedder once async resource hooks are observing; lets native callers skip
    /// resource allocation and hook round-trips while observation is disabled.
    pub observing: bool,
}

impl AsyncLifecycle {
    /// Whether native resources should be created and reported.
    pub fn observation_enabled(&self) -> bool {
        self.observing && self.init.is_callable()
    }

    /// Offer an uncaught callback error to the runtime while its originating context is current.
    pub fn callback_result(ctx: &mut Ctx, result: Result<Value, Value>) -> Result<Value, Value> {
        match result {
            Err(error) if Self::route_error(ctx, &error)? => Ok(Value::Undefined),
            other => other,
        }
    }

    pub fn route_error(ctx: &mut Ctx, error: &Value) -> Result<bool, Value> {
        let hook = ctx
            .op_state()
            .get::<Self>()
            .map(|hooks| hooks.error.clone())
            .unwrap_or(Value::Undefined);
        if !hook.is_callable() {
            return Ok(false);
        }
        ctx.invoke(hook, Value::Undefined, std::slice::from_ref(error))
            .map(|value| matches!(value, Value::Bool(true)))
    }

    pub fn route_rejection(ctx: &mut Ctx, promise: Value, error: Value) -> Result<bool, Value> {
        let hook = ctx
            .op_state()
            .get::<Self>()
            .map(|hooks| hooks.rejection.clone())
            .unwrap_or(Value::Undefined);
        if !hook.is_callable() {
            return Ok(false);
        }
        ctx.invoke(hook, Value::Undefined, &[promise, error])
            .map(|value| matches!(value, Value::Bool(true)))
    }
}

/// Context captured when host work is registered, rather than when its completion arrives.
#[derive(Clone, Default)]
pub struct AsyncScope {
    context: Value,
    resource: Value,
    lifecycle: Option<Rc<AsyncLifecycle>>,
}

impl AsyncScope {
    pub fn context_only(ctx: &Ctx) -> Self {
        Self {
            context: ctx.capture_async_context(),
            ..Self::default()
        }
    }

    pub fn capture(ctx: &mut Ctx, kind: &str) -> Result<Self, Value> {
        let mut scope = Self::context_only(ctx);
        let lifecycle = ctx.op_state().get::<AsyncLifecycle>().cloned();
        if let Some(lifecycle) = lifecycle.filter(|hooks| hooks.init.is_callable()) {
            scope.resource = ctx.invoke(
                lifecycle.init.clone(),
                Value::Undefined,
                &[Value::from_string(kind.to_owned())],
            )?;
            scope.lifecycle = Some(Rc::new(lifecycle));
        }
        Ok(scope)
    }

    /// Restore both the context and resource nesting even when the callback throws.
    pub fn run<T>(
        &self,
        ctx: &mut Ctx,
        callback: impl FnOnce(&mut Ctx) -> Result<T, Value>,
    ) -> Result<T, Value> {
        let previous = ctx.exchange_async_context(self.context.clone());
        let entered = self.notify(ctx, |hooks| &hooks.before);
        let result = match entered {
            Ok(()) => {
                let result = callback(ctx);
                let after = self.notify(ctx, |hooks| &hooks.after);
                result.and_then(|value| after.map(|()| value))
            }
            Err(error) => Err(error),
        };
        ctx.exchange_async_context(previous);
        result
    }

    /// Called after a one-shot completion or cancellation, never from a destructor or GC.
    pub fn destroy(&self, ctx: &mut Ctx) -> Result<(), Value> {
        self.notify(ctx, |hooks| &hooks.destroy)
    }

    fn notify(
        &self,
        ctx: &mut Ctx,
        select: impl FnOnce(&AsyncLifecycle) -> &Value,
    ) -> Result<(), Value> {
        if let Some(lifecycle) = &self.lifecycle {
            let hook = select(lifecycle);
            if hook.is_callable() {
                ctx.invoke(
                    hook.clone(),
                    Value::Undefined,
                    std::slice::from_ref(&self.resource),
                )?;
            }
        }
        Ok(())
    }
}
