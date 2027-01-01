use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "lumen-standalone-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn build(&self, entry: &str) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .current_dir(&self.0)
            .args(["build", "--compile", entry, "--outfile", "app.exe"])
            .output()
            .unwrap()
    }

    fn run_without_sources(&self, entry: &str, files: &[(&str, &str)], expected: &str) {
        for (name, source) in files {
            fs::write(self.0.join(name), source).unwrap();
        }
        let build = self.build(entry);
        assert!(
            build.status.success() && build.stdout.is_empty(),
            "{build:?}"
        );
        for (name, _) in files {
            fs::remove_file(self.0.join(name)).unwrap();
        }
        for tier in ["jit", "bytecode", "interp"] {
            let result = Command::new(self.0.join("app.exe"))
                .env("LUMEN_TIER", tier)
                .args(["--tier=interp", "--help"])
                .output()
                .unwrap();
            assert!(result.status.success(), "{tier}: {result:?}");
            assert_eq!(
                String::from_utf8(result.stdout)
                    .unwrap()
                    .replace("\r\n", "\n")
                    .trim(),
                expected,
                "{tier}"
            );
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn esm_graph_and_async_entry() {
    Fixture::new().run_without_sources("main.js",&[
        ("package.json",r#"{"type":"module"}"#),
        ("main.js",r#"import {calc} from "./re.mjs";
            import {basename} from "node:path";
            const n = await new Promise(resolve => setTimeout(() => resolve(4), 1));
            console.log(basename(import.meta.filename), calc(n,6), process.argv.slice(2).join("|"));"#),
        ("re.mjs","export {calc} from './calc.mjs';"),
        ("calc.mjs","export const calc = (x,y) => (x+3)*y;"),
    ],"main.js 42 --tier=interp|--help");
}

#[test]
fn commonjs_cache_cycles_typescript_and_coercion() {
    Fixture::new().run_without_sources(
        "main.cjs",
        &[
            (
                "main.cjs",
                r#"#!/usr/bin/env lumen-cli
            exports.n = 2;
            const add = require('./dep');
            console.log(require.main === module, __filename === process.argv[1],
                add === require('./dep.ts'), add(40), add('x'), process.argv[2]);"#,
            ),
            (
                "dep.ts",
                r#"const n: number = require('./main.cjs').n;
            module.exports = n === 2 ? function add(x) { return x + 2; } : null;"#,
            ),
        ],
        "true true true 42 x2 --tier=interp",
    );
}

#[test]
fn rejects_invalid_input_and_preserves_existing_output() {
    let dir = Fixture::new();
    let output = dir.0.join("app.exe");
    fs::write(dir.0.join("bad.mjs"), "const = ;").unwrap();
    assert!(!dir.build("bad.mjs").status.success());
    assert!(!output.exists());
    fs::write(dir.0.join("good.cjs"), "console.log(1)").unwrap();
    fs::write(&output, "keep").unwrap();
    assert!(!dir.build("good.cjs").status.success());
    assert_eq!(fs::read_to_string(output).unwrap(), "keep");
}

#[test]
fn corrupted_image_fails_before_running_the_app() {
    use std::io::{Seek, SeekFrom, Write};
    let dir = Fixture::new();
    fs::write(dir.0.join("main.cjs"), "console.log('ran');").unwrap();
    assert!(dir.build("main.cjs").status.success());
    let path = dir.0.join("app.exe");
    let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.seek(SeekFrom::End(-33)).unwrap();
    file.write_all(&[0xff]).unwrap();
    drop(file);
    let output = Command::new(path).output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid standalone image"));
}

#[test]
fn native_rejects_invalid_syntax_and_invalid_targets_before_linking() {
    let dir = Fixture::new();
    fs::write(
        dir.0.join("bad.mjs"),
        "function neverCalled() { const = 1; }",
    )
    .unwrap();
    for (option, message) in [
        ("--native", "cannot compile whole program"),
        ("--target=unknown", "unsupported target"),
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .current_dir(&dir.0)
            .args(["build", "--compile", "bad.mjs", option, "-o", "app"])
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(message),
            "{result:?}"
        );
        assert!(!dir.0.join("app").exists());
    }
}

#[test]
#[ignore = "links a release runtime with the external Rust toolchain"]
fn native_application_compiles_all_bodies_and_links_runtime() {
    let dir = Fixture::new();
    fs::write(
        dir.0.join("math.mjs"),
        r#"
        export let count = 0;
        export function sum(n) {
            let total = 0;
            for (let i = 0; i < n; i++) {
                if (i === 3) continue;
                total += i;
            }
            count++;
            return total;
        }
        export function make(x) { return y => x + y; }
    "#,
    )
    .unwrap();
    fs::write(
        dir.0.join("app.mjs"),
        r#"
        import {sum, make, count} from "./math.mjs";
        const state = {value: sum(10)};
        const values = [1,2,3].map(make(1));
        console.log(state.value, count, values.join(","), process.argv[2]);
        setTimeout(() => console.log("done"), 1);
    "#,
    )
    .unwrap();
    let build = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&dir.0)
        .args(["build", "--compile", "--native", "app.mjs", "-o", "app.exe"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    fs::remove_file(dir.0.join("math.mjs")).unwrap();
    fs::remove_file(dir.0.join("app.mjs")).unwrap();
    let result = Command::new(dir.0.join("app.exe"))
        .env("LUMEN_TIER", "interp")
        .arg("--help")
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        String::from_utf8_lossy(&result.stdout)
            .replace("\r\n", "\n")
            .trim(),
        "42 1 2,3,4 --help\ndone"
    );
}

#[test]
#[ignore = "requires an ARM64 Linux musl Rust target, linker and qemu-aarch64"]
fn cross_builds_run_on_arm64_without_sources() {
    let dir = Fixture::new();
    fs::write(
        dir.0.join("entry.mjs"),
        r#"import {count, inc, twice} from "./bridge.mjs";
           import {basename} from "node:path";
           export function label() { return basename(import.meta.filename); }
           inc();
           const {value} = {value: await Promise.resolve(twice(21))}; console.log(count, value, process.argv[2]);"#,
    )
    .unwrap();
    fs::write(
        dir.0.join("bridge.mjs"),
        "export {count,inc,twice} from './dep.mjs';",
    )
    .unwrap();
    fs::write(
        dir.0.join("dep.mjs"),
        r#"import {label} from "./entry.mjs";
           export let count = 41;
           export function inc() { count++; }
           export const twice = n => n * 2;
           console.log(label());"#,
    )
    .unwrap();
    for mode in ["image", "native"] {
        let mut build = Command::new(env!("CARGO_BIN_EXE_lumen-cli"));
        build.current_dir(&dir.0).args([
            "build",
            "--compile",
            "entry.mjs",
            "--target=aarch64-unknown-linux-musl",
            "-o",
            mode,
        ]);
        if mode == "native" {
            build.arg("--native");
        }
        let output = build.output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    for name in ["entry.mjs", "bridge.mjs", "dep.mjs"] {
        fs::remove_file(dir.0.join(name)).unwrap();
    }
    for mode in ["image", "native"] {
        let result = Command::new("qemu-aarch64")
            .arg(dir.0.join(mode))
            .arg("--help")
            .output()
            .unwrap();
        assert!(result.status.success(), "{mode}: {result:?}");
        assert_eq!(
            String::from_utf8_lossy(&result.stdout).trim(),
            "entry.mjs\n42 42 --help"
        );
    }
}

#[test]
fn builtin_is_ready_for_a_callback_across_an_import_cycle() {
    Fixture::new().run_without_sources(
        "entry.mjs",
        &[
            (
                "entry.mjs",
                r#"import "./caller.mjs";
                   import {basename} from "node:path";
                   import {Database} from "bun:sqlite";
                   import {file} from "bun";
                   export function label() {
                       return [basename(import.meta.filename), typeof Database, typeof file].join(" ");
                   }
                   console.log("ready");"#,
            ),
            (
                "caller.mjs",
                r#"import {label} from "./entry.mjs"; console.log(label());"#,
            ),
        ],
        "entry.mjs function function\nready",
    );
}

fn compare_native(entry: &str, files: &[(&str, &str)], expected: &str) {
    let dir = Fixture::new();
    for (name, source) in files {
        fs::write(dir.0.join(name), source).unwrap();
    }
    let cli = env!("CARGO_BIN_EXE_lumen-cli");
    let ordinary = Command::new(cli)
        .current_dir(&dir.0)
        .arg(entry)
        .output()
        .unwrap();
    assert!(ordinary.status.success(), "{ordinary:?}");
    assert_eq!(String::from_utf8_lossy(&ordinary.stdout).trim(), expected);
    let build = Command::new(cli)
        .current_dir(&dir.0)
        .args(["build", "--compile", "--native", entry, "-o", "app.exe"])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    for (name, _) in files {
        fs::remove_file(dir.0.join(name)).unwrap();
    }
    for tier in ["interp", "jit"] {
        let output = Command::new(dir.0.join("app.exe"))
            .current_dir(&dir.0)
            .env("LUMEN_TIER", tier)
            .output()
            .unwrap();
        assert!(output.status.success(), "{tier}: {output:?}");
        assert_eq!(output.stdout, ordinary.stdout);
    }
}

const REQUIRED_TRANSFORM: &str = r#"
    const { Transform, finished, promises } = globalThis.stream;
    const s = new Transform({ flush: cb => process.nextTick(() => process.nextTick(cb)) });
    let callback = false, promise = false;
    finished(s, err => { callback = !err; });
    promises.finished(s).then(() => { promise = true; });
    s.end();
    queueMicrotask(() => s.on("readable", () => {}));
    setImmediate(() => console.log(s.closed, callback, promise));
"#;

const REQUIRE_STREAM: &str =
    "globalThis.stream = require('node:stream'); require('./subject.mjs');";

#[test]
fn synchronous_module_graph_inherits_the_callers_checkpoint() {
    let dir = Fixture::new();
    fs::write(dir.0.join("subject.mjs"), REQUIRED_TRANSFORM).unwrap();
    fs::write(dir.0.join("graph.mjs"), "import './subject.mjs';").unwrap();
    for (source, expected) in [
        ("require('./subject.mjs')", "true true true"),
        ("require('./graph.mjs')", "true true true"),
        (
            "Promise.resolve().then(() => require('./subject.mjs'))",
            "false false false",
        ),
        ("import('./subject.mjs')", "false false false"),
    ] {
        let entry = format!("globalThis.stream = require('node:stream'); {source}");
        fs::write(dir.0.join("entry.cjs"), entry).unwrap();
        for tier in ["interp", "bytecode", "jit"] {
            let out = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
                .current_dir(&dir.0)
                .args([&format!("--tier={tier}"), "--tier-threshold=0", "entry.cjs"])
                .output()
                .unwrap();
            assert!(out.status.success(), "{source} {tier} {out:?}");
            assert_eq!(
                String::from_utf8_lossy(&out.stdout).trim(),
                expected,
                "{source} {tier}"
            );
        }
    }
}

#[test]
#[ignore = "links a release runtime with the external Rust toolchain"]
fn native_require_inherits_the_commonjs_checkpoint() {
    compare_native(
        "entry.cjs",
        &[
            ("entry.cjs", REQUIRE_STREAM),
            ("subject.mjs", REQUIRED_TRANSFORM),
        ],
        "true true true",
    );
}

#[test]
#[ignore = "links a release runtime with the external Rust toolchain"]
fn native_module_initial_read_waits_for_promise_jobs() {
    compare_native(
        "entry.mjs",
        &[(
            "entry.mjs",
            r#"
            import { PassThrough, Transform, finished } from "node:stream";
            const s = new PassThrough();
            let done = false;
            s.on("readable", () => {});
            finished(s, () => { done = true; });
            Promise.resolve().then(() => s.end());
            const t = new Transform({ flush: cb => process.nextTick(cb) });
            t.end();
            t.on("readable", () => {});
            let flushed = false;
            finished(t, () => { flushed = true; });
            const w = new Transform({ transform: (x, enc, cb) => process.nextTick(cb) });
            w.end("x");
            w.on("readable", () => {});
            let written = false;
            finished(w, () => { written = true; });
            setImmediate(() => console.log(s.closed, done, t.closed, flushed, w.closed, written));
            "#,
        )],
        "true true true true true true",
    );
}

#[test]
#[ignore = "links a release runtime with the external Rust toolchain"]
fn native_async_classes_generators_and_complex_bindings() {
    compare_native(
        "app.mjs",
        &[
            ("late.mjs", "export default 'late';"),
            (
                "dep.mjs",
                r#"
            export class Base { get value() { return 2; } }
            export class Counter extends Base {
                #n = 0;
                constructor({start = 1} = {}) { super(); this.#n = start; }
                add(...xs) { for (const x of xs) this.#n += x; return this.#n + super.value; }
                has(o) { return #n in o; }
            }
            export function* items([x, ...rest]) { yield x; yield* rest; }
            export async function* later(x) { yield await Promise.resolve(x); }
        "#,
            ),
            (
                "app.mjs",
                r#"
            import * as api from './dep.mjs';
            const c = new api.Counter();
            let out = []; const late = await import("./late.mjs"); out.push(late.default);
            for await (const n of api.later(c.add(...api.items([1,2,3])))) out.push(n);
            const obj = { ...{k: 1}, ['tag'](s,v) { return s[0]+v; } };
            const { k, ...rest } = obj;
            try { throw { why: 'caught' }; } catch ({why}) { out.push(why); }
            finally { out.push(rest.tag`v${k}`); }
            let n;
            n ??= 4;
            outer: do { switch(n) { case 4: out.push(n); break outer; } } while(false);
            console.log(out.join(','), c.has(c), /ab/i.test('AB'), (null)?.x ?? 3n + 2n === 5n);
        "#,
            ),
        ],
        "late,9,caught,v1,4 true true true",
    );
}

#[test]
#[ignore = "links a release runtime with the external Rust toolchain"]
fn native_commonjs_dynamic_code_and_calls() {
    compare_native("main.cjs",&[
        ("helper.cjs","module.exports = function(x=1,...rest){ return arguments.length + rest.length + x; };"),
        ("main.cjs",r#"
            const f=require('./helper.cjs');
            const obj={x:2,get y(){return this.x+1;}};
            const bound=obj?.y;
            delete obj.x;
            let keys=[];
            for (const k in obj) keys.push(k);
            function test(x) { return eval('x+1'); }
            function C() { this.name = new.target.name; }
            console.log(f(undefined,2,3),bound,keys.join(),test(3),Function('return 5')(),new C().name);
        "#),
    ],"6 3 y 4 5 C");
}

#[test]
fn literal_imports_stay_lazy_and_share_the_module_cache() {
    Fixture::new().run_without_sources(
        "app.mjs",
        &[
            ("app.mjs",r#"
                console.log("start");
                const a = await import("./late.mjs");
                const b = await import("./late.mjs");
                console.log(a === b, await a.load());
                try { await import("./optional.mjs"); } catch { console.log("caught"); }
            "#),
            ("late.mjs",r#"console.log("late"); export const load = async () => (await import("./leaf.mjs")).default;"#),
            ("leaf.mjs","export default 42;"),
        ],
        "start\nlate\ntrue 42\ncaught",
    );
}

#[test]
fn literal_imports_in_a_spaced_entry_name_stay_embedded() {
    Fixture::new().run_without_sources(
        "my app.mjs",
        &[
            ("my app.mjs",r#"
                console.log("start");
                const a = await import("./late.mjs");
                const b = await import("./late.mjs");
                const lit = await import("./my%20app.mjs");
                console.log(a === b, await a.load(), lit.kind, await lit.load());
                try { await import("./optional.mjs"); } catch { console.log("caught"); }
            "#),
            ("my%20app.mjs",r#"
                export const kind = "literal-percent";
                export const load = async () => (await import("./other.mjs")).default;
            "#),
            ("late.mjs",r#"console.log("late"); export const load = async () => (await import("./leaf.mjs")).default;"#),
            ("leaf.mjs","export default 42;"),
            ("other.mjs","export default 99;"),
        ],
        "start\nlate\ntrue 42 literal-percent 99\ncaught",
    );
}

#[test]
fn query_bearing_import_preserves_metadata_without_sources() {
    Fixture::new().run_without_sources(
        "app.mjs",
        &[
            (
                "app.mjs",
                r#"
                const a = await import("./mod.mjs?v=1");
                const b = await import("./mod.mjs?v=1");
                console.log(
                    a === b,
                    new URL(a.url).search,
                    a.filename.endsWith("mod.mjs"),
                    !a.filename.includes("\0"),
                    await a.load(),
                );
                "#,
            ),
            (
                "mod.mjs",
                r#"
                export const url = import.meta.url;
                export const filename = import.meta.filename;
                export const load = async () => (await import("./helper.mjs")).default;
                "#,
            ),
            ("helper.mjs", "export default 7;"),
        ],
        "true ?v=1 true true 7",
    );
}

#[test]
fn linked_function_uses_its_compiled_entry_and_rejects_missing_code() {
    use lumen_runtime::{native::linked::*, Ctx, Runtime, Value};
    fn replacement(_: &mut Ctx, _: &Env, _: &[Stmt]) -> Flow {
        Err(Abrupt::Return(Value::Num(42.0)))
    }
    fn entry(c: &mut Ctx, env: &Env, body: &[Stmt]) -> Flow {
        c.op_stmt_if(&body[1], env)
    }
    let mut runtime = Runtime::new();
    let (_, image) = runtime
        .engine()
        .native_source(
            "entry.cjs",
            "function f(x=0){throw 'uncompiled body';} if(f()!==42) throw 'wrong result';",
            false,
        )
        .unwrap();
    let image = image.unwrap();
    let mut code = Code {
        bodies: &[(replacement, None), (entry, None)],
        statements: &[
            Ctx::op_stmt_throw,
            Ctx::op_stmt_func_decl,
            Ctx::op_stmt_throw,
            Ctx::op_stmt_if,
        ],
        expressions: &[],
    };
    assert!(runtime
        .run_linked(&image, &code)
        .unwrap_err()
        .contains("invalid native operation table"));
    code.expressions = &[
        Ctx::op_expr_num,
        Ctx::op_expr_str,
        Ctx::op_expr_ident,
        Ctx::op_expr_call,
        Ctx::op_expr_num,
        Ctx::op_expr_binary,
        Ctx::op_expr_str,
    ];
    runtime.run_linked(&image, &code).unwrap();
}

#[test]
fn native_selects_numeric_and_local_paths_conservatively() {
    let mut runtime = lumen_runtime::Runtime::new();
    let (code, image) = runtime
        .engine()
        .native_source(
            "slots.mjs",
            r#"
        function mix(seed) {
            let x = seed + 1;
            for (let i=0; i<50; i++) x = (x * 33 + i) & 65535;
            return x;
        }
        function label(x) { let y = x.tag; y += "!"; return y; }
    "#,
            true,
        )
        .unwrap();
    assert!(image.is_none());
    assert!(code.contains("33u64") && code.contains("int32("));
    assert!(code.contains("load_prop(") && code.contains("let mut l1="));
    assert!(!code.contains("s.get(c,\"seed\")") && !code.contains("s.child()"));
    let (code, _) = runtime
        .engine()
        .native_source(
            "closures.mjs",
            r#"
        function outer(x) { let y=x; return () => ++y; }
        function huge(n) {
            let x = n;
            for (let i=0; i<5; i++) x = (x * 4294967295) & 255;
            return x;
        }
    "#,
            true,
        )
        .unwrap();
    assert!(code.contains("s.bind(\"y\""));
    assert!(!code.contains("4294967295u64"));
}

#[test]
#[ignore = "links a release runtime with the external Rust toolchain"]
fn native_numeric_guards_slots_and_property_descriptors() {
    compare_native(
        "slots.mjs",
        &[(
            "slots.mjs",
            r#"
        function mix(seed) {
            let x = seed + 1;
            for (let i=0; i<3; i++) x = (x * 33 + i) & 255;
            return x;
        }
        function passthrough(n) { return n * 1; }
        function add(x,y) { let v=x; v += y; return v; }
        function counter(n) { let x=n; return () => ++x; }
        function change(o) { let prev=o.x++; return prev + o.x; }
        const c=counter(1);
        const o={x:3};
        const first=change(o);
        let state = 7;
        Object.defineProperty(o,"x",{get:()=>state,set:v=>state=v});
        console.log(mix(2),mix(-2.25),mix("2"),mix(Infinity),mix(4294967297),
            Object.is(passthrough(-0),-0),Number.isNaN(passthrough(NaN)),
            add("a",2),c(),c(),first,change(o),state);
    "#,
        )],
        "70 186 24 35 229 true true a2 2 3 7 15 8",
    );
}

#[test]
#[ignore = "links a release runtime with the external Rust toolchain"]
fn native_field_guards_and_linked_numbers() {
    compare_native(
        "methods.mjs",
        &[(
            "methods.mjs",
            r#"
        function make() {
            return class { #x=1; add(n){ this.#x += n; } read(){return this.#x;} };
        }
        const A=make(), B=make(), a=new A(), b=new B();
        a.add(2);
        let mismatch=false;
        try { a.add.call(b,3); } catch(e){mismatch=e instanceof TypeError;}
        class Counter { x=1; inc(n){this.x+=n;} read(){return this.x;} }
        const c=new Counter();
        c.inc(3);
        let n=c.read();
        Object.defineProperty(c,'x',{ get(){return n;}, set(v){n=v+1;} });
        c.inc(4);
        function sum(x) { let result=0; for(let i=0;i<10;i++) result+=x; return result; }
        const read = o => o.read();
        const before=read(c);
        Counter.prototype.read=()=>17;
        console.log(a.read(),b.read(),mismatch,before,read(c),sum(0.5),sum("x"));
    "#,
        )],
        "3 1 true 9 17 5 0xxxxxxxxxx",
    );
}

#[test]
fn native_field_loop_requires_an_isolated_call() {
    let mut runtime = lumen_runtime::Runtime::new();
    let (code, _) = runtime
        .engine()
        .native_source(
            "loops.mjs",
            r#"
        function visit(items, obj, n) {
            for (const x of items) obj.push(x);
            for (let x of items) { obj.add(x * n); }
            for (const x of x) obj.add(x);
            for (const x of items) x.add(x);
            for (const x of items) obj.add(x + x);
            for (const x of items) obj.add(transform(x));
            for (const x of items) { obj.add(x); log(x); }
        }
    "#,
            true,
        )
        .unwrap();
    assert_eq!(code.matches("field_loop(c,").count(), 2);
}

#[test]
#[ignore = "links a release runtime with the external Rust toolchain"]
fn native_field_loops_preserve_observable_operations() {
    compare_native(
        "loops.mjs",
        &[(
            "loops.mjs",
            r#"
        class Sum {
            #total = 0;
            add(n) { this.#total += n; }
            read() { return this.#total; }
        }
        function run(items, obj, scale) {
            for (const x of items) { obj.add(x * scale); }
            return obj.read();
        }
        const items = [1,2,3];
        const obj = new Sum();
        console.log(run(items,obj,2), run(items,obj,-0.5));
        const original = Sum.prototype.add;
        Sum.prototype.add = function(n){ original.call(this, n+1); };
        console.log(run(items,obj,1));
        Sum.prototype.add = original;
        const custom = [1,2,3];
        custom[Symbol.iterator] = function*(){ yield 7; };
        console.log(run(custom,obj,1));
        let calls = 0;
        Object.defineProperty(obj, "add", {get(){ calls++; return original; }});
        console.log(run(items,obj,1), calls);
        class Public { x=0; add(n){this.x+=n;} read(){return this.x;} }
        const p = new Public();
        let value=0;
        Object.defineProperty(p,"x",{ get(){return value;}, set(n){value=n*2;} });
        console.log(run(items,p,1));
        const mixed = [1,"2",3];
        console.log(run(mixed,new Sum(),2));
        let closed = false;
        function* values(){try {yield 1; yield 2;} finally {closed=true;}}
        try {run(values(),{add:original},1);} catch(e){console.log(e instanceof TypeError,closed);}
        const empty = [];
        for (const x of empty) missing.add(x);
    "#,
        )],
        "12 9\n18\n25\n31 3\n22\n12\ntrue true",
    );
}

#[test]
fn linked_local_entries_keep_dynamic_calls_on_full_path() {
    let mut runtime = lumen_runtime::Runtime::new();
    let (code, _) = runtime
        .engine()
        .native_source(
            "methods.mjs",
            r#"
        class C {
            constructor(...args) {}
            transform(a,b) { let n = this.scale * a; return n+b; }
            capture(a) { return () => a; }
            tail(a) { return this.transform(a,1); }
            dynamic(a) { return arguments[0]; }
            inspect() { return typeof arguments; }
            fallback(a=0) { return this.scale + a; }
        }
    "#,
            true,
        )
        .unwrap();
    assert!(code.contains("fn direct") && code.contains("this.clone()"));
    assert_eq!(code.matches("Some(direct").count(), 1);
}

#[test]
#[ignore = "links a release runtime with the external Rust toolchain"]
fn native_polymorphic_calls_keep_this_and_argument_order() {
    compare_native(
        "methods.mjs",
        &[(
            "methods.mjs",
            r#"
        class A {
            constructor(n) { this.n = n; }
            run(a,b) { let x = this.n * a; return x+b; }
            forward(a,b) { return this.run(a,b); }
            capture(x) { return () => this.n+x; }
            optional(a=5) { return this.n+a; }
            strict() { return this; }
            write(x) { this.n = x; }
        }
        class B extends A { run(a,b) { return this.n+a-b; } }
        function invoke(o,a,b) { const v=o.run(a,b); return v; }
        const a=new A(3), b=new B(8);
        console.log(invoke(a,2,1), invoke(b,2,1), a.forward(3,1), b.capture(2)(), a.optional());
        const unbound=a.strict;
        console.log(unbound()===undefined, a.run.call(b,3,4), invoke(a,2,"!"));
        const bound=b.run.bind(a);
        b.run=bound;
        console.log(invoke(b,6,1));
        let log="";
        const o={n:4,get run(){log+="g"; return A.prototype.run;}};
        function arg(x){log+=x;return x;}
        function test(obj) { let x=obj.run(arg(2), arg(3)); return x; }
        console.log(test(o),log);
        try { test({run:0}); } catch(e) {console.log(e instanceof TypeError, log);}
        const p=new Proxy(a,{get(t,k){return k==="n"?7:t[k];}});
        console.log(invoke(p,2,1));
        A.prototype.run=function(a,b){return this.n-a+b;};
        console.log(invoke(a,2,1));
        Object.freeze(a);
        try { a.write(4); } catch(e) {console.log(e instanceof TypeError,a.n);}
    "#,
        )],
        "7 9 10 10 8\ntrue 28 6!\n8\n11 g23\ntrue g2323\n15\n2\ntrue 3",
    );
}

#[test]
fn native_inlines_only_effect_free_numeric_methods() {
    let mut runtime = lumen_runtime::Runtime::new();
    let (code, _) = runtime
        .engine()
        .native_source(
            "inline.mjs",
            r#"
        class Calc {
            #private=1;
            score(x,y) { const z=x*this.factor; return z+y; }
            change(x) { this.value=x; return this.value; }
            privateRead(x) { return this.#private+x; }
            external(x) { return this.other(x); }
            dynamic(x=1) { return this.fallback+x; }
        }
        function use(c,n) { let v=c.score(n,1); return v; }
    "#,
            true,
        )
        .unwrap();
    assert!(code.contains("inline_method(c,&receiver,&fun,&args)"));
    assert!(code.contains("inline_number(c,receiver,\"factor\")?"));
    assert_eq!(code.matches("inline_number(c,receiver,").count(), 1);
}

#[test]
#[ignore = "links a release runtime with the external Rust toolchain"]
fn native_inline_guards_follow_live_shapes_and_methods() {
    compare_native(
        "inline.mjs",
        &[(
            "inline.mjs",
            r#"
        class A { constructor(){this.k=2;} run(x,y){ return this.k*x+y; } }
        class B { constructor(){this.k=2;} run(x,y){ return this.k+x-y; } }
        function call(o,x,y){const v=o.run(x,y);return v;}
        const a=new A(), b=new B();
        console.log(call(a,3,1),call(b,3,1));
        Object.setPrototypeOf(a,B.prototype);
        console.log(call(a,3,1));
        a.extra=99; delete a.k; a.k=4;
        console.log(call(a,3,1));
        B.prototype.run=A.prototype.run;
        console.log(call(a,3,1));
        let reads=0;
        Object.defineProperty(a,"k",{configurable:true,get(){reads++;return 5;}});
        console.log(call(a,3,1),reads);
        const arg={valueOf(){reads++;return 2;}};
        console.log(call(a,arg,1),reads);
        function mutate(){ b.k=7; b.run=()=>-1; return 3; }
        const value=b.run(mutate(),1);
        console.log(value,call(b,3,1));
        const proxy=new Proxy(a,{get(t,k){return k==="k"?9:t[k];}});
        console.log(call(proxy,3,1));
        Object.defineProperty(a,"k",{get(){throw "caught";}});
        try {call(a,1,2);}catch(e){console.log(e);}
    "#,
        )],
        "7 4\n4\n6\n13\n16 1\n11 3\n22 -1\n28\ncaught",
    );
}

#[test]
fn indexed_numeric_loop_requires_one_receiver_read_and_pure_arithmetic() {
    let mut runtime = lumen_runtime::Runtime::new();
    let (code, _) = runtime
        .engine()
        .native_source(
            "indexed.mjs",
            r#"
        class Op { run(x,i){return x*this.scale+i;} }
        const table = [new Op()];
        function local(seed){
            let x=seed;
            for(let i=0;i<10;i++){const o=table[i&1];x=o.run(x,i)&255;}
            return x;
        }
        function param(t,seed){
            let x=seed;
            for(let i=0;i<10;i++) x=t[i].run(x,i);
            return x;
        }
        function extra(t){
            let x=1;
            for(let i=0;i<10;i++){const ignored=t[0]; x=t[i].run(x,i);}
            return x;
        }
        function effect(t){
            let x=1;
            for(let i=0;i<10;i++){log(i);x=t[i].run(x,i);}
            return x;
        }
    "#,
            true,
        )
        .unwrap();
    assert_eq!(code.matches("indexed_call(c,&array,").count(), 2);
    assert!(code.contains("indexed_binding(env,\"table\")?"));
    assert!(code.contains("load_index(c,&base,index)?"));
}

#[test]
#[ignore = "links a release runtime with the external Rust toolchain"]
fn native_indexed_calls_handle_misses_without_replaying_effects() {
    compare_native(
        "indexed.mjs",
        &[(
            "indexed.mjs",
            r#"
        class Add { constructor(n){ this.n=n; } run(x,i){return x+this.n+i;} }
        class Mul { constructor(n){ this.n=n; } run(x,i){return x*this.n-i;} }
        const table=[new Add(1),new Mul(2)];
        function viaLocal(seed) {
            let x=seed;
            for(let i=0;i<4;i++){const op=table[i&1];x=op.run(x,i);}
            return x;
        }
        function viaArg(t,seed) {
            let x=seed;
            for(let i=0;i<4;i++) x=t[i&1].run(x,i);
            return x;
        }
        console.log(viaLocal(1),viaArg(table,1));
        table[1].n=3;
        console.log(viaLocal(1));
        table[1]=new Add(4);
        console.log(viaLocal(1));
        let reads=0;
        const mixed=[table[0],null];
        Object.defineProperty(mixed,1,{get(){reads++;return table[1];}});
        console.log(viaArg(mixed,1),reads);
        const sparse=[table[0],,];
        Object.setPrototypeOf(sparse,{1:table[1]});
        console.log(viaArg(sparse,1));
        const p=new Proxy(table,{get(t,k){reads++;return t[k];}});
        console.log(viaArg(p,1),reads);
        const count={run(x,i){reads++;return x+i;}};
        console.log(viaArg([table[0],count],1),reads);
        console.log(viaArg(table,"s"));
        function read(t,i){return t[i];}
        const a=[42]; a[-1]=9; a[1.5]=11;
        console.log(read(a,-0),read(a,-1),read(a,1.5));
        Object.defineProperty(table[1],"n",{get(){reads++;throw "stop";}});
        try {viaLocal(1);} catch(e){ console.log(e,reads); }
    "#,
        )],
        "9 9\n21\n17\n17 2\n17\n17 6\n9 8\ns10411243\n42 9 11\nstop 9",
    );
}

impl Fixture {
    fn cli(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap()
    }

    fn sources(&self, files: &[(&str, &str)]) {
        fs::create_dir(self.0.join("src")).unwrap();
        for (name, source) in files {
            fs::write(self.0.join("src").join(name), source).unwrap();
        }
    }
}

#[test]
fn build_multiple_entries_share_a_dependency_and_preserve_order() {
    let dir = Fixture::new();
    dir.sources(&[
        (
            "a.ts",
            r#"import {n as first} from './shared'
            const __lumen: number = first + 1;
            console.log("import './missing'", __lumen)"#,
        ),
        (
            "b.jsx",
            r#"import * as other from './shared.ts';
            const React = {createElement: (tag, props, child) => tag + child};
            console.log(<p>{other.n}</p>);"#,
        ),
        (
            "shared.ts",
            "console.log('once'); export const n: number = 41;",
        ),
    ]);
    let output = dir.cli(&["build", "src/a.ts", "src/b.jsx"]);
    assert!(output.status.success(), "{output:?}");
    let js = String::from_utf8(output.stdout).unwrap();
    assert!(!js.contains(": number") && !js.contains("<p>"));
    fs::write(dir.0.join("app.js"), js).unwrap();
    fs::remove_dir_all(dir.0.join("src")).unwrap();
    let run = dir.cli(&["app.js"]);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(
        String::from_utf8(run.stdout)
            .unwrap()
            .replace("\r\n", "\n")
            .trim(),
        "once\nimport './missing' 42\np41"
    );
}

#[test]
fn build_reexports_lazy_import_and_top_level_await() {
    let dir = Fixture::new();
    dir.sources(&[
        (
            "main.mts",
            r#"import inc, { n } from "./re.js";
            console.log(inc(n));
            const later = await import("./lazy.js");
            console.log(later.default);"#,
        ),
        (
            "re.js",
            "export {default} from './math.ts'; export * from './math.ts';",
        ),
        (
            "math.ts",
            "export default function inc(x: number): number { return x+1 } export const n = 41",
        ),
        ("lazy.js", "console.log('lazy'); export default 'done'"),
    ]);
    let build = dir.cli(&["build", "src/main.mts", "--outfile=app.js"]);
    assert!(
        build.status.success() && build.stdout.is_empty(),
        "{build:?}"
    );
    fs::remove_dir_all(dir.0.join("src")).unwrap();
    let run = dir.cli(&["app.js"]);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(
        String::from_utf8(run.stdout)
            .unwrap()
            .replace("\r\n", "\n")
            .trim(),
        "42\nlazy\ndone"
    );
}

#[test]
fn compile_typescript_and_commonjs_without_package_or_sources() {
    let dir = Fixture::new();
    dir.sources(&[
        (
            "main.ts",
            r#"#!/usr/bin/env lumen
            import type { Unused } from './absent';
            import { basename } from "node:path";
            import get from "./dep.cjs";
            interface Result { n: number }
            const result: Result = get();
            console.log(basename(import.meta.filename), result.n, process.argv[2]);"#,
        ),
        ("dep.cjs", "module.exports = () => require('./data.json');"),
        ("data.json", r#"{"n":42}"#),
    ]);
    let build = dir.cli(&["compile", "src/main.ts", "-o", "run.exe"]);
    assert!(
        build.status.success() && build.stdout.is_empty(),
        "{build:?}"
    );
    fs::remove_dir_all(dir.0.join("src")).unwrap();
    let run = Command::new(dir.0.join("run.exe"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(
        String::from_utf8(run.stdout).unwrap().trim(),
        "main.ts 42 --help"
    );
}

#[test]
fn bundle_diagnostics_keep_output_intact() {
    let dir = Fixture::new();
    dir.sources(&[
        ("a.ts", "import './missing';"),
        ("b.js", "throw new Error('do not run');"),
    ]);
    for args in [
        &["build", "src/a.ts", "-o", "out"][..],
        &["compile", "src/a.ts", "-o", "out"],
        &["compile", "src/b.js", "src/a.ts", "-o", "out"],
        &["build", "src/b.js", "--native", "-o", "out"],
        &[
            "build",
            "src/b.js",
            "--target=x86_64-unknown-linux-gnu",
            "-o",
            "out",
        ],
        &["compile"],
        &["build"],
    ] {
        let result = dir.cli(args);
        assert_eq!(result.status.code(), Some(2), "{args:?}: {result:?}");
        assert!(result.stdout.is_empty() && !dir.0.join("out").exists());
    }
    fs::write(dir.0.join("out"), "keep").unwrap();
    for cmd in ["compile", "build"] {
        assert!(!dir.cli(&[cmd, "src/b.js", "-o", "out"]).status.success());
        assert_eq!(fs::read_to_string(dir.0.join("out")).unwrap(), "keep");
    }
}

#[test]
fn bundle_commonjs_cycles_and_escaped_paths() {
    let dir = Fixture::new();
    dir.sources(&[
        (
            "main.js",
            r#"exports["n"] = 40;
            const data = require("./dep'λ");
            console.log(data === require("./dep'λ.ts"), data.n, require.main === module);"#,
        ),
        (
            "dep'λ.ts",
            r#"const main = require('./main');
            const inc = (n: number): number => n + 2;
            module.exports = {n: inc(main.n)};"#,
        ),
    ]);
    let build = dir.cli(&["build", "src/main.js", "-o", "result.cjs"]);
    assert!(build.status.success(), "{build:?}");
    fs::remove_dir_all(dir.0.join("src")).unwrap();
    let run = dir.cli(&["result.cjs"]);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(
        String::from_utf8(run.stdout).unwrap().trim(),
        "true 42 true"
    );
}

#[test]
fn compile_defaults_to_entry_stem_and_does_not_evaluate_jsx() {
    let dir = Fixture::new();
    dir.sources(&[(
        "app.tsx",
        r#"const React = {createElement: (tag, props, child) => child};
            const value: number = 42;
            console.log(<p>{value}</p>);"#,
    )]);
    let build = dir.cli(&["compile", "src/app.tsx"]);
    assert!(
        build.status.success() && build.stdout.is_empty(),
        "{build:?}"
    );
    fs::remove_dir_all(dir.0.join("src")).unwrap();
    let run = Command::new(dir.0.join(format!("app{}", std::env::consts::EXE_SUFFIX)))
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(String::from_utf8(run.stdout).unwrap().trim(), "42");
}

#[test]
fn bundle_erases_declarations_without_changing_runtime_expressions() {
    let dir = Fixture::new();
    dir.sources(&[(
        "main.ts",
        r#"export interface Options { nested: { n: number } }
            type Count = number;
            const value: Options = { nested: {n: 42} };
            const ops = {get: (x: Options): Count => x.nested.n};
            const literal = "const x: number = 0";
            const identity = true ? (value) : x => x;
            console.log(ops.get(identity), literal, /import\('fake'\)/.test("import('fake')"));"#,
    )]);
    let result = dir.cli(&["build", "src/main.ts", "-o", "out.js"]);
    assert!(result.status.success(), "{result:?}");
    let out = dir.cli(&["out.js"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim(),
        "42 const x: number = 0 true"
    );
}

#[test]
fn failed_compile_preserves_an_existing_file_and_a_dangling_symlink() {
    let dir = Fixture::new();
    dir.sources(&[
        ("a.js", "console.log(42);"),
        ("bad.ts", "const invalid: number = ;"),
    ]);
    for cmd in ["build", "compile"] {
        assert!(!dir.cli(&[cmd, "src/bad.ts", "-o", "out"]).status.success());
        assert!(!dir.0.join("out").exists());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("missing", dir.0.join("out")).unwrap();
        for cmd in ["build", "compile"] {
            assert!(!dir.cli(&[cmd, "src/a.js", "-o", "out"]).status.success());
            assert!(dir.0.join("out").is_symlink());
            assert!(!dir.0.join("missing").exists());
        }
    }
}

#[test]
fn failed_dynamic_import_reuses_the_original_error() {
    let dir = Fixture::new();
    dir.sources(&[
        (
            "main.mjs",
            r#"
            globalThis.runs = 0;
            let first;
            try { await import("./bad.mjs"); } catch (e) { first = e; }
            try { await import("./bad.mjs"); } catch (e) {
                console.log(e.message, first === e, globalThis.runs);
            }
        "#,
        ),
        ("bad.mjs", "globalThis.runs++; throw new Error('boom');"),
    ]);
    for args in [
        &["build", "src/main.mjs", "-o", "bundle.js"][..],
        &["build", "--compile", "src/main.mjs", "-o", "app.exe"],
        &["compile", "src/main.mjs", "-o", "native.exe"],
    ] {
        let result = dir.cli(args);
        assert!(result.status.success(), "{result:?}");
    }
    fs::remove_dir_all(dir.0.join("src")).unwrap();
    for run in [
        dir.cli(&["bundle.js"]),
        Command::new(dir.0.join("app.exe")).output().unwrap(),
        Command::new(dir.0.join("native.exe")).output().unwrap(),
    ] {
        assert!(run.status.success(), "{run:?}");
        assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "boom true 1");
    }
}

#[test]
#[ignore = "links a release runtime with the external Rust toolchain"]
fn compile_matches_explicit_native_after_source_removal() {
    let dir = Fixture::new();
    dir.sources(&[
        (
            "main.mjs",
            r#"
            import { n, bump } from "./counter.mjs";
            export function get() { return n; }
            bump();
            const late = await import("./late.mjs");
            console.log(n, late.default, process.argv[2]);
        "#,
        ),
        (
            "counter.mjs",
            r#"import { get } from "./main.mjs";
            export let n = 41;
            export function bump() { n = get() + 1; }"#,
        ),
        ("late.mjs", "export default 'lazy';"),
    ]);
    for args in [
        &["compile", "src/main.mjs", "-o", "short.exe"][..],
        &[
            "build",
            "--compile",
            "--native",
            "src/main.mjs",
            "-o",
            "explicit.exe",
        ],
    ] {
        let result = dir.cli(args);
        assert!(result.status.success(), "{result:?}");
        assert!(!dir.cli(args).status.success());
    }
    fs::remove_dir_all(dir.0.join("src")).unwrap();
    for name in ["short.exe", "explicit.exe"] {
        let run = Command::new(dir.0.join(name))
            .arg("--help")
            .output()
            .unwrap();
        assert!(run.status.success(), "{run:?}");
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim(),
            "42 lazy --help"
        );
    }
}

#[test]
fn compile_help_and_target_options_describe_native_mode() {
    let dir = Fixture::new();
    let help = dir.cli(&["compile", "--help"]);
    assert!(help.status.success());
    let usage = String::from_utf8_lossy(&help.stdout);
    assert!(usage.contains("build --compile --native") && usage.contains("Cargo"));
    for flags in [&["--target=bogus"][..], &["--native", "--target", "bogus"]] {
        let mut args = vec!["compile", "missing.mjs"];
        args.extend_from_slice(flags);
        let result = dir.cli(&args);
        assert_eq!(result.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&result.stderr).contains("unsupported target"));
    }
}

#[test]
fn bundle_omits_conflicting_stars_and_preserves_explicit_and_shared_bindings() {
    let dir = Fixture::new();
    dir.sources(&[
        ("a.mjs", "export const x = 1; export const onlyA = 42;"),
        ("b.mjs", "export const x = 2;"),
        (
            "barrel.mjs",
            "export * from './a.mjs'; export * from './b.mjs';",
        ),
        (
            "reverse.mjs",
            "export * from './b.mjs'; export * from './a.mjs';",
        ),
        (
            "explicit.mjs",
            "export * from './b.mjs'; export * from './a.mjs'; export {x} from './a.mjs';",
        ),
        ("left.mjs", "export * from './a.mjs';"),
        ("right.mjs", "export {x} from './a.mjs';"),
        (
            "diamond.mjs",
            "export * from './left.mjs'; export * from './right.mjs';",
        ),
        ("aliases.mjs", "const x = 1; export {x as y, x as z};"),
        ("via-y.mjs", "export {y as x} from './aliases.mjs';"),
        ("via-z.mjs", "export {z as x} from './aliases.mjs';"),
        (
            "aliased-diamond.mjs",
            "export * from './via-y.mjs'; export * from './via-z.mjs';",
        ),
        (
            "named.mjs",
            "import {x} from './barrel.mjs'; console.log(x);",
        ),
        (
            "main.mjs",
            r#"
            import * as ns from "./barrel.mjs";
            import * as reverse from "./reverse.mjs";
            import {x} from "./explicit.mjs";
            import {x as shared} from "./diamond.mjs";
            import {x as aliased} from "./aliased-diamond.mjs";
            console.log(Object.hasOwn(ns, "x"), Object.hasOwn(reverse, "x"), ns.onlyA, x, shared, aliased);
            try { await import("./named.mjs"); } catch (e) { console.log(e.name); }
        "#,
        ),
    ]);
    for (entry, output) in [("src/main.mjs", "bundle.js"), ("src/named.mjs", "named.js")] {
        let build = dir.cli(&["build", entry, "-o", output]);
        assert!(build.status.success(), "{build:?}");
    }
    fs::remove_dir_all(dir.0.join("src")).unwrap();
    let run = dir.cli(&["bundle.js"]);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(
        String::from_utf8_lossy(&run.stdout)
            .replace("\r\n", "\n")
            .trim(),
        "false false 42 1 1 1\nSyntaxError"
    );
    let named = dir.cli(&["named.js"]);
    assert!(!named.status.success(), "{named:?}");
    assert!(
        String::from_utf8_lossy(&named.stderr).contains("SyntaxError"),
        "{named:?}"
    );
}

#[test]
fn bundle_checks_named_reexports_before_running_the_entry() {
    for (source, valid) in [
        ("export const y = 1;", false),
        (
            "export * from './left.mjs'; export * from './right.mjs';",
            false,
        ),
        ("export const x = undefined;", true),
    ] {
        let dir = Fixture::new();
        dir.sources(&[
            ("left.mjs", "export const x = 1;"),
            ("right.mjs", "export const x = 2;"),
            ("a.mjs", source),
            ("barrel.mjs", "export { x } from './a.mjs';"),
            (
                "main.mjs",
                "import { x } from './barrel.mjs'; console.log('entry'); console.log(x);",
            ),
        ]);
        let build = dir.cli(&["build", "src/main.mjs", "-o", "bundle.js"]);
        assert!(build.status.success(), "{build:?}");
        fs::remove_dir_all(dir.0.join("src")).unwrap();
        let run = dir.cli(&["bundle.js"]);
        assert_eq!(run.status.success(), valid, "{run:?}");
        if valid {
            assert_eq!(
                String::from_utf8_lossy(&run.stdout)
                    .replace("\r\n", "\n")
                    .trim(),
                "entry\nundefined"
            );
        } else {
            assert!(
                String::from_utf8_lossy(&run.stderr).contains("SyntaxError"),
                "{run:?}"
            );
            assert!(run.stdout.is_empty(), "{run:?}");
        }
    }
}

#[test]
fn bundle_allows_named_reexports_through_a_cycle() {
    let dir = Fixture::new();
    dir.sources(&[
        (
            "main.mjs",
            "import * as barrel from './barrel.mjs'; export const x = 42; console.log(barrel.x);",
        ),
        ("barrel.mjs", "export { x } from './main.mjs';"),
    ]);
    let build = dir.cli(&["build", "src/main.mjs", "-o", "bundle.js"]);
    assert!(build.status.success(), "{build:?}");
    fs::remove_dir_all(dir.0.join("src")).unwrap();
    let run = dir.cli(&["bundle.js"]);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "42");
}

#[test]
fn bundle_rebuilds_statement_ranges_when_undefined_is_a_binding() {
    let dir = Fixture::new();
    dir.sources(&[
        (
            "main.mjs",
            "import { result } from './dep.mjs'; console.log(result);",
        ),
        (
            "dep.mjs",
            "const undefined = 42; export const result = undefined;",
        ),
    ]);
    let build = dir.cli(&["build", "src/main.mjs", "-o", "bundle.js"]);
    assert!(build.status.success(), "{build:?}");
    fs::remove_dir_all(dir.0.join("src")).unwrap();
    let run = dir.cli(&["bundle.js"]);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "42");
}

#[test]
fn bundle_preserves_typescript_locations_and_reports_unsupported_syntax() {
    let dir = Fixture::new();
    dir.sources(&[
        (
            "main.ts",
            "interface X {\n  n: number\n}\nconst x: X = { n: 42 };",
        ),
        ("bad.ts", "export enum E { A }"),
    ]);
    let result = dir.cli(&["build", "src/main.ts", "-o", "out.js"]);
    assert!(result.status.success(), "{result:?}");
    let bundle = fs::read_to_string(dir.0.join("out.js")).unwrap();
    assert!(bundle.contains("             \n           \n \nconst x    = { n: 42 };"));
    let result = dir.cli(&["build", "src/bad.ts", "-o", "bad.js"]);
    assert!(!result.status.success());
    let error = String::from_utf8(result.stderr).unwrap();
    assert!(
        error.contains("bad.ts: SyntaxError: TypeScript enum declarations require transformation"),
        "{error}"
    );
    assert!(!dir.0.join("bad.js").exists());
}
