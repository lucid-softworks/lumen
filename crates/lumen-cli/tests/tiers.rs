use std::process::Command;

#[test]
fn tier_overrides_keep_the_entry_point_and_script_arguments() {
    let path = std::env::temp_dir().join(format!("lumen-tiers-{}.cjs", std::process::id()));
    std::fs::write(&path, "console.log(process.argv.slice(1).join('|'));").unwrap();
    for tier in ["jit", "interp", "bytecode"] {
        let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .env("LUMEN_TIER", "interp")
            .arg(format!("--tier={tier}"))
            .arg("--tier-threshold=0")
            .arg(&path)
            .args(["build", "--tier=app"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap().trim(),
            format!("{}|build|--tier=app", path.display())
        );
    }
    std::fs::remove_file(path).unwrap();
}
