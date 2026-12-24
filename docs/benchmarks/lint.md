# Lint CLI benchmarks

Measured on an Apple M5 Pro running macOS 27.2.1 on ARM64. The release build uses rustc 1.100.0 and Lumen 0.1.13 with default Cargo features disabled. Reference commands use the published Oxlint 1.99.0 launcher under Node 26.13.1 and Bun 1.5.0. No external runtime is needed to run Lumen.

Each cell is the median of 15 fresh processes after one warm-up per tool and workload. The harness rotates launch order, captures JSON and includes startup, file discovery, checking and reporting. Filesystem caches are warm. Oxlint's npm launcher starts Node, so startup costs can dominate these small projects. These are CLI measurements. They do not measure isolated parser throughput, sustained service performance or native x64 speed.

The harness verifies file counts and stable output on every run. Matching Oxlint requires the same exit status and multiset of filenames, rule IDs, severity, messages and all diagnostic span positions and lengths. It ignores order, help, URLs and label text. For Bun's native JSON schema it checks exit status, file, rule ID, severity and the first line and column. The Oxlint schema uses the stricter comparison for all tools. A mismatched row gives no comparative speed result for that tool, even if diagnostic counts agree.

## Default projects

| Workload | Files | Lumen ms | Oxlint ms | Bun ms | Diagnostics L / O / B | Bun matches |
|---|---:|---:|---:|---:|---:|:---:|
| single | 1 | 3.74 | 33.79 | 8.26 | 0 / 0 / 0 | yes |
| small-js | 100 | 5.02 | 36.04 | 11.05 | 0 / 0 / 0 | yes |
| many-js | 1000 | 11.51 | 41.57 | 19.17 | 0 / 0 / 0 | yes |
| large-js | 1 | 9.13 | 38.45 | 12.70 | 0 / 0 / 0 | yes |
| many-ts | 1000 | 10.47 | 41.45 | 19.41 | 0 / 0 / 0 | yes |
| components | 256 | 5.52 | 36.10 | 12.33 | 0 / 0 / 0 | yes |
| diagnostics | 100 | 5.25 | 36.29 | 11.01 | 900 / 900 / 900 | no |
| defaults | 13 | 4.35 | 36.39 | 10.34 | 108 / 108 / 90 | no |
| flow | 2 | 3.74 | 34.22 | 8.63 | 48 / 48 / 23 | no |
| runtime | 49 | 9.27 | 37.86 | 12.30 | 75 / 75 / 547 | no |
| web | 65 | 6.34 | 37.09 | 10.93 | 19 / 19 / 105 | no |
| plugin | 10 | 12.01 | 71.46 | 15.49 | 20 / 20 / 20 | yes |

## Shared Oxlint configuration

| Workload | Files | Lumen ms | Oxlint ms | Bun ms | Diagnostics L / O / B | Bun matches |
|---|---:|---:|---:|---:|---:|:---:|
| single | 1 | 3.66 | 34.19 | 8.23 | 0 / 0 / 0 | yes |
| small-js | 100 | 4.89 | 36.50 | 10.63 | 0 / 0 / 0 | yes |
| many-js | 1000 | 11.16 | 40.83 | 18.00 | 0 / 0 / 0 | yes |
| large-js | 1 | 9.07 | 38.17 | 11.50 | 0 / 0 / 0 | yes |
| many-ts | 1000 | 10.45 | 41.73 | 18.24 | 0 / 0 / 0 | yes |
| components | 256 | 5.76 | 35.93 | 11.62 | 0 / 0 / 0 | yes |
| diagnostics | 100 | 5.29 | 35.97 | 11.02 | 900 / 900 / 900 | yes |
| defaults | 13 | 4.49 | 35.95 | 9.49 | 108 / 108 / 110 | no |
| flow | 2 | 3.81 | 34.11 | 8.85 | 48 / 48 / 59 | no |
| runtime | 49 | 9.27 | 38.52 | 11.59 | 75 / 75 / 75 | no |
| web | 65 | 6.02 | 37.29 | 10.89 | 19 / 19 / 20 | no |
| plugin | 10 | 12.09 | 72.09 | 15.50 | 20 / 20 / 20 | yes |

The second run adds an empty `.oxlintrc.json` to each project except the plugin project. Both runs use the same explicit rule and module in that project. Bun can differ even with a shared configuration. See the [raw samples, hashes and match flags](lint-samples.json).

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
```
