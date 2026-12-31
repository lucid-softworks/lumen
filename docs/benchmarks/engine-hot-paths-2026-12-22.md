# JavaScript property access and JSON on ARM64

Median elapsed time in milliseconds. Lower is faster. Savings compare
the two Lumen medians. [All samples](engine-hot-paths-2026-12-22.json)
include the output checks.

| Workload | Base | Candidate | Time saved | Node | Bun |
| --- | ---: | ---: | ---: | ---: | ---: |
| Acorn parse | 1055 | 783 | 25.8% | 35 | 33 |
| Serialize syntax trees | 92 | 80 | 13.0% | 63 | 49 |
| Parse JSON | 274 | 159 | 42.0% | 117 | 33 |
| Serialize records | 276 | 178 | 35.5% | 80 | 37 |
| One field layout | 154 | 101 | 34.4% | 8 | 4 |
| Three field layouts | 224 | 122 | 45.5% | 7 | 9 |

All six focused medians improved relative to the Lumen control. Node and Bun remained
faster on all six. Timings varied across rounds, particularly for Acorn.
The control took 626–1,173 ms and the candidate took 545–1,067 ms.

## Existing bench-js-workloads driver

The first run gave 222 vs 225 ms for parsing and 3 vs 4 ms for routes.
To check the variation, I included that run and rotated the four engine
arguments for eight more runs. Each engine has 27 samples per workload,
three per process. The driver also runs Node as its reference each time.

| Workload | Base | Candidate | Time saved | Node | Bun |
| --- | ---: | ---: | ---: | ---: | ---: |
| Acorn parse and serialize | 235 | 194 | 17.4% | 13 | 13 |
| RegExp search | 71 | 71 | 0.0% | 13 | 14 |
| Route report | 3 | 3 | 0.0% | 5 | 3 |

## Method

The host was an Apple M5 Pro on macOS 27.2.1, with rustc 1.100.0. Both
Lumen CLIs used the release profile with default features disabled and
`--tier=jit` with normal warmup. The control was commit
`739004893270168b107180fa0bd45b2d13035ab5`. Node v26.13.1 (V8
14.6.202.34-node.40) and Bun 1.5.0 (JavaScriptCore) ran with their defaults.
No other test or build was scheduled during these measurements.

The driver takes Acorn 8.19.0 and the path, events and querystring sources
from the same Node installation for all engines. This exercises a parser
written in JavaScript. Lumen's native parser is outside the timer.

- Each of nine rounds rotates the starting engine. Each engine runs all
  six workloads in a fresh process. Times exclude process startup, input
  construction, one warmup per workload and result checks. Memory management
  and tier changes during timed iterations are included.
- The parse workload runs Acorn on all three files ten times. The next
  serializes all three trees 45 times. JSON parsing uses the first serialized
  tree 120 times. The record workload serializes 5,000 objects 350 times.
- The two field workloads each execute two million updates, property reads,
  string lengths and method calls. The second introduces two additional
  property layouts at the same sites.
- The driver compares length and a 32-bit hash of each warmup and final
  result across all engines. Each median uses nine Date.now() measurements.
  The timer has millisecond resolution, so small differences on short
  workloads merit caution. This run measures elapsed time on one host.
  It cannot establish universal performance, memory use or startup latency.

## Reproduction

Build each revision in its own checkout and retain both binaries. Run the
scripts from the candidate checkout with BASE and NEW set to their paths.

```sh
cargo build -p lumen-cli --release --no-default-features --locked --offline
node scripts/bench-js-hot-paths.mjs "$BASE" "$NEW" bun
LUMEN_TIER=jit node scripts/bench-js-workloads.mjs "$BASE" "$(command -v node)" "$(command -v bun)" "$NEW"
```

For a separate diagnostic run, pick a fresh path for the generated script.

```sh
node scripts/bench-js-hot-paths.mjs --emit profile.js
LUMEN_JIT_OPSTAT=1 "$BASE" --tier=jit profile.js
LUMEN_JIT_OPSTAT=1 "$NEW" --tier=jit profile.js
```

The diagnostic covers setup, checks and warmups as well as timed code.
It reports the 24 most frequent operations that reach a JIT helper.

| Operation | Base | Candidate |
| --- | ---: | ---: |
| GetPropLocal | 12,809,991 | 4,411,457 |
| GetPropThis | 3,613,278 | 139,929 |
| GetMethod | 4,065,608 | 1,484 |
| GetProp | 6,243,985 | ≤1,484 |
| AppendProp | 4,897,323 | ≤1,484 |
| UpdateProp | 210,325 | ≤1,484 |
| CallWithThis | 9,606,490 | 9,606,490 |

An upper bound means the operation fell outside the candidate's top 24.
CallWithThis still accounts for the most helper entries. These counts
do not measure time per call.

## Number compatibility

```sh
node scripts/check-js-json-numbers.js > node.json
bun scripts/check-js-json-numbers.js > bun.json
"$BASE" --tier=jit scripts/check-js-json-numbers.js > base.json
"$NEW" --tier=jit scripts/check-js-json-numbers.js > new.json
cmp new.json node.json
cmp new.json bun.json
```

The candidate, Node and Bun produced identical bytes after a round-trip
check on 31,258 values. The control differed on seven halfway
cases, including 1791523484652491.25, which now prints as 1791523484652491.2.

## Source comparisons

- V8 specializes [primitive string length](https://github.com/v8/v8/blob/65d22211d371a645dd9de0b436e9c5b29f28cb44/src/ic/accessor-assembler.cc#L5052-L5085).
  Lumen's byte length is safe here only for strings marked ASCII.
- JavaScriptCore checks [structure identity and cached property offsets](https://github.com/WebKit/WebKit/blob/d878b264df5ba14803b7a1e82b9a7c22b54ce548/Source/JavaScriptCore/jit/JITInlineCacheGenerator.cpp#L151-L179)
  and separates [fast and slow addition](https://github.com/WebKit/WebKit/blob/d878b264df5ba14803b7a1e82b9a7c22b54ce548/Source/JavaScriptCore/jit/JITArithmetic.cpp#L924-L941).
  The ARM64 changes reuse Lumen's own four cache ways and recheck the full
  destination after evaluating the right-hand side.
- V8 handles [short JSON integers and signed zero](https://github.com/v8/v8/blob/65d22211d371a645dd9de0b436e9c5b29f28cb44/src/json/json-parser.cc#L2009-L2050)
  and [writes numbers through a buffer](https://github.com/v8/v8/blob/65d22211d371a645dd9de0b436e9c5b29f28cb44/src/json/json-stringifier.cc#L1073-L1097).
  Lumen scans borrowed UTF-8 bytes and uses Rust standard library formatting
  directly in the destination string.
