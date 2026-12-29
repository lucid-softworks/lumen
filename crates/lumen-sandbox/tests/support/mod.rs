// Provision only a disposable test executable, never change the original's signature or ACL.
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn stage(binary: &Path) -> PathBuf {
    let dir = binary
        .parent()
        .unwrap()
        .join(format!("sandbox-test-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join(format!("worker{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(binary, &path).unwrap();
    #[cfg(target_os = "macos")]
    let status = Command::new("/usr/bin/codesign")
        .args([
            "--force",
            "--sign",
            "-",
            "--identifier",
            "org.lumenjs.sandbox-test",
            "--entitlements",
            concat!(env!("CARGO_MANIFEST_DIR"), "/sandbox.entitlements"),
        ])
        .arg(&path)
        .status()
        .unwrap();
    #[cfg(windows)]
    let status = Command::new("icacls.exe")
        .arg(&path)
        .args(["/grant", "*S-1-15-2-1:(RX)"])
        .status()
        .unwrap();
    assert!(status.success());
    path
}
