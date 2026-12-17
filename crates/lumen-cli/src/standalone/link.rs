//! Compile a target program with the matching runtime sources. Cargo handles
//! build scripts on the host and target libraries through its normal toolchain.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub(super) const RUN_IMAGE: &str = r#"
fn main() {
    let mut runtime = lumen_runtime::Runtime::new();
    if let Err(e) = runtime.run_aot(include_bytes!("app.bin")) {
        eprintln!("Uncaught {e}");
        std::process::exit(1);
    }
}
"#;

pub(super) fn suffix(target: Option<&str>) -> &'static str {
    match target {
        None => std::env::consts::EXE_SUFFIX,
        Some(t) if t.contains("-windows-") => ".exe",
        Some(_) => "",
    }
}

pub(super) fn validate(target: &str) -> Result<(), String> {
    if !matches!(
        target,
        "aarch64-unknown-linux-gnu"
            | "x86_64-unknown-linux-gnu"
            | "aarch64-unknown-linux-musl"
            | "x86_64-unknown-linux-musl"
            | "x86_64-pc-windows-msvc"
            | "x86_64-pc-windows-gnu"
            | "aarch64-apple-darwin"
            | "x86_64-apple-darwin"
    ) {
        return Err(format!(
            "unsupported target {target:?}: use a supported Rust target triple"
        ));
    }
    Ok(())
}

struct Project(PathBuf);
impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn build(
    output: &Path,
    target: Option<&str>,
    rust: &str,
    image: Option<&[u8]>,
) -> Result<(), String> {
    let runtime = std::env::var_os("LUMEN_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../lumen-runtime"));
    let runtime = runtime.canonicalize().map_err(|e| {
        format!("set LUMEN_RUNTIME_DIR to the matching crates/lumen-runtime directory: {e}")
    })?;
    let path = runtime.to_str().ok_or("non-UTF-8 runtime path")?;
    let cache = std::env::var_os("LUMEN_BUILD_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| runtime.join("../../target/standalone"));
    fs::create_dir_all(&cache).map_err(|e| format!("cannot create {}: {e}", cache.display()))?;
    let cache = cache.canonicalize().map_err(|e| e.to_string())?;
    // Keep dependency artifacts shared, but give concurrent builds distinct
    // packages so another process cannot replace our binary before publication.
    let id = std::process::id();
    let name = format!("lumen_app_{id}");
    let dir = cache.join(&name);
    fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let project = Project(dir);
    let dir = &project.0;
    let manifest = format!(
        r#"[workspace]
[package]
name = "{name}"
version = "0.0.0"
edition = "2021"
[[bin]]
name = "{name}"
path = "main.rs"
[dependencies]
lumen-runtime = {{ path = {path:?} }}
[profile.release]
opt-level = 2
panic = "abort"
"#
    );
    fs::write(dir.join("Cargo.toml"), manifest).map_err(|e| e.to_string())?;
    fs::write(dir.join("main.rs"), rust).map_err(|e| e.to_string())?;
    if let Some(image) = image {
        fs::write(dir.join("app.bin"), image).map_err(|e| e.to_string())?;
    }
    let mut cmd = Command::new("cargo");
    cmd.current_dir(dir)
        .args(["build", "--release", "--target-dir"])
        .arg(&cache)
        .env_remove("CARGO_BUILD_TARGET");
    let mut dest = cache.clone();
    if let Some(t) = target {
        cmd.args(["--target", t]);
        dest.push(t);
    }
    let result = cmd
        .output()
        .map_err(|e| format!("native builds need Cargo and Rust: {e}"))?;
    if !result.status.success() {
        return Err(format!(
            "target build failed (check the target standard library and linker)\n{}",
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    let binary = dest
        .join("release")
        .join(format!("{name}{}", suffix(target)));
    let file = fs::File::open(&binary).map_err(|e| format!("{}: {e}", binary.display()))?;
    let result =
        super::publish(output, file, None).map_err(|e| format!("{}: {e}", output.display()));
    let _ = fs::remove_file(&binary);
    let release = dest.join("release");
    let _ = fs::remove_file(release.join(format!("{name}.d")));
    // Cargo also hard-links the final application under deps. Keep runtime
    // libraries cached without retaining an executable per invocation.
    let prefix = format!("{name}-");
    if let Ok(files) = fs::read_dir(release.join("deps")) {
        for entry in files.flatten() {
            if entry.file_name().to_string_lossy().starts_with(&prefix) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    result
}
