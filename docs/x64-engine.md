# x86-64 engine performance

## Reproducing the comparison

Build the release shell at baseline commit `b15c24e9` and save that executable as
`target/base`. Then build the updated tree. Run the commands separately on an idle
machine to avoid competition between the two measurements.

```sh
cargo build --release -p lumen --bin lumen
node scripts/bench-js-workloads.mjs target/base target/release/lumen node bun bun node target/release/lumen target/base
node scripts/bench-js-engine.mjs target/release/lumen node bun target/base target/release/lumen
```

The [raw results](benchmarks/x64-engine-2026-12-12.json) include the pinned
revision, host, engine versions, application timings, eight workload scores
and six groups of focused timings. The suite reports higher scores for faster
execution. The other measurements report elapsed time.

## Application workloads

The application driver takes Acorn and the sources of `path`, `events` and
`querystring` from the Node process that launches the comparison. It requires
a Node build exposing these bundled sources through `process.binding("natives")`.
Use the same Node installation for both sides of a comparison.

- A parsing batch runs three passes over the sources. Each pass serializes the
  complete syntax trees to JSON.
- A search batch runs 1,000 passes over the same files. Each search collects
  function names and source positions from regular expression matches.
  This is a text search and may include examples in comments.

The driver compares every timed result with the warmup output. It checks
lengths and hashes against a Node reference outside the timed region.
Each engine runs twice in reverse order with three timed batches per process.
These tests exercise parsing, allocation, serialization and capture handling.
They do not cover module loading, I/O or end-to-end application startup.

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
  mutation. Each array has its own identity, length and named properties.
- **RegExp.** A non-global replacement must still coerce `lastIndex`, even
  when the match starts at zero. A customized value takes the full builtin
  path. The split fast path checks the realm's actual species getter.

Run `cargo test -p lumen` for the engine tests. The regression cases compare
the interpreter and JIT across mutation, aliases, exceptions, numeric edge
cases and changes to previously stable bindings.

## Optimizations removed during validation

The RegExp workload discards return values. Earlier code could skip searches
across adjacent loops and repeated calls if the observable state was stable.
To test how far that gain transferred, we ran the isolated RegExp workload
with the same timer and scoring formula under three conditions. Each cell
below is one diagnostic run. Only the unchanged eight-workload suite above
counts toward the engine score.

| Isolated RegExp case | Original shell | With loop shortcut | Revised shell |
| --- | ---: | ---: | ---: |
| Unchanged | 3,755 | 1,468,052 | 3,859 |
| Loop bounds passed through an identity function | 3,709 | 3,493 | 3,833 |
| Read the result of every call | 298 | 288 | 300 |

The results-used case adds zero for a null result and one plus the result
length otherwise, resetting the sum at the start of each run. All three
shells, Node and Bun produced 7,232,305. The large gain depended on the
exact loop structure and discarded results. The revised engine removes the
new loop folding and retains the baseline's handling of individual calls.

The revision also removes speculative recursive literal construction. It
helped repeated identical subtrees in Splay, but a separate layout test
that generated distinct children and visited every leaf took about four
times as long. That test returned to baseline timing after removal.
