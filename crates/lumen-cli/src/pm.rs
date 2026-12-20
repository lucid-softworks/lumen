//! Run the bundled resolver in its own Lumen realm. Only this CLI command
//! exposes the registry and archive operations to JavaScript.
mod store;

use lumen_host::{Ctx, Value};
use lumen_runtime::Runtime;

pub const USAGE: &str = "lumen-cli install [--frozen-lockfile] [--offline]
       lumen-cli add [-D|--save-dev] <name>[@version] ...
       lumen-cli remove <name> ...";

pub fn run() {
    if std::env::args()
        .skip(2)
        .any(|a| matches!(a.as_str(), "-h" | "--help"))
    {
        println!("{USAGE}");
        return;
    }
    let mut runtime = Runtime::new();
    runtime
        .engine()
        .define_global("registryMetadata", 1, metadata);
    runtime.engine().define_global("installArchive", 4, archive);
    super::run_source(
        &mut runtime,
        concat!(
            "(() => {\n",
            include_str!("pm/lockfile.js"),
            "\n",
            include_str!("pm/install.js"),
            "\n})();"
        ),
    );
}

fn metadata(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let url = ctx.coerce_string(&args[0])?;
    let bytes = lumen_web::get_no_redirect(
        &url,
        "application/vnd.npm.install-v1+json, application/json",
    )
    .map_err(|e| ctx.make_error("Error", &e))?;
    String::from_utf8(bytes)
        .map(Value::from_string)
        .map_err(|_| ctx.make_error("Error", "invalid registry response"))
}

fn archive(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let [Value::Str(url), Value::Str(integrity), Value::Str(target), Value::Bool(offline)] = args
    else {
        return Err(ctx.make_error(
            "Error",
            "expected tarball URL, integrity, target and offline flag",
        ));
    };
    store::install(url, integrity, std::path::Path::new(&**target), *offline)
        .map_err(|e| ctx.make_error("Error", format!("{url}: {e}")))?;
    Ok(Value::Undefined)
}
