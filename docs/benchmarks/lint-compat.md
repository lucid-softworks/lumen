# Oxlint compatibility check

**Incomplete.** Of 889 Oxlint 1.99.0 rule IDs, 149 are present and 740 are missing. This compares the command against the [Oxc 1.99.0 source checkout](https://github.com/oxc-project/oxc/tree/38bae28997efb0ef6d2ff05526a43d10428213e3/crates/oxc_linter/src/rules). Presence means a check exists, with no assertion of identical behavior.

The harness found 6,598 matching and 3,329 different outputs in 9,927 comparable cases. It skipped 3,427 inputs and had 0 cases in batches that could not be compared. Unsupported rules and skipped cases receive no credit. The [machine-readable report](lint-compat.json) lists missing rule IDs and per-rule totals.

| Scope | Rule IDs present | Missing | Matches | Differences | Skipped | Run errors |
|---|---:|---:|---:|---:|---:|---:|
| eslint | 103 | 84 | 5006 | 2365 | 3142 | 0 |
| import | 0 | 33 | 0 | 0 | 0 | 0 |
| jest | 2 | 64 | 77 | 7 | 3 | 0 |
| jsdoc | 0 | 27 | 0 | 0 | 0 | 0 |
| jsx_a11y | 0 | 36 | 0 | 0 | 0 | 0 |
| nextjs | 0 | 21 | 0 | 0 | 0 | 0 |
| node | 0 | 11 | 0 | 0 | 0 | 0 |
| oxc | 14 | 13 | 324 | 217 | 15 | 0 |
| promise | 0 | 16 | 0 | 0 | 0 | 0 |
| react | 2 | 83 | 43 | 40 | 23 | 0 |
| react_perf | 0 | 4 | 0 | 0 | 0 | 0 |
| typescript | 15 | 98 | 393 | 227 | 198 | 0 |
| unicorn | 13 | 125 | 755 | 473 | 46 | 0 |
| vitest | 0 | 79 | 0 | 0 | 0 | 0 |
| vue | 0 | 46 | 0 | 0 | 0 | 0 |

## How to reproduce

Use an Oxc checkout at the commit above and the published Oxlint 1.99.0 CLI. Both are reference inputs only. From the Lumen repository root run

```sh
cargo build --offline --locked --no-default-features --release -p lumen-cli
python3 scripts/check-lint-compat.py --lumen target/release/lumen-cli --oxlint "$(command -v oxlint)" --oxc ../oxc --out /tmp/compat.json
```

The check exits with 1 when it encounters missing rules, differences or skipped cases. Add `--rule eslint/no-debugger` to investigate one rule. The local report includes examples of mismatches. The committed summary omits upstream source snippets.

The harness extracts literal strings in Rust `pass`, `fail` and `fix` vectors and writes isolated temporary inputs. It runs each tool with one rule active and compares rule ID, message, severity and span locations. Fix cases also compare the final bytes after ordinary `--fix`. That mode does not request suggestions or dangerous edits. For example, two tools leaving a suggestion untouched can agree in this comparison. All tests are against the reference CLI on the same extracted input. These counts do not represent the upstream Rust test suite passing.

The reader skips dynamic fixtures and nontrivial configuration, and cannot discover fixtures generated outside those vectors. Language extensions are chosen per rule family. Cases with reference parse errors or extraneous diagnostics are excluded. This test does not cover every parser option, diagnostic help, configuration hierarchy, plugin interface or type-aware service. The [timing suite](lint.md) is a separate, smaller set of CLI workloads.
