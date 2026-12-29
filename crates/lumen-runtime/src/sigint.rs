//! SIGINT is process-wide. Each subscribed runtime observes the generation
//! independently and runs its callback on its own event loop.
use lumen_host::{AsyncScope, Ctx, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(unix)]
use std::sync::Mutex;

static GENERATION: AtomicUsize = AtomicUsize::new(0);
#[cfg(unix)]
static HANDLER: Mutex<Handler> = Mutex::new(Handler {
    subscribers: 0,
    previous: 0,
});

#[cfg(unix)]
struct Handler {
    subscribers: usize,
    previous: usize,
}

#[cfg(unix)]
extern "C" {
    // Unix signal dispositions include SIG_DFL, SIG_IGN and SIG_ERR as
    // pointer-sized sentinel values, not necessarily callable addresses.
    fn signal(sig: i32, disposition: usize) -> usize;
}

#[cfg(unix)]
extern "C" fn interrupt(_: i32) {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

pub(crate) struct Watch {
    callback: Value,
    scope: AsyncScope,
    seen: usize,
}

impl Watch {
    pub(crate) fn pending(&mut self) -> Option<(Value, AsyncScope)> {
        let current = GENERATION.load(Ordering::Relaxed);
        if current == self.seen {
            return None;
        }
        self.seen = current;
        Some((self.callback.clone(), self.scope.clone()))
    }
}

#[cfg(unix)]
impl Drop for Watch {
    fn drop(&mut self) {
        let mut handler = HANDLER.lock().unwrap();
        handler.subscribers -= 1;
        if handler.subscribers == 0 {
            // SAFETY: Restore the disposition returned by signal on first use.
            unsafe {
                signal(2, handler.previous);
            }
        }
    }
}

#[cfg(unix)]
pub(crate) fn watch(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let Some(callback) = args.first().filter(|v| v.is_callable()) else {
        if let Some(watch) = ctx.op_state().take::<Watch>() {
            watch.scope.destroy(ctx)?;
        }
        return Ok(Value::Undefined);
    };
    if !ctx.op_state().has::<Watch>() {
        let scope = AsyncScope::capture(ctx, "SIGNALWRAP")?;
        let seen = GENERATION.load(Ordering::Relaxed);
        let mut handler = HANDLER.lock().unwrap();
        if handler.subscribers == 0 {
            // SAFETY: interrupt has static lifetime and only updates an atomic.
            let previous = unsafe { signal(2, interrupt as *const () as usize) };
            if previous == usize::MAX {
                return Err(ctx.make_error("Error", "Could not install SIGINT handler"));
            }
            handler.previous = previous;
        }
        handler.subscribers += 1;
        drop(handler);
        ctx.op_state().put(Watch {
            callback: callback.clone(),
            scope,
            seen,
        });
    }
    Ok(Value::Undefined)
}

#[cfg(not(unix))]
pub(crate) fn watch(_: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    Ok(Value::Undefined)
}
