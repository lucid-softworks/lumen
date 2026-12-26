use lumen_runtime::{Runtime, Value};

#[test]
fn selected_modules_and_exports() {
    let mut runtime = Runtime::builder()
        .with_console()
        .with_builtins(["node:fs", "path", "os", "module"])
        .build()
        .unwrap();
    let mut module = runtime.eval_module(r#"
        import * as fs from 'fs';
        import * as os from 'node:os';
        import * as path from 'path';
        import { builtinModules, isBuiltin } from 'node:module';
        if (isBuiltin('tls') || builtinModules.includes('tls')) throw Error('listed');
        if (process.getBuiltinModule('node:tls') !== undefined) throw Error('process');
        if (require('node:fs') !== fs.default || require('console') !== console) throw Error('identity');
        for (const name of ['tls', 'node:tls', 'fs/promises', 'bun:sqlite', 'node:sqlite']) {
            let denied = false;
            try { require(name); } catch (e) { denied = e.code === 'MODULE_NOT_FOUND'; }
            if (!denied) throw Error(name);
        }
        const home = os.homedir();
        export const dir = path.join(home, 'AppData', 'Local');
        export default fs.readdirSync('.').filter(name => name === 'Cargo.toml');
    "#, "profiles.mjs").unwrap();
    assert!(matches!(module.get("dir").unwrap(), Value::Str(s) if s.ends_with("Local")));
    assert!(matches!(module.get("missing").unwrap(), Value::Undefined));
    let profiles = module.get("default").unwrap();
    assert!(
        matches!(runtime.engine().ctx().get_member(&profiles, "0"), Ok(Value::Str(s)) if &*s == "Cargo.toml")
    );
}

#[test]
fn bun_esm_imports_share_commonjs_exports() {
    let mut runtime = Runtime::new();
    runtime
        .eval_module(
            r#"
            import bun, { file } from "bun";
            import Database, { Database as NamedDatabase } from "bun:sqlite";
            if (typeof file !== "function" || file !== require("bun").file || bun !== Bun)
                throw Error("bun");
            if (typeof Database !== "function" || Database !== NamedDatabase ||
                Database !== require("bun:sqlite").Database)
                throw Error("bun:sqlite");
            if ((await import("bun:sqlite")).Database !== Database) throw Error("dynamic import");
            "#,
            "bun.mjs",
        )
        .unwrap();
}

#[test]
fn disabled_modules_and_unknown_names() {
    assert!(Runtime::builder().with_builtins(["typo"]).build().is_err());
    let mut runtime = Runtime::builder().build().unwrap();
    for (i, source) in [
        "import 'fs'",
        "import 'node:fs'",
        "import 'node:sqlite'",
        "import 'bun'",
        "import 'bun:sqlite'",
        "await import('node:path')",
    ]
    .iter()
    .enumerate()
    {
        assert!(runtime
            .eval_module(source, &format!("blocked-{i}.mjs"))
            .is_err());
    }
}

#[test]
fn async_exports_and_errors() {
    let mut runtime = Runtime::new();
    let mut module = runtime
        .eval_module(
            "export default await new Promise(r => setTimeout(() => r(42), 1))",
            "ok.mjs",
        )
        .unwrap();
    assert_eq!(module.get("default").unwrap().as_num_opt(), Some(42.0));
    for (key, source, expected) in [
        ("throw.mjs", "throw Error('oops')", "oops"),
        (
            "bad.mjs",
            "await new Promise((_, reject) => setTimeout(() => reject(Error('late')), 1))",
            "late",
        ),
        ("wait.mjs", "await new Promise(() => {})", "pending"),
    ] {
        let error = runtime.eval_module(source, key).err().unwrap();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn namespace_keeps_live_bindings_and_cache_identity() {
    let mut runtime = Runtime::builder()
        .with_builtins(["util/types"])
        .build()
        .unwrap();
    let mut module = runtime.eval_module(
        "import * as types from 'node:util/types'; export let count = 1; globalThis.bump = () => ++count;",
        "counter.mjs",
    ).unwrap();
    assert_eq!(module.get("count").unwrap().as_num_opt(), Some(1.0));
    let namespace = module.namespace();
    runtime.eval("bump()").unwrap();
    let current = runtime
        .engine()
        .ctx()
        .get_member(&namespace, "count")
        .ok()
        .unwrap();
    assert_eq!(current.as_num_opt(), Some(2.0));
    let mut cached = runtime
        .eval_module("throw Error('executed twice')", "counter.mjs")
        .unwrap();
    assert_eq!(cached.get("count").unwrap().as_num_opt(), Some(2.0));
}

#[test]
fn web_and_node_crypto_use_system_randomness() {
    let mut runtime = Runtime::builder()
        .with_builtins(["crypto"])
        .build()
        .unwrap();
    let mut module = runtime
        .eval_module(
            r#"
            import { randomBytes } from 'node:crypto';
            const bytes = crypto.getRandomValues(new Uint8Array(32));
            const other = randomBytes(32);
            export default bytes.some(b => b !== 0) && other.some(b => b !== 0)
                && bytes.some((b, i) => b !== other[i]);
            "#,
            "random.mjs",
        )
        .unwrap();
    assert!(matches!(module.get("default").unwrap(), Value::Bool(true)));
}

#[test]
fn copy_exclusive_long() {
    let dir = std::env::temp_dir().join(format!("lumen-exclusive_long-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let source = r#"
        import fs from "node:fs";
        const root = "BASE", src = root + "/file", dst = root + "/copy";
        const excl = fs.constants.COPYFILE_EXCL;
        fs.writeFileSync(src,"data");
        const deep = root + "/" + "a".repeat(150) + "/" + "b".repeat(150);
        fs.mkdirSync(deep,{recursive:true});
        const path = deep + "/copy";
        fs.copyFileSync(src,path,excl);
        await fs.promises.copyFile(path,dst,excl);
        if (fs.readFileSync(dst,"utf8") !== "data") throw Error("missing data");
        fs.writeFileSync(src,"changed");
        let code;
        try { fs.copyFileSync(src,path,excl); } catch(e) { code = e.code; }
        if (code !== "EEXIST" || fs.readFileSync(path,"utf8") !== "data") throw Error("overwrite");
    "#
    .replace(
        "BASE",
        &dir.to_string_lossy()
            .replace('\\', "/")
            .replace('"', "\\\""),
    );
    let mut runtime = Runtime::new();
    let result = runtime.eval_module(&source, "copy_exclusive_long.mjs");
    std::fs::remove_dir_all(dir).unwrap();
    result.unwrap();
}

#[test]
fn copy_file_preserves_same_file_and_hard_links() {
    let dir = std::env::temp_dir().join(format!("lumen-copy-same-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let source = r#"
        import fs from "node:fs";
        const root = "BASE", src = root + "/file", dst = root + "/link";
        fs.writeFileSync(src, "data");
        fs.copyFileSync(src, src);
        fs.linkSync(src, dst);
        await fs.promises.copyFile(src, dst);
        let code;
        try { fs.copyFileSync(src, dst, fs.constants.COPYFILE_EXCL); }
        catch (e) { code = e.code; }
        if (code !== "EEXIST") throw Error("exclusive copy: " + code);
        if (fs.readFileSync(src, "utf8") !== "data") throw Error("source changed");
        const other = root + "/other";
        fs.writeFileSync(other, "other");
        fs.copyFileSync(src, other);
        if (fs.readFileSync(other, "utf8") !== "data") throw Error("different files");
    "#
    .replace(
        "BASE",
        &dir.to_string_lossy()
            .replace('\\', "/")
            .replace('"', "\\\""),
    );
    let mut runtime = Runtime::new();
    let result = runtime.eval_module(&source, "copy_same.mjs");
    std::fs::remove_dir_all(dir).unwrap();
    result.unwrap();
}
