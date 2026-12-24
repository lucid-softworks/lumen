#!/usr/bin/env python3
"""Compare literal upstream rule fixtures to a local Oxlint CLI.

The upstream checkout and reference binary are test inputs, never build
inputs. Read literal fixtures and static JSON rule options only. Nothing in the checkout is run.
The report distinguishes unsupported rules, skipped inputs and mismatches.
"""
import argparse
import collections
import json
from pathlib import Path
import re
import subprocess
import tempfile

START = re.compile(
    r"\blet\s+(?:mut\s+)?(pass|fail|fix)(?:_jest|_vitest)?"
    r"(?:\s*:\s*Vec<[^;=]+>)?\s*=\s*vec!\s*\["
    r"|\b(pass|fail|fix)\.extend\(\s*(?:vec!\s*)?\[")
FIX_MODES = {
    "SafeFix": "--fix", "Fix": "--fix",
    "Suggestion": "--fix-suggestions", "SafeFixOrSuggestion": "--fix-suggestions",
    "DangerousFix": "--fix-dangerously", "DangerousSuggestion": "--fix-dangerously",
    "All": "--fix-dangerously",
}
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
        # Decode Rust Unicode escapes before passing common escapes to JSON.
        # An escaped backslash must remain literal.
        def scalar(match):
            if match[1] is None:
                return match[0]
            value = int(match[1], 16)
            if value > 0x10ffff or 0xd800 <= value <= 0xdfff:
                raise ValueError("invalid scalar")
            return json.dumps(chr(value))[1:-1]
        token = re.sub(r"\\\\|\\u\{([0-9a-fA-F]{1,6})\}", scalar, token)
        return json.loads(token.replace("\n", "\\n").replace("\t", "\\t"))
    raise ValueError("dynamic source")


# Some test modules wrap static JSON in a zero-argument Rust helper. Read
# only that single expression. No calls, macros or file paths are evaluated.
JSON_HELPER = re.compile(
    r"fn\s+(\w+)\s*\(\s*\)\s*->\s*Option<(?:serde_json::)?Value>\s*\{\s*"
    r"(Some\s*\(\s*(?:serde_json::)?json!\s*\([^;]*?\)\s*\))\s*\}")


def fixture_name(raw):
    # Reconstruct project-relative names in a fresh case directory. Never
    # access the literal path, including absolute macOS and Windows examples.
    parts = raw.replace("\\", "/").split("/")
    start = next((i for i, v in enumerate(parts) if v in ("pages", "app", "components")), len(parts)-1)
    suffix = parts[start:]
    if (len(suffix) > 10 or not re.fullmatch(r"[\w.-]+\.(?:[cm]?[jt]s|jsx|tsx)", suffix[-1])
            or not all(re.fullmatch(r"[\w-][\w.-]{0,80}", v) for v in suffix)):
        raise ValueError("unsupported fixture name")
    return "/".join(suffix)


def options(rest, helpers):
    """Allow literal rule arguments and environment settings only.

    Never evaluate Rust, follow fixture paths, or load JS plugins.
    """
    fields = []
    fixture = None
    pos = 0
    while pos < len(rest):
        if rest[pos] != ",":
            raise ValueError("unexpected fixture field")
        pos += 1
        if pos == len(rest):
            break
        if len(fields) == 2 and rest[pos] == "filename" and "filename" in helpers:
            end = pos + 1
            if rest[end:end + 4] == [".", "clone", "(", ")"]:
                end += 4
            rest = rest[:pos] + helpers["filename"] + rest[end:]
        if rest[pos] == "None":
            fields.append(None)
            pos += 1
            continue
        if rest[pos] in helpers and rest[pos + 1:pos + 3] == ["(", ")"]:
            rest = rest[:pos] + helpers[rest[pos]] + rest[pos + 3:]
        if rest[pos:pos + 2] != ["Some", "("]:
            raise ValueError("dynamic fixture")
        pos += 2
        if len(fields) == 2 and rest[pos:pos + 5] == ["PathBuf", ":", ":", "from", "("]:
            fixture = fixture_name(literal(rest[pos + 5]))
            pos += 6
            if rest[pos] == ",":
                pos += 1
            if rest[pos:pos + 2] != [")", ")"]:
                raise ValueError("dynamic path")
            pos += 2
            fields.append(None)
            continue
        if rest[pos:pos + 3] == ["serde_json", ":", ":"]:
            pos += 3
        if rest[pos:pos + 3] != ["json", "!", "("]:
            raise ValueError("dynamic JSON")
        pos += 3
        end = rest.index(")", pos)
        # vec![...] with literal elements encodes the same array as [...].
        for j in reversed(range(pos, end - 2)):
            if rest[j:j + 3] == ["vec", "!", "["]:
                del rest[j:j + 2]
                end -= 2
        tokens = [json.dumps(literal(v)) if v.startswith(('r"', 'r#', '"')) else v
                  for i, v in enumerate(rest[pos:end], pos)
                  if not (v == "," and rest[i + 1] in ("]", "}", ")"))]
        fields.append(json.loads("".join(tokens)))
        pos = end + 1
        if rest[pos] == ",":
            pos += 1
        if rest[pos] != ")":
            raise ValueError("expected end of options")
        pos += 1
    args, config, *extra = fields + [None, None]
    if (args is not None and not isinstance(args, list)) or any(x is not None for x in extra):
        raise ValueError("unsupported options")
    if config is not None and (not isinstance(config, dict) or set(config) - {"globals", "env"}):
        raise ValueError("unsupported project config")
    if fixture:
        config = {**(config or {}), "_fixture_path": fixture}
    return args or [], config or {}


def cases(path):
    text = path.read_text()
    helpers = {m[1]: [t.group() for t in TOKEN.finditer(m[2]) if t.lastgroup != "space"]
               for m in JSON_HELPER.finditer(text)}
    if path.parent.name == "nextjs":
        names = re.findall(r'let filename = (Some\(PathBuf::from\("[^"]+"\)\));', text)
        if len(names) == 1:
            helpers["filename"] = [t.group() for t in TOKEN.finditer(names[0]) if t.lastgroup != "space"]
    for vec in START.finditer(text):
        # A rule can contain separate tests for ordinary source and .d.ts.
        # Apply an explicit language override only to its own test function.
        start = text.rfind("#[test]", 0, vec.start())
        end = text.find("#[test]", vec.end())
        section = text[max(0, start):end if end != -1 else len(text)]
        extensions = set(re.findall(
            r'\.change_rule_path_extension\("\.?((?:d\.)?(?:[cm]?[jt]s|jsx|tsx))"\)', section))
        extension = extensions.pop() if len(extensions) == 1 else "tsx"
        stack, item = [], []
        for tok in TOKEN.finditer(text, vec.end()):
            if tok.lastgroup == "space":
                continue
            t = tok.group()
            if not stack and t in (",", "]"):
                if item:
                    src, args, settings = None, [], {}
                    kind, fixed = vec[1] or vec[2], None
                    mode = "--fix-dangerously"
                    try:
                        # Upstream also converts whole tuples to ExpectFixTestCase.
                        if item[-4:] == [".", "into", "(", ")"]:
                            item = item[:-4]
                        if item[0] == "(" and item[-1] == ")":
                            item = item[1:-1]
                        # Strip literal string conversions without evaluating Rust.
                        for j in range(len(item) - 5, -1, -1):
                            if (item[j + 1:j + 5] in ([".", "into", "(", ")"],
                                                      [".", "to_string", "(", ")"])
                                    and item[j].startswith(('"', 'r"', 'r#'))):
                                del item[j + 1:j + 5]
                        code = literal(item[0])
                        rest = item[1:]
                        if kind == "fix":
                            if not rest or rest[0] != ",":
                                raise ValueError("dynamic fix")
                            fixed = literal(rest[1])
                            rest = rest[2:]
                            if rest and rest[-1] == ",":
                                rest.pop()
                            if rest[-5:-1] == [",", "FixKind", ":", ":"]:
                                mode = FIX_MODES.get(rest[-1])
                                if not mode:
                                    raise ValueError("unrecognized fix level")
                                rest = rest[:-5]
                        if kind == "fix" and rest[0:6] == [",", "None", ",", "Some", "(", "PathBuf"]:
                            rest = [",", "None", *rest]
                        args, settings = options(rest, helpers)
                        settings["_extension"] = extension
                        src = code
                    except (IndexError, ValueError):
                        pass
                    yield kind, src, args, settings, fixed, mode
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
    # CLI severity filters reset the arguments of a configured rule.
    args = [*command, "-f", "json"]
    if not (cwd / ".oxlintrc.json").is_file():
        args.extend([*plugins, "-A", "all", "-D", key])
    if fixing:
        args.append("--fix" if fixing is True else fixing)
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
        filename = Path(d["filename"])
        if filename.is_absolute():
            filename = filename.relative_to(cwd.resolve())
        name = filename.relative_to("src").as_posix()
        if name not in files:
            raise ValueError(f"unrecognized diagnostic path {name}")
        rows[name].append(
            (d.get("code", ""), d["severity"], d["message"], spans))
    return {f: (sorted(rows[f]), (cwd / "src" / f).read_bytes() if fixing else None) for f in files}


def compare(rule_root, key, commands, examples, vectors, conflicts):
    scope, name = key.split("/")
    root = rule_root / scope / name.replace("-", "_")
    sources = root.rglob("*.rs") if root.is_dir() else [root.with_suffix(".rs")]
    stats = collections.Counter()
    groups = collections.defaultdict(dict)
    expected = collections.defaultdict(dict)
    for path in sorted(sources):
        if not path.is_file():
            continue
        for kind, source, args, settings, fixed, mode in cases(path):
            if source is None:
                stats["skipped_dynamic_or_configured"] += 1
            else:
                ext = settings.pop("_extension")
                if scope in ("jest", "vitest"):
                    ext = "test." + ext
                fixture = settings.pop("_fixture_path", None)
                batch = kind == "fix", json.dumps([args, settings, mode], sort_keys=True)
                group = groups[batch]
                filename = f"case{len(group)}.{ext}"
                if fixture:
                    filename = f"case{len(group)}/{fixture}"
                group[filename] = source
                expected[batch][filename] = kind, fixed
    for (fixing, serialized), files in groups.items():
        if not files:
            continue
        with tempfile.TemporaryDirectory() as work:
            cwd = Path(work)
            (cwd / "src").mkdir()
            args, settings, mode = json.loads(serialized)
            if args or settings:
                config = {**settings, "plugins": [] if scope == "eslint" else [scope],
                          "categories": {"correctness": "off"},
                          "rules": {key: ["error", *args]}}
                (cwd / ".oxlintrc.json").write_text(json.dumps(config))
            for filename in files:
                (cwd / "src" / filename).parent.mkdir(exist_ok=True, parents=True)
            reports = []
            try:
                for command in commands:
                    for filename, code in files.items():
                        (cwd / "src" / filename).write_text(code)
                    reports.append(run(command, cwd, key, fixing, files))
            except (ValueError, KeyError, subprocess.TimeoutExpired) as exc:
                stats["failed_to_run"] += len(files)
                if sum(e["rule"] == key for e in examples) < 8:
                    examples.append(dict(rule=key, options=args, tool=command[0], error=str(exc)))
                continue
            # Separately check the actual Rust vectors. Two CLIs leaving
            # suggestion-only input unchanged under --fix does not establish
            # that Lumen can produce the expected edit.
            edits = {}
            if fixing:
                try:
                    for filename, code in files.items():
                        (cwd / "src" / filename).write_text(code)
                    edits = run(commands[1], cwd, key, mode, files)
                except (ValueError, KeyError, subprocess.TimeoutExpired):
                    vectors["fix_failed_to_run"] += len(files)
            for filename, code in files.items():
                reference, actual = (r[filename] for r in reports)
                plugin = {"react_perf": "react-perf", "nextjs": "next"}.get(scope, scope)
                wanted = f"{plugin}({name})"
                kind, fixed = expected[fixing, serialized][filename]
                if not fixing:
                    correct = (bool(actual[0]) == (kind == "fail")
                               and all(row[0] == wanted for row in actual[0]))
                    vectors[kind + ("_equal" if correct else "_different")] += 1
                    if bool(reference[0]) != (kind == "fail") and all(r[0] == wanted for r in reference[0]):
                        conflicts[key] += 1
                elif edits:
                    correct = edits[filename][1] == fixed.encode()
                    vectors["fix_equal" if correct else "fix_different"] += 1
                if any(r[0] != wanted for r in reference[0]):
                    stats["skipped_reference_parse_or_other"] += 1
                    continue
                label = "fix" if fixing else "diagnostic"
                if reference == actual:
                    stats[label + "_equal"] += 1
                else:
                    stats[label + "_different"] += 1
                    if sum(e["rule"] == key for e in examples) < 8:
                        examples.append(dict(rule=key, source=code, kind=label, options=args, settings=settings,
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
                  additional=sorted(available - keys), tested={}, vectors={}, examples=[])
    total = collections.Counter()
    conflicts = collections.Counter()
    vector_total = collections.Counter()
    for key in sorted(target):
        vectors = collections.Counter()
        row = compare(root, key, commands, report["examples"], vectors, conflicts)
        report["vectors"][key] = dict(vectors)
        vector_total.update(vectors)
        report["tested"][key] = row
        total.update(row)
    report["totals"] = dict(total)
    report["vector_totals"] = dict(vector_total)
    report["reference_label_conflicts"] = dict(conflicts)
    args.out.write_text(json.dumps(report, indent=2) + "\n")
    print(f"{len(keys & available)}/{len(keys)} rule IDs present, "
          f"{len(keys - available)} missing, {len(target)} inspected")
    print(dict(total))
    print("Literal vector checks", dict(vector_total))
    # Even a successful run covers only extracted vectors, never the entire native suite.
    if (keys != target or any(not v for v in report["tested"].values())
            or any(not k.endswith("_equal") for k in total + vector_total)):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
