# Lint CLI benchmarks

Measured on an Apple M5 Pro running macOS 27.2.1 on ARM64. The release build uses rustc 1.100.0 and Lumen 0.1.13 with default Cargo features disabled. Reference commands use the published Oxlint 1.99.0 launcher under Node 26.13.1 and Bun 1.5.0. No external runtime is needed to run Lumen.

Each cell is the median of 15 fresh processes after one warm-up per tool and workload. The harness rotates launch order, captures JSON and includes startup, file discovery, checking and reporting. Filesystem caches are warm. Oxlint's npm launcher starts Node, so startup costs can dominate these small projects. These are CLI measurements. They do not measure isolated parser throughput, sustained service performance or native x64 speed.

The harness verifies file counts and stable output on every run. Matching Oxlint requires the same exit status and multiset of filenames, rule IDs, severity, messages and all diagnostic span positions and lengths. It ignores order, help, URLs and label text. For Bun's native JSON schema it checks exit status, file, rule ID, severity and the first line and column. The Oxlint schema uses the stricter comparison for all tools. A mismatched row gives no comparative speed result for that tool, even if diagnostic counts agree.

## Default projects

| Workload | Files | Lumen ms | Oxlint ms | Bun ms | Diagnostics L / O / B | Bun matches |
|---|---:|---:|---:|---:|---:|:---:|
| single | 1 | 4.02 | 35.49 | 9.22 | 0 / 0 / 0 | yes |
| small-js | 100 | 5.37 | 36.50 | 11.78 | 0 / 0 / 0 | yes |
| many-js | 1000 | 11.91 | 42.01 | 19.93 | 0 / 0 / 0 | yes |
| large-js | 1 | 9.39 | 39.25 | 13.66 | 0 / 0 / 0 | yes |
| many-ts | 1000 | 11.03 | 43.31 | 20.52 | 0 / 0 / 0 | yes |
| components | 256 | 6.14 | 38.03 | 13.22 | 0 / 0 / 0 | yes |
| diagnostics | 100 | 5.66 | 38.25 | 12.54 | 900 / 900 / 900 | no |
| defaults | 13 | 4.90 | 36.65 | 11.17 | 108 / 108 / 90 | no |
| flow | 2 | 4.14 | 35.43 | 9.89 | 48 / 48 / 23 | no |
| runtime | 49 | 10.05 | 39.79 | 13.93 | 75 / 75 / 547 | no |
| web | 65 | 6.57 | 38.11 | 12.56 | 19 / 19 / 105 | no |
| plugin | 10 | 12.38 | 73.41 | 16.57 | 20 / 20 / 20 | yes |

## Shared Oxlint configuration

| Workload | Files | Lumen ms | Oxlint ms | Bun ms | Diagnostics L / O / B | Bun matches |
|---|---:|---:|---:|---:|---:|:---:|
| single | 1 | 4.09 | 35.47 | 9.20 | 0 / 0 / 0 | yes |
| small-js | 100 | 5.03 | 35.99 | 11.16 | 0 / 0 / 0 | yes |
| many-js | 1000 | 11.87 | 42.20 | 19.25 | 0 / 0 / 0 | yes |
| large-js | 1 | 9.86 | 40.52 | 12.86 | 0 / 0 / 0 | yes |
| many-ts | 1000 | 10.64 | 42.63 | 18.95 | 0 / 0 / 0 | yes |
| components | 256 | 6.20 | 38.19 | 13.03 | 0 / 0 / 0 | yes |
| diagnostics | 100 | 5.70 | 38.55 | 12.59 | 900 / 900 / 900 | yes |
| defaults | 13 | 4.55 | 35.99 | 10.30 | 108 / 108 / 110 | no |
| flow | 2 | 4.20 | 35.00 | 9.87 | 48 / 48 / 59 | no |
| runtime | 49 | 9.69 | 39.85 | 12.76 | 75 / 75 / 75 | no |
| web | 65 | 6.56 | 37.67 | 11.75 | 19 / 19 / 20 | no |
| plugin | 10 | 12.41 | 73.88 | 16.75 | 20 / 20 / 20 | yes |

The second run adds an empty `.oxlintrc.json` to each project except the plugin project. Both runs use the same explicit rule and module in that project. Bun can differ even with a shared configuration. See the [raw samples, hashes and match flags](lint-samples.json).

## Optional rules

Each project has 100 generated TypeScript files and its own explicit rules in `.oxlintrc.json`. The default correctness category is disabled. The workloads exercise diagnostics with no edits. The samples include the configs. Each case repeats a short example, so these numbers measure CLI latency on these projects only.

| Scope | Files | Lumen ms | Oxlint ms | Bun ms | Diagnostics L / O / B | Oxlint matches | Bun matches |
|---|---:|---:|---:|---:|---:|:---:|:---:|
| import | 100 | 5.95 | 39.93 | 12.15 | 1000 / 1000 / 1000 | yes | yes |
| node | 100 | 5.18 | 37.23 | 11.10 | 400 / 400 / 400 | yes | yes |
| promise | 100 | 5.27 | 37.55 | 11.05 | 300 / 300 / 200 | yes | no |
| jest | 100 | 5.59 | 38.65 | 11.97 | 400 / 400 / 400 | yes | yes |
| vitest | 100 | 5.34 | 37.40 | 11.46 | 400 / 400 / 400 | yes | yes |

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
