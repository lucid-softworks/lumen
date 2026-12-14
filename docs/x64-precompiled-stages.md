# Inlining previously compiled loop stages on Linux x64

The native size heuristic skipped calls outside loops when their compiled
bodies exceeded 2 KiB including estimated store costs. That included the
calls in a small wrapper whose callees contain loops. The result depended
on whether those callees already had native code. Bytecode dumps of main
showed both calls surviving in the wrappers. The earlier version had
combined bodies with 11 and 10 speculative inline guards respectively.

Use the existing loop pipeline decision throughout its inline tree. The
shared 1,024 source operation budget, per-level limits, call and environment
guards, and ordinary call fallback still apply. Native code can grow for
these callers. No extra bytecodes are admitted by the loop compiler.

The dense whole-function path can now handle an empty output array without
requesting a zero-length numeric mirror and restarting descriptor lookup.
It enters with a zero logical length. An invalid read or unsupported write
still discards all private state. Before any publication, growth requires
extensibility, writable length, the ordinary array prototype and a clean
indexed prototype chain. Both descriptor and dense paths use the same
bulk initialization and append fallback. Aliases still exit the dense path.

## Measurement

AMD Ryzen 7 PRO 8845HS, Linux x86-64, rustc 1.99.1,
`cargo build --release --bin lumen`, default JIT. Main was
`907e071221841a45cc41f32496cc7b5012035faa`. The other engines were
Node v27.0.0-alpha.0.3.0 (V8 15.6.75.60-node.14) and
Bun 1.5.0-canary.1+ab8007bad. Four optimization efforts shared the host.

The [upstream suite](https://github.com/ahaoboy/js-engine-benchmark)
revisions were `0b24f5a368456a2c915393e9487fc58b4234341e` (v7) and
[`c9527f88ab2ab4ce6b8c50fc6026f7de7279480c`](https://github.com/ahaoboy/js-engine-benchmark/pull/58)
(v10). Verified both full and standalone inputs byte for byte against
fresh Git archives. Use the [build procedure and standalone hashes](x64-loop-pipelines.md#measurement-on-2026-12-14).
Both workloads use the upstream warmup, timer and scoring.

Before editing, five rounds with all three engines pinned to CPU 4 gave
v7 medians of 32,490 / 45,881 / 54,200 and v10 medians of
31,204 / 42,433 / 55,106 for main / Node / Bun. One-minute load rose
from 2.47 to 12.69. Compare within rounds, especially when load changes.

A separate v10 profile (`perf record -F 999 -e cycles:u`, 4,003 samples)
used the first two seconds for Encrypt and the next two for Decrypt,
including warmup. Direct method dispatch accounted for 81 and 151 samples
respectively. The JIT generated code accounted for 958 and 1,084.
After the inlining change direct dispatch dropped to 31 samples during
Decrypt. Preparation and execution of nested regions remained prominent.
Five interleaved rounds of this first change at load 14.57–20.30 gave
47,210 on v7 and 40,244 on v10, below Bun's 50,318 and 54,587.

## Final standalone Crypto scores

Fresh processes ran v7 then v10 each round. Odd rounds used main,
candidate, Node, Bun. Even rounds reversed the engine order. No affinity
or engine flags. All results are included. Load ranged from 16.67 to
22.46. Other work, including validation, overlapped these measurements.

| Version | Engine | 1 | 2 | 3 | 4 | 5 | Median |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 7 | Main | 23854 | 24694 | 27857 | 34729 | 27409 | 27409 |
| 7 | Candidate | 40194 | 44427 | 56181 | 46585 | 37988 | 44427 |
| 7 | Node | 32734 | 32989 | 42715 | 44509 | 35717 | 35717 |
| 7 | Bun | 31921 | 43416 | 42678 | 45033 | 43924 | 43416 |
| 10 | Main | 28027 | 25420 | 24228 | 24266 | 28486 | 25420 |
| 10 | Candidate | 47480 | 58037 | 40378 | 38673 | 59697 | 47480 |
| 10 | Node | 44423 | 45857 | 36909 | 34275 | 45221 | 44423 |
| 10 | Bun | 41380 | 55157 | 49891 | 42845 | 41247 | 42845 |

The candidate gained 62.1% on v7 and 86.8% on v10 over main. It cleared
the higher reference median by 2.3% on v7 (Bun) and 6.9% on v10 (Node).
The distributions overlap. This does not establish a repeatable lead
on an idle machine. In particular, the single full v10 run scored below
Node on Crypto. A final separate profile showed 36 of 1,961 Encrypt
samples and 24 of 1,801 Decrypt samples in direct method dispatch.

## Independent validation

Run the following with Node and an unpacked npm bn.js 5.2.2 distribution.

```sh
node scripts/check-js-pipelines.mjs /path/to/main /path/to/candidate /path/to/package/lib/bn.js
cargo test -p lumen --lib -- --test-threads=2
TEST262=/path/to/test262 cargo run -p test262-runner -- \
  language/expressions/{call,property-accessors,multiplication,bitwise-and,bitwise-or,bitwise-xor,left-shift,right-shift,unsigned-right-shift,bitwise-not,addition,subtraction,assignment,postfix-increment} \
  language/statements/{for,while}
```

The new workloads warm both operations independently before calling
their wrapper. Five seeds vary dimensions and input values. Times are
milliseconds for 60,000 iterations, median and range. The third-party
case uses 10,000 multiply/add/shift steps on multiword integers.

| Workload | Main | Candidate | Speedup |
| --- | ---: | ---: | ---: |
| RGB565 conversion and edge energy | 149 (116–177) | 86 (71–173) | 1.73× |
| Block delta and ZigZag round trip | 129 (96–148) | 86 (62–144) | 1.50× |
| Transposition and Gram matrix | 104 (53–170) | 60 (30–106) | 1.73× |
| bn.js 5.2.2 | 819 (694–956) | 839 (678–958) | 0.98× |

Node and both Lumen builds agreed on all outputs. Short runs also agreed
with Lumen's interpreter. Checks include negative zero, fractional and
out-of-range values, aliases, shifts by negative and oversized counts,
coercion callbacks and exceptions. The unmodified bn.js case generated
identical sets of JIT op streams before and after. Its timing difference
was small relative to run variation. The existing pixel, packet and filter
cases took 117 / 69 / 157 ms on main and 125 / 69 / 163 ms on the candidate.

All 910 library tests passed, including an assertion that the two warmed
methods produce one combined execution. The test also replaces a method
with a throwing getter and intercepts growth through an inherited setter.
Test262 at `e4a5a93b463b02653ce963c58c9fabbfaec528d3` passed 1,419 of
1,420 with no skips. Both main and candidate interpreters reached
`$DONOTEVALUATE` in `language/expressions/assignment/dstr/obj-rest-before-comma-invalid.js`
instead of rejecting the invalid syntax at parse time.

## Full suites

One full pass per runtime per revision. Whole-suite passes were separate
from the interleaved Crypto comparison. One-minute load varied from
12.78 to 21.37 at process start. Treat these as smoke tests with timing
information. Individual scores varied substantially.

| Version | Workload | Main | Candidate | Node | Bun | Change vs main (%) |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 7 | Richards | 92604 | 53274 | 41974 | 49737 | -42.5 |
| 7 | DeltaBlue | 54954 | 51803 | 50878 | 51651 | -5.7 |
| 7 | Crypto | 28389 | 52935 | 44562 | 49311 | 86.5 |
| 7 | RayTrace | 201795 | 415430 | 84285 | 60249 | 105.9 |
| 7 | EarleyBoyer | 73249 | 65834 | 67120 | 42984 | -10.1 |
| 7 | RegExp | 34709 | 29941 | 13973 | 8001 | -13.7 |
| 7 | Splay | 106704 | 98066 | 29622 | 36712 | -8.1 |
| 7 | NavierStokes | 18328 | 16308 | 50257 | 29739 | -11.0 |
| 7 | Score | 58905 | 60985 | 42771 | 36071 | 3.5 |
| 10 | Richards | 76394 | 120517 | 49257 | 41593 | 57.8 |
| 10 | DeltaBlue | 55096 | 67791 | 70125 | 41925 | 23.0 |
| 10 | Crypto | 31507 | 40800 | 41630 | 36435 | 29.5 |
| 10 | RayTrace | 86579 | 216817 | 51304 | 66761 | 150.4 |
| 10 | EarleyBoyer | 72300 | 79229 | 52106 | 33207 | 9.6 |
| 10 | RegExp | 32581 | 35802 | 8784 | 7855 | 9.9 |
| 10 | RegExpResults | 8181 | 8076 | 5729 | 5205 | -1.3 |
| 10 | Splay | 59350 | 104251 | 21946 | 27862 | 75.7 |
| 10 | NavierStokes | 20628 | 17345 | 39988 | 42167 | -15.9 |
| 10 | SplayPayload | 44753 | 47074 | 24845 | 12282 | 5.2 |
| 10 | RayTraceFrames | 96065 | 122980 | 102894 | 85455 | 28.0 |
| 10 | Score | 43891 | 56103 | 32546 | 27608 | 27.8 |

The v7 Richards decline reversed on v10 and in the isolated diagnostic
runs. Sorted unique JIT op streams matched for Richards, DeltaBlue,
EarleyBoyer, RegExp, Splay with SplayPayload, and RayTrace. NavierStokes
gained one more inline site in a single function. Five alternating
standalone pairs gave medians of 13,598 (13,020–16,176) on main and
13,746 (11,053–14,395) on the candidate. The full-suite slowdown did
not reproduce at the median. The spread leaves smaller regressions unresolved.
