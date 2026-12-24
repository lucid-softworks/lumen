#!/usr/bin/env python3
"""Compare literal upstream rule fixtures to a local Oxlint CLI.

The upstream checkout and reference binary are test inputs, never build
inputs. Only Rust string literals are read. Nothing in the checkout is run.
The report distinguishes unsupported rules, skipped inputs and mismatches.
"""
import argparse
import collections
import json
from pathlib import Path
import re
import subprocess
import tempfile

START = re.compile(r"\blet\s+(?:mut\s+)?(pass|fail|fix)\s*=\s*vec!\s*\[")
TOKEN = re.compile(
    r'(?P<space>\s+|//[^\n]*|/\*.*?\*/)'
    r'|(?P<raw>r(?P<hash>#{0,16})".*?"(?P=hash))'
    r'|(?P<quoted>"(?:\\.|[^"\\])*")|[a-zA-Z_]\w*|.', re.S)
CLOSE = {"(": ")", "[": "]", "{": "}"}


def literal(token):
    if token.startswith("r"):
        n = token.index('"')
        return token[n + 1:-n]
    if token.startswith('"'):
        # JSON and Rust share these string escapes. Skip Rust-only escapes.
        return json.loads(token.replace("\n", "\\n").replace("\t", "\\t"))
    raise ValueError("dynamic source")


def cases(path):
    text = path.read_text()
    for vec in START.finditer(text):
        stack, item = [], []
        for tok in TOKEN.finditer(text, vec.end()):
            if tok.lastgroup == "space":
                continue
            t = tok.group()
            if not stack and t in (",", "]"):
                if item:
                    src = None
                    kind = vec[1]
                    try:
                        if item[0] == "(" and item[-1] == ")":
                            item = item[1:-1]
                        code = literal(item[0])
                        rest = item[1:]
                        if kind == "fix":
                            if not rest or rest[0] != ",":
                                raise ValueError("dynamic fix")
                            literal(rest[1])
                            rest = rest[2:]
                        if all(s in (",", "None") for s in rest):
                            src = code
                    except (IndexError, ValueError):
                        pass
                    yield kind, src
                item = []
                if t == "]":
                    break
            else:
                if t in CLOSE:
                    stack.append(CLOSE[t])
                elif stack and t == stack[-1]:
                    stack.pop()
                item.append(t)


def run(command, cwd, key, fixing, files):
    scope = key.split("/")[0]
    plugins = [f"--{scope.replace('_', '-')}-plugin"] if scope not in (
        "eslint", "unicorn", "typescript", "oxc") else []
    args = [*command, *plugins, "-A", "all", "-D", key, "-f", "json"]
    if fixing:
        args.append("--fix")
    result = subprocess.run([*args, "src"], cwd=cwd, capture_output=True, timeout=90)
    if result.returncode not in (0, 1):
        raise ValueError(f"exit {result.returncode} " + result.stderr.decode(errors="replace")[:200])
    report = json.loads(result.stdout)
    if report["number_of_rules"] != 1:
        raise ValueError(f"{key} expected one active rule, got {report['number_of_rules']}")
    if report["number_of_files"] != len(files):
        raise ValueError("file count mismatch")
    rows = collections.defaultdict(list)
    for d in report["diagnostics"]:
        spans = tuple((s["span"]["offset"], s["span"]["length"],
                       s["span"]["line"], s["span"]["column"]) for s in d["labels"])
        rows[Path(d["filename"]).name].append(
            (d.get("code", ""), d["severity"], d["message"], spans))
    return {f: (sorted(rows[f]), (cwd / "src" / f).read_bytes() if fixing else None) for f in files}


def compare(rule_root, key, commands, examples):
    scope, name = key.split("/")
    root = rule_root / scope / name.replace("-", "_")
    sources = root.rglob("*.rs") if root.is_dir() else [root.with_suffix(".rs")]
    stats = collections.Counter()
    ext = "ts" if scope == "typescript" else "jsx" if scope in ("react", "jsx_a11y") else "js"
    if name in ("no-delete-var", "no-with", "no-nonoctal-decimal-escape"):
        ext = "cjs"
    groups = {False: {}, True: {}}
    for path in sorted(sources):
        if not path.is_file():
            continue
        for kind, source in cases(path):
            if source is None:
                stats["skipped_dynamic_or_configured"] += 1
            else:
                group = groups[kind == "fix"]
                group[f"case{len(group)}.{ext}"] = source
    for fixing, files in groups.items():
        if not files:
            continue
        with tempfile.TemporaryDirectory() as work:
            cwd = Path(work)
            (cwd / "src").mkdir()
            reports = []
            try:
                for command in commands:
                    for filename, code in files.items():
                        (cwd / "src" / filename).write_text(code)
                    reports.append(run(command, cwd, key, fixing, files))
            except (ValueError, KeyError, subprocess.TimeoutExpired) as exc:
                stats["failed_to_run"] += len(files)
                examples.append(dict(rule=key, error=str(exc)))
                continue
            for filename, code in files.items():
                reference, actual = (r[filename] for r in reports)
                wanted = f"{scope}({name})"
                if any(r[0] != wanted for r in reference[0]):
                    stats["skipped_reference_parse_or_other"] += 1
                    continue
                label = "fix" if fixing else "diagnostic"
                if reference == actual:
                    stats[label + "_equal"] += 1
                else:
                    stats[label + "_different"] += 1
                    if sum(e["rule"] == key for e in examples) < 8:
                        examples.append(dict(rule=key, source=code, kind=label,
                                             expected=reference[0], actual=actual[0],
                                             same_bytes=reference[1] == actual[1]))
    return dict(stats)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("oxc", "oxlint", "lumen", "out"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--rule", action="append", help="Limit to a specific scope/rule")
    args = parser.parse_args()
    root = args.oxc / "crates/oxc_linter/src/rules"
    if not root.is_dir():
        parser.error("Expected an Oxc source checkout with oxc_linter")
    commands = [[str(args.oxlint.absolute())], [str(args.lumen.absolute()), "lint"]]
    registry = json.loads(subprocess.check_output([*commands[0], "--rules", "-f", "json"]))
    available = set(subprocess.check_output([*commands[1], "--rules"], text=True).splitlines())
    keys = {r["scope"] + "/" + r["value"] for r in registry}
    target = keys & available
    if args.rule:
        target &= set(args.rule)
    report = dict(registered=len(keys), missing=sorted(keys - available),
                  oxlint=subprocess.check_output([*commands[0], "--version"], text=True).strip(),
                  lumen=subprocess.check_output([commands[1][0], "--version"], text=True).strip(),
                  additional=sorted(available - keys), tested={}, examples=[])
    total = collections.Counter()
    for key in sorted(target):
        row = compare(root, key, commands, report["examples"])
        report["tested"][key] = row
        total.update(row)
    report["totals"] = dict(total)
    args.out.write_text(json.dumps(report, indent=2) + "\n")
    print(f"{len(keys & available)}/{len(keys)} rule IDs present, "
          f"{len(keys - available)} missing, {len(target)} inspected")
    print(dict(total))
    # Even a successful run covers only extracted vectors, never the entire native suite.
    if (keys != target or any(not v for v in report["tested"].values())
            or any(not k.endswith("_equal") for k in total)):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
