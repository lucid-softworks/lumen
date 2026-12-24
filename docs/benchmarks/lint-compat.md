# Oxlint compatibility check

**Incomplete.** Of 889 Oxlint 1.99.0 rule IDs, 224 are present and 665 are missing. This compares the command against the [Oxc 1.99.0 source checkout](https://github.com/oxc-project/oxc/tree/38bae28997efb0ef6d2ff05526a43d10428213e3/crates/oxc_linter/src/rules). Presence means a check exists, with no assertion of identical behavior.

The harness found 11,281 matching and 3,689 different outputs in 14,970 comparable cases. It skipped 380 inputs and had 1,174 cases in batches that could not be compared. Unsupported rules and skipped cases receive no credit. The [machine-readable report](lint-compat.json) lists missing rule IDs and per-rule totals.

| Scope | Rule IDs present | Missing | Matches | Differences | Skipped | Run errors |
|---|---:|---:|---:|---:|---:|---:|
| eslint | 103 | 84 | 6708 | 2646 | 309 | 1008 |
| import | 0 | 33 | 0 | 0 | 0 | 0 |
| jest | 17 | 49 | 686 | 1 | 19 | 0 |
| jsdoc | 0 | 27 | 0 | 0 | 0 | 0 |
| jsx_a11y | 0 | 36 | 0 | 0 | 0 | 0 |
| nextjs | 0 | 21 | 0 | 0 | 0 | 0 |
| node | 11 | 0 | 333 | 0 | 0 | 0 |
| oxc | 22 | 5 | 576 | 244 | 2 | 0 |
| promise | 16 | 0 | 645 | 0 | 0 | 0 |
| react | 2 | 83 | 46 | 40 | 5 | 15 |
| react_perf | 0 | 4 | 0 | 0 | 0 | 0 |
| typescript | 15 | 98 | 399 | 255 | 13 | 151 |
| unicorn | 13 | 125 | 763 | 502 | 9 | 0 |
| vitest | 25 | 54 | 1125 | 1 | 23 | 0 |
| vue | 0 | 46 | 0 | 0 | 0 | 0 |

## Literal expectations

As a separate check on the same extracted inputs, the harness compares Lumen against the upstream vector labels and literal expected edits. A pass case expects no findings. A fail case expects at least one finding from the requested rule and no other diagnostic codes. For fix cases the harness reruns Lumen on a fresh temporary copy at the declared fix level when the reader recognizes it, otherwise with `--fix-dangerously`, and compares bytes. A match here does not verify diagnostic snapshots. These checks include inputs with an Oxlint CLI parse error when Lumen could run, and exclude batches that failed to run.

| Vector | Expectation met | Different |
|---|---:|---:|
| Pass | 6,244 | 347 |
| Fail | 4,091 | 2,201 |
| Fix | 1,084 | 1,102 |

The published Oxlint CLI disagreed with the pass or fail label in 42 cases. See `reference_label_conflicts` in the JSON report for counts by rule.

Additional fix attempts that failed to run total 0.

## How to reproduce

Use an Oxc checkout at the commit above and the published Oxlint 1.99.0 CLI. Both are reference inputs only. From the Lumen repository root run

```sh
cargo build --offline --locked --no-default-features --release -p lumen-cli
python3 scripts/check-lint-compat.py --lumen target/release/lumen-cli --oxlint "$(command -v oxlint)" --oxc ../oxc --out /tmp/compat.json
```

The check exits with 1 when it encounters missing rules, differences or skipped cases. Add `--rule eslint/no-debugger` to investigate one rule. The local report includes examples of mismatches. The committed summary omits upstream source snippets.

The harness extracts literal strings in Rust `pass`, `fail` and `fix` vectors and writes isolated temporary inputs. It runs each tool with one rule active and compares rule ID, message, severity and span locations. Fix cases also compare the final bytes after ordinary `--fix`. That mode does not request suggestions or dangerous edits. For example, two tools leaving a suggestion untouched can agree in this comparison. All tests are against the reference CLI on the same extracted input. These counts do not represent the upstream Rust test suite passing.

The reader handles static JSON rule options, globals and env in isolated project configs. It skips dynamic fixtures and other project settings and cannot discover inputs generated outside those vectors. It uses the upstream tester’s TSX default or an unambiguous file extension override from the source file. Jest and Vitest cases use test filenames. Cases with reference parse errors or extraneous diagnostics are excluded. This test does not cover every parser option, diagnostic help, configuration hierarchy, plugin interface or type-aware service. The [timing suite](lint.md) is a separate, smaller set of CLI workloads.
