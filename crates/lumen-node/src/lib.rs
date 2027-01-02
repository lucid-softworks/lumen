//! lumen-node — `node:` builtin compatibility.
//!
//! The interesting parts are JS (see `src/js/`): the CommonJS `require` implementation with
//! `node_modules` resolution and `package.json` `main`/`exports`, `Buffer`, `node:path`, and
//! `node:fs`/`node:os` shims. Rust backs only what JS can't reach: filesystem *classification*
//! for the resolver (is-file / is-dir, distinct from the fs ops' read/write) and OS facts.
//!
//! Scope, stated honestly (checklist — [ ] = not yet):
//! - [x] CommonJS `require`: core modules, relative/absolute, `node_modules` walk, the module
//!   wrapper via `new Function`, `require.cache`/`require.resolve`/`require.main`, `.js`/
//!   `.json`/`.cjs`
//! - [x] `package.json` `main`; a practical `exports` subset (string, `"."` key,
//!   `require`/`node`/`default` conditions) — [ ] subpath patterns, full conditional exports
//! - [x] `node:path` (posix + win32), `node:os`, `node:fs` (sync + callback + `.promises`)
//! - [x] `Buffer` (from/alloc/concat, utf8·hex·base64·latin1·ascii, slice/write/compare, the
//!   common read/write-int accessors) — [ ] every codec + accessor variant
//! - [x] `global`, `__dirname`/`__filename` (per module)
//! - [x] native addons: `require('./x.node')` dlopens the library and runs its N-API
//!   registration (see `napi.rs` for the implemented `napi_*` surface and `dylib.rs` for the
//!   dependency-free loader) — [ ] the full ~150-function N-API, references, threadsafe funcs
//! - [ ] ESM `import` of `node:` specifiers (this is the CommonJS surface); `require('esm')`

use std::path::Path;

use lumen_host::{ops, Ctx, Extension, SpawnHandle, Value};

use lumen_fs::dispatch;
mod async_context;
mod buffer;
mod bunhash;
mod child;
mod crypto;
mod dns;
mod dylib;
mod events;
mod ffi;
#[path = "../../lumen-runtime/src/jsx.rs"]
mod jsx;
#[cfg(windows)]
mod junction;
mod napi;
pub use napi::cleanup_addons;
mod net;
mod os;
mod password;
pub use password::{sha512_base64, Sha512};
mod path_posix;
mod sqlite;
mod tls;

/// The runtime's blocking-work spawner (threadpool), for async ops.
fn spawn_handle(ctx: &mut Ctx) -> SpawnHandle {
    ctx.op_state()
        .get::<SpawnHandle>()
        .expect("runtime installs the spawn handle")
        .clone()
}

/// Whether this realm has any referenced same-thread Node message ports.
#[derive(Default)]
pub struct PortRef(pub bool);

/// Immutable export names captured before user code can modify the registry.
/// A disabled core name must never fall through to a package.
#[derive(Clone, Default)]
pub struct BuiltinModules(
    pub std::rc::Rc<std::collections::HashMap<String, Option<BuiltinExports>>>,
);

/// Only the source is cached. Evaluation still reads live values from the registry.
pub struct BuiltinExports {
    pub keys: Vec<Value>,
    pub source: std::cell::OnceCell<String>,
}

fn capture_builtin_exports(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let [registry, allowed, Value::Str(process)] = args else {
        return Err(ctx.make_error("TypeError", "Invalid builtin registry"));
    };
    let mut modules = std::collections::HashMap::new();
    let mut names = Vec::new();
    for (name, module) in ctx.map_entries(registry)? {
        let Value::Str(name) = name else { continue };
        let name = name.as_str();
        let key = match name {
            "bun" | "bun:sqlite" => name.to_owned(),
            _ if name.contains(':') => continue,
            _ => {
                names.push(name.to_owned());
                format!("node:{name}")
            }
        };
        if matches!(allowed, Value::Str(list) if !list.split(',').any(|item| item == name)) {
            modules.insert(key, None);
            continue;
        }
        let mut keys = match (name, &module) {
            ("process", _) => process.split(',').map(|k| Value::Str(k.into())).collect(),
            (_, Value::Obj(_)) => ctx.enumerable_own_keys(&module)?,
            _ => Vec::new(),
        };
        // Synthetic exports read each property at evaluation time. Keep service clients lazy.
        if name == "bun" {
            keys.retain(|k| !matches!(k, Value::Str(s) if matches!(s.as_str(), "redis" | "s3" | "sql" | "postgres")));
        }
        modules.insert(
            key,
            Some(BuiltinExports {
                keys,
                source: std::cell::OnceCell::new(),
            }),
        );
    }
    ctx.op_state().put(BuiltinModules(modules.into()));
    Ok(Value::Str(names.join(",").into()))
}

pub fn extension() -> Extension {
    Extension {
        name: "node",
        globals: &[],
        namespaces: &[
            ("__asyncContextOps", async_context::OPS),
            (
                "__node",
                ops![
                    "captureBuiltinExports" (3) => capture_builtin_exports,
                    "vmTimeout" (2) => op_vm_timeout,
                    "cookieFields" (1) => op_cookie_fields,
                    "setPortRef" (1) => |ctx, _, args| {
                        ctx.op_state().put(PortRef(matches!(args.first(), Some(Value::Bool(true)))));
                        Ok(Value::Undefined)
                    },
                    "makeEmit" (4) => events::make_emit,
                    "isFile" (1) => op_is_file,
                    "isDir" (1) => op_is_dir,
                    "stripTypeScript" (1) => op_strip_typescript,
                    "readText" (1) => op_read_text,
                    "readJsonText" (1) => op_read_json_text,
                    "readBytes" (1) => op_read_bytes,
                    "fileAsync" (3) => lumen_fs::op_file_async,
                    "pathAsync" (3) => op_path_async,
                    "readBytesAsync" (3) => op_read_bytes_async,
                    "realpath" (1) => op_realpath,
                    "realpathBytes" (1) => op_realpath_bytes,
                    "loadNativeAddon" (1) => napi::op_load_addon,
                    "stackFrameNames" (2) => op_stack_frame_names,
                    "proxyTarget" (1) => op_proxy_target,
                    "isProxy" (1) => op_is_proxy,
                    "isArrayBuffer" (1) => op_is_array_buffer,
                    "boxedPrimitive" (1) => op_boxed_primitive,
                    "vmRun" (6) => |ctx, _, args| {
                        let [Value::Str(code), proxy, sandbox, names, hook, global, ..] = args else {
                            return Err(ctx.make_error("TypeError", "Invalid VM script arguments"));
                        };
                        ctx.run_sandbox_script(code, proxy, sandbox, names, hook, global)
                    },
                    "vmHas" (2) => op_vm_has,
                    "vmGet" (2) => op_vm_get,
                    "collectGarbage" (0) => op_collect_garbage,
                    "heapObjectCount" (0) => op_heap_object_count,
                    "heapGraph" (0) => op_heap_graph,
                    "arrayBufferStorageBytes" (0) => op_array_buffer_storage_bytes,
                    "glibcVersionRuntime" (0) => op_glibc_version_runtime,
                    "enableCompileCache" (1) => op_enable_compile_cache,
                    "enableErrorStackLimits" (1) => op_enable_error_stack_limits,
                    "errorFrames" (1) => op_error_frames,
                    "getCompileCacheDir" (0) => op_get_compile_cache_dir,
                    "pathNormalizePosix" (1) => path_posix::op_normalize,
                    "pathJoinPosix" (0) => path_posix::op_join,
                    "pathResolvePosix" (0) => path_posix::op_resolve,
                    "pathBasenamePosix" (1) => path_posix::op_basename,
                    "pathRelativePosix" (2) => path_posix::op_relative,
                    "pathDirnamePosix" (1) => path_posix::op_dirname,
                    "bufferFromString" (2) => buffer::op_from_string,
                    "bufferToString" (2) => buffer::op_to_string,
                    "bufferByteLength" (2) => buffer::op_byte_length,
                    "bufferSearch" (6) => buffer::op_search,
                    "bufferCompare" (6) => buffer::op_compare,
                    "bufferValidate" (2) => buffer::op_validate,
                    "drainMicrotasks" (0) => op_drain_microtasks,
                    "transformJsx" (2) => op_transform_jsx,
                    "stat" (3) => op_stat,
                    "lstat" (3) => op_lstat,
                    "rm" (3) => op_rm,
                    "mkdir" (3) => op_mkdir,
                    "rename" (2) => op_rename,
                    "copyFile" (3) => op_copy_file,
                    "readdirTypes" (1) => op_readdir_types,
                    "readlink" (1) => op_readlink,
                    "symlink" (2) => op_symlink,
                    "access" (1) => op_access,
                    "chmod" (2) => op_chmod,
                    "chown" (3) => op_chown,
                    "lchown" (3) => op_lchown,
                    "lchmod" (2) => op_lchmod,
                    "mkdtemp" (1) => op_mkdtemp,
                    "link" (2) => op_link,
                    "utimes" (3) => op_utimes,
                    "lutimes" (3) => op_lutimes,
                    "statfs" (1) => op_statfs,
                ],
            ),
            (
                "__os",
                ops![
                    "info" (0) => op_os_info,
                    "hostname" (0) => os::hostname,
                    "memory" (0) => os::memory,
                    "uptime" (0) => os::uptime,
                    "loadavg" (0) => os::loadavg,
                    "userInfo" (0) => os::user_info,
                    "cpus" (0) => os::cpus,
                    "interfaces" (0) => os::interfaces,
                    "getPriority" (1) => op_os_getpriority,
                    "setPriority" (2) => op_os_setpriority,
                ],
            ),
            (
                "__zlib",
                ops![
                    "bindSync" (4) => op_zlib_bind,
                    "brotliCompress" (1) => op_zlib_brotli_compress,
                    "brotliDecompress" (1) => op_zlib_brotli_decompress,
                    "zstdCompress" (1) => op_zlib_zstd_compress,
                    "zstdDecompress" (1) => op_zlib_zstd_decompress,
                    "crc32" (2) => op_zlib_crc32,
                ],
            ),
            (
                "__ffi",
                ops![
                    "dlopen" (1) => ffi::op_dlopen,
                    "dlsym" (2) => ffi::op_dlsym,
                    "dlclose" (1) => ffi::op_dlclose,
                    "call" (4) => ffi::op_call,
                    "ptr" (2) => ffi::op_ptr,
                    "read" (3) => ffi::op_read,
                    "readCString" (3) => ffi::op_read_cstring,
                    "toArrayBuffer" (3) => ffi::op_to_array_buffer,
                    "toBuffer" (3) => ffi::op_to_buffer,
                    "registerCallback" (3) => ffi::op_register_callback,
                    "unregisterCallback" (1) => ffi::op_unregister_callback,
                    "cc" (2) => ffi::op_cc,
                ],
            ),
            (
                "__bunhash",
                ops![
                    "wyhash" (2) => bunhash::op_wyhash,
                    "cityHash32" (2) => bunhash::op_city_hash32,
                    "cityHash64" (2) => bunhash::op_city_hash64,
                    "xxHash32" (2) => bunhash::op_xx_hash32,
                    "xxHash64" (2) => bunhash::op_xx_hash64,
                    "xxHash3" (2) => bunhash::op_xx_hash3,
                    "murmur32v3" (2) => bunhash::op_murmur32v3,
                    "murmur32v2" (2) => bunhash::op_murmur32v2,
                    "murmur64v2" (2) => bunhash::op_murmur64v2,
                    "rapidhash" (2) => bunhash::op_rapidhash,
                ],
            ),
            ("__child", child::CHILD_OPS),
            ("__net", net::NET_OPS),
            ("__udp", net::UDP_OPS),
            ("__tls", tls::TLS_OPS),
            ("__crypto", crypto::CRYPTO_OPS),
            ("__password", password::PASSWORD_OPS),
            ("__sqlite", sqlite::SQLITE_OPS),
            (
                "__dns",
                ops![
                    "lookup" (4) => dns::op_lookup,
                    "resolve" (6) => dns::op_resolve,
                    "validServer" (1) => dns::op_valid_server,
                    "getServers" (0) => dns::op_get_servers,
                ],
            ),
        ],
        state_init: Some(|state: &mut lumen_host::OpState| {
            state.put(child::ChildRegistry::default());
            state.put(net::NetRegistry::default());
            state.put(net::DgramRegistry::default());
            state.put(tls::TlsRegistry::default());
        }),
        js_init: Some(JS_GLUE),
        js_init_snapshot: Some(JS_GLUE_SNAPSHOT),
    }
}

// Assembled by build.rs from src/js/*.js (single source of truth). JS_GLUE is the fallback
// source; JS_GLUE_SNAPSHOT is its precompiled AST, decoded at boot to skip re-parsing.
const JS_GLUE: &str = include_str!(concat!(env!("OUT_DIR"), "/node_glue.js"));
static JS_GLUE_SNAPSHOT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/node_glue.snap"));

/// Build-validated function boundaries for this extension's static glue.
pub const GLUE_INDEX: (&[u8], lumen_host::EmbeddedIndex) = (
    JS_GLUE_SNAPSHOT,
    include!(concat!(env!("OUT_DIR"), "/glue_index.rs")),
);

fn arg_path(ctx: &mut Ctx, args: &[Value]) -> Result<String, Value> {
    Ok(ctx
        .coerce_string(args.first().unwrap_or(&Value::Undefined))?
        .to_string())
}

// Return alternating names and values to avoid allocating a JS array per field.
// Keep decoding in JS so malformed escapes retain their original spelling.
fn op_cookie_fields(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let Some(Value::Str(header)) = args.first() else {
        return Err(ctx.make_error("TypeError", "Expected a cookie header"));
    };
    let whitespace = |c: char| c.is_whitespace() || c == '\u{feff}';
    let mut fields = Vec::new();
    for field in header.split(';') {
        if let Some((name, value)) = field.split_once('=') {
            fields.push(Value::str(name.trim_matches(whitespace)));
            fields.push(Value::str(value.trim_matches(whitespace)));
        }
    }
    Ok(ctx.make_array(fields))
}

fn op_is_file(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let p = arg_path(ctx, args)?;
    Ok(Value::Bool(Path::new(&p).is_file()))
}

fn op_vm_timeout(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let [callback, Value::Num(ms), ..] = args else {
        return Err(ctx.make_error("TypeError", "Expected a numeric timeout"));
    };
    if ms.fract() != 0.0 || !(1.0..=u32::MAX as f64).contains(ms) {
        return Err(ctx.make_error("RangeError", "timeout must be a positive uint32"));
    }
    ctx.invoke_with_timeout(callback.clone(), *ms as u32)
        .unwrap_or_else(|| {
            let error = ctx.make_error("Error", format!("Script execution timed out after {ms}ms"));
            ctx.member_set(
                &error,
                "code",
                Value::Str("ERR_SCRIPT_EXECUTION_TIMEOUT".into()),
            )?;
            Err(error)
        })
}

fn op_stack_frame_names(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let names = match args {
        [cutoff, Value::Num(limit), ..] => ctx.stack_frame_names_above(cutoff, *limit as usize),
        _ => Vec::new(),
    };
    Ok(ctx.make_array(names))
}

fn op_proxy_target(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    Ok(args
        .first()
        .and_then(|value| ctx.proxy_target_value(value))
        .unwrap_or(Value::Undefined))
}

fn op_is_proxy(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    Ok(Value::Bool(
        ctx.is_proxy_value(args.first().unwrap_or(&Value::Undefined)),
    ))
}

fn op_is_array_buffer(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    Ok(Value::Bool(ctx.is_array_buffer(
        args.first().unwrap_or(&Value::Undefined),
    )))
}

fn op_boxed_primitive(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    Ok(args
        .first()
        .and_then(|value| ctx.boxed_primitive(value))
        .unwrap_or(Value::Undefined))
}

fn op_vm_has(_: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    Ok(Value::Bool(true))
}

fn op_vm_get(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    match args {
        [target, key, ..] => ctx.sandbox_get(target, key),
        _ => Ok(Value::Undefined),
    }
}

fn op_collect_garbage(ctx: &mut Ctx, _this: Value, _args: &[Value]) -> Result<Value, Value> {
    Ok(Value::Num(ctx.collect_garbage_for_host() as f64))
}

fn op_heap_graph(ctx: &mut Ctx, _this: Value, _args: &[Value]) -> Result<Value, Value> {
    Ok(ctx.heap_graph())
}

fn op_heap_object_count(ctx: &mut Ctx, _this: Value, _args: &[Value]) -> Result<Value, Value> {
    Ok(Value::Num(ctx.live_object_count() as f64))
}

fn op_array_buffer_storage_bytes(
    ctx: &mut Ctx,
    _this: Value,
    _args: &[Value],
) -> Result<Value, Value> {
    Ok(Value::Num(ctx.array_buffer_storage_bytes() as f64))
}

fn op_drain_microtasks(ctx: &mut Ctx, _this: Value, _args: &[Value]) -> Result<Value, Value> {
    ctx.drain_microtasks_for_host();
    Ok(Value::Undefined)
}

/// File-aware JSX lowering supplied by the module loader.
pub struct JsxFileTransform(pub fn(&Path, &str) -> Result<String, String>);

fn op_transform_jsx(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let source = ctx
        .coerce_string(args.first().unwrap_or(&Value::Undefined))?
        .to_string();
    let result = match (args.get(1), ctx.op_state().get::<JsxFileTransform>()) {
        (Some(Value::Str(file)), Some(transform)) => {
            (transform.0)(Path::new(file.as_str()), &source)
        }
        _ => jsx::transform(&source, jsx::FACTORY, jsx::FRAGMENT),
    };
    result
        .map(Value::from_string)
        .map_err(|message| ctx.make_error("SyntaxError", message))
}

fn op_is_dir(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let p = arg_path(ctx, args)?;
    Ok(Value::Bool(Path::new(&p).is_dir()))
}

fn op_strip_typescript(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let Some(Value::Str(source)) = args.first() else {
        return Err(ctx.make_error("TypeError", r#"The "code" argument must be of type string"#));
    };
    lumen_typescript::strip_typescript_with_width(source.as_str(), |c| {
        // The engine reserves part of plane 16 for individual surrogate units.
        if c >= '\u{100000}' {
            lumen_host::string_utf16_units(c.encode_utf8(&mut [0; 4])).len()
        } else {
            c.len_utf16()
        }
    })
    .map(Value::from_string)
    .map_err(|error| {
        let exception = ctx.make_error("SyntaxError", error.message());
        if matches!(error, lumen_typescript::StripError::Unsupported(_)) {
            let _ = ctx.set_member(
                &exception,
                "code",
                Value::str("ERR_UNSUPPORTED_TYPESCRIPT_SYNTAX"),
            );
        }
        exception
    })
}

/// Read a module/JSON source as text; a miss is an error the resolver turns into
/// MODULE_NOT_FOUND context.
fn op_read_text(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let p = arg_path(ctx, args)?;
    match std::fs::read_to_string(&p) {
        Ok(s) => Ok(Value::from_string(s)),
        Err(e) => Err(ctx.make_error("Error", format!("cannot read '{p}': {e}"))),
    }
}

/// JSON file contents enter the JavaScript string representation, unlike source text
/// used by the compiler or package metadata used by the native-path resolver.
fn op_read_json_text(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let p = arg_path(ctx, args)?;
    match std::fs::read_to_string(&p) {
        Ok(s) => Ok(Value::from_string(lumen_host::scalar_to_engine_string(s))),
        Err(e) => Err(ctx.make_error("Error", format!("cannot read '{p}': {e}"))),
    }
}

/// Read a file as raw bytes (a Uint8Array), for `fs.readFileSync` without an encoding — the text
/// path corrupts binary. Errors carry the errno `code` Node users switch on.
fn op_read_bytes(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let p = arg_path(ctx, args)?;
    match std::fs::read(&p) {
        Ok(bytes) => ctx.make_uint8array(&bytes),
        Err(e) => Err(read_error(ctx, &p, e)),
    }
}

fn read_error(ctx: &mut Ctx, path: &str, e: std::io::Error) -> Value {
    let op = if e.kind() == std::io::ErrorKind::IsADirectory {
        "read"
    } else {
        "open"
    };
    fs_error(ctx, op, path, &e)
}

struct ReadBufferPrototype(Value);
type FileRead = Result<Vec<u8>, (String, std::io::Error)>;

// Only the path and bytes cross threads. The callback and Buffer prototype
// stay on the originating realm, including on error.
fn op_read_bytes_async(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let [Value::Str(path), callback, proto] = args else {
        return Err(ctx.make_error("TypeError", "Expected path, callback and Buffer prototype"));
    };
    let path = path.to_string();
    let state = ctx.op_state();
    if !state.has::<ReadBufferPrototype>() {
        state.put(ReadBufferPrototype(proto.clone()));
    }
    let id = lumen_host::TaskRegistry::register(
        ctx,
        callback.clone(),
        Some(callback.clone()),
        decode_file_read,
        "FSREQCALLBACK",
    )?;
    spawn_handle(ctx).spawn_blocking(id, move || {
        Box::new(read_file_bytes(&path).map_err(|error| (path, error)))
    });
    Ok(Value::Undefined)
}

// Read a small prefix before asking the filesystem for a size. As in Bun's
// readFile, a short read is not EOF: keep reading until zero, even for pipes.
fn read_file_bytes(path: &str) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    const PREFIX: usize = 4096;
    let mut file = std::fs::File::open(path)?;
    let mut prefix = [0; PREFIX];
    let mut used = 0;
    while used < PREFIX {
        match file.read(&mut prefix[used..]) {
            Ok(0) => return Ok(prefix[..used].to_vec()),
            Ok(n) => used += n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    let mut bytes = prefix.to_vec();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn decode_file_read(
    ctx: &mut Ctx,
    result: Box<dyn std::any::Any + Send>,
) -> Result<Vec<Value>, Value> {
    let bytes = (*result.downcast::<FileRead>().expect("file read result"))
        .map_err(|(path, error)| read_error(ctx, &path, error))?;
    let proto = ctx.host_mut::<ReadBufferPrototype>().unwrap().0.clone();
    Ok(vec![
        Value::Null,
        ctx.make_owned_uint8array_with_proto(bytes, &proto)?,
    ])
}

fn op_path_async(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let [cb, Value::Str(op), args @ ..] = args else {
        return Err(ctx.make_error("TypeError", "expected a path operation"));
    };
    let callback = Some(cb.clone());
    match &**op {
        "realpath" => realpath_io(ctx, args, callback, true),
        "readlink" => readlink_io(ctx, args, callback),
        "access" => access_io(ctx, args, callback),
        "stat" => stat_io(ctx, args, callback),
        "lstat" => lstat_io(ctx, args, callback),
        "mkdir" => mkdir_io(ctx, args, callback),
        "rename" => rename_io(ctx, args, callback),
        "link" => link_io(ctx, args, callback),
        "copyfile" => copy_file_io(ctx, args, callback),
        "symlink" => symlink_io(ctx, args, callback),
        "rm" => rm_io(ctx, args, callback),
        "scandir" => readdir_types_io(ctx, args, callback),
        "chmod" => chmod_io(ctx, args, callback),
        "mkdtemp" => mkdtemp_io(ctx, args, callback),
        "statfs" => statfs_io(ctx, args, callback),
        "chown" => chown_io(ctx, args, callback),
        "lchown" => lchown_io(ctx, args, callback),
        "utimes" => utimes_io(ctx, args, callback),
        "lutimes" => lutimes_io(ctx, args, callback),
        "lchmod" => lchmod_io(ctx, args, callback),
        "unlink" => {
            let p = arg_path(ctx, args)?;
            dispatch(
                ctx,
                callback,
                move || lumen_fs::remove_file(Path::new(&p)).map_err(|e| (p, e)),
                |ctx, result| {
                    result
                        .map(|()| Value::Undefined)
                        .map_err(|(p, e)| fs_error(ctx, "unlink", &p, &e))
                },
            )
        }
        _ => Err(ctx.make_error("TypeError", "unknown path operation")),
    }
}

/// Canonicalize (resolve symlinks) for the module cache key; falls back to the input when the
/// path doesn't exist yet (matching how the JS resolver probes candidates).
fn op_realpath(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    realpath_io(ctx, args, None, false)
}

fn op_realpath_bytes(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    realpath_io(ctx, args, None, true)
}

// Filesystem output encodings consume bytes, not a lossy intermediate string.
// Keep the existing UTF-8 conversion on platforms without Unix byte paths.
fn path_output_bytes(ctx: &mut Ctx, path: &Path) -> Result<Value, Value> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        ctx.make_uint8array(path.as_os_str().as_bytes())
    }
    #[cfg(not(unix))]
    {
        ctx.make_uint8array(path.to_string_lossy().as_bytes())
    }
}

fn realpath_io(
    ctx: &mut Ctx,
    args: &[Value],
    callback: Option<Value>,
    bytes: bool,
) -> Result<Value, Value> {
    let p = arg_path(ctx, args)?;
    dispatch(
        ctx,
        callback,
        move || {
            let result = std::fs::canonicalize(&p);
            (p, result)
        },
        move |ctx, (p, result)| match result {
            Ok(c) if bytes => path_output_bytes(ctx, &c),
            Ok(c) => Ok(Value::from_string(c.to_string_lossy().into_owned())),
            Err(_) => Ok(Value::from_string(p)),
        },
    )
}

/// Build a Stats-shaped object from real filesystem metadata (the JS glue wraps it with the
/// `isFile()`/`isDirectory()`/… methods). `kind` lets the glue answer those without re-probing.
fn stat_object(ctx: &mut Ctx, meta: &std::fs::Metadata, bigint: bool) -> Value {
    let ms = |t: std::io::Result<std::time::SystemTime>| -> f64 {
        t.ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64() * 1000.0)
            .unwrap_or(0.0)
    };
    let ns = |t: std::io::Result<std::time::SystemTime>| -> i128 {
        t.map_or(0, |t| match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(after) => after.as_nanos() as i128,
            Err(before) => -(before.duration().as_nanos() as i128),
        })
    };
    let ft = meta.file_type();
    let kind = if ft.is_file() {
        "file"
    } else if ft.is_dir() {
        "dir"
    } else if ft.is_symlink() {
        "symlink"
    } else {
        "other"
    };
    let o = Value::Obj(ctx.new_object());
    let set = |k: &str, v: i128, ctx: &mut Ctx| {
        let value = if bigint {
            Value::bigint_from_i128(v)
        } else {
            Value::Num(v as f64)
        };
        let _ = ctx.set_member(&o, k, value);
    };
    // Numbers keep the fraction of a millisecond; BigInts carry it in a separate `Ns` field.
    let set_time = |name: &str, ms: f64, ns: i128, ctx: &mut Ctx| {
        if bigint {
            set(&format!("{name}Ms"), ns / 1_000_000, ctx);
            set(&format!("{name}Ns"), ns, ctx);
        } else {
            let _ = ctx.set_member(&o, &format!("{name}Ms"), Value::Num(ms));
        }
    };
    set("size", meta.len() as i128, ctx);
    set_time("mtime", ms(meta.modified()), ns(meta.modified()), ctx);
    set_time("atime", ms(meta.accessed()), ns(meta.accessed()), ctx);
    set_time("birthtime", ms(meta.created()), ns(meta.created()), ctx);
    // The rest of the Node `Stats` fields are OS-specific. Unix reads them straight from the inode;
    // Windows has no inode/uid/gid/mode, so — as Node does — we emulate: `mode` from the read-only
    // attribute + file type, `ino`/`dev` from the file index + volume serial, and 0/defaults for
    // the POSIX-only fields.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        set("mode", meta.mode() as i128, ctx);
        // Unix has no true creation time everywhere; `ctime` is the inode change time.
        set_time(
            "ctime",
            meta.ctime() as f64 * 1000.0 + meta.ctime_nsec() as f64 / 1e6,
            i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec()),
            ctx,
        );
        set("ino", meta.ino() as i128, ctx);
        set("dev", meta.dev() as i128, ctx);
        set("nlink", meta.nlink() as i128, ctx);
        set("uid", meta.uid() as i128, ctx);
        set("gid", meta.gid() as i128, ctx);
        set("rdev", meta.rdev() as i128, ctx);
        set("blksize", meta.blksize() as i128, ctx);
        set("blocks", meta.blocks() as i128, ctx);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
        let readonly = meta.file_attributes() & FILE_ATTRIBUTE_READONLY != 0;
        // POSIX-style mode, matching Node's Windows emulation: type bits | rwx (0o666/0o444 for
        // files, 0o777/0o555 for directories) with the write bits cleared when read-only.
        let type_bits = if ft.is_dir() {
            0o040000
        } else if ft.is_symlink() {
            0o120000
        } else {
            0o100000
        };
        let perm = match (ft.is_dir(), readonly) {
            (true, false) => 0o777,
            (true, true) => 0o555,
            (false, false) => 0o666,
            (false, true) => 0o444,
        };
        set("mode", (type_bits | perm) as i128, ctx);
        // Windows has no change time; Node reports the last-write time here.
        set_time("ctime", ms(meta.modified()), ns(meta.modified()), ctx);
        // `ino`/`dev`/`nlink` come from the by-handle info that stable std doesn't expose (the
        // `windows_by_handle` feature is nightly-only), and lumen takes no `winapi`-style
        // dependency, so report the neutral defaults rather than call into the Win32 API.
        set("ino", 0, ctx);
        set("dev", 0, ctx);
        set("nlink", 1, ctx);
        set("uid", 0, ctx);
        set("gid", 0, ctx);
        set("rdev", 0, ctx);
        set("blksize", 4096, ctx);
        set("blocks", ((meta.len() + 511) / 512) as i128, ctx);
    }
    let _ = ctx.set_member(&o, "kind", Value::str(kind));
    o
}

/// An errno-tagged filesystem error (the `code` Node users switch on), from a `std::io::Error`.
fn fs_error(ctx: &mut Ctx, op: &str, path: &str, e: &std::io::Error) -> Value {
    fs_error_with_dest(ctx, op, path, None, e)
}

/// `fs_error` for the operations that take a second path, which becomes `error.dest`.
fn fs_error_with_dest(
    ctx: &mut Ctx,
    op: &str,
    path: &str,
    dest: Option<&str>,
    e: &std::io::Error,
) -> Value {
    let code = match e.kind() {
        std::io::ErrorKind::InvalidInput => "EINVAL",
        std::io::ErrorKind::NotADirectory => "ENOTDIR",
        std::io::ErrorKind::NotFound => "ENOENT",
        std::io::ErrorKind::PermissionDenied => "EACCES",
        std::io::ErrorKind::AlreadyExists => "EEXIST",
        std::io::ErrorKind::Unsupported => "ENOTSUP",
        std::io::ErrorKind::CrossesDevices => "EXDEV",
        std::io::ErrorKind::StorageFull => "ENOSPC",
        std::io::ErrorKind::IsADirectory => "EISDIR",
        std::io::ErrorKind::DirectoryNotEmpty => "ENOTEMPTY",
        _ => match e.raw_os_error() {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            Some(36) => "ENAMETOOLONG",
            #[cfg(any(target_os = "linux", target_os = "android"))]
            Some(40) => "ELOOP",
            #[cfg(target_vendor = "apple")]
            Some(63) => "ENAMETOOLONG",
            #[cfg(target_vendor = "apple")]
            Some(62) => "ELOOP",
            _ => "EIO",
        },
    };
    let mut message = format!("{code}: {e}, {op} '{path}'");
    if let Some(dest) = dest {
        message.push_str(&format!(" -> '{dest}'"));
    }
    let err = ctx.make_error("Error", message);
    let _ = ctx.set_member(&err, "code", Value::str(code));
    #[cfg(unix)]
    if let Some(errno) = e.raw_os_error() {
        let _ = ctx.set_member(&err, "errno", Value::Num(-f64::from(errno)));
    }
    let _ = ctx.set_member(&err, "path", Value::str(path));
    if let Some(dest) = dest {
        let _ = ctx.set_member(&err, "dest", Value::str(dest));
    }
    let _ = ctx.set_member(&err, "syscall", Value::str(op));
    err
}

/// `stat(path)` — follow symlinks.
fn op_stat(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    stat_io(ctx, args, None)
}

fn stat_io(ctx: &mut Ctx, args: &[Value], callback: Option<Value>) -> Result<Value, Value> {
    let p = arg_path(ctx, args)?;
    let bigint = matches!(args.get(2), Some(Value::Bool(true)));
    let optional = matches!(args.get(1), Some(Value::Bool(true)));
    dispatch(
        ctx,
        callback,
        move || {
            let result = std::fs::metadata(&p);
            (p, result)
        },
        move |ctx, (p, result)| {
            match result {
                Ok(m) => Ok(stat_object(ctx, &m, bigint)),
                // A failed optional lookup should not allocate an Error and capture a stack.
                Err(e)
                    if optional
                        && (e.kind() == std::io::ErrorKind::NotFound
                            || (cfg!(unix) && e.raw_os_error() == Some(20))) =>
                {
                    Ok(Value::Undefined)
                }
                Err(e) => Err(fs_error(ctx, "stat", &p, &e)),
            }
        },
    )
}

/// `lstat(path)` — do not follow symlinks.
fn op_lstat(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    lstat_io(ctx, args, None)
}

fn lstat_io(ctx: &mut Ctx, args: &[Value], callback: Option<Value>) -> Result<Value, Value> {
    let p = arg_path(ctx, args)?;
    let bigint = matches!(args.get(2), Some(Value::Bool(true)));
    let optional = matches!(args.get(1), Some(Value::Bool(true)));
    dispatch(
        ctx,
        callback,
        move || {
            let result = std::fs::symlink_metadata(&p);
            (p, result)
        },
        move |ctx, (p, result)| match result {
            Ok(m) => Ok(stat_object(ctx, &m, bigint)),
            Err(e) if optional && e.kind() == std::io::ErrorKind::NotFound => Ok(Value::Undefined),
            Err(e) => Err(fs_error(ctx, "lstat", &p, &e)),
        },
    )
}

/// `rm(path, recursive, force, rmdir)` — remove a file or directory tree.
/// With `rmdir`, only a directory can be removed.
fn op_rm(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    rm_io(ctx, args, None)
}

fn rm_io(ctx: &mut Ctx, args: &[Value], callback: Option<Value>) -> Result<Value, Value> {
    let p = arg_path(ctx, args)?;
    let recursive = matches!(args.get(1), Some(Value::Bool(true)));
    let force = matches!(args.get(2), Some(Value::Bool(true)));
    let rmdir = matches!(args.get(3), Some(Value::Bool(true)));
    dispatch(
        ctx,
        callback,
        move || {
            // A trailing separator makes even lstat follow the final symlink.
            // Inspect and remove the same unadorned path so recursive deletion
            // never traverses a link before failing to remove it as a directory.
            let trimmed = p.trim_end_matches(std::path::is_separator);
            let path = if trimmed.is_empty() || Path::new(&p).parent().is_none() {
                p.as_str()
            } else {
                trimmed
            };
            let metadata = match std::fs::symlink_metadata(path) {
                Err(e) if recursive && rmdir => return (p, "lstat", Err(e)),
                result => result,
            };
            let result = metadata.and_then(|metadata| {
                if metadata.is_dir() {
                    // Reject a final dot before remove_dir_all can empty the directory
                    // and only then fail to remove the dot entry.
                    #[cfg(unix)]
                    if path == "." || path.ends_with("/.") {
                        return Err(std::io::Error::from_raw_os_error(22));
                    }
                    if recursive {
                        std::fs::remove_dir_all(path)
                    } else {
                        std::fs::remove_dir(path)
                    }
                } else if rmdir {
                    // The OS refuses files and symlinks here and supplies the errno.
                    std::fs::remove_dir(path)
                } else if path.len() != p.len() {
                    Err(std::io::ErrorKind::NotADirectory.into())
                } else {
                    lumen_fs::remove_file(Path::new(path))
                }
            });
            (p, if rmdir { "rmdir" } else { "rm" }, result)
        },
        move |ctx, (p, op, result)| {
            match result {
                Ok(()) => Ok(Value::Undefined),
                // `force` swallows a missing path, as Node's rmSync does.
                Err(e) if force && e.kind() == std::io::ErrorKind::NotFound => Ok(Value::Undefined),
                Err(e) => Err(fs_error(ctx, op, &p, &e)),
            }
        },
    )
}

/// Creates `path` with its missing parents. Returns the first directory that it created, or `None`
/// if all of them existed.
fn create_all(
    builder: &std::fs::DirBuilder,
    path: &Path,
) -> std::io::Result<Option<std::path::PathBuf>> {
    use std::io::ErrorKind;
    // `components` drops a trailing separator or `.`, which cannot be created.
    let wanted: std::path::PathBuf = path.components().collect();
    // Go up to the first parent that exists or can be created.
    let mut missing = Vec::new();
    let mut current = wanted.as_path();
    let mut first = None;
    loop {
        let error = match builder.create(current) {
            Ok(()) => {
                first = Some(current);
                break;
            }
            Err(error) => error,
        };
        let parent = current
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty());
        match parent {
            Some(parent) if error.kind() == ErrorKind::NotFound => {
                missing.push(current);
                current = parent;
                continue;
            }
            _ => {}
        }
        // Look at the path as it was given, as Node does: on Unix, `file/` and `file/.` are not the
        // file, so the reason is another one than for `file`.
        let found = std::fs::metadata(if missing.is_empty() { path } else { current });
        let exists = error.kind() == ErrorKind::AlreadyExists;
        match found {
            Ok(found) if found.is_dir() => break,
            // A file is in the way. Windows does not say so when it is above the path.
            Ok(_) if exists && !missing.is_empty() => return Err(ErrorKind::NotADirectory.into()),
            Err(reason) if exists => return Err(reason),
            _ => return Err(error),
        }
    }
    for path in missing.into_iter().rev() {
        match builder.create(path) {
            Ok(()) => first = first.or(Some(path)),
            // Another thread or process can create it first, and `..` always exists.
            Err(_) if path.is_dir() => {}
            Err(error) => return Err(error),
        }
    }
    Ok(first.map(Path::to_path_buf))
}

/// `mkdir(path, recursive, mode)` — a recursive call returns the first directory that it created.
fn op_mkdir(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    mkdir_io(ctx, args, None)
}

fn mkdir_io(ctx: &mut Ctx, args: &[Value], callback: Option<Value>) -> Result<Value, Value> {
    let p = arg_path(ctx, args)?;
    let recursive = matches!(args.get(1), Some(Value::Bool(true)));
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    if let Some(bits) = args.get(2).and_then(Value::as_num_opt) {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(bits as u32);
    }
    dispatch(
        ctx,
        callback,
        move || {
            let result = if recursive {
                // Windows resolves `..` and `/` before a call, so `parent` has to see the result.
                // It also ignores a separator at the end, so `file/` is the file there.
                #[cfg(windows)]
                let path = std::path::absolute(&p)
                    .map(|path| path.components().collect::<std::path::PathBuf>())
                    .map_err(|_| std::io::ErrorKind::NotFound.into());
                #[cfg(not(windows))]
                let path = Ok(Path::new(&p));
                path.and_then(|path| create_all(&builder, path.as_ref()))
            } else {
                builder.create(&p).map(|()| None)
            };
            (p, result)
        },
        |ctx, (p, result)| match result {
            Ok(first) => Ok(first.map_or(Value::Undefined, |path| {
                Value::from_string(path.to_string_lossy().into_owned())
            })),
            Err(e) => Err(fs_error(ctx, "mkdir", &p, &e)),
        },
    )
}

/// `rename(from, to)`.
fn op_rename(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    rename_io(ctx, args, None)
}

fn rename_io(ctx: &mut Ctx, args: &[Value], callback: Option<Value>) -> Result<Value, Value> {
    let from = arg_path(ctx, args)?;
    let to = ctx
        .coerce_string(args.get(1).unwrap_or(&Value::Undefined))?
        .to_string();
    dispatch(
        ctx,
        callback,
        move || {
            let result = std::fs::rename(&from, &to);
            (from, to, result)
        },
        |ctx, (from, to, result)| match result {
            Ok(()) => Ok(Value::Undefined),
            Err(e) => Err(fs_error_with_dest(ctx, "rename", &from, Some(&to), &e)),
        },
    )
}

// FICLONE is _IOW(0x94, 9, int) on Linux targets using the generic ioctl ABI.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn force_clone(from: &Path, to: &Path, exclusive: bool) -> std::io::Result<()> {
    use std::fs::File;
    use std::io::{Error, ErrorKind};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    extern "C" {
        fn ioctl(fd: i32, request: std::ffi::c_ulong, ...) -> i32;
    }
    let source = File::open(from)?;
    let metadata = source.metadata()?;
    let mut options = File::options();
    options.write(true).create_new(true).mode(0o600);
    let (dest, created) = match options.open(to) {
        Ok(file) => (file, true),
        Err(e) if !exclusive && e.kind() == ErrorKind::AlreadyExists => {
            // Do not truncate an existing destination before knowing cloning works.
            (File::options().write(true).open(to)?, false)
        }
        Err(e) => return Err(e),
    };
    // SAFETY: FICLONE takes the source fd by value. Both files remain open.
    if unsafe { ioctl(dest.as_raw_fd(), 0x4004_9409, source.as_raw_fd()) } < 0 {
        let error = Error::last_os_error();
        if created {
            let _ = std::fs::remove_file(to);
        }
        return Err(match error.raw_os_error() {
            Some(25) => Error::from_raw_os_error(95),
            _ => error,
        });
    }
    dest.set_len(metadata.len())?;
    dest.set_permissions(metadata.permissions())
}

#[cfg(not(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
fn force_clone(_from: &Path, _to: &Path, _exclusive: bool) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(target_os = "macos")]
fn try_clone_exclusive(source: &std::fs::File, to: &Path) -> std::io::Result<bool> {
    use std::os::fd::AsRawFd;

    extern "C" {
        fn fclonefileat(src: i32, dir: i32, dst: *const std::ffi::c_char, flags: u32) -> i32;
    }
    const AT_FDCWD: i32 = -2;
    let dest = std::ffi::CString::new(to.as_os_str().as_encoded_bytes())
        .map_err(|_| std::io::ErrorKind::InvalidInput)?;
    // SAFETY: the source fd and NUL-terminated destination remain live for the call.
    if unsafe { fclonefileat(source.as_raw_fd(), AT_FDCWD, dest.as_ptr(), 0) } == 0 {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    match error.raw_os_error() {
        Some(18 | 45 | 102) => Ok(false), // EXDEV, ENOTSUP, EOPNOTSUPP
        _ => Err(error),
    }
}

#[cfg(target_os = "macos")]
fn copy_with_metadata(source: &std::fs::File, target: &std::fs::File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;

    extern "C" {
        fn fcopyfile(src: i32, dst: i32, state: *mut std::ffi::c_void, flags: u32) -> i32;
    }
    const COPYFILE_ALL: u32 = 0xf; // ACL, stat, extended attributes and data

    // SAFETY: both descriptors are live and null requests an internal copy state.
    if unsafe {
        fcopyfile(
            source.as_raw_fd(),
            target.as_raw_fd(),
            std::ptr::null_mut(),
            COPYFILE_ALL,
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Copy between two handles that are each opened once, as Node does. Renaming or replacing either
/// path during the copy cannot redirect the write.
#[cfg(unix)]
fn copy_handles(from: &Path, to: &Path, exclusive: bool) -> std::io::Result<()> {
    use std::fs::File;
    use std::io::{Error, ErrorKind};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

    let eisdir = || Error::from_raw_os_error(21);
    let mut source = File::open(from)?;
    let metadata = source.metadata()?;
    // fclonefileat refuses existing destinations but can recursively clone directories.
    // Check the same descriptor we pass to the kernel.
    #[cfg(target_os = "macos")]
    if exclusive && metadata.is_file() && try_clone_exclusive(&source, to)? {
        return Ok(());
    }
    // An exclusive copy reports an existing destination first.
    if metadata.is_dir() && !exclusive {
        return Err(eisdir());
    }
    let mut options = File::options();
    options
        .write(true)
        .create_new(true)
        .mode(metadata.permissions().mode());
    let (mut dest, created) = match options.open(to) {
        Ok(file) => (file, true),
        Err(e) if !exclusive && e.kind() == ErrorKind::AlreadyExists => {
            (options.create_new(false).create(true).open(to)?, false)
        }
        Err(e) => return Err(e),
    };
    let mut remove_on_error = created;
    let mut copy = || {
        if metadata.is_dir() {
            return Err(eisdir());
        }
        let existing = dest.metadata()?;
        // Truncating the destination would empty the source.
        if (existing.dev(), existing.ino()) == (metadata.dev(), metadata.ino()) {
            return Ok(());
        }
        if existing.is_file() {
            dest.set_permissions(metadata.permissions())?;
            // Truncating a new file is needless, and makes ext4 flush it on close.
            if !created {
                dest.set_len(0)?;
                remove_on_error = true;
            }
        }
        // Pipes and devices have no size and may have no end. Node copies nothing from them.
        if metadata.is_file() {
            #[cfg(target_os = "macos")]
            if exclusive {
                return copy_with_metadata(&source, &dest);
            }
            std::io::copy(&mut source, &mut dest)?;
        }
        Ok(())
    };
    let result = copy();
    // Like Node, leave no partial copy behind. A destination that still has its contents stays.
    if result.is_err() && remove_on_error {
        let _ = std::fs::remove_file(to);
    }
    result
}

#[cfg(all(unix, not(target_vendor = "apple")))]
fn copy_file(from: &Path, to: &Path, exclusive: bool) -> std::io::Result<()> {
    copy_handles(from, to, exclusive)
}

#[cfg(target_vendor = "apple")]
fn copy_file(from: &Path, to: &Path, exclusive: bool) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;

    // Avoid emptying a file copied onto itself. Exclusive copies need control over
    // destination creation even when cloning fails.
    if let (false, Ok(source)) = (exclusive, std::fs::metadata(from)) {
        let same =
            std::fs::metadata(to).is_ok_and(|d| (d.dev(), d.ino()) == (source.dev(), source.ino()));
        if source.is_file() && !same {
            return std::fs::copy(from, to).map(|_| ());
        }
    }
    copy_handles(from, to, exclusive)
}

/// Compare open handles so hard links and alternate path spellings are covered.
#[cfg(windows)]
fn same_windows_file(from: &Path, to: &Path) -> std::io::Result<bool> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    #[derive(PartialEq)]
    struct FileId {
        volume: u64,
        id: [u8; 16],
    }
    fn identity(file: &std::fs::File) -> std::io::Result<FileId> {
        extern "system" {
            fn GetFileInformationByHandleEx(
                handle: *mut std::ffi::c_void,
                class: i32,
                data: *mut FileId,
                size: u32,
            ) -> i32;
        }
        const FILE_ID_INFO: i32 = 18;
        let mut data = FileId {
            volume: 0,
            id: [0; 16],
        };
        // SAFETY: the handle is live and data has the FILE_ID_INFO layout and size.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FILE_ID_INFO,
                &mut data,
                std::mem::size_of::<FileId>() as u32,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(data)
    }
    let mut options = std::fs::File::options();
    options.access_mode(0);
    let a = options.open(from)?;
    let b = options.open(to)?;
    Ok(a.metadata()?.is_file() && identity(&a)? == identity(&b)?)
}

#[cfg(windows)]
fn copy_file(from: &Path, to: &Path, exclusive: bool) -> std::io::Result<()> {
    if !exclusive {
        // CopyFileW can report ERROR_SHARING_VIOLATION for the same file.
        const ERROR_SHARING_VIOLATION: i32 = 32;
        return match std::fs::copy(from, to) {
            Err(e)
                if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION)
                    && same_windows_file(from, to).unwrap_or(false) =>
            {
                Ok(())
            }
            result => result.map(|_| ()),
        };
    }
    extern "system" {
        fn CopyFileW(existing: *const u16, new: *const u16, fail_if_exists: i32) -> i32;
    }
    use std::os::windows::ffi::OsStrExt;
    fn wide_path(path: &Path) -> std::io::Result<Vec<u16>> {
        let mut raw: Vec<_> = path.as_os_str().encode_wide().collect();
        if raw.is_empty() || raw.contains(&0) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        raw.push(0);
        let bytes = path.as_os_str().as_encoded_bytes();
        if bytes.starts_with(br"\\?\") || bytes.starts_with(br"\\.\") {
            return Ok(raw);
        }
        // Extended paths must be absolute and have no relative components.
        let absolute = std::path::absolute(path)?;
        let wide: Vec<_> = absolute.as_os_str().encode_wide().collect();
        if wide.len() < 260 && raw.len() <= 260 {
            return Ok(raw);
        }
        let (prefix, tail) = if wide.starts_with(&[92, 92]) {
            (r"\\?\UNC\", &wide[2..])
        } else {
            (r"\\?\", &wide[..])
        };
        Ok(prefix
            .encode_utf16()
            .chain(tail.iter().copied())
            .chain([0])
            .collect())
    }
    let from = wide_path(from)?;
    let to = wide_path(to)?;
    // SAFETY: both buffers are NUL-terminated and outlive the call.
    if unsafe { CopyFileW(from.as_ptr(), to.as_ptr(), 1) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// `copyFile(from, to, mode)`.
fn op_copy_file(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    copy_file_io(ctx, args, None)
}

fn copy_file_io(ctx: &mut Ctx, args: &[Value], callback: Option<Value>) -> Result<Value, Value> {
    let from = lumen_fs::path_arg(ctx, args, 0)?;
    let to = lumen_fs::path_arg(ctx, args, 1)?;
    let mode = args.get(2).and_then(Value::as_num_opt).unwrap_or_default() as u32;
    dispatch(
        ctx,
        callback,
        move || {
            let result = if mode & 4 != 0 {
                force_clone(&from, &to, mode & 1 != 0)
            } else {
                copy_file(&from, &to, mode & 1 != 0)
            };
            (from, to, result)
        },
        |ctx, (from, to, result)| {
            result.map(|()| Value::Undefined).map_err(|e| {
                fs_error_with_dest(
                    ctx,
                    "copyfile",
                    &from.to_string_lossy(),
                    Some(&to.to_string_lossy()),
                    &e,
                )
            })
        },
    )
}

/// `readdirTypes(path)` — directory entries as `[name, kind]` pairs for `withFileTypes`.
fn op_readdir_types(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    readdir_types_io(ctx, args, None)
}

fn readdir_types_io(
    ctx: &mut Ctx,
    args: &[Value],
    callback: Option<Value>,
) -> Result<Value, Value> {
    let p = arg_path(ctx, args)?;
    let sorted = matches!(args.get(1), Some(Value::Bool(true)));
    dispatch(
        ctx,
        callback,
        move || {
            let entries = std::fs::read_dir(&p).map_err(|e| (p, e))?;
            let mut items = Vec::new();
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let kind = match entry.file_type() {
                    Ok(ft) if ft.is_dir() => "dir",
                    Ok(ft) if ft.is_symlink() => "symlink",
                    Ok(ft) if ft.is_file() => "file",
                    _ => "other",
                };
                items.push((name, kind));
            }
            // Only readdir requests the same Rust string order as lumen-fs.
            // opendir and glob consume the filesystem's native order.
            if sorted {
                items.sort_by(|a, b| a.0.cmp(&b.0));
            }
            Ok(items)
        },
        |ctx, result: Result<_, (String, std::io::Error)>| {
            let items = result.map_err(|(p, e)| fs_error(ctx, "scandir", &p, &e))?;
            let pairs = items
                .into_iter()
                .map(|(name, kind)| {
                    ctx.make_array(vec![Value::from_string(name), Value::str(kind)])
                })
                .collect();
            Ok(ctx.make_array(pairs))
        },
    )
}

/// `readlink(path)`.
fn op_readlink(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    readlink_io(ctx, args, None)
}

fn readlink_io(ctx: &mut Ctx, args: &[Value], callback: Option<Value>) -> Result<Value, Value> {
    let p = arg_path(ctx, args)?;
    dispatch(
        ctx,
        callback,
        move || {
            let result = std::fs::read_link(&p);
            (p, result)
        },
        |ctx, (p, result)| match result {
            Ok(target) => path_output_bytes(ctx, &target),
            Err(e) => Err(fs_error(ctx, "readlink", &p, &e)),
        },
    )
}

/// `symlink(target, path)`.
fn op_symlink(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    symlink_io(ctx, args, None)
}

fn symlink_io(ctx: &mut Ctx, args: &[Value], callback: Option<Value>) -> Result<Value, Value> {
    let target = arg_path(ctx, args)?;
    let link = ctx
        .coerce_string(args.get(1).unwrap_or(&Value::Undefined))?
        .to_string();
    #[cfg(windows)]
    let kind = match args.get(2) {
        Some(Value::Str(kind)) => Some(kind.to_string()),
        _ => None,
    };
    dispatch(
        ctx,
        callback,
        move || {
            #[cfg(unix)]
            let result = std::os::unix::fs::symlink(&target, &link);
            // Windows has different links for files and directories. Without a type, the target
            // decides, and a relative target starts at the directory of the link.
            #[cfg(windows)]
            let result = {
                use std::os::windows::fs::{symlink_dir, symlink_file};
                let parent = Path::new(&link).parent().unwrap_or(Path::new(""));
                match kind.as_deref() {
                    Some("junction") => junction::create(Path::new(&target), Path::new(&link)),
                    Some("dir") => symlink_dir(&target, &link),
                    None if parent.join(&target).is_dir() => symlink_dir(&target, &link),
                    _ => symlink_file(&target, &link),
                }
            };
            (target, link, result)
        },
        |ctx, (target, link, result)| match result {
            Ok(()) => Ok(Value::Undefined),
            Err(e) => Err(fs_error_with_dest(ctx, "symlink", &target, Some(&link), &e)),
        },
    )
}

/// `access(path)` — existence/readability check; rejects with ENOENT if absent.
fn op_access(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    access_io(ctx, args, None)
}

fn access_io(ctx: &mut Ctx, args: &[Value], callback: Option<Value>) -> Result<Value, Value> {
    let p = arg_path(ctx, args)?;
    dispatch(
        ctx,
        callback,
        move || {
            let result = std::fs::metadata(&p);
            (p, result)
        },
        |ctx, (p, result)| match result {
            Ok(_) => Ok(Value::Undefined),
            Err(e) => Err(fs_error(ctx, "access", &p, &e)),
        },
    )
}

/// `chmod(path, mode)`.
fn op_chmod(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    chmod_io(ctx, args, None)
}

fn chmod_io(ctx: &mut Ctx, args: &[Value], callback: Option<Value>) -> Result<Value, Value> {
    let p = arg_path(ctx, args)?;
    let mode = args.get(1).and_then(|v| v.as_num_opt()).unwrap_or(0.0) as u32;
    dispatch(
        ctx,
        callback,
        move || {
            // Unix applies the full POSIX mode. Windows has no POSIX permissions — the only bit it can
            // honour (as Node does) is read-only: clear it when the owner-write bit is set, set it
            // otherwise.
            #[cfg(unix)]
            let perms = {
                use std::os::unix::fs::PermissionsExt;
                std::fs::Permissions::from_mode(mode)
            };
            #[cfg(windows)]
            let perms = match std::fs::metadata(&p) {
                Ok(m) => {
                    let mut perms = m.permissions();
                    perms.set_readonly(mode & 0o200 == 0);
                    perms
                }
                Err(e) => return (p, Err(e)),
            };
            let result = std::fs::set_permissions(&p, perms);
            (p, result)
        },
        |ctx, (p, result)| match result {
            Ok(()) => Ok(Value::Undefined),
            Err(e) => Err(fs_error(ctx, "chmod", &p, &e)),
        },
    )
}

#[cfg(unix)]
fn ownership_path(
    ctx: &mut Ctx,
    args: &[Value],
    op: &'static str,
    follow: bool,
    callback: Option<Value>,
) -> Result<Value, Value> {
    let path = arg_path(ctx, args)?;
    let uid = args.get(1).and_then(Value::as_num_opt).unwrap_or(0.0) as u32;
    let gid = args.get(2).and_then(Value::as_num_opt).unwrap_or(0.0) as u32;
    dispatch(
        ctx,
        callback,
        move || {
            let result = if follow {
                std::os::unix::fs::chown(&path, Some(uid), Some(gid))
            } else {
                std::os::unix::fs::lchown(&path, Some(uid), Some(gid))
            };
            (path, result)
        },
        move |ctx, (path, result)| {
            result
                .map(|()| Value::Undefined)
                .map_err(|error| fs_error(ctx, op, &path, &error))
        },
    )
}

fn op_chown(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    chown_io(ctx, args, None)
}

fn chown_io(ctx: &mut Ctx, args: &[Value], callback: Option<Value>) -> Result<Value, Value> {
    #[cfg(unix)]
    {
        ownership_path(ctx, args, "chown", true, callback)
    }
    #[cfg(not(unix))]
    {
        let _ = args;
        Err(ctx.make_error("Error", "ENOSYS: chown is not supported on this platform"))
    }
}

fn op_lchown(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    lchown_io(ctx, args, None)
}

fn lchown_io(ctx: &mut Ctx, args: &[Value], callback: Option<Value>) -> Result<Value, Value> {
    #[cfg(unix)]
    {
        ownership_path(ctx, args, "lchown", false, callback)
    }
    #[cfg(not(unix))]
    {
        let _ = args;
        Err(ctx.make_error("Error", "ENOSYS: lchown is not supported on this platform"))
    }
}

fn op_lchmod(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    lchmod_io(ctx, args, None)
}

fn lchmod_io(ctx: &mut Ctx, args: &[Value], callback: Option<Value>) -> Result<Value, Value> {
    let path = arg_path(ctx, args)?;
    let mode = args.get(1).and_then(Value::as_num_opt).unwrap_or(0.0) as u32;
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let c_path = std::ffi::CString::new(std::ffi::OsStr::new(&path).as_bytes())
            .map_err(|_| ctx.make_error("TypeError", "path must not contain NUL bytes"))?;
        dispatch(
            ctx,
            callback,
            move || {
                // SAFETY: c_path remains valid throughout lchmod.
                if unsafe { lchmod(c_path.as_ptr(), mode) } == 0 {
                    Ok(())
                } else {
                    Err((path, std::io::Error::last_os_error()))
                }
            },
            |ctx, result| {
                result
                    .map(|()| Value::Undefined)
                    .map_err(|(path, e)| fs_error(ctx, "lchmod", &path, &e))
            },
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (mode, callback);
        Err(ctx.make_error(
            "Error",
            format!("ENOSYS: lchmod is not supported on this platform, lchmod '{path}'"),
        ))
    }
}

#[cfg(target_os = "macos")]
extern "C" {
    fn lchmod(path: *const std::os::raw::c_char, mode: u32) -> i32;
}

/// Node appends six random characters. Atomic creation handles collisions.
fn op_mkdtemp(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    mkdtemp_io(ctx, args, None)
}

fn mkdtemp_io(ctx: &mut Ctx, args: &[Value], callback: Option<Value>) -> Result<Value, Value> {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let prefix = arg_path(ctx, args)?;
    dispatch(
        ctx,
        callback,
        move || {
            let mut random = lumen_host::OsRandom::default();
            #[cfg(not(unix))]
            let builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            for _ in 0..1000 {
                let mut bytes = [0u8; 6];
                random.fill(&mut bytes).map_err(|e| (prefix.clone(), e))?;
                let mut candidate = prefix.clone();
                candidate.extend(bytes.map(|b| ALPHABET[b as usize % ALPHABET.len()] as char));
                match builder.create(&candidate) {
                    Ok(()) => return Ok(candidate),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err((candidate, e)),
                }
            }
            Err((prefix, std::io::Error::other("exhausted candidates")))
        },
        |ctx, result| {
            result
                .map(Value::from_string)
                .map_err(|(path, e)| fs_error(ctx, "mkdtemp", &path, &e))
        },
    )
}

/// `link(existingPath, newPath)` — create a hard link.
fn op_link(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    link_io(ctx, args, None)
}

fn link_io(ctx: &mut Ctx, args: &[Value], callback: Option<Value>) -> Result<Value, Value> {
    let existing = arg_path(ctx, args)?;
    let new = ctx
        .coerce_string(args.get(1).unwrap_or(&Value::Undefined))?
        .to_string();
    dispatch(
        ctx,
        callback,
        move || {
            let result = std::fs::hard_link(&existing, &new);
            (existing, new, result)
        },
        |ctx, (existing, new, result)| match result {
            Ok(()) => Ok(Value::Undefined),
            Err(e) => Err(fs_error_with_dest(ctx, "link", &existing, Some(&new), &e)),
        },
    )
}

/// `utimes(path, atimeSec, mtimeSec)` / `lutimes(...)` — set access/modification times.
/// Backed by the BSD `utimes(2)`/`lutimes(2)` (present on macOS and glibc Linux); a clean
/// ENOSYS error elsewhere. `lutimes` acts on the link itself rather than its target.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[repr(C)]
struct Timeval {
    tv_sec: i64,
    #[cfg(target_os = "macos")]
    tv_usec: i32,
    #[cfg(target_os = "linux")]
    tv_usec: i64,
}
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn timeval_from_secs(secs: f64) -> Timeval {
    let s = secs.floor();
    let usec = ((secs - s) * 1_000_000.0).round();
    Timeval {
        tv_sec: s as i64,
        tv_usec: usec as _,
    }
}
#[cfg(any(target_os = "macos", target_os = "linux"))]
extern "C" {
    fn utimes(path: *const std::os::raw::c_char, times: *const Timeval) -> i32;
    fn lutimes(path: *const std::os::raw::c_char, times: *const Timeval) -> i32;
}

fn set_times(
    ctx: &mut Ctx,
    args: &[Value],
    follow: bool,
    op: &'static str,
    callback: Option<Value>,
) -> Result<Value, Value> {
    let p = arg_path(ctx, args)?;
    let atime = ctx.coerce_number(args.get(1).unwrap_or(&Value::Undefined))?;
    let mtime = ctx.coerce_number(args.get(2).unwrap_or(&Value::Undefined))?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let c_path = match std::ffi::CString::new(p.clone()) {
            Ok(c) => c,
            Err(_) => return Err(ctx.make_error("Error", "path contains a NUL byte")),
        };
        let times = [timeval_from_secs(atime), timeval_from_secs(mtime)];
        dispatch(
            ctx,
            callback,
            move || {
                // SAFETY: `c_path` is a valid NUL-terminated string; `times` is a 2-element array.
                let rc = unsafe {
                    if follow {
                        utimes(c_path.as_ptr(), times.as_ptr())
                    } else {
                        lutimes(c_path.as_ptr(), times.as_ptr())
                    }
                };
                if rc != 0 {
                    return Err((p, std::io::Error::last_os_error()));
                }
                Ok(())
            },
            move |ctx, result| {
                result
                    .map(|()| Value::Undefined)
                    .map_err(|(p, e)| fs_error(ctx, op, &p, &e))
            },
        )
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (atime, mtime, follow, op);
        let err = ctx.make_error(
            "Error",
            format!("ENOSYS: {op} is not supported on this platform, {op} '{p}'"),
        );
        let _ = ctx.set_member(&err, "code", Value::str("ENOSYS"));
        Err(err)
    }
}

fn op_utimes(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    utimes_io(ctx, args, None)
}

fn utimes_io(ctx: &mut Ctx, args: &[Value], callback: Option<Value>) -> Result<Value, Value> {
    set_times(ctx, args, true, "utime", callback)
}

fn op_lutimes(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    lutimes_io(ctx, args, None)
}

fn lutimes_io(ctx: &mut Ctx, args: &[Value], callback: Option<Value>) -> Result<Value, Value> {
    set_times(ctx, args, false, "lutime", callback)
}

/// `statfs(path)` — filesystem statistics via `statvfs(3)`. Returns the fields Node's
/// `fs.statfs` reports (`type`, `bsize`, `blocks`, `bfree`, `bavail`, `files`, `ffree`);
/// `type` is 0 because `statvfs` carries no filesystem-type magic. Backed on macOS and Linux;
/// a clean ENOSYS error elsewhere. The trailing padding keeps our buffer at least as large as
/// the platform's `struct statvfs`, so the call can never write out of bounds.
#[cfg(target_os = "macos")]
#[repr(C)]
struct Statvfs {
    f_bsize: u64,
    f_frsize: u64,
    f_blocks: u32,
    f_bfree: u32,
    f_bavail: u32,
    f_files: u32,
    f_ffree: u32,
    f_favail: u32,
    f_fsid: u64,
    f_flag: u64,
    f_namemax: u64,
    _pad: [u64; 8],
}
#[cfg(target_os = "linux")]
#[repr(C)]
struct Statvfs {
    f_bsize: u64,
    f_frsize: u64,
    f_blocks: u64,
    f_bfree: u64,
    f_bavail: u64,
    f_files: u64,
    f_ffree: u64,
    f_favail: u64,
    f_fsid: u64,
    f_flag: u64,
    f_namemax: u64,
    _pad: [u64; 8],
}
#[cfg(any(target_os = "macos", target_os = "linux"))]
extern "C" {
    fn statvfs(path: *const std::os::raw::c_char, buf: *mut Statvfs) -> i32;
}

fn op_statfs(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    statfs_io(ctx, args, None)
}

fn statfs_io(ctx: &mut Ctx, args: &[Value], callback: Option<Value>) -> Result<Value, Value> {
    let p = arg_path(ctx, args)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let c_path = match std::ffi::CString::new(p.clone()) {
            Ok(c) => c,
            Err(_) => return Err(ctx.make_error("Error", "path contains a NUL byte")),
        };
        dispatch(
            ctx,
            callback,
            move || {
                let mut buf: std::mem::MaybeUninit<Statvfs> = std::mem::MaybeUninit::zeroed();
                // SAFETY: `c_path` is NUL-terminated; `buf` is a zeroed struct at least as large as the
                // platform's `struct statvfs` (extra trailing padding), so the write stays in bounds.
                let rc = unsafe { statvfs(c_path.as_ptr(), buf.as_mut_ptr()) };
                if rc != 0 {
                    return Err((p, std::io::Error::last_os_error()));
                }
                // SAFETY: statvfs succeeded and the padding was zero initialized.
                Ok(unsafe { buf.assume_init() })
            },
            |ctx, result| {
                let s = result.map_err(|(p, e)| fs_error(ctx, "statfs", &p, &e))?;
                let o = Value::Obj(ctx.new_object());
                let set = |k: &str, v: f64, ctx: &mut Ctx| {
                    let _ = ctx.set_member(&o, k, Value::Num(v));
                };
                set("type", 0.0, ctx);
                set("bsize", s.f_bsize as f64, ctx);
                set("blocks", s.f_blocks as f64, ctx);
                set("bfree", s.f_bfree as f64, ctx);
                set("bavail", s.f_bavail as f64, ctx);
                set("files", s.f_files as f64, ctx);
                set("ffree", s.f_ffree as f64, ctx);
                Ok(o)
            },
        )
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let err = ctx.make_error(
            "Error",
            format!("ENOSYS: statfs is not supported on this platform, statfs '{p}'"),
        );
        let _ = ctx.set_member(&err, "code", Value::str("ENOSYS"));
        Err(err)
    }
}

fn op_enable_error_stack_limits(
    ctx: &mut Ctx,
    _this: Value,
    args: &[Value],
) -> Result<Value, Value> {
    if let Some(ctor) = args.first() {
        ctx.enable_error_stack_limits_for_host(ctor);
    }
    Ok(Value::Undefined)
}

fn op_error_frames(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    Ok(args
        .first()
        .and_then(|v| ctx.error_frames_for_host(v))
        .unwrap_or(Value::Undefined))
}

fn op_get_compile_cache_dir(ctx: &mut Ctx, _this: Value, _args: &[Value]) -> Result<Value, Value> {
    Ok(ctx
        .compile_cache_directory()
        .map(|p| Value::from_string(p.to_string_lossy().into_owned()))
        .unwrap_or(Value::Undefined))
}

fn op_enable_compile_cache(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let root = match args.first() {
        None | Some(Value::Undefined) => {
            #[cfg(unix)]
            let suffix = {
                unsafe extern "C" {
                    fn geteuid() -> u32;
                }
                unsafe { geteuid() }.to_string()
            };
            #[cfg(not(unix))]
            let suffix = String::from("user");
            std::env::temp_dir().join(format!("lumen-compile-cache-{suffix}"))
        }
        Some(_) => std::path::PathBuf::from(arg_path(ctx, args)?),
    };
    let result = ctx.new_object_with_proto(&Value::Null);
    match ctx.enable_compile_cache(&root) {
        Ok(directory) => {
            let _ = ctx.set_member(&result, "status", Value::Num(1.0));
            let root = directory.parent().unwrap_or(&directory);
            let _ = ctx.set_member(
                &result,
                "directory",
                Value::from_string(root.to_string_lossy().into_owned()),
            );
        }
        Err(error) => {
            let _ = ctx.set_member(&result, "status", Value::Num(0.0));
            let _ = ctx.set_member(&result, "message", Value::from_string(error.to_string()));
        }
    }
    Ok(result)
}

/// Report the loaded GNU libc version, not a guessed build/host version. In particular, musl
/// and non-Linux builds must leave the diagnostic header field absent for addon selection.
fn op_glibc_version_runtime(_ctx: &mut Ctx, _this: Value, _args: &[Value]) -> Result<Value, Value> {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        extern "C" {
            fn gnu_get_libc_version() -> *const std::ffi::c_char;
        }
        // SAFETY: glibc returns a non-null pointer to its static, NUL-terminated version string.
        let version = unsafe { std::ffi::CStr::from_ptr(gnu_get_libc_version()) };
        Ok(Value::str(version.to_string_lossy().as_ref()))
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    {
        Ok(Value::Undefined)
    }
}

/// One object of OS facts the JS `os` shim reads (snapshotted like Node's are). `hostname`
/// is separate because it can do I/O.
fn op_os_info(ctx: &mut Ctx, _this: Value, _args: &[Value]) -> Result<Value, Value> {
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    };
    let os_type = match std::env::consts::OS {
        "macos" => "Darwin",
        "linux" => "Linux",
        "windows" => "Windows_NT",
        other => other,
    };
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let (release, version) = os::kernel();

    let obj = Value::Obj(ctx.new_object());
    for (k, v) in [
        ("platform", platform.to_string()),
        ("arch", arch.to_string()),
        ("type", os_type.to_string()),
        ("homedir", os::home()),
        ("tmpdir", os::tmpdir()),
        ("release", release),
        ("version", version),
        (
            "endianness",
            if cfg!(target_endian = "big") {
                "BE"
            } else {
                "LE"
            }
            .to_string(),
        ),
    ] {
        let _ = ctx.set_member(&obj, k, Value::from_string(v));
    }
    let _ = ctx.set_member(&obj, "cpus", Value::Num(cpus as f64));
    Ok(obj)
}

// ---- os.getPriority / os.setPriority, over getpriority(2)/setpriority(2) ----
// std exposes no nice-value API, so reach libc directly (same category as the utimes/statvfs FFI
// above). `PRIO_PROCESS` is 0 on macOS and Linux. Each op returns either the numeric priority /
// undefined on success, or `{ errno, code }` on failure so os.js can build Node's ERR_SYSTEM_ERROR.
#[cfg(any(target_os = "macos", target_os = "linux"))]
extern "C" {
    fn getpriority(which: std::os::raw::c_int, who: std::os::raw::c_uint) -> std::os::raw::c_int;
    fn setpriority(
        which: std::os::raw::c_int,
        who: std::os::raw::c_uint,
        prio: std::os::raw::c_int,
    ) -> std::os::raw::c_int;
}

// The thread-local errno cell, so getpriority's -1 return can be disambiguated from a real error
// (a nice value of -1 is legal). macOS spells the accessor `__error`, Linux `__errno_location`.
#[cfg(target_os = "macos")]
extern "C" {
    #[link_name = "__error"]
    fn errno_location() -> *mut std::os::raw::c_int;
}
#[cfg(target_os = "linux")]
extern "C" {
    #[link_name = "__errno_location"]
    fn errno_location() -> *mut std::os::raw::c_int;
}

/// Map a raw errno to the code string Node reports (the subset getpriority/setpriority raise).
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn priority_errno_code(errno: i32) -> &'static str {
    match errno {
        1 => "EPERM",
        3 => "ESRCH",
        13 => "EACCES",
        22 => "EINVAL",
        _ => "UNKNOWN",
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn priority_error(ctx: &mut Ctx, errno: i32) -> Value {
    let obj = Value::Obj(ctx.new_object());
    let _ = ctx.set_member(&obj, "errno", Value::Num(-(errno as f64)));
    let _ = ctx.set_member(&obj, "code", Value::str(priority_errno_code(errno)));
    obj
}

fn op_os_getpriority(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let pid = ctx.coerce_number(args.first().unwrap_or(&Value::Undefined))? as i64;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        // getpriority can legitimately return -1..-20, so zero errno first and consult it after.
        // SAFETY: errno_location returns a valid pointer to the thread's errno cell; PRIO_PROCESS(0)
        // with a pid touches no memory.
        let rc = unsafe {
            *errno_location() = 0;
            getpriority(0, pid as std::os::raw::c_uint)
        };
        let errno = unsafe { *errno_location() };
        if rc == -1 && errno != 0 {
            return Ok(priority_error(ctx, errno));
        }
        Ok(Value::Num(rc as f64))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = pid;
        Ok(Value::Num(0.0))
    }
}

fn op_os_setpriority(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let pid = ctx.coerce_number(args.first().unwrap_or(&Value::Undefined))? as i64;
    let prio = ctx.coerce_number(args.get(1).unwrap_or(&Value::Undefined))? as i32;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        // SAFETY: PRIO_PROCESS(0) with a pid and an integer priority; no memory is touched.
        let rc = unsafe { setpriority(0, pid as std::os::raw::c_uint, prio) };
        if rc != 0 {
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            return Ok(priority_error(ctx, errno));
        }
        Ok(Value::Undefined)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (pid, prio);
        Ok(Value::Undefined)
    }
}

// ---- node:zlib, over the shared DEFLATE codec ----

fn zlib_compress_op(
    ctx: &mut Ctx,
    args: &[Value],
    codec: fn(&[u8]) -> Vec<u8>,
) -> Result<Value, Value> {
    let v = args.first().unwrap_or(&Value::Undefined);
    let Some(bytes) = ctx.typed_array_bytes(v) else {
        return Err(ctx.make_error("TypeError", "zlib expects a Buffer/TypedArray"));
    };
    ctx.make_uint8array(&codec(&bytes))
}

fn zlib_decompress_op(
    ctx: &mut Ctx,
    args: &[Value],
    codec: fn(&[u8]) -> Result<Vec<u8>, String>,
) -> Result<Value, Value> {
    let v = args.first().unwrap_or(&Value::Undefined);
    let Some(bytes) = ctx.typed_array_bytes(v) else {
        return Err(ctx.make_error("TypeError", "zlib expects a Buffer/TypedArray"));
    };
    match codec(&bytes) {
        Ok(out) => ctx.make_uint8array(&out),
        Err(e) => Err(ctx.make_error("Error", e)),
    }
}

// Bind the realm's Buffer prototype once. A private output allocation can
// be reused after copying into the fresh Buffer returned to the caller.
fn op_zlib_bind(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    use lumen_host::deflate::*;
    let [Value::Str(name), proto, convert, dictionary_bytes] = args else {
        return Err(ctx.make_error("TypeError", "invalid codec binding"));
    };
    let codec: fn(&[u8], &mut Vec<u8>) -> Result<(), String> = match name.as_ref() {
        "deflate" => |data, out| {
            zlib_compress_into(data, out);
            Ok(())
        },
        "gzip" => |data, out| {
            gzip_compress_into(data, out);
            Ok(())
        },
        "deflateRaw" => |data, out| {
            deflate_into(data, out);
            Ok(())
        },
        "inflate" => zlib_decompress_into,
        "gunzip" => gzip_decompress_into,
        "inflateRaw" => inflate_into,
        _ => return Err(ctx.make_error("TypeError", "unknown codec")),
    };
    // Native closure captures are opaque to the cycle collector. Anchor these
    // shared JS helpers in the realm and only capture non-owning handles.
    let global = ctx.global_this();
    let mut bind = |key, value: &Value| {
        ctx.set_realm_value_for_host(&global, key, value.clone());
        std::rc::Rc::downgrade(value.as_obj().expect("zlib binding object"))
    };
    let proto = bind("zlib.bufferPrototype", proto);
    let convert = bind("zlib.convert", convert);
    let dictionary_bytes = bind("zlib.dictionaryBytes", dictionary_bytes);
    let raw = matches!(name.as_ref(), "deflateRaw" | "inflateRaw");
    let compress = name.as_ref() == "deflateRaw";
    Ok(ctx.new_native_fn(
        &format!("{name}Sync"), 1, std::rc::Rc::new(move |ctx, _, args| {
            let unavailable = || ctx.make_error("Error", "zlib realm unavailable");
            let proto = Value::Obj(proto.upgrade().ok_or_else(unavailable)?);
            let dictionary = if raw && args.len() > 1 {
                let dictionary_bytes = Value::Obj(dictionary_bytes.upgrade().ok_or_else(unavailable)?);
                let view = ctx.invoke(dictionary_bytes, Value::Undefined, &args[1..2])?;
                ctx.uint8array_bytes(&view).map(|bytes| {
                    // Snapshot at most one DEFLATE window before input conversion can run JS.
                    bytes[bytes.len().saturating_sub(32 * 1024)..].to_vec()
                })
            } else {
                None
            };
            let input = args.first().unwrap_or(&Value::Undefined);
            let converted;
            let bytes = if let Some(bytes) = ctx.uint8array_bytes(input) {
                bytes
            } else {
                let convert = Value::Obj(convert.upgrade().ok_or_else(|| ctx.make_error("Error", "zlib realm unavailable"))?);
                converted = ctx.invoke(convert, Value::Undefined, std::slice::from_ref(input))?;
                let Some(bytes) = ctx.uint8array_bytes(&converted) else {
                    return Err(ctx.make_error("TypeError", "zlib expects a Buffer/TypedArray"));
                };
                bytes
            };
            thread_local! {
                static OUTPUT: std::cell::Cell<Vec<u8>> = const { std::cell::Cell::new(Vec::new()) };
            }
            let mut out = OUTPUT.take();
            let result = match dictionary.as_deref() {
                Some(dict) if !dict.is_empty() && compress => {
                    deflate_with_dictionary(&bytes, dict, &mut out);
                    Ok(())
                }
                Some(dict) if !dict.is_empty() => inflate_with_dictionary(&bytes, dict, &mut out),
                _ => codec(&bytes, &mut out),
            };
            if let Err(e) = result {
                return Err(ctx.make_error("Error", e));
            }
            // Transfer large allocations into the Buffer. Only small
            // results benefit from keeping the scratch space for reuse.
            if out.len() >= 32 * 1024 || out.capacity() > 256 * 1024 {
                return ctx.make_owned_uint8array_with_proto(out, &proto);
            }
            let result = ctx.make_uint8array_with_proto(&out, &proto);
            out.clear();
            OUTPUT.set(out);
            result
        })
    ))
}

fn op_zlib_brotli_compress(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    zlib_compress_op(ctx, a, lumen_host::brotli::brotli_compress)
}
fn op_zlib_brotli_decompress(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    zlib_decompress_op(ctx, a, lumen_host::brotli::brotli_decompress)
}
fn op_zlib_zstd_compress(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    zlib_compress_op(ctx, a, lumen_host::zstd::zstd_compress)
}
fn op_zlib_zstd_decompress(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    zlib_decompress_op(ctx, a, lumen_host::zstd::zstd_decompress)
}
/// `__zlib.crc32(bytes, seed)` — CRC-32 of `bytes`, optionally continued from `seed`.
fn op_zlib_crc32(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let v = a.first().unwrap_or(&Value::Undefined);
    let Some(bytes) = ctx.typed_array_bytes(v) else {
        return Err(ctx.make_error("TypeError", "zlib.crc32 expects a Buffer/TypedArray"));
    };
    let seed = a.get(1).and_then(|v| v.as_num_opt()).unwrap_or(0.0) as u32;
    Ok(Value::Num(
        lumen_host::deflate::crc32_from(seed, &bytes) as f64
    ))
}
