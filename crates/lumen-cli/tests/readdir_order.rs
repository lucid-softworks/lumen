#[test]
fn dirents_follow_name_order() {
    let dir = std::env::temp_dir().join(format!("lumen-order-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    for name in ["b", "c", "a", "x", "d", "y", "g", "😀", "\u{e000}"] {
        std::fs::write(dir.join(name), []).unwrap();
    }
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&dir)
        .args([
            "-e",
            r#"
            const fs = require("node:fs"), opts = {withFileTypes: true};
            const expected = fs.readdirSync(".").join();
            function check(entries) {
                console.log(entries.every(e => e.isFile()) &&
                    entries.map(e => e.name).join() === expected);
            }
            check(fs.readdirSync(".", opts));
            fs.promises.readdir(".", opts).then(check);
            fs.readdir(".", opts, (err, entries) => check(entries));
        "#,
        ])
        .output()
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"true\ntrue\ntrue\n");
}
