use std::{fs, process::Command};

#[test]
fn sync_hooks_see_dynamic_import_attributes_and_original_errors() {
    let dir = std::env::temp_dir().join(format!("lumen-sync-hooks-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("data.json"), r#"{"n":42}"#).unwrap();
    fs::write(dir.join("main.cjs"), r#"
        const {registerHooks} = require("node:module");
        const error = Object.assign(new TypeError("load rejected"), {code:"TEST_CODE"});
        let reads = 0;
        const hooks = registerHooks({
            resolve(name, ctx, next) {
                if (!name.startsWith("demo:")) return next(name, ctx);
                console.log("resolve", JSON.stringify(ctx.importAttributes));
                return {url:name, format:"module", shortCircuit:true};
            },
            load(url, ctx, next) {
                if (!url.startsWith("demo:")) return next(url, ctx);
                console.log("load", JSON.stringify(ctx.importAttributes));
                if (url === "demo:ok") return {format:"module", source:"export default 7", shortCircuit:true};
                throw error;
            }
        });
        (async () => {
            for (const opts of [{}, {with:{get custom(){ reads++; return "value"; }}}]) {
                try { await import("demo:fixture", opts); }
                catch(e) { console.log(e === error, e.code); }
            }
            console.log(reads, (await import("demo:ok")).default);
            console.log((await import("./data.json", {with:{type:"json"}})).default.n);
            hooks.deregister();
            try { await import("demo:gone"); } catch(e) { console.log(e !== error); }
        })();
    "#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&dir)
        .arg("main.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "resolve {}",
            "load {}",
            "true TEST_CODE",
            r#"resolve {"custom":"value"}"#,
            r#"load {"custom":"value"}"#,
            "true TEST_CODE",
            "resolve {}",
            "load {}",
            "1 7",
            "42",
            "true"
        ]
    );
}
