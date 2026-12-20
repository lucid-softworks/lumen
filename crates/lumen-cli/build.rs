//! Export the CLI binary's dynamic symbols so that native addons (`.node` files) loaded at
//! runtime via `dlopen` can resolve their undefined `napi_*` references against the host — the
//! same mechanism the real `node` binary relies on. Without this the linker keeps the `napi_*`
//! symbols internal and an addon fails to load.

// Native builds can use the host loader's packed relative relocation support.
// Avoid requiring a newer loader when cross-compiling or targeting musl.
fn supports_relr() -> bool {
    if std::env::var("HOST") != std::env::var("TARGET")
        || std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("gnu")
    {
        return false;
    }
    let Ok(output) = std::process::Command::new("getconf")
        .arg("GNU_LIBC_VERSION")
        .output()
    else {
        return false;
    };
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .strip_prefix("glibc 2.")
        .and_then(|v| v.parse::<u32>().ok())
        .is_some_and(|minor| minor >= 36)
}

fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    match target_os.as_str() {
        // macOS `ld`: export all global symbols into the dynamic table.
        "macos" => println!("cargo:rustc-link-arg-bins=-Wl,-export_dynamic"),
        // Keep the addon ABI visible without exporting the entire Rust runtime.
        "linux" => {
            if supports_relr() {
                println!("cargo:rustc-link-arg-bins=-Wl,-z,pack-relative-relocs");
            }
            for prefix in ["napi_", "node_api_"] {
                println!("cargo:rustc-link-arg-bins=-Wl,--export-dynamic-symbol={prefix}*");
            }
        }
        _ => {}
    }
}
