# Lint CLI benchmarks

Measured on an Apple M5 Pro running macOS 27.2.1 on ARM64. The release build uses rustc 1.100.0 and Lumen 0.1.13 with default Cargo features disabled. Reference commands use the published Oxlint 1.99.0 launcher under Node 26.13.1 and Bun 1.5.0. No external runtime is needed to run Lumen.

Each cell is the median of 15 fresh processes after one warm-up per tool and workload. The harness rotates launch order, captures JSON and includes startup, file discovery, checking and reporting. Filesystem caches are warm. Oxlint's npm launcher starts Node, so startup costs can dominate these small projects. These are CLI measurements. They do not measure isolated parser throughput, sustained service performance or native x64 speed.

The harness verifies file counts and stable output on every run. Matching Oxlint requires the same exit status and multiset of filenames, rule IDs, severity, messages and all diagnostic span positions and lengths. It ignores order, help, URLs and label text. For Bun's native JSON schema it checks exit status, file, rule ID, severity and the first line and column. The Oxlint schema uses the stricter comparison for all tools. A mismatched row gives no comparative speed result for that tool, even if diagnostic counts agree.

## Default projects

| Workload | Files | Lumen ms | Oxlint ms | Bun ms | Diagnostics L / O / B | Bun matches |
|---|---:|---:|---:|---:|---:|:---:|
| single | 1 | 4.05 | 36.05 | 8.92 | 0 / 0 / 0 | yes |
| small-js | 100 | 4.88 | 36.41 | 11.06 | 0 / 0 / 0 | yes |
| many-js | 1000 | 11.97 | 43.80 | 20.36 | 0 / 0 / 0 | yes |
| large-js | 1 | 9.29 | 38.66 | 12.82 | 0 / 0 / 0 | yes |
| many-ts | 1000 | 10.29 | 41.21 | 19.07 | 0 / 0 / 0 | yes |
| components | 256 | 5.92 | 37.44 | 12.90 | 0 / 0 / 0 | yes |
| diagnostics | 100 | 5.24 | 37.10 | 11.49 | 900 / 900 / 900 | no |
| defaults | 13 | 4.15 | 36.02 | 10.09 | 108 / 108 / 90 | no |
| flow | 2 | 3.86 | 34.88 | 8.94 | 48 / 48 / 23 | no |
| runtime | 49 | 9.53 | 40.28 | 13.11 | 75 / 75 / 547 | no |
| web | 65 | 6.22 | 37.18 | 11.30 | 19 / 19 / 105 | no |
| plugin | 10 | 12.35 | 72.16 | 15.46 | 20 / 20 / 20 | yes |

## Shared Oxlint configuration

| Workload | Files | Lumen ms | Oxlint ms | Bun ms | Diagnostics L / O / B | Bun matches |
|---|---:|---:|---:|---:|---:|:---:|
| single | 1 | 4.55 | 37.84 | 10.03 | 0 / 0 / 0 | yes |
| small-js | 100 | 5.12 | 38.00 | 11.22 | 0 / 0 / 0 | yes |
| many-js | 1000 | 12.06 | 43.79 | 19.45 | 0 / 0 / 0 | yes |
| large-js | 1 | 10.00 | 42.21 | 13.19 | 0 / 0 / 0 | yes |
| many-ts | 1000 | 10.43 | 42.11 | 17.95 | 0 / 0 / 0 | yes |
| components | 256 | 5.82 | 37.34 | 12.62 | 0 / 0 / 0 | yes |
| diagnostics | 100 | 5.37 | 37.75 | 11.77 | 900 / 900 / 900 | yes |
| defaults | 13 | 4.28 | 36.13 | 9.66 | 108 / 108 / 110 | no |
| flow | 2 | 4.01 | 34.56 | 9.03 | 48 / 48 / 59 | no |
| runtime | 49 | 9.50 | 39.43 | 12.57 | 75 / 75 / 75 | no |
| web | 65 | 6.45 | 38.83 | 11.53 | 19 / 19 / 20 | no |
| plugin | 10 | 13.08 | 77.33 | 16.89 | 20 / 20 / 20 | yes |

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
