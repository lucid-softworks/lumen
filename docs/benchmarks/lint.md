# Lint CLI benchmarks

Measured on an Apple M5 Pro running macOS 27.2.1 on ARM64. The release build uses rustc 1.100.0 and Lumen 0.1.13 with default Cargo features disabled. Reference commands use the published Oxlint 1.99.0 launcher under Node 26.13.1 and Bun 1.5.0. No external runtime is needed to run Lumen.

Each cell is the median of 15 fresh processes after one warm-up per tool and workload. The harness rotates launch order, captures JSON and includes startup, file discovery, checking and reporting. Filesystem caches are warm. Oxlint's npm launcher starts Node, so startup costs can dominate these small projects. These are CLI measurements. They do not measure isolated parser throughput, sustained service performance or native x64 speed.

The harness verifies file counts and stable output on every run. Matching Oxlint requires the same exit status and multiset of filenames, rule IDs, severity, messages and all diagnostic span positions and lengths. It ignores order, help, URLs and label text. For Bun's native JSON schema it checks exit status, file, rule ID, severity and the first line and column. The Oxlint schema uses the stricter comparison for all tools. A mismatched row gives no comparative speed result for that tool, even if diagnostic counts agree.

## Default projects

| Workload | Files | Lumen ms | Oxlint ms | Bun ms | Diagnostics L / O / B | Bun matches |
|---|---:|---:|---:|---:|---:|:---:|
| single | 1 | 3.89 | 35.52 | 8.72 | 0 / 0 / 0 | yes |
| small-js | 100 | 4.98 | 36.34 | 11.33 | 0 / 0 / 0 | yes |
| many-js | 1000 | 11.78 | 42.38 | 19.89 | 0 / 0 / 0 | yes |
| large-js | 1 | 9.66 | 40.70 | 13.46 | 0 / 0 / 0 | yes |
| many-ts | 1000 | 10.99 | 43.61 | 20.37 | 0 / 0 / 0 | yes |
| components | 256 | 6.10 | 38.24 | 13.13 | 0 / 0 / 0 | yes |
| diagnostics | 100 | 5.65 | 39.06 | 12.15 | 900 / 900 / 900 | no |
| defaults | 13 | 4.76 | 37.20 | 10.57 | 108 / 108 / 90 | no |
| flow | 2 | 4.37 | 36.80 | 9.84 | 48 / 48 / 23 | no |
| runtime | 49 | 9.61 | 39.16 | 12.92 | 75 / 75 / 547 | no |
| web | 65 | 6.55 | 38.82 | 12.14 | 19 / 19 / 105 | no |
| plugin | 10 | 12.64 | 74.19 | 16.48 | 20 / 20 / 20 | yes |

## Shared Oxlint configuration

| Workload | Files | Lumen ms | Oxlint ms | Bun ms | Diagnostics L / O / B | Bun matches |
|---|---:|---:|---:|---:|---:|:---:|
| single | 1 | 3.73 | 33.93 | 8.18 | 0 / 0 / 0 | yes |
| small-js | 100 | 4.86 | 34.90 | 10.13 | 0 / 0 / 0 | yes |
| many-js | 1000 | 11.84 | 42.61 | 19.09 | 0 / 0 / 0 | yes |
| large-js | 1 | 9.23 | 39.60 | 11.85 | 0 / 0 / 0 | yes |
| many-ts | 1000 | 10.68 | 41.64 | 18.47 | 0 / 0 / 0 | yes |
| components | 256 | 5.60 | 35.85 | 11.84 | 0 / 0 / 0 | yes |
| diagnostics | 100 | 5.18 | 36.11 | 10.91 | 900 / 900 / 900 | yes |
| defaults | 13 | 4.23 | 35.38 | 9.61 | 108 / 108 / 110 | no |
| flow | 2 | 4.13 | 35.48 | 9.40 | 48 / 48 / 59 | no |
| runtime | 49 | 9.37 | 37.98 | 11.67 | 75 / 75 / 75 | no |
| web | 65 | 5.95 | 36.09 | 10.41 | 19 / 19 / 20 | no |
| plugin | 10 | 12.22 | 72.49 | 15.93 | 20 / 20 / 20 | yes |

The second run adds an empty `.oxlintrc.json` to each project except the plugin project. Both runs use the same explicit rule and module in that project. Bun can differ even with a shared configuration. See the [raw samples, hashes and match flags](lint-samples.json).

## Optional rules

Each project has 100 generated TypeScript or TSX files and its own explicit rules in `.oxlintrc.json`. The default correctness category is disabled. The workloads exercise diagnostics with no edits. The samples include the configs. Each case repeats a short example, so these numbers measure CLI latency on these projects only.

| Scope | Files | Lumen ms | Oxlint ms | Bun ms | Diagnostics L / O / B | Oxlint matches | Bun matches |
|---|---:|---:|---:|---:|---:|:---:|:---:|
| import | 100 | 5.15 | 36.95 | 10.51 | 1000 / 1000 / 1000 | yes | yes |
| node | 100 | 5.01 | 35.84 | 10.76 | 400 / 400 / 400 | yes | yes |
| promise | 100 | 4.88 | 35.98 | 10.28 | 300 / 300 / 200 | yes | no |
| jest | 100 | 4.72 | 35.41 | 10.18 | 400 / 400 / 400 | yes | yes |
| react_perf | 100 | 5.00 | 35.29 | 10.43 | 400 / 400 / 400 | yes | yes |
| nextjs | 100 | 5.09 | 36.07 | 10.60 | 400 / 400 / 400 | yes | yes |
| vitest | 100 | 4.96 | 35.38 | 10.37 | 400 / 400 / 400 | yes | yes |

## Coverage and limitations

Lumen matched Oxlint on all 12 workloads in both runs. The 1,170 normalized diagnostics per suite include at least one finding for every one of the 96 default non-type-aware rule IDs. This is a finite regression suite with examples used during development. The generated inputs repeat simple structures, and the two real-source cases come from Lumen itself. This evidence does not establish full semantic compatibility, equivalent analysis depth or general performance superiority.

The workloads cover a single JS function, 100 small files, 1,000 JS files, one large JS file with 3,500 functions, 1,000 TS files, 256 TSX files, 900 repeated findings, default-rule examples, flow and TypeScript examples, Lumen's Node support modules, its web modules and scripts, and 10 files with a local identifier plugin. The plugin timing includes loading and running the plugin in Lumen's interpreter.

A separate untimed check used the published `eslint-plugin-no-only-tests@3.3.0` with the configuration in [the lint guide](../lint.md). Both tools reported `describe.only` and `test.only`, left `obj.only` alone and produced identical fixed file bytes. The external package is a test input only.

## Reproduction

Run from the repository root with the reference CLIs on PATH. The harness uses the Python standard library. The output files include normalized reports, individual timings and per-tool differences.

```sh
cargo build --offline --locked --no-default-features --release -p lumen-cli
python3 scripts/bench-lint.py --lumen target/release/lumen-cli --oxlint "$(command -v oxlint)" --bun "$(command -v bun)" --rounds 15 --out /tmp/lint-default.json
python3 scripts/bench-lint.py --lumen target/release/lumen-cli --oxlint "$(command -v oxlint)" --bun "$(command -v bun)" --rounds 15 --ox-config --out /tmp/lint-shared.json
python3 scripts/bench-lint.py --lumen target/release/lumen-cli --oxlint "$(command -v oxlint)" --bun "$(command -v bun)" --rounds 15 --optional --out /tmp/lint-optional.json
```
