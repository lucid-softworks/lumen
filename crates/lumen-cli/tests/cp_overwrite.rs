use std::{
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn run(case: &str) {
    // Use the same fixture in Lumen and Node. Every case uses its own temp
    // directory and checks the data left behind, not just whether cp threw.
    for tier in ["interp", "bytecode", "jit"] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .args([
                &format!("--tier={tier}"),
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/cp_overwrite.mjs"
                ),
                case,
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{case} on {tier}: copy did not finish");
            }
            thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{case} on {tier}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "passed");
    }
}

#[test]
fn overwrite_options_are_validated_before_copying() {
    run("options");
}

#[test]
fn equivalent_source_and_destination_are_rejected_without_mutation() {
    run("identity");
}

#[cfg(unix)]
#[test]
fn force_replaces_links_and_read_only_files() {
    run("replace");
}

#[cfg(unix)]
#[test]
fn special_files_do_not_remove_an_existing_destination() {
    run("special");
}
