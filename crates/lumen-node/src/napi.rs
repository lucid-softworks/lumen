//! N-API (Node-API) host implementation — enough of the stable C ABI to load and run Node
//! native addons (`.node` files), with no third-party crate.
//!
//! # How it fits together
//!
//! A `.node` addon is a shared library. [`crate::dylib::DynLib`] `dlopen`s it and resolves its
//! `napi_register_module_v1` entry point; [`op_load_addon`] calls that entry with a fresh
//! [`Env`] and an empty exports object, and returns whatever the addon populated.
//!
//! The addon, in turn, calls back into the `napi_*` C functions defined below. Those symbols are
//! exported from the host executable (lumen-cli is linked with `-export_dynamic` / `-rdynamic`),
//! so the dynamic linker resolves the addon's undefined `napi_*` references against them — the
//! same mechanism the real `node` binary uses. [`keep_napi_exports`] takes each symbol's address
//! so the linker cannot drop them from the static archive.
//!
//! # The handle model
//!
//! - [`napi_env`] is a pointer to an [`Env`], which carries a raw pointer back to the engine
//!   ([`Ctx`]) plus a handle-scope arena of [`Value`]s.
//! - [`napi_value`] is a pointer to one of those `Value`s. Fixed-capacity blocks give each value a stable
//!   address even as the arena grows; the arena keeps it alive for the duration of the call.
//! - [`napi_callback_info`] is a pointer to a [`CbInfo`] holding a native call's `this`, args, and
//!   `data`.
//!
//! # Safety
//!
//! This module executes third-party machine code and speaks a raw C ABI, so it is unavoidably
//! `unsafe`. Only the loop thread may dereference an env or a JS handle. Worker calls
//! use opaque IDs and enqueue native payloads without touching the interpreter. The
//! loop restores the current env frame before calling addon code.

#![allow(non_camel_case_types)]

use std::os::raw::{c_char, c_int, c_void};
use std::rc::Rc;

use lumen_host::{Ctx, NativeClosure, Value};

use crate::dylib::DynLib;

// ---- ABI handle types ------------------------------------------------------------------------

/// `napi_env` — passed to every N-API call; opaque to the addon.
pub type napi_env = *mut Env;
/// `napi_value` — an opaque handle to a JS value (internally `*const Value` into the env arena).
pub type napi_value = *mut c_void;
/// `napi_callback_info` — opaque handle to an in-flight native call's arguments.
pub type napi_callback_info = *mut c_void;
/// `napi_status` — `0` (`napi_ok`) on success.
pub type napi_status = c_int;
/// `napi_handle_scope` — opaque; our arena makes scopes no-ops, so this is a non-null token.
pub type napi_handle_scope = *mut c_void;
/// The addon's C callback: `(env, info) -> return value`.
pub type napi_callback = Option<unsafe extern "C" fn(napi_env, napi_callback_info) -> napi_value>;

// napi_status values (subset of the C enum).
const NAPI_OK: napi_status = 0;
const NAPI_INVALID_ARG: napi_status = 1;
const NAPI_NUMBER_EXPECTED: napi_status = 6;
const NAPI_BOOLEAN_EXPECTED: napi_status = 7;
const NAPI_PENDING_EXCEPTION: napi_status = 10;

// napi_valuetype values (the C enum returned by napi_typeof).
const NAPI_UNDEFINED: c_int = 0;
const NAPI_NULL: c_int = 1;
const NAPI_BOOLEAN: c_int = 2;
const NAPI_NUMBER: c_int = 3;
const NAPI_STRING: c_int = 4;
const NAPI_SYMBOL: c_int = 5;
const NAPI_OBJECT: c_int = 6;
const NAPI_FUNCTION: c_int = 7;
const NAPI_BIGINT: c_int = 9;

/// `NAPI_AUTO_LENGTH` — a length argument meaning "the string is NUL-terminated".
const NAPI_AUTO_LENGTH: usize = usize::MAX;

// ---- env / handle machinery ------------------------------------------------------------------

/// The concrete backing of an [`napi_env`]: a pointer to the engine plus a per-call arena of
/// values that keeps every [`napi_value`] alive for the duration of the call.
pub struct Env {
    interp: *mut Ctx,
    // Never push into a full block. Moving Vec headers during growth or nested calls
    // leaves the backing allocations (and all handles already given to the addon) fixed.
    handles: Vec<Vec<Value>>,
    /// An exception raised by the addon (`napi_throw*`), surfaced to JS once the call returns.
    pending: Option<Value>,
}

impl Env {
    fn new(interp: *mut Ctx) -> Env {
        Env {
            interp,
            handles: Vec::new(),
            pending: None,
        }
    }

    fn handle(&mut self, v: Value) -> napi_value {
        let block = match self.handles.last_mut() {
            Some(block) if block.len() < block.capacity() => block,
            _ => {
                let capacity = if self.handles.is_empty() { 8 } else { 128 };
                self.handles.push(Vec::with_capacity(capacity));
                self.handles.last_mut().unwrap()
            }
        };
        block.push(v);
        block.as_mut_ptr().wrapping_add(block.len() - 1).cast()
    }

    /// Recover `&mut Ctx`. Unsafe: relies on the call happening on the engine's loop thread.
    #[allow(clippy::mut_from_ref)]
    unsafe fn interp<'a>(&self) -> &'a mut Ctx {
        &mut *self.interp
    }
}

// Addons key constructor tables by napi_env. Keep its address stable across
// registration, nested JS calls and worker completions. Restore the previous
// handle scope only after cloning any returned value.
fn with_env<T>(ctx: &mut Ctx, run: impl FnOnce(napi_env) -> T) -> Result<T, Value> {
    let mut frame = Env::new(ctx);
    let state = ctx.op_state();
    if !state.has::<Box<Env>>() {
        state.put(Box::new(Env::new(std::ptr::null_mut())));
    }
    let ptr: napi_env = &mut **state.get_mut::<Box<Env>>().unwrap();
    // SAFETY: the box belongs to this runtime and is only used on the JS thread.
    unsafe {
        // When idle the environment can retain an empty starter block.
        // Nested calls must leave every outer handle at its original address.
        let outermost = (*ptr).interp.is_null();
        if outermost {
            frame.handles = std::mem::take(&mut (*ptr).handles);
        }
        let saved = ptr.replace(frame);
        let result = run(ptr);
        let mut current = ptr.replace(saved);
        if outermost && current.handles.capacity() <= 16 {
            current.handles.truncate(1);
            if let Some(block) = current.handles.first_mut() {
                block.clear();
            }
            (*ptr).handles = current.handles;
        }
        match current.pending {
            Some(e) => Err(e),
            None => Ok(result),
        }
    }
}

/// A native call's arguments, behind an [`napi_callback_info`].
struct CbInfo<'a> {
    this: Value,
    args: &'a [Value],
    data: *mut c_void,
}

/// Clone the `Value` behind a handle. A null handle reads as `undefined`.
unsafe fn value_of(v: napi_value) -> Value {
    if v.is_null() {
        Value::Undefined
    } else {
        (*(v as *const Value)).clone()
    }
}

/// Read addon memory only during the conversion. No borrowed bytes escape
/// the callback, including when the result is stored in the handle arena.
unsafe fn with_bytes<T>(s: *const c_char, len: usize, convert: impl FnOnce(&[u8]) -> T) -> T {
    if s.is_null() {
        convert(&[])
    } else if len == NAPI_AUTO_LENGTH {
        convert(std::ffi::CStr::from_ptr(s).to_bytes())
    } else {
        convert(std::slice::from_raw_parts(s.cast::<u8>(), len))
    }
}

unsafe fn read_utf8(s: *const c_char, len: usize) -> String {
    with_bytes(s, len, |bytes| String::from_utf8_lossy(bytes).into_owned())
}

/// Copy short property keys before a getter or setter can reenter the addon
/// and mutate its own name buffer. Only long or malformed keys need a String.
unsafe fn property_name(s: *const c_char, scratch: &mut [u8; 64]) -> std::borrow::Cow<'_, str> {
    with_bytes(s, NAPI_AUTO_LENGTH, |bytes| {
        if bytes.len() > scratch.len() {
            return std::borrow::Cow::Owned(String::from_utf8_lossy(bytes).into_owned());
        }
        let local = &mut scratch[..bytes.len()];
        local.copy_from_slice(bytes);
        String::from_utf8_lossy(local)
    })
}

/// ECMAScript ToInt32 — the coercion `napi_get_value_int32` applies to a non-integral number.
fn to_int32(n: f64) -> i32 {
    if !n.is_finite() {
        return 0;
    }
    let m = n.trunc().rem_euclid(4294967296.0); // mod 2^32, always in [0, 2^32)
    m as u32 as i32
}

// ---- the JS-function trampoline --------------------------------------------------------------

/// Wrap an addon C callback (`cb` + its `data`) as a lumen function value. When JS calls it, a
/// fresh [`Env`] and [`CbInfo`] are built and the C callback is invoked.
fn make_callback_fn(interp: &mut Ctx, name: &str, cb: napi_callback, data: *mut c_void) -> Value {
    // The raw C pointers are Copy and move into a 'static closure. They are not `Send`, but a
    // NativeClosure runs only on the engine's own `!Send` loop thread, so that is fine.
    let closure = move |ip: &mut Ctx, this: Value, args: &[Value]| -> Result<Value, Value> {
        invoke_napi_callback(ip, cb, data, this, args)
    };
    interp.new_native_fn(name, 0, Rc::new(closure) as Rc<NativeClosure>)
}

/// Drive one call into an addon C callback, translating its return / thrown exception back into
/// the engine's `Result<Value, Value>`.
fn invoke_napi_callback(
    ip: &mut Ctx,
    cb: napi_callback,
    data: *mut c_void,
    this: Value,
    args: &[Value],
) -> Result<Value, Value> {
    let cb = match cb {
        Some(f) => f,
        None => return Ok(Value::Undefined),
    };

    // Callback info is valid only during this synchronous call. Handles
    // returned by napi_get_cb_info still own independent Value clones.
    let mut info = CbInfo { this, args, data };
    with_env(ip, |env| unsafe {
        value_of(cb(env, (&raw mut info).cast()))
    })
}

// ---- the loader op ---------------------------------------------------------------------------

/// Loaded native libraries, kept alive for the process lifetime: an addon's function pointers
/// dangle the moment its library is `dlclose`d, and (like Node) addons are never unloaded.
#[derive(Default)]
pub struct AddonRegistry {
    libs: Vec<std::mem::ManuallyDrop<DynLib>>,
    cleanup: Vec<(CleanupHook, *mut c_void)>,
}

/// Persistent N-API state that outlives individual calls: references (values kept alive past a
/// handle scope), object wraps (native pointers attached to JS objects), promise deferreds, and
/// registered async work. Lives in `OpState`, reached from an [`Env`] via the engine pointer.
#[derive(Default)]
struct NapiState {
    external_memory: i64,
    functions: std::collections::HashSet<usize>,
    refs: Vec<Option<RefEntry>>,
    ref_free: Vec<usize>,
    /// object heap-address → wrapped native pointer (`napi_wrap`). Finalizers are not run:
    /// memory is reclaimed at process exit, which is sufficient for a run-and-exit tool.
    tags: std::collections::HashMap<usize, ([u64; 2], Box<dyn Fn() -> bool>)>,
    wraps: std::collections::HashMap<usize, *mut c_void>,
    deferreds: Vec<Option<Deferred>>,
    async_works: Vec<Option<AsyncWork>>,
}

struct RefEntry {
    value: Value,
    count: u32,
}

struct Deferred {
    resolve: Value,
    reject: Value,
}

struct AsyncWork {
    execute: napi_async_execute_callback,
    complete: napi_async_complete_callback,
    data: *mut c_void,
}

/// `napi_ref` — an opaque handle to a reference; internally `index + 1` (non-null) into
/// `NapiState::refs`.
pub type napi_ref = *mut c_void;
/// `napi_deferred` — the resolve/reject side of a promise; `index + 1` into `NapiState::deferreds`.
pub type napi_deferred = *mut c_void;
/// `napi_async_work` — a registered unit of async work; `index + 1` into `NapiState::async_works`.
pub type napi_async_work = *mut c_void;
/// `napi_threadsafe_function` — opaque identifier for a native callback.
pub type napi_threadsafe_function = *mut c_void;

/// The off-thread half of an async work item: `(env, data)`. Must not touch JS.
pub type napi_async_execute_callback = Option<unsafe extern "C" fn(napi_env, *mut c_void)>;
/// The on-loop-thread half of an async work item: `(env, status, data)`.
pub type napi_async_complete_callback =
    Option<unsafe extern "C" fn(napi_env, napi_status, *mut c_void)>;

/// A property descriptor for `napi_define_class` / `napi_define_properties` (C ABI layout).
#[repr(C)]
pub struct napi_property_descriptor {
    utf8name: *const c_char,
    name: napi_value,
    method: napi_callback,
    getter: napi_callback,
    setter: napi_callback,
    value: napi_value,
    attributes: c_int,
    data: *mut c_void,
}

/// `napi_static` attribute bit — the property lives on the constructor, not the prototype.
const NAPI_STATIC: c_int = 1 << 10;
/// `napi_enumerable` attribute bit.
const NAPI_ENUMERABLE: c_int = 1 << 1;

impl Env {
    /// The process-wide N-API state, lazily installed in `OpState`.
    #[allow(clippy::mut_from_ref)]
    unsafe fn napi_state(&self) -> &mut NapiState {
        let os = (*self.interp).op_state();
        if os.get::<NapiState>().is_none() {
            os.put(NapiState::default());
        }
        os.get_mut::<NapiState>().unwrap()
    }
}

/// Encode a `NapiState` slot index as a non-null opaque handle.
fn encode_slot(idx: usize) -> *mut c_void {
    (idx + 1) as *mut c_void
}

/// Decode an opaque handle back to a slot index (`None` for a null handle).
fn decode_slot(handle: *mut c_void) -> Option<usize> {
    if handle.is_null() {
        None
    } else {
        Some(handle as usize - 1)
    }
}

/// `__node.loadNativeAddon(path)` — dlopen a `.node` addon, run its N-API registration, and
/// return the exports object.
pub fn op_load_addon(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    keep_napi_exports();

    let path = ctx
        .coerce_string(args.first().unwrap_or(&Value::Undefined))?
        .to_string();

    let lib = DynLib::open(&path)
        .map_err(|e| ctx.make_error("Error", format!("cannot load native addon '{path}': {e}")))?;
    let sym = lib.symbol("napi_register_module_v1").ok_or_else(|| {
        ctx.make_error(
            "Error",
            format!("'{path}' is not an N-API addon (no napi_register_module_v1)"),
        )
    })?;

    type Register = unsafe extern "C" fn(napi_env, napi_value) -> napi_value;
    let register: Register = unsafe { std::mem::transmute::<*mut c_void, Register>(sym) };

    // Build the exports object and the call env, then hand control to the addon.
    let exports = Value::Obj(ctx.new_object());
    let result = with_env(ctx, |env| unsafe {
        let handle = (*env).handle(exports.clone());
        let ret = register(env, handle);
        if ret.is_null() {
            exports
        } else {
            value_of(ret)
        }
    });

    // Retain the library so its code stays mapped for the process lifetime.
    if ctx.host_mut::<AddonRegistry>().is_none() {
        ctx.op_state().put(AddonRegistry::default());
    }
    ctx.host_mut::<AddonRegistry>()
        .unwrap()
        .libs
        .push(std::mem::ManuallyDrop::new(lib));

    result
}

// ---- napi_* C ABI surface --------------------------------------------------------------------
//
// Every function here is `#[no_mangle] extern "C"` so a dlopened addon resolves it. They are the
// host side of the N-API contract; see the module docs for the handle model. Unsupported N-API
// functions are simply absent, so an addon that needs one fails loudly at `dlopen` (RTLD_NOW)
// naming the missing symbol, rather than misbehaving at runtime.

// -- value creation --

#[no_mangle]
pub unsafe extern "C" fn napi_get_undefined(env: napi_env, result: *mut napi_value) -> napi_status {
    let env = &mut *env;
    *result = env.handle(Value::Undefined);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_get_null(env: napi_env, result: *mut napi_value) -> napi_status {
    let env = &mut *env;
    *result = env.handle(Value::Null);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_get_global(env: napi_env, result: *mut napi_value) -> napi_status {
    let env = &mut *env;
    let g = env.interp().global_this();
    *result = env.handle(g);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_get_boolean(
    env: napi_env,
    value: bool,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    *result = env.handle(Value::Bool(value));
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_create_double(
    env: napi_env,
    value: f64,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    *result = env.handle(Value::Num(value));
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_create_int32(
    env: napi_env,
    value: i32,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    *result = env.handle(Value::Num(value as f64));
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_create_uint32(
    env: napi_env,
    value: u32,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    *result = env.handle(Value::Num(value as f64));
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_create_int64(
    env: napi_env,
    value: i64,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    *result = env.handle(Value::Num(value as f64));
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_create_string_utf8(
    env: napi_env,
    s: *const c_char,
    len: usize,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    let value = with_bytes(s, len, |bytes| {
        Value::str(String::from_utf8_lossy(bytes).as_ref())
    });
    *result = env.handle(value);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_create_object(env: napi_env, result: *mut napi_value) -> napi_status {
    let env = &mut *env;
    let o = Value::Obj(env.interp().new_object());
    *result = env.handle(o);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_create_array(env: napi_env, result: *mut napi_value) -> napi_status {
    let env = &mut *env;
    let a = env.interp().make_array(Vec::new());
    *result = env.handle(a);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_create_array_with_length(
    env: napi_env,
    length: usize,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    let a = env.interp().make_array(vec![Value::Undefined; length]);
    *result = env.handle(a);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_create_function(
    env: napi_env,
    utf8name: *const c_char,
    length: usize,
    cb: napi_callback,
    data: *mut c_void,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    let name = read_utf8(utf8name, length);
    let f = make_callback_fn(env.interp(), &name, cb, data);
    *result = env.handle(f);
    NAPI_OK
}

// -- value inspection / extraction --

#[no_mangle]
pub unsafe extern "C" fn napi_typeof(
    env: napi_env,
    value: napi_value,
    result: *mut c_int,
) -> napi_status {
    let _ = env;
    let v = value_of(value);
    let t = if matches!(v, Value::Null) {
        NAPI_NULL
    } else {
        match v.type_of() {
            "undefined" => NAPI_UNDEFINED,
            "boolean" => NAPI_BOOLEAN,
            "number" => NAPI_NUMBER,
            "string" => NAPI_STRING,
            "symbol" => NAPI_SYMBOL,
            "bigint" => NAPI_BIGINT,
            "function" => NAPI_FUNCTION,
            _ => NAPI_OBJECT,
        }
    };
    *result = t;
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_get_value_double(
    env: napi_env,
    value: napi_value,
    result: *mut f64,
) -> napi_status {
    let _ = env;
    match value_of(value).as_num_opt() {
        Some(n) => {
            *result = n;
            NAPI_OK
        }
        None => NAPI_NUMBER_EXPECTED,
    }
}

#[no_mangle]
pub unsafe extern "C" fn napi_get_value_int64(
    env: napi_env,
    value: napi_value,
    result: *mut i64,
) -> napi_status {
    if env.is_null() || value.is_null() || result.is_null() {
        return NAPI_INVALID_ARG;
    }
    let Some(n) = value_of(value).as_num_opt() else {
        return NAPI_NUMBER_EXPECTED;
    };
    *result = if n.is_finite() { n as i64 } else { 0 };
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_get_value_int32(
    env: napi_env,
    value: napi_value,
    result: *mut i32,
) -> napi_status {
    let _ = env;
    match value_of(value).as_num_opt() {
        Some(n) => {
            *result = to_int32(n);
            NAPI_OK
        }
        None => NAPI_NUMBER_EXPECTED,
    }
}

#[no_mangle]
pub unsafe extern "C" fn napi_get_value_uint32(
    env: napi_env,
    value: napi_value,
    result: *mut u32,
) -> napi_status {
    let _ = env;
    match value_of(value).as_num_opt() {
        Some(n) => {
            *result = to_int32(n) as u32;
            NAPI_OK
        }
        None => NAPI_NUMBER_EXPECTED,
    }
}

#[no_mangle]
pub unsafe extern "C" fn napi_get_value_bool(
    env: napi_env,
    value: napi_value,
    result: *mut bool,
) -> napi_status {
    let _ = env;
    match value_of(value) {
        Value::Bool(b) => {
            *result = b;
            NAPI_OK
        }
        _ => NAPI_BOOLEAN_EXPECTED,
    }
}

#[no_mangle]
pub unsafe extern "C" fn napi_get_value_string_utf8(
    env: napi_env,
    value: napi_value,
    buf: *mut c_char,
    bufsize: usize,
    result: *mut usize,
) -> napi_status {
    let env = &mut *env;
    let v = value_of(value);
    // Addons often measure and then copy the same string. Borrow its
    // existing UTF-8 buffer for both calls instead of allocating two Rc<str>s.
    let coerced;
    let bytes = if let Value::Str(s) = &v {
        s.as_bytes()
    } else {
        coerced = match env.interp().coerce_string(&v) {
            Ok(s) => s,
            Err(e) => {
                env.pending = Some(e);
                return NAPI_PENDING_EXCEPTION;
            }
        };
        coerced.as_bytes()
    };
    if buf.is_null() {
        // Measurement mode: report the byte length (excluding the NUL).
        if !result.is_null() {
            *result = bytes.len();
        }
        return NAPI_OK;
    }
    if bufsize == 0 {
        if !result.is_null() {
            *result = 0;
        }
        return NAPI_OK;
    }
    let n = core::cmp::min(bytes.len(), bufsize - 1);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, n);
    *buf.add(n) = 0;
    if !result.is_null() {
        *result = n;
    }
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_coerce_to_string(
    env: napi_env,
    value: napi_value,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    let v = value_of(value);
    match env.interp().coerce_string(&v) {
        Ok(s) => {
            *result = env.handle(Value::str(s));
            NAPI_OK
        }
        Err(e) => {
            env.pending = Some(e);
            NAPI_PENDING_EXCEPTION
        }
    }
}

// -- properties --

#[no_mangle]
pub unsafe extern "C" fn napi_set_named_property(
    env: napi_env,
    object: napi_value,
    utf8name: *const c_char,
    value: napi_value,
) -> napi_status {
    let env = &mut *env;
    let obj = value_of(object);
    let mut scratch = [0; 64];
    let name = property_name(utf8name, &mut scratch);
    match env.interp().member_set(&obj, &name, value_of(value)) {
        Ok(()) => NAPI_OK,
        Err(e) => {
            env.pending = Some(e);
            NAPI_PENDING_EXCEPTION
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn napi_get_named_property(
    env: napi_env,
    object: napi_value,
    utf8name: *const c_char,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    let obj = value_of(object);
    let mut scratch = [0; 64];
    let name = property_name(utf8name, &mut scratch);
    match env.interp().member_get(&obj, &name) {
        Ok(v) => {
            *result = env.handle(v);
            NAPI_OK
        }
        Err(e) => {
            env.pending = Some(e);
            NAPI_PENDING_EXCEPTION
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn napi_has_named_property(
    env: napi_env,
    object: napi_value,
    utf8name: *const c_char,
    result: *mut bool,
) -> napi_status {
    let env = &mut *env;
    let obj = value_of(object);
    let mut scratch = [0; 64];
    let name = property_name(utf8name, &mut scratch);
    match env.interp().member_get(&obj, &name) {
        Ok(v) => {
            *result = !matches!(v, Value::Undefined);
            NAPI_OK
        }
        Err(e) => {
            env.pending = Some(e);
            NAPI_PENDING_EXCEPTION
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn napi_set_property(
    env: napi_env,
    object: napi_value,
    key: napi_value,
    value: napi_value,
) -> napi_status {
    let env = &mut *env;
    let obj = value_of(object);
    let k = match env.interp().coerce_string(&value_of(key)) {
        Ok(k) => k,
        Err(e) => {
            env.pending = Some(e);
            return NAPI_PENDING_EXCEPTION;
        }
    };
    match env.interp().member_set(&obj, &k, value_of(value)) {
        Ok(()) => NAPI_OK,
        Err(e) => {
            env.pending = Some(e);
            NAPI_PENDING_EXCEPTION
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn napi_get_property(
    env: napi_env,
    object: napi_value,
    key: napi_value,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    let obj = value_of(object);
    let k = match env.interp().coerce_string(&value_of(key)) {
        Ok(k) => k,
        Err(e) => {
            env.pending = Some(e);
            return NAPI_PENDING_EXCEPTION;
        }
    };
    match env.interp().member_get(&obj, &k) {
        Ok(v) => {
            *result = env.handle(v);
            NAPI_OK
        }
        Err(e) => {
            env.pending = Some(e);
            NAPI_PENDING_EXCEPTION
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn napi_set_element(
    env: napi_env,
    object: napi_value,
    index: u32,
    value: napi_value,
) -> napi_status {
    let env = &mut *env;
    let obj = value_of(object);
    match env
        .interp()
        .member_set(&obj, &index.to_string(), value_of(value))
    {
        Ok(()) => NAPI_OK,
        Err(e) => {
            env.pending = Some(e);
            NAPI_PENDING_EXCEPTION
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn napi_get_element(
    env: napi_env,
    object: napi_value,
    index: u32,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    let obj = value_of(object);
    match env.interp().member_get(&obj, &index.to_string()) {
        Ok(v) => {
            *result = env.handle(v);
            NAPI_OK
        }
        Err(e) => {
            env.pending = Some(e);
            NAPI_PENDING_EXCEPTION
        }
    }
}

// -- callbacks / calls --

#[no_mangle]
pub unsafe extern "C" fn napi_get_cb_info(
    env: napi_env,
    cbinfo: napi_callback_info,
    argc: *mut usize,
    argv: *mut napi_value,
    this_arg: *mut napi_value,
    data: *mut *mut c_void,
) -> napi_status {
    let env = &mut *env;
    let info = &*cbinfo.cast::<CbInfo<'_>>();
    if !argc.is_null() {
        let cap = *argc;
        if !argv.is_null() {
            for i in 0..cap {
                let v = info.args.get(i).cloned().unwrap_or(Value::Undefined);
                *argv.add(i) = env.handle(v);
            }
        }
        // Report the true argument count (may exceed the caller's buffer capacity).
        *argc = info.args.len();
    }
    if !this_arg.is_null() {
        *this_arg = env.handle(info.this.clone());
    }
    if !data.is_null() {
        *data = info.data;
    }
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_call_function(
    env: napi_env,
    recv: napi_value,
    func: napi_value,
    argc: usize,
    argv: *const napi_value,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    let recv = value_of(recv);
    let func = value_of(func);
    let mut args = Vec::with_capacity(argc);
    for i in 0..argc {
        args.push(value_of(*argv.add(i)));
    }
    match env.interp().invoke(func, recv, &args) {
        Ok(v) => {
            if !result.is_null() {
                *result = env.handle(v);
            }
            NAPI_OK
        }
        Err(e) => {
            env.pending = Some(e);
            NAPI_PENDING_EXCEPTION
        }
    }
}

// -- errors / exceptions --

#[no_mangle]
pub unsafe extern "C" fn napi_throw(env: napi_env, error: napi_value) -> napi_status {
    let env = &mut *env;
    env.pending = Some(value_of(error));
    NAPI_OK
}

/// Shared body for the `napi_throw_*_error` family.
unsafe fn throw_named(env: napi_env, kind: &str, msg: *const c_char) -> napi_status {
    let env = &mut *env;
    let message = read_utf8(msg, NAPI_AUTO_LENGTH);
    let err = env.interp().make_error(kind, message);
    env.pending = Some(err);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_throw_error(
    env: napi_env,
    _code: *const c_char,
    msg: *const c_char,
) -> napi_status {
    throw_named(env, "Error", msg)
}

#[no_mangle]
pub unsafe extern "C" fn napi_throw_type_error(
    env: napi_env,
    _code: *const c_char,
    msg: *const c_char,
) -> napi_status {
    throw_named(env, "TypeError", msg)
}

#[no_mangle]
pub unsafe extern "C" fn napi_throw_range_error(
    env: napi_env,
    _code: *const c_char,
    msg: *const c_char,
) -> napi_status {
    throw_named(env, "RangeError", msg)
}

#[no_mangle]
pub unsafe extern "C" fn napi_create_error(
    env: napi_env,
    _code: napi_value,
    msg: napi_value,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    let message = env
        .interp()
        .coerce_string(&value_of(msg))
        .map(|s| s.to_string())
        .unwrap_or_default();
    let err = env.interp().make_error("Error", message);
    *result = env.handle(err);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_is_exception_pending(
    env: napi_env,
    result: *mut bool,
) -> napi_status {
    let env = &mut *env;
    *result = env.pending.is_some();
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_get_and_clear_last_exception(
    env: napi_env,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    let v = env.pending.take().unwrap_or(Value::Undefined);
    *result = env.handle(v);
    NAPI_OK
}

// -- handle scopes (no-ops: our per-call arena keeps every handle alive) --

#[no_mangle]
pub unsafe extern "C" fn napi_open_handle_scope(
    env: napi_env,
    result: *mut napi_handle_scope,
) -> napi_status {
    let _ = env;
    if !result.is_null() {
        // A non-null token; addons only compare it, they don't dereference it.
        *result = std::ptr::dangling_mut();
    }
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_close_handle_scope(
    env: napi_env,
    scope: napi_handle_scope,
) -> napi_status {
    let _ = (env, scope);
    NAPI_OK
}

// -- misc --

#[no_mangle]
pub unsafe extern "C" fn napi_get_version(env: napi_env, result: *mut u32) -> napi_status {
    let _ = env;
    // Node-API version this host targets.
    *result = 8;
    NAPI_OK
}

// -- value predicates --

#[no_mangle]
pub unsafe extern "C" fn napi_strict_equals(
    env: napi_env,
    lhs: napi_value,
    rhs: napi_value,
    result: *mut bool,
) -> napi_status {
    let env = &mut *env;
    *result = env
        .interp()
        .values_strict_equal(&value_of(lhs), &value_of(rhs));
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_is_error(
    env: napi_env,
    value: napi_value,
    result: *mut bool,
) -> napi_status {
    let env = &mut *env;
    *result = env.interp().is_error_value(&value_of(value));
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_get_prototype(
    env: napi_env,
    object: napi_value,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    let proto = env.interp().prototype_of(&value_of(object));
    *result = env.handle(proto);
    NAPI_OK
}

// -- references (values kept alive beyond the handle scope) --

#[no_mangle]
pub unsafe extern "C" fn napi_create_reference(
    env: napi_env,
    value: napi_value,
    initial_refcount: u32,
    result: *mut napi_ref,
) -> napi_status {
    let env = &mut *env;
    let v = value_of(value);
    let state = env.napi_state();
    let entry = RefEntry {
        value: v,
        count: initial_refcount,
    };
    let idx = match state.ref_free.pop() {
        Some(i) => {
            state.refs[i] = Some(entry);
            i
        }
        None => {
            state.refs.push(Some(entry));
            state.refs.len() - 1
        }
    };
    *result = encode_slot(idx);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_delete_reference(env: napi_env, r: napi_ref) -> napi_status {
    let env = &mut *env;
    if let Some(idx) = decode_slot(r) {
        let state = env.napi_state();
        if idx < state.refs.len() && state.refs[idx].take().is_some() {
            state.ref_free.push(idx);
        }
    }
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_get_reference_value(
    env: napi_env,
    r: napi_ref,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    let v = decode_slot(r)
        .and_then(|idx| env.napi_state().refs.get(idx))
        .and_then(|slot| slot.as_ref())
        .map(|e| e.value.clone())
        .unwrap_or(Value::Undefined);
    *result = env.handle(v);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_reference_ref(
    env: napi_env,
    r: napi_ref,
    result: *mut u32,
) -> napi_status {
    let env = &mut *env;
    let mut count = 0;
    if let Some(idx) = decode_slot(r) {
        if let Some(Some(e)) = env.napi_state().refs.get_mut(idx) {
            e.count += 1;
            count = e.count;
        }
    }
    if !result.is_null() {
        *result = count;
    }
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_reference_unref(
    env: napi_env,
    r: napi_ref,
    result: *mut u32,
) -> napi_status {
    let env = &mut *env;
    let mut count = 0;
    if let Some(idx) = decode_slot(r) {
        if let Some(Some(e)) = env.napi_state().refs.get_mut(idx) {
            e.count = e.count.saturating_sub(1);
            count = e.count;
        }
    }
    if !result.is_null() {
        *result = count;
    }
    NAPI_OK
}

// -- object wrapping (attach a native pointer to a JS object) --

#[no_mangle]
pub unsafe extern "C" fn napi_wrap(
    env: napi_env,
    js_object: napi_value,
    native_object: *mut c_void,
    _finalize_cb: *mut c_void,
    _finalize_hint: *mut c_void,
    result: *mut napi_ref,
) -> napi_status {
    let env = &mut *env;
    let obj = value_of(js_object);
    let Some(addr) = env.interp().object_addr(&obj) else {
        return NAPI_INVALID_ARG;
    };
    env.napi_state().wraps.insert(addr, native_object);
    // Optionally hand back a reference to the wrapped object.
    if !result.is_null() {
        let mut r: napi_ref = std::ptr::null_mut();
        napi_create_reference(env, js_object, 0, &mut r);
        *result = r;
    }
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_unwrap(
    env: napi_env,
    js_object: napi_value,
    result: *mut *mut c_void,
) -> napi_status {
    let env = &mut *env;
    let obj = value_of(js_object);
    let Some(addr) = env.interp().object_addr(&obj) else {
        return NAPI_INVALID_ARG;
    };
    *result = env
        .napi_state()
        .wraps
        .get(&addr)
        .copied()
        .unwrap_or(std::ptr::null_mut());
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_remove_wrap(
    env: napi_env,
    js_object: napi_value,
    result: *mut *mut c_void,
) -> napi_status {
    let env = &mut *env;
    let obj = value_of(js_object);
    let Some(addr) = env.interp().object_addr(&obj) else {
        return NAPI_INVALID_ARG;
    };
    let data = env
        .napi_state()
        .wraps
        .remove(&addr)
        .unwrap_or(std::ptr::null_mut());
    if !result.is_null() {
        *result = data;
    }
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_type_tag_object(
    env: napi_env,
    object: napi_value,
    tag: *const [u64; 2],
) -> napi_status {
    if env.is_null() || tag.is_null() {
        return NAPI_INVALID_ARG;
    }
    let Value::Obj(obj) = value_of(object) else {
        return NAPI_INVALID_ARG;
    };
    let addr = Rc::as_ptr(&obj) as usize;
    let weak = Rc::downgrade(&obj);
    let tags = &mut (*env).napi_state().tags;
    if tags.get(&addr).is_some_and(|(_, alive)| alive()) {
        return NAPI_INVALID_ARG;
    }
    tags.insert(addr, (*tag, Box::new(move || weak.strong_count() > 0)));
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_check_object_type_tag(
    env: napi_env,
    object: napi_value,
    tag: *const [u64; 2],
    result: *mut bool,
) -> napi_status {
    if env.is_null() || tag.is_null() || result.is_null() {
        return NAPI_INVALID_ARG;
    }
    let Value::Obj(obj) = value_of(object) else {
        return NAPI_INVALID_ARG;
    };
    let addr = Rc::as_ptr(&obj) as usize;
    *result = (*env)
        .napi_state()
        .tags
        .get(&addr)
        .is_some_and(|(stored, alive)| alive() && stored == &*tag);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_create_string_latin1(
    env: napi_env,
    s: *const c_char,
    len: usize,
    result: *mut napi_value,
) -> napi_status {
    if env.is_null() || s.is_null() || result.is_null() {
        return NAPI_INVALID_ARG;
    }
    let value = with_bytes(s, len, |bytes| {
        // UTF-8 and Latin-1 coincide only for ASCII. Copy common source text
        // directly into the engine string without an intermediate String.
        if bytes.is_ascii() {
            // SAFETY: every ASCII byte is a complete UTF-8 scalar.
            Value::str(std::str::from_utf8_unchecked(bytes))
        } else {
            Value::from_string(bytes.iter().copied().map(char::from).collect())
        }
    });
    *result = (*env).handle(value);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_define_properties(
    env: napi_env,
    object: napi_value,
    count: usize,
    properties: *const napi_property_descriptor,
) -> napi_status {
    if env.is_null() || object.is_null() || (count != 0 && properties.is_null()) {
        return NAPI_INVALID_ARG;
    }
    for i in 0..count {
        define_property(&mut *env, value_of(object), &*properties.add(i));
    }
    NAPI_OK
}

unsafe fn define_property(env: &mut Env, target: Value, d: &napi_property_descriptor) {
    let pname = if !d.utf8name.is_null() {
        read_utf8(d.utf8name, NAPI_AUTO_LENGTH)
    } else {
        env.interp()
            .coerce_string(&value_of(d.name))
            .map(|s| s.to_string())
            .unwrap_or_default()
    };
    let enumerable = d.attributes & NAPI_ENUMERABLE != 0;

    if d.method.is_some() {
        let f = make_callback_fn(env.interp(), &pname, d.method, d.data);
        let _ = env.interp().member_set(&target, &pname, f);
    } else if d.getter.is_some() || d.setter.is_some() {
        let g = d
            .getter
            .map(|_| make_callback_fn(env.interp(), &pname, d.getter, d.data));
        let s = d
            .setter
            .map(|_| make_callback_fn(env.interp(), &pname, d.setter, d.data));
        env.interp()
            .define_accessor_value(&target, &pname, g, s, enumerable);
    } else if !d.value.is_null() {
        let _ = env.interp().member_set(&target, &pname, value_of(d.value));
    }
}

type CleanupHook = unsafe extern "C" fn(*mut c_void);
pub fn cleanup_addons(ctx: &mut Ctx) {
    if ctx.host_mut::<AddonRegistry>().is_none() {
        return;
    }
    let _ = with_env(ctx, |env| unsafe {
        while let Some((hook, data)) = (*env)
            .interp()
            .host_mut::<AddonRegistry>()
            .unwrap()
            .cleanup
            .pop()
        {
            hook(data);
        }
    });
}
#[no_mangle]
pub unsafe extern "C" fn napi_add_env_cleanup_hook(
    env: napi_env,
    hook: Option<CleanupHook>,
    data: *mut c_void,
) -> napi_status {
    let (Some(env), Some(hook)) = (env.as_ref(), hook) else {
        return NAPI_INVALID_ARG;
    };
    let state = env.interp().op_state();
    if !state.has::<AddonRegistry>() {
        state.put(AddonRegistry::default());
    }
    state
        .get_mut::<AddonRegistry>()
        .unwrap()
        .cleanup
        .push((hook, data));
    NAPI_OK
}
unsafe fn predicate(
    env: napi_env,
    result: *mut bool,
    check: impl FnOnce(&mut Ctx) -> Result<bool, Value>,
) -> napi_status {
    if env.is_null() || result.is_null() {
        return NAPI_INVALID_ARG;
    }
    match check((*env).interp()) {
        Ok(v) => {
            *result = v;
            NAPI_OK
        }
        Err(e) => {
            (*env).pending = Some(e);
            NAPI_PENDING_EXCEPTION
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn napi_is_array(
    env: napi_env,
    obj: napi_value,
    result: *mut bool,
) -> napi_status {
    predicate(env, result, |ctx| ctx.is_array_value(&value_of(obj)))
}
#[no_mangle]
pub unsafe extern "C" fn napi_has_own_property(
    env: napi_env,
    obj: napi_value,
    key: napi_value,
    result: *mut bool,
) -> napi_status {
    predicate(env, result, |ctx| {
        ctx.has_own_value(&value_of(obj), &value_of(key))
    })
}
#[no_mangle]
pub unsafe extern "C" fn napi_get_array_length(
    env: napi_env,
    obj: napi_value,
    result: *mut u32,
) -> napi_status {
    if env.is_null() || result.is_null() {
        return NAPI_INVALID_ARG;
    }
    match (*env).interp().member_get(&value_of(obj), "length") {
        Ok(Value::Num(n)) => {
            *result = n as u32;
            NAPI_OK
        }
        Ok(_) => NAPI_INVALID_ARG,
        Err(e) => {
            (*env).pending = Some(e);
            NAPI_PENDING_EXCEPTION
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn napi_remove_env_cleanup_hook(
    env: napi_env,
    hook: Option<CleanupHook>,
    data: *mut c_void,
) -> napi_status {
    let (Some(env), Some(hook)) = (env.as_ref(), hook) else {
        return NAPI_INVALID_ARG;
    };
    let Some(reg) = env.interp().host_mut::<AddonRegistry>() else {
        return NAPI_INVALID_ARG;
    };
    let Some(i) = reg
        .cleanup
        .iter()
        .rposition(|(cb, p)| std::ptr::fn_addr_eq(*cb, hook) && *p == data)
    else {
        return NAPI_INVALID_ARG;
    };
    let _ = reg.cleanup.remove(i);
    NAPI_OK
}
#[no_mangle]
pub unsafe extern "C" fn napi_get_property_names(
    env: napi_env,
    obj: napi_value,
    result: *mut napi_value,
) -> napi_status {
    if env.is_null() || result.is_null() {
        return NAPI_INVALID_ARG;
    }
    let ctx = (*env).interp();
    let global = ctx.global_this();
    let mut call = || {
        let object = ctx.member_get(&global, "Object")?;
        let keys = ctx.member_get(&object, "keys")?;
        ctx.invoke(keys, object, &[value_of(obj)])
    };
    match call() {
        Ok(v) => {
            *result = (*env).handle(v);
            NAPI_OK
        }
        Err(e) => {
            (*env).pending = Some(e);
            NAPI_PENDING_EXCEPTION
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn napi_fatal_exception(env: napi_env, error: napi_value) -> napi_status {
    napi_throw(env, error)
}

#[no_mangle]
pub unsafe extern "C" fn napi_is_promise(
    env: napi_env,
    value: napi_value,
    result: *mut bool,
) -> napi_status {
    predicate(
        env,
        result,
        |ctx| Ok(ctx.is_promise_value(&value_of(value))),
    )
}
#[no_mangle]
pub unsafe extern "C" fn napi_run_script(
    env: napi_env,
    script: napi_value,
    result: *mut napi_value,
) -> napi_status {
    if env.is_null() || result.is_null() || !matches!(value_of(script), Value::Str(_)) {
        return NAPI_INVALID_ARG;
    }
    let ctx = (*env).interp();
    let global = ctx.global_this();
    let Ok(eval) = ctx.member_get(&global, "eval") else {
        return NAPI_INVALID_ARG;
    };
    match ctx.invoke(eval, global, &[value_of(script)]) {
        Ok(v) => {
            *result = (*env).handle(v);
            NAPI_OK
        }
        Err(e) => {
            (*env).pending = Some(e);
            NAPI_PENDING_EXCEPTION
        }
    }
}
#[no_mangle]
pub unsafe extern "C" fn napi_create_string_utf16(
    env: napi_env,
    s: *const u16,
    mut len: usize,
    result: *mut napi_value,
) -> napi_status {
    if env.is_null() || s.is_null() || result.is_null() {
        return NAPI_INVALID_ARG;
    }
    if len == NAPI_AUTO_LENGTH {
        len = 0;
        while *s.add(len) != 0 {
            len += 1;
        }
    }
    *result = (*env).handle(Value::from_string(lumen_host::string_from_utf16(
        std::slice::from_raw_parts(s, len),
    )));
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_adjust_external_memory(
    env: napi_env,
    change: i64,
    result: *mut i64,
) -> napi_status {
    if env.is_null() || result.is_null() {
        return NAPI_INVALID_ARG;
    }
    let total = &mut (*env).napi_state().external_memory;
    *total = total.saturating_add(change);
    *result = *total;
    NAPI_OK
}

// -- classes --

#[no_mangle]
pub unsafe extern "C" fn napi_define_class(
    env: napi_env,
    utf8name: *const c_char,
    length: usize,
    constructor: napi_callback,
    data: *mut c_void,
    property_count: usize,
    properties: *const napi_property_descriptor,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    let name = read_utf8(utf8name, length);
    let interp = env.interp();

    // The prototype instances inherit from, captured by the constructor trampoline so `new`
    // produces an object with the right shape before the C constructor wraps native state onto it.
    let proto = Value::Obj(interp.new_object());
    let proto_for_ctor = proto.clone();
    let closure = move |ip: &mut Ctx, this: Value, args: &[Value]| -> Result<Value, Value> {
        // Under `new`, the construct path passes `this = undefined`; build the instance. A
        // `super()` call passes an existing `this` to graft onto.
        let instance = match this {
            Value::Undefined => ip.new_object_with_proto(&proto_for_ctor),
            other => other,
        };
        invoke_napi_callback(ip, constructor, data, instance.clone(), args)?;
        Ok(instance)
    };
    let ctor = interp.new_native_fn(&name, 0, Rc::new(closure) as Rc<NativeClosure>);
    interp.set_constructor_prototype(&ctor, &proto);

    // Attach each declared method / accessor / value to the prototype (or the constructor, for
    // `napi_static` members).
    for i in 0..property_count {
        let d = &*properties.add(i);
        let target = if d.attributes & NAPI_STATIC != 0 {
            ctor.clone()
        } else {
            proto.clone()
        };
        define_property(env, target, d);
    }

    *result = env.handle(ctor);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_new_instance(
    env: napi_env,
    constructor: napi_value,
    argc: usize,
    argv: *const napi_value,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    let ctor = value_of(constructor);
    let mut args = Vec::with_capacity(argc);
    for i in 0..argc {
        args.push(value_of(*argv.add(i)));
    }
    match env.interp().construct_value(ctor, &args) {
        Ok(v) => {
            *result = env.handle(v);
            NAPI_OK
        }
        Err(e) => {
            env.pending = Some(e);
            NAPI_PENDING_EXCEPTION
        }
    }
}

// -- promises --

#[no_mangle]
pub unsafe extern "C" fn napi_create_promise(
    env: napi_env,
    deferred: *mut napi_deferred,
    promise: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    let interp = env.interp();
    let global = interp.global_this();
    let promise_ctor = match interp.member_get(&global, "Promise") {
        Ok(c) => c,
        Err(e) => {
            env.pending = Some(e);
            return NAPI_PENDING_EXCEPTION;
        }
    };

    // Capture the executor's (resolve, reject) — the Promise constructor calls the executor
    // synchronously, so the slot is populated by the time `construct_value` returns.
    let slot: Rc<std::cell::RefCell<(Value, Value)>> = Rc::new(std::cell::RefCell::new((
        Value::Undefined,
        Value::Undefined,
    )));
    let slot2 = slot.clone();
    let executor = interp.new_native_fn(
        "",
        2,
        Rc::new(move |_ip: &mut Ctx, _this: Value, args: &[Value]| {
            let res = args.first().cloned().unwrap_or(Value::Undefined);
            let rej = args.get(1).cloned().unwrap_or(Value::Undefined);
            *slot2.borrow_mut() = (res, rej);
            Ok(Value::Undefined)
        }) as Rc<NativeClosure>,
    );

    let p = match interp.construct_value(promise_ctor, &[executor]) {
        Ok(p) => p,
        Err(e) => {
            env.pending = Some(e);
            return NAPI_PENDING_EXCEPTION;
        }
    };
    let (resolve, reject) = slot.borrow().clone();

    let state = env.napi_state();
    let idx = {
        state.deferreds.push(Some(Deferred { resolve, reject }));
        state.deferreds.len() - 1
    };
    *deferred = encode_slot(idx);
    *promise = env.handle(p);
    NAPI_OK
}

/// Shared body for resolve/reject: invoke the stored settler with `value` and consume the deferred.
unsafe fn settle_deferred(
    env: napi_env,
    deferred: napi_deferred,
    value: napi_value,
    reject: bool,
) -> napi_status {
    let env = &mut *env;
    let settler = decode_slot(deferred)
        .and_then(|idx| {
            env.napi_state()
                .deferreds
                .get_mut(idx)
                .and_then(|d| d.take())
        })
        .map(|d| if reject { d.reject } else { d.resolve });
    let Some(settler) = settler else {
        return NAPI_INVALID_ARG;
    };
    match env
        .interp()
        .invoke(settler, Value::Undefined, &[value_of(value)])
    {
        Ok(_) => NAPI_OK,
        Err(e) => {
            env.pending = Some(e);
            NAPI_PENDING_EXCEPTION
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn napi_resolve_deferred(
    env: napi_env,
    deferred: napi_deferred,
    resolution: napi_value,
) -> napi_status {
    settle_deferred(env, deferred, resolution, false)
}

#[no_mangle]
pub unsafe extern "C" fn napi_reject_deferred(
    env: napi_env,
    deferred: napi_deferred,
    rejection: napi_value,
) -> napi_status {
    settle_deferred(env, deferred, rejection, true)
}

// -- buffers / typed arrays --

#[no_mangle]
pub unsafe extern "C" fn napi_create_buffer_copy(
    env: napi_env,
    length: usize,
    data: *const c_void,
    result_data: *mut *mut c_void,
    result: *mut napi_value,
) -> napi_status {
    let env = &mut *env;
    let bytes: &[u8] = if data.is_null() || length == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(data as *const u8, length)
    };
    let buf = match env.interp().make_uint8array(bytes) {
        Ok(b) => b,
        Err(e) => {
            env.pending = Some(e);
            return NAPI_PENDING_EXCEPTION;
        }
    };
    if !result_data.is_null() {
        *result_data = env
            .interp()
            .typed_array_raw(&buf)
            .map(|(_, _, p)| p as *mut c_void)
            .unwrap_or(std::ptr::null_mut());
    }
    *result = env.handle(buf);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_create_external_buffer(
    env: napi_env,
    length: usize,
    data: *mut c_void,
    _finalize_cb: *mut c_void,
    _finalize_hint: *mut c_void,
    result: *mut napi_value,
) -> napi_status {
    // No zero-copy over foreign memory: copy the bytes into an engine-owned buffer. The finalize
    // callback is not run (the source is left to the addon / process exit).
    let env = &mut *env;
    let bytes: &[u8] = if data.is_null() || length == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(data as *const u8, length)
    };
    let buf = match env.interp().make_uint8array(bytes) {
        Ok(b) => b,
        Err(e) => {
            env.pending = Some(e);
            return NAPI_PENDING_EXCEPTION;
        }
    };
    *result = env.handle(buf);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_get_buffer_info(
    env: napi_env,
    value: napi_value,
    data: *mut *mut c_void,
    length: *mut usize,
) -> napi_status {
    if env.is_null() || value.is_null() {
        return NAPI_INVALID_ARG;
    }
    // Buffer is a Uint8Array. The raw pointer includes the view offset,
    // and the length here is always in bytes, even for wider typed arrays.
    let Some((_, bytes, ptr)) = (*env).interp().typed_array_raw(&value_of(value)) else {
        return NAPI_INVALID_ARG;
    };
    if !data.is_null() {
        *data = ptr.cast();
    }
    if !length.is_null() {
        *length = bytes;
    }
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_get_typedarray_info(
    env: napi_env,
    typedarray: napi_value,
    ta_type: *mut c_int,
    length: *mut usize,
    data: *mut *mut c_void,
    arraybuffer: *mut napi_value,
    byte_offset: *mut usize,
) -> napi_status {
    let env = &mut *env;
    let v = value_of(typedarray);
    let Some((code, byte_len, ptr)) = env.interp().typed_array_raw(&v) else {
        return NAPI_INVALID_ARG;
    };
    let elem = match code {
        0..=2 => 1usize,
        3 | 4 => 2,
        5..=7 => 4,
        _ => 8,
    };
    if !ta_type.is_null() {
        *ta_type = code as c_int;
    }
    if !length.is_null() {
        *length = byte_len / elem;
    }
    if !data.is_null() {
        *data = ptr as *mut c_void;
    }
    if !byte_offset.is_null() {
        // `data` already points at the view's first element, so the offset relative to it is 0.
        *byte_offset = 0;
    }
    if !arraybuffer.is_null() {
        *arraybuffer = env.handle(Value::Undefined);
    }
    NAPI_OK
}

// -- async work (run synchronously on the loop thread: correct, just not off-thread) --

#[no_mangle]
pub unsafe extern "C" fn napi_create_async_work(
    env: napi_env,
    _async_resource: napi_value,
    _async_resource_name: napi_value,
    execute: napi_async_execute_callback,
    complete: napi_async_complete_callback,
    data: *mut c_void,
    result: *mut napi_async_work,
) -> napi_status {
    let env = &mut *env;
    let state = env.napi_state();
    state.async_works.push(Some(AsyncWork {
        execute,
        complete,
        data,
    }));
    *result = encode_slot(state.async_works.len() - 1);
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_queue_async_work(
    env: napi_env,
    work: napi_async_work,
) -> napi_status {
    let env = &mut *env;
    let Some(w) = decode_slot(work).and_then(|idx| {
        env.napi_state()
            .async_works
            .get_mut(idx)
            .and_then(|w| w.take())
    }) else {
        return NAPI_INVALID_ARG;
    };
    // Run the two halves inline. `execute` must not touch JS (it normally runs off-thread);
    // `complete` runs on the loop thread with JS access, which is where we already are.
    let mut work_env = Env::new(env.interp() as *mut Ctx);
    if let Some(execute) = w.execute {
        execute(&mut work_env as *mut Env, w.data);
    }
    if let Some(complete) = w.complete {
        complete(&mut work_env as *mut Env, NAPI_OK, w.data);
    }
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_delete_async_work(
    env: napi_env,
    work: napi_async_work,
) -> napi_status {
    let env = &mut *env;
    if let Some(idx) = decode_slot(work) {
        if let Some(slot) = env.napi_state().async_works.get_mut(idx) {
            *slot = None;
        }
    }
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_cancel_async_work(
    _env: napi_env,
    _work: napi_async_work,
) -> napi_status {
    // Work runs synchronously on queue, so by the time anything could cancel it, it is done.
    NAPI_OK
}

// Only opaque native data crosses threads. The JS function remains rooted in
// the runtime's task registry and is invoked with a fresh loop-thread Env.
use lumen_host::{CompletionSender, TaskId, TaskRegistry};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
type CallJs = unsafe extern "C" fn(napi_env, napi_value, *mut c_void, *mut c_void);
type Finalize = unsafe extern "C" fn(napi_env, *mut c_void, *mut c_void);
struct ThreadFunction {
    sender: CompletionSender,
    task: TaskId,
    threads: usize,
    context: usize,
    call: Option<CallJs>,
    finalize: Option<Finalize>,
    finalize_data: usize,
}
static FUNCTIONS: LazyLock<Mutex<HashMap<usize, ThreadFunction>>> = LazyLock::new(Default::default);
static NEXT_FUNCTION: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
const NAPI_CLOSING: napi_status = 16;

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn napi_create_threadsafe_function(
    env: napi_env,
    func: napi_value,
    _resource: napi_value,
    _name: napi_value,
    max_queue_size: usize,
    threads: usize,
    finalize_data: *mut c_void,
    finalize: Option<Finalize>,
    context: *mut c_void,
    call: Option<CallJs>,
    result: *mut napi_threadsafe_function,
) -> napi_status {
    if result.is_null()
        || env.is_null()
        || threads == 0
        || max_queue_size != 0
        || (func.is_null() && call.is_none())
    {
        return NAPI_INVALID_ARG;
    }
    let state = (*env).interp().op_state();
    let Some(sender) = state.get::<CompletionSender>().cloned() else {
        return NAPI_INVALID_ARG;
    };
    if !state.has::<TaskRegistry>() {
        return NAPI_INVALID_ARG;
    }
    let task = match TaskRegistry::register(
        (*env).interp(),
        value_of(func),
        None,
        |_, _| Ok(vec![]),
        "NAPI_THREADSAFEFUNCTION",
    ) {
        Ok(task) => task,
        Err(error) => {
            (*env).pending = Some(error);
            return NAPI_PENDING_EXCEPTION;
        }
    };
    let id = NEXT_FUNCTION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    FUNCTIONS.lock().unwrap().insert(
        id,
        ThreadFunction {
            sender,
            task,
            threads,
            context: context as usize,
            call,
            finalize,
            finalize_data: finalize_data as usize,
        },
    );
    (*env).napi_state().functions.insert(id);
    *result = id as napi_threadsafe_function;
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_call_threadsafe_function(
    func: napi_threadsafe_function,
    data: *mut c_void,
    _mode: c_int,
) -> napi_status {
    let map = FUNCTIONS.lock().unwrap();
    let Some(f) = map.get(&(func as usize)) else {
        return NAPI_CLOSING;
    };
    let (call, context, data) = (f.call, f.context, data as usize);
    let sent = f.sender.post(f.task, false, move |ctx, js| {
        if let Some(cb) = call {
            with_env(ctx, |env| {
                let handle = if matches!(js, Value::Undefined) {
                    std::ptr::null_mut()
                } else {
                    (*env).handle(js)
                };
                cb(env, handle, context as *mut _, data as *mut _);
            })?;
        } else {
            ctx.invoke(js, Value::Undefined, &[])?;
        }
        Ok(())
    });
    if sent {
        NAPI_OK
    } else {
        NAPI_CLOSING
    }
}

#[no_mangle]
pub unsafe extern "C" fn napi_acquire_threadsafe_function(
    func: napi_threadsafe_function,
) -> napi_status {
    let mut map = FUNCTIONS.lock().unwrap();
    let Some(f) = map.get_mut(&(func as usize)) else {
        return NAPI_CLOSING;
    };
    f.threads += 1;
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_release_threadsafe_function(
    func: napi_threadsafe_function,
    mode: c_int,
) -> napi_status {
    let id = func as usize;
    let mut map = FUNCTIONS.lock().unwrap();
    let Some(f) = map.get_mut(&id) else {
        return NAPI_CLOSING;
    };
    f.threads -= 1;
    if f.threads == 0 || mode == 1 {
        let f = map.remove(&id).unwrap();
        f.sender.post(f.task, true, move |ctx, _| {
            with_env(ctx, |env| {
                (*env).napi_state().functions.remove(&id);
                if let Some(cb) = f.finalize {
                    cb(env, f.finalize_data as *mut _, f.context as *mut _);
                }
            })?;
            Ok(())
        });
    }
    NAPI_OK
}

#[no_mangle]
pub unsafe extern "C" fn napi_unref_threadsafe_function(
    env: napi_env,
    func: napi_threadsafe_function,
) -> napi_status {
    let map = FUNCTIONS.lock().unwrap();
    let Some(f) = map.get(&(func as usize)) else {
        return NAPI_CLOSING;
    };
    let Some(tasks) = (*env).interp().host_mut::<TaskRegistry>() else {
        return NAPI_INVALID_ARG;
    };
    tasks.set_unref(f.task);
    NAPI_OK
}

impl Drop for NapiState {
    fn drop(&mut self) {
        let mut map = FUNCTIONS.lock().unwrap();
        for id in &self.functions {
            map.remove(id);
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn napi_instanceof(
    env: napi_env,
    obj: napi_value,
    constructor: napi_value,
    result: *mut bool,
) -> napi_status {
    predicate(env, result, |ctx| {
        ctx.instance_of_value(&value_of(obj), &value_of(constructor))
    })
}
/// Take the address of every exported `napi_*` symbol so the linker cannot drop them from the
/// static archive (they are only ever referenced by an addon at runtime, via the dynamic linker,
/// which the Rust link step can't see). Called once from [`op_load_addon`].
pub fn keep_napi_exports() {
    let anchors = [
        napi_get_undefined as *const (),
        napi_get_null as *const (),
        napi_get_global as *const (),
        napi_get_boolean as *const (),
        napi_create_double as *const (),
        napi_create_int32 as *const (),
        napi_create_uint32 as *const (),
        napi_create_int64 as *const (),
        napi_create_string_utf8 as *const (),
        napi_create_object as *const (),
        napi_create_array as *const (),
        napi_create_array_with_length as *const (),
        napi_create_function as *const (),
        napi_typeof as *const (),
        napi_get_value_double as *const (),
        napi_get_value_int64 as *const (),
        napi_get_buffer_info as *const (),
        napi_get_value_int32 as *const (),
        napi_get_value_uint32 as *const (),
        napi_get_value_bool as *const (),
        napi_get_value_string_utf8 as *const (),
        napi_coerce_to_string as *const (),
        napi_set_named_property as *const (),
        napi_get_named_property as *const (),
        napi_has_named_property as *const (),
        napi_set_property as *const (),
        napi_get_property as *const (),
        napi_set_element as *const (),
        napi_get_element as *const (),
        napi_get_cb_info as *const (),
        napi_call_function as *const (),
        napi_throw as *const (),
        napi_throw_error as *const (),
        napi_throw_type_error as *const (),
        napi_throw_range_error as *const (),
        napi_create_error as *const (),
        napi_is_exception_pending as *const (),
        napi_get_and_clear_last_exception as *const (),
        napi_open_handle_scope as *const (),
        napi_close_handle_scope as *const (),
        napi_get_version as *const (),
        napi_strict_equals as *const (),
        napi_is_error as *const (),
        napi_get_prototype as *const (),
        napi_create_reference as *const (),
        napi_delete_reference as *const (),
        napi_get_reference_value as *const (),
        napi_reference_ref as *const (),
        napi_reference_unref as *const (),
        napi_wrap as *const (),
        napi_unwrap as *const (),
        napi_remove_wrap as *const (),
        napi_add_env_cleanup_hook as *const (),
        napi_is_array as *const (),
        napi_has_own_property as *const (),
        napi_get_array_length as *const (),
        napi_remove_env_cleanup_hook as *const (),
        napi_get_property_names as *const (),
        napi_fatal_exception as *const (),
        napi_is_promise as *const (),
        napi_run_script as *const (),
        napi_create_string_utf16 as *const (),
        napi_adjust_external_memory as *const (),
        napi_define_class as *const (),
        napi_define_properties as *const (),
        napi_create_string_latin1 as *const (),
        napi_type_tag_object as *const (),
        napi_check_object_type_tag as *const (),
        napi_new_instance as *const (),
        napi_create_promise as *const (),
        napi_resolve_deferred as *const (),
        napi_reject_deferred as *const (),
        napi_create_buffer_copy as *const (),
        napi_create_external_buffer as *const (),
        napi_get_typedarray_info as *const (),
        napi_create_async_work as *const (),
        napi_queue_async_work as *const (),
        napi_delete_async_work as *const (),
        napi_cancel_async_work as *const (),
        napi_acquire_threadsafe_function as *const (),
        napi_release_threadsafe_function as *const (),
        napi_call_threadsafe_function as *const (),
        napi_instanceof as *const (),
        napi_create_threadsafe_function as *const (),
        napi_unref_threadsafe_function as *const (),
    ];
    std::hint::black_box(anchors);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    #[test]
    fn worker_callbacks_reuse_the_registration_env_and_finalize_in_order() {
        use lumen_host::{Engine, TaskUpdate};
        use std::sync::mpsc;
        struct Log {
            env: napi_env,
            events: Vec<usize>,
        }
        unsafe extern "C" fn record(
            env: napi_env,
            _: napi_value,
            context: *mut c_void,
            data: *mut c_void,
        ) {
            let log = &mut *context.cast::<Log>();
            log.events
                .push(if log.env == env { data as usize } else { 0 });
        }
        unsafe extern "C" fn finish(env: napi_env, data: *mut c_void, context: *mut c_void) {
            record(env, std::ptr::null_mut(), context, data);
        }
        let mut engine = Engine::new();
        let (tx, rx) = mpsc::channel();
        let ctx = engine.ctx();
        ctx.op_state().put(CompletionSender::new(tx));
        ctx.op_state().put(TaskRegistry::default());
        let mut log = Log {
            env: std::ptr::null_mut(),
            events: vec![],
        };
        let id = with_env(ctx, |env| unsafe {
            log.env = env;
            let mut func = std::ptr::null_mut();
            let null = std::ptr::null_mut();
            assert_eq!(
                napi_create_threadsafe_function(
                    env,
                    null,
                    null,
                    null,
                    0,
                    1,
                    3usize as *mut _,
                    Some(finish),
                    std::ptr::addr_of_mut!(log).cast(),
                    Some(record),
                    &mut func
                ),
                NAPI_OK
            );
            func as usize
        })
        .unwrap_or_else(|_| panic!("threadsafe function registration failed"));
        std::thread::spawn(move || unsafe {
            let f = id as napi_threadsafe_function;
            for n in 1usize..=2 {
                assert_eq!(napi_call_threadsafe_function(f, n as *mut _, 0), NAPI_OK);
            }
            assert_eq!(napi_release_threadsafe_function(f, 0), NAPI_OK);
            assert_eq!(
                napi_call_threadsafe_function(f, std::ptr::null_mut(), 0),
                NAPI_CLOSING
            );
        })
        .join()
        .unwrap();
        assert!(log.events.is_empty());
        for _ in 0..3 {
            let done = rx.try_recv().unwrap();
            let update = done.result.downcast::<TaskUpdate>().unwrap();
            assert!((update.run)(ctx, Value::Undefined).is_ok());
        }
        assert_eq!(log.events, [1, 2, 3]);
    }

    #[test]
    fn to_int32_matches_ecmascript() {
        assert_eq!(to_int32(0.0), 0);
        assert_eq!(to_int32(42.9), 42);
        assert_eq!(to_int32(-1.0), -1);
        assert_eq!(to_int32(4294967296.0), 0); // 2^32 wraps to 0
        assert_eq!(to_int32(4294967297.0), 1); // 2^32 + 1
        assert_eq!(to_int32(2147483648.0), i32::MIN); // 2^31 wraps to negative
        assert_eq!(to_int32(f64::INFINITY), 0);
        assert_eq!(to_int32(f64::NAN), 0);
    }

    #[test]
    fn idle_handle_blocks_are_empty_and_nested_calls_are_isolated() {
        let mut engine = lumen_host::Engine::new();
        let first = with_env(engine.ctx(), |outer| unsafe {
            let value = (*outer).handle(Value::Num(42.0));
            with_env((*outer).interp(), |inner| {
                assert_ne!((*inner).handle(Value::Null), value);
            })
            .ok()
            .unwrap();
            assert!(matches!(value_of(value), Value::Num(42.0)));
            value
        })
        .ok()
        .unwrap();
        with_env(engine.ctx(), |env| unsafe {
            assert!((*env).handles.first().unwrap().is_empty());
            assert_eq!((*env).handle(Value::Null), first);
        })
        .ok()
        .unwrap();
    }

    #[test]
    fn handles_survive_block_growth_and_frame_moves() {
        let mut env = Env::new(std::ptr::null_mut());
        let handles: Vec<_> = (0..4096)
            .map(|n| env.handle(Value::Num(n as f64)))
            .collect();
        let saved = std::mem::replace(&mut env, Env::new(std::ptr::null_mut()));
        env.handle(Value::Null);
        for (n, handle) in handles.into_iter().enumerate() {
            assert!(matches!(unsafe { value_of(handle) }, Value::Num(x) if x == n as f64));
        }
        drop(saved);
    }

    #[test]
    fn addon_numeric_and_buffer_inputs() {
        let mut engine = lumen_host::Engine::new();
        let ctx = engine.ctx();
        let bytes = ctx
            .make_uint8array(&[17, 23])
            .unwrap_or_else(|_| panic!("Uint8Array"));
        let mut env = Env::new(ctx);
        let buffer = env.handle(bytes);
        let number = env.handle(Value::Num(-4294967297.5));
        let mut n = 0;
        let mut data = std::ptr::null_mut();
        let mut len = 0;
        unsafe {
            assert_eq!(napi_get_value_int64(&mut env, number, &mut n), NAPI_OK);
            assert_eq!(n, -4294967297);
            assert_eq!(
                napi_get_buffer_info(&mut env, buffer, &mut data, &mut len),
                NAPI_OK
            );
            assert_eq!(len, 2);
            assert_eq!(*data.cast::<u8>().add(1), 23);
            assert_eq!(
                napi_get_buffer_info(&mut env, number, &mut data, &mut len),
                NAPI_INVALID_ARG
            );
        }
    }

    #[test]
    fn utf8_handles_own_input_and_support_measure_then_copy() {
        let mut env = Env::new(std::ptr::null_mut());
        let mut handle = std::ptr::null_mut();
        let mut input = *b"ok\0\xc3\xa9\xff";
        let expected = "ok\0é\u{fffd}".as_bytes();
        unsafe {
            assert_eq!(
                napi_create_string_utf8(&mut env, input.as_ptr().cast(), input.len(), &mut handle),
                NAPI_OK
            );
            input.fill(0);
            let mut size = 0;
            assert_eq!(
                napi_get_value_string_utf8(&mut env, handle, std::ptr::null_mut(), 0, &mut size),
                NAPI_OK
            );
            assert_eq!(size, expected.len());
            let mut output = vec![0xffu8; size + 1];
            assert_eq!(
                napi_get_value_string_utf8(
                    &mut env,
                    handle,
                    output.as_mut_ptr().cast(),
                    output.len(),
                    &mut size
                ),
                NAPI_OK
            );
            assert_eq!(&output[..size], expected);
            assert_eq!(output[size], 0);
        }
    }

    #[test]
    fn latin1_handles_ascii_nul_and_multibyte_lookalikes() {
        let mut env = Env::new(std::ptr::null_mut());
        for (bytes, len, expected) in [
            (&b"abc\0def"[..], 7, "abc\0def"),
            (&b"abc\0def"[..], NAPI_AUTO_LENGTH, "abc"),
            (&b"\xc3\xa9\xff"[..], 3, "\u{c3}\u{a9}\u{ff}"),
        ] {
            let mut result = std::ptr::null_mut();
            unsafe {
                assert_eq!(
                    napi_create_string_latin1(&mut env, bytes.as_ptr().cast(), len, &mut result),
                    NAPI_OK
                );
                assert!(matches!(value_of(result), Value::Str(s) if s.as_str() == expected));
            }
        }
    }

    #[test]
    fn property_names_survive_addon_buffer_mutation() {
        let mut scratch = [0; 64];
        for len in [0, 1, 63, 64, 65, 128] {
            let mut name = vec![b'x'; len];
            name.push(0);
            let key = unsafe { property_name(name.as_ptr().cast(), &mut scratch) };
            name.fill(0);
            assert_eq!(key, "x".repeat(len));
        }
        let malformed = [0xffu8, 0];
        assert_eq!(
            unsafe { property_name(malformed.as_ptr().cast(), &mut scratch) },
            "�"
        );
    }

    #[test]
    fn read_utf8_counted_and_nul_terminated() {
        let s = CString::new("hello").unwrap();
        // NUL-terminated (NAPI_AUTO_LENGTH).
        assert_eq!(unsafe { read_utf8(s.as_ptr(), NAPI_AUTO_LENGTH) }, "hello");
        // Explicit length truncates.
        assert_eq!(unsafe { read_utf8(s.as_ptr(), 3) }, "hel");
        // A null pointer reads as empty.
        assert_eq!(unsafe { read_utf8(std::ptr::null(), NAPI_AUTO_LENGTH) }, "");
    }
}
