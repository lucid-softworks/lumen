use std::{fs, process::Command};

#[test]
fn worker_loads_a_hundred_commonjs_modules() {
    let root = std::env::temp_dir().join(format!("lumen-worker-chain-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    for i in 0..99 {
        fs::write(
            root.join(format!("{i}.cjs")),
            format!("require('./{}.cjs')", i + 1),
        )
        .unwrap();
    }
    fs::write(root.join("99.cjs"), "module.exports=1").unwrap();
    fs::write(
        root.join("main.cjs"),
        r#"
const {Worker} = require("node:worker_threads");
new Worker(process.cwd()+"/0.cjs").on("exit", n => console.log("exit", n));
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "exit 0");
}
