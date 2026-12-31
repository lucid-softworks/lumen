use std::{fs, process::Command};

#[test]
fn snapshot_updates_are_explicit_and_mismatches_fail() {
    let dir = std::env::temp_dir().join(format!("lumen-snapshot-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(
        dir.join("case.cjs"),
        r#"
        require("node:test").test("parent", async t => {
            t.assert.snapshot({n:42});
            await t.test("child", child => child.assert.snapshot(process.argv[2]));
        });
    "#,
    )
    .unwrap();
    let run = |update: bool, value: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lumen-cli"));
        if update {
            cmd.arg("--test-update-snapshots");
        }
        cmd.current_dir(&dir)
            .args(["case.cjs", value])
            .output()
            .unwrap()
    };
    let path = dir.join("case.cjs.snapshot");
    assert!(!run(false, "old").status.success());
    assert!(!path.exists());
    let result = run(true, "old");
    assert!(result.status.success(), "{result:?}");
    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved.contains("exports[`parent > child 1`]"), "{saved}");
    assert!(run(false, "old").status.success());
    assert!(!run(false, "new").status.success());
    assert_eq!(fs::read_to_string(path).unwrap(), saved);
    fs::remove_dir_all(dir).unwrap();
}
