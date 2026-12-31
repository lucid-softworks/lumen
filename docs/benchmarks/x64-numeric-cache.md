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
* The disk writer skips feedback allocation and combines var collection
  with the eligibility check to avoid separate capture and hoisting passes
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

Each run uses a fresh process. The targeted scripts ran on CPU 4 and the
broader sweep on CPU 13. The builds rotate order. A ratio above 1 means
the current build was faster. Tables report medians. The targeted script
timings use the sum of each run's printed milliseconds, excluding startup.
The output values and checksums were compared across builds. The total is
the median of sums, which can differ from a sum of row medians.

| Workload | Original ms | Previous ms | Current ms | vs previous | vs original |
| --- | ---: | ---: | ---: | ---: | ---: |
| numeric-locals | 617 | 110 | 109 | 1.01× | 5.66× |
| motion | 812 | 120 | 120 | 1.00× | 6.77× |
| typed-arrays | 93 | 18 | 18 | 1.00× | 5.17× |
| dense-loops | 16 | 9 | 5 | 1.80× | 3.20× |
| dense-long | 334 | 178 | 82 | 2.17× | 4.07× |
| typed-long | 8317 | 800 | 806 | 0.99× | 10.32× |

Numeric locals uses 13 runs with 15 warmups and 20 million timed
iterations per case. Motion, typed arrays and dense loops use seven runs.
The extended dense test uses 11 runs of 1,000 repetitions in place of 50.
The extended typed test uses five runs with each step count multiplied
by 100. This reduces the effect of the 1 ms clock resolution.

### Extended typed arrays

| Workload | Original ms | Previous ms | Current ms | vs previous | vs original |
| --- | ---: | ---: | ---: | ---: | ---: |
| Diffusion | 3422 | 40 | 40 | 1.00× | 85.55× |
| Scatter | 3233 | 184 | 184 | 1.00× | 17.57× |
| Limited | 841 | 254 | 256 | 0.99× | 3.29× |
| Transport | 362 | 258 | 259 | 1.00× | 1.40× |
| Audio | 414 | 64 | 66 | 0.97× | 6.27× |
| Total | 8317 | 800 | 806 | 0.99× | 10.32× |

### Standard scripts by stage

| Workload | Original ms | Previous ms | Current ms | vs previous | vs original |
| --- | ---: | ---: | ---: | ---: | ---: |
| Oscillator | 231 | 46 | 46 | 1.00× | 5.02× |
| Filter | 170 | 35 | 34 | 1.03× | 5.00× |
| Mix | 202 | 14 | 14 | 1.00× | 14.43× |
| Sum | 15 | 15 | 15 | 1.00× | 1.00× |
| Motion | 231 | 38 | 37 | 1.03× | 6.24× |
| Game | 326 | 48 | 48 | 1.00× | 6.79× |
| Transform | 253 | 35 | 35 | 1.00× | 7.23× |
| Diffusion | 35 | 1 | 1 | 1.00× | 35.00× |
| Scatter | 36 | 6 | 5 | 1.20× | 7.20× |
| Limited | 11 | 5 | 5 | 1.00× | 2.20× |
| Transport | 6 | 5 | 5 | 1.00× | 1.20× |
| Audio | 5 | 1 | 1 | 1.00× | 5.00× |

### Extended dense loops

| Stage | Original ms | Earlier ms | Previous ms | Current ms |
| --- | ---: | ---: | ---: | ---: |
| movingAverage | 48 | 46 | 46 | 46 |
| project | 152 | 69 | 75 | 21 |
| energy | 135 | 51 | 56 | 15 |
| total | 334 | 165 | 178 | 82 |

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

### Cold write of 2,000 functions

Each build received the same CPU set for each row. Values are medians of
seven fresh optimized test processes, in milliseconds. This includes the
initial lookup, parsing, producing and publishing the file, and dropping
the returned statements. The file still contains all 2,000 VM images.
The original stored syntax trees only.

| Filesystem | CPUs | Original | `4ff182c` | `9d8ecdd` | Current | vs original |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Cloning filesystem | 1 | 10.064 | 12.969 | 13.004 | 8.867 | 1.13× |
| Cloning filesystem | 4 | 10.604 | 14.172 | 13.654 | 5.409 | 1.96× |
| tmpfs | 1 | 9.980 | 12.941 | 13.190 | 8.988 | 1.11× |
| tmpfs | 4 | 10.878 | 14.113 | 14.275 | 5.348 | 2.03× |

The writer batches eligible scripts of 96 KiB through 2 MiB that start
with function declarations. On one CPU, small batches recycle memory
for tokens and AST nodes. With more CPUs, up to three scoped workers
can parse and encode independent groups alongside the caller. Workers
return bytes and source offsets. The writer joins them in source order
and reuses its own body boundaries on the cold path. Files read from
disk still go through normal validation.

The split is speculative. Modules, directives, lexical conflicts, escapes,
possible shadowing of `undefined` and unsafe boundaries use the ordinary
whole-script path. A rejected split can cost extra work. Small files and
scripts with other structures may still pay for generating bytecode.

### Restore and write costs

These measurements used one CPU. The cold rows repeat the corresponding
single-CPU measurements above in microseconds.

| Operation | Original µs | Previous µs | Current µs | vs previous |
| --- | ---: | ---: | ---: | ---: |
| Mapped, handlers first read | 3084 | 4160 | 4200 | 0.99× |
| Mapped, handlers repeat | 3007 | 1049 | 1063 | 0.99× |
| Mapped, functions cold write | 10064 | 12969 | 8867 | 1.46× |
| Mapped, functions first restore | 10102 | 4201 | 6077 | 0.69× |
| Mapped, functions repeat restore | 6911 | 2012 | 1635 | 1.23× |
| Fallback, handlers first read | 3180 | 2941 | 2881 | 1.02× |
| Fallback, handlers repeat | 3045 | 2813 | 2852 | 0.99× |
| Fallback, functions cold write | 9980 | 12941 | 8988 | 1.44× |
| Fallback, functions first restore | 10068 | 3875 | 5600 | 0.69× |
| Fallback, functions repeat restore | 7006 | 2588 | 2439 | 1.06× |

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
took 1,891 µs per repeated restore. The previous head took
2,012 µs and the current build took 1,635 µs.

The first restore in the writing process regressed from 3.968 ms on
`9d8ecdd` to 6.077 ms. The median of each run's combined write and first
restore improved from 17.040 ms to 14.973 ms (20.167 ms originally).

To isolate the next launch, a separate run of the same optimized fixture
used a shared temporary directory per build, primed by a separate writer.
Eleven fresh reader processes per build alternated order on CPU 4. Each
timed the same read and 2,000 chunk constructions, starting with a populated
cache and excluding process startup. Fresh reader results were very similar.

| Filesystem | `9d8ecdd` ms | Current ms |
| --- | ---: | ---: |
| Cloning filesystem | 7.199 | 7.158 |
| tmpfs | 6.829 | 6.787 |

The private clone adds first-read work. For single-use files the cost of
creating a cache entry can outweigh reuse.
Keeping the cache opt-in lets the caller choose.

### Standalone .snap files

Loading a standalone 852,292-byte snapshot with 4,000 function declarations.
Each value is the median of seven process medians, with 21 rotating trials
per process. The benchmark excludes function execution.

| Filesystem | Eager read µs | Owned lazy µs | File API µs |
| --- | ---: | ---: | ---: |
| reflink | 4200 | 2030 | 2426 |
| tmpfs | 4207 | 2050 | 2080 |

### End-to-end file runs

Each row gives the median of eleven fresh processes in milliseconds.
The first three timings have caching disabled. Each cold and warm pair
shares a new cache directory. The warm process still builds native code.

| Fixture | Original | Previous | Current | Previous cold | Current cold | Previous warm | Current warm |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Loops, bytecode | 24.31 | 24.17 | 21.87 | 25.48 | 20.67 | 15.17 | 14.70 |
| Loops, jit | 67.71 | 64.35 | 64.11 | 60.55 | 59.25 | 57.98 | 53.91 |
| Calls, bytecode | 17.89 | 15.69 | 16.36 | 18.06 | 13.85 | 11.07 | 11.55 |
| Calls, jit | 33.50 | 31.82 | 31.96 | 33.91 | 30.24 | 27.15 | 27.37 |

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
| dependencies | 4.84 | 4.72 | 4.83 | 0.98× | 1.00× |
| dispatch | 28.02 | 27.58 | 28.02 | 0.98× | 1.00× |
| fields | 17.55 | 17.48 | 17.83 | 0.98× | 0.98× |
| fresh-text | 62.42 | 61.42 | 61.96 | 0.99× | 1.01× |
| graphs | 932.70 | 523.46 | 520.67 | 1.01× | 1.79× |
| indexed | 77.13 | 77.33 | 77.87 | 0.99× | 0.99× |
| indexed-mutation | 107.49 | 106.77 | 105.03 | 1.02× | 1.02× |
| payloads | 171.94 | 176.50 | 176.43 | 1.00× | 0.97× |
| pipelines | 91.41 | 89.90 | 88.61 | 1.01× | 1.03× |
| private-graphs | 43.39 | 43.38 | 43.58 | 1.00× | 1.00× |
| queues | 72.17 | 73.36 | 74.47 | 0.99× | 0.97× |
| recalculation | 7.57 | 6.89 | 6.89 | 1.00× | 1.10× |
| records | 893.53 | 893.00 | 894.93 | 1.00× | 1.00× |
| regexp | 56.59 | 48.87 | 47.21 | 1.04× | 1.20× |
| region | 365.88 | 363.80 | 364.83 | 1.00× | 1.00× |
| simulation | 241.27 | 241.98 | 242.60 | 1.00× | 0.99× |
| stages | 96.08 | 96.54 | 94.78 | 1.02× | 1.01× |
| text-registers | 1984.03 | 2071.27 | 1960.90 | 1.06× | 1.01× |
| trees | 619.30 | 617.70 | 614.90 | 1.00× | 1.01× |
| typed-dispatch | 406.18 | 407.26 | 406.08 | 1.00× | 1.00× |
| typed-streams | 50.36 | 50.54 | 50.37 | 1.00× | 1.00× |

## Verification and reproduction

* The engine suite with the embed feature passed 1,825 tests, with five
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
# On Linux select available CPUs and run once for each CPU set.
for cpus in 4 4-7; do
  TMPDIR="$PWD/work/tmp" CARGO_PROFILE_TEST_OPT_LEVEL=3 CARGO_PROFILE_TEST_DEBUG=0 \
    taskset -c "$cpus" cargo test -p lumen --lib cache_restore_benchmark -- --ignored --nocapture
done
```
