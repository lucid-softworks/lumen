# Indexed mutation and PdfJS on Linux x64

## Method

The baseline is 25fdd6ac. Both Lumen binaries use the release profile and
`--features embed,fibers`. The host is a Ryzen 7 PRO 8845HS running Linux.
The other engines are Node v27.0.0-alpha.0.3.0 and Bun 1.5.0-canary.1+ab8007bad.
For Octane 2.0 at 570ad1ccfe86e3eecba0636c8f932ac08edec517, inline the load
statements in run.js, keeping base.js and pdfjs.js for the single-suite run.
For the aggregate, omit only zlib.js and zlib-data.js due to the existing
Lumen failure. Retain the upstream timers, teardown checks and scoring.
The shell shim defines print via console.log and rejects unexpected file reads.
Use top-level scripts in fresh processes with Lumen directly and
`vm.runInThisContext` on Node and Bun.

Measurement batches took an exclusive lock on
`/tmp/lumen-other-25fdd6ac-timing.lock`. Other threads compiled and tested
on the same host. The initial five-round baseline had very wide ranges.
Lumen scored 1,262 (665–1,715), Node 48,214 (11,516–68,371) and Bun
35,840 (18,339–48,358). Compare the four engines within the second batch.
Its orders were base/patch/Node/Bun, Node/Bun/patch/base, Bun/Node/base/patch,
patch/base/Bun/Node and Node/patch/Bun/base.

## Profile and implementation

A baseline Linux perf sample (12K user-cycle samples) attributed 6.0% to
Props::get, 5.9% to integer-to-string formatting, 3.4% to array_length
and 2.5% to array_set. LUMEN_JIT_OPSTAT=2 counted over a million
slow-path indexed reads and writes apiece at one pair of sites.
LUMEN_JIT_CALLSTAT=1 recorded 3.07 million native entries. These diagnostics
cover the process, including setup, and are separate from the scoring runs.

* Numeric element stores to numeric TypedArrays bypass key formatting and
  generic property dispatch. Each operation checks the live view and the
  backing store. Conversion, immutable buffers and BigInt mismatches use
  the ordinary path. Shared memory retains its lock. Reads and writes reuse
  the buffer lookup for bounds checking. Integer encoders wrap large finite
  numbers modulo the element width, including numbers outside the i64 range.
* Array splice still creates the species result and collects removed elements
  in order. Only then can it validate the current length, receiver, prototype
  chain and descriptors. Contiguous plain entries can move to packed storage,
  discarding the old key index and numeric mirror. Shared packed literals
  detach before mutation. A failed guard resumes at the generic shift, with
  no replay of observable effects.
* Single-unit String.fromCharCode calls use the existing code-unit constructor
  and ASCII cache. Multiple arguments still convert left to right and decode
  surrogate pairs together.

## Results

PdfJS scores, higher is better. Each column after the range is one fresh process.

| Engine | Median | Range | 1 | 2 | 3 | 4 | 5 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Lumen baseline | 1,599 | 1,382–1,627 | 1525 | 1627 | 1599 | 1382 | 1625 |
| Lumen patched | 2,909 | 2,716–3,208 | 3208 | 2849 | 2716 | 2932 | 2909 |
| Node | 58,725 | 46,435–69,653 | 69653 | 67567 | 58086 | 58725 | 46435 |
| Bun | 48,358 | 43,978–59,263 | 59263 | 44284 | 48358 | 43978 | 51534 |

The patch improves the median by 81.9%. The faster comparator is still 20.2×
ahead. Reaching it requires about a 95% reduction in time per iteration.
The follow-up 6K-sample profile shows distributed costs. Memory moves
accounted for 6.0%, try_append_element 4.1%, jit_get_elem 3.4% and native
call entry 3.0%. No single one of these accounts for the remaining gap.

Independent checks used `scripts/bench-js-indexed-mutation.js` with the
default seed and 12 iterations, alternating Lumen order between five rounds.
Times are milliseconds per process, including hashing, lower is better.

| Workload | Baseline median (range) | Patch median (range) |
| --- | ---: | ---: |
| Document section expansion | 82 (75–134) | 30 (27–40) |
| Length-prefixed PCM decoding | 164 (154–197) | 123 (110–129) |
| Overlapping buffer edits | 379 (356–408) | 272 (260–287) |

The same script with seeds 17 and 812 and one iteration matched Node
and both Lumen interpreters. For the default seed the three hashes were
137978878, 2088106655 and 2033112425. Separate randomized splice trials
covered sparse and sealed arrays, references shared across inserts, negative
offsets and mixed edits. The JIT, interpreter and Node agreed on three seeds.
The PdfJS interpreter and JIT runs passed the original canvas log length and
hash checks.

The Acorn 8.19.0 workload came from `scripts/bench-js-workloads.mjs` with
Node's bundled path, events and querystring sources. Each sample includes
three parses and serializations of all three files. The first run's medians
were 240 ms baseline, 227 ms patched, 47 ms Node and 41 ms Bun. The
serialized output had length 884832 and hash -780632282 across all engines
and the interpreter. The same driver reported a source scan increase from
70 to 98 ms and a route report increase from 5 to 6 ms.

Five more interleaved processes per Lumen build gave these medians of
the per-process medians. Parsing and serialization took 202 ms (186–216)
on baseline and 234 ms (183–251) on the patch. Scanning took 61 (61–63)
and 65 (62–67) ms respectively. Routes took 5 ms on both. Treat the
parse and scan increases as possible regressions. A separate perf instruction
profile of the complete driver estimated 11.993 billion instructions on
baseline and 11.992 billion on the patch. Both spent about a fifth of
samples in generated code and 6.6–6.7% in direct invocation. These counts
do not explain the elapsed-time difference or rule out a regression.

## Suite checks

Both builds completed the 14-workload Octane subset with the original
latency components. The aggregate moved from 6,865 to 21,106 and the
in-suite PdfJS score from 829 to 3,705. These are single observations at
very different host loads. Every component increased, even unrelated ones.
Do not attribute the aggregate difference to this patch.

The v7 and v10 scripts match the SHA-256 hashes in the repository's
x64-receivers-2026-12-14 report. They were run as fresh classic scripts.

| Suite | Base first | Patch second | Patch first | Base second |
| --- | ---: | ---: | ---: | ---: |
| v7 | 129011 | 133387 | 123149 | 127708 |
| v10 | 105501 | 101876 | 84668 | 83929 |

The direction reversed with order in both suites. v10 RayTraceFrames
fell from 274153 to 238653 in the first pair and from 207576 to 117187
in the second. v10 Splay also trailed in both pairs (147108 vs 130948,
144182 vs 131999). The baseline itself varied markedly between rounds,
including Richards at 161298 and 49176. These checks establish completion,
with possible component regressions unresolved. They are too sparse to
support a suite-wide speed claim.

## Correctness

* `cargo test -j1 -p lumen --lib -- --test-threads=2` passed 930 tests.
  The ignored v8-v7/base.js and richards.js fixtures came from the local
  js-engine-benchmark checkout.
* `cargo test -j1 -p lumen --test indexed_mutation --test jit_numeric_stores --test typedarray_set --test typedarray_constructor_copy --test jit_array_regions`
  passed 35 tests. The new tests use all three tiers with threshold zero.
* Test262 e4a5a93b463b02653ce963c58c9fabbfaec528d3, two workers, covered
  built-ins/Array/prototype/splice, built-ins/TypedArrayConstructors/internals/Set,
  built-ins/TypedArray/out-of-bounds-get-and-set.js, built-ins/String/fromCharCode
  and built-ins/TypedArrayConstructors/ctors/typedarray-arg. Of 170 tests, 166
  passed. The four immutable-buffer cases expecting Reflect.set to return
  false also failed when replayed with their harness on the baseline binary.
