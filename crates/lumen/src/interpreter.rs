//! Tree-walking interpreter: lexical environments, the prototype-based object model, and the
//! ECMAScript abstract operations (ToNumber/ToString/ToBoolean/ToPrimitive, equality, etc.).
//!
//! Control flow uses [`Abrupt`] threaded through `Result`: expressions can only ever raise
//! `Throw`, while statements additionally produce `Return`/`Break`/`Continue` completions.

mod arrays;
mod bindings;
pub(crate) mod buffers;
mod cached_call;
pub(crate) mod call_entry;
mod constructor_body;
mod deep_property;
mod element_access;
pub(crate) mod field_method;
mod fresh_call;
mod heap_graph;
mod this_binding;
pub(crate) use bindings::BindingLayout;
pub use bindings::VarMap;

use crate::ast::*;
use crate::value::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

/// `$262.agent` wiring. The main agent holds a broadcast sender per spawned agent plus the report
/// receiver; a spawned agent holds its broadcast receiver and a clone of the report sender.
pub struct AgentChannels {
    pub agent_broadcast_txs: Vec<std::sync::mpsc::Sender<(u64, usize)>>,
    pub report_rx: Option<std::sync::mpsc::Receiver<String>>,
    pub report_tx: std::sync::mpsc::Sender<String>,
    pub broadcast_rx: Option<std::sync::mpsc::Receiver<(u64, usize)>>,
}

/// An opaque reference to an existing shared block. Hosts can send this
/// between agents without exposing process-wide registry keys to JavaScript.
#[derive(Clone, Copy)]
pub struct SharedBufferHandle {
    id: u64,
    max_byte_length: usize,
    growable: bool,
}

/// Process-global backing store for SharedArrayBuffer memory, keyed by a unique id so it can be
/// shared across agent threads (each agent runs its own single-threaded `Interp`).
pub type SharedMem = Arc<Mutex<Vec<u8>>>;
pub fn shared_mem_registry() -> &'static Mutex<HashMap<u64, SharedMem>> {
    static R: OnceLock<Mutex<HashMap<u64, SharedMem>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Default::default()))
}
pub fn next_shared_id() -> u64 {
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(1, AtomicOrdering::SeqCst)
}
/// Allocate a fresh shared-memory block of `len` zero bytes; returns its global id.
pub fn alloc_shared_mem(len: usize) -> u64 {
    let id = next_shared_id();
    shared_mem_registry()
        .lock()
        .unwrap()
        .insert(id, Arc::new(Mutex::new(vec![0u8; len])));
    id
}
pub fn shared_mem_get(id: u64) -> Option<SharedMem> {
    shared_mem_registry().lock().unwrap().get(&id).cloned()
}
/// Milliseconds since a fixed process-global instant (for `$262.agent.monotonicNow`).
pub fn monotonic_now_ms() -> f64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    start.elapsed().as_secs_f64() * 1000.0
}

/// A futex-like wait table for `Atomics.wait`/`notify`, keyed by `(shared-memory id, byte index)`.
/// Each blocked waiter registers an individual wake handle so `notify` can wake an exact count.
/// The handle holds its place in the order of all wakes once it is woken.
pub type Waiter = Arc<(Mutex<Option<u64>>, Condvar)>;
fn wait_table() -> &'static Mutex<HashMap<(u64, usize), Vec<Waiter>>> {
    static T: OnceLock<Mutex<HashMap<(u64, usize), Vec<Waiter>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(Default::default()))
}
/// Add a waiter to the list for `(id, index)` without blocking. `Atomics.waitAsync` registers
/// synchronously, so a notify later in the same job sees it.
pub fn futex_register(id: u64, index: usize) -> Waiter {
    let waiter: Waiter = Arc::new((Mutex::new(None), Condvar::new()));
    wait_table()
        .lock()
        .unwrap()
        .entry((id, index))
        .or_default()
        .push(waiter.clone());
    waiter
}
/// Take a waiter back off the list. `false` when a notify already took it.
fn futex_unregister(waiter: &Waiter, id: u64, index: usize) -> bool {
    let mut table = wait_table().lock().unwrap();
    let Some(list) = table.get_mut(&(id, index)) else {
        return false;
    };
    let before = list.len();
    list.retain(|w| !Arc::ptr_eq(w, waiter));
    list.len() < before
}
/// A pending `Atomics.waitAsync`. Dropping it leaves the wait list, so a later notify does not
/// count a waiter whose agent is gone.
pub(crate) struct AsyncWait {
    pub(crate) promise: Value,
    pub(crate) waiter: Waiter,
    pub(crate) id: u64,
    pub(crate) index: usize,
    pub(crate) deadline: Option<std::time::Instant>,
}
/// How an `Atomics.waitAsync` ended. The order is the one the promises resolve in: notified waits
/// as they were notified, then the others as they ran out of time.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum AsyncWaitOutcome {
    Notified(u64),
    TimedOut(std::time::Instant),
}
impl AsyncWait {
    /// How the wait ended, or `None` while still waiting.
    pub(crate) fn outcome(&self, now: std::time::Instant) -> Option<AsyncWaitOutcome> {
        if let Some(order) = *self.waiter.0.lock().unwrap() {
            return Some(AsyncWaitOutcome::Notified(order));
        }
        let deadline = self.deadline.filter(|deadline| *deadline <= now)?;
        // Off the list already: another thread's notify is about to set the order.
        futex_unregister(&self.waiter, self.id, self.index)
            .then_some(AsyncWaitOutcome::TimedOut(deadline))
    }
}
impl Drop for AsyncWait {
    fn drop(&mut self) {
        futex_unregister(&self.waiter, self.id, self.index);
    }
}
/// Block on `(id, index)` until notified or `timeout` elapses. Returns `true` if notified (woken),
/// `false` if it timed out.
pub fn futex_wait(id: u64, index: usize, timeout: Option<std::time::Duration>) -> bool {
    let waiter = futex_register(id, index);
    futex_block(&waiter, id, index, timeout)
}
/// Block on an already-registered waiter.
pub fn futex_block(
    waiter: &Waiter,
    id: u64,
    index: usize,
    timeout: Option<std::time::Duration>,
) -> bool {
    let (lock, cvar) = &**waiter;
    let mut woken = lock.lock().unwrap();
    let result = match timeout {
        Some(dur) => {
            let deadline = std::time::Instant::now() + dur;
            loop {
                if woken.is_some() {
                    break true;
                }
                let now = std::time::Instant::now();
                if now >= deadline {
                    break false;
                }
                let (g, res) = cvar.wait_timeout(woken, deadline - now).unwrap();
                woken = g;
                if woken.is_some() {
                    break true;
                }
                if res.timed_out() {
                    break false;
                }
            }
        }
        None => loop {
            if woken.is_some() {
                break true;
            }
            woken = cvar.wait(woken).unwrap();
        },
    };
    // On timeout, remove ourselves from the table (a notify may have already pulled us out).
    if !result {
        futex_unregister(waiter, id, index);
    }
    result
}
/// Wake up to `max` (`<0` ⇒ all) waiters on `(id, index)`, returning how many were woken.
pub fn futex_notify(id: u64, index: usize, max: i64) -> u64 {
    static ORDER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let to_wake: Vec<Waiter> = {
        let mut t = wait_table().lock().unwrap();
        if let Some(v) = t.get_mut(&(id, index)) {
            let n = if max < 0 {
                v.len()
            } else {
                (max as usize).min(v.len())
            };
            v.drain(0..n).collect()
        } else {
            Vec::new()
        }
    };
    let count = to_wake.len() as u64;
    for w in to_wake {
        let (lock, cvar) = &*w;
        *lock.lock().unwrap() = Some(ORDER.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        cvar.notify_all();
    }
    count
}

pub type Env = Rc<RefCell<Scope>>;

mod frames;
pub use frames::FnFrame;
pub(crate) use frames::{CompiledFrame, CompiledFrameGuard, InlineFrame};

/// The JIT fast call's frame-buffer freelist (see `Interp::frame_pool`). A newtype so teardown
/// frees the raw buffers (their contents are already dropped whenever a buffer is pooled).
pub(crate) struct FramePool(pub(crate) Vec<std::ptr::NonNull<Value>>);

impl std::ops::Deref for FramePool {
    type Target = Vec<std::ptr::NonNull<Value>>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for FramePool {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
impl Drop for FramePool {
    fn drop(&mut self) {
        for p in self.0.drain(..) {
            unsafe {
                drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                    p.as_ptr() as *mut std::mem::MaybeUninit<Value>,
                    crate::jit::FRAME_BUF,
                )));
            }
        }
    }
}

/// Cached UTF-16 view of one string, keyed by `Rc<str>` identity (see `Interp::str_units`).
/// JS string semantics are code units but the engine stores UTF-8 `str`; without a cache every
/// `charCodeAt`/`[i]`/`.length` is O(len) (a full `is_ascii` scan or unit walk), which turns a
/// scanner loop — a JS parser reading a megabytes-long source one char at a time — into O(n²).
#[derive(Clone)]
pub(crate) enum StrUnits {
    /// Pure ASCII: unit `i` is byte `i` — index the `str` directly.
    Ascii,
    /// Share the original allocation without copying it into a second buffer.
    Units(Rc<Vec<u16>>),
}

/// The x64 code-unit stub reads this entry through the current interpreter.
/// Both owners pin the checked addresses independently of LRU eviction.
/// Holding the source also prevents in-place appends while this entry is live.
#[cfg(target_arch = "x86_64")]
#[repr(C)]
pub(crate) struct HotUnits {
    pub source: crate::lstr::LStr,
    pub data: *const u16,
    pub len: usize,
    units: Rc<Vec<u16>>,
}

/// Raw state of the last successful regex match, deferred for the legacy `RegExp.$1` statics.
/// `ctor` is the %RegExp% constructor the statics belong to (the realm active at match time).
#[derive(Clone)]
pub(crate) struct RegexpLastMatch {
    pub ctor: Gc,
    pub input: crate::lstr::LStr,
    pub text: Option<Rc<crate::regex::ReText>>,
    pub caps: Vec<Option<(usize, usize)>>,
    pub ngroups: usize,
    /// Dead-result regexp operations record only the whole match and defer capture extraction
    /// until a legacy `RegExp.$1`-style accessor actually observes it.
    pub lazy_captures: Option<(Rc<crate::regex::Regex>, usize)>,
}

/// A single repeated, capture-free RegExp split. The program and subject
/// are weak keys so a large source or compiled expression is never pinned.
#[derive(Default)]
pub(crate) struct RegexpSplit {
    pub program: std::rc::Weak<crate::regex::Regex>,
    pub text: std::rc::Weak<crate::regex::ReText>,
    pub pieces: Vec<Value>,
    pub last: Option<((usize, usize), usize)>,
}

/// A split or capture can produce the same short subject in a fresh allocation.
/// Compare those strings by value, but keep lookups constant-time on long inputs
/// (for example, a global exec loop over an entire source file).
pub(crate) struct RegexpSubject(crate::lstr::LStr);

impl RegexpSubject {
    const BY_VALUE_LIMIT: usize = 64;
}

impl PartialEq for RegexpSubject {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_ptr() == other.0.as_ptr()
            || (self.0.len() <= Self::BY_VALUE_LIMIT && self.0 == other.0)
    }
}

impl Eq for RegexpSubject {}

impl std::hash::Hash for RegexpSubject {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        if self.0.len() <= Self::BY_VALUE_LIMIT {
            self.0.hash(state);
        } else {
            self.0.as_ptr().hash(state);
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct RegexpDependencyCache {
    pub proto: usize,
    pub shape: u32,
    pub slots: [u32; 10],
}

impl Default for RegexpDependencyCache {
    fn default() -> Self {
        RegexpDependencyCache {
            proto: 0,
            shape: u32::MAX,
            slots: [u32::MAX; 10],
        }
    }
}

pub struct Scope {
    pub vars: VarMap,
    /// Fixed at construction while the scope is live. Cycle collection clears the link only
    /// after proving the scope unreachable; guarded name paths rely on a live child's chain
    /// retaining the same ancestor allocations.
    pub parent: Option<Env>,
    /// For a `with (obj)` block: identifier resolution checks `obj`'s properties before the parent.
    pub with_obj: Option<Value>,
    /// `true` when this scope or ANY ancestor is a `with` scope (propagated at construction).
    /// Compiled tiers refuse to run a body whose closure chain is under a `with`: the VM's
    /// free-name ops re-resolve at execution time, but a with-object binding can appear or
    /// vanish between the spec's reference resolution and the store (e.g. `x = (delete env.x,
    /// 0)`) — the tree-walker models that; the ops don't.
    pub under_with: bool,
    /// `true` if this is a *variable* environment (a function body scope, the global scope, or an
    /// `eval` scope) — the target for `var`/function hoisting. Block, `with`, and function *parameter*
    /// scopes are `false`, so a sloppy direct `eval` hoists its vars past them into the nearest
    /// enclosing variable environment (see EvalDeclarationInstantiation).
    pub var_boundary: bool,
    /// `true` for a `catch` clause's parameter environment. A sloppy direct `eval`'s
    /// EvalDeclarationInstantiation walk skips it, so `eval("var e")` inside `catch (e) { … }` is
    /// allowed (the web-compatibility carve-out for VariableStatements in catch blocks).
    pub catch_param: bool,
    /// Names declared *lexically* at this scope's own level (let/const/using/class). A function
    /// body scope holds both hoisted vars and body-level lexicals; a sloppy direct eval's
    /// var/lexical conflict check needs to tell them apart.
    pub lexical_names: ScopeNames,
}

impl Drop for Scope {
    fn drop(&mut self) {
        let mut next = self.parent.take();
        while let Some(env) = next {
            match Rc::try_unwrap(env) {
                Ok(cell) => {
                    let mut scope = cell.into_inner();
                    next = scope.parent.take();
                }
                Err(_) => break,
            }
        }
    }
}

/// Lexical-name bookkeeping is only populated by direct eval, but every call allocates a scope.
/// Keep the common empty case to one nullable pointer and materialize the Vec on first use.
#[derive(Default)]
#[repr(transparent)]
#[allow(
    clippy::box_collection,
    reason = "Keep empty scope names pointer-sized"
)]
pub struct ScopeNames(Option<Box<Vec<String>>>);

impl ScopeNames {
    pub fn push(&mut self, name: String) {
        self.0.get_or_insert_with(Default::default).push(name);
    }

    pub fn iter(&self) -> std::slice::Iter<'_, String> {
        self.0.as_deref().map_or(&[][..], Vec::as_slice).iter()
    }
}

#[derive(Clone)]
pub struct Binding {
    pub value: Value,
    pub mutable: bool,
    /// `false` while a `let`/`const` is in its temporal dead zone.
    pub initialized: bool,
    /// A live module import: reads/writes redirect to `(exporter scope, local name)`.
    /// Keep this uncommon payload out of every local slot. The box owns
    /// exactly one environment edge per binding for the cycle collector.
    pub import_ref: Option<Box<(Env, Rc<str>)>>,
    /// `true` for a `var`/function binding created by a sloppy `eval` (CreateMutableBinding with
    /// `deletable` set): `delete <name>` may remove it, unlike ordinary declarations.
    pub deletable: bool,
    /// For an *immutable* binding (`mutable == false`): whether it was created strict. A `const`
    /// (CreateImmutableBinding(_, true)) always throws on reassignment; a named function
    /// expression's own name (CreateImmutableBinding(_, false)) is a silent no-op in sloppy code
    /// and throws only under strict mode. Irrelevant when `mutable` is true.
    pub strict_immutable: bool,
    /// A lexical slot, as distinct from var declarations and ordinary parameters.
    /// Host plans may only batch updates to directly owned lexical slots.
    pub lexical: bool,
}

impl Binding {
    pub(crate) fn lexical(value: Value, mutable: bool, initialized: bool) -> Binding {
        Binding {
            lexical: true,
            ..Self::data(value, mutable, initialized)
        }
    }

    pub(crate) fn data(value: Value, mutable: bool, initialized: bool) -> Binding {
        Binding {
            value,
            mutable,
            initialized,
            import_ref: None,
            deletable: false,
            // An immutable binding created through this helper (const/TDZ) is strict by default.
            strict_immutable: !mutable,
            lexical: false,
        }
    }
}

pub(crate) struct CoroutineSymbols {
    symbols: Rc<RefCell<HashMap<String, Rc<crate::value::SymbolData>>>>,
}

impl CoroutineSymbols {
    pub(crate) fn capture() -> Self {
        Self {
            symbols: SYM_FOR.with(|r| r.borrow().clone()),
        }
    }

    pub(crate) fn replace(self) -> Self {
        Self {
            symbols: SYM_FOR.with(|r| r.replace(self.symbols)),
        }
    }
}

/// Break cycles between a completed activation and its private closures.
/// Return true if a later attempt could release additional owners.
/// Each counted binding is the sole owner of its function, which in turn
/// exclusively owns its callable. Thus each accounts for one distinct
/// reference back to this environment. Any other reference (including
/// a returned closure, a child scope, or a suspended call) keeps it live.
fn release_local_closures(env: &Env, retry: bool) -> bool {
    let owners = Rc::strong_count(env);
    if owners == 1 {
        return false;
    }
    let Ok(mut scope) = env.try_borrow_mut() else {
        return false;
    };
    let mut private = 0;
    for binding in scope.vars.resident_values() {
        let Value::Obj(object) = &binding.value else {
            continue;
        };
        if Rc::strong_count(object) != 1 {
            continue;
        }
        let Ok(object) = object.try_borrow() else {
            continue;
        };
        if let Callable::User(user) = &object.call {
            if Rc::strong_count(user) == 1 && Rc::ptr_eq(&user.env, env) {
                private += 1;
            }
        } else if retry && matches!(object.call, Callable::None) {
            // A private callback holder can own another back edge. Only
            // follow one level of uniquely owned, already stored properties.
            // Shared functions and containers remain for the cycle collector.
            object.props.visit_local_objects(|child| {
                if Rc::strong_count(child) != 1 {
                    return;
                }
                let Ok(child) = child.try_borrow() else {
                    return;
                };
                if let Callable::User(user) = &child.call {
                    if Rc::strong_count(user) == 1 && Rc::ptr_eq(&user.env, env) {
                        private += 1;
                    }
                }
            });
        }
    }
    if private + 1 == owners {
        scope.vars.clear();
        return false;
    }
    private != 0
}

impl Interp {
    /// A returned object can temporarily keep some of the activation's
    /// closures live. Retry once after other calls have released their results.
    /// Weak candidates never keep values alive. Visit in return order.
    pub(crate) fn finish_activation(&mut self, env: &Env) {
        if !release_local_closures(env, false) {
            return;
        }
        let pending = &mut self.gc_scratch.pending_activations;
        if pending.len() >= 128 {
            for weak in pending.drain(..) {
                if let Some(scope) = weak.upgrade() {
                    release_local_closures(&scope, true);
                }
            }
        }
        pending.push(Rc::downgrade(env));
    }
}

fn register_scope(e: &Env) {
    crate::value::with_scope_registry(|r| {
        let mut reg = r.borrow_mut();
        // Activations usually die in stack order. Release their weak handles while
        // the allocations are still hot, so subsequent calls can reuse the storage.
        // Escaping closures can leave holes below a live entry; gc_check handles those.
        while reg.last().is_some_and(|w| w.strong_count() == 0) {
            reg.pop();
        }
        reg.push(Rc::downgrade(e));
    });
}

/// Registered scope entries (live + not-yet-purged dead weaks) in the active heap.
fn scope_registry_len() -> usize {
    crate::value::with_scope_registry(|r| r.borrow().len())
}

/// Purge dead weak entries, returning the live count. A dead `Weak` still pins its `RcBox`
/// allocation, so an interpreter that churns through scopes without allocating many objects
/// (which is what arms the main GC) must prune on scope volume too — see `gc_check`.
fn scope_registry_prune() -> usize {
    crate::value::with_scope_registry(|r| {
        let mut reg = r.borrow_mut();
        reg.retain(|w| w.strong_count() > 0);
        reg.len()
    })
}

/// The live scopes in the active heap (purging dead weak entries as it goes).
fn scope_snapshot_into(live: &mut Vec<Env>) {
    live.clear();
    crate::value::with_scope_registry(|r| {
        let mut reg = r.borrow_mut();
        live.reserve(reg.len());
        reg.retain(|w| match w.upgrade() {
            Some(e) => {
                live.push(e);
                true
            }
            None => false,
        });
    })
}

pub fn new_scope(parent: Option<Env>) -> Env {
    let under_with = parent.as_ref().is_some_and(|p| p.borrow().under_with);
    let e = Rc::new(RefCell::new(Scope {
        vars: Default::default(),
        parent,
        with_obj: None,
        under_with,
        var_boundary: false,
        catch_param: false,
        lexical_names: ScopeNames::default(),
    }));
    register_scope(&e);
    e
}

/// A *variable* environment: the hoisting target for `var`/function declarations (function body,
/// global, or `eval` scope). See [`Scope::var_boundary`].
pub fn new_var_scope(parent: Option<Env>) -> Env {
    new_var_scope_with_capacity(parent, 0)
}

pub(crate) fn new_var_scope_with_capacity(parent: Option<Env>, capacity: usize) -> Env {
    new_var_scope_with_bindings(parent, VarMap::with_capacity(capacity))
}

pub(crate) fn new_var_scope_with_bindings(parent: Option<Env>, vars: VarMap) -> Env {
    let under_with = parent.as_ref().is_some_and(|p| p.borrow().under_with);
    let e = Rc::new(RefCell::new(Scope {
        vars,
        parent,
        with_obj: None,
        under_with,
        var_boundary: true,
        catch_param: false,
        lexical_names: ScopeNames::default(),
    }));
    register_scope(&e);
    e
}

/// A `catch (e)` parameter environment: like a block scope, but flagged so a sloppy direct `eval`'s
/// var-hoisting walk skips it (see [`Scope::catch_param`]).
pub fn new_catch_scope(parent: Env) -> Env {
    let under_with = parent.borrow().under_with;
    let e = Rc::new(RefCell::new(Scope {
        vars: Default::default(),
        parent: Some(parent),
        with_obj: None,
        under_with,
        var_boundary: false,
        catch_param: true,
        lexical_names: ScopeNames::default(),
    }));
    register_scope(&e);
    e
}

/// A `with (obj)` environment: identifier lookups consult `obj` before the enclosing scope.
pub fn new_with_scope(parent: Env, obj: Value) -> Env {
    let e = Rc::new(RefCell::new(Scope {
        vars: Default::default(),
        parent: Some(parent),
        with_obj: Some(obj),
        under_with: true,
        var_boundary: false,
        catch_param: false,
        lexical_names: ScopeNames::default(),
    }));
    register_scope(&e);
    e
}

/// Walk up from `env` to the nearest variable environment (function body, global, or `eval` scope) —
/// the scope a `var`/function declaration hoists into. Falls back to the outermost scope.
pub fn nearest_var_env(env: &Env) -> Env {
    let mut cur = env.clone();
    loop {
        if cur.borrow().var_boundary {
            return cur;
        }
        let parent = cur.borrow().parent.clone();
        match parent {
            Some(p) => cur = p,
            None => return cur,
        }
    }
}

thread_local! {
    // RegExp runs on the JS thread without an interpreter reference.
    static DEADLINE: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
}

pub(crate) fn deadline_elapsed() -> bool {
    DEADLINE
        .get()
        .is_some_and(|end| std::time::Instant::now() >= end)
}

/// Fallback interrupt flag when no external interrupt source is attached.
static NO_INTERRUPT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A non-local completion. Expressions only raise `Throw`; the rest flow out of statements.
pub enum Abrupt {
    Throw(Value),
    Return(Value),
    /// Break/Continue carry the completion value threaded so far by the enclosing statement list
    /// (`Value::Empty` when none), per the spec's UpdateEmpty bookkeeping.
    Break(Option<String>, Value),
    Continue(Option<String>, Value),
    /// Uncatchable host termination (e.g. `Worker.terminate()`): bypasses all `try`/`catch`/
    /// `finally` and `using` handlers.
    Terminate,
}

pub type Completion = Result<Value, Abrupt>;

/// UpdateEmpty: replace an EMPTY statement-completion value with `undefined`.
pub(crate) fn update_empty(v: Value) -> Value {
    match v {
        Value::Empty => Value::Undefined,
        other => other,
    }
}

/// UpdateEmpty for an abrupt completion: fill an empty break/continue value with `v`.
pub(crate) fn update_abrupt_empty(a: Abrupt, v: Value) -> Abrupt {
    match a {
        Abrupt::Break(l, Value::Empty) => Abrupt::Break(l, v),
        Abrupt::Continue(l, Value::Empty) => Abrupt::Continue(l, v),
        other => other,
    }
}

thread_local! {
    /// The GlobalSymbolRegistry (`Symbol.for`): shared by every realm (incl. ShadowRealms).
    static SYM_FOR: RefCell<Rc<RefCell<HashMap<String, Rc<crate::value::SymbolData>>>>> =
        RefCell::new(Rc::new(RefCell::new(HashMap::new())));
}

fn with_symbols<T>(
    f: impl FnOnce(&RefCell<HashMap<String, Rc<crate::value::SymbolData>>>) -> T,
) -> T {
    let registry = SYM_FOR.with(|m| m.borrow().clone());
    f(&registry)
}

/// Reset the `Symbol.for` registry (a fresh Engine starts a fresh agent, but ShadowRealms and
/// synthesized realms inside one engine keep sharing it).
pub(crate) fn sym_for_reset() {
    with_symbols(|m| m.borrow_mut().clear());
}

/// Look up a `Symbol.for` registry entry.
pub(crate) fn sym_for_get(key: &str) -> Option<Rc<crate::value::SymbolData>> {
    with_symbols(|m| m.borrow().get(key).cloned())
}

/// Register a `Symbol.for` symbol.
pub(crate) fn sym_for_insert(key: String, sym: Rc<crate::value::SymbolData>) {
    with_symbols(|m| {
        m.borrow_mut().insert(key, sym);
    });
}

/// Whether `sym` is a registered `Symbol.for` symbol (Symbol.keyFor's check).
pub(crate) fn sym_for_contains(sym: &Rc<crate::value::SymbolData>) -> bool {
    with_symbols(|m| m.borrow().values().any(|r| Rc::ptr_eq(r, sym)))
}

/// The registry key of a registered symbol, if any.
pub(crate) fn sym_for_key_of(sym: &Rc<crate::value::SymbolData>) -> Option<String> {
    with_symbols(|m| {
        m.borrow()
            .iter()
            .find(|(_, r)| Rc::ptr_eq(r, sym))
            .map(|(k, _)| k.clone())
    })
}

/// Extract the thrown value from an abrupt completion (non-throw completions surface as undefined).
pub fn abrupt_value(a: Abrupt) -> Value {
    match a {
        Abrupt::Throw(v) => v,
        _ => Value::Undefined,
    }
}

/// How [`Interp::bind_pattern`] should bind the identifiers it reaches.
#[derive(Clone, Copy)]
pub enum BindMode {
    /// `var` — assign to the (already-hoisted) function-scoped binding.
    Var,
    /// `let`/`const` — create a fresh lexical binding (`true` = const).
    Lexical(bool),
}

/// Top-level lexically-declared names of a block body (`let`/`const`/`class`) — used by Annex B.3.3
/// to decide whether a synthesized block-function var binding would conflict.
fn block_lexical_names(stmts: &[Stmt]) -> Vec<String> {
    let mut out = Vec::new();
    for s in stmts {
        match s {
            Stmt::VarDecl { kind, decls } if !matches!(kind, DeclKind::Var) => {
                for (pat, _) in decls {
                    pattern_idents(pat, &mut out);
                }
            }
            Stmt::ClassDecl(class) => {
                if let Some(n) = &class.name {
                    out.push(n.clone());
                }
            }
            _ => {}
        }
    }
    out
}

/// BoundNames of a formal parameter list.
pub(crate) fn param_bound_names(params: &[Param]) -> Vec<String> {
    let mut out = Vec::new();
    for p in params {
        pattern_idents(&p.pattern, &mut out);
    }
    out
}

/// Push `added` names onto the Annex B blocked list (dedup'd); returns how many were pushed so
/// the caller can truncate back when leaving the scope.
fn push_blocked(blocked: &mut Vec<String>, added: Vec<String>) -> usize {
    let mut pushed = 0;
    for x in added {
        if !blocked.iter().any(|b| b == &x) {
            blocked.push(x);
            pushed += 1;
        }
    }
    pushed
}

/// Unwrap an `export <decl>` / `export default <decl>` to the declaration it wraps (so the hoisting
/// and lexical-declaration passes treat them like ordinary declarations).
pub fn unwrap_export(stmt: &Stmt) -> &Stmt {
    match stmt {
        Stmt::ExportDecl(inner) | Stmt::ExportDefault(inner) => inner,
        other => other,
    }
}

/// Collect every identifier bound by a pattern (for `var` hoisting and TDZ pre-declaration).
pub fn pattern_idents(pat: &Pattern, out: &mut Vec<String>) {
    match pat {
        Pattern::Ident(n) => out.push(n.clone()),
        Pattern::Array(elems) => {
            for e in elems {
                match e {
                    ArrayPatElem::Hole => {}
                    ArrayPatElem::Elem { pattern, .. } => pattern_idents(pattern, out),
                    ArrayPatElem::Rest(p) => pattern_idents(p, out),
                }
            }
        }
        Pattern::Object(o) => {
            for p in &o.props {
                pattern_idents(&p.value, out);
            }
            if let Some(r) = &o.rest {
                out.push(r.clone());
            }
        }
        Pattern::Member(_) => {}
    }
}

/// Whether a formal parameter list "contains an expression" (ECMAScript ContainsExpression): a
/// default initializer or a destructuring pattern with a default/computed key. When true, the callee
/// gets a separate parameter Environment Record distinct from the body's variable environment, so a
/// direct `eval` in a parameter default cannot leak bindings into the body (and `arguments`/params
/// live in a scope the body's `var` hoisting sits below).
pub fn params_have_expr(params: &[Param]) -> bool {
    params
        .iter()
        .any(|p| p.default.is_some() || pattern_has_expr(&p.pattern))
}

fn pattern_has_expr(pat: &Pattern) -> bool {
    match pat {
        Pattern::Ident(_) | Pattern::Member(_) => false,
        Pattern::Array(elems) => elems.iter().any(|e| match e {
            ArrayPatElem::Hole => false,
            ArrayPatElem::Elem { pattern, default } => {
                default.is_some() || pattern_has_expr(pattern)
            }
            ArrayPatElem::Rest(p) => pattern_has_expr(p),
        }),
        Pattern::Object(o) => o.props.iter().any(|p| {
            p.default.is_some()
                || matches!(p.key, PropKey::Computed(_))
                || pattern_has_expr(&p.value)
        }),
    }
}

/// Keep the site's name alive while its address is a cache key. A compiled
/// function can be dropped before the next lookup, allowing an unrelated
/// property name to reuse its allocation and match the same receiver shape.
#[derive(Clone)]
struct StubEntry {
    name: Rc<str>,
    st: crate::bytecode::IcState,
}

/// Stub-cache capacity (power of two).
const STUB_CACHE_SIZE: usize = 4096;

/// The table index for a (receiver shape, name pointer) pair. The name pointer's low bits are
/// alignment zeros; shift them off before mixing so they contribute entropy.
#[inline(always)]
fn stub_slot(shape: u32, name: &str) -> usize {
    let n = name.as_ptr() as usize >> 3;
    (shape as usize ^ n ^ (n >> 7)) & (STUB_CACHE_SIZE - 1)
}

/// Runtime-probed byte offsets from an `Interp`'s base address to the fields the asm call
/// thunk touches (see the asm-call-frames arc). `Interp` is not `repr(C)`, so nothing here is
/// compile-time stable — every offset is measured against a live instance, and `valid` fails
/// closed. Vec word offsets (`ptr`/`len`/`cap` order) are probed per instantiation, same as
/// [`crate::value::JitLayout`]'s.
#[derive(Clone, Copy, Default)]
#[allow(dead_code)] // consumed incrementally as the asm thunk lands
pub(crate) struct InterpLayout {
    /// Copied to background compilation jobs along with the measured offsets.
    pub interruptible: bool,
    #[cfg(target_arch = "x86_64")]
    pub latin1_units: usize,
    #[cfg(target_arch = "x86_64")]
    pub hot_units: usize,
    pub depth: usize,
    pub gc_tick: usize,
    pub gc_next: usize,
    pub cur_coro: usize,
    pub constructing: usize,
    pub new_target: usize,
    pub pending_tail: usize,
    /// `fn_frames` Vec base, plus its ptr/len/cap word offsets within the Vec header.
    pub fn_frames: usize,
    pub fnf_ptr_word: usize,
    pub fnf_len_word: usize,
    pub fnf_cap_word: usize,
    /// `frame_pool` (Vec<NonNull<Value>>) base + its word offsets.
    pub frame_pool: usize,
    pub fp_ptr_word: usize,
    pub fp_len_word: usize,
    pub fp_cap_word: usize,
    /// `string_proto` (a `Gc` = one stored `Rc` pointer): the GetMethod template resolves
    /// string-primitive receivers against the ACTIVE realm's String.prototype through this.
    pub string_proto: usize,
    /// Canonical Function.prototype, used to validate the ordinary `instanceof` fast path.
    pub function_proto: usize,
    pub valid: bool,
}

/// Probe the ptr/len/cap word order of a `Vec<T>` header holding at least one element whose
/// data pointer and length are known. Returns (ptr_word, len_word, cap_word) or None.
fn probe_vec_words<T>(v: &Vec<T>, len: usize, cap: usize) -> Option<(usize, usize, usize)> {
    let data = v.as_ptr() as usize;
    let words: [usize; 3] = unsafe { std::mem::transmute_copy::<Vec<T>, [usize; 3]>(v) };
    let mut ptr_w = None;
    let mut len_w = None;
    let mut cap_w = None;
    for (k, w) in words.iter().enumerate() {
        if *w == data && ptr_w.is_none() {
            ptr_w = Some(k * 8);
        } else if *w == len && len_w.is_none() {
            len_w = Some(k * 8);
        } else if *w == cap && cap_w.is_none() {
            cap_w = Some(k * 8);
        }
    }
    Some((ptr_w?, len_w?, cap_w?))
}

pub(crate) fn interp_layout(i: &mut Interp) -> InterpLayout {
    let base = i as *mut Interp as usize;
    let off = |p: usize| p - base;
    // Distinguishable len/cap for the Vec probes: len 3, cap ≥ 4 and != 3.
    let saved_frames = std::mem::take(&mut i.fn_frames);
    i.fn_frames = Vec::with_capacity(7);
    for k in 0..3 {
        i.fn_frames.push(FnFrame {
            inline: std::ptr::null(),
            fn_ptr: 0x1000 + k,
            coro: 0,
            strict: false,
            extra: None,
        });
    }
    let fnf = probe_vec_words(&i.fn_frames, 3, i.fn_frames.capacity());
    i.fn_frames = saved_frames;
    let saved_pool = std::mem::replace(&mut i.frame_pool.0, Vec::with_capacity(7));
    for _ in 0..3 {
        i.frame_pool
            .0
            .push(std::ptr::NonNull::new(0x2000 as *mut Value).unwrap());
    }
    let fp = probe_vec_words(&i.frame_pool.0, 3, i.frame_pool.0.capacity());
    i.frame_pool.0.clear();
    i.frame_pool.0 = saved_pool;
    let (Some(fnf), Some(fp)) = (fnf, fp) else {
        return InterpLayout {
            interruptible: i.execution_control.is_some(),
            ..Default::default()
        };
    };
    // Pin the buffers in the interpreter. Native code must not embed a pointer
    // to the compiling thread's TLS, especially across coroutine handoffs.
    #[cfg(target_arch = "x86_64")]
    i.jit_latin1_units
        .get_or_insert_with(|| Box::new(std::array::from_fn(|n| crate::jstr::unit_lstr(n as u16))));
    InterpLayout {
        interruptible: i.execution_control.is_some(),
        #[cfg(target_arch = "x86_64")]
        latin1_units: off(&i.jit_latin1_units as *const _ as usize),
        #[cfg(target_arch = "x86_64")]
        hot_units: off(&i.hot_units as *const _ as usize),
        depth: off(&i.depth as *const _ as usize),
        gc_tick: off(&i.gc_tick as *const _ as usize),
        gc_next: off(&i.gc_next as *const _ as usize),
        cur_coro: off(&i.cur_coro as *const _ as usize),
        constructing: off(&i.constructing as *const _ as usize),
        new_target: off(&i.new_target as *const _ as usize),
        pending_tail: off(&i.pending_tail as *const _ as usize),
        fn_frames: off(&i.fn_frames as *const _ as usize),
        fnf_ptr_word: fnf.0,
        fnf_len_word: fnf.1,
        fnf_cap_word: fnf.2,
        frame_pool: off(&i.frame_pool as *const _ as usize),
        fp_ptr_word: fp.0,
        fp_len_word: fp.1,
        fp_cap_word: fp.2,
        string_proto: off(&i.string_proto as *const _ as usize),
        function_proto: off(&i.function_proto as *const _ as usize),
        valid: true,
    }
}

struct ConstructIc {
    call: crate::bytecode::CallIc,
    pin: std::rc::Weak<RefCell<crate::value::Object>>,
    /// Shape and own-entry slot of the constructor's `prototype` data property. The slot's
    /// value is deliberately read live on every `new`, so `F.prototype = other` remains visible
    /// without invalidation; the shape guard only removes the repeated string-map lookup.
    prototype_shape: u32,
    prototype_slot: u32,
    /// The constructor's immutable chunk has the exact Prototype.js
    /// `this.initialize.apply(this, arguments)` forwarding body.
    arguments_apply_forwarder: bool,
    /// The callee is a base class with no observable instance setup before its body.
    empty_base_class: bool,
}

#[derive(Default)]
struct GcScratch {
    pending_activations: Vec<std::rc::Weak<RefCell<Scope>>>,
    live: Vec<Gc>,
    scopes: Vec<Env>,
    sidx: crate::fasthash::FastMap<usize, usize>,
    s_internal: Vec<u32>,
    s_mark: Vec<bool>,
    stack: Vec<Gc>,
    sstack: Vec<Env>,
}

impl GcScratch {
    fn clear(&mut self) {
        self.live.clear();
        self.scopes.clear();
        self.sidx.clear();
        self.s_internal.clear();
        self.s_mark.clear();
        self.stack.clear();
        self.sstack.clear();
        self.pending_activations.clear();
    }
}

// Only suspended callers keep frames alive. Weak links avoid retaining an
// entire chain of completed async functions or JS objects.
struct AsyncFrame {
    name: String,
    parent: std::rc::Weak<AsyncFrame>,
}

#[cfg(feature = "embed")]
type SampleHook = Box<dyn Fn(&Interp) + Send + Sync>;

pub struct Interp {
    #[cfg(feature = "embed")]
    pub(crate) sample_hook: Option<SampleHook>,
    #[cfg(feature = "embed")]
    pub(crate) sample_tick: u8,
    pub(crate) execution_control: Option<crate::execution::ExecutionControl>,
    pub(crate) execution_tick: u32,
    active_async: Option<Rc<AsyncFrame>>,
    resumed_async: Option<Rc<AsyncFrame>>,
    parked_async: crate::fasthash::FastMap<usize, Rc<AsyncFrame>>,
    #[cfg(feature = "embed")]
    pub(crate) native_properties:
        crate::fasthash::FastMap<&'static str, Rc<crate::native::properties::Site>>,
    pub(crate) linked_program: Option<Box<crate::snapshot::aot::LinkedProgram>>,
    pub(crate) global: Gc,
    pub(crate) global_env: Env,
    pub(crate) object_proto: Gc,
    pub(crate) function_proto: Gc,
    pub(crate) array_proto: Gc,
    pub(crate) string_proto: Gc,
    pub(crate) number_proto: Gc,
    pub(crate) boolean_proto: Gc,
    pub(crate) symbol_proto: Gc,
    pub(crate) error_protos: PrototypeMap,
    /// Monotonic id source + registry for live symbols (so a symbol used as a property key can be
    /// recovered for `Object.getOwnPropertySymbols`). `sym_for` backs the `Symbol.for` registry.
    pub(crate) sym_counter: u64,
    pub(crate) sym_registry: crate::fasthash::FastMap<u64, Rc<SymbolData>>,

    pub(crate) console: Vec<String>,
    /// Current strict-mode flag (pushed/popped around function bodies).
    pub(crate) strict: bool,
    /// Execution tier (env `LUMEN_TIER`, CLI `--tier`, [`Engine::set_tier`]). `Jit` is the
    /// default; `Interp` is the reference tree-walker, opt-in via `LUMEN_TIER=interp`.
    pub(crate) tier: crate::bytecode::Tier,
    /// Calls before an eligible function tier-ups to bytecode (env `LUMEN_TIER_THRESHOLD`).
    pub(crate) tier_threshold: u32,
    pub(crate) compile_cache: Option<crate::compile_cache::CompileCache>,
    /// Recycled (slots, operand stack) buffers for bytecode-VM activations, so a hot call tree
    /// doesn't allocate two `Vec`s per call (see `bytecode::run`).
    pub(crate) vm_pool: Vec<(Vec<Value>, Vec<Value>)>,
    /// Megamorphic stub cache: a global open-addressed table keyed by (receiver shape, site name
    /// pointer) holding the last derived [`crate::bytecode::IcState`] for that pair. Probed when
    /// both of a site's ways miss, so a site rotating through more receiver shapes than it has
    /// ways (constraint hierarchies, visitor patterns) still resolves by shape compares instead
    /// of re-walking the chain with hashed key lookups. Entries are validated by the same live
    /// shape probe as the per-site ways, so stale entries are misses, never wrong hits — the
    /// table needs no invalidation.
    stub_cache: RefCell<Vec<Option<StubEntry>>>,
    // Overflow for shared initialization sites with many distinct prototypes.
    // Own the name so recycled chunk addresses cannot alias a different key.
    creation_cache: Vec<Option<(Rc<str>, crate::bytecode::IcState)>>,
    /// Freelist of fixed-size raw frame buffers ([`crate::jit::FRAME_BUF`] `Value`s each) for the
    /// JIT fast call's slots + operand stack — a pop and pointer math per call instead of `Vec`
    /// bookkeeping. Buffers hold no live values while pooled.
    pub(crate) frame_pool: FramePool,
    /// Prototype pins for property-*creation* inline caches (see
    /// [`crate::bytecode::IC_CREATE`]), keyed by prototype identity. Creation states rotate
    /// through a site's normal polymorphic ways, so tying a pin to a physical cache cell would
    /// break when `ic_insert` demotes that state. The Weak prevents allocator ABA while any
    /// cached state compares the encoded raw prototype address.
    pub(crate) creation_pins:
        crate::fasthash::FastMap<usize, std::rc::Weak<RefCell<crate::value::Object>>>,
    /// Strong pins for every global scope a call cache has ever recorded (see
    /// [`crate::bytecode::CallIc::global_env`]): the cached same-realm proof compares the scope
    /// address raw, so those addresses must never be recycled. GC empties unreachable scopes,
    /// retaining only their identity allocation until this interpreter is dropped.
    pub(crate) global_env_pins: Vec<Env>,
    /// The coroutine body currently executing through this interpreter (0 = the main driver);
    /// stamps `FnFrame::coro` so a dead worker's frames can be evicted precisely.
    pub(crate) cur_coro: u32,
    /// The JIT's helper function table, built once (a stable address the machine code indexes
    /// through x21) instead of re-materialized on every call.
    pub(crate) jit_helpers: [usize; crate::jit::N_HELPERS],
    /// Non-null after the x64 layout probe. Each entry owns one immutable string.
    #[cfg(target_arch = "x86_64")]
    jit_latin1_units: Option<Box<[crate::lstr::LStr; 256]>>,
    #[cfg(target_arch = "x86_64")]
    hot_units: Option<Box<HotUnits>>,
    /// Object-graph byte offsets the JIT's inline property-cache templates bake in (measured once;
    /// see [`crate::value::jit_layout`]). Lazily computed on first JIT compile.
    pub(crate) jit_layout: std::cell::OnceCell<crate::value::JitLayout>,
    /// Runtime-probed `Interp` field offsets for the asm call thunk (see [`InterpLayout`]).
    /// Filled by [`Interp::interp_layout_init`] on first JIT compile, like `jit_layout`.
    pub(crate) interp_layout: std::cell::Cell<InterpLayout>,
    /// Realm-wide proof that no Proxy has been created. Raw prototype-chain walks read it live;
    /// side-table exotics are guarded per receiver by `Object::ic_plain`.
    pub(crate) inline_ic_safe: std::cell::Cell<bool>,
    /// Recently indexed strings' UTF-16 views, keyed by string identity (the held `Rc` pins the
    /// pointer) — see [`StrUnits`]. Small LRU: the hot case is one big source string being
    /// scanned a unit at a time.
    pub(crate) str_units: Vec<(crate::lstr::LStr, StrUnits)>,
    pub(crate) regexp_captures: crate::builtins::capture_cache::CaptureCache,
    pub(crate) regexp_result_layout: std::cell::OnceCell<(u32, [Rc<str>; 3])>,
    pub(crate) regexp_spans: crate::bytecode::regexp_loop::SpanCache,
    /// The key owns the subject so long-string pointers remain valid until eviction.
    pub(crate) re_texts: crate::fasthash::FastMap<(RegexpSubject, bool), Rc<crate::regex::ReText>>,
    pub(crate) generator_chunks:
        crate::fasthash::FastMap<usize, (Rc<Function>, Option<Rc<crate::bytecode::Chunk>>)>,
    /// Sum of source byte lengths, counting each cached Unicode mode separately.
    re_text_source_bytes: usize,
    /// Shape-validated entry slots for the ten RegExp prototype dependencies checked by
    /// dead-result specializations. Values/accessors remain live-checked on every operation.
    pub(crate) regexp_dependency_cache: std::cell::Cell<RegexpDependencyCache>,
    /// The last successful `exec` match, kept raw for the legacy `RegExp.$1`-style statics:
    /// the 14 strings materialize into the constructor's hidden props only when an accessor
    /// actually reads them (see `builtins::flush_regexp_legacy`), not on every match.
    pub(crate) regexp_last: Option<RegexpLastMatch>,
    pub(crate) regexp_split: RegexpSplit,
    /// Live interpreter recursion depth (expression eval + calls). Bounded by [`MAX_EVAL_DEPTH`]
    /// so runaway recursion throws a RangeError instead of overflowing the native stack.
    pub(crate) depth: u32,
    /// Zero on ordinary engines. Each worker stack records its own native guard.
    pub(crate) worker_stack_floor: usize,
    /// Per-class metadata (instance fields + whether the class extends another), keyed by the
    /// constructor object's pointer (`Rc::as_ptr(..) as usize`). Lets `construct`/`super` run field
    /// initializers without attaching engine data to the `Object` itself.
    pub(crate) class_info: crate::fasthash::FastMap<usize, ClassInfo>,
    /// The global `eval` function object, so a *direct* eval call (`eval(src)` by that name) can be
    /// distinguished from an indirect one and run in the caller's scope.
    pub(crate) eval_fn: Option<Gc>,
    /// Object pointers of every function tagged `__eval_realm` (each realm's `eval`): the
    /// pre-filter `call_dispatch` checks before the property lookup, so ordinary calls skip it.
    pub(crate) eval_realm_fns: crate::fasthash::FastSet<usize>,
    /// The "no-elements-on-array-protos" protector: `(epoch, clean)` — while `epoch` matches the
    /// live [`crate::value::proto_epoch`], `clean` says the canonical `Array.prototype` →
    /// `Object.prototype` chain has no canonical-index own keys, no exotic hops, and terminates
    /// at `Object.prototype`. The dense `push` fast path needs this proof: an indexed accessor
    /// on the chain must intercept the append (OrdinarySet), so the fast path stands down when
    /// the proof lapses. Every defineProperty / proto swap / structural change to a marked
    /// prototype bumps the epoch, forcing a re-verify.
    pub(crate) elems_protector: std::cell::Cell<(u32, bool)>,
    /// Per-CONSTRUCTOR construct cache (`new F(...)` — keyed by callee identity, since a
    /// constructor's derived state doesn't vary per site): the same raw pointers a [`CallIc`]
    /// caches, validated by the same epoch. The `Weak` pins the callee's address against
    /// recycling (ABA), exactly like `Chunk::call_pins`.
    construct_ics: crate::fasthash::FastMap<usize, ConstructIc>,
    /// Small final named-map sizes learned from successful ordinary construction, keyed and
    /// weak-pinned by constructor identity. Unlike `construct_ics`, this also covers constructors
    /// that need an activation (notably Prototype-style `initialize.apply(this, arguments)`
    /// wrappers), so their fresh instances can reserve enough slots for creation-IC appends.
    pub(crate) construct_capacity_hints:
        crate::fasthash::FastMap<usize, (std::rc::Weak<RefCell<crate::value::Object>>, u8)>,
    /// `Symbol.iterator`, cached so the iterator protocol can look up `obj[@@iterator]` cheaply.
    pub(crate) iterator_sym: Option<Rc<SymbolData>>,
    /// Well-known symbols, minted once per Interp — additional realms (`$262.createRealm()`) reuse
    /// them so `@@iterator` etc. have the same identity cross-realm, as the spec requires.
    /// Well-known symbol descriptors and their internal property-map keys. The key is formatted
    /// once when the symbol is minted; protocol dispatch clones this `Rc<str>` instead of
    /// repeatedly walking `%Symbol%` and allocating `"\0{id}"` strings.
    pub(crate) wk_syms: Vec<(&'static str, Value, Rc<str>)>,
    /// Set while a `?.` link in the current optional chain saw a nullish base, so the rest of the
    /// chain short-circuits to `undefined`. Reset at each `OptionalChain` boundary.
    pub(crate) short_circuit: bool,
    /// The `import.meta` object for the module currently executing (None in script code).
    pub(crate) import_meta: Option<Value>,
    /// Active module job, independent of import.meta retained across suspension.
    pub(crate) module_body: bool,
    /// Default referrer for a bare `import()` in script code (so relative specifiers resolve).
    pub(crate) import_base: String,
    /// Loaded module namespace objects, keyed by canonical specifier (for `import()` + caching).
    pub(crate) modules: crate::modules::RealmModuleMap<Value>,
    /// Full module records (parsed body, environment, resolved export tables, evaluation status),
    /// keyed by canonical specifier. Drives the two-phase Instantiate/Evaluate module linking.
    pub(crate) module_recs: crate::modules::RealmModuleMap<crate::modules::ModuleRec>,
    /// Host module loader: `(specifier, referrer, attr_type)` → `(canonical_key, source)`.
    /// `attr_type` is the import's `with { type: ... }` attribute — an attribute-aware host
    /// returns RAW file contents for `json`/`text`/`bytes` (binary latin-1-decoded, one char per
    /// byte) and the engine synthesizes the wrapper module; attribute-blind hosts ignore it.
    #[allow(clippy::type_complexity)]
    pub(crate) module_loader:
        Option<Rc<dyn Fn(&str, &str, Option<&str>) -> Option<(String, String)>>>,
    /// Optional lookup mapping a module cache key back to its resolved filesystem path
    /// (so query/fragment suffixes stay on `import.meta.url` without corrupting `filename`/`dirname`).
    pub(crate) module_path_resolver: Option<Rc<dyn Fn(&str) -> Option<String>>>,
    /// Live module-namespace state keyed by the namespace object's pointer: for each exported name,
    /// how to read its current value (a live binding in some module scope, or a static value for a
    /// star-as namespace re-export). Namespace property reads consult this so they stay live.
    pub(crate) module_ns: crate::fasthash::FastMap<
        usize,
        crate::fasthash::FastMap<String, crate::modules::NsBinding>,
    >,
    /// Backing store for Map/Set/WeakMap/WeakSet instances (ordered entries), keyed by the object's
    /// pointer — the engine analogue of an internal `[[MapData]]` slot.
    pub(crate) map_data:
        crate::fasthash::FastMap<usize, crate::builtins::collection_data::CollectionData>,
    /// Prototypes for builtins created after `new()` (Map/Set/Date/...), looked up by name so their
    /// native constructors can stamp the right `[[Prototype]]`.
    pub(crate) extra_protos: PrototypeMap,
    /// ArrayBuffer byte storage, keyed by the ArrayBuffer object's pointer.
    pub(crate) array_buffers: buffers::Buffers,
    /// SharedArrayBuffer pointers → global shared-memory ids. The local buffer entry
    /// marks attachment only. Both length and contents live in the shared block.
    pub(crate) shared_buffers: crate::fasthash::FastMap<usize, u64>,
    /// Immutable ArrayBuffer pointers (created via `transferToImmutable`/`sliceToImmutable`): their
    /// bytes can be read but never written, resized, detached, or transferred.
    pub(crate) immutable_buffers: std::collections::HashSet<usize>,
    /// Whether this agent may block in `Atomics.wait` (false for the main agent, true for the
    /// worker agents spawned by `$262.agent.start`).
    pub(crate) can_block: bool,
    /// Pending `Atomics.waitAsync` operations. The event loop resolves them as they complete.
    pub(crate) pending_async_waits: Vec<AsyncWait>,
    /// The host's event loop settles `pending_async_waits`, so the engine must not block on them.
    pub(crate) host_settles_async_waits: bool,
    /// Host timers from `$262.agent.setTimeout`: (callback, deadline).
    pub(crate) pending_timers: Vec<(Value, std::time::Instant)>,
    /// Agent-harness wiring (present only in spawned agents / a main with agents).
    pub(crate) agent: Option<Box<AgentChannels>>,
    /// TypedArray view state, keyed by the typed-array object's pointer.
    pub(crate) typed_arrays: buffers::Views,
    /// Object pointers of async generator instances (the AsyncGenerator brand).
    pub(crate) async_gens: std::collections::HashSet<usize>,
    /// The global environment's [[VarNames]]: names declared by `var`/function in global code, for
    /// GlobalDeclarationInstantiation's cross-script clash checks.
    pub(crate) global_var_names: std::collections::HashSet<String>,

    /// GC pins for pointer-keyed side tables (typed_arrays, array_buffers, …).
    /// The proxy index holds its own pin. The pin keeps the object from being freed by
    /// plain refcounting — which would let a later allocation reuse its address and inherit the
    /// stale side-table entry — so the sweep can use pin membership to skip side-table probes
    /// for ordinary objects. The collection snapshot holds objects alive during eviction.
    pub(crate) gc_pins: crate::fasthash::FastMap<usize, Gc>,
    /// Each `ShadowRealm` instance owns an isolated realm (a full sub-interpreter), keyed by the
    /// ShadowRealm object's pointer. Only primitive completion values cross the boundary.
    pub(crate) shadow_realms: crate::fasthash::FastMap<usize, Box<Interp>>,
    /// DataView state `(buffer ptr, byteOffset, byteLength)`, keyed by the DataView's pointer.
    /// DataView state: (buffer ptr, byteOffset, byteLength, is-length-tracking).
    pub(crate) data_views: crate::fasthash::FastMap<usize, (usize, usize, usize, bool)>,
    /// Compiled regular expressions, keyed by the RegExp object's pointer.
    pub(crate) regexps: crate::fasthash::FastMap<usize, Rc<crate::regex::Regex>>,
    /// The most recent literal wrapper. A weak handle prevents address reuse
    /// without extending its lifetime across a collection.
    pub(crate) last_regexp_literal: std::rc::Weak<RefCell<Object>>,
    /// Immutable matcher programs shared by RegExp instances with the same source and flags.
    /// A literal expression must still produce a fresh object (and therefore a fresh
    /// `lastIndex`) each time it is evaluated, but recompiling its parser/bytecode and first-set
    /// table is pure duplicate work. The outer map is bounded in `compiled_regexp` so code that
    /// constructs unbounded dynamic patterns cannot retain them forever.
    pub(crate) regexp_programs:
        crate::fasthash::FastMap<String, crate::fasthash::FastMap<String, Rc<crate::regex::Regex>>>,
    /// The proxy index is also the GC pin. The proxy itself owns its target and handler.
    pub(crate) proxies: crate::fasthash::FastMap<usize, Gc>,
    /// The active `new.target` for the function currently executing (Undefined outside a `new`).
    pub(crate) new_target: Value,
    /// The `new.target` to install for the next constructor invocation (set by `construct`).
    pub(crate) pending_new_target: Value,
    /// Host `document.all` and test harness `$262.IsHTMLDDA` objects: typeof "undefined",
    /// falsy, and loosely equal to undefined/null, despite being callable Objects.
    pub(crate) htmldda: Vec<Gc>,
    /// The caller's realm during a cross-realm [[Construct]]: the spec pops the callee context
    /// before throwing a derived constructor's return/`this` validation errors, so those errors
    /// belong to the caller's realm.
    pub(crate) ctor_caller_realm: Option<RealmState>,
    /// Additional realms created via `$262.createRealm()`, keyed by the realm's global-object pointer.
    /// Each holds its own intrinsics; the shared side tables (proxies, buffers, …) and well-known
    /// symbols are common, so objects cross realm boundaries freely.
    pub(crate) realms: crate::fasthash::FastMap<usize, RealmState>,
    /// Detached realms remain usable while an escaped object or function reaches their intrinsics.
    pub(crate) retired_realms: crate::fasthash::FastSet<usize>,
    /// Host graph components (e.g. DOM trees): reaching any member retains all members.
    /// Providers hold weak handles only, and must not execute JS or allocate JS objects.
    host_gc_groups: crate::fasthash::FastMap<usize, Rc<dyn Fn() -> Vec<Vec<Value>>>>,
    pub(crate) realm_host_roots:
        crate::fasthash::FastMap<usize, crate::fasthash::FastMap<&'static str, Value>>,
    pub(crate) realm_host_resources: crate::fasthash::FastMap<
        usize,
        crate::fasthash::FastMap<std::any::TypeId, Rc<dyn std::any::Any>>,
    >,
    /// Original Promise constructor, resolve, prototype, then and species getter.
    pub(crate) promise_intrinsics: [std::rc::Weak<RefCell<Object>>; 5],
    /// Rejected promises with no handler attached at rejection time (ptr -> reason). Removed when a
    /// handler is later attached; whatever remains after a microtask checkpoint is a genuine
    /// unhandled rejection the embedder can report (see [`Engine::take_unhandled_rejections`]).
    pub(crate) unhandled_rejections:
        crate::fasthash::FastMap<usize, crate::diagnostics::PendingRejection>,
    /// Temporal object internal slots, keyed by the object's pointer.
    pub(crate) temporal: crate::fasthash::FastMap<usize, crate::temporal::Temporal>,
    /// The calendar id of a Temporal date-bearing object (default "iso8601"), keyed by object ptr.
    pub(crate) temporal_cal: crate::fasthash::FastMap<usize, std::rc::Rc<str>>,
    /// The microtask queue (drained after the main script by [`crate::Engine::eval`]).
    pub(crate) microtasks: std::collections::VecDeque<Job>,
    /// The embedder's opaque async context. The engine never inspects it: it is captured when a
    /// job is scheduled and is current again while that job runs (see [`Interp::run_job`]).
    pub(crate) async_context: Value,
    pub(crate) track_async_jobs: bool,
    pub(crate) async_job_sequence: u64,
    pub(crate) active_async_job: u64,
    /// Generation of the current microtask checkpoint: starts at 1 (the
    /// module body shares it with the first drain) and increments when
    /// the outermost microtask drain finishes.
    pub(crate) microtask_checkpoint: u64,
    pub(crate) microtask_drain_depth: u32,
    /// Promise lifecycle hooks. `None` keeps every promise fast path enabled.
    pub(crate) promise_hooks: Option<Box<PromiseHooks>>,
    pub(crate) promise_init_parent: Value,
    pub(crate) promise_hook_errors: Vec<Value>,
    /// Tokens of tracked promises that have been freed, in the order they were freed.
    pub(crate) destroyed_promises: Rc<std::cell::RefCell<Vec<f64>>>,
    pub(crate) promise_destroy_tokens: Option<Rc<PromiseDestroyRegistry>>,
    /// External cooperative interrupt flag (e.g. from `Worker.terminate()`). Kept alive here so
    /// `interrupt_ptr` remains valid for the lifetime of `Interp`.
    #[allow(dead_code)]
    pub(crate) interrupt: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Cached non-null pointer to the active interrupt flag (`&NO_INTERRUPT` when `interrupt` is
    /// `None`). Always valid for the lifetime of `Interp`.
    pub(crate) interrupt_ptr: *const std::sync::atomic::AtomicBool,
    /// Embedder host state (typed slots + resource table); see [`crate::host`]. Reached from
    /// native fns via [`Interp::op_state`] — the only way, since `NativeFn` cannot capture.
    pub(crate) host_state: crate::host::OpState,
    /// Live generator coroutines, keyed by the generator object's pointer. Each owns an OS thread
    /// that runs the body and parks at every `yield` (see [`crate::coroutine`]).
    pub(crate) generators: crate::fasthash::FastMap<usize, crate::coroutine::Coroutine>,
    /// Live-object count above which the next allocation safe point runs the cycle collector.
    pub(crate) gc_next: i64,
    /// Reusable cycle-collector graph buffers. Keeping these on the interpreter avoids repeated
    /// temporary allocations on JIT-reached collection safe points without retaining JS objects.
    gc_scratch: GcScratch,
    /// Call counter for [`Interp::gc_check_amortized`]. Layered calls poll every 256 calls; direct
    /// JIT calls compare live objects with `gc_next` exactly and use this only for sparse scope-
    /// registry maintenance.
    pub(crate) gc_tick: u32,
    /// Addresses of the arrays being joined, outermost first. Each caller keeps its array alive.
    pub(crate) joining: Vec<usize>,
    /// Prune the scope registry once its entry count passes this floating threshold.
    pub(crate) scope_gc_next: usize,
    /// True while a native constructor is being invoked via `new` (lets e.g. `Number`/`String`
    /// build a wrapper object instead of returning a primitive).
    pub(crate) constructing: bool,
    /// True only while a *derived* class constructor body is executing — the one context where a
    /// `super(...)` call is legal. Field initializers, methods, plain functions and global code all
    /// clear it, so a stray `super()` (including one reached through a direct `eval`) is rejected
    /// instead of re-entering instance-field initialization unboundedly.
    pub(crate) super_call_ok: bool,
    /// Retain statement locations for file-based CLI diagnostics.
    pub(crate) file_diagnostics: bool,
    pub(crate) primitive_trace: std::cell::RefCell<Option<crate::diagnostics::PrimitiveTrace>>,
    /// Live user-function activations, oldest first: (fn ptr, fn object, arguments object,
    /// strict). Backs the legacy SpiderMonkey `fn.caller` / `fn.arguments` reflection.
    pub(crate) fn_frames: Vec<FnFrame>,
    /// Intrusive stack of live compiled-frame argument/slot descriptors on the Rust call stack.
    pub(crate) compiled_frames: *const CompiledFrame,
    /// Monotonic [[AsyncEvaluationOrder]] source for module evaluation.
    pub(crate) module_async_seq: u64,
    /// Set by `yield*` just before parking: the yielded value is the inner iterator's result
    /// object and must pass through the generator driver unwrapped.
    pub(crate) yield_raw_result: bool,
    /// True while statements *directly* in an async generator's body run (nested ordinary
    /// functions clear it; arrows inherit): `return <expr>` awaits its value only there.
    pub(crate) in_async_gen_body: bool,
    /// NamedEvaluation: the binding/property name an anonymous class expression being evaluated
    /// should take — applied *before* its static initializers run.
    pub(crate) pending_fn_name: Option<String>,
    /// A pending proper tail call: set by `return f(...)` in a strict ordinary function; the
    /// nearest `Interp::call` frame re-dispatches it (a trampoline), keeping the stack flat.
    pub(crate) pending_tail: Option<Box<(Value, Value, Vec<Value>)>>,
    /// True while executing a body where `return f(...)` is a proper tail call (a strict,
    /// ordinary, non-constructor function).
    pub(crate) tco_ok: bool,
    /// GetTemplateObject cache: one frozen strings array per tagged-template *site* (AST node),
    /// so the same site always passes the identical object. Keyed by realm and quasis address.
    pub(crate) template_cache: std::collections::HashMap<(usize, usize), Value>,
    /// True while class field initializer code runs: a direct eval from there may not contain an
    /// `arguments` reference (arrows inherit the context; ordinary functions clear it).
    pub(crate) in_field_init_code: bool,
    /// A stack of disposal scopes — one frame per block/function body that can hold `using`
    /// declarations. Resources are disposed in reverse on scope exit (see `dispose_frame`).
    pub(crate) using_stack: Vec<Vec<Disposable>>,
    /// Monotonic counter minting globally-unique private backing keys for auto-accessors (so a
    /// subclass's accessor never collides with a superclass's on the same instance).
    pub(crate) accessor_seq: u64,
    /// Scratch collector for `context.addInitializer(fn)` calls during decorator application; drained
    /// after each decorator runs.
    pub(crate) decorator_initializers: Vec<Value>,
    /// Annex B.3.3 web-compat function hoisting: block/if-position function declarations (in sloppy
    /// code) whose names got a function-scope `var` binding, keyed by AST pointer. When such a
    /// declaration is *evaluated*, the block binding's value is copied into the var binding. The
    /// `Rc` value keeps the AST alive so a pointer is never reused by a different function.
    pub(crate) annexb_fn_sync: crate::fasthash::FastMap<usize, Rc<Function>>,
    /// `import defer` namespaces awaiting first access: namespace object ptr → module key.
    /// Accessing a property of one evaluates the module (then the entry is removed).
    pub(crate) deferred_ns: crate::fasthash::FastMap<usize, String>,
    /// module key → its (single) deferred namespace object.
    pub(crate) deferred_ns_objs: crate::modules::RealmModuleMap<Value>,
    /// Promise-state forwarding: when a native super() grafts a fresh promise's state onto the
    /// subclass `this`, the original object's resolvers redirect here.
    pub(crate) promise_forward: crate::fasthash::FastMap<usize, Value>,
    /// Mapped `arguments` objects: object ptr → (function scope, per-index parameter name — None
    /// once unmapped by delete/defineProperty). Reads/writes of still-mapped indices alias the
    /// parameter bindings.
    pub(crate) mapped_arguments: crate::fasthash::FastMap<usize, (Env, Vec<Option<String>>)>,
    /// Source-phase imports: canonical module key → its (cached) ModuleSource object.
    pub(crate) module_source_objs: crate::modules::RealmModuleMap<Value>,
    /// WeakRef targets kept alive through the host turn, shared across realms of an agent.
    pub(crate) kept_targets: Rc<RefCell<crate::fasthash::FastMap<usize, Value>>>,
    /// FinalizationRegistry registrations (ptr → unregister tokens), for `unregister`'s result.
    pub(crate) fr_tokens: crate::fasthash::FastMap<usize, Vec<Value>>,
    /// Async generators mid-step (running or parked at an `await`): further next/return/throw
    /// requests queue here (the spec's AsyncGeneratorRequest queue) until the step completes.
    pub(crate) async_gen_busy: std::collections::HashSet<usize>,
    pub(crate) async_gen_queue: HashMap<usize, std::collections::VecDeque<AsyncGenRequest>>,
}

/// A `next()`/`return()`/`throw()` call waiting for an async generator's current step.
pub(crate) struct AsyncGenRequest {
    pub result: Value,
    pub signal: crate::coroutine::Resume,
    /// The caller's async context. The step runs in it even though it starts from a later job.
    pub async_context: Value,
}

/// A `using x = v` resource: the value plus its captured dispose method.
pub struct Disposable {
    pub value: Value,
    pub method: Value,
    /// The method came from `@@asyncDispose` — its result is awaited during disposal.
    pub method_is_async: bool,
}

/// Internal awaits need neither JavaScript callbacks nor a derived promise.
#[derive(Clone)]
pub enum Reaction {
    Arithmetic(crate::bytecode::promise_arrow::Arithmetic, Value),
    Then {
        on_f: Value,
        on_r: Value,
        result: Value,
    },
    Await(Value),
    /// An `await` while promise hooks are installed: resumes `promise`'s async function and
    /// settles the throwaway promise the hooks observe for this reaction.
    TrackedAwait {
        promise: Value,
        throwaway: Value,
    },
    All {
        state: Gc,
        index: usize,
    },
    /// A reaction registered while an async context was current. The context lives out of line
    /// so reactions registered without one stay as small as before.
    InContext(Box<(Reaction, Value)>),
}

impl Reaction {
    /// Tag the reaction with the async context current at registration, unless it is `undefined`.
    /// The job it becomes runs in that context, whatever context settles the promise.
    #[inline]
    pub fn in_context(self, context: &Value) -> Reaction {
        if matches!(context, Value::Undefined) || matches!(self, Self::InContext(_)) {
            return self;
        }
        self.with_context(context.clone())
    }

    #[cold]
    fn with_context(self, context: Value) -> Reaction {
        Self::InContext(Box::new((self, context)))
    }

    #[inline(always)]
    pub fn job(self, value: Value, fulfilled: bool) -> Job {
        match self {
            Self::InContext(inner) => Self::job_in_context(*inner, value, fulfilled),
            reaction => reaction.job_without_context(value, fulfilled),
        }
    }

    /// Out of line and not recursive, so the common case in `job` stays cheap to inline.
    #[cold]
    #[inline(never)]
    fn job_in_context(inner: (Reaction, Value), value: Value, fulfilled: bool) -> Job {
        let (reaction, context) = inner;
        reaction
            .job_without_context(value, fulfilled)
            .with_context(context)
    }

    #[inline(always)]
    fn job_without_context(self, value: Value, fulfilled: bool) -> Job {
        let (handler, result) = match self {
            Self::Arithmetic(op, result) => (JobHandler::Arithmetic(op), result),
            Self::Then { on_f, on_r, result } => (
                JobHandler::Call(if fulfilled { on_f } else { on_r }),
                result,
            ),
            Self::Await(promise) => (JobHandler::Await, promise),
            Self::TrackedAwait { promise, throwaway } => {
                (JobHandler::TrackedAwait(throwaway), promise)
            }
            Self::All { state, index } => (JobHandler::All(index), Value::Obj(state)),
            Self::InContext(_) => unreachable!("in_context never wraps a reaction twice"),
        };
        Job {
            handler,
            result,
            value,
            fulfilled,
        }
    }
}

pub enum JobHandler {
    /// Remaining turns before a pure numeric chain can settle.
    NumericChain(u32),
    /// Consecutive, already-fulfilled numeric inputs of an unexposed map.
    #[cfg(lumen_jit)]
    CollectNumbers(Box<std::vec::IntoIter<f64>>),
    /// Ordered Promise.all append. Only the last job settles the aggregate.
    Collect(Option<Gc>),
    Arithmetic(crate::bytecode::promise_arrow::Arithmetic),
    Call(Value),
    Await,
    /// Resume an async function, then settle the throwaway promise it carries (hooks only).
    TrackedAwait(Value),
    /// NewPromiseResolveThenableJob: call the runner. The job's `result` is the promise being
    /// resolved, reported to the promise hooks.
    ResolveThenable(Value),
    All(usize),
    Callback(Value),
    /// A job scheduled while an async context was current (see [`Reaction::InContext`]).
    InContext(Box<(JobHandler, Value)>),
}

/// Host callbacks and promise reactions share the same FIFO checkpoint.
pub struct Job {
    pub handler: JobHandler,
    /// Dependent promise, shared Promise.all state or host error reporter.
    pub result: Value,
    pub value: Value,
    pub fulfilled: bool,
}

impl Job {
    /// Run the job in `context`, the async context current when it was scheduled, unless that is
    /// `undefined`.
    #[inline]
    pub fn in_context(self, context: &Value) -> Job {
        if matches!(context, Value::Undefined) {
            return self;
        }
        self.with_context(context.clone())
    }

    #[cold]
    fn with_context(self, context: Value) -> Job {
        Job {
            handler: JobHandler::InContext(Box::new((self.handler, context))),
            ..self
        }
    }

    /// Split off the context attached by [`Job::in_context`] (`undefined` if there is none).
    pub fn take_context(self) -> (Job, Value) {
        let JobHandler::InContext(inner) = self.handler else {
            return (self, Value::Undefined);
        };
        let (handler, context) = *inner;
        (Job { handler, ..self }, context)
    }
}

#[derive(Clone, Default)]
pub struct PromiseState {
    /// Arithmetic result prediction. Rechecked when the reaction job runs.
    pub numeric_result: bool,
    /// 0 = pending, 1 = fulfilled, 2 = rejected.
    pub status: u8,

    pub value: Value,
    pub reactions: Vec<Reaction>,
}

// Weak registrations let the embedder replace a token without retaining the tracked promise
// or adding fields to unobserved promise states.
type PromiseDestroyRegistry =
    RefCell<crate::fasthash::FastMap<usize, std::rc::Weak<PromiseDestroyToken>>>;

/// The owning object's hidden sentinel retains only Rust data. Dropping it can record a token
/// during cycle collection without executing JavaScript.
pub struct PromiseDestroyToken {
    /// `None` once the token was replaced by another one.
    token: std::cell::Cell<Option<f64>>,
    queue: Rc<std::cell::RefCell<Vec<f64>>>,
    registration: Option<usize>,
    registrations: std::rc::Weak<PromiseDestroyRegistry>,
}

impl Drop for PromiseDestroyToken {
    fn drop(&mut self) {
        let Some(token) = self.token.get() else {
            return;
        };
        if let (Some(key), Some(registrations)) = (self.registration, self.registrations.upgrade())
        {
            registrations.borrow_mut().remove(&key);
        }
        // Draining takes the vector out in one step, so the queue is never borrowed here.
        self.queue.borrow_mut().push(token);
    }
}

/// JavaScript functions the engine calls at promise lifecycle points, following V8's promise
/// hook model. Each may be `undefined`. Exceptions they throw are collected rather than
/// propagated (see [`Interp::take_promise_hook_errors`]).
#[derive(Clone, Default)]
pub struct PromiseHooks {
    /// `init(promise, parent)`: a promise was created. `parent` is the promise it derives from
    /// (the receiver of `then`, or the awaited promise for an `await`), else `undefined`.
    pub init: Value,
    /// `before(promise)`: a reaction job for `promise` is about to run.
    pub before: Value,
    /// `after(promise)`: that reaction job finished.
    pub after: Value,
    /// `resolve(promise)`: the promise is about to be fulfilled or rejected.
    pub resolve: Value,
}

impl PromiseHooks {
    fn is_empty(&self) -> bool {
        [&self.init, &self.before, &self.after, &self.resolve]
            .iter()
            .all(|hook| matches!(hook, Value::Undefined))
    }
}

#[derive(Clone, Copy)]
pub(crate) enum PromiseHook {
    Init,
    Before,
    After,
    Resolve,
}

/// Engine-side metadata for a class constructor (see [`Interp::class_info`]).
pub struct ClassInfo {
    /// Instance fields (and auto-accessor backing fields), in declaration order.
    pub fields: Vec<FieldInit>,
    /// The environment field initializers evaluate in (carries the class's super bindings).
    pub field_env: Env,
    /// True if the class has an `extends` clause (derived: `this` is set up by `super()`).
    pub derived: bool,
    /// A synthesized derived constructor only forwards the original arguments.
    pub implicit_super: bool,
    /// Instance initializers registered by decorators via `context.addInitializer`, run on each new
    /// instance after its fields are set, with `this` = the instance.
    pub instance_initializers: Vec<Value>,
    /// Instance private methods and accessors, stamped as own properties on each instance when
    /// `this` is created (before the fields run). Stamping twice is a TypeError.
    pub private_members: Vec<(String, crate::value::Property)>,
}

/// One instance field: its key, optional initializer expression, and any decorator-supplied
/// initializer functions (each maps the current value to a new one during construction).
pub struct FieldInit {
    pub key: String,
    // Keep the compiled initializer at its original address across constructions.
    pub init: Option<(Rc<Class>, usize)>,
    pub transforms: Vec<Value>,
}

/// Recursion ceiling for the interpreter. Paired with the large worker-thread stacks the runner
/// uses; beyond this we raise "Maximum call stack size exceeded" (a RangeError).
#[cfg(not(target_arch = "wasm32"))]
pub const MAX_EVAL_DEPTH: u32 = 1500;
/// On wasm32 the ceiling is the engine's *host* call stack (V8's, not raisable from content):
/// measured in Chrome, the simplest interpreted frame overflows it near depth ~220, and heavier
/// frames die sooner — 128 keeps the guard firing as a clean RangeError before the host stack
/// does.
#[cfg(target_arch = "wasm32")]
pub const MAX_EVAL_DEPTH: u32 = 128;

/// Live-object ceiling (≈ a few hundred MB). When a safe point sees this many *live* objects, the
/// cycle collector runs; if it can't get back under, a RangeError is thrown rather than exhausting
/// RAM. This bounds genuine retention; transient cyclic garbage is reclaimed and doesn't count.
pub const MAX_LIVE: i64 = 3_000_000;

/// Live-object count at which the collector first runs; the threshold then floats (see `gc_check`).
pub const GC_TRIGGER: i64 = 100_000;
/// Layered calls check allocation counters once per 256 calls. Direct JIT calls compare object
/// pressure exactly; this mask also arms a forced full check when that comparison is due.
pub(crate) const GC_CALL_POLL_MASK: u32 = 255;
/// Direct calls compare object pressure exactly. This sparser cadence only maintains the scope
/// weak registry, bounding dead-header slack without forcing frequent Rust transitions.
#[cfg(any(test, lumen_arm64))]
pub(crate) const GC_DIRECT_MAINT_MASK: u32 = 4095;
/// Prune expired weak references in batches small enough for the allocator to
/// reuse their scope headers. The threshold still grows with the live set.
const SCOPE_GC_TRIGGER: usize = 2_048;

/// Memory safety valves. lumen has no garbage collector and several built-ins iterate/allocate in
/// proportion to a user-controlled `length`, so without these a single adversarial test (e.g.
/// `Array(4e9).join()` or `s += s` doubling a string) can exhaust all RAM. Operations that would
/// materialize more than these bounds raise a RangeError instead. They are generous relative to
/// real test262 tests but small enough that one runaway test stays bounded.
pub const MAX_ARRAY_OP_LEN: usize = 1 << 20; // ~1M elements

/// Byte ceiling for a single ArrayBuffer/SharedArrayBuffer allocation (real programs allocate
/// tens of MB; runaway growth is still stopped well below the process heap cap).
pub const MAX_BUFFER_BYTES: usize = 1 << 28; // 256 MiB
                                             // Large enough for suite tests that build 2^24-char escape strings, small enough that runaway
                                             // string growth still dies as a RangeError rather than an OOM.
pub const MAX_STR_LEN: usize = 1 << 26; // ~67M

/// Realm switches copy the table handle, not every intrinsic. Installation
/// and lazy additions still mutate only the current snapshot. Prototype
/// objects themselves retain their identity, just as in a shallow map clone.
#[derive(Clone, Default)]
pub struct PrototypeMap(Rc<crate::fasthash::FastMap<&'static str, Gc>>);

impl std::ops::Deref for PrototypeMap {
    type Target = crate::fasthash::FastMap<&'static str, Gc>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for PrototypeMap {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Rc::make_mut(&mut self.0)
    }
}

/// A realm's intrinsics: the global object, its environment, and the per-realm prototypes/constructors
/// installed by `builtins::install`. Well-known symbols and the engine side tables are shared, not here.
pub struct RealmState {
    import_base: String,
    pub global: Gc,
    pub global_env: Env,
    pub object_proto: Gc,
    pub function_proto: Gc,
    pub array_proto: Gc,
    pub string_proto: Gc,
    pub number_proto: Gc,
    pub boolean_proto: Gc,
    pub symbol_proto: Gc,
    pub error_protos: PrototypeMap,
    pub eval_fn: Option<Gc>,
    pub extra_protos: PrototypeMap,
}

impl Interp {
    /// Snapshot the current realm's intrinsics so they can be swapped out and back.
    fn snapshot_realm(&self) -> RealmState {
        RealmState {
            import_base: self.import_base.clone(),
            global: self.global.clone(),
            global_env: self.global_env.clone(),
            object_proto: self.object_proto.clone(),
            function_proto: self.function_proto.clone(),
            array_proto: self.array_proto.clone(),
            string_proto: self.string_proto.clone(),
            number_proto: self.number_proto.clone(),
            boolean_proto: self.boolean_proto.clone(),
            symbol_proto: self.symbol_proto.clone(),
            error_protos: self.error_protos.clone(),
            eval_fn: self.eval_fn.clone(),
            extra_protos: self.extra_protos.clone(),
        }
    }

    /// Install a realm's intrinsics as the active ones.
    fn restore_realm(&mut self, r: &RealmState) {
        self.import_base = r.import_base.clone();
        self.modules.set_realm(Rc::as_ptr(&r.global) as usize);
        self.global = r.global.clone();
        self.global_env = r.global_env.clone();
        self.object_proto = r.object_proto.clone();
        self.function_proto = r.function_proto.clone();
        self.array_proto = r.array_proto.clone();
        self.string_proto = r.string_proto.clone();
        self.number_proto = r.number_proto.clone();
        self.boolean_proto = r.boolean_proto.clone();
        self.symbol_proto = r.symbol_proto.clone();
        self.error_protos = r.error_protos.clone();
        self.eval_fn = r.eval_fn.clone();
        self.extra_protos = r.extra_protos.clone();
    }

    /// `$262.createRealm()`: build a fresh realm (its own global + intrinsics) and register it. The
    /// well-known symbols are shared with the creating realm so `@@iterator` etc. match cross-realm.
    /// Whether a SECOND realm exists (`$262.createRealm`). `Interp::new` always registers the
    /// main realm, so `realms.is_empty()` never distinguishes anything — cross-realm dispatch
    /// only becomes possible once another realm joins. Detached, unreachable realms are collected. Every
    /// single-realm fast-path gate keys on this.
    #[inline]
    pub(crate) fn multi_realm(&self) -> bool {
        self.realms.len() > 1
    }

    pub(crate) fn create_realm(&mut self) -> Value {
        // Register the creating (main) realm too, so cross-realm dispatch can switch BACK to it
        // and resolve its intrinsics like any other realm's.
        if self.realms.is_empty() {
            let main = self.snapshot_realm();
            self.realms.insert(Rc::as_ptr(&main.global) as usize, main);
        }
        let saved = self.snapshot_realm();
        let saved_iter = self.iterator_sym.clone();
        // The main realm's well-known symbols, to graft onto the new realm's Symbol constructor.
        let well_known: Vec<(&'static str, Value)> = WELL_KNOWN_SYMBOLS
            .iter()
            .filter_map(|name| {
                let sym = self
                    .get_member(&Value::Obj(saved.global.clone()), "Symbol")
                    .ok()?;
                let v = self.get_member(&sym, name).ok()?;
                Some((*name, v))
            })
            .collect();

        // Fresh intrinsics, mirroring `Interp::new`.
        let object_proto = Object::new(None);
        let function_proto = Object::new(Some(object_proto.clone()));
        let array_proto = Object::new(Some(object_proto.clone()));
        let string_proto = Object::new(Some(object_proto.clone()));
        let number_proto = Object::new(Some(object_proto.clone()));
        let boolean_proto = Object::new(Some(object_proto.clone()));
        string_proto.borrow_mut().exotic = Exotic::str_wrap("".into());
        number_proto.borrow_mut().exotic = Exotic::NumWrap(0.0);
        boolean_proto.borrow_mut().exotic = Exotic::BoolWrap(false);
        let symbol_proto = Object::new(Some(object_proto.clone()));
        let global = Object::new(Some(object_proto.clone()));
        self.object_proto = object_proto;
        self.function_proto = function_proto;
        self.array_proto = array_proto;
        self.string_proto = string_proto;
        self.number_proto = number_proto;
        self.boolean_proto = boolean_proto;
        self.symbol_proto = symbol_proto;
        self.global = global.clone();
        self.modules.set_realm(Rc::as_ptr(&global) as usize);
        self.global_env = new_var_scope(None);
        self.error_protos = Default::default();
        self.extra_protos = Default::default();
        self.eval_fn = None;
        crate::builtins::install(self);
        // Top-level `this` is the new global.
        let g = Value::Obj(self.global.clone());
        self.global_env.borrow_mut().vars.insert(
            "this".to_string(),
            Binding {
                value: g,
                mutable: false,
                strict_immutable: true,
                lexical: false,
                initialized: true,
                import_ref: None,
                deletable: false,
            },
        );
        // Share the well-known symbols: overwrite the realm's freshly-minted ones with the originals.
        if let Ok(Value::Obj(rs)) = self.get_member(&Value::Obj(self.global.clone()), "Symbol") {
            for (name, sym) in &well_known {
                rs.borrow_mut()
                    .props
                    .insert(*name, Property::data(sym.clone(), false, false, false));
            }
        }
        self.iterator_sym = saved_iter;

        // Tag this realm's `eval` so an *indirect* call to it (`otherRealm.eval(code)`) runs the code
        // in this realm's global scope, not the caller's (see `call_inner`).
        if let Some(ef) = &self.eval_fn {
            ef.borrow_mut().props.insert(
                "__eval_realm",
                Property::data(Value::Obj(self.global.clone()), false, false, false),
            );
            self.eval_realm_fns.insert(Rc::as_ptr(ef) as usize);
        }

        let realm_state = self.snapshot_realm();
        let ptr = Rc::as_ptr(&global) as usize;
        self.realms.insert(ptr, realm_state);
        self.restore_realm(&saved);
        Value::Obj(global)
    }

    /// Run `src` as a script in the realm whose global is `realm_global`.
    pub fn eval_in_realm(&mut self, realm_global: &Value, src: &str) -> Result<Value, Abrupt> {
        let ptr = match realm_global {
            Value::Obj(o) => Rc::as_ptr(o) as usize,
            _ => return Err(self.throw("TypeError", "not a realm global")),
        };
        let realm = match self.realms.get(&ptr) {
            Some(r) => r.snapshot_clone(),
            None => return Err(self.throw("TypeError", "unknown realm")),
        };
        let saved = self.snapshot_realm();
        self.restore_realm(&realm);
        let env = self.global_env.clone();
        // Indirect eval semantics, in the target realm's global scope.
        let result = self.perform_eval(src, &env, false);
        self.restore_realm(&saved);
        result
    }
}

/// Per-realm Error constructors registered by an embedder that opts into V8 stack limits.
#[cfg(feature = "embed")]
#[derive(Default)]
struct ErrorStackSources(HashMap<usize, Gc>);

impl RealmState {
    fn object_roots(&self) -> impl Iterator<Item = &Gc> {
        [
            &self.global,
            &self.object_proto,
            &self.function_proto,
            &self.array_proto,
            &self.string_proto,
            &self.number_proto,
            &self.boolean_proto,
            &self.symbol_proto,
        ]
        .into_iter()
        .chain(self.error_protos.values())
        .chain(self.eval_fn.iter())
        .chain(self.extra_protos.values())
    }

    fn snapshot_clone(&self) -> RealmState {
        RealmState {
            import_base: self.import_base.clone(),
            global: self.global.clone(),
            global_env: self.global_env.clone(),
            object_proto: self.object_proto.clone(),
            function_proto: self.function_proto.clone(),
            array_proto: self.array_proto.clone(),
            string_proto: self.string_proto.clone(),
            number_proto: self.number_proto.clone(),
            boolean_proto: self.boolean_proto.clone(),
            symbol_proto: self.symbol_proto.clone(),
            error_protos: self.error_protos.clone(),
            eval_fn: self.eval_fn.clone(),
            extra_protos: self.extra_protos.clone(),
        }
    }
}

/// The well-known symbol names that are shared across all realms.
const WELL_KNOWN_SYMBOLS: &[&str] = &[
    "iterator",
    "asyncIterator",
    "hasInstance",
    "isConcatSpreadable",
    "match",
    "matchAll",
    "replace",
    "search",
    "species",
    "split",
    "toPrimitive",
    "toStringTag",
    "unscopables",
    "dispose",
    "asyncDispose",
    "metadata",
];

impl Interp {
    fn new_empty() -> Interp {
        let object_proto = Object::new(None);
        let function_proto = Object::new(Some(object_proto.clone()));
        let array_proto = Object::new(Some(object_proto.clone()));
        let string_proto = Object::new(Some(object_proto.clone()));
        let number_proto = Object::new(Some(object_proto.clone()));
        let boolean_proto = Object::new(Some(object_proto.clone()));
        // These prototypes are themselves wrapper exotics with default primitive data, so e.g.
        // `Number.prototype.valueOf()` / `Number.prototype == 0` work.
        string_proto.borrow_mut().exotic = Exotic::str_wrap("".into());
        number_proto.borrow_mut().exotic = Exotic::NumWrap(0.0);
        boolean_proto.borrow_mut().exotic = Exotic::BoolWrap(false);
        let symbol_proto = Object::new(Some(object_proto.clone()));
        let global = Object::new(Some(object_proto.clone()));
        let global_env = new_var_scope(None);
        let module_realm = Rc::new(std::cell::Cell::new(Rc::as_ptr(&global) as usize));
        Interp {
            execution_control: None,
            execution_tick: 0,
            #[cfg(feature = "embed")]
            sample_tick: 0,
            #[cfg(feature = "embed")]
            sample_hook: None,
            global,
            global_env,
            object_proto,
            function_proto,
            array_proto,
            string_proto,
            number_proto,
            boolean_proto,
            symbol_proto,
            error_protos: Default::default(),
            sym_counter: 0,
            sym_registry: Default::default(),
            console: Vec::new(),
            strict: false,
            depth: 0,
            worker_stack_floor: 0,
            class_info: Default::default(),
            eval_fn: None,
            eval_realm_fns: Default::default(),
            elems_protector: std::cell::Cell::new((0, false)),
            construct_ics: Default::default(),
            construct_capacity_hints: Default::default(),
            iterator_sym: None,
            wk_syms: Vec::new(),
            short_circuit: false,
            import_meta: None,
            module_body: false,
            import_base: String::new(),
            modules: crate::modules::RealmModuleMap::new(module_realm.clone()),
            module_recs: crate::modules::RealmModuleMap::new(module_realm.clone()),
            module_loader: None,
            module_path_resolver: None,
            module_ns: Default::default(),
            #[cfg(feature = "embed")]
            native_properties: Default::default(),
            linked_program: None,
            tier: match std::env::var("LUMEN_TIER").as_deref() {
                Ok("interp") => crate::bytecode::Tier::Interp,
                Ok("bytecode") => crate::bytecode::Tier::Bytecode,
                _ => crate::bytecode::Tier::Jit,
            },
            tier_threshold: std::env::var("LUMEN_TIER_THRESHOLD")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(8),
            compile_cache: None,
            vm_pool: Vec::new(),
            stub_cache: RefCell::new(vec![None; STUB_CACHE_SIZE]),
            frame_pool: FramePool(Vec::new()),
            creation_pins: Default::default(),
            creation_cache: Vec::new(),
            global_env_pins: Vec::new(),
            cur_coro: 0,
            jit_helpers: crate::jit::helper_table(),
            #[cfg(target_arch = "x86_64")]
            jit_latin1_units: None,
            #[cfg(target_arch = "x86_64")]
            hot_units: None,
            jit_layout: std::cell::OnceCell::new(),
            interp_layout: std::cell::Cell::new(InterpLayout::default()),
            inline_ic_safe: std::cell::Cell::new(true),
            str_units: Vec::new(),
            regexp_captures: Default::default(),
            regexp_result_layout: Default::default(),
            regexp_spans: Default::default(),
            re_texts: Default::default(),
            generator_chunks: Default::default(),
            re_text_source_bytes: 0,
            regexp_dependency_cache: std::cell::Cell::new(RegexpDependencyCache::default()),
            regexp_last: None,
            regexp_split: Default::default(),
            map_data: Default::default(),
            extra_protos: Default::default(),
            array_buffers: Default::default(),
            shared_buffers: Default::default(),
            immutable_buffers: std::collections::HashSet::new(),
            can_block: true,
            pending_async_waits: Vec::new(),
            host_settles_async_waits: false,
            pending_timers: Vec::new(),
            agent: None,
            typed_arrays: Default::default(),
            async_gens: std::collections::HashSet::new(),
            global_var_names: std::collections::HashSet::new(),
            gc_pins: Default::default(),
            shadow_realms: Default::default(),
            data_views: Default::default(),
            regexps: Default::default(),
            last_regexp_literal: Default::default(),
            regexp_programs: Default::default(),
            proxies: Default::default(),
            new_target: Value::Undefined,
            pending_new_target: Value::Undefined,
            htmldda: Vec::new(),
            ctor_caller_realm: None,
            realms: Default::default(),
            retired_realms: Default::default(),
            host_gc_groups: Default::default(),
            realm_host_roots: Default::default(),
            realm_host_resources: Default::default(),
            promise_intrinsics: Default::default(),
            unhandled_rejections: Default::default(),
            temporal: Default::default(),
            temporal_cal: Default::default(),
            microtasks: std::collections::VecDeque::new(),
            async_context: Value::Undefined,
            track_async_jobs: false,
            async_job_sequence: 0,
            active_async_job: 0,
            microtask_checkpoint: 1,
            microtask_drain_depth: 0,
            promise_hooks: None,
            promise_init_parent: Value::Undefined,
            promise_hook_errors: Vec::new(),
            destroyed_promises: Default::default(),
            promise_destroy_tokens: None,
            interrupt: None,
            interrupt_ptr: &NO_INTERRUPT,
            host_state: Default::default(),
            active_async: None,
            resumed_async: None,
            parked_async: Default::default(),
            generators: Default::default(),
            gc_next: GC_TRIGGER,
            gc_scratch: GcScratch::default(),
            gc_tick: 0,
            joining: Vec::new(),
            scope_gc_next: SCOPE_GC_TRIGGER,
            constructing: false,
            super_call_ok: false,
            file_diagnostics: false,
            primitive_trace: Default::default(),
            fn_frames: Vec::new(),
            compiled_frames: std::ptr::null(),
            module_async_seq: 0,
            in_field_init_code: false,
            yield_raw_result: false,
            in_async_gen_body: false,
            pending_fn_name: None,
            pending_tail: None,
            tco_ok: false,
            template_cache: Default::default(),
            using_stack: Vec::new(),
            accessor_seq: 0,
            decorator_initializers: Vec::new(),
            annexb_fn_sync: Default::default(),
            deferred_ns: Default::default(),
            deferred_ns_objs: crate::modules::RealmModuleMap::new(module_realm.clone()),
            promise_forward: Default::default(),
            mapped_arguments: Default::default(),
            module_source_objs: crate::modules::RealmModuleMap::new(module_realm.clone()),
            kept_targets: Default::default(),
            fr_tokens: Default::default(),
            async_gen_busy: std::collections::HashSet::new(),
            async_gen_queue: Default::default(),
        }
    }

    pub(crate) fn new() -> Interp {
        let mut interp = Self::new_empty();
        crate::builtins::install(&mut interp);
        // `this` at the top level is the global object (sloppy mode).
        let g = Value::Obj(interp.global.clone());
        interp.global_env.borrow_mut().vars.insert(
            "this".to_string(),
            Binding {
                value: g,
                mutable: false,
                strict_immutable: true,
                lexical: false,
                initialized: true,
                import_ref: None,
                deletable: false,
            },
        );
        // Register the main realm so a call back into main-realm code from inside another realm
        // swaps the main intrinsics back in (see `callee_realm_global`).
        let main = interp.snapshot_realm();
        interp
            .realms
            .insert(Rc::as_ptr(&interp.global) as usize, main);
        interp
    }

    /// Release the VM's roots before a final cycle collection. A bare interpreter has no
    /// builtin cycles and runs no JavaScript; externally held values remain valid heap roots.
    pub(crate) fn dispose_for_host(&mut self) {
        let previous = std::mem::replace(self, Self::new_empty());
        drop(previous);
        self.gc_collect();
    }

    // ----- error helpers ----------------------------------------------------------------------

    pub fn make_error(&self, kind: &str, message: impl Into<String>) -> Value {
        let proto = self
            .error_protos
            .get(kind)
            .cloned()
            .unwrap_or_else(|| self.error_protos["Error"].clone());
        let obj = Object::new(Some(proto));
        obj.borrow_mut().exotic = Exotic::error(self.capture_stack());
        let msg = message.into();
        if !msg.is_empty() {
            obj.borrow_mut()
                .props
                .insert("message", Property::builtin(Value::from_string(msg)));
        }
        Value::Obj(obj)
    }
    /// Snapshot the current call stack as the `\n    at <fn>` lines for an error's `stack`.
    // Only inspect the immediate class scope. A nested function must not
    // inherit its enclosing method's qualifier. Never invoke JS accessors.
    fn method_class_name(callee: &Gc, call: &Callable) -> Option<Value> {
        let Callable::User(user) = call else {
            return None;
        };
        let scope = user.env.try_borrow().ok()?;
        let ctor = if let Some(binding) = scope.vars.get("%thisctor%") {
            binding.value.as_obj()?
        } else {
            // Static class methods have the constructor as their home object.
            scope.vars.get("%superproto%")?;
            scope.vars.get("%homeobject%")?.value.as_obj()?
        };
        if Rc::ptr_eq(ctor, callee) {
            return None;
        }
        let object = ctor.try_borrow().ok()?;
        Some(object.props.get("name")?.value())
    }

    pub(crate) fn error_stack_limit(&self) -> Option<usize> {
        #[cfg(feature = "embed")]
        let limit = match self
            .host_state
            .get::<ErrorStackSources>()
            .and_then(|sources| sources.0.get(&(Rc::as_ptr(&self.global) as usize)))
        {
            Some(ctor) => match ctor
                .try_borrow()
                .ok()?
                .props
                .get("stackTraceLimit")
                .map(Property::value)
            {
                // The cast truncates and saturates: negative values and NaN become zero.
                Some(Value::Num(n)) => n as usize,
                // V8 reads only an own numeric data property; do not invoke user code here.
                _ => return None,
            },
            None => usize::MAX,
        };
        #[cfg(not(feature = "embed"))]
        let limit = usize::MAX;
        Some(limit)
    }

    fn frame_name(callee: &Gc) -> Option<Rc<str>> {
        let object = callee.try_borrow().ok()?;
        let Value::Str(name) = object.props.get("name")?.value() else {
            return None;
        };
        if name.is_empty() {
            return None;
        }
        match Self::method_class_name(callee, &object.call) {
            Some(Value::Str(class)) if !class.is_empty() => {
                Some(Rc::from(format!("{class}.{name}")))
            }
            _ => Some(Rc::from(&*name)),
        }
    }

    pub(crate) fn current_frame_name(&self) -> Option<Rc<str>> {
        match self.fn_frames.last() {
            Some(frame) => Self::frame_name(&frame.callee()),
            None => self
                .resumed_async
                .as_ref()
                .map(|frame| Rc::from(frame.name.as_str())),
        }
    }

    /// JS-visible names are captured at construction, innermost frame first.
    fn capture_stack(&self) -> Option<crate::value::ErrorFrames> {
        let limit = self.error_stack_limit()?;
        let mut names = Vec::new();
        for frame in self.reflected_frames().iter().rev().take(limit) {
            names.push(Self::frame_name(&frame.callee()));
        }
        // After await, the original physical frames have unwound. Include
        // resumed callers in the same stackTraceLimit budget.
        if let Some(frame) = self.resumed_async.as_ref().filter(|_| names.len() < limit) {
            names.push(Some(Rc::from(frame.name.as_str())));
            let mut parent = frame.parent.upgrade();
            while names.len() < limit {
                let Some(caller) = parent else { break };
                names.push(Some(Rc::from(format!("async {}", caller.name))));
                parent = caller.parent.upgrade();
            }
        }
        Some(names.into())
    }

    pub fn throw(&self, kind: &str, message: impl Into<String>) -> Abrupt {
        Abrupt::Throw(self.make_error(kind, message))
    }
    #[allow(dead_code)]
    pub fn type_err<T>(&self, message: impl Into<String>) -> Result<T, Abrupt> {
        Err(self.throw("TypeError", message))
    }

    // ----- typed arrays -----------------------------------------------------------------------

    /// Read element `idx` of a TypedArray as a Number (or undefined if out of range / detached).
    pub(crate) fn ta_read(&self, info: &TaInfo, idx: usize) -> Value {
        let decode = |buf: &[u8]| -> Value {
            if idx >= Self::ta_view_len(info, buf.len()).unwrap_or(0) {
                return Value::Undefined;
            }
            let es = info.kind.elsize();
            let start = info.offset + idx * es;
            if start + es <= buf.len() {
                let bytes = &buf[start..start + es];
                if info.kind.is_bigint() {
                    Value::BigInt(info.kind.read_bigint(bytes).into())
                } else {
                    Value::Num(info.kind.read(bytes))
                }
            } else {
                Value::Undefined
            }
        };
        if let Some(&id) = self.shared_buffers.get(&info.buffer) {
            if let Some(mem) = shared_mem_get(id) {
                return decode(&mem.lock().unwrap());
            }
            return Value::Undefined;
        }
        self.array_buffers
            .get(&info.buffer)
            .map_or(Value::Undefined, |b| decode(b))
    }

    /// The raw bytes of `nelems` elements starting at element `elem_start` (None when the view
    /// is detached/out-of-bounds). Used for bitwise same-type copies that must preserve NaN bits.
    pub(crate) fn ta_read_bytes(
        &self,
        info: &TaInfo,
        elem_start: usize,
        nelems: usize,
    ) -> Option<Vec<u8>> {
        let es = info.kind.elsize();
        let start = info.offset + elem_start * es;
        let end = start + nelems * es;
        let take = |buf: &[u8]| {
            if end <= buf.len() {
                Some(buf[start..end].to_vec())
            } else {
                None
            }
        };
        if let Some(&id) = self.shared_buffers.get(&info.buffer) {
            return shared_mem_get(id).and_then(|mem| take(&mem.lock().unwrap()));
        }
        self.array_buffers.get(&info.buffer).and_then(|b| take(b))
    }

    /// Write raw bytes at element `elem_start` (bounds-checked; silently drops what doesn't fit).
    pub(crate) fn ta_write_bytes(&mut self, info: &TaInfo, elem_start: usize, bytes: &[u8]) {
        let start = info.offset + elem_start * info.kind.elsize();
        let put = |buf: &mut [u8]| {
            if start + bytes.len() <= buf.len() {
                buf[start..start + bytes.len()].copy_from_slice(bytes);
            }
        };
        if let Some(&id) = self.shared_buffers.get(&info.buffer) {
            if let Some(mem) = shared_mem_get(id) {
                put(&mut mem.lock().unwrap());
            }
            return;
        }
        if let Some(b) = self.array_buffers.get_mut(&info.buffer) {
            put(b);
        }
    }

    /// Atomically read-modify-write an integer TypedArray element: `f` maps the old raw value to
    /// the new one (or `None` for no write, as in a failed compareExchange). For a shared buffer
    /// the whole operation happens under one lock hold, so concurrent agents can't interleave
    /// (a lost `Atomics.add` increment would spin another agent's waitUntil loop forever).
    /// Returns the old value, or `None` when the index is out of range.
    pub(crate) fn ta_modify(
        &mut self,
        info: &TaInfo,
        idx: usize,
        f: impl FnOnce(i128) -> Option<i128>,
    ) -> Option<i128> {
        if idx >= self.ta_len(info).unwrap_or(0) {
            return None;
        }
        let es = info.kind.elsize();
        let start = info.offset + idx * es;
        let apply = |buf: &mut [u8]| -> Option<i128> {
            if start + es > buf.len() {
                return None;
            }
            let bytes = &buf[start..start + es];
            let old = if info.kind.is_bigint() {
                info.kind.read_bigint(bytes)
            } else {
                info.kind.read(bytes) as i128
            };
            if let Some(new) = f(old) {
                let mut bytes = [0; 8];
                let len = if info.kind.is_bigint() {
                    info.kind.write_bigint_into(new, &mut bytes);
                    8
                } else {
                    info.kind.write_into(new as f64, &mut bytes)
                };
                buf[start..start + es].copy_from_slice(&bytes[..len]);
            }
            Some(old)
        };
        if let Some(&id) = self.shared_buffers.get(&info.buffer) {
            if let Some(mem) = shared_mem_get(id) {
                let mut buf = mem.lock().unwrap();
                return apply(&mut buf);
            }
            return None;
        }
        match self.array_buffers.get_mut(&info.buffer) {
            Some(buf) => apply(buf),
            None => None,
        }
    }

    /// Store a JS value into a TypedArray element, coercing per the element type. BigInt arrays
    /// require a BigInt (TypeError otherwise); numeric arrays coerce with ToNumber.
    pub(crate) fn ta_store(&mut self, info: &TaInfo, idx: usize, v: &Value) -> Result<(), Abrupt> {
        // IntegerIndexedElementSet: the value coerces FIRST (observable, spec order); a write
        // into an immutable buffer then fails like a non-writable data property — a TypeError in
        // strict mode, a silent no-op in sloppy.
        let immutable =
            !self.immutable_buffers.is_empty() && self.immutable_buffers.contains(&info.buffer);
        if info.kind.is_bigint() {
            let n = self.to_bigint(v)?;
            if !immutable {
                self.ta_write_bigint(info, idx, n.to_i128_wrapping());
            }
        } else {
            let n = self.to_number(v)?;
            if !immutable {
                self.ta_write(info, idx, n);
            }
        }
        if immutable && self.strict {
            return Err(self.throw(
                "TypeError",
                "Cannot write to a TypedArray over an immutable ArrayBuffer",
            ));
        }
        Ok(())
    }

    /// Write a BigInt (i128) into element `idx` (out-of-range writes are ignored).
    pub(crate) fn ta_write_bigint(&mut self, info: &TaInfo, idx: usize, n: i128) {
        if idx >= self.ta_len(info).unwrap_or(0) {
            return;
        }
        let es = info.kind.elsize();
        let start = info.offset + idx * es;
        let mut bytes = [0; 8];
        info.kind.write_bigint_into(n, &mut bytes);
        if let Some(&id) = self.shared_buffers.get(&info.buffer) {
            if let Some(mem) = shared_mem_get(id) {
                let mut buf = mem.lock().unwrap();
                if start + es <= buf.len() {
                    buf[start..start + es].copy_from_slice(&bytes[..8]);
                }
            }
            return;
        }
        if let Some(buf) = self.array_buffers.get_mut(&info.buffer) {
            if start + es <= buf.len() {
                buf[start..start + es].copy_from_slice(&bytes[..8]);
            }
        }
    }

    /// Write Number `n` into element `idx` of a TypedArray (out-of-range writes are ignored).
    pub(crate) fn ta_write(&mut self, info: &TaInfo, idx: usize, n: f64) {
        let write = |buffer: &mut [u8]| {
            if idx >= Self::ta_view_len(info, buffer.len()).unwrap_or(0) {
                return;
            }
            let es = info.kind.elsize();
            let start = info.offset + idx * es;
            let mut bytes = [0; 8];
            let len = info.kind.write_into(n, &mut bytes);
            buffer[start..start + es].copy_from_slice(&bytes[..len]);
        };
        if let Some(&id) = self.shared_buffers.get(&info.buffer) {
            if let Some(mem) = shared_mem_get(id) {
                write(&mut mem.lock().unwrap());
            }
        } else if let Some(buffer) = self.array_buffers.get_mut(&info.buffer) {
            write(buffer);
        }
    }

    // ----- symbols ----------------------------------------------------------------------------

    /// Mint a fresh symbol and register it (so it can be recovered from a property key later).
    pub fn new_symbol(&mut self, description: Option<Rc<str>>) -> Value {
        self.sym_counter += 1;
        let data = Rc::new(SymbolData {
            id: self.sym_counter,
            description,
        });
        self.sym_registry.insert(data.id, data.clone());
        Value::Sym(data)
    }

    /// The internal property-map key a symbol maps to. A leading NUL never appears in a real
    /// JS-authored property name in the suite, so it cleanly separates symbol keys from string keys.
    pub(crate) fn sym_key(data: &SymbolData) -> String {
        format!("\u{0}{}", data.id)
    }
    pub(crate) fn is_sym_key(key: &str) -> bool {
        // `\0<digits>` (symbol slot) or `\0<lowercase word>` (internal marker) — a user-authored
        // string key that merely begins with NUL (legal in JS) must not be mistaken for either.
        key.strip_prefix('\u{0}').is_some_and(|r| {
            !r.is_empty()
                && r.bytes()
                    .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase() || b == b'_' || b == b'-')
        })
    }
    /// Whether `key` is an internal private-element key. Every runtime private name carries a
    /// `\u{1}<serial>` suffix (auto-accessor backings a `\u{0}` marker), so a user property whose
    /// *string* name merely starts with `#` (a computed key) is not mistaken for one.
    pub(crate) fn is_private_key(key: &str) -> bool {
        key.starts_with('#') && (key.contains('\u{1}') || key.contains('\u{0}'))
    }
    /// Recover the symbol `Value` behind an internal symbol key (for `getOwnPropertySymbols`).
    pub(crate) fn sym_from_key(&self, key: &str) -> Option<Value> {
        let id: u64 = key.strip_prefix('\u{0}')?.parse().ok()?;
        self.sym_registry.get(&id).map(|d| Value::Sym(d.clone()))
    }

    // ----- object construction ----------------------------------------------------------------

    pub fn new_object(&self) -> Gc {
        Object::new(Some(self.object_proto.clone()))
    }

    /// The global object (`globalThis`) as a value — for embedders that must expose it
    /// (N-API's `napi_get_global`).
    pub fn global_this(&self) -> Value {
        Value::Obj(self.global.clone())
    }

    /// Indexed [[Get]] for host callbacks. Holes and accessors must still
    /// resolve through the ordinary property path with the original receiver.
    pub fn member_get_index(&mut self, base: &Value, index: usize) -> Result<Value, Value> {
        if let Value::Obj(object) = base {
            if let Some(value) = self.fast_get_elem(object, index as f64) {
                return Ok(value);
            }
        }
        self.member_get(base, &index.to_string())
    }

    /// [[Get]] for embedders: like [`Self::get_member`] but surfaces a thrown value rather than
    /// the crate-internal `Abrupt` completion, so op crates can propagate it as `Err(Value)`.
    #[inline]
    pub fn member_get(&mut self, base: &Value, key: &str) -> Result<Value, Value> {
        self.get_member(base, key).map_err(|a| match a {
            Abrupt::Throw(v) => v,
            _ => self.make_error(
                "Error",
                "unexpected non-throw completion during property get",
            ),
        })
    }

    /// [[Set]] for embedders (see [`Self::member_get`]).
    pub fn member_set(&mut self, base: &Value, key: &str, value: Value) -> Result<(), Value> {
        self.set_member(base, key, value).map_err(|a| match a {
            Abrupt::Throw(v) => v,
            _ => self.make_error(
                "Error",
                "unexpected non-throw completion during property set",
            ),
        })
    }

    // ----- embed helpers for host addons (N-API) ---------------------------------------------

    /// A stable identity for an object value (its heap address), or `None` for a non-object.
    /// Used by host addons to key per-object native state (`napi_wrap`) and to implement `===`
    /// on objects without exposing the object handle.
    pub fn object_addr(&self, v: &Value) -> Option<usize> {
        v.as_obj().map(|o| Rc::as_ptr(o) as usize)
    }

    /// Native type predicates use the engine's slots even if JS replaces globals.
    pub fn is_promise_value(&self, v: &Value) -> bool {
        v.as_obj()
            .is_some_and(|o| matches!(o.borrow().exotic, Exotic::Promise(_)))
    }

    pub fn is_array_value(&mut self, v: &Value) -> Result<bool, Value> {
        crate::builtins::json_is_array(self, v)
    }

    /// Read a sandbox binding with live global fallback. The scope claims
    /// every identifier, so no name can be masked by @@unscopables.
    pub fn sandbox_get(&mut self, target: &Value, key: &Value) -> Result<Value, Value> {
        let read = |ctx: &mut Self, name: &str| {
            if ctx.js_has_property(target, name).map_err(abrupt_value)? {
                ctx.member_get(target, name)
            } else {
                ctx.member_get(&ctx.global_this(), name)
            }
        };
        if let Value::Str(name) = key {
            return read(self, name);
        }
        let name = self.to_property_key(key).map_err(abrupt_value)?;
        if crate::builtins::well_known_key(self, "unscopables").as_deref() == Some(name.as_str()) {
            return Ok(Value::Undefined);
        }
        read(self, &name)
    }

    pub fn has_own_value(&mut self, obj: &Value, key: &Value) -> Result<bool, Value> {
        let key = self.to_property_key(key).map_err(abrupt_value)?;
        crate::builtins::has_own_property_trapped(self, obj, &key)
    }

    pub fn instance_of_value(&mut self, obj: &Value, ctor: &Value) -> Result<bool, Value> {
        self.instanceof(obj, ctor)
            .map(|v| matches!(v, Value::Bool(true)))
            .map_err(abrupt_value)
    }

    /// The target of a proxy, or `null` once it has been revoked. `None` for any other value.
    /// Hosts need this to describe a proxy without running its traps, as Node's inspect does.
    pub fn proxy_target_value(&self, v: &Value) -> Option<Value> {
        let Value::Obj(object) = v else { return None };
        let (target, handler) = self.proxy_at(object)?;
        Some(if matches!(handler, Value::Null) {
            Value::Null
        } else {
            target
        })
    }

    /// Whether `v` has Proxy exotic behavior. Hosts need this for Node's
    /// `util.types.isProxy()`; exposing the predicate avoids leaking proxy targets or handlers.
    pub fn is_proxy_value(&self, v: &Value) -> bool {
        self.object_addr(v)
            .is_some_and(|ptr| self.proxies.contains_key(&ptr))
    }

    pub fn shared_buffer_handle(&self, value: &Value) -> Option<SharedBufferHandle> {
        let object = value.as_obj()?;
        let id = *self.shared_buffers.get(&(Rc::as_ptr(object) as usize))?;
        let (max_byte_length, growable) = object.borrow().buffer_limits()?;
        Some(SharedBufferHandle {
            id,
            max_byte_length,
            growable,
        })
    }

    /// Create a realm-local wrapper without snapshotting the shared block's length.
    pub fn make_shared_buffer(&mut self, handle: SharedBufferHandle) -> Value {
        let object = Object::new(self.extra_protos.get("SharedArrayBuffer").cloned());
        let ptr = Rc::as_ptr(&object) as usize;
        self.gc_pin(&object);
        self.array_buffers.insert(ptr, Vec::new());
        object.borrow_mut().exotic = Exotic::SharedArrayBuffer {
            max_byte_length: handle.max_byte_length,
            growable: handle.growable,
        };
        self.shared_buffers.insert(ptr, handle.id);
        Value::Obj(object)
    }

    pub fn is_array_buffer(&self, v: &Value) -> bool {
        matches!(v, Value::Obj(o) if matches!(o.borrow().exotic, Exotic::ArrayBuffer { .. }))
    }

    /// The primitive in the internal slot of a boxed value such as `Object(1)`. `None` for any
    /// other value. Hosts read the slot so that no `valueOf` runs and ordinary objects cost little.
    pub fn boxed_primitive(&self, v: &Value) -> Option<Value> {
        let Value::Obj(object) = v else { return None };
        Some(match &object.borrow().exotic {
            Exotic::BoolWrap(value) => Value::Bool(*value),
            Exotic::NumWrap(value) => Value::Num(*value),
            Exotic::StrWrap(value) => Value::Str((**value).clone()),
            Exotic::SymWrap(value) => Value::Sym(value.clone()),
            Exotic::BigIntWrap(value) => Value::BigInt((**value).clone()),
            _ => return None,
        })
    }

    /// Store a private host intrinsic with the lifetime of its realm. Retired realms and
    /// their host values are collected together once no escaped object/function reaches them.
    pub fn set_realm_value_for_host(&mut self, global: &Value, key: &'static str, value: Value) {
        if let Some(ptr) = self.object_addr(global) {
            self.realm_host_roots
                .entry(ptr)
                .or_default()
                .insert(key, value);
        }
    }

    pub fn realm_value_for_host(&self, global: &Value, key: &str) -> Option<Value> {
        self.realm_host_roots
            .get(&self.object_addr(global)?)?
            .get(key)
            .cloned()
    }

    /// Attach non-JavaScript host data to a realm's lifetime. The resource must not itself own
    /// strong JavaScript values; register those separately with set_realm_value_for_host.
    pub fn set_realm_resource_for_host<T: 'static>(&mut self, global: &Value, resource: Rc<T>) {
        if let Some(ptr) = self.object_addr(global) {
            self.realm_host_resources
                .entry(ptr)
                .or_default()
                .insert(std::any::TypeId::of::<T>(), resource);
        }
    }

    // Both keys are engine-controlled. Use the same fast hashing as the other
    // realm registries and keep a single owner for replacement and retirement.
    #[inline]
    pub fn realm_resource_for_host<T: 'static>(&self, global: &Value) -> Option<Rc<T>> {
        self.realm_host_resources
            .get(&self.object_addr(global)?)?
            .get(&std::any::TypeId::of::<T>())?
            .clone()
            .downcast()
            .ok()
    }

    /// Release the host's ownership of a child realm. Collection preserves a realm while any
    /// escaped object/function reaches its global, prototypes, or lexical environment.
    pub fn retire_realm_for_host(&mut self, global: &Value) {
        if let Some(ptr) = self.object_addr(global) {
            if self.realms.contains_key(&ptr) {
                self.retired_realms.insert(ptr);
            }
        }
    }

    /// Register native graph components for this realm. The callback must only upgrade weak
    /// handles; its returned values are internal graph edges, not external roots.
    pub fn set_gc_groups_for_host(
        &mut self,
        global: &Value,
        provider: Rc<dyn Fn() -> Vec<Vec<Value>>>,
    ) {
        if let Some(ptr) = self.object_addr(global) {
            self.host_gc_groups.insert(ptr, provider);
        }
    }

    /// Evaluate a module in the active realm using the installed host loader.
    pub fn eval_module_for_host(&mut self, source: &str, key: &str) -> Result<Value, Value> {
        self.load_module(key, source).map_err(abrupt_value)
    }

    pub fn set_import_base_for_host(&mut self, base: &str) {
        self.import_base = base.to_string();
        if let Some(realm) = self.realms.get_mut(&(Rc::as_ptr(&self.global) as usize)) {
            realm.import_base = base.to_string();
        }
    }

    /// Opt this realm into the host's V8 Error.stackTraceLimit policy. Hold the intrinsic,
    /// not a mutable global binding or Error.prototype.constructor.
    #[cfg(feature = "embed")]
    pub fn enable_error_stack_limits_for_host(&mut self, constructor: &Value) {
        if let Some(ctor) = constructor.as_obj() {
            if !self.host_state.has::<ErrorStackSources>() {
                self.host_state.put(ErrorStackSources::default());
            }
            self.host_state
                .get_mut::<ErrorStackSources>()
                .unwrap()
                .0
                .insert(Rc::as_ptr(&self.global) as usize, ctor.clone());
        }
    }

    /// Frame names captured when this error was created, without evaluating its JS properties.
    #[cfg(feature = "embed")]
    pub fn error_frames_for_host(&self, value: &Value) -> Option<Value> {
        let object = value.as_obj()?;
        match &object.borrow().exotic {
            Exotic::Error(data) => {
                let names = data.frames.as_ref()?;
                Some(
                    self.make_array(
                        names
                            .iter()
                            .map(|name| name.clone().map_or(Value::Null, Value::str))
                            .collect(),
                    ),
                )
            }
            _ => None,
        }
    }

    /// Run lumen's cycle collector and return the number of reclaimed heap objects.
    pub fn collect_garbage_for_host(&mut self) -> i64 {
        let before = crate::value::live_objects();
        self.gc_collect();
        before.saturating_sub(crate::value::live_objects())
    }

    /// Current number of heap objects tracked by the engine.
    pub fn live_object_count(&self) -> i64 {
        crate::value::live_objects()
    }

    /// Bytes held by this realm's ArrayBuffer backing stores, not its views. Shared
    /// buffers have local wrappers but share one process-wide allocation.
    pub fn array_buffer_storage_bytes(&self) -> usize {
        let mut seen = std::collections::HashSet::new();
        self.array_buffers
            .iter()
            .map(|(ptr, bytes)| match self.shared_buffers.get(ptr) {
                None => bytes.capacity(),
                Some(id) if seen.insert(*id) => {
                    shared_mem_get(*id).map_or(0, |block| block.lock().unwrap().capacity())
                }
                Some(_) => 0,
            })
            .sum()
    }

    /// Queue a zero-argument callback without a derived promise.
    pub fn enqueue_microtask_for_host(&mut self, callback: Value, report_error: Value) {
        let job = Job {
            handler: JobHandler::Callback(callback),
            result: report_error,
            value: Value::Undefined,
            fulfilled: true,
        };
        self.microtasks
            .push_back(job.in_context(&self.async_context));
    }

    /// The current async context: `undefined` until the embedder sets one. Promise reactions and
    /// microtasks capture this value when they are scheduled and run with it restored.
    pub fn capture_async_context(&self) -> Value {
        self.async_context.clone()
    }

    /// Make `context` the current async context and return the previous one. The engine treats
    /// the value as opaque. Callers that switch contexts around a call restore the returned value
    /// afterwards, including when the call throws.
    pub fn exchange_async_context(&mut self, context: Value) -> Value {
        std::mem::replace(&mut self.async_context, context)
    }

    /// Enable lightweight job identity tracking for an embedder that exposes execution IDs.
    /// This does not install promise hooks or change promise optimizations.
    pub fn enable_async_job_tracking(&mut self) {
        self.track_async_jobs = true;
    }

    /// Whether execution is inside a module job. Synchronous requires inherit their caller.
    pub fn evaluating_module(&self) -> bool {
        self.module_body
    }

    /// The current microtask job's identity, or zero outside a job. Nested job execution gets a
    /// different identity and restores the enclosing job's identity on return. Enable tracking
    /// before running user code with [`Interp::enable_async_job_tracking`].
    pub fn current_async_job_id(&self) -> u64 {
        self.active_async_job
    }

    /// The generation of the microtask checkpoint currently executing
    /// (or of the next drain when outside one). Increments whenever the
    /// outermost microtask queue drain completes.
    pub fn current_microtask_checkpoint(&self) -> u64 {
        self.microtask_checkpoint
    }

    /// Install promise lifecycle hooks, replacing any previous set. Passing hooks that are all
    /// `undefined` removes them. While hooks are installed, optimizations that skip observable
    /// promises are disabled, including the shortcut that omits each `await` throwaway promise.
    pub fn set_promise_hooks(&mut self, hooks: PromiseHooks) {
        self.promise_hooks = if hooks.is_empty() {
            None
        } else {
            Some(Box::new(hooks))
        };
    }

    /// Whether promise hooks are installed.
    pub fn promise_hooks_enabled(&self) -> bool {
        self.promise_hooks.is_some()
    }

    /// Exceptions thrown by promise hooks since the last call, oldest first.
    pub fn take_promise_hook_errors(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.promise_hook_errors)
    }

    /// Report `token` from [`Interp::take_destroyed_promises`] once `promise` is freed. The engine
    /// keeps only the token, so tracking never extends the promise's lifetime. A promise can
    /// carry one token; tracking it again replaces the earlier token without reporting it.
    /// Returns `false` if `promise` is not a promise.
    pub fn track_promise_destruction(&mut self, promise: &Value, token: f64) -> bool {
        let Some(object) = promise.as_obj() else {
            return false;
        };
        if !matches!(object.borrow().exotic, Exotic::Promise(_)) {
            return false;
        }
        let registrations = self
            .promise_destroy_tokens
            .get_or_insert_with(|| {
                Rc::new(std::cell::RefCell::new(crate::fasthash::FastMap::default()))
            })
            .clone();
        let key = Rc::as_ptr(object) as usize;
        let tracked = Rc::new(PromiseDestroyToken {
            token: std::cell::Cell::new(Some(token)),
            queue: self.destroyed_promises.clone(),
            registration: Some(key),
            registrations: Rc::downgrade(&registrations),
        });
        let previous = registrations
            .borrow_mut()
            .insert(key, Rc::downgrade(&tracked));
        if let Some(previous) = previous.and_then(|token| token.upgrade()) {
            previous.token.set(None);
        }
        self.install_destroy_token(object, "\u{0}promise-destruction-token", tracked);
        true
    }

    /// Read embedder metadata attached to a promise without retaining that promise. This metadata
    /// is traced as a promise-owned edge by the cycle collector.
    pub fn promise_observer_data(&self, promise: &Value) -> Value {
        let Some(object) = promise.as_obj() else {
            return Value::Undefined;
        };
        let object = object.borrow();
        if !matches!(object.exotic, Exotic::Promise(_)) {
            return Value::Undefined;
        }
        object
            .props
            .get("\u{0}promise-observer-data")
            .map_or(Value::Undefined, |property| property.value())
    }

    /// Set embedder metadata on a promise, including a frozen promise. Returns false for other
    /// values. The hidden property keeps the unobserved promise state at its original size.
    pub fn set_promise_observer_data(&mut self, promise: &Value, data: Value) -> bool {
        let Some(object) = promise.as_obj() else {
            return false;
        };
        let mut object = object.borrow_mut();
        if !matches!(object.exotic, Exotic::Promise(_)) {
            return false;
        }
        object.props.insert(
            "\u{0}promise-observer-data",
            Property::data(data, false, false, false),
        );
        true
    }

    /// Report a token when an ordinary host resource is collected, using the same deferred
    /// queue as promise destruction. The hidden sentinel owns only Rust data and runs no JS.
    /// Returns false for non-objects. Replacing a registration reports the previous token.
    pub fn track_object_destruction(&mut self, object: &Value, token: f64) -> bool {
        let Some(object) = object.as_obj() else {
            return false;
        };
        let tracked = Rc::new(PromiseDestroyToken {
            token: std::cell::Cell::new(Some(token)),
            queue: self.destroyed_promises.clone(),
            registration: None,
            registrations: Default::default(),
        });
        self.install_destroy_token(object, "\u{0}host-destruction-token", tracked);
        true
    }

    fn install_destroy_token(&self, object: &Gc, key: &str, tracked: Rc<PromiseDestroyToken>) {
        let sentinel = self.new_native_fn(
            "",
            0,
            Rc::new(move |_, _, _| {
                let _keep_alive = &tracked;
                Ok(Value::Undefined)
            }),
        );
        object
            .borrow_mut()
            .props
            .insert(key, Property::data(sentinel, false, false, false));
    }

    /// Tokens of tracked promises and host resources freed since the last call, oldest first.
    pub fn take_destroyed_promises(&mut self) -> Vec<f64> {
        std::mem::take(&mut *self.destroyed_promises.borrow_mut())
    }

    /// Call one promise hook, collecting thrown exceptions for the embedder.
    #[cold]
    #[inline(never)]
    pub(crate) fn run_promise_hook(&mut self, kind: PromiseHook, promise: &Value, parent: &Value) {
        let Some(hooks) = &self.promise_hooks else {
            return;
        };
        let hook = match kind {
            PromiseHook::Init => hooks.init.clone(),
            PromiseHook::Before => hooks.before.clone(),
            PromiseHook::After => hooks.after.clone(),
            PromiseHook::Resolve => hooks.resolve.clone(),
        };
        if !hook.is_callable() {
            return;
        }
        let args = [promise.clone(), parent.clone()];
        let argc = if matches!(kind, PromiseHook::Init) {
            2
        } else {
            1
        };
        let result = self.call(hook, Value::Undefined, &args[..argc]);
        if let Err(Abrupt::Throw(error)) = result {
            self.promise_hook_errors.push(error);
        }
    }

    /// Execute all currently queued microtasks synchronously.
    pub fn drain_microtasks_for_host(&mut self) {
        self.drain_microtasks();
    }

    /// `Object.getPrototypeOf(v)` — the value's `[[Prototype]]` (`null` when there is none).
    pub fn prototype_of(&self, v: &Value) -> Value {
        match v.as_obj().and_then(|o| o.borrow().proto.clone()) {
            Some(p) => Value::Obj(p),
            None => Value::Null,
        }
    }

    /// Whether `v` is an Error object (has the error exotic on itself or anywhere up its
    /// prototype chain — so subclass instances count too).
    pub fn is_error_value(&self, v: &Value) -> bool {
        let mut cur = v.as_obj().cloned();
        while let Some(o) = cur {
            if matches!(o.borrow().exotic, Exotic::Error(_)) {
                return true;
            }
            cur = o.borrow().proto.clone();
        }
        false
    }

    /// The `===` (SameValueNonNumeric / strict-equality) predicate, for host addons.
    pub fn values_strict_equal(&self, a: &Value, b: &Value) -> bool {
        self.strict_equals(a, b)
    }

    /// Whether the current native call is a construct (`new`) — a native constructor uses this to
    /// build its instance only under `new`.
    pub fn is_constructing(&self) -> bool {
        self.constructing
    }

    /// A fresh object with an explicit `[[Prototype]]` (`null` → no prototype). For host addons
    /// creating instances with a class's prototype.
    pub fn new_object_with_proto(&self, proto: &Value) -> Value {
        Value::Obj(Object::new(proto.as_obj().cloned()))
    }

    /// Check the internal brand without consulting user-controlled properties.
    #[inline]
    pub fn host_handle_id(&self, handle: &Value, kind: u8) -> Option<u64> {
        match handle.as_obj()?.borrow().exotic {
            Exotic::HostHandle { kind: actual, id } if actual == kind => Some(id),
            _ => None,
        }
    }

    /// Mark a native function as a constructor and wire up its `prototype`/`constructor` link, so
    /// `new ctor()` is legal and instances inherit from `proto`. Both links are non-enumerable,
    /// as for a JS `class`.
    pub fn set_constructor_prototype(&self, ctor: &Value, proto: &Value) {
        if let Some(c) = ctor.as_obj() {
            c.borrow_mut().is_constructor = true;
            c.borrow_mut().props.insert(
                "prototype",
                Property::data(proto.clone(), false, false, false),
            );
        }
        if let Some(p) = proto.as_obj() {
            p.borrow_mut().props.insert(
                "constructor",
                Property::data(ctor.clone(), true, false, true),
            );
        }
    }

    /// Define an accessor (getter/setter) property on `target`. For host addons registering class
    /// accessors (`napi_define_class` with getter/setter descriptors).
    pub fn define_accessor_value(
        &self,
        target: &Value,
        name: &str,
        get: Option<Value>,
        set: Option<Value>,
        enumerable: bool,
    ) {
        if let Some(o) = target.as_obj() {
            o.borrow_mut()
                .props
                .insert(name, Property::accessor_prop(get, set, enumerable, true));
        }
    }

    /// A TypedArray's `(napi element-type code, byte length, data pointer)`, or `None` for a
    /// non-typed-array or a shared buffer. The pointer aliases the live backing store; it is valid until the buffer
    /// is resized or detached. For `napi_get_typedarray_info`.
    pub fn typed_array_raw(&mut self, v: &Value) -> Option<(u8, usize, *mut u8)> {
        let obj = v.as_obj()?;
        let info = self
            .typed_arrays
            .get(&(Rc::as_ptr(obj) as usize))
            .copied()?;
        // A shared allocation can move on another thread after the lock is released.
        if self.shared_buffers.contains_key(&info.buffer) {
            return None;
        }
        let len = self.ta_len(&info)?;
        let (code, elem) = match info.kind {
            crate::value::TaKind::I8 => (0u8, 1usize),
            crate::value::TaKind::U8 => (1, 1),
            crate::value::TaKind::U8Clamped => (2, 1),
            crate::value::TaKind::I16 => (3, 2),
            crate::value::TaKind::U16 => (4, 2),
            crate::value::TaKind::I32 => (5, 4),
            crate::value::TaKind::U32 => (6, 4),
            crate::value::TaKind::F32 => (7, 4),
            crate::value::TaKind::F64 => (8, 8),
            crate::value::TaKind::I64 => (9, 8),
            crate::value::TaKind::U64 => (10, 8),
            crate::value::TaKind::F16 => (1, 2), // no N-API code for float16; report bytes
        };
        let byte_len = len * elem;
        let buf = self.array_buffers.get_mut(&info.buffer)?;
        let ptr = unsafe { buf.as_mut_ptr().add(info.offset) };
        Some((code, byte_len, ptr))
    }

    /// Build the generator/iterator object whose `next`/`return`/`throw` drive its coroutine (stored
    /// separately in `self.generators`).
    fn make_generator(&mut self, is_async: bool, gen_proto: Option<Value>) -> Value {
        // GetPrototypeFromConstructor: the instance's [[Prototype]] is the generator function's
        // `.prototype` (which chains to %GeneratorPrototype% / %AsyncGeneratorPrototype%, where
        // next/return/throw and @@asyncIterator live), else the intrinsic directly.
        let intrinsic = if is_async {
            "%AsyncGeneratorPrototype%"
        } else {
            "%GeneratorPrototype%"
        };
        let proto = match gen_proto {
            Some(Value::Obj(o)) => Some(o),
            _ => self.extra_protos.get(intrinsic).cloned(),
        }
        .or_else(|| Some(self.object_proto.clone()));
        Value::Obj(Object::new(proto))
    }

    /// Observe cooperative interpreter safepoints without sharing engine values across threads.
    #[cfg(feature = "embed")]
    pub fn set_sample_hook(&mut self, hook: impl Fn(&Self) + Send + Sync + 'static) {
        self.sample_hook = Some(Box::new(hook));
    }

    #[cfg(feature = "embed")]
    pub fn allocated_object_bytes(&self) -> u64 {
        crate::value::allocated_object_bytes()
    }

    #[cfg(feature = "embed")]
    pub fn sample_stack(&self, depth: usize) -> Vec<String> {
        self.reflected_frames()
            .iter()
            .rev()
            .take(depth)
            .map(|frame| {
                let callee = frame.callee();
                let name = callee
                    .try_borrow()
                    .ok()
                    .and_then(|b| b.props.get("name").map(|p| p.value()));
                match name {
                    Some(Value::Str(s)) => s.to_string(),
                    _ => String::new(),
                }
            })
            .collect()
    }

    /// Attach a shared interrupt flag checked at loop/call/Wasm safepoints.
    #[cfg(feature = "embed")]
    pub(crate) fn set_interrupt_flag(
        &mut self,
        flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        self.interrupt_ptr = std::sync::Arc::as_ptr(&flag);
        self.interrupt = Some(flag);
    }

    /// Invoke under the earliest enclosing deadline. None indicates timeout.
    pub fn invoke_with_timeout(
        &mut self,
        callback: Value,
        millis: u32,
    ) -> Option<Result<Value, Value>> {
        let end = std::time::Instant::now() + std::time::Duration::from_millis(millis.into());
        let outer = DEADLINE.get();
        DEADLINE.set(Some(outer.map_or(end, |d| d.min(end))));
        // Compiled back edges only poll the worker flag. Use bytecode safepoints here.
        let tier = self.tier;
        if tier == crate::bytecode::Tier::Jit {
            self.tier = crate::bytecode::Tier::Bytecode;
        }
        let result = self.invoke(callback, Value::Undefined, &[]);
        self.tier = tier;
        DEADLINE.set(outer);
        (std::time::Instant::now() < end).then_some(result)
    }

    /// Whether an external interrupt (e.g. `Worker.terminate()`) has been requested.
    #[inline]
    pub fn is_interrupted(&self) -> bool {
        // SAFETY: `interrupt_ptr` points either to the `'static` `NO_INTERRUPT` or to the
        // `Arc<AtomicBool>` owned by `self.interrupt` for the entire lifetime of `self`.
        self.execution_cancelled()
            || deadline_elapsed()
            || unsafe { (*self.interrupt_ptr).load(std::sync::atomic::Ordering::Relaxed) }
    }

    #[inline]
    pub(crate) fn check_interrupt(&self) -> Result<(), Abrupt> {
        if self.is_interrupted() {
            Err(Abrupt::Terminate)
        } else {
            Ok(())
        }
    }

    /// Invoke a native callable (bare `fn` or data-carrying closure) — the shared body for the
    /// call/construct/super dispatch paths.
    pub(crate) fn dispatch_native(
        &mut self,
        call: &Callable,
        this: Value,
        args: &[Value],
    ) -> Result<Value, Abrupt> {
        let res = match call {
            Callable::Native(f) => f(self, this, args),
            Callable::NativeData(data) => {
                let f = data.func.clone();
                f(self, this, args)
            }
            _ => unreachable!("dispatch_native on a non-native callable"),
        };
        match res {
            Ok(_) if self.is_interrupted() => Err(Abrupt::Terminate),
            Ok(v) => Ok(v),
            Err(_) if self.is_interrupted() => Err(Abrupt::Terminate),
            Err(e) => Err(Abrupt::Throw(e)),
        }
    }

    /// A function `Value` backed by a data-carrying native closure — the embedder API for host
    /// functions that must capture state (N-API callbacks carrying a C fn pointer + `void*`).
    pub fn new_native_fn(
        &self,
        name: &str,
        len: usize,
        f: std::rc::Rc<crate::value::NativeClosure>,
    ) -> Value {
        Value::Obj(self.make_native_closure(name, len, f))
    }

    /// A function object backed by a data-carrying native closure (see [`NativeClosure`]). Like
    /// [`make_native`], but the callable can capture host state (used for N-API functions).
    pub fn make_native_closure(
        &self,
        name: &str,
        len: usize,
        f: std::rc::Rc<crate::value::NativeClosure>,
    ) -> Gc {
        let obj = Object::new(Some(self.function_proto.clone()));
        {
            let mut b = obj.borrow_mut();
            b.call = Callable::NativeData(Rc::new(crate::value::NativeCallable { func: f }));
            b.props.insert(
                "length",
                Property::data(Value::Num(len as f64), false, false, true),
            );
            b.props
                .insert("name", Property::data(Value::str(name), false, false, true));
        }
        obj
    }

    pub fn make_native(&self, name: &str, len: usize, f: NativeFn) -> Gc {
        let props = Self::function_props(len, Value::str(name), false, false);
        let obj = Object::new_with_parts(Some(self.function_proto.clone()), props, Exotic::None);
        obj.borrow_mut().call = Callable::Native(f);
        obj
    }

    /// Define a native method on `target` (non-enumerable, as built-ins are).
    pub fn def_method(&self, target: &Gc, name: &str, len: usize, f: NativeFn) {
        let func = self.make_native(name, len, f);
        target
            .borrow_mut()
            .props
            .insert(name, Property::builtin(Value::Obj(func)));
    }

    /// Embedder host state (typed per-subsystem slots + the resource table). This is how a
    /// native fn reaches Rust state: `NativeFn` is a bare `fn` pointer and cannot capture.
    pub fn op_state(&mut self) -> &mut crate::host::OpState {
        &mut self.host_state
    }

    /// Enable an optional per-engine source-validated parse cache. Cache I/O failures after
    /// initialization fall back to parsing; they never change JavaScript execution.
    pub fn enable_compile_cache(
        &mut self,
        directory: &std::path::Path,
    ) -> std::io::Result<std::path::PathBuf> {
        if self.compile_cache.is_none() {
            self.compile_cache = Some(crate::compile_cache::CompileCache::new(directory)?);
        }
        Ok(self.compile_cache.as_ref().unwrap().directory().to_owned())
    }

    /// The active build-specific directory, or None when caching is disabled.
    pub fn compile_cache_directory(&self) -> Option<&std::path::Path> {
        self.compile_cache.as_ref().map(|cache| cache.directory())
    }

    pub(crate) fn parse_cached(
        &self,
        source: &str,
        module: bool,
    ) -> Result<Vec<crate::ast::Stmt>, crate::parser::ParseError> {
        match &self.compile_cache {
            Some(cache) => cache.parse(source, module),
            None => crate::compile_cache::parse(source, module),
        }
    }

    /// Shorthand for `op_state().get_mut::<T>()`.
    pub fn host_mut<T: std::any::Any>(&mut self) -> Option<&mut T> {
        self.host_state.get_mut()
    }

    /// Shorthand for `op_state().resources`.
    pub fn resource_table(&mut self) -> &mut crate::host::ResourceTable {
        &mut self.host_state.resources
    }

    /// [`call`](Interp::call) with an abrupt completion lowered to the thrown value — the
    /// shape a [`NativeFn`] returns, for native fns that call back into JS.
    pub fn invoke(&mut self, callee: Value, this: Value, args: &[Value]) -> Result<Value, Value> {
        self.call(callee, this, args).map_err(abrupt_value)
    }

    /// [`construct`](Interp::construct) with an abrupt completion lowered to the thrown value —
    /// the embed-friendly `new callee(...args)` (used by N-API's `napi_new_instance` /
    /// `napi_create_promise`).
    pub fn construct_value(&mut self, callee: Value, args: &[Value]) -> Result<Value, Value> {
        self.construct(callee, args).map_err(abrupt_value)
    }

    /// ToNumber with the abrupt completion lowered to the thrown value (see [`invoke`]).
    /// Conversions can throw: they may run user `valueOf`/`toString`.
    pub fn coerce_number(&mut self, v: &Value) -> Result<f64, Value> {
        self.to_number(v).map_err(abrupt_value)
    }

    /// ToString with the abrupt completion lowered to the thrown value (see [`invoke`]).
    pub fn coerce_string(&mut self, v: &Value) -> Result<Rc<str>, Value> {
        self.to_string(v).map(|s| (&s).into()).map_err(abrupt_value)
    }

    /// Borrow a Uint8Array view for a synchronous host operation. Shared
    /// buffers need a snapshot because another agent may write concurrently.
    pub fn uint8array_bytes(&self, v: &Value) -> Option<std::borrow::Cow<'_, [u8]>> {
        use std::borrow::Cow;
        let info = self.typed_arrays.get(&(Rc::as_ptr(v.as_obj()?) as usize))?;
        if !matches!(info.kind, crate::value::TaKind::U8) {
            return None;
        }
        let len = self.ta_len(info)?;
        if self.shared_buffers.contains_key(&info.buffer) {
            return self.ta_read_bytes(info, 0, len).map(Cow::Owned);
        }
        let buf = self.array_buffers.get(&info.buffer)?;
        Some(Cow::Borrowed(&buf[info.offset..info.offset + len]))
    }

    /// The bytes a TypedArray view covers (`None` when `v` isn't a typed array or its buffer
    /// is detached). The embedder's binary bridge: encoders/crypto/fetch move bytes through
    /// this.
    pub fn typed_array_bytes(&self, v: &Value) -> Option<Vec<u8>> {
        let obj = v.as_obj()?;
        let info = self
            .typed_arrays
            .get(&(Rc::as_ptr(obj) as usize))
            .copied()?;
        let len = self.ta_len(&info)?;
        self.ta_read_bytes(&info, 0, len)
    }

    /// Overwrite a TypedArray's covered bytes from the start (a write past the view's end is
    /// a bounds-checked no-op, matching the engine's internal write semantics). `false` when
    /// `v` isn't a typed array.
    pub fn typed_array_set_bytes(&mut self, v: &Value, bytes: &[u8]) -> bool {
        let Some(obj) = v.as_obj() else {
            return false;
        };
        let Some(info) = self.typed_arrays.get(&(Rc::as_ptr(obj) as usize)).copied() else {
            return false;
        };
        self.ta_write_bytes(&info, 0, bytes);
        true
    }

    /// A fresh `Uint8Array` holding `bytes`, constructed through the realm's own
    /// `Uint8Array` constructor.
    pub fn make_uint8array(&mut self, bytes: &[u8]) -> Result<Value, Value> {
        let global = Value::Obj(self.global.clone());
        let ctor = self
            .get_member(&global, "Uint8Array")
            .map_err(abrupt_value)?;
        let ta = self
            .construct(ctor, &[Value::Num(bytes.len() as f64)])
            .map_err(abrupt_value)?;
        self.typed_array_set_bytes(&ta, bytes);
        Ok(ta)
    }

    pub(crate) fn make_function(&self, func: Rc<Function>, env: Env) -> Value {
        self.make_named_function(func, env, None)
    }

    fn function_map(func: &Function, has_prototype: bool) -> &Props {
        func.fn_maps.get_or_init(|| {
            let arity = func
                .params
                .iter()
                .take_while(|p| p.default.is_none() && !p.rest)
                .count();
            Self::function_props(
                arity,
                Value::str(func.name.as_deref().unwrap_or_default()),
                func.has_activation_properties(),
                has_prototype,
            )
        })
    }

    fn function_props(arity: usize, name: Value, activation: bool, has_prototype: bool) -> Props {
        // Distinct functions have the same initial descriptors. Share only
        // primitive placeholders across realms, never names or object edges.
        use crate::value::{fn_key, Props};
        thread_local! {
            static BASE: Props = {
                let mut map = Props::new();
                for key in [fn_key(0), fn_key(1)] {
                    map.insert(key, Property::data(Value::Undefined, false, false, true));
                }
                map
            };
            static ACTIVATION: Props = {
                let mut map = BASE.with(Clone::clone);
                for key in [fn_key(4), fn_key(5)] {
                    map.insert(key, Property::activation());
                }
                map.insert(fn_key(2), Property::data(Value::Undefined, true, false, false));
                map
            };
            static WITH_PROTOTYPE: Props = {
                let mut map = BASE.with(Clone::clone);
                map.insert(fn_key(2), Property::data(Value::Undefined, true, false, false));
                map
            };
        }
        let mut p = if activation {
            ACTIVATION.with(Clone::clone)
        } else if has_prototype {
            WITH_PROTOTYPE.with(Clone::clone)
        } else {
            BASE.with(Clone::clone)
        };
        p.entry_at_mut(0)
            .unwrap()
            .1
            .set_value(Value::Num(arity as f64));
        p.entry_at_mut(1).unwrap().1.set_value(name);
        p
    }

    #[cfg(target_arch = "x86_64")]
    fn local_function(
        func: Rc<Function>,
        env: Env,
        fn_proto: Gc,
        object_proto: Gc,
        inferred_name: Option<&Value>,
    ) -> Value {
        Self::function_map(&func, true);
        let obj = Object::new(Some(fn_proto));
        crate::value::Props::defer_function_properties(
            &obj,
            func.clone(),
            object_proto,
            inferred_name.cloned(),
        );
        let mut object = obj.borrow_mut();
        object.call = Callable::user(func, env);
        object.is_constructor = true;
        drop(object);
        Value::Obj(obj)
    }

    pub(crate) fn make_named_function(
        &self,
        func: Rc<Function>,
        env: Env,
        inferred_name: Option<&Value>,
    ) -> Value {
        let is_arrow = func.is_arrow;
        let is_method = func.is_method;
        let is_generator = func.is_generator;
        let is_async = func.is_async;
        // A generator / async / async-generator function object's [[Prototype]] is the matching
        // intrinsic (%GeneratorFunction.prototype% etc.), not %Function.prototype%. Async arrows
        // use %AsyncFunction.prototype% too.
        let fn_proto = match (is_arrow, is_async, is_generator) {
            (false, false, true) => self.extra_protos.get("%GeneratorFunction.prototype%"),
            (_, true, false) => self.extra_protos.get("%AsyncFunction.prototype%"),
            (false, true, true) => self.extra_protos.get("%AsyncGeneratorFunction.prototype%"),
            _ => None,
        }
        .cloned()
        .unwrap_or_else(|| self.function_proto.clone());
        // A `prototype` is present on ordinary functions and on generators — sync OR async (even
        // generator methods); arrows, plain async functions, and concise methods/getters/setters have
        // none. A generator's `.prototype` chains to %GeneratorPrototype% / %AsyncGeneratorPrototype%
        // (an ordinary function's is a plain object). Only ordinary functions are constructors.
        let has_prototype = !is_arrow && (is_generator || (!is_async && !is_method));
        #[cfg(target_arch = "x86_64")]
        // Global functions are long lived and often used as constructors.
        // Keep their maps directly readable by native property probes.
        if has_prototype && !is_generator && !Rc::ptr_eq(&env, &self.global_env) {
            return Self::local_function(
                func,
                env,
                fn_proto,
                self.object_proto.clone(),
                inferred_name,
            );
        }
        let mut props = Self::function_map(&func, has_prototype).clone();
        // NamedEvaluation applies only to anonymous expressions. Patch the
        // fresh map, leaving the shared template and descriptor flags intact.
        if let Some(name) = inferred_name {
            debug_assert!(func.name.is_none() && matches!(name, Value::Str(_)));
            props
                .entry_at_mut(1)
                .expect("name slot")
                .1
                .set_value(name.clone());
        }
        let obj = Object::new_with_parts(Some(fn_proto), props, Exotic::None);
        obj.borrow_mut().call = Callable::user(func.clone(), env);
        if has_prototype {
            let proto_parent = match (is_generator, is_async) {
                (true, false) => self.extra_protos.get("%GeneratorPrototype%").cloned(),
                (true, true) => self.extra_protos.get("%AsyncGeneratorPrototype%").cloned(),
                _ => None,
            }
            .or_else(|| Some(self.object_proto.clone()));
            // Generator prototypes inherit their methods and have no own constructor.
            let props = if is_generator {
                Props::new()
            } else {
                Props::constructor_prototype(obj.clone())
            };
            let proto = Object::new_with_parts(proto_parent, props, Exotic::None);
            // `prototype` ends the template, after `arguments` and `caller` if present.
            let prototype_slot = if func.has_activation_properties() {
                4
            } else {
                2
            };
            obj.borrow_mut()
                .props
                .entry_at_mut(prototype_slot)
                .expect("prototype slot")
                .1
                .set_value(Value::Obj(proto));
        }
        if !is_arrow && !is_method && !is_async && !is_generator {
            obj.borrow_mut().is_constructor = true;
        }
        Value::Obj(obj)
    }

    // ----- property access --------------------------------------------------------------------

    /// Get `base[key]`, walking the prototype chain and invoking getters. Primitive bases are
    /// handled by routing to their wrapper prototype (and string index/length specially). The
    /// receiver defaults to `base`.
    #[inline]
    pub fn get_member(&mut self, base: &Value, key: &str) -> Result<Value, Abrupt> {
        // Follow short ordinary chains without allocating cache entries for transient
        // names. Release all borrows before any getter or proxy can run with the receiver.
        if let Value::Obj(object) = base {
            if let Some(value) = Self::plain_data_read(object, key, 3) {
                // Native array operations can repeat this fast path without entering JS.
                self.poll_execution()?;
                return Ok(value);
            }
        }
        self.get_member_recv(base, key, base.clone())
    }

    #[inline]
    pub(crate) fn plain_data_read(object: &Gc, key: &str, remaining: u8) -> Option<Value> {
        let object = object.borrow();
        if !object.ic_plain.get() || !matches!(object.exotic, Exotic::None | Exotic::Array) {
            return None;
        }
        if let Some(property) = object.props.get(key) {
            return (!property.accessor()).then(|| property.value());
        }
        match &object.proto {
            None => Some(Value::Undefined),
            Some(proto) if remaining > 0 => Self::plain_data_read(proto, key, remaining - 1),
            Some(_) => None,
        }
    }

    /// Whether `o` may take the dense element fast paths: a plain object or array — not an
    /// exotic (wrapper/arguments), module namespace, or deferred namespace, whose reads/writes
    /// have extra semantics the fast paths would skip. (Typed arrays and proxies keep their
    /// indexed data out of `props`, so a dense hit on them is impossible and they need no guard.)
    #[inline]
    /// Whether appending a NEW element to array `o` can skip the OrdinarySet prototype walk:
    /// `o`'s prototype is exactly the realm's `Array.prototype` and the protector proof holds
    /// (see [`Interp::elems_protector`]). The caller has already verified `o` itself.
    pub(crate) fn array_append_unshadowed(&self, o: &Gc) -> bool {
        {
            let b = o.borrow();
            match b.proto.as_ref() {
                Some(p) if Rc::ptr_eq(p, &self.array_proto) => {}
                _ => return false,
            }
        }
        self.array_prototypes_unshadowed()
    }

    /// Realm-wide half of [`Self::array_append_unshadowed`]. Callers that already hold and have
    /// validated an array receiver can use this without releasing and re-borrowing it merely to
    /// repeat the prototype identity check.
    #[inline]
    pub(crate) fn array_prototypes_unshadowed(&self) -> bool {
        let epoch = crate::value::proto_epoch();
        if epoch == u32::MAX {
            return false; // permanently invalidated — never trust the cache
        }
        let (e, ok) = self.elems_protector.get();
        if e == epoch {
            return ok;
        }
        let no_index_keys = |g: &Gc| {
            g.borrow().props.iter().all(|(k, _)| {
                !k.as_bytes().first().is_some_and(|b| b.is_ascii_digit())
                    || crate::value::canonical_index(k).is_none()
            })
        };
        let ap = &self.array_proto;
        let op = &self.object_proto;
        let ok = self.ordinary_get_ptr(Rc::as_ptr(ap) as usize)
            && self.ordinary_get_ptr(Rc::as_ptr(op) as usize)
            && matches!(ap.borrow().proto.as_ref(), Some(p) if Rc::ptr_eq(p, op))
            && op.borrow().proto.is_none()
            && matches!(op.borrow().exotic, Exotic::None)
            && no_index_keys(ap)
            && no_index_keys(op)
            && {
                // Future structural inserts on either proto must bump the epoch this proof is
                // keyed on (plain `Array.prototype[0] = v` isn't a defineProperty).
                ap.borrow().props.mark_proto();
                op.borrow().props.mark_proto();
                true
            };
        self.elems_protector.set((epoch, ok));
        ok
    }

    /// `o[n]` read fast path. `None` requests ordinary lookup; only a proven
    /// miss on the receiver and its prototype chain yields `Some(Undefined)`.
    #[inline]
    pub(crate) fn fast_get_elem(&mut self, o: &Gc, n: f64) -> Option<Value> {
        let b = o.borrow();
        // As in the generated element probe, only side-table receivers
        // need a lookup. Proxies and namespaces must use the generic path.
        if !b.ic_plain.get() {
            return self.fast_typed_array_get(o, n);
        }
        if !matches!(b.exotic, Exotic::Array | Exotic::None)
            || n.trunc() != n
            || !(0.0..u32::MAX as f64).contains(&n)
        {
            return None;
        }
        // One-load mirror hit (see `Props::mirror`); a miss only means "answer classically".
        if let Some(f) = b.props.mirror_get(n as u32) {
            return Some(Value::Num(f));
        }
        if let Some(p) = b.props.get_index(n as u32) {
            return (!p.accessor()).then(|| p.value());
        }
        if !matches!(b.exotic, Exotic::Array) || !b.props.eager_storage() {
            return None;
        }
        if let Some(p) = b.props.far_index(n as u32) {
            return (!p.accessor()).then(|| p.value());
        }
        (matches!(&b.proto, Some(p) if Rc::ptr_eq(p, &self.array_proto))
            && self.array_prototypes_unshadowed())
            .then_some(Value::Undefined)
    }

    /// `o[n] = v` write fast path: overwrite an existing own writable dense data element.
    /// Correct regardless of the prototype chain — an own writable data property always wins
    /// OrdinarySet. Returns the value back on miss so the caller runs the generic path.
    #[inline]
    pub(crate) fn fast_set_elem(&mut self, o: &Gc, n: f64, mut v: Value) -> Result<(), Value> {
        if let Value::Num(value) = v {
            if !self.typed_arrays.is_empty() && self.fast_typed_array_set(o, n, value) {
                return Ok(());
            }
        }
        if n.trunc() != n || !(0.0..u32::MAX as f64).contains(&n) {
            return Err(v);
        }
        if (!self.module_ns.is_empty() || !self.deferred_ns.is_empty()) && {
            let ptr = Rc::as_ptr(o) as usize;
            self.module_ns.contains_key(&ptr) || self.deferred_ns.contains_key(&ptr)
        } {
            return Err(v);
        }
        let n = n as u32;
        let mut b = o.borrow_mut();
        if !matches!(b.exotic, Exotic::Array | Exotic::None) {
            return Err(v);
        }
        // Mirror-coherent overwrite (does NOT invalidate the mirror like a raw mutable borrow).
        match b.props.set_index_value(n, v) {
            Ok(()) => return Ok(()),
            Err(back) => v = back,
        }
        // A fresh dense element is the other overwhelmingly common array write. The protector
        // proof executes no JS, so all receiver validation and the eventual commit can safely
        // remain under this single borrow.
        if !matches!(b.exotic, Exotic::Array)
            || !b.extensible
            || !matches!(b.proto.as_ref(), Some(p) if Rc::ptr_eq(p, &self.array_proto))
            || !self.array_prototypes_unshadowed()
        {
            return Err(v);
        }
        let Some((old_len, length_writable)) =
            b.props.length_property().and_then(|p| match p.value() {
                Value::Num(len) => Some((len, p.writable())),
                _ => None,
            })
        else {
            return Err(v);
        };
        if n as f64 >= old_len && !length_writable {
            return Err(v);
        }
        // Sequential growth is the common case and `try_append_element` only needs to
        // validate the dense frontier. Keep the more general hole/padding machinery as
        // the fallback for out-of-order writes.
        let prop = b.props.try_append_element(n, Property::plain(v)).err();
        let result = match prop {
            None => Ok(()),
            Some(prop) => b.props.try_define_dense_element(n, prop),
        };
        match result {
            Ok(()) => {
                if n as f64 >= old_len {
                    b.props
                        .get_mut("length")
                        .expect("array has own length")
                        .set_value(Value::Num(n as f64 + 1.0));
                }
                Ok(())
            }
            Err(prop) => Err(prop.into_value()),
        }
    }

    /// `obj.name` read with a per-site inline cache (bytecode `GetProp`/`GetMethod`). The cache
    /// holds where `name` was last found at this site: an own `entries` slot, or a slot on the
    /// object `depth` prototype hops up (methods!). A hit re-validates everything it relies on —
    /// each hop below the holder is hash-checked to still lack an own `name`, the holder slot is
    /// key-compared — so staleness costs a re-derivation, never a wrong answer. Anything not a
    /// plain data property on an ordinary (or array) chain falls through to full `[[Get]]`.
    pub(crate) fn get_prop_ic(
        &mut self,
        base: &Value,
        name: &Rc<str>,
        cache: &std::cell::Cell<crate::bytecode::IcState>,
    ) -> Result<Value, Abrupt> {
        match base {
            Value::Obj(o) => {
                let mut getter = None;
                if let Some(v) = self.lookup_ic(o, name, cache, &mut getter) {
                    return Ok(v);
                }
                // The walk has released all object borrows. Invoke the live
                // getter with the original receiver, without a second lookup.
                if let Some(getter) = getter {
                    return self.call_accessor(getter, base.clone(), &[]);
                }
            }
            // Primitive receivers: named non-index reads (`"x".replace`, `(1).toFixed`) resolve
            // on the wrapper prototype chain — cache that walk too. `length` and numeric keys
            // have primitive-specific handling in get_member; symbols get description handling.
            Value::Str(_) | Value::Num(_) | Value::Bool(_)
                if name.as_ref() != "length"
                    && name.as_ref() != "description"
                    && !name.as_bytes().first().is_some_and(|b| b.is_ascii_digit()) =>
            {
                let proto = match base {
                    Value::Str(_) => self.string_proto.clone(),
                    Value::Num(_) => self.number_proto.clone(),
                    _ => self.boolean_proto.clone(),
                };
                if let Some(v) = self.try_ic_get(&proto, name, cache) {
                    return Ok(v);
                }
            }
            _ => {}
        }
        self.get_member(base, name)
    }

    /// A runtime string has no fixed-name cache site. Never use its
    /// transient address as a stub key. Walk ordinary objects directly,
    /// dropping every borrow before a getter or proxy can run.
    pub(crate) fn get_prop_keyed(&mut self, base: &Value, name: &str) -> Result<Value, Abrupt> {
        if let Value::Obj(receiver) = base {
            let mut current = Rc::as_ptr(receiver);
            for _ in 0..=crate::bytecode::IC_MAX_DEPTH {
                // SAFETY: receiver owns the live chain and this loop never invokes JS.
                let object = unsafe { (*current).borrow() };
                if !object.ic_plain.get() || !matches!(object.exotic, Exotic::None) {
                    break;
                }
                if let Some(p) = object.props.get_keyed(name) {
                    if p.accessor() {
                        break;
                    }
                    return Ok(p.value());
                }
                let Some(parent) = &object.proto else {
                    return Ok(Value::Undefined);
                };
                current = Rc::as_ptr(parent);
            }
        }
        self.get_member(base, name)
    }

    /// Whether object pointer `ptr` (holding `b`) reads like an ordinary object for IC purposes.
    /// `Exotic::Array` is allowed: array *named* reads are ordinary (`length` is a real stored
    /// property); everything else exotic (string wrappers, arguments, …) and anything in a side
    /// table (proxy, namespace, typed array) is not.
    #[inline]
    fn ic_plain_ptr(&self, _ptr: usize, b: &Object) -> bool {
        // StrWrap (String.prototype, string wrapper objects): index and `length` reads are
        // exotic-provided and never live in `entries`, and StrWrap maps are NOT `elem_mode`,
        // so named entries stay shape-pinned — a named non-index IC over one is as sound as
        // over an ordinary object.
        // Iterator slots and opaque embedder tokens do not intercept named reads.
        matches!(
            b.exotic,
            Exotic::None
                | Exotic::HostHandle { .. }
                | Exotic::Array
                | Exotic::StrWrap(_)
                | Exotic::IteratorHelper(_)
                | Exotic::ArrayIterator(_)
        ) && b.ic_plain.get()
    }

    #[inline]
    fn stub_lookup(&self, shape: u32, name: &Rc<str>) -> Option<crate::bytecode::IcState> {
        let cache = self.stub_cache.borrow();
        let entry = cache[stub_slot(shape, name)].as_ref()?;
        (entry.st.recv_shape == shape && Rc::ptr_eq(&entry.name, name)).then_some(entry.st)
    }

    #[inline]
    fn stub_insert(&self, name: &Rc<str>, st: crate::bytecode::IcState) {
        self.stub_cache.borrow_mut()[stub_slot(st.recv_shape, name)] = Some(StubEntry {
            name: name.clone(),
            st,
        });
    }

    /// The `GetProp`/`GetMethod` inline-cache fast path; `None` means "take the slow path".
    ///
    /// The prototype chain is walked by raw pointer with no `Gc` clones: every object on it is
    /// transitively kept alive by `o` (which the caller holds) for the duration of this call, and
    /// nothing mutates the chain here, so the pointers stay valid — this removes a refcount
    /// bump+drop per hop on every property access.
    #[inline(always)]
    pub(crate) fn try_ic_get(
        &self,
        o: &Gc,
        name: &Rc<str>,
        cache: &std::cell::Cell<crate::bytecode::IcState>,
    ) -> Option<Value> {
        self.lookup_ic(o, name, cache, &mut None)
    }

    #[inline(always)]
    fn lookup_ic(
        &self,
        o: &Gc,
        name: &Rc<str>,
        cache: &std::cell::Cell<crate::bytecode::IcState>,
        getter: &mut Option<Value>,
    ) -> Option<Value> {
        let shape = o.borrow().props.shape();
        for k in 0..crate::bytecode::PROP_IC_WAYS {
            let st = self.ic_way(cache, k).get();
            if st.recv_shape == shape {
                if let Some(v) = self.ic_shape_probe(o, name, st) {
                    return Some(v);
                }
            }
        }
        if let Some(st) = self.stub_lookup(shape, name) {
            if let Some(v) = self.ic_shape_probe(o, name, st) {
                self.ic_insert(cache, st);
                return Some(v);
            }
        }
        self.ic_get_rederive(o, name, cache, getter)
    }

    /// Cache way `k` of a property site (sites allocate `PROP_IC_WAYS` consecutive cells — see
    /// `Compiler::new_cache`, which keeps this pointer step in bounds).
    #[inline]
    pub(crate) fn ic_way<'a>(
        &self,
        cache: &'a std::cell::Cell<crate::bytecode::IcState>,
        k: usize,
    ) -> &'a std::cell::Cell<crate::bytecode::IcState> {
        debug_assert!(k < crate::bytecode::PROP_IC_WAYS);
        unsafe { &*(cache as *const std::cell::Cell<crate::bytecode::IcState>).add(k) }
    }

    /// Install `st` as way 1 of the site, demoting the existing ways one step (LRU-ish: a site
    /// cycling through up to `PROP_IC_WAYS` shapes keeps them all resident).
    #[inline]
    pub(crate) fn ic_insert(
        &self,
        cache: &std::cell::Cell<crate::bytecode::IcState>,
        st: crate::bytecode::IcState,
    ) {
        for k in (1..crate::bytecode::PROP_IC_WAYS).rev() {
            self.ic_way(cache, k).set(self.ic_way(cache, k - 1).get());
        }
        cache.set(st);
    }

    /// One way's shape fast path: a `depth == 0` (own), `depth == 1` (immediate-prototype, e.g.
    /// a method), or `depth == 2` (a subclass hierarchy hop — needs the recorded `mid_shape`)
    /// hit on non-exotic ordinary objects validates by shape-id compares alone — no per-hop
    /// key or hash checks. Shapes are shared across structurally-identical objects, so an id
    /// recorded from one instance validates the same slot on any sibling instance; a shape
    /// match on a non-holder hop proves it still *lacks* the name. Protos are re-followed
    /// live and every hop's shape re-checked, so a proto swap or hop mutation is caught.
    /// `None` = miss (no side effects): arrays-as-holders, deeper chains, accessors.
    #[inline(always)]
    fn ic_shape_probe(
        &self,
        receiver: &Gc,
        name: &str,
        st: crate::bytecode::IcState,
    ) -> Option<Value> {
        use crate::bytecode::{IC_ABSENT, IC_ARR_KEYCHK, IC_EMPTY};
        let head = Rc::as_ptr(receiver);
        // Cached absence: re-walk the live chain, validating each level's shape (and the same
        // plainness/exotic gates a rederive would demand). All shapes matching proves the key
        // is still absent everywhere — the read is `undefined` with no entry scan at all.
        if st.depth == IC_ABSENT {
            let shapes = [st.recv_shape, st.mid_shape, st.mid2_shape, st.holder_shape];
            let levels = st.slot as usize;
            if levels == 0 || levels > 4 {
                return None;
            }
            let mut cur = head;
            for (k, &shape) in shapes.iter().take(levels).enumerate() {
                let b = unsafe { (*cur).borrow() };
                if !(b.exotic.ordinary_read_slots() && b.ic_plain.get() && b.props.shape() == shape)
                {
                    return None;
                }
                match b.proto.as_ref() {
                    Some(p) => cur = Rc::as_ptr(p),
                    None => {
                        return if k + 1 == levels {
                            Some(Value::Undefined)
                        } else {
                            None
                        }
                    }
                }
            }
            // Chain grew a level (a proto was attached where the fill saw the end).
            return None;
        }
        // Key-checked entries (array holder — see `IC_ARR_KEYCHK`): decode the flag off the
        // depth. The `< 0x80` range check filters `IC_CREATE`/`IC_EMPTY`.
        if st.depth >= 0x80 {
            return if st.depth == IC_EMPTY {
                None
            } else {
                st.read_deep(receiver)
            };
        }
        let keychk = st.depth & IC_ARR_KEYCHK != 0;
        let depth = st.depth & !IC_ARR_KEYCHK;
        if !(depth <= 1 || (depth == 2 && st.mid_ok & 1 != 0) || (depth == 3 && st.mid_ok & 3 == 3))
        {
            return None;
        }
        unsafe {
            let rb = (*head).borrow();
            // An Array receiver may shape-validate only as a NON-holder (depth ≥ 1): its
            // shape proves which NAMED keys it has — so a non-digit name is provably absent
            // (element keys are all canonical indices) — but NOT where a named entry sits
            // (element entries occupy slots without transitioning the shape, so two
            // same-shape arrays can hold `length` at different slots).
            let non_digit = !name.as_bytes().first().is_some_and(|b| b.is_ascii_digit());
            let recv_shape_ok = rb.exotic.ordinary_read_slots()
                || (matches!(rb.exotic, Exotic::Array) && (depth >= 1 || keychk) && non_digit)
                // StrWrap named entries are shape-pinned (not elem_mode); index/length reads
                // are exotic-provided and never fill states at this site's name.
                || (matches!(rb.exotic, Exotic::StrWrap(_)) && non_digit);
            if recv_shape_ok && rb.ic_plain.get() && rb.props.shape() == st.recv_shape {
                if depth == 0 {
                    if let Some((k, p)) = rb.props.entry_at(st.slot as usize) {
                        if (!keychk || &**k == name) && !p.accessor() {
                            return Some(p.value());
                        }
                    }
                } else if let Some(pr) = rb.proto.as_ref() {
                    let mut hp = Rc::as_ptr(pr);
                    drop(rb); // the next hop is a different object; release the borrow
                              // Validate each intermediate hop's shape (a match proves it still lacks
                              // the name), following live protos.
                    for mid_shape in [st.mid_shape, st.mid2_shape]
                        .into_iter()
                        .take(depth.saturating_sub(1) as usize)
                    {
                        let mb = (*hp).borrow();
                        if !(mb.exotic.shape_pinned_named_slots()
                            && mb.ic_plain.get()
                            && mb.props.shape() == mid_shape)
                        {
                            return None;
                        }
                        hp = Rc::as_ptr(mb.proto.as_ref()?);
                    }
                    let hb = (*hp).borrow();
                    let holder_exotic_ok = hb.exotic.shape_pinned_named_slots()
                        || (keychk && matches!(hb.exotic, Exotic::Array));
                    if holder_exotic_ok && hb.ic_plain.get() && hb.props.shape() == st.holder_shape
                    {
                        if let Some((k, p)) = hb.props.entry_at(st.slot as usize) {
                            if (!keychk || &**k == name) && !p.accessor() {
                                return Some(p.value());
                            }
                        }
                    }
                }
            }
        }
        None
    }

    /// [`try_ic_get`]'s miss path: re-derive the resolution by a raw-pointer chain walk and
    /// refill the cache. Split out so the shape fast path's early bail-outs can tail into it.
    fn ic_get_rederive(
        &self,
        o: &Gc,
        name: &Rc<str>,
        cache: &std::cell::Cell<crate::bytecode::IcState>,
        getter: &mut Option<Value>,
    ) -> Option<Value> {
        use crate::bytecode::{IcState, IC_MAX_DEPTH};
        type ObjCell = std::cell::RefCell<Object>;
        let head = Rc::as_ptr(o);
        // Re-derive: walk the chain by raw pointer (every object is kept alive transitively by
        // `o`, nothing mutates during the read). On a plain data hit within reach record
        // (depth, slot, receiver shape, holder shape); a non-plain level or accessor defers to
        // full `[[Get]]`.
        let recv_shape = unsafe { (*head).borrow().props.shape() };
        let mut cur: *const ObjCell = head;
        // The depth-1 hop's shape, recorded when that hop is a plain (non-array) ordinary object:
        // a depth-2 fill stores it as `mid_shape` so later hits can shape-validate the whole
        // two-hop chain. An Array mid hop stays ineligible (its shape doesn't track elements, so
        // a shape match couldn't prove an index-like name is still absent).
        let mut mid = None;
        let mut mid2 = None;
        // The site and the megamorphic stub must carry the same proof.
        let publish = |st| {
            self.ic_insert(cache, st);
            self.stub_insert(name, st);
        };
        let mut shapes = [0; IC_MAX_DEPTH as usize + 1];
        // Both missing keys and deep reads require an entirely ordinary chain.
        let mut plain_chain = true;
        unsafe {
            for depth in 0..=IC_MAX_DEPTH {
                let b = (*cur).borrow();
                if !self.ic_plain_ptr(cur as usize, &b) {
                    return None;
                }
                shapes[depth as usize] = b.props.shape();
                plain_chain = plain_chain && b.exotic.ordinary_read_slots();
                if let Some(slot) = b.props.slot_of(name) {
                    let (_, p) = b.props.entry_at(slot).unwrap();
                    if p.accessor() {
                        // Never publish an accessor as a data IC. Preserve
                        // legacy Function reflection and exotic receiver rules.
                        if plain_chain && !matches!(name.as_ref(), "caller" | "arguments") {
                            *getter = p.getter().cloned();
                        }
                        return None;
                    }
                    let v = p.value();
                    if depth >= 4 {
                        if plain_chain {
                            if let Some(st) = IcState::deep(&shapes[..=depth as usize], Some(slot))
                            {
                                publish(st);
                            }
                        }
                        return Some(v);
                    }
                    // An Array HOLDER's slot can't be trusted by shape alone: element entries
                    // occupy slots without transitioning the shape, so two same-shape arrays
                    // map the name at DIFFERENT slots. Cache it as a key-checked entry
                    // (`IC_ARR_KEYCHK`): hits re-verify the entry's key, and the JIT templates
                    // (exact depth compares, no bounds check) route it to the helper. Digit
                    // names stay uncached (element reads have their own paths).
                    let keychk = !b.exotic.shape_pinned_named_slots();
                    if keychk && name.as_bytes().first().is_some_and(|b| b.is_ascii_digit()) {
                        return Some(v);
                    }
                    let mid_shape = if depth >= 2 { mid } else { None };
                    let mid2_shape = if depth == 3 { mid2 } else { None };
                    // Demote the previous ways before refilling: a site rotating through up
                    // to PROP_IC_WAYS shapes stabilizes with one shape per way instead of
                    // thrashing a single cell.
                    let st = IcState {
                        depth: depth
                            | if keychk {
                                crate::bytecode::IC_ARR_KEYCHK
                            } else {
                                0
                            },
                        slot: slot as u32,
                        recv_shape,
                        holder_shape: b.props.shape(),
                        mid_ok: mid_shape.is_some() as u8 | ((mid2_shape.is_some() as u8) << 1),
                        mid_shape: mid_shape.unwrap_or(0),
                        mid2_shape: mid2_shape.unwrap_or(0),
                    };
                    #[cfg(target_arch = "x86_64")]
                    let st = st.with_short_key(name);
                    publish(st);
                    return Some(v);
                }
                if depth == 1 && b.exotic.shape_pinned_named_slots() {
                    mid = Some(b.props.shape());
                }
                if depth == 2 && b.exotic.shape_pinned_named_slots() {
                    mid2 = Some(b.props.shape());
                }
                match b.proto.as_ref() {
                    Some(p) => cur = Rc::as_ptr(p),
                    None => {
                        if !plain_chain {
                            return None;
                        }
                        let levels = depth as usize + 1;
                        let st = if levels <= 4 {
                            Some(IcState {
                                depth: crate::bytecode::IC_ABSENT,
                                slot: levels as u32,
                                recv_shape,
                                holder_shape: shapes[3],
                                mid_ok: 0,
                                mid_shape: shapes[1],
                                mid2_shape: shapes[2],
                            })
                        } else {
                            IcState::deep(&shapes[..levels], None)
                        };
                        if let Some(st) = st {
                            publish(st);
                        }
                        return Some(Value::Undefined);
                    }
                }
            }
        }
        None
    }

    /// `obj.name = v` write with a per-site inline cache (bytecode `SetProp`/`SetPropDrop`). The
    /// fast path updates data properties or invokes a resolved setter with the original
    /// receiver. Other writes defer to full `[[Set]]`.
    pub(crate) fn set_prop_ic(
        &mut self,
        base: &Value,
        name: &Rc<str>,
        mut v: Value,
        cache: &std::cell::Cell<crate::bytecode::IcState>,
    ) -> Result<(), Abrupt> {
        if let Value::Obj(o) = base {
            let mut setter = None;
            if self.try_ic_set(o, name, &mut v, cache, &mut setter) {
                return Ok(());
            }
            if let Some(setter) = setter {
                self.call_accessor(setter, base.clone(), &[v])?;
                return Ok(());
            }
        }
        self.set_member(base, name, v)
    }

    /// The fused `obj.k += v` fast path (`bytecode::Op::AppendProp`): when the property still
    /// holds the exact string the compound read produced (`lval` — nothing replaced it while the
    /// RHS evaluated), both sides are strings, and the slot is an own writable data property on a
    /// plain object, append **in place**: taking the value out of the slot and dropping the
    /// stack copy makes it uniquely referenced, so `LStr::append_in_place` (or a capacity-doubled
    /// rebuild) applies — the amortized-O(append) accumulator loop, instead of copying the whole
    /// accumulation per step. `Err(lval)` = not applicable, nothing touched, caller runs the
    /// generic Add + set.
    pub(crate) fn append_prop_fast(
        &mut self,
        o: &Gc,
        name: &str,
        lval: Value,
        x: &crate::lstr::LStr,
    ) -> Result<(), Value> {
        let Value::Str(lv) = &lval else {
            return Err(lval);
        };
        if lv.len() + x.len() > MAX_STR_LEN {
            return Err(lval); // the generic path raises the RangeError
        }
        let mut b = o.borrow_mut();
        if !b.ic_plain.get() || !matches!(b.exotic, Exotic::None) {
            return Err(lval);
        }
        let Some(p) = b.props.get_mut(name) else {
            return Err(lval);
        };
        if p.accessor() || !p.writable() {
            return Err(lval);
        }
        let same = matches!(p.value(), Value::Str(cur) if crate::lstr::LStr::ptr_eq(&cur, lv));
        if !same {
            return Err(lval);
        }
        // Take the slot's handle and release the stack copy: unique unless shared elsewhere
        // (then the grow-copy path runs once and the rebuilt handle is unique from here on).
        let mut cur = match p.take_value() {
            Value::Str(s) => s,
            _ => unreachable!("checked above"),
        };
        drop(lval);
        if !cur.append_in_place(x) {
            cur = cur.concat_grown(x);
        }
        p.set_value(Value::Str(cur));
        Ok(())
    }

    #[inline]
    fn creation_slot(shape: u32, name: &str, proto: usize) -> usize {
        (stub_slot(shape, name) ^ (proto >> 4) ^ (proto >> 12)) & (STUB_CACHE_SIZE - 1)
    }

    /// Only a candidate. The consumer must still validate prototype identity
    /// and epoch exactly as for a site-local creation entry.
    #[inline]
    pub(crate) fn creation_candidate(
        &self,
        shape: u32,
        name: &Rc<str>,
        proto: usize,
    ) -> Option<crate::bytecode::IcState> {
        let (key, state) = self
            .creation_cache
            .get(Self::creation_slot(shape, name, proto))?
            .as_ref()?;
        (state.recv_shape == shape && Rc::ptr_eq(key, name)).then_some(*state)
    }

    /// On success the data store has consumed `v`. On a miss the caller invokes any
    /// resolved setter or takes the generic path, with `v` unchanged in both cases.
    fn try_ic_set(
        &mut self,
        o: &Gc,
        name: &Rc<str>,
        v: &mut Value,
        cache: &std::cell::Cell<crate::bytecode::IcState>,
        setter: &mut Option<Value>,
    ) -> bool {
        let mut b = o.borrow_mut();
        if !matches!(b.exotic, Exotic::None) {
            return false;
        }
        if !b.ic_plain.get() {
            return false;
        }
        // Shape fast path (own writable data property), every way: a shape match means `slot`
        // still maps `name`; skip the key compare. `accessor`/`writable` are re-checked (an
        // in-place defineProperty could have flipped them without changing the shape).
        for k in 0..crate::bytecode::PROP_IC_WAYS {
            let st = self.ic_way(cache, k).get();
            if st.recv_shape != b.props.shape() {
                continue;
            }
            if st.try_create(&mut b, name, v) {
                return true;
            }
            if st.depth == 0 {
                if let Some((_, p)) = b.props.entry_at(st.slot as usize) {
                    if !p.accessor() && p.writable() {
                        b.props
                            .entry_at_mut(st.slot as usize)
                            .unwrap()
                            .1
                            .set_value(std::mem::take(v));
                        return true;
                    }
                }
            }
        }
        if !self.creation_cache.is_empty() && cache.get().depth == crate::bytecode::IC_CREATE {
            let proto = b.proto.as_ref().map_or(0, |p| Rc::as_ptr(p) as usize);
            if let Some(st) = self.creation_candidate(b.props.shape(), name, proto) {
                if st.try_create(&mut b, name, v) {
                    return true;
                }
            }
        }
        // Stub-cache probe (shared with the get path — a depth-0 entry means "this shape maps
        // this name at this slot", and accessor/writable are re-checked live either way): a
        // store site rotating through more shapes than its ways still resolves without the
        // hashed existence scan below. Promote into way 1 like the get path does.
        {
            let shape = b.props.shape();
            if let Some(st) = self.stub_lookup(shape, name).filter(|st| st.depth == 0) {
                if let Some((_, p)) = b.props.entry_at(st.slot as usize) {
                    if !p.accessor() && p.writable() {
                        b.props
                            .entry_at_mut(st.slot as usize)
                            .unwrap()
                            .1
                            .set_value(std::mem::take(v));
                        self.ic_insert(cache, st);
                        return true;
                    }
                }
            }
        }
        match b.props.slot_of(name) {
            Some(slot) => {
                let p = &b.props.entry_at(slot).unwrap().1;
                if p.accessor() {
                    // Return the live setter without publishing a data IC. Invoke it only
                    // after dropping the receiver borrow. Getter-only stores still need
                    // the ordinary strictness check.
                    *setter = p.setter().cloned();
                    return false;
                }
                if !p.writable() {
                    return false;
                }
                let shape = b.props.shape();
                b.props
                    .entry_at_mut(slot)
                    .unwrap()
                    .1
                    .set_value(std::mem::take(v));
                let st = crate::bytecode::IcState {
                    depth: 0,
                    slot: slot as u32,
                    recv_shape: shape,
                    holder_shape: shape,
                    mid_ok: 0,
                    mid_shape: 0,
                    mid2_shape: 0,
                };
                #[cfg(target_arch = "x86_64")]
                let st = st.with_short_key(name);
                self.ic_insert(cache, st);
                // Mirror into the stub cache (see the probe above).
                self.stub_insert(name, st);
                true
            }
            None => self.try_ic_create(b, name, v, cache, setter),
        }
    }

    /// Property *creation* through the set IC (see [`crate::bytecode::IC_CREATE`]): the hot
    /// constructor pattern `this.x = v` inserts a fresh own property on every call. A cache hit
    /// (same before-shape + same prototype identity + unchanged proto epoch + extensible)
    /// re-proves the fill-time chain walk, so the insert skips `OrdinarySet` entirely. `b` is the
    /// receiver's live borrow (the receiver is already known ordinary, `Exotic::None`).
    fn try_ic_create(
        &mut self,
        mut b: std::cell::RefMut<'_, crate::value::Object>,
        name: &Rc<str>,
        v: &mut Value,
        cache: &std::cell::Cell<crate::bytecode::IcState>,
        setter: &mut Option<Value>,
    ) -> bool {
        use crate::bytecode::{IcState, IC_CREATE};
        // Index-like names belong to the dense-element machinery — generic path.
        if name.as_bytes().first().is_some_and(|b| b.is_ascii_digit()) {
            return false;
        }
        if !b.extensible {
            return false;
        }
        let epoch = crate::value::proto_epoch();
        // A saturated epoch can never validate a hit — filling would only waste walks.
        if epoch == u32::MAX {
            return false;
        }
        let proto_ptr = b.proto.as_ref().map_or(0, |p| Rc::as_ptr(p) as usize);
        // Bound the pin map for cache-churn-heavy embedders (per-request eval): existing sites
        // keep hitting; new sites just stop caching once the budget is spent.
        if self.creation_pins.len() >= 65536 && !self.creation_pins.contains_key(&proto_ptr) {
            return false;
        }
        // Fill: prove the whole chain compatible with creating an own property. An inherited
        // writable data property is compatible too: OrdinarySet creates on the receiver in that
        // case. Accessors and non-writable data still reject. Each visited hop is marked as a
        // live prototype so any later structural/descriptor change bumps the epoch; prototype
        // swaps invalidate all proofs because they can change which objects are visited.
        let recv_shape = b.props.shape();
        let mut cur = b.proto.clone();
        {
            let mut walk = cur.clone();
            let mut hops = 0;
            while let Some(h) = walk {
                hops += 1;
                if hops > 8 {
                    return false;
                }
                let hb = h.borrow();
                if !(matches!(hb.exotic, Exotic::None) && hb.ic_plain.get()) {
                    return false;
                }
                if let Some(slot) = hb.props.slot_of(name) {
                    let inherited = &hb.props.entry_at(slot).unwrap().1;
                    if inherited.accessor() {
                        *setter = inherited.setter().cloned();
                        return false;
                    }
                    if !inherited.writable() {
                        return false;
                    }
                    hb.props.mark_proto();
                    break;
                }
                hb.props.mark_proto();
                let next = hb.proto.clone();
                drop(hb);
                walk = next;
            }
        }
        b.props
            .insert(name.clone(), Property::plain(std::mem::take(v)));
        // Save the displaced proof, leaving monomorphic sites allocation-free.
        let old = self.ic_way(cache, crate::bytecode::PROP_IC_WAYS - 1).get();
        if old.depth == IC_CREATE && old.mid_shape == epoch {
            let proto = ((u64::from(old.mid2_shape) << 32) | u64::from(old.slot)) as usize;
            let slot = Self::creation_slot(old.recv_shape, name, proto);
            if self.creation_cache.is_empty() {
                self.creation_cache.resize(STUB_CACHE_SIZE, None);
            }
            self.creation_cache[slot] = Some((name.clone(), old));
        }
        self.ic_insert(
            cache,
            IcState {
                depth: IC_CREATE,
                slot: proto_ptr as u32,
                recv_shape,
                // The memoized child shape the insert just landed on: hits append straight to it.
                holder_shape: b.props.shape(),
                mid_ok: 0,
                mid_shape: crate::value::proto_epoch(),
                mid2_shape: ((proto_ptr as u64) >> 32) as u32,
            },
        );
        let pin = cur.take().map(|p| Rc::downgrade(&p)).unwrap_or_default();
        self.creation_pins.insert(proto_ptr, pin);
        true
    }

    /// Whether object pointer `ptr` reads/writes like an ordinary object — i.e. it is not
    /// registered in any of the exotic side tables (proxy, module namespace, typed array,
    /// deferred namespace). Cheap: each empty table is skipped without hashing, which is the
    /// common case in a hot loop.
    #[inline]
    pub(crate) fn ordinary_get_ptr(&self, ptr: usize) -> bool {
        (self.proxies.is_empty() || !self.proxies.contains_key(&ptr))
            && (self.typed_arrays.is_empty() || !self.typed_arrays.contains_key(&ptr))
            && (self.module_ns.is_empty() || !self.module_ns.contains_key(&ptr))
            && (self.deferred_ns.is_empty() || !self.deferred_ns.contains_key(&ptr))
    }

    /// [[Get]](P, Receiver): like [`get_member`] but with an explicit `receiver` — the `this` a
    /// getter is invoked with, the proxy `get` trap's Receiver argument, and what a forwarded
    /// `[[Get]]` carries through a proxy target chain.
    /// The deferred-namespace evaluation trigger: most operations with a string key (and all
    /// key-less ones like [[OwnPropertyKeys]]) evaluate the module; symbol keys and the "then"
    /// property never do. Accessing a namespace whose module is mid-evaluation is a TypeError.
    /// Read the proxy slots directly. Skip the borrow when no proxies exist
    /// (every prototype-chain hop asks).
    #[inline(always)]
    pub(crate) fn proxy_at(&self, obj: &Gc) -> Option<(Value, Value)> {
        if self.proxies.is_empty() {
            return None;
        }
        match &obj.borrow().exotic {
            Exotic::Proxy(slots) => Some((
                Value::Obj(slots.target.clone()),
                slots.handler.clone().map_or(Value::Null, Value::Obj),
            )),
            _ => None,
        }
    }

    #[inline(always)]
    pub(crate) fn defer_trigger(&mut self, o: &Gc, key: Option<&str>) -> Result<(), Abrupt> {
        if self.deferred_ns.is_empty() {
            return Ok(());
        }
        self.defer_trigger_slow(o, key)
    }

    fn defer_trigger_slow(&mut self, o: &Gc, key: Option<&str>) -> Result<(), Abrupt> {
        if matches!(key, Some(k) if Interp::is_sym_key(k) || k == "then" || Interp::is_private_key(k))
        {
            return Ok(());
        }
        let module_key = match self.deferred_ns.get(&(Rc::as_ptr(o) as usize)) {
            Some(k) => k.clone(),
            None => return Ok(()),
        };
        self.evaluate_deferred(&module_key)
    }

    pub(crate) fn get_member_recv(
        &mut self,
        base: &Value,
        key: &str,
        receiver: Value,
    ) -> Result<Value, Abrupt> {
        self.poll_execution()?;
        // An `import defer` namespace evaluates its module on string-keyed access.
        if let Value::Obj(o) = base {
            self.defer_trigger(o, Some(key))?;
        }
        match base {
            Value::Undefined | Value::Empty | Value::Null => Err(self.throw(
                "TypeError",
                format!("cannot read property '{key}' of {}", type_name(base)),
            )),
            Value::Str(s) => {
                // `length` and indices are in UTF-16 code units (cached — a scanner loop reads
                // them per character of a megabytes-long source).
                if key == "length" {
                    let s = s.clone();
                    return Ok(Value::Num(self.str_len(&s) as f64));
                }
                if let Ok(i) = key.parse::<usize>() {
                    if let Some(u) = self.unit_at(s, i) {
                        return Ok(Value::Str(crate::jstr::unit_lstr(u)));
                    }
                    // Out-of-range keys can still be inherited from String.prototype.
                }
                let proto = self.string_proto.clone();
                self.get_from_chain(&proto, key, &receiver)
            }
            Value::Num(_) => {
                let proto = self.number_proto.clone();
                self.get_from_chain(&proto, key, &receiver)
            }
            Value::Bool(_) => {
                let proto = self.boolean_proto.clone();
                self.get_from_chain(&proto, key, &receiver)
            }
            Value::Sym(s) => {
                if key == "description" {
                    return Ok(s
                        .description
                        .clone()
                        .map(|k| Value::Str(k.into()))
                        .unwrap_or(Value::Undefined));
                }
                let proto = self.symbol_proto.clone();
                self.get_from_chain(&proto, key, &receiver)
            }
            Value::BigInt(_) => match self.extra_protos.get("BigInt").cloned() {
                Some(proto) => self.get_from_chain(&proto, key, &receiver),
                None => Ok(Value::Undefined),
            },
            Value::Obj(o) => {
                let o = o.clone();
                let ptr = Rc::as_ptr(&o) as usize;
                // A mapped `arguments` index aliases its parameter binding.
                if !self.mapped_arguments.is_empty() {
                    if let Some(name) = self.mapped_arg_name(ptr, key) {
                        if let Some((env, _)) = self.mapped_arguments.get(&ptr) {
                            let v = env
                                .borrow()
                                .vars
                                .get(name.as_str())
                                .map(|b| b.value.clone());
                            if let Some(v) = v {
                                return Ok(v);
                            }
                        }
                    }
                }
                // String wrapper (`new String(...)`/`Object("...")`): own indexed chars + `length`.
                if let Exotic::StrWrap(s) = &o.borrow().exotic {
                    if key == "length" {
                        return Ok(Value::Num(self.str_len(s) as f64));
                    }
                    if let Ok(i) = key.parse::<usize>() {
                        if let Some(u) = self.unit_at(s, i) {
                            return Ok(Value::Str(crate::jstr::unit_lstr(u)));
                        }
                    }
                }
                // Module namespace: exports read live from the exporting module's scope (or a stored
                // static value for a star-as namespace re-export).
                if !self.module_ns.is_empty() {
                    if let Some(map) = self.module_ns.get(&ptr) {
                        if let Some(binding) = map.get(key) {
                            match binding.clone() {
                                crate::modules::NsBinding::Live(mod_env, local) => {
                                    return self.get_var(&local, &mod_env);
                                }
                                crate::modules::NsBinding::Static(v) => return Ok(v),
                            }
                        }
                    }
                }
                // Proxy: invoke the `get` trap, or forward to the target.
                if !self.proxies.is_empty() {
                    if let Some((target, handler)) = self.proxy_at(&o) {
                        let trap = self.get_member(&handler, "get")?;
                        if matches!(trap, Value::Undefined | Value::Null) {
                            // Forward to the target's [[Get]], preserving the original Receiver.
                            return self.get_member_recv(&target, key, receiver);
                        }
                        if !trap.is_callable() {
                            return Err(self.throw("TypeError", "proxy 'get' trap is not callable"));
                        }
                        let res = self.call(
                            trap,
                            handler,
                            &[
                                target.clone(),
                                self.sym_from_key(key).unwrap_or_else(|| Value::str(key)),
                                receiver.clone(),
                            ],
                        )?;
                        self.proxy_get_invariant(&target, key, &res)?;
                        return Ok(res);
                    }
                }
                // TypedArray integer-index reads come from the backing buffer, not the property map.
                // length/byteLength/byteOffset are computed (and 0 once the buffer is detached).
                if let Some(info) = self.typed_arrays.get(&ptr).copied() {
                    match self.ta_index_kind(&info, key) {
                        TaIndex::Element(idx) => return Ok(self.ta_read(&info, idx)),
                        // A canonical-numeric non-index never reaches the prototype: it reads undefined.
                        TaIndex::Exotic => return Ok(Value::Undefined),
                        TaIndex::Ordinary => {}
                    }
                    // The meta keys live on %TypedArray.prototype% as accessors; an own property
                    // (defineProperty on the instance) shadows them.
                    if o.borrow().props.contains(key) {
                        return self.get_from_chain(&o, key, &receiver);
                    }
                    if key == "length" {
                        if matches!(&receiver, Value::Obj(r) if Rc::ptr_eq(r, &o)) {
                            if let Some(len) = self.intrinsic_view_length(&o, &info) {
                                return Ok(Value::Num(len as f64));
                            }
                        }
                        return self.get_from_chain(&o, key, &receiver);
                    }
                    let cur = self.ta_len(&info);
                    match key {
                        "byteLength" => {
                            return Ok(Value::Num((cur.unwrap_or(0) * info.kind.elsize()) as f64))
                        }
                        "byteOffset" => {
                            return Ok(Value::Num(if cur.is_none() {
                                0.0
                            } else {
                                info.offset as f64
                            }))
                        }
                        "BYTES_PER_ELEMENT" => return Ok(Value::Num(info.kind.elsize() as f64)),
                        "buffer" => return Ok(crate::builtins::view_buffer(self, ptr)),
                        _ => {}
                    }
                }
                self.get_from_chain(&o, key, &receiver)
            }
        }
    }

    fn get_from_chain(&mut self, start: &Gc, key: &str, receiver: &Value) -> Result<Value, Abrupt> {
        let mut cur = Some(start.clone());
        while let Some(obj) = cur {
            // A deferred namespace anywhere on the chain evaluates its module first.
            self.defer_trigger(&obj, Some(key))?;
            // A proxy anywhere on the chain handles the read itself (with the original receiver).
            if let Some((target, handler)) = self.proxy_at(&obj) {
                if matches!(handler, Value::Null) {
                    return Err(self.throw("TypeError", "cannot perform 'get' on a revoked proxy"));
                }
                let trap = self.get_member(&handler, "get")?;
                if matches!(trap, Value::Undefined | Value::Null) {
                    return self.get_member_recv(&target, key, receiver.clone());
                }
                if !trap.is_callable() {
                    return Err(self.throw("TypeError", "proxy 'get' trap is not callable"));
                }
                let res = self.call(
                    trap,
                    handler,
                    &[
                        target.clone(),
                        self.sym_from_key(key).unwrap_or_else(|| Value::str(key)),
                        receiver.clone(),
                    ],
                )?;
                self.proxy_get_invariant(&target, key, &res)?;
                return Ok(res);
            }
            // A TypedArray on the prototype chain intercepts canonical numeric keys so
            // invalid/out-of-bounds indices yield undefined instead of reaching its prototype.
            if !self.typed_arrays.is_empty() {
                if let Some(info) = self.typed_arrays.get(&(Rc::as_ptr(&obj) as usize)).copied() {
                    match self.ta_index_kind(&info, key) {
                        TaIndex::Element(idx) => return Ok(self.ta_read(&info, idx)),
                        TaIndex::Exotic => return Ok(Value::Undefined),
                        TaIndex::Ordinary => {}
                    }
                }
            }
            // Clone only the fields the branches read (value / accessor-get), not the whole
            // Property — data reads are the hot path and were paying for three Rc bumps.
            let prop = {
                let b = obj.borrow();
                b.props.get(key).map(|p| {
                    if p.accessor() {
                        (true, p.getter().cloned(), Value::Undefined)
                    } else {
                        (false, None, p.value())
                    }
                })
            };
            if let Some((accessor, getter, value)) = prop {
                let p = PropRead {
                    accessor,
                    get: getter,
                    value,
                };
                if p.accessor {
                    if let Some(value) = self.activation_property(&obj, key) {
                        return Ok(value);
                    }
                    return match p.get {
                        Some(getter) => self.call_accessor(getter, receiver.clone(), &[]),
                        None => Ok(Value::Undefined),
                    };
                }
                return Ok(p.value);
            }
            cur = obj.borrow().proto.clone();
        }
        Ok(Value::Undefined)
    }

    /// Throw with the constructing caller's realm's error intrinsics (see `ctor_caller_realm`).
    fn throw_in_caller_realm(&mut self, kind: &str, msg: &str) -> Abrupt {
        match self.ctor_caller_realm.take() {
            Some(caller) => {
                let cur = self.snapshot_realm();
                self.restore_realm(&caller);
                let e = self.throw(kind, msg);
                self.restore_realm(&cur);
                self.ctor_caller_realm = Some(caller);
                e
            }
            None => self.throw(kind, msg),
        }
    }

    /// Give a callable (including a callable proxy) the legacy `document.all`
    /// conversions. Register the final exposed identity before publishing it.
    /// Repeated calls are harmless. Returns false for non-callable values.
    #[cfg(feature = "embed")]
    pub fn mark_html_dda_for_host(&mut self, value: &Value) -> bool {
        if !value.is_callable() {
            return false;
        }
        if !self.is_htmldda(value) {
            self.register_html_dda(value.as_obj().unwrap().clone());
        }
        true
    }

    pub(crate) fn register_html_dda(&mut self, object: Gc) {
        // The JIT fast paths for ordinary objects assume truthiness and
        // non-nullish loose equality. Force checked conversions instead.
        object.borrow().ic_plain.set(false);
        self.htmldda.push(object);
    }

    /// Whether `v` is an [[IsHTMLDDA]] object.
    pub(crate) fn is_htmldda(&self, v: &Value) -> bool {
        match v {
            Value::Obj(o) => self.htmldda.iter().any(|d| Rc::ptr_eq(o, d)),
            _ => false,
        }
    }

    /// Set `base[key] = value`, honouring setters, accessor-only properties, read-only data
    /// properties, and array `length`/index bookkeeping. The receiver defaults to `base`.
    /// The parameter name a still-mapped `arguments[key]` aliases, if any.
    pub(crate) fn mapped_arg_name(&self, ptr: usize, key: &str) -> Option<String> {
        let (_, names) = self.mapped_arguments.get(&ptr)?;
        let idx: usize = key.parse().ok()?;
        names.get(idx)?.clone()
    }

    /// The current parameter value a mapped `arguments[key]` aliases, if the map is live.
    pub(crate) fn mapped_arg_value(&self, ptr: usize, key: &str) -> Option<Value> {
        let name = self.mapped_arg_name(ptr, key)?;
        let (env, _) = self.mapped_arguments.get(&ptr)?;
        env.borrow()
            .vars
            .get(name.as_str())
            .map(|b| b.value.clone())
    }

    /// Write through a mapped `arguments[key]` alias into its parameter binding.
    pub(crate) fn mapped_arg_write(&mut self, ptr: usize, key: &str, v: Value) -> bool {
        let Some(name) = self.mapped_arg_name(ptr, key) else {
            return false;
        };
        let Some((env, _)) = self.mapped_arguments.get(&ptr) else {
            return false;
        };
        if let Some(b) = env.borrow_mut().vars.get_mut(&name) {
            b.value = v;
            return true;
        }
        false
    }

    /// Unmap an `arguments` index (delete / defineProperty severs the parameter alias).
    pub(crate) fn unmap_argument(&mut self, ptr: usize, key: &str) {
        if let Some((_, names)) = self.mapped_arguments.get_mut(&ptr) {
            if let Ok(idx) = key.parse::<usize>() {
                if let Some(slot) = names.get_mut(idx) {
                    *slot = None;
                }
            }
        }
    }

    /// Resolve a module-namespace property before rejecting a write: an exported binding still in
    /// its temporal dead zone throws ReferenceError (per the namespace [[GetOwnProperty]] step).
    fn ns_probe_tdz(&mut self, ptr: usize, key: &str) -> Result<(), Abrupt> {
        let live = self
            .module_ns
            .get(&ptr)
            .and_then(|map| map.get(key))
            .and_then(|b| match b {
                crate::modules::NsBinding::Live(env, local) => Some((env.clone(), local.clone())),
                _ => None,
            });
        if let Some((env, local)) = live {
            self.get_var(&local, &env)?;
        }
        Ok(())
    }

    pub fn set_member(&mut self, base: &Value, key: &str, value: Value) -> Result<(), Abrupt> {
        let strict = self.strict;
        let success = self.set_member_recv(base, key, value, base.clone())?;
        if !success && strict {
            return Err(self.throw("TypeError", format!("cannot assign to property '{key}'")));
        }
        Ok(())
    }

    /// [[Set]](P, V, Receiver): like [`set_member`] but with an explicit `receiver` and returning the
    /// [[Set]] success boolean. The receiver is the object a setter is invoked on, the proxy `set`
    /// trap's Receiver argument, and what a forwarded `[[Set]]` carries through a proxy target chain.
    pub(crate) fn set_member_recv(
        &mut self,
        base: &Value,
        key: &str,
        value: Value,
        receiver: Value,
    ) -> Result<bool, Abrupt> {
        self.poll_execution()?;
        // A mapped `arguments` index aliases its parameter binding: writes update the parameter
        // (and the own property, so unmapped reads and enumeration stay consistent).
        if !self.mapped_arguments.is_empty() {
            if let Value::Obj(o) = base {
                let ptr = Rc::as_ptr(o) as usize;
                if let Some(name) = self.mapped_arg_name(ptr, key) {
                    if let Some((env, _)) = self.mapped_arguments.get(&ptr) {
                        let env = env.clone();
                        if let Some(b) = env.borrow_mut().vars.get_mut(&name) {
                            b.value = value.clone();
                        }
                        // Update the own property's value in place — its attributes (e.g. a
                        // configurable:false from defineProperty) must survive.
                        let mut b = o.borrow_mut();
                        if let Some(p) = b.props.get_mut(key) {
                            p.set_value(value);
                        } else {
                            b.props
                                .insert(key, crate::value::Property::data(value, true, true, true));
                        }
                        return Ok(true);
                    }
                }
            }
        }
        let obj = match base {
            Value::Obj(o) => o.clone(),
            Value::Undefined | Value::Null => {
                return Err(self.throw(
                    "TypeError",
                    format!("cannot set property '{key}' of {}", type_name(base)),
                ))
            }
            // Setting a property on a primitive: an accessor (or proxy) on the wrapper
            // prototype chain still handles the write, with the primitive as receiver; otherwise
            // the write fails — a silent no-op in sloppy mode, a TypeError in strict mode.
            _ => {
                let proto = match base {
                    Value::Str(s) => {
                        // The string wrapper's own read-only properties shadow inherited setters.
                        if key == "length"
                            || crate::value::canonical_index(key)
                                .is_some_and(|idx| (idx as usize) < self.str_len(s))
                        {
                            return Ok(false);
                        }
                        Some(self.string_proto.clone())
                    }
                    Value::Num(_) => Some(self.number_proto.clone()),
                    Value::Bool(_) => Some(self.boolean_proto.clone()),
                    Value::Sym(_) => Some(self.symbol_proto.clone()),
                    Value::BigInt(_) => self.extra_protos.get("BigInt").cloned(),
                    _ => None,
                };
                let mut cur = proto;
                while let Some(o) = cur {
                    // A proxy on the chain (or any accessor) takes over with the original receiver.
                    if self.proxies.contains_key(&(Rc::as_ptr(&o) as usize)) {
                        return self.set_member_recv(&Value::Obj(o), key, value, receiver);
                    }
                    let prop = self.own_property(&o, key);
                    if let Some(p) = prop {
                        if p.accessor() {
                            return match p.setter().cloned() {
                                Some(setter) => {
                                    self.call(setter, receiver.clone(), &[value])?;
                                    Ok(true)
                                }
                                None => {
                                    if self.strict {
                                        Err(self.throw(
                                            "TypeError",
                                            format!("cannot set getter-only property '{key}'"),
                                        ))
                                    } else {
                                        Ok(false)
                                    }
                                }
                            };
                        }
                        break;
                    }
                    let parent = o.borrow().proto.clone();
                    cur = parent;
                }
                if self.strict {
                    return Err(self.throw(
                        "TypeError",
                        format!(
                            "Cannot create property '{key}' on {} value",
                            type_name(base)
                        ),
                    ));
                }
                return Ok(false);
            }
        };

        let ptr = Rc::as_ptr(&obj) as usize;
        // A module namespace exotic object's [[Set]] always fails: in strict code (all module code
        // is strict) the assignment throws a TypeError; a sloppy caller sees an inert no-op. The
        // property is resolved first, so a binding still in its TDZ throws ReferenceError instead.
        if self.is_namespace(ptr) {
            self.ns_probe_tdz(ptr, key)?;
            if self.strict {
                return Err(self.throw(
                    "TypeError",
                    format!(
                        "Cannot assign to read only property '{key}' of module namespace object"
                    ),
                ));
            }
            return Ok(false);
        }
        // Proxy: invoke the `set` trap, or forward to the target.
        if !self.proxies.is_empty() {
            if let Some((target, handler)) = self.proxy_at(&obj) {
                let trap = self.get_member(&handler, "set")?;
                if matches!(trap, Value::Undefined | Value::Null) {
                    // Forward to the target's [[Set]], preserving the original Receiver.
                    return self.set_member_recv(&target, key, value, receiver);
                }
                if !trap.is_callable() {
                    return Err(self.throw("TypeError", "proxy 'set' trap is not callable"));
                }
                let ok = self.call(
                    trap,
                    handler,
                    &[
                        target.clone(),
                        self.sym_from_key(key).unwrap_or_else(|| Value::str(key)),
                        value.clone(),
                        receiver.clone(),
                    ],
                )?;
                // A successful `set` can't contradict a non-configurable property on the target.
                let success = self.to_boolean(&ok);
                if success {
                    self.proxy_set_invariant(&target, key, &value)?;
                }
                return Ok(success);
            }
        }
        // TypedArray integer-index writes go straight to the backing buffer; a canonical-numeric key
        // that isn't a valid index is inert (the value coercion still runs, then is discarded).
        if let Some(info) = self.typed_arrays.get(&ptr).copied() {
            match self.ta_index_kind(&info, key) {
                TaIndex::Element(_) | TaIndex::Exotic => {
                    // Immutable views reject canonical numeric keys before
                    // coercing the RHS, even when the index is out of bounds.
                    if self.immutable_buffers.contains(&info.buffer) {
                        return Ok(false);
                    }
                    // IntegerIndexedElementSet coerces the value first — the coercion can resize
                    // the underlying buffer, changing which indices are valid — then re-checks the
                    // index and silently discards an out-of-bounds write.
                    let num = if info.kind.is_bigint() {
                        Value::BigInt(self.to_bigint(&value)?)
                    } else {
                        Value::Num(self.to_number(&value)?)
                    };
                    if let TaIndex::Element(idx) = self.ta_index_kind(&info, key) {
                        self.ta_store(&info, idx, &num)?;
                    }
                    return Ok(true);
                }
                TaIndex::Ordinary => {}
            }
        }

        // Walk the chain for an accessor or read-only data property.
        let mut cur = Some(obj.clone());
        while let Some(o) = cur {
            // A deferred namespace anywhere on the chain evaluates its module first.
            self.defer_trigger(&o, Some(key))?;
            // A proxy on the chain handles the write itself (with the original receiver).
            let optr = Rc::as_ptr(&o) as usize;
            if let Some((target, handler)) = self.proxy_at(&o) {
                if matches!(handler, Value::Null) {
                    return Err(self.throw("TypeError", "cannot perform 'set' on a revoked proxy"));
                }
                let trap = self.get_member(&handler, "set")?;
                if matches!(trap, Value::Undefined | Value::Null) {
                    return self.set_member_recv(&target, key, value, receiver);
                }
                if !trap.is_callable() {
                    return Err(self.throw("TypeError", "proxy 'set' trap is not callable"));
                }
                let ok = self.call(
                    trap,
                    handler,
                    &[
                        target.clone(),
                        self.sym_from_key(key).unwrap_or_else(|| Value::str(key)),
                        value.clone(),
                        receiver.clone(),
                    ],
                )?;
                let success = self.to_boolean(&ok);
                if success {
                    self.proxy_set_invariant(&target, key, &value)?;
                }
                return Ok(success);
            }
            // A TypedArray reached via the prototype chain: its integer-indexed elements are its own
            // properties, so the search must stop here (never consulting the TA prototype's
            // accessors). A valid index is a writable data property → create one on the receiver; a
            // canonical-numeric non-index is an inert success.
            if !Rc::ptr_eq(&o, &obj) {
                if let Some(info) = self.typed_arrays.get(&optr).copied() {
                    match self.ta_index_kind(&info, key) {
                        TaIndex::Element(_) | TaIndex::Exotic
                            if self.immutable_buffers.contains(&info.buffer) =>
                        {
                            return Ok(false);
                        }
                        TaIndex::Element(_) | TaIndex::Exotic if matches!(&receiver, Value::Obj(r) if Rc::ptr_eq(r, &o)) =>
                        {
                            // The receiver IS this TypedArray: IntegerIndexedElementSet applies
                            // (coerce, then store or silently drop an out-of-range write).
                            let num = if info.kind.is_bigint() {
                                Value::BigInt(self.to_bigint(&value)?)
                            } else {
                                Value::Num(self.to_number(&value)?)
                            };
                            if let TaIndex::Element(idx) = self.ta_index_kind(&info, key) {
                                self.ta_store(&info, idx, &num)?;
                            }
                            return Ok(true);
                        }
                        // Foreign receiver: a valid element behaves as a writable data property
                        // (create it on the receiver, uncoerced); a numeric non-index is inert.
                        TaIndex::Element(_) => break,
                        TaIndex::Exotic => return Ok(true),
                        TaIndex::Ordinary => {}
                    }
                }
            }
            let prop = self.own_property(&o, key);
            if let Some(p) = prop {
                if p.accessor() {
                    return match p.setter().cloned() {
                        Some(setter) => {
                            self.call_accessor(setter, receiver.clone(), &[value])?;
                            Ok(true)
                        }
                        None => {
                            if self.strict {
                                Err(self.throw(
                                    "TypeError",
                                    format!("cannot set getter-only property '{key}'"),
                                ))
                            } else {
                                Ok(false)
                            }
                        }
                    };
                }
                if Rc::ptr_eq(&o, &obj) {
                    if !p.writable() {
                        if self.strict {
                            return Err(self.throw(
                                "TypeError",
                                format!("cannot assign to read-only property '{key}'"),
                            ));
                        }
                        return Ok(false);
                    }
                    break; // own writable data property — update below
                }
                if !p.writable() {
                    if self.strict {
                        return Err(self.throw(
                            "TypeError",
                            format!("cannot assign to read-only property '{key}'"),
                        ));
                    }
                    return Ok(false);
                }
                break; // inherited writable data property — create own on receiver
            }
            cur = o.borrow().proto.clone();
        }

        // OrdinarySet: the write lands on the *receiver* (they differ for `super.x = v` and
        // Reflect.set with an explicit receiver). A namespace receiver rejects the define,
        // probing the binding first so a TDZ export surfaces ReferenceError.
        let obj = match &receiver {
            Value::Obj(r) if !Rc::ptr_eq(r, &obj) => {
                // A deferred-namespace receiver evaluates before its own properties are consulted.
                self.defer_trigger(r, Some(key))?;
                let rptr = Rc::as_ptr(r) as usize;
                if self.is_namespace(rptr) {
                    self.ns_probe_tdz(rptr, key)?;
                    if self.strict {
                        return Err(self.throw(
                            "TypeError",
                            format!(
                                "Cannot assign to read only property '{key}' of module namespace object"
                            ),
                        ));
                    }
                    return Ok(false);
                }
                // A proxy receiver gets the write as CreateDataProperty through its
                // [[DefineOwnProperty]] trap.
                if self.proxies.contains_key(&rptr) {
                    return match crate::builtins::reflect_define_on_receiver(
                        self, &receiver, key, value,
                    ) {
                        Ok(false) if self.strict => Err(self.throw(
                            "TypeError",
                            format!("cannot create property '{key}' on the receiver"),
                        )),
                        Ok(b) => Ok(b),
                        Err(v) => Err(Abrupt::Throw(v)),
                    };
                }
                r.clone()
            }
            _ => obj,
        };
        let is_array = matches!(obj.borrow().exotic, Exotic::Array);
        if is_array {
            return self.array_set(&obj, key, value);
        } else {
            let existed = obj.borrow().props.contains(key);
            if existed {
                // OrdinarySetWithOwnDescriptor 4.d: an existing receiver property must be a
                // writable data property (super.x = v / Reflect.set can reach here with a
                // receiver whose own descriptor differs from the base chain's).
                let (accessor, writable) = {
                    let b = obj.borrow();
                    let pr = b.props.get(key).unwrap();
                    (pr.accessor(), pr.writable())
                };
                if accessor || !writable {
                    if self.strict {
                        return Err(self.throw(
                            "TypeError",
                            format!("cannot assign to read only property '{key}'"),
                        ));
                    }
                    return Ok(false);
                }
                if let Some(p) = obj.borrow_mut().props.get_mut(key) {
                    p.set_value(value);
                }
            } else {
                if !obj.borrow().extensible {
                    if self.strict {
                        return Err(self
                            .throw("TypeError", "cannot add property, object is not extensible"));
                    }
                    return Ok(false);
                }
                obj.borrow_mut().props.insert(key, Property::plain(value));
            }
        }
        Ok(true)
    }

    fn array_set(&mut self, obj: &Gc, key: &str, value: Value) -> Result<bool, Abrupt> {
        if key == "length" {
            if obj
                .borrow()
                .props
                .get("length")
                .is_some_and(|p| !p.writable())
            {
                if self.strict {
                    return Err(
                        self.throw("TypeError", "cannot assign to read-only property 'length'")
                    );
                }
                return Ok(false);
            }
            // ArraySetLength coerces twice (ToUint32 then ToNumber, both observable) and
            // RangeErrors on a mismatch before any writability check.
            let n1 = self.to_number(&value)?;
            let new_u: u32 = if n1.is_nan() || n1.is_infinite() || n1 == 0.0 {
                0
            } else {
                (n1.trunc() as i64 as u64 & 0xFFFF_FFFF) as u32
            };
            let n = self.to_number(&value)?;
            let same = if n == 0.0 {
                new_u == 0
            } else {
                (new_u as f64) == n
            };
            if !same {
                return Err(self.throw("RangeError", "Invalid array length"));
            }
            // The initial OrdinarySet writability check already succeeded. Conversion may
            // freeze length; defining the same length then succeeds without making it writable.
            let len_writable = obj
                .borrow()
                .props
                .get("length")
                .map(|p| p.writable())
                .unwrap_or(true);
            let new_len = n as usize;
            let old_len = self.array_length(obj);
            if !len_writable {
                if new_len == old_len {
                    return Ok(true);
                }
                if self.strict {
                    return Err(
                        self.throw("TypeError", "cannot assign to read-only property 'length'")
                    );
                }
                return Ok(false);
            }
            if new_len < old_len {
                // ArraySetLength deletes out-of-range indices from the top down, stopping at a
                // non-configurable one. Equivalent bulk form: everything above the *highest*
                // non-configurable out-of-range index (all necessarily configurable) is removed
                // in one O(n) compaction; length settles just past the blocker (strict throws).
                let blocker = obj.borrow().props.highest_nonconfig_index_from(new_len);
                match blocker {
                    None => obj.borrow_mut().props.remove_indices_from(new_len),
                    Some(b) => {
                        let mut ob = obj.borrow_mut();
                        ob.props.remove_indices_from(b + 1);
                        ob.props.insert(
                            "length",
                            Property::data(Value::Num((b + 1) as f64), true, false, false),
                        );
                        drop(ob);
                        if self.strict {
                            return Err(self.throw(
                                "TypeError",
                                "cannot delete non-configurable array element via length",
                            ));
                        }
                        return Ok(false);
                    }
                }
            }
            obj.borrow_mut().props.insert(
                "length",
                Property::data(Value::Num(new_len as f64), true, false, false),
            );
            return Ok(true);
        }
        // Adding a new index to a non-extensible (sealed/frozen) array is rejected.
        if !obj.borrow().props.contains(key) && !obj.borrow().extensible {
            if self.strict {
                return Err(
                    self.throw("TypeError", "cannot add property, object is not extensible")
                );
            }
            return Ok(false);
        }
        // Appending past a non-writable `length` is rejected.
        if let Some(idx) = key.parse::<u64>().ok().filter(|&i| i < 4294967295) {
            let len = self.array_length(obj);
            let len_writable = obj
                .borrow()
                .props
                .get("length")
                .map(|p| p.writable())
                .unwrap_or(true);
            if idx as usize >= len && !len_writable {
                if self.strict {
                    return Err(self.throw(
                        "TypeError",
                        "cannot add an element past a read-only array length",
                    ));
                }
                return Ok(false);
            }
        }
        // An existing element keeps its attributes; [[Set]] only updates the value.
        if obj.borrow().props.contains(key) {
            if let Some(p) = obj.borrow_mut().props.get_mut(key) {
                p.set_value(value);
            }
        } else {
            obj.borrow_mut().props.insert(key, Property::plain(value));
        }
        // Only a canonical array index (< 2^32 - 1) updates `length`; larger numeric keys are
        // ordinary properties.
        if let Some(i) = key.parse::<u64>().ok().filter(|&i| i < 4294967295) {
            let i = i as usize;
            let len = self.array_length(obj);
            if i >= len {
                obj.borrow_mut().props.insert(
                    "length",
                    Property::data(Value::Num((i + 1) as f64), true, false, false),
                );
            }
        }
        Ok(true)
    }

    pub(crate) fn buffer_len(&self, ptr: usize) -> Option<usize> {
        if let Some(&id) = self.shared_buffers.get(&ptr) {
            return Some(shared_mem_get(id)?.lock().unwrap().len());
        }
        Some(self.array_buffers.get(&ptr)?.len())
    }

    /// A TypedArray's *current* element length, or `None` if it's out of bounds (a fixed-length view
    /// whose resizable buffer shrank below its range) or its buffer is detached. A length-tracking
    /// view recomputes its length from the buffer's current size.
    pub(crate) fn ta_len(&self, info: &TaInfo) -> Option<usize> {
        Self::ta_view_len(info, self.buffer_len(info.buffer)?)
    }

    #[inline]
    fn ta_view_len(info: &TaInfo, buflen: usize) -> Option<usize> {
        let es = info.kind.elsize();
        if info.track {
            if info.offset > buflen {
                None
            } else {
                Some((buflen - info.offset) / es)
            }
        } else if info.offset + info.len * es > buflen {
            None
        } else {
            Some(info.len)
        }
    }

    /// Classify a property key against a TypedArray's integer-index exotic behavior: a valid
    /// in-range element index, a *canonical numeric* key that isn't one (e.g. "1.5", "-0", "-1",
    /// out of range — these are inert: never stored, never reach the prototype), or an ordinary key.
    pub(crate) fn ta_index_kind(&self, info: &TaInfo, key: &str) -> TaIndex {
        let n = match self.canonical_numeric_index(key) {
            Some(n) => n,
            None => return TaIndex::Ordinary,
        };
        // Valid index: a non-negative integer (not -0) below the current length.
        if n >= 0.0
            && n.fract() == 0.0
            && !(n == 0.0 && n.is_sign_negative())
            && (n as usize) < self.ta_len(info).unwrap_or(0)
        {
            TaIndex::Element(n as usize)
        } else {
            TaIndex::Exotic
        }
    }

    /// CanonicalNumericIndexString: the numeric value when `key` is the canonical string form of a
    /// Number ("0", "1.5", "-0", "Infinity", "NaN"…), else None.
    pub(crate) fn canonical_numeric_index(&self, key: &str) -> Option<f64> {
        if key == "-0" {
            return Some(-0.0);
        }
        let n = match key {
            "Infinity" => f64::INFINITY,
            "-Infinity" => f64::NEG_INFINITY,
            "NaN" => f64::NAN,
            _ => key.parse::<f64>().ok()?,
        };
        if self.num_to_str(n) == key {
            Some(n)
        } else {
            None
        }
    }

    pub(crate) fn array_length(&self, obj: &Gc) -> usize {
        // A TypedArray's length lives in its info slot, not an own `length` property.
        if let Some(info) = self.typed_arrays.get(&(Rc::as_ptr(obj) as usize)) {
            return self.ta_len(info).unwrap_or(0);
        }
        match obj.borrow().props.length_property().map(|p| p.value()) {
            Some(Value::Num(n)) => n as usize,
            _ => 0,
        }
    }

    /// Array length for an operation that will iterate/allocate proportional to it. Errors with a
    /// RangeError past [`MAX_ARRAY_OP_LEN`] so a huge `.length` cannot exhaust memory.
    pub(crate) fn checked_array_len(&mut self, obj: &Gc) -> Result<usize, Abrupt> {
        let len = self.to_length(obj)?;
        if len > MAX_ARRAY_OP_LEN {
            return Err(self.throw("RangeError", "array length exceeds engine limit"));
        }
        Ok(len)
    }

    /// ToLength of an array-like's `length` property (coercing string/object lengths), clamped to
    /// the 2^53-1 spec maximum.
    pub(crate) fn to_length(&mut self, obj: &Gc) -> Result<usize, Abrupt> {
        Ok(self.to_length_number(obj)? as usize)
    }

    /// Keep the full ECMAScript length when addressing a property rather than host storage.
    pub(crate) fn to_length_number(&mut self, obj: &Gc) -> Result<f64, Abrupt> {
        let v = self.get_member(&Value::Obj(obj.clone()), "length")?;
        let n = self.to_number(&v)?;
        Ok(if n.is_nan() || n <= 0.0 {
            0.0
        } else {
            n.trunc().min(9007199254740991.0)
        })
    }

    // ----- garbage collection -----------------------------------------------------------------

    /// Allocation safe point. When live objects pass the floating threshold, run the cycle
    /// collector; if genuine retention still exceeds `MAX_LIVE`, throw rather than exhaust RAM.
    /// The cached UTF-16 view of `s` (see [`StrUnits`]): first access per string is O(len),
    /// every later one O(1) — pointer-compared against a small LRU. Short strings skip the
    /// cache entirely (the O(len) walk is trivial; caching them would just churn the LRU under
    /// code that touches thousands of small strings once each).
    pub(crate) fn units_of(&mut self, s: &crate::lstr::LStr) -> StrUnits {
        // An ASCII header already proves byte and UTF-16 indices agree.
        // Avoid rescanning short strings or retaining long ones in the LRU.
        if s.ascii_hint() {
            return StrUnits::Ascii;
        }
        if s.len() < 64 {
            return if s.is_ascii() {
                StrUnits::Ascii
            } else {
                StrUnits::Units(crate::jstr::units(s).into())
            };
        }
        if let Some(k) = self
            .str_units
            .iter()
            .rposition(|(k, _)| crate::lstr::LStr::ptr_eq(k, s))
        {
            let hit = self.str_units[k].1.clone();
            // Keep the hot entry last (evictions pop from the front).
            let n = self.str_units.len();
            self.str_units.swap(k, n - 1);
            return hit;
        }
        let u = if s.is_ascii() {
            StrUnits::Ascii
        } else {
            StrUnits::Units(crate::jstr::units(s).into())
        };
        if self.str_units.len() >= 8 {
            self.str_units.remove(0);
        }
        self.str_units.push((s.clone(), u.clone()));
        u
    }

    pub(crate) fn char_code_at_number(&mut self, s: &crate::lstr::LStr, n: f64) -> Value {
        let idx = if n.is_nan() { 0.0 } else { n.trunc() };
        if idx < 0.0 || !idx.is_finite() {
            return Value::Num(f64::NAN);
        }
        Value::Num(self.unit_at(s, idx as usize).map_or(f64::NAN, f64::from))
    }

    /// Code unit `idx` of `s`, through the cache. `None` = out of range.
    pub(crate) fn unit_at(&mut self, s: &crate::lstr::LStr, idx: usize) -> Option<u16> {
        #[cfg(target_arch = "x86_64")]
        if let Some(hit) = &self.hot_units {
            if crate::lstr::LStr::ptr_eq(s, &hit.source) {
                return hit.units.get(idx).copied();
            }
        }
        // Sequential reads usually hit the MRU entry. Borrow the units
        // in place and avoid a search and two reference count changes.
        if let Some((key, StrUnits::Units(units))) = self.str_units.last() {
            if crate::lstr::LStr::ptr_eq(key, s) {
                return units.get(idx).copied();
            }
        }
        match self.units_of(s) {
            StrUnits::Ascii => s.as_bytes().get(idx).map(|&b| b as u16),
            StrUnits::Units(u) => {
                let result = u.get(idx).copied();
                #[cfg(target_arch = "x86_64")]
                if s.len() >= 64 && self.jit_latin1_units.is_some() {
                    let entry = HotUnits {
                        source: s.clone(),
                        data: u.as_ptr(),
                        len: u.len(),
                        units: u,
                    };
                    if let Some(slot) = &mut self.hot_units {
                        **slot = entry;
                    } else {
                        self.hot_units = Some(Box::new(entry));
                    }
                }
                result
            }
        }
    }

    /// The fully materialized unit vector (for range/search operations): an ASCII entry is
    /// promoted in place, so the copy happens once per string, not per call.
    pub(crate) fn units_full(&mut self, s: &crate::lstr::LStr) -> Rc<Vec<u16>> {
        if s.len() < 64 {
            return crate::jstr::units(s).into();
        }
        if let Some(k) = self
            .str_units
            .iter()
            .rposition(|(k, _)| crate::lstr::LStr::ptr_eq(k, s))
        {
            if let StrUnits::Units(u) = &self.str_units[k].1 {
                return u.clone();
            }
            let u: Rc<Vec<u16>> = crate::jstr::units(s).into();
            self.str_units[k].1 = StrUnits::Units(u.clone());
            return u;
        }
        let u: Rc<Vec<u16>> = crate::jstr::units(s).into();
        if self.str_units.len() >= 8 {
            self.str_units.remove(0);
        }
        self.str_units.push((s.clone(), StrUnits::Units(u.clone())));
        u
    }

    /// `s.length` (UTF-16 units), through the cache.
    pub(crate) fn str_len(&mut self, s: &crate::lstr::LStr) -> usize {
        match self.units_of(s) {
            StrUnits::Ascii => s.len(),
            StrUnits::Units(u) => u.len(),
        }
    }

    /// [`gc_check`] amortized for layered calls. Direct JIT calls perform the cheap live-object
    /// comparison in machine code and enter this path only when collection is actually due.
    #[inline]
    pub(crate) fn gc_check_amortized(&mut self) -> Result<(), Abrupt> {
        self.poll_execution()?;
        self.gc_tick = self.gc_tick.wrapping_add(1);
        if self.gc_tick & GC_CALL_POLL_MASK == 0 {
            self.gc_check()
        } else {
            Ok(())
        }
    }

    /// Account for a sequence of non-allocating native calls. If a poll
    /// could do work, leave the tick untouched and use ordinary dispatch.
    pub(crate) fn try_batch_calls(&mut self, count: u32) -> bool {
        if self.depth >= MAX_EVAL_DEPTH || self.pending_tail.is_some() {
            return false;
        }
        if count > GC_CALL_POLL_MASK - (self.gc_tick & GC_CALL_POLL_MASK)
            && (crate::value::live_objects() > self.gc_next
                || scope_registry_len() > self.scope_gc_next)
        {
            return false;
        }
        self.gc_tick = self.gc_tick.wrapping_add(count);
        true
    }

    pub(crate) fn gc_check(&mut self) -> Result<(), Abrupt> {
        self.poll_execution()?;
        self.check_interrupt()?;
        // Scope churn is tracked separately: call-heavy code can retire millions of scopes while
        // allocating few objects, and each dead weak registry entry pins its allocation.
        if scope_registry_len() > self.scope_gc_next {
            let live = scope_registry_prune();
            self.scope_gc_next = live.saturating_mul(2).max(SCOPE_GC_TRIGGER);
        }
        if crate::value::live_objects() <= self.gc_next {
            return Ok(());
        }
        self.gc_collect();
        let live = crate::value::live_objects();
        if std::env::var_os("LUMEN_GC_LOG").is_some() {
            eprintln!("[gc] live={live}");
        }
        if live > MAX_LIVE {
            return Err(self.throw("RangeError", "allocation limit exceeded"));
        }
        // Re-arm: collect again once live doubles, clamped to [GC_TRIGGER, MAX_LIVE].
        self.gc_next = (live.saturating_mul(2)).clamp(GC_TRIGGER, MAX_LIVE);
        Ok(())
    }

    /// Pin `o` for the lifetime of its side-table entries (see `gc_pins`).
    pub(crate) fn gc_pin(&mut self, o: &Gc) {
        self.gc_pins.insert(Rc::as_ptr(o) as usize, o.clone());
    }

    /// Reuse the prepared subject across exec, replace and split in the same Unicode mode.
    pub(crate) fn re_text(
        &mut self,
        unicode: bool,
        s: &crate::lstr::LStr,
    ) -> Rc<crate::regex::ReText> {
        const RE_TEXT_CACHE_CAPACITY: usize = 32_768;
        let key = (RegexpSubject(s.clone()), unicode);
        if let Some(t) = self.re_texts.get(&key) {
            return t.clone();
        }
        let t = Rc::new(crate::regex::ReText::new_rc(unicode, s));
        // A count alone allows a stream of long suffixes to pin gigabytes.
        // Budget source bytes as well (decoded buffers are additional). Keep
        // even an oversized subject by itself for repeated exec at lastIndex.
        const MAX_SOURCE_BYTES: usize = 16 * 1024 * 1024;
        if self.re_texts.len() >= RE_TEXT_CACHE_CAPACITY
            || self.re_text_source_bytes.saturating_add(s.len()) > MAX_SOURCE_BYTES
        {
            self.re_texts.clear();
            self.re_text_source_bytes = 0;
        }
        self.re_text_source_bytes += s.len();
        self.re_texts.insert(key, t.clone());
        t
    }

    /// Refcount-based cycle collector. An object whose `Rc::strong_count` exceeds the references it
    /// receives from other heap objects has an *external* holder — the Rust stack, a scope, the
    /// global, or a side table — so it (and everything it reaches) is live. Everything else is
    /// referenced only from within unreachable cycles and is reclaimed by breaking its references.
    /// This needs no root enumeration, so it is safe to run in the middle of evaluation.
    /// The scopes `o` refers to: a user function's closure environment, a mapped `arguments`
    /// object's aliased parameter scope, and a class constructor's field-initializer environment.
    fn visit_scope_edges(&self, o: &Gc, mut visit: impl FnMut(&Env)) {
        #[cfg(lumen_jit)]
        if let Some(factory) = o.borrow().props.arrow_factory() {
            visit(&factory.parent);
        }
        if let Callable::User(user) = &o.borrow().call {
            visit(&user.env);
        }
        let ptr = Rc::as_ptr(o) as usize;
        if let Some(bindings) = self.module_ns.get(&ptr) {
            for binding in bindings.values() {
                if let crate::modules::NsBinding::Live(env, _) = binding {
                    visit(env);
                }
            }
        }
        if let Some((env, _)) = self.mapped_arguments.get(&ptr) {
            visit(env);
        }
        if let Some(ci) = self.class_info.get(&ptr) {
            visit(&ci.field_env);
        }
    }

    /// Heap values in pointer-keyed side tables are edges of their owning object, not
    /// permanent external roots. Include them in both reference counting and tracing.
    fn visit_object_edges(&self, object: &Gc, mut visit: impl FnMut(&Gc)) {
        crate::value::gc_edges::visit(object, &mut visit);
        if let Some(buffers::Backing::Private(buffer) | buffers::Backing::Published(buffer)) =
            self.typed_arrays.backing(&(Rc::as_ptr(object) as usize))
        {
            visit(buffer);
        }
        let ptr = Rc::as_ptr(object) as usize;
        let mut add = |value: &Value| {
            if let Value::Obj(o) = value {
                visit(o);
            }
        };
        if let Some(bindings) = self.module_ns.get(&ptr) {
            for binding in bindings.values() {
                if let crate::modules::NsBinding::Static(value) = binding {
                    add(value);
                }
            }
        }
        if let Some(forward) = self.promise_forward.get(&ptr) {
            add(forward);
        }
        if let Some(tokens) = self.fr_tokens.get(&ptr) {
            for token in tokens {
                add(token);
            }
        }
        if let Some(info) = self.class_info.get(&ptr) {
            for value in &info.instance_initializers {
                add(value);
            }
            for field in &info.fields {
                for value in &field.transforms {
                    add(value);
                }
            }
            for (_, property) in &info.private_members {
                add(&property.value());
                if let Some(value) = property.getter() {
                    add(value);
                }
                if let Some(value) = property.setter() {
                    add(value);
                }
            }
        }
    }

    fn module_values(&self, realm: usize) -> impl Iterator<Item = &Value> {
        self.modules
            .values_in(realm)
            .chain(self.module_source_objs.values_in(realm))
            .chain(self.deferred_ns_objs.values_in(realm))
            .chain(
                self.module_recs
                    .values_in(realm)
                    .flat_map(|rec| rec.values()),
            )
    }

    pub(crate) fn gc_collect(&mut self) {
        // Run embedder callbacks before the collector repurposes registry slots.
        let host_groups: Vec<_> = self
            .host_gc_groups
            .values()
            .flat_map(|provider| provider())
            .collect();
        let _inline_roots = self.inline_gc_roots();
        let mut scratch = std::mem::take(&mut self.gc_scratch);
        crate::value::gc_snapshot_into::<true>(&mut scratch.live);
        // Scopes are graph nodes too: a closure's captured environment references objects (its
        // bindings) and vice versa (`Callable::User`), so cycles routinely pass through them.
        scope_snapshot_into(&mut scratch.scopes);
        scratch.sidx.clear();
        scratch.sidx.reserve(scratch.scopes.len());
        for (k, e) in scratch.scopes.iter().enumerate() {
            scratch.sidx.insert(Rc::as_ptr(e) as usize, k);
        }
        scratch.s_internal.clear();
        scratch.s_internal.resize(scratch.scopes.len(), 0);
        scratch.s_mark.clear();
        scratch.s_mark.resize(scratch.scopes.len(), false);
        let live = &scratch.live;
        let scopes = &scratch.scopes;
        let sidx = &scratch.sidx;
        let s_internal = &mut scratch.s_internal;
        let s_mark = &mut scratch.s_mark;

        for value in host_groups.iter().flatten() {
            if let Value::Obj(object) = value {
                let b = object.borrow();
                b.gc_internal.set(b.gc_internal.get() + 1);
            }
        }
        // The snapshot reset internal counts. Count edges between heap nodes.
        for o in live {
            // Object.prototype is always held by this interpreter. Count every
            // reference, but only schedule a second walk if it can reach more.
            let mut leaf = true;
            self.visit_object_edges(o, |p| {
                leaf &= Rc::ptr_eq(p, &self.object_proto);
                let pb = p.borrow();
                pb.gc_internal.set(pb.gc_internal.get() + 1);
            });
            self.visit_scope_edges(o, |e| {
                leaf = false;
                if let Some(&k) = sidx.get(&(Rc::as_ptr(e) as usize)) {
                    s_internal[k] += 1;
                }
            });
            o.borrow().gc_mark.set(if leaf {
                GcMark::UnmarkedLeaf
            } else {
                GcMark::Unmarked
            });
        }
        for e in scopes {
            let b = e.borrow();
            if let Some(p) = &b.parent {
                if let Some(&k) = sidx.get(&(Rc::as_ptr(p) as usize)) {
                    s_internal[k] += 1;
                }
            }
            if let Some(Value::Obj(o)) = &b.with_obj {
                let ob = o.borrow();
                ob.gc_internal.set(ob.gc_internal.get() + 1);
            }
            for o in b.vars.deferred_prototypes() {
                let ob = o.borrow();
                ob.gc_internal.set(ob.gc_internal.get() + 1);
            }
            for bind in b.vars.resident_values() {
                if let Value::Obj(o) = &bind.value {
                    let ob = o.borrow();
                    ob.gc_internal.set(ob.gc_internal.get() + 1);
                }
                if let Some((ie, _)) = bind.import_ref.as_deref() {
                    if let Some(&k) = sidx.get(&(Rc::as_ptr(ie) as usize)) {
                        s_internal[k] += 1;
                    }
                }
            }
        }

        // Collection entries belong to the collection, even though their
        // backing storage lives outside the object. Counting these owners as
        // external roots would keep a cycle through a Map or Set alive forever.
        for data in self.map_data.values() {
            data.visit_objects(|object| {
                let b = object.borrow();
                b.gc_internal.set(b.gc_internal.get() + 1);
            });
        }

        // Each index pins its keys. Count these bookkeeping references as internal.
        for o in self.gc_pins.values().chain(self.proxies.values()) {
            let b = o.borrow();
            // Pinned objects can own additional edges in side tables, e.g. Map entries.
            b.gc_mark.set(GcMark::Unmarked);
            b.gc_internal.set(b.gc_internal.get() + 1);
        }
        // A retired realm registry is an internal owner, not a permanent root. Treat its
        // intrinsics, lexical environment and private host values as one graph component. If
        // any of its anchors is reachable (e.g. an escaped child function), marking below
        // retains the entire realm so cross-realm calls and host primitives remain valid.
        // Borrow anchors without adding strong roots. Recording the actual objects and
        // scope slots lets each marking round inspect only retired realm state.
        let mut realm_anchors = Vec::new();
        let mut realm_scopes = Vec::new();
        for &id in &self.retired_realms {
            let Some(realm) = self.realms.get(&id) else {
                continue;
            };
            for object in realm.object_roots() {
                let b = object.borrow();
                b.gc_internal.set(b.gc_internal.get() + 1);
                realm_anchors.push((object, id));
            }
            let env_id = Rc::as_ptr(&realm.global_env) as usize;
            if let Some(&k) = sidx.get(&env_id) {
                s_internal[k] += 1;
                realm_scopes.push((k, id));
            }
            for value in self.module_values(id) {
                if let Value::Obj(object) = value {
                    let b = object.borrow();
                    b.gc_internal.set(b.gc_internal.get() + 1);
                    realm_anchors.push((object, id));
                }
            }
            for record in self.module_recs.values_in(id) {
                let ptr = Rc::as_ptr(record.env()) as usize;
                if let Some(&k) = sidx.get(&ptr) {
                    s_internal[k] += 1;
                    realm_scopes.push((k, id));
                }
            }
            if let Some(values) = self.realm_host_roots.get(&id) {
                for value in values.values() {
                    if let Value::Obj(object) = value {
                        let b = object.borrow();
                        b.gc_internal.set(b.gc_internal.get() + 1);
                        realm_anchors.push((object, id));
                    }
                }
            }
        }
        for ((id, _), value) in &self.template_cache {
            if self.retired_realms.contains(id) {
                if let Value::Obj(object) = value {
                    let b = object.borrow();
                    b.gc_internal.set(b.gc_internal.get() + 1);
                    realm_anchors.push((object, *id));
                }
            }
        }
        // IsHTMLDDA's identity registry is bookkeeping, just like gc_pins. Otherwise its
        // Function.prototype reference would keep every retired realm alive forever.
        for object in &self.htmldda {
            let b = object.borrow();
            b.gc_internal.set(b.gc_internal.get() + 1);
        }
        if let Some(last) = &self.regexp_last {
            let b = last.ctor.borrow();
            b.gc_internal.set(b.gc_internal.get() + 1);
        }
        // Call-cache identity pins must not retain the contents of detached global scopes.
        for env in &self.global_env_pins {
            if let Some(&k) = sidx.get(&(Rc::as_ptr(env) as usize)) {
                s_internal[k] += 1;
            }
        }
        let mut reached_realms = crate::fasthash::FastSet::<usize>::default();
        // Roots: nodes with a reference from outside the heap graph (the Rust call stack, the
        // Interp's own fields, module/realm registries, coroutine threads). `strong_count`
        // includes exactly one clone held by the snapshot, so external refs == strong - internal - 1.
        let stack = &mut scratch.stack;
        let sstack = &mut scratch.sstack;
        stack.clear();
        sstack.clear();
        // Mark leaves without pushing a redundant second walk of their properties.
        let mark_object = |o: &Gc, stack: &mut Vec<Gc>| {
            if o.borrow().gc_mark.replace(GcMark::Marked) == GcMark::Unmarked {
                stack.push(o.clone());
            }
        };
        let dump = std::env::var_os("LUMEN_GC_DUMP").is_some();
        let mut shown = 0;
        for (slot, o) in live.iter().enumerate() {
            let b = o.borrow();
            // Each slot was checked to fit u32 at allocation. Compaction
            // only decreases it. No object can drop during the snapshot.
            let internal = b.gc_internal.replace(slot as u32) as usize;
            let strong = Rc::strong_count(o);
            let root = strong > internal + 1;
            if root {
                mark_object(o, stack);
                if dump && shown < 60 {
                    let keys = b.props.diagnostic_keys();
                    eprintln!("[gc-dump] root strong={strong} internal={internal} props={keys:?}");
                    shown += 1;
                }
            }
        }
        for (k, e) in scopes.iter().enumerate() {
            if Rc::strong_count(e) > s_internal[k] as usize + 1 {
                s_mark[k] = true;
                sstack.push(e.clone());
            }
        }
        // Debug: `LUMEN_GC_DUMP=1` prints each external-rooted object's shape (its first prop
        // names) with strong/internal counts — the fastest way to see WHAT pins a leaked graph.
        if dump {
            let mut sshown = 0;
            for (k, e) in scopes.iter().enumerate() {
                let internal = s_internal[k] as usize;
                let strong = Rc::strong_count(e);
                if strong <= internal + 1 {
                    continue;
                }
                let b = e.borrow();
                let vars: Vec<&str> = b.vars.keys().take(6).map(|k| &**k).collect();
                eprintln!("[gc-dump] scope-root strong={strong} internal={internal} vars={vars:?}");
                sshown += 1;
                if sshown >= 40 {
                    break;
                }
            }
        }
        // A reachable WeakMap keeps a value alive only when the key is
        // independently reachable. Queue unresolved edges by key so chains
        // through other maps and scopes converge without repeated heap scans.
        // Entries stay borrowed until marking ends; no JS runs during GC.
        let mut pending: crate::fasthash::FastMap<usize, Vec<&Gc>> = Default::default();
        // Mark everything reachable from the roots, across both node types.
        loop {
            if let Some(o) = stack.pop() {
                let mut mark = |p: &Gc| mark_object(p, stack);
                self.visit_object_edges(&o, &mut mark);
                let ptr = Rc::as_ptr(&o) as usize;
                if !pending.is_empty() {
                    if let Some(values) = pending.remove(&ptr) {
                        for value in values {
                            mark(value);
                        }
                    }
                }
                if let Some(data) = self.map_data.get(&ptr) {
                    if data.is_weak() {
                        for (key, value) in data.iter() {
                            let Value::Obj(value) = value else { continue };
                            if let Value::Obj(key) = key {
                                let b = key.borrow();
                                if !b.gc_marked() {
                                    // Even a leaf must drain its pending values if reached later.
                                    b.gc_mark.set(GcMark::Unmarked);
                                    pending
                                        .entry(Rc::as_ptr(key) as usize)
                                        .or_default()
                                        .push(value);
                                    continue;
                                }
                            }
                            mark(value);
                        }
                    } else {
                        data.visit_objects(mark);
                    }
                }
                self.visit_scope_edges(&o, |e| {
                    if let Some(&k) = sidx.get(&(Rc::as_ptr(e) as usize)) {
                        if !s_mark[k] {
                            s_mark[k] = true;
                            sstack.push(e.clone());
                        }
                    }
                });
                continue;
            }
            if stack.is_empty() && sstack.is_empty() {
                for group in &host_groups {
                    if group
                        .iter()
                        .any(|value| matches!(value, Value::Obj(o) if o.borrow().gc_marked()))
                    {
                        for value in group {
                            if let Value::Obj(object) = value {
                                if !object.borrow().gc_marked() {
                                    object.borrow().gc_mark.set(GcMark::Marked);
                                    stack.push(object.clone());
                                }
                            }
                        }
                    }
                }
                // The ordinary graph queues may have newly reached an anchor or global scope.
                // Expand each retired realm once, before processing those queues. No cloned roots
                // are retained during the root-count phase above.
                let reached: Vec<_> = realm_anchors
                    .iter()
                    .filter_map(|&(object, id)| object.borrow().gc_marked().then_some(id))
                    .chain(
                        realm_scopes
                            .iter()
                            .filter_map(|&(slot, id)| s_mark[slot].then_some(id)),
                    )
                    .filter(|id| !reached_realms.contains(id))
                    .collect();
                for id in reached {
                    if !reached_realms.insert(id) {
                        continue;
                    }
                    for value in self.module_values(id) {
                        if let Value::Obj(object) = value {
                            if !object.borrow().gc_marked() {
                                object.borrow().gc_mark.set(GcMark::Marked);
                                stack.push(object.clone());
                            }
                        }
                    }
                    for record in self.module_recs.values_in(id) {
                        if let Some(&k) = sidx.get(&(Rc::as_ptr(record.env()) as usize)) {
                            if !s_mark[k] {
                                s_mark[k] = true;
                                sstack.push(record.env().clone());
                            }
                        }
                    }
                    for ((owner, _), value) in &self.template_cache {
                        if *owner == id {
                            if let Value::Obj(object) = value {
                                if !object.borrow().gc_marked() {
                                    object.borrow().gc_mark.set(GcMark::Marked);
                                    stack.push(object.clone());
                                }
                            }
                        }
                    }
                    if let Some(realm) = self.realms.get(&id) {
                        for object in realm.object_roots() {
                            if !object.borrow().gc_marked() {
                                object.borrow().gc_mark.set(GcMark::Marked);
                                stack.push(object.clone());
                            }
                        }
                        if let Some(&k) = sidx.get(&(Rc::as_ptr(&realm.global_env) as usize)) {
                            if !s_mark[k] {
                                s_mark[k] = true;
                                sstack.push(realm.global_env.clone());
                            }
                        }
                    }
                    if let Some(values) = self.realm_host_roots.get(&id) {
                        for value in values.values() {
                            if let Value::Obj(object) = value {
                                if !object.borrow().gc_marked() {
                                    object.borrow().gc_mark.set(GcMark::Marked);
                                    stack.push(object.clone());
                                }
                            }
                        }
                    }
                }
                if stack.is_empty() && sstack.is_empty() {
                    break;
                }
                continue;
            }
            let Some(e) = sstack.pop() else { continue };
            let b = e.borrow();
            if let Some(p) = &b.parent {
                if let Some(&k) = sidx.get(&(Rc::as_ptr(p) as usize)) {
                    if !s_mark[k] {
                        s_mark[k] = true;
                        sstack.push(p.clone());
                    }
                }
            }
            if let Some(Value::Obj(o)) = &b.with_obj {
                mark_object(o, stack);
            }
            for o in b.vars.deferred_prototypes() {
                mark_object(o, stack);
            }
            for bind in b.vars.resident_values() {
                if let Value::Obj(o) = &bind.value {
                    mark_object(o, stack);
                }
                if let Some((ie, _)) = bind.import_ref.as_deref() {
                    if let Some(&k) = sidx.get(&(Rc::as_ptr(ie) as usize)) {
                        if !s_mark[k] {
                            s_mark[k] = true;
                            sstack.push(ie.clone());
                        }
                    }
                }
            }
        }

        // Root classification already restored the registry slots. Release
        // the borrowed edges before removing entries with unreachable keys.
        drop(pending);
        for data in self.map_data.values_mut() {
            data.sweep_weak_keys();
        }

        // Sweep: clear unmarked (garbage) objects to break their cycles; once `live` drops, their
        // refcounts hit zero and they are freed. Also evict them from pointer-keyed side tables so a
        // future object reusing the address can't inherit stale metadata.
        #[cfg(not(target_arch = "wasm32"))]
        let mut garbage = 0usize;
        for o in live {
            if !o.borrow().gc_marked() {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    garbage += 1;
                }
                let ptr = Rc::as_ptr(o) as usize;
                self.module_ns.remove(&ptr);
                self.eval_realm_fns.remove(&ptr);
                self.fr_tokens.remove(&ptr);
                // The snapshot keeps the object alive during side-table eviction.
                self.deferred_ns.remove(&ptr);
                if matches!(o.borrow().exotic, Exotic::Proxy(_)) {
                    self.proxies.remove(&ptr);
                }
                if self.gc_pins.remove(&ptr).is_some() {
                    self.class_info.remove(&ptr);
                    self.map_data.remove(&ptr);
                    if let Some((info, backing)) = self.typed_arrays.remove(&ptr) {
                        self.array_buffers.invalidate();
                        // Until publication the view owns the only reference.
                        // Evict bytes before dropping that object.
                        if matches!(backing, buffers::Backing::Private(_)) {
                            self.array_buffers.remove(&info.buffer);
                        }
                    }
                    self.data_views.remove(&ptr);
                    self.regexps.remove(&ptr);
                    self.temporal.remove(&ptr);
                    self.array_buffers.remove(&ptr);
                    self.shared_buffers.remove(&ptr);
                    self.immutable_buffers.remove(&ptr);
                    self.generators.remove(&ptr);
                    self.parked_async.remove(&ptr);
                    self.async_gens.remove(&ptr);
                    self.async_gen_busy.remove(&ptr);
                    self.async_gen_queue.remove(&ptr);
                    self.mapped_arguments.remove(&ptr);
                    self.promise_forward.remove(&ptr);
                }
                let mut b = o.borrow_mut();
                b.props.clear();
                b.proto = None;
                b.call = Callable::None;
                b.exotic = Exotic::None;
            }
        }
        // Sweep garbage scopes the same way: emptying them breaks env-involving cycles.
        for (k, e) in scopes.iter().enumerate() {
            if !s_mark[k] {
                let mut b = e.borrow_mut();
                b.vars.clear();
                b.parent = None;
                b.with_obj = None;
            }
        }
        let dead_realms: Vec<_> = self
            .retired_realms
            .iter()
            .copied()
            .filter(|id| !reached_realms.contains(id))
            .collect();
        for id in dead_realms {
            self.modules.remove_realm(id);
            self.module_recs.remove_realm(id);
            self.module_source_objs.remove_realm(id);
            self.deferred_ns_objs.remove_realm(id);
            self.realms.remove(&id);
            self.realm_host_roots.remove(&id);
            self.realm_host_resources.remove(&id);
            self.host_gc_groups.remove(&id);
            self.retired_realms.remove(&id);
            self.template_cache.retain(|(owner, _), _| *owner != id);
        }
        self.htmldda.retain(|o| o.borrow().gc_marked());
        if self
            .regexp_last
            .as_ref()
            .is_some_and(|last| !last.ctor.borrow().gc_marked())
        {
            self.regexp_last = None;
        }
        // Release the snapshot handles before returning the scratch buffers. A high threshold
        // confines the expensive platform pressure-relief call to phase changes, not ordinary
        // generational churn.
        scratch.clear();
        self.gc_scratch = scratch;
        #[cfg(not(target_arch = "wasm32"))]
        if garbage >= 50_000 {
            crate::fastalloc::trim();
        }
    }

    // ----- calling ----------------------------------------------------------------------------

    /// Repeated host and promise callbacks with compiled synchronous bodies
    /// can borrow the live closure and code directly. The ordinary entry
    /// still handles tiering, proxies, bound functions and realm transitions.
    pub(crate) fn call_callback(
        &mut self,
        callee: &Value,
        this: Value,
        args: &[Value],
    ) -> Completion {
        if self.tier == crate::bytecode::Tier::Jit
            && !self.multi_realm()
            && !self.constructing
            && matches!(self.new_target, Value::Undefined)
        {
            if let Some(result) = self.try_compiled_callback(callee, &this, args) {
                return result;
            }
        }
        self.call(callee.clone(), this, args)
    }

    fn try_compiled_callback(
        &mut self,
        callee: &Value,
        this: &Value,
        args: &[Value],
    ) -> Option<Completion> {
        let obj = callee.as_obj()?;
        let user = match &obj.borrow().call {
            Callable::User(user) => user.clone(),
            _ => return None,
        };
        let func = &user.func;
        let chunk = func.code2.get().or_else(|| func.code.get())?.as_ref()?;
        if func.is_generator
            || func.is_async
            || func.body.native.is_some()
            || user.env.borrow().under_with
            || self.class_info.contains_key(&(Rc::as_ptr(obj) as usize))
        {
            return None;
        }
        if let Err(e) = self.enter_call() {
            return Some(Err(e));
        }
        self.fn_frames.push(FnFrame {
            inline: std::ptr::null(),
            fn_ptr: Rc::as_ptr(obj) as usize,
            coro: self.cur_coro,
            strict: func.is_strict,
            extra: None,
        });
        let this = if chunk.uses_this() {
            self.bind_compiled_this(func, chunk, this.clone(), false)
        } else {
            Value::Undefined
        };
        let result = self.run_compiled_chunk(func, chunk, &user.env, this, args, false);
        self.fn_frames.pop();
        Some(self.finish_call(result))
    }

    #[inline]
    fn enter_call(&mut self) -> Result<(), Abrupt> {
        self.poll_execution()?;
        self.depth += 1;
        if self.depth > MAX_EVAL_DEPTH {
            self.depth -= 1;
            return Err(self.throw("RangeError", "Maximum call stack size exceeded"));
        }
        if let Err(e) = self.gc_check_amortized() {
            self.depth -= 1;
            return Err(e);
        }
        Ok(())
    }

    pub fn call(&mut self, callee: Value, this: Value, args: &[Value]) -> Result<Value, Abrupt> {
        self.enter_call()?;
        let result = self.call_inner(callee, this, args);
        self.finish_call(result)
    }

    /// Keep the normal call boundary, including cancellation, collection and tail calls.
    /// Inspect live descriptors' callees only after polling, without holding a receiver borrow.
    fn call_accessor(&mut self, callee: Value, this: Value, args: &[Value]) -> Completion {
        self.enter_call()?;
        let result = if let Some(value) = self.try_field_accessor(&callee, &this, args) {
            Ok(value)
        } else {
            self.call_inner(callee, this, args)
        };
        self.finish_call(result)
    }

    #[inline]
    fn finish_call(&mut self, mut r: Completion) -> Completion {
        // Trampoline: a proper tail call unwound out of the callee re-dispatches here, in the
        // same stack frame, so mutual tail recursion runs in constant stack space.
        while r.is_ok() {
            match self.pending_tail.take() {
                Some(bx) => {
                    let (f, t, a) = *bx;
                    if let Err(e) = self.gc_check_amortized() {
                        r = Err(e);
                        break;
                    }
                    r = self.call_inner(f, t, &a);
                }
                None => break,
            }
        }
        self.depth -= 1;
        r
    }

    /// GetFunctionRealm: the realm-global pointer of `obj`, unwrapping bound functions and
    /// proxies (a revoked proxy is a TypeError). `None` means the active realm.
    pub(crate) fn get_function_realm_global(&mut self, obj: &Gc) -> Result<Option<usize>, Abrupt> {
        let mut cur = obj.clone();
        for _ in 0..64 {
            if let Some((target, handler)) = self.proxy_at(&cur) {
                if matches!(handler, Value::Null) {
                    return Err(self.throw("TypeError", "proxy has been revoked"));
                }
                match target {
                    Value::Obj(t) => {
                        cur = t;
                        continue;
                    }
                    _ => return Ok(None),
                }
            }
            let bound = match &cur.borrow().call {
                Callable::Bound(bound) => Some(bound.target.clone()),
                _ => None,
            };
            match bound {
                Some(t) => cur = t,
                None => return Ok(self.callee_realm_global(&cur)),
            }
        }
        Ok(None)
    }

    pub(crate) fn call_inner(
        &mut self,
        callee: Value,
        this: Value,
        args: &[Value],
    ) -> Result<Value, Abrupt> {
        // A cross-realm callee runs with its own realm's intrinsics active (so a thrown TypeError,
        // a fresh object's prototype, or a global lookup lands in the right realm).
        if self.multi_realm() {
            if let Value::Obj(o) = &callee {
                // A proxy's trap machinery runs in the caller's realm (the trap-arguments array is
                // a caller-realm Array); invoking the trap function swaps on its own.
                if !self.proxies.contains_key(&(Rc::as_ptr(o) as usize)) {
                    if let Some(gptr) = self.callee_realm_global(o) {
                        let saved = self.snapshot_realm();
                        let target = self.realms[&gptr].snapshot_clone();
                        self.restore_realm(&target);
                        let r = self.call_dispatch(callee, this, args);
                        self.restore_realm(&saved);
                        return r;
                    }
                }
            }
        }
        self.call_dispatch(callee, this, args)
    }

    /// The realm (keyed by its global's pointer) a function belongs to, when it is NOT the active
    /// realm. A user function's realm is the one whose global scope its environment chain is
    /// rooted in; anything else is resolved by finding which realm's %Function.prototype% sits on
    /// its prototype chain.
    pub(crate) fn callee_realm_global(&self, obj: &Gc) -> Option<usize> {
        if let Callable::User(user) = &obj.borrow().call {
            // Walk to the scope root by raw pointer — every hop is kept alive transitively by
            // `env` (which the callee's `call` field owns) and nothing mutates the parent links,
            // so this skips a refcount round-trip per hop on every construct/call that asks.
            let root = {
                let mut cur: *const RefCell<Scope> = Rc::as_ptr(&user.env);
                loop {
                    let parent = unsafe { (*cur).borrow().parent.as_ref().map(Rc::as_ptr) };
                    match parent {
                        Some(p) => cur = p,
                        None => break,
                    }
                }
                cur
            };
            // The overwhelmingly common case: the callee closes over THIS realm's global scope.
            if root == Rc::as_ptr(&self.global_env) {
                return None;
            }
            for (g, rs) in &self.realms {
                if root == Rc::as_ptr(&rs.global_env) {
                    if Rc::ptr_eq(&rs.global, &self.global) {
                        return None;
                    }
                    return Some(*g);
                }
            }
        }
        let mut cur = obj.borrow().proto.clone();
        let mut hops = 0;
        while let Some(p) = cur {
            if Rc::ptr_eq(&p, &self.function_proto) {
                return None;
            }
            for (g, rs) in &self.realms {
                if Rc::ptr_eq(&p, &rs.function_proto) {
                    if Rc::ptr_eq(&rs.function_proto, &self.function_proto) {
                        return None;
                    }
                    return Some(*g);
                }
            }
            hops += 1;
            if hops > 8 {
                break;
            }
            cur = p.borrow().proto.clone();
        }
        None
    }

    fn call_dispatch(
        &mut self,
        callee: Value,
        this: Value,
        args: &[Value],
    ) -> Result<Value, Abrupt> {
        let obj = match &callee {
            Value::Obj(o) => o.clone(),
            _ => {
                return Err(self.throw(
                    "TypeError",
                    format!("{} is not a function", type_name(&callee)),
                ))
            }
        };
        // Proxy with an `apply` trap (or forward to the target).
        if !self.proxies.is_empty() {
            if let Some((target, handler)) = self.proxy_at(&obj) {
                let trap = self.get_member(&handler, "apply")?;
                if matches!(trap, Value::Undefined | Value::Null) {
                    return self.call(target, this, args);
                }
                if !trap.is_callable() {
                    return Err(self.throw("TypeError", "proxy 'apply' trap is not callable"));
                }
                let arr = self.make_array(args.to_vec());
                return self.call(trap, handler, &[target, this, arr]);
            }
        }
        // An indirect call to another realm's `eval` runs in that realm's global scope. (A direct
        // `eval(...)` of the current realm is intercepted earlier, in `eval_call`.) Only a
        // native function can be a realm's `eval` — skip the property lookup for user calls,
        // which is every hot call (the main realm always registers, so the map is never empty).
        if self.multi_realm() && self.eval_realm_fns.contains(&(Rc::as_ptr(&obj) as usize)) {
            let realm_g = obj.borrow().props.get("__eval_realm").map(|p| p.value());
            if let Some(realm_g @ Value::Obj(_)) = realm_g {
                return match args.first() {
                    Some(Value::Str(s)) => {
                        let s = s.clone();
                        self.eval_in_realm(&realm_g, &s)
                    }
                    Some(other) => Ok(other.clone()),
                    None => Ok(Value::Undefined),
                };
            }
        }

        let call = obj.borrow().call.clone();
        // A plain call is never constructing (only `new` sets the flag). Clearing it here keeps a
        // wrapper constructor invoked as a function — `Number(x)` — from boxing. `new.target` is
        // likewise cleared so a native constructor called *as a function* during an outer `new`
        // (e.g. `new F(){ Function('a','b') }`) doesn't inherit the outer new.target.
        let saved_ctor = self.constructing;
        let saved_nt = self.new_target.clone();
        self.constructing = false;
        // An arrow inherits the enclosing new.target lexically — don't clear it for one.
        if !matches!(&call, Callable::User(user) if user.func.is_arrow) {
            self.new_target = Value::Undefined;
        }
        let r = match call {
            Callable::None => Err(self.throw("TypeError", "value is not a function")),
            Callable::Native(_) | Callable::NativeData(_) => {
                self.dispatch_native(&call, this, args)
            }
            Callable::User(user) => {
                // A class constructor cannot be [[Call]]ed. (Empty-map guard: this runs on every
                // single call, and most programs define no classes.)
                if !self.class_info.is_empty()
                    && self.class_info.contains_key(&(Rc::as_ptr(&obj) as usize))
                {
                    return Err(self.throw(
                        "TypeError",
                        "Class constructor cannot be invoked without 'new'",
                    ));
                }
                self.call_user(&user.func, user.env.clone(), this, args, false, &obj)
            }
            Callable::Bound(bound) => {
                self.poll_execution()?;
                let mut all = bound.args.clone();
                all.extend_from_slice(args);
                self.call(Value::Obj(bound.target), bound.this, &all)
            }
            Callable::WrappedShadow(shadow) => {
                self.call_wrapped_shadow(shadow.realm, (*shadow.target).clone(), args)
            }
            Callable::WrappedCross(cross) => {
                let realm = cross.realm;
                let parent = cross.parent;
                let target = cross.target;
                if std::env::var("LUMEN_DBG").is_ok() {
                    eprintln!(
                        "DBG cross enter realm={realm} parent={parent:x} self={:p} tkind={}",
                        self as *const Interp,
                        match &*target {
                            Value::Obj(o) => match &o.borrow().call {
                                Callable::User(_) => "user",
                                Callable::WrappedShadow(_) => "wshadow",
                                Callable::WrappedCross(_) => "wcross",
                                Callable::Native(_) | Callable::NativeData(_) => "native",
                                _ => "other",
                            },
                            _ => "nonobj",
                        }
                    );
                }
                // SAFETY: the host Interp (engine root or a boxed sub-realm) is pinned in memory
                // while any of its sub-realm's objects — including this wrapper — exist, and it
                // is suspended (not mutably borrowed) whenever sub-realm code runs.
                let host: &mut Interp = unsafe { &mut *(parent as *mut Interp) };
                let mut out_args = Vec::with_capacity(args.len());
                for a in args {
                    if a.is_callable() {
                        match host.make_wrapped_shadow(realm, a.clone()) {
                            Ok(w) => out_args.push(w),
                            Err(_) => {
                                return Err(self.throw(
                                    "TypeError",
                                    "cannot wrap the callable argument for the host realm",
                                ))
                            }
                        }
                    } else if matches!(a, Value::Obj(_)) {
                        return Err(self.throw(
                            "TypeError",
                            "wrapped function arguments must be primitives or callables",
                        ));
                    } else {
                        out_args.push(a.clone());
                    }
                }
                match host.call(*target, Value::Undefined, &out_args) {
                    Ok(v) if !matches!(v, Value::Obj(_)) => Ok(v),
                    Ok(v) if v.is_callable() => Ok(self.make_wrapped_cross(realm, parent, v)),
                    Ok(_) => {
                        Err(self.throw("TypeError", "a wrapped function returned a non-primitive"))
                    }
                    Err(e) => {
                        if std::env::var("LUMEN_DBG").is_ok() {
                            eprintln!(
                                "DBG cross err: {:?}",
                                match &e {
                                    Abrupt::Throw(Value::Str(s)) => format!("str {s}"),
                                    Abrupt::Throw(Value::Obj(o)) => format!(
                                        "obj {:?}",
                                        o.borrow()
                                            .props
                                            .get("message")
                                            .map(|p| p.value())
                                            .and_then(|v| match v {
                                                Value::Str(s) => Some(s.to_string()),
                                                _ => None,
                                            })
                                    ),
                                    _ => "non-throw".to_string(),
                                }
                            );
                        }
                        Err(self.throw("TypeError", "a wrapped function threw in the host realm"))
                    }
                }
            }
            // Auto-accessor get/set: the receiver must *own* the private backing field (so a static
            // accessor reached through a subclass, which doesn't carry the slot, throws).
            Callable::AccessorGet(key) => self.accessor_load(&this, &key),
            Callable::AccessorSet(key) => self.accessor_store(
                &this,
                &key,
                args.first().cloned().unwrap_or(Value::Undefined),
            ),
            // Decorator `context.access` get/set: read/write a named property on the first argument.
            Callable::PropGet(key) => {
                let recv = args.first().cloned().unwrap_or(Value::Undefined);
                self.get_member(&recv, &key)
            }
            Callable::PropSet(key) => {
                let recv = args.first().cloned().unwrap_or(Value::Undefined);
                let val = args.get(1).cloned().unwrap_or(Value::Undefined);
                self.set_member(&recv, &key, val).map(|_| Value::Undefined)
            }
        };
        self.constructing = saved_ctor;
        self.new_target = saved_nt;
        r
    }

    /// Read an auto-accessor's backing field off `this`, throwing if `this` lacks the slot.
    fn accessor_load(&mut self, this: &Value, key: &str) -> Result<Value, Abrupt> {
        match this {
            Value::Obj(o) if o.borrow().props.contains(key) => {
                Ok(o.borrow().props.get(key).map(|p| p.value()).unwrap())
            }
            _ => Err(self.throw(
                "TypeError",
                "cannot read auto-accessor backing field from an unrelated object",
            )),
        }
    }

    /// Write an auto-accessor's backing field on `this`, throwing if `this` lacks the slot.
    fn accessor_store(&mut self, this: &Value, key: &str, value: Value) -> Result<Value, Abrupt> {
        match this {
            Value::Obj(o) if o.borrow().props.contains(key) => {
                if let Some(p) = o.borrow_mut().props.get_mut(key) {
                    p.set_value(value);
                }
                Ok(Value::Undefined)
            }
            _ => Err(self.throw(
                "TypeError",
                "cannot write auto-accessor backing field on an unrelated object",
            )),
        }
    }

    /// Make a ShadowRealm wrapped function: a caller-realm callable around `target` in `realm`.
    /// CopyNameAndLength copies the target's `length` (a non-negative integer) and `name` (a string,
    /// else "") — a throwing `length`/`name` getter propagates.
    /// The namespace object of a loaded module (for ShadowRealm.importValue).
    pub(crate) fn module_namespace(&self, key: &str) -> Option<Value> {
        self.module_recs.get(key).map(|m| m.ns.clone())
    }

    /// Marshal an evaluate/importValue result out of the shadow realm `realm`.
    pub(crate) fn make_shadow_result(&mut self, realm: usize, v: Value) -> Result<Value, Abrupt> {
        self.marshal_from_shadow(realm, v)
    }

    /// Marshal one value crossing OUT of a shadow realm into this (host) realm.
    fn marshal_from_shadow(&mut self, realm: usize, v: Value) -> Result<Value, Abrupt> {
        if !matches!(v, Value::Obj(_)) {
            return Ok(v);
        }
        if v.is_callable() {
            return self.make_wrapped_shadow(realm, v);
        }
        Err(self.throw(
            "TypeError",
            "only primitives and callables may cross a ShadowRealm boundary",
        ))
    }

    pub(crate) fn make_wrapped_shadow(
        &mut self,
        realm: usize,
        target: Value,
    ) -> Result<Value, Abrupt> {
        let f = Object::new(Some(self.function_proto.clone()));
        f.borrow_mut().call = Callable::wrapped_shadow(realm, target.clone());
        // CopyNameAndLength: the Gets run in the realm that owns `target` (its proxy state
        // lives there); an abrupt Get is a TypeError of the calling realm.
        let bad = |i: &mut Interp| {
            i.throw(
                "TypeError",
                "wrapped function name/length are not accessible",
            )
        };
        let (length_r, name_r) = match self.shadow_realms.remove(&realm) {
            Some(mut sub) => {
                // HasOwnProperty first (its [[GetOwnProperty]] trap is observable and may throw).
                let l = match crate::builtins::has_own_property_trapped(&mut sub, &target, "length")
                {
                    Ok(true) => sub.get_member(&target, "length"),
                    Ok(false) => Ok(Value::Num(0.0)),
                    Err(e) => Err(Abrupt::Throw(e)),
                };
                let n = sub.get_member(&target, "name");
                self.shadow_realms.insert(realm, sub);
                (l, n)
            }
            None => (
                self.get_member(&target, "length"),
                self.get_member(&target, "name"),
            ),
        };
        let length = match length_r {
            Ok(Value::Num(n)) if n.is_finite() => n.trunc().max(0.0),
            Ok(Value::Num(n)) if n == f64::INFINITY => f64::INFINITY,
            Ok(_) => 0.0,
            Err(_) => return Err(bad(self)),
        };
        let name = match name_r {
            Ok(Value::Str(s)) => s.to_string(),
            Ok(_) => String::new(),
            Err(_) => return Err(bad(self)),
        };
        {
            let mut b = f.borrow_mut();
            b.props.insert(
                "length",
                Property::data(Value::Num(length), false, false, true),
            );
            b.props.insert(
                "name",
                Property::data(Value::from_string(name), false, false, true),
            );
        }
        Ok(Value::Obj(f))
    }

    /// Call a ShadowRealm wrapped function: marshal primitive args into the sub-realm, call `target`
    /// there, and marshal the primitive (or further-wrapped callable) result back.
    fn call_wrapped_shadow(
        &mut self,
        realm: usize,
        target: Value,
        args: &[Value],
    ) -> Result<Value, Abrupt> {
        // The sub-interpreter is used in place (Box targets are pinned), so re-entrant calls —
        // host code invoked from inside the realm calling back into it — work.
        let subptr = match self.shadow_realms.get_mut(&realm) {
            Some(b) => &mut **b as *mut Interp,
            None => return Err(self.throw("TypeError", "the ShadowRealm is no longer available")),
        };
        // SAFETY: pinned Box target; any aliasing re-entry is sequenced by the JS call stack.
        let sub: &mut Interp = unsafe { &mut *subptr };
        let parent_ptr = self as *mut Interp as usize;
        // Primitive arguments cross directly; callables wrap as sub-realm functions that
        // re-enter this realm; other objects throw.
        let mut inner_args = Vec::with_capacity(args.len());
        for a in args {
            if a.is_callable() {
                inner_args.push(sub.make_wrapped_cross(realm, parent_ptr, a.clone()));
            } else if matches!(a, Value::Obj(_)) {
                return Err(self.throw(
                    "TypeError",
                    "ShadowRealm wrapped function: arguments must be primitives or callables",
                ));
            } else {
                inner_args.push(a.clone());
            }
        }
        let result = {
            let r = sub.call(target, Value::Undefined, &inner_args);
            sub.drain_microtasks();
            r
        };
        match result {
            Ok(v) => self
                .marshal_from_shadow(realm, v)
                .map_err(|_| {
                    abrupt_value(
                        self.throw("TypeError", "a wrapped function returned a non-primitive"),
                    )
                })
                .map_err(Abrupt::Throw),
            Err(e) => {
                if std::env::var("LUMEN_DBG").is_ok() {
                    eprintln!(
                        "DBG cws err: {:?}",
                        match &e {
                            Abrupt::Throw(Value::Str(s)) => format!("str {s}"),
                            Abrupt::Throw(Value::Obj(o)) => format!(
                                "obj {:?} {:?}",
                                o.borrow().props.get("name").map(|p| p.value()).and_then(
                                    |v| match v {
                                        Value::Str(s) => Some(s.to_string()),
                                        _ => None,
                                    }
                                ),
                                o.borrow()
                                    .props
                                    .get("message")
                                    .map(|p| p.value())
                                    .and_then(|v| match v {
                                        Value::Str(s) => Some(s.to_string()),
                                        _ => None,
                                    })
                            ),
                            _ => "non-throw".to_string(),
                        }
                    );
                }
                Err(self.throw(
                    "TypeError",
                    "a wrapped function threw inside the ShadowRealm",
                ))
            }
        }
    }

    /// Create the sub-realm-side wrapper for a host callable.
    pub(crate) fn make_wrapped_cross(
        &mut self,
        realm: usize,
        parent: usize,
        target: Value,
    ) -> Value {
        let f = Object::new(Some(self.function_proto.clone()));
        f.borrow_mut().call = Callable::wrapped_cross(realm, parent, target);
        f.borrow_mut().props.insert(
            "length",
            Property::data(Value::Num(0.0), false, false, true),
        );
        f.borrow_mut()
            .props
            .insert("name", Property::data(Value::str(""), false, false, true));
        Value::Obj(f)
    }

    /// Build the `arguments` exotic object for an activation: indexed own props + configurable
    /// `length`, `@@iterator` = Array.prototype.values. An unmapped one (strict function OR
    /// non-simple parameter list) exposes `callee` as the %ThrowTypeError% poison accessor; a
    /// mapped one aliases still-mapped indices to the parameter bindings in `scope` (see
    /// `mapped_arguments`) and carries the function as `callee`.
    pub(crate) fn make_arguments_object(
        &mut self,
        func: &Rc<Function>,
        args: &[Value],
        scope: &Env,
        fn_obj: &Gc,
    ) -> Gc {
        self.make_arguments_with_iterator(func, args, scope, fn_obj, self.arguments_iterator())
    }

    pub(crate) fn arguments_iterator(&self) -> Option<Value> {
        self.iterator_sym.as_ref()?;
        self.extra_protos
            .get("%ArrayValues%")
            .cloned()
            .map(Value::Obj)
            .or_else(|| {
                self.array_proto
                    .borrow()
                    .props
                    .get("values")
                    .map(|p| p.value())
            })
    }

    fn make_arguments_with_iterator(
        &mut self,
        func: &Rc<Function>,
        args: &[Value],
        scope: &Env,
        fn_obj: &Gc,
        iterator: Option<Value>,
    ) -> Gc {
        let ao = Object::new(Some(self.object_proto.clone()));
        ao.borrow_mut().exotic = crate::value::Exotic::Arguments;
        for (idx, v) in args.iter().enumerate() {
            ao.borrow_mut().props.insert(
                idx.to_string().as_str(),
                Property::data(v.clone(), true, true, true),
            );
        }
        ao.borrow_mut().props.insert(
            "length",
            Property::data(Value::Num(args.len() as f64), true, false, true),
        );
        if let (Some(sym), Some(v)) = (&self.iterator_sym, iterator) {
            ao.borrow_mut()
                .props
                .insert(Self::sym_key(sym), Property::builtin(v));
        }
        let simple_params = func
            .params
            .iter()
            .all(|p| !p.rest && p.default.is_none() && matches!(p.pattern, Pattern::Ident(_)));
        if func.is_strict || !simple_params {
            if let Some(tte) = self.extra_protos.get("%ThrowTypeError%").cloned() {
                ao.borrow_mut().props.insert(
                    "callee",
                    crate::value::Property::accessor_prop(
                        Some(Value::Obj(tte.clone())),
                        Some(Value::Obj(tte)),
                        false,
                        false,
                    ),
                );
            }
        } else {
            ao.borrow_mut().props.insert(
                "callee",
                crate::value::Property::data(Value::Obj(fn_obj.clone()), true, false, true),
            );
            // Mapped: indices alias the parameter bindings (which live in `scope`). With
            // duplicate parameter names only the LAST occurrence is mapped — earlier indices
            // stay plain data properties holding the original argument values.
            let mut names: Vec<Option<String>> = func
                .params
                .iter()
                .map(|p| match &p.pattern {
                    Pattern::Ident(n) => Some(n.clone()),
                    _ => None,
                })
                .collect();
            let mut seen: Vec<String> = Vec::new();
            for slot in names.iter_mut().rev() {
                if let Some(n) = slot {
                    if seen.contains(n) {
                        *slot = None;
                    } else {
                        seen.push(n.clone());
                    }
                }
            }
            names.truncate(args.len());
            if names.iter().any(Option::is_some) {
                self.gc_pin(&ao);
                self.mapped_arguments
                    .insert(Rc::as_ptr(&ao) as usize, (scope.clone(), names));
            }
        }
        ao
    }

    /// Unmapped snapshot arguments object for reflective `fn.arguments` reads across all tiers
    /// (matching V8/Node semantics: live parameter values at read time, unmapped afterwards).
    pub(crate) fn make_reflection_arguments_object(
        &mut self,
        func: &Rc<Function>,
        args: &[Value],
        fn_obj: &Gc,
    ) -> Gc {
        let iterator = self.arguments_iterator();
        let ao = Object::new(Some(self.object_proto.clone()));
        ao.borrow_mut().exotic = crate::value::Exotic::Arguments;
        for (idx, v) in args.iter().enumerate() {
            ao.borrow_mut().props.insert(
                idx.to_string().as_str(),
                Property::data(v.clone(), true, true, true),
            );
        }
        ao.borrow_mut().props.insert(
            "length",
            Property::data(Value::Num(args.len() as f64), true, false, true),
        );
        if let (Some(sym), Some(v)) = (&self.iterator_sym, iterator) {
            ao.borrow_mut()
                .props
                .insert(Self::sym_key(sym), Property::builtin(v));
        }
        let simple_params = func
            .params
            .iter()
            .all(|p| !p.rest && p.default.is_none() && matches!(p.pattern, Pattern::Ident(_)));
        if func.is_strict || !simple_params {
            if let Some(tte) = self.extra_protos.get("%ThrowTypeError%").cloned() {
                ao.borrow_mut().props.insert(
                    "callee",
                    crate::value::Property::accessor_prop(
                        Some(Value::Obj(tte.clone())),
                        Some(Value::Obj(tte)),
                        false,
                        false,
                    ),
                );
            }
        } else {
            ao.borrow_mut().props.insert(
                "callee",
                crate::value::Property::data(Value::Obj(fn_obj.clone()), true, false, true),
            );
        }
        ao
    }

    /// Materialize the dedicated arguments slot of a compiled function. The active
    /// [`FnFrame`] supplies the observable `callee` identity for both ordinary and activation-aware
    /// moved-frame entries.
    pub(crate) fn make_compiled_arguments_object(&mut self, args: &[Value], scope: &Env) -> Gc {
        self.materialize_arguments(args, scope, self.arguments_iterator())
    }

    pub(crate) fn materialize_arguments(
        &mut self,
        args: &[Value],
        scope: &Env,
        iterator: Option<Value>,
    ) -> Gc {
        let fn_obj = self
            .fn_frames
            .last()
            .expect("compiled arguments object requires an active function frame")
            .callee();
        let func = match &fn_obj.borrow().call {
            Callable::User(user) => user.func.clone(),
            _ => unreachable!("compiled arguments object belongs to a user function"),
        };
        self.make_arguments_with_iterator(&func, args, scope, &fn_obj, iterator)
    }

    /// OrdinaryCallBindThis for a compiled body, computed only when the body reads `this`. A
    /// construct's `this` is the fresh instance — bound directly, never coerced; a sloppy plain
    /// call boxes a primitive / substitutes the global for undefined/null.
    fn bind_compiled_this(
        &mut self,
        func: &Rc<Function>,
        chunk: &crate::bytecode::Chunk,
        this: Value,
        is_construct: bool,
    ) -> Value {
        if !chunk.uses_this() {
            return Value::Undefined;
        }
        if func.is_strict || is_construct {
            return this;
        }
        match this {
            Value::Undefined | Value::Null => Value::Obj(self.global.clone()),
            other @ Value::Obj(_) => other,
            prim => crate::builtins::box_primitive_pub(self, prim),
        }
    }

    /// Run an already-compiled chunk (JIT or bytecode VM), saving/restoring the per-body engine
    /// flags (`strict`, `tco_ok`, field-init / async-gen-body markers). Shared by the lean
    /// [`call_user_inner`] path and the [`call_compiled_fast`] shortcut so they can't diverge.
    /// `this_val` is already OrdinaryCallBindThis-bound; `new_target`/`constructing`/frame
    /// bookkeeping is the caller's job.
    pub(crate) fn run_compiled_chunk(
        &mut self,
        func: &Rc<Function>,
        chunk: &Rc<crate::bytecode::Chunk>,
        closure: &Env,
        this_val: Value,
        args: &[Value],
        is_construct: bool,
    ) -> Result<Value, Abrupt> {
        if !is_construct && self.tier == crate::bytecode::Tier::Jit && chunk.jit.get().is_none() {
            if let Some(result) = chunk.try_resolved_then(self, closure, args) {
                return Ok(result);
            }
            if let Some(result) = chunk.try_text(self, closure, args) {
                return Ok(result);
            }
        }
        let saved_strict = std::mem::replace(&mut self.strict, func.is_strict);
        let saved_tco = std::mem::replace(&mut self.tco_ok, func.is_strict && !is_construct);
        let saved_field_init = self.in_field_init_code;
        let saved_agb = self.in_async_gen_body;
        if !func.is_arrow {
            self.in_field_init_code = false;
            self.in_async_gen_body = false;
        }
        // Machine-code tier: compile once (None = unsupported — async or platform), then run the
        // JIT body; otherwise the bytecode VM.
        let mut jit_code = None;
        if matches!(self.tier, crate::bytecode::Tier::Jit) {
            if chunk.jit.get().is_none() {
                let layout = *self
                    .jit_layout
                    .get_or_init(|| crate::value::jit_layout(&self.object_proto));
                if !self.interp_layout.get().valid {
                    let l = interp_layout(self);
                    self.interp_layout.set(l);
                }
                #[cfg(lumen_x64)]
                chunk.seed_entry_fields(&this_val, args);
                // Large loop bodies can cost more to lower than to execute
                // once. Let the worker compile them during the bytecode run.
                if let Some(code) = crate::jit::compile_hot(
                    chunk,
                    &layout,
                    &self.interp_layout.get(),
                    self.tier_threshold != 0
                        && (func.calls.get() > self.tier_threshold
                            || (128..=8192).contains(&chunk.jit_ops().len())),
                ) {
                    let _ = chunk.jit.set(code.map(Rc::new));
                }
            }
            if let Some(Some(code)) = chunk.jit.get() {
                jit_code = Some(code.clone());
            }
        }
        let r = match jit_code {
            Some(code) => crate::jit::run(self, chunk, &code, closure, this_val, args),
            None => crate::bytecode::run(self, chunk, closure, this_val, args),
        };
        self.strict = saved_strict;
        self.tco_ok = saved_tco;
        self.in_field_init_code = saved_field_init;
        self.in_async_gen_body = saved_agb;
        r
    }

    pub(crate) fn call_user(
        &mut self,
        func: &Rc<Function>,
        closure: Env,
        this: Value,
        args: &[Value],
        is_construct: bool,
        fn_obj: &Gc,
    ) -> Result<Value, Abrupt> {
        self.fn_frames.push(FnFrame {
            inline: std::ptr::null(),
            fn_ptr: Rc::as_ptr(fn_obj) as usize,
            coro: self.cur_coro,
            strict: func.is_strict,
            extra: None,
        });
        let r = self.call_user_inner(func, closure, this, args, is_construct, fn_obj);
        self.fn_frames.pop();
        r
    }

    // The caller has checked callee identity and realm. A function-keyed
    // hit can refer to a different closure, so use the live environment.
    #[cfg(lumen_arm64)]
    unsafe fn try_closure_reduction(
        &mut self,
        mut ic: crate::bytecode::CallIc,
        env: *const RefCell<Scope>,
        this_slot: *const Value,
        args: *mut Value,
        argc: usize,
    ) -> Option<Value> {
        if argc != 1
            || self.constructing
            || self.multi_realm()
            || self.depth + 1 >= MAX_EVAL_DEPTH
            || crate::bytecode::jit_opstat_enabled()
            || crate::bytecode::jit_callstat_enabled()
            || !matches!(*this_slot, Value::Undefined)
        {
            return None;
        }
        let chunk = &**ic.chunk;
        let Value::Num(n) = *args else { return None };
        let x = n as i32;
        if (x as f64).to_bits() != n.to_bits() {
            return None;
        }
        ic.env = env;
        let result = if let Some(p) = chunk.closure_loop() {
            Value::Num(p.run(self, &ic, x)?)
        } else {
            chunk
                .closure_sum
                .get_or_init(|| crate::bytecode::closure_sum::Plan::build(chunk))
                .as_ref()?
                .run(self, std::slice::from_ref(&*args))?
        };
        // Both inputs are unowned scalars (undefined and Number).
        Some(result)
    }

    /// A needs-env IC hit ([`crate::bytecode::CALL_IC_NEEDS_ENV`]): same guards and frame
    /// bookkeeping as [`Interp::call_jit_committed`]. The activation is built before the owned
    /// arguments move into a fixed JIT frame, so captured values are cloned only where required
    /// and the ordinary frame slots do not duplicate the caller's arguments.
    ///
    /// # Safety
    /// Same contract as `call_jit_committed`.
    pub(crate) unsafe fn call_jit_env_committed(
        &mut self,
        ic: crate::bytecode::CallIc,
        env_ptr: *const RefCell<Scope>,
        this_slot: *const Value,
        args: *mut Value,
        argc: usize,
    ) -> Result<Value, Abrupt> {
        #[cfg(lumen_arm64)]
        if let Some(value) = self.try_closure_reduction(ic, env_ptr, this_slot, args, argc) {
            return Ok(value);
        }
        let drop_args = || unsafe {
            for k in 0..argc {
                std::ptr::drop_in_place(args.add(k));
            }
        };
        self.depth += 1;
        if self.depth > MAX_EVAL_DEPTH {
            self.depth -= 1;
            drop_args();
            unsafe { std::ptr::drop_in_place(this_slot as *mut Value) };
            return Err(self.throw("RangeError", "Maximum call stack size exceeded"));
        }
        if let Err(e) = self.gc_check_amortized() {
            self.depth -= 1;
            drop_args();
            unsafe { std::ptr::drop_in_place(this_slot as *mut Value) };
            return Err(e);
        }
        let saved_ctor = std::mem::replace(&mut self.constructing, false);
        let saved_nt = std::mem::replace(&mut self.new_target, Value::Undefined);
        self.fn_frames.push(FnFrame {
            inline: std::ptr::null(),
            fn_ptr: ic.callee,
            coro: self.cur_coro,
            strict: ic.strict,
            extra: None,
        });
        // Same non-owning env borrow as the moved path: the callee object on the caller's
        // operand stack keeps it alive through its never-reassigned `call` field. `env_ptr`
        // is the LIVE callee's env — for a func-keyed hit it differs from `ic.env` (which
        // belongs to whichever closure instance filled the entry).
        let env = std::mem::ManuallyDrop::new(unsafe { Rc::from_raw(env_ptr) });
        let chunk = unsafe { &*ic.chunk };
        #[cfg(lumen_jit)]
        // The live callee keeps the original Function alive on both IC paths.
        // Try the original bytecode before creating an activation or moving args.
        if !saved_ctor && !ic.func.is_null() && chunk.jit_runs.get() >= 3 {
            let func = unsafe { &*ic.func };
            if let Some(value) =
                crate::jit::kernels::graph::private::run(self, func, &env, unsafe {
                    std::slice::from_raw_parts(args, argc)
                })
            {
                self.fn_frames.pop();
                self.constructing = saved_ctor;
                self.new_target = saved_nt;
                self.depth -= 1;
                drop_args();
                unsafe { std::ptr::drop_in_place(this_slot as *mut Value) };
                return Ok(value);
            }
        }
        let code = unsafe { &*ic.code };
        let this_read = unsafe { this_slot.read() };
        let this_val = if !ic.uses_this {
            drop(this_read);
            Value::Undefined
        } else if ic.strict {
            this_read
        } else {
            match this_read {
                Value::Undefined | Value::Null => Value::Obj(self.global.clone()),
                other @ Value::Obj(_) => other,
                prim => crate::builtins::box_primitive_pub(self, prim),
            }
        };
        let mut r = unsafe {
            crate::jit::run_moved_env(
                self,
                chunk,
                code,
                &*env as *const Env,
                this_val,
                args,
                argc,
                (ic.n_params as usize, ic.n_slots as usize),
            )
        };
        self.fn_frames.pop();
        self.constructing = saved_ctor;
        self.new_target = saved_nt;
        while r.is_ok() {
            match self.pending_tail.take() {
                Some(bx) => {
                    let (f, t, a) = *bx;
                    if let Err(e) = self.gc_check() {
                        r = Err(e);
                        break;
                    }
                    r = self.call_inner(f, t, &a);
                }
                None => break,
            }
        }
        self.depth -= 1;
        r
    }

    /// A native-entry IC hit: invoke the builtin straight from the cache — no receiver borrow,
    /// no `Callable` dispatch, no re-probe. Replicates the observable effects of the
    /// plain-native fast call (depth guard, amortized gc tick, constructing/new.target
    /// save-clear-restore, defensive tail drain). Ownership matches
    /// [`Interp::call_jit_committed`]: the arguments and `*this_slot` are consumed
    /// unconditionally. The native owns the receiver and borrows the arguments.
    ///
    /// # Safety
    /// Same contract as `call_jit_committed`.
    pub(crate) unsafe fn call_native_committed(
        &mut self,
        nf: crate::value::NativeFn,
        this_slot: *const Value,
        args: *mut Value,
        argc: usize,
    ) -> Result<Value, Abrupt> {
        // The caller forgets this slot on every exit, including a failed poll.
        // Keep the receiver rooted until the builtin takes ownership.
        let receiver = unsafe { this_slot.read() };
        let drop_args = || unsafe {
            for k in 0..argc {
                std::ptr::drop_in_place(args.add(k));
            }
        };
        self.depth += 1;
        if self.depth > MAX_EVAL_DEPTH {
            self.depth -= 1;
            drop_args();
            return Err(self.throw("RangeError", "Maximum call stack size exceeded"));
        }
        if let Err(e) = self.gc_check_amortized() {
            self.depth -= 1;
            drop_args();
            return Err(e);
        }
        // Conversions of primitives by the original constructors cannot reenter
        // JS. Keep error creation and observable coercions on the normal path.
        if argc == 1 && self.pending_tail.is_none() {
            use crate::value::NativeFn;
            let converted = match unsafe { &*args } {
                Value::Num(x)
                    if std::ptr::fn_addr_eq(nf, crate::builtins::nf_bigint as NativeFn) =>
                {
                    crate::bigint::JsBigInt::from_f64(*x).map(Value::BigInt)
                }
                Value::BigInt(x)
                    if std::ptr::fn_addr_eq(nf, crate::builtins::nf_number as NativeFn) =>
                {
                    Some(Value::Num(x.to_f64()))
                }
                _ => None,
            };
            if let Some(value) = converted {
                self.depth -= 1;
                drop_args();
                return Ok(value);
            }
        }
        // A primitive string and Number index cannot run JS. The exact
        // native identity keeps overridden methods and codePointAt on
        // their ordinary paths. Depth and collection checks already ran.
        if argc == 1
            && std::ptr::fn_addr_eq(
                nf,
                crate::builtins::nf_char_code_at as crate::value::NativeFn,
            )
            && self.pending_tail.is_none()
        {
            if let (Value::Str(s), Value::Num(index)) = (&receiver, unsafe { &*args }) {
                let value = self.char_code_at_number(s, *index);
                self.depth -= 1;
                drop_args();
                return Ok(value);
            }
        }
        let saved_ctor = std::mem::replace(&mut self.constructing, false);
        let saved_nt = std::mem::replace(&mut self.new_target, Value::Undefined);
        let args_ref = unsafe { std::slice::from_raw_parts(args, argc) };
        let mut r = match nf(self, receiver, args_ref) {
            Ok(_) if self.is_interrupted() => Err(Abrupt::Terminate),
            Ok(v) => Ok(v),
            Err(_) if self.is_interrupted() => Err(Abrupt::Terminate),
            Err(e) => Err(Abrupt::Throw(e)),
        };
        self.constructing = saved_ctor;
        self.new_target = saved_nt;
        while r.is_ok() {
            match self.pending_tail.take() {
                Some(bx) => {
                    let (f, t, a) = *bx;
                    if let Err(e) = self.gc_check_amortized() {
                        r = Err(e);
                        break;
                    }
                    r = self.call_inner(f, t, &a);
                }
                None => break,
            }
        }
        self.depth -= 1;
        drop_args();
        r
    }

    /// [`Interp::call_jit_cached`]'s committed tail, split out so the asm call thunk can enter
    /// it with an already-validated `CallIc` (the probe having run in machine code). From here
    /// the arguments and `*this_slot` are consumed unconditionally.
    ///
    /// # Safety
    /// `ic` must be a hit validated THIS turn (callee identity + epoch + realm), with the callee
    /// object alive in the caller's hands; `args..args+argc` and `*this_slot` are live
    /// operand-stack values the caller forgets.
    pub(crate) unsafe fn call_jit_committed(
        &mut self,
        ic: crate::bytecode::CallIc,
        this_slot: *const Value,
        args: *mut Value,
        argc: usize,
    ) -> Result<Value, Abrupt> {
        #[cfg(lumen_jit)]
        if let Some(plan) = &(*ic.chunk_raw).array_fold {
            // Only undefined and a single Number can be consumed on success.
            if argc == 1 && matches!(*this_slot, Value::Undefined) {
                if let Value::Num(arg) = *args {
                    if let Some(value) = plan.run(self, &*ic.env, arg) {
                        return Ok(Value::Num(value));
                    }
                }
            }
        }
        if ic.direct & crate::bytecode::CALL_IC_NEEDS_ENV != 0 {
            return unsafe { self.call_jit_env_committed(ic, ic.env, this_slot, args, argc) };
        }
        #[cfg(lumen_arm64)]
        if let Some(value) = self.try_closure_reduction(ic, ic.env, this_slot, args, argc) {
            return Ok(value);
        }
        // --- committed: identical to call_jit_fast's committed path ---
        self.depth += 1;
        if self.depth > MAX_EVAL_DEPTH {
            self.depth -= 1;
            unsafe {
                for k in 0..argc {
                    std::ptr::drop_in_place(args.add(k));
                }
                std::ptr::drop_in_place(this_slot as *mut Value);
            }
            return Err(self.throw("RangeError", "Maximum call stack size exceeded"));
        }
        if let Err(e) = self.gc_check_amortized() {
            self.depth -= 1;
            unsafe {
                for k in 0..argc {
                    std::ptr::drop_in_place(args.add(k));
                }
                std::ptr::drop_in_place(this_slot as *mut Value);
            }
            return Err(e);
        }
        #[cfg(lumen_arm64)]
        if ic.direct & crate::bytecode::CALL_IC_ARRAY_LOOP != 0
            && !self.constructing
            && matches!(*this_slot, Value::Obj(_))
            && !crate::bytecode::jit_opstat_enabled()
            && !crate::bytecode::jit_callstat_enabled()
            && crate::jit::direct_array(
                self,
                &ic,
                &*this_slot,
                std::slice::from_raw_parts_mut(args, argc.min(ic.n_params as usize)),
            )
        {
            self.depth -= 1;
            std::ptr::drop_in_place(std::ptr::slice_from_raw_parts_mut(args, argc));
            std::ptr::drop_in_place(this_slot.cast_mut());
            return Ok(Value::Undefined);
        }
        #[cfg(lumen_jit)]
        if ic.env == Rc::as_ptr(&self.global_env) && !self.constructing {
            let chunk = unsafe { &*ic.chunk };
            if chunk.jit_runs.get() == 4 || chunk.numeric_trace.get().is_some() {
                let inputs = unsafe { std::slice::from_raw_parts(args, argc) };
                if let Some(value) =
                    crate::jit::kernels::trace::run(self, chunk, unsafe { &*this_slot }, inputs)
                {
                    self.depth -= 1;
                    unsafe {
                        for k in 0..argc {
                            std::ptr::drop_in_place(args.add(k));
                        }
                        std::ptr::drop_in_place(this_slot.cast_mut());
                    }
                    return Ok(value);
                }
            }
        }
        #[cfg(lumen_jit)]
        if !self.constructing {
            // The graph entry borrows the inputs. Consume the receiver and
            // every argument exactly once after successful publication.
            if let Some(code) = unsafe { &*ic.chunk }
                .graph_code
                .get()
                .filter(|code| code.local_only || ic.env == Rc::as_ptr(&self.global_env))
            {
                if let Some(value) = code.run_call(self, unsafe { &*this_slot }, unsafe {
                    std::slice::from_raw_parts(args, argc)
                }) {
                    self.depth -= 1;
                    unsafe {
                        for k in 0..argc {
                            std::ptr::drop_in_place(args.add(k));
                        }
                        std::ptr::drop_in_place(this_slot.cast_mut());
                    }
                    return Ok(value);
                }
            }
        }
        let saved_ctor = std::mem::replace(&mut self.constructing, false);
        let saved_nt = std::mem::replace(&mut self.new_target, Value::Undefined);
        self.fn_frames.push(FnFrame {
            inline: std::ptr::null(),
            fn_ptr: ic.callee,
            coro: self.cur_coro,
            strict: ic.strict,
            extra: None,
        });
        // Borrow the env without touching its refcount: it stays alive for the whole call
        // because the callee object (held by the caller's operand stack) owns it through its
        // `call` field, which is never reassigned while live. ManuallyDrop = a non-owning
        // `&Env` fabricated from the raw pointer; nothing below moves it out.
        let env = std::mem::ManuallyDrop::new(unsafe { Rc::from_raw(ic.env) });
        let chunk = unsafe { &*ic.chunk };
        let code = unsafe { &*ic.code };
        // OrdinaryCallBindThis on the moved `this` (bind_compiled_this, inlined over `ic.strict`
        // and the fill-time `uses_this`).
        let this_read = unsafe { this_slot.read() };
        let this_val = if !ic.uses_this {
            drop(this_read);
            Value::Undefined
        } else if ic.strict {
            this_read
        } else {
            match this_read {
                Value::Undefined | Value::Null => Value::Obj(self.global.clone()),
                other @ Value::Obj(_) => other,
                prim => crate::builtins::box_primitive_pub(self, prim),
            }
        };
        let mut r = unsafe {
            crate::jit::run_moved(
                self,
                chunk,
                code,
                &*env as *const Env,
                this_val,
                args,
                argc,
                (ic.n_params as usize, ic.n_slots as usize),
            )
        };
        self.fn_frames.pop();
        self.constructing = saved_ctor;
        self.new_target = saved_nt;
        // Proper-tail-call trampoline, exactly like `call`.
        while r.is_ok() {
            match self.pending_tail.take() {
                Some(bx) => {
                    let (f, t, a) = *bx;
                    if let Err(e) = self.gc_check() {
                        r = Err(e);
                        break;
                    }
                    r = self.call_inner(f, t, &a);
                }
                None => break,
            }
        }
        self.depth -= 1;
        r
    }

    /// One-shot second-stage compile of a hot chunk's function with its monomorphic callees
    /// spliced inline. On success the new chunk lands in `Function::code2` and the global call-IC
    /// epoch bumps, so every cached caller re-resolves and picks it up; the old chunk stays
    /// alive (and correct) beneath any pointers already handed out.
    pub(crate) fn try_inline_recompile(
        &mut self,
        func: *const crate::ast::Function,
        chunk: &crate::bytecode::Chunk,
        caller_env: *const RefCell<Scope>,
        _receiver: &Value,
        _args: &[Value],
    ) {
        if func.is_null() || chunk.inline_attempted.replace(true) {
            return;
        }
        // Alive because the callee object that carried this IC is alive and its `call` field is
        // never reassigned (the same argument that makes the rest of the IC readable).
        let func = unsafe { &*func };
        if func.code2.get().is_some() {
            return;
        }
        let global_env = self.global_env.clone();
        #[cfg(lumen_jit)]
        if matches!(chunk.numeric_trace.get(), Some(Some(_))) {
            return;
        }
        let plan = crate::bytecode::plan_inlines(chunk, func, &global_env, caller_env);
        #[cfg(lumen_jit)]
        let graph = (!(func.is_arrow && chunk.uses_this())
            && (caller_env == Rc::as_ptr(&global_env)
                || ((chunk.uses_this() || _args.iter().any(|v| matches!(v, Value::Obj(_))))
                    && crate::jit::kernels::graph::local_inputs(chunk))))
        .then(|| crate::jit::kernels::graph::compile_call(self, chunk, _receiver, _args))
        .flatten();
        #[cfg(target_arch = "x86_64")]
        let specialize_views = chunk.has_view_feedback();
        #[cfg(not(target_arch = "x86_64"))]
        let specialize_views = false;
        if plan.is_empty() && !specialize_views {
            #[cfg(lumen_jit)]
            if let Some(code) = graph {
                let _ = chunk.graph_code.set(code);
            }
            if std::env::var_os("LUMEN_TIER_LOG").is_some() {
                let src = func.source.as_deref().unwrap_or("<no source>");
                let head: String = src.chars().take(60).collect();
                eprintln!("[tier] inline: empty plan for: {}", head.replace('\n', " "));
            }
            return;
        }
        if let Some(chunk2) = crate::bytecode::compile_with_inlines(func, &plan, chunk) {
            if std::env::var_os("LUMEN_TIER_LOG").is_some() {
                let src = func.source.as_deref().unwrap_or("<no source>");
                let head: String = src.chars().take(60).collect();
                eprintln!(
                    "[tier] inlined {} site(s) into: {}",
                    plan.len(),
                    head.replace('\n', " ")
                );
            }
            chunk2.pin_inline_callees(self);
            #[cfg(lumen_jit)]
            if let Some(code) = graph {
                let _ = chunk2.graph_code.set(code);
            }
            let _ = func.code2.set(Some(chunk2));
            crate::bytecode::CALL_IC_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// # Safety
    /// `args..args+argc` and `*this_slot` must be initialized `Value`s the caller relinquishes
    /// on `Some`.
    /// The identity-cached JIT construct (`Op::New` with a plain, same-realm compiled function
    /// constructor): replicates `construct` → `construct_dispatch`'s
    /// observable effects for that case — IsConstructor, prototype read (LIVE, each time:
    /// `F.prototype = other` is a plain value write no epoch sees), OrdinaryCreateFromConstructor,
    /// depth guard, gc tick, `FnFrame`, new.target = the callee for the body's duration,
    /// return-override — while skipping the dispatch layering, and MOVES the argument values
    /// off the caller's operand stack like the cached call does.
    ///
    /// `None` = not applicable, no side effects, arguments untouched (caller runs the generic
    /// path). `Some(r)` = handled; the `argc` arguments at `args` were consumed.
    ///
    /// # Safety
    /// Same contract as `call_jit_cached`: `args..args+argc` must be live operand-stack values
    /// the caller forgets on `Some`.
    fn learned_construct_capacity(&self, constructor: &Gc) -> usize {
        let key = Rc::as_ptr(constructor) as usize;
        self.construct_capacity_hints
            .get(&key)
            .and_then(|(pin, capacity)| {
                (pin.as_ptr() == Rc::as_ptr(constructor)).then_some(*capacity as usize)
            })
            .unwrap_or(0)
    }

    fn observe_construct_capacity(&mut self, constructor: &Gc, instance: &Gc) {
        let observed = instance.borrow().props.observed_instance_capacity();
        if observed == 0 {
            return;
        }
        let key = Rc::as_ptr(constructor) as usize;
        if let Some((_, capacity)) = self.construct_capacity_hints.get_mut(&key) {
            *capacity = (*capacity).max(observed as u8);
        } else if self.construct_capacity_hints.len() < 65536 {
            self.construct_capacity_hints
                .insert(key, (Rc::downgrade(constructor), observed as u8));
        }
    }

    /// Validate the complete chain of field creations before consuming any
    /// arguments. Every receiver here is a fresh ordinary instance.
    fn initializer_shape(
        &self,
        chunk: &crate::bytecode::Chunk,
        plan: &crate::bytecode::InitializerPlan,
        proto: usize,
    ) -> Option<u32> {
        let epoch = crate::value::proto_epoch();
        if epoch == u32::MAX {
            return None;
        }
        if let Some(shape) = plan.cached_shape(epoch, proto) {
            return Some(shape);
        }
        let mut shape = crate::value::Props::EMPTY_SHAPE;
        for cache in chunk.initializer_caches(plan) {
            shape = (0..crate::bytecode::PROP_IC_WAYS).find_map(|way| {
                let state = self.ic_way(cache, way).get();
                (state.depth == crate::bytecode::IC_CREATE
                    && state.recv_shape == shape
                    && state.mid_shape == epoch
                    && (((state.mid2_shape as u64) << 32) | state.slot as u64) as usize == proto)
                    .then_some(state.holder_shape)
            })?;
        }
        plan.cache_shape(epoch, proto, shape);
        Some(shape)
    }

    /// A forwarded constructor with a warmed, side-effect-free field plan
    /// needs no physical frame. Recheck both live property paths and pinned
    /// identities. Any miss leaves the fresh instance and arguments untouched.
    unsafe fn cached_initializer(
        &self,
        chunk: &crate::bytecode::Chunk,
        this: &Gc,
        proto_ptr: usize,
        args: *mut Value,
        argc: usize,
    ) -> Option<()> {
        let epoch = crate::value::proto_epoch();
        if epoch == u32::MAX || self.depth > MAX_EVAL_DEPTH - 2 {
            return None;
        }
        let runtime = chunk.probe_forwarder(this.borrow().proto.as_ref()?)?;
        let plan = runtime.jit_initializer_plan()?;
        let shape = plan.cached_shape(epoch, proto_ptr)?;
        unsafe { plan.initialize(self, this, args, argc, shape) };
        Some(())
    }

    /// Execute `this.<initializer>.apply(this, arguments);` by forwarding the constructor's
    /// still-owned argument frame directly. The synthetic depth/gc step represents the elided
    /// native `Function.prototype.apply` call; the initializer's own call performs its normal
    /// step as well. `None` is a guard miss and has not consumed the arguments.
    #[inline(never)]
    unsafe fn construct_arguments_apply_forwarder(
        &mut self,
        chunk: &crate::bytecode::Chunk,
        this: &Gc,
        this_val: &Value,
        args: *mut Value,
        argc: usize,
    ) -> Option<Result<Value, Abrupt>> {
        let ((initializer_name, initializer_cache), (apply_name, apply_cache)) =
            chunk.jit_arguments_apply_forwarder()?;
        // Reuse the exact property feedback owned by the elided bytecode body. The IC probe
        // walks prototype links by borrowed raw pointer, validates every live shape/descriptor,
        // and clones only the final value. A miss re-derives the same side-effect-free ordinary
        // data-property proof; accessors/exotics still decline before anything is consumed.
        let initializer = self.try_ic_get(this, initializer_name, initializer_cache)?;
        let Value::Obj(initializer_obj) = &initializer else {
            return None;
        };
        // Reuse the body's own `GetMethod("apply")` feedback too. Its shape guards prove there
        // is no own shadow, validate the live prototype link, and read the inherited slot by
        // index; an override/prototype swap/accessor/exotic still declines before arguments move.
        let apply = self.try_ic_get(initializer_obj, apply_name, apply_cache)?;
        let Value::Obj(apply_obj) = &apply else {
            return None;
        };
        let initializer_ptr = Rc::as_ptr(initializer_obj) as usize;
        let apply_ptr = Rc::as_ptr(apply_obj) as usize;

        // A large family of Prototype.js-era constructors forwards directly into a tiny
        // `initialize` body. Once that body has compiled and every property-creation site has
        // warmed its live IC, execute its structurally proven parameter/default-to-field plan
        // without entering a second JIT frame. This is deliberately derived from bytecode and
        // cache state only: function/source identity and observed argument/result values never
        // participate.
        let initializer_plan =
            if let Some(runtime) = chunk.jit_forwarder_runtime(initializer_obj, apply_ptr) {
                Some(runtime)
            } else {
                if !matches!(
                    apply_obj.borrow().call,
                    Callable::Native(native)
                        if native as usize
                            == crate::builtins::nf_function_apply as *const () as usize
                ) {
                    return None;
                }
                let key = initializer_ptr;
                let callable = initializer_obj.borrow();
                let Callable::User(user) = &callable.call else {
                    return None;
                };
                if user.func.is_arrow
                    || user.env.borrow().under_with
                    || (!self.class_info.is_empty() && self.class_info.contains_key(&key))
                {
                    None
                } else {
                    let same_realm = if self.multi_realm() {
                        type ScopeCell = RefCell<Scope>;
                        let mut cur: *const ScopeCell = Rc::as_ptr(&user.env);
                        let mut active = false;
                        for _ in 0..8 {
                            if cur == Rc::as_ptr(&self.global_env) {
                                active = true;
                                break;
                            }
                            match unsafe { (*cur).borrow().parent.as_ref().map(Rc::as_ptr) } {
                                Some(parent) => cur = parent,
                                None => break,
                            }
                        }
                        active
                    } else {
                        true
                    };
                    if same_realm {
                        user.func
                            .code2
                            .get()
                            .or_else(|| user.func.code.get())
                            .and_then(Option::as_ref)
                            .filter(|initializer_chunk| {
                                initializer_chunk.jit.get().is_some_and(Option::is_some)
                                    && initializer_chunk.jit_no_activation()
                                    && initializer_chunk.jit_initializer_plan().is_some()
                            })
                            .cloned()
                    } else {
                        None
                    }
                }
            };

        let drop_args = || unsafe {
            for k in 0..argc {
                std::ptr::drop_in_place(args.add(k));
            }
        };

        let validated = initializer_plan.as_ref().and_then(|runtime| {
            let plan = runtime.jit_initializer_plan()?;
            let proto = Rc::as_ptr(this.borrow().proto.as_ref()?) as usize;
            let shape = self.initializer_shape(runtime, plan, proto)?;
            Some((runtime, plan, proto, shape))
        });
        if let Some((initializer_chunk, plan, proto_ptr, shape)) = validated {
            // Account for both elided calls in the recursion limit. The plan contains no calls,
            // allocation, coercion, or other user-code boundary, so it needs neither physical
            // reflection frames nor separate GC polls.
            if self.depth > MAX_EVAL_DEPTH - 2 {
                drop_args();
                return Some(Err(
                    self.throw("RangeError", "Maximum call stack size exceeded")
                ));
            }

            chunk.cache_jit_forwarder_runtime(
                proto_ptr,
                initializer_obj,
                apply_obj,
                initializer_chunk.clone(),
            );
            chunk.note_forwarded_capacity(plan.len());
            unsafe { plan.initialize(self, this, args, argc, shape) };
            return Some(Ok(Value::Undefined));
        }

        // The original body calls the native apply function here. Preserve its depth and GC
        // boundary even though the argument-list object and native dispatch are elided.
        self.depth += 1;
        if self.depth > MAX_EVAL_DEPTH {
            self.depth -= 1;
            drop_args();
            return Some(Err(
                self.throw("RangeError", "Maximum call stack size exceeded")
            ));
        }
        if let Err(e) = self.gc_check_amortized() {
            self.depth -= 1;
            drop_args();
            return Some(Err(e));
        }

        let raw_snapshot = if chunk.has_activation_properties() {
            unsafe { std::slice::from_raw_parts(args, argc) }.to_vec()
        } else {
            Vec::new()
        };
        let mut cf_node = CompiledFrame {
            frame_index: self.fn_frames.len().saturating_sub(1),
            chunk: chunk as *const crate::bytecode::Chunk,
            slots: std::ptr::null(),
            slots_packed: std::cell::Cell::new(std::ptr::null()),
            n_slots: 0,
            raw_args: Some((raw_snapshot.as_ptr(), raw_snapshot.len())),
            argc,
            surplus: (std::ptr::null(), 0),
            prev: std::ptr::null(),
        };
        let _cf_guard = if chunk.has_activation_properties() {
            unsafe { CompiledFrameGuard::push(self as *mut Interp, &mut cf_node) }
        } else {
            CompiledFrameGuard::inactive()
        };
        let mut forwarded_this = std::mem::ManuallyDrop::new(this_val.clone());
        let fast = unsafe {
            self.call_jit_fast(
                &initializer,
                &*forwarded_this as *const Value,
                args,
                argc,
                None,
            )
        };
        let result = match fast {
            Some(r) => r,
            None => {
                unsafe { std::mem::ManuallyDrop::drop(&mut forwarded_this) };
                let args_ref = unsafe { std::slice::from_raw_parts(args, argc) };
                let r = self.call(initializer, this_val.clone(), args_ref);
                drop_args();
                r
            }
        };
        drop(_cf_guard);
        drop(raw_snapshot);
        self.depth -= 1;
        Some(result.map(|_| Value::Undefined))
    }

    pub(crate) unsafe fn construct_jit_fast(
        &mut self,
        callee: &Value,
        args: *mut Value,
        argc: usize,
        caller_ctx: Option<*mut crate::jit::JitCtx>,
        site: Option<(&crate::bytecode::Chunk, u32)>,
    ) -> Option<Result<Value, Abrupt>> {
        let Value::Obj(o) = callee else { return None };
        let key = Rc::as_ptr(o) as usize;
        // Callable proxies carry a native placeholder, including after revocation.
        // Reject the wrapper before classifying natives or consuming arguments.
        if !self.proxies.is_empty() && self.proxies.contains_key(&key) {
            return None;
        }
        let epoch = crate::bytecode::CALL_IC_EPOCH.load(std::sync::atomic::Ordering::Relaxed);
        let genv = Rc::as_ptr(&self.global_env) as usize;
        // A live site entry can only have been installed by `construct_ic_fill`, hence it is
        // already known to be a same-realm ordinary user constructor. Probe it before classifying
        // natives: hot `new C()` sites otherwise borrow C and look up `.prototype` twice per
        // allocation (once to ask whether C is native, then again for the live instance proto).
        let cached_site = site
            .map(|(chunk, cache)| chunk.construct_cache(cache))
            .filter(|entry| {
                entry.call.callee == key
                    && entry.call.epoch == epoch
                    && entry.call.global_env == genv
            });
        // Native constructors do not need an ordinary instance or a JS activation: they build
        // their result in the native body.  Keep them on the moved-argument contract too, so hot
        // `new Array()` / `new Date()` sites avoid the full IsConstructor → realm →
        // construct-dispatch stack on every iteration.  Cross-realm calls retain the layered
        // path because the callee's intrinsics must be installed before its native body runs.
        let native = if cached_site.is_none() && !self.multi_realm() {
            let b = o.borrow();
            if b.is_constructor || b.props.contains("prototype") {
                match &b.call {
                    Callable::Native(_) | Callable::NativeData(_) => Some(b.call.clone()),
                    _ => None,
                }
            } else {
                None
            }
        } else {
            None
        };
        if let Some(call) = native {
            self.depth += 1;
            if self.depth > MAX_EVAL_DEPTH {
                self.depth -= 1;
                unsafe {
                    for k in 0..argc {
                        std::ptr::drop_in_place(args.add(k));
                    }
                }
                return Some(Err(
                    self.throw("RangeError", "Maximum call stack size exceeded")
                ));
            }
            let saved_ctor = std::mem::replace(&mut self.constructing, true);
            let saved_nt = std::mem::replace(&mut self.new_target, callee.clone());
            let args_ref = unsafe { std::slice::from_raw_parts(args, argc) };
            let r = self.dispatch_native(&call, Value::Undefined, args_ref);
            self.constructing = saved_ctor;
            self.new_target = saved_nt;
            unsafe {
                for k in 0..argc {
                    std::ptr::drop_in_place(args.add(k));
                }
            }
            self.depth -= 1;
            return Some(r);
        }
        let (ic, prototype_shape, prototype_slot, arguments_apply_forwarder, empty_base_class) =
            match cached_site {
                Some(entry) => (
                    entry.call,
                    entry.prototype_shape,
                    entry.prototype_slot,
                    entry.arguments_apply_forwarder,
                    entry.empty_base_class,
                ),
                None => match self.construct_ics.get(&key) {
                    Some(entry)
                        if entry.pin.as_ptr() == Rc::as_ptr(o)
                            && entry.call.epoch == epoch
                            && entry.call.global_env == genv =>
                    {
                        (
                            entry.call,
                            entry.prototype_shape,
                            entry.prototype_slot,
                            entry.arguments_apply_forwarder,
                            entry.empty_base_class,
                        )
                    }
                    _ => self.construct_ic_fill(o, key, epoch, genv)?,
                },
            };
        if cached_site.is_none() {
            if let Some((chunk, cache)) = site {
                chunk.fill_construct_cache(
                    cache,
                    crate::bytecode::ConstructSite {
                        call: ic,
                        prototype_shape,
                        prototype_slot,
                        arguments_apply_forwarder,
                        empty_base_class,
                    },
                    o,
                );
            }
        }
        // OrdinaryCreateFromConstructor: the instance prototype is the constructor's LIVE
        // `prototype` own data property; anything else (accessor, non-object, absent) → generic.
        let proto = {
            let b = o.borrow();
            let property = if b.props.shape() == prototype_shape {
                b.props
                    .entry_at(prototype_slot as usize)
                    .map(|(_, property)| property)
            } else {
                b.props.get("prototype")
            };
            match property {
                Some(p) if !p.accessor() => match p.value() {
                    Value::Obj(pp) => pp,
                    _ => return None,
                },
                _ => return None,
            }
        };
        let chunk = unsafe { &*ic.chunk };
        let initializer =
            chunk.direct_initializer(self, unsafe { std::slice::from_raw_parts(args, argc) });
        // A whole-body plan knows the final field count even when a
        // conditional default ends the straight-line capacity scan early.
        let static_capacity =
            initializer.map_or_else(|| chunk.instance_capacity_hint(), |p| p.len());
        // A non-zero chunk hint is already the exact straight-line `this.x = ...` prefix that
        // dominates ordinary constructors. Avoid two constructor-identity hash probes per
        // allocation (read learned hint now, observe/write it after return) in that common case.
        // Dynamic/forwarding constructors have a zero static hint and retain the learned path.
        let instance_capacity = if static_capacity != 0 {
            static_capacity
        } else {
            self.learned_construct_capacity(o)
        };
        let proto_ptr = Rc::as_ptr(&proto) as usize;
        let this = crate::value::Object::new_with_capacity(Some(proto), instance_capacity);
        // --- committed: identical shape to call_jit_cached's committed path ---
        self.depth += 1;
        if self.depth > MAX_EVAL_DEPTH {
            self.depth -= 1;
            unsafe {
                for k in 0..argc {
                    std::ptr::drop_in_place(args.add(k));
                }
            }
            return Some(Err(
                self.throw("RangeError", "Maximum call stack size exceeded")
            ));
        }
        if let Err(e) = self.gc_check_amortized() {
            self.depth -= 1;
            unsafe {
                for k in 0..argc {
                    std::ptr::drop_in_place(args.add(k));
                }
            }
            return Some(Err(e));
        }
        // Once every field site's creation IC proves the complete fresh-object shape chain, the
        // body has no remaining observable operation: append all fields under one borrow, moving
        // parameter ownership directly from the caller frame. No function identity or source
        // name participates; a cold/polymorphic/accessor/prototype-mutated site simply executes
        // the ordinary compiled constructor and refreshes its live ICs.
        if let Some(plan) = initializer {
            if let Some(shape) = self.initializer_shape(chunk, plan, proto_ptr) {
                unsafe { plan.initialize(self, &this, args, argc, shape) };
                self.depth -= 1;
                return Some(Ok(Value::Obj(this)));
            }
        }
        if arguments_apply_forwarder
            && unsafe { self.cached_initializer(chunk, &this, proto_ptr, args, argc) }.is_some()
        {
            self.depth -= 1;
            return Some(Ok(Value::Obj(this)));
        }
        let this_val = Value::Obj(this.clone());
        let saved_ctor = std::mem::replace(&mut self.constructing, false);
        // The body runs with new.target = the callee (what the layered path's pending-new-target
        // handoff produces for `new F()`); compiled chunks can't read it directly, but natives
        // the body invokes could observe it ambiently.
        let saved_nt = std::mem::replace(&mut self.new_target, callee.clone());
        self.fn_frames.push(FnFrame {
            inline: std::ptr::null(),
            fn_ptr: key,
            coro: self.cur_coro,
            strict: ic.strict,
            extra: None,
        });
        let env = std::mem::ManuallyDrop::new(unsafe { Rc::from_raw(ic.env) });
        let code = unsafe { &*ic.code };
        // `run_constructor_on` clears this flag around every base-class body. Preserve that
        // context even when the empty instance-setup prefix is elided by the constructor IC.
        let saved_super =
            empty_base_class.then(|| std::mem::replace(&mut self.super_call_ok, false));
        let tv = if ic.uses_this {
            this_val.clone()
        } else {
            Value::Undefined
        };
        let forwarded = arguments_apply_forwarder
            .then(|| unsafe {
                self.construct_arguments_apply_forwarder(chunk, &this, &this_val, args, argc)
            })
            .flatten();
        let mut r = if let Some(r) = forwarded {
            r
        } else if ic.direct & crate::bytecode::CALL_IC_NEEDS_ENV != 0 {
            unsafe {
                crate::jit::run_moved_env(
                    self,
                    chunk,
                    code,
                    &*env as *const Env,
                    tv,
                    args,
                    argc,
                    (ic.n_params as usize, ic.n_slots as usize),
                )
            }
        } else {
            match caller_ctx {
                Some(caller_ctx) => unsafe {
                    crate::jit::run_moved_shared(
                        self,
                        &mut *caller_ctx,
                        chunk,
                        code,
                        &*env as *const Env,
                        tv,
                        args,
                        argc,
                        (ic.n_params as usize, ic.n_slots as usize),
                    )
                },
                None => unsafe {
                    crate::jit::run_moved(
                        self,
                        chunk,
                        code,
                        &*env as *const Env,
                        tv,
                        args,
                        argc,
                        (ic.n_params as usize, ic.n_slots as usize),
                    )
                },
            }
        };
        if let Some(saved_super) = saved_super {
            self.super_call_ok = saved_super;
        }
        self.fn_frames.pop();
        self.constructing = saved_ctor;
        self.new_target = saved_nt;
        while r.is_ok() {
            match self.pending_tail.take() {
                Some(bx) => {
                    let (f, t, a) = *bx;
                    if let Err(e) = self.gc_check() {
                        r = Err(e);
                        break;
                    }
                    r = self.call_inner(f, t, &a);
                }
                None => break,
            }
        }
        self.depth -= 1;
        if r.is_ok() {
            if static_capacity == 0 {
                self.observe_construct_capacity(o, &this);
            } else if static_capacity > 2 {
                // Conditional stores after the straight-line prefix can
                // otherwise force every instance to grow its heap vector.
                let observed = this.borrow().props.observed_instance_capacity();
                if observed > static_capacity {
                    // A constructor that grew beyond its unconditional prefix
                    // often gets additional fields immediately after returning.
                    // Round only learned heap capacities, bounded at 16 slots.
                    chunk.note_forwarded_capacity(observed.next_power_of_two());
                }
            }
        }
        // A constructor explicitly returning an object overrides the instance.
        Some(r.map(|ret| match ret {
            v @ Value::Obj(_) => v,
            _ => this_val,
        }))
    }

    /// [`Interp::construct_jit_fast`]'s miss path: revalidate the full guard set (the same one
    /// `call_jit_fast` uses, plus [[Construct]]'s own arrow/method/generator/async and
    /// class-constructor exclusions) and cache the derived state under the callee's identity.
    fn construct_ic_fill(
        &mut self,
        o: &Gc,
        key: usize,
        epoch: u32,
        genv: usize,
    ) -> Option<(crate::bytecode::CallIc, u32, u32, bool, bool)> {
        let (func, env) = match &o.borrow().call {
            Callable::User(user) => (user.func.clone(), user.env.clone()),
            _ => return None,
        };
        if func.is_arrow || func.is_method || func.is_generator || func.is_async {
            return None;
        }
        if self.multi_realm() {
            type ScopeCell = RefCell<Scope>;
            let mut cur: *const ScopeCell = Rc::as_ptr(&env);
            let root_is_active = 'walk: {
                for _ in 0..8 {
                    if cur == Rc::as_ptr(&self.global_env) {
                        break 'walk true;
                    }
                    match unsafe { (*cur).borrow().parent.as_ref().map(Rc::as_ptr) } {
                        Some(p) => cur = p,
                        None => break 'walk false,
                    }
                }
                false
            };
            if !root_is_active {
                return None;
            }
        }
        let empty_base_class = self.is_empty_base_class(o);
        if !self.class_info.is_empty() && self.class_info.contains_key(&key) && !empty_base_class {
            return None;
        }
        let (prototype_shape, prototype_slot) = {
            // Resolve a deferred closure map into native-readable storage
            // before publishing its slot to the construct cache.
            let mut b = o.try_borrow_mut().ok()?;
            let slot = b.props.slot_of("prototype")?;
            let (_, property) = b.props.entry_at_mut(slot)?;
            if property.accessor() || !matches!(property.value(), Value::Obj(_)) {
                return None;
            }
            (b.props.shape(), slot as u32)
        };
        let chunk = match func.code2.get().or_else(|| func.code.get()) {
            Some(Some(c)) => c,
            _ => return None,
        };
        let code = match chunk.jit.get() {
            Some(Some(c)) => c,
            _ => return None,
        };
        let arguments_apply_forwarder = chunk.jit_arguments_apply_forwarder().is_some();
        // Activation-requiring chunks use the same moved-frame entry as cached ordinary calls:
        // it materializes captured bindings / `arguments` before transferring argument ownership.
        let needs_env = !chunk.jit_no_activation();
        let (n_params, n_slots) = chunk.jit_frame();
        if n_params > u16::MAX as usize || n_slots > u16::MAX as usize {
            return None;
        }
        if self.construct_ics.len() >= 65536 {
            return None; // runaway-ctor backstop; identity caching should never get here
        }
        if !self
            .global_env_pins
            .iter()
            .any(|g| Rc::ptr_eq(g, &self.global_env))
        {
            let g = self.global_env.clone();
            self.global_env_pins.push(g);
        }
        let ic = crate::bytecode::CallIc {
            callee: key,
            env: Rc::as_ptr(&env),
            chunk: chunk as *const Rc<crate::bytecode::Chunk>,
            code: Rc::as_ptr(code),
            global_env: genv,
            strict: func.is_strict,
            uses_this: chunk.uses_this(),
            n_params: n_params as u16,
            n_slots: n_slots as u16,
            direct: if needs_env {
                crate::bytecode::CALL_IC_NEEDS_ENV
            } else {
                chunk.jit_direct_flags(code)
                    | (((chunk.inline_attempted.get() || func.code2.get().is_some()) as u8) << 2)
            },
            func: Rc::as_ptr(&func),
            epoch,
            max_stack: code.max_stack.try_into().unwrap_or(u32::MAX),
            chunk_raw: Rc::as_ptr(chunk),
            code_mem: code.mem_ptr(),
            #[cfg(not(target_arch = "x86_64"))]
            pc_offs_ptr: code.pc_offsets_ptr(),
            native: 0,
            intrinsic: 0,
            #[cfg(target_arch = "x86_64")]
            binding_gen: 0,
            #[cfg(target_arch = "x86_64")]
            binding: std::ptr::null(),
        };
        self.construct_ics.insert(
            key,
            ConstructIc {
                call: ic,
                pin: Rc::downgrade(o),
                prototype_shape,
                prototype_slot,
                arguments_apply_forwarder,
                empty_base_class,
            },
        );
        Some((
            ic,
            prototype_shape,
            prototype_slot,
            arguments_apply_forwarder,
            empty_base_class,
        ))
    }

    /// A simple unary arrow cannot observe the index, array or thisArg
    /// supplied by map. Check once per map, before the callback tiers up.
    pub(crate) fn unary_map_arrow(&self, cb: &Value) -> bool {
        let Some(obj) = cb.as_obj() else { return false };
        let b = obj.borrow();
        let Callable::User(user) = &b.call else {
            return false;
        };
        self.unary_arrow_signature(&user.func)
    }

    pub(crate) fn unary_arrow_signature(&self, f: &crate::ast::Function) -> bool {
        f.is_arrow
            && !f.is_async
            && f.params.len() == 1
            && !f.params[0].rest
            && f.params[0].default.is_none()
            && matches!(f.params[0].pattern, Pattern::Ident(_))
            && !f.observes_lexical_call_state()
            && f.is_strict == self.strict
            && f.is_strict == self.tco_ok
    }

    pub(crate) fn call_unary_map_arrow(&mut self, cb: &Value, value: Value) -> Completion {
        if self.tier != crate::bytecode::Tier::Jit || !cfg!(lumen_jit) {
            return self.call(cb.clone(), Value::Undefined, &[value]);
        }
        let mut arg = std::mem::ManuallyDrop::new(value);
        let mut this = std::mem::ManuallyDrop::new(Value::Undefined);
        // SAFETY: both slots are independent and initialized. A hit consumes
        // both, including on throw. Undefined has no drop payload. A miss
        // leaves the argument intact for ordinary dispatch and tiering.
        let fast =
            unsafe { self.call_jit_fast(cb, std::ptr::from_mut(&mut *this), &mut *arg, 1, None) };
        match fast {
            Some(result) => result,
            None => self.call(
                cb.clone(),
                Value::Undefined,
                &[std::mem::ManuallyDrop::into_inner(arg)],
            ),
        }
    }

    pub(crate) unsafe fn call_jit_fast(
        &mut self,
        callee: &Value,
        this_slot: *const Value,
        args: *mut Value,
        argc: usize,
        // The caller's per-site cache + pin map: filled once the full guard set passes, so
        // subsequent calls take [`Interp::call_jit_cached`]'s pointer-compare path.
        site: Option<(
            &crate::bytecode::CallSite,
            &RefCell<crate::fasthash::FastMap<usize, std::rc::Weak<RefCell<crate::value::Object>>>>,
        )>,
    ) -> Option<Result<Value, Abrupt>> {
        // Callable proxies (even revoked ones) have a native placeholder, never
        // Callable::User. An unrelated proxy cannot change this callee's identity.
        let Value::Obj(o) = callee else { return None };
        let (func, env) = match &o.borrow().call {
            Callable::User(user) => (user.func.clone(), user.env.clone()),
            _ => return None,
        };
        // Compiled synchronous arrows with no lexical call state can
        // share the ordinary identity cache. The callee still owns its
        // captured environment, including mutable free-name bindings.
        // Keep lexical new.target, this, super and arguments on the full
        // path, including uses through nested arrows or direct eval.
        if func.is_arrow
            && (!cfg!(target_arch = "x86_64")
                || func.is_async
                || func.observes_lexical_call_state())
        {
            return None;
        }
        // A closure under a `with` scope stays on the tree-walker (see `Scope::under_with`):
        // the VM's free-name ops re-resolve at execution time, which is observably wrong when
        // a with-object binding changes between the spec's reference resolution and its use.
        if env.borrow().under_with {
            return None;
        }
        if self.multi_realm() {
            type ScopeCell = RefCell<Scope>;
            let mut cur: *const ScopeCell = Rc::as_ptr(&env);
            let root_is_active = 'walk: {
                for _ in 0..8 {
                    if cur == Rc::as_ptr(&self.global_env) {
                        break 'walk true;
                    }
                    match unsafe { (*cur).borrow().parent.as_ref().map(Rc::as_ptr) } {
                        Some(p) => cur = p,
                        None => break 'walk false,
                    }
                }
                false
            };
            if !root_is_active {
                return None;
            }
        }
        if !self.class_info.is_empty() && self.class_info.contains_key(&(Rc::as_ptr(o) as usize)) {
            return None;
        }
        // Not yet tiered / didn't compile / no machine code → generic (which counts calls up).
        // The chunk and code stay borrowed through `func` (both OnceCells are set exactly once,
        // and the held `func` clone keeps them alive across the run) — no Rc round-trips.
        let chunk = match func.code2.get().or_else(|| func.code.get()) {
            Some(Some(c)) => c,
            _ => return None,
        };
        let code = match chunk.jit.get() {
            Some(Some(c)) => c,
            _ => return None,
        };
        // A callee that needs an activation env (captured locals / lexical this) is cacheable
        // too: its committed path enters through `jit::run` (which builds the activation)
        // instead of `run_moved`. IC entries carry direct bit 4; bits 0-3 stay clear, so the
        // machine-code direct sequence's first gate routes them to the helper.
        let needs_env = !chunk.jit_no_activation();
        // Every guard passed: remember the callee at this site so the next call takes the
        // one-compare cached path. The Weak pin makes the raw identity compare ABA-safe (the
        // address can't be recycled while pinned); a megamorphic site stops refilling at the cap
        // instead of growing the pin list without bound.
        if let Some((cs, pins)) = site {
            let key = Rc::as_ptr(o) as usize;
            let mut p = pins.borrow_mut();
            if p.len() < 4096 || p.contains_key(&key) {
                p.entry(key).or_insert_with(|| Rc::downgrade(o));
                // Pin the active global scope's address too: the cached same-realm proof
                // compares it raw, so it must never be recycled while cached (realms already
                // outlive their caches in practice; this makes it airtight). Fills are rare, so
                // the linear dedup scan (bounded by realm count) doesn't matter.
                if !self
                    .global_env_pins
                    .iter()
                    .any(|g| Rc::ptr_eq(g, &self.global_env))
                {
                    let genv = self.global_env.clone();
                    self.global_env_pins.push(genv);
                }
                let (n_params, n_slots) = chunk.jit_frame();
                if n_params <= u16::MAX as usize && n_slots <= u16::MAX as usize {
                    let entry = crate::bytecode::CallIc {
                        callee: key,
                        env: Rc::as_ptr(&env),
                        chunk: chunk as *const Rc<crate::bytecode::Chunk>,
                        code: Rc::as_ptr(code),
                        global_env: Rc::as_ptr(&self.global_env) as usize,
                        strict: func.is_strict,
                        uses_this: chunk.uses_this(),
                        n_params: n_params as u16,
                        n_slots: n_slots as u16,
                        direct: if needs_env {
                            crate::bytecode::CALL_IC_NEEDS_ENV
                        } else {
                            chunk.jit_direct_flags(code)
                                | (((chunk.inline_attempted.get() || func.code2.get().is_some())
                                    as u8)
                                    << 2)
                        },
                        func: Rc::as_ptr(&func),
                        epoch: crate::bytecode::CALL_IC_EPOCH
                            .load(std::sync::atomic::Ordering::Relaxed),
                        max_stack: code.max_stack.try_into().unwrap_or(u32::MAX),
                        chunk_raw: Rc::as_ptr(chunk),
                        code_mem: code.mem_ptr(),
                        #[cfg(not(target_arch = "x86_64"))]
                        pc_offs_ptr: code.pc_offsets_ptr(),
                        native: 0,
                        intrinsic: 0,
                        #[cfg(target_arch = "x86_64")]
                        binding_gen: 0,
                        #[cfg(target_arch = "x86_64")]
                        binding: std::ptr::null(),
                    };
                    #[cfg(target_arch = "x86_64")]
                    let entry = {
                        let mut entry = entry;
                        if needs_env && code.numeric_entry != 0 {
                            // A closed reduction may eliminate the activation.
                            // Keep NEEDS_ENV for the checked fallback on a miss.
                            entry.direct |= crate::bytecode::CALL_IC_NUMERIC;
                        }
                        entry.bind_reader(chunk, &env);
                        entry
                    };
                    cs.fill(entry);
                }
            }
        }
        // --- committed: from here the arguments and `*this_slot` are ours ---
        self.depth += 1;
        if self.depth > MAX_EVAL_DEPTH {
            self.depth -= 1;
            // Ownership contract: consume the arguments and `this` even on the early throw.
            unsafe {
                for k in 0..argc {
                    std::ptr::drop_in_place(args.add(k));
                }
                std::ptr::drop_in_place(this_slot as *mut Value);
            }
            return Some(Err(
                self.throw("RangeError", "Maximum call stack size exceeded")
            ));
        }
        if let Err(e) = self.gc_check_amortized() {
            self.depth -= 1;
            unsafe {
                for k in 0..argc {
                    std::ptr::drop_in_place(args.add(k));
                }
                std::ptr::drop_in_place(this_slot as *mut Value);
            }
            return Some(Err(e));
        }
        let saved_ctor = std::mem::replace(&mut self.constructing, false);
        let saved_nt = std::mem::replace(&mut self.new_target, Value::Undefined);
        self.fn_frames.push(FnFrame {
            inline: std::ptr::null(),
            fn_ptr: Rc::as_ptr(o) as usize,
            coro: self.cur_coro,
            strict: func.is_strict,
            extra: None,
        });
        let this_val = self.bind_compiled_this(&func, chunk, unsafe { this_slot.read() }, false);
        let mut r = if needs_env {
            unsafe {
                crate::jit::run_moved_env(
                    self,
                    chunk,
                    code,
                    &env as *const Env,
                    this_val,
                    args,
                    argc,
                    chunk.jit_frame(),
                )
            }
        } else {
            unsafe {
                crate::jit::run_moved(
                    self,
                    chunk,
                    code,
                    &env as *const Env,
                    this_val,
                    args,
                    argc,
                    chunk.jit_frame(),
                )
            }
        };
        self.fn_frames.pop();
        self.constructing = saved_ctor;
        self.new_target = saved_nt;
        // Proper-tail-call trampoline, exactly like `call`.
        while r.is_ok() {
            match self.pending_tail.take() {
                Some(bx) => {
                    let (f, t, a) = *bx;
                    if let Err(e) = self.gc_check() {
                        r = Err(e);
                        break;
                    }
                    r = self.call_inner(f, t, &a);
                }
                None => break,
            }
        }
        self.depth -= 1;
        Some(r)
    }

    fn call_user_inner(
        &mut self,
        func: &Rc<Function>,
        closure: Env,
        this: Value,
        args: &[Value],
        is_construct: bool,
        fn_obj: &Gc,
    ) -> Result<Value, Abrupt> {
        // Share the linked runtime's field operations with hot methods that
        // bytecode cannot lower (notably private names and super references).
        if !is_construct
            && func.is_method
            && (func.body.native.is_some()
                || (self.tier != crate::bytecode::Tier::Interp
                    && matches!(func.code.get(), Some(None))))
            && !self.multi_realm()
            && !closure.borrow().under_with
        {
            if let Some(result) = field_method::field_method(self, func, &closure, &this, args)
                .or_else(|| field_method::forward_super(self, func, &closure, &this, args))
            {
                return Ok(result);
            }
        }
        if !is_construct {
            if let Some(&(_, Some(entry))) = func.body.native {
                if !closure.borrow().under_with {
                    let strict = std::mem::replace(&mut self.strict, true);
                    let field = std::mem::replace(&mut self.in_field_init_code, false);
                    let generator = std::mem::replace(&mut self.in_async_gen_body, false);
                    let result = entry(self, &closure, &this, args);
                    self.in_async_gen_body = generator;
                    self.in_field_init_code = field;
                    self.strict = strict;
                    return result;
                }
            }
        }
        // Eligible synchronous bodies use compiled slots, with a real activation only when
        // capture analysis requires one. Compiler refusals retain the tree-walker fallback.
        // Plain and base-class constructor bodies qualify: run_constructor_on has already
        // initialized base-class instance elements, and the caller maps non-object returns to
        // the original this. Derived constructors keep the tree-walker's TDZ this binding,
        // super rebinding and special return validation. Class calls and construction shortcuts
        // remain guarded separately; compiling a body does not make a class ordinarily callable.
        // Legacy arguments reflection retains the existing compiled-frame limitations.
        if !matches!(self.tier, crate::bytecode::Tier::Interp)
            && !func.is_generator
            && !func.is_async
            && (!is_construct || self.constructor_body_can_compile(fn_obj))
            // Closures under a `with` scope stay on the tree-walker (see `Scope::under_with`).
            && !closure.borrow().under_with
        {
            if func.code.get().is_none() {
                let n = func.calls.get().saturating_add(1);
                func.calls.set(n);
                // A single invocation can contain a long loop. Give small
                // literal loops one interpreted call to avoid compiling
                // helpers that are used just once.
                let eager = if n == 1 {
                    crate::ast::SCAN_EAGER_LOOP
                } else {
                    crate::ast::SCAN_HAS_LOOP
                };
                if n > self.tier_threshold
                    || func.scan_flags() & eager != 0
                    || (n == 1 && func.body.bytecode_image().is_some())
                {
                    let compiled = crate::bytecode::compile(func);
                    if compiled.is_none() && std::env::var_os("LUMEN_TIER_LOG").is_some() {
                        let src = func.source.as_deref().unwrap_or("<no source>");
                        let head: String = src.chars().take(70).collect();
                        eprintln!("[tier] bail: {}", head.replace('\n', " "));
                    }
                    let _ = func.code.set(compiled);
                }
            }
            if let Some(Some(chunk)) = func.code2.get().or_else(|| func.code.get()) {
                if self.tier == crate::bytecode::Tier::Jit && !is_construct {
                    if let Some(value) = chunk.try_self_rec(self, func, fn_obj, &closure, args) {
                        return Ok(value);
                    }
                }
                #[cfg(lumen_jit)]
                if self.tier == crate::bytecode::Tier::Jit && !is_construct {
                    if let Some(value) = chunk.aot_native.as_ref().and_then(|code| code.run(args)) {
                        return Ok(value);
                    }
                }
                let chunk = chunk.clone();
                let this_val = self.bind_compiled_this(func, &chunk, this, is_construct);
                // A construct consumes the pending new.target exactly like the slow path, so a
                // stale value can never be observed later; restored after the run.
                let saved_new_target = if is_construct {
                    Some(std::mem::replace(
                        &mut self.new_target,
                        std::mem::replace(&mut self.pending_new_target, Value::Undefined),
                    ))
                } else {
                    None
                };
                let r =
                    self.run_compiled_chunk(func, &chunk, &closure, this_val, args, is_construct);
                if let Some(nt) = saved_new_target {
                    self.new_target = nt;
                }
                return r;
            }
            // Coercing an object can invoke user code that observes the strict
            // method frame via Function.caller. Keep those calls interpreted.
            if !is_construct
                && matches!(func.code.get(), Some(None))
                && matches!(func.body.first(), Some(Stmt::ClassDecl(_)))
                && args
                    .iter()
                    .all(|v| !matches!(v, Value::Obj(_) | Value::Sym(_)))
            {
                if let Some(chunk) = func
                    .body
                    .guarded
                    .get_or_init(|| crate::bytecode::local_class::compile(func))
                {
                    return self.run_compiled_chunk(
                        func,
                        chunk,
                        &closure,
                        Value::Undefined,
                        args,
                        false,
                    );
                }
            }
        }
        if is_construct && !matches!(self.tier, crate::bytecode::Tier::Interp) {
            if let Some(parent) = self.forwarding_base(fn_obj, func, args.len()) {
                let strict = std::mem::replace(&mut self.strict, true);
                let field = std::mem::replace(&mut self.in_field_init_code, false);
                let generator = std::mem::replace(&mut self.in_async_gen_body, false);
                let tail = std::mem::replace(&mut self.tco_ok, false);
                let target =
                    std::mem::replace(&mut self.new_target, self.pending_new_target.clone());
                let result = self.run_constructor_on(&parent, &this, args);
                self.new_target = target;
                self.tco_ok = tail;
                self.in_async_gen_body = generator;
                self.in_field_init_code = field;
                self.strict = strict;
                return result.map(|value| match value {
                    Value::Obj(_) => value,
                    _ => this,
                });
            }
        }
        // Debug: `LUMEN_AST_HOT=1` reports functions whose bodies keep executing on the
        // tree-walker (each time the per-function call count crosses a power of ten).
        static AST_HOT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *AST_HOT.get_or_init(|| std::env::var_os("LUMEN_AST_HOT").is_some()) {
            let n = func.calls.get().saturating_add(1);
            func.calls.set(n);
            if n >= 1000 && (n == 1000 || n == 10_000 || n == 100_000 || n == 1_000_000) {
                let name = func.name.as_deref().unwrap_or("<anon>");
                let src: String = func
                    .source
                    .as_deref()
                    .unwrap_or("")
                    .chars()
                    .take(60)
                    .collect();
                eprintln!("[ast-hot] {name} ×{n}: {}", src.replace('\n', " "));
            }
        }
        // A function with parameter expressions (default values or destructuring with defaults) gets
        // a separate parameter Environment Record — not a variable environment — so its body's `var`
        // hoisting sits in a distinct scope below it (and a direct `eval` in a parameter default
        // cannot leak declarations into the body). Otherwise a single variable environment suffices.
        // A named function *expression*'s name binds immutably inside the function; a
        // *declaration*'s name already has a (mutable) binding in the enclosing scope, so it must
        // NOT get the self-reference (that would make `function f(){ f = 1 }` a silent no-op —
        // and an Annex B block function's binding may have been reassigned between calls).
        let self_ref_needed = func.is_fn_expr && func.name.is_some();
        // A named function expression's self-name binds in its own environment *outside* the
        // variable environment, so a body-level `var` of the same name creates a fresh binding
        // instead of aliasing the callee.
        let closure = if self_ref_needed {
            let selfref_env = new_scope(Some(closure));
            if let Some(name) = &func.name {
                selfref_env.borrow_mut().vars.insert(
                    name.clone(),
                    Binding {
                        value: Value::Obj(fn_obj.clone()),
                        mutable: false,
                        initialized: true,
                        import_ref: None,
                        deletable: false,
                        // Non-strict immutable: reassignment is a silent no-op in sloppy code.
                        strict_immutable: false,
                        lexical: false,
                    },
                );
            }
            selfref_env
        } else {
            closure
        };
        let has_param_exprs = params_have_expr(&func.params);
        let scope = if has_param_exprs {
            // Chain: callee base (variable env) → parameter env → body variable env. A direct `eval`
            // in a parameter default hoists its `var`s into the callee base, not the enclosing
            // scope, and its walk passes through the parameter env (where `arguments`/params live).
            let callee_base = new_var_scope(Some(closure));
            new_scope(Some(callee_base))
        } else {
            new_var_scope(Some(closure))
        };

        // `new.target`: an ordinary call clears it, a construct installs the pending target; an arrow
        // inherits the enclosing value. Saved and restored around the body.
        let saved_new_target = self.new_target.clone();
        let saved_field_init = self.in_field_init_code;
        let saved_agb = self.in_async_gen_body;
        if !func.is_arrow {
            self.new_target = if is_construct {
                std::mem::replace(&mut self.pending_new_target, Value::Undefined)
            } else {
                Value::Undefined
            };
            // An ordinary function body is not class-field-initializer code, nor an async
            // generator's own body (an arrow inherits both).
            self.in_field_init_code = false;
            self.in_async_gen_body = false;
        }

        if !func.is_arrow {
            let scan = func.scan_flags();
            // `new.target` resolves lexically (arrows and closures created here keep seeing this
            // function's value, even after it returns). Skipped when nothing in the activation
            // can name it — Expr::NewTarget peeks up the scope chain, so an unused binding here
            // would only shadow an (equally unread) outer one.
            if scan & crate::ast::SCAN_NEW_TARGET != 0 {
                scope.borrow_mut().vars.insert(
                    "%newtarget%",
                    Binding {
                        value: self.new_target.clone(),
                        mutable: false,
                        strict_immutable: false,
                        lexical: false,
                        initialized: true,
                        import_ref: None,
                        deletable: false,
                    },
                );
            }
            // Class machinery and every [[Construct]] need the `this` binding regardless of the
            // body: a derived constructor's stays in TDZ until `super()` initializes it in place,
            // `super.x` resolves its receiver through it, and a constructor's non-object return
            // reads the *current* binding back out of the scope. Otherwise it exists only for
            // bodies that can name `this`.
            let is_class_fn = self.class_info.contains_key(&(Rc::as_ptr(fn_obj) as usize));
            let derived_tdz = is_construct
                && self
                    .class_info
                    .get(&(Rc::as_ptr(fn_obj) as usize))
                    .map(|ci| ci.derived)
                    .unwrap_or(false);
            if scan & crate::ast::SCAN_THIS != 0 || func.is_method || is_class_fn || is_construct {
                // Strict: pass through. Sloppy: undefined/null → global; primitive → box.
                let this_val = if func.is_strict || is_construct {
                    this
                } else {
                    match this {
                        Value::Undefined | Value::Null => Value::Obj(self.global.clone()),
                        other @ Value::Obj(_) => other,
                        // Sloppy mode: a primitive `this` is boxed to its wrapper (ToObject).
                        prim => crate::builtins::box_primitive_pub(self, prim),
                    }
                };
                scope.borrow_mut().vars.insert(
                    "this",
                    Binding {
                        value: this_val,
                        mutable: false,
                        strict_immutable: true,
                        lexical: false,
                        initialized: !derived_tdz,
                        import_ref: None,
                        deletable: false,
                    },
                );
            }
            // The `arguments` exotic object is built only when the body (or a nested arrow, or a
            // possible direct eval) can name it. Otherwise a plain sloppy function stashes what a
            // reflective `fn.arguments` read would need to materialize it on demand.
            if scan & crate::ast::SCAN_ARGUMENTS != 0 {
                let ao = self.make_arguments_object(func, args, &scope, fn_obj);
                if let Some(frame) = self.fn_frames.last_mut() {
                    let extra = frame.extra.get_or_insert_with(Default::default);
                    extra.args_obj = Value::Obj(ao.clone());
                    if func.has_activation_properties() {
                        extra.lazy = Some((func.clone(), Rc::from(args), scope.clone()));
                    }
                }
                scope.borrow_mut().vars.insert(
                    "arguments",
                    Binding {
                        value: Value::Obj(ao),
                        mutable: true,
                        strict_immutable: false,
                        lexical: false,
                        initialized: true,
                        import_ref: None,
                        deletable: false,
                    },
                );
            } else if func.has_activation_properties() {
                if let Some(frame) = self.fn_frames.last_mut() {
                    frame.extra.get_or_insert_with(Default::default).lazy =
                        Some((func.clone(), Rc::from(args), scope.clone()));
                }
            }
            // Methods and class constructors may reference `super.x` — including from a direct
            // eval in a nested arrow, which resolves this marker lexically long after the call.
            if func.is_method || self.class_info.contains_key(&(Rc::as_ptr(fn_obj) as usize)) {
                scope.borrow_mut().vars.insert(
                    "%superpropok%",
                    Binding::data(Value::Bool(true), false, true),
                );
            }
            // (A named function expression's self-name binds in its own environment, created
            // before the variable environment above.)
        }

        // Parameter binding may throw (a default initializer, a destructuring mismatch, or an
        // EvalDeclarationInstantiation conflict). For an ordinary async function this abrupt
        // completion rejects the returned promise rather than throwing synchronously; every other
        // kind of function (including async *generators*) throws synchronously.
        // The VM initializes parameters itself. Binding them here as well would evaluate default
        // expressions twice (and give captured defaults a different object). Keep closures under
        // `with` on the tree-walker, just as the synchronous compiled path does.
        let async_chunk = if func.is_async && !func.is_generator && !scope.borrow().under_with {
            self.async_vm_chunk(func)
        } else {
            None
        };
        let bind_result = if async_chunk.is_some() {
            Ok(())
        } else {
            self.bind_params(&func.params, args, &scope)
        };

        // With parameter expressions, the body runs in a fresh variable environment below the
        // parameter scope; a `var` sharing a parameter's name starts with that parameter's value.
        let body = if has_param_exprs {
            new_var_scope(Some(scope.clone()))
        } else {
            scope.clone()
        };
        let param_seed = if has_param_exprs {
            Some(scope.clone())
        } else {
            None
        };

        let saved_strict = self.strict;
        self.strict = func.is_strict;

        if func.is_async && !func.is_generator {
            if let Err(e) = bind_result {
                self.strict = saved_strict;
                self.new_target = saved_new_target;
                self.in_field_init_code = saved_field_init;
                self.in_async_gen_body = saved_agb;
                let reason = abrupt_value(e);
                let promise = self.new_promise();
                self.reject_promise(&promise, reason);
                return Ok(promise);
            }
            let r = self.run_async(func, &body, param_seed, args, async_chunk);
            self.strict = saved_strict;
            self.new_target = saved_new_target;
            self.in_field_init_code = saved_field_init;
            self.in_async_gen_body = saved_agb;
            return r;
        }

        if let Err(e) = bind_result {
            self.strict = saved_strict;
            self.new_target = saved_new_target;
            self.in_field_init_code = saved_field_init;
            self.in_async_gen_body = saved_agb;
            return Err(e);
        }

        // Generators (sync and async) suspend at each yield on their own coroutine; see run_generator.
        if func.is_generator {
            // The generator object's [[Prototype]] comes from the function's own `.prototype`.
            let gen_proto = fn_obj.borrow().props.get("prototype").map(|p| p.value());
            let gen = self.run_generator(func, &body, param_seed, gen_proto, args);
            self.strict = saved_strict;
            self.new_target = saved_new_target;
            self.in_field_init_code = saved_field_init;
            self.in_async_gen_body = saved_agb;
            return gen;
        }

        // Hoist `var`/function declarations into the function scope before executing the body.
        self.hoist_fn_body(func, &body);
        if let Some(ps) = &param_seed {
            self.seed_param_vars(ps, &body);
        }
        // Pre-declare body-level `let`/`const` in their temporal dead zone.
        self.declare_block_lexicals(&func.body, &body, false);

        // The function body is a disposal boundary for its `using` declarations.
        let has_using = func.body.iter().any(crate::eval::stmt_declares_using);
        if has_using {
            self.using_stack.push(Vec::new());
        }
        // `return f(...)` is a proper tail call only in a strict, ordinary, non-constructor body.
        let saved_tco = std::mem::replace(
            &mut self.tco_ok,
            func.is_strict && !func.is_generator && !func.is_async && !is_construct,
        );
        let mut result = match self.execute_body(&func.body, &body) {
            Err(Abrupt::Return(v)) => Ok(v),
            other => other,
        };
        self.tco_ok = saved_tco;
        if has_using {
            let frame = self.using_stack.pop().unwrap_or_default();
            result = self.dispose_frame(frame, result);
        }
        // [[Construct]]: a non-object return yields the *current* `this` binding — which a
        // derived constructor's super() may have rebound to a base constructor's returned object.
        // A derived constructor may only return an object or undefined (TypeError otherwise),
        // and its `this` must have been initialized by super() (ReferenceError otherwise); both
        // errors are created in the caller's realm (the callee context has conceptually popped).
        if is_construct && !func.is_arrow {
            let derived = self
                .class_info
                .get(&(Rc::as_ptr(fn_obj) as usize))
                .map(|c| c.derived)
                .unwrap_or(false);
            if let Ok(v) = &result {
                if !matches!(v, Value::Obj(_)) {
                    if derived && !matches!(v, Value::Undefined | Value::Empty) {
                        result = Err(self.throw_in_caller_realm(
                            "TypeError",
                            "a derived constructor may only return an object or undefined",
                        ));
                    } else {
                        let mut cur = Some(body.clone());
                        while let Some(scope) = cur {
                            let found = scope
                                .borrow()
                                .vars
                                .get("this")
                                .map(|b| (b.value.clone(), b.initialized));
                            if let Some((t, init)) = found {
                                result = if derived && !init {
                                    Err(self.throw_in_caller_realm(
                                        "ReferenceError",
                                        "derived constructor returned without calling super()",
                                    ))
                                } else {
                                    Ok(t)
                                };
                                break;
                            }
                            let parent = scope.borrow().parent.clone();
                            cur = parent;
                        }
                    }
                }
            }
        }
        self.strict = saved_strict;
        self.new_target = saved_new_target;
        self.in_field_init_code = saved_field_init;
        self.in_async_gen_body = saved_agb;
        result
    }

    /// Start a generator: spawn its coroutine (parked until the first `next`) and return the
    /// generator object. The body runs lazily on its own thread, suspending at each `yield`.
    fn run_generator(
        &mut self,
        func: &Rc<Function>,
        scope: &Env,
        param_seed: Option<Env>,
        gen_proto: Option<Value>,
        args: &[Value],
    ) -> Result<Value, Abrupt> {
        // Fast path: a sync generator body that compiles suspends on the bytecode VM at each
        // `yield` (like async bodies at `await`), with no OS-thread coroutine.
        // Only identifier parameters: the call has already bound them, and a compiled prologue
        // would re-run destructuring or defaults on the first resume instead of at the call.
        if !func.is_async
            && param_seed.is_none()
            && func
                .params
                .iter()
                .all(|p| p.default.is_none() && matches!(p.pattern, crate::ast::Pattern::Ident(_)))
            && !scope.borrow().under_with
            && !matches!(self.tier, crate::bytecode::Tier::Interp)
        {
            if let Some(chunk) = self.generator_chunk(func) {
                let this_val = if chunk.uses_this() {
                    self.get_var("this", scope)?
                } else {
                    Value::Undefined
                };
                // The call has already built the arguments object in its scope.
                let arguments = match chunk.jit_arguments_slot() {
                    Some(slot) => Some((slot, self.get_var("arguments", scope)?)),
                    None => None,
                };
                let mut coro = crate::bytecode::VmCoro::new(
                    self,
                    chunk,
                    func.is_strict,
                    scope.clone(),
                    this_val,
                    args,
                );
                if let Some((slot, value)) = arguments {
                    coro.set_slot(slot, value);
                }
                let coro = crate::coroutine::Coroutine::Vm(coro);
                let obj = self.make_generator(false, gen_proto);
                return self.finish_generator(obj, coro);
            }
        }
        let func = func.clone();
        let scope = scope.clone();
        let is_async = func.is_async;
        let body: Box<dyn FnOnce(&mut Interp) -> crate::coroutine::Suspend> = Box::new(move |i| {
            let saved_strict = i.strict;
            i.strict = func.is_strict;
            // A coroutine body runs outside `Interp::call`'s tail-call trampoline, so its top-level
            // `return f(...)` are never proper tail calls; force `tco_ok` off before each statement
            // (it can leak back to `true` across a `yield`/`await` resume) so a return here can't be
            // parked as a pending tail call that nothing runs. See the note in `run_async`.
            let saved_tco = std::mem::replace(&mut i.tco_ok, false);
            i.hoist_fn_body(&func, &scope);
            if let Some(ps) = &param_seed {
                i.seed_param_vars(ps, &scope);
            }
            i.declare_block_lexicals(&func.body, &scope, false);
            crate::coroutine::set_async_gen(is_async);
            let saved_agb = std::mem::replace(&mut i.in_async_gen_body, is_async);
            let has_using = func.body.iter().any(crate::eval::stmt_declares_using);
            if has_using {
                i.using_stack.push(Vec::new());
            }
            i.tco_ok = false;
            let mut result = i.execute_body(&func.body, &scope);
            if has_using {
                let frame = i.using_stack.pop().unwrap_or_default();
                result = i.dispose_frame(frame, result);
            }
            let outcome = match result {
                Ok(_) => crate::coroutine::Suspend::Done(Value::Undefined),
                Err(Abrupt::Return(v)) => crate::coroutine::Suspend::Done(v),
                Err(Abrupt::Throw(e)) => crate::coroutine::Suspend::Throw(e),
                Err(_) => crate::coroutine::Suspend::Done(Value::Undefined),
            };
            i.in_async_gen_body = saved_agb;
            i.strict = saved_strict;
            i.tco_ok = saved_tco;
            outcome
        });
        let coro = match crate::coroutine::spawn_coroutine(self, crate::coroutine::SendBody(body)) {
            Ok(c) => c,
            Err(_) => {
                return Err(Abrupt::Throw(
                    self.make_error("Error", crate::coroutine::UNSUPPORTED_MSG),
                ))
            }
        };
        let obj = self.make_generator(is_async, gen_proto);
        if let Value::Obj(o) = &obj {
            self.gc_pin(o);
            self.generators.insert(Rc::as_ptr(o) as usize, coro);
            if is_async {
                self.async_gens.insert(Rc::as_ptr(o) as usize);
            }
        }
        Ok(obj)
    }

    /// Compile async bodies on their first call when the bytecode tier is enabled. Unlike a
    /// synchronous interpreted call, the async fallback needs an OS-thread coroutine and channel
    /// handoffs at each await; even a one-shot body benefits from VM suspension. Unsupported bodies
    /// cache the failed compilation and continue through the tree-walker fallback.
    /// Register a (sync, VM-backed) generator's coroutine against its object, as the thread path does.
    fn finish_generator(
        &mut self,
        obj: Value,
        coro: crate::coroutine::Coroutine,
    ) -> Result<Value, Abrupt> {
        if let Value::Obj(o) = &obj {
            self.gc_pin(o);
            self.generators.insert(Rc::as_ptr(o) as usize, coro);
        }
        Ok(obj)
    }

    /// Generator chunks live in a side table (never `func.code`) so no ordinary call path or call
    /// cache can run a generator body synchronously. `None` entries remember compile refusals.
    fn generator_chunk(&mut self, func: &Rc<Function>) -> Option<Rc<crate::bytecode::Chunk>> {
        let key = Rc::as_ptr(func) as usize;
        if let Some((_, chunk)) = self.generator_chunks.get(&key) {
            return chunk.clone();
        }
        let chunk = crate::bytecode::compile_generator(func);
        // Pin the function so its address can't be reused by a different function.
        self.generator_chunks
            .insert(key, (func.clone(), chunk.clone()));
        chunk
    }

    fn async_vm_chunk(&self, func: &Rc<Function>) -> Option<Rc<crate::bytecode::Chunk>> {
        if matches!(self.tier, crate::bytecode::Tier::Interp) {
            return None;
        }
        if func.code.get().is_none() {
            let _ = func.code.set(crate::bytecode::compile(func));
        }
        match func.code2.get().or_else(|| func.code.get()) {
            Some(Some(chunk)) => Some(chunk.clone()),
            _ => None,
        }
    }

    fn run_async(
        &mut self,
        func: &Rc<Function>,
        scope: &Env,
        param_seed: Option<Env>,
        args: &[Value],
        chunk: Option<Rc<crate::bytecode::Chunk>>,
    ) -> Result<Value, Abrupt> {
        // Fast path: an async body that compiles runs on the bytecode VM, suspending at each `await`
        // without an OS-thread coroutine (see `bytecode::VmCoro`). Params seed straight into slots
        // from `args`; the activation scope is only the root for free-name resolution.
        let coro = if let Some(chunk) = chunk {
            let this_val = if chunk.uses_this() {
                self.get_var("this", scope)?
            } else {
                Value::Undefined
            };
            crate::coroutine::Coroutine::Vm(crate::bytecode::VmCoro::new(
                self,
                chunk,
                func.is_strict,
                scope.clone(),
                this_val,
                args,
            ))
        } else {
            self.spawn_async_thread(func, scope, param_seed)?
        };
        let promise = self.new_promise();
        // A synchronously completing async function never needs a pinned
        // coroutine entry. Only publish the coroutine if it actually suspends.
        let frame = Rc::new(AsyncFrame {
            name: func.name.clone().unwrap_or_else(|| "<anonymous>".into()),
            parent: self
                .active_async
                .as_ref()
                .map(Rc::downgrade)
                .unwrap_or_default(),
        });
        let previous = self.active_async.replace(frame);
        self.resume_async(
            coro,
            promise.clone(),
            crate::coroutine::Resume::Next(Value::Undefined),
            false,
            true,
        );
        self.active_async = previous;
        Ok(promise)
    }

    /// The tree-walker fallback for an async body that did not compile: run it on a pooled OS-thread
    /// coroutine.
    fn spawn_async_thread(
        &mut self,
        func: &Rc<Function>,
        scope: &Env,
        param_seed: Option<Env>,
    ) -> Result<crate::coroutine::Coroutine, Abrupt> {
        let func = func.clone();
        let scope = scope.clone();
        let body: Box<dyn FnOnce(&mut Interp) -> crate::coroutine::Suspend> = Box::new(move |i| {
            let saved_strict = i.strict;
            i.strict = func.is_strict;
            // A coroutine body runs outside `Interp::call`'s tail-call trampoline, so none of its
            // top-level `return f(...)` are proper tail calls: parking one as a pending tail call
            // would leave nothing to run it and resolve the body to `undefined`. `tco_ok` can leak
            // back to `true` across an `await`/resume (it is ambient interpreter state), so force it
            // off before *each* statement rather than just once — a `return` reads `tco_ok` at its
            // very start, so this makes the body's own returns take the ordinary path.
            let saved_tco = std::mem::replace(&mut i.tco_ok, false);
            i.hoist_fn_body(&func, &scope);
            if let Some(ps) = &param_seed {
                i.seed_param_vars(ps, &scope);
            }
            i.declare_block_lexicals(&func.body, &scope, false);
            let has_using = func.body.iter().any(crate::eval::stmt_declares_using);
            if has_using {
                i.using_stack.push(Vec::new());
            }
            i.tco_ok = false;
            let mut result = i.execute_body(&func.body, &scope);
            if has_using {
                let frame = i.using_stack.pop().unwrap_or_default();
                result = i.dispose_frame(frame, result);
            }
            let outcome = match result {
                Ok(_) => crate::coroutine::Suspend::Done(Value::Undefined),
                Err(Abrupt::Return(v)) => crate::coroutine::Suspend::Done(v),
                Err(Abrupt::Throw(e)) => crate::coroutine::Suspend::Throw(e),
                Err(_) => crate::coroutine::Suspend::Done(Value::Undefined),
            };
            i.strict = saved_strict;
            i.tco_ok = saved_tco;
            outcome
        });
        match crate::coroutine::spawn_coroutine(self, crate::coroutine::SendBody(body)) {
            Ok(c) => Ok(c),
            Err(_) => Err(Abrupt::Throw(
                self.make_error("Error", crate::coroutine::UNSUPPORTED_MSG),
            )),
        }
    }

    /// Resume an async coroutine and react to how it parks: an `await` (Yield) attaches a microtask
    /// that re-drives it once the awaited value settles; completion settles the result promise.
    pub(crate) fn drive_async(
        &mut self,
        key: usize,
        promise: Value,
        signal: crate::coroutine::Resume,
        draining: bool,
    ) {
        let coro = match self.generators.remove(&key) {
            Some(c) => c,
            None => return,
        };
        let frame = self.parked_async.remove(&key);
        let active = std::mem::replace(&mut self.active_async, frame.clone());
        let resumed = std::mem::replace(&mut self.resumed_async, frame);
        self.resume_async(coro, promise, signal, draining, false);
        self.resumed_async = resumed;
        self.active_async = active;
    }

    fn resume_async(
        &mut self,
        mut coro: crate::coroutine::Coroutine,
        promise: Value,
        signal: crate::coroutine::Resume,
        draining: bool,
        initial: bool,
    ) {
        use crate::coroutine::Suspend;
        let suspend = match &mut coro {
            crate::coroutine::Coroutine::Vm(vm) if draining => vm.resume_vm(self, signal, true),
            _ => coro.resume(self, signal),
        };
        match suspend {
            Suspend::Await(awaited) => {
                let o = promise.as_obj().unwrap();
                let key = Rc::as_ptr(o) as usize;
                if initial {
                    self.gc_pin(o);
                }
                if let Some(frame) = &self.active_async {
                    self.parked_async.insert(key, frame.clone());
                }
                self.generators.insert(key, coro);
                if self.promise_hooks.is_some() {
                    return self.await_with_hooks(key, promise, awaited, draining);
                }
                // A primitive cannot be a thenable. Its internal wrapper would
                // already be fulfilled, so queue the same reaction directly.
                if !matches!(awaited, Value::Obj(_)) {
                    let job = Reaction::Await(promise).job(awaited, true);
                    self.microtasks
                        .push_back(job.in_context(&self.async_context));
                    return;
                }
                if crate::builtins::promise::has_default_constructor(self, &awaited) {
                    self.attach_reaction(&awaited, Reaction::Await(promise));
                    return;
                }
                // PromiseResolve can throw at the await via a constructor getter.
                let px = match self.promise_resolve_checked(awaited) {
                    Ok(p) => p,
                    Err(e) => {
                        return self.drive_async(
                            key,
                            promise,
                            crate::coroutine::Resume::Throw(e),
                            draining,
                        )
                    }
                };
                self.attach_reaction(&px, Reaction::Await(promise));
            }
            Suspend::Yield(v) => self.resolve_promise(&promise, v),
            Suspend::Done(v) => self.resolve_promise(&promise, v),
            Suspend::Throw(e) => self.reject_promise(&promise, e),
        }
    }

    /// Drive an async generator's coroutine, settling the `next()`/`return()`/`throw()` result
    /// promise `r` with `{value, done}`. An `await` parks the generator (the promise stays pending
    /// until a later `yield`/return); a `yield` fulfils the promise.
    pub(crate) fn drive_async_gen(
        &mut self,
        key: usize,
        r: Value,
        signal: crate::coroutine::Resume,
    ) {
        // A request while a step is in progress (running or awaiting) queues behind it.
        if self.async_gen_busy.contains(&key) {
            let request = AsyncGenRequest {
                result: r,
                signal,
                async_context: self.async_context.clone(),
            };
            self.async_gen_queue
                .entry(key)
                .or_default()
                .push_back(request);
            return;
        }
        self.async_gen_busy.insert(key);
        self.drive_async_gen_inner(key, r, signal);
    }

    /// The step just completed (resolved or rejected its promise): pump the next queued request,
    /// or clear the busy flag.
    pub(crate) fn finish_async_gen_step(&mut self, key: usize) {
        match self
            .async_gen_queue
            .get_mut(&key)
            .and_then(|q| q.pop_front())
        {
            Some(request) => {
                let previous = self.exchange_async_context(request.async_context);
                self.drive_async_gen_inner(key, request.result, request.signal);
                self.async_context = previous;
            }
            None => {
                self.async_gen_busy.remove(&key);
            }
        }
    }

    pub(crate) fn drive_async_gen_inner(
        &mut self,
        key: usize,
        r: Value,
        signal: crate::coroutine::Resume,
    ) {
        use crate::coroutine::{Resume, Suspend};
        let mut coro = match self.generators.remove(&key) {
            Some(c) => c,
            None => {
                let res = self.iter_result_obj(Value::Undefined, true);
                self.resolve_promise(&r, res);
                return;
            }
        };
        if coro.done() {
            self.generators.insert(key, coro);
            match signal {
                Resume::Throw(e) => {
                    self.reject_promise(&r, e);
                    self.finish_async_gen_step(key);
                }
                // AsyncGeneratorAwaitReturn: the returned value is awaited before the request
                // promise settles with { value, done: true }.
                Resume::Return(v) => self.async_gen_await_return(key, r, v),
                Resume::Next(_) => {
                    let res = self.iter_result_obj(Value::Undefined, true);
                    self.resolve_promise(&r, res);
                    self.finish_async_gen_step(key);
                }
            }
            return;
        }
        // suspendedStart: a return() before the first next() awaits its value without ever
        // running the body.
        if !coro.started() {
            if let Resume::Return(v) = signal {
                self.generators.insert(key, coro);
                return self.async_gen_await_return(key, r, v);
            }
        }
        let suspend = coro.resume(self, signal);
        self.generators.insert(key, coro);
        match suspend {
            Suspend::Yield(v) => {
                let res = self.iter_result_obj(v, false);
                self.resolve_promise(&r, res);
                self.finish_async_gen_step(key);
            }
            Suspend::Await(x) => {
                // Still mid-step: the reaction resumes via drive_async_gen_inner, keeping the
                // request queue intact.
                let px = match self.promise_resolve_from(x, &r) {
                    Ok(p) => p,
                    Err(e) => return self.drive_async_gen_inner(key, r, Resume::Throw(e)),
                };
                let on_f = self.make_async_gen_reaction(key, &r, true);
                let on_r = self.make_async_gen_reaction(key, &r, false);
                self.promise_then(&px, on_f, on_r);
            }
            Suspend::Done(v) => {
                let res = self.iter_result_obj(v, true);
                self.resolve_promise(&r, res);
                self.finish_async_gen_step(key);
            }
            Suspend::Throw(e) => {
                self.reject_promise(&r, e);
                self.finish_async_gen_step(key);
            }
        }
    }

    /// AsyncGeneratorAwaitReturn: await the `return()` value; fulfilment completes the generator
    /// and settles the request with `{ value: awaited, done: true }`, rejection rejects it.
    fn async_gen_await_return(&mut self, key: usize, r: Value, v: Value) {
        let px = match self.promise_resolve_from(v, &r) {
            Ok(p) => p,
            Err(e) => {
                self.reject_promise(&r, e);
                self.finish_async_gen_step(key);
                return;
            }
        };
        let on_f = self.make_async_gen_return_reaction(key, &r, true);
        let on_r = self.make_async_gen_return_reaction(key, &r, false);
        self.promise_then(&px, on_f, on_r);
    }

    fn make_async_gen_return_reaction(&mut self, key: usize, r: &Value, fulfil: bool) -> Value {
        let target = self.make_native(
            "",
            1,
            if fulfil {
                crate::builtins::async_gen_return_fulfil
            } else {
                crate::builtins::async_gen_return_reject
            },
        );
        let bound = Object::new(Some(self.function_proto.clone()));
        bound.borrow_mut().call =
            Callable::bound(target, r.clone(), vec![Value::Num(key as f64), r.clone()]);
        Value::Obj(bound)
    }

    /// A `{ value, done }` iterator-result object.
    pub(crate) fn iter_result_obj(&mut self, value: Value, done: bool) -> Value {
        Value::Obj(Object::new_with_parts(
            Some(self.object_proto.clone()),
            Props::iterator_result(value, done),
            Exotic::None,
        ))
    }

    fn make_async_gen_reaction(&mut self, key: usize, r: &Value, fulfil: bool) -> Value {
        let target = self.make_native(
            "",
            1,
            if fulfil {
                crate::builtins::async_gen_react_fulfil
            } else {
                crate::builtins::async_gen_react_reject
            },
        );
        let bound = Object::new(Some(self.function_proto.clone()));
        // `args` carries the generator key (as a number marker) and the result promise.
        bound.borrow_mut().call =
            Callable::bound(target, r.clone(), vec![Value::Num(key as f64), r.clone()]);
        Value::Obj(bound)
    }

    /// PromiseResolve with the observable `Get(x, "constructor")` on a native promise — a
    /// poisoned getter surfaces as the returned error.
    pub(crate) fn promise_resolve_checked(&mut self, v: Value) -> Result<Value, Value> {
        self.promise_resolve_from(v, &Value::Undefined)
    }

    /// [`Interp::promise_resolve_checked`], reporting `parent` to the `init` hook when `v` needs
    /// a new promise.
    pub(crate) fn promise_resolve_from(
        &mut self,
        v: Value,
        parent: &Value,
    ) -> Result<Value, Value> {
        if crate::builtins::promise::has_default_constructor(self, &v) {
            return Ok(v);
        }
        if self.is_promise_value(&v) {
            return match self.get_member(&v, "constructor") {
                Ok(_) => Ok(v),
                Err(Abrupt::Throw(e)) => Err(e),
                Err(_) => Err(Value::Undefined),
            };
        }
        let p = self.new_promise_from(parent);
        self.resolve_promise(&p, v);
        Ok(p)
    }

    /// `await` with promise hooks installed. It creates the promises the specification
    /// describes, so the hooks see them: PromiseResolve wraps a non-promise value (its parent is
    /// the async function's promise), and a throwaway promise derived from the awaited promise
    /// carries the reaction.
    #[cold]
    #[inline(never)]
    fn await_with_hooks(&mut self, key: usize, promise: Value, awaited: Value, draining: bool) {
        let awaited = match self.promise_resolve_from(awaited, &promise) {
            Ok(p) => p,
            Err(e) => {
                let signal = crate::coroutine::Resume::Throw(e);
                return self.drive_async(key, promise, signal, draining);
            }
        };
        let throwaway = self.new_promise_from(&awaited);
        self.attach_reaction(&awaited, Reaction::TrackedAwait { promise, throwaway });
    }

    fn bind_params(&mut self, params: &[Param], args: &[Value], scope: &Env) -> Result<(), Abrupt> {
        // With parameter expressions, every parameter's binding is created (uninitialized) up front,
        // so a default initializer naming a later parameter is a temporal-dead-zone reference and a
        // direct `eval` observes the parameter bindings (matching FunctionDeclarationInstantiation).
        if params_have_expr(params) {
            let mut names = Vec::new();
            for p in params {
                pattern_idents(&p.pattern, &mut names);
            }
            for name in names {
                scope
                    .borrow_mut()
                    .vars
                    .insert(name, Binding::data(Value::Undefined, true, false));
            }
        }
        for (i, p) in params.iter().enumerate() {
            let value = if p.rest {
                let rest: Vec<Value> = args.iter().skip(i).cloned().collect();
                self.make_array(rest)
            } else {
                let mut v = args.get(i).cloned().unwrap_or(Value::Undefined);
                if matches!(v, Value::Undefined) {
                    if let Some(d) = &p.default {
                        v = self.eval(d, scope)?;
                        if let (crate::ast::Pattern::Ident(n), true) =
                            (&p.pattern, crate::eval::is_anonymous_fn(d))
                        {
                            self.set_fn_name(&v, n);
                        }
                    }
                }
                v
            };
            self.bind_pattern(&p.pattern, value, scope, BindMode::Lexical(false))?;
            if p.rest {
                break;
            }
        }
        Ok(())
    }

    /// When a function has parameter expressions, a body `var` sharing a parameter's name starts
    /// with that parameter's value (FunctionDeclarationInstantiation step for the separate variable
    /// environment). `hoist` has just created the body's `var` bindings as `undefined`; fill in the
    /// initial value from the parameter scope for names it declares.
    fn seed_param_vars(&self, param_scope: &Env, body_scope: &Env) {
        let names: Vec<String> = body_scope
            .borrow()
            .vars
            .keys()
            .map(|k| k.to_string())
            .collect();
        for name in names {
            if name == "this" {
                continue;
            }
            let seeded = param_scope
                .borrow()
                .vars
                .get(name.as_str())
                .filter(|b| b.initialized)
                .map(|b| b.value.clone());
            if let Some(v) = seeded {
                let mut bs = body_scope.borrow_mut();
                if let Some(b) = bs.vars.get_mut(&name) {
                    // Only a plain `var` slot (still `undefined`) inherits the parameter value; a
                    // function declaration keeps its function object.
                    if matches!(b.value, Value::Undefined) {
                        b.value = v;
                    }
                }
            }
        }
    }

    pub fn construct(&mut self, callee: Value, args: &[Value]) -> Result<Value, Abrupt> {
        let nt = callee.clone();
        self.construct_nt(callee, args, nt)
    }

    /// Like `construct`, but with an explicit `new.target` (for `Reflect.construct`'s third argument
    /// and a proxy's `[[Construct]]` forwarding, where new.target differs from the callee).
    pub(crate) fn construct_nt(
        &mut self,
        callee: Value,
        args: &[Value],
        new_target: Value,
    ) -> Result<Value, Abrupt> {
        self.depth += 1;
        if self.depth > MAX_EVAL_DEPTH {
            self.depth -= 1;
            return Err(self.throw("RangeError", "Maximum call stack size exceeded"));
        }
        let r = self.construct_inner(callee, args, new_target);
        self.depth -= 1;
        r
    }

    fn construct_inner(
        &mut self,
        callee: Value,
        args: &[Value],
        new_target: Value,
    ) -> Result<Value, Abrupt> {
        // IsConstructor is checked in the *caller's* realm, before any realm swap — the
        // TypeError for `new nonCtor` belongs to the code doing the `new`.
        if !matches!(&callee, Value::Obj(_)) || !self.value_is_constructor(&callee) {
            return Err(self.throw(
                "TypeError",
                format!("{} is not a constructor", type_name(&callee)),
            ));
        }
        // A cross-realm constructor runs with its own realm's intrinsics active. The caller's
        // realm is remembered for the [[Construct]] errors thrown after the callee context pops.
        if self.multi_realm() {
            if let Value::Obj(o) = &callee {
                if !self.proxies.contains_key(&(Rc::as_ptr(o) as usize)) {
                    if let Some(gptr) = self.callee_realm_global(o) {
                        let saved = self.snapshot_realm();
                        let target = self.realms[&gptr].snapshot_clone();
                        self.restore_realm(&target);
                        let saved_ccr = self.ctor_caller_realm.replace(saved.snapshot_clone());
                        let r = self.construct_dispatch(callee, args, new_target);
                        self.ctor_caller_realm = saved_ccr;
                        self.restore_realm(&saved);
                        return r;
                    }
                }
            }
            let saved_ccr = self.ctor_caller_realm.take();
            let r = self.construct_dispatch(callee, args, new_target);
            self.ctor_caller_realm = saved_ccr;
            return r;
        }
        self.construct_dispatch(callee, args, new_target)
    }

    fn construct_dispatch(
        &mut self,
        callee: Value,
        args: &[Value],
        new_target: Value,
    ) -> Result<Value, Abrupt> {
        let obj = match &callee {
            Value::Obj(o) => o.clone(),
            _ => return Err(self.throw("TypeError", "value is not a constructor")),
        };
        // Proxy with a `construct` trap (or forward to the target).
        if !self.proxies.is_empty() {
            if let Some((target, handler)) = self.proxy_at(&obj) {
                let trap = self.get_member(&handler, "construct")?;
                if matches!(trap, Value::Undefined | Value::Null) {
                    // Forward to the target's [[Construct]] with the original new.target.
                    return self.construct_inner(target, args, new_target);
                }
                if !trap.is_callable() {
                    return Err(self.throw("TypeError", "proxy 'construct' trap is not callable"));
                }
                let arr = self.make_array(args.to_vec());
                let result = self.call(trap, handler, &[target, arr, new_target.clone()])?;
                // [[Construct]] invariant: the trap must return an Object.
                if !matches!(result, Value::Obj(_)) {
                    return Err(
                        self.throw("TypeError", "proxy construct trap returned a non-object")
                    );
                }
                return Ok(result);
            }
        }
        let call = obj.borrow().call.clone();
        match call {
            Callable::Native(_) | Callable::NativeData(_) => {
                // A native non-constructor (a method, global function, Math fn) has no own
                // `prototype` property; only real built-in constructors do. Reject `new` on the rest.
                let constructable =
                    obj.borrow().is_constructor || obj.borrow().props.contains("prototype");

                if !constructable {
                    return Err(self.throw("TypeError", "function is not a constructor"));
                }
                // Built-in constructors build and return their own object. The `constructing` flag
                // lets wrapper constructors (Number/String/...) distinguish `new X()` from `X()`.
                // `new_target` is exposed so a native constructor can derive the instance prototype
                // from it (OrdinaryCreateFromConstructor / subclassing / Reflect.construct).
                let saved = self.constructing;
                let saved_nt = self.new_target.clone();
                self.constructing = true;
                self.new_target = new_target;
                let r = self.dispatch_native(&call, Value::Undefined, args);
                self.constructing = saved;
                self.new_target = saved_nt;
                r
            }
            Callable::User(user) => {
                // Arrows, concise methods, getters/setters, generators and async functions have no
                // [[Construct]].
                if user.func.is_arrow
                    || user.func.is_method
                    || user.func.is_generator
                    || user.func.is_async
                {
                    return Err(self.throw("TypeError", "this function is not a constructor"));
                }
                // OrdinaryCreateFromConstructor: the new instance's prototype comes from
                // new.target; a non-object `prototype` falls back to new.target's realm's
                // %Object.prototype% (GetFunctionRealm).
                let proto = match self.get_member(&new_target, "prototype")? {
                    Value::Obj(p) => Some(p),
                    _ => {
                        let realm = match &new_target {
                            Value::Obj(nt) => self.get_function_realm_global(nt)?,
                            _ => None,
                        };
                        realm
                            .and_then(|g| self.realms.get(&g).map(|rs| rs.object_proto.clone()))
                            .or_else(|| Some(self.object_proto.clone()))
                    }
                };
                let ctor_key = Rc::as_ptr(&obj) as usize;
                let learned_capacity = self.learned_construct_capacity(&obj);
                let this = Object::new_with_capacity(proto, learned_capacity);
                let this_val = Value::Obj(this.clone());
                self.pending_new_target = new_target.clone();
                // Class constructors run field initializers (and, when derived, defer `this` setup
                // to `super()`); plain function constructors just run their body.
                let ret = if self.class_info.contains_key(&ctor_key) {
                    self.run_constructor_on(&callee, &this_val, args)?
                } else {
                    self.call_user(
                        &user.func,
                        user.env.clone(),
                        this_val.clone(),
                        args,
                        true,
                        &obj,
                    )?
                };
                // A forwarding constructor's own body may contain no direct field stores. Record
                // the small final named-map size after a successful call so its next instance has
                // spare capacity for the machine-code creation caches. The hint changes only
                // allocation size; all writes still perform their normal live semantic guards.
                self.observe_construct_capacity(&obj, &this);
                // A constructor explicitly returning an object overrides the instance;
                // derived-constructor return/`this` validation already happened in call_user.
                Ok(match ret {
                    Value::Obj(_) => ret,
                    _ => this_val,
                })
            }
            Callable::Bound(bound) => {
                self.poll_execution()?;
                let mut all = bound.args.clone();
                all.extend_from_slice(args);
                // BoundFunction [[Construct]]: if new.target is the bound function itself, use the
                // bound target as new.target instead.
                let nt = if self.strict_equals(&new_target, &callee) {
                    Value::Obj(bound.target.clone())
                } else {
                    new_target
                };
                self.construct_nt(Value::Obj(bound.target), &all, nt)
            }
            Callable::None
            | Callable::WrappedShadow(_)
            | Callable::WrappedCross(_)
            | Callable::AccessorGet(_)
            | Callable::AccessorSet(_)
            | Callable::PropGet(_)
            | Callable::PropSet(_) => Err(self.throw("TypeError", "value is not a constructor")),
        }
    }

    // ----- program / statement execution ------------------------------------------------------

    /// Proxy `[[Get]]` invariant: a non-configurable non-writable data property on the target must be
    /// reported with its actual value; a non-configurable accessor with no getter must report
    /// undefined. (`Abrupt` carries the thrown TypeError.)
    fn proxy_get_invariant(
        &mut self,
        target: &Value,
        key: &str,
        result: &Value,
    ) -> Result<(), Abrupt> {
        let prop = match target {
            Value::Obj(t) => self.own_property(t, key),
            _ => None,
        };
        if let Some(p) = prop {
            if !p.configurable() {
                let bad = if p.accessor() {
                    matches!(p.getter(), None | Some(Value::Undefined))
                        && !matches!(result, Value::Undefined)
                } else {
                    !p.writable() && !crate::builtins::same_value_pub(result, &p.value())
                };
                if bad {
                    return Err(self.throw(
                        "TypeError",
                        "proxy 'get' trap violated an invariant for a non-configurable property",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Proxy `[[Set]]` invariant: a `true` result can't contradict a non-configurable non-writable
    /// data property (value must match) or a non-configurable accessor with no setter.
    pub(crate) fn proxy_set_invariant(
        &mut self,
        target: &Value,
        key: &str,
        value: &Value,
    ) -> Result<(), Abrupt> {
        let prop = match target {
            Value::Obj(t) => self.own_property(t, key),
            _ => None,
        };
        if let Some(p) = prop {
            if !p.configurable() {
                let bad = if p.accessor() {
                    matches!(p.setter(), None | Some(Value::Undefined))
                } else {
                    !p.writable() && !crate::builtins::same_value_pub(value, &p.value())
                };
                if bad {
                    return Err(self.throw(
                        "TypeError",
                        "proxy 'set' trap violated an invariant for a non-configurable property",
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn execute_body(
        &mut self,
        body: &crate::ast::FunctionBody,
        env: &Env,
    ) -> Result<Value, Abrupt> {
        if let Some(&(code, _)) = body.native {
            return code(self, env, body);
        }
        for (index, stmt) in body.iter().enumerate() {
            if let Err(abrupt) = self.exec_stmt(stmt, env) {
                if let (Abrupt::Throw(error), Some(locations)) = (&abrupt, &body.locations) {
                    self.add_file_frame(error, locations, index, true);
                }
                return Err(abrupt);
            }
        }
        Ok(Value::Undefined)
    }

    pub(crate) fn run_program(&mut self, body: &[Stmt]) -> Result<Value, Value> {
        self.run_program_with_entry(body, None)
    }

    pub(crate) fn run_program_with_entry(
        &mut self,
        body: &[Stmt],
        entry: Option<crate::snapshot::aot::Body>,
    ) -> Result<Value, Value> {
        self.run_script(body, entry, None)
    }

    pub(crate) fn run_script(
        &mut self,
        body: &[Stmt],
        entry: Option<crate::snapshot::aot::Body>,
        locations: Option<&crate::diagnostics::Locations>,
    ) -> Result<Value, Value> {
        // GlobalDeclarationInstantiation early checks, before any binding is created. A probe
        // hoist into a throwaway scope yields this script's VarDeclaredNames.
        let probe = new_scope(None);
        self.hoist(body, &probe, &[]);
        let mut lex_names: Vec<String> = Vec::new();
        for s in body {
            match unwrap_export(s) {
                Stmt::VarDecl {
                    kind:
                        crate::ast::DeclKind::Let
                        | crate::ast::DeclKind::Const
                        | crate::ast::DeclKind::Using
                        | crate::ast::DeclKind::AwaitUsing,
                    decls,
                } => {
                    for (pat, _) in decls {
                        pattern_idents(pat, &mut lex_names);
                    }
                }
                Stmt::ClassDecl(c) => lex_names.extend(c.name.clone()),
                _ => {}
            }
        }
        for n in &lex_names {
            // HasVarDeclaration / HasLexicalDeclaration / HasRestrictedGlobalProperty.
            let restricted = self
                .global
                .borrow()
                .props
                .get(n.as_str())
                .is_some_and(|p| !p.configurable());
            if self.global_env.borrow().vars.contains_key(n.as_str())
                || self.global_var_names.contains(n)
                || restricted
            {
                return Err(self.make_error(
                    "SyntaxError",
                    format!("Identifier '{n}' has already been declared"),
                ));
            }
        }
        let extensible = self.global.borrow().extensible;
        for (name, binding) in probe.borrow().vars.iter() {
            if self.global_env.borrow().vars.contains_key(name) {
                return Err(self.make_error(
                    "SyntaxError",
                    format!("Identifier '{name}' has already been declared"),
                ));
            }
            let existing = self
                .global
                .borrow()
                .props
                .get(name)
                .map(|p| (p.configurable(), p.accessor(), p.writable(), p.enumerable()));
            if !matches!(binding.value, Value::Undefined) {
                // CanDeclareGlobalFunction.
                let ok = match existing {
                    Some((true, ..)) => true,
                    Some((false, accessor, writable, enumerable)) => {
                        !accessor && writable && enumerable
                    }
                    None => extensible,
                };
                if !ok {
                    return Err(self.make_error(
                        "TypeError",
                        format!("cannot declare global function '{name}'"),
                    ));
                }
            } else if existing.is_none() && !extensible {
                // CanDeclareGlobalVar.
                return Err(self.make_error(
                    "TypeError",
                    format!("cannot declare global variable '{name}'"),
                ));
            }
        }
        let new_vars: Vec<String> = probe.borrow().vars.keys().map(|k| k.to_string()).collect();
        self.global_var_names.extend(new_vars.iter().cloned());
        self.hoist(body, &self.global_env.clone(), &[]);
        // The global Environment Record is object-backed: this script's `var`/`function` bindings
        // (which `hoist` just placed in `global_env`) become properties of the global object, so
        // they are visible as `globalThis.<name>` and writes stay in sync. Only the probe-computed
        // names move — lexical bindings from earlier scripts stay in the environment.
        for name in new_vars {
            let Some(binding) = self.global_env.borrow_mut().vars.remove(&name) else {
                continue;
            };
            let existing = self
                .global
                .borrow()
                .props
                .get(name.as_str())
                .map(|p| (p.writable(), p.configurable()));
            let is_func = !matches!(binding.value, Value::Undefined);
            match existing {
                None => {
                    self.global.borrow_mut().props.insert(
                        name.as_str(),
                        Property::data(binding.value, true, true, false),
                    );
                }
                // CreateGlobalFunctionBinding: a configurable property is fully redefined; a
                // non-configurable one (already validated writable) just takes the new value.
                Some((_, true)) if is_func => {
                    self.global.borrow_mut().props.insert(
                        name.as_str(),
                        Property::data(binding.value, true, true, false),
                    );
                }
                Some((true, _)) if is_func => {
                    if let Some(p) = self.global.borrow_mut().props.get_mut(&name) {
                        p.set_value(binding.value);
                    }
                }
                _ => {}
            }
        }
        // Top-level `let`/`const` are pre-declared in their temporal dead zone.
        self.declare_block_lexicals(body, &self.global_env.clone(), false);
        let env = self.global_env.clone();
        if let Some(code) = entry {
            return code(self, &env, body).map_err(abrupt_value);
        }
        let last_expr = matches!(
            self.tier,
            crate::bytecode::Tier::Bytecode | crate::bytecode::Tier::Jit
        )
        .then(|| body.iter().rposition(|s| matches!(s, Stmt::Expr(_))))
        .flatten();
        let mut last = Value::Undefined;
        for (index, stmt) in body.iter().enumerate() {
            let outcome = if last_expr.is_some_and(|pos| pos > index) {
                let loc = matches!(
                    stmt,
                    Stmt::For { .. } | Stmt::While { .. } | Stmt::DoWhile { .. }
                )
                .then(|| {
                    locations
                        .and_then(|l| l.offsets.get(index).map(|&off| (l.file.clone(), off)))
                })
                .flatten();
                self.try_run_top_loop(stmt, &env, loc)
                    .unwrap_or_else(|| self.exec_stmt(stmt, &env))
            } else {
                self.exec_stmt(stmt, &env)
            };
            match outcome {
                Ok(v) => {
                    if !matches!(v, Value::Empty) {
                        last = v;
                    }
                }
                Err(Abrupt::Throw(v)) => {
                    if let Some(locations) = locations {
                        self.add_file_frame(&v, locations, index, false);
                    }
                    return Err(v);
                }
                Err(Abrupt::Terminate) if self.execution_cancelled() => {
                    return Err(Value::Undefined)
                }
                Err(_) => return Ok(last), // stray break/continue/return at top level: stop
            }
        }
        Ok(last)
    }

    pub(crate) fn try_run_top_loop(
        &mut self,
        stmt: &Stmt,
        env: &Env,
        location: Option<(Rc<crate::diagnostics::SourceFile>, u32)>,
    ) -> Option<Result<Value, Abrupt>> {
        use crate::ast::{ArrayElem, ArrayPatElem, DeclKind, ForInit, Pattern, PropDef, PropKey};
        fn pat_safe(pat: &Pattern) -> bool {
            match pat {
                Pattern::Ident(name) => name != "arguments",
                Pattern::Array(elems) => elems.iter().all(|el| match el {
                    ArrayPatElem::Hole => true,
                    ArrayPatElem::Elem { pattern, default } => {
                        pat_safe(pattern) && default.as_ref().is_none_or(expr_safe)
                    }
                    ArrayPatElem::Rest(pattern) => pat_safe(pattern),
                }),
                Pattern::Object(obj) => {
                    obj.rest.as_deref() != Some("arguments")
                        && obj.props.iter().all(|p| {
                            let key_ok = match &p.key {
                                PropKey::Computed(k) => expr_safe(k),
                                _ => true,
                            };
                            key_ok && pat_safe(&p.value) && p.default.as_ref().is_none_or(expr_safe)
                        })
                }
                Pattern::Member(e) => expr_safe(e),
            }
        }
        fn expr_safe(e: &Expr) -> bool {
            match e {
                Expr::Paren(x) | Expr::ToStr(x) | Expr::OptionalChain(x) => expr_safe(x),
                Expr::Ident(name) => name.as_ref() != "arguments",
                Expr::Num(_)
                | Expr::BigInt(_)
                | Expr::Str(_)
                | Expr::Bool(_)
                | Expr::Null
                | Expr::Undefined
                | Expr::Regex { .. } => true,
                Expr::This
                | Expr::Super
                | Expr::Yield { .. }
                | Expr::Await(_)
                | Expr::Func(_)
                | Expr::Class(_)
                | Expr::ImportCall { .. }
                | Expr::ImportMeta
                | Expr::NewTarget
                | Expr::PrivateIn { .. } => false,
                Expr::Unary { arg, .. } | Expr::Update { arg, .. } => expr_safe(arg),
                Expr::Binary { left, right, .. } | Expr::Logical { left, right, .. } => {
                    expr_safe(left) && expr_safe(right)
                }
                Expr::Assign { target, value, .. } => expr_safe(target) && expr_safe(value),
                Expr::Cond { test, cons, alt } => {
                    expr_safe(test) && expr_safe(cons) && expr_safe(alt)
                }
                Expr::Array(elems) => elems.iter().all(|el| match el {
                    ArrayElem::Item(x) | ArrayElem::Spread(x) => expr_safe(x),
                    ArrayElem::Hole => true,
                }),
                Expr::Object(props) => props.iter().all(|p| match p {
                    PropDef::KeyValue { key, value } => {
                        let k_ok = match key {
                            PropKey::Computed(k) => expr_safe(k),
                            _ => true,
                        };
                        k_ok && expr_safe(value)
                    }
                    PropDef::Spread(x) | PropDef::Proto(x) => expr_safe(x),
                    PropDef::Cover { .. }
                    | PropDef::Method { .. }
                    | PropDef::Getter { .. }
                    | PropDef::Setter { .. } => false,
                }),
                Expr::Call { callee, args, .. } => {
                    if matches!(callee.as_ref(), Expr::Ident(name) if name.as_ref() == "eval") {
                        return false;
                    }
                    expr_safe(callee)
                        && args.iter().all(|el| match el {
                            ArrayElem::Item(x) | ArrayElem::Spread(x) => expr_safe(x),
                            ArrayElem::Hole => true,
                        })
                }
                Expr::New { callee, args } => {
                    expr_safe(callee)
                        && args.iter().all(|el| match el {
                            ArrayElem::Item(x) | ArrayElem::Spread(x) => expr_safe(x),
                            ArrayElem::Hole => true,
                        })
                }
                Expr::Member { obj, .. } => expr_safe(obj),
                Expr::Index { obj, index, .. } => expr_safe(obj) && expr_safe(index),
                Expr::Seq(es) => es.iter().all(expr_safe),
                Expr::TaggedTemplate { tag, parts } => {
                    expr_safe(tag) && parts.subs.iter().all(expr_safe)
                }
            }
        }
        fn stmt_safe(s: &Stmt) -> bool {
            match s {
                Stmt::Expr(e) | Stmt::Throw(e) => expr_safe(e),
                Stmt::VarDecl { kind, decls } => {
                    !matches!(kind, DeclKind::Var)
                        && decls
                            .iter()
                            .all(|(p, init)| pat_safe(p) && init.as_ref().is_none_or(expr_safe))
                }
                Stmt::If { test, cons, alt } => {
                    expr_safe(test) && stmt_safe(cons) && alt.as_deref().is_none_or(stmt_safe)
                }
                Stmt::Block(b) => b.statements.iter().all(stmt_safe),
                Stmt::While { test, body } | Stmt::DoWhile { body, test } => {
                    expr_safe(test) && stmt_safe(body)
                }
                Stmt::For {
                    init,
                    test,
                    update,
                    body,
                } => {
                    let init_ok = match init.as_deref() {
                        None => true,
                        Some(ForInit::Expr(e)) => expr_safe(e),
                        Some(ForInit::VarDecl { kind, decls }) => {
                            !matches!(kind, DeclKind::Var)
                                && decls
                                    .iter()
                                    .all(|(p, v)| pat_safe(p) && v.as_ref().is_none_or(expr_safe))
                        }
                    };
                    init_ok
                        && test.as_deref().is_none_or(expr_safe)
                        && update.as_deref().is_none_or(expr_safe)
                        && stmt_safe(body)
                }
                Stmt::Break(None) | Stmt::Continue(None) | Stmt::Empty | Stmt::Debugger => true,
                Stmt::Switch { disc, cases } => {
                    expr_safe(disc)
                        && cases.iter().all(|c| {
                            c.test.as_ref().is_none_or(expr_safe)
                                && c.body.iter().all(stmt_safe)
                        })
                }
                Stmt::Try {
                    block,
                    handler,
                    finalizer,
                } => {
                    block.statements.iter().all(stmt_safe)
                        && handler.as_deref().is_none_or(|(pat, b)| {
                            pat.as_ref().is_none_or(pat_safe)
                                && b.statements.iter().all(stmt_safe)
                        })
                        && finalizer
                            .as_ref()
                            .is_none_or(|b| b.statements.iter().all(stmt_safe))
                }
                _ => false,
            }
        }
        if !matches!(
            stmt,
            Stmt::For { .. } | Stmt::While { .. } | Stmt::DoWhile { .. }
        ) || !stmt_safe(stmt)
        {
            return None;
        }
        let mut fn_body = crate::ast::FunctionBody::from(vec![stmt.clone()]);
        fn_body.locations = location.map(|(file, offset)| {
            Rc::new(crate::diagnostics::Locations {
                file,
                offsets: vec![offset],
            })
        });
        let func = Rc::new(Function {
            name: None,
            params: Vec::new(),
            body: fn_body,
            is_arrow: false,
            is_strict: self.strict,
            expr_body: false,
            is_generator: false,
            is_async: false,
            is_method: false,
            is_fn_expr: false,
            source: None,
            scan: std::cell::Cell::new(0),
            hoist: std::cell::OnceCell::new(),
            calls: std::cell::Cell::new(1),
            code: std::cell::OnceCell::new(),
            code2: std::cell::OnceCell::new(),
            fn_maps: std::cell::OnceCell::new(),
        });
        let chunk = crate::bytecode::compile(&func)?;
        let this_val = Value::Obj(self.global.clone());
        Some(self.run_compiled_chunk(&func, &chunk, env, this_val, &[], false))
    }

    /// Hoist `var` and function declarations into `scope`. `let`/`const` get TDZ bindings created
    /// at block entry instead (see [`Self::exec_block`]). `param_blocked` carries the formal
    /// parameter names for *function code* — per B.3.3.1 they block the Annex B var-promotion of
    /// same-named block functions (eval and global code pass none; B.3.3.2/3 have no such clause).
    pub(crate) fn hoist(&mut self, stmts: &[Stmt], scope: &Env, param_blocked: &[String]) {
        let ops = collect_hoist_ops(stmts, self.strict, param_blocked);
        self.apply_hoist_ops(&ops, scope);
    }

    /// [`Self::hoist`] for a function body, with the hoisting plan cached on the [`Function`]
    /// (the body and parameter names never change, so the plan is computed once per function).
    pub(crate) fn hoist_fn_body(&mut self, func: &Rc<Function>, scope: &Env) {
        let strict = self.strict;
        let make_plan = || {
            // Annex B tests the bound names of the formals, not the implicit arguments binding.
            let blocked = if strict {
                Vec::new()
            } else {
                param_bound_names(&func.params)
            };
            collect_hoist_ops(&func.body, strict, &blocked)
        };
        let cached = func.hoist.get_or_init(|| (strict, Rc::new(make_plan())));
        if cached.0 == strict {
            let ops = cached.1.clone();
            self.apply_fn_hoist_ops(&ops, scope);
        } else {
            // Strictness differs from the cached computation (shouldn't happen — a function's
            // strictness is fixed at parse) — fall back to an uncached walk.
            let ops = make_plan();
            self.apply_fn_hoist_ops(&ops, scope);
        }
    }

    /// Replay a hoisting plan against `scope` (see [`HoistOp`] for the op semantics).
    pub(crate) fn apply_hoist_ops(&mut self, ops: &[HoistOp], scope: &Env) {
        for op in ops {
            self.apply_hoist_op(op, scope, false);
        }
    }

    fn apply_fn_hoist_ops(&mut self, ops: &[HoistOp], scope: &Env) {
        for op in ops {
            self.apply_hoist_op(op, scope, true);
        }
    }

    fn apply_hoist_op(&mut self, op: &HoistOp, scope: &Env, in_function: bool) {
        match op {
            HoistOp::Var(name) => {
                if !scope.borrow().vars.contains_key(name.as_str()) {
                    scope
                        .borrow_mut()
                        .vars
                        .insert(name.clone(), undef_var_binding());
                }
            }
            HoistOp::Fn(name, func) => {
                let f = self.make_function(func.clone(), scope.clone());
                if name == "*default*" {
                    self.set_fn_name(&f, "default");
                }
                scope.borrow_mut().vars.insert(
                    name.clone(),
                    Binding {
                        value: f,
                        mutable: true,
                        strict_immutable: false,
                        lexical: false,
                        initialized: true,
                        import_ref: None,
                        deletable: false,
                    },
                );
            }
            HoistOp::AnnexB(name, func) => {
                // FunctionDeclarationInstantiation excludes `arguments` from var creation,
                // but the declaration still assigns the function when execution reaches it.
                if !(in_function && name == "arguments")
                    && !scope.borrow().vars.contains_key(name.as_str())
                {
                    scope
                        .borrow_mut()
                        .vars
                        .insert(name.clone(), undef_var_binding());
                }
                self.annexb_fn_sync
                    .insert(Rc::as_ptr(func) as usize, func.clone());
            }
        }
    }
}

/// The slice of a [`Property`] a prototype-chain read needs — cloned out instead of the whole
/// Property so hot data reads pay for one Rc bump, not three.
struct PropRead {
    accessor: bool,
    get: Option<Value>,
    value: Value,
}

/// The undefined, mutable, function-scoped binding hoisting creates for a `var` name.
fn undef_var_binding() -> Binding {
    Binding {
        value: Value::Undefined,
        mutable: true,
        strict_immutable: false,
        lexical: false,
        initialized: true,
        import_ref: None,
        deletable: false,
    }
}

/// Build the hoisting plan for a statement list: `var` names in traversal order, then function
/// declarations in source order, then (sloppy mode) Annex B block-function promotions. Pure — the
/// plan for a function body is cached on its [`Function`] and replayed each call.
pub(crate) fn collect_hoist_ops(
    stmts: &[Stmt],
    strict: bool,
    param_blocked: &[String],
) -> Vec<HoistOp> {
    let mut out = Vec::new();
    for stmt in stmts {
        collect_hoist_stmt(stmt, &mut out);
    }
    // Function declarations are also initialised eagerly (in source order, after var names). An
    // anonymous `export default function(){}` is a HoistableDeclaration too, bound to
    // `*default*`. Annex B: labels over a top-level function declaration are transparent.
    for stmt in stmts {
        let mut inner = unwrap_export(stmt);
        while let (false, Stmt::Labeled { body, .. }) = (strict, inner) {
            inner = body;
        }
        if let Stmt::FuncDecl(func) = inner {
            let name = match &func.name {
                Some(n) => n.clone(),
                None if matches!(stmt, Stmt::ExportDefault(_)) => "*default*".to_string(),
                None => continue,
            };
            out.push(HoistOp::Fn(name, func.clone()));
        }
    }
    // Annex B.3.3: in sloppy mode, a function declared inside a block (or an if/label
    // substatement position) also gets a `var`-style binding in the enclosing function/global
    // scope — initialized to undefined, synced with the block binding when the declaration is
    // evaluated — unless a lexical declaration between here and the block makes the equivalent
    // `var` an early error.
    if !strict {
        let mut blocked: Vec<String> = block_lexical_names(stmts);
        blocked.extend(param_blocked.iter().cloned());
        for stmt in stmts {
            collect_annexb_funcs(stmt, false, &mut blocked, &mut out);
        }
    }
    out
}

/// Hoist `var` declarations from one statement (function declarations and Annex B promotions are
/// collected by the later phases). Loop heads declare ordinary vars. Their initializers and
/// iteration assignments run only when control reaches the loop.
fn collect_hoist_stmt(stmt: &Stmt, out: &mut Vec<HoistOp>) {
    match stmt {
        Stmt::ExportDecl(inner) | Stmt::ExportDefault(inner) => collect_hoist_stmt(inner, out),
        Stmt::VarDecl {
            kind: DeclKind::Var,
            decls,
        } => {
            for (pat, _) in decls {
                let mut names = Vec::new();
                pattern_idents(pat, &mut names);
                out.extend(names.into_iter().map(HoistOp::Var));
            }
        }
        Stmt::If { cons, alt, .. } => {
            collect_hoist_stmt(cons, out);
            if let Some(a) = alt {
                collect_hoist_stmt(a, out);
            }
        }
        Stmt::Block(body) => {
            for s in body {
                collect_hoist_stmt(s, out);
            }
        }
        Stmt::While { body, .. }
        | Stmt::DoWhile { body, .. }
        | Stmt::Labeled { body, .. }
        | Stmt::With { body, .. } => collect_hoist_stmt(body, out),
        Stmt::For { init, body, .. } => {
            if let Some(init) = init {
                if let ForInit::VarDecl {
                    kind: DeclKind::Var,
                    decls,
                } = init.as_ref()
                {
                    for (pat, _) in decls {
                        let mut names = Vec::new();
                        pattern_idents(pat, &mut names);
                        out.extend(names.into_iter().map(HoistOp::Var));
                    }
                }
            }
            collect_hoist_stmt(body, out);
        }
        Stmt::ForInOf {
            decl: Some(DeclKind::Var),
            left,
            body,
            ..
        } => {
            let mut names = Vec::new();
            pattern_idents(left, &mut names);
            out.extend(names.into_iter().map(HoistOp::Var));
            collect_hoist_stmt(body, out);
        }
        Stmt::ForInOf { body, .. } => collect_hoist_stmt(body, out),
        // A switch is a single block scope, but `var`s in its case bodies still hoist to the
        // enclosing function/script (only lexical bindings are switch-block-scoped).
        Stmt::Switch { cases, .. } => {
            for case in cases {
                for s in &case.body {
                    collect_hoist_stmt(s, out);
                }
            }
        }
        Stmt::Try {
            block,
            handler,
            finalizer,
        } => {
            for s in block {
                collect_hoist_stmt(s, out);
            }
            if let Some((_, h)) = handler.as_deref() {
                for s in h {
                    collect_hoist_stmt(s, out);
                }
            }
            if let Some(f) = finalizer {
                for s in f {
                    collect_hoist_stmt(s, out);
                }
            }
        }
        _ => {}
    }
}

/// Annex B.3.3 collection (sloppy mode): a *plain* function declaration in a block/if/label
/// substatement position promotes to a var binding unless a lexical name in between blocks it.
fn collect_annexb_funcs(
    stmt: &Stmt,
    in_block: bool,
    blocked: &mut Vec<String>,
    out: &mut Vec<HoistOp>,
) {
    match stmt {
        Stmt::FuncDecl(func) if in_block => {
            // Annex B.3.3 promotes only *plain* function declarations; a block-scoped
            // generator or async function stays lexical.
            if func.is_generator || func.is_async {
                return;
            }
            if let Some(name) = &func.name {
                // Skip entirely if an intervening lexical declaration with the same name
                // would make the equivalent `var` an early error.
                if blocked.iter().any(|b| b == name) {
                    return;
                }
                out.push(HoistOp::AnnexB(name.clone(), func.clone()));
            }
        }
        Stmt::Block(body) => {
            collect_annexb_block_stmts(body, blocked, out);
        }
        Stmt::If { cons, alt, .. } => {
            collect_annexb_funcs(cons, true, blocked, out);
            if let Some(a) = alt {
                collect_annexb_funcs(a, true, blocked, out);
            }
        }
        Stmt::While { body, .. } | Stmt::DoWhile { body, .. } => {
            collect_annexb_funcs(body, true, blocked, out)
        }
        // A `for` head's lexical bindings shadow the body: an equivalent `var` inside would
        // be an early error, so same-named block functions there are skipped.
        Stmt::For { init, body, .. } => {
            let mut added = Vec::new();
            if let Some(init) = init {
                if let ForInit::VarDecl { kind, decls } = init.as_ref() {
                    if !matches!(kind, DeclKind::Var) {
                        for (pat, _) in decls {
                            pattern_idents(pat, &mut added);
                        }
                    }
                }
            }
            let pushed = push_blocked(blocked, added);
            collect_annexb_funcs(body, true, blocked, out);
            blocked.truncate(blocked.len() - pushed);
        }
        Stmt::ForInOf {
            decl, left, body, ..
        } => {
            let mut added = Vec::new();
            if decl.is_some_and(|k| !matches!(k, DeclKind::Var)) {
                pattern_idents(left, &mut added);
            }
            let pushed = push_blocked(blocked, added);
            collect_annexb_funcs(body, true, blocked, out);
            blocked.truncate(blocked.len() - pushed);
        }
        Stmt::Labeled { body, .. } | Stmt::With { body, .. } => {
            collect_annexb_funcs(body, true, blocked, out)
        }
        Stmt::Switch { cases, .. } => {
            // The switch block's lexicals and direct function declarations are shared across all
            // cases: direct function declarations hoist first, then block same-named nested ones.
            let mut added = Vec::new();
            for c in cases {
                added.extend(block_lexical_names(&c.body));
            }
            let pushed = push_blocked(blocked, added);
            for c in cases {
                for s in &c.body {
                    if matches!(s, Stmt::FuncDecl(_)) {
                        collect_annexb_funcs(s, true, blocked, out);
                    }
                }
            }
            let fn_names: Vec<String> = cases
                .iter()
                .flat_map(|c| c.body.iter())
                .filter_map(|s| match s {
                    Stmt::FuncDecl(f) => f.name.clone(),
                    _ => None,
                })
                .collect();
            let pushed_fns = push_blocked(blocked, fn_names);
            for c in cases {
                for s in &c.body {
                    if !matches!(s, Stmt::FuncDecl(_)) {
                        collect_annexb_funcs(s, true, blocked, out);
                    }
                }
            }
            blocked.truncate(blocked.len() - pushed_fns);
            blocked.truncate(blocked.len() - pushed);
        }
        Stmt::Try {
            block,
            handler,
            finalizer,
        } => {
            collect_annexb_block_stmts(block, blocked, out);
            if let Some((param, h)) = handler.as_deref() {
                // A destructuring catch parameter blocks same-named function hoisting out of
                // the handler; a simple `catch (f)` does not (the B.3.5 legacy var exemption).
                let mut extra = Vec::new();
                if let Some(pat) = param {
                    if !matches!(pat, Pattern::Ident(_)) {
                        pattern_idents(pat, &mut extra);
                    }
                }
                let pushed_param = push_blocked(blocked, extra);
                collect_annexb_block_stmts(h, blocked, out);
                blocked.truncate(blocked.len() - pushed_param);
            }
            if let Some(f) = finalizer {
                collect_annexb_block_stmts(f, blocked, out);
            }
        }
        _ => {}
    }
}

fn collect_annexb_block_stmts(body: &[Stmt], blocked: &mut Vec<String>, out: &mut Vec<HoistOp>) {
    let added = block_lexical_names(body);
    let pushed = push_blocked(blocked, added);
    // The block's DIRECT function declarations hoist first (their own/sibling names
    // don't block them)...
    for s in body {
        if matches!(s, Stmt::FuncDecl(_)) {
            collect_annexb_funcs(s, true, blocked, out);
        }
    }
    // ...then nested statements see those names as lexical (a same-named function in
    // an inner block would clash when var-hoisted through this one).
    let fn_names: Vec<String> = body
        .iter()
        .filter_map(|s| match s {
            Stmt::FuncDecl(f) => f.name.clone(),
            _ => None,
        })
        .collect();
    let pushed_fns = push_blocked(blocked, fn_names);
    for s in body {
        if !matches!(s, Stmt::FuncDecl(_)) {
            collect_annexb_funcs(s, true, blocked, out);
        }
    }
    blocked.truncate(blocked.len() - pushed_fns);
    blocked.truncate(blocked.len() - pushed);
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Undefined | Value::Empty => "undefined",
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Num(_) => "number",
        Value::BigInt(_) => "bigint",
        Value::Str(_) => "string",
        Value::Sym(_) => "symbol",
        Value::Obj(_) => "object",
    }
}

impl Default for Interp {
    fn default() -> Self {
        Self::new()
    }
}

#[test]
fn small_counted_loops_get_one_cold_call() {
    let mut engine = crate::Engine::new();
    engine.set_tier(crate::bytecode::Tier::Bytecode);
    engine.set_tier_threshold(8);
    engine
        .eval(
            r#"
        function short() { let s=0; for (let j=1;j<4;j++) s+=j; return s; }
        function dynamic(n) { for (let j=0;j<n;j++) {} }
        function nested(n) { for (let j=0;j<2;j++) for (let k=0;k<n;k++) {} }
        function long() { for (let j=0;j<100;j++) {} }
        dynamic(1); nested(1); long(); short();
    "#,
            false,
        )
        .unwrap();
    let compiled = |e: &crate::Engine, name: &str| {
        let value = e.interp.global.borrow().props.get(name).unwrap().value();
        let object = value.as_obj().unwrap().borrow();
        let Callable::User(u) = &object.call else {
            panic!()
        };
        u.func.code.get().is_some()
    };
    assert!(!compiled(&engine, "short"));
    for name in ["dynamic", "nested", "long"] {
        assert!(compiled(&engine, name), "{name}");
    }
    assert!(matches!(engine.eval("short()",false).unwrap(), crate::Completion::Value(v) if v=="6"));
    assert!(compiled(&engine, "short"));
}

#[cfg(test)]
mod gc_tests {
    use super::*;

    #[test]
    fn realm_snapshots_share_prototype_tables_until_a_write() {
        let mut engine = crate::Engine::new();
        let i = &mut engine.interp;
        let child = i.create_realm();
        let saved = i.snapshot_realm();
        let copy = saved.snapshot_clone();
        assert!(Rc::ptr_eq(&i.extra_protos.0, &copy.extra_protos.0));
        assert!(Rc::ptr_eq(&i.error_protos.0, &copy.error_protos.0));
        let main_error = i.error_protos["Error"].clone();
        let main_promise = i.extra_protos["Promise"].clone();
        let other = i.eval_in_realm(&child, "Error.prototype").ok().unwrap();
        assert!(!Rc::ptr_eq(&main_error, other.as_obj().unwrap()));
        assert!(Rc::ptr_eq(&i.extra_protos.0, &saved.extra_protos.0));
        assert!(Rc::ptr_eq(&i.error_protos.0, &saved.error_protos.0));

        i.extra_protos.remove("Promise");
        i.error_protos.remove("Error");
        assert!(!i.extra_protos.contains_key("Promise"));
        assert!(!i.error_protos.contains_key("Error"));
        i.restore_realm(&saved);
        assert!(Rc::ptr_eq(&i.extra_protos["Promise"], &main_promise));
        assert!(Rc::ptr_eq(&i.error_protos["Error"], &main_error));
    }

    #[test]
    fn host_resources_follow_explicit_globals_types_and_replacement() {
        let mut engine = crate::Engine::new();
        let i = &mut engine.interp;
        let main = i.global_this();
        let child = i.create_realm();
        let original = Rc::new(1u32);
        let weak = Rc::downgrade(&original);
        i.set_realm_resource_for_host(&main, original);
        assert_eq!(i.realm_resource_for_host::<u32>(&main).as_deref(), Some(&1));
        assert!(i.realm_resource_for_host::<u32>(&child).is_none());
        assert!(i.realm_resource_for_host::<i32>(&main).is_none());
        assert!(i.realm_resource_for_host::<u32>(&Value::Null).is_none());
        i.set_realm_resource_for_host(&main, Rc::new(2u32));
        assert!(weak.upgrade().is_none());
        i.set_realm_resource_for_host(&main, Rc::new(3i32));
        i.set_realm_resource_for_host(&child, Rc::new(4u32));

        fn reader(i: &Interp) -> Value {
            i.new_native_fn(
                "read",
                0,
                Rc::new(|i, _, args| {
                    let active = i.global_this();
                    let global = args.first().unwrap_or(&active);
                    let value = i.realm_resource_for_host::<u32>(global).unwrap();
                    Ok(Value::Num(*value as f64))
                }),
            )
        }
        let parent = i.snapshot_realm();
        let parent_reader = reader(i);
        let realm = i.realms[&i.object_addr(&child).unwrap()].snapshot_clone();
        i.restore_realm(&realm);
        assert!(i.member_set(&child, "read", reader(i)).is_ok());
        assert!(i.member_set(&child, "parentRead", parent_reader).is_ok());
        assert!(i.member_set(&child, "parentGlobal", main.clone()).is_ok());
        i.restore_realm(&parent);
        let result = i.eval_in_realm(
            &child,
            "1000*read() + 100*parentRead() + 10*read(parentGlobal) + read()",
        );
        assert!(matches!(result, Ok(Value::Num(4224.0))));
        assert_eq!(
            i.realm_resource_for_host::<u32>(&i.global_this())
                .as_deref(),
            Some(&2)
        );
        assert_eq!(i.realm_resource_for_host::<i32>(&main).as_deref(), Some(&3));
        assert_eq!(
            i.realm_resource_for_host::<u32>(&child).as_deref(),
            Some(&4)
        );
    }

    #[test]
    fn retired_realms_trace_only_reachable_anchors() {
        let mut engine = crate::Engine::new();
        let i = &mut engine.interp;
        let first = i.create_realm();
        let second = i.create_realm();
        let keep = Rc::new(1);
        let release = Rc::new(2);
        let retained = Rc::downgrade(&keep);
        let discarded = Rc::downgrade(&release);
        i.set_realm_resource_for_host(&first, keep);
        i.set_realm_resource_for_host(&second, release);
        // An ordinary object reaches its realm through Object.prototype.
        let escaped = i.eval_in_realm(&first, "({ answer: 42 })").ok().unwrap();
        i.retire_realm_for_host(&first);
        i.retire_realm_for_host(&second);
        drop((first, second));
        i.gc_collect();
        assert!(retained.upgrade().is_some());
        assert!(discarded.upgrade().is_none());
        drop(escaped);
        i.gc_collect();
        assert!(retained.upgrade().is_none());
    }

    #[test]
    fn shared_host_anchor_keeps_both_retired_realms_alive() {
        let mut engine = crate::Engine::new();
        let i = &mut engine.interp;
        let anchor = Value::Obj(i.new_object());
        let mut resources = Vec::new();
        for n in 0..2 {
            let child = i.create_realm();
            let resource = Rc::new(n);
            resources.push(Rc::downgrade(&resource));
            i.set_realm_resource_for_host(&child, resource);
            i.set_realm_value_for_host(&child, "shared", anchor.clone());
            i.retire_realm_for_host(&child);
        }
        i.gc_collect();
        assert!(resources.iter().all(|weak| weak.upgrade().is_some()));
        drop(anchor);
        i.gc_collect();
        assert!(resources.iter().all(|weak| weak.upgrade().is_none()));
    }

    #[test]
    fn escaped_function_retains_retired_realm_until_release() {
        let mut engine = crate::Engine::new();
        let i = &mut engine.interp;
        let child = i.create_realm();
        let resource = Rc::new(42);
        let weak = Rc::downgrade(&resource);
        i.set_realm_resource_for_host(&child, resource);
        let escaped = i
            .eval_in_realm(&child, "(function() { return 42; })")
            .ok()
            .unwrap();
        i.retire_realm_for_host(&child);
        assert_eq!(
            i.realm_resource_for_host::<i32>(&child).as_deref(),
            Some(&42)
        );
        drop(child);
        i.gc_collect();
        assert!(weak.upgrade().is_some());
        drop(escaped);
        i.gc_collect();
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn realm_module_failures_do_not_poison_other_realms() {
        let mut engine = crate::Engine::new();
        engine.set_module_loader(|spec, _| match spec {
            "broken" => Some(("broken".into(), "export const =".into())),
            "cycle" => Some(("cycle".into(), "import 'entry'".into())),
            "entry" => Some(("entry".into(), "import 'cycle'; import 'broken'".into())),
            _ => None,
        });
        let i = &mut engine.interp;
        let child = i.create_realm();
        let parent = i.snapshot_realm();
        assert!(i
            .eval_module_for_host("import 'cycle'; import 'broken'", "entry")
            .is_err());
        assert!(i.eval_module_for_host("import 'entry'", "cycle").is_err());
        let realm = i.realms[&i.object_addr(&child).unwrap()].snapshot_clone();
        i.restore_realm(&realm);
        assert!(i
            .eval_module_for_host("export const answer = 42", "entry")
            .is_ok());
        i.restore_realm(&parent);
        assert!(i
            .eval_module_for_host("export const answer = 42", "entry")
            .is_err());
    }

    #[test]
    fn completed_activations_retry_private_callbacks_without_retaining_results() {
        let mut engine = crate::Engine::new();
        // Arrows have no prototype.constructor back edge. Ordinary functions
        // may acquire that extra owner eagerly, depending on the target.
        let parsed = crate::parser::parse_script("() => {}", false)
            .unwrap_or_else(|e| panic!("{}", e.message));
        let Stmt::Expr(Expr::Func(func)) = &parsed[0] else {
            unreachable!()
        };
        let mut make = || {
            let scope = new_var_scope(None);
            let local = engine.interp.make_function(func.clone(), scope.clone());
            let callback = engine.interp.make_function(func.clone(), scope.clone());
            let holder = Object::new(None);
            holder
                .borrow_mut()
                .props
                .insert("read", Property::plain(callback));
            for (name, value) in [("local", local), ("holder", Value::Obj(holder.clone()))] {
                scope
                    .borrow_mut()
                    .vars
                    .insert(name, Binding::data(value, true, true));
            }
            let weak = Rc::downgrade(&scope);
            engine.interp.finish_activation(&scope);
            (weak, holder)
        };
        let (dead, transient) = make();
        let (live, escaped) = make();
        drop(transient);
        assert!(dead.upgrade().is_some());
        for _ in 0..128 {
            drop(make());
        }
        assert!(dead.upgrade().is_none());
        let scope = live.upgrade().expect("escaped callback");
        assert!(scope.borrow().vars.contains_key("local"));
        drop(escaped);
        drop(scope);
        engine.interp.gc_collect();
        assert!(live.upgrade().is_none());
        assert!(engine.interp.gc_scratch.pending_activations.is_empty());
    }

    #[test]
    fn scope_registration_reclaims_dead_suffix_and_preserves_escaping_scopes() {
        let root = new_scope(None);
        let initial = scope_registry_len();
        let transient = new_scope(Some(root.clone()));
        let escaped = new_scope(Some(root.clone()));
        drop(transient);

        for _ in 0..100 {
            let parent = new_scope(Some(root.clone()));
            let _child = new_scope(Some(parent));
        }
        let next = new_scope(Some(root.clone()));
        // The dead entry before the escaping scope remains for the full sweep.
        assert_eq!(scope_registry_len(), initial + 3);
        let mut live = Vec::new();
        scope_snapshot_into(&mut live);
        for scope in [&root, &escaped, &next] {
            assert_eq!(live.iter().filter(|e| Rc::ptr_eq(e, scope)).count(), 1);
        }
    }

    #[test]
    fn repeated_collection_reuses_scratch_without_changing_lifetimes() {
        let mut engine = crate::Engine::new();
        engine.set_tier(crate::bytecode::Tier::Jit);
        engine.set_tier_threshold(0);
        engine
            .eval(
                "var kept={}; kept.self=kept; var doomed={}; doomed.self=doomed;",
                false,
            )
            .unwrap();

        let doomed = engine
            .interp
            .global
            .borrow()
            .props
            .get("doomed")
            .and_then(|property| match property.value() {
                Value::Obj(object) => Some(Rc::downgrade(&object)),
                _ => None,
            })
            .expect("test object binding");
        engine.eval("doomed=null;", false).unwrap();

        engine.interp.gc_collect();
        assert!(doomed.upgrade().is_none(), "unreachable cycle was retained");
        let capacities = (
            engine.interp.gc_scratch.live.capacity(),
            engine.interp.gc_scratch.scopes.capacity(),
            engine.interp.gc_scratch.sidx.capacity(),
        );
        assert!(capacities.0 > 0 && capacities.1 > 0 && capacities.2 > 0);

        engine.interp.gc_collect();
        assert_eq!(
            capacities,
            (
                engine.interp.gc_scratch.live.capacity(),
                engine.interp.gc_scratch.scopes.capacity(),
                engine.interp.gc_scratch.sidx.capacity(),
            )
        );
        assert!(matches!(
            engine.eval("kept.self === kept", false).unwrap(),
            crate::Completion::Value(result) if result == "true"
        ));
    }
    fn empty_property_cache(
    ) -> [std::cell::Cell<crate::bytecode::IcState>; crate::bytecode::PROP_IC_WAYS] {
        std::array::from_fn(|_| std::cell::Cell::new(crate::bytecode::IcState::EMPTY))
    }

    #[test]
    fn stub_cache_retains_name_storage_for_reads_and_absence() {
        for initial_present in [true, false] {
            let engine = crate::Engine::new();
            let object = Object::new(None);
            if initial_present {
                object
                    .borrow_mut()
                    .props
                    .insert("first", Property::plain(Value::Num(1.0)));
            }
            object
                .borrow_mut()
                .props
                .insert("FIRST", Property::plain(Value::Num(2.0)));
            let name: Rc<str> = Rc::from("first");
            let first = empty_property_cache();
            engine.interp.try_ic_get(&object, &name, &first[0]).unwrap();
            assert_eq!(Rc::strong_count(&name), 2);
            let name: Rc<str> = Rc::from("FIRST");
            let second = empty_property_cache();
            assert!(
                matches!(
                    engine.interp.try_ic_get(&object, &name, &second[0]),
                    Some(Value::Num(2.0))
                ),
                "stale name reused a read/absence cache"
            );
        }
    }

    #[test]
    fn stub_cache_retains_name_storage_for_writes() {
        let mut engine = crate::Engine::new();
        let object = Object::new(None);
        object
            .borrow_mut()
            .props
            .insert("first", Property::plain(Value::Num(1.0)));
        object
            .borrow_mut()
            .props
            .insert("FIRST", Property::plain(Value::Num(2.0)));
        let name: Rc<str> = Rc::from("first");
        let first = empty_property_cache();
        assert!(engine.interp.try_ic_set(
            &object,
            &name,
            &mut Value::Num(3.0),
            &first[0],
            &mut None
        ));
        assert_eq!(Rc::strong_count(&name), 2);
        let name: Rc<str> = Rc::from("FIRST");
        let second = empty_property_cache();
        assert!(engine.interp.try_ic_set(
            &object,
            &name,
            &mut Value::Num(4.0),
            &second[0],
            &mut None
        ));
        let object = object.borrow();
        assert!(
            matches!(object.props.get("first").unwrap().value(), Value::Num(3.0)),
            "stale name wrote another property"
        );
        assert!(matches!(
            object.props.get("FIRST").unwrap().value(),
            Value::Num(4.0)
        ));
    }
}
