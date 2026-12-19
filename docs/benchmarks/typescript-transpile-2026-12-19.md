# TypeScript transpilation on Linux x86-64

The [upstream workload](https://github.com/lucid-softworks/js-engine-benchmark/blob/587469b5fbc1462f25b5132f1d59b984f12f303f/benchmarks/real-world/typescript-transpile.js)
calls the TypeScript 5.9.3 JavaScript compiler seven times per iteration and
checks a checksum of the emitted JavaScript. Six files contain typed arrow
functions and the seventh changes with the seed. All measurements use the
unmodified harness and default engine settings.

## Changes

- Closures can capture block and switch constants in a scope entered at
  most once per call. The activation preserves initialization checks and
  rejects writes to constants.
- A derived constructor that only passes its parameters to `super` in order
  can call the live base constructor directly. Both classes must be free
  of instance setup, and the base must be a non-derived class.
- On x64, a property that keeps its slot across different object shapes
  can pass an exact comparison of the live key. Own properties support
  2–24 byte keys. Array prototype checks support 2–8 byte keys.
  Bounds and descriptor checks still apply.
- The x64 JIT can guard an immediate parent binding by the exact child
  scope and both generations. Free calls reserve the undefined receiver
  before the lookup. Assignment transfers an owned value into a mutable
  binding when releasing its old value needs no destructor.
- Four-scope lookups can check a pinned child and every live generation
  in native code. The cache falls back if any generation no longer fits.
- Small numeric functions can return comparison results without setting
  up a JavaScript frame. Guards cover operand types, unordered inputs,
  property descriptors and object layout.
- Direct calls skip probes for unpublished graphs and keep frame pool
  management off the common path. Lexical string accumulators can reuse
  their buffer after checking ownership and revalidating the binding.
- Compiled `for…of` loops over ordinary arrays can keep the index and
  array in two slots. Accessors, holes and early exits materialize the
  iterator with the correct position and captured `next` method.
- The x64 JIT handles numeric `Math.imul` calls directly after checking
  the callee identity. This also benefits the harness checksum. Results
  below include the checksum, as in the upstream benchmark.
- On x64, large compiled scopes defer creating ordinary local functions
  until their first access. Each call has separate binding cells. Generators,
  async functions and conflicting declarations keep eager initialization.
  Collecting garbage leaves unused functions unallocated.
- Cached native calls transfer the receiver to the builtin. Array checks
  borrow ordinary arguments, and string searches can borrow ASCII input
  with primitive search strings and numeric or omitted positions.
- Compiled object declarations evaluate defaults only when the property's
  value is undefined. This lets TypeScript's printer use the JIT and defer
  its unused local functions.

- Compiled functions can destructure object parameters alongside positional
  parameters. Each argument keeps its original position. Defaults that
  might resolve a shadowed name stay on the interpreter path.
- Sibling `for…of` loops can capture constants with the same name.
  Each iteration retains its own binding.
- On x64, synchronous arrows that use no lexical `this`, `arguments`,
  `super` or `new.target` can use the call cache. The cache checks the
  identity of the closure and retains its access to mutable bindings.

## Results

The runner shuffled the engine order across 21 fresh processes per engine
on an AMD Ryzen 7 PRO 8845HS. Times are milliseconds per warm iteration.
The [samples and binary hashes](typescript-transpile-2026-12-19.json)
retain the original microsecond units. The intermediate build includes
all changes except call caching for synchronous arrows. Other processes
were active during the run, including compiler jobs. Compare engines
within this run.

| Engine | Median | 95% interval |
| --- | ---: | ---: |
| Lumen 5d47c849 | 138.47 | 131.11–149.33 |
| Lumen intermediate | 109.62 | 106.32–118.86 |
| Lumen with all changes | 103.16 | 99.30–106.71 |
| Node 24.22.3 | 10.63 | 10.23–11.49 |
| Bun 1.4.4 | 10.82 | 10.30–12.98 |

All checks passed. The median fell 25.5% from the original build.
The intervals for the intermediate and final builds overlap, so the
additional timing change is uncertain.
The final median is 9.7 times Node’s and 9.5 times Bun’s.

In a separate output comparison with Node, 40 transpilation cases matched
on emitted JavaScript, source maps and diagnostic codes and spans. The
inputs included TSX, syntax errors, destructuring, type-only declarations and private
fields, each targeting ES2018 and ES2022.

The harness takes batches of four iterations. Lumen exceeds the 200 ms
timing window in one batch, so each process contributes one warm batch.
The intervals describe variation across processes. Timings from other
machines, including the public dashboard, are not directly comparable.

## Reproduction

Build the original revision and the working tree separately with
`cargo build --release --locked -p lumen-cli`. Set `BEFORE` and `AFTER` to
the absolute paths of the saved binaries. To include the intermediate
build, set `INTERMEDIATE` to the binary built with the unconditional
arrow fallback restored in `Interp::call_jit_fast` and add
`--engine previous="$INTERMEDIATE"` to the runner command. With Node and Bun on PATH, run
the following in a clean checkout of
[js-engine-benchmark](https://github.com/lucid-softworks/js-engine-benchmark/tree/587469b5fbc1462f25b5132f1d59b984f12f303f)
at the linked revision. The runner includes Node automatically.

```sh
npm ci --prefix fixtures/apps --ignore-scripts
cargo build --release --locked
target/release/jsbench run --filter typescript-transpile --samples 21 \
  --engine before="$BEFORE" --engine lumen="$AFTER" --out results/local
```
