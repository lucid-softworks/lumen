#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn title_updates_both_linux_process_names() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            const fs = require("fs"), original = process.argv.join();
            process.title = "much longer process title";
            process.title = "lumen-probe";
            console.log(process.title, fs.readFileSync("/proc/self/comm","utf8").trim(),
                fs.readFileSync("/proc/self/cmdline","utf8").replace(/\0+$/, ""),
                process.argv.join() === original);
        "#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"lumen-probe lumen-probe lumen-probe true\n");
}
