use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "lumen-build-options-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("entry.cjs"), "console.log('ok');").unwrap();
        Self(dir)
    }

    fn build(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lumen-cli"));
        cmd.current_dir(&self.0)
            .env_remove("LUMEN_CPU_AFFINITY")
            .args(["build", "--compile", "entry.cjs"]);
        cmd
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn build_options_require_nonempty_values_without_consuming_other_flags() {
    let fixture = Fixture::new();
    let cases: &[(&[&str], &str)] = &[
        (&["--target"], "--target"),
        (&["--target", "--native"], "--target"),
        (&["--target="], "--target"),
        (&["--outfile"], "--outfile"),
        (&["--outfile", "--native"], "--outfile"),
        (&["--outfile="], "--outfile"),
        (&["-o", "--native"], "-o"),
    ];

    for &(args, option) in cases {
        let output = fixture.build().args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        let expected = format!("build failed: {option} requires a value");
        assert_eq!(
            String::from_utf8_lossy(&output.stderr).trim(),
            expected,
            "{args:?}"
        );
    }
    assert_eq!(fs::read_dir(&fixture.0).unwrap().count(), 1);
}

#[test]
fn build_accepts_explicit_dash_prefixed_output() {
    let fixture = Fixture::new();
    let output = fixture.build().arg("--outfile=--app.exe").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(fixture.0.join("--app.exe").is_file());
}
