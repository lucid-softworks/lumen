//! lumen — a from-scratch JavaScript engine (std-only, no dependencies).
//!
//! lumen is the eventual in-house replacement for the V8 backend in the `js` crate. Today it is a
//! tree-walking interpreter covering the ECMAScript language core, driven by the tc39/test262
//! conformance suite (see `crates/test262-runner`). It deliberately implements a growing *subset* —
//! the test262 score is the roadmap.
//!
//! ## Shape
//! - [`lexer`] tokenizes, [`parser`] builds the [`ast`], [`interpreter`] + `eval` walk it.
//! - [`value`] is the prototype-based object model (`Rc<RefCell<Object>>`, reference-counted — no
//!   real GC yet, so reference cycles leak; fine for the per-test runner).
//! - [`builtins`] installs the realm (`globalThis`, `Object`/`Array`/`Function`/`Math`, the error
//!   constructors, global functions).
//!
//! ## Public API
//! [`Engine::new`] builds a fresh realm; [`Engine::eval`] runs a script and reports a [`Completion`]
//! (a value, or a thrown error with its constructor name + message) or a parse-phase [`ParseError`].
//! The error name + phase distinction is exactly what a test262 negative-test matcher needs.

// The ECMAScript abstract operations (`to_number`/`to_string`/`to_primitive`/…) take `&mut self`
// on purpose: converting an object can run user `valueOf`/`toString`/getters, which mutate the
// realm. That trips clippy's `wrong_self_convention`, which assumes `to_*` is a cheap borrow.
#![allow(clippy::wrong_self_convention)]

mod ast;
mod bigint;
mod builtins;
pub mod bytecode;
mod compile_cache;
mod coroutine;
mod diagnostics;
mod eval;
pub mod execution;
/// The engine's size-class caching allocator — allocation-bound workloads (one refcounted box
/// per JS object/scope) run 15-30% faster than on the system allocator. NOT registered here: a
/// library must not preempt an embedder's `#[global_allocator]` (the test262 runner caps
/// worker allocations with its own). Binaries opt in:
/// `#[global_allocator] static A: lumen::fastalloc::ClassAlloc = lumen::fastalloc::ClassAlloc;`
#[cfg(not(target_arch = "wasm32"))]
pub mod fastalloc;
mod fasthash;
mod host;
mod interpreter;
#[cfg(feature = "intl")]
mod intl;
mod jit;
mod jit_ir;
mod jstr;
mod lexer;
pub use lexer::is_qualified_name;
mod lstr;
mod modules;
#[cfg(feature = "embed")]
#[doc(hidden)]
pub mod native;
#[cfg(feature = "intl")]
mod numbering;
mod parser;
mod regex;
mod regex_emoji;
mod regex_fold;
mod snapshot;
pub use snapshot::{embedded_index, EmbeddedIndex};
mod temporal;
mod token;
mod tz;
#[rustfmt::skip]
mod tzdata;
#[rustfmt::skip]
mod umalqura;
#[cfg(feature = "intl")]
mod cldr;
#[rustfmt::skip]
mod units;
mod unicode_norm;
mod unicode_norm_impl;
mod unicode_props;
mod value;

use interpreter::Interp;
use value::Value;

/// Internal-stage entry points, exposed only for benchmarking (`bench` feature). These reach past
/// the stable public API to time individual compilation stages (lex → parse → snapshot encode →
/// decode) — the breakdown behind cold-boot cost. Not a stability commitment; do not depend on it.
#[cfg(feature = "bench")]
pub mod bench_api {
    pub use crate::ast::Stmt;
    pub use crate::lexer::tokenize;
    pub use crate::parser::{parse_module, parse_script};
    pub use crate::snapshot::{decode, encode};
}

/// Host wall-clock override: milliseconds since the Unix epoch. Targets without a usable
/// `SystemTime` (wasm32-unknown-unknown) install one at startup; when unset, `Date`/`Temporal.Now`
/// fall back to `SystemTime`.
static HOST_CLOCK: std::sync::OnceLock<fn() -> f64> = std::sync::OnceLock::new();

/// Install a process-wide wall-clock source (first call wins). The embedder's `f` returns
/// milliseconds since the Unix epoch.
pub fn set_host_clock(f: fn() -> f64) {
    let _ = HOST_CLOCK.set(f);
}

/// The installed host clock's current time, if one was set.
pub(crate) fn host_now_ms() -> Option<f64> {
    HOST_CLOCK.get().map(|f| f())
}

/// Parse `src` as a script and encode its AST to a snapshot blob — a build-time helper (used
/// from op crates' `build.rs`) so static JS glue is parsed once at build and decoded, not
/// re-parsed, on every boot. Decode it at runtime with [`Engine::eval_snapshot`]. `Err` is a
/// parse-error message.
pub fn compile_snapshot(src: &str) -> Result<Vec<u8>, String> {
    let body =
        parser::parse_script(src, false).map_err(|e| format!("{} (line {})", e.message, e.line))?;
    Ok(snapshot::encode(&body))
}

/// A parse-phase failure. test262 reports these as a `SyntaxError` thrown during parsing.
#[derive(Debug)]
pub struct ParseError {
    pub message: String,
    pub line: u32,
    /// The parse failed only because the input ended too soon (e.g. an unclosed block or
    /// template). A REPL treats this as "keep reading lines", not a SyntaxError.
    pub at_eof: bool,
}

/// The outcome of evaluating a script.
pub enum Completion {
    /// Ran to completion; the last statement value rendered to a string (best-effort).
    Value(String),
    /// A value was thrown. `name` is the error's constructor name (`"TypeError"`, …) when the
    /// thrown value is an Error object, else `""`.
    Throw { name: String, message: String },
}

/// A JavaScript engine instance: one realm (global object + intrinsics) that persists across
/// [`eval`](Engine::eval) calls.
pub struct Engine {
    // Suspended coroutines retain an interpreter pointer across eval calls.
    // Keep the allocation stable even when a caller moves its Engine.
    interp: Box<Interp>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.interp.dispose_for_host();
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine {
    pub fn new() -> Engine {
        interpreter::sym_for_reset();
        value::Props::reserve_builtin_shapes();
        Engine {
            interp: Box::new(Interp::new()),
        }
    }

    /// Run `src` as a spawned `$262.agent`: the agent may block in `Atomics.wait`, receives
    /// SharedArrayBuffer broadcasts on `broadcast_rx`, and reports back via `report_tx`.
    /// Whether this agent may block in `Atomics.wait` (test262's CanBlockIsTrue flag).
    pub fn set_can_block(&mut self, b: bool) {
        self.interp.can_block = b;
    }

    pub fn run_as_agent(
        &mut self,
        src: &str,
        broadcast_rx: std::sync::mpsc::Receiver<(u64, usize)>,
        report_tx: std::sync::mpsc::Sender<String>,
    ) {
        self.interp.can_block = true;
        self.interp.agent = Some(Box::new(interpreter::AgentChannels {
            agent_broadcast_txs: Vec::new(),
            report_rx: None,
            report_tx,
            broadcast_rx: Some(broadcast_rx),
        }));
        let _ = self.eval(src, false);
    }

    /// Parse and run `src`. `strict` forces strict mode (used for the test262 strict variant); a
    /// `"use strict"` directive in the source also enables it.
    pub fn eval(&mut self, src: &str, strict: bool) -> Result<Completion, ParseError> {
        self.eval_script(src, strict, None)
    }

    /// Enable a private, build-specific disk cache for file and module loads.
    /// Source text is stored in this directory. REPL and eval input stay transient.
    pub fn enable_compile_cache(
        &mut self,
        directory: &std::path::Path,
    ) -> std::io::Result<std::path::PathBuf> {
        self.interp.enable_compile_cache(directory)
    }

    /// Enable CLI diagnostics for subsequently loaded modules and CommonJS files.
    pub fn enable_file_diagnostics(&mut self) {
        self.interp.file_diagnostics = true;
    }

    /// Run a script with source context in parse errors and uncaught completions.
    pub fn eval_file(&mut self, src: &str, path: &str) -> Result<Completion, ParseError> {
        let mut locations = diagnostics::Locations::new(path, src, 0, src.len());
        self.eval_script(src, false, Some(&mut locations))
    }

    fn eval_script(
        &mut self,
        src: &str,
        strict: bool,
        mut locations: Option<&mut diagnostics::Locations>,
    ) -> Result<Completion, ParseError> {
        let body = match locations.as_deref_mut() {
            Some(loc) if !strict => {
                compile_cache::parse_file(self.interp.compile_cache.as_ref(), src, loc, None)
            }
            loc => parser::parse_script_with_locations(src, strict, false, false, &[], loc),
        }
        .map_err(|e| ParseError {
            message: match &locations {
                Some(locations) => format!("{}{}", e.message, locations.syntax(&e)),
                None => e.message,
            },
            line: e.line,
            at_eof: e.at_eof,
        })?;
        // A top-level `"use strict"` directive prologue turns on strict mode for the whole script.
        let directive_strict = matches!(
            body.first(),
            Some(ast::Stmt::Expr(ast::Expr::Str(s))) if &**s == "use strict"
        );
        self.interp.strict = strict || directive_strict;
        let result = self.interp.run_script(&body, None, locations.as_deref());
        // Run queued promise reactions (the microtask checkpoint after the script).
        if !self.interp.is_interrupted() {
            self.interp.finish_agent_turn();
        }
        match result {
            Ok(v) => Ok(Completion::Value(self.render(&v))),
            Err(thrown) => Ok(self.describe_throw(thrown)),
        }
    }

    /// Like [`eval`](Engine::eval), but the script body comes from a precompiled snapshot blob
    /// (see [`compile_snapshot`]) instead of parsing source — the runtime uses this to skip
    /// re-lexing/parsing its static JS glue on every boot. A decode failure (version skew,
    /// corruption) surfaces as `Err(ParseError)` so the caller can fall back to `eval` on the
    /// original source; the resulting AST is otherwise identical to a parsed one, so execution
    /// is byte-for-byte the same.
    pub fn eval_snapshot(&mut self, bytes: &[u8], strict: bool) -> Result<Completion, ParseError> {
        self.run_snapshot(snapshot::decode_eager(bytes), strict)
    }

    /// Load a regular file produced by [`compile_snapshot`] (up to 64 MiB).
    /// On Linux with reflink support, lazy bodies and source strings borrow
    /// an immutable file mapping. Other filesystems use a shared owned buffer.
    /// I/O and decoding errors leave the engine available for a source retry.
    pub fn eval_snapshot_file(
        &mut self,
        path: &std::path::Path,
        strict: bool,
    ) -> Result<Completion, ParseError> {
        self.run_snapshot(snapshot::decode_file(path), strict)
    }

    /// Execute embedded glue with the same validation and script semantics as
    /// [`Self::eval_snapshot`]. Unused functions keep views into the static blob
    /// until their bodies are needed by execution or analysis.
    pub fn eval_static_snapshot(
        &mut self,
        bytes: &'static [u8],
        strict: bool,
    ) -> Result<Completion, ParseError> {
        let decoded = snapshot::decode_shared(std::borrow::Cow::Borrowed(bytes));
        self.run_snapshot(decoded, strict)
    }

    /// Run trusted, compiled-in glue with the Rust index produced by [`embedded_index`].
    /// Never supply metadata derived from an external cache or an untrusted script.
    pub fn eval_embedded_snapshot(
        &mut self,
        bytes: &'static [u8],
        index: EmbeddedIndex,
        strict: bool,
    ) -> Result<Completion, ParseError> {
        // The web and Node bootstrap wrappers run once. Compiling their loops
        // would scan nested closures and decode otherwise deferred bodies.
        // Restore the caller's tier before any application code runs, including
        // when the snapshot fails validation and the host falls back to source.
        self.with_bootstrap_tier(|engine| {
            engine.run_snapshot(snapshot::decode_embedded(bytes, index), strict)
        })
    }

    fn with_bootstrap_tier<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        let tier = self.interp.tier;
        self.interp.tier = bytecode::Tier::Interp;
        let result = run(self);
        self.interp.tier = tier;
        result
    }

    fn run_snapshot(
        &mut self,
        decoded: Result<Vec<ast::Stmt>, String>,
        strict: bool,
    ) -> Result<Completion, ParseError> {
        let body = decoded.map_err(|message| ParseError {
            message,
            line: 0,
            at_eof: false,
        })?;
        let directive_strict = matches!(
            body.first(),
            Some(ast::Stmt::Expr(ast::Expr::Str(s))) if &**s == "use strict"
        );
        self.interp.strict = strict || directive_strict;
        let result = self.interp.run_program(&body);
        self.interp.finish_agent_turn();
        match result {
            Ok(v) => Ok(Completion::Value(self.render(&v))),
            Err(thrown) => Ok(self.describe_throw(thrown)),
        }
    }

    /// Install a host module loader used by dynamic `import()` (and `eval_module`). `loader(specifier,
    /// referrer)` returns the imported module's `(canonical_key, source)`.
    pub fn set_module_loader(
        &mut self,
        loader: impl Fn(&str, &str) -> Option<(String, String)> + 'static,
    ) {
        self.interp.module_loader = Some(std::rc::Rc::new(
            move |s: &str, r: &str, _a: Option<&str>| loader(s, r),
        ));
    }

    /// [`Engine::set_module_loader`], with import attributes: the loader also receives the
    /// import's `with { type: ... }` attribute (`Some("json" | "text" | "bytes")` for the types
    /// the engine synthesizes). An attribute-aware host returns the RAW file contents for those —
    /// text/JSON per its own decoding policy, binary latin-1-decoded (one char per byte) — and
    /// the engine builds the synthetic module (default-exporting the parsed JSON, the string, or
    /// an immutable-backed `Uint8Array`) keyed separately from any ordinary module of the file.
    pub fn set_module_loader_attrs(
        &mut self,
        loader: impl Fn(&str, &str, Option<&str>) -> Option<(String, String)> + 'static,
    ) {
        self.interp.module_loader = Some(std::rc::Rc::new(loader));
    }

    /// Register a lookup mapping a module cache key back to its resolved filesystem path
    /// for `import.meta.filename` and `import.meta.dirname`.
    pub fn set_module_path_resolver(
        &mut self,
        resolver: impl Fn(&str) -> Option<String> + 'static,
    ) {
        self.interp.module_path_resolver = Some(std::rc::Rc::new(resolver));
    }

    /// The default referrer for a bare `import()` in script code (so relative specifiers resolve).
    pub fn set_import_base(&mut self, base: &str) {
        self.interp.set_import_base_for_host(base);
    }

    /// Evaluate `src` as an ES module identified by `key`. `loader(specifier, referrer)` resolves an
    /// imported specifier to its `(canonical_key, source)`; it is consulted for every dependency.
    pub fn eval_module(
        &mut self,
        src: &str,
        key: &str,
        loader: impl Fn(&str, &str) -> Option<(String, String)> + 'static,
    ) -> Result<Completion, ParseError> {
        self.eval_module_attrs(src, key, move |s, r, _a| loader(s, r))
    }

    /// [`Engine::eval_module`] with an attribute-aware loader (see
    /// [`Engine::set_module_loader_attrs`] for the contract).
    pub fn eval_module_attrs(
        &mut self,
        src: &str,
        key: &str,
        loader: impl Fn(&str, &str, Option<&str>) -> Option<(String, String)> + 'static,
    ) -> Result<Completion, ParseError> {
        self.eval_module_attrs_with_cleanup(src, key, loader, || {})
    }

    /// Like [`Engine::eval_module_attrs`], with a hook to discard transient
    /// loader state once the static graph has been fetched, including on a
    /// parse error. Dynamic imports during evaluation use the same loader.
    pub fn eval_module_attrs_with_cleanup(
        &mut self,
        src: &str,
        key: &str,
        loader: impl Fn(&str, &str, Option<&str>) -> Option<(String, String)> + 'static,
        after_parse: impl FnOnce(),
    ) -> Result<Completion, ParseError> {
        self.interp.module_loader = Some(std::rc::Rc::new(loader));
        let parsed = self.interp.parse_and_register(key, Some(src.to_owned()));
        after_parse();
        let result = parsed.and_then(|()| self.interp.link_and_evaluate(key));
        if !self.interp.is_interrupted() {
            self.interp.finish_agent_turn();
        }
        Ok(match result {
            Ok(_) => Completion::Value(String::new()),
            Err(a) => self.describe_throw(interpreter::abrupt_value(a)),
        })
    }

    /// Select the execution tier (see [`bytecode::Tier`]). `Interp` never
    /// touches any codegen path; `Bytecode` compiles eligible functions after
    /// [`set_tier_threshold`](Engine::set_tier_threshold) calls.
    pub fn set_tier(&mut self, tier: bytecode::Tier) {
        self.interp.tier = tier;
    }

    /// Calls before a function is considered for bytecode compilation (0 = immediately).
    pub fn set_tier_threshold(&mut self, threshold: u32) {
        self.interp.tier_threshold = threshold;
    }

    /// Drain anything written to `console.*` since the last call.
    pub fn take_console(&mut self) -> Vec<String> {
        std::mem::take(&mut self.interp.console)
    }

    fn render(&mut self, v: &Value) -> String {
        self.interp
            .to_string(v)
            .map(|s| s.to_string())
            .unwrap_or_default()
    }

    fn describe_throw(&mut self, thrown: Value) -> Completion {
        // Pull the constructor name + message off an Error object; fall back to the rendered value.
        let name = match self.interp.get_member(&thrown, "name") {
            Ok(Value::Undefined) | Err(_) => {
                // No own/inherited `name` (e.g. Test262Error): use the constructor's name.
                match self.interp.get_member(&thrown, "constructor") {
                    Ok(ctor @ Value::Obj(_)) => match self.interp.get_member(&ctor, "name") {
                        Ok(Value::Undefined) | Err(_) => String::new(),
                        Ok(v) => self.render(&v),
                    },
                    _ => String::new(),
                }
            }
            Ok(v) => self.render(&v),
        };
        let mut message = match &thrown {
            Value::Obj(_) => match self.interp.get_member(&thrown, "message") {
                Ok(Value::Undefined) | Err(_) => String::new(),
                Ok(v) => self.render(&v),
            },
            other => self.render(other),
        };
        self.interp.append_file_diagnostic(&thrown, &mut message);
        Completion::Throw { name, message }
    }
}

#[cfg(feature = "embed")]
mod host_plan;
#[cfg(feature = "embed")]
mod prepared;

/// The curated embedder surface (`feature = "embed"`), for runtime layers (event loop, host
/// APIs) built on top of the engine. Gated because everything here is a semver commitment on a
/// published crate; it stabilizes together with the `lumen-host`/`lumen-runtime` crates.
#[cfg(feature = "embed")]
pub mod embed {
    pub use crate::host::{OpState, ResourceId, ResourceTable};
    pub use crate::host_plan::{HostExpr, HostFunctionPlan};
    /// The context a [`NativeFn`] receives: a curated view of the interpreter. Only the
    /// audited embedder-safe methods are `pub`; the rest of the interpreter is `pub(crate)`.
    pub use crate::interpreter::{
        alloc_shared_mem, shared_mem_get, Interp as Ctx, PromiseHooks, SharedBufferHandle,
        SharedMem,
    };
    /// Decode the engine's internal string representation into JavaScript UTF-16 units.
    pub use crate::jstr::{from_units as string_from_utf16, units as string_utf16_units};
    pub use crate::prepared::PreparedScript;
    /// JS values. Matching/constructing the primitive variants is supported API; object
    /// internals stay opaque — an object handle is only usable through [`Ctx`] methods.
    /// A data-carrying native callable, unlike the bare-`fn` [`NativeFn`]. Register one with
    /// [`Ctx::new_native_fn`] when the host function must capture state (N-API callbacks).
    pub use crate::value::{HostHandle, NativeClosure, NativeFn, Value, WeakObject};
}

/// Embedder methods (`feature = "embed"`). Native functions registered here are bare `fn`
/// pointers (they cannot capture); Rust state lives in [`embed::OpState`], reached through the
/// `&mut Ctx` argument.
#[cfg(feature = "embed")]
impl Engine {
    /// The live namespace after evaluation, None for a missing or pending module,
    /// or the rejection reason if top-level await failed.
    pub fn module_namespace(&self, key: &str) -> Result<Option<embed::Value>, embed::Value> {
        self.interp.settled_namespace(key)
    }

    /// Attach a shared cooperative interrupt flag (e.g. from `Worker.terminate()`).
    pub fn set_interrupt_flag(&mut self, flag: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.interp.set_interrupt_flag(flag);
    }

    /// Whether the engine's interrupt flag has been triggered.
    pub fn is_interrupted(&self) -> bool {
        self.interp.is_interrupted()
    }

    /// Direct access to the native-function context (also where [`embed::OpState`] lives, via
    /// [`embed::Ctx::op_state`]).
    pub fn ctx(&mut self) -> &mut embed::Ctx {
        &mut self.interp
    }

    /// The realm's global object — the root from which an embedder reaches user-defined JS
    /// (e.g. `ctx().get_member(&engine.global_this(), "myCallback")`).
    pub fn global_this(&self) -> embed::Value {
        Value::Obj(self.interp.global.clone())
    }

    /// [`eval`](Engine::eval), but the completion comes back as real values (`Err` = the
    /// thrown value) and NO microtask checkpoint runs — the caller owns the event loop and
    /// decides when jobs fire (a REPL runs its runtime to quiescence between inputs). The
    /// spec's EMPTY completion (a value-less final statement) is lowered to `undefined`.
    pub fn eval_value(
        &mut self,
        src: &str,
    ) -> Result<Result<embed::Value, embed::Value>, ParseError> {
        let body = parser::parse_script(src, false).map_err(|e| ParseError {
            message: e.message,
            line: e.line,
            at_eof: e.at_eof,
        })?;
        Ok(self.run_value(&body))
    }

    /// Run trusted, build-time bootstrap code with [`Engine::eval_value`]
    /// semantics. Returns the actual JS value (for example a dispatcher
    /// function) or exception, leaving microtasks for the host to drain.
    /// Supply only the static bytes and matching [`embedded_index`] generated
    /// at build time. A decode error is reported before executing any code.
    pub fn eval_embedded_snapshot_value(
        &mut self,
        bytes: &'static [u8],
        index: EmbeddedIndex,
    ) -> Result<Result<embed::Value, embed::Value>, ParseError> {
        let body = snapshot::decode_embedded(bytes, index).map_err(|message| ParseError {
            message,
            line: 0,
            at_eof: false,
        })?;
        Ok(self.with_bootstrap_tier(|engine| engine.run_value(&body)))
    }

    fn run_value(&mut self, body: &[ast::Stmt]) -> Result<embed::Value, embed::Value> {
        self.interp.strict = matches!(
            body.first(),
            Some(ast::Stmt::Expr(ast::Expr::Str(s))) if &**s == "use strict"
        );
        match self.interp.run_program(body) {
            Ok(Value::Empty) => Ok(Value::Undefined),
            result => result,
        }
    }

    /// Enable native stack checks for the dedicated interpreter worker.
    /// This does not provide process isolation. Call before any guest code.
    #[doc(hidden)]
    pub fn configure_sandbox_worker(&mut self) {
        self.interp.worker_stack_floor = usize::MAX;
        self.set_tier(bytecode::Tier::Interp);
    }

    /// Define `globalThis.<name>` as a native function (non-enumerable, like built-ins).
    pub fn define_global(&mut self, name: &str, len: usize, f: embed::NativeFn) {
        let global = self.interp.global.clone();
        self.interp.def_method(&global, name, len, f);
    }

    /// Define `globalThis.<name>` as a namespace object (like `Math`) with the given
    /// `(name, arity, fn)` native methods.
    pub fn define_namespace(&mut self, name: &str, ops: &[(&str, usize, embed::NativeFn)]) {
        let ns = self.interp.new_object();
        for (op, len, f) in ops {
            self.interp.def_method(&ns, op, *len, *f);
        }
        self.interp
            .global
            .borrow_mut()
            .props
            .insert(name, crate::value::Property::builtin(Value::Obj(ns)));
    }

    /// Call a JS function value; `Err` is the thrown value. This is how the runtime's event
    /// loop re-enters the engine to fire a timer/IO callback, so it must work on every
    /// execution tier, not just the interpreter.
    pub fn call_function(
        &mut self,
        func: &embed::Value,
        this: embed::Value,
        args: &[embed::Value],
    ) -> Result<embed::Value, embed::Value> {
        self.interp
            .call_callback(func, this, args)
            .map_err(interpreter::abrupt_value)
    }

    /// The host's event loop settles `Atomics.waitAsync` through [`Engine::settle_async_waits`] and
    /// [`Engine::next_async_wait_deadline`], so evaluating code does not block on a pending wait.
    pub fn settle_async_waits_from_host(&mut self) {
        self.interp.host_settles_async_waits = true;
    }

    /// When the next `Atomics.waitAsync` runs out of time.
    pub fn next_async_wait_deadline(&self) -> Option<std::time::Instant> {
        self.interp
            .pending_async_waits
            .iter()
            .filter_map(|wait| wait.deadline)
            .min()
    }

    /// Drain the microtask (promise-reaction) queue to quiescence, including the reactions of
    /// every `Atomics.waitAsync` that completed.
    pub fn run_microtasks(&mut self) {
        self.interp.drain_microtasks();
        self.settle_async_waits();
        self.interp.kept_targets.borrow_mut().clear();
    }

    /// Resolve every `Atomics.waitAsync` that completed and run its reactions. `false` if none was.
    pub fn settle_async_waits(&mut self) -> bool {
        let mut settled = false;
        while !self.interp.is_interrupted() && self.interp.settle_async_waits() {
            settled = true;
            self.interp.drain_microtasks();
        }
        settled
    }

    /// Drain and return the reasons of promises rejected without a handler (after a microtask
    /// checkpoint, these are genuine unhandled rejections). The runtime reports them; the bare
    /// engine ignores them, so test262 semantics are unaffected.
    pub fn take_unhandled_rejections(&mut self) -> Vec<embed::Value> {
        self.take_unhandled_rejections_full()
            .into_iter()
            .map(|(_promise, reason)| reason)
            .collect()
    }

    /// [`Engine::take_unhandled_rejections`], keeping the promise alongside each reason (what a
    /// global `unhandledrejection` handler receives as `event.promise` / `event.reason`).
    pub fn take_unhandled_rejections_full(&mut self) -> Vec<(embed::Value, embed::Value)> {
        if self.interp.unhandled_rejections.is_empty() {
            return Vec::new();
        }
        std::mem::take(&mut self.interp.unhandled_rejections)
            .into_values()
            .map(|entry| (entry.promise, entry.reason))
            .collect()
    }

    /// Preserve primitive throw sites when the CLI wraps rejection reasons
    /// in an UnhandledPromiseRejection error for Node compatibility.
    #[doc(hidden)]
    pub fn take_cli_rejections(&mut self) -> Vec<(embed::Value, embed::Value, String)> {
        if self.interp.unhandled_rejections.is_empty() {
            return Vec::new();
        }
        std::mem::take(&mut self.interp.unhandled_rejections)
            .into_values()
            .map(|entry| {
                let mut suffix = String::new();
                interpreter::Interp::write_frames(&mut suffix, &entry.primitive_frames, None);
                (entry.promise, entry.reason, suffix)
            })
            .collect()
    }

    /// Whether promise-reaction jobs are queued (the loop uses this to decide when a turn is
    /// really over).
    pub fn has_pending_jobs(&self) -> bool {
        !self.interp.microtasks.is_empty()
    }

    /// Run a single queued job; `false` when the queue was empty.
    pub fn run_one_job(&mut self) -> bool {
        match self.interp.microtasks.pop_front() {
            Some(job) => {
                self.interp.run_job(job, false);
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests;
