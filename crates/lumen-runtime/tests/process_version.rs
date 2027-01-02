use lumen_runtime::{Completion, Runtime};

#[test]
fn process_reports_the_release_of_lumen() {
    let source = format!(
        "if (process.versions.lumen !== '{}') throw Error(process.versions.lumen);",
        env!("CARGO_PKG_VERSION")
    );
    if let Completion::Throw { name, message } = Runtime::new().eval(&source).unwrap() {
        panic!("{name}: {message}");
    }
}

#[test]
fn process_reports_the_node_version_that_lumen_follows() {
    let source = r#"
        const { version, versions } = process;
        if (version !== `v${versions.node}`) throw Error(`${version} is not v${versions.node}`);
        if (!/^26\.\d+\.\d+$/.test(versions.node)) throw Error(versions.node);

        // Packages rely on these APIs from that version on.
        const { registerHooks, enableCompileCache } = require("node:module");
        const { DatabaseSync } = require("node:sqlite");
        for (const api of [registerHooks, enableCompileCache, DatabaseSync, process.loadEnvFile, URLPattern, Temporal.Now.instant]) {
            if (typeof api !== "function") throw Error(`missing API: ${api}`);
        }
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
