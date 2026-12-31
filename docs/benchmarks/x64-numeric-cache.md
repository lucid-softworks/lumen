# Lumen JIT and compile cache measurements

These results compare commit `e32c348a5ab29231667d3236007c218b5c565762`
with the cumulative patch on an AMD Ryzen 9 7950X running x86-64 Linux.
Previous is the prior JIT and cache patch (LUMAST03). Current includes the
scatter, packed maps, conditional sweeps and LUMAST04 changes.
All shells used rustc 1.101.0, Lumen's release profile with fat LTO, the
default engine features and the built-in allocator. The isolated offline
workspace contained the engine and its local differential test driver.
It omitted optional dependencies and unrelated workspace members.
The engine changes use Rust std and system calls. No third-party Rust
crates were linked.

Compared with the previous patch, the standard typed-array script went
from 60 to 19 ms and the 100× run went from 4,921 to 795 ms. Extended
scatter accounted for about 75% of the time saved. The mapped cold write
for 2,000 functions took 8.1% less time. Repeated restores of the same
functions took 4.8% longer. The extended dense-array run took 6.6% longer.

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
* Disk format `LUMAST04` stores the source once, plus scan flags and optional
  portable VM images. These cover synchronous functions with simple
  parameters, up to 64 slots, 64 names and 256 instructions, including
  arithmetic, named fields, indexed and compound writes, scalar literals,
  method and ordinary calls, constructors, short-circuiting and ternaries.
  Calls accept up to 32 arguments. String literals use up to 255 UTF-8 bytes.
  Images contain no machine code or live pointers. Before installation
  the loader checks the parameter names, operand ranges, allowed opcodes,
  stack depth at joins, empty-stack backedges and location records.
  Runtime caches are rebuilt. Unsupported functions and failed image
  verification use the validated AST. File corruption or version mismatch
  can fall back to source parsing. The checksum detects corruption.
  Keep cache directories private and trusted.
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
* The previous changes keep more local values in registers, hoist
  constants, fold integer operations and let dense kernels borrow numeric
  input mirrors. Win64 retains its smaller volatile register set.

## Script timings

Each run uses a fresh process pinned to CPU 4. The three builds rotate
order. A ratio above 1 means the current build was faster. Tables report
medians. The targeted script
timings use the sum of each run's printed milliseconds, excluding startup.
The output values and checksums were compared across builds. The total is
the median of sums, which can differ from a sum of row medians.

| Workload | Original ms | Previous ms | Current ms | vs previous | vs original |
| --- | ---: | ---: | ---: | ---: | ---: |
| numeric-locals | 612 | 107 | 107 | 1.00× | 5.72× |
| motion | 814 | 122 | 121 | 1.01× | 6.73× |
| typed-arrays | 94 | 60 | 19 | 3.16× | 4.95× |
| dense-loops | 18 | 9 | 10 | 0.90× | 1.80× |
| dense-long | 337 | 167 | 178 | 0.94× | 1.89× |
| typed-long | 8305 | 4921 | 795 | 6.19× | 10.45× |

Numeric locals uses 13 runs with 15 warmups and 20 million timed
iterations per case. Motion, typed arrays and dense loops use seven runs.
The extended dense test uses 11 runs of 1,000 repetitions in place of 50.
The extended typed test uses five runs with each step count multiplied
by 100. This reduces the effect of the 1 ms clock resolution.

### Extended typed arrays

| Workload | Original ms | Previous ms | Current ms | vs previous | vs original |
| --- | ---: | ---: | ---: | ---: | ---: |
| Diffusion | 3441 | 40 | 40 | 1.00× | 86.03× |
| Scatter | 3250 | 3257 | 183 | 17.80× | 17.76× |
| Limited | 836 | 838 | 251 | 3.34× | 3.33× |
| Transport | 362 | 363 | 256 | 1.42× | 1.41× |
| Audio | 412 | 409 | 65 | 6.29× | 6.34× |
| Total | 8305 | 4921 | 795 | 6.19× | 10.45× |

### Standard scripts by stage

| Workload | Original ms | Previous ms | Current ms | vs previous | vs original |
| --- | ---: | ---: | ---: | ---: | ---: |
| Oscillator | 230 | 45 | 45 | 1.00× | 5.11× |
| Filter | 168 | 33 | 33 | 1.00× | 5.09× |
| Mix | 199 | 14 | 14 | 1.00× | 14.21× |
| Sum | 15 | 15 | 15 | 1.00× | 1.00× |
| Motion | 234 | 38 | 38 | 1.00× | 6.16× |
| Game | 327 | 48 | 49 | 0.98× | 6.67× |
| Transform | 256 | 35 | 36 | 0.97× | 7.11× |
| Diffusion | 35 | 1 | 1 | 1.00× | 35.00× |
| Scatter | 37 | 37 | 6 | 6.17× | 6.17× |
| Limited | 11 | 11 | 6 | 1.83× | 1.83× |
| Transport | 6 | 6 | 5 | 1.20× | 1.20× |
| Audio | 5 | 5 | 1 | 5.00× | 5.00× |

The largest gain came from preserving the scatter loop's unsigned state in
registers. Diffusion already used the previous vector path. The extended
dense-array test was slower than the previous build, particularly projection
and energy, while retaining a substantial gain over the original.

## Disk cache

Across the 25 benchmark files as stored in this checkout, the previous reader restored
7 of 140 top-level function declarations without building an AST for the body.
The current reader restored 62. On the typed-array script the count rose
from 2 to 12 of 12. These counts give each declaration equal weight.
A separate instrumented test parsed each file, reloaded its entry, compiled
each declaration with an image and checked that its body stayed deferred.

| Operation | Original µs | Previous µs | Current µs | vs previous |
| --- | ---: | ---: | ---: | ---: |
| Mapped, handlers first read | 3139 | 4176 | 4312 | 0.97× |
| Mapped, handlers repeat | 3040 | 1051 | 1049 | 1.00× |
| Mapped, functions cold write | 9966 | 14216 | 13061 | 1.09× |
| Mapped, functions first restore | 10383 | 4373 | 4227 | 1.03× |
| Mapped, functions repeat restore | 6983 | 1891 | 1981 | 0.95× |
| Fallback, handlers first read | 3250 | 2992 | 2990 | 1.00× |
| Fallback, handlers repeat | 3089 | 2882 | 2907 | 0.99× |
| Fallback, functions cold write | 9838 | 14208 | 12788 | 1.11× |
| Fallback, functions first restore | 10011 | 3972 | 3850 | 1.03× |
| Fallback, functions repeat restore | 6933 | 2468 | 2561 | 0.96× |

The handler fixture contains 4,000 declarations and 703,560 source bytes.
Its entry was 2,384,553 bytes originally, 1,696,990 previously and
1,791,880 now. The extra bytes cover the inner predicate images. This test times path
hashing, open, validation and top-level decoding. The second fixture
contains 2,000 functions with loops and field writes, with 169,780 source
bytes. Its entry shrank from 594,097 to 576,314 bytes. The restore test
also constructs every VM chunk, leaving JS execution and teardown outside
the timed region. The cold write includes parsing, lowering and persistence.
Both use optimized Rust tests with seven fresh processes. First reads are
the first access after writing, with warm filesystem caches. Repeat figures
use the median of 31 or 15 reads per process. The fallback runs use tmpfs.

The private clone adds first-read work and the first write pays for
bytecode generation. For single-use files these costs can outweigh reuse.
Keeping the cache opt-in lets the caller choose.

### Standalone .snap files

This test loads a standalone 852,292-byte snapshot with 4,000 declarations.
Each value is the median of seven process medians, with 21 rotating trials
per process. The benchmark excludes function execution.

| Filesystem | Eager read µs | Owned lazy µs | File API µs |
| --- | ---: | ---: | ---: |
| reflink | 4139 | 2026 | 2421 |
| tmpfs | 4115 | 2032 | 2095 |

### End-to-end file runs

Each row gives the median of eleven fresh processes in milliseconds.
The first three timings have caching disabled. Each cold and warm pair
shares a new cache directory. The warm process still builds native code.

| Fixture | Original | Previous | Current | Previous cold | Current cold | Previous warm | Current warm |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Loops, bytecode | 22.24 | 21.93 | 21.54 | 26.24 | 23.30 | 14.18 | 14.09 |
| Loops, jit | 59.42 | 58.39 | 58.04 | 63.32 | 58.08 | 50.32 | 48.35 |
| Calls, bytecode | 16.09 | 15.66 | 15.36 | 18.65 | 17.54 | 13.66 | 10.74 |
| Calls, jit | 34.32 | 33.05 | 33.15 | 36.00 | 34.89 | 30.84 | 27.79 |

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
| dependencies | 4.81 | 4.69 | 4.61 | 1.02× | 1.04× |
| dispatch | 27.66 | 28.01 | 27.45 | 1.02× | 1.01× |
| fields | 18.02 | 17.42 | 17.57 | 0.99× | 1.03× |
| fresh-text | 60.93 | 60.60 | 62.06 | 0.98× | 0.98× |
| graphs | 925.88 | 524.77 | 540.41 | 0.97× | 1.71× |
| indexed | 77.89 | 76.32 | 75.82 | 1.01× | 1.03× |
| indexed-mutation | 105.82 | 105.23 | 104.78 | 1.00× | 1.01× |
| payloads | 168.58 | 168.04 | 173.70 | 0.97× | 0.97× |
| pipelines | 90.62 | 88.36 | 88.86 | 0.99× | 1.02× |
| private-graphs | 43.25 | 42.82 | 43.00 | 1.00× | 1.01× |
| queues | 71.33 | 71.28 | 72.53 | 0.98× | 0.98× |
| recalculation | 8.10 | 6.86 | 6.74 | 1.02× | 1.20× |
| records | 883.29 | 889.88 | 888.18 | 1.00× | 0.99× |
| regexp | 56.22 | 49.33 | 49.94 | 0.99× | 1.13× |
| region | 361.84 | 361.44 | 359.53 | 1.01× | 1.01× |
| simulation | 241.88 | 241.15 | 241.98 | 1.00× | 1.00× |
| stages | 97.31 | 96.70 | 97.49 | 0.99× | 1.00× |
| text-registers | 1971.68 | 1969.02 | 1988.83 | 0.99× | 0.99× |
| trees | 610.88 | 604.18 | 607.25 | 0.99× | 1.01× |
| typed-dispatch | 402.83 | 407.82 | 406.32 | 1.00× | 0.99× |
| typed-streams | 51.06 | 51.75 | 51.41 | 1.01× | 0.99× |

## Verification and reproduction

* The engine suite with the embed feature passed 1,819 tests, with four
  ignored by default. The three cache benchmarks were run separately.
* All 25 shell scripts also produced matching results with the current
  JIT in separate cold and warm cache processes, using the same seeds.
* Clippy passed with warnings denied for the engine library and shell.
* The built-in differential driver agreed on 935 seeds and skipped 65
  under its budget, starting at seed 731. Another 600 generated numeric
  loops agreed across the interpreter, VM and JIT. An additional 320
  generated stencils and record updates agreed with and without file
  caching, including fresh and repeat process loads. Another 340 generated
  scatter, packed-map and call cases matched the interpreter on cold
  JIT runs and warm JIT, VM and interpreter runs.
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
TMPDIR="$PWD/work/tmp" CARGO_PROFILE_TEST_OPT_LEVEL=3 CARGO_PROFILE_TEST_DEBUG=0 \
  cargo test -p lumen --lib compile_cache -- --ignored --nocapture --test-threads=1
```
