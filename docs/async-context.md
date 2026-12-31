# Async context support

Lumen carries an opaque JavaScript value through promise jobs and runtime callbacks. The engine
captures it when a reaction or microtask is registered. Resolving a promise in another context does
not replace the registered context. A job restores its captured context while it runs and reinstates
the caller's context afterward, including when JavaScript throws or changes the current context.

## Node.js APIs

`node:async_hooks` provides `AsyncLocalStorage`, `AsyncResource`, `createHook`,
`executionAsyncId`, `triggerAsyncId`, and `executionAsyncResource`.

`AsyncLocalStorage` uses engine context snapshots. It does not install promise hooks. Independent
instances can hold different stores, and concurrent requests keep their own snapshots. `run`,
`enterWith`, `exit`, `disable`, static `bind` and `snapshot`, and the `name` and `defaultValue`
constructor options are supported. `withScope(store)` returns a disposable `RunScope` that enters
the store immediately and restores the previous binding when disposed, including through `using`.
Like Node.js 24.22.1, `disable` removes the store from the active
frame; snapshots captured from other frames can still hold their stores.

`AsyncResource` captures the current stores and assigns execution and trigger IDs. Its
`runInAsyncScope` and `bind` methods enter that resource while invoking the callback.
`EventEmitterAsyncResource` uses the same resource implementation. Hook callbacks receive `init`,
`before`, `after`, `destroy`, and `promiseResolve` notifications. An exception from a `createHook`
callback prints the error and terminates the process, as in Node.js.

`node:domain` uses a separate async store for its active domain and stack. Timer, microtask,
filesystem, and promise callbacks retain their domain. The runtime offers callback exceptions and
unhandled promise rejections to domain handlers before normal error reporting. EventEmitter
membership, `bind`, `intercept`, and nested `enter`/`exit` use the same store. Domain resource
observation starts on first use, so loading the runtime alone does not enable promise hooks.

Runtime task registrations capture context before starting native work. This includes filesystem,
DNS, TCP, UDP, TLS, child-process streams, worker inboxes, WebSocket and EventSource callbacks,
HTTP server dispatch, and N-API threadsafe functions. Timers, intervals, immediates, `nextTick`, and
`queueMicrotask` also preserve context. Same-realm message ports and broadcast channels deliver in
the receiver's creation context. Stores do not cross worker-thread boundaries.

`node:v8` exposes `promiseHooks.createHook`, `onInit`, `onBefore`, `onAfter`, and `onSettled`.
Registrations can coexist and each returns an independent stop function. Hook callbacks must be
synchronous. Removing the last hook restores the engine's promise optimizations after the current
resource has unwound. Exceptions from V8-style promise hooks reach the runtime's callback error
reporter after the current subscribers finish, before the promise operation resumes.
If the reporter itself triggers a throwing promise hook, the runtime suppresses that nested
report to prevent recursion. Later independent errors still reach the reporter.

See [the runnable examples](../examples/async-context/README.md) for concurrent HTTP requests,
a custom work queue, lifecycle tracing, and promise observation.

## Engine embedding

The `embed` feature exposes these methods on `lumen::embed::Ctx`:

- `capture_async_context()` returns the current value, initially `undefined`.
- `exchange_async_context(value)` installs a value and returns the previous one.
- `set_promise_hooks(PromiseHooks)` replaces the optional promise callbacks. An all-default
  `PromiseHooks` removes them. The callbacks are `init(promise, parent)`, `before(promise)`,
  `after(promise)`, and `resolve(promise)`.
- `take_promise_hook_errors()` drains exceptions thrown by engine promise callbacks. The
  embedder decides how to report them; they do not replace a promise reaction's result.
- `promise_observer_data` and `set_promise_observer_data` attach embedder metadata to a promise,
  including a frozen promise. The collector traces metadata as a promise-owned edge.
- `track_promise_destruction(promise, token)` schedules a numeric token for delivery when that
  promise is freed. `track_object_destruction` does the same for ordinary host resources.
  `take_destroyed_promises()` drains both kinds of tokens.
- `enable_async_job_tracking()` enables job identities for runtime execution-ID bookkeeping.
  `current_async_job_id()` returns zero outside a job and restores the outer ID after nested jobs.
  This tracking does not enable promise hooks or disable promise optimizations.

An embedder invoking a callback directly must restore its own context switch:

```rust
use lumen::embed::{Ctx, Value};

fn call_in_context(
    ctx: &mut Ctx,
    context: Value,
    callback: Value,
) -> Result<Value, Value> {
    let previous = ctx.exchange_async_context(context);
    let result = ctx.invoke(callback, Value::Undefined, &[]);
    ctx.exchange_async_context(previous);
    result
}
```

Promise hooks are independent of Node.js. They observe promise identity and parent relationships
through `then`, async functions, async generators, and thenable assimilation. When installed, they
guard shortcuts that combine reactions or eliminate internal promises. With hooks removed, those
shortcuts remain available on the interpreter, bytecode VM, and JIT.

Destruction tracking stores tokens rather than strong promise references. Freeing a promise or
resource only appends a token to a Rust queue. It never executes JavaScript. The runtime delivers
`destroy` at a later event-loop checkpoint. Keeping a promise in application or hook data keeps it
alive normally, so its destruction is delayed.

## Compatibility limits

The behavioral reference is Node.js 24.22.1. Differential tests compare normalized traces and
relationships rather than absolute IDs. Lumen has a different event loop and native I/O substrate,
so it does not reproduce Node's complete libuv resource graph or provider-specific resource
objects. An I/O operation can expose additional internal promises, and resource types and event
counts can differ. Callback-style filesystem operations retain their existing `nextTick` wrappers
rather than exposing Node's `FSREQCALLBACK` object.

`nextTick` uses a separate priority queue in both CLI and embedded runtimes. That queue captures
context when callbacks are registered and currently runs after promise microtasks, unlike Node,
but still before the destroy checkpoint.

Accepted socket callbacks inherit Lumen's registered accept/read context. Node can initialize an
accepted socket in a different ambient context. Bind a callback explicitly when the application
requires a particular store regardless of the socket's native resource context. Plain EventEmitter
listeners still run in the context of `emit`; listener registration alone does not bind a store.

Hooks enabled after a compressed promise operation was already scheduled cannot reconstruct
promise identities that operation previously eliminated. Install hooks before scheduling work when
the complete internal lifecycle trace matters. Operations scheduled while hooks are active use
observable promise paths.

The domain shim does not implement Node's uncaught-exception capture ownership or process abort
flags. Its stack belongs to each async context, so internal `_stack` contents and nested exception
unwinding can differ from Node's global domain bookkeeping. Direct `Runtime::eval` returns top-level exceptions as `Completion::Throw`; CJS entrypoints
and asynchronous callback failures can be routed through domains. A synchronous throw from
`domain.run` remains catchable by the caller, as in Node.

Collection timing and destruction order are not deterministic and can differ from Node. Delivering
`destroy` requires a subsequent runtime checkpoint. `process.nextTick` callbacks run before that
checkpoint in both CLI and embedded runtimes, matching Node's nextTick-before-destroy ordering.
General `WeakRef` and `FinalizationRegistry` behavior is unchanged; this implementation does not
rely on them for promise destruction.

Debug CLI builds can overflow the interpreter stack on deep `AsyncLocalStorage.run`/`exit`
recursion, such as the upstream depth-100 leak test. Release builds complete that case. This is a
debug stack-consumption limit, not an ALS store leak.

## Validation and benchmarks

The engine tests include saved Node promise traces and replay them on every execution tier.
Runtime differential tests require Node on `PATH` and cover concurrent stores, nested resources,
rejections, timers, microtasks, filesystem callbacks, networking, and hook registration changes.

```sh
cargo test -p lumen
cargo test -p lumen-runtime -p lumen-host -p lumen-timers -p lumen-node
cargo build --release -p lumen --bin lumen
target/release/lumen crates/lumen/benches/async_context_disabled.js
```

The benchmark leaves both context and hooks unset. It uses `performance.now()` when available
and falls back to `Date.now()` in the standalone engine. Compare the same script and checksums
against a baseline release build on the same machine, alternating the binaries across several
runs. Use the same compiler, build options, and upstream changes in both builds. Comparing an
older baseline against a branch that has merged newer upstream changes also measures those
changes. Run benchmarks without concurrent builds or tests.

These results measure the benchmark workloads, not general application throughput.
