//! lumen-web — the WinterTC "Minimum Common Web Platform API", incrementally.
//!
//! Pure-JS pieces ship as `js_init` glue (see `src/js/`); Rust backs parsing, crypto, and the
//! network. Conformance checklist against the WinterTC minimum common API:
//!
//! - [x] `console`, timers, `queueMicrotask` (lumen-runtime/lumen-timers)
//! - [x] `DOMException`, `Event`, `CustomEvent`, `EventTarget`, `AbortController`,
//!   `AbortSignal` (incl. `abort()`/`timeout()` statics) — flat target, no capture phase
//! - [x] `TextEncoder` / `TextDecoder` (utf-8 only; `fatal` supported)
//! - [x] `atob` / `btoa`
//! - [x] `structuredClone` (objects/arrays/cycles, Date, RegExp, Map, Set, Error,
//!   ArrayBuffer, typed arrays; ArrayBuffer transfer)
//! - [x] `URL` / `URLSearchParams` (see url.rs for the parser's declared subset — no IDNA)
//! - [x] `performance.now()` (+`timeOrigin`), `navigator.userAgent`
//! - [x] `crypto.getRandomValues` / `crypto.randomUUID` (OS randomness), `crypto.subtle.digest` (SHA-256 only)
//! - [x] `fetch` / `Headers` / `Request` / `Response` — HTTP and certificate-verified HTTPS
//!   through the dynamically loaded system OpenSSL backend
//! - [~] `Lumen.serve` — an HTTP/1.1 *server* (not a WinterTC API; follows the cross-runtime
//!   `serve((request) => Response)` convention of Deno/Bun/Workers). v1 is single-accept,
//!   `Connection: close`, buffered bodies, http only — see `server.rs` for what's deferred.
//! - [~] Streams: `ReadableStream` (default reader, async iteration, `getReader`/`cancel`/
//!   `values`) backing Request/Response bodies. Network response streams pull on demand.
//!   Uploads still require a synchronously readable source.
//! - [ ] `Blob` / `File` / `FormData`, `URLPattern`, `TextEncoderStream`/`TextDecoderStream`,
//!   `crypto.subtle` beyond digest, `WebSocket`, compression streams

use std::time::Instant;

use lumen_host::{ops, sha256, Ctx, Extension, OpState, SpawnHandle, TaskRegistry, Value};

mod encoding;
mod http;
pub use http::{PendingArchive, RegistryClient};
mod server;
#[cfg(target_os = "linux")]
pub use server::{enable_idle_servers, prepare_server_guards};
mod sha1;
mod sse;
mod url;
pub use url::serialize_file_url_suffix;
mod websocket;

/// WebSocket protocol internals — a from-scratch RFC 6455 codec. `websocket::testing` exposes a
/// minimal echo server other crates' tests and benchmarks drive the client against.
pub use websocket::testing as ws_testing;

/// SSE transport internals — `sse::testing` exposes a canned event-stream server for tests.
pub use sse::testing as sse_testing;
// The decoder parses the whole binary format; the MVP interpreter doesn't consume every field yet
// (reserved value-type data, mutability flags, etc.), and a few opcode matches read cleaner as
// explicit lists than ranges.
#[allow(dead_code, clippy::manual_range_patterns)]
mod wasm;
mod wasm_ops;

fn op_capture_context(ctx: &mut Ctx, _: Value, _: &[Value]) -> Result<Value, Value> {
    Ok(ctx.capture_async_context())
}

fn op_run_in_context(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let context = args.first().cloned().unwrap_or(Value::Undefined);
    let callback = args.get(1).cloned().unwrap_or(Value::Undefined);
    let previous = ctx.exchange_async_context(context);
    let outcome = ctx.invoke(callback, Value::Undefined, &[]);
    ctx.exchange_async_context(previous);
    outcome
}

/// Names needed to link a binary module into the host's ESM graph.
pub fn wasm_module_names(bytes: &[u8]) -> Result<(Vec<String>, Vec<String>), String> {
    let module = wasm::decode(bytes)?;
    let mut imports: Vec<_> = module.imports.iter().map(|i| i.module.clone()).collect();
    imports.sort();
    imports.dedup();
    let exports = module.exports.iter().map(|e| e.name.clone()).collect();
    Ok((imports, exports))
}

const WASM_OPS: &[lumen_host::OpDecl] = ops![
    "validate" (1) => wasm_ops::op_validate,
    "compile" (1) => wasm_ops::op_compile,
    "moduleExports" (1) => wasm_ops::op_module_exports,
    "moduleImports" (1) => wasm_ops::op_module_imports,
    "allocMemory" (2) => wasm_ops::op_alloc_memory,
    "allocTable" (2) => wasm_ops::op_alloc_table,
    "allocGlobal" (3) => wasm_ops::op_alloc_global,
    "instantiate" (2) => wasm_ops::op_instantiate,
    "call" (2) => wasm_ops::op_call,
    "memBuffer" (1) => wasm_ops::op_mem_buffer,
    "memGrow" (2) => wasm_ops::op_mem_grow,
    "bindTable" (2) => wasm_ops::bind_table,
    "tableSize" (1) => wasm_ops::op_table_size,
    "globalGet" (1) => wasm_ops::op_global_get,
    "globalSet" (2) => wasm_ops::op_global_set,
];

/// Install WebAssembly in the current realm before running worker scripts.
/// Existing WebAssembly globals are left untouched. Each realm owns its native
/// store, and the embedder drives promise reactions with `Engine::run_microtasks`.
/// This also works independently of [`wasm_extension`].
pub fn install_wasm_in_realm(ctx: &mut Ctx) -> Result<(), Value> {
    let global = ctx.global_this();
    if ctx.has_own_value(&global, &Value::str("WebAssembly"))? {
        return Ok(());
    }
    let ops = ctx.new_object();
    for op in WASM_OPS {
        ctx.def_method(&ops, op.name, op.len, op.f);
    }
    // Pass the private namespace directly to the bundled glue. No temporary
    // global, mutable eval function or other web APIs are required.
    let init = ctx.compile_commonjs(
        "lumen:wasm",
        concat!(
            "'use strict'; const __wasm = exports;\n",
            include_str!("js/wasm.js")
        ),
    )?;
    ctx.invoke(init, Value::Undefined, &[Value::Obj(ops)])?;
    Ok(())
}

/// Install the native WebAssembly store and its JS API without the web bootstrap.
/// Use once per engine, instead of the full web extension which already includes it.
/// The embedder drives promise reactions with `Engine::run_microtasks`.
///
/// ```
/// let mut engine = lumen_host::Engine::new();
/// lumen_host::install(&mut engine, &[lumen_web::wasm_extension()]);
/// ```
pub fn wasm_extension() -> Extension {
    Extension {
        namespaces: &[("__wasm", WASM_OPS)],
        js_init: Some(concat!(
            "(() => { 'use strict'; const __wasm = globalThis.__wasm; delete globalThis.__wasm;\n",
            include_str!("js/wasm.js"),
            "\n})();"
        )),
        ..Extension::new("wasm")
    }
}

pub fn extension() -> Extension {
    Extension {
        name: "web",
        globals: &[],
        namespaces: &[
            (
                "__webAsyncContext",
                ops![
                    "capture" (0) => op_capture_context,
                    "run" (2) => op_run_in_context,
                ],
            ),
            (
                "__perf",
                ops!["now" (0) => op_perf_now, "timeOrigin" (0) => op_time_origin],
            ),
            (
                "__encoding",
                ops![
                    "encode" (1) => op_encode,
                    "structuredClone" (5) => op_structured_clone,
                    "decode" (4) => op_decode,
                    "encodeInto" (2) => encoding::encode_into,
                    "atob" (1) => encoding::atob,
                    "btoa" (1) => encoding::btoa,
                    "nativeEndings" (0) => |_, _, _| Ok(Value::str(if cfg!(windows) { "\r\n" } else { "\n" })),
                ],
            ),
            (
                "__url",
                ops![
                    "parse" (2) => op_url_parse,
                    "usvString" (1) => op_url_usv_string,
                    "decodeFormComponent" (1) => op_decode_form_component,
                ],
            ),
            (
                "__http",
                ops![
                    "request" (6) => op_http_request,
                    "headerName" (1) => op_header_name,
                    "headerValue" (1) => op_header_value,
                ],
            ),
            (
                "__http_server",
                ops![
                    "listen" (3) => server::op_server_listen,
                    "setRef" (2) => server::op_server_ref,
                    "respond" (7) => server::op_server_respond,
                    "close" (1) => server::op_server_close,
                    "closeConnections" (1) => server::op_server_close_connections,
                    "detach" (1) => server::op_server_detach,
                    "watch" (2) => server::op_server_watch,
                    "version" (0) => server::op_server_version,
                ],
            ),
            (
                "__crypto",
                ops![
                    "fill" (1) => op_random_fill,
                    "uuid" (0) => op_uuid,
                    "sha256" (1) => op_sha256,
                    "integrityDigest" (2) => op_integrity_digest,
                ],
            ),
            (
                "__ws",
                ops![
                    "connect" (3) => websocket::op_ws_connect,
                    "send" (2) => websocket::op_ws_send,
                    "close" (3) => websocket::op_ws_close,
                    "terminate" (1) => websocket::op_ws_terminate,
                    "upgrade" (5) => websocket::op_ws_upgrade,
                ],
            ),
            (
                "__sse",
                ops![
                    "connect" (3) => sse::op_sse_connect,
                    "close" (1) => sse::op_sse_close,
                ],
            ),
            (
                "__compress",
                ops![
                    "deflate" (1) => op_deflate,
                    "inflate" (1) => op_inflate,
                    "deflateRaw" (1) => op_deflate_raw,
                    "inflateRaw" (1) => op_inflate_raw,
                    "gzip" (1) => op_gzip,
                    "gunzip" (1) => op_gunzip,
                ],
            ),
            ("__wasm", WASM_OPS),
        ],
        state_init: Some(|state: &mut OpState| {
            state.put(WebState::default());
            state.put(server::ServerRegistry::default());
            state.put(websocket::WsRegistry::default());
            state.put(sse::SseRegistry::default());
        }),
        js_init: Some(JS_GLUE),
        js_init_snapshot: Some(JS_GLUE_SNAPSHOT),
    }
}

/// One IIFE (preamble captures and deletes the raw `__*` namespaces, the rest defines the
/// standard classes over them), assembled by `build.rs` from `src/js/*.js` — the single source
/// of truth. `JS_GLUE` is the fallback source; `JS_GLUE_SNAPSHOT` is its precompiled AST, decoded
/// at boot to skip re-parsing (see `lumen_host::install` / `Engine::eval_snapshot`).
const JS_GLUE: &str = include_str!(concat!(env!("OUT_DIR"), "/web_glue.js"));
static JS_GLUE_SNAPSHOT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/web_glue.snap"));

/// Build-validated function boundaries for this extension's static glue.
pub const GLUE_INDEX: (&[u8], lumen_host::EmbeddedIndex) = (
    JS_GLUE_SNAPSHOT,
    include!(concat!(env!("OUT_DIR"), "/glue_index.rs")),
);

#[derive(Default)]
struct WebState {
    /// `performance.now()`'s monotonic zero point and the wall-clock time (`timeOrigin`, Unix ms)
    /// captured at the same instant — set together on first access.
    start: Option<Instant>,
    time_origin_ms: f64,
    random: lumen_host::OsRandom,
}

impl WebState {
    /// The monotonic clock's zero point, initializing it (and the paired `timeOrigin`) on first use.
    fn clock_start(&mut self) -> Instant {
        if self.start.is_none() {
            self.start = Some(Instant::now());
            self.time_origin_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64() * 1000.0)
                .unwrap_or(0.0);
        }
        self.start.unwrap()
    }
}

fn op_perf_now(ctx: &mut Ctx, _this: Value, _args: &[Value]) -> Result<Value, Value> {
    let state = ctx.host_mut::<WebState>().expect("web state installed");
    let start = state.clock_start();
    Ok(Value::Num(start.elapsed().as_secs_f64() * 1000.0))
}

/// `performance.timeOrigin`: Unix-epoch milliseconds at the monotonic clock's zero point.
fn op_time_origin(ctx: &mut Ctx, _this: Value, _args: &[Value]) -> Result<Value, Value> {
    let state = ctx.host_mut::<WebState>().expect("web state installed");
    state.clock_start();
    Ok(Value::Num(state.time_origin_ms))
}

// ---- encoding ----

fn op_structured_clone(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let [value, excluded, exception, copy_error, transfers] = args else {
        return Err(ctx.make_error("TypeError", "Invalid structured clone arguments"));
    };
    ctx.structured_clone(
        value.clone(),
        excluded,
        exception.clone(),
        copy_error.clone(),
        transfers,
    )
}

fn scalar_text(s: &str) -> std::borrow::Cow<'_, str> {
    lumen_host::engine_to_scalar_string(s)
}

fn op_encode(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let s = ctx.coerce_string(args.first().unwrap_or(&Value::Undefined))?;
    ctx.make_uint8array(scalar_text(&s).as_bytes())
}

/// Retain only a possible unfinished scalar. Invalid prefixes must be
/// decoded (or rejected in fatal mode) in the chunk where they occur.
fn incomplete_utf8(bytes: &[u8]) -> usize {
    for len in 1..=bytes.len().min(3) {
        let tail = &bytes[bytes.len() - len..];
        if tail[0] >= 0xc2 {
            if let Err(error) = std::str::from_utf8(tail) {
                if error.valid_up_to() == 0 && error.error_len().is_none() {
                    return len;
                }
            }
            break;
        }
    }
    0
}

fn op_decode(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let v = args.first().unwrap_or(&Value::Undefined);
    let Some(mut bytes) = ctx.typed_array_bytes(v) else {
        return Err(ctx.make_error("TypeError", "TextDecoder.decode expects a BufferSource"));
    };
    if let Some(mut prefix) = args.get(3).and_then(|v| ctx.typed_array_bytes(v)) {
        prefix.extend_from_slice(&bytes);
        bytes = prefix;
    }
    let fatal = matches!(args.get(1), Some(Value::Bool(true)));
    let stream = matches!(args.get(2), Some(Value::Bool(true)));
    let mut pending = Value::Undefined;
    if stream {
        let len = incomplete_utf8(&bytes);
        if len != 0 {
            let end = bytes.len() - len;
            pending = ctx.make_uint8array(&bytes[end..])?;
            bytes.truncate(end);
        }
    }
    let text = if fatal {
        String::from_utf8(bytes)
            .map_err(|_| ctx.make_error("TypeError", "TextDecoder: invalid utf-8 (fatal)"))?
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let value = scalar_text_value(text);
    if stream {
        Ok(ctx.make_array(vec![value, pending]))
    } else {
        Ok(value)
    }
}

/// Encode external Unicode scalar text as a JavaScript string. The engine's
/// plane-16 surrogate-escape range must store real scalars as UTF-16 pairs.
fn scalar_text_value(text: String) -> Value {
    Value::from_string(lumen_host::scalar_to_engine_string(text))
}

// ---- url ----

/// Convert the engine's UTF-16 string representation to Unicode scalar values.
fn url_scalar_string(s: &str) -> String {
    scalar_text(s).into_owned()
}

/// USVString conversion for the URL glue. Return an engine string, so valid
/// supplementary characters in its internal surrogate-escape range round-trip.
fn op_url_usv_string(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let s = ctx.coerce_string(args.first().unwrap_or(&Value::Undefined))?;
    if !s.as_bytes().contains(&0xf4) {
        return Ok(Value::str(s));
    }
    Ok(scalar_text_value(url_scalar_string(&s)))
}

/// `(input, base?)` -> component object. Throws TypeError, as the URL constructor must.
fn op_url_parse(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let input = url_scalar_string(&ctx.coerce_string(args.first().unwrap_or(&Value::Undefined))?);
    let base = match args.get(1) {
        None | Some(Value::Undefined) => None,
        Some(v) => Some(url_scalar_string(&ctx.coerce_string(v)?)),
    };
    let u = url::parse(&input, base.as_deref())
        .map_err(|e| ctx.make_error("TypeError", format!("URL: {e}")))?;
    let obj = Value::Obj(ctx.new_object());
    let port = u.port.map(|p| p.to_string()).unwrap_or_default();
    let href = u.href();
    let origin = u.origin();
    let _ = ctx.set_member(&obj, "hasAuthority", Value::Bool(u.has_authority));
    for (k, v) in [
        ("scheme", u.scheme),
        ("username", u.username),
        ("password", u.password),
        ("host", u.host),
        ("port", port),
        ("path", u.path),
        ("query", u.query),
        ("fragment", u.fragment),
        ("href", href),
        ("origin", origin),
    ] {
        // The file parser deliberately retains raw scalar components.
        let _ = ctx.set_member(&obj, k, scalar_text_value(v));
    }
    Ok(obj)
}

/// Form decoding preserves stray percent signs and replaces invalid UTF-8.
/// Only a literal '+' is a space, so handle it before decoding escapes.
fn op_decode_form_component(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let input = ctx.coerce_string(args.first().unwrap_or(&Value::Undefined))?;
    let raw = input.as_bytes();
    if !raw.iter().any(|b| matches!(b, b'%' | b'+' | 0xf4)) {
        return Ok(Value::str(input));
    }

    // Cross the engine's surrogate-escape boundary only for plane-16 text.
    let mut bytes = scalar_text(&input).into_owned().into_bytes();
    let (mut read, mut write) = (0, 0);
    while read < bytes.len() {
        let mut byte = bytes[read];
        read += 1;
        if byte == b'+' {
            byte = b' ';
        } else if byte == b'%' && read + 1 < bytes.len() {
            let hi = (bytes[read] as char).to_digit(16);
            let lo = (bytes[read + 1] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                byte = (hi * 16 + lo) as u8;
                read += 2;
            }
        }
        bytes[write] = byte;
        write += 1;
    }
    bytes.truncate(write);
    let text = String::from_utf8(bytes)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    Ok(scalar_text_value(text))
}

// ---- crypto ----

/// `n` cryptographically-random bytes (the WebSocket handshake key needs these, same source as
/// `crypto.getRandomValues`).
pub(crate) fn web_random_bytes(ctx: &mut Ctx, n: usize) -> Result<Vec<u8>, Value> {
    random_bytes(ctx, n)
}

fn random_bytes(ctx: &mut Ctx, n: usize) -> Result<Vec<u8>, Value> {
    let mut buf = vec![0u8; n];
    ctx.host_mut::<WebState>()
        .expect("web state installed")
        .random
        .fill(&mut buf)
        .map_err(|e| ctx.make_error("Error", format!("randomness source failed: {e}")))?;
    Ok(buf)
}

/// Fill the given typed array in place (the glue enforces the 65536-byte quota + returns it).
fn op_random_fill(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let v = args.first().cloned().unwrap_or(Value::Undefined);
    let Some(existing) = ctx.typed_array_bytes(&v) else {
        return Err(ctx.make_error("TypeError", "getRandomValues expects a typed array"));
    };
    let bytes = random_bytes(ctx, existing.len())?;
    ctx.typed_array_set_bytes(&v, &bytes);
    Ok(Value::Undefined)
}

fn op_uuid(ctx: &mut Ctx, _this: Value, _args: &[Value]) -> Result<Value, Value> {
    let mut b = random_bytes(ctx, 16)?;
    b[6] = (b[6] & 0x0f) | 0x40; // version 4
    b[8] = (b[8] & 0x3f) | 0x80; // variant 10
    let h: Vec<String> = b.iter().map(|x| format!("{x:02x}")).collect();
    let s = h.join("");
    Ok(Value::from_string(format!(
        "{}-{}-{}-{}-{}",
        &s[0..8],
        &s[8..12],
        &s[12..16],
        &s[16..20],
        &s[20..32]
    )))
}

fn op_integrity_digest(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    use lumen_host::sha512::{sha512_core, sha512_variant};
    let Some(bytes) = args.first().and_then(|v| ctx.typed_array_bytes(v)) else {
        return Err(ctx.make_error("TypeError", "digest expects a BufferSource"));
    };
    let variant = if matches!(args.get(1), Some(Value::Bool(true))) {
        1
    } else {
        0
    };
    let (init, len) = sha512_variant(variant);
    ctx.make_uint8array(&sha512_core(&bytes, init, len))
}

fn op_sha256(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let v = args.first().unwrap_or(&Value::Undefined);
    let Some(bytes) = ctx.typed_array_bytes(v) else {
        return Err(ctx.make_error("TypeError", "digest expects a BufferSource"));
    };
    let digest = sha256::sha256(&bytes);
    ctx.make_uint8array(&digest)
}

// ---- compression (DEFLATE/zlib/gzip, backing CompressionStream/DecompressionStream) ----

fn compress_op(ctx: &mut Ctx, args: &[Value], codec: fn(&[u8]) -> Vec<u8>) -> Result<Value, Value> {
    let v = args.first().unwrap_or(&Value::Undefined);
    let Some(bytes) = ctx.typed_array_bytes(v) else {
        return Err(ctx.make_error("TypeError", "compression expects a BufferSource"));
    };
    ctx.make_uint8array(&codec(&bytes))
}

fn decompress_op(
    ctx: &mut Ctx,
    args: &[Value],
    codec: fn(&[u8]) -> Result<Vec<u8>, String>,
) -> Result<Value, Value> {
    let v = args.first().unwrap_or(&Value::Undefined);
    let Some(bytes) = ctx.typed_array_bytes(v) else {
        return Err(ctx.make_error("TypeError", "decompression expects a BufferSource"));
    };
    match codec(&bytes) {
        Ok(out) => ctx.make_uint8array(&out),
        Err(e) => Err(ctx.make_error("TypeError", e)),
    }
}

fn op_deflate(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    compress_op(ctx, a, lumen_host::deflate::zlib_compress)
}
fn op_inflate(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    decompress_op(ctx, a, lumen_host::deflate::zlib_decompress)
}
fn op_deflate_raw(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    compress_op(ctx, a, lumen_host::deflate::deflate)
}
fn op_inflate_raw(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    decompress_op(ctx, a, lumen_host::deflate::inflate)
}
fn op_gzip(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    compress_op(ctx, a, lumen_host::deflate::gzip_compress)
}
fn op_gunzip(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    decompress_op(ctx, a, lumen_host::deflate::gzip_decompress)
}

// ---- fetch ----

// RFC 9110 token grammar shared by the wire parser and Fetch Headers.
fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

// The JS callers perform String conversion before entering these operations.
// Reuse the original value when normalization would leave it unchanged.
fn op_header_name(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let Some(Value::Str(name)) = args.first() else {
        return Err(ctx.make_error("TypeError", "expected a header name"));
    };
    let name = name.as_str();
    if !valid_header_name(name) {
        return Err(ctx.make_error("TypeError", format!("invalid header name '{name}'")));
    }
    Ok(if name.bytes().any(|b| b.is_ascii_uppercase()) {
        Value::from_string(name.to_ascii_lowercase())
    } else {
        args[0].clone()
    })
}

fn op_header_value(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let Some(Value::Str(value)) = args.first() else {
        return Err(ctx.make_error("TypeError", "expected a header value"));
    };
    let raw = value.as_str();
    let trimmed = raw.trim_matches([' ', '\t', '\n', '\r']);
    if trimmed.contains(['\0', '\n', '\r']) {
        // Values may contain credentials. Never include them in diagnostics.
        return Err(ctx.make_error("TypeError", "invalid header value"));
    }
    Ok(if trimmed.len() == raw.len() {
        args[0].clone()
    } else {
        Value::str(trimmed)
    })
}

/// `(method, url, headerPairs, bodyOrUndefined, resolve, reject, address, proxy, bypass, redirect)`:
/// run the HTTP exchange on the threadpool and settle it through the TaskRegistry.
fn op_http_request(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let method = ctx
        .coerce_string(args.first().unwrap_or(&Value::Undefined))?
        .to_string();
    let target = ctx
        .coerce_string(args.get(1).unwrap_or(&Value::Undefined))?
        .to_string();
    let headers = read_header_pairs(ctx, args.get(2).unwrap_or(&Value::Undefined))?;
    let proxy = match (args.get(7), args.get(8)) {
        (Some(Value::Str(proxy)), Some(Value::Str(bypass))) if !proxy.as_str().is_empty() => {
            Some((proxy.to_string(), bypass.to_string()))
        }
        _ => None,
    };
    let address = match args.get(6) {
        Some(Value::Str(ip)) => Some(
            ip.as_str()
                .parse::<std::net::IpAddr>()
                .map_err(|_| ctx.make_error("TypeError", "Invalid connection address"))?,
        ),
        _ => None,
    };
    let redirect = match args.get(9) {
        Some(Value::Str(mode)) => match mode.as_str() {
            "follow" => http::RedirectMode::Follow,
            "manual" => http::RedirectMode::Manual,
            "error" => http::RedirectMode::Error,
            _ => return Err(ctx.make_error("TypeError", "invalid request redirect mode")),
        },
        None | Some(Value::Undefined) => http::RedirectMode::Follow,
        _ => return Err(ctx.make_error("TypeError", "invalid request redirect mode")),
    };
    let body = match args.get(3) {
        None | Some(Value::Undefined) | Some(Value::Null) => None,
        Some(v) => match ctx.typed_array_bytes(v) {
            Some(bytes) => Some(bytes),
            None => Some(ctx.coerce_string(v)?.as_bytes().to_vec()),
        },
    };
    let (resolve, reject) = match (args.get(4), args.get(5)) {
        (Some(res), Some(rej)) if res.is_callable() && rej.is_callable() => {
            (res.clone(), rej.clone())
        }
        _ => return Err(ctx.make_error("TypeError", "__http.request expects (resolve, reject)")),
    };
    let id = TaskRegistry::register(ctx, resolve, Some(reject), decode_http, "HTTPCLIENTREQUEST")?;
    let spawn = ctx
        .op_state()
        .get::<SpawnHandle>()
        .expect("runtime installs the spawn handle")
        .clone();
    spawn.spawn_blocking(id, move || {
        Box::new(http::request(
            &method,
            &target,
            &headers,
            body.as_deref(),
            address,
            proxy,
            redirect,
        ))
    });
    Ok(Value::Undefined)
}

/// A JS `[[k, v], ...]` array into Rust pairs, via the curated member API.
pub(crate) fn read_header_pairs(ctx: &mut Ctx, v: &Value) -> Result<Vec<(String, String)>, Value> {
    let mut out = Vec::new();
    if v.as_obj().is_none() {
        return Ok(out);
    }
    let len = ctx
        .get_member(v, "length")
        .map_err(|_| ctx.make_error("TypeError", "__http.request: headers must be an array"))?;
    let Value::Num(len) = len else {
        return Ok(out);
    };
    for i in 0..(len as usize) {
        let pair = ctx
            .get_member(v, &i.to_string())
            .unwrap_or(Value::Undefined);
        let k = ctx.get_member(&pair, "0").unwrap_or(Value::Undefined);
        let val = ctx.get_member(&pair, "1").unwrap_or(Value::Undefined);
        out.push((
            ctx.coerce_string(&k)?.to_string(),
            ctx.coerce_string(&val)?.to_string(),
        ));
    }
    Ok(out)
}

// Each callback owns exactly one continuation. Unread bodies hold no worker
// thread or registry task. Dropping the callback releases its connection.
fn body_reader(ctx: &Ctx, body: http::ResponseBody) -> Value {
    let slot = std::cell::RefCell::new(Some(body));
    ctx.new_native_fn(
        "readBody",
        2,
        std::rc::Rc::new(move |ctx, _, args| {
            let Some(body) = slot.take() else {
                return Err(ctx.make_error("TypeError", "body already read"));
            };
            let [resolve, reject, ..] = args else {
                // Cancellation drops this reader without scheduling I/O.
                return Ok(Value::Undefined);
            };
            let id = TaskRegistry::register(
                ctx,
                resolve.clone(),
                Some(reject.clone()),
                decode_chunk,
                "HTTPCLIENTREQUEST",
            )?;
            ctx.op_state()
                .get::<SpawnHandle>()
                .unwrap()
                .clone()
                .spawn_blocking(id, move || Box::new(body.next_chunk()));
            Ok(Value::Undefined)
        }),
    )
}

fn decode_chunk(
    ctx: &mut Ctx,
    payload: Box<dyn std::any::Any + Send>,
) -> Result<Vec<Value>, Value> {
    type Chunk = Result<(Vec<u8>, Option<http::ResponseBody>), String>;
    let (bytes, rest) = (*payload.downcast::<Chunk>().expect("body chunk"))
        .map_err(|message| ctx.make_error("TypeError", message))?;
    let data = ctx.make_uint8array(&bytes)?;
    let next = rest
        .map(|body| body_reader(ctx, body))
        .unwrap_or(Value::Null);
    Ok(vec![ctx.make_array(vec![data, next])])
}

/// Build the raw-response object the JS glue wraps into a `Response`.
fn decode_http(ctx: &mut Ctx, payload: Box<dyn std::any::Any + Send>) -> Result<Vec<Value>, Value> {
    let result = *payload
        .downcast::<Result<http::HttpResponse, http::FetchError>>()
        .expect("http payload");
    let response = match result {
        Ok(r) => r,
        Err(http::FetchError::Other(message)) => return Err(ctx.make_error("TypeError", message)),
        Err(http::FetchError::UnexpectedRedirect) => {
            let cause = ctx.make_error("Error", "unexpected redirect");
            let error = ctx.make_error("TypeError", "fetch failed");
            let _ = ctx.set_member(&error, "cause", cause);
            return Err(error);
        }
        Err(http::FetchError::Refused(message)) => {
            let cause = ctx.make_error("Error", message);
            let _ = ctx.set_member(&cause, "code", Value::str("ECONNREFUSED"));
            let _ = ctx.set_member(&cause, "syscall", Value::str("connect"));
            let error = ctx.make_error("TypeError", "fetch failed");
            let _ = ctx.set_member(&error, "cause", cause);
            return Err(error);
        }
    };
    let obj = Value::Obj(ctx.new_object());
    let _ = ctx.set_member(&obj, "status", Value::Num(response.status as f64));
    let _ = ctx.set_member(&obj, "statusText", Value::from_string(response.status_text));
    let _ = ctx.set_member(&obj, "url", Value::from_string(response.url));
    let _ = ctx.set_member(&obj, "redirected", Value::Bool(response.redirected));
    let pairs: Vec<Value> = response
        .headers
        .into_iter()
        .map(|(k, v)| ctx.make_array(vec![Value::from_string(k), Value::from_string(v)]))
        .collect();
    let headers = ctx.make_array(pairs);
    let _ = ctx.set_member(&obj, "headers", headers);
    if let Some(body) = response.body {
        ctx.member_set(&obj, "readBody", body_reader(ctx, body))?;
    }
    Ok(vec![obj])
}
