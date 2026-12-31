#[test]
fn global_fs_file_contents_preserve_unicode_scalars_across_tiers() {
    let root = std::env::temp_dir().join(format!("lumen-fs-text-scalars-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let script = root.join("global_fs_text_scalars.mjs");
    std::fs::write(&script, include_str!("fixtures/global_fs_text_scalars.mjs")).unwrap();
    std::fs::write(root.join("external.txt"), [0xf4, 0x8f, 0xbf, 0xbf]).unwrap();
    for tier in ["interp", "bytecode", "jit"] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .arg(format!("--tier={tier}"))
            .arg("--tier-threshold=0")
            .arg(&script)
            .arg(&root)
            .output()
            .unwrap();
        assert!(output.status.success(), "tier={tier}: {output:?}");
    }
    std::fs::remove_dir_all(root).unwrap();
}
