# Oxlint compatibility check

**Incomplete.** Of 889 Oxlint 1.99.0 rule IDs, 300 are present and 589 are missing. This compares the command against the [oxlint_v1.99.0 release tag](https://github.com/oxc-project/oxc/tree/e1be2edae9940eec6a257c6ba3b77bc958c16376/crates/oxc_linter/src/rules). Presence means a check exists, with no assertion of identical behavior.

The harness found 15,158 matching and 3,150 different outputs in 18,308 comparable cases. It skipped 312 inputs and had 570 cases in batches that could not be compared. Unsupported rules and skipped cases receive no credit. The [machine-readable report](lint-compat.json) lists missing rule IDs and per-rule totals.

| Scope | Rule IDs present | Missing | Matches | Differences | Skipped | Run errors |
|---|---:|---:|---:|---:|---:|---:|
| eslint | 117 | 70 | 8480 | 2345 | 243 | 555 |
| import | 24 | 9 | 1013 | 6 | 9 | 0 |
| jest | 17 | 49 | 686 | 1 | 19 | 0 |
| jsdoc | 0 | 27 | 0 | 0 | 0 | 0 |
| jsx_a11y | 0 | 36 | 0 | 0 | 0 | 0 |
| nextjs | 21 | 0 | 172 | 0 | 0 | 0 |
| node | 11 | 0 | 333 | 0 | 0 | 0 |
| oxc | 22 | 5 | 576 | 246 | 0 | 0 |
| promise | 16 | 0 | 645 | 0 | 0 | 0 |
| react | 2 | 83 | 46 | 40 | 5 | 15 |
| react_perf | 4 | 0 | 109 | 0 | 0 | 0 |
| typescript | 28 | 85 | 1210 | 0 | 13 | 0 |
| unicorn | 13 | 125 | 763 | 511 | 0 | 0 |
| vitest | 25 | 54 | 1125 | 1 | 23 | 0 |
| vue | 0 | 46 | 0 | 0 | 0 | 0 |

## Literal expectations

As a separate check on the same extracted inputs, the harness compares Lumen against the upstream vector labels and literal expected edits. A pass case expects no findings. A fail case expects at least one finding from the requested rule and no other diagnostic codes. For fix cases the harness reruns Lumen on a fresh temporary copy at the declared fix level when the reader recognizes it, otherwise with `--fix-dangerously`, and compares bytes. A match here does not verify diagnostic snapshots. These checks include inputs with an Oxlint CLI parse error when Lumen could run, and exclude batches that failed to run.

| Vector | Expectation met | Different |
|---|---:|---:|
| Pass | 7,831 | 288 |
| Fail | 5,791 | 1,925 |
| Fix | 1,582 | 993 |

The published Oxlint CLI disagreed with the pass or fail label in 27 cases. See `reference_label_conflicts` in the JSON report for counts by rule.

Additional fix attempts that failed to run total 0.

## How to reproduce

Use an Oxc checkout at the release tag above and the published Oxlint 1.99.0 CLI. Both are reference inputs only. From the Lumen repository root run

```sh
cargo build --offline --locked --no-default-features --release -p lumen-cli
python3 scripts/check-lint-compat.py --lumen target/release/lumen-cli --oxlint "$(command -v oxlint)" --oxc ../oxc --out /tmp/compat.json
```

The check exits with 1 when it encounters missing rules, differences or skipped cases. Add `--rule eslint/no-debugger` to investigate one rule. The local report includes examples of mismatches. The committed summary omits upstream source snippets.

The harness extracts literal strings in Rust `pass`, `fail` and `fix` vectors and writes isolated temporary inputs. It runs each tool with one rule active and compares rule ID, message, severity and span locations. Fix cases also compare the final bytes after ordinary `--fix`. That mode does not request suggestions or dangerous edits. For example, two tools leaving a suggestion untouched can agree in this comparison. Each CLI comparison runs both tools on the same input. These counts do not represent the upstream Rust test suite passing.

The reader handles static JSON rule options, globals and env in isolated project configs. This includes literal JSON returned by simple zero-argument helpers, static array literals in Rust vec! syntax and Unicode scalar escapes. It never executes upstream Rust code. It skips dynamic fixtures, tuples with several alternative suggestions and other project settings and cannot discover inputs generated outside those vectors. It uses the upstream tester’s TSX default or an unambiguous file extension override in the enclosing test. Jest and Vitest cases use test filenames. For supported literal fixture paths the harness recreates a project-relative suffix in an isolated case directory. Cases with reference parse errors or extraneous diagnostics are excluded. This test does not cover every parser option, diagnostic help, configuration hierarchy, plugin interface or type-aware service. The [timing suite](lint.md) is a separate, smaller set of CLI workloads.
