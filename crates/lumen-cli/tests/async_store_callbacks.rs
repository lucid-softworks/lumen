use std::{fs, process::Command};

#[test]
fn async_store_callbacks() {
    let root = std::env::temp_dir().join(format!(
        "lumen-async_store_callbacks-{}",
        std::process::id()
    ));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.cjs"),
        r#"
const { AsyncLocalStorage } = require("node:async_hooks");
const storage = new AsyncLocalStorage();
let resolve;
const pending = new Promise(done => { resolve = done; });
storage.run(42, () => {
  pending.then(() => console.log("then", storage.getStore()));
  setTimeout(label => console.log(label, storage.getStore()), 10, "timer");
});
storage.run(7, () => {
  Promise.reject("expected").then(null, () => console.log("reject", storage.getStore()));
  resolve();
});
console.log("outside", storage.getStore());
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
    let stdout = String::from_utf8(output.stdout).unwrap();
    let mut lines = stdout.lines().collect::<Vec<_>>();
    lines.sort();
    assert_eq!(
        lines,
        ["outside undefined", "reject 7", "then 42", "timer 42"]
    );
}
