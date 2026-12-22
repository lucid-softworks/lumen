use std::{fs, process::Command};

#[test]
fn static_and_dynamic_aliases_share_the_local_module() {
    let root = std::env::temp_dir().join(format!("lumen-paths-{}", std::process::id()));
    let package = root.join("node_modules/example");
    fs::create_dir_all(&package).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(package.join("package.json"), r#"{"type":"module"}"#).unwrap();
    fs::write(package.join("index.js"), "export const value = {};").unwrap();
    fs::write(
        root.join("tsconfig.json"),
        r#"{"compilerOptions":{"baseUrl":"./node_modules","paths":{
            "local-alias":["missing","example"],
            "https://example.invalid/demo.js":["example"]
        }}}"#,
    )
    .unwrap();
    fs::write(
        root.join("src/main.mjs"),
        r#"
        import { value } from "example";
        import { value as local } from "local-alias";
        import { value as url } from "https://example.invalid/demo.js";
        const dynamic = await import("https://example.invalid/demo.js");
        console.log(value === local, local === url, url === dynamic.value);
        "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("src/main.mjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "true true true"
    );
}
