// Provision only a disposable test executable, never change the original's signature or ACL.
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn stage(binary: &Path) -> PathBuf {
    let dir = binary
        .parent()
        .unwrap()
        .join(format!("sandbox-test-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    #[cfg(windows)]
    let path = dir.join("worker.exe");
    #[cfg(target_os = "macos")]
    let bundle = dir.join("Worker.app");
    #[cfg(target_os = "macos")]
    let path = {
        let contents = bundle.join("Contents");
        std::fs::create_dir_all(contents.join("MacOS")).unwrap();
        // Each test executable has a distinct ad-hoc signing identity. Keep
        // the native probe and JS worker in separate App Sandbox containers.
        let id = if binary.file_stem().unwrap() == "lumen-sandbox" {
            "script"
        } else {
            "probe"
        };
        let plist = include_str!("../../Info.plist")
            .replace("org.lumenjs.sandbox", &format!("org.lumenjs.sandbox.{id}"));
        std::fs::write(contents.join("Info.plist"), plist).unwrap();
        contents.join("MacOS/lumen-sandbox")
    };
    std::fs::copy(binary, &path).unwrap();
    #[cfg(target_os = "macos")]
    let status = Command::new("/usr/bin/codesign")
        .args([
            "--force",
            "--sign",
            "-",
            "--generate-entitlement-der",
            "--entitlements",
            concat!(env!("CARGO_MANIFEST_DIR"), "/sandbox.entitlements"),
        ])
        .arg(&bundle)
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
