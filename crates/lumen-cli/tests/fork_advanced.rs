use std::{fs, process::Command};

#[test]
fn advanced_fork_preserves_graphs_in_both_directions() {
    let path = std::env::temp_dir().join(format!("lumen-fork-advanced-{}.cjs", std::process::id()));
    fs::write(
        &path,
        r#"
        if (process.argv[2] === "child") {
            process.on("message", value => {
                process.send([value instanceof Map, value.size, value]);
            });
        } else {
            const {fork} = require("node:child_process");
            const child = fork(__filename, ["child"], {serialization: "advanced"});
            const map = new Map([["key\n🍪", 42n]]);
            map.set("self", map);
            child.on("message", ([isMap, size, copy]) => {
                child.disconnect();
                console.log(isMap, size, copy instanceof Map, copy.get("self") === copy,
                    copy.get("key\n🍪") === 42n);
            });
            child.send(map);
        }
    "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .arg(&path)
        .output()
        .unwrap();
    fs::remove_file(path).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"true 2 true true true\n");
}
