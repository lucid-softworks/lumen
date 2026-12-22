use std::{fs, process::Command};

#[test]
fn register_chains_async_hooks_on_dynamic_import() {
    let root = std::env::temp_dir().join(format!("lumen-register-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("target.mjs"), "export const value = 1;").unwrap();
    fs::write(
        root.join("hooks.mjs"),
        r#"
        let alias;
        export async function initialize(data) { alias = await Promise.resolve(data); }
        export async function resolve(name, context, next) {
          return next(name === alias ? "./target.mjs" : name, context);
        }
        export async function load(url, context, next) {
          const result = await next(url, context);
          if (url.endsWith("/target.mjs")) result.source = result.source.replace("= 1", "= 42");
          else console.log(url, context.format, result.format);
          return result;
        }
    "#,
    )
    .unwrap();
    fs::write(
        root.join("main.mjs"),
        r#"
        import {register} from "node:module";
        register("./hooks.mjs", import.meta.url, {data:"alias"});
        const mod = await import("alias");
        console.log(mod.value, mod === await import("./target.mjs"));
        await import("node:os");
        await import("bun");
        await import("bun:sqlite");
    "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.mjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "42 true",
            "node:os builtin builtin",
            "bun builtin builtin",
            "bun:sqlite builtin builtin",
        ]
    );
}
