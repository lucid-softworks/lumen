use std::process::Command;

#[test]
fn async_root_hooks_wrap_all_test_bodies() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            const {test, before, after} = require("node:test");
            const delay = () => new Promise(resolve => setTimeout(resolve, 5));
            before(async () => { console.log("start"); await delay(); console.log("ready"); });
            before(() => console.log("second"));
            after(async () => { await delay(); console.log("cleanup"); });
            test("slow", async () => { await delay(); console.log("slow"); });
            test("fast", () => console.log("fast"));
        "#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.starts_with("start\nready\nsecond\n"), "{output:?}");
    assert!(text.contains("fast\n") && text.contains("slow\n"));
    assert!(text.ends_with("cleanup\n"), "{output:?}");
}

#[test]
fn failed_setup_skips_body_and_runs_cleanup() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            const {test, before, after} = require("node:test");
            before(async () => { throw Error("setup"); });
            test("skipped", () => console.log("body"));
            after(() => console.log("cleanup"));
        "#,
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "cleanup\n");
}
