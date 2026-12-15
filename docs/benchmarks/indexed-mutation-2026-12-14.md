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

## Follow-up on December 15

The earlier tables describe the first implementation at 9069078e. The
follow-up keeps the same upstream inputs and adds the following changes.

* x64 element accesses check two recent integer TypedArray views. Both
  entries belong to the current interpreter. They admit only writable
  non-shared 8-, 16- and 32-bit integer views. Clamped-byte stores use
  SSE4.1 round-to-nearest-even when available and otherwise fall back.
  The generated code checks receiver identity, exact index and current
  bounds before loading or storing. A mutable borrow, replacement or
  removal of a backing vector invalidates its entries. GC and movement of
  constructor slots clear both entries. The original RHS remains the
  assignment result, including for fractional and wrapped stores.
* Counted affine loops can validate all Uint8Array streams at entry.
  Address checks use live offsets and lengths. Overlapping reads and
  writes execute in their original order. Mixed layouts, concurrent
  memory, invalid views and immutable destinations use ordinary execution.
* The string call stubs cover Latin-1 code units. Each interpreter owns
  its single-unit strings and pins both the source and decoded data of
  its latest long UTF-16 entry. The callee identity, operand ownership,
  depth limit and GC tick are checked before committing. String additions
  into the same local release a duplicate owner only when concatenation
  cannot throw. Saved aliases still force a copy. A non-ASCII slice can
  reuse the units already obtained for its bounds.
* The equality stub compares short strings after checking their lengths
  and owners. A primitive typeof comparison can consume the produced
  value directly. Objects that might have HTMLDDA behavior fall back.
* Immutable TypedArray [[Set]] now rejects canonical numeric keys before
  coercing the value, including for a foreign receiver and out-of-range
  indices. Reflect.set returns false and strict assignment throws.

The 9069078e release had 1,522,150 native fromCharCode entries and
1,206,819 charCodeAt entries in a diagnostic PdfJS process. A separate
parse-only diagnostic ran Acorn's parse and serialization ten times
without the scan, route and hash loops. The baseline, initial change and
an intermediate build with the string stubs retired approximately
6.507, 6.510 and 6.509 billion user instructions. The largest named
function in each sample was the direct JS call bridge at 10–11%.
This diagnostic isolates work counts and does not contribute a score.

The bfb6c4b2 profile recorded 368,021 native entries, including 13,006
fromCharCode and 11,097 charCodeAt entries. In a separate instructions
sample the largest named costs were memory moves (4.09%), string addition
(3.78%), indexed reads (3.11%), string growth (2.75%) and direct method
invocation (2.53%). Counts cover setup and the measured workload. Upstream
Octane changes its iteration count with throughput, so total instructions
per process cannot serve as a speedup measurement.

### Follow-up checks

* All 931 library and 42 focused integration tests passed. In particular,
  the byte-loop test observes entry for 64 trips and zero trips after the
  backing store shrinks. Scalar tests warm the same call sites with signed,
  unsigned, floating-point and clamped views. Other tests cover saved
  prefixes, replacement methods, surrogate boundaries and throwing coercions.
* The expanded 420-case Test262 selection passed. It added charAt,
  charCodeAt, codePointAt, slice, typeof, loose and strict equality and
  addition to the earlier 170 cases. A second 180-case run with
  `LUMEN_TIER=jit LUMEN_TIER_THRESHOLD=0` passed integer-index Get and Set
  and ArrayBuffer resize, transfer, transferToFixedLength, transferToImmutable,
  immutable and detached. The two selections overlap in Set.
* JIT, interpreter and Node produced matching Acorn output lengths and
  hashes, document, PCM and buffer hashes for seeds 17 and 812, and
  adversarial splice and large integer conversion results. A separate
  differential check varied eight numeric view types, aliasing, transfer,
  resizing, fractional keys and coercion across 76,800 operations. All
  three engines returned hashes −1458503318, −1386666582, −1619957628
  and 1671523101 for seeds 7, 127, 812 and 131074 respectively.
* The c71e1012 run combined both Test262 selections with immediate JIT
  compilation and passed all 543 distinct cases. The corresponding library and
  integration counts were 931 and 69 with jit_direct_receivers and
  jit_frames_regions added to the previous command.

### Regression investigation

The first follow-up batch used CPUs 5 and 13 with the shared lock and
fresh processes. The letters below stand for main (M), 9069078e (A),
bfb6c4b2 (B), Node (N) and Bun (J). Each Lumen process running PdfJS
was followed by fresh processes for Acorn and the independent inputs.
The orders were MABNJ, NBAJM, JNMBA, BMJAN and AJNMB.

| Workload | Main | 9069078e | bfb6c4b2 |
| --- | ---: | ---: | ---: |
| PdfJS score | 2113 | 4116 | 5568 |
| Acorn parse and serialize, ms | 175 | 180 | 179 |
| Source scan, ms | 60 | 60 | 60 |
| Route report, ms | 5 | 5 | 4 |
| Document expansion, ms | 68 | 23 | 18 |
| Binary decode, ms | 138 | 94 | 70 |
| Buffer edits, ms | 317 | 226 | 230 |

Node scored 74,404 (68,781–78,581) and Bun scored 75,260 (72,827–79,510).
The three Lumen ranges were 2,079–2,145, 3,974–4,222 and 5,543–5,693.
Acorn ranges were 173–201, 178–184 and 170–200 ms across the five
process medians. The earlier 16% slowdown did not repeat at that scale.
The source scan medians agreed.

Five paired runs of the older suites alternated which build ran first,
starting with main. These runs compare bfb6c4b2 to main.

| Workload | Main median (range) | bfb6c4b2 median (range) |
| --- | ---: | ---: |
| v7 | 128334 (127636–131893) | 129480 (104320–131666) |
| v10 | 95846 (80504–108773) | 91585 (91387–107488) |
| v10 Splay | 133670 (127313–144850) | 142406 (113305–144801) |
| v10 RayTraceFrames | 225003 (190484–318714) | 206601 (76987–297820) |

RayTraceFrames improved in two of the five pairs and Splay improved in
three. The low RayTraceFrames observation occurred just before main's
lowest overall v10 score. The next main run scored 60,056 on Richards
and 54,085 on DeltaBlue, versus medians 146,380 and 152,389. The host
varied enough that these scores alone cannot isolate a causal regression.

The next implementation at c71e1012 moved local and operand-stack integer
stores to one generated stub. The independent overlapping buffer loop
previously recorded 851,942 generic stores and 851,942 generic reads.
Neither site appeared among the top slow operations in the repeat.
The direct method bridge now probes the current numeric trace only for
eligible global methods while preserving graph and array-loop dispatch.
Parse-only retired instructions fell from 6.510 to 6.355 billion.

### Five-round comparison after the stack store and method call changes

The next batch used the same orders with bfb6c4b2 in place of A and
c71e1012 in place of B. The per-engine scores below are chronological.
The timing lock covered the whole batch, with CPU affinity 5,13.

| Engine | PdfJS scores | Median |
| --- | --- | ---: |
| Main | 2132, 2088, 2052, 2064, 1967 | 2064 |
| bfb6c4b2 | 5478, 5405, 5179, 5153, 4611 | 5179 |
| c71e1012 | 5219, 5753, 5348, 5148, 5109 | 5219 |
| Node | 76339, 71815, 68575, 74775, 65450 | 71815 |
| Bun | 69239, 75334, 65485, 73544, 68644 | 69239 |

The c71e1012 median is 2.53 times main. Both comparators still win. The
Node median is 13.76 times Lumen's and the Bun median is 13.27 times
Lumen's. The upstream reference implies approximately 194 ms per
iteration on Lumen and 14.1 ms on Node. Matching Node requires removing
about 92.7% of remaining elapsed time. The change from bfb6c4b2 to
c71e1012 on PdfJS alone is smaller than run-to-run variability.

| Workload in ms | Main median (range) | bfb6c4b2 median (range) | c71e1012 median (range) |
| --- | ---: | ---: | ---: |
| Acorn parse and serialize | 195 (186–201) | 185 (178–208) | 189 (174–195) |
| Source scan | 61 (60–73) | 61 (60–62) | 60 (59–62) |
| Route report | 5 (5–5) | 5 (4–5) | 4 (4–5) |
| Document expansion | 67 (67–70) | 19 (18–20) | 19 (18–19) |
| Binary decode | 138 (134–148) | 72 (70–73) | 56 (56–56) |
| Buffer edits | 317 (313–374) | 237 (230–238) | 152 (151–156) |

The c71e1012 Acorn parse and source scan medians beat main narrowly with
overlapping ranges. The earlier slowdown did not persist. The buffer
difference is clear across all five processes, including comparison
with bfb6c4b2. Acorn's serialization length and hash stayed unchanged.

An instruction sample on c71e1012 attributed 4.07% to memory moves,
3.77% to string addition, 3.19% to allocation, 2.84% to string growth,
2.76% to indexed reads and 2.40% to direct method invocation. These
are instruction shares, not wall-clock shares. Separate helper counters
still recorded 476,632 slow stores at one site, 391,800 slow reads at
another, and over 350,000 accesses each at several closure and name
sites. The remaining cost spans generated code, ownership, allocation
and dynamic dispatch. The changes here leave those general slow paths
in place when the guards cannot prove specialization safe.

### Suite checks at c71e1012

Both builds completed the 14-workload Octane subset in both orders.
The large differences in Mandreel and Gameboy are observations on this
host. These runs do not isolate the contribution of any one change.

| Score | Main first | c71e1012 second | c71e1012 first | Main second |
| --- | ---: | ---: | ---: | ---: |
| Aggregate | 16872 | 23460 | 24320 | 17195 |
| PdfJS | 2036 | 4944 | 5273 | 2015 |
| RegExp | 1892 | 1783 | 1933 | 1874 |
| Splay | 25107 | 24521 | 29663 | 25205 |
| Box2D | 4486 | 4013 | 4794 | 5347 |

RegExp and Splay changed direction with run order. Box2D was lower in
both pairs by about 10.5%.

| Workload | Main median (range) | c71e1012 median (range) |
| --- | ---: | ---: |
| v7 | 129142 (110259–132253) | 129326 (125878–130722) |
| v10 | 99951 (94090–104193) | 103949 (78486–106749) |
| v10 Splay | 136000 (126050–144622) | 137475 (85191–141705) |
| v10 RayTraceFrames | 246483 (224677–271567) | 277367 (253179–312123) |

Each row covers five pairs. The patch ran first in pairs one and four.
RayTraceFrames improved in all five pairs. The v10 aggregate improved
in three, while the first pair had unusually low RegExp, RegExpResults
and Splay scores on the patch. The v7 median difference is only 0.14%.

### Box2D investigation

A separate five-round Box2D run used the same Octane base and run
scripts with only box2d.js loaded. Main scored 5,622 (4,934–5,819),
bfb6c4b2 scored 5,331 (4,841–5,708) and c71e1012 scored 5,295
(4,989–5,508). The difference was already visible before the shared
store stub. In diagnostic processes, main and c71e1012 both recorded
1,281,586 native entries, including 474,900 one-argument parseInt calls.
The matching counts do not establish why the wall times differed.

The subsequent change avoids formatting and reparsing primitive decimal
numbers whose integer prefixes are exactly representable. It retains
ordinary conversion for nondecimal radices, objects, exponential notation
and numbers at or beyond 2^53. Negative zero converts to positive zero
and negative fractions in the fixed-point range still produce negative
zero. Primitive strings are borrowed through radix coercion.

The release build, immediate JIT and interpreter matched Node on two
seeds with 18,000 generated decimal cases each and boundary probes.
The library and focused integration runs passed 931 and 70 tests,
respectively. The combined Test262 run with built-ins/parseInt and
built-ins/Number/parseInt added passed all 599 cases.

Five interleaved runs before updating the branch to the new main gave
PdfJS medians of 2,086 on main, 5,201 on c71e1012, 5,376 on e94e7688,
71,458 on Node and 71,815 on Bun. The isolated Box2D medians were
5,400, 5,463 and 4,832 on the three Lumen builds. The e94e7688 scores
were 4,832, 4,617, 4,729, 5,888 and 5,970. The data do not demonstrate
that the parseInt change resolves the Box2D slowdown. Source scans also
showed large variation at 61, 69 and 85 ms respectively. The later
suite run stopped before both engines completed, so it is excluded.

### Integration with upstream

Commit 42970bfb incorporates the nested-loop compiler from main at
8a3f2480. It passed 938 library tests, 70 integration tests and the
599-case Test262 run. The release build passed the same interpreter
and Node differential checks. A fresh instruction sample attributed
4.28% to memory moves, 3.78% to string addition and 3.50% to indexed
reads. The comparison baseline remains 25fdd6ac as in the original
request. Changes between that baseline and the merged build include
the upstream compiler change.

A complete locked comparison after integrating upstream is unavailable.
Two queued runs ended with SIGTERM before acquiring the timing lock.
The last retry was still queued when the work was wrapped up. The
latest completed five-round batch used e94e7688 against 25fdd6ac,
with c71e1012 as the additional Lumen build. The orders were the same
as the December 15 regression batch with A and B replaced by c71e1012
and e94e7688 respectively.

| Engine | PdfJS scores in order | Median |
| --- | --- | ---: |
| 25fdd6ac | 1941, 2045, 2124, 2086, 2115 | 2086 |
| c71e1012 | 4944, 5201, 4849, 5802, 5343 | 5201 |
| e94e7688 | 5206, 5246, 5429, 5376, 5615 | 5376 |
| Node | 67634, 75785, 65746, 71458, 71815 | 71458 |
| Bun | 71601, 67432, 71815, 73398, 73398 | 71815 |

| Workload in ms | 25fdd6ac median (range) | e94e7688 median (range) |
| --- | ---: | ---: |
| Document expansion | 68 (67–70) | 19 (19–19) |
| Binary decode | 139 (137–140) | 55 (55–57) |
| Buffer edits | 321 (310–323) | 152 (151–171) |
| Acorn parse and serialize | 186 (182–229) | 190 (182–206) |
| Source scan | 61 (60–73) | 85 (60–97) |
| Route report | 5 (4–5) | 4 (4–5) |

The measured speedup over the original main was 2.58×. Bun still led
by 13.36×. The latest Acorn, scan and Box2D results leave possible
regressions open. No post-merge speedup is claimed.

### Conflict resolution against cd1a7921

The integrated branch uses main's TypedArray view cache, buffer invalidation,
typed loop compiler and dense key cache. The earlier two-entry integer view
cache and separate byte loop described above apply to the measured commits.
The merged code also uses main's named parseInt entry point and retains
primitive string borrowing and numeric radix wrapping. String.fromCharCode
uses intrinsic ID 19 because argument forwarding now occupies ID 18.
The performance results above predate this integration.
