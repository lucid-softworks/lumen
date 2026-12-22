use std::{fs, process::Command};

#[test]
fn node_test_context() {
    let root = std::env::temp_dir().join(format!("lumen-node_test_context-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.cjs"),
        r#"
    const {test, after} = require("node:test");
    after(() => console.log("root"));
    test("parent", async t => {
      t.after(() => console.log("parent"));
      await t.test("child", child => {
        child.after(async () => { await 0; console.log("child"); });
        child.test("nested", () => console.log("nested"));
      });
      t.test.skip("skip", () => console.log("unexpected"));
      t.test.todo("todo", () => { throw Error("planned"); });
      t.test.only("last", () => console.log("last"));
    });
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
    assert_eq!(
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["nested", "child", "last", "parent", "root"]
    );
}
