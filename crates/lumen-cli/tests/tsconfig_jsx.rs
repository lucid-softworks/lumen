use std::{fs, process::Command};

#[test]
fn jsx_uses_the_factories_of_the_nearest_tsconfig() {
    let root = std::env::temp_dir().join(format!("lumen-jsx-{}", std::process::id()));
    let package = root.join("node_modules/dep");
    fs::create_dir_all(&package).unwrap();
    fs::write(
        root.join("tsconfig.json"),
        r#"{"compilerOptions":{"jsx":"react","jsxFactory":"R.c","jsxFragmentFactory":"R.f"}}"#,
    )
    .unwrap();
    fs::write(
        package.join("index.jsx"),
        "export default React => <i>dep</i>;",
    )
    .unwrap();
    fs::write(
        package.join("package.json"),
        r#"{"type":"module","main":"index.jsx"}"#,
    )
    .unwrap();
    fs::write(
        root.join("part.jsx"),
        "export default R => <><b>part</b></>;",
    )
    .unwrap();
    fs::write(
        root.join("main.jsx"),
        r#"
        import part from "./part.jsx";
        import dep from "dep";
        const h = (tag, props, ...children) => `${tag}(${children})`;
        const render = R => <div>Hello</div>;
        console.log(render({ c: h }), part({ c: h, f: "frag" }), dep({ createElement: h }));
        "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.jsx")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "div(Hello) frag(b(part)) i(dep)"
    );
}

#[test]
fn jsx_rejects_invalid_factory_names_in_entries_and_imports() {
    let root = std::env::temp_dir().join(format!("lumen-jsx-invalid-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("part.jsx"),
        "export const el = <div />; export default <>{el}</>;",
    )
    .unwrap();
    fs::write(
        root.join("main.mjs"),
        "import part, { el } from './part.jsx'; console.log(part, el);",
    )
    .unwrap();
    for (option, value) in [
        ("jsxFactory", "makeFactory()"),
        ("jsxFactory", "R..c"),
        ("jsxFactory", "new"),
        ("jsxFragmentFactory", "R.f()"),
        ("jsxFragmentFactory", "R."),
    ] {
        fs::write(
            root.join("tsconfig.json"),
            format!(r#"{{"compilerOptions":{{"{option}":"{value}"}}}}"#),
        )
        .unwrap();
        for entry in ["part.jsx", "main.mjs"] {
            let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
                .current_dir(&root)
                .arg(entry)
                .output()
                .unwrap();
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(!output.status.success(), "{entry} accepted {value}");
            assert!(error.contains(option), "{entry} with {value}: {error}");
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn bun_build_resolves_factories_for_each_entry() {
    let root = std::env::temp_dir().join(format!("lumen-build-jsx-{}", std::process::id()));
    fs::create_dir_all(root.join("nested")).unwrap();
    fs::write(
        root.join("nested/tsconfig.json"),
        r#"{"compilerOptions":{"jsx":"react","jsxFactory":"R.c","jsxFragmentFactory":"R.f"}}"#,
    )
    .unwrap();
    for name in ["nested/lib.jsx", "nested/lib.tsx", "plain.jsx"] {
        fs::write(
            root.join(name),
            "globalThis.out = R => <><div>Hello</div></>;",
        )
        .unwrap();
    }
    fs::write(root.join("repro.mjs"), r#"
       import assert from 'node:assert';
       const r = await Bun.build({entrypoints:['./nested/lib.jsx','./nested/lib.tsx','./plain.jsx']});
       assert(r.success);
       for (const output of r.outputs.slice(0,2)) {
         const text = await output.text();
         assert(text.includes('R.c(R.f, null, R.c("div", null, "Hello"))'), text);
       }
       assert((await r.outputs[2].text()).includes("React.createElement(React.Fragment"));
       console.log('ok');
    "#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("repro.mjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"ok\n");
}
