//! Startup arguments and grants shared by the main realm and workers. Each realm gets fresh JS objects.
use lumen_host::{CompletionSender, Ctx, Engine, TaskRegistry, Value};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Default)]
pub struct DenoOptions {
    pub args: Vec<String>,
    pub env: Vec<String>,
    pub read: Vec<PathBuf>,
}

static OPTIONS: OnceLock<DenoOptions> = OnceLock::new();

pub fn configure_deno(options: DenoOptions) {
    assert!(
        OPTIONS.set(options).is_ok(),
        "Deno arguments and grants already configured"
    );
}

pub(crate) fn install(engine: &mut Engine) {
    let options = OPTIONS.get_or_init(DenoOptions::default);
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
    install_reads(engine);
}

enum FileContents {
    Bytes(Vec<u8>),
    Text(String),
}

type ReadResult = Result<FileContents, &'static str>;

fn allowed(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| path.starts_with(root))
}

fn read_file(path: &Path, binary: bool) -> ReadResult {
    let roots = &OPTIONS.get().unwrap().read;
    if roots.is_empty() {
        return Err("NotCapable");
    }
    // Check the resolved target, including symlinks. For missing files require
    // a granted ancestor before revealing that the requested path is absent.
    let resolved = match path.canonicalize() {
        Ok(p) if allowed(&p, roots) => p,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let absolute = std::env::current_dir()
                .map_err(|_| "NotCapable")?
                .join(path);
            for ancestor in absolute.ancestors().skip(1) {
                if let Ok(p) = ancestor.canonicalize() {
                    if allowed(&p, roots) {
                        return Err("NotFound");
                    }
                    break;
                }
            }
            return Err("NotCapable");
        }
        _ => return Err("NotCapable"),
    };
    let map_error = |e: std::io::Error| match e.kind() {
        ErrorKind::NotFound => "NotFound",
        ErrorKind::PermissionDenied => "PermissionDenied",
        ErrorKind::IsADirectory => "IsADirectory",
        _ => "Error",
    };
    let mut file = std::fs::File::open(resolved).map_err(map_error)?;
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let actual = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
            .map_err(|_| "NotCapable")?;
        if !allowed(&actual, roots) {
            return Err("NotCapable");
        }
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(map_error)?;
    if binary {
        return Ok(FileContents::Bytes(bytes));
    }
    // Decode here so an asynchronous text read does this work on its blocking worker.
    if bytes.starts_with(b"\xEF\xBB\xBF") {
        bytes.drain(..3);
    }
    let text = String::from_utf8(bytes)
        .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned());
    Ok(FileContents::Text(text))
}

fn result_value(ctx: &mut Ctx, result: ReadResult) -> Result<Value, Value> {
    match result.map_err(|kind| ctx.make_error("Error", kind))? {
        FileContents::Bytes(bytes) => ctx.make_uint8array(&bytes),
        FileContents::Text(text) => Ok(Value::from_string(text)),
    }
}

fn install_reads(engine: &mut Engine) {
    engine.define_global("__denoEnv", 1, |ctx, _, args| {
        let Some(Value::Str(key)) = args.first() else {
            return Err(ctx.make_error("TypeError", "Expected environment key"));
        };
        let name = key.as_str();
        if !OPTIONS.get().unwrap().env.iter().any(|s| s == name) {
            return Err(ctx.make_error("Error", "NotCapable"));
        }
        Ok(std::env::var(name)
            .map(Value::from_string)
            .unwrap_or(Value::Undefined))
    });
    engine.define_global("__denoRead", 4, |ctx, _, args| {
        let Some(Value::Str(path)) = args.first() else {
            return Err(ctx.make_error("TypeError", "Expected path"));
        };
        let path = PathBuf::from(path.as_str());
        let binary = matches!(args.get(1), Some(Value::Bool(true)));
        let [_, _, resolve, reject] = args else {
            return result_value(ctx, read_file(&path, binary));
        };
        let id = TaskRegistry::register(
            ctx,
            resolve.clone(),
            Some(reject.clone()),
            |ctx, payload| {
                result_value(ctx, *payload.downcast::<ReadResult>().unwrap()).map(|v| vec![v])
            },
            "FSREQCALLBACK",
        )?;
        let sender = ctx.op_state().get::<CompletionSender>().unwrap().clone();
        sender.run_blocking(id, move || Box::new(read_file(&path, binary)));
        Ok(Value::Undefined)
    });
    crate::bootstrap::run(
        engine,
        crate::bootstrap::DENO_READS,
        include_str!("deno_reads.js"),
    );
}
