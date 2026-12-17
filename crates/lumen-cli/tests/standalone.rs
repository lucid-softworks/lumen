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
                   export function label() { return basename(import.meta.filename); }
                   console.log("ready");"#,
            ),
            (
                "caller.mjs",
                r#"import {label} from "./entry.mjs"; console.log(label());"#,
            ),
        ],
        "entry.mjs\nready",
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
        bodies: &[replacement, entry],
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
