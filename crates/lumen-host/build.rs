use std::{env, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-check-cfg=cfg(lumen_avx512)");
    // AVX-512 intrinsics stabilized in Rust 1.89. Earlier compilers
    // continue to build the scalar and BMI2 decoders.
    let Some(version) = Command::new(env::var_os("RUSTC").unwrap())
        .arg("--version")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
    else {
        return;
    };
    let mut parts = version
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .split('.');
    if let (Some(major), Some(minor)) = (parts.next(), parts.next()) {
        if (
            major.parse::<u32>().unwrap_or(0),
            minor.parse::<u32>().unwrap_or(0),
        ) >= (1, 89)
        {
            println!("cargo:rustc-cfg=lumen_avx512");
        }
    }
}
