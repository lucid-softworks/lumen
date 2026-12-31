# Lumen JIT and compile cache measurements

These results compare commit `e32c348a5ab29231667d3236007c218b5c565762`
with the cumulative patch on an AMD Ryzen 9 7950X running x86-64 Linux.
Previous is PR head `4ff182c` (LUMAST04). Current includes the dense loop
changes and the LUMAST05 reader. The earlier LUMAST03 development build
is included for the two workloads that regressed in `4ff182c`.
All shells used rustc 1.101.0, Lumen's release profile with fat LTO, the
default engine features and the built-in allocator. The isolated offline
workspace contained the engine and its local differential test driver.
It omitted optional dependencies and unrelated workspace members.
The engine changes use Rust std and system calls. No third-party Rust
crates were linked.

## Using the new paths

The shell's cache is opt-in. Choose a private directory on a filesystem that
supports file cloning, then run the same file twice. Cache entries include
the full source text.

```sh
lumen --compile-cache=./cache --tier=jit program.js
lumen --compile-cache=./cache --tier=jit program.js
```

Embedders can call `Engine::enable_compile_cache` before file or module loads.
REPL input and `Engine::eval` stay transient. For a regular binary file
produced by `compile_snapshot`, use `Engine::eval_snapshot_file(path, strict)`.
The existing byte-slice and embedded snapshot APIs remain available.

* On 64-bit Linux x86-64 and AArch64, the file loader clones the extents of
  a regular file into an unnamed inode, maps it read-only and closes the
  descriptors. This protects live code from writes or truncation of the
  original file. Unsupported filesystems and platforms use a checked owned
  buffer. The file paths have a 64 MiB limit. Static embedded snapshots
  already borrow their bytes.
* The encoded payload and standalone snapshot source ranges have no
  whole-file heap copy on the mapped path. Validation still reads the
  payload. Top-level statements, diagnostics, runtime bytecode and any
  requested function trees can allocate. Mapping does not guarantee cold
  pages stay out of RAM.
* The cache retains at most one extra mapping per engine, capped at 4 MiB
  and 65,536 directory slots. Reuse checks file identity, timestamps,
  permissions, header and the full source. Validated body offsets stay with
  the immutable mapping. Eviction or engine teardown releases that lease.
  A live source view or deferred body can still own the mapping.
* Disk format `LUMAST05` stores the source once, plus scan flags and optional
  portable VM images. These cover synchronous functions with simple
  parameters, up to 64 slots, 64 names and 256 instructions, including
  arithmetic, named fields, indexed and compound writes, scalar literals,
  method and ordinary calls, constructors, short-circuiting and ternaries.
  The reader also supports array, object and RegExp literals, name,
  property and element updates, `instanceof`, `in` and exponentiation.
  Calls accept up to 32 arguments. String literals use up to 255 UTF-8 bytes.
  Images contain no machine code or live pointers. Before installation
  the loader checks the signature, operand ranges, allowed opcodes,
  stack depth at joins, empty-stack backedges and location records.
  Runtime caches are rebuilt. Unsupported functions and failed image
  verification use the validated AST. File corruption or version mismatch
  can fall back to source parsing. The checksum detects corruption.
  Keep cache directories private and trusted.
* Up to 4,096 verified instruction ranges per immutable Linux mapping
  can reuse stack and branch proofs and the feedback allocation size.
  Each load still checks arguments, operands, bounds and locations and
  creates fresh mutable state. Replaced files get new proofs. The owned
  fallback verifies every image from scratch. Linux file opening uses
  architecture-specific flags on arm64 and x86-64.
* Dense arrays grown from empty literals can reuse a numeric snapshot
  when their indexed properties pass the full mirror checks. This can
  retain an extra eight bytes per element. Large matrices use a lookup
  table for row aliases. Writable outputs stay private until commit.
  On x86-64 System V, guarded unit-stride dot products use SSE2 pairs
  and a scalar tail. Each product is added in source order.
* The disk writer skips feedback allocation and avoids capture analysis
  for simple scopes without nested functions or activation use. It retains
  a compact image for an eager loop until first compilation or body mutation.
  A never-called loop can retain the image for the lifetime of the function.
* The x86-64 System V backend lowers bounded unsigned recurrences with
  indirect stores. It checks every view and proves the scaled keys fit
  before the first optimized write. Word and byte stores stay in order
  even when they target the same ArrayBuffer. Integer maps use SSE2 lanes
  with scalar tails. Partial overlaps take the sequential path.
* Post-tested sweeps keep local values in registers. Disjoint Float64
  sweeps can process two elements per iteration. Guarded helper calls
  preserve call accounting and poll boundaries. Integer clamps can use
  SSE4.1 on supporting CPUs. Unsupported shapes use existing paths.
* On x86-64 System V, SSA value numbering and last-use allocation cover
  multiple outputs. Float64 loops guard the bounds of all neighbour reads,
  hoist literals and issue two-lane SSE2 operations for disjoint ranges.
  Overlapping views preserve sequential semantics. A scalar tail handles odd
  lengths. Guard failure returns to the ordinary templates. Interrupted
  loops write back their induction variable before the normal poll.
* Record updates can share shape checks, reuse reads, forward writes and
  commit several fields after all guards succeed. Ambiguous aliases, changed
  descriptors, getters and unsafe packed values take the ordinary path.
  Nested loops in medium-sized x64 chunks enter native code synchronously
  so a one-shot invocation can benefit from compilation.
* The x64 paths keep more local values in registers, hoist
  constants, fold integer operations and let dense kernels borrow numeric
  input mirrors. Win64 retains its smaller volatile register set.

## Script timings

Each run uses a fresh process pinned to CPU 4. The builds rotate
order. A ratio above 1 means the current build was faster. Tables report medians. The targeted script
timings use the sum of each run's printed milliseconds, excluding startup.
The output values and checksums were compared across builds. The total is
the median of sums, which can differ from a sum of row medians.

| Workload | Original ms | Previous ms | Current ms | vs previous | vs original |
| --- | ---: | ---: | ---: | ---: | ---: |
| numeric-locals | 617 | 109 | 109 | 1.00× | 5.66× |
| motion | 810 | 120 | 120 | 1.00× | 6.75× |
| typed-arrays | 92 | 18 | 18 | 1.00× | 5.11× |
| dense-loops | 16 | 9 | 4 | 2.25× | 4.00× |
| dense-long | 331 | 184 | 85 | 2.16× | 3.89× |
| typed-long | 8604 | 830 | 822 | 1.01× | 10.47× |

Numeric locals uses 13 runs with 15 warmups and 20 million timed
iterations per case. Motion, typed arrays and dense loops use seven runs.
The extended dense test uses 11 runs of 1,000 repetitions in place of 50.
The extended typed test uses five runs with each step count multiplied
by 100. This reduces the effect of the 1 ms clock resolution.

### Extended typed arrays

| Workload | Original ms | Previous ms | Current ms | vs previous | vs original |
| --- | ---: | ---: | ---: | ---: | ---: |
| Diffusion | 3531 | 41 | 41 | 1.00× | 86.12× |
| Scatter | 3410 | 187 | 187 | 1.00× | 18.24× |
| Limited | 872 | 266 | 259 | 1.03× | 3.37× |
| Transport | 373 | 262 | 265 | 0.99× | 1.41× |
| Audio | 415 | 67 | 68 | 0.99× | 6.10× |
| Total | 8604 | 830 | 822 | 1.01× | 10.47× |

### Standard scripts by stage

| Workload | Original ms | Previous ms | Current ms | vs previous | vs original |
| --- | ---: | ---: | ---: | ---: | ---: |
| Oscillator | 230 | 46 | 45 | 1.02× | 5.11× |
| Filter | 171 | 34 | 34 | 1.00× | 5.03× |
| Mix | 202 | 14 | 14 | 1.00× | 14.43× |
| Sum | 15 | 15 | 15 | 1.00× | 1.00× |
| Motion | 230 | 37 | 37 | 1.00× | 6.22× |
| Game | 325 | 48 | 48 | 1.00× | 6.77× |
| Transform | 254 | 35 | 35 | 1.00× | 7.26× |
| Diffusion | 35 | 1 | 1 | 1.00× | 35.00× |
| Scatter | 36 | 6 | 6 | 1.00× | 6.00× |
| Limited | 11 | 5 | 5 | 1.00× | 2.20× |
| Transport | 6 | 5 | 5 | 1.00× | 1.20× |
| Audio | 5 | 1 | 1 | 1.00× | 5.00× |

### Extended dense loops

| Stage | Original ms | Earlier ms | Previous ms | Current ms |
| --- | ---: | ---: | ---: | ---: |
| movingAverage | 49 | 48 | 48 | 47 |
| project | 150 | 70 | 77 | 22 |
| energy | 131 | 53 | 58 | 16 |
| total | 331 | 173 | 184 | 85 |

The longer run separates the projection and energy improvements from
millisecond timer rounding. Moving average changed little.

## Disk cache

### Function coverage

The `cache_verified_coverage` test found 140 top-level declarations in the
25 unmodified scripts. The previous build restored 62 directly. The current
build restored 91 (65%), including all 12 typed-array and all five RegExp
functions. The other 49 compiled from cached syntax trees.

All 140 matched the instruction sequence and local slot names produced by
an independent parse and compile. This held on both the first and repeated
read on each filesystem. Each declaration counts once regardless of call
frequency. The separate end-to-end runs compared script outputs across
builds and with cold and warm caches.

<details>
<summary>All declarations by script and compilation path</summary>

| Script | Verified image | Compiled from cached tree |
| --- | --- | --- |
| dense-loops | `movingAverage`, `project`, `energy` | `runDenseLoops` |
| dependencies | `workbook`, `timetable`, `queue`, `check` | `Units`, `Retail`, `Wholesale`, `Stop`, `Route`, `Express`, `Job`, `Upload`, `Index` |
| fields | `gravity`, `warp`, `normals`, `distances`, `next`, `dump`, `measure` | `Sample`, `Gravity`, `Lens`, `Surface` |
| fresh-text | `totals`, `identifiers`, `sitemap` | — |
| graphs | `revision`, `edit`, `measure` | `layout` |
| indexed | `noise`, `sharpen`, `relax`, `gate`, `run`, `checksum` | — |
| numeric-locals | `oscillator`, `filter`, `mix`, `sum`, `measure` | — |
| pipelines | `randomByte`, `measure` | `Pixels`, `Packet`, `Filter`, `boundaries` |
| private-graphs | `visit`, `hashUnit`, `indexText`, `measureGraph` | `ledger`, `routing`, `cache` |
| queues | `appendSamples`, `telemetry`, `schedule`, `measure` | `Workers` |
| recalculation | `invoice`, `reconcile`, `schedule`, `check`, `differential` | `Cell`, `Batch`, `Line`, `Credit`, `Debit`, `Stage` |
| records | `records`, `edits`, `hash`, `measure` | `Entry`, `Row`, `Stats`, `aggregate`, `Particle`, `particles` |
| regexp | `totals`, `identifiers`, `sitemap`, `measure`, `runStream` | — |
| region | `configure`, `parse`, `evaluate`, `parseBatch`, `split`, `transform`, `extent`, `reconcile`, `measure` | `Pair`, `expressions`, `rebase`, `ledger` |
| stages | — | `Raster`, `Archive`, `Matrix`, `exercise`, `shiftChecks` |
| text-registers | `counters`, `references`, `redact`, `next`, `measure`, `digest` | — |
| trees | `blank`, `populated`, `pane`, `inspectPane`, `inspectAll`, `measure` | `edit` |
| typed-arrays | `diffusion`, `scatter`, `checksum`, `compress`, `measure`, `magnitude`, `sweep`, `limitedDiffusion`, `transportStep`, `transport`, `encodeSamples`, `audioFrames` | — |
| typed-dispatch | `binary`, `vm`, `stream` | `dispatch` |
| typed-streams | — | `stereo`, `telemetry`, `counters` |

</details>

### Restore and write costs

| Operation | Original µs | Previous µs | Current µs | vs previous |
| --- | ---: | ---: | ---: | ---: |
| Mapped, handlers first read | 3047 | 4239 | 4373 | 0.97× |
| Mapped, handlers repeat | 2996 | 1047 | 1054 | 0.99× |
| Mapped, functions cold write | 9756 | 12824 | 13144 | 0.98× |
| Mapped, functions first restore | 10183 | 4230 | 3859 | 1.10× |
| Mapped, functions repeat restore | 6930 | 2003 | 1631 | 1.23× |
| Fallback, handlers first read | 3239 | 2913 | 2953 | 0.99× |
| Fallback, handlers repeat | 3047 | 2849 | 2864 | 0.99× |
| Fallback, functions cold write | 10007 | 12979 | 13271 | 0.98× |
| Fallback, functions first restore | 10164 | 3793 | 3444 | 1.10× |
| Fallback, functions repeat restore | 6901 | 2572 | 2444 | 1.05× |

The handler fixture contains 4,000 declarations and 703,560 source bytes.
Its entry was 2,384,553 bytes originally, 1,791,880 for both the
previous and current builds. This test times path
hashing, open, validation and top-level decoding. The second fixture
contains 2,000 functions with loops and field writes, with 169,780 source
bytes. Its entry shrank from 594,097 to 576,314 bytes. The restore test
also constructs every VM chunk, leaving JS execution and teardown outside
the timed region. The cold write includes parsing, lowering and persistence.
Both use optimized Rust tests with seven fresh processes. First reads are
the first access after writing, with warm filesystem caches. Repeat figures
use the median of 31 or 15 reads per process. The fallback runs use tmpfs.

For the 2,000-function mapped fixture, the earlier development build
took 1,884 µs per repeated restore. The previous head took
2,003 µs and the current build took 1,631 µs.

The private clone adds first-read work and the first write pays for
bytecode generation. For single-use files these costs can outweigh reuse.
Keeping the cache opt-in lets the caller choose.

### Standalone .snap files

Loading a standalone 852,292-byte snapshot with 4,000 function declarations.
Each value is the median of seven process medians, with 21 rotating trials
per process. The benchmark excludes function execution.

| Filesystem | Eager read µs | Owned lazy µs | File API µs |
| --- | ---: | ---: | ---: |
| reflink | 4131 | 2027 | 2381 |
| tmpfs | 4145 | 2042 | 2059 |

### End-to-end file runs

Each row gives the median of eleven fresh processes in milliseconds.
The first three timings have caching disabled. Each cold and warm pair
shares a new cache directory. The warm process still builds native code.

| Fixture | Original | Previous | Current | Previous cold | Current cold | Previous warm | Current warm |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Loops, bytecode | 21.84 | 21.18 | 21.29 | 22.74 | 22.24 | 13.41 | 13.23 |
| Loops, jit | 59.25 | 57.30 | 57.69 | 57.83 | 56.64 | 49.52 | 48.38 |
| Calls, bytecode | 14.80 | 14.28 | 14.14 | 16.52 | 16.29 | 9.47 | 9.56 |
| Calls, jit | 32.20 | 31.29 | 31.71 | 33.44 | 33.83 | 26.21 | 26.53 |

Loops declares the 2,000 functions from the restore fixture and calls
each once with a three-element Float64Array and shared record. The checksum
was 2,027,001. Calls declares 1,000 functions using Uint32Array construction,
Math.abs, an indexed compound assignment and a ternary. Each function
runs once with tier threshold zero. The checksum was 15,000.

## Broader shell sweep

Each entry is the median wall time in milliseconds for five fresh processes,
including shell startup and output. These numbers include setup time and
can move by a few percent between runs. This covers the other 21
`scripts/bench-js-*.js` scripts. Stages uses seed 771 and 20,000 rounds.
Private graphs uses graphSeed 771 to replace its time-based seed. Optional
third-party library cases were omitted.

| Workload | Original ms | Previous ms | Current ms | vs previous | vs original |
| --- | ---: | ---: | ---: | ---: | ---: |
| dependencies | 10.58 | 9.62 | 8.91 | 1.08× | 1.19× |
| dispatch | 31.07 | 30.21 | 30.11 | 1.00× | 1.03× |
| fields | 20.91 | 22.76 | 19.98 | 1.14× | 1.05× |
| fresh-text | 73.62 | 76.46 | 69.17 | 1.11× | 1.06× |
| graphs | 1001.22 | 568.60 | 578.58 | 0.98× | 1.73× |
| indexed | 77.62 | 75.94 | 75.92 | 1.00× | 1.02× |
| indexed-mutation | 106.44 | 105.09 | 105.36 | 1.00× | 1.01× |
| payloads | 171.76 | 176.29 | 173.62 | 1.02× | 0.99× |
| pipelines | 90.80 | 88.86 | 89.00 | 1.00× | 1.02× |
| private-graphs | 43.13 | 43.16 | 43.13 | 1.00× | 1.00× |
| queues | 71.20 | 72.15 | 71.21 | 1.01× | 1.00× |
| recalculation | 7.67 | 6.45 | 6.47 | 1.00× | 1.19× |
| records | 904.18 | 905.95 | 892.59 | 1.01× | 1.01× |
| regexp | 56.09 | 49.95 | 49.01 | 1.02× | 1.14× |
| region | 369.35 | 363.65 | 363.86 | 1.00× | 1.02× |
| simulation | 243.27 | 240.94 | 245.17 | 0.98× | 0.99× |
| stages | 98.07 | 97.21 | 96.94 | 1.00× | 1.01× |
| text-registers | 2008.75 | 2001.55 | 1938.89 | 1.03× | 1.04× |
| trees | 639.36 | 618.51 | 620.39 | 1.00× | 1.03× |
| typed-dispatch | 422.27 | 412.94 | 415.31 | 0.99× | 1.02× |
| typed-streams | 52.06 | 51.35 | 52.15 | 0.98× | 1.00× |

## Verification and reproduction

* The engine suite with the embed feature passed 1,822 tests, with five
  ignored by default. The three cache benchmarks and coverage check were run separately.
* Clippy passed with warnings denied for the engine library and shell.
* The built-in differential driver agreed on 935 seeds and skipped 65
  under its budget, starting at seed 731. Another 600 generated numeric
  loops agreed across the interpreter, VM and JIT. An additional 320
  generated stencils and record updates agreed with and without file
  caching, including fresh and repeat process loads. Another 340 generated
  scatter, packed-map and call cases agreed across all three tiers on
  cold and warm paths.
* Mapped-cache tests required the mapped variant on the workspace filesystem.
  They exercised in-place truncation, deferred source views, invalid VM
  instructions with a valid outer checksum and file location rebinding.
  The portable read path was exercised on tmpfs.
* The Linux x86-64 results do not verify other architectures, the entire
  Cargo workspace, full test262 conformance or performance against Ekojit.

```sh
cargo build --release -p lumen --bin lumen
target/release/lumen --tier=jit scripts/bench-js-motion.js
target/release/lumen --tier=jit scripts/bench-js-typed-arrays.js
target/release/lumen --tier=jit scripts/bench-js-numeric-locals.js
target/release/lumen --tier=jit scripts/bench-js-dense-loops.js
sed -E '/^measure\(/s/([0-9]+)\);$/\100);/' scripts/bench-js-typed-arrays.js > typed-long.js
target/release/lumen --tier=jit typed-long.js
sed 's/, out, 50);/, out, 1000);/' scripts/bench-js-dense-loops.js > dense-long.js
target/release/lumen --tier=jit dense-long.js
cargo test -p lumen --features embed --lib --tests
cargo run -p lumen-difftest -- --count 1000 --seed 731
mkdir -p work/tmp
TMPDIR="$PWD/work/tmp" LUMEN_REQUIRE_MMAP=1 cargo test -p lumen --lib compile_cache
TMPDIR="$PWD/work/tmp" LUMEN_REQUIRE_MMAP=1 cargo test -p lumen --lib cache_verified_coverage -- --ignored --nocapture
TMPDIR=/tmp cargo test -p lumen --lib cache_verified_coverage -- --ignored --nocapture
TMPDIR="$PWD/work/tmp" CARGO_PROFILE_TEST_OPT_LEVEL=3 CARGO_PROFILE_TEST_DEBUG=0 \
  cargo test -p lumen --lib compile_cache -- --ignored --nocapture --test-threads=1
```
