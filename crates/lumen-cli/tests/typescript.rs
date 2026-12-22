use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_DIR: AtomicU64 = AtomicU64::new(1);

fn run(entry: &str, files: &[(&str, &str)]) -> String {
    let dir = std::env::temp_dir().join(format!(
        "lumen-typescript-test-{}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, source) in files {
        std::fs::write(dir.join(name), source).unwrap();
    }

    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .arg(dir.join(entry))
        .output()
        .expect("run TypeScript entry");
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim()
        .replace("\r\n", "\n")
}

#[test]
fn runs_commonjs_typescript_entry_and_dependency() {
    let entry = "const value: number = require('./value'); console.log(value + 1);";
    let value = "const value: number = 41; module.exports = value;";
    assert_eq!(
        run("main.cts", &[("value.ts", value), ("main.cts", entry)]),
        "42"
    );
}

#[test]
fn commonjs_js_loader_strips_types_when_delegated_a_ts_file() {
    let entry = r#"
        const Module = require("node:module");
        Module._extensions[".ts"] = Module._extensions[".js"];
        console.log(JSON.stringify(require("./simple.ts")));
    "#;
    let files = [
        ("typed.cjs", entry),
        (
            "simple.ts",
            "const value: number = 1; module.exports = {value};",
        ),
    ];
    assert_eq!(run("typed.cjs", &files), r#"{"value":1}"#);
}

#[test]
fn custom_ts_hook_can_wrap_the_commonjs_js_loader() {
    let entry = r#"
        const Module = require("node:module");
        const load = Module._extensions[".js"];
        Module._extensions[".ts"] = (mod, filename) => {
            load(mod, filename);
            mod.exports += 1;
        };
        console.log(require("./plain.js"), require("./typed.ts"));
    "#;
    let files = [
        ("main.cjs", entry),
        ("plain.js", "module.exports = 10;"),
        ("typed.ts", "const n: number = 41; module.exports = n;"),
    ];
    assert_eq!(run("main.cjs", &files), "10 42");
}

#[test]
fn cts_arrow_keeps_its_body_after_a_grouped_return_type() {
    let entry = "const f = (x: number): (number | string) => x; console.log(f(42));";
    assert_eq!(run("main.cts", &[("main.cts", entry)]), "42");
}

#[test]
fn cts_arrow_can_return_a_function_with_a_union_parameter() {
    let entry = r#"
        const make = (x: number): (y: number | string) => string => y => String(y) + x;
        console.log(make(2)(4));
    "#;
    assert_eq!(run("main.cts", &[("main.cts", entry)]), "42");
}

#[test]
fn mts_is_esm_even_in_a_commonjs_package() {
    let entry = "import { n } from './dep.mts'; const sum: number = n + 1; console.log(sum);";
    let files = [
        ("package.json", r#"{"type":"commonjs"}"#),
        ("main.mts", entry),
        ("dep.mts", "export const n: number = 41;"),
    ];
    assert_eq!(run("main.mts", &files), "42");
}

#[test]
fn ts_module_keeps_esm_aliases_and_drops_type_imports() {
    let entry = r#"
        import type { Count } from './missing.ts';
        import { type T, value as n } from './dep.ts';
        import raw from './dep.ts' with { type: 'text' };
        const answer: Count = n as T;
        console.log(answer, raw.includes(': number'));
    "#;
    let files = [
        ("package.json", r#"{"type":"module"}"#),
        ("main.ts", entry),
        (
            "dep.ts",
            "export type T = number; const n: number = 42; export { n as value };",
        ),
    ];
    assert_eq!(run("main.ts", &files), "42 true");
}

#[test]
fn js_entry_imports_typescript_statically_and_dynamically() {
    let entry = r#"
        import * as dep from './dep.ts';
        const again = await import('./dep.ts');
        const { add } = await import('./late.mts');
        console.log(again === dep, add(dep.n));
        try { await import('./bad.mts'); } catch (e) { console.log(e.code); }
    "#;
    let files = [
        ("package.json", r#"{"type":"module"}"#),
        ("main.mjs", entry),
        ("dep.ts", "export const n: number = 41;"),
        (
            "late.mts",
            "export function add(n: number): number { return n + 1; }",
        ),
        ("bad.mts", "export enum E { A }"),
    ];
    assert_eq!(
        run("main.mjs", &files),
        "true 42\nERR_UNSUPPORTED_TYPESCRIPT_SYNTAX"
    );
}

#[test]
fn cts_can_require_synchronous_typescript_modules() {
    let entry = "console.log(require('./one.mts').n + require('./two.ts').n);";
    let files = [
        ("package.json", r#"{"type":"module"}"#),
        ("main.cts", entry),
        ("one.mts", "export const n: number = 20;"),
        ("two.ts", "export const n: number = 22;"),
    ];
    assert_eq!(run("main.cts", &files), "42");
}

#[test]
fn assertions_end_before_runtime_operators() {
    let files = [
        ("main.mts", "import { n } from './dep.mts'; console.log(n);"),
        ("dep.mts", "export const n = 1 as number + 2;"),
    ];
    assert_eq!(run("main.mts", &files), "3");
}

#[test]
fn call_in_conditional_keeps_the_alternate() {
    let entry = r#"
        export const result = false ? Math.random() : 42;
        const read = (n = false ? Math.random() : 7) => n;
        console.log(result, read());
    "#;
    assert_eq!(run("main.mts", &[("main.mts", entry)]), "42 7");
}

#[test]
fn default_import_named_type_is_a_value() {
    let files = [
        (
            "main.mts",
            "import type from './dep.mjs'; console.log(type);",
        ),
        ("dep.mjs", "export default 42;"),
    ];
    assert_eq!(run("main.mts", &files), "42");
}

#[test]
fn strips_types_without_consuming_arrow_or_comparison_expressions() {
    let entry = r#"
        import type Box from './missing.mjs';
        const double = (x: number): number => x satisfies number * 2;
        const f = false ? Math.random() : x => double(x);
        const box = { n: 1 } as Box<number>;
        console.log(f(3), box.n as number < 3 && 4 > 2);
    "#;
    assert_eq!(run("main.mts", &[("main.mts", entry)]), "6 true");
}
