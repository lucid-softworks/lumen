//! CLI opt-in shared by the main realm and workers. Each realm gets fresh JS objects.
use lumen_host::{Engine, Value};
use std::sync::OnceLock;

#[derive(Default)]
pub struct DenoOptions {
    pub args: Vec<String>,
}

static OPTIONS: OnceLock<DenoOptions> = OnceLock::new();

pub fn enable_deno(options: DenoOptions) {
    assert!(
        OPTIONS.set(options).is_ok(),
        "Deno compatibility already enabled"
    );
}

pub(crate) fn install(engine: &mut Engine) {
    let Some(options) = OPTIONS.get() else { return };
    let global = engine.global_this();
    let ctx = engine.ctx();
    let deno = Value::Obj(ctx.new_object());
    let args = ctx.make_array(
        options
            .args
            .iter()
            .cloned()
            .map(Value::from_string)
            .collect(),
    );
    let _ = ctx.set_member(&deno, "args", args);
    let version = Value::Obj(ctx.new_object());
    let _ = ctx.set_member(&version, "deno", Value::str("2.5.6"));
    let _ = ctx.set_member(&version, "lumen", Value::str(env!("CARGO_PKG_VERSION")));
    let _ = ctx.set_member(&deno, "version", version);
    let build = Value::Obj(ctx.new_object());
    for (key, value) in [
        ("target", env!("LUMEN_TARGET")),
        ("arch", std::env::consts::ARCH),
        (
            "os",
            if cfg!(target_os = "macos") {
                "darwin"
            } else {
                std::env::consts::OS
            },
        ),
        ("vendor", env!("LUMEN_CARGO_CFG_TARGET_VENDOR")),
        ("env", env!("LUMEN_CARGO_CFG_TARGET_ENV")),
    ] {
        let _ = ctx.set_member(&build, key, Value::str(value));
    }
    let _ = ctx.set_member(&build, "standalone", Value::Bool(false));
    let _ = ctx.set_member(&deno, "build", build);
    let _ = ctx.set_member(&global, "Deno", deno);
}
