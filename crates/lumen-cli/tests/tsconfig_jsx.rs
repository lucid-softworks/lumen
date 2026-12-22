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
