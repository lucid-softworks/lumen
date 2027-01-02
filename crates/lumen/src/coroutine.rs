//! Stackful coroutines for generators (and async functions), using pooled threads by default.
//!
//! The opt-in Linux x86-64 and ARM64 fibers backend switches stacks on the driver thread.
//! It falls back to the thread backend if stack allocation fails.
//!
//! lumen is a tree-walking interpreter, so suspending a generator mid-body means parking its native
//! call stack. In the default backend each coroutine has an OS thread; control is handed back and forth with a
//! pair of channels in strict ping-pong — exactly one of {driver, coroutine thread} runs at any
//! instant, the other parked in `recv`. The shared [`Interp`] is therefore never touched
//! concurrently, which is why shuttling a `*mut Interp` across the thread boundary (see
//! [`InterpPtr`]) is sound in practice.
//!
//! Worker threads are **pooled**: spawning a fresh thread per async call / generator was ~30µs
//! (measured), dominating async cost, so finished workers return to an idle pool and are handed the
//! next coroutine instead. The pool grows to the high-water mark of concurrently *live* coroutines
//! and is reused across calls; only the ~6µs per-suspend channel handoff remains.
//!
//! The running coroutine's channels live in a thread-local [`YIELDER`], so a `yield` buried deep in
//! eval finds the right channel and nested coroutines (each on their own worker) need no extra
//! bookkeeping — every thread reads its own thread-local.
//!
//! Engine owns a boxed interpreter so driver moves preserve suspended stack pointers.

#[cfg(all(
    feature = "fibers",
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod fiber;
use std::cell::RefCell;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Mutex;

use crate::interpreter::Interp;
use crate::value::Value;

/// Driver → generator: resume the body.
pub enum Resume {
    /// `next(v)` — the `yield` expression evaluates to `v`.
    Next(Value),
    /// `return(v)` — inject a return completion at the suspended `yield`.
    Return(Value),
    /// `throw(e)` — inject a throw at the suspended `yield`.
    Throw(Value),
}

// `Resume`/`Suspend` carry `Value`s (which hold non-`Send` `Rc`s). Transferring them across the
// channel is sound because of the strict ping-pong: a value is produced on one side only after the
// other side has parked, so it is never touched on two threads at once.
unsafe impl Send for Resume {}
unsafe impl Send for Suspend {}

/// Generator → driver: the body parked or finished.
pub enum Suspend {
    /// `yield v` — parked, produced `v` (a generator value).
    Yield(Value),
    /// `await v` — parked waiting for `v` to settle (async functions/generators).
    Await(Value),
    /// The body ran to completion / `return v`.
    Done(Value),
    /// The body threw `e` and it escaped.
    Throw(Value),
}

/// A `*mut Interp` carried to the generator thread. Sound only under the strict ping-pong handoff:
/// when the generator thread dereferences it the driver is parked (not touching the interpreter),
/// and vice versa, so the two `&mut` reborrows are never *used* concurrently.
pub struct InterpPtr(pub *mut Interp);
unsafe impl Send for InterpPtr {}

// Both directions of the handoff carry the sender's current interpreter borrow. `&mut Interp` is
// `noalias`: if the pointer never left the parking side, the optimizer could assume `strict`,
// `depth` and `tco_ok` are unchanged across the channel calls and delete the writes restoring them.
type ResumeMsg = (InterpPtr, Resume);
type SuspendMsg = (InterpPtr, Suspend);

/// The generator body, boxed. It captures `Rc`s (the function + its scope) so it is not really
/// `Send`; the strict handoff makes moving it to the worker thread sound.
pub struct SendBody(pub Box<dyn FnOnce(&mut Interp) -> Suspend>);
unsafe impl Send for SendBody {}

/// The generator-thread side of the channels, kept in the worker thread's TLS.
struct Yielder {
    suspend_tx: Sender<SuspendMsg>,
    resume_rx: Receiver<ResumeMsg>,
}

thread_local! {
    static YIELDER: RefCell<Option<Yielder>> = const { RefCell::new(None) };
    /// Set on the coroutine thread when the body is an *async* generator, so `yield` knows to
    /// `Await` its operand (AsyncGeneratorYield) before suspending.
    static ASYNC_GEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the current thread is executing a generator body (so `yield` is legal here).
pub fn in_coroutine() -> bool {
    #[cfg(all(
        feature = "fibers",
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    if fiber::active() {
        return true;
    }
    YIELDER.with(|y| y.borrow().is_some())
}

/// Mark the running coroutine thread as an async generator body.
pub fn set_async_gen(v: bool) {
    ASYNC_GEN.with(|c| c.set(v));
}

/// Whether the running coroutine is an async generator (its `yield` awaits the operand).
pub fn in_async_gen() -> bool {
    ASYNC_GEN.with(|c| c.get())
}

/// Compiled async bodies suspend in the VM. Generators and interpreted async
/// bodies use a native call stack, either a fiber or a pooled worker.
pub enum Coroutine {
    #[cfg(all(
        feature = "fibers",
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    Fiber(fiber::Fiber),
    Thread(ThreadCoro),
    Vm(crate::bytecode::VmCoro),
}

impl Coroutine {
    #[inline]
    pub(crate) fn resume(&mut self, i: &mut Interp, signal: Resume) -> Suspend {
        // A parked top-level await must not put driver callbacks in a
        // module checkpoint. Restore the driver for every backend.
        let module_body = i.module_body;
        let result = match self {
            #[cfg(all(
                feature = "fibers",
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            ))]
            Coroutine::Fiber(c) => c.resume(i, signal),
            Coroutine::Thread(c) => c.resume(i, signal),
            Coroutine::Vm(c) => c.resume(i, signal),
        };
        i.module_body = module_body;
        result
    }
    /// Whether the body has finished (further resumes are no-ops).
    #[inline]
    pub fn done(&self) -> bool {
        match self {
            #[cfg(all(
                feature = "fibers",
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            ))]
            Coroutine::Fiber(c) => c.done,
            Coroutine::Thread(c) => c.done,
            Coroutine::Vm(c) => c.done,
        }
    }
    /// Whether the first resume has happened (distinguishes suspendedStart from a suspended yield).
    #[inline]
    pub fn started(&self) -> bool {
        match self {
            #[cfg(all(
                feature = "fibers",
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            ))]
            Coroutine::Fiber(c) => c.started,
            Coroutine::Thread(c) => c.started,
            Coroutine::Vm(c) => c.started,
        }
    }
}

/// An OS-thread-backed coroutine (a pooled worker runs the body; see [`spawn_coroutine`]).
pub struct ThreadCoro {
    // Until first drive, captures stay on the driver. Dropping an unstarted coroutine must
    // not release its Rc values concurrently with Engine teardown on another thread.
    stack_floor: usize,
    pending: Option<(Sender<Job>, Job)>,
    resume_tx: Sender<ResumeMsg>,
    suspend_rx: Receiver<SuspendMsg>,
    /// Set once the body has finished (Done/Throw); further resumes are no-ops.
    pub done: bool,
    /// Set on the first resume — distinguishes "suspendedStart" from a suspended yield.
    pub started: bool,
    /// Frame-ownership tag: `FnFrame`s pushed while this coroutine's body runs carry this id
    /// (via `Interp::cur_coro`), so a worker-thread panic can evict exactly the dead body's
    /// frames — they may be interleaved with the driver's own frames across suspensions, so a
    /// watermark truncate cannot find them.
    pub(crate) id: u32,
}

/// Allocates [`ThreadCoro::id`]s; 0 is reserved for "not in a coroutine body" (the main driver).
static CORO_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

impl ThreadCoro {
    /// Hand control to the generator and block until it next parks or finishes. Saves/restores the
    /// interpreter's scalar execution context (`strict`, recursion `depth`, tail-call eligibility
    /// `tco_ok`) across the handoff so the driver and the body don't clobber each other's. `tco_ok`
    /// matters because a coroutine body executes outside `Interp::call`'s tail-call trampoline: if a
    /// leaked `tco_ok == true` reached an `async`/generator body, its `return f(...)` would be parked
    /// as a pending tail call that nothing ever runs, and the body would resolve to `undefined`.
    pub(crate) fn resume(&mut self, i: &mut Interp, signal: Resume) -> Suspend {
        if self.done {
            return Suspend::Done(Value::Undefined);
        }
        if let Some((worker, job)) = self.pending.take() {
            if worker.send(job).is_err() {
                self.done = true;
                return Suspend::Throw(i.make_error("TypeError", "coroutine worker unavailable"));
            }
        }
        self.started = true;
        let (saved_strict, saved_depth, saved_tco) = (i.strict, i.depth, i.tco_ok);
        let saved_compiled = i.compiled_frames;
        let saved_coro = std::mem::replace(&mut i.cur_coro, self.id);
        let guarded = i.worker_stack_floor != 0;
        if guarded {
            std::mem::swap(&mut self.stack_floor, &mut i.worker_stack_floor);
        }
        let _ = self.resume_tx.send((InterpPtr(i), signal));
        let s = self.suspend_rx.recv();
        if guarded {
            std::mem::swap(&mut self.stack_floor, &mut i.worker_stack_floor);
        }
        i.cur_coro = saved_coro;
        i.strict = saved_strict;
        i.depth = saved_depth;
        i.tco_ok = saved_tco;
        match s {
            Ok((_, s)) => {
                if matches!(s, Suspend::Done(_) | Suspend::Throw(_)) {
                    self.done = true;
                }
                s
            }
            // The worker died (panicked) — treat as a finished generator. Its unwind skipped the
            // straight-line `fn_frames.pop()`s of any calls the body had in flight — across ALL
            // its resumes, whose frames may be interleaved with the driver's — while dropping
            // their callee handles, so those frames' `fn_ptr`s no longer point at live objects
            // (see `FnFrame::fn_ptr`). Evict exactly this body's frames by ownership tag before
            // anything (an error's `capture_stack`, `f.caller` reflection) reconstructs a handle
            // through one.
            Err(_) => {
                i.fn_frames.retain(|f| f.coro != self.id);
                i.compiled_frames = saved_compiled;
                self.done = true;
                Suspend::Done(Value::Undefined)
            }
        }
    }
}

impl Drop for ThreadCoro {
    fn drop(&mut self) {
        if let Some((worker, job)) = self.pending.take() {
            drop(job);
            IDLE.lock().unwrap().push(worker);
        }
    }
}

/// Park the running coroutine, hand `msg` (a `Yield` or `Await`) to the driver, and block until
/// resumed. Restores the body's scalar context (which the driver mutated while it ran).
fn park(i: &mut Interp, msg: Suspend) -> Resume {
    // An await resumes its evaluation. A synchronous generator yield
    // instead inherits the checkpoint of the next caller.
    let module_body = matches!(msg, Suspend::Await(_)).then_some(i.module_body);
    let (gen_strict, gen_depth, gen_tco) = (i.strict, i.depth, i.tco_ok);
    #[cfg(all(
        feature = "fibers",
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    if fiber::active() {
        let (interp, resumed) = fiber::park(msg);
        // SAFETY: Fiber::resume passes the live interpreter on every handoff,
        // and the driver stays suspended until this stack yields or returns.
        let i = unsafe { &mut *interp };
        i.module_body = module_body.unwrap_or(i.module_body);
        (i.strict, i.depth, i.tco_ok) = (gen_strict, gen_depth, gen_tco);
        return resumed;
    }
    let resumed = YIELDER.with(|y| {
        let b = y.borrow();
        let yl = b.as_ref().expect("suspend outside a coroutine");
        let _ = yl.suspend_tx.send((InterpPtr(i), msg));
        yl.resume_rx.recv()
    });
    match resumed {
        Ok((InterpPtr(interp), r)) => {
            // SAFETY: the driver sent its live interpreter and is now blocked in `recv`.
            let i = unsafe { &mut *interp };
            i.module_body = module_body.unwrap_or(i.module_body);
            (i.strict, i.depth, i.tco_ok) = (gen_strict, gen_depth, gen_tco);
            r
        }
        // `recv` errors only when the driver's `resume_tx` was dropped — i.e. the `Coroutine` (and
        // usually the owning `Engine`) is being torn down. Resuming the body here would run JS
        // (`finally` blocks, iterator-close) that dereferences the shared `*mut Interp` from this
        // thread while the main thread tears it down — a data race that surfaced as random
        // `RefCell already borrowed` panics / SIGSEGV. Instead, never touch the interpreter again:
        // park forever, holding only the captured `Rc`s. The detached thread is reaped at process
        // exit (the generator never outlives its `Engine`).
        Err(_) => loop {
            std::thread::park();
        },
    }
}

/// `yield value` — park producing a generator value.
pub fn coroutine_yield(i: &mut Interp, value: Value) -> Resume {
    park(i, Suspend::Yield(value))
}

/// `await value` — park waiting for `value` to settle.
pub fn coroutine_await(i: &mut Interp, value: Value) -> Resume {
    park(i, Suspend::Await(value))
}

/// Thrown as a JS `Error` when a coroutine cannot start (wasm32 has no OS threads, so
/// `std::thread::Builder::spawn` reports `Unsupported` there).
#[cfg(target_arch = "wasm32")]
pub const UNSUPPORTED_MSG: &str =
    "generators and async functions require OS threads, which this WebAssembly build does not have";

#[cfg(not(target_arch = "wasm32"))]
pub const UNSUPPORTED_MSG: &str = "could not allocate a coroutine stack";

/// One unit of work for a pooled worker: the interpreter pointer, the body to run, and this
/// coroutine's channel ends. All fields are `Send` (via the `unsafe impl`s above / channel `Send`),
/// so `Job` is `Send`; moving the captured `Rc`s to the worker is sound for the same ping-pong
/// reason `spawn` was — the driver stops touching them the instant it sends.
struct Job {
    symbols: SendSymbols,
    ptr: InterpPtr,
    body: SendBody,
    resume_rx: Receiver<ResumeMsg>,
    suspend_tx: Sender<SuspendMsg>,
}

// The symbol registry travels with the interpreter under the same strict handoff as InterpPtr.
struct SendSymbols(crate::interpreter::CoroutineSymbols);
unsafe impl Send for SendSymbols {}

/// Idle worker threads waiting for their next coroutine. Guarded by a plain `Mutex`: under the
/// strict ping-pong exactly one thread touches the interpreter at a time, so contention is
/// near-zero (a worker only pushes itself back *after* handing its final value to the driver).
static IDLE: Mutex<Vec<Sender<Job>>> = Mutex::new(Vec::new());

/// Grab an idle worker, or start a new one. `Err` when the platform cannot spawn threads (wasm32).
fn get_worker() -> std::io::Result<Sender<Job>> {
    if let Some(tx) = IDLE.lock().unwrap().pop() {
        return Ok(tx);
    }
    let (job_tx, job_rx) = channel::<Job>();
    let self_tx = job_tx.clone();
    std::thread::Builder::new()
        // Generous stack: the tree-walker recurses up to MAX_EVAL_DEPTH (1500) frames.
        .stack_size(64 * 1024 * 1024)
        .spawn(move || worker_loop(job_rx, self_tx))?;
    Ok(job_tx)
}

/// A pooled worker: run one coroutine to completion, return to the idle pool, repeat. A worker that
/// parks forever (its `Engine` was torn down while it was suspended; see `park`) simply never comes
/// back — the same leak-at-teardown as the pre-pool one-thread-per-coroutine design.
fn worker_loop(job_rx: Receiver<Job>, self_tx: Sender<Job>) {
    while let Ok(job) = job_rx.recv() {
        run_job(job);
        IDLE.lock().unwrap().push(self_tx.clone());
    }
}

/// Set up this thread's coroutine TLS, run the body from its first drive to completion, and hand
/// the outcome to the driver. Resets the per-thread coroutine state a reused worker would otherwise
/// inherit from its previous job.
fn run_job(job: Job) {
    let Job {
        symbols,
        ptr,
        body,
        resume_rx,
        suspend_tx,
    } = job;
    let SendBody(body) = body;
    let previous_symbols = symbols.0.replace();
    // A plain async body never sets ASYNC_GEN, so it must not inherit a previous async-generator
    // job's `true`.
    ASYNC_GEN.with(|c| c.set(false));
    YIELDER.with(|y| {
        *y.borrow_mut() = Some(Yielder {
            suspend_tx: suspend_tx.clone(),
            resume_rx,
        })
    });
    // Park until the first next()/return()/throw(); the body doesn't run before then.
    let first = YIELDER.with(|y| y.borrow().as_ref().unwrap().resume_rx.recv());
    let outcome = match first {
        Err(_) => {
            YIELDER.with(|y| *y.borrow_mut() = None);
            drop(body);
            previous_symbols.replace();
            return; // dropped before first drive
        }
        Ok((ptr, Resume::Next(_))) => {
            let interp = unsafe { &mut *ptr.0 };
            body(interp)
        }
        Ok((_, Resume::Return(v))) => {
            drop(body);
            Suspend::Done(v)
        }
        Ok((_, Resume::Throw(e))) => {
            drop(body);
            Suspend::Throw(e)
        }
    };
    // Release this worker's symbol registry handle before waking the driver.
    previous_symbols.replace();
    let _ = suspend_tx.send((ptr, outcome));
    // Clear the TLS so the next job starts clean and `in_coroutine()` reads false between jobs.
    YIELDER.with(|y| *y.borrow_mut() = None);
}

/// Create a stackful coroutine, parked until its first [`Coroutine::resume`].
/// `Err` when the platform cannot spawn threads (wasm32).
pub fn spawn_coroutine(interp: &mut Interp, body: SendBody) -> std::io::Result<Coroutine> {
    #[cfg(all(
        feature = "fibers",
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    if interp.worker_stack_floor != 0 {
        // The sandbox cannot fall back to clone(2). Keep small stacks out of
        // the pool used by ordinary engines with a larger recursion budget.
        return fiber::worker(body);
    } else if let Ok(stack) = fiber::stack() {
        return Ok(Coroutine::Fiber(fiber::Fiber::new(body, stack)));
    }
    let (resume_tx, resume_rx) = channel::<ResumeMsg>();
    let (suspend_tx, suspend_rx) = channel::<SuspendMsg>();
    let worker = get_worker()?;
    let context = crate::value::gc_context();
    let body = SendBody(Box::new(move |interp| {
        let _context = context.enter();
        (body.0)(interp)
    }));
    let job = Job {
        symbols: SendSymbols(crate::interpreter::CoroutineSymbols::capture()),
        ptr: InterpPtr(interp),
        body,
        resume_rx,
        suspend_tx,
    };
    Ok(Coroutine::Thread(ThreadCoro {
        stack_floor: usize::MAX,
        pending: Some((worker, job)),
        id: CORO_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        resume_tx,
        suspend_rx,
        done: false,
        started: false,
    }))
}

#[cfg(test)]
mod gc_tests {
    use super::*;
    use crate::value::{gc_snapshot, live_objects, Object};
    use std::rc::Rc;

    fn round_trips() {
        let mut interp = Interp::new();
        let baseline = live_objects();
        for _ in 0..32 {
            let parent = Object::new(None);
            let parent_weak = Rc::downgrade(&parent);
            let mut coroutine = spawn_coroutine(
                &mut interp,
                SendBody(Box::new(move |interp| {
                    drop(parent);
                    assert_eq!(live_objects(), baseline);
                    let child = Object::new(None);
                    assert!(gc_snapshot().iter().any(|o| Rc::ptr_eq(o, &child)));
                    interp.collect_garbage_for_host();
                    Suspend::Done(Value::Obj(child))
                })),
            )
            .unwrap();
            let Suspend::Done(Value::Obj(child)) =
                coroutine.resume(&mut interp, Resume::Next(Value::Undefined))
            else {
                panic!("coroutine did not return its object");
            };
            assert!(parent_weak.upgrade().is_none());
            assert!(gc_snapshot().iter().any(|o| Rc::ptr_eq(o, &child)));
            assert_eq!(live_objects(), baseline + 1);
            drop(child);
            assert_eq!(live_objects(), baseline);
        }
    }

    #[test]
    fn gc_tracks_objects_across_coroutine_handoffs_and_worker_reuse() {
        round_trips();
    }

    #[test]
    fn gc_contexts_remain_independent_on_concurrent_drivers() {
        let first = std::thread::spawn(round_trips);
        let second = std::thread::spawn(round_trips);
        first.join().unwrap();
        second.join().unwrap();
    }

    #[test]
    fn gc_collects_scopes_created_by_nested_coroutines() {
        let mut interp = Interp::new();
        let observed = Rc::new(RefCell::new(None));
        let capture = observed.clone();
        let mut outer = spawn_coroutine(
            &mut interp,
            SendBody(Box::new(move |interp| {
                let mut inner = spawn_coroutine(
                    interp,
                    SendBody(Box::new(move |_| {
                        let scope = crate::interpreter::new_scope(None);
                        scope.borrow_mut().parent = Some(scope.clone());
                        *capture.borrow_mut() = Some(Rc::downgrade(&scope));
                        Suspend::Done(Value::Undefined)
                    })),
                )
                .unwrap();
                inner.resume(interp, Resume::Next(Value::Undefined))
            })),
        )
        .unwrap();
        assert!(matches!(
            outer.resume(&mut interp, Resume::Next(Value::Undefined)),
            Suspend::Done(Value::Undefined)
        ));
        let weak = observed.borrow_mut().take().unwrap();
        assert!(weak.upgrade().is_some());
        interp.collect_garbage_for_host();
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn dropping_unstarted_coroutines_releases_captures_on_driver() {
        let mut interp = Interp::new();
        let baseline = live_objects();
        for _ in 0..32 {
            let object = Object::new(None);
            let weak = Rc::downgrade(&object);
            let coroutine = spawn_coroutine(
                &mut interp,
                SendBody(Box::new(move |_| {
                    drop(object);
                    panic!("unstarted coroutine ran")
                })),
            )
            .unwrap();
            drop(coroutine);
            assert!(weak.upgrade().is_none());
            assert_eq!(live_objects(), baseline);
        }
    }

    #[test]
    fn initial_return_and_throw_release_captures_before_handoff() {
        let mut interp = Interp::new();
        let baseline = live_objects();
        for throwing in [false, true] {
            let object = Object::new(None);
            let weak = Rc::downgrade(&object);
            let mut coroutine = spawn_coroutine(
                &mut interp,
                SendBody(Box::new(move |_| {
                    drop(object);
                    panic!("body ran on initial return/throw")
                })),
            )
            .unwrap();
            let signal = if throwing {
                Resume::Throw(Value::Num(7.0))
            } else {
                Resume::Return(Value::Num(7.0))
            };
            let result = coroutine.resume(&mut interp, signal);
            assert!(match result {
                Suspend::Throw(Value::Num(7.0)) => throwing,
                Suspend::Done(Value::Num(7.0)) => !throwing,
                _ => false,
            });
            assert!(weak.upgrade().is_none());
            assert_eq!(live_objects(), baseline);
        }
    }
}
