#![cfg(windows)]

use std::{fs, process::Command};

#[test]
fn empty_offline_install_uses_user_profile_without_symlink_privileges() {
    let root = std::env::temp_dir().join(format!("lumen-windows-install-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("package.json"), "{}").unwrap();
    let install = || {
        Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .current_dir(&root)
            .env_remove("HOME")
            .env_remove("LUMEN_STORE_DIR")
            .env("USERPROFILE", &root)
            .args(["install", "--offline"])
            .output()
            .unwrap()
    };
    let first = install();
    let second = install();
    let store_exists = root.join(".lumen/store/v1/graphs").is_dir();
    let has_graph_link = root
        .join("node_modules/.lumen/graph")
        .symlink_metadata()
        .is_ok();
    fs::remove_dir_all(&root).unwrap();

    assert!(first.status.success(), "{first:?}");
    assert!(second.status.success(), "{second:?}");
    assert!(String::from_utf8_lossy(&second.stdout).contains("Already up to date"));
    assert!(store_exists);
    assert!(!has_graph_link);
}
