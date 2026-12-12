# x86-64 engine performance

## Reproducing the comparison

Build the release shell at baseline commit `b15c24e9` and save that executable as
`target/base`. Then build the updated tree and run the repository driver.

```sh
cargo build --release -p lumen --bin lumen
node scripts/bench-js-engine.mjs target/release/lumen node bun target/base target/release/lumen
```

The driver runs the same combined script for each executable. The
[raw results](benchmarks/x64-engine-2026-12-12.json) include the pinned revision,
host, engine versions, workload scores and six groups of focused timings. The
suite reports higher scores for faster execution. The focused fixtures report
elapsed time and check their result or checksum across engines.

## Interpreting the score

The suite combines eight workloads with a geometric mean. RegExp contributes
an unusually large gain because many calls discard their return values. This
workload measures how much matching the engine can safely skip. Code that uses
each match or calls user-defined methods should see a different speedup.
Splay also benefits from constructing only the parts of a literal tree that
the program observes. The workload scores show how these effects differ from
the cost of dispatching methods or doing arithmetic.

## What the engine checks

- **Numeric and array loops.** The x86-64 backend guards external values,
  method identities and array bounds before entering specialized loops.
  Nonnegative integer arithmetic can resume in the floating-point loop
  before the first observable write of a failing iteration. Calculated
  indices use exits that reconstruct the operand stack at the failing access.
- **Object access and calls.** The backend can borrow fields through a
  comparison or getter chain. It checks live shapes, prototypes and descriptors
  before consuming a result. A changed receiver can still use another way in
  the live property cache. The first two named entries fit inside an x86-64
  object. Native probes check storage and length before reading a slot.
- **Literal construction.** Small primitive arrays share a buffer until
  mutation. The x86-64 compiler can evaluate a bounded, pure recursive
  literal factory into a recipe. Calls validate their inputs and recursive
  bindings. Each observed child has its own identity. The collector traces
  the prototypes and any materialized fields without forcing child creation.
- **Discarded regular expression calls.** The engine checks the entire
  sequence before changing observable state. Stateful searches and resets
  run in order, including operations on aliases. A backwards search recovers
  the last successful match for legacy statics. Repeated calls to fully
  validated functions can stop when every loop-carried `lastIndex` is
  unchanged. A getter, replaced method, unsupported argument or changed
  species sends execution back to ordinary bytecode.

Run `cargo test -p lumen` for the engine tests. The regression cases compare
the interpreter and JIT across mutation, aliases, exceptions, numeric edge
cases and changes to previously stable bindings.
