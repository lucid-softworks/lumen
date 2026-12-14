# Linux x64 loop pipelines

## What changed

The inliner already detects short wrappers that call two or more methods
with indexed stores and loops. It allowed 192 source operations for a stage
but only 48 for that stage's helpers. Copying a stage could lose a previously
inlined inner loop. Bytecode dumps showed repeated six-argument calls
remaining inside the copied loops even after the individual methods had
inlined those same calls.

Give the first level of helpers in these wrappers the ordinary 96-operation
allowance. Keep the existing 1,024-operation aggregate budget, depth limit,
callee and environment guards, call fallback and explicit limit override.
This can increase generated code size for wrappers with large helpers.

The nested-loop compiler can now retain a private, single-assignment
parameter as a path to the receiver or an immutable input slot. This
lets a helper consume a forwarded array without an intermediate integer
conversion. Input paths are resolved on each invocation. Fields that
might change during the region cannot acquire this treatment. The existing
transaction checks descriptors, method identities and numeric representations,
shares storage for aliases or exits, and publishes writes only on success.

For two consecutive loads of the same local followed by multiplication,
the signed integer product can only be positive or positive zero, subject
to overflow. Keep the overflow exit and exclude branches entering at the
second load or multiply. Other products keep the negative-zero guard.

## Measurement on 2026-12-14

AMD Ryzen 7 PRO 8845HS, Linux x86-64, rustc 1.99.1, release build of
`cargo build --release --bin lumen`, default JIT. Main was
`930b69c741ee677fb70de0ce517c22326c624c97`. The comparison binary was
Node v27.0.0-alpha.0.3.0 (V8 15.6.75.60-node.14).
The host was shared. For the primary runs, no CPU isolation, affinity, engine tuning flags or
outlier removal were used.

The upstream source was [js-engine-benchmark](https://github.com/ahaoboy/js-engine-benchmark)
at `0b24f5a368456a2c915393e9487fc58b4234341e` for v7 and
[`c9527f88ab2ab4ce6b8c50fc6026f7de7279480c`](https://github.com/ahaoboy/js-engine-benchmark/pull/58)
for v10. The v7 directory also matches the repository runner's pinned
revision. In a temporary checkout, follow upstream `scripts/build.ts` for
each revision. For the full suite, replace each load statement with the
corresponding source. For standalone Crypto, join base.js, crypto.js and
the runner after the final load with newlines. Both Encrypt and Decrypt
run with upstream warmup, timing and scoring. SHA-256 for the standalone
scripts was `8be5c62888023de8a555264fbb3a7474435382686c9af887d8db981a4975fd63`
(v7) and `6cfc811e956f139f1579f8a9de2f3297d94f0d62887577783ef47027a30e054d` (v10).

Before editing, five alternating standalone runs gave v7 medians of 7,621
and 38,864 and v10 medians of 8,269 and 41,050 for main and Node. One-minute
load averages ranged from 15.5 to 19.7. The rebuilt main executable was
byte-identical to the initial baseline. A cycles:u profile of v10 showed
16.86% in direct::invoke and 58.26% in generated code (4,009 samples).
With the inlining change alone, direct::invoke fell to 1.41% and nested
runtime::attempt accounted for 12.43% (12,045 samples). Each profile covers
both timed workloads and their warmups.

Five new rounds ran v7 then v10, each in main, candidate, Node order with
fresh processes and no intervening engine flags. One-minute load fell
from 10.0 to 6.2, peaking at 11.4. Other builds and tests shared the host.
Compare within these rounds. In particular the first Node v10 sample and
second main v7 sample were unusually low. Both were retained.

| Crypto | Run 1 | Run 2 | Run 3 | Run 4 | Run 5 | Median |
|---|---:|---:|---:|---:|---:|---:|
| v7 main | 11387 | 6914 | 14189 | 13878 | 14949 | 13878 |
| v7 candidate | 60547 | 67294 | 76167 | 77088 | 78549 | 76167 |
| v7 Node | 56917 | 61623 | 63294 | 61182 | 63593 | 61623 |
| v10 main | 12499 | 10707 | 14074 | 14643 | 14615 | 14074 |
| v10 candidate | 68859 | 73245 | 75870 | 78444 | 75641 | 75641 |
| v10 Node | 26164 | 62940 | 62523 | 62954 | 60909 | 62523 |

The candidate scored 5.49× and 5.37× main, respectively, and exceeded
the corresponding Node medians by 23.6% and 21.0%. Even the lowest
candidate v10 sample exceeded the highest Node v10 sample.

## Independent checks

Run the following with the Node binary used for comparison. The optional
last argument is the unchanged library from `npm pack bn.js@5.2.2`.

```sh
node scripts/check-js-pipelines.mjs /path/to/main /path/to/candidate /path/to/package/lib/bn.js
```

The driver compares complete output arrays and the library's hexadecimal
result, ignoring elapsed time. It checks the interpreter on two 105-pass
inputs and 100 library iterations. Longer runs use five seeds, 60,000
passes each, and five 10,000-iteration library trials. The workloads cover
RGB luminance and tinting, packet delta coding with a rolling checksum,
and smoothing with energy feedback. The library performs multiprecision
products, additions and shifts as a control. Guard checks exercise
non-finite numbers, fractions, negative zero, wide integers, aliases
and observable indexed accessors.

| Workload | Main median ms | Candidate median ms | Node median ms |
|---|---:|---:|---:|
| Pixels | 255 | 102 | 46 |
| Packet | 237 | 64 | 27 |
| Filter | 321 | 150 | 67 |
| bn.js | 594 | 579 | 38 |

All outputs matched. The three array workloads improved by 2.50×, 3.70×
and 2.14×. The small difference for bn.js falls within run-to-run
variation. Node remains faster on all four independent workloads.
Dense storage matters. Early experiments building arrays by appending to
empty literals often missed the existing numeric mirror checks. The timed
workloads use preallocated, filled arrays. No mirror check was relaxed.

## Complete suites

Single full runs with upstream scoring follow. Main and candidate were
run at different host loads, so these scores are a regression screen.
The standalone interleaved measurements above are the basis for the
Crypto comparison.

| Workload | v7 main | v7 candidate | v7 Node | v10 main | v10 candidate | v10 Node |
|---|---:|---:|---:|---:|---:|---:|
| Richards | 109055 | 162580 | 30741 | 133138 | 154873 | 30243 |
| DeltaBlue | 81285 | 99567 | 82628 | 81814 | 95798 | 67282 |
| Crypto | 12155 | 70790 | 42360 | 12027 | 71640 | 41022 |
| RayTrace | 147850 | 533902 | 78513 | 377320 | 343059 | 56757 |
| EarleyBoyer | 80081 | 94340 | 63728 | 80807 | 96069 | 51900 |
| RegExp | 40549 | 51926 | 8711 | 47324 | 47051 | 7878 |
| RegExpResults | — | — | — | 9737 | 9609 | 5524 |
| Splay | 88434 | 119670 | 23249 | 106941 | 136603 | 27609 |
| NavierStokes | 47785 | 62266 | 50308 | 60931 | 60931 | 45912 |
| SplayPayload | — | — | — | 53438 | 61176 | 27083 |
| RayTraceFrames | — | — | — | 167375 | 129323 | 76497 |
| Score | 62009 | 110565 | 39120 | 66215 | 81424 | 31285 |

Four v10 rows fell in the full run. Three standalone pairs, reversing
order in the middle pair, gave these medians. RayTraceFrames used the
upstream dependency setup.

| v10 | Main | Candidate |
|---|---:|---:|
| RayTrace | 379614 | 304579 |
| RayTraceFrames | 185688 | 203492 |
| RegExp | 50691 | 46596 |
| RegExpResults | 9450 | 9710 |

The direction reversed for RayTraceFrames and RegExpResults. Separate
diagnostic runs with `LUMEN_JIT_DUMP=''` gave identical sets of compiled
bytecode streams before and after for each of the four workloads (52,
54, 17 and 4 unique streams respectively). That rules out a changed
inline plan in those samples but cannot exclude native code layout or
other timing effects.

Five more pairs on logical CPU 3 with alternating order gave median
RayTrace scores of 213191 on main and 228731 on the candidate. RegExp
scored 31976 and 32887. Pinning did not isolate that CPU from other
activity. Neither decrease reproduced consistently across the checks.

## Correctness

- `cargo test --locked -p lumen --lib` passed 885 tests, including the
  warmed negative-square test with overflow, aliasing, a coercion hook,
  a throwing getter and method replacement.
- `cargo test --locked -p lumen --test jit_array_regions --test jit_integer_ops --test jit_call_cache --test jit_numeric_elements --test jit_numeric_loops --test jit_numeric_stores --test jit_method_lookup`
  passed 44 tests. Library tests used the usual ignored v8-v7 fixtures.
- With Test262 at `e4a5a93b463b02653ce963c58c9fabbfaec528d3`, all 795
  selected files passed with no skips. The runner used the default
  debug build with immediate JIT requested.

```sh
LUMEN_TIER=jit LUMEN_TIER_THRESHOLD=0 cargo run --locked -p test262-runner -- \
  language/expressions/{call,property-accessors,multiplication,bitwise-and,bitwise-or,bitwise-xor,left-shift,right-shift,unsigned-right-shift} \
  language/statements/{for,while}
```
