use std::{fs, process::Command};

#[test]
fn static_and_dynamic_wasm_imports_share_an_instance() {
    let root = std::env::temp_dir().join(format!("lumen-wasm-esm-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("answer.wasm"),
        [
            0, 97, 115, 109, 1, 0, 0, 0, 1, 5, 1, 96, 0, 1, 127, 3, 2, 1, 0, 7, 10, 1, 6, 97, 110,
            115, 119, 101, 114, 0, 0, 10, 6, 1, 4, 0, 65, 42, 11,
        ],
    )
    .unwrap();
    fs::write(
        root.join("main.mjs"),
        r#"
        import {answer} from "./answer.wasm";
        const ns = await import("./answer.wasm");
        console.log(answer(), ns.answer(), answer === ns.answer);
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
        String::from_utf8(output.stdout).unwrap().trim(),
        "42 42 true"
    );
}
