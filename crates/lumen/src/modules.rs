//! ES module loading, linking, and evaluation.
//!
//! lumen links modules in two passes, mirroring the spec's `Link` (Instantiate) and `Evaluate`
//! phases:
//!
//!   * **Instantiate** parses every reachable module, builds its export tables, creates its scope
//!     and (frozen) namespace object, hoists its top-level bindings, and wires each import to a
//!     *live* binding cell in the exporting module's scope. No user code runs.
//!   * **Evaluate** runs module bodies depth-first (dependencies before dependents, each once),
//!     so a live import observes the exporter's latest value even across circular dependencies.
//!
//! Specifier resolution + source fetching is delegated to a host loader (`Interp::module_loader`)
//! so the engine stays filesystem-agnostic.

use crate::ast::*;
use crate::builtins::make_bound_len;
use crate::interpreter::{new_scope, Abrupt, Binding, Env, Interp};
use crate::value::{Object, Property, Value};
use std::collections::HashMap;
use std::rc::Rc;

/// Each realm has its own module map, even when several documents load the same URL.
pub(crate) struct RealmModuleMap<T> {
    active: Rc<std::cell::Cell<usize>>,
    realms: HashMap<usize, HashMap<String, T>>,
}

impl<T> RealmModuleMap<T> {
    pub(crate) fn new(active: Rc<std::cell::Cell<usize>>) -> Self {
        Self {
            active,
            realms: HashMap::new(),
        }
    }
    pub(crate) fn set_realm(&self, id: usize) {
        self.active.set(id);
    }
    pub(crate) fn get(&self, key: &str) -> Option<&T> {
        self.realms.get(&self.active.get())?.get(key)
    }
    pub(crate) fn get_mut(&mut self, key: &str) -> Option<&mut T> {
        self.realms.get_mut(&self.active.get())?.get_mut(key)
    }
    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }
    pub(crate) fn insert(&mut self, key: String, value: T) -> Option<T> {
        self.realms
            .entry(self.active.get())
            .or_default()
            .insert(key, value)
    }
    #[cfg(feature = "embed")]
    fn iter(&self) -> impl Iterator<Item = (&String, &T)> {
        self.realms.get(&self.active.get()).into_iter().flatten()
    }
    pub(crate) fn retain(&mut self, keep: impl FnMut(&String, &mut T) -> bool) {
        if let Some(map) = self.realms.get_mut(&self.active.get()) {
            map.retain(keep);
        }
    }
    pub(crate) fn values_in(&self, realm: usize) -> impl Iterator<Item = &T> {
        self.realms
            .get(&realm)
            .into_iter()
            .flat_map(|map| map.values())
    }
    pub(crate) fn remove_realm(&mut self, realm: usize) {
        self.realms.remove(&realm);
    }
}

impl<T, Q: AsRef<str> + ?Sized> std::ops::Index<&Q> for RealmModuleMap<T> {
    type Output = T;
    fn index(&self, key: &Q) -> &T {
        self.get(key.as_ref()).expect("registered module")
    }
}

#[cfg(feature = "embed")]
struct DynamicImportHook(Value);

#[cfg(feature = "embed")]
struct ModuleSourceTransform {
    matches: fn(&str) -> bool,
    transform: Value,
}

/// How a module-namespace property reads its current value.
#[derive(Clone)]
pub enum NsBinding {
    /// A live binding: read `local` from the exporting module's scope each time.
    Live(Env, String),
    /// A stable value (a star-as namespace re-export).
    Static(Value),
}

/// A parsed + linked module: its body, scope, namespace object, resolved export tables, and
/// evaluation status. Keyed by canonical specifier in `Interp::module_recs`.
pub(crate) struct ModuleRec {
    statement_lines: Vec<u32>,
    pub(crate) locations: Option<crate::diagnostics::Locations>,
    importer: Option<String>,
    pub(crate) native: Option<crate::snapshot::aot::Body>,
    pub(crate) body: Rc<Vec<Stmt>>,
    env: Env,
    pub ns: Value,
    meta: Value,
    /// Dependency keys in source order (drives depth-first evaluation).
    pub(crate) dep_keys: Vec<String>,
    /// Specifier → resolved canonical key, for this module's own import/export-from clauses.
    pub(crate) resolved: HashMap<String, String>,
    /// `export name → local name` for names declared/defined in this module.
    local_exports: HashMap<String, String>,
    /// Local names that are themselves imports, so a re-export resolves through to the origin
    /// binding (spec: `import * as x; export {x}` resolves to the imported module's namespace).
    imports: HashMap<String, ImportOrigin>,
    /// `export name → (dependency key, imported name)` for `export { x } from 'dep'`.
    indirect: HashMap<String, (String, String)>,
    /// `export name → dependency key` for `export * as name from 'dep'`.
    star_as: HashMap<String, String>,
    /// Dependency keys of `export * from 'dep'` clauses.
    stars: Vec<String>,
    /// A failed graph fetch/parse/link must stay failed when another entry reuses this record.
    preparation_error: Option<Value>,
    linked: bool,
    evaluated: bool,
    evaluating: bool,
    eval_error: Option<Value>,
    /// Dependency keys imported *only* via `import defer` — skipped during this module's
    /// evaluation phase (they evaluate on first namespace access instead).
    deferred_deps: Vec<String>,
    /// For a dynamically-imported module evaluating in a coroutine (top-level await): the promise
    /// that settles when the body finishes.
    top_promise: Option<Value>,
    /// This batch has visited the module (spec [[Status]] >= evaluating).
    started: bool,
    /// Count of not-yet-finished async-evaluating dependencies ([[PendingAsyncDependencies]]).
    pending_async: usize,
    /// Position in the async execution queue ([[AsyncEvaluationOrder]]).
    async_order: Option<u64>,
    /// Importers waiting on this module ([[AsyncParentModules]]).
    async_parents: Vec<String>,
    /// Tarjan bookkeeping for the evaluation DFS ([[DFSIndex]] / [[DFSAncestorIndex]]).
    dfs_index: Option<usize>,
    dfs_anc: usize,
    on_stack: bool,
    /// The root of this module's strongly-connected component ([[CycleRoot]]).
    cycle_root: Option<String>,
}

impl ModuleRec {
    pub(crate) fn env(&self) -> &Env {
        &self.env
    }
    pub(crate) fn values(&self) -> impl Iterator<Item = &Value> {
        [&self.ns, &self.meta]
            .into_iter()
            .chain(self.preparation_error.iter())
            .chain(self.eval_error.iter())
            .chain(self.top_promise.iter())
    }
}

/// The origin of a local name that is an import binding (so re-exports resolve to the source).
enum ImportOrigin {
    /// `import * as x from 'dep'` — resolves to `dep`'s namespace object.
    Namespace(String),
    /// `import defer * as x from 'dep'` — resolves to `dep`'s DEFERRED namespace object.
    DeferNamespace(String),
    /// `import { y as x } from 'dep'` / `import x from 'dep'` — resolves to `dep`'s export `y`.
    Named(String, String),
}

/// The result of resolving an export name (spec ResolveExport).
enum Resolution {
    /// A concrete binding: `local` in the given module scope.
    Local(Env, String),
    /// A re-exported `import defer * as ns` binding: the dep's DEFERRED namespace.
    DeferNs(String),
    /// A namespace object (a star-as re-export target).
    Ns(Value),
    /// Two star re-exports provide the name with different bindings.
    Ambiguous,
    /// The name is not exported.
    NotFound,
}

#[cfg(feature = "embed")]
struct ImportMetaResolver(fn(&mut Interp, &str, &[Value]) -> Result<Value, Value>);

#[cfg(feature = "embed")]
struct ModuleLoadError(Rc<std::cell::Cell<Option<(&'static str, String)>>>);

impl Interp {
    /// Let a synchronous host loader report a specific failure when returning None.
    #[cfg(feature = "embed")]
    pub fn set_module_load_error_for_host(
        &mut self,
        error: Rc<std::cell::Cell<Option<(&'static str, String)>>>,
    ) {
        self.op_state().put(ModuleLoadError(error));
    }

    /// Install a native `import.meta.resolve` for subsequently created module metadata.
    /// Register before loading modules. Each function retains its original module URL,
    /// even when detached or after script changes `import.meta.url`. The host handles
    /// argument conversion, specifier resolution and any exceptions.
    #[cfg(feature = "embed")]
    pub fn set_import_meta_resolver_for_host(
        &mut self,
        resolver: fn(&mut Self, &str, &[Value]) -> Result<Value, Value>,
    ) {
        self.op_state().put(ImportMetaResolver(resolver));
    }

    /// Explicit export names for a host's static interop scan. Do not load
    /// dependencies or execute the module while discovering names.
    #[cfg(feature = "embed")]
    pub fn explicit_export_names(source: &str) -> Vec<String> {
        let Ok(body) = crate::parser::parse_module(source) else {
            return Vec::new();
        };
        let tables = build_export_tables(&body, &HashMap::new());
        let mut names: Vec<_> = tables
            .local_exports
            .into_keys()
            .chain(tables.indirect.into_keys())
            .chain(tables.star_as.into_keys())
            .collect();
        names.sort_unstable();
        names
    }

    /// The runtime exposes already-installed builtins through synthetic leaf
    /// modules. Initialize their export bindings before a cyclic dependency
    /// can call back into the importing module.
    pub(crate) fn builtin_leaves<'a>(
        &'a self,
        graph: &'a [String],
    ) -> impl Iterator<Item = &'a str> {
        graph
            .iter()
            .filter(|key| {
                (key.starts_with("node:") || matches!(key.as_str(), "bun" | "bun:sqlite"))
                    && self.module_recs[key.as_str()].dep_keys.is_empty()
            })
            .map(String::as_str)
    }

    /// Compile a CommonJS wrapper with a lexical import referrer. Nested functions
    /// can outlive module evaluation, so a process-wide base path is insufficient.
    #[cfg(feature = "embed")]
    pub fn compile_commonjs(&mut self, filename: &str, source: &str) -> Result<Value, Value> {
        const PREFIX: &str =
            "function anonymous(exports,require,module,__filename,__dirname\n) {\n";
        let wrapper = format!("{PREFIX}{source}\n}}");
        let program = if self.file_diagnostics {
            let mut locations =
                crate::diagnostics::Locations::new(filename, &wrapper, PREFIX.len(), source.len());
            crate::compile_cache::parse_file(
                self.compile_cache.as_ref(),
                &wrapper,
                &mut locations,
                None,
            )
            .map_err(|e| self.file_syntax_error(e, &locations))?
        } else {
            self.parse_cached(&wrapper, false)
                .map_err(|e| self.make_error("SyntaxError", e.message))?
        };
        let Some(Stmt::FuncDecl(function)) = program.into_iter().next() else {
            return Err(self.make_error("SyntaxError", "Invalid CommonJS wrapper"));
        };
        let env = new_scope(Some(self.global_env.clone()));
        crate::eval::bind(&env, "%importmeta%", self.build_import_meta(filename));
        // CommonJS bundles use a bare `self` to detect a worker. Shadow the
        // platform alias only in the wrapper, preserving real worker scopes,
        // user-supplied globals and the five CommonJS arguments.
        let global = self.global.borrow();
        if global.props.get("postMessage").is_none()
            && global.props.get("document").is_none()
            && global
                .props
                .get("self")
                .is_some_and(|p| self.strict_equals(&p.value(), &self.global_this()))
        {
            crate::eval::bind(&env, "self", Value::Undefined);
        }
        drop(global);
        Ok(self.make_function(function, env))
    }

    /// Evaluate a synchronous module graph without driving the event loop.
    #[cfg(feature = "embed")]
    pub fn require_module(&mut self, key: &str, src: String) -> Result<Value, Value> {
        use crate::interpreter::abrupt_value;
        self.parse_and_register(key, Some(src))
            .map_err(abrupt_value)?;
        self.link_module(key).map_err(abrupt_value)?;
        if !self.ready_for_sync(key, &mut Vec::new()) {
            let error = self.make_error("Error", "Cannot require an asynchronous module graph");
            self.set_member(
                &error,
                "code",
                Value::from_string("ERR_REQUIRE_ASYNC_MODULE".into()),
            )
            .map_err(abrupt_value)?;
            return Err(error);
        }
        self.evaluate_module(key).map_err(abrupt_value)?;
        Ok(self.module_recs[key].ns.clone())
    }

    /// Load, link, and evaluate the module identified by canonical `key` (with initial `src`),
    /// returning its namespace object.
    pub(crate) fn load_module(&mut self, key: &str, src: &str) -> Result<Value, Abrupt> {
        // Phase 1: parse the whole graph (so every module's export tables exist before any linking).
        self.parse_and_register(key, Some(src.to_string()))?;
        self.link_and_evaluate(key)
    }

    /// The complete graph must already have been parsed and registered.
    pub(crate) fn link_and_evaluate(&mut self, key: &str) -> Result<Value, Abrupt> {
        // Phase 2: link (hoist bindings, wire live imports, build namespaces) depth-first.
        self.link_module(key)?;
        // Phase 3: evaluate module bodies depth-first. A graph containing top-level await
        // evaluates through the async machinery (awaits interleave with the job queue, an async
        // module doesn't block siblings, ancestors run in [[AsyncEvaluationOrder]]); a fully
        // synchronous graph runs directly.
        // Pre-create every graph member's evaluation promise, so a dynamic import of a
        // not-yet-executed batch member waits for the batch instead of executing it early.
        let mut graph = Vec::new();
        self.collect_eager_graph(key, &mut graph);
        for m in &graph {
            if !self.module_recs[m].evaluated && self.module_recs[m].top_promise.is_none() {
                let p = self.new_promise();
                self.module_recs.get_mut(m).unwrap().top_promise = Some(p);
            }
        }
        let top = self.module_recs[key].top_promise.clone().unwrap();
        let mut stack = Vec::new();
        let mut index = 0;
        let builtins: Vec<_> = self.builtin_leaves(&graph).map(str::to_owned).collect();
        for builtin in builtins {
            self.inner_module_evaluation_async(&builtin, &mut stack, &mut index);
        }
        self.inner_module_evaluation_async(key, &mut stack, &mut index);
        self.run_agent_event_loop();
        if let Value::Obj(o) = &top {
            if let crate::value::Exotic::Promise(ps) = &o.borrow().exotic {
                if ps.status == 2 {
                    let reason = ps.value.clone();
                    return Err(Abrupt::Throw(reason));
                }
            }
        }
        Ok(self.module_recs[key].ns.clone())
    }

    /// Inspect the entry again after the host has driven timers and I/O.
    #[cfg(feature = "embed")]
    pub(crate) fn settled_namespace(&self, key: &str) -> Result<Option<Value>, Value> {
        let Some(rec) = self.module_recs.get(key) else {
            return Ok(None);
        };
        if let Some(error) = &rec.eval_error {
            return Err(error.clone());
        }
        Ok(rec.evaluated.then(|| rec.ns.clone()))
    }

    /// Every module in `key`'s dependency graph (including itself), depth-first.
    pub(crate) fn collect_graph(&self, key: &str, out: &mut Vec<String>) {
        if out.iter().any(|k| k == key) {
            return;
        }
        out.push(key.to_string());
        if let Some(rec) = self.module_recs.get(key) {
            for d in rec.dep_keys.clone() {
                self.collect_graph(&d, out);
            }
        }
    }

    /// Like collect_graph, but follows only eager (non-deferred) requests — exactly the modules a
    /// batch Evaluate() will execute, and therefore the ones whose evaluation promises may be
    /// pre-created. A deferred-only member must NOT get an orphan pending promise, or a later
    /// dynamic import of it would wait forever instead of evaluating it.
    fn collect_eager_graph(&self, key: &str, out: &mut Vec<String>) {
        if out.iter().any(|k| k == key) {
            return;
        }
        out.push(key.to_string());
        if let Some(rec) = self.module_recs.get(key) {
            let deferred = rec.deferred_deps.clone();
            let eager_named = self.eager_named_deps(key);
            for d in rec.dep_keys.clone() {
                // A dep imported both eagerly and with defer still evaluates with the batch.
                if deferred.contains(&d) && !eager_named.contains(&d) {
                    continue;
                }
                self.collect_eager_graph(&d, out);
            }
        }
    }

    /// Dependencies named by at least one non-defer import/export-from clause.
    fn eager_named_deps(&self, key: &str) -> Vec<String> {
        let rec = match self.module_recs.get(key) {
            Some(r) => r,
            None => return Vec::new(),
        };
        let mut eager: Vec<String> = Vec::new();
        for stmt in rec.body.iter() {
            let (spec, defers) = match stmt {
                Stmt::Import(decl) => (
                    dep_map_key(&decl.source, decl.attr_type.as_deref()),
                    !decl.specs.is_empty()
                        && decl
                            .specs
                            .iter()
                            .all(|s| matches!(s, crate::ast::ImportSpec::DeferNamespace(_))),
                ),
                Stmt::ExportNamed {
                    source: Some(src), ..
                }
                | Stmt::ExportAll { source: src, .. } => (src.to_string(), false),
                _ => continue,
            };
            if defers {
                continue;
            }
            if let Some(k) = rec.resolved.get(&spec) {
                if !eager.iter().any(|x| x == k) {
                    eager.push(k.clone());
                }
            }
        }
        eager
    }

    // --- Parse phase --------------------------------------------------------------------------

    /// Prepare selected modules before parsing, once per canonical key. The host supplies
    /// the source transform so the engine need not know about file types or host globals.
    #[cfg(feature = "embed")]
    pub fn set_module_source_transform(&mut self, matches: fn(&str) -> bool, transform: Value) {
        self.host_state
            .put(ModuleSourceTransform { matches, transform });
    }

    fn parse_module_source(
        &mut self,
        key: &str,
        source: String,
        lines: &mut Vec<u32>,
        locations: &mut Option<crate::diagnostics::Locations>,
    ) -> Result<Vec<Stmt>, Abrupt> {
        let mut parse = |ctx: &mut Self, text: &str| {
            if ctx.file_diagnostics {
                let loc =
                    locations.insert(crate::diagnostics::Locations::new(key, text, 0, text.len()));
                return crate::compile_cache::parse_file(
                    ctx.compile_cache.as_ref(),
                    text,
                    loc,
                    Some(lines),
                )
                .map_err(|e| Abrupt::Throw(ctx.file_syntax_error(e, loc)));
            }
            if ctx.compile_cache.is_some() {
                ctx.parse_cached(text, true)
            } else {
                crate::parser::parse_module_with_lines(text, Some(lines), None)
            }
            .map_err(|e| ctx.throw("SyntaxError", format!("{key}:{}: {}", e.line, e.message)))
        };
        #[cfg(feature = "embed")]
        if let Some(hook) = self
            .host_state
            .get::<ModuleSourceTransform>()
            .filter(|h| (h.matches)(key))
        {
            let result = self.call(
                hook.transform.clone(),
                Value::Undefined,
                &[Value::from_string(source)],
            )?;
            let Value::Str(js) = result else {
                return Err(self.throw("TypeError", "module transform must return source text"));
            };
            return parse(self, js.as_str());
        }
        parse(self, &source)
    }

    /// Parse `key` and, transitively, every dependency — registering each module's environment,
    /// namespace object, and export tables. No user code runs and no linking happens yet, so a later
    /// ResolveExport can see the whole graph. Idempotent per key.
    pub(crate) fn parse_and_register(
        &mut self,
        key: &str,
        src: Option<String>,
    ) -> Result<(), Abrupt> {
        if let Some(rec) = self.module_recs.get(key) {
            return match &rec.preparation_error {
                Some(error) => Err(Abrupt::Throw(error.clone())),
                None => Ok(()),
            };
        }
        let src = match src {
            Some(s) => s,
            None => return Err(self.throw("TypeError", format!("module not found: {key}"))),
        };
        let mut lines = Vec::new();
        let mut locations = None;
        let body = Rc::new(self.parse_module_source(key, src, &mut lines, &mut locations)?);

        // Resolve every dependency specifier to a canonical key up front (fetching its source), so
        // the export tables can name dependencies by key. Duplicate specifiers resolve once.
        let mut resolved: HashMap<String, String> = HashMap::new();
        let mut dep_keys: Vec<String> = Vec::new();
        let mut dep_srcs: Vec<(String, String)> = Vec::new();
        for (spec, attr_type) in module_dependency_specifiers(&body) {
            // The map key carries the attribute: the same specifier imported plainly AND with
            // `with { type: ... }` is two different dependencies.
            let map_key = dep_map_key(&spec, attr_type.as_deref());
            if resolved.contains_key(&map_key) {
                continue;
            }
            // The host-defined '<module source>' specifier resolves only in the source phase: it
            // gets a ModuleSource object but no module record.
            if spec == "<module source>" {
                resolved.insert(map_key, spec);
                continue;
            }
            let (canon, dsrc) = self.fetch_module(&spec, key, attr_type.as_deref())?;
            // A `with { type: ... }` dependency synthesizes a wrapper module (JSON/text/bytes) —
            // keyed separately from any ordinary module of the same file.
            let canon = match attr_type.as_deref() {
                Some(t @ ("json" | "text" | "bytes")) => format!("{canon}#{t}"),
                _ => canon,
            };
            let dsrc = typed_module_source(dsrc, attr_type.as_deref());
            resolved.insert(map_key, canon.clone());
            if !dep_keys.contains(&canon) {
                dep_keys.push(canon.clone());
                if !self.module_recs.contains_key(&canon) {
                    dep_srcs.push((canon, dsrc));
                }
            }
        }

        self.register_body(key, body, resolved, dep_keys);
        let rec = self.module_recs.get_mut(key).unwrap();
        rec.statement_lines = lines;
        rec.locations = locations;
        // Recurse: parse each dependency (fetched during specifier resolution above).
        for (canon, dsrc) in dep_srcs {
            if let Err(error) = self.parse_and_register(&canon, Some(dsrc)) {
                if let Abrupt::Throw(reason) = &error {
                    self.module_recs.get_mut(key).unwrap().preparation_error = Some(reason.clone());
                }
                return Err(error);
            }
        }
        Ok(())
    }

    pub(crate) fn register_body(
        &mut self,
        key: &str,
        body: Rc<Vec<Stmt>>,
        resolved: HashMap<String, String>,
        dep_keys: Vec<String>,
    ) {
        // A dependency evaluates lazily only if *every* clause naming it is an `import defer`.
        let mut defer_specs: HashMap<String, bool> = HashMap::new();
        for stmt in body.iter() {
            let (spec, defers) = match stmt {
                Stmt::Import(decl) => (
                    decl.source.to_string(),
                    !decl.specs.is_empty()
                        && decl
                            .specs
                            .iter()
                            .all(|s| matches!(s, ImportSpec::DeferNamespace(_))),
                ),
                Stmt::ExportNamed {
                    source: Some(src), ..
                }
                | Stmt::ExportAll { source: src, .. } => (src.to_string(), false),
                _ => continue,
            };
            let e = defer_specs.entry(spec).or_insert(true);
            *e = *e && defers;
        }
        // Create the scope + namespace object, then build the export tables. This record must exist
        // before we recurse into dependencies so an import cycle resolves back to it.
        let env = new_scope(Some(self.global_env.clone()));
        // Top-level `this` in a module is `undefined` (not the global object).
        env.borrow_mut().vars.insert(
            "this".to_string(),
            Binding::data(Value::Undefined, false, true),
        );
        let ns_obj = Object::new(None);
        let ns = Value::Obj(ns_obj.clone());
        self.modules.insert(key.to_string(), ns.clone());
        let meta = self.build_import_meta(key);
        // `import.meta` resolves lexically: a function exported from this module keeps seeing
        // this module's object no matter who calls it.
        crate::eval::bind(&env, "%importmeta%", meta.clone());

        let tables = build_export_tables(&body, &resolved);
        let deferred_deps: Vec<String> = resolved
            .iter()
            .filter(|(spec, _)| defer_specs.get(*spec).copied().unwrap_or(false))
            .map(|(_, canon)| canon.clone())
            .collect();
        self.module_recs.insert(
            key.to_string(),
            ModuleRec {
                statement_lines: Vec::new(),
                locations: None,
                importer: None,
                native: None,
                body: body.clone(),
                env: env.clone(),
                ns,
                meta,
                dep_keys,
                resolved,
                local_exports: tables.local_exports,
                imports: tables.imports,
                indirect: tables.indirect,
                star_as: tables.star_as,
                stars: tables.stars,
                preparation_error: None,
                linked: false,
                evaluated: false,
                evaluating: false,
                eval_error: None,
                deferred_deps,
                top_promise: None,
                started: false,
                pending_async: 0,
                async_order: None,
                async_parents: Vec::new(),
                dfs_index: None,
                dfs_anc: 0,
                on_stack: false,
                cycle_root: None,
            },
        );
    }

    // --- Link phase ---------------------------------------------------------------------------

    /// Link `key` and its dependencies depth-first (once each): instantiate top-level bindings
    /// (functions initialized, lexicals in their temporal dead zone), wire imports to live cells,
    /// validate indirect exports, and build the namespace object.
    fn link_module(&mut self, key: &str) -> Result<(), Abrupt> {
        // A completed member of a cycle may still depend on a member whose later parse or link
        // failed. Validate the entire graph even when its entry was previously marked linked.
        self.check_module_graph(key, &mut Vec::new())?;
        self.link_module_inner(key)
    }

    fn check_module_graph(&mut self, key: &str, seen: &mut Vec<String>) -> Result<(), Abrupt> {
        if seen.iter().any(|visited| visited == key) {
            return Ok(());
        }
        seen.push(key.to_owned());
        let Some(rec) = self.module_recs.get(key) else {
            return Err(self.throw("TypeError", format!("module not found: {key}")));
        };
        if let Some(error) = &rec.preparation_error {
            return Err(Abrupt::Throw(error.clone()));
        }
        let dependencies = rec.dep_keys.clone();
        for dependency in dependencies {
            self.check_module_graph(&dependency, seen)?;
        }
        Ok(())
    }

    fn link_module_inner(&mut self, key: &str) -> Result<(), Abrupt> {
        let result = self.link_module_record(key);
        if let Err(Abrupt::Throw(reason)) = &result {
            let record = self.module_recs.get_mut(key).unwrap();
            record.preparation_error = Some(reason.clone());
            record.linked = false;
        }
        result
    }

    fn link_module_record(&mut self, key: &str) -> Result<(), Abrupt> {
        if let Some(error) = &self.module_recs[key].preparation_error {
            return Err(Abrupt::Throw(error.clone()));
        }
        if self.module_recs[key].linked {
            return Ok(());
        }
        self.module_recs.get_mut(key).unwrap().linked = true;
        let result = self.link_dependencies(key);
        if result.is_err() {
            self.module_recs.get_mut(key).unwrap().linked = false;
        }
        result
    }

    fn link_dependencies(&mut self, key: &str) -> Result<(), Abrupt> {
        let (body, env, ns) = {
            let rec = &self.module_recs[key];
            (rec.body.clone(), rec.env.clone(), rec.ns.clone())
        };
        let dep_keys = self.module_recs[key].dep_keys.clone();
        for dep in &dep_keys {
            self.link_module_inner(dep)?;
        }

        self.hoist(&body, &env, &[]);
        self.declare_block_lexicals(&body, &env, false);
        self.declare_default_placeholder(&body, &env);
        self.validate_indirect_exports(key)?;
        self.link_imports(key, &body, &env)?;
        if let Value::Obj(ns_obj) = ns {
            self.build_namespace(key, &ns_obj)?;
        }
        Ok(())
    }

    /// Every `export { x } from 'dep'` entry must resolve to a single binding (spec: unresolvable or
    /// ambiguous indirect exports are a link-time SyntaxError).
    fn validate_indirect_exports(&mut self, key: &str) -> Result<(), Abrupt> {
        let names: Vec<String> = self.module_recs[key].indirect.keys().cloned().collect();
        for name in names {
            match self.resolve_export(key, &name, &mut Vec::new()) {
                Resolution::Local(..) | Resolution::Ns(..) | Resolution::DeferNs(..) => {}
                Resolution::Ambiguous => {
                    return Err(self.throw(
                        "SyntaxError",
                        format!("the requested module provides an ambiguous export named '{name}'"),
                    ));
                }
                Resolution::NotFound => {
                    return Err(self.throw(
                        "SyntaxError",
                        format!("the requested module does not provide an export named '{name}'"),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Fetch a dependency's `(canonical_key, source)` via the host loader.
    fn fetch_module(
        &mut self,
        specifier: &str,
        referrer: &str,
        attr_type: Option<&str>,
    ) -> Result<(String, String), Abrupt> {
        let loader = match &self.module_loader {
            Some(l) => l.clone(),
            None => return Err(self.throw("TypeError", "no module loader configured")),
        };
        let result = loader(specifier, referrer, attr_type);
        #[cfg(feature = "embed")]
        if result.is_none() {
            if let Some((code, message)) = self
                .op_state()
                .get::<ModuleLoadError>()
                .and_then(|e| e.0.take())
            {
                let error = self.make_error("Error", format!("[{code}] {message}"));
                self.set_member(&error, "code", Value::str(code))?;
                return Err(Abrupt::Throw(error));
            }
        }
        match result {
            Some(pair) => Ok(pair),
            // Dot segments in a file URL refer to the containing directory
            // or its parent. Preserve successful custom loader resolutions.
            None if matches!(specifier, "." | "..") && referrer.starts_with("file://") => {
                let error = self.make_error(
                    "Error",
                    format!("Directory import '{specifier}' is not supported from {referrer}"),
                );
                self.set_member(&error, "code", Value::str("ERR_UNSUPPORTED_DIR_IMPORT"))?;
                Err(Abrupt::Throw(error))
            }
            None => Err(self.throw(
                "TypeError",
                format!("module not found: {specifier} (imported from {referrer})"),
            )),
        }
    }

    /// Build a module's `import.meta` object (`{ url, filename?, dirname? }`, extensible, no
    /// prototype). For a file-backed module the `url` is a `file://` URL (as Node's is, so
    /// `new URL(rel, import.meta.url)` resolves), and `filename`/`dirname` (Node 20.11+) are the
    /// plain paths.
    pub(crate) fn build_import_meta(&mut self, key: &str) -> Value {
        let meta = Object::new(None);
        let resolved_path = self
            .module_path_resolver
            .as_ref()
            .and_then(|f| f(key))
            .unwrap_or_else(|| key.to_string());
        let file_url = file_url_from_path(&resolved_path);
        let is_path = file_url.is_some();
        let url = match file_url {
            Some(base) => {
                let suffix = key
                    .strip_prefix(resolved_path.as_str())
                    .and_then(|s| s.strip_prefix('\0'))
                    .unwrap_or("");
                format!("{base}{suffix}")
            }
            None => key.to_string(),
        };
        #[cfg(feature = "embed")]
        if let Some(resolve) = self.op_state().get::<ImportMetaResolver>().map(|r| r.0) {
            let base = url.clone();
            let function = self.new_native_fn(
                "resolve",
                1,
                Rc::new(move |ctx, _, args| resolve(ctx, &base, args)),
            );
            meta.borrow_mut()
                .props
                .insert("resolve", Property::data(function, true, true, true));
        }
        {
            let mut b = meta.borrow_mut();
            b.props.insert(
                "url",
                Property::data(Value::from_string(url), true, true, true),
            );
            if is_path {
                let dir = std::path::Path::new(&resolved_path)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                b.props.insert(
                    "filename",
                    Property::data(Value::from_string(resolved_path), true, true, true),
                );
                b.props.insert(
                    "dirname",
                    Property::data(Value::from_string(dir), true, true, true),
                );
            }
        }
        Value::Obj(meta)
    }

    /// Declare an uninitialized `*default*` binding for `export default <expression>` (and anonymous
    /// default function/class), so an importer can wire a live binding to it during linking.
    fn declare_default_placeholder(&mut self, body: &[Stmt], env: &Env) {
        for stmt in body {
            let Stmt::ExportDefault(inner) = stmt else {
                continue;
            };
            // `*default*` gets an uninitialized (TDZ) binding for an `export default <expression>` or
            // anonymous `class`. A named function/class binds its own name; an anonymous function is a
            // hoistable declaration already bound (initialized) by `hoist`.
            let needs_tdz = matches!(&**inner, Stmt::Expr(_))
                || matches!(&**inner, Stmt::ClassDecl(c) if c.name.is_none());
            if needs_tdz {
                env.borrow_mut().vars.insert(
                    "*default*".to_string(),
                    Binding {
                        value: Value::Undefined,
                        mutable: false,
                        strict_immutable: true,
                        lexical: false,
                        initialized: false,
                        import_ref: None,
                        deletable: false,
                    },
                );
            }
        }
    }

    /// Wire every `import` binding in `body` to a live cell (or namespace object) of its dependency.
    fn link_imports(&mut self, key: &str, body: &[Stmt], env: &Env) -> Result<(), Abrupt> {
        for stmt in body {
            let Stmt::Import(decl) = stmt else { continue };
            let dep = self.resolved_key(key, &dep_map_key(&decl.source, decl.attr_type.as_deref()));
            for spec in &decl.specs {
                match spec {
                    ImportSpec::Namespace(local) => {
                        let ns = self.module_recs[&dep].ns.clone();
                        self.bind_local(env, local, ns);
                    }
                    ImportSpec::DeferNamespace(local) => {
                        let dns = self.make_deferred_ns(&dep);
                        self.bind_local(env, local, dns);
                    }
                    ImportSpec::Source(local) => {
                        // GetModuleSource of a Source Text Module Record throws a SyntaxError:
                        // only the host-defined '<module source>' module has a ModuleSource.
                        if dep != "<module source>" {
                            return Err(self.throw(
                                "SyntaxError",
                                "source-text modules have no module source",
                            ));
                        }
                        let src_obj = self.module_source_of(&dep);
                        self.bind_local(env, local, src_obj);
                    }
                    ImportSpec::Default(local) => {
                        self.link_named(env, local, &dep, "default")?;
                    }
                    ImportSpec::Named { imported, local } => {
                        self.link_named(env, local, &dep, imported)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Wire `local` to the binding that `dep` exports as `name` (a link-time SyntaxError if the
    /// export is missing or ambiguous).
    fn link_named(&mut self, env: &Env, local: &str, dep: &str, name: &str) -> Result<(), Abrupt> {
        match self.resolve_export(dep, name, &mut Vec::new()) {
            Resolution::Local(src_env, src_local) => {
                env.borrow_mut().vars.insert(
                    local.to_string(),
                    Binding {
                        value: Value::Undefined,
                        mutable: false,
                        strict_immutable: true,
                        lexical: false,
                        initialized: true,
                        import_ref: Some(Box::new((src_env, src_local.into()))),
                        deletable: false,
                    },
                );
                Ok(())
            }
            Resolution::Ns(ns) => {
                self.bind_local(env, local, ns);
                Ok(())
            }
            Resolution::DeferNs(dep) => {
                let dns = self.make_deferred_ns(&dep);
                self.bind_local(env, local, dns);
                Ok(())
            }
            Resolution::Ambiguous => Err(self.throw(
                "SyntaxError",
                format!("the requested module provides an ambiguous export named '{name}'"),
            )),
            Resolution::NotFound => Err(self.throw(
                "SyntaxError",
                format!("the requested module '{dep}' does not provide an export named '{name}'"),
            )),
        }
    }

    /// The (cached, per canonical key) ModuleSource object a source-phase import binds: an
    /// host module source object whose prototype inherits from %AbstractModuleSource%.prototype.
    pub(crate) fn module_source_of(&mut self, dep: &str) -> Value {
        if let Some(v) = self.module_source_objs.get(dep) {
            return v.clone();
        }
        let proto = self
            .extra_protos
            .get("%AbstractModuleSourceProto%")
            .cloned();
        let obj = Object::new(Some(Object::new(proto)));
        let v = Value::Obj(obj);
        self.module_source_objs.insert(dep.to_string(), v.clone());
        v
    }

    fn bind_local(&self, env: &Env, local: &str, value: Value) {
        env.borrow_mut()
            .vars
            .insert(local.to_string(), Binding::data(value, false, true));
    }

    fn resolved_key(&self, referrer: &str, specifier: &str) -> String {
        self.module_recs[referrer]
            .resolved
            .get(specifier)
            .cloned()
            .unwrap_or_else(|| specifier.to_string())
    }

    // --- Export resolution (spec ResolveExport / GetExportedNames) -----------------------------

    /// Native builds need a stable module key in place of a realm-local scope handle.
    #[cfg(feature = "embed")]
    pub(crate) fn native_binding(&self, key: &str, name: &str) -> Option<(&str, String)> {
        let Resolution::Local(scope, local) = self.resolve_export(key, name, &mut Vec::new())
        else {
            return None;
        };
        self.module_recs
            .iter()
            .find(|(_, rec)| Rc::ptr_eq(&rec.env, &scope))
            .map(|(key, _)| (key.as_str(), local))
    }

    /// Resolve `name` exported by module `key` to a concrete binding, following indirect and star
    /// re-exports. `seen` guards against cyclic re-export chains.
    fn resolve_export(
        &self,
        key: &str,
        name: &str,
        seen: &mut Vec<(String, String)>,
    ) -> Resolution {
        let pair = (key.to_string(), name.to_string());
        if seen.contains(&pair) {
            return Resolution::NotFound;
        }
        seen.push(pair);
        // A source-phase re-export resolves to the requested module's ModuleSource object.
        if name == "~source~" {
            return match self.module_source_objs.get(key) {
                Some(v) => Resolution::Ns(v.clone()),
                None => Resolution::NotFound,
            };
        }
        let rec = match self.module_recs.get(key) {
            Some(r) => r,
            None => return Resolution::NotFound,
        };
        if let Some(local) = rec.local_exports.get(name) {
            // A re-exported import resolves to its origin binding (so a namespace re-exported by two
            // paths compares equal, and a named re-export follows through to the real module).
            if let Some(origin) = rec.imports.get(local) {
                return match origin {
                    ImportOrigin::Namespace(dep) => match self.module_recs.get(dep) {
                        Some(d) => Resolution::Ns(d.ns.clone()),
                        None => Resolution::NotFound,
                    },
                    ImportOrigin::DeferNamespace(dep) => {
                        if self.module_recs.contains_key(dep) {
                            Resolution::DeferNs(dep.clone())
                        } else {
                            Resolution::NotFound
                        }
                    }
                    ImportOrigin::Named(dep, imported) => {
                        let (dep, imported) = (dep.clone(), imported.clone());
                        self.resolve_export(&dep, &imported, seen)
                    }
                };
            }
            return Resolution::Local(rec.env.clone(), local.clone());
        }
        if let Some((dep, imported)) = rec.indirect.get(name) {
            let (dep, imported) = (dep.clone(), imported.clone());
            return self.resolve_export(&dep, &imported, seen);
        }
        if let Some(dep) = rec.star_as.get(name) {
            if let Some(drec) = self.module_recs.get(dep) {
                return Resolution::Ns(drec.ns.clone());
            }
            return Resolution::NotFound;
        }
        if name == "default" {
            // `default` is never provided by a `export *` re-export.
            return Resolution::NotFound;
        }
        let stars = rec.stars.clone();
        let mut star_resolution = Resolution::NotFound;
        for dep in &stars {
            match self.resolve_export(dep, name, seen) {
                Resolution::Ambiguous => return Resolution::Ambiguous,
                Resolution::NotFound => {}
                r => match &star_resolution {
                    Resolution::NotFound => star_resolution = r,
                    existing => {
                        if !same_binding(existing, &r) {
                            return Resolution::Ambiguous;
                        }
                    }
                },
            }
        }
        star_resolution
    }

    /// All names module `key` exports (spec GetExportedNames), excluding `default` from stars.
    fn exported_names(&self, key: &str, seen: &mut Vec<String>) -> Vec<String> {
        if seen.contains(&key.to_string()) {
            return Vec::new();
        }
        seen.push(key.to_string());
        let rec = match self.module_recs.get(key) {
            Some(r) => r,
            None => return Vec::new(),
        };
        let mut names: Vec<String> = Vec::new();
        let push = |n: &str, names: &mut Vec<String>| {
            if !names.iter().any(|x| x == n) {
                names.push(n.to_string());
            }
        };
        for n in rec.local_exports.keys() {
            push(n, &mut names);
        }
        for n in rec.indirect.keys() {
            push(n, &mut names);
        }
        for n in rec.star_as.keys() {
            push(n, &mut names);
        }
        let stars = rec.stars.clone();
        for dep in &stars {
            for n in self.exported_names(dep, seen) {
                if n != "default" {
                    push(&n, &mut names);
                }
            }
        }
        names
    }

    /// Populate `ns` with one entry per unambiguously-resolvable export, sorted by name, and record
    /// how each reads its live value. Namespace objects are frozen and prototype-less.
    fn build_namespace(&mut self, key: &str, ns: &crate::value::Gc) -> Result<(), Abrupt> {
        let mut names = self.exported_names(key, &mut Vec::new());
        names.sort();
        let mut live: crate::fasthash::FastMap<String, NsBinding> = Default::default();
        for name in &names {
            match self.resolve_export(key, name, &mut Vec::new()) {
                Resolution::Local(env, local) => {
                    live.insert(name.clone(), NsBinding::Live(env, local));
                    // A placeholder own property makes the name enumerable / own-key-visible; reads
                    // go through the live map (see `get_member`).
                    ns.borrow_mut().props.insert(
                        name.as_str(),
                        Property::data(Value::Undefined, true, true, false),
                    );
                }
                Resolution::Ns(v) => {
                    live.insert(name.clone(), NsBinding::Static(v.clone()));
                    ns.borrow_mut()
                        .props
                        .insert(name.as_str(), Property::data(v, true, true, false));
                }
                Resolution::DeferNs(dep) => {
                    let v = self.make_deferred_ns(&dep);
                    live.insert(name.clone(), NsBinding::Static(v.clone()));
                    ns.borrow_mut()
                        .props
                        .insert(name.as_str(), Property::data(v, true, true, false));
                }
                // Ambiguous / unresolvable star names are omitted from the namespace.
                _ => {}
            }
        }
        // @@toStringTag = "Module": non-writable, non-enumerable, non-configurable.
        if let Some(tag) = crate::builtins::to_string_tag_key(self) {
            ns.borrow_mut().props.insert(
                tag,
                Property::data(
                    Value::from_string("Module".to_string()),
                    false,
                    false,
                    false,
                ),
            );
        }
        ns.borrow_mut().extensible = false;
        ns.borrow().ic_plain.set(false);
        self.module_ns.insert(Rc::as_ptr(ns) as usize, live);
        Ok(())
    }

    /// Build the distinct deferred-namespace object for `import defer * as ns`: same exports and
    /// live bindings as the module's ordinary namespace, but a separate identity, a
    /// "Deferred Module" @@toStringTag, and evaluation-on-first-string-keyed-access.
    fn make_deferred_ns(&mut self, dep: &str) -> Value {
        // One deferred namespace per module: every `import defer` of the same module (and every
        // re-export of such a binding) observes the same object.
        if let Some(v) = self.deferred_ns_objs.get(dep) {
            return v.clone();
        }
        let base = self.module_recs[dep].ns.clone();
        let Value::Obj(base_o) = &base else {
            return base;
        };
        let dns = Object::new(None);
        {
            let src = base_o.borrow();
            let mut dst = dns.borrow_mut();
            for (k, p) in src.props.iter() {
                let mut p = p.clone();
                if Interp::is_sym_key(k) {
                    if let Value::Str(tag) = p.value() {
                        if &*tag == "Module" {
                            p.set_value(Value::from_string("Deferred Module".to_string()));
                        }
                    }
                }
                dst.props.insert(k.clone(), p);
            }
            dst.extensible = false;
        }
        if let Some(live) = self.module_ns.get(&(Rc::as_ptr(base_o) as usize)).cloned() {
            dns.borrow().ic_plain.set(false);
            self.module_ns.insert(Rc::as_ptr(&dns) as usize, live);
        }
        dns.borrow().ic_plain.set(false);
        self.deferred_ns
            .insert(Rc::as_ptr(&dns) as usize, dep.to_string());
        self.deferred_ns_objs
            .insert(dep.to_string(), Value::Obj(dns.clone()));
        Value::Obj(dns)
    }

    // --- Evaluate phase -----------------------------------------------------------------------

    /// Evaluate module `key` and its dependencies depth-first (each body runs at most once). A body
    /// that throws poisons the module so later imports observe the same error.
    /// Deferred-namespace trigger: evaluate a module on first access of its namespace.
    pub(crate) fn evaluate_deferred(&mut self, key: &str) -> Result<(), Abrupt> {
        if self.module_recs.contains_key(key) {
            // ReadyForSyncExecution: touching a deferred namespace while its module — or any
            // module in its dependency graph — is still evaluating is a TypeError.
            if !self.ready_for_sync(key, &mut Vec::new()) {
                return Err(self.throw(
                    "TypeError",
                    "cannot access a deferred namespace while its module graph is evaluating",
                ));
            }
            self.evaluate_module(key)?;
            // A stub minted mid-link for a cyclic dependency copied an empty export table —
            // hydrate it from the real namespace now that the module is linked and evaluated.
            if let Some(Value::Obj(stub)) = self.deferred_ns_objs.get(key).cloned() {
                let hydrated = self.module_ns.contains_key(&(Rc::as_ptr(&stub) as usize));
                if !hydrated {
                    let base = self.module_recs[key].ns.clone();
                    if let Value::Obj(base_o) = &base {
                        {
                            let src = base_o.borrow();
                            let mut dst = stub.borrow_mut();
                            for (k, p) in src.props.iter() {
                                if dst.props.get(k).is_none() {
                                    let mut p = p.clone();
                                    if Interp::is_sym_key(k) {
                                        if let Value::Str(tag) = p.value() {
                                            if &*tag == "Module" {
                                                p.set_value(Value::from_string(
                                                    "Deferred Module".to_string(),
                                                ));
                                            }
                                        }
                                    }
                                    dst.props.insert(k.clone(), p);
                                }
                            }
                        }
                        if let Some(live) =
                            self.module_ns.get(&(Rc::as_ptr(base_o) as usize)).cloned()
                        {
                            stub.borrow().ic_plain.set(false);
                            self.module_ns.insert(Rc::as_ptr(&stub) as usize, live);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Whether `key`'s whole (non-deferred) dependency graph is free of mid-evaluation modules.
    fn ready_for_sync(&self, key: &str, seen: &mut Vec<String>) -> bool {
        if seen.iter().any(|k| k == key) {
            return true;
        }
        seen.push(key.to_string());
        let rec = match self.module_recs.get(key) {
            Some(r) => r,
            None => return true,
        };
        if rec.evaluated && rec.eval_error.is_none() {
            return true;
        }
        // evaluating, evaluating-async (started and not finished), or parked at an await.
        if rec.evaluating || (rec.started && !rec.evaluated) {
            return false;
        }
        if !rec.evaluated && body_has_tla(&rec.body) {
            return false;
        }
        // Every requested module counts — deferred requests included (a deferred dep that is
        // itself mid-evaluation still blocks synchronous evaluation).
        let deps = rec.dep_keys.clone();
        deps.iter().all(|d| self.ready_for_sync(d, seen))
    }

    /// Prepend the failing top-level statement and the static import chain.
    /// Work on native frames only, without invoking user-defined stack getters.
    pub(crate) fn add_module_frames(&self, error: &Value, key: &str, index: usize) {
        let Some(limit) = self.error_stack_limit() else {
            return;
        };
        let mut trace = Vec::new();
        let mut current = key;
        let mut position = index;
        while trace.len() < limit {
            let rec = &self.module_recs[current];
            if let Some(locations) = &rec.locations {
                self.add_file_frame(error, locations, position, false);
            }
            let frame = match rec.statement_lines.get(position) {
                Some(line) => format!("{current}:{line}"),
                None => current.to_owned(),
            };
            trace.push(Some(Rc::<str>::from(frame)));
            let Some(parent) = rec.importer.as_deref() else {
                break;
            };
            let caller = &self.module_recs[parent];
            let Some(idx) = caller.body.iter().position(|stmt| {
                let spec = match stmt {
                    Stmt::Import(d) => dep_map_key(&d.source, d.attr_type.as_deref()),
                    Stmt::ExportNamed {
                        source: Some(s), ..
                    }
                    | Stmt::ExportAll { source: s, .. } => s.to_string(),
                    _ => return false,
                };
                caller.resolved.get(&spec).is_some_and(|dep| dep == current)
            }) else {
                break;
            };
            current = parent;
            position = idx;
        }
        let Some(obj) = error.as_obj() else { return };
        let mut object = obj.borrow_mut();
        let crate::value::Exotic::Error(data) = &mut object.exotic else {
            return;
        };
        let Some(names) = data.frames.as_mut() else {
            return;
        };
        trace.extend(names.iter().take(limit - trace.len()).cloned());
        *names = trace.into();
    }

    fn evaluate_module(&mut self, key: &str) -> Result<(), Abrupt> {
        {
            let rec = &self.module_recs[key];
            if let Some(err) = &rec.eval_error {
                return Err(Abrupt::Throw(err.clone()));
            }
            if rec.evaluated || rec.evaluating {
                return Ok(());
            }
        }
        self.module_recs.get_mut(key).unwrap().evaluating = true;

        let dep_keys = self.module_recs[key].dep_keys.clone();
        let deferred = self.module_recs[key].deferred_deps.clone();
        // Evaluate dependencies at the position of their first NON-defer clause (an
        // `import defer` earlier in the file must not pull the module's evaluation forward).
        let body_order = self.eager_dep_order(key);
        // Only deps in dep_keys evaluate here (source-phase pseudo-modules are excluded there).
        let order: Vec<String> = if body_order.is_empty() {
            dep_keys
                .iter()
                .filter(|d| !deferred.contains(*d))
                .cloned()
                .collect()
        } else {
            body_order
                .into_iter()
                .filter(|d| dep_keys.contains(d))
                .collect()
        };
        for dep in &order {
            if deferred.contains(dep) {
                // A dependency imported only via `import defer` evaluates lazily — but its
                // ASYNC (top-level-await) transitive dependencies still evaluate eagerly.
                self.evaluate_async_subgraph(dep, &mut Vec::new())?;
                continue;
            }
            if let Err(error) = self.evaluate_module(dep) {
                self.module_recs.get_mut(key).unwrap().evaluating = false;
                return Err(error);
            }
        }
        for dep in &dep_keys {
            if deferred.contains(dep) && !order.contains(dep) {
                self.evaluate_async_subgraph(dep, &mut Vec::new())?;
            }
        }

        let (body, env, meta, native) = {
            let rec = &self.module_recs[key];
            (
                rec.body.clone(),
                rec.env.clone(),
                rec.meta.clone(),
                rec.native,
            )
        };
        let saved_meta = self.import_meta.take();
        let saved_strict = self.strict;
        self.import_meta = Some(meta);
        self.strict = true;
        let result = self.run_list_at(&body, &env, native, Some(key));
        self.import_meta = saved_meta;
        self.strict = saved_strict;

        let rec = self.module_recs.get_mut(key).unwrap();
        rec.evaluating = false;
        match result {
            Ok(_) => {
                rec.evaluated = true;
                Ok(())
            }
            Err(a) => {
                let v = crate::interpreter::abrupt_value(a);
                rec.eval_error = Some(v.clone());
                rec.evaluated = true;
                Err(Abrupt::Throw(v))
            }
        }
    }

    /// This module's dependencies in evaluation order: each dep at the position of its first
    /// non-defer import/export-from clause; defer-only deps at their first (defer) position.
    fn eager_dep_order(&self, key: &str) -> Vec<String> {
        let rec = match self.module_recs.get(key) {
            Some(r) => r,
            None => return Vec::new(),
        };
        let body = rec.body.clone();
        let resolved = rec.resolved.clone();
        let mut eager: Vec<String> = Vec::new();
        let mut defer_seen: Vec<String> = Vec::new();
        let push = |list: &mut Vec<String>, k: &str| {
            if !list.iter().any(|x| x == k) {
                list.push(k.to_string());
            }
        };
        for stmt in body.iter() {
            let (spec, defers) = match stmt {
                Stmt::Import(decl) => (
                    dep_map_key(&decl.source, decl.attr_type.as_deref()),
                    !decl.specs.is_empty()
                        && decl
                            .specs
                            .iter()
                            .all(|s| matches!(s, crate::ast::ImportSpec::DeferNamespace(_))),
                ),
                Stmt::ExportNamed {
                    source: Some(src), ..
                }
                | Stmt::ExportAll { source: src, .. } => (src.to_string(), false),
                _ => continue,
            };
            let Some(k) = resolved.get(&spec) else {
                continue;
            };
            if defers {
                push(&mut defer_seen, k);
            } else {
                push(&mut eager, k);
            }
        }
        // A defer-only dep (never named eagerly) keeps its SOURCE position — its async
        // subgraph evaluates there. A dep imported both ways evaluates at its first EAGER
        // position (the defer clause never pulls it forward).
        let mut merged: Vec<String> = Vec::new();
        for stmt in body.iter() {
            let (spec, defers) = match stmt {
                Stmt::Import(decl) => (
                    dep_map_key(&decl.source, decl.attr_type.as_deref()),
                    !decl.specs.is_empty()
                        && decl
                            .specs
                            .iter()
                            .all(|s| matches!(s, crate::ast::ImportSpec::DeferNamespace(_))),
                ),
                Stmt::ExportNamed {
                    source: Some(src), ..
                }
                | Stmt::ExportAll { source: src, .. } => (src.to_string(), false),
                _ => continue,
            };
            if let Some(k) = resolved.get(&spec) {
                let is_defer_only = defer_seen.contains(k) && !eager.contains(k);
                let place = if is_defer_only { true } else { !defers };
                if place && !merged.iter().any(|x| x == k) {
                    merged.push(k.clone());
                }
            }
        }
        merged
    }

    /// InnerModuleEvaluation for a graph containing top-level await. Dependencies process in
    /// source order; a module executes once its [[PendingAsyncDependencies]] hits zero — in a
    /// coroutine for a TLA body (each await interleaves with the job queue), synchronously
    /// otherwise. Completion cascades through [[AsyncParentModules]] in [[AsyncEvaluationOrder]].
    fn inner_module_evaluation_async(
        &mut self,
        key: &str,
        stack: &mut Vec<String>,
        index: &mut usize,
    ) {
        if self.module_recs[key].started || self.module_recs[key].evaluated {
            return;
        }
        {
            let rec = self.module_recs.get_mut(key).unwrap();
            rec.started = true;
            rec.dfs_index = Some(*index);
            rec.dfs_anc = *index;
            rec.on_stack = true;
        }
        *index += 1;
        stack.push(key.to_string());

        let dep_keys = self.module_recs[key].dep_keys.clone();
        let deferred = self.module_recs[key].deferred_deps.clone();
        let body_order = self.eager_dep_order(key);
        let order: Vec<String> = if body_order.is_empty() {
            dep_keys
                .iter()
                .filter(|d| !deferred.contains(*d))
                .cloned()
                .collect()
        } else {
            body_order
                .into_iter()
                .filter(|d| dep_keys.contains(d))
                .collect()
        };
        for dep in &order {
            if deferred.contains(dep) {
                self.defer_async_deps(key, dep, stack, index);
                continue;
            }
            let child = self.module_recs.get_mut(dep).unwrap();
            if !child.started && !child.evaluated {
                child.importer = Some(key.to_owned());
            }
            self.inner_module_evaluation_async(dep, stack, index);
            if self.module_recs[dep.as_str()].on_stack {
                // Still on the DFS stack: same strongly-connected component. An in-cycle
                // dependency that already parked at a top-level await still counts as pending.
                let danc = self.module_recs[dep.as_str()].dfs_anc;
                {
                    let rec = self.module_recs.get_mut(key).unwrap();
                    rec.dfs_anc = rec.dfs_anc.min(danc);
                }
                let dep_parked = {
                    let d = &self.module_recs[dep.as_str()];
                    d.async_order.is_some() && !d.evaluated
                };
                if dep_parked {
                    self.module_recs.get_mut(key).unwrap().pending_async += 1;
                    self.module_recs
                        .get_mut(dep.as_str())
                        .unwrap()
                        .async_parents
                        .push(key.to_string());
                }
                continue;
            }
            // Completed (or async-parked) dependency: waiting attaches to its CYCLE ROOT.
            let root = self.module_recs[dep.as_str()]
                .cycle_root
                .clone()
                .unwrap_or_else(|| dep.to_string());
            let (dep_err, dep_done, dep_async) = {
                let d = &self.module_recs[&root];
                (d.eval_error.clone(), d.evaluated, d.async_order.is_some())
            };
            if let Some(err) = dep_err {
                self.finish_scc(key, stack);
                self.async_module_rejected(key, err);
                return;
            }
            if !dep_done && dep_async {
                self.module_recs.get_mut(key).unwrap().pending_async += 1;
                self.module_recs
                    .get_mut(&root)
                    .unwrap()
                    .async_parents
                    .push(key.to_string());
            }
        }
        for dep in &dep_keys {
            if deferred.contains(dep) && !order.contains(dep) {
                self.defer_async_deps(key, dep, stack, index);
            }
        }
        let has_tla = body_has_tla(&self.module_recs[key].body);
        if self.module_recs[key].pending_async > 0 || has_tla {
            self.module_async_seq += 1;
            self.module_recs.get_mut(key).unwrap().async_order = Some(self.module_async_seq);
        }
        if self.module_recs[key].pending_async == 0 {
            self.module_execute_async(key);
        }
        self.finish_scc(key, stack);
    }

    /// `import defer`: the deferred module's own evaluation waits for a namespace access, but
    /// every module in its subgraph with top-level await evaluates NOW — and the deferring
    /// parent pends on each (so the later synchronous evaluation meets no pending async dep).
    fn defer_async_deps(
        &mut self,
        parent: &str,
        dep: &str,
        stack: &mut Vec<String>,
        index: &mut usize,
    ) {
        let mut graph = Vec::new();
        self.collect_graph(dep, &mut graph);
        for m in graph {
            if !body_has_tla(&self.module_recs[&m].body) {
                continue;
            }
            if !self.module_recs[&m].evaluated && self.module_recs[&m].top_promise.is_none() {
                let p = self.new_promise();
                self.module_recs.get_mut(&m).unwrap().top_promise = Some(p);
            }
            self.inner_module_evaluation_async(&m, stack, index);
            if self.module_recs[&m].on_stack {
                continue;
            }
            let root = self.module_recs[&m]
                .cycle_root
                .clone()
                .unwrap_or_else(|| m.clone());
            let (dep_err, dep_done, dep_async) = {
                let d = &self.module_recs[&root];
                (d.eval_error.clone(), d.evaluated, d.async_order.is_some())
            };
            if dep_err.is_some() || dep_done || !dep_async {
                continue;
            }
            let already = self.module_recs[&root]
                .async_parents
                .iter()
                .any(|p| p == parent);
            if !already {
                self.module_recs.get_mut(parent).unwrap().pending_async += 1;
                self.module_recs
                    .get_mut(&root)
                    .unwrap()
                    .async_parents
                    .push(parent.to_string());
            }
        }
    }

    /// If `key` is its component's root, pop the SCC off the DFS stack and stamp each member's
    /// [[CycleRoot]].
    fn finish_scc(&mut self, key: &str, stack: &mut Vec<String>) {
        let (di, danc, on_stack) = {
            let r = &self.module_recs[key];
            (r.dfs_index, r.dfs_anc, r.on_stack)
        };
        if !on_stack {
            return;
        }
        let Some(di) = di else { return };
        if danc != di {
            return;
        }
        while let Some(m) = stack.pop() {
            let rec = self.module_recs.get_mut(&m).unwrap();
            rec.on_stack = false;
            rec.cycle_root = Some(key.to_string());
            if m == key {
                break;
            }
        }
    }

    /// Execute `key`'s own body (all dependencies done): a TLA body parks in a coroutine whose
    /// completion runs the ancestor cascade; a synchronous body runs now.
    fn module_execute_async(&mut self, key: &str) {
        let top = self.module_recs[key].top_promise.clone();
        let (body, env, meta, native) = {
            let rec = &self.module_recs[key];
            (
                rec.body.clone(),
                rec.env.clone(),
                rec.meta.clone(),
                rec.native,
            )
        };
        if body_has_tla(&body) {
            self.module_recs.get_mut(key).unwrap().evaluating = true;
            let module_key = key.to_string();
            let closure: Box<dyn FnOnce(&mut Interp) -> crate::coroutine::Suspend> =
                Box::new(move |i| {
                    let saved_meta = i.import_meta.take();
                    let saved_strict = i.strict;
                    i.import_meta = Some(meta);
                    i.strict = true;
                    let result = i.run_list_at(&body, &env, native, Some(&module_key));
                    i.import_meta = saved_meta;
                    i.strict = saved_strict;
                    match result {
                        Ok(_) => {
                            i.finish_dynamic_module(&module_key, None);
                            crate::coroutine::Suspend::Done(Value::Undefined)
                        }
                        Err(a) => {
                            let v = crate::interpreter::abrupt_value(a);
                            i.finish_dynamic_module(&module_key, Some(v.clone()));
                            crate::coroutine::Suspend::Throw(v)
                        }
                    }
                });
            let top = match top {
                Some(t) => t,
                None => self.new_promise(),
            };
            let coro = match crate::coroutine::spawn_coroutine(
                self,
                crate::coroutine::SendBody(closure),
            ) {
                Ok(c) => c,
                Err(_) => {
                    let e = self.make_error("Error", crate::coroutine::UNSUPPORTED_MSG);
                    self.finish_dynamic_module(key, Some(e.clone()));
                    self.reject_promise(&top, e);
                    return;
                }
            };
            if let Value::Obj(o) = &top {
                self.generators.insert(Rc::as_ptr(o) as usize, coro);
            }
            let top_key = match &top {
                Value::Obj(o) => Rc::as_ptr(o) as usize,
                _ => return,
            };
            self.drive_async(
                top_key,
                top,
                crate::coroutine::Resume::Next(Value::Undefined),
                false,
            );
            return;
        }
        let saved_meta = self.import_meta.take();
        let saved_strict = self.strict;
        self.import_meta = Some(meta);
        self.strict = true;
        self.module_recs.get_mut(key).unwrap().evaluating = true;
        let result = self.run_list_at(&body, &env, native, Some(key));
        self.import_meta = saved_meta;
        self.strict = saved_strict;
        self.module_recs.get_mut(key).unwrap().evaluating = false;
        match result {
            Ok(_) => {
                self.module_recs.get_mut(key).unwrap().evaluated = true;
                if let Some(t) = self.module_recs[key].top_promise.clone() {
                    self.resolve_promise(&t, Value::Undefined);
                }
            }
            Err(a) => {
                let v = crate::interpreter::abrupt_value(a);
                self.async_module_rejected(key, v);
            }
        }
    }

    /// AsyncModuleExecutionFulfilled: run every ancestor whose pending count reaches zero, in
    /// [[AsyncEvaluationOrder]] (ascending).
    pub(crate) fn async_module_fulfilled(&mut self, key: &str) {
        // Spec step 7: the fulfilled module's own capability resolves before any ancestor
        // executes — leaf-to-root fulfilment order is observable through dynamic import.
        if let Some(t) = self.module_recs[key].top_promise.clone() {
            self.resolve_promise(&t, Value::Undefined);
        }
        let mut exec: Vec<(u64, String)> = Vec::new();
        self.gather_available_ancestors(key, &mut exec);
        exec.sort_by_key(|(o, _)| *o);
        for (_, m) in exec {
            if self.module_recs[&m].evaluated || self.module_recs[&m].eval_error.is_some() {
                continue;
            }
            self.module_execute_async(&m);
        }
    }

    fn gather_available_ancestors(&mut self, key: &str, out: &mut Vec<(u64, String)>) {
        let parents = self.module_recs[key].async_parents.clone();
        for parent in parents {
            let (done, err, pending) = {
                let p = &self.module_recs[&parent];
                (p.evaluated, p.eval_error.is_some(), p.pending_async)
            };
            if done || err || pending == 0 {
                continue;
            }
            let p = self.module_recs.get_mut(&parent).unwrap();
            p.pending_async -= 1;
            if p.pending_async == 0 {
                let order = p.async_order.unwrap_or(u64::MAX);
                out.push((order, parent.clone()));
                // A synchronous ancestor completes as part of this cascade, so its own parents
                // become available too (GatherAvailableAncestors' recursion).
                if !body_has_tla(&self.module_recs[&parent].body) {
                    self.gather_available_ancestors(&parent, out);
                }
            }
        }
    }

    /// AsyncModuleExecutionRejected: the error propagates to every waiting ancestor.
    pub(crate) fn async_module_rejected(&mut self, key: &str, err: Value) {
        {
            let rec = self.module_recs.get_mut(key).unwrap();
            if rec.evaluated || rec.eval_error.is_some() {
                return;
            }
            rec.eval_error = Some(err.clone());
            rec.evaluated = true;
            rec.evaluating = false;
        }
        if let Some(t) = self.module_recs[key].top_promise.clone() {
            self.reject_promise(&t, err.clone());
            // This internal promise is observed by the module loader. The host receives
            // the error directly, or through the separate user-facing import() promise.
            if let Value::Obj(o) = &t {
                self.unhandled_rejections.remove(&(Rc::as_ptr(o) as usize));
            }
        }
        for parent in self.module_recs[key].async_parents.clone() {
            self.async_module_rejected(&parent, err.clone());
        }
    }

    /// Evaluate every module with top-level await (plus its own dependencies) in `key`'s graph —
    /// the eager part of an `import defer`.
    fn evaluate_async_subgraph(&mut self, key: &str, seen: &mut Vec<String>) -> Result<(), Abrupt> {
        if seen.iter().any(|k| k == key) {
            return Ok(());
        }
        seen.push(key.to_string());
        let rec = match self.module_recs.get(key) {
            Some(r) => r,
            None => return Ok(()),
        };
        if rec.evaluated || rec.evaluating {
            return Ok(());
        }
        if body_has_tla(&rec.body) {
            // The async module (and its own graph) evaluates through the batch machinery — the
            // deferring parent does NOT wait on it.
            let mut graph = Vec::new();
            self.collect_eager_graph(key, &mut graph);
            for m in &graph {
                if !self.module_recs[m].evaluated && self.module_recs[m].top_promise.is_none() {
                    let p = self.new_promise();
                    self.module_recs.get_mut(m).unwrap().top_promise = Some(p);
                }
            }
            self.inner_module_evaluation_async(key, &mut Vec::new(), &mut 0);
            return Ok(());
        }
        let deps = rec.dep_keys.clone();
        let deferred = rec.deferred_deps.clone();
        for dep in deps {
            if deferred.contains(&dep) {
                continue;
            }
            self.evaluate_async_subgraph(&dep, seen)?;
        }
        Ok(())
    }

    // --- Namespace exotic-object behaviour ----------------------------------------------------

    /// Whether `ptr` (an object pointer) is a module namespace exotic object.
    pub(crate) fn is_namespace(&self, ptr: usize) -> bool {
        self.module_ns.contains_key(&ptr)
    }

    /// A module namespace's `[[GetOwnProperty]]` for a string key: `Some(property)` with the export's
    /// *current* value (writable, enumerable, non-configurable) if `key` is an exported name, or
    /// `Some(Err(ReferenceError))` if the underlying binding is still uninitialized. `None` means the
    /// key is not an export (the caller falls back to ordinary lookup — e.g. `@@toStringTag`).
    pub(crate) fn namespace_own_property(
        &mut self,
        ptr: usize,
        key: &str,
    ) -> Option<Result<Property, Abrupt>> {
        let binding = self.module_ns.get(&ptr)?.get(key)?.clone();
        let value = match binding {
            NsBinding::Live(env, local) => match self.get_var(&local, &env) {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            },
            NsBinding::Static(v) => v,
        };
        Some(Ok(Property::data(value, true, true, false)))
    }

    /// `import(specifier)`: synchronously load the module and return an already-resolved promise of
    /// its namespace (or a rejected promise if loading throws).
    pub(crate) fn dynamic_import(
        &mut self,
        specifier: &str,
        attributes: Vec<(String, crate::lstr::LStr)>,
        defer: bool,
        referrer: Option<Value>,
    ) -> Value {
        // The referrer is the importing module's `import.meta.url`. Prefer the value captured
        // lexically at the call site (passed in) — it survives `await`, unlike `self.import_meta`,
        // which is only set during a module's synchronous body.
        let meta = referrer.or_else(|| self.import_meta.clone());
        let referrer = match meta {
            Some(m) => match self.get_member(&m, "url") {
                Ok(Value::Str(s)) => s.to_string(),
                _ => self.import_base.clone(),
            },
            None => self.import_base.clone(),
        };
        #[cfg(feature = "embed")]
        if !defer {
            if let Some(hook) = self.host_state.get::<DynamicImportHook>() {
                let attrs = Object::new(None);
                for (key, value) in attributes {
                    attrs
                        .borrow_mut()
                        .props
                        .insert_data(&key, Value::Str(value));
                }
                let args = [
                    Value::from_string(specifier.to_owned()),
                    Value::from_string(referrer),
                    Value::Obj(attrs),
                ];
                return match self.invoke(hook.0.clone(), Value::Undefined, &args) {
                    Ok(result) => result,
                    Err(error) => {
                        let promise = self.new_promise();
                        self.reject_promise(&promise, error);
                        promise
                    }
                };
            }
        }
        let attr_type = attributes
            .iter()
            .find(|(key, _)| key == "type")
            .map(|(_, value)| value.as_str());
        let fetched = self.fetch_module(specifier, &referrer, attr_type);
        self.finish_import(fetched, attr_type, defer, false)
    }

    #[cfg(feature = "embed")]
    pub fn set_dynamic_import_hook(&mut self, hook: Value) {
        if matches!(hook, Value::Null) {
            self.host_state.take::<DynamicImportHook>();
        } else {
            self.host_state.put(DynamicImportHook(hook));
        }
    }

    /// The default step in an embedder's loader chain must bypass the hook.
    #[cfg(feature = "embed")]
    pub fn fetch_import_source(
        &mut self,
        specifier: &str,
        parent: &str,
    ) -> Result<(String, String), Value> {
        self.fetch_typed_import_source(specifier, parent, None)
    }

    #[cfg(feature = "embed")]
    pub fn fetch_typed_import_source(
        &mut self,
        specifier: &str,
        parent: &str,
        kind: Option<&str>,
    ) -> Result<(String, String), Value> {
        self.fetch_module(specifier, parent, kind)
            .map_err(crate::interpreter::abrupt_value)
    }

    #[cfg(feature = "embed")]
    pub fn import_source(&mut self, key: String, source: String) -> Value {
        self.import_typed_source(key, source, None)
    }

    #[cfg(feature = "embed")]
    pub fn import_typed_source(
        &mut self,
        key: String,
        source: String,
        kind: Option<&str>,
    ) -> Value {
        self.finish_import(Ok((key, source)), kind, false, false)
    }

    /// Import source supplied by an existing JavaScript string (e.g. a JS load hook).
    /// Unlike the native loader's scalar text, JSON content here already uses the
    /// engine's UTF-16 representation and must not re-encode surrogate escapes.
    #[cfg(feature = "embed")]
    pub fn import_engine_typed_source(
        &mut self,
        key: String,
        source: String,
        kind: Option<&str>,
    ) -> Value {
        self.finish_import(Ok((key, source)), kind, false, true)
    }

    fn finish_import(
        &mut self,
        fetched: Result<(String, String), Abrupt>,
        attr_type: Option<&str>,
        defer: bool,
        engine_source: bool,
    ) -> Value {
        let promise = self.new_promise();
        let result = (|| {
            let (canon, src) = fetched?;
            let canon = match attr_type {
                Some(t @ ("json" | "text" | "bytes")) => format!("{canon}#{t}"),
                _ => canon,
            };
            // A linked leaf has no dependency whose preparation could have
            // failed later in a cycle. Keep fetching through the host and
            // settling through the usual evaluation promise on every import.
            let linked_leaf = self.module_recs.get(&canon).is_some_and(|rec| {
                rec.linked && rec.preparation_error.is_none() && rec.dep_keys.is_empty()
            });
            if !linked_leaf {
                let src = typed_module_source_impl(src, attr_type, engine_source);
                self.parse_and_register(&canon, Some(src))?;
                self.link_module(&canon)?;
            }
            Ok(canon)
        })();
        match result {
            Ok(canon) if defer => {
                // import.defer: link only; resolve with the (shared) deferred namespace. The
                // async subgraph still evaluates eagerly.
                let r = self.evaluate_async_subgraph(&canon, &mut Vec::new());
                match r {
                    Ok(()) => {
                        let dns = self.make_deferred_ns(&canon);
                        self.resolve_promise(&promise, dns);
                    }
                    Err(e) => {
                        let reason = crate::interpreter::abrupt_value(e);
                        self.reject_promise(&promise, reason);
                    }
                }
            }
            Ok(canon) => {
                // Evaluation may suspend at a top-level await: chain the import promise onto the
                // module's evaluation promise, resolving with the namespace.
                let top = self.evaluate_module_dynamic(&canon);
                let ns = self.module_recs[&canon].ns.clone();
                let on_f =
                    make_bound_len(self, dynamic_import_fulfil, vec![promise.clone(), ns], 1.0);
                let on_r = make_bound_len(self, dynamic_import_reject, vec![promise.clone()], 1.0);
                self.promise_then(&top, on_f, on_r);
            }
            Err(e) => {
                let reason = crate::interpreter::abrupt_value(e);
                self.reject_promise(&promise, reason);
            }
        }
        promise
    }

    /// Evaluate a dynamically-imported module, returning a promise that settles when its body
    /// (which may use top-level await) completes. Dependencies evaluate synchronously first; the
    /// module's own body runs in a coroutine so a top-level await parks it.
    fn evaluate_module_dynamic(&mut self, key: &str) -> Value {
        // Evaluate() step 1: an already evaluated (or async-evaluating) module redirects to its
        // [[CycleRoot]] before anything else. A member that finished its own body can still
        // belong to a cycle whose evaluation failed, and only the root records that error.
        let root = {
            let rec = &self.module_recs[key];
            if rec.evaluated || rec.async_order.is_some() {
                rec.cycle_root.clone()
            } else {
                None
            }
        };
        let key = root.as_deref().unwrap_or(key);
        let (top, err, settled) = {
            let rec = &self.module_recs[key];
            (
                rec.top_promise.clone(),
                rec.eval_error.clone(),
                rec.evaluated || rec.evaluating,
            )
        };
        // An existing top promise means the module belongs to an in-flight batch (or already
        // finished): the batch's DFS will execute it in order, so wait rather than preempt.
        if let Some(top) = top {
            return top;
        }
        if let Some(err) = err {
            let p = self.new_promise();
            self.reject_promise(&p, err);
            return p;
        }
        if settled {
            let p = self.new_promise();
            self.resolve_promise(&p, Value::Undefined);
            return p;
        }
        // Same batch machinery as a top-level Evaluate(): pre-create the graph's promises and
        // run InnerModuleEvaluation (awaits park; siblings continue; ancestors cascade).
        let mut graph = Vec::new();
        self.collect_eager_graph(key, &mut graph);
        for m in &graph {
            if !self.module_recs[m].evaluated && self.module_recs[m].top_promise.is_none() {
                let p = self.new_promise();
                self.module_recs.get_mut(m).unwrap().top_promise = Some(p);
            }
        }
        self.inner_module_evaluation_async(key, &mut Vec::new(), &mut 0);
        self.module_recs[key]
            .top_promise
            .clone()
            .unwrap_or_else(|| {
                let p = self.new_promise();
                match self.module_recs[key].eval_error.clone() {
                    Some(e) => self.reject_promise(&p, e),
                    None => self.resolve_promise(&p, Value::Undefined),
                }
                p
            })
    }

    /// Record a dynamically-evaluated module's completion (run from inside its coroutine).
    fn finish_dynamic_module(&mut self, key: &str, error: Option<Value>) {
        match error {
            None => {
                if let Some(rec) = self.module_recs.get_mut(key) {
                    rec.evaluated = true;
                    rec.evaluating = false;
                }
                // The module's own promise settles first (the coroutine driver resolves it when
                // this returns), then ancestors execute in [[AsyncEvaluationOrder]].
                self.async_module_fulfilled(key);
            }
            Some(err) => {
                if let Some(rec) = self.module_recs.get_mut(key) {
                    rec.evaluated = false; // async_module_rejected records the error
                }
                self.async_module_rejected(key, err);
            }
        }
    }
}

/// Whether two export resolutions denote the same binding (so a name re-exported by two star paths
/// is not ambiguous).
fn same_binding(a: &Resolution, b: &Resolution) -> bool {
    match (a, b) {
        (Resolution::Local(e1, l1), Resolution::Local(e2, l2)) => Rc::ptr_eq(e1, e2) && l1 == l2,
        (Resolution::Ns(Value::Obj(o1)), Resolution::Ns(Value::Obj(o2))) => Rc::ptr_eq(o1, o2),
        (Resolution::DeferNs(d1), Resolution::DeferNs(d2)) => d1 == d2,
        _ => false,
    }
}

/// The `resolved`-map key for a dependency: the plain specifier, or — for an attribute import
/// (`with { type: ... }`) — the specifier qualified by the type, so the same file imported both
/// ways in one module resolves to two distinct records. NUL never appears in real specifiers.
pub(crate) fn dep_map_key(spec: &str, attr: Option<&str>) -> String {
    match attr {
        Some(t @ ("json" | "text" | "bytes")) => format!("{spec}\u{0000}{t}"),
        _ => spec.to_string(),
    }
}

/// Every module specifier this body imports/re-exports from (with duplicates).
pub(crate) fn module_dependency_specifiers(body: &[Stmt]) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    for stmt in body {
        match stmt {
            Stmt::Import(decl) => out.push((decl.source.to_string(), decl.attr_type.clone())),
            Stmt::ExportNamed {
                source: Some(src), ..
            }
            | Stmt::ExportAll { source: src, .. } => out.push((src.to_string(), None)),
            _ => {}
        }
    }
    out
}

/// Reaction for a dynamic import: the module evaluated — resolve the import promise (`args[0]`)
/// with the namespace (`args[1]`).
fn dynamic_import_fulfil(i: &mut Interp, _t: Value, args: &[Value]) -> Result<Value, Value> {
    let p = args.first().cloned().unwrap_or(Value::Undefined);
    let ns = args.get(1).cloned().unwrap_or(Value::Undefined);
    i.resolve_promise(&p, ns);
    Ok(Value::Undefined)
}

/// Reaction for a dynamic import: evaluation failed — reject the import promise (`args[0]`) with
/// the reason (`args[1]`).
fn dynamic_import_reject(i: &mut Interp, _t: Value, args: &[Value]) -> Result<Value, Value> {
    let p = args.first().cloned().unwrap_or(Value::Undefined);
    let reason = args.get(1).cloned().unwrap_or(Value::Undefined);
    i.reject_promise(&p, reason);
    Ok(Value::Undefined)
}

/// The source text as a JS string literal (escaped).
pub(crate) fn js_string_literal(text: &str) -> String {
    js_string_literal_impl(text, false)
}

// JSON text is data, not compiler source or native-path metadata. Escape
// real scalars in the engine's surrogate-escape range in this synthetic
// string literal so the JS lexer canonicalizes them before JSON.parse.
fn json_string_literal(text: &str) -> String {
    js_string_literal_impl(text, true)
}

fn js_string_literal_impl(text: &str, json: bool) -> String {
    let mut lit = String::with_capacity(text.len() + 2);
    lit.push('"');
    for c in text.chars() {
        match c {
            '"' => lit.push_str("\\\""),
            '\\' => lit.push_str("\\\\"),
            '\n' => lit.push_str("\\n"),
            '\r' => lit.push_str("\\r"),
            '\u{2028}' => lit.push_str("\\u2028"),
            '\u{2029}' => lit.push_str("\\u2029"),
            c if (c as u32) < 0x20 => {
                lit.push_str(&format!("\\u{:04x}", c as u32));
            }
            c if json && (c as u32) >= 0x10F800 => {
                lit.push_str(&format!("\\u{{{:x}}}", c as u32));
            }
            c => lit.push(c),
        }
    }
    lit.push('"');
    lit
}

/// Synthesize the module source for a `with { type: ... }` dependency: json parses the text, text
/// exports it verbatim, bytes exports it as a Uint8Array of its UTF-8 bytes. An unknown type keeps
/// the source as-is (an ordinary module).
pub(crate) fn typed_module_source(text: String, attr_type: Option<&str>) -> String {
    typed_module_source_impl(text, attr_type, false)
}

fn typed_module_source_impl(text: String, attr_type: Option<&str>, engine_source: bool) -> String {
    match attr_type {
        Some("json") => format!(
            "export default JSON.parse({});",
            if engine_source {
                js_string_literal(&text)
            } else {
                json_string_literal(&text)
            }
        ),
        Some("text") => format!("export default {};", js_string_literal(&text)),
        Some("bytes") => {
            // The text was decoded latin-1 style (char == byte) when non-UTF-8; a UTF-8 source
            // re-encodes to its original bytes either way.
            let bytes: Vec<String> = if text.chars().all(|c| (c as u32) < 0x100) {
                text.chars().map(|c| (c as u32).to_string()).collect()
            } else {
                text.bytes().map(|b| b.to_string()).collect()
            };
            format!(
                "export default new Uint8Array(new Uint8Array([{}]).buffer.sliceToImmutable());",
                bytes.join(",")
            )
        }
        _ => text,
    }
}

/// Whether a module body contains top-level `await` (a for-await head, an `await using`, or an
/// Await expression outside any function/class body) — the async-module test for `import defer`.
pub(crate) fn body_has_tla(body: &[Stmt]) -> bool {
    fn stmt(s: &Stmt) -> bool {
        match s {
            Stmt::Expr(e) | Stmt::Throw(e) => expr(e),
            Stmt::Return(v) => v.as_ref().map(expr).unwrap_or(false),
            Stmt::VarDecl { kind, decls } => {
                matches!(kind, crate::ast::DeclKind::AwaitUsing)
                    || decls
                        .iter()
                        .any(|(_, init)| init.as_ref().map(expr).unwrap_or(false))
            }
            Stmt::If { test, cons, alt } => {
                expr(test) || stmt(cons) || alt.as_ref().map(|a| stmt(a)).unwrap_or(false)
            }
            Stmt::Block(b) => b.iter().any(stmt),
            Stmt::While { test, body } | Stmt::DoWhile { body, test } => expr(test) || stmt(body),
            Stmt::For {
                init,
                test,
                update,
                body,
            } => {
                init.as_ref()
                    .map(|i| match i.as_ref() {
                        crate::ast::ForInit::VarDecl { decls, .. } => decls
                            .iter()
                            .any(|(_, e)| e.as_ref().map(expr).unwrap_or(false)),
                        crate::ast::ForInit::Expr(e) => expr(e),
                    })
                    .unwrap_or(false)
                    || test.as_deref().map(expr).unwrap_or(false)
                    || update.as_deref().map(expr).unwrap_or(false)
                    || stmt(body)
            }
            Stmt::ForInOf {
                right,
                body,
                is_await,
                ..
            } => *is_await || expr(right) || stmt(body),
            Stmt::Try {
                block,
                handler,
                finalizer,
                ..
            } => {
                block.iter().any(stmt)
                    || handler
                        .as_deref()
                        .map(|(_, h)| h.iter().any(stmt))
                        .unwrap_or(false)
                    || finalizer
                        .as_ref()
                        .map(|f| f.iter().any(stmt))
                        .unwrap_or(false)
            }
            Stmt::Switch { disc, cases } => {
                expr(disc)
                    || cases.iter().any(|c| {
                        c.test.as_ref().map(expr).unwrap_or(false) || c.body.iter().any(stmt)
                    })
            }
            Stmt::Labeled { body, .. } => stmt(body),
            Stmt::With { obj, body } => expr(obj) || stmt(body),
            Stmt::ExportDefault(inner) | Stmt::ExportDecl(inner) => stmt(inner),
            _ => false,
        }
    }
    fn expr(e: &Expr) -> bool {
        match e {
            Expr::Await(_) => true,
            Expr::ToStr(x) | Expr::OptionalChain(x) => expr(x),
            Expr::Unary { arg, .. } | Expr::Update { arg, .. } => expr(arg),
            Expr::Binary { left, right, .. }
            | Expr::Logical { left, right, .. }
            | Expr::Assign {
                target: left,
                value: right,
                ..
            } => expr(left) || expr(right),
            Expr::Cond { test, cons, alt } => expr(test) || expr(cons) || expr(alt),
            Expr::Call { callee, args, .. } => {
                expr(callee)
                    || args.iter().any(|a| match a {
                        crate::ast::ArrayElem::Item(e) | crate::ast::ArrayElem::Spread(e) => {
                            expr(e)
                        }
                        _ => false,
                    })
            }
            Expr::New { callee, args } => {
                expr(callee)
                    || args.iter().any(|a| match a {
                        crate::ast::ArrayElem::Item(e) | crate::ast::ArrayElem::Spread(e) => {
                            expr(e)
                        }
                        _ => false,
                    })
            }
            Expr::Member { obj, .. } => expr(obj),
            Expr::Index { obj, index, .. } => expr(obj) || expr(index),
            Expr::Seq(v) => v.iter().any(expr),
            Expr::Array(elems) => elems.iter().any(|a| match a {
                crate::ast::ArrayElem::Item(e) | crate::ast::ArrayElem::Spread(e) => expr(e),
                _ => false,
            }),
            Expr::Object(props) => props.iter().any(|p| match p {
                crate::ast::PropDef::KeyValue { value, .. } => expr(value),
                crate::ast::PropDef::Spread(e) => expr(e),
                _ => false,
            }),
            Expr::Yield { arg, .. } => arg.as_ref().map(|a| expr(a)).unwrap_or(false),
            Expr::TaggedTemplate { tag, .. } => expr(tag),
            Expr::ImportCall { spec, options, .. } => {
                expr(spec) || options.as_ref().map(|o| expr(o)).unwrap_or(false)
            }
            _ => false,
        }
    }
    body.iter().any(stmt)
}

/// A module's parsed export/import tables.
struct ExportTables {
    local_exports: HashMap<String, String>,
    imports: HashMap<String, ImportOrigin>,
    indirect: HashMap<String, (String, String)>,
    star_as: HashMap<String, String>,
    stars: Vec<String>,
}

/// Build a module's export/import tables from its parsed body and resolved specifier→key map.
fn build_export_tables(body: &[Stmt], resolved: &HashMap<String, String>) -> ExportTables {
    let mut local_exports: HashMap<String, String> = HashMap::new();
    let mut imports: HashMap<String, ImportOrigin> = HashMap::new();
    let mut indirect: HashMap<String, (String, String)> = HashMap::new();
    let mut star_as: HashMap<String, String> = HashMap::new();
    let mut stars: Vec<String> = Vec::new();
    let key_of = |src: &str| {
        resolved
            .get(src)
            .cloned()
            .unwrap_or_else(|| src.to_string())
    };

    for stmt in body {
        match stmt {
            Stmt::Import(decl) => {
                let dep = key_of(&decl.source);
                for spec in &decl.specs {
                    match spec {
                        ImportSpec::Namespace(local) => {
                            imports.insert(local.clone(), ImportOrigin::Namespace(dep.clone()));
                        }
                        ImportSpec::DeferNamespace(local) => {
                            imports
                                .insert(local.clone(), ImportOrigin::DeferNamespace(dep.clone()));
                        }
                        ImportSpec::Source(local) => {
                            imports.insert(
                                local.clone(),
                                ImportOrigin::Named(dep.clone(), "~source~".to_string()),
                            );
                        }
                        ImportSpec::Default(local) => {
                            imports.insert(
                                local.clone(),
                                ImportOrigin::Named(dep.clone(), "default".to_string()),
                            );
                        }
                        ImportSpec::Named { imported, local } => {
                            imports.insert(
                                local.clone(),
                                ImportOrigin::Named(dep.clone(), imported.clone()),
                            );
                        }
                    }
                }
            }
            Stmt::ExportDecl(inner) => {
                for name in exported_decl_names(inner) {
                    local_exports.insert(name.clone(), name);
                }
            }
            Stmt::ExportDefault(inner) => {
                let local = match &**inner {
                    Stmt::FuncDecl(f) if f.name.is_some() => f.name.clone().unwrap(),
                    Stmt::ClassDecl(c) if c.name.is_some() => c.name.clone().unwrap(),
                    _ => "*default*".to_string(),
                };
                local_exports.insert("default".to_string(), local);
            }
            Stmt::ExportNamed { specs, source } => {
                for spec in specs {
                    match source {
                        Some(src) => {
                            indirect
                                .insert(spec.exported.clone(), (key_of(src), spec.local.clone()));
                        }
                        None => {
                            local_exports.insert(spec.exported.clone(), spec.local.clone());
                        }
                    }
                }
            }
            Stmt::ExportAll { source, exported } => match exported {
                Some(name) => {
                    star_as.insert(name.clone(), key_of(source));
                }
                None => stars.push(key_of(source)),
            },
            _ => {}
        }
    }
    ExportTables {
        local_exports,
        imports,
        indirect,
        star_as,
        stars,
    }
}

/// Names introduced by an `export <decl>` statement's inner declaration.
fn exported_decl_names(inner: &Stmt) -> Vec<String> {
    match inner {
        Stmt::VarDecl { decls, .. } => {
            let mut out = Vec::new();
            for (pat, _) in decls {
                crate::interpreter::pattern_idents(pat, &mut out);
            }
            out
        }
        Stmt::FuncDecl(f) => f.name.clone().into_iter().collect(),
        Stmt::ClassDecl(c) => c.name.clone().into_iter().collect(),
        _ => Vec::new(),
    }
}

/// Build the `file://` URL for an absolute module path, escaping the characters that
/// `url.pathToFileURL` escapes so that the path round-trips through the ESM loader.
pub(crate) fn file_url_from_path(path: &str) -> Option<String> {
    module_file_url(path, cfg!(windows))
}

fn module_file_url(path: &str, windows: bool) -> Option<String> {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(path.len() + 8);
    out.push_str("file://");
    let path = if windows && !path.starts_with('/') {
        // canonicalize returns verbatim drive paths. Keep the native key for the
        // module cache, but expose the same URL as pathToFileURL.
        let drive = path.strip_prefix(r"\\?\").unwrap_or(path);
        match drive.as_bytes() {
            [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic() => {
                out.push('/');
                drive
            }
            _ => return None,
        }
    } else if path.starts_with('/') {
        path
    } else {
        return None;
    };
    for &b in path.as_bytes() {
        // On POSIX a backslash is an ordinary name character; on Windows it is a separator.
        if b == b'\\' && windows {
            out.push('/');
        } else if matches!(b, b'%' | b'#' | b'?' | b'\\') || b <= 0x20 || b >= 0x7f {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        } else {
            out.push(b as char);
        }
    }
    Some(out)
}

#[test]
fn module_urls_escape_drive_paths_and_preserve_non_file_keys() {
    for path in [
        r"C:\dir name\a%20b.mjs",
        r"\\?\C:\dir name\a%20b.mjs",
        "C:/dir name/a%20b.mjs",
    ] {
        assert_eq!(
            module_file_url(path, true).as_deref(),
            Some("file:///C:/dir%20name/a%2520b.mjs")
        );
    }
    assert_eq!(module_file_url("node:fs", true), None);
    assert_eq!(module_file_url("C:relative.mjs", true), None);
    assert_eq!(
        module_file_url(r"/a\b.mjs", false).as_deref(),
        Some("file:///a%5Cb.mjs")
    );
}
