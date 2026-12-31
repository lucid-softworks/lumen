//! Linux x86-64 and ARM64 stackful coroutines. Each resume runs on the driver thread,
//! sharing its heap registry and allocator. Only the active stack may suspend.
use super::{Interp, Resume, SendBody, Suspend, ASYNC_GEN, CORO_ID};
use corosensei::{stack::DefaultStack, Coroutine, CoroutineResult, Yielder};
use std::cell::{Cell, RefCell};

// Pass the current interpreter borrow across every stack switch. Both stacks
// touch its scalar context. Capturing a pointer only at spawn hides those
// writes from the optimizer when the driver later resumes a parked stack.
type Input = (*mut Interp, Resume);
type StackBody = Coroutine<Input, Suspend, Suspend>;
thread_local! {
    // Only completed stacks are reusable. Bound retention on long-lived drivers.
    static IDLE: RefCell<Vec<DefaultStack>> = const { RefCell::new(Vec::new()) };
    static ACTIVE: Cell<*const Yielder<Input, Suspend>> = const { Cell::new(std::ptr::null()) };
}

pub(super) fn stack() -> std::io::Result<DefaultStack> {
    match IDLE.with(|s| s.borrow_mut().pop()) {
        Some(stack) => Ok(stack),
        None => DefaultStack::new(64 * 1024 * 1024),
    }
}

pub(super) fn worker(body: SendBody) -> std::io::Result<super::Coroutine> {
    let stack = DefaultStack::new(8 * 1024 * 1024)?;
    Ok(super::Coroutine::Fiber(Fiber::new(body, stack)))
}

pub(super) fn active() -> bool {
    !ACTIVE.get().is_null()
}

pub(super) fn park(msg: Suspend) -> Input {
    let yielder = ACTIVE.get();
    assert!(!yielder.is_null());
    // SAFETY: installed by the running stack's entry point. resume restores
    // the parent's pointer on every yield, return or panic, including nesting.
    unsafe { (*yielder).suspend(msg) }
}

pub struct Fiber {
    stack_floor: usize,
    body: Option<StackBody>,
    yielder: *const Yielder<Input, Suspend>,
    async_gen: bool,
    id: u32,
    pub(super) done: bool,
    pub(super) started: bool,
}

impl Fiber {
    pub(super) fn new(body: SendBody, stack: DefaultStack) -> Self {
        let body = Coroutine::with_stack(stack, move |y, (interp, first): Input| {
            ACTIVE.set(y);
            match first {
                // SAFETY: same address-stability contract as ThreadCoro. The
                // driver is suspended and no other stack can access Interp.
                Resume::Next(_) => (body.0)(unsafe { &mut *interp }),
                Resume::Return(v) => Suspend::Done(v),
                Resume::Throw(e) => Suspend::Throw(e),
            }
        });
        Self {
            stack_floor: usize::MAX,
            body: Some(body),
            yielder: std::ptr::null(),
            async_gen: false,
            id: CORO_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            done: false,
            started: false,
        }
    }

    pub(super) fn resume(&mut self, i: &mut Interp, signal: Resume) -> Suspend {
        let Some(body) = self.body.as_mut() else {
            return Suspend::Done(super::Value::Undefined);
        };
        self.started = true;
        let saved = (i.strict, i.depth, i.tco_ok, i.cur_coro);
        let saved_compiled = i.compiled_frames;
        i.cur_coro = self.id;
        let parent = ACTIVE.replace(self.yielder);
        let was_async = ASYNC_GEN.replace(self.async_gen);
        let guarded = i.worker_stack_floor != 0;
        if guarded {
            std::mem::swap(&mut self.stack_floor, &mut i.worker_stack_floor);
        }
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body.resume((i, signal))));
        if guarded {
            std::mem::swap(&mut self.stack_floor, &mut i.worker_stack_floor);
        }
        self.yielder = ACTIVE.replace(parent);
        self.async_gen = ASYNC_GEN.replace(was_async);
        (i.strict, i.depth, i.tco_ok, i.cur_coro) = saved;
        match result {
            Ok(CoroutineResult::Yield(s)) => s,
            Ok(CoroutineResult::Return(s)) => {
                self.done = true;
                let stack = self.body.take().unwrap().into_stack();
                IDLE.with(|pool| {
                    let mut pool = pool.borrow_mut();
                    if !guarded && pool.len() < 8 {
                        pool.push(stack);
                    }
                });
                s
            }
            Err(_) => {
                i.fn_frames.retain(|f| f.coro != self.id);
                i.compiled_frames = saved_compiled;
                self.done = true;
                self.body = None;
                Suspend::Done(super::Value::Undefined)
            }
        }
    }
}

impl Drop for Fiber {
    fn drop(&mut self) {
        if self.started && !self.done {
            // Mirror ThreadCoro's parked-at-shutdown behavior. A suspended
            // body can hold references into a partially destroyed interpreter.
            // Never re-enter it or unwind it (release builds abort on panic).
            std::mem::forget(self.body.take());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coroutine::{coroutine_yield, in_async_gen, set_async_gen, spawn_coroutine};
    use crate::value::Value;

    #[test]
    fn nested_stacks_restore_parent_on_yield_and_completion() {
        let mut i = Interp::new();
        let driver = std::thread::current().id();
        let mut outer = spawn_coroutine(
            &mut i,
            SendBody(Box::new(move |i| {
                assert_eq!(std::thread::current().id(), driver);
                set_async_gen(true);
                let mut child = spawn_coroutine(
                    i,
                    SendBody(Box::new(|i| {
                        assert!(!in_async_gen());
                        coroutine_yield(i, Value::Num(1.0));
                        assert!(!in_async_gen());
                        Suspend::Done(Value::Num(2.0))
                    })),
                )
                .unwrap();
                assert!(matches!(
                    child.resume(i, Resume::Next(Value::Undefined)),
                    Suspend::Yield(Value::Num(1.0))
                ));
                assert!(in_async_gen());
                coroutine_yield(i, Value::Num(3.0));
                assert!(in_async_gen());
                let result = child.resume(i, Resume::Next(Value::Undefined));
                assert!(in_async_gen());
                result
            })),
        )
        .unwrap();
        assert!(matches!(
            outer.resume(&mut i, Resume::Next(Value::Undefined)),
            Suspend::Yield(Value::Num(3.0))
        ));
        assert!(!active() && !in_async_gen());
        assert!(matches!(
            outer.resume(&mut i, Resume::Next(Value::Undefined)),
            Suspend::Done(Value::Num(2.0))
        ));
        assert!(!active() && !in_async_gen());
    }
}
