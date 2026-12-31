fn main() {
    for key in ["TARGET", "CARGO_CFG_TARGET_VENDOR", "CARGO_CFG_TARGET_ENV"] {
        println!(
            "cargo:rustc-env=LUMEN_{key}={}",
            std::env::var(key).unwrap()
        );
    }

    // Only parse fixed runtime sources here. Each process still executes
    // them in its own realm, after installing the corresponding host ops.
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    for name in ["process", "worker", "deno_reads", "error_reporting"] {
        let path = format!("src/{name}.js");
        println!("cargo:rerun-if-changed={path}");
        let source = std::fs::read_to_string(&path).unwrap();
        let bytes = lumen::compile_snapshot(&source)
            .unwrap_or_else(|err| panic!("cannot compile {path}: {err}"));
        let index = lumen::embedded_index(&bytes)
            .unwrap_or_else(|err| panic!("cannot index {path}: {err}"));
        std::fs::write(out.join(format!("{name}.snap")), bytes).unwrap();
        std::fs::write(out.join(format!("{name}.index.rs")), index).unwrap();
    }
}
