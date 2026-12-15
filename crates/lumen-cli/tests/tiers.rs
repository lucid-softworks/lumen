use std::process::Command;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn jit_selection_respects_build_default_environment_and_cli() {
    const PROBE: &str = "
        function probe(tierProbeValue) { return tierProbeValue + 1; }
        for (let i = 0; i < 32; i++) probe(i);
        console.log(probe(41));
    ";

    for (env_tier, flag, expect_jit) in [
        (None, None, !cfg!(feature = "bytecode-default")),
        (Some("bytecode"), None, false),
        (Some("jit"), None, true),
        (Some("bytecode"), Some("--tier=jit"), true),
        (Some("jit"), Some("--tier=interp"), false),
    ] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lumen-cli"));
        cmd.env_remove("LUMEN_TIER")
            .env_remove("LUMEN_TIER_THRESHOLD")
            .env("LUMEN_JIT_DUMP", "tierProbeValue");
        if let Some(tier) = env_tier {
            cmd.env("LUMEN_TIER", tier);
        }
        let output = cmd.args(flag).args(["-e", PROBE]).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "42");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            stderr.contains("tierProbeValue"),
            expect_jit,
            "env={env_tier:?}, flag={flag:?}, stderr={stderr}"
        );
    }
}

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
