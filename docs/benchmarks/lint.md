# Lint CLI benchmarks

Measured on an Apple M5 Pro running macOS 27.2.1 on ARM64. The release build uses rustc 1.100.0 and Lumen 0.1.13 with default Cargo features disabled. Reference commands use the published Oxlint 1.99.0 launcher under Node 26.13.1 and Bun 1.5.0. No external runtime is needed to run Lumen.

Each cell is the median of 15 fresh processes after one warm-up per tool and workload. The harness rotates launch order, captures JSON and includes startup, file discovery, checking and reporting. Filesystem caches are warm. Oxlint's npm launcher starts Node, so startup costs can dominate these small projects. These are CLI measurements. They do not measure isolated parser throughput, sustained service performance or native x64 speed.

The harness verifies file counts and stable output on every run. Matching Oxlint requires the same exit status and multiset of filenames, rule IDs, severity, messages and all diagnostic span positions and lengths. It ignores order, help, URLs and label text. For Bun's native JSON schema it checks exit status, file, rule ID, severity and the first line and column. The Oxlint schema uses the stricter comparison for all tools. A mismatched row gives no comparative speed result for that tool, even if diagnostic counts agree.

## Default projects

| Workload | Files | Lumen ms | Oxlint ms | Bun ms | Diagnostics L / O / B | Bun matches |
|---|---:|---:|---:|---:|---:|:---:|
| single | 1 | 3.96 | 35.39 | 8.89 | 0 / 0 / 0 | yes |
| small-js | 100 | 5.11 | 36.36 | 11.82 | 0 / 0 / 0 | yes |
| many-js | 1000 | 11.91 | 42.55 | 20.14 | 0 / 0 / 0 | yes |
| large-js | 1 | 9.74 | 40.06 | 13.50 | 0 / 0 / 0 | yes |
| many-ts | 1000 | 10.71 | 42.35 | 19.61 | 0 / 0 / 0 | yes |
| components | 256 | 6.02 | 38.48 | 13.16 | 0 / 0 / 0 | yes |
| diagnostics | 100 | 5.61 | 37.87 | 12.09 | 900 / 900 / 900 | no |
| defaults | 13 | 4.41 | 36.44 | 10.69 | 108 / 108 / 90 | no |
| flow | 2 | 4.13 | 35.23 | 9.43 | 48 / 48 / 23 | no |
| runtime | 49 | 9.91 | 39.86 | 13.31 | 75 / 75 / 547 | no |
| web | 65 | 6.58 | 38.31 | 11.96 | 19 / 19 / 105 | no |
| plugin | 10 | 12.57 | 74.46 | 16.23 | 20 / 20 / 20 | yes |

## Shared Oxlint configuration

| Workload | Files | Lumen ms | Oxlint ms | Bun ms | Diagnostics L / O / B | Bun matches |
|---|---:|---:|---:|---:|---:|:---:|
| single | 1 | 4.05 | 36.70 | 9.00 | 0 / 0 / 0 | yes |
| small-js | 100 | 5.20 | 37.09 | 10.75 | 0 / 0 / 0 | yes |
| many-js | 1000 | 11.69 | 42.34 | 18.81 | 0 / 0 / 0 | yes |
| large-js | 1 | 9.91 | 40.03 | 12.63 | 0 / 0 / 0 | yes |
| many-ts | 1000 | 10.74 | 41.87 | 18.80 | 0 / 0 / 0 | yes |
| components | 256 | 6.29 | 39.23 | 13.01 | 0 / 0 / 0 | yes |
| diagnostics | 100 | 5.85 | 38.46 | 12.20 | 900 / 900 / 900 | yes |
| defaults | 13 | 4.68 | 36.95 | 10.08 | 108 / 108 / 110 | no |
| flow | 2 | 4.22 | 34.77 | 9.65 | 48 / 48 / 59 | no |
| runtime | 49 | 9.80 | 41.05 | 12.59 | 75 / 75 / 75 | no |
| web | 65 | 6.32 | 36.69 | 10.97 | 19 / 19 / 20 | no |
| plugin | 10 | 12.55 | 73.90 | 16.25 | 20 / 20 / 20 | yes |

The second run adds an empty `.oxlintrc.json` to each project except the plugin project. Both runs use the same explicit rule and module in that project. Bun can differ even with a shared configuration. See the [raw samples, hashes and match flags](lint-samples.json).

## Optional rules

Each project has 100 generated TypeScript or TSX files and its own explicit rules in `.oxlintrc.json`. The default correctness category is disabled. The workloads exercise diagnostics with no edits. The samples include the configs. Each case repeats a short example, so these numbers measure CLI latency on these projects only.

| Scope | Files | Lumen ms | Oxlint ms | Bun ms | Diagnostics L / O / B | Oxlint matches | Bun matches |
|---|---:|---:|---:|---:|---:|:---:|:---:|
| import | 100 | 5.41 | 38.07 | 10.74 | 1000 / 1000 / 1000 | yes | yes |
| node | 100 | 4.85 | 35.78 | 10.21 | 400 / 400 / 400 | yes | yes |
| promise | 100 | 5.13 | 36.11 | 10.53 | 300 / 300 / 200 | yes | no |
| jest | 100 | 5.12 | 36.69 | 10.47 | 400 / 400 / 400 | yes | yes |
| react_perf | 100 | 4.95 | 35.82 | 10.57 | 400 / 400 / 400 | yes | yes |
| nextjs | 100 | 4.95 | 36.41 | 10.78 | 400 / 400 / 400 | yes | yes |
| typescript | 100 | 5.40 | 37.71 | 11.06 | 500 / 500 / 500 | yes | yes |
| vitest | 100 | 5.06 | 36.18 | 10.56 | 400 / 400 / 400 | yes | yes |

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
