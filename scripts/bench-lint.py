#!/usr/bin/env python3
"""Compare freshly launched lint CLIs. Only the reference runs need Oxlint/Bun."""
import argparse
import collections
import hashlib
import json
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
PLUGIN = """
export default {
  meta: { name: "eslint-plugin-team" },
  rules: {
    "names": {
      meta: { type: "problem", fixable: "code", schema: [{type:"string"}],
              messages: { avoid: "Avoid {{name}}." } },
      create(context) {
        return {
          Identifier(node) {
            if (node.name !== "foo") return;
            context.report({node, messageId: "avoid", data:{name:node.name},
              fix(fixer){return fixer.replaceText(node, context.options[0])}});
          }
        };
      }
    }
  }
};
"""
SAMPLES = {
    "js": "export function totalIDX(xs) { let total = 0; for (const x of xs) { total += x; } return total; }\n",
    "ts": "export function pickIDX<T>(items: readonly T[], i: number): T | undefined { return items[i]; }\n",
    "tsx": "export const CardIDX = ({title}: {title: string}) => <article><h2>{title}</h2></article>;\n",
    "issues": "export function trapIDX(x) { debugger; const unused = 42; return x === NaN; }\n",
    "plugin": "export const foo = 123;\nexport const used = foo;\n",
}


# Separate opt-in projects. Disable correctness defaults so that any
# missing rule cannot be masked by a default finding on the same line.
OPTIONAL = {
    "import": (
        "no-nodejs-modules no-relative-parent-imports no-namespace no-dynamic-require "
        "no-mutable-exports no-default-export no-absolute-path no-empty-named-blocks "
        "no-named-default no-unassigned-import",
        """import {readFile} from 'node:fs';
import * as config from '../settings';
import {default as root} from '/local';
import {} from 'nothing';
import './setup';
export let cached = false;
export default (name) => require(name);
"""),
    "node": (
        "no-process-env no-sync no-new-require global-require",
        """const fs = require('fs');
const filename = process.env.CONFIG;
const options = fs.readFileSync(filename);
export function go() { return require('client'); }
export const service = new require('service');
"""),
    "promise": (
        "no-nesting no-new-statics no-return-wrap prefer-catch",
        """export function load(client) {
  return client.get().then(value => {
    return Promise.resolve(value);
  }, error => console.error(error));
}
export const failed = new Promise.reject('failed');
"""),
    "jest": (
        "no-focused-tests no-disabled-tests prefer-strict-equal prefer-to-have-length",
        """describe.only('queue', () => {
  it.skip('starts empty', () => expect(queue.length).toBe(0));
  test('has values', () => expect(queue).toEqual(['one']));
});
"""),
    "react_perf": (
        "jsx-no-jsx-as-prop jsx-no-new-array-as-prop jsx-no-new-function-as-prop jsx-no-new-object-as-prop",
        """export function View() {
  const size: Size = { width: 10 };
  return <Card icon={<Logo />} items={[]} onClick={() => activate()} size={size} />;
}
"""),
    "nextjs": (
        "no-img-element no-sync-scripts google-font-preconnect no-head-element",
        """export function Layout() {
  return <html><head><link href="https://fonts.gstatic.com" /></head>
    <body><img src="/logo.png" /><script src="/bundle.js" /></body></html>;
}
"""),
    "typescript": (
        "no-explicit-any no-namespace no-unsafe-function-type no-dynamic-delete no-this-alias",
        """namespace Metrics {
  export function update(data: any, key: string, callback: Function) {
    const owner = this;
    delete data[key];
    callback(owner);
  }
}
"""),
    "vitest": (
        "no-focused-tests no-disabled-tests prefer-strict-equal prefer-to-have-length",
        """import {describe, it, test, expect} from 'vitest';
describe.only('queue', () => {
  it.skip('starts empty', () => expect(queue.length).toBe(0));
  test('has values', () => expect(queue).toEqual(['one']));
});
"""),
}


def optional_project(cwd, scope, count):
    names, source = OPTIONAL[scope]
    config = {"plugins": [scope], "categories": {"correctness": "off"},
              "rules": {f"{scope}/{rule}": "error" for rule in names.split()}}
    (cwd / ".oxlintrc.json").write_text(json.dumps(config))
    src = cwd / "src"
    src.mkdir()
    ext = "test.ts" if scope in ("jest", "vitest") else "ts"
    if scope in ("nextjs", "react_perf"):
        ext = "tsx"
    for i in range(count):
        (src / f"case{i}.{ext}").write_text(source)
    return sorted(src.iterdir())


# Positive and negative cases for declarations, control flow and regex diagnostics.
CONTROL_FLOW = {
    "bugs.js": r"""export class Base {}
export class Derived extends Base {
  constructor() { this.x = 1; }
  set value(v){ this.x = v; return v; }
  get bad(){ }
  #unused = 0;
  method() {}
  method() {}
}
export function traps(x){
  try { x(); } catch(e) { e = null; console.log(e); } finally { return x; }
  let y; console.log(y);
  undefined = 42;
  const z = 9007199254740993;
  console.log(z);
  x + 1;
  1 < x < 42;
  if (x === {}) return true;
  if (x !== []) return true;
  if (true || x) return true;
  if (x.charAt(0) === "abc") return true;
  x.replaceAll(/x/, "x");
  x.matchAll(/p/);
  x.toString(37);
  x.toFixed(110);
  const u = Math.min(1, Math.max(2, x));
  console.log(u);
  arguments.map(x => x);
  fetch("/", {method:"GET", body:"abc"});
  x.removeEventListener("load",()=>{});
  return (x?.value).thing;
}
export async function a(x){
  await 1;
  Promise.all([x]);
  return [...new Set(x)].length;
}
""",
    "bugs.ts": r"""export enum T { One = 1, Other = 1 }
export type A = string | string;
export type B = number & number;
export const s = "foo" as "foo";
export const v = 1 as 1;
export function get(x?: string) { return x?.length!; }
export const str: String = "value";
""",
}
DEFAULT_CASES = {
    "empty.js": r"""""",
    "more.cjs": r"""var a=1; delete a;
with (obj) { foo() }
""",
    "more.js": r"""import {item as item} from "test";
item = 5;
export class T { static {} }
T=1;
export function f(x, undefined) {
  for(let i=0;i<5;i--){ console.log(i); }
  new Promise(async (resolve) => resolve(1));
  console.log(arguments.caller, undefined);
  const c = 1;
  c = 2;
  console.log(c);
  if (x === -0) return 1;
  if (x = 2) return 2;
  if (x) {call()} else if (x) {call()}
  switch (x) {case 1:break;case 1:break;}
  console.log({a:1,a:2}, /[]/, [1,,2]);
  const {} = x;
  if (!!x) call();
  RegExp("[");
  console.log( x.__iterator__);
  new Symbol();
  Math();
  x = x;
  if (!x in obj) call();
  try {call()} catch (e){throw e}
  if (typeof x === "strnig") return 3;
  new Error("failed");
  return x * 0;
}
f = 1;
export function* gen() {return 1;}
""",
    "more.ts": r"""export function f(x?: string) {const self=this; return self.run(x!!);}
""",
    "extra4.js": r"""RegExp('(');
RegExp(')');
RegExp("a","gg");
RegExp("a","a");
RegExp("a","uv");
export function f(x) {
 const []=x;
 return x & 0;
}
export function a() { new Error("x"); }
""",
    "transfers.js": r"""export function f(x){
return x; if(x) return 1; if (true || x) return true; g();h();i();
}
export function a1(x){try {x()} finally {return 1;}x();y();}
export function foo() {if (true) return 1;}
export function cmp(x){return x < 42 < 55;}
""",
    "escape.cjs": r"""var a="\8\9";console.log(a);
""",
    "extra.js": r"""export const a = new Array(4).map(() => 4);
export const b = new Array(4).map(function() {});
export const c = /^abc/.test(x);
export const d = /abc$/.test('hey');
export function m(x) { return x < 5 || x > 10; }
export function n(x) { return x > 5 || x > 10; }
export function o(x) { return x > 5 && x > 10; }
export function v(x) { return x < 5 && x > 5; }
label: call();
export function q(x) {return q(x-1);}
export function z(x) {return z(x);}
""",
    "extra.ts": r"""/// <reference types="node" />
import fs from 'node:fs';
export type T = typeof fs;
module Bar {}
export interface One { new():Other; constructor():any; }
export class Foo { new(): Foo {return this;} }
export class Foo2 { constructor(readonly x:number){this.x = x;} }
export {};
""",
    "extra2.js": r"""export function a(x){return x < 5 && x < 10}
export function b(x){return x > 5 && x < 1}
export function c(x){return x.length && x.some(Boolean)}
export function d(x){return !x.length || x.every(Boolean)}
export function e(x){return x.length !== 0 && x.some(Boolean)}
export function f(x){return x.every(Boolean) || x.length === 0}
export function g(x){return g(x-1)}
export const ok=/foo$/i.test(s);
export const ok2=/^foo/u.test(s);
""",
    "extra3.ts": r"""type Foo = string;
interface Bad {}
enum Hello{ A, B }
namespace Bar {}
export class FooBar {constructor(readonly x:string){}}
export function a(x,y){return x<y || x>y;}
export function b(x,y){return x<y || x===y;}
""",
    "js.js": r"""export const re = /[áb]/;
export const re2 = /[👍🏾]/u;
export const re3 = /[😄]/;
export const invalid = /(a)\1|(b)\1/;
export const invalid2 = /\1(a)/;
export const invalid3 = /(a\1)/;
export const invalid4 = /(?!a(b))\1/;
thing: for (let i=0;i<5;i++){ console.log(i); }
export function range(x) { return x < 5 && x > 10; }
export function r2(x) { return x < 5 || x > 1; }
export function r3(x) { return x < 5 && x < 1; }
export function rec(n, x) {return n ? rec(n-1,x) : 0;}
export function array(xs){return xs.map(x=>{x.toString;});}
export function other(xs){return xs.forEach(x => x.toString);}
export async function many(a,b){return Promise.all([await a(),await b()]);}
export function some(xs){return xs.length > 0 && xs.some(x=>x);}
export function every(xs){return xs.length === 0 || xs.every(Boolean);}
export function str(s){return s.indexOf('hello') === 0;}
export function str2(s){return s.slice(-2) === 'ab';}
export function str3(s){return s[0] === 'x';}
""",
    "types.ts": r"""/// <reference path="./types.d.ts" />
/// <reference types="foo" />
export module Foo { export const a=1; }
export interface Wrong {new(): Wrong; constructor():void;}
export declare class Test {new(): Test;}
export class FooBar {constructor(public x: string) {this.x=x;}}
export interface FooBar {foo: string;}
export {};
""",
}


def populate(cwd, case, count, repeats):
    src = cwd / "src"
    src.mkdir()
    if case in ("defaults","flow"):
        for name, src_text in (DEFAULT_CASES if case=="defaults" else CONTROL_FLOW).items():
            (src / name).write_text(src_text)
    elif case == "project":
        for path in (ROOT / "crates/lumen-node/src/js").glob("*.js"):
            shutil.copyfile(path, src / path.name)
    elif case == "web":
        for folder in ("crates/lumen-web/src/js","scripts"):
            for path in (ROOT / folder).iterdir():
                if path.suffix in (".js",".mjs",".cjs",".ts",".tsx",".jsx"):
                    shutil.copyfile(path,src/(path.parent.name+"-"+path.name))
    else:
        ext = case if case in ("ts", "tsx") else "js"
        for i in range(count):
            (src / f"m{i}.{ext}").write_text("".join(
                SAMPLES[case].replace("IDX", str(i * repeats + j)) for j in range(repeats)))
    if case == "plugin":
        (cwd / "plugin.mjs").write_text(PLUGIN)
        (cwd / ".oxlintrc.json").write_text(json.dumps({
            "jsPlugins": ["./plugin.mjs"], "rules": {"team/names": ["error", "better"]}}))
    return sorted(src.iterdir())


def normalize(d, bun):
    if bun:
        return sorted((Path(f["filePath"]).name, m.get("ruleId") or "syntax",
                       "warning" if m["severity"] == 1 else "error", m["line"], m["column"])
                      for f in d for m in f["messages"])
    rows = []
    for m in d["diagnostics"]:
        code = m.get("code", "syntax")
        if code.endswith(")"):
            plugin, name = code[:-1].split("(", 1)
            code = name if plugin == "eslint" else f"{plugin}/{name}"
        span = m["labels"][0]["span"]
        rows.append((Path(m["filename"]).name, code, m["severity"], span["line"], span["column"], m["message"],
                     tuple((x["span"]["offset"],x["span"]["length"],x["span"]["line"],x["span"]["column"])
                           for x in m["labels"])))
    return sorted(rows)


def run(cwd, cmd, count):
    start = time.perf_counter_ns()
    proc = subprocess.run(cmd + ["-f", "json", "src"], cwd=cwd, capture_output=True, timeout=120)
    duration = (time.perf_counter_ns() - start) / 1e6
    if proc.returncode not in (0, 1):
        raise RuntimeError(f"{cmd[0]} returned {proc.returncode} {proc.stderr[:500]!r}")
    data = json.loads(proc.stdout)
    bun = isinstance(data, list)
    files = len(data) if bun else data["number_of_files"]
    if files != count:
        raise RuntimeError(f"expected {count}, checked {files} files")
    return duration, (proc.returncode, normalize(data, bun))


def compare(results, name, tools, cwd, files, rounds):
    initial = {k: run(cwd, cmd, len(files))[1] for k, cmd in tools.items()}
    keys = list(tools)
    timings = {k: [] for k in keys}
    for i in range(rounds):
        j = i % len(keys)
        for k in keys[j:] + keys[:j]:
            ms, observed = run(cwd, tools[k], len(files))
            if observed != initial[k]:
                raise RuntimeError(f"{name} {k} unstable diagnostics")
            timings[k].append(ms)
    medians = {k: statistics.median(v) for k, v in timings.items()}
    row = dict(files=len(files), size=sum(p.stat().st_size for p in files),
               sha256=hashlib.sha256(b"".join(p.read_bytes() for p in files)).hexdigest(),
               times_ms=timings, medians_ms=medians,
               diagnostics={k: len(v[1]) for k,v in initial.items()},
               status={k: v[0] for k,v in initial.items()}, comparison={})
    row["reports"] = {k:v[1] for k,v in initial.items()}
    for k in keys[1:]:
        # Bun's native JSON schema has no byte spans. When a project has
        # .oxlintrc.json Bun switches to the Oxlint schema automatically.
        width = 5 if any(len(r) == 5 for r in initial[k][1]) else 7
        ours = collections.Counter(r[:width] for r in initial["lumen"][1])
        theirs = collections.Counter(r[:width] for r in initial[k][1])
        same = ours == theirs and initial[k][0] == initial["lumen"][0]
        row["comparison"][k] = dict(matches=same,
            missing=list((theirs - ours).elements()), extra=list((ours - theirs).elements()),
            ratio=medians[k]/medians["lumen"] if same else None)
    print(name, {k:round(v,2) for k,v in medians.items()}, row["diagnostics"],
          {k:r["matches"] for k,r in row["comparison"].items()}, flush=True)
    results[name] = row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lumen", required=True, type=Path)
    parser.add_argument("--oxlint", required=True, type=Path)
    parser.add_argument("--bun", type=Path)
    parser.add_argument("--rounds", default=9, type=int)
    parser.add_argument("--ox-config",action="store_true",help="Use an empty .oxlintrc.json for all non-plugin projects")
    parser.add_argument("--optional", action="store_true", help="Measure the configured plugin projects separately")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    tools = {"lumen":[str(args.lumen.absolute()), "lint"], "oxlint":[str(args.oxlint.absolute())]}
    if args.bun:
        tools["bun"] = [str(args.bun.absolute()), "lint", "--no-script"]
    if args.rounds < 1:
        parser.error("--rounds must be positive")
    results = {"rounds": args.rounds,"ox_config":args.ox_config, "versions": {}, "cases": {}}
    for tool, cmd in tools.items():
        results["versions"][tool] = subprocess.check_output([cmd[0], "--version"], text=True).strip()
    if args.optional:
        if args.ox_config:
            parser.error("--optional creates its own rule configurations")
        results["optional"] = True
        for scope in OPTIONAL:
            with tempfile.TemporaryDirectory() as work:
                cwd = Path(work)
                files = optional_project(cwd, scope, 100)
                compare(results["cases"], scope, tools, cwd, files, args.rounds)
                results["cases"][scope]["config"] = json.loads((cwd / ".oxlintrc.json").read_text())
                args.out.write_text(json.dumps(results, indent=2) + "\n")
        return
    for name, kind, n, reps in [
        ("single", "js", 1, 1), ("small-js", "js", 100, 4), ("many-js", "js", 1000, 12),
        ("large-js", "js", 1, 3500), ("many-ts", "ts", 1000, 12),
        ("components", "tsx", 256, 4), ("diagnostics", "issues", 100, 3),
        ("defaults", "defaults", 0, 0), ("flow", "flow", 0, 0), ("runtime", "project", 0, 0), ("web", "web", 0, 0), ("plugin", "plugin", 10, 1)]:
        with tempfile.TemporaryDirectory() as work:
            cwd = Path(work)
            files = populate(cwd, kind, n, reps)
            if args.ox_config and kind != "plugin":
                (cwd/".oxlintrc.json").write_text("{}")
            compare(results["cases"], name, tools, cwd, files, args.rounds)
            args.out.write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
