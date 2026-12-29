//! lumen-runtime — the event loop that turns the lumen engine into a runtime.
//!
//! One [`Runtime`] = one engine (one realm) + the installed extensions (timers, console,
//! process) + a threadpool for blocking work. The engine is `!Send`, so the thread that
//! creates the runtime owns it; everything asynchronous funnels back to that thread as
//! either a queued JS callback or an mpsc [`TaskCompletion`].
//!
//! A loop turn, in order (see [`Runtime::run_to_completion`]):
//! 1. drain **microtasks** (promise reactions and queued callbacks),
//! 2. run ordinary queued **callbacks**, such as `process.nextTick`,
//! 3. run one batch of **immediates**,
//! 4. fire due **timers**,
//! 5. dispatch a bounded batch of ready **completions** from the threadpool.
//! When entering the loop, also run already-due timers before the first immediate phase.
//! Then block on the completion channel until the next timer deadline (or indefinitely if
//! only completions remain). Only referenced work keeps the loop alive. A readiness
//! reactor (epoll/kqueue) would need raw syscalls and stays out unless explicitly authorized;
//! threadpool + completions is libuv's own fs strategy and covers everything we host today.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use lumen_host::{
    AsyncLifecycle, AsyncScope, CallbackQueue, CompletionSender, Engine, MicrotaskReporter,
    TaskCompletion, TaskDecoder, TaskRegistry, ThreadPool,
};

#[cfg(test)]
use lumen_host::install;

mod bundle;
pub use bundle::bundle;
mod console;
mod esm;
pub use esm::file_is_esm;
mod deno;
mod jsx;
pub use deno::{configure_deno, DenoOptions};
mod process;
mod sigint;
mod standalone;
mod worker;

pub use console::{describe_error, render_value, ConsoleOut};
pub use lumen_host::native;
pub use lumen_host::{Completion, Ctx, Value};

/// Workers for blocking work. libuv's default; revisit when async fs lands and has numbers.
const POOL_SIZE: usize = 4;

// Give timers and callbacks another turn even when producers never stop posting.
const COMPLETIONS_PER_TURN: usize = 64;

/// Select public Node modules. Host globals and private dependencies remain installed.
/// This controls module resolution and is not a security boundary.
#[derive(Default)]
pub struct RuntimeBuilder {
    names: Vec<String>,
}

impl RuntimeBuilder {
    /// Add exact names, with or without the node: prefix. Subpaths are separate names.
    pub fn with_builtins(mut self, names: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        for name in names {
            let name = name.as_ref();
            self.names
                .push(name.strip_prefix("node:").unwrap_or(name).to_owned());
        }
        self
    }

    /// Make the global console importable as a module too.
    pub fn with_console(self) -> Self {
        self.with_builtins(["console"])
    }

    pub fn build(self) -> Result<Runtime, String> {
        let mut runtime =
            Runtime::configured(None, Some(&self.names)).map_err(|e| e.to_string())?;
        let available = runtime.builtin_names("__builtinNames");
        for name in &self.names {
            if !available.split(',').any(|n| n == name) {
                return Err(format!("unknown Node builtin: {name}"));
            }
        }
        let loader = esm::make_loader_with_paths(
            runtime.builtin_modules(),
            runtime.module_paths.clone(),
        );
        runtime.engine.set_module_loader_attrs(loader);
        Ok(runtime)
    }
}

/// A live module namespace borrowed from its runtime.
pub struct Module<'a> {
    ctx: &'a mut Ctx,
    namespace: Value,
}

impl Module<'_> {
    /// Read a named export (including "default"). Missing names yield undefined.
    pub fn get(&mut self, name: &str) -> Result<Value, String> {
        self.ctx
            .get_member(&self.namespace, name)
            .map_err(|_| format!("cannot read export {name}"))
    }

    pub fn namespace(&self) -> Value {
        self.namespace.clone()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Rejections {
    Report,
    Throw,
    Fatal,
}

struct FatalCallback;

pub struct Runtime {
    rejections: Rejections,
    /// The error-reporting shims (see `Runtime::new`): `(error) -> suppressed` for the global
    /// `onerror` convention and `(promise, reason) -> suppressed` for `onunhandledrejection`.
    fire_error: Value,
    fire_rejection: Value,
    process: Value,
    module_paths: esm::ModulePaths,
    // Fields drop in declaration order. Release the JS handles above before
    // Engine's final cycle collection, particularly on departing worker threads.
    engine: Engine,
    pool: ThreadPool,
    completions: mpsc::Receiver<TaskCompletion>,
}

impl Drop for Runtime {
    fn drop(&mut self) {
        lumen_node::cleanup_addons(self.engine.ctx());
    }
}

impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

impl Runtime {
    /// Start with no public Node modules. Runtime::new enables all of them.
    pub fn builder() -> RuntimeBuilder {
        RuntimeBuilder::default()
    }

    /// An engine with the runtime globals installed: timers, streaming `console`, minimal
    /// `process`, `queueMicrotask`.
    pub fn new() -> Runtime {
        Self::with_tier(None)
    }

    /// Apply a CLI override before running any extension initialization scripts.
    pub fn with_tier(tier: Option<lumen_host::Tier>) -> Runtime {
        Self::try_with_tier(tier).expect("failed to start runtime worker pool")
    }

    /// Like with_tier, returning worker creation errors to the caller.
    pub fn try_with_tier(tier: Option<lumen_host::Tier>) -> std::io::Result<Runtime> {
        Self::configured(tier, None)
    }

    /// Isolated runtime for white-box async-context tests. Node ops are present, but the
    /// production async-context glue is not installed, so a test copy cannot replace the
    /// original implementation's promise observers or destruction callbacks.
    #[cfg(test)]
    pub(crate) fn new_without_node_glue() -> Runtime {
        Self::configured_with_node_glue(None, None, false).expect("failed to start runtime worker pool")
    }

    fn configured(
        tier: Option<lumen_host::Tier>,
        allowed: Option<&[String]>,
    ) -> std::io::Result<Runtime> {
        Self::configured_with_node_glue(tier, allowed, true)
    }

    fn configured_with_node_glue(
        tier: Option<lumen_host::Tier>,
        allowed: Option<&[String]>,
        node_glue: bool,
    ) -> std::io::Result<Runtime> {
        let (tx, rx) = mpsc::channel();
        let pool = ThreadPool::try_new(POOL_SIZE, tx.clone())?;
        let mut engine = Engine::new();
        engine.settle_async_waits_from_host();
        let tier = tier.or_else(|| {
            // Engine::new already handles explicit LUMEN_TIER settings.
            (cfg!(all(
                feature = "bytecode-default",
                target_os = "linux",
                target_arch = "x86_64"
            )) && std::env::var_os("LUMEN_TIER").is_none())
            .then_some(lumen_host::Tier::Bytecode)
        });
        if let Some(tier) = tier {
            engine.set_tier(tier);
        }
        // Substrate first: fs's js_init runs during install and its ops need these.
        engine.ctx().op_state().put(pool.handle());
        // Dedicated-thread completions for unbounded-blocking work (child stdio) that must not
        // occupy a shared pool worker.
        engine.ctx().op_state().put(CompletionSender::new(tx));
        engine.ctx().op_state().put(TaskRegistry::default());
        engine
            .ctx()
            .op_state()
            .put(lumen_node::JsxFileTransform(esm::transform_jsx));
        if let Some(names) = allowed {
            let global = engine.global_this();
            engine
                .ctx()
                .set_member(
                    &global,
                    "__lumenAllowedBuiltins",
                    Value::from_string(names.join(",")),
                )
                .unwrap_or_else(|_| panic!("cannot configure builtin registry"));
        }
        let mut node = lumen_node::extension();
        if !node_glue {
            node.js_init = None;
            node.js_init_snapshot = None;
        }
        let indexes: &[(&[u8], lumen_host::EmbeddedIndex)] = if node_glue {
            &[lumen_web::GLUE_INDEX, lumen_node::GLUE_INDEX]
        } else {
            &[lumen_web::GLUE_INDEX]
        };
        lumen_host::install_indexed(
            &mut engine,
            &[
                lumen_timers::extension(),
                console::extension(),
                process::extension(),
                lumen_fs::extension(),
                lumen_web::extension(),
                // Last: node's glue wraps the fs global, Buffer uses TextEncoder (web), and
                // require() calls process.cwd().
                node,
                worker::extension(),
            ],
            indexes,
        );
        engine.define_global("__compileCommonJS", 2, |ctx, _, args| {
            let [lumen_host::Value::Str(filename), lumen_host::Value::Str(source), ..] = args
            else {
                return Err(ctx.make_error("TypeError", "Expected filename and source"));
            };
            ctx.compile_commonjs(filename.as_str(), source.as_str())
        });
        engine.define_global("__requireEsm", 1, esm::require_esm);
        engine.define_global("__registerImportHook", 1, |ctx, _, args| {
            let Some(hook) = args
                .first()
                .filter(|value| value.is_callable() || matches!(value, Value::Null))
            else {
                return Err(ctx.make_error("TypeError", "Expected an import hook"));
            };
            ctx.set_dynamic_import_hook(hook.clone());
            Ok(lumen_host::Value::Undefined)
        });
        engine.define_global("__fetchImportSource", 2, |ctx, _, args| {
            use lumen_host::Value;
            let [Value::Str(specifier), Value::Str(parent), ..] = args else {
                return Err(ctx.make_error("TypeError", "Expected specifier and parent URL"));
            };
            let kind = match args.get(2) {
                Some(Value::Str(s)) => Some(s.as_str()),
                _ => None,
            };
            let (key, source) =
                ctx.fetch_typed_import_source(specifier.as_str(), parent.as_str(), kind)?;
            // Hooks observe JSON content as JS strings, not native scalar text.
            // Keep other source types and the native key unchanged.
            let source = if kind == Some("json") {
                lumen_host::scalar_to_engine_string(source)
            } else {
                source
            };
            Ok(ctx.make_array(vec![Value::from_string(key), Value::from_string(source)]))
        });
        engine.define_global("__importSource", 2, |ctx, _, args| {
            use lumen_host::Value;
            let [Value::Str(key), Value::Str(source), ..] = args else {
                return Err(ctx.make_error("TypeError", "Expected module key and source"));
            };
            let kind = match args.get(2) {
                Some(Value::Str(s)) => Some(s.as_str()),
                _ => None,
            };
            Ok(ctx.import_engine_typed_source(key.to_string(), source.to_string(), kind))
        });
        process::install_data_props(&mut engine);
        deno::install(&mut engine);
        if node_glue
            && std::env::var_os("NODE_COMPILE_CACHE").is_some()
            && allowed.is_none_or(|names| names.iter().any(|n| n == "module"))
        {
            engine
                .eval("require('node:module').enableCompileCache()", false)
                .expect("compile cache initialization parses");
        }
        engine.define_global("__lumenRouteAsyncError", 1, |ctx, _, args| {
            let error = args.first().cloned().unwrap_or(Value::Undefined);
            AsyncLifecycle::route_error(ctx, &error).map(Value::Bool)
        });
        engine.define_global("__lumenRouteAsyncRejection", 2, |ctx, _, args| {
            let promise = args.first().cloned().unwrap_or(Value::Undefined);
            let error = args.get(1).cloned().unwrap_or(Value::Undefined);
            AsyncLifecycle::route_rejection(ctx, promise, error).map(Value::Bool)
        });
        // The HTML error-reporting globals (WinterTC Minimum Common API §5.2): `onerror` /
        // `onunhandledrejection` global event-handler properties and `reportError`. The fire
        // helpers return whether the default report is suppressed (`onerror` returning `true`;
        // `unhandledrejection`'s `event.preventDefault()`); the loop's uncaught/rejection
        // reporting consults them through handles grabbed (and then unglobaled) below. A throw
        // inside a handler never re-enters it — the original error still default-reports.
        engine
            .eval(
                r#"
                {
                    const routeAsyncError = globalThis.__lumenRouteAsyncError;
                    const routeAsyncRejection = globalThis.__lumenRouteAsyncRejection;
                    delete globalThis.__lumenRouteAsyncError;
                    delete globalThis.__lumenRouteAsyncRejection;
                    globalThis.onerror = null;
                    globalThis.onunhandledrejection = null;
                    globalThis.__lumen_fire_error = function (error) {
                        if (routeAsyncError(error)) return true;
                        const h = globalThis.onerror;
                        if (typeof h !== 'function') return false;
                        let message = '';
                        try {
                            message =
                                error instanceof Error
                                    ? `Uncaught ${error.name}: ${error.message}`
                                    : `Uncaught ${String(error)}`;
                        } catch {}
                        try {
                            return h.call(globalThis, message, '', 0, 0, error) === true;
                        } catch {
                            return false;
                        }
                    };
                    {
                        const ErrorClass = Error;
                        const stringify = String;
                        const isError = ErrorClass.isError;
                        const hasOwn = Object.hasOwn;
                        function suppressedWebRejection(promise, reason) {
                            const h = globalThis.onunhandledrejection;
                            if (typeof h !== 'function') return false;
                            let prevented = false;
                            const event = {
                                type: 'unhandledrejection',
                                promise,
                                reason,
                                cancelable: true,
                                preventDefault() { prevented = true; },
                                get defaultPrevented() { return prevented; },
                            };
                            try {
                                h.call(globalThis, event);
                            } catch {}
                            return prevented;
                        }
                        function emitNodeException(proc, error, origin) {
                            proc.emit('uncaughtExceptionMonitor', error, origin);
                            return proc.emit('uncaughtException', error, origin);
                        }
                        const fireWebError = globalThis.__lumen_fire_error;
                        globalThis.__lumen_fire_error = function (error, proc) {
                            if (fireWebError(error)) return true;
                            return proc ? emitNodeException(proc, error, "uncaughtException") : false;
                        };
                        globalThis.__lumen_fire_rejection = function (promise, reason, proc) {
                            if (routeAsyncRejection(promise, reason)) return true;
                            if (suppressedWebRejection(promise, reason)) return true;
                            if (!proc) return false;
                            try {
                                if (proc.emit('unhandledRejection', reason, promise)) return true;
                            } catch (listenerError) {
                                if (emitNodeException(proc, listenerError, 'uncaughtException')) return true;
                                // Rethrow so a thrown true cannot look like the handled result.
                                throw listenerError;
                            }
                            let err = reason;
                            if (!isError(reason) &&
                                !(reason !== null && typeof reason === 'object' && hasOwn(reason, 'stack'))) {
                                const detail = reason !== null && (typeof reason === 'object' || typeof reason === 'function')
                                    ? typeof reason : stringify(reason);
                                err = new ErrorClass('Unhandled promise rejection: ' + detail);
                                err.name = 'UnhandledPromiseRejection';
                                err.code = 'ERR_UNHANDLED_REJECTION';
                            }
                            return emitNodeException(proc, err, 'unhandledRejection') ? true : err;
                        };
                    }
                    {
                        const fire = globalThis.__lumen_fire_error;
                        const report = console.__reportUncaught;
                        delete console.__reportUncaught;
                        globalThis.reportError = function reportError(e) {
                            if (arguments.length === 0)
                                throw new TypeError('reportError requires at least 1 argument');
                            if (!fire(e)) report(e);
                        };
                    }
                }
                "#,
                false,
            )
            .expect("error-reporting shim parses");
        let global = engine.global_this();
        // Capture the same stripper used by CommonJS before application code can replace it.
        if node_glue {
            let strip = engine
                .ctx()
                .get_member(&global, "__lumenStripTypeScriptTypes")
                .unwrap_or_else(|_| panic!("TypeScript stripper installed by lumen-node"));
            engine.ctx().set_module_source_transform(
                |key| key.ends_with(".ts") || key.ends_with(".mts"),
                strip,
            );
        }
        // Capture the runtime's original reporter, independent of later
        // changes to the global reportError or Promise methods.
        let report = engine
            .ctx()
            .member_get(&global, "reportError")
            .unwrap_or_else(|_| panic!("error reporter installed"));
        engine.ctx().op_state().put(MicrotaskReporter(report));
        engine.define_global("queueMicrotask", 1, |ctx, _, args| {
            let Some(callback) = args.first().filter(|cb| cb.is_callable()).cloned() else {
                return Err(ctx.make_error("TypeError", "queueMicrotask expects a function"));
            };
            let report = ctx.op_state().get::<MicrotaskReporter>().unwrap().0.clone();
            let observed = ctx
                .op_state()
                .get::<AsyncLifecycle>()
                .is_some_and(|lifecycle| lifecycle.observation_enabled());
            if !observed {
                // Without async_hooks observation active, a microtask is not a resource. The
                // engine still captures and restores the async context for queued microtasks.
                ctx.enqueue_microtask_for_host(callback, report);
                return Ok(Value::Undefined);
            }
            let scope = AsyncScope::capture(ctx, "Microtask")?;
            let runner = ctx.new_native_fn(
                "queueMicrotask",
                0,
                std::rc::Rc::new(move |ctx, _, _| {
                    let result = scope.run(ctx, |ctx| {
                        let result = ctx.invoke(callback.clone(), Value::Undefined, &[]);
                        AsyncLifecycle::callback_result(ctx, result)
                    });
                    let destroyed = scope.destroy(ctx);
                    match (result, destroyed) {
                        (Err(error), _) => Err(error),
                        (Ok(_), Err(error)) => Err(error),
                        (Ok(value), Ok(())) => Ok(value),
                    }
                }),
            );
            ctx.enqueue_microtask_for_host(runner, report);
            Ok(Value::Undefined)
        });
        let fire_error = engine
            .ctx()
            .get_member(&global, "__lumen_fire_error")
            .unwrap_or_else(|_| panic!("error-reporting shim installed"));
        let fire_rejection = engine
            .ctx()
            .get_member(&global, "__lumen_fire_rejection")
            .unwrap_or_else(|_| panic!("error-reporting shim installed"));
        engine
            .eval(
                "delete globalThis.__lumen_fire_error; delete globalThis.__lumen_fire_rejection;",
                false,
            )
            .expect("shim cleanup");
        let process = engine
            .ctx()
            .member_get(&global, "process")
            .unwrap_or_else(|_| panic!("process installed"));
        let module_paths: esm::ModulePaths = std::rc::Rc::new(std::cell::RefCell::new(
            std::collections::HashMap::new(),
        ));
        let paths_lookup = module_paths.clone();
        engine.set_module_path_resolver(move |key| paths_lookup.borrow().get(key).cloned());
        engine.ctx().op_state().put(process::NextTicks::default());
        Ok(Runtime {
            rejections: Rejections::Report,
            process,
            engine,
            pool,
            completions: rx,
            fire_error,
            fire_rejection,
            module_paths,
        })
    }

    /// The engine, for embedder access beyond script evaluation (defining globals, etc.).
    pub fn engine(&mut self) -> &mut Engine {
        &mut self.engine
    }

    /// Enable Node's default unhandled-rejection policy for CLI entries only.
    /// Embedders and workers retain their web-style reporting behavior.
    pub fn throw_unhandled_rejections(&mut self) {
        self.rejections = Rejections::Throw;
        // queueMicrotask uses the engine's callback reporter rather than fire().
        // Install the same CLI policy there without changing global reportError.
        let fire = self.fire_error.clone();
        let process = self.process.clone();
        let reporter = self.engine.ctx().new_native_fn(
            "reportCallbackError",
            1,
            std::rc::Rc::new(move |ctx, _, args| {
                let error = args.first().cloned().unwrap_or(Value::Undefined);
                report_cli_exception(ctx, &fire, &process, error);
                Ok(Value::Undefined)
            }),
        );
        self.engine
            .ctx()
            .op_state()
            .put(MicrotaskReporter(reporter));
    }

    /// The CLI's natural shutdown sequence: emit `beforeExit` (pumping the loop whenever a
    /// listener schedules more work), then emit the final synchronous `exit` notification.
    /// Exit listeners may change the status but cannot start another turn of the loop.
    pub fn emit_process_exit(&mut self) -> Result<i32, String> {
        fn exit_code(ctx: &mut Ctx, process: &Value) -> Result<i32, Value> {
            match ctx.member_get(process, "exitCode")? {
                Value::Undefined | Value::Null => Ok(0),
                v => Ok(ctx.coerce_number(&v)? as i32),
            }
        }

        let process = self.process.clone();
        let result = (|| {
            while self.rejections != Rejections::Fatal && !self.engine.is_interrupted() {
                let code = exit_code(self.engine.ctx(), &process)?;
                let emit = self.engine.ctx().member_get(&process, "emit")?;
                let emitted = self.engine.call_function(
                    &emit,
                    process.clone(),
                    &[Value::str("beforeExit"), Value::Num(code.into())],
                );
                if let Err(error) = emitted {
                    if self.rejections == Rejections::Throw {
                        self.report_uncaught(&error);
                    } else {
                        return Err(error);
                    }
                }
                if self.rejections != Rejections::Fatal && !self.engine.is_interrupted() {
                    self.drain_ticks();
                }
                if self.rejections != Rejections::Fatal && !self.engine.is_interrupted() {
                    self.engine.run_microtasks();
                    self.rejection_checkpoint();
                }
                if self.rejections == Rejections::Fatal
                    || self.engine.is_interrupted()
                    || self.idle()
                {
                    break;
                }
                self.run_to_completion();
            }

            let ctx = self.engine.ctx();
            ctx.member_set(&process, "_exiting", Value::Bool(true))?;
            let code = exit_code(ctx, &process)?;
            let emit = ctx.member_get(&process, "emit")?;
            self.engine.call_function(
                &emit,
                process.clone(),
                &[Value::str("exit"), Value::Num(code.into())],
            )?;
            self.engine.run_microtasks();
            exit_code(self.engine.ctx(), &process)
        })();
        result.map_err(|e| describe_error(self.engine.ctx(), &e))
    }

    /// Run `path` as a CommonJS program entry (`require.main === module`, with `__dirname`/
    /// `__filename`/`require` in scope), then loop to quiescence. `Err` is the rendered
    /// uncaught error. This is what the CLI uses for `lumen-cli file.js`.
    pub fn run_main(&mut self, path: &str) -> Result<(), String> {
        let result = self.start_main(path);
        // A fatal entry error must not wait for unrelated work such as an open stdin pipe.
        if result.is_ok() || self.rejections == Rejections::Report {
            self.run_to_completion();
        }
        result
    }

    /// Start `path` as the CJS main module WITHOUT pumping the macrotask loop (only the top-level
    /// microtask checkpoint runs). Worker threads use this: the caller arms its message inbox
    /// first and then drives the loop itself. `Err` is the rendered uncaught error.
    pub(crate) fn start_main(&mut self, path: &str) -> Result<(), String> {
        // A CJS script can still dynamic-`import()`: give the engine the ESM loader and resolve
        // bare relative specifiers against the entry file.
        let loader = esm::make_loader_with_paths(self.builtin_modules(), self.module_paths.clone());
        self.engine.set_module_loader_attrs(loader);
        if let Ok(abs) = std::fs::canonicalize(path) {
            self.engine.set_import_base(&abs.to_string_lossy());
        }
        let global = self.engine.global_this();
        let run_main = self
            .engine
            .ctx()
            .get_member(&global, "__runMain")
            .map_err(|_| "node runtime not installed".to_string())?;
        let result = self.engine.call_function(
            &run_main,
            Value::Undefined,
            &[Value::from_string(path.to_string())],
        );
        let result = AsyncLifecycle::callback_result(self.engine.ctx(), result);
        self.engine.run_microtasks();
        result
            .map(|_| ())
            .map_err(|e| describe_error(self.engine.ctx(), &e))
    }

    /// Run `path` as an ES module: its `import` graph resolves against disk + `node_modules`
    /// (and the `node:` builtins), then the loop runs to quiescence so top-level `await`,
    /// timers, and I/O settle. `Err` is the rendered uncaught error.
    pub fn run_module(&mut self, path: &str) -> Result<(), String> {
        let source =
            std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?;
        // A `.jsx` entry is lowered to plain JS before the engine parses it.
        let source = if path.ends_with(".jsx") {
            esm::transform_jsx(std::path::Path::new(path), &source)
                .map_err(|e| format!("JSX transform failed for {path}: {e}"))?
        } else {
            source
        };
        let key = std::fs::canonicalize(path)
            .unwrap_or_else(|_| std::path::PathBuf::from(path))
            .to_string_lossy()
            .into_owned();
        let result = self.eval_module(&source, &key).map(|_| ());
        if result.is_err() && self.rejections == Rejections::Report {
            if let Err(error) = self.engine.module_namespace(&key) {
                let ctx = self.engine.ctx();
                if ctx.is_error_value(&error) {
                    if let Ok(Value::Str(stack)) = ctx.member_get(&error, "stack") {
                        return Err(stack.to_string());
                    }
                }
            }
        }
        result
    }

    /// Compile the entry without executing application code.
    fn prepare_build(&mut self, path: &str, esm: bool) -> Result<(String, String), String> {
        let key = std::fs::canonicalize(path).map_err(|e| format!("{path}: {e}"))?;
        let key = key.to_str().ok_or("non-UTF-8 entry path")?;
        let source = if esm {
            let loader = esm::make_loader_with_paths(self.builtin_modules(), self.module_paths.clone());
            self.engine.set_module_loader_attrs(loader);
            let source = std::fs::read_to_string(key).map_err(|e| format!("{key}: {e}"))?;
            if key.ends_with(".jsx") {
                esm::transform_jsx(std::path::Path::new(key), &source)?
            } else {
                source
            }
        } else {
            self.bundle_commonjs(key)?
        };
        Ok((key.to_owned(), source))
    }

    pub fn compile_aot(
        &mut self,
        path: &str,
        esm: bool,
        portable: bool,
    ) -> Result<Vec<u8>, String> {
        let (key, source) = self.prepare_build(path, esm)?;
        self.engine.compile_aot(&key, &source, esm, portable)
    }

    pub fn compile_native(
        &mut self,
        path: &str,
        esm: bool,
    ) -> Result<(String, Option<Vec<u8>>), String> {
        // Unscoped TS entries with imports cannot use the CommonJS wrapper.
        // Lower those graphs and TSX to a script before the same native backend.
        let prepared = self.prepare_build(path, esm);
        if path.ends_with(".tsx") || (!esm && path.ends_with(".ts") && prepared.is_err()) {
            let source = bundle(&[path.to_owned()])?;
            return self.engine.native_source(path, &source, false);
        }
        let (key, source) = prepared?;
        self.engine.native_source(&key, &source, esm)
    }

    /// Native applications enter directly through a linked function.
    pub fn run_native(
        &mut self,
        entry: &str,
        esm: bool,
        code: fn(&mut Ctx) -> native::Js,
    ) -> Result<(), String> {
        self.prepare_app(entry)?;
        let result = native::enter(self.engine.ctx(), esm, code);
        self.engine.run_microtasks();
        self.run_to_completion();
        result
            .map(|_| ())
            .map_err(|e| describe_error(self.engine.ctx(), &e))
    }

    /// All arguments after argv[0] belong to the app, including CLI-looking flags.
    fn prepare_app(&mut self, entry: &str) -> Result<(), String> {
        let mut args = std::env::args();
        let argv = args
            .next()
            .into_iter()
            .chain(std::iter::once(entry.to_owned()))
            .chain(args)
            .map(Value::from_string)
            .collect();
        let global = self.engine.global_this();
        let ctx = self.engine.ctx();
        let process = ctx
            .get_member(&global, "process")
            .map_err(|_| "missing process")?;
        let argv = ctx.make_array(argv);
        ctx.set_member(&process, "argv", argv)
            .map_err(|_| "cannot set process.argv")?;
        let loader = esm::make_loader_with_paths(self.builtin_modules(), self.module_paths.clone());
        self.engine.set_module_loader_attrs(loader);
        Ok(())
    }

    pub fn run_aot(&mut self, image: &[u8]) -> Result<(), String> {
        self.run_graph(image, None)
    }

    pub fn run_linked(&mut self, image: &[u8], code: &native::linked::Code) -> Result<(), String> {
        self.run_graph(image, Some(code))
    }

    fn run_graph(
        &mut self,
        image: &[u8],
        code: Option<&native::linked::Code>,
    ) -> Result<(), String> {
        self.prepare_app(Engine::aot_entry(image)?)?;
        let result = self.engine.eval_graph(image, code);
        self.run_to_completion();
        if let Some(key) = result? {
            self.engine
                .module_namespace(&key)
                .map_err(|e| describe_error(self.engine.ctx(), &e))?
                .ok_or_else(|| format!("module evaluation still pending: {key}"))?;
        }
        Ok(())
    }

    /// Evaluate in-memory ESM and drain the event loop before reading exports.
    /// The key is the module cache identity and the base for relative imports.
    pub fn eval_module(&mut self, source: &str, key: &str) -> Result<Module<'_>, String> {
        let loader = esm::make_loader_with_paths(self.builtin_modules(), self.module_paths.clone());
        let result = self.engine.eval_module_attrs(source, key, loader);
        if matches!(&result, Ok(Completion::Value(_))) || self.rejections == Rejections::Report {
            self.run_to_completion();
        }
        match result {
            Ok(Completion::Value(_)) => {
                let namespace = self
                    .engine
                    .module_namespace(key)
                    .map_err(|e| describe_error(self.engine.ctx(), &e))?
                    .ok_or_else(|| format!("module evaluation still pending: {key}"))?;
                Ok(Module {
                    ctx: self.engine.ctx(),
                    namespace,
                })
            }
            Ok(Completion::Throw { name, message }) => Err(if name.is_empty() {
                message
            } else {
                format!("{name}: {message}")
            }),
            Err(e) => Err(format!("SyntaxError: {} (line {})", e.message, e.line)),
        }
    }

    /// Evaluate a Worker entry `source` (a module when `is_module`, else a classic script) WITHOUT
    /// running the loop — the caller arms the message inbox first, then pumps the loop itself so
    /// the worker stays alive for messages. `base` seeds relative-import resolution. `Err` is the
    /// rendered load/parse/top-level error.
    pub fn eval_worker_entry(
        &mut self,
        source: &str,
        base: &str,
        is_module: bool,
    ) -> Result<(), String> {
        let loader = esm::make_loader_with_paths(self.builtin_modules(), self.module_paths.clone());
        self.engine.set_module_loader_attrs(loader);
        self.engine.set_import_base(base);
        let result = if is_module {
            let loader = esm::make_loader_with_paths(self.builtin_modules(), self.module_paths.clone());
            self.engine.eval_module_attrs(source, base, loader)
        } else {
            self.engine.eval(source, false)
        };
        // Drain the microtask checkpoint from top-level code, but not the macrotask loop.
        if !self.engine.is_interrupted() {
            self.engine.run_microtasks();
        }
        if self.engine.is_interrupted() {
            return Ok(());
        }
        match result {
            Ok(Completion::Value(_)) => Ok(()),
            Ok(Completion::Throw { name, message }) => Err(if name.is_empty() {
                message
            } else {
                format!("{name}: {message}")
            }),
            Err(e) => Err(format!("SyntaxError: {} (line {})", e.message, e.line)),
        }
    }

    /// Workers keep a referenced inbox task and poll for cooperative termination
    /// even when the channel has no messages and there is no timer deadline.
    pub fn run_worker_loop(&mut self, stop: &AtomicBool) {
        self.run_worker_loop_until(stop, |_| false);
    }

    fn run_worker_loop_until(
        &mut self,
        stop: &AtomicBool,
        should_stop: impl FnMut(&mut Self) -> bool,
    ) {
        self.drive_event_loop(Some(stop), should_stop);
    }

    fn builtin_names(&mut self, property: &str) -> String {
        let global = self.engine.global_this();
        let ctx = self.engine.ctx();
        ctx.get_member(&global, property)
            .ok()
            .and_then(|v| ctx.coerce_string(&v).ok())
            .map(|s| s.to_string())
            .unwrap_or_default()
    }

    /// Build synthetic ESM source from the export names captured during builtin installation.
    fn builtin_modules(&mut self) -> esm::BuiltinModules {
        let names = self.builtin_names("__esmBuiltinNames");
        let global = self.engine.global_this();
        let ctx = self.engine.ctx();
        let mut map = std::collections::HashMap::new();
        let exports = ctx.get_member(&global, "__esmBuiltinExports").ok();
        if let Some(exports) = exports {
            for key in names.split(',').filter(|s| !s.is_empty()) {
                let name = key.strip_prefix("node:").unwrap_or(key);
                if let Ok(keys) = ctx.get_member(&exports, key) {
                    if matches!(keys, Value::Null) {
                        map.insert(key.to_owned(), None);
                        continue;
                    }
                    let len = ctx
                        .get_member(&keys, "length")
                        .ok()
                        .and_then(|v| v.as_num_opt())
                        .filter(|n| n.is_finite() && *n >= 0.0 && *n <= 1_000_000.0)
                        .unwrap_or(0.0) as usize;
                    let mut names = Vec::with_capacity(len);
                    for n in 0..len {
                        if let Ok(Value::Str(name)) = ctx.get_member(&keys, &n.to_string()) {
                            names.push(name.to_string());
                        }
                    }
                    map.insert(key.to_owned(), Some(esm::builtin_source(name, names)));
                }
            }
        }
        esm::BuiltinModules(map)
    }

    /// Evaluate a script, then run the event loop until quiescent — timers fired, spawned
    /// work completed, promise queue empty.
    pub fn eval(&mut self, src: &str) -> Result<Completion, lumen_host::ParseError> {
        let result = self.engine.eval(src, false);
        if matches!(&result, Ok(Completion::Value(_))) || self.rejections == Rejections::Report {
            self.run_to_completion();
        }
        result
    }

    /// Spawn blocking work on the pool; when it finishes, `decode` turns its payload into
    /// arguments and `callback` runs on the loop thread. This is the pattern async fs ops
    /// will use from inside native fns (via the `SpawnHandle`/`TaskRegistry` in `OpState`).
    pub fn spawn_blocking(
        &mut self,
        work: impl FnOnce() -> Box<dyn std::any::Any + Send> + Send + 'static,
        callback: Value,
        decode: TaskDecoder,
    ) -> Result<(), Value> {
        let id = TaskRegistry::register(self.engine.ctx(), callback, None, decode, "LUMENWORK")?;
        self.pool.spawn_blocking(id, work);
        Ok(())
    }

    /// Run until no queued callbacks, jobs or referenced handles remain.
    pub fn run_to_completion(&mut self) {
        self.drive_event_loop(None, |_| false);
    }

    fn stopped(&self, stop: Option<&AtomicBool>) -> bool {
        self.rejections == Rejections::Fatal
            || self.engine.is_interrupted()
            || stop.is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    fn drive_event_loop(
        &mut self,
        stop: Option<&AtomicBool>,
        mut should_stop: impl FnMut(&mut Self) -> bool,
    ) {
        let mut first_turn = true;
        let mut callbacks = VecDeque::new();
        if self.stopped(stop) {
            return;
        }
        self.engine.run_microtasks();
        self.rejection_checkpoint();

        while !self.stopped(stop) {
            // Before the timers, which may be due later than a wait that ran out of time.
            let settled = self.engine.settle_async_waits();
            if settled {
                self.rejection_checkpoint();
            }
            // Swap empty buffers back into the queues. JS can enqueue the next
            // batch while this one runs, without extending the current turn.
            self.take_queued_callbacks(&mut callbacks);
            if let Some(metrics) = self.engine.ctx().host_mut::<process::LoopMetrics>() {
                metrics.turns += 1;
                metrics.waiting += callbacks.len() as u64;
            }
            let mut progressed = settled || !callbacks.is_empty();
            while let Some((cb, args, scope)) = callbacks.pop_front() {
                if self.stopped(stop) {
                    return;
                }
                self.fire_with_rejections(&cb, &args, &scope);
            }
            if first_turn {
                first_turn = false;
                // Check liveness while the startup immediates are still queued.
                progressed |= self.fire_due_timers(stop);
            }
            if self.stopped(stop) {
                return;
            }
            if self.immediates_ready() {
                self.immediates().begin_phase();
                while !self.stopped(stop) {
                    let Some((cb, receiver, args, scope)) = self.immediates().pop_active() else {
                        break;
                    };
                    progressed = true;
                    self.fire_callback(&cb, receiver, &args, &scope);
                }
            }
            progressed |= self.fire_due_timers(stop);
            for _ in 0..COMPLETIONS_PER_TURN {
                if self.stopped(stop) {
                    return;
                }
                let Ok(done) = self.completions.try_recv() else {
                    break;
                };
                progressed = true;
                if let Some(metrics) = self.engine.ctx().host_mut::<process::LoopMetrics>() {
                    metrics.waiting += 1;
                }
                self.dispatch(done);
            }
            // A web-style rejection listener may have queued more jobs.
            if self.engine.has_pending_jobs() {
                self.engine.run_microtasks();
                self.rejection_checkpoint();
                continue;
            }
            if progressed {
                continue;
            }
            if self.stopped(stop) || self.idle() || should_stop(self) {
                return;
            }
            // Only a timer, completion, signal or worker stop can wake us.
            let mut wait = self
                .next_timer_deadline()
                .map(|deadline| deadline.saturating_duration_since(Instant::now()));
            if stop.is_some() {
                let poll = Duration::from_millis(50);
                wait = Some(wait.map_or(poll, |delay| delay.min(poll)));
            }
            let done = match wait {
                Some(delay) if delay.is_zero() => continue,
                Some(delay) => match self.completions.recv_timeout(delay) {
                    Ok(done) => done,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                },
                None => match self.completions.recv() {
                    Ok(done) => done,
                    Err(_) => return,
                },
            };
            if self.stopped(stop) {
                return;
            }
            self.dispatch(done);
        }
    }

    fn idle(&mut self) -> bool {
        self.idle_with_tasks(TaskRegistry::has_ref_pending)
    }

    fn idle_with_tasks(&mut self, has_pending: impl FnOnce(&TaskRegistry) -> bool) -> bool {
        if self.engine.has_pending_jobs() {
            return false;
        }
        let state = self.engine.ctx().op_state();
        if state
            .get::<process::NextTicks>()
            .is_some_and(|ticks| !ticks.0.is_empty())
        {
            return false;
        }
        let callbacks_queued = state
            .get::<CallbackQueue>()
            .is_some_and(|q| !q.queue.is_empty());
        let immediates_pending = state
            .get::<lumen_timers::Immediates>()
            .is_some_and(|queue| queue.has_pending());
        let timers_pending = state
            .get::<lumen_timers::Timers>()
            .is_some_and(|t| t.has_pending());
        let tasks_pending = state.get::<TaskRegistry>().is_some_and(has_pending);
        let ports_pending = state.get::<lumen_node::PortRef>().is_some_and(|r| r.0);
        !callbacks_queued
            && !immediates_pending
            && !timers_pending
            && !tasks_pending
            && !ports_pending
    }

    fn immediates(&mut self) -> &mut lumen_timers::Immediates {
        self.engine.ctx().host_mut().expect("timers installed")
    }

    fn immediates_ready(&mut self) -> bool {
        let queue = self.immediates();
        queue.has_pending() || (!queue.is_empty() && !self.idle())
    }

    fn take_queued_callbacks(&mut self, callbacks: &mut VecDeque<(Value, Vec<Value>, AsyncScope)>) {
        let state = self.engine.ctx().op_state();
        if let Some(q) = state.get_mut::<CallbackQueue>() {
            std::mem::swap(callbacks, &mut q.queue);
        }
        if let Some((cb, scope)) = state
            .get_mut::<sigint::Watch>()
            .and_then(sigint::Watch::pending)
        {
            callbacks.push_back((cb, Vec::new(), scope));
        }
    }

    fn fire_due_timers(&mut self, stop: Option<&AtomicBool>) -> bool {
        let Some(phase) = self
            .engine
            .ctx()
            .host_mut::<lumen_timers::Timers>()
            .and_then(|timers| timers.begin_phase())
        else {
            return false;
        };
        // Include unreferenced timers only when other work keeps the loop alive.
        if self.idle() {
            return false;
        }
        let mut fired = false;
        while !self.stopped(stop) {
            let Some((cb, args, scope)) = self
                .engine
                .ctx()
                .host_mut::<lumen_timers::Timers>()
                .and_then(|timers| timers.pop_due(&phase))
            else {
                break;
            };
            fired = true;
            self.fire_with_rejections(&cb, &args, &scope);
        }
        fired
    }

    fn next_timer_deadline(&mut self) -> Option<Instant> {
        let wait = self.engine.next_async_wait_deadline();
        let state = self.engine.ctx().op_state();
        let timer = state.get_mut::<lumen_timers::Timers>()?.next_deadline();
        let deadline = timer.into_iter().chain(wait).min();
        // Bound signal dispatch latency during blocking waits without making
        // a listener keep an otherwise idle runtime alive.
        if state.has::<sigint::Watch>() {
            let poll = Instant::now() + Duration::from_millis(10);
            return Some(deadline.map_or(poll, |timer| timer.min(poll)));
        }
        deadline
    }

    /// Settle one completed task: decode the payload, then run the success callback — or the
    /// failure one (a promise's reject) when the decoder says the work failed.
    fn dispatch(&mut self, done: TaskCompletion) {
        if done.result.is::<lumen_host::TaskUpdate>() {
            let update = done.result.downcast::<lumen_host::TaskUpdate>().unwrap();
            let Some(tasks) = self.engine.ctx().host_mut::<TaskRegistry>() else {
                return;
            };
            let Some(callback) = tasks.callback(done.task) else {
                return;
            };
            let scope = tasks.scope(done.task).expect("registered task has a scope");
            let finished = update.finished;
            if finished {
                tasks.take(done.task);
            }
            self.record_event();
            if let Err(error) = scope.run(self.engine.ctx(), |ctx| {
                let result = (update.run)(ctx, callback).map(|()| Value::Undefined);
                AsyncLifecycle::callback_result(ctx, result)
            }) {
                self.report_uncaught(&error);
            }
            if finished {
                if let Err(error) = scope.destroy(self.engine.ctx()) {
                    self.report_uncaught(&error);
                }
            }
            self.engine.run_microtasks();
            self.rejection_checkpoint();
            return;
        }
        let entry = self
            .engine
            .ctx()
            .host_mut::<TaskRegistry>()
            .and_then(|r| r.take(done.task));
        let Some(entry) = entry else {
            return; // cancelled while in flight
        };
        let outcome = entry.scope.run(self.engine.ctx(), |ctx| {
            let result = match (entry.decode)(ctx, done.result) {
                Ok(args) => ctx.invoke(entry.on_ok.clone(), Value::Undefined, &args),
                Err(error) => match &entry.on_err {
                    Some(reject) => ctx.invoke(reject.clone(), Value::Undefined, &[error]),
                    None => Err(error),
                },
            };
            AsyncLifecycle::callback_result(ctx, result)
        });
        if let Err(error) = outcome {
            self.report_uncaught(&error);
        }
        if let Err(error) = entry.scope.destroy(self.engine.ctx()) {
            self.report_uncaught(&error);
        }
        self.engine.run_microtasks();
        self.rejection_checkpoint();
    }

    fn fire_with_rejections(&mut self, callback: &Value, args: &[Value], scope: &AsyncScope) {
        self.fire_callback(callback, Value::Undefined, args, scope);
    }

    fn record_event(&mut self) {
        if let Some(metrics) = self.engine.ctx().host_mut::<process::LoopMetrics>() {
            metrics.events += 1;
        }
    }

    fn fire_callback(
        &mut self,
        callback: &Value,
        receiver: Value,
        args: &[Value],
        scope: &AsyncScope,
    ) {
        self.record_event();
        if self.rejections == Rejections::Report {
            return self.fire(callback, receiver, args, scope);
        }
        if let Err(e) = scope.run(self.engine.ctx(), |ctx| {
            let result = ctx.invoke(callback.clone(), receiver, args);
            AsyncLifecycle::callback_result(ctx, result)
        }) {
            self.report_uncaught(&e);
        }
        self.engine.run_microtasks();
        self.rejection_checkpoint();
    }

    /// One JS callback entry: call, report an uncaught throw, then the microtask checkpoint.
    fn fire(&mut self, callback: &Value, receiver: Value, args: &[Value], scope: &AsyncScope) {
        if self.engine.is_interrupted() {
            return;
        }
        if let Err(e) = scope.run(self.engine.ctx(), |ctx| {
            let result = ctx.invoke(callback.clone(), receiver, args);
            AsyncLifecycle::callback_result(ctx, result)
        }) {
            if !self.engine.is_interrupted() {
                self.report_uncaught(&e);
            }
        }
        if !self.engine.is_interrupted() {
            self.engine.run_microtasks();
            self.rejection_checkpoint();
        }
    }

    /// CLI callback exceptions are fatal unless handled. Embedders and workers
    /// retain their web-style reporting policy.
    fn report_uncaught(&mut self, error: &Value) {
        if self.engine.is_interrupted() {
            return;
        }
        if self.rejections == Rejections::Throw {
            report_cli_exception(
                self.engine.ctx(),
                &self.fire_error,
                &self.process,
                error.clone(),
            );
            self.check_fatal_callback();
            return;
        }
        // HTML "report an exception": the global `onerror` handler runs first; returning `true`
        // suppresses the default report.
        let fire = self.fire_error.clone();
        if let Ok(Value::Bool(true)) =
            self.engine
                .call_function(&fire, Value::Undefined, std::slice::from_ref(error))
        {
            return;
        }
        let text = console::describe_error(self.engine.ctx(), error);
        console::write_err_line(self.engine.ctx(), format!("Uncaught {text}"));
    }

    /// Report promises rejected without a handler (Node prints `Uncaught (in promise) …`). Called
    /// after each microtask checkpoint; a rejection handled in the same checkpoint won't appear.
    fn report_unhandled_rejections(&mut self) {
        if self.engine.is_interrupted() {
            return;
        }
        for (promise, reason) in self.engine.take_unhandled_rejections_full() {
            // The global `onunhandledrejection` handler runs first; `event.preventDefault()`
            // suppresses the default report.
            let fire = self.fire_rejection.clone();
            if let Ok(Value::Bool(true)) =
                self.engine
                    .call_function(&fire, Value::Undefined, &[promise, reason.clone()])
            {
                continue;
            }
            let text = console::describe_error(self.engine.ctx(), &reason);
            console::write_err_line(self.engine.ctx(), format!("Uncaught (in promise) {text}"));
        }
    }

    fn check_fatal_callback(&mut self) -> bool {
        if self.engine.ctx().host_mut::<FatalCallback>().is_some() {
            self.rejections = Rejections::Fatal;
            return true;
        }
        false
    }

    fn rejection_checkpoint(&mut self) {
        // Node runs nextTick before destroy immediates. Both rejection policies use
        // the priority queue, so drain it before delivering lifecycle destruction.
        if self.rejections != Rejections::Fatal {
            self.drain_ticks();
            if self.rejections == Rejections::Fatal {
                return;
            }
        }

        let checkpoint = self
            .engine
            .ctx()
            .op_state()
            .get::<AsyncLifecycle>()
            .map(|hooks| hooks.checkpoint.clone())
            .unwrap_or(Value::Undefined);
        if checkpoint.is_callable() {
            if let Err(error) = self
                .engine
                .call_function(&checkpoint, Value::Undefined, &[])
            {
                self.report_uncaught(&error);
            }
        }

        match self.rejections {
            Rejections::Report => {
                self.drain_ticks();
                return self.report_unhandled_rejections();
            }
            Rejections::Fatal => return,
            Rejections::Throw => {}
        }
        let proc = self.process.clone();
        loop {
            if self.check_fatal_callback() {
                return;
            }
            self.drain_ticks();
            if self.rejections == Rejections::Fatal {
                return;
            }
            let pending = self.engine.take_cli_rejections();
            if pending.is_empty() {
                return;
            }
            for (promise, reason, primitive_diagnostic) in pending {
                // The global `onunhandledrejection` handler runs first; `event.preventDefault()`
                // suppresses the default report.
                let fire = self.fire_rejection.clone();
                let text = match self.engine.call_function(
                    &fire,
                    Value::Undefined,
                    &[promise, reason.clone(), proc.clone()],
                ) {
                    Ok(Value::Bool(true)) => continue,
                    Err(handler_error) => {
                        console::describe_error(self.engine.ctx(), &handler_error)
                    }
                    Ok(err) => {
                        let mut text = console::describe_error(self.engine.ctx(), &err);
                        text.push_str(&primitive_diagnostic);
                        text
                    }
                };
                console::write_err_line(self.engine.ctx(), format!("Uncaught (in promise) {text}"));
                self.rejections = Rejections::Fatal;
                let _ = self
                    .engine
                    .ctx()
                    .member_set(&self.process, "exitCode", Value::Num(1.0));
                return;
            }
            // Rejection listeners can schedule more reactions or next ticks.
            self.engine.run_microtasks();
        }
    }

    /// A tick can still attach a catch before this turn's rejection is fatal.
    /// Drain the queue without re-entering rejection reporting after every tick.
    fn drain_ticks(&mut self) {
        loop {
            let mut ran = false;
            while let Some((cb, args, scope)) = self
                .engine
                .ctx()
                .host_mut::<process::NextTicks>()
                .and_then(|ticks| ticks.0.pop_front())
            {
                if self.engine.is_interrupted() {
                    return;
                }
                ran = true;
                if let Err(e) = scope.run(self.engine.ctx(), |ctx| {
                    let result = ctx.invoke(cb.clone(), Value::Undefined, &args);
                    AsyncLifecycle::callback_result(ctx, result)
                }) {
                    self.report_uncaught(&e);
                    if self.rejections == Rejections::Fatal {
                        return;
                    }
                }
            }
            if !ran {
                return;
            }
            self.engine.run_microtasks();
            if self.check_fatal_callback() {
                return;
            }
        }
    }
}

fn report_cli_exception(ctx: &mut Ctx, fire: &Value, process: &Value, error: Value) {
    if ctx.host_mut::<FatalCallback>().is_some() {
        return;
    }
    let unhandled = match ctx.invoke(
        fire.clone(),
        Value::Undefined,
        &[error.clone(), process.clone()],
    ) {
        Ok(Value::Bool(true)) => return,
        Err(handler_error) => handler_error,
        _ => error,
    };
    ctx.op_state().put(FatalCallback);
    let text = console::describe_error(ctx, &unhandled);
    console::write_err_line(ctx, format!("Uncaught {text}"));
    let _ = ctx.member_set(process, "exitCode", Value::Num(1.0));
}

#[cfg(test)]
mod crypto_asym_tests;
#[cfg(test)]
mod tests;
