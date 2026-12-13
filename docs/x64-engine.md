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
- A route batch runs 100 passes over 257 synthetic request-log lines. It splits
  mixed line endings, extracts methods, paths and status codes, then replaces
  numeric path segments with `/:id`. The report excludes malformed lines and
  query strings. Paths include non-ASCII characters and surrogate pairs.
  The driver builds the input once outside the timer. Historical results above
  predate this workload.

Use the search and route timings alongside the pinned RegExp score. The pinned
workload discards its return values, while the application workloads use the
captures and strings they produce. Keep the scores separate because they
measure different work.

The driver compares every timed result with the warmup output. It checks
lengths and hashes against a Node reference outside the timed region.
Each engine runs twice in reverse order with three timed batches per process.
These tests exercise parsing, allocation, serialization and capture handling.
They do not cover module loading, I/O or end-to-end application startup.

## Graph workloads

Run `scripts/bench-js-graphs.js` directly in each shell. The script reports
elapsed milliseconds and checksums for three synthetic workloads. Layout
updates velocities and coordinates across a spring graph with pinned nodes,
then hashes every final position rounded to a thousandth. The history runs
build 192 linked task lists of 4,096 nodes each. One retains two revisions
and the other retains 56. Both verify the surviving links and sum task and
group IDs. These results are separate from the eight-workload score.

```sh
node scripts/bench-js-graphs.js
bun scripts/bench-js-graphs.js
target/release/lumen scripts/bench-js-graphs.js
```

## Tree workloads

Splay updates a search tree and checks its sorted keys after timing. It
allocates a payload for each insertion but never inspects the payload.
Keep the upstream workload and its score unchanged for comparisons.

On Linux x86-64, a hot loop can update a private graph across calls.
The owner can be a method receiver, an argument or a global object.
The JIT counts references within the graph before importing it. A queue
can have a head and a tail pointing to the same node, doubly linked
nodes, cycles, links back to the queue, and counters on the queue itself.
An outside reference to an imported node prevents the optimization.

Each call runs on a working copy. Large graphs swap buffers at commit.
Failed guards leave the previous graph and captured binding intact.
Ordinary access materializes all reachable records together, preserving
identity across fields and property insertion order. This moves some
allocation work into teardown for Splay. The same compiled loop stops
importing after the graph has been exposed to ordinary code.

The fast path specializes to one owner identity, one node prototype
and up to eight distinct data field names. It supports ordinary record
literals, integer arithmetic and a subset of exact binary fractions.
Accessors, proxies, unsupported calls and other value types can force
ordinary execution. Loops that pass objects to callbacks on every
iteration are unlikely to benefit.

Run `bash scripts/run-v8bench.sh splay` for the standalone score. Set
`LUMEN_JIT_NO_GRAPH=1` to compare with graph compilation disabled. Use
`node scripts/bench-js-engine.mjs target/release/lumen` to measure Splay
as part of the pinned suite.

### Queue workloads

Use these separate checks to measure application code. Times are in
milliseconds. The telemetry case tracks a rolling sum over the last
256 samples. The worker case rotates around a ring with a changing
budget. Both check the final records and a checksum against Node.

```sh
node scripts/bench-js-queues.js
target/release/lumen scripts/bench-js-queues.js
node scripts/bench-js-yallist.mjs node target/release/lumen
```

The last command reads the installed CommonJS source of Yallist 5 from
npm. Set `YALLIST_FILE` to the path of its CommonJS entry point if npm
does not bundle it. The driver rotates jobs through the library's
`pushNode` and `removeNode` methods and checks order, owner references,
back links, length and accumulated work. All three workloads include
final inspection in the timer. Run each shell separately on the same
machine and repeat the comparison to account for host load.

On a shared Ryzen 7 PRO 8845HS host, the following release timings
compare the initial single-root implementation with the generalized
one. Each cell is the median of three runs on CPU 4. The library test
used Yallist 5.0.0 from npm with Node 24.22.3. These measurements cover
queue operations in isolation.

| Workload | Single root (ms) | Generalized (ms) |
| --- | ---: | ---: |
| Rolling telemetry | 330 | 62 |
| Worker dispatch | 94 | 22 |
| Yallist job rotation | 173 | 29 |

### Split-pane layouts

Run `scripts/bench-js-trees.js` separately to measure the cost of reading
and editing the allocated data. This synthetic workload builds split-pane
layouts and keeps the latest 64 revisions. Blank layouts start with equal
panes. Populated layouts assign a distinct ID to each pane. Each edit moves
a cursor and checks that a sibling's cursor stayed independent. The export
cases also read every pane after every edit. All cases traverse every
retained revision and check the result against a Node reference.

```sh
node scripts/bench-js-trees.js
target/release/lumen scripts/bench-js-trees.js
```

Each line reports the case, elapsed milliseconds for 20,000 revisions and
the checksum. Compare times for the same case across builds. These timings
exclude warmup and include the final traversal. They do not measure UI
rendering or disk I/O.

The [December 13 runs](benchmarks/x64-trees-2026-12-13.json) compare
`302c6a66` with the updated x86-64 shell on a shared host. The median of
five runs per shell fell from 190 to 50 ms for blank edits, 268 to 243 ms
for blank exports, 185 to 157 ms for populated edits and 269 to 260 ms for
populated exports. The last difference is small relative to run variability.

For pure recursive functions with repeated arguments, the JIT can reuse
a construction plan and allocate children when accessed. Each child has
its own identity. Calls with different argument expressions can skip the
probe. The engine also samples how many records are read and returns to
ordinary construction for workloads that traverse most of the tree.
The timing includes these decisions and any fallback work.

## Follow-up to #62

The [follow-up measurements](benchmarks/x64-followup-2026-12-12.json)
compare the merged tree at `51994e76` with `5887bec1` on the same host.
Save the merged shell as `target/merged` and rebuild the follow-up release.
Run each command separately. Repeat the graph loop three times.

```sh
node scripts/bench-js-engine.mjs target/merged target/release/lumen target/release/lumen target/merged node bun
node scripts/bench-js-workloads.mjs target/merged target/release/lumen node bun bun node target/release/lumen target/merged
for engine in node bun target/merged target/release/lumen target/release/lumen target/merged bun node
do
  "$engine" scripts/bench-js-graphs.js
done
```

The suite scores moved from 5,278 and 5,177 to 5,341 and 5,310. Node scored
61,702 and Bun scored 66,224. Two runs per Lumen build give limited evidence
for a small overall change. The clearest gains were in the source scan that
uses capture names and offsets, and the spring layout. The long-history
median rose slightly and the timing ranges overlapped.

| Median milliseconds over six samples | Merged #62 | Follow-up | Node | Bun |
| --- | ---: | ---: | ---: | ---: |
| Parse and serialize | 378 | 356 | 23 | 20.5 |
| Source scan with captures | 1,310 | 88 | 16.5 | 14.5 |
| Layout | 172.5 | 117.5 | 9.5 | 7 |
| Two revisions retained | 300.5 | 286 | 16.5 | 11 |
| 56 revisions retained | 392 | 397.5 | 45.5 | 15.5 |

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
  Small arithmetic functions can borrow numeric fields from object arguments
  when each argument has another owner. Aliases, getters and proxies use
  ordinary calls. Numeric `+=` uses the saved left operand and rechecks
  whether the field is writable after evaluating the right operand.
- **Strings.** Direct byte loads for `charCodeAt` and `codePointAt` require
  the original builtin, an ASCII receiver and an in-bounds numeric index.
  The full implementation handles Unicode, coercions and missing indices.
- **Collection.** The sweep checks for a GC pin before probing the tables
  for maps, typed arrays and other pinned objects. The heap snapshot keeps
  the object alive until its metadata has been removed.
- **Literal construction.** Small primitive arrays share a buffer until
  mutation. Each array has its own identity, length and named properties.
- **RegExp.** A non-global replacement must still coerce `lastIndex`, even
  when the match starts at zero. A customized value takes the full builtin
  path. The split fast path checks the realm's actual species getter. Search
  can rule out positions by looking past zero-width assertions to the first
  required character. The matcher still checks assertions and computes
  captures at each candidate. Lazy single-atom repeats start at their minimum
  and consume more input only when the continuation fails.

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
