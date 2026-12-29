# Async context and lifecycle examples

These examples use built-in modules and need no package installation. Each script finishes on its
own and checks its results with `node:assert/strict`.

From the repository root:

```sh
cargo build --release -p lumen-cli
target/release/lumen-cli examples/async-context/request-pipeline.cjs
target/release/lumen-cli examples/async-context/resource-pool.cjs
target/release/lumen-cli examples/async-context/promise-lifecycle.cjs
target/release/lumen-cli examples/async-context/domain-isolation.cjs
```

The same scripts run with Node.js 24.22.1. Replace `target/release/lumen-cli` with `node`.

- `request-pipeline.cjs` sends three concurrent requests to a local HTTP server. Two independent
  `AsyncLocalStorage` instances track request IDs and nested spans through filesystem reads,
  timers, `nextTick`, promise aggregation, and a recovered rejection. It leaves promise hooks
  disabled.
- `resource-pool.cjs` gives each queued job an `AsyncResource` while dispatching work from the
  pool's own context. It checks execution and trigger IDs, observes lifecycle events with
  `createHook`, handles a failed job, and uses `EventEmitterAsyncResource` for notifications.
  Every submitted resource calls `emitDestroy`, including failed jobs.
- `promise-lifecycle.cjs` records promise identity, parent relationships, execution, and settlement
  through `node:v8`. It includes thenable assimilation, async iteration, rejection recovery, and
  two independently removable hook registrations.

- `domain-isolation.cjs` runs two legacy domains concurrently. Filesystem callbacks and timers
  retain their domain, emitters inherit membership, and thrown callback errors reach the correct
  error listener. This example covers compatibility with existing domain users.

Hooks collect data and print it afterward. Logging from an async hook can create more resources
and recursively invoke the hook. Async IDs and event counts depend on the runtime's internal work;
compare relationships and assertions rather than expecting identical numeric IDs.

See [async context support](../../docs/async-context.md) for embedding APIs and compatibility gaps.
