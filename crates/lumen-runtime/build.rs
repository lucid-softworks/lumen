fn main() {
    for key in ["TARGET", "CARGO_CFG_TARGET_VENDOR", "CARGO_CFG_TARGET_ENV"] {
        println!(
            "cargo:rustc-env=LUMEN_{key}={}",
            std::env::var(key).unwrap()
        );
    }
}
