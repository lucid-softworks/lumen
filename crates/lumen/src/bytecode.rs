//! Bytecode tier v0: a per-function stack VM behind the tree-walking interpreter.
//!
//! The tree-walker is the reference oracle — it passes 100% of test262 and its semantics are
//! never altered by this tier. A function is either compiled *whole* (its body contains only
//! constructs this compiler fully understands) or it runs in the tree-walker; there is no partial
//! compilation and no deoptimization. Every operation with observable semantics (property access,
//! calls, coercions, name resolution outside the function) delegates to the interpreter's own
//! helpers, so behavior differences can only come from the local-variable and dispatch layers.
//!
//! Locals live in a flat slot vector: v0 refuses any function where a local could be observed
//! from outside (inner functions/closures, direct `eval`, `with`, `arguments`, destructuring),
//! which is what makes slot storage sound. TDZ is represented by `Value::Empty` in the slot —
//! reads check it and throw the same ReferenceError the tree-walker would.
//!
//! Tier selection (see `Interp::tier`): `jit` (default), `bytecode`, or `interp` (this module is
//! never entered — the tree-walker runs). Compiled tiers kick in at `tier_threshold` calls (0 =
//! immediately). Selectable via the `LUMEN_TIER` / `LUMEN_TIER_THRESHOLD` env vars, the CLI's
//! `--tier`, or `Engine::set_tier`.

mod accessor;
mod activation;
mod affine_loop;
pub(crate) mod aot;
pub(crate) mod array_destructure;
#[cfg(lumen_jit)]
pub(crate) mod array_fold;
#[cfg(lumen_jit)]
pub(crate) mod array_mutation;
pub(crate) mod array_iterator_step;
pub(crate) mod array_literal;
pub(crate) mod array_search;
mod async_inline;
pub(crate) mod cache;
mod call_site;
mod call_spread;
mod captured_objects;
#[cfg(lumen_jit)]
pub(crate) mod closure_loop;
#[cfg(lumen_jit)]
pub(crate) mod closure_sum;
pub(crate) mod local_class;
pub(crate) mod promise_arrow;
pub(crate) mod self_rec;
pub use call_site::CallSite;
pub(crate) mod collection_insert;
pub(crate) mod collection_lookup;
#[cfg(lumen_jit)]
pub(crate) mod field_run;
mod for_in;
mod initializer;
#[cfg(lumen_jit)]
pub(crate) mod region;
#[cfg(lumen_x64)]
pub(crate) mod string_fold;
pub(crate) use initializer::InitializerPlan;
pub(crate) mod inline_closure;
mod inline_frames;
mod inlining;
mod iterator_entry;
#[cfg(any(target_arch = "x86_64", lumen_arm64))]
pub(crate) mod literal_factory;
#[cfg(test)]
mod logical_assignment;
pub(crate) mod map_literal;
mod name_path;
pub(crate) use name_path::jit::load_cached as jit_load_cached_name;
pub(crate) use name_path::jit::probe_outer as jit_probe_outer;
#[cfg(test)]
mod computed_objects;
#[cfg(test)]
mod named_functions;
mod object_literal;
mod parameters;
pub(crate) mod regexp_loop;
#[cfg(test)]
mod rest_parameters;
mod switch;
mod text;
mod this_binding;
mod write_strictness;

use std::rc::Rc;

use crate::ast::*;
use crate::eval::DelegateStep;
use crate::fasthash::{FastMap, FastSet};
use crate::interpreter::{Abrupt, Env, Interp};
use crate::value::Value;

/// Execution tier. `Interp` must not touch any codegen path at all; `Jit` compiles eligible
/// chunks to ARM64 machine code (macOS/Apple Silicon), falling back to the bytecode VM.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tier {
    Interp,
    Bytecode,
    Jit,
}

/// Per-site property inline-cache state. `depth == IC_EMPTY` means the site has not cached yet.
/// Otherwise the property was last found as an own, non-accessor data property of the object
/// `depth` prototype hops above the receiver, at `entries` slot `slot` — and every hop below the
/// holder had *no* own property of that name. A hit re-validates all of that (each hop plain and
/// missing `name`, the holder's cached slot still keyed `name`), so a stale cache — including a
/// *different* object reaching this shared per-site cache — can only cost time, never correctness.
///
/// `recv_shape` / `holder_shape` are the receiver's and holder's [object shapes] at cache time.
/// For a `depth == 0` or `depth == 1` hit on non-exotic objects they turn validation into shape-
/// id compares (no per-hop key/hash checks): shapes are shared across structurally-identical
/// objects, so matching one recorded from object A on object B guarantees B's `slot` maps `name`
/// too. Deeper hits, exotics (arrays), and shape misses fall back to the key-checked walk.
///
/// [object shapes]: crate::value::Props::shape
///
/// `repr(C)` with this field order gives the JIT's inline templates fixed byte offsets to read
/// the live cache from machine code: recv_shape@0, holder_shape@4, slot@8, depth@12, mid_ok@13,
/// mid_shape@16.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct IcState {
    pub recv_shape: u32,
    pub holder_shape: u32,
    pub slot: u32,
    pub depth: u8,
    /// For own slots and one-hop key-checked arrays on x64 these fields encode
    /// the short key length and bytes (see `with_short_key`).
    /// Bit 0: `mid_shape` was recorded (a `depth ≥ 2` fill whose depth-1 hop was a plain
    /// ordinary object); bit 1: `mid2_shape` too (depth 3). Flags are needed because shape id 0
    /// is a real shape (the empty object).
    pub mid_ok: u8,
    /// The intermediate (depth-1) hop's shape for a `depth == 2` hit: a match proves that hop
    /// still lacks the name, making the two-hop shape fast path sound.
    pub mid_shape: u32,
    /// The depth-2 hop's shape for a `depth == 3` hit (three-level class hierarchies put base
    /// methods three hops from an instance; without this they'd re-walk every access). Recorded
    /// iff `mid_ok & 2`. The JIT templates handle depth ≤ 2 and route deeper hits to the helper.
    pub mid2_shape: u32,
}

#[cfg(target_arch = "x86_64")]
impl IcState {
    /// An own slot or immediate array prototype has no intermediate shapes. Use their
    /// space for an exact key comparison, never a hash. Own names of 9–24
    /// bytes have an additional immutable suffix cell after the four ways.
    pub(crate) fn with_short_key(mut self, name: &str) -> Self {
        if self.depth == 0 || self.depth == (IC_ARR_KEYCHK | 1) {
            let bytes = name.as_bytes();
            let len = bytes.len();
            let (first, last) = match len {
                2..=3 => (
                    u16::from_le_bytes(bytes[..2].try_into().unwrap()) as u32,
                    u16::from_le_bytes(bytes[len - 2..].try_into().unwrap()) as u32,
                ),
                4..=8 => (
                    u32::from_le_bytes(bytes[..4].try_into().unwrap()),
                    u32::from_le_bytes(bytes[len - 4..].try_into().unwrap()),
                ),
                9..=24 if self.depth == 0 => (
                    u32::from_le_bytes(bytes[..4].try_into().unwrap()),
                    u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
                ),
                _ => return self,
            };
            self.mid_ok = len as u8;
            self.mid_shape = first;
            self.mid2_shape = last;
        }
        self
    }
}

/// Byte offsets into an [`IcState`] `Cell`, for the JIT inline templates.
pub const IC_OFF_RECV_SHAPE: u32 = 0;
pub const IC_OFF_HOLDER_SHAPE: u32 = 4;
pub const IC_OFF_SLOT: u32 = 8;
pub const IC_OFF_DEPTH: u32 = 12;
pub const IC_OFF_MID_OK: u32 = 13;
pub const IC_OFF_MID_SHAPE: u32 = 16;
pub const IC_OFF_MID2_SHAPE: u32 = 20;

pub const IC_EMPTY: u8 = u8::MAX;
/// `IcState::depth` marker for a cached ABSENT property: on a receiver of `recv_shape`, `name`
/// is missing along the entire (all `Exotic::None`, all ic-plain) prototype chain. The chain's
/// shapes sit in recv_shape/mid_shape/mid2_shape/holder_shape in walk order with the level
/// count in `slot` (1-4); a hit re-walks the live chain validating each shape and yields
/// `undefined`. Shape-only proof is sound for absence: a shape pins the exact key set of a
/// non-elem-mode map, and every level's exotic/side-table gates are re-checked live.
pub const IC_ABSENT: u8 = 0xFC;
/// Way count of a property IC site: `Compiler::new_cache` allocates this many consecutive
/// cells, the Rust probes walk all of them, and the JIT get/set templates loop over them
/// inline (a 3-4 shape site — one dispatch loop over a class hierarchy — otherwise thrashes
/// 2 ways and helper-calls forever).
pub const PROP_IC_WAYS: usize = 4;
/// Flag bit OR'd into `IcState::depth` when the HOLDER is an `Exotic::Array` (including a
/// depth-0 array receiver — `arr.length`, and `Array.prototype`, itself an Array exotic, as a
/// method holder): array shapes don't pin named slots (element entries occupy slots without
/// transitioning the shape), so a hit must re-check the entry's key. The JIT templates compare
/// `depth` exactly and so route these to the helper automatically. Only meaningful while
/// `depth < 0x80` (`IC_CREATE`/`IC_EMPTY` have the bit set but are filtered by range first).
pub const IC_ARR_KEYCHK: u8 = 0x40;
/// Deepest prototype hop the IC will record; hotter sites deeper than this stay on the slow path.
pub const IC_MAX_DEPTH: u8 = 8;
/// `IcState::depth` marker for a property-*creation* cache (constructor `this.x = v` on a fresh
/// shape): `recv_shape` is the shape BEFORE the insert and `mid_shape` holds the
/// [`crate::value::proto_epoch`] at fill. A hit requires the same shape, the same receiver
/// prototype *identity* (weak-pinned by identity in `Interp::creation_pins` — same shape does NOT
/// imply same proto), an unchanged epoch (no marked prototype mutated, no proto swap), a live
/// `extensible` receiver, and a non-index name (guaranteed at fill): together
/// they re-prove the fill-time chain walk ("no hop has an own copy / setter / non-writable shadow
/// of this name"), so the insert can skip the whole `OrdinarySet` walk.
pub const IC_CREATE: u8 = 0xFD;

/// Per-site free-name inline-cache state (`LoadName` / `LoadNameForCall`): the last successful
/// *depth-0* resolution — the name was found directly in the scope the chunk runs under (`env`),
/// as a plain initialized binding (no `with` object on that scope, no live module import).
///
/// A hit revalidates: (1) the current env is *the same allocation* — `env` compares raw pointers,
/// which is ABA-safe because `Chunk::name_pins` holds a `Weak` to the cached scope, pinning its
/// allocation for the cache's lifetime; (2) the scope's [`crate::interpreter::VarMap`] generation
/// is unchanged — every structural map mutation bumps it, so `binding` still points at the live
/// entry *and* no insert/remove could have changed what the name resolves to. Depth-0-only is
/// what makes the generation check complete: with no intermediate scopes between start and
/// holder, there is nothing else whose mutation could re-route the name (a sloppy direct `eval`
/// hoisting into this scope, or a `delete`, is an insert/remove here and bumps the generation).
///
/// In-place binding writes don't bump the generation, so a hit reads the *live* value and the
/// live `initialized` flag through the pointer — both exactly what the slow path would see.
///
/// A second mode covers *globals* (`Math`, a script-level `var`, a top-level function): when the
/// chunk's env IS the global scope (no intermediate scopes to guard), a resolution that missed
/// the scope and landed on an own data property of the ordinary global object caches
/// `(env|1, shape<<32|slot, gen)` — the low bit of `env` tags the mode (scope pointers are
/// ≥8-aligned). A hit revalidates the scope generation (no shadowing binding appeared) and the
/// global object's shape (same ordered key layout ⇒ the slot still maps this name), then
/// re-checks `accessor` at the slot (attributes are not part of the shape).
///
/// `repr(C)` with this field order gives the JIT template fixed offsets: env@0, binding@8, gen@16.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct NameIc {
    /// `Rc::as_ptr` of the scope at cache time (0 = empty). Low tag bits (scope allocations
    /// are ≥8-aligned): bit 0 = global-object mode; bit 1 = depth-1 mode, where the pointer
    /// is the current env's PARENT — the current env is this chunk's activation, whose fresh
    /// per-call pointer could never hit an exact compare (see `Chunk::name_ic_fill`).
    /// On x64 bit 2 pins the exact child instead. Its immutable parent link
    /// keeps the binding holder live even for a shared closure body.
    pub env: usize,
    /// Scope mode: the resolved `&Binding` within that scope's map. Global mode: shape<<32|slot.
    /// `u64` (not `usize`) so the packing is well-defined on 32-bit targets (wasm).
    pub binding: u64,
    /// Generation of the map holding `binding` at fill time (structural changes invalidate).
    pub gen: u32,
    /// Depth-1 mode: the activation's post-construction generation — chunk-determined (the
    /// cap_inits insert count), so it validates EVERY fresh activation of this chunk while
    /// catching a sloppy inner eval's var hoisted into a live one. 0 otherwise.
    pub act_gen: u32,
}

impl NameIc {
    pub(crate) const EXACT_PARENT: usize = 4;
    // An exact chain of four scopes fits four 16-bit generations in
    // gen and act_gen. The JIT compares each against the full live u32.
    #[cfg(target_arch = "x86_64")]
    pub(crate) const EXACT_CHAIN: usize = 6;

    #[inline]
    fn matches_child(self, raw: usize) -> bool {
        cfg!(target_arch = "x86_64") && self.env == raw | Self::EXACT_PARENT
    }

    pub const EMPTY: NameIc = NameIc {
        env: 0,
        binding: 0,
        gen: 0,
        act_gen: 0,
    };
}

/// Byte offsets into a [`NameIc`] `Cell`, for the JIT inline template.
pub const NAME_IC_OFF_ENV: u32 = 0;
pub const NAME_IC_OFF_BINDING: u32 = 8;
pub const NAME_IC_OFF_GEN: u32 = 16;
pub const NAME_IC_OFF_ACT_GEN: u32 = 20;

impl IcState {
    pub const EMPTY: IcState = IcState {
        recv_shape: 0,
        holder_shape: 0,
        slot: 0,
        depth: IC_EMPTY,
        mid_ok: 0,
        mid_shape: 0,
        mid2_shape: 0,
    };
}

/// Per-site call cache (`Op::Call` / `Op::CallWithThis`): the last callee that took the JIT→JIT
/// fast call at this site, keyed by object identity. `callee` is the callee object's stored `Rc`
/// pointer; a `Weak` pin in [`Chunk::call_pins`] keeps that ADDRESS from ever being recycled, so
/// a live `Value::Obj` whose payload equals `callee` proves it is the *same, still-alive* object
/// — and therefore that everything recorded at fill time still holds: its `call` field is the
/// same `Callable::User` (a live function's `call` is never reassigned; the one upgrade site
/// only converts `Callable::None`), which pins the `Function`, its env, its compiled chunk
/// (`Function::code` is set once) and machine code (`Chunk::jit` is set once). A hit therefore
/// skips the borrow + dispatch checks and reads everything through raw pointers with a single
/// refcount bump (the env handle the frame needs).
///
/// The fill happens only after [`crate::interpreter::Interp::call_jit_fast`] passed its full
/// guard set (plain same-realm user fn, not an arrow / class ctor / proxy, compiled, machine
/// code, no activation env), so a hit replays exactly that committed path. The same-realm proof
/// is carried by `global_env`: the fill's env-root walk was relative to the then-active global
/// scope, whose address is compared raw on every hit (and strong-pinned in
/// `Interp::global_env_pins` so it can never be recycled); a realm switch changes the active
/// global and makes every cached site miss and revalidate. The blanket proxy/realm gates
/// `call_jit_fast` re-checks per call are safe to skip on a hit: they exist to keep EXOTIC
/// callees off the fast path, and identity proves this callee is the same plain user function.
#[derive(Clone, Copy)]
/// `repr(C)` with this field order gives the JIT call template fixed byte offsets for its
/// inline way-1 probe: callee@0, env@8, chunk@16, code@24, global_env@32, strict@40,
/// uses_this@41, n_params@42, n_slots@44, func@48, epoch@56 — 104-byte stride inside
/// [`CallSite::entries`] (compile-asserted in jit.rs).
#[repr(C)]
pub struct CallIc {
    /// Stored `Rc` pointer of the callee function object; 0 = empty.
    pub callee: usize,
    /// `Rc::as_ptr` of the callee's closure env (a hit reconstructs one owned handle from it).
    pub env: *const std::cell::RefCell<crate::interpreter::Scope>,
    /// Address of the `Rc<Chunk>` handle inside the callee's `Function::code` (set-once cell).
    pub chunk: *const Rc<Chunk>,
    /// `Rc::as_ptr` of the chunk's machine code.
    pub code: *const crate::jit::JitCode,
    /// `Rc::as_ptr` of the active realm's global scope at fill time: the fill's same-realm proof
    /// (the callee's env-chain root) is relative to it, so a hit requires the active global to be
    /// unchanged — a realm switch makes every site miss and revalidate through the full path.
    pub global_env: usize,
    /// The callee's strictness (feeds the frame record and the `this` binding).
    pub strict: bool,
    /// `Chunk::uses_this()` at fill time (set-once state): skips the `this` binding entirely.
    pub uses_this: bool,
    /// `Chunk::jit_frame()` at fill time: the callee frame shape without touching the chunk.
    pub n_params: u16,
    pub n_slots: u16,
    /// Direct-call gates computed at fill: bit 0 = no rest parameter to materialize;
    /// bit 1 = the chunk needs the realm's
    /// global body pointer (the sequence requires the caller's `ctx.global_body` to be live).
    pub direct: u8,
    /// `Rc::as_ptr` of the callee's `ast::Function` (alive while the callee object is: `call`
    /// is never reassigned) — the inline-recompile trigger needs the AST.
    pub func: *const crate::ast::Function,
    /// [`CALL_IC_EPOCH`] at fill time; a mismatch forces a re-fill (so a fresh second-stage
    /// compile of the callee replaces the cached chunk/code pointers).
    pub epoch: u32,
    /// The pinned machine code's stack bound, in the padding before chunk_raw.
    /// The direct entry's frame-fit guard caps this at FRAME_BUF.
    pub max_stack: u32,
    /// `Rc::as_ptr` of the callee's chunk — what `ctx.chunk` holds (the direct-call sequence
    /// swaps it in without the RcBox-offset arithmetic a `*const Rc<Chunk>` deref would need).
    /// NULL for a NATIVE entry (see `native`) — every machine-code consumer that dereferences
    /// chunk state must route null to the helper first.
    pub chunk_raw: *const Chunk,
    /// The callee machine code's entry address (`JitCode::mem`).
    pub code_mem: *const u8,
    /// The callee's pc→code-offset table data pointer (`JitCode::pc_offsets.as_ptr()`).
    #[cfg(not(target_arch = "x86_64"))]
    pub pc_offs_ptr: *const u32,
    // x64 resolves catch targets from the chunk on unwind, leaving this
    // pointer slot available for a generation-guarded closure binding.
    #[cfg(target_arch = "x86_64")]
    pub(crate) binding: *const crate::interpreter::Binding,
    /// Native entry: 0 for user code, CHECKED_NATIVE for live dispatch, or a bare
    /// builtin function pointer. A single-realm bare hit
    /// invokes it straight from the IC — no receiver borrow, no `Callable` dispatch, no
    /// re-probe. Identity/epoch/realm guards are exactly the user-entry ones; the callee
    /// object is pinned in `call_pins` like any cached callee, and a builtin's `call` field
    /// is never reassigned while the object lives.
    pub native: usize,
    /// Intrinsic id for a native entry the call template can inline entirely (0 = none;
    /// see `INTRINSIC_ASCII_CODE_UNIT`). Filled from the fn pointer at record time.
    pub intrinsic: u8,
    #[cfg(target_arch = "x86_64")]
    pub(crate) binding_gen: u32,
}

/// [`CallIc::direct`] bit 4: the callee needs an activation environment (captured locals or
/// lexical `this`) — the committed path enters through `jit::run` (which builds it) instead of
/// `run_moved`. Bits 0-3 stay clear on such entries, so the machine-code direct sequence's
/// first gate routes them to the helper.
pub const CALL_IC_NEEDS_ENV: u8 = 16;

/// The x64 callee has an additional entry that accepts numeric arguments in place.
#[cfg(target_arch = "x86_64")]
pub(crate) const CALL_IC_NUMERIC: u8 = 32;

#[cfg(lumen_jit)]
pub(crate) const CALL_IC_ARRAY_LOOP: u8 = 64;
#[cfg(lumen_x64)]
pub(crate) const CALL_IC_GRAPH_PROBE: u8 = 128;

/// `String.prototype.charCodeAt` and `codePointAt`: inline the all-ASCII receiver + exact-u32
/// in-bounds index case to a byte load (see `crate::lstr::ASCII_HINT`).
pub const INTRINSIC_ASCII_CODE_UNIT: u8 = 1;
pub const INTRINSIC_STRING_SLICE: u8 = 2;
pub const INTRINSIC_OBJECT_HAS_OWN: u8 = 3;
pub const INTRINSIC_FUNCTION_APPLY: u8 = 4;
pub const INTRINSIC_MATH_SQRT: u8 = 5;
pub const INTRINSIC_ARRAY_PUSH: u8 = 6;
pub const INTRINSIC_ARRAY_POP: u8 = 7;
pub const INTRINSIC_FUNCTION_CALL: u8 = 8;
pub const INTRINSIC_REGEXP_EXEC_DISCARD: u8 = 9;
pub const INTRINSIC_STRING_REPLACE_DISCARD: u8 = 10;
pub const INTRINSIC_STRING_SPLIT_DISCARD: u8 = 11;
pub const INTRINSIC_CHAR_AT: u8 = 12;
pub const INTRINSIC_FROM_CHAR_CODE: u8 = 19;
pub const INTRINSIC_STRING_CONCAT: u8 = 20;
pub const INTRINSIC_MATH_RANDOM: u8 = 21;
pub const INTRINSIC_STRING_SUBSTRING: u8 = 22;

// IDs 13..=17 are collection operations. The JIT also reserves 18
// for virtual arguments and 32 and above for scalar built-ins.
fn native_intrinsic(native: usize) -> u8 {
    match native {
        CallIc::CHECKED_NATIVE => 0,
        p if p == crate::builtins::nf_char_code_at as *const () as usize
            || p == crate::builtins::nf_code_point_at as *const () as usize =>
        {
            INTRINSIC_ASCII_CODE_UNIT
        }
        p if p == crate::builtins::nf_from_char_code as *const () as usize => {
            INTRINSIC_FROM_CHAR_CODE
        }
        p if p == crate::builtins::nf_char_at as *const () as usize => INTRINSIC_CHAR_AT,
        p if p == crate::builtins::nf_string_slice as *const () as usize => INTRINSIC_STRING_SLICE,
        p if p == crate::builtins::nf_object_has_own as *const () as usize => {
            INTRINSIC_OBJECT_HAS_OWN
        }
        p if p == crate::builtins::nf_function_apply as *const () as usize => {
            INTRINSIC_FUNCTION_APPLY
        }
        p if p == crate::builtins::nf_math_sqrt as *const () as usize => INTRINSIC_MATH_SQRT,
        p if p == crate::builtins::nf_math_random as *const () as usize => INTRINSIC_MATH_RANDOM,
        p if p == crate::builtins::nf_string_concat as *const () as usize => {
            INTRINSIC_STRING_CONCAT
        }
        p if p == crate::builtins::nf_string_substring as *const () as usize => {
            INTRINSIC_STRING_SUBSTRING
        }
        p if p == crate::builtins::nf_array_push as *const () as usize => INTRINSIC_ARRAY_PUSH,
        p if p == crate::builtins::nf_array_pop as *const () as usize => INTRINSIC_ARRAY_POP,
        p if p == crate::builtins::nf_function_call as *const () as usize => {
            INTRINSIC_FUNCTION_CALL
        }
        p if p == crate::builtins::regexp_exec as *const () as usize => {
            INTRINSIC_REGEXP_EXEC_DISCARD
        }
        p if p == crate::builtins::nf_string_replace as *const () as usize => {
            INTRINSIC_STRING_REPLACE_DISCARD
        }
        p if p == crate::builtins::nf_string_split as *const () as usize => {
            INTRINSIC_STRING_SPLIT_DISCARD
        }
        p => other_intrinsic(p),
    }
}

fn other_intrinsic(native: usize) -> u8 {
    #[cfg(lumen_jit)]
    if let Some(tag) = crate::builtins::scalar::identify(native) {
        return tag;
    }
    crate::builtins::collection_intrinsic(native)
}

#[cfg(all(target_arch = "x86_64", target_pointer_width = "64"))]
const _: () = assert!(std::mem::size_of::<CallIc>() == 104);

impl CallIc {
    /// Never a code address. The live function object owns the callback and its
    /// captures. The cache stores only identity, with no new GC roots.
    pub(crate) const CHECKED_NATIVE: usize = usize::MAX;

    /// Unlike the callee chunk's name site, each call-cache way identifies
    /// one closure. Two closures sharing code can keep distinct live bindings.
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn bind_reader(&mut self, chunk: &Chunk, env: &Env) {
        self.binding = std::ptr::null();
        if self.direct & CALL_IC_NUMERIC == 0 {
            return;
        }
        let name = match chunk.ops.as_slice() {
            [Op::LoadName(n, _), Op::Return, Op::ReturnUndef] => &chunk.names[*n as usize],
            #[cfg(not(lumen_jit))]
            _ => return,
            #[cfg(lumen_jit)]
            _ => {
                let Some(plan) = chunk.closure_loop() else {
                    return;
                };
                &plan.input
            }
        };
        let Ok(scope) = env.try_borrow() else {
            return;
        };
        if scope.with_obj.is_some() {
            return;
        }
        if let Some(b) = scope.vars.get(name) {
            if b.initialized && b.import_ref.is_none() {
                self.binding = b;
                self.binding_gen = scope.vars.generation();
            }
        }
    }

    pub const EMPTY: CallIc = CallIc {
        callee: 0,
        env: std::ptr::null(),
        chunk: std::ptr::null(),
        code: std::ptr::null(),
        global_env: 0,
        strict: false,
        uses_this: false,
        n_params: 0,
        n_slots: 0,
        direct: 0,
        func: std::ptr::null(),
        epoch: 0,
        max_stack: 0,
        chunk_raw: std::ptr::null(),
        code_mem: std::ptr::null(),
        #[cfg(not(target_arch = "x86_64"))]
        pc_offs_ptr: std::ptr::null(),
        native: 0,
        intrinsic: 0,
        #[cfg(target_arch = "x86_64")]
        binding_gen: 0,
        #[cfg(target_arch = "x86_64")]
        binding: std::ptr::null(),
    };
}

/// A speculative-inline site's guard data: the pinned expected callee plus how the call site's
/// stack is shaped when the guard runs (`argc` arguments above the callee).
pub struct InlineTarget {
    /// Stored `Rc` pointer of the expected callee function object.
    pub expected: usize,
    /// Keeps `expected` from ever being recycled (same ABA argument as [`CallIc`]): a live
    /// `Value::Obj` whose payload equals it therefore IS the same, still-alive function.
    pub pin: std::rc::Weak<std::cell::RefCell<crate::value::Object>>,
    /// Exact shared closure environment required by a non-global free-name inline. Zero means
    /// the callee has no such dependency.
    pub expected_env: usize,
    pub argc: u16,
    /// Sloppy callee that reads `this`: the receiver must already be an object (the generic
    /// path would box a primitive or substitute the global object).
    pub check_this: bool,
}

/// Bumped whenever any function gains a second-stage (inlined) compile: every [`CallIc`] fills
/// with the current value and misses on mismatch, so cached callers re-resolve through
/// [`crate::interpreter::Interp::call_jit_fast`] and pick up `Function::code2`.
pub static CALL_IC_EPOCH: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// A call site's cache: 4-way set-associative over callee identity. Method-dispatch sites are
/// routinely polymorphic (DeltaBlue rotates a handful of `execute` implementations through one
/// loop), so a single entry thrashes; four entries filled round-robin stabilize any site with up
/// to four distinct callees.
/// Way count of [`CallSite::entries`] — the JIT call template's inline probe walks all of them.
pub const CALL_IC_WAYS: usize = 4;

/// Monomorphic `new`-site cache. Constructors are overwhelmingly fixed per source site, so this
/// avoids the interpreter-wide constructor hash table after the first execution while retaining
/// the same epoch/realm/prototype guards.
#[derive(Clone, Copy)]
pub(crate) struct ConstructSite {
    pub call: CallIc,
    pub prototype_shape: u32,
    pub prototype_slot: u32,
    pub arguments_apply_forwarder: bool,
    /// A base class with no instance fields, private members, or decorator initializers. Its
    /// otherwise-empty class setup can be skipped before entering the compiled constructor body.
    pub empty_base_class: bool,
}

impl ConstructSite {
    const EMPTY: ConstructSite = ConstructSite {
        call: CallIc::EMPTY,
        prototype_shape: 0,
        prototype_slot: 0,
        arguments_apply_forwarder: false,
        empty_base_class: false,
    };
}

/// Which update `UpdateLocal` performs, and the value it leaves on the stack: `Pre*` push the
/// updated value, `Post*` push the original (coerced) value, `*Discard` push nothing (the update
/// is a statement or a `for` update — its value is unobservable).
#[derive(Clone, Copy, Debug)]
pub enum UpdKind {
    PreInc,
    PreDec,
    PostInc,
    PostDec,
    IncDiscard,
    DecDiscard,
}

#[derive(Clone, Copy, Debug)]
pub enum Op {
    Const(u32),
    Undef,
    Dup,
    Pop,
    LoadLocal(u16),
    StoreLocal(u16),
    /// Read a captured local from the activation environment (TDZ-checked). The operand indexes
    /// `names`; the activation env holds exactly the captured bindings, so this is one hash hit.
    LoadCap(u32),
    /// Write a captured local (TDZ-checked: assignment before a lexical's initialization throws).
    StoreCap(u32),
    /// Initialize a captured lexical (`let`/`const` declaration): sets the value and clears TDZ.
    StoreCapInit(u32),
    /// `++`/`--` on a captured local, in place (the env-homed `UpdateLocal`).
    UpdateCap(u32, UpdKind),
    /// `++`/`--` on a free binding resolved through the closure/global environment.
    UpdateName(u32, UpdKind),
    /// [`Op::UpdateName`] with a per-site generation-checked name cache. The JIT uses it for a
    /// guarded numeric update; misses retain the complete free-name/ToNumeric semantics.
    UpdateNameCached(u32, u32, UpdKind),
    /// Create a closure over the current environment from `Chunk::funcs[fidx]`. The second
    /// operand names an anonymous function expression per NamedEvaluation (`consts` index, or
    /// `u32::MAX` for none).
    MakeClosure(u32, u32),
    /// As MakeClosure, with a snapshot of one initialized for-of const.
    MakeLoopClosure(u32, u32, u16),
    /// `++`/`--` on a local slot, done in place (no LoadLocal/Plus/Add dance). Applies ToNumeric
    /// so a BigInt slot stays a BigInt — the `Plus`-based lowering this replaces was ToNumber and
    /// wrongly threw on BigInt. The `UpdKind` says increment vs decrement and which value (old,
    /// new, or none in statement position) to leave on the stack.
    UpdateLocal(u16, UpdKind),
    /// Put the slot into its temporal dead zone (block entry for `let`/`const`).
    Tdz(u16),
    /// Read a free name (resolved through the scope chain / global). Operands: name index,
    /// per-site [`NameIc`] index into `Chunk::name_caches`.
    LoadName(u32, u32),
    /// Read in a guarded inline callee's environment. Name index, exact target,
    /// hidden owner slot and whether to push a call receiver before the value.
    LoadClosureName(u32, u32, u16, bool),
    StoreName(u32),
    /// [`Op::StoreName`] with a per-site generation-checked name cache.
    StoreNameCached(u32, u32),
    LoadThis,
    /// The active named function expression, read from its physical call frame.
    LoadCallee,
    /// Resolve lexical this at the read, preserving derived-constructor TDZ semantics.
    LoadLexicalThis,
    /// `obj.name`. First operand is the name index; second is the per-site inline-cache index into
    /// `Chunk::caches` (see `Interp::get_prop_ic`).
    GetProp(u32, u32),
    /// `this.name` — GetProp with the receiver read straight from the frame's `this` binding:
    /// no operand-stack traffic and no receiver refcounting (the frame owns the binding).
    GetPropThis(u32, u32),
    /// `local.name` — receiver read straight from a slot (alive for the whole frame). A TDZ
    /// slot throws the same ReferenceError LoadLocal would.
    GetPropLocal(u16, u32, u32),
    /// `obj.name = v`. Operands: name index, inline-cache index.
    SetProp(u32, u32),
    /// `obj.name = v` in statement position: stores without leaving `v` on the stack.
    SetPropDrop(u32, u32),
    /// `this.name = v` statement — SetPropDrop with the receiver from the frame's `this`
    /// binding: pops only the value.
    SetPropThisDrop(u32, u32),
    /// `local.name = v` statement — receiver from a slot; pops only the value. Only emitted
    /// when the RHS provably can't reassign the local (evaluation-order safety).
    SetPropLocalDrop(u16, u32, u32),
    /// Template-literal substitution: ToString (string hint) on the top of the stack.
    ToStr,
    /// `for…of` prologue: pops the iterable, pushes the iterator object then its `next` method
    /// or a deferred index/array pair in the same two adjacent slots.
    GetIter,
    /// Snapshot for-in keys with the interpreter's enumeration rules.
    ForInKeys,
    /// Step a private key snapshot, skipping deleted properties. Base, keys, cursor slots.
    ForInStepL(u16, u16, u16),
    /// One `for…of` step against the iterator/next stored in the two slots: pushes the yielded
    /// value (or `undefined` at exhaustion) then a has-value bool — a following `JumpIfFalse`
    /// exits the loop, so the branch reuses existing machinery in both tiers. A `next`/`done`/
    /// `value` trap throw propagates as-is (the spec skips IteratorClose for step throws).
    IterStepL(u16, u16),
    /// IteratorClose on the iterator in the slot, normal-completion mode (close errors
    /// propagate): emitted where a `break`/`return` legitimately exits a compiled `for…of`.
    IterCloseL(u16),
    /// The `for…of` body's catch pad: pops the in-flight exception, closes the slot's iterator
    /// in throw mode (trap errors swallowed, per spec), and rethrows. Always abrupt.
    IterAbortL(u16),
    /// Object-destructuring guard: throws the oracle's TypeError when the value on top of the
    /// stack (peeked, not popped) is null/undefined — GetProp's own nullish error has a
    /// different message, and the check must run before any property read.
    DestructureGuard,
    /// Copy remaining own enumerable properties after the named bindings.
    ObjectRest(u16),
    /// Array-destructuring prologue: pops the iterable and walks the iterator protocol for `n`
    /// pattern elements (undefined once exhausted; IteratorClose when the pattern didn't drain
    /// it), pushing the `n` element values (last element on top — the stores emit in reverse,
    /// which is unobservable because only uncaptured slot leaves compile to this). Flat
    /// ident/hole elements only: a nested pattern's own reads would interleave with the
    /// iterator steps in the wrong order.
    DestructureArr(u16),
    /// Discarded [a,b] = [left,right]. Both operands are evaluated before any store.
    AssignPair(u16, u16),
    /// `delete obj.name` (pops obj, pushes the bool result). Operands: name index and the
    /// *function's* strictness — the oracle's `self.strict` is not maintained across direct
    /// JIT→JIT call sequences, so it travels in the op.
    DeleteProp(u32, bool),
    /// `obj.#name` (pops obj, pushes the value). The name resolves through the class scopes of the
    /// running closure, so these ops are never spliced into another function.
    GetPrivate(u32),
    /// The callee of `obj.#name(…)`: leaves obj below the method.
    GetPrivateMethod(u32),
    /// `obj.#name = v` (pops v then obj, pushes v).
    SetPrivate(u32),
    /// `obj.#name++` and friends (pops obj).
    UpdatePrivate(u32, UpdKind),
    /// `delete obj[k]` (pops k then obj, pushes the bool result; ToPropertyKey on the key
    /// before the nullish-base check, matching the oracle's order).
    DeleteElem(bool),
    /// `f(a, b, ...c)` — a spread argument in the LAST position (the only shape whose
    /// evaluate-everything-then-expand lowering matches the spec's interleaved evaluation
    /// order): pops the iterable and `argc-1` plain arguments, expands via the iterator
    /// protocol, and calls through the generic path (no call IC — spread sites are cold).
    CallSpread(u16),
    /// [`Op::CallSpread`] with a receiver beneath the callee (method calls, with-object hits).
    CallSpreadThis(u16),
    /// Statement-position `obj.name += v` (pops v, the compound-read lval, obj): appends IN
    /// PLACE when the property still holds the exact string the read produced and everything is
    /// plain (see `Interp::append_prop_fast`); otherwise runs the generic Add + IC store —
    /// observably identical to the unfused GetProp/Add/SetPropDrop sequence.
    AppendProp(u32, u32),
    GetElem,
    SetElem,
    /// `obj[k] = v` in statement position: stores without leaving `v` on the stack.
    SetElemDrop,
    /// `x[k]` where `x` is a never-TDZ local slot (param or `var`): fused LoadLocal+GetElem —
    /// the receiver never crosses the operand stack (no clone/drop refcount churn). Reads the
    /// slot at exec time, which is only sound because the emitter proves the key expression
    /// cannot reassign the base local (see `Compiler::fused_elem_slot`) and the slot can never
    /// TDZ-throw.
    GetElemLocal(u16),
    /// `x[k] = v` with `x` a never-TDZ local slot (see [`Op::GetElemLocal`]), keeping `v`.
    SetElemLocal(u16),
    /// `x[k] = v` in statement position with `x` a never-TDZ local slot.
    SetElemLocalDrop(u16),
    /// `obj.name++` / `--obj.name` as one op: pops obj, reads via the site IC, ToNumeric, ±1,
    /// writes back via the IC, pushes old / new / nothing per `UpdKind`.
    UpdateProp(u32, u32, UpdKind),
    /// `obj[k]++` / `--obj[k]`: pops k and obj, coerces the key at most once (matching the
    /// oracle's cached-Reference semantics), read-modify-write, pushes per `UpdKind`.
    UpdateElem(UpdKind),
    /// Compound `obj[k] op= v` support: coerce the top of stack to a property key *now* when the
    /// coercion could be observable (an object's valueOf/toString), so the following GetElem +
    /// SetElem pair can't run it twice. Num/Str keys stay raw — their later coercion is
    /// side-effect-free and deterministic, and keeping numbers numeric preserves the dense-array
    /// fast path. Checks the base (one below top) for null/undefined first, like `ref_prop_key`.
    ToPropKey,
    /// [`Op::ToPropKey`] for the slot-fused compound form: the base is read from the local slot
    /// (never on the stack), keys already Num/Str pass through untouched.
    ToPropKeyLocal(u16),
    /// Duplicate the top two stack values (for compound `obj[k] op= v`).
    Dup2,
    /// `obj.name` as a call target: pops obj, pushes obj then the method (get runs before args).
    /// Operands: name index, inline-cache index (methods live on prototypes — the IC walks hops).
    GetMethod(u32, u32),
    /// `obj[k]` as a call target: pops k and obj, pushes obj then the method.
    GetMethodElem,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    UShr,
    Lt,
    Gt,
    Le,
    Ge,
    EqEq,
    NotEq,
    StrictEq,
    StrictNotEq,
    /// `lhs instanceof rhs`, with one shape cache for the overwhelmingly common ordinary
    /// constructor case. The JIT additionally validates the live constructor/prototype chain;
    /// misses retain the complete `@@hasInstance` semantics through the generic executor.
    InstanceOf(u32),
    /// Any other binary operator (`**`, `in`, `instanceof`) via the interpreter, op in names.
    GenBin(u32),
    Neg,
    Plus,
    Not,
    BitNot,
    Typeof,
    /// `typeof freeName`: absent bindings yield "undefined", while lexical TDZ still throws.
    TypeofName(u32),
    Void,
    Jump(u32),
    JumpIfFalse(u32),
    /// Peek variants leave the operand on the stack (for `&&` / `||` / `??`).
    JumpIfFalsePeek(u32),
    JumpIfTruePeek(u32),
    JumpIfNotNullishPeek(u32),
    /// Plain call: pops argc args and the callee; `this` is undefined. Second operand = the
    /// per-site [`CallIc`] index.
    Call(u16, u32),
    /// Resolve a free name as a call target *before* the arguments evaluate (spec order):
    /// pushes the `with`-object `this` (or undefined) then the callee, feeding CallWithThis.
    /// Operands: name index, per-site [`NameIc`] index.
    LoadNameForCall(u32, u32),
    /// Method call: pops argc args, the method, and the receiver pushed by GetMethod*. Second
    /// operand = the per-site [`CallIc`] index.
    CallWithThis(u16, u32),
    /// Speculative-inline guard (see [`plan_inlines`]): with the stack holding
    /// `[this, callee, arg0..argN]` for the call site, verify the callee is the pinned expected
    /// function (and, for a sloppy this-using callee, that the receiver is already an object);
    /// on mismatch jump to the operand (the generic call op). Operands: `Chunk::inline_targets`
    /// index, jump target.
    InlineGuard(u32, u32),
    /// Reset `count` slots starting at `start` to undefined (dropping old values): a spliced
    /// callee's hoisted vars start fresh on every pass through the site.
    ResetSlots(u16, u16),
    New(u16, u32),
    /// A regexp literal: source and flags indices in `names`. Each execution allocates a fresh
    /// JS RegExp object while `Interp::regexp_programs` shares the immutable compiled matcher.
    MakeRegExp(u32, u32),
    MakeArray(u16),
    /// Fresh array sharing immutable primitive slots until its first mutation.
    MakeConstArray(u32),
    /// Append one value, or exhaust one iterable, into a fresh private array literal.
    ArrayLiteralAppend(bool),
    /// Append a run of already-evaluated items without invoking the iterator protocol.
    ArrayLiteralItems(u16),
    /// Object literal: `count` plain data keys starting at names[start], values on the stack.
    MakeObject(u32, u16, u32),
    /// Consume a fresh literal object, a pre-coerced key, and a value. Define an own data
    /// property without invoking setters; the flag requests anonymous-function name inference.
    DefineLiteralData(bool),
    /// Consume a literal and its key, capturing the literal as the method's home object.
    DefineLiteralMethod(u32, MemberKind),
    /// Copy enumerable own properties into a fresh literal, leaving it on the stack.
    SpreadLiteral,
    Throw,
    Return,
    ReturnUndef,
    /// `await expr`: suspend the async body, handing the popped operand to the driver; on resume the
    /// settled value is pushed back (or a rejection is thrown). Only emitted for async functions.
    Await,
    /// `yield expr` (sync generators only): suspend, handing the popped operand to the driver as
    /// the iterator value; on resume the sent value is pushed back (or a throw is injected).
    Yield,
    /// `yield* expr` (sync generators only): hand the popped iterable to [`VmCoro`], which drives
    /// the inner iterator; its completion value is pushed back (or its error thrown).
    YieldDelegate,
    /// Enter a `try` region: register a handler that, on a throw anywhere in the region, unwinds the
    /// stack and jumps to the operand (the catch pc, with the exception pushed).
    PushHandler(u32),
    /// Leave a `try` region without throwing: drop the innermost handler.
    PopHandler,
}

/// An active `try` region on the VM's handler stack.
struct Handler {
    /// Where to jump on a throw (the catch entry).
    catch_pc: usize,
    /// The operand-stack depth to unwind to before pushing the exception.
    stack_depth: usize,
}

/// How one captured binding seeds into the activation environment at entry (in order).
pub(crate) enum CapInit {
    /// A captured parameter: seed from argument `k`.
    Param(u16, Rc<str>),
    /// A destructured parameter initialized by the function prologue, not a body lexical.
    PatternParam(Rc<str>),
    /// A captured function-scoped `var`: undefined, unless already bound (a same-named param).
    Var(Rc<str>),
    /// A hoisted function declaration: a closure over the activation itself (self-recursion).
    Fn(u16, Rc<str>),
    /// A captured top-level lexical: inserted uninitialized (TDZ); bool = `const`.
    Lexical(Rc<str>, bool),
}

struct StatementMap {
    locations: crate::diagnostics::Locations,
    starts: Vec<usize>,
}

impl StatementMap {
    // Empty statements and nested expressions can start at the same instruction.
    fn mark(&mut self, pc: usize, offset: u32) {
        if self.starts.last() == Some(&pc) {
            *self.locations.offsets.last_mut().unwrap() = offset;
        } else if self.locations.offsets.last() != Some(&offset) {
            self.starts.push(pc);
            self.locations.offsets.push(offset);
        }
    }
}

pub struct Chunk {
    statements: Option<Box<StatementMap>>,
    #[cfg(lumen_jit)]
    pub(crate) aot_native: Option<aot::Native>,
    affine_loops: Box<[affine_loop::Plan]>,
    #[cfg(lumen_jit)]
    mutation_loops: std::cell::OnceCell<Box<[array_mutation::Plan]>>,
    text_plan: std::cell::OnceCell<Option<Box<text::Plan>>>,
    self_rec: std::cell::OnceCell<Option<Box<self_rec::Plan>>>,
    // (fields below; Debug is manual — `consts` holds engine Values)
    ops: Vec<Op>,
    consts: Vec<Value>,
    array_templates: Vec<crate::value::Props>,
    rest_exclusions: Vec<Box<[String]>>,
    string_adds: std::cell::RefCell<Option<Box<[Option<StringAdd>; 4]>>>,
    names: Vec<Rc<str>>,
    n_slots: usize,
    /// Slot names, for TDZ ReferenceError messages.
    slot_names: Vec<Rc<str>>,
    /// Parameter positions map onto slots [0, n_params).
    n_params: usize,
    /// The final parameter collects the remaining actual arguments into a fresh array.
    rest_slot: Option<u16>,
    /// Unmapped arguments, after the positional parameter slots.
    arguments_slot: Option<u16>,
    uses_this: bool,
    /// Ordinary sloppy function that exposes own `arguments` / `caller` activation properties.
    has_activation_properties: bool,
    /// Parameter list has no rest, default, or destructuring patterns.
    simple_params: bool,
    /// True when this chunk or any inlined sloppy callee inside it may be inspected via `fn.arguments`.
    needs_compiled_frame: bool,
    /// Distinct `this.name = …` stores before the body's first control-flow split, capped small.
    /// `new` uses this to reserve the instance property vector exactly once; it costs no bytes
    /// per object and avoids retaining geometric-growth slack.
    instance_capacity_hint: u8,
    /// Allocation hint from an initializer forwarder or a completed constructor
    /// with conditional stores. Never used to infer the actual shape or field count.
    forwarded_capacity_hint: std::cell::Cell<u8>,
    /// Inner function templates for `MakeClosure`.
    funcs: Vec<Rc<Function>>,
    /// Captured bindings to seed into a fresh activation env at entry; empty = no activation
    /// needed (closures, if any, capture the definition env directly).
    cap_inits: Vec<CapInit>,
    activation_layout: Option<activation::ActivationLayout>,
    /// An inner arrow chain reads the outer `this`: the activation carries a `this` binding.
    env_this: bool,
    /// One inline-cache slot per property-access op (`GetProp`/`SetProp`/`SetPropDrop`/`GetMethod`),
    /// holding the (prototype depth, `entries` slot) last seen for that site (see [`IcState`]). The
    /// `Chunk` is shared across calls via `Rc`, so these persist. `Cell` is fine: the VM runs one
    /// thread at a time (coroutine ping-pong), like the rest of the engine's shared-`Rc` state.
    caches: Vec<std::cell::Cell<IcState>>,
    /// One pre-shaped `Props` template per plain object-literal site (`Op::MakeObject`'s third
    /// operand indexes this; `u32::MAX` = duplicate keys, take the insert path). Built on first
    /// execution, cloned per instance — key hashing and shape transitions paid once per SITE.
    obj_maps: Vec<std::cell::OnceCell<crate::value::Props>>,
    map_plan: std::cell::OnceCell<Rc<map_literal::Plan>>,
    /// One [`NameIc`] slot per free-name op (`LoadName`/`LoadNameForCall`), persisting across
    /// calls like `caches`.
    name_caches: Vec<std::cell::Cell<NameIc>>,
    name_paths: Vec<std::cell::RefCell<Option<name_path::CachedPath>>>,
    iterator_entry_feedback: Option<Box<iterator_entry::Feedback>>,
    /// Weak handles pinning each name cache's scope allocation (parallel to `name_caches`), so
    /// the cached raw `env` pointer can never be recycled into a different scope while cached.
    name_pins: std::cell::RefCell<
        Vec<Option<std::rc::Weak<std::cell::RefCell<crate::interpreter::Scope>>>>,
    >,
    /// Numeric value observed when each name cache was filled. The JIT compares the live value
    /// before using it, so ordinary assignment needs no invalidation. Split validity/bits keeps
    /// this at nine bytes per site rather than padding a feedback struct to sixteen.
    name_num_bits: Vec<std::cell::Cell<u64>>,
    name_feedback: Vec<std::cell::Cell<NameFeedback>>,
    /// Captured-binding cache keyed by the chunk's interned-name index. Unlike a free-name cache,
    /// this always resolves in the current activation; a weak pin keeps its raw scope pointer
    /// ABA-safe until a fresh/recursive activation refills the entry.
    cap_caches: Vec<std::cell::Cell<NameIc>>,
    cap_pins: std::cell::RefCell<
        Vec<Option<std::rc::Weak<std::cell::RefCell<crate::interpreter::Scope>>>>,
    >,
    /// Complete field initialization plan, shared by direct and forwarded construction.
    initializer_plan: std::cell::OnceCell<Option<InitializerPlan>>,
    #[cfg(lumen_jit)]
    regions: std::cell::RefCell<Vec<region::Site>>,
    #[cfg(lumen_x64)]
    string_folds: std::cell::RefCell<Vec<string_fold::Site>>,
    /// Parsed `this.initialize.apply(this, arguments)` forwarding body.
    arguments_forwarder: std::cell::OnceCell<Option<ArgumentsForwarder>>,
    #[cfg(lumen_jit)]
    virtual_arguments: std::cell::OnceCell<Option<u16>>,
    /// Immutable callable metadata behind a warmed forwarding constructor. Observable
    /// properties are still IC-validated on every construction before this cache is used.
    arguments_forwarder_runtime: std::cell::RefCell<Vec<ForwarderRuntime>>,
    #[cfg(any(target_arch = "x86_64", lumen_arm64))]
    literal_program: literal_factory::Cache,
    #[cfg(lumen_jit)]
    pub(crate) array_fold: Option<Box<array_fold::Plan>>,
    #[cfg(lumen_jit)]
    closure_loop: std::cell::OnceCell<Option<Box<closure_loop::Plan>>>,
    #[cfg(lumen_arm64)]
    pub(crate) closure_sum: std::cell::OnceCell<Option<closure_sum::Plan>>,
    #[cfg(lumen_jit)]
    pub(crate) private_graph:
        std::cell::OnceCell<Option<Box<crate::jit::kernels::graph::private::Code>>>,
    #[cfg(lumen_jit)]
    pub(crate) graph_code: std::cell::OnceCell<Box<crate::jit::kernels::graph::Code>>,
    #[cfg(lumen_jit)]
    pub(crate) output_traces: std::cell::RefCell<crate::jit::kernels::trace::Cache>,
    #[cfg(lumen_jit)]
    pub(crate) bigint_plans: std::cell::OnceCell<Box<[crate::jit::kernels::bigint_loop::Plan]>>,
    #[cfg(lumen_jit)]
    pub(crate) numeric_trace: std::cell::OnceCell<Option<Box<crate::jit::kernels::trace::Code>>>,
    /// Compiled matcher per RegExp-literal bytecode pc. Literal evaluation still allocates a
    /// fresh JS wrapper and `lastIndex`; only immutable source/flags compilation is shared.
    regexp_literals: Vec<std::cell::OnceCell<Rc<crate::regex::Regex>>>,
    /// One [`CallSite`] per `Call`/`CallWithThis` site (the JIT→JIT fast call's callee cache).
    call_caches: Vec<CallSite>,
    /// Lazy, bounded runtime pins; never used to authorize baked optimizer pointers.
    call_refresh_pins: std::cell::RefCell<crate::fasthash::FastMap<u32, Option<CallPin>>>,
    /// One monomorphic identity cache per `New` site.
    construct_caches: Vec<std::cell::Cell<ConstructSite>>,
    /// Weak handles pinning every callee address a call cache has ever recorded (see [`CallIc`]),
    /// keyed by that address — one pin per distinct callee no matter how often sites refill, so a
    /// megamorphic site can't exhaust the budget for the whole chunk.
    call_pins: std::cell::RefCell<
        crate::fasthash::FastMap<usize, std::rc::Weak<std::cell::RefCell<crate::value::Object>>>,
    >,
    /// Guard data for speculatively inlined call sites (`Op::InlineGuard` indexes this).
    inline_targets: Vec<InlineTarget>,
    inline_frames: Option<inline_frames::Locations>,
    /// Allow one bytecode invocation to populate field feedback before
    /// the x64 compiler snapshots inline caches.
    #[cfg(lumen_x64)]
    pub(crate) field_warmup: std::cell::Cell<bool>,
    /// Machine-code runs of this chunk (the [`plan_inlines`] trigger counts these).
    pub(crate) jit_runs: std::cell::Cell<u32>,
    /// Whether the one-shot inline recompile has been attempted for this chunk.
    pub(crate) inline_attempted: std::cell::Cell<bool>,
    /// JS-thread receiver for an in-flight native compilation.
    #[cfg(all(
        target_arch = "x86_64",
        any(target_os = "macos", target_os = "linux", target_os = "windows")
    ))]
    pub(crate) pending_jit: std::cell::RefCell<Option<Box<crate::jit::x64::background::Pending>>>,
    /// Machine-code tier state: the compile result once attempted (`None` inside = the chunk
    /// cannot JIT — async, or an unsupported platform — and runs on the bytecode VM forever).
    pub(crate) jit: std::cell::OnceCell<Option<Rc<crate::jit::JitCode>>>,
}

type PropertySite<'a> = (&'a Rc<str>, &'a std::cell::Cell<IcState>);

#[derive(Clone, Copy)]
struct ArgumentsForwarder {
    initializer: u32,
    apply: u32,
    initializer_cache: u32,
    apply_cache: u32,
}

struct ForwarderRuntime {
    proto_hint: usize,
    init_path: IcState,
    apply_path: IcState,
    apply: std::rc::Weak<std::cell::RefCell<crate::value::Object>>,
    pin: std::rc::Weak<std::cell::RefCell<crate::value::Object>>,
    chunk: Rc<Chunk>,
}

impl Chunk {
    #[inline(always)]
    pub(crate) fn has_activation_properties(&self) -> bool {
        self.has_activation_properties
    }
    #[inline(always)]
    pub(crate) fn simple_params(&self) -> bool {
        self.simple_params
    }
    #[inline(always)]
    pub(crate) fn needs_compiled_frame(&self) -> bool {
        self.needs_compiled_frame
    }
    #[inline(always)]
    pub(crate) fn n_params(&self) -> usize {
        self.n_params
    }

    pub(crate) fn compiled_regexp_literal(
        &self,
        i: &mut Interp,
        pc: usize,
        body: u32,
        flags: u32,
    ) -> Result<Rc<crate::regex::Regex>, Abrupt> {
        if let Some(re) = self.regexp_literals[pc].get() {
            return Ok(re.clone());
        }
        let re = i.compiled_regexp(&self.names[body as usize], &self.names[flags as usize])?;
        let _ = self.regexp_literals[pc].set(re.clone());
        Ok(re)
    }

    fn make_regexp_literal(
        &self,
        i: &mut Interp,
        pc: usize,
        body: u32,
        flags: u32,
    ) -> Result<Value, Abrupt> {
        let re = self.compiled_regexp_literal(i, pc, body, flags)?;
        i.make_regexp_compiled(re)
    }

    #[inline]
    fn record_name(&self, _i: &Interp, cache: usize, value: &Value) {
        if let Value::Num(n) = value {
            if !n.is_nan() {
                self.name_num_bits[cache].set(n.to_bits());
                self.name_feedback[cache].set(NameFeedback::Number);
                return;
            }
        }
        #[cfg(target_arch = "x86_64")]
        if let Value::Obj(obj) = value {
            if let Some(view) = _i.typed_arrays.get(&(Rc::as_ptr(obj) as usize)) {
                self.name_feedback[cache].set(NameFeedback::View(view.kind));
                return;
            }
        }
        self.name_feedback[cache].set(NameFeedback::Empty);
    }

    /// Whether the body (or an inner arrow chain) reads `this`, so the caller must bind it.
    pub fn uses_this(&self) -> bool {
        self.uses_this || self.env_this
    }

    pub(crate) fn instance_capacity_hint(&self) -> usize {
        self.instance_capacity_hint
            .max(self.forwarded_capacity_hint.get()) as usize
    }
    pub(crate) fn note_forwarded_capacity(&self, capacity: usize) {
        self.forwarded_capacity_hint
            .set(self.forwarded_capacity_hint.get().max(capacity as u8));
    }
    pub(crate) fn construct_cache(&self, cache: u32) -> ConstructSite {
        self.construct_caches[cache as usize].get()
    }
    pub(crate) fn fill_construct_cache(
        &self,
        cache: u32,
        entry: ConstructSite,
        constructor: &crate::value::Gc,
    ) {
        self.construct_caches[cache as usize].set(entry);
        self.call_pins
            .borrow_mut()
            .entry(entry.call.callee)
            .or_insert_with(|| Rc::downgrade(constructor));
    }
    /// Whether calls need a real activation environment (captured locals / lexical `this`).
    fn makes_env(&self) -> bool {
        !self.cap_inits.is_empty() || self.env_this
    }

    /// Whether the bare JIT-to-JIT moved-frame path must stand down. Materialized arguments
    /// and rest arrays need call-entry setup even without an activation scope.
    fn needs_env(&self) -> bool {
        self.makes_env() || self.arguments_slot.is_some() || self.rest_slot.is_some()
    }

    /// Normalize actual arguments for parameter binding. Rest arrays use the callee realm's
    /// intrinsic Array prototype and are shared by the slot and any captured parameter binding.
    pub(crate) fn prepare_parameters<'a>(
        &self,
        i: &Interp,
        args: &'a [Value],
    ) -> std::borrow::Cow<'a, [Value]> {
        let Some(rest) = self.rest_slot else {
            return std::borrow::Cow::Borrowed(args);
        };
        let rest = rest as usize;
        let mut params = Vec::with_capacity(rest + 1);
        params.extend_from_slice(&args[..rest.min(args.len())]);
        params.resize(rest, Value::Undefined);
        params.push(i.make_array(args.get(rest..).unwrap_or_default().to_vec()));
        std::borrow::Cow::Owned(params)
    }

    /// Build the activation environment for one call: a fresh scope under `env` holding exactly
    /// the captured bindings (and `this` when an inner arrow chain reads it). Free names and
    /// `MakeClosure` environments route through it. Returns `env` untouched when nothing is
    /// captured — closures then capture the definition env directly, which resolves identically
    /// because none of their free names are outer locals.
    fn make_run_env(&self, i: &Interp, env: &Env, this_val: &Value, args: &[Value]) -> Env {
        match &self.activation_layout {
            Some(layout) => layout.make_env(self, i, env, this_val, args),
            None => env.clone(),
        }
    }
}

impl std::fmt::Debug for Chunk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Chunk({} ops, {} slots)", self.ops.len(), self.n_slots)
    }
}

// ---------------------------------------------------------------------------------------------
// Capture analysis
// ---------------------------------------------------------------------------------------------

/// Which names the body's *inner functions* can resolve to the outer function's locals — the set
/// that must live in a real activation environment instead of VM slots. Also whether any inner
/// arrow chain reads the outer `this`.
///
/// Soundness rule: a name wrongly treated as local to an inner function would silently resolve
/// past the activation to the wrong binding, so everything not fully understood returns `None`
/// (direct eval, `with`, sloppy block function declarations, module syntax, …) and the caller
/// bails to the tree-walker.
struct CaptureScan {
    /// Declared-name scopes, innermost last, each tagged with the function-nesting depth it
    /// belongs to (0 = the function being compiled) and its push serial.
    scopes: Vec<(FastSet<String>, u32, u32)>,
    /// Track uses of the private name separately from parameters and declarations
    /// that shadow it. Only an uncaptured, unshadowed self binding gets a slot.
    self_name: Option<String>,
    self_referenced: bool,
    self_shadowed: bool,
    self_tail: bool,
    fn_depth: u32,
    /// Names resolving from depth > 0 to a depth-0 scope.
    captured: FastSet<String>,
    /// Names declared by a depth-0 scope that is NOT the function's top scope (block lexicals,
    /// for-head lexicals, catch params). If one of these is captured, per-block binding
    /// freshness matters — unless the name qualifies for activation homing (see
    /// `candidates`), the caller bails.
    depth0_inner_decls: FastSet<String>,
    /// Activation-homing candidates: a `let` or `const` declared by a once-per-call depth-0 scope
    /// (a block/switch outside every loop — freshness never matters) with no ENCLOSING
    /// declaration of the same name (an enclosing slot would wrongly shadow the env binding
    /// inside the block). Store the declaring scope serial and constness. Declarations nested
    /// inside the candidate's scope are fine (their slots shadow the env binding correctly);
    /// any other same-name declaration poisons the entry. At the end a candidate homes only
    /// if every capture of the name resolved through ITS scope (see `captured_serials`) and
    /// the name was never a free/global reference.
    candidates: FastMap<String, (u32, bool)>,
    // Sibling const heads may reuse a spelling. Each loop creates its
    // own per-iteration binding, so their captures need not share a slot.
    const_heads: FastMap<String, Vec<u32>>,
    /// Names that ever entered (or were disqualified from) candidacy — a second same-name
    /// once-per-call lexical cannot home (both would map to ONE activation binding).
    ever_candidates: FastSet<String>,
    /// For candidate names: the scope serials their captures resolved through.
    captured_serials: FastMap<String, FastSet<u32>>,
    /// Names referenced somewhere they did NOT resolve to a scope (free/global uses).
    free_refs: FastSet<String>,
    /// Innermost loop nesting at the current walk position (for-head scopes and every scope
    /// pushed inside a loop body are never homable).
    loop_depth: u32,
    /// Scope-push counter (the serial stored per scope for capture attribution).
    next_serial: u32,
    /// Whether `this` is read from an inner arrow chain rooted at the outer function.
    env_this: bool,
    /// Arrow-ness of each enclosing function on the current path (index 0 = the outer function).
    arrow_path: Vec<bool>,
}

/// Collect every binding a `Pattern` introduces.
fn pat_idents(p: &Pattern, out: &mut FastSet<String>) {
    visit_pattern_names(p, &mut |name| {
        out.insert(name.clone());
    });
}

fn visit_pattern_names(p: &Pattern, visit: &mut impl FnMut(&String)) {
    match p {
        Pattern::Ident(n) => {
            visit(n);
        }
        Pattern::Array(elems) => {
            for e in elems {
                match e {
                    ArrayPatElem::Hole => {}
                    ArrayPatElem::Elem { pattern, .. } => visit_pattern_names(pattern, visit),
                    ArrayPatElem::Rest(p) => visit_pattern_names(p, visit),
                }
            }
        }
        Pattern::Object(o) => {
            for pr in &o.props {
                visit_pattern_names(&pr.value, visit);
            }
            if let Some(r) = &o.rest {
                visit(r);
            }
        }
        Pattern::Member(_) => {}
    }
}

/// Collect the function-scoped `var` names (and direct top-level function-declaration names) of a
/// body: recurses through blocks/loops/switch/try but never into nested functions or classes.
/// `top` distinguishes direct body statements (whose FuncDecls hoist) from block-level ones.
/// Returns false on a construct whose hoisting we don't model (sloppy Annex B block functions).
fn hoisted_vars(stmts: &[Stmt], top: bool, strict: bool, out: &mut FastSet<String>) -> bool {
    for s in stmts {
        if !hoisted_vars_stmt(s, top, strict, out) {
            return false;
        }
    }
    true
}

fn hoisted_vars_stmt(s: &Stmt, top: bool, strict: bool, out: &mut FastSet<String>) -> bool {
    match s {
        Stmt::VarDecl {
            kind: DeclKind::Var,
            decls,
        } => {
            for (p, _) in decls {
                pat_idents(p, out);
            }
            true
        }
        Stmt::FuncDecl(f) => {
            if top {
                if let Some(n) = &f.name {
                    out.insert(n.clone());
                }
                true
            } else {
                // Block-level function declaration: strict = block-scoped lexical (handled by the
                // block scope in the walker); sloppy = Annex B promotion we don't model — bail.
                strict
            }
        }
        Stmt::Block(b) => hoisted_vars(b, false, strict, out),
        Stmt::If { cons, alt, .. } => {
            hoisted_vars_stmt(cons, false, strict, out)
                && alt
                    .as_deref()
                    .map(|a| hoisted_vars_stmt(a, false, strict, out))
                    .unwrap_or(true)
        }
        Stmt::While { body, .. } | Stmt::DoWhile { body, .. } | Stmt::Labeled { body, .. } => {
            hoisted_vars_stmt(body, false, strict, out)
        }
        Stmt::For { init, body, .. } => {
            if let Some(ForInit::VarDecl {
                kind: DeclKind::Var,
                decls,
            }) = init.as_deref()
            {
                for (p, _) in decls {
                    pat_idents(p, out);
                }
            }
            hoisted_vars_stmt(body, false, strict, out)
        }
        Stmt::ForInOf {
            decl, left, body, ..
        } => {
            if matches!(decl, Some(DeclKind::Var)) {
                pat_idents(left, out);
            }
            hoisted_vars_stmt(body, false, strict, out)
        }
        Stmt::Try {
            block,
            handler,
            finalizer,
        } => {
            hoisted_vars(block, false, strict, out)
                && handler
                    .as_deref()
                    .map(|(_, b)| hoisted_vars(b, false, strict, out))
                    .unwrap_or(true)
                && finalizer
                    .as_ref()
                    .map(|b| hoisted_vars(b, false, strict, out))
                    .unwrap_or(true)
        }
        Stmt::Switch { cases, .. } => cases
            .iter()
            .all(|c| hoisted_vars(&c.body, false, strict, out)),
        _ => true,
    }
}

impl CaptureScan {
    /// Collect captures, lexical this, block bindings and the need for a self slot.
    fn run(
        func: &Function,
    ) -> Option<(
        FastSet<String>,
        bool,
        Vec<(String, bool)>,
        bool,
        FastSet<String>,
    )> {
        let mut sc = CaptureScan {
            scopes: Vec::new(),
            self_name: func.is_fn_expr.then(|| func.name.clone()).flatten(),
            self_referenced: false,
            self_shadowed: false,
            self_tail: false,
            fn_depth: 0,
            captured: Default::default(),
            depth0_inner_decls: Default::default(),
            candidates: Default::default(),
            const_heads: Default::default(),
            ever_candidates: Default::default(),
            captured_serials: Default::default(),
            free_refs: Default::default(),
            loop_depth: 0,
            next_serial: 0,
            env_this: false,
            arrow_path: vec![func.is_arrow],
        };
        sc.fn_body(func)?;
        // A read-only self binding can live in a local. Captures need a real
        // environment, and defaults run before the normal body prologue.
        if sc.self_referenced
            && (sc.self_shadowed
                || (func.is_strict && sc.self_tail)
                || func.is_async
                || func.is_arrow
                || func.params.iter().any(|p| p.default.is_some())
                || sc.captured.contains(func.name.as_ref()?))
        {
            return None;
        }
        // A captured name declared by an inner depth-0 scope needs per-block freshness —
        // except a candidate whose EVERY capture resolved through its own scope (a same-name
        // capture through any other binding — a for-of head, another block — captured a
        // DIFFERENT binding, which one activation slot can't express), which the compiler
        // homes activation-wide instead.
        let mut homed = Vec::new();
        let mut loop_consts = FastSet::default();
        for n in &sc.captured {
            if sc.depth0_inner_decls.contains(n) {
                // All captures must belong to eligible, disjoint loop heads.
                // Other declarations invalidate the recorded list in push_scope.
                if !sc.free_refs.contains(n)
                    && sc.const_heads.get(n).is_some_and(|heads| {
                        sc.captured_serials.get(n).is_some_and(|set| {
                            set.iter().all(|serial| heads.binary_search(serial).is_ok())
                        })
                    })
                {
                    loop_consts.insert(n.clone());
                    continue;
                }
                let &(serial, is_const) = sc.candidates.get(n)?;
                let ok = !sc.free_refs.contains(n)
                    && sc
                        .captured_serials
                        .get(n)
                        .is_some_and(|set| set.len() == 1 && set.contains(&serial));
                if !ok {
                    return None;
                }
                homed.push((n.clone(), is_const));
            }
        }
        // Homed names leave `captured`: the remaining consumers (param/var/body-lexical
        // homing, the for-of gates) concern OTHER bindings of the name, and any same-name
        // binding that could conflict already poisoned candidacy above.
        for n in homed.iter().map(|(name, _)| name).chain(&loop_consts) {
            sc.captured.remove(n);
        }
        homed.sort(); // deterministic cap_init order
        Some((
            sc.captured,
            sc.env_this,
            homed,
            sc.self_referenced,
            loop_consts,
        ))
    }

    fn push_scope(&mut self, names: FastSet<String>) {
        self.push_scope_lexicals(names, Default::default());
    }

    /// Eligible block bindings carry their constness into the activation.
    fn push_scope_lexicals(&mut self, names: FastSet<String>, eligible: FastMap<String, bool>) {
        let serial = self.next_serial;
        self.next_serial += 1;
        if self.fn_depth == 0 && !self.scopes.is_empty() {
            for n in &names {
                self.const_heads.remove(n);
                self.depth0_inner_decls.insert(n.clone());
                let enclosed = self.scopes.iter().any(|(s, _, _)| s.contains(n));
                if self.loop_depth == 0
                    && eligible.contains_key(n)
                    && !enclosed
                    && self.ever_candidates.insert(n.clone())
                {
                    self.candidates.insert(n.clone(), (serial, eligible[n]));
                } else {
                    // A non-qualifying declaration doesn't poison an existing candidate: a
                    // later same-name SLOT declaration (nested or sibling) shadows the env
                    // binding correctly, and a capture through it fails the serial check in
                    // `run`. It does block FUTURE candidacy — the pending-consumption scheme
                    // in the compiler requires the candidate to be the walk-order-FIRST
                    // block-lexical declaration of its name.
                    self.ever_candidates.insert(n.clone());
                }
            }
        } else if self.fn_depth == 0 {
            // The function's top scope: params/vars/body lexicals block all same-name
            // candidacy (they'd be enclosing declarations).
            for n in &names {
                self.ever_candidates.insert(n.clone());
            }
        }
        self.scopes.push((names, self.fn_depth, serial));
    }

    /// Walk a whole function: params + hoisted vars + top-level lexicals in one scope, then body.
    fn fn_body(&mut self, func: &Function) -> Option<()> {
        let mut names = FastSet::default();
        for p in &func.params {
            pat_idents(&p.pattern, &mut names);
        }
        if !func.is_arrow {
            names.insert("arguments".to_string());
        }
        // An inner function's parameter expressions can capture our locals
        // even if that function stays interpreted. Scan them before its body
        // declarations enter scope, matching the separate parameter environment.
        if self.fn_depth > 0 && crate::interpreter::params_have_expr(&func.params) {
            if let Some(name) = func.name.as_ref().filter(|_| func.is_fn_expr) {
                names.insert(name.clone());
            }
            self.push_scope(names);
            self.parameter_exprs(func)?;
            names = self.scopes.pop()?.0;
        }
        if !hoisted_vars(&func.body, true, func.is_strict, &mut names) {
            return None;
        }
        self.declare_lexicals(&func.body, &mut names);
        if func.is_fn_expr {
            if let Some(n) = &func.name {
                if !names.insert(n.clone()) && self.fn_depth == 0 {
                    self.self_shadowed = true;
                }
            }
        }
        if self.fn_depth == 0 && !parameters::object_defaults_safe(func, &names) {
            return None;
        }
        self.push_scope(names);
        if self.fn_depth == 0 {
            self.parameter_exprs(func)?;
        }
        for s in &func.body {
            self.stmt(s)?;
        }
        self.scopes.pop();
        Some(())
    }

    fn parameter_exprs(&mut self, func: &Function) -> Option<()> {
        for p in &func.params {
            self.pat_decl_exprs(&p.pattern)?;
            if let Some(d) = &p.default {
                self.expr(d)?;
            }
        }
        Some(())
    }

    /// Add a statement list's block-scoped declarations (let/const/class, strict block functions).
    fn declare_lexicals(&self, stmts: &[Stmt], out: &mut FastSet<String>) {
        self.collect_lexicals(stmts, out, &mut Default::default());
    }

    fn collect_lexicals(
        &self,
        stmts: &[Stmt],
        out: &mut FastSet<String>,
        eligible: &mut FastMap<String, bool>,
    ) {
        for s in stmts {
            match s {
                Stmt::VarDecl { kind, decls } if !matches!(kind, DeclKind::Var) => {
                    let can_home = self.fn_depth == 0
                        && self.loop_depth == 0
                        && matches!(kind, DeclKind::Let | DeclKind::Const);
                    for (pattern, _) in decls {
                        visit_pattern_names(pattern, &mut |name| {
                            out.insert(name.clone());
                            if can_home {
                                eligible.insert(name.clone(), matches!(kind, DeclKind::Const));
                            }
                        });
                    }
                }
                Stmt::ClassDecl(c) => {
                    if let Some(n) = &c.name {
                        out.insert(n.clone());
                    }
                }
                Stmt::FuncDecl(f) => {
                    // Only reached for *block-level* declarations (top-level ones are in the
                    // hoisted set); strict mode makes them block lexicals. (Sloppy already bailed
                    // in hoisted_vars.)
                    if let Some(n) = &f.name {
                        out.insert(n.clone());
                    }
                }
                _ => {}
            }
        }
    }

    fn block(&mut self, stmts: &[Stmt]) -> Option<()> {
        let mut names = FastSet::default();
        let mut eligible = FastMap::default();
        self.collect_lexicals(stmts, &mut names, &mut eligible);
        self.push_scope_lexicals(names, eligible);
        for s in stmts {
            self.stmt(s)?;
        }
        self.scopes.pop();
        Some(())
    }

    fn reference(&mut self, name: &str) {
        if self.self_name.as_deref() == Some(name) {
            self.self_referenced = true;
        }
        for (scope, depth, serial) in self.scopes.iter().rev() {
            if scope.contains(name) {
                if *depth == 0 && self.fn_depth > 0 {
                    self.captured.insert(name.to_string());
                    self.captured_serials
                        .entry(name.to_string())
                        .or_default()
                        .insert(*serial);
                }
                return;
            }
        }
        // Unresolved: a global/free name of the whole compilation — nothing to capture, but
        // it poisons activation homing for a like-named block lexical (whose env binding
        // would wrongly shadow the global for this reference).
        self.free_refs.insert(name.to_string());
    }

    /// Walk a pattern in *assignment* position (destructuring assignment): idents are references.
    fn pat_targets(&mut self, p: &Pattern) -> Option<()> {
        match p {
            Pattern::Ident(n) => {
                self.reference(n);
                Some(())
            }
            Pattern::Array(elems) => {
                for e in elems {
                    match e {
                        ArrayPatElem::Hole => {}
                        ArrayPatElem::Elem { pattern, default } => {
                            self.pat_targets(pattern)?;
                            if let Some(d) = default {
                                self.expr(d)?;
                            }
                        }
                        ArrayPatElem::Rest(p) => self.pat_targets(p)?,
                    }
                }
                Some(())
            }
            Pattern::Object(o) => {
                for pr in &o.props {
                    if let PropKey::Computed(k) = &pr.key {
                        self.expr(k)?;
                    }
                    self.pat_targets(&pr.value)?;
                    if let Some(d) = &pr.default {
                        self.expr(d)?;
                    }
                }
                if let Some(r) = &o.rest {
                    self.reference(r);
                }
                Some(())
            }
            Pattern::Member(e) => self.expr(e),
        }
    }

    /// Walk the expressions inside a *declaration* pattern (defaults, computed keys); the idents
    /// themselves were declared by the enclosing scope construction.
    fn pat_decl_exprs(&mut self, p: &Pattern) -> Option<()> {
        match p {
            Pattern::Ident(_) => Some(()),
            Pattern::Array(elems) => {
                for e in elems {
                    match e {
                        ArrayPatElem::Hole => {}
                        ArrayPatElem::Elem { pattern, default } => {
                            self.pat_decl_exprs(pattern)?;
                            if let Some(d) = default {
                                self.expr(d)?;
                            }
                        }
                        ArrayPatElem::Rest(p) => self.pat_decl_exprs(p)?,
                    }
                }
                Some(())
            }
            Pattern::Object(o) => {
                for pr in &o.props {
                    if let PropKey::Computed(k) = &pr.key {
                        self.expr(k)?;
                    }
                    self.pat_decl_exprs(&pr.value)?;
                    if let Some(d) = &pr.default {
                        self.expr(d)?;
                    }
                }
                Some(())
            }
            Pattern::Member(e) => self.expr(e),
        }
    }

    fn stmt(&mut self, s: &Stmt) -> Option<()> {
        match s {
            Stmt::Expr(e) | Stmt::Throw(e) => self.expr(e),
            Stmt::VarDecl { decls, .. } => {
                for (p, init) in decls {
                    self.pat_decl_exprs(p)?;
                    if let Some(e) = init {
                        self.expr(e)?;
                    }
                }
                Some(())
            }
            Stmt::FuncDecl(f) => self.inner_fn(f),
            Stmt::Return(e) => {
                if let Some(e) = e {
                    // Strict tail calls rely on the interpreter trampoline.
                    // Include every expression form that eval_return_expr
                    // can descend into, even for an indirect call.
                    if self.fn_depth == 0 && self.self_name.is_some() {
                        self.self_tail |= matches!(
                            e,
                            Expr::Call { .. }
                                | Expr::TaggedTemplate { .. }
                                | Expr::Cond { .. }
                                | Expr::Logical { .. }
                                | Expr::Seq(_)
                                | Expr::Paren(_)
                        );
                    }
                    self.expr(e)?;
                }
                Some(())
            }
            Stmt::If { test, cons, alt } => {
                self.expr(test)?;
                self.stmt(cons)?;
                if let Some(a) = alt {
                    self.stmt(a)?;
                }
                Some(())
            }
            Stmt::Block(b) => self.block(b),
            Stmt::While { test, body } => {
                self.expr(test)?;
                self.loop_depth += 1;
                let r = self.stmt(body);
                self.loop_depth -= 1;
                r
            }
            Stmt::DoWhile { body, test } => {
                self.loop_depth += 1;
                let r = self.stmt(body);
                self.loop_depth -= 1;
                r?;
                self.expr(test)
            }
            Stmt::For {
                init,
                test,
                update,
                body,
            } => {
                let mut names = FastSet::default();
                if let Some(ForInit::VarDecl {
                    kind: DeclKind::Let | DeclKind::Const,
                    decls,
                }) = init.as_deref()
                {
                    for (p, _) in decls {
                        pat_idents(p, &mut names);
                    }
                }
                // The head scope itself counts as in-loop: its lexicals are per-iteration
                // fresh, never once-per-call.
                self.loop_depth += 1;
                self.push_scope(names);
                let r = (|| {
                    match init.as_deref() {
                        Some(ForInit::VarDecl { decls, .. }) => {
                            for (p, e) in decls {
                                self.pat_decl_exprs(p)?;
                                if let Some(e) = e {
                                    self.expr(e)?;
                                }
                            }
                        }
                        Some(ForInit::Expr(e)) => self.expr(e)?,
                        None => {}
                    }
                    if let Some(t) = test {
                        self.expr(t)?;
                    }
                    if let Some(u) = update {
                        self.expr(u)?;
                    }
                    self.stmt(body)
                })();
                self.scopes.pop();
                self.loop_depth -= 1;
                r
            }
            Stmt::ForInOf {
                decl,
                left,
                right,
                body,
                of,
                ..
            } => {
                self.expr(right)?;
                let mut names = FastSet::default();
                match decl {
                    Some(
                        DeclKind::Let | DeclKind::Const | DeclKind::Using | DeclKind::AwaitUsing,
                    ) => {
                        pat_idents(left, &mut names);
                    }
                    Some(DeclKind::Var) => {} // already in the hoisted set
                    None => {}
                }
                self.loop_depth += 1;
                let candidate = match left.as_ref() {
                    Pattern::Ident(name)
                        if *of
                            && self.fn_depth == 0
                            && matches!(decl, Some(DeclKind::Const))
                            && (!self.ever_candidates.contains(name)
                                || self.const_heads.contains_key(name))
                            && !self.scopes.iter().any(|(s, _, _)| s.contains(name)) =>
                    {
                        // Save previously validated siblings across push_scope,
                        // which invalidates any same-name declaration by default.
                        Some((name, self.const_heads.remove(name).unwrap_or_default()))
                    }
                    _ => None,
                };
                let serial = self.next_serial;
                self.push_scope(names);
                if let Some((name, mut heads)) = candidate {
                    heads.push(serial);
                    self.const_heads.insert(name.clone(), heads);
                }
                let r = (|| {
                    if decl.is_none() {
                        self.pat_targets(left)?;
                    } else {
                        self.pat_decl_exprs(left)?;
                    }
                    self.stmt(body)
                })();
                self.scopes.pop();
                self.loop_depth -= 1;
                r
            }
            Stmt::Break(_) | Stmt::Continue(_) | Stmt::Empty | Stmt::Debugger => Some(()),
            Stmt::Try {
                block,
                handler,
                finalizer,
            } => {
                self.block(block)?;
                if let Some((param, body)) = handler.as_deref() {
                    let mut param_names = FastSet::default();
                    if let Some(p) = param {
                        pat_idents(p, &mut param_names);
                    }
                    self.push_scope(param_names);
                    let r = (|| {
                        if let Some(p) = param {
                            self.pat_decl_exprs(p)?;
                        }
                        let mut body_names = FastSet::default();
                        self.declare_lexicals(body, &mut body_names);
                        self.push_scope(body_names);
                        let br = (|| {
                            for s in body {
                                self.stmt(s)?;
                            }
                            Some(())
                        })();
                        self.scopes.pop();
                        br
                    })();
                    self.scopes.pop();
                    r?;
                }
                if let Some(f) = finalizer {
                    self.block(f)?;
                }
                Some(())
            }
            Stmt::Switch { disc, cases } => {
                self.expr(disc)?;
                let mut names = FastSet::default();
                let mut eligible = FastMap::default();
                for c in cases {
                    self.collect_lexicals(&c.body, &mut names, &mut eligible);
                }
                self.push_scope_lexicals(names, eligible);
                let r = (|| {
                    for c in cases {
                        if let Some(t) = &c.test {
                            self.expr(t)?;
                        }
                        for s in &c.body {
                            self.stmt(s)?;
                        }
                    }
                    Some(())
                })();
                self.scopes.pop();
                r
            }
            Stmt::Labeled { body, .. } => self.stmt(body),
            Stmt::ClassDecl(c) => self.class(c),
            // `with`, modules, and anything else unrecognized: unanalyzable.
            _ => None,
        }
    }

    /// Enter an inner function (declaration, expression, method, accessor…).
    fn inner_fn(&mut self, f: &Function) -> Option<()> {
        self.fn_depth += 1;
        self.arrow_path.push(f.is_arrow);
        let r = self.fn_body(f);
        self.arrow_path.pop();
        self.fn_depth -= 1;
        r
    }

    fn class(&mut self, c: &Class) -> Option<()> {
        // Decorators evaluate in the enclosing scope; the class's own binding scope opens
        // before evaluating heritage (`extends ...`) and computed keys (at current depth),
        // while method bodies / field initializers / static blocks run at inner-function depth.
        for d in &c.decorators {
            self.expr(d)?;
        }
        let mut names = FastSet::default();
        if let Some(n) = &c.name {
            names.insert(n.clone());
        }
        self.push_scope(names);
        let r = (|| {
            if let Some(sc) = &c.superclass {
                self.expr(sc)?;
            }
            for m in &c.members {
                for d in &m.decorators {
                    self.expr(d)?;
                }
                if let PropKey::Computed(k) = &m.key {
                    self.expr(k)?;
                }
                if let Some(f) = &m.func {
                    self.inner_fn(f)?;
                }
                if let Some(v) = &m.value {
                    // Field initializers run in an implicit method with its own `this` (the
                    // instance) — inner depth, and NOT part of any outer arrow chain.
                    self.fn_depth += 1;
                    self.arrow_path.push(false);
                    let r = self.expr(v);
                    self.arrow_path.pop();
                    self.fn_depth -= 1;
                    r?;
                }
            }
            Some(())
        })();
        self.scopes.pop();
        r
    }

    fn expr(&mut self, e: &Expr) -> Option<()> {
        match e {
            Expr::Num(_)
            | Expr::BigInt(_)
            | Expr::Str(_)
            | Expr::Bool(_)
            | Expr::Null
            | Expr::Undefined
            | Expr::Regex { .. }
            | Expr::NewTarget
            | Expr::ImportMeta => Some(()),
            Expr::This | Expr::Super => {
                // A super property also uses the lexical receiver, even without explicit this.
                // `this` read through an unbroken arrow chain from the outer function observes
                // the outer `this` — the activation must carry it.
                if self.fn_depth > 0 && self.arrow_path[1..].iter().all(|a| *a) {
                    self.env_this = true;
                }
                Some(())
            }
            Expr::Ident(n) => {
                self.reference(n);
                Some(())
            }
            Expr::Paren(i) | Expr::ToStr(i) | Expr::Await(i) | Expr::OptionalChain(i) => {
                self.expr(i)
            }
            Expr::Array(elems) => {
                for el in elems {
                    match el {
                        ArrayElem::Item(e) | ArrayElem::Spread(e) => self.expr(e)?,
                        ArrayElem::Hole => {}
                    }
                }
                Some(())
            }
            Expr::Object(props) => {
                // Cover and prototype setter forms cannot be lowered by
                // object_literal. Avoid analyzing their nested closures only to discard
                // that work during lowering. Inner functions still need the full capture
                // walk: the enclosing function can compile while those bodies interpret.
                if self.fn_depth == 0
                    && props
                        .iter()
                        .any(|p| matches!(p, PropDef::Cover { .. } | PropDef::Proto(_)))
                {
                    return None;
                }
                for p in props {
                    match p {
                        PropDef::KeyValue { key, value } | PropDef::Cover { key, value } => {
                            if let PropKey::Computed(k) = key {
                                self.expr(k)?;
                            }
                            self.expr(value)?;
                        }
                        PropDef::Method { key, func }
                        | PropDef::Getter { key, func }
                        | PropDef::Setter { key, func } => {
                            if let PropKey::Computed(k) = key {
                                self.expr(k)?;
                            }
                            self.inner_fn(func)?;
                        }
                        PropDef::Spread(e) | PropDef::Proto(e) => self.expr(e)?,
                    }
                }
                Some(())
            }
            Expr::Func(f) => self.inner_fn(f),
            Expr::Class(c) => self.class(c),
            Expr::Yield { arg, .. } => {
                if let Some(a) = arg {
                    self.expr(a)?;
                }
                Some(())
            }
            Expr::Unary { arg, .. } | Expr::Update { arg, .. } => self.expr(arg),
            Expr::Binary { left, right, .. } | Expr::Logical { left, right, .. } => {
                self.expr(left)?;
                self.expr(right)
            }
            Expr::Assign { target, value, .. } => {
                // A destructuring assignment target is a pattern of references.
                match &**target {
                    Expr::Array(_) | Expr::Object(_) => {
                        // Reinterpreting the literal as a pattern is the parser's job; walking it
                        // as an expression visits the same identifiers (Cover handles defaults).
                        self.expr(target)?;
                    }
                    t => self.expr(t)?,
                }
                self.expr(value)
            }
            Expr::Cond { test, cons, alt } => {
                self.expr(test)?;
                self.expr(cons)?;
                self.expr(alt)
            }
            Expr::Call { callee, args, .. } => {
                // Direct eval inside any nested function could name arbitrary outer locals.
                if matches!(&**callee, Expr::Ident(n) if n == "eval") {
                    return None;
                }
                self.expr(callee)?;
                for a in args.iter() {
                    match a {
                        ArrayElem::Item(e) | ArrayElem::Spread(e) => self.expr(e)?,
                        ArrayElem::Hole => {}
                    }
                }
                Some(())
            }
            Expr::New { callee, args } => {
                self.expr(callee)?;
                for a in args.iter() {
                    match a {
                        ArrayElem::Item(e) | ArrayElem::Spread(e) => self.expr(e)?,
                        ArrayElem::Hole => {}
                    }
                }
                Some(())
            }
            Expr::Member { obj, .. } => self.expr(obj),
            Expr::Index { obj, index, .. } => {
                self.expr(obj)?;
                self.expr(index)
            }
            Expr::Seq(es) => {
                for e in es {
                    self.expr(e)?;
                }
                Some(())
            }
            Expr::TaggedTemplate { tag, parts } => {
                self.expr(tag)?;
                for s in parts.subs.iter() {
                    self.expr(s)?;
                }
                Some(())
            }
            Expr::PrivateIn { obj, .. } => self.expr(obj),
            Expr::ImportCall { spec, options, .. } => {
                self.expr(spec)?;
                if let Some(o) = options {
                    self.expr(o)?;
                }
                Some(())
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Compiler
// ---------------------------------------------------------------------------------------------

/// Compile `func` whole, or `None` if it uses anything outside the v0 subset.
pub fn compile(func: &Function) -> Option<Rc<Chunk>> {
    if let Some(image) = func.body.take_cold_image() {
        if let Some(chunk) = cache::load(func, &image) {
            return Some(chunk);
        }
    }
    if let Some((bytes, range)) = func.body.bytecode_image() {
        if let Some(chunk) = cache::restore(func, &bytes, range) {
            return Some(chunk);
        }
    }
    compile_inner(func, &Default::default(), None)
}

thread_local! {
    /// Set only by [`compile_generator`]: generator chunks must never reach `func.code`, where
    /// ordinary call paths and call caches would run the body synchronously.
    static GENERATOR_COMPILE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Compile a sync generator body for [`VmCoro`]. The caller owns the result (side table).
pub(crate) fn compile_generator(func: &Function) -> Option<Rc<Chunk>> {
    if !func.is_generator || func.is_async {
        return None;
    }
    GENERATOR_COMPILE.with(|g| g.set(true));
    let chunk = compile_inner(func, &Default::default(), None);
    GENERATOR_COMPILE.with(|g| g.set(false));
    chunk
}

/// Second-stage compile: same as [`compile`], with hot monomorphic callees from `plan` spliced
/// inline at their call sites (guarded; see [`plan_inlines`]).
pub(crate) fn compile_with_inlines(
    func: &Function,
    plan: &crate::fasthash::FastMap<u32, InlinePlanEntry>,
    hot: &Chunk,
) -> Option<Rc<Chunk>> {
    let seed = std::env::var_os("LUMEN_JIT_NO_CACHE_SEED")
        .is_none()
        .then_some(hot);
    let compiled = compile_inner(func, plan, seed)?;
    inline_plan::compiled::record(func, &compiled);
    Some(compiled)
}

fn property_cache_seeds(chunk: &Chunk) -> Vec<(Rc<str>, [IcState; PROP_IC_WAYS])> {
    chunk
        .ops
        .iter()
        .filter_map(|op| {
            let (name, cache) = match *op {
                Op::GetProp(n, c)
                | Op::GetPropThis(n, c)
                | Op::SetProp(n, c)
                | Op::SetPropDrop(n, c)
                | Op::SetPropThisDrop(n, c)
                | Op::AppendProp(n, c)
                | Op::GetMethod(n, c) => (n, c),
                Op::GetPropLocal(_, n, c) | Op::SetPropLocalDrop(_, n, c) => (n, c),
                Op::UpdateProp(n, c, _) => (n, c),
                _ => return None,
            };
            let states = std::array::from_fn(|way| chunk.caches[cache as usize + way].get());
            Some((chunk.names[name as usize].clone(), states))
        })
        .collect()
}

type NamePin = Option<std::rc::Weak<std::cell::RefCell<crate::interpreter::Scope>>>;
// Hints alone never authorize a load. Code checks the current receiver,
// element kind and bounds, or checks the current Number bits.
#[derive(Clone, Copy)]
enum NameFeedback {
    Empty,
    Number,
    #[cfg(target_arch = "x86_64")]
    View(crate::value::TaKind),
}
type NameSeed = (Rc<str>, NameIc, NamePin, NameFeedback, u64);
type CallPin = std::rc::Weak<std::cell::RefCell<crate::value::Object>>;

struct CallSeed {
    entries: [CallIc; CALL_IC_WAYS],
    next: u8,
    pins: Vec<(usize, CallPin)>,
}

fn name_cache_seeds(chunk: &Chunk) -> Vec<NameSeed> {
    let pins = chunk.name_pins.borrow();
    chunk
        .ops
        .iter()
        .filter_map(|op| {
            let (name, cache) = match *op {
                Op::LoadName(n, c)
                | Op::LoadNameForCall(n, c)
                | Op::StoreNameCached(n, c)
                | Op::UpdateNameCached(n, c, _) => (n, c as usize),
                _ => return None,
            };
            Some((
                chunk.names[name as usize].clone(),
                chunk.name_caches[cache].get(),
                pins[cache].clone(),
                chunk.name_feedback[cache].get(),
                chunk.name_num_bits[cache].get(),
            ))
        })
        .collect()
}

fn call_cache_seeds(chunk: &Chunk) -> Vec<CallSeed> {
    let pins = chunk.call_pins.borrow();
    chunk
        .ops
        .iter()
        .filter_map(|op| {
            let cache = match *op {
                Op::Call(_, cache) | Op::CallWithThis(_, cache) => cache as usize,
                _ => return None,
            };
            let site = chunk.call_caches.get(cache)?;
            let entries = std::array::from_fn(|way| {
                let entry = site.entries[way].get();
                if entry.callee == 0 || pins.contains_key(&entry.callee) {
                    entry
                } else {
                    CallIc::EMPTY
                }
            });
            let mut seed_pins = Vec::new();
            for entry in entries {
                if entry.callee == 0 || seed_pins.iter().any(|(callee, _)| *callee == entry.callee)
                {
                    continue;
                }
                if let Some(pin) = pins.get(&entry.callee) {
                    seed_pins.push((entry.callee, pin.clone()));
                }
            }
            Some(CallSeed {
                entries,
                next: site.next.get(),
                pins: seed_pins,
            })
        })
        .collect()
}

fn compile_inner(
    func: &Function,
    plan: &crate::fasthash::FastMap<u32, InlinePlanEntry>,
    hot: Option<&Chunk>,
) -> Option<Rc<Chunk>> {
    let (c, hint) = compile_parts(func, plan, hot, false)?;
    Some(Rc::new(finish_chunk(c, hint, func)))
}

// Disk images need the lowered instructions, not a second set of runtime
// caches, JIT plans or per-op feedback cells.
fn compile_parts(
    func: &Function,
    plan: &crate::fasthash::FastMap<u32, InlinePlanEntry>,
    hot: Option<&Chunk>,
    image_only: bool,
) -> Option<(Compiler, u8)> {
    // Reject unsupported signatures before walking the body or analyzing nested captures.
    // These checks do not depend on either analysis.
    if func.is_generator && (func.is_async || !GENERATOR_COMPILE.with(|g| g.get())) {
        log_bail("fn", "generator");
        return None;
    }
    let mut has_rest_or_ident_default = false;
    let mut has_objects = false;
    for (k, p) in func.params.iter().enumerate() {
        if p.rest && (k + 1 != func.params.len() || p.default.is_some()) {
            log_bail("params", "invalid rest parameter layout");
            return None;
        }
        has_rest_or_ident_default |=
            p.rest || (p.default.is_some() && matches!(p.pattern, Pattern::Ident(_)));
        match &p.pattern {
            Pattern::Ident(_) => {}
            Pattern::Object(obj)
                if !func.is_async
                    && obj.rest.is_none()
                    && obj.props.iter().all(|field| {
                        matches!(field.key, PropKey::Ident(_) | PropKey::Str(_))
                            && matches!(&field.value,Pattern::Ident(n) if n!="arguments")
                    }) =>
            {
                has_objects = true
            }
            _ => {
                log_bail("params", "destructuring parameter");
                return None;
            }
        }
    }
    if has_objects && has_rest_or_ident_default {
        log_bail(
            "params",
            "object pattern with rest or identifier initializer",
        );
        return None;
    }
    // Body facts the scanner already knows: `new.target` is an observation channel into the
    // activation that slots do not provide; `arguments` in an arrow is a free variable
    // we do not model. Strict functions never alias arguments to their formals.
    // Keep non-simple lists on the interpreter since parameter initialization
    // can observe arguments before the body runs, and rest normalizes the list.
    let scan = func.scan_flags();
    if scan & SCAN_NEW_TARGET != 0 {
        log_bail("fn", "new.target");
        return None;
    }
    let uses_arguments = scan & SCAN_ARGUMENTS != 0;
    if uses_arguments
        && (func.is_arrow
            || func.is_async
            || (!func.params.is_empty() && !func.is_strict)
            || func.params.iter().any(|p| {
                p.rest
                    || p.default.is_some()
                    || !matches!(&p.pattern, Pattern::Ident(n) if n != "arguments")
            }))
    {
        log_bail(
            "fn",
            "arguments with arrow/async/mapped or complex parameters",
        );
        return None;
    }
    // Capture analysis: which locals inner functions can name (they live in a real activation
    // env), and whether an inner arrow chain reads `this`. `None` = unanalyzable — bail.
    let flat = if image_only {
        cache::flat_vars(func)
    } else {
        None
    };
    let capture = if flat.is_some() {
        Some(Default::default())
    } else {
        CaptureScan::run(func)
    };
    let Some((captured, env_this, block_lexicals, bind_self, loop_consts)) = capture else {
        if tier_logging() {
            let head: String = func
                .source
                .as_deref()
                .unwrap_or("<no source>")
                .chars()
                .take(90)
                .collect();
            log_bail(
                "capture-scan",
                &format!(
                    "unanalyzable body (eval/with/annexB/pattern) in: {}",
                    head.replace('\n', " ")
                ),
            );
        }
        return None;
    };

    // The dedicated arguments slot is invisible to closures resolving through the scope
    // chain. Keep captured arguments in the interpreter until we can home the binding in
    // the activation, including shared writes and hoisting interactions.
    if uses_arguments && captured.contains("arguments") {
        log_bail("fn", "captured arguments");
        return None;
    }

    let mut c = Compiler {
        image_only,
        loop_consts,
        // Arrows forward the enclosing binding through their scope chain. They must not
        // synthesize a new this binding for nested arrows, especially before super().
        env_this: env_this && !func.is_arrow,
        lexical_this: func.is_arrow,
        strict: func.is_strict,
        plan_stack: vec![(plan.clone(), 0)],
        cache_seed_stack: hot
            .map(|chunk| vec![(property_cache_seeds(chunk), 0)])
            .unwrap_or_default(),
        name_seed_stack: hot
            .map(|chunk| vec![(name_cache_seeds(chunk), 0)])
            .unwrap_or_default(),
        call_seed_stack: hot
            .map(|chunk| vec![(call_cache_seeds(chunk), 0)])
            .unwrap_or_default(),
        ..Compiler::default()
    };
    if image_only {
        c.ops.reserve(8 * func.body.len());
        let bindings = func.params.len() + flat.as_ref().map_or(2, Vec::len);
        c.slot_names.reserve(bindings);
        if bindings > 0 {
            c.scopes.push(Vec::with_capacity(bindings));
        }
    }
    // Captured once-per-call block lexicals home in the activation (TDZ from entry, initialized
    // by the declaring block's own StoreCapInit); CaptureScan proved no enclosing same-name
    // declaration and block-resolved references only, so the function-flat env map is
    // faithful (nested same-name declarations shadow it through their slots).
    for (name, is_const) in &block_lexicals {
        c.cap_inits
            .push(CapInit::Lexical(Rc::from(name.as_str()), *is_const));
        c.env_bind(name, *is_const);
        c.homed_lexicals.insert(name.clone());
        c.homed_pending.insert(name.clone());
    }
    // Parameters: one positional slot each (a sloppy duplicate name
    // resolves to the later parameter, matching the env behavior where the later insert wins).
    // A captured parameter keeps its positional slot (dead) but homes in the activation env.
    let mut defaulted: Vec<(u16, &Expr, Option<u32>)> = Vec::new();
    for (k, p) in func.params.iter().enumerate() {
        let Pattern::Ident(name) = &p.pattern else {
            c.fresh_slot("%parameter%");
            continue;
        };
        if let Some(d) = &p.default {
            // Captured defaults need a bounded initialization proof; uncaptured defaults
            // retain the existing expression-safety check below.
            if captured.contains(name) && !parameters::captured_default_safe(func, name, d) {
                log_bail("params", "unsafe captured defaulted parameter");
                return None;
            }
            let banned: std::collections::HashSet<&str> = func.params[k..]
                .iter()
                .filter_map(|q| match &q.pattern {
                    Pattern::Ident(n) => Some(n.as_str()),
                    _ => None,
                })
                .collect();
            if !parameters::default_expr_safe(d, &banned) {
                log_bail("params", "unsafe default expression");
                return None;
            }
            let cap = captured.contains(name).then(|| c.name_idx(name));
            defaulted.push((k as u16, d, cap));
        }
        let slot = c.fresh_slot(name);
        if p.rest {
            c.rest_slot = Some(slot);
        }
        if captured.contains(name) {
            c.cap_inits
                .push(CapInit::Param(k as u16, Rc::from(name.as_str())));
            c.env_bind(name, false);
        } else {
            c.scope_bind(name, slot, false);
        }
    }
    if uses_arguments {
        let slot = c.fresh_slot("arguments");
        c.scope_bind("arguments", slot, false);
        c.arguments_slot = Some(slot);
    }
    // All incoming values occupy the leading positional slots. Allocate
    // destructured names after them so a field cannot overwrite a later
    // argument. Read each property once in parameter and source order.
    for (input, p) in func.params.iter().enumerate() {
        if let Pattern::Object(obj) = &p.pattern {
            for field in &obj.props {
                let Pattern::Ident(name) = &field.value else {
                    return None;
                };
                if captured.contains(name) {
                    c.cap_inits
                        .push(CapInit::PatternParam(Rc::from(name.as_str())));
                    c.env_bind(name, false);
                } else {
                    let slot = c.fresh_slot(name);
                    c.scope_bind(name, slot, false);
                }
            }
            // Initialize the positional input immediately before destructuring it,
            // so earlier getters run before later parameter defaults.
            if let Some(default) = &p.default {
                c.parameter_default(input as u16, default, None).ok()?;
            }
            c.emit(Op::LoadLocal(input as u16));
            c.destructure_store(&p.pattern, DeclKind::Let).ok()?;
        }
    }
    c.n_params = func.params.len();
    if bind_self {
        // The same chunk can serve many different closures. Materialize the
        // current callee once per call. Const writes cause a compiler bailout.
        let name = func.name.as_deref()?;
        let slot = c.fresh_slot(name);
        c.scope_bind(name, slot, true);
        if GENERATOR_COMPILE.with(|g| g.get()) {
            // A generator body starts on its first resume, when the call's frame
            // is gone. Its activation scope already chains to the function's
            // immutable self-name binding, which the scan found unshadowed.
            let n = c.name_idx(name);
            let cache = c.new_name_cache(n);
            c.emit(Op::LoadName(n, cache));
        } else {
            c.emit(Op::LoadCallee);
        }
        c.emit(Op::StoreLocal(slot));
    }
    // Parameter defaults fill missing/undefined arguments before anything else runs (spec
    // order: parameter binding precedes var/function hoisting).
    for (slot, d, cap) in defaulted {
        c.parameter_default(slot, d, cap).ok()?;
    }
    // Function-scoped `var`s and hoisted function declarations from the shared hoist plan.
    let hoisted = if let Some(vars) = flat {
        for name in vars {
            if c.lookup(name).is_none() {
                let slot = c.fresh_slot(name);
                c.scope_bind(name, slot, false);
            }
        }
        Vec::new()
    } else {
        crate::interpreter::collect_hoist_ops(&func.body, func.is_strict, &[])
    };
    for op in hoisted {
        match op {
            HoistOp::Var(name) => {
                if captured.contains(&name) {
                    if !c.env_has(&name) {
                        c.cap_inits.push(CapInit::Var(Rc::from(name.as_str())));
                        c.env_bind(&name, false);
                    }
                } else if c.lookup(&name).is_none() {
                    let slot = c.fresh_slot(&name);
                    c.scope_bind(&name, slot, false);
                }
            }
            HoistOp::Fn(name, f) => {
                // Captured function declarations are installed before the
                // bytecode prologue, which would reverse a parameter override.
                if captured.contains(&name)
                    && func.params.iter().any(|param| {
                        matches!(&param.pattern, Pattern::Object(obj) if obj.props.iter()
                        .any(|field| matches!(&field.value, Pattern::Ident(n) if n == &name)))
                    })
                {
                    return None;
                }
                let fidx = c.funcs.len() as u16;
                c.funcs.push(f.clone());
                if captured.contains(&name) {
                    c.cap_inits.push(CapInit::Fn(fidx, Rc::from(name.as_str())));
                    c.env_bind(&name, false);
                } else {
                    let slot = match c.lookup(&name) {
                        Some((s, _)) => s,
                        None => {
                            let s = c.fresh_slot(&name);
                            c.scope_bind(&name, s, false);
                            s
                        }
                    };
                    // Created at entry, in hoist order, closing over the activation.
                    c.emit(Op::MakeClosure(fidx as u32, u32::MAX));
                    c.emit(Op::StoreLocal(slot));
                }
            }
            // Annex B promotions have declaration-time sync the VM doesn't model — bail.
            HoistOp::AnnexB(..) => return None,
        }
    }
    // Body-level lexicals: captured ones home in the activation (inserted in TDZ by
    // make_run_env), the rest get TDZ slots.
    if c.declare_body_lexicals(&func.body, &captured).is_err() {
        log_bail("body-lexicals", "unsupported declaration form");
        return None;
    }
    c.statements = func.body.locations.as_ref().map(|locations| {
        Box::new(StatementMap {
            locations: crate::diagnostics::Locations::nested(&locations.file),
            starts: Vec::with_capacity(func.body.len()),
        })
    });
    for (index, stmt) in func.body.iter().enumerate() {
        c.record_statement(func.body.locations.as_deref(), index);
        if c.stmt(stmt).is_err() {
            log_bail_debug("stmt-in", stmt, 80);
            return None;
        }
    }
    c.emit(Op::ReturnUndef);
    if image_only {
        return Some((c, 0));
    }
    // Constructors in OO workloads overwhelmingly initialize a short, straight-line list of
    // fields. Count distinct names only until control flow can make the estimate speculative,
    // and decline large reservations: this is an allocation/memory optimization, not metadata
    // proportional to object count.
    let mut instance_names = [u32::MAX; 16];
    let mut instance_capacity_hint = 0u8;
    for op in &c.ops {
        match op {
            Op::SetPropThisDrop(name, _) => {
                if !instance_names[..instance_capacity_hint as usize].contains(name) {
                    if instance_capacity_hint == instance_names.len() as u8 {
                        instance_capacity_hint = 0;
                        break;
                    }
                    instance_names[instance_capacity_hint as usize] = *name;
                    instance_capacity_hint += 1;
                }
            }
            Op::Jump(..)
            | Op::JumpIfFalse(..)
            | Op::JumpIfFalsePeek(..)
            | Op::JumpIfTruePeek(..)
            | Op::JumpIfNotNullishPeek(..)
            | Op::InlineGuard(..)
            | Op::Throw
            | Op::Return
            | Op::ReturnUndef
            | Op::Await
            | Op::Yield
            | Op::YieldDelegate
            | Op::PushHandler(..) => break,
            _ => {}
        }
    }
    // A speculative inline can allocate child call-cache seeds and then roll its op/cache
    // vectors back. Keep only Weak pins referenced by the surviving fixed-size sites so failed
    // speculation neither retains dead Rc allocation blocks nor consumes the runtime pin budget.
    c.call_pins.retain(|callee, _| {
        c.call_caches.iter().any(|site| {
            site.entries
                .iter()
                .any(|entry| entry.get().callee == *callee)
        })
    });
    Some((c, instance_capacity_hint))
}

fn finish_chunk(c: Compiler, instance_capacity_hint: u8, func: &Function) -> Chunk {
    let cap_cache_len = c.names.len();
    let op_count = c.ops.len();
    let activation_layout =
        activation::ActivationLayout::new(&c.cap_inits, c.env_this, &c.names, &c.funcs);
    let inline_frames = c.inline_frames.finish(&c.inline_targets);
    let has_activation_properties = func.has_activation_properties();
    let simple_params = func
        .params
        .iter()
        .all(|p| !p.rest && p.default.is_none() && matches!(p.pattern, Pattern::Ident(_)));
    let needs_compiled_frame =
        has_activation_properties || inline_frames.as_ref().is_some_and(|f| f.has_sloppy);
    Chunk {
        statements: c.statements,
        #[cfg(lumen_jit)]
        aot_native: None,
        affine_loops: affine_loop::plans(&c.ops, &c.consts, &c.names),
        #[cfg(lumen_jit)]
        mutation_loops: Default::default(),
        text_plan: Default::default(),
        iterator_entry_feedback: iterator_entry::Feedback::for_ops(&c.ops),
        ops: c.ops,
        consts: c.consts,
        array_templates: c.array_templates,
        rest_exclusions: c.rest_exclusions,
        string_adds: Default::default(),
        names: c.names,
        n_slots: c.slot_names.len(),
        slot_names: c.slot_names,
        n_params: c.n_params,
        rest_slot: c.rest_slot,
        arguments_slot: c.arguments_slot,
        uses_this: c.uses_this,
        has_activation_properties,
        simple_params,
        needs_compiled_frame,
        instance_capacity_hint,
        forwarded_capacity_hint: std::cell::Cell::new(0),
        funcs: c.funcs,
        cap_inits: c.cap_inits,
        activation_layout,
        env_this: c.env_this,
        map_plan: Default::default(),
        obj_maps: (0..c.obj_maps)
            .map(|_| std::cell::OnceCell::new())
            .collect(),
        caches: c.caches,
        name_pins: std::cell::RefCell::new(c.name_pins),
        name_paths: (0..c.name_caches.len())
            .map(|_| std::cell::RefCell::new(None))
            .collect(),
        name_caches: c.name_caches,
        name_num_bits: c.name_num_bits,
        name_feedback: c.name_feedback,
        cap_caches: vec![std::cell::Cell::new(NameIc::EMPTY); cap_cache_len],
        cap_pins: std::cell::RefCell::new(vec![None; cap_cache_len]),
        initializer_plan: std::cell::OnceCell::new(),
        #[cfg(lumen_jit)]
        regions: Default::default(),
        #[cfg(lumen_x64)]
        string_folds: Default::default(),
        arguments_forwarder: std::cell::OnceCell::new(),
        #[cfg(lumen_jit)]
        virtual_arguments: std::cell::OnceCell::new(),
        arguments_forwarder_runtime: Default::default(),
        #[cfg(any(target_arch = "x86_64", lumen_arm64))]
        literal_program: Default::default(),
        #[cfg(lumen_jit)]
        array_fold: if func.body.bytecode_image().is_some() {
            // Keep lazy bodies deferred. Array folding is an optional AST optimization.
            None
        } else {
            array_fold::Plan::build(func).map(Box::new)
        },
        #[cfg(lumen_jit)]
        closure_loop: Default::default(),
        self_rec: std::cell::OnceCell::new(),
        #[cfg(lumen_arm64)]
        closure_sum: Default::default(),
        #[cfg(lumen_jit)]
        private_graph: Default::default(),
        #[cfg(lumen_jit)]
        graph_code: Default::default(),
        #[cfg(lumen_jit)]
        output_traces: Default::default(),
        #[cfg(lumen_jit)]
        bigint_plans: Default::default(),
        #[cfg(lumen_jit)]
        numeric_trace: Default::default(),
        regexp_literals: (0..op_count).map(|_| std::cell::OnceCell::new()).collect(),
        call_caches: c.call_caches,
        call_refresh_pins: Default::default(),
        construct_caches: c.construct_caches,
        call_pins: std::cell::RefCell::new(c.call_pins),
        inline_frames,
        inline_targets: c.inline_targets,
        #[cfg(lumen_x64)]
        field_warmup: Default::default(),
        jit_runs: std::cell::Cell::new(0),
        // With recompilation explicitly disabled, the first machine entry
        // is already final. Direct-call guards need not wait for a second tier.
        inline_attempted: std::cell::Cell::new(inline_override() == Some(0)),
        #[cfg(all(
            target_arch = "x86_64",
            any(target_os = "macos", target_os = "linux", target_os = "windows")
        ))]
        pending_jit: Default::default(),
        jit: std::cell::OnceCell::new(),
    }
}

/// How many machine-code runs of a chunk trigger the one-shot inline recompile
/// (`LUMEN_INLINE_AT` overrides; 0 disables).
pub(crate) fn inline_recompile_at() -> u32 {
    inline_override().unwrap_or(100)
}

fn inline_override() -> Option<u32> {
    static AT: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *AT.get_or_init(|| {
        std::env::var("LUMEN_INLINE_AT")
            .ok()
            .and_then(|v| v.parse().ok())
    })
}

impl Chunk {
    /// A single run can already make thousands of calls. Check once after
    /// warmup for a stable user call inside a small loop. Leave polymorphic
    /// sites and explicit LUMEN_INLINE_AT settings on their original schedule.
    #[inline]
    pub(crate) fn should_inline(&self, threshold: u32) -> bool {
        let runs = self.jit_runs.get().wrapping_add(1);
        self.jit_runs.set(runs);
        #[cfg(lumen_x64)]
        if (runs == threshold || runs == 8)
            && self
                .string_folds
                .borrow()
                .iter()
                .any(string_fold::Site::active)
        {
            // Keep the installed loop plan and its live dependencies.
            return false;
        }
        runs == threshold
            || (cfg!(lumen_x64)
                && runs == 8
                && inline_override().is_none()
                && self.has_monomorphic_loop_call())
    }

    #[cold]
    fn has_monomorphic_loop_call(&self) -> bool {
        if self.call_caches.is_empty() || !self.inline_targets.is_empty() {
            return false;
        }
        // Compilation is one-shot for the entire chunk. Give a polymorphic
        // site its full warmup even when a sibling call is monomorphic.
        let mut found = false;
        for c in self.loop_calls(64) {
            let mut ways = self
                .call_site(c)
                .entries
                .iter()
                .map(|entry| entry.get())
                .filter(|ic| ic.callee != 0);
            found |= ways.next().is_some_and(|ic| ic.native == 0);
            if ways.next().is_some() {
                return false;
            }
        }
        #[cfg(lumen_jit)]
        if !found
            && self.n_params == 0
            && !self.uses_this()
            && self.ops.iter().any(|op| matches!(op, Op::New(..)))
        {
            // A private graph can spend its entire running time inside a
            // method loop even if the allocating caller has no back edge.
            for op in &self.ops {
                let Op::CallWithThis(_, site) = *op else {
                    continue;
                };
                let Some((_, target)) = self.jit_call_target(site) else {
                    return false;
                };
                let b = target.borrow();
                if let crate::value::Callable::User(u) = &b.call {
                    if let Some(Some(body)) = u.func.code.get() {
                        found |= body
                            .ops
                            .iter()
                            .enumerate()
                            .any(|(pc, op)| matches!(*op, Op::Jump(t) if (t as usize) < pc));
                    }
                }
            }
        }
        found
    }

    // Walking backwards lets a single lower bound cover nested back edges.
    fn loop_calls(&self, max_len: usize) -> impl Iterator<Item = u32> + '_ {
        let mut start = usize::MAX;
        self.ops
            .iter()
            .enumerate()
            .rev()
            .filter_map(move |(pc, op)| match *op {
                Op::Jump(head) if (head as usize) < pc && pc - head as usize <= max_len => {
                    start = start.min(head as usize);
                    None
                }
                Op::CallWithThis(_, c) | Op::Call(_, c) if pc >= start => Some(c),
                _ => None,
            })
    }
}

mod inline_plan;
pub(crate) use inline_plan::plan_inlines;

#[derive(Default)]
struct Compiler {
    // Serialization drops site indices. Never allocate feedback for these
    // transient instructions or execute them without rebuilding the sites.
    image_only: bool,
    statements: Option<Box<StatementMap>>,
    /// Root arrow bodies read this from the closure environment.
    lexical_this: bool,
    /// The compiled function's strictness (carried into ops whose runtime behavior forks on it).
    strict: bool,
    /// Captured once-per-call block lexicals homed in the activation (see CaptureScan's
    /// `candidates`). `homed_pending` holds the ones whose declaring block hasn't been reached
    /// yet: the FIRST block-level declaration of the name consumes it (skipping slot creation);
    /// any later same-name declaration is a nested shadow and binds a slot normally.
    homed_lexicals: FastSet<String>,
    homed_pending: FastSet<String>,
    loop_consts: FastSet<String>,
    ops: Vec<Op>,
    consts: Vec<Value>,
    array_templates: Vec<crate::value::Props>,
    rest_exclusions: Vec<Box<[String]>>,
    names: Vec<Rc<str>>,
    /// Lexical scopes for slot resolution: (name, slot, is_const), innermost last.
    scopes: Vec<Vec<(Rc<str>, u16, bool)>>,
    slot_names: Vec<Rc<str>>,
    n_params: usize,
    rest_slot: Option<u16>,
    arguments_slot: Option<u16>,
    loops: Vec<LoopCtx>,
    /// Labels collected from an enclosing `Stmt::Labeled` chain, waiting to be attached to the next
    /// loop's `LoopCtx` (drained when that loop pushes its context).
    pending_labels: Vec<String>,
    uses_this: bool,
    /// Count of object-literal template sites handed out (see `Chunk::obj_maps`).
    obj_maps: u32,
    caches: Vec<std::cell::Cell<IcState>>,
    /// Property-cache snapshots for the source frame currently being recompiled. The hot
    /// first-stage caller is the root; entering a speculative inline pushes that callee's own
    /// hot first-stage property-site vector. Cursors follow source property-op order, which is
    /// stable for a function's AST even when `this` becomes an inline local; each seed also
    /// carries its property name so a compiler-shape mismatch safely leaves the new site cold.
    cache_seed_stack: Vec<(Vec<(Rc<str>, [IcState; PROP_IC_WAYS])>, usize)>,
    name_caches: Vec<std::cell::Cell<NameIc>>,
    name_pins: Vec<NamePin>,
    name_num_bits: Vec<std::cell::Cell<u64>>,
    name_feedback: Vec<std::cell::Cell<NameFeedback>>,
    name_seed_stack: Vec<(Vec<NameSeed>, usize)>,
    call_caches: Vec<CallSite>,
    construct_caches: Vec<std::cell::Cell<ConstructSite>>,
    call_pins: crate::fasthash::FastMap<usize, CallPin>,
    /// Polymorphic call feedback for the source frame currently being recompiled. Like property
    /// seeds, this is a compile-time stack: speculative child splices consume their own original
    /// call-site order without disturbing the caller's cursor.
    call_seed_stack: Vec<(Vec<CallSeed>, usize)>,
    /// Number of `PushHandler` regions active at the current emission point. `break`/`continue`
    /// jumping out of a `try` block (or a for-of body, which wraps itself in a handler) must
    /// emit a `PopHandler` per region crossed, or the stale handler catches unrelated throws
    /// later in the frame.
    try_depth: u32,
    /// Slots that ever enter a temporal dead zone (an `Op::Tdz` was emitted for them). The fused
    /// element ops defer the base-slot read past key/value evaluation, which is only
    /// order-unobservable when the base can never TDZ-throw — params and `var`s qualify.
    tdz_slots: std::collections::HashSet<u16>,
    /// Captured (env-homed) function-scope-wide names → is_const. Slot scopes shadow these.
    env_names: std::collections::HashMap<String, bool>,
    funcs: Vec<Rc<Function>>,
    cap_inits: Vec<CapInit>,
    env_this: bool,
    /// Speculative-inline plan stack (second-stage only): one frame per active splice, each
    /// mapping that frame's call-site ordinal (== the function's first-compile `CallIc` index —
    /// same AST, same emission order) to the callees to splice. See [`plan_inlines`].
    plan_stack: Vec<(crate::fasthash::FastMap<u32, InlinePlanEntry>, u32)>,
    /// > 0 while compiling a spliced callee body.
    inline_depth: u32,
    /// The slot holding the receiver while inlining a `this`-using callee.
    inline_this: Option<u16>,
    /// `return` jumps inside the current spliced body, patched to the join point.
    inline_returns: Vec<usize>,
    inline_targets: Vec<InlineTarget>,
    inline_frames: inline_frames::Builder,
}

/// One planned inline: the callee function (AST) and its pinned identity.
#[derive(Clone)]
pub struct InlinePlanEntry {
    /// Guarded ways, tried in order; a polymorphic site (DeltaBlue's constraint hierarchies)
    /// splices each hot callee behind its own identity guard, falling through to the next.
    pub ways: Vec<InlineWay>,
}

#[derive(Clone)]
pub struct InlineWay {
    pub f: Rc<Function>,
    pub obj: crate::value::Gc,
    pub check_this: bool,
    pub uses_this: bool,
    /// Free names the callee reads (global-closure callees only): the splice refuses any that
    /// the caller's scopes shadow, so the inlined LoadNames resolve identically.
    pub free_names: Vec<Rc<str>>,
    /// Exact shared closure environment required by non-global free-name inlines.
    pub expected_env: usize,
    /// Whether this is a shared non-global lexical environment.
    pub shared_lexical: bool,
    /// Resolve this splice's free reads through the exact function object.
    pub closure_reads: bool,
    /// The callee's OWN inline plan (depth-capped recursion): call sites inside the spliced
    /// body splice too, keyed by the callee-frame ordinal — its first-compile cache numbering,
    /// which the splice reproduces by walking the same AST in the same order.
    pub nested: crate::fasthash::FastMap<u32, InlinePlanEntry>,
}

/// Where a name resolves inside the compiled body.
enum Home {
    Slot(u16, bool),
    /// Captured: lives in the activation env; bool = is_const.
    Env(bool),
}

#[derive(Default, PartialEq)]
enum JumpTarget {
    #[default]
    Loop,
    Switch,
    Label,
}

#[derive(Default)]
struct LoopCtx {
    breaks: Vec<usize>,
    continues: Vec<usize>,
    /// `Compiler::try_depth` when this context was entered — the reference point for how many
    /// handler regions a `break`/`continue` targeting this context crosses.
    entry_try_depth: u32,
    /// A for-of loop's iterator slot: crossing `break`s close it (`IterCloseL`); its own
    /// `continue`s don't (the loop keeps iterating).
    foreach_iter: Option<u16>,
    /// For a for-of context: `try_depth` just after its per-iteration body handler pushed —
    /// exits emitted inside the body pop down to here before touching the handler itself.
    body_try_depth: u32,
    /// Labels naming this loop (usually zero or one; `a: b: for(…)` stacks several). A labelled
    /// `break`/`continue` searches the loop stack for the ctx carrying its target label.
    labels: Vec<String>,
    /// Only loops accept continue. A plain label only accepts named breaks.
    target: JumpTarget,
}

/// Debug (`LUMEN_TIER_LOG=1`): report the AST construct a compile bail came from.
fn tier_logging() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LUMEN_TIER_LOG").is_some())
}

fn log_bail(what: &str, detail: &str) {
    if tier_logging() {
        eprintln!("[tier] unsupported {what}: {detail}");
    }
}

fn log_bail_debug(what: &str, detail: &impl std::fmt::Debug, limit: usize) {
    // Formatting an AST recursively walks its entire subtree. Do not pay that cost when
    // normal execution merely falls back to the interpreter and diagnostics are disabled.
    if tier_logging() {
        let detail = format!("{detail:?}");
        eprintln!("[tier] unsupported {what}: {detail:.limit$}");
    }
}

/// Compilation bail: the construct is outside the v0 subset.
struct Bail;
type CResult = Result<(), Bail>;

/// Whether `e` provably cannot reassign the local `name` (for fused element ops, which defer the
/// base-slot read past this expression's evaluation). Whitelist recursion: any variant not
/// explicitly handled answers `false` (don't fuse). Calls and nested functions are safe — a slot
/// local is unobservable outside its function (that is what makes slot storage sound), so only a
/// syntactic assignment/update in this very expression could touch it.
fn no_assign_to(e: &Expr, name: &str) -> bool {
    match e {
        Expr::Num(_)
        | Expr::BigInt(_)
        | Expr::Str(_)
        | Expr::Bool(_)
        | Expr::Null
        | Expr::Undefined
        | Expr::Ident(_)
        | Expr::This
        | Expr::Regex { .. }
        | Expr::Func(_) => true,
        Expr::Paren(x) | Expr::ToStr(x) | Expr::Unary { arg: x, .. } => no_assign_to(x, name),
        Expr::Update { arg, .. } => match &**arg {
            Expr::Ident(n) => n != name,
            Expr::Member { obj, .. } => no_assign_to(obj, name),
            Expr::Index { obj, index, .. } => no_assign_to(obj, name) && no_assign_to(index, name),
            _ => false,
        },
        Expr::Assign { target, value, .. } => {
            let target_ok = match &**target {
                Expr::Ident(n) => n != name,
                Expr::Member { obj, .. } => no_assign_to(obj, name),
                Expr::Index { obj, index, .. } => {
                    no_assign_to(obj, name) && no_assign_to(index, name)
                }
                _ => false, // destructuring pattern — could bind `name`
            };
            target_ok && no_assign_to(value, name)
        }
        Expr::Binary { left, right, .. } | Expr::Logical { left, right, .. } => {
            no_assign_to(left, name) && no_assign_to(right, name)
        }
        Expr::Cond { test, cons, alt } => {
            no_assign_to(test, name) && no_assign_to(cons, name) && no_assign_to(alt, name)
        }
        Expr::Member { obj, .. } => no_assign_to(obj, name),
        Expr::Index { obj, index, .. } => no_assign_to(obj, name) && no_assign_to(index, name),
        Expr::Call { callee, args, .. } | Expr::New { callee, args } => {
            no_assign_to(callee, name)
                && args.iter().all(|a| match a {
                    ArrayElem::Item(e) | ArrayElem::Spread(e) => no_assign_to(e, name),
                    ArrayElem::Hole => true,
                })
        }
        Expr::Array(elems) => elems.iter().all(|a| match a {
            ArrayElem::Item(e) | ArrayElem::Spread(e) => no_assign_to(e, name),
            ArrayElem::Hole => true,
        }),
        _ => false,
    }
}

impl Compiler {
    fn emit(&mut self, op: Op) -> usize {
        self.inline_frames.emit();
        self.ops.push(op);
        self.ops.len() - 1
    }
    /// Reserve a fresh inline-cache slot (starts empty) for a property-access op.
    fn new_cache(&mut self, name: u32) -> u32 {
        if self.image_only {
            return 0;
        }
        // PROP_IC_WAYS consecutive ways per site: consumers address way 1; probes reach the
        // others at `cache_ptr + k` (see `Interp::ic_way`). Keeps every existing call site
        // untouched.
        let idx = self.caches.len() as u32;
        let seed = self
            .cache_seed_stack
            .last_mut()
            .and_then(|(sites, cursor)| {
                let site = sites.get(*cursor);
                *cursor += 1;
                site.filter(|(hot_name, _)| **hot_name == *self.names[name as usize])
                    .map(|(_, states)| *states)
            });
        for way in 0..PROP_IC_WAYS {
            self.caches.push(std::cell::Cell::new(
                seed.map(|states| states[way]).unwrap_or(IcState::EMPTY),
            ));
        }
        // The property name is fixed for this site, including when an
        // inlined copy inherits shape feedback. Keep its remaining bytes
        // outside the replacement set. No pointers into strings are cached.
        #[cfg(target_arch = "x86_64")]
        {
            let bytes = self.names[name as usize].as_bytes();
            let len = bytes.len();
            if (9..=24).contains(&len) {
                let word = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
                self.caches.push(std::cell::Cell::new(IcState {
                    recv_shape: word(len - 8),
                    holder_shape: word(len - 4),
                    mid_shape: if len > 16 { word(8) } else { 0 },
                    mid2_shape: if len > 16 { word(12) } else { 0 },
                    ..IcState::EMPTY
                }));
            }
        }
        idx
    }
    /// Reserve one cache cell for an op whose generated template has a single stable shape.
    /// Unlike property sites, `instanceof` does not need four polymorphic ways; keeping this
    /// separate avoids paying 96 bytes per source occurrence.
    fn new_single_cache(&mut self) -> u32 {
        let idx = self.caches.len() as u32;
        self.caches.push(std::cell::Cell::new(IcState::EMPTY));
        idx
    }
    /// Reserve a fresh name-cache slot for a free-name op.
    fn new_name_cache(&mut self, name: u32) -> u32 {
        if self.image_only {
            return 0;
        }
        let seed = self.name_seed_stack.last_mut().and_then(|(sites, cursor)| {
            let site = sites.get(*cursor);
            *cursor += 1;
            site.filter(|(hot_name, ..)| **hot_name == *self.names[name as usize])
                .cloned()
        });
        let (ic, pin, feedback, bits) = match seed {
            Some((_, ic, pin, feedback, bits)) => (ic, pin, feedback, bits),
            None => (NameIc::EMPTY, None, NameFeedback::Empty, 0),
        };
        self.name_caches.push(std::cell::Cell::new(ic));
        self.name_pins.push(pin);
        self.name_num_bits.push(std::cell::Cell::new(bits));
        self.name_feedback.push(std::cell::Cell::new(feedback));
        (self.name_caches.len() - 1) as u32
    }
    fn emit_store_name(&mut self, name: u32) {
        let cache = self.new_name_cache(name);
        self.emit(Op::StoreNameCached(name, cache));
    }
    /// Reserve a fresh call-cache slot for a `Call`/`CallWithThis` site.
    fn new_call_cache(&mut self) -> u32 {
        if self.image_only {
            return 0;
        }
        // Every frame counts its own call-site ordinals (see `Compiler::plan_stack`).
        if let Some(top) = self.plan_stack.last_mut() {
            top.1 += 1;
        }
        let seed = self.call_seed_stack.last_mut().and_then(|(sites, cursor)| {
            let seed = sites.get(*cursor);
            *cursor += 1;
            seed.map(|seed| (seed.entries, seed.next, seed.pins.clone()))
        });
        let site = if let Some((entries, next, pins)) = seed {
            for (callee, pin) in pins {
                self.call_pins.entry(callee).or_insert(pin);
            }
            CallSite::seeded(entries, next)
        } else {
            CallSite::empty()
        };
        self.call_caches.push(site);
        (self.call_caches.len() - 1) as u32
    }
    fn new_construct_cache(&mut self) -> u32 {
        if self.image_only {
            return 0;
        }
        let cache = self.construct_caches.len() as u32;
        self.construct_caches
            .push(std::cell::Cell::new(ConstructSite::EMPTY));
        cache
    }

    /// The current frame's plan entry for the NEXT call site (call before `new_call_cache`).
    fn plan_hit(&self) -> Option<InlinePlanEntry> {
        let (plan, ord) = self.plan_stack.last()?;
        plan.get(ord).cloned()
    }

    /// Emit a planned speculative inline for a method call site whose stack already holds
    /// `[this, method, args...]`; anything the splice can't express reverts to the plain call.
    fn emit_call_with_inline(
        &mut self,
        entry: InlinePlanEntry,
        argc: u16,
        cc: u32,
        has_this: bool,
    ) {
        let snap = (
            self.ops.len(),
            self.consts.len(),
            self.names.len(),
            self.caches.len(),
            self.name_caches.len(),
            self.call_caches.len(),
            self.inline_targets.len(),
            self.slot_names.len(),
            self.funcs.len(),
            self.inline_frames.checkpoint(),
        );
        if self.try_emit_inline(&entry, argc, cc, has_this).is_err() {
            self.ops.truncate(snap.0);
            self.inline_frames.rollback(snap.9, snap.0);
            self.consts.truncate(snap.1);
            self.names.truncate(snap.2);
            self.caches.truncate(snap.3);
            self.name_caches.truncate(snap.4);
            self.name_pins.truncate(snap.4);
            self.name_num_bits.truncate(snap.4);
            self.name_feedback.truncate(snap.4);
            self.call_caches.truncate(snap.5);
            self.inline_targets.truncate(snap.6);
            self.slot_names.truncate(snap.7);
            self.funcs.truncate(snap.8);
            if has_this {
                self.emit(Op::CallWithThis(argc, cc));
            } else {
                self.emit(Op::Call(argc, cc));
            }
        }
    }

    /// Declare every binding a lexical declaration pattern introduces, in source order (slot +
    /// TDZ each, like the plain-identifier path). Only the destructuring subset the compiler
    /// can lower is accepted (see `destructure_store`); anything else bails to the tree-walker.
    fn declare_lexical_pattern(&mut self, pat: &Pattern, is_const: bool) -> CResult {
        match pat {
            Pattern::Ident(name) => {
                if self.homed_pending.remove(name) {
                    // The homed block lexical's own declaration (see `Compiler::homed_lexicals`):
                    // in TDZ since entry, no slot, no per-entry Tdz (the block runs at most
                    // once per call by construction). Consumed so any LATER same-name
                    // declaration (a nested for-of head, a sibling block) slot-shadows.
                    return Ok(());
                }
                let slot = self.fresh_slot(name);
                self.scope_bind(name, slot, is_const);
                self.tdz_slots.insert(slot);
                self.emit(Op::Tdz(slot));
                Ok(())
            }
            Pattern::Object(o) => {
                for prop in &o.props {
                    if !matches!(&prop.key, PropKey::Ident(_) | PropKey::Str(_)) {
                        return Err(Bail);
                    }
                    self.declare_lexical_pattern(&prop.value, is_const)?;
                }
                if let Some(name) = &o.rest {
                    self.declare_lexical_pattern(&Pattern::Ident(name.clone()), is_const)?;
                }
                Ok(())
            }
            Pattern::Array(elems) => {
                for e in elems {
                    match e {
                        ArrayPatElem::Hole => {}
                        ArrayPatElem::Elem {
                            pattern,
                            default: None,
                        } => self.declare_lexical_pattern(pattern, is_const)?,
                        _ => return Err(Bail),
                    }
                }
                Ok(())
            }
            _ => Err(Bail),
        }
    }

    /// Lower a declaration destructuring against the value on the stack (consumed): the
    /// KeyedBindingInitialization subset with plain (non-computed) keys, defaults, optional rest —
    /// per property: Dup + GetProp (the oracle's GetV), recursing into nested object patterns.
    /// The nullish guard throws the oracle's exact TypeError before any read.
    fn destructure_store(&mut self, pat: &Pattern, kind: DeclKind) -> CResult {
        match pat {
            Pattern::Ident(name) => {
                let home = self.home(name).ok_or(Bail)?;
                match home {
                    Home::Slot(slot, _) => {
                        self.emit(Op::StoreLocal(slot));
                    }
                    Home::Env(_) => {
                        let n = self.name_idx(name);
                        if matches!(kind, DeclKind::Var) {
                            self.emit(Op::StoreCap(n));
                        } else {
                            self.emit(Op::StoreCapInit(n));
                        }
                    }
                }
                Ok(())
            }
            Pattern::Object(o) => {
                self.emit(Op::DestructureGuard);
                let mut excluded = Vec::new();
                for prop in &o.props {
                    let key: String = match &prop.key {
                        PropKey::Ident(k) => k.clone(),
                        PropKey::Str(k) => k.to_string(),
                        _ => return Err(Bail),
                    };
                    let ki = self.name_idx(&key);
                    if o.rest.is_some() {
                        excluded.push(key);
                    }
                    self.emit(Op::Dup);
                    let c = self.new_cache(ki);
                    self.emit(Op::GetProp(ki, c));
                    if let Some(default) = &prop.default {
                        // Keep the source object and the result of the single
                        // GetV live until StrictEq selects the initializer.
                        self.emit(Op::Dup);
                        self.emit(Op::Undef);
                        self.emit(Op::StrictEq);
                        let present = self.emit(Op::JumpIfFalse(0));
                        self.emit(Op::Pop);
                        if let Pattern::Ident(name) = &prop.value {
                            let mut value: &Expr = default;
                            while let Expr::Paren(inner) = value {
                                value = inner;
                            }
                            self.named_expr(value, name)?;
                        } else {
                            self.expr(default)?;
                        }
                        self.patch(present);
                    }
                    self.destructure_store(&prop.value, kind)?;
                }
                if let Some(name) = &o.rest {
                    let index = u16::try_from(self.rest_exclusions.len()).map_err(|_| Bail)?;
                    self.rest_exclusions.push(excluded.into_boxed_slice());
                    self.emit(Op::ObjectRest(index));
                    self.destructure_store(&Pattern::Ident(name.clone()), kind)?;
                } else {
                    self.emit(Op::Pop);
                }
                Ok(())
            }
            Pattern::Array(elems) => {
                // Batched iterator walk (Op::DestructureArr), then stores in reverse. Batching
                // is only order-unobservable when every leaf is an UNCAPTURED slot (an env-homed
                // leaf's initialization is visible to a later iterator step's next() per spec)
                // and elements are flat idents/holes (a nested pattern's own reads would
                // interleave with the steps), with no defaults (their evaluation interleaves).
                for e in elems.iter() {
                    match e {
                        ArrayPatElem::Hole => {}
                        ArrayPatElem::Elem {
                            pattern: Pattern::Ident(n),
                            default: None,
                        } if matches!(self.home(n), Some(Home::Slot(..))) => {}
                        _ => return Err(Bail),
                    }
                }
                self.emit(Op::DestructureArr(elems.len() as u16));
                for e in elems.iter().rev() {
                    match e {
                        ArrayPatElem::Hole => {
                            self.emit(Op::Pop);
                        }
                        ArrayPatElem::Elem { pattern, .. } => {
                            self.destructure_store(pattern, kind)?;
                        }
                        ArrayPatElem::Rest(_) => unreachable!("filtered above"),
                    }
                }
                Ok(())
            }
            _ => Err(Bail),
        }
    }

    /// Emit a call's arguments left to right. `Ok(true)`: the last argument was a spread —
    /// the caller must emit a `CallSpread` op (evaluate-then-expand only matches the spec's
    /// interleaved order when nothing evaluates after the spread part, so any other spread
    /// position bails).
    fn call_args(&mut self, args: &[ArrayElem]) -> Result<bool, Bail> {
        let spread_at = args.iter().position(|a| !matches!(a, ArrayElem::Item(_)));
        if let Some(k) = spread_at {
            if k != args.len() - 1 || !matches!(args[k], ArrayElem::Spread(_)) {
                log_bail("expr", "spread argument (non-final)");
                return Err(Bail);
            }
        }
        for a in args {
            match a {
                ArrayElem::Item(e) | ArrayElem::Spread(e) => self.expr(e)?,
                ArrayElem::Hole => return Err(Bail),
            }
        }
        Ok(spread_at.is_some())
    }

    /// `delete obj.p` / `delete obj[k]` on plain (non-optional, non-super, public) references;
    /// a non-reference operand evaluates for its effects and deletes to `true`. Identifier
    /// deletes (env bindings) and optional chains stay in the oracle.
    fn delete_expr(&mut self, arg: &Expr) -> CResult {
        match arg {
            Expr::Paren(inner) => self.delete_expr(inner),
            Expr::Member {
                obj,
                prop,
                optional: false,
                ..
            } if !matches!(**obj, Expr::Super) && !prop.starts_with('#') => {
                self.expr(obj)?;
                let n = self.name_idx(prop);
                self.emit(Op::DeleteProp(n, self.strict));
                Ok(())
            }
            Expr::Index {
                obj,
                index,
                optional: false,
                ..
            } if !matches!(**obj, Expr::Super) => {
                self.expr(obj)?;
                self.expr(index)?;
                self.emit(Op::DeleteElem(self.strict));
                Ok(())
            }
            Expr::Ident(_) | Expr::OptionalChain(_) => Err(Bail),
            other => {
                self.expr(other)?;
                self.emit(Op::Pop);
                let k = self.const_idx(Value::Bool(true));
                self.emit(Op::Const(k));
                Ok(())
            }
        }
    }

    /// Compile an optional chain (`a?.b.c`, `r?.m(args)`): each optional link peeks its base —
    /// nullish pops what the link would have consumed and jumps to a shared pad that pushes the
    /// chain's `undefined` result (skipping every later link, key expression, and argument, per
    /// spec). Non-optional links compile as usual. Supported spine: Member/Index reads and
    /// method calls and optional calls of local bindings. Free callees, private names
    /// and `super` stay on the tree-walker.
    fn opt_chain(&mut self, e: &Expr, shorts: &mut Vec<usize>) -> CResult {
        match e {
            Expr::Member {
                obj,
                prop,
                optional,
                ..
            } if !matches!(**obj, Expr::Super) && !prop.starts_with('#') => {
                self.opt_chain(obj, shorts)?;
                if *optional {
                    self.opt_link(1, shorts);
                }
                let i = self.name_idx(prop);
                let c = self.new_cache(i);
                self.emit(Op::GetProp(i, c));
                Ok(())
            }
            Expr::Index {
                obj,
                index,
                optional,
                ..
            } if !matches!(**obj, Expr::Super) => {
                self.opt_chain(obj, shorts)?;
                if *optional {
                    self.opt_link(1, shorts);
                }
                self.expr(index)?;
                self.emit(Op::GetElem);
                Ok(())
            }
            Expr::Call {
                callee,
                args,
                optional: true,
            } if matches!(&**callee, Expr::Ident(n) if n != "eval" && self.home(n).is_some()) => {
                // A local binding has no receiver. Test it before evaluating
                // arguments, and skip the rest of the chain on a nullish value.
                self.expr(callee)?;
                self.opt_link(1, shorts);
                if self.call_args(args)? {
                    self.emit(Op::CallSpread(args.len() as u16));
                } else {
                    let cc = self.new_call_cache();
                    self.emit(Op::Call(args.len() as u16, cc));
                }
                Ok(())
            }
            Expr::Call {
                callee,
                args,
                optional: call_opt,
            } => {
                let Expr::Member {
                    obj,
                    prop,
                    optional,
                    ..
                } = &**callee
                else {
                    return Err(Bail);
                };
                if matches!(**obj, Expr::Super) || prop.starts_with('#') {
                    return Err(Bail);
                }
                self.opt_chain(obj, shorts)?;
                if *optional {
                    self.opt_link(1, shorts);
                }
                let i = self.name_idx(prop);
                let c = self.new_cache(i);
                self.emit(Op::GetMethod(i, c));
                if *call_opt {
                    // `a.b?.(args)`: the method value is peeked; nullish drops [obj, method].
                    self.opt_link(2, shorts);
                }
                for a in args.iter() {
                    let ArrayElem::Item(a) = a else {
                        return Err(Bail);
                    };
                    self.expr(a)?;
                }
                let cc = self.new_call_cache();
                self.emit(Op::CallWithThis(args.len() as u16, cc));
                Ok(())
            }
            // The chain's base (before any `?.` link): an ordinary expression.
            other => self.expr(other),
        }
    }

    /// One optional link: fall through when the top of stack isn't nullish; otherwise pop the
    /// `depth` values the rest of the link would consume and jump to the chain's undefined pad.
    fn opt_link(&mut self, depth: u16, shorts: &mut Vec<usize>) {
        let cont = self.emit(Op::JumpIfNotNullishPeek(0));
        for _ in 0..depth {
            self.emit(Op::Pop);
        }
        shorts.push(self.emit(Op::Jump(0)));
        self.patch(cont);
    }

    /// The local slot for a fused element access (`x[k]` → `GetElemLocal`), or `None` to use
    /// the generic ops. Fusing defers the base-local read past the key/value evaluation, so it
    /// requires: the base is an Ident homed in a slot that can never be in TDZ (a param or a
    /// `var` — no early throw to reorder; see `tdz_slots`), and no `deps` expression can
    /// reassign that local (calls can't — slot locals are unobservable outside the function;
    /// only an explicit assignment/update in the key/value expressions themselves could, and
    /// `no_assign_to` rejects those).
    fn fused_elem_slot(&self, obj: &Expr, deps: &[&Expr]) -> Option<u16> {
        let Expr::Ident(name) = obj else { return None };
        let Some(Home::Slot(slot, _)) = self.home(name) else {
            return None;
        };
        if self.tdz_slots.contains(&slot) {
            return None;
        }
        if deps.iter().all(|d| no_assign_to(d, name)) {
            Some(slot)
        } else {
            None
        }
    }
    fn fresh_slot(&mut self, name: &str) -> u16 {
        let slot = self.slot_names.len() as u16;
        self.slot_names.push(cache::atom(name));
        slot
    }
    fn scope_bind(&mut self, name: &str, slot: u16, is_const: bool) {
        if self.scopes.is_empty() {
            self.scopes.push(Vec::new());
        }
        let top = self.scopes.last_mut().unwrap();
        if let Some((_, id, constant)) = top.iter_mut().find(|(n, ..)| &**n == name) {
            *id = slot;
            *constant = is_const;
        } else {
            // Inline expansions can give a slot a different debug name.
            let binding = self
                .slot_names
                .get(slot as usize)
                .filter(|n| &***n == name)
                .cloned()
                .unwrap_or_else(|| cache::atom(name));
            top.push((binding, slot, is_const));
        }
    }
    fn lookup(&self, name: &str) -> Option<(u16, bool)> {
        for scope in self.scopes.iter().rev() {
            if let Some((_, slot, k)) = scope.iter().rev().find(|(n, ..)| &**n == name) {
                return Some((*slot, *k));
            }
        }
        None
    }
    fn env_bind(&mut self, name: &str, is_const: bool) {
        self.env_names.insert(name.to_string(), is_const);
    }
    fn env_has(&self, name: &str) -> bool {
        self.env_names.contains_key(name)
    }
    /// Resolve a local: innermost slot scope first (block lexicals shadow captured names — a
    /// captured block lexical bails compile, so every env name is function-scope-wide).
    fn home(&self, name: &str) -> Option<Home> {
        if let Some((slot, k)) = self.lookup(name) {
            return Some(Home::Slot(slot, k));
        }
        self.env_names.get(name).map(|k| Home::Env(*k))
    }
    fn const_idx(&mut self, v: Value) -> u32 {
        self.consts.push(v);
        (self.consts.len() - 1) as u32
    }
    fn name_idx(&mut self, name: &str) -> u32 {
        if let Some(i) = self.names.iter().position(|n| &**n == name) {
            return i as u32;
        }
        self.names.push(cache::atom(name));
        (self.names.len() - 1) as u32
    }
    fn patch(&mut self, at: usize) {
        let target = self.ops.len() as u32;
        match &mut self.ops[at] {
            Op::Jump(t)
            | Op::JumpIfFalse(t)
            | Op::JumpIfFalsePeek(t)
            | Op::JumpIfTruePeek(t)
            | Op::JumpIfNotNullishPeek(t)
            | Op::InlineGuard(_, t) => *t = target,
            _ => unreachable!("patching a non-jump"),
        }
    }

    /// Declare the function body's top-level `let`/`const`: captured ones home in the activation
    /// env (inserted in TDZ by `make_run_env`), the rest get TDZ slots. Function declarations
    /// were already handled by the hoist plan; classes and `using` bail.
    fn declare_body_lexicals(&mut self, stmts: &[Stmt], captured: &FastSet<String>) -> CResult {
        for s in stmts {
            match s {
                Stmt::VarDecl {
                    kind: kind @ (DeclKind::Let | DeclKind::Const),
                    decls,
                } => {
                    let is_const = matches!(kind, DeclKind::Const);
                    for (pat, _) in decls {
                        self.declare_body_pattern(pat, is_const, captured)?;
                    }
                }
                Stmt::VarDecl {
                    kind: DeclKind::Using | DeclKind::AwaitUsing,
                    ..
                }
                | Stmt::ClassDecl(_) => return Err(Bail),
                Stmt::FuncDecl(_) => {} // hoisted — created at entry
                _ => {}
            }
        }
        Ok(())
    }

    /// Declare a statement list's `let`/`const` as TDZ slots (block entry).
    fn declare_block_lexicals(&mut self, stmts: &[Stmt]) -> CResult {
        for s in stmts {
            match s {
                Stmt::VarDecl {
                    kind: DeclKind::Let | DeclKind::Const,
                    decls,
                } => {
                    let is_const = matches!(
                        s,
                        Stmt::VarDecl {
                            kind: DeclKind::Const,
                            ..
                        }
                    );
                    for (pat, _) in decls {
                        self.declare_lexical_pattern(pat, is_const)?;
                    }
                }
                Stmt::VarDecl {
                    kind: DeclKind::Using | DeclKind::AwaitUsing,
                    ..
                }
                | Stmt::ClassDecl(_)
                | Stmt::FuncDecl(_) => return Err(Bail),
                _ => {}
            }
        }
        Ok(())
    }

    fn stmt(&mut self, s: &Stmt) -> CResult {
        match s {
            Stmt::Expr(e) => self.expr_stmt(e),
            Stmt::Empty | Stmt::Debugger => Ok(()),
            // Top-level function declarations were hoisted (created at entry); block-level ones
            // never reach here (declare_block_lexicals bails first).
            Stmt::FuncDecl(_) => Ok(()),
            Stmt::VarDecl { kind, decls } => {
                if matches!(kind, DeclKind::Using | DeclKind::AwaitUsing) {
                    return Err(Bail);
                }
                for (pat, init) in decls {
                    let Pattern::Ident(name) = pat else {
                        // Destructuring declaration: evaluate the initializer, then lower the
                        // pattern against it (a pattern without an initializer is a parse error).
                        let Some(e) = init else { return Err(Bail) };
                        self.expr(e)?;
                        self.destructure_store(pat, *kind)?;
                        continue;
                    };
                    let home = self.home(name).ok_or(Bail)?;
                    match init {
                        Some(e) => self.named_expr(e, name)?,
                        // `var x;` leaves an existing binding alone; `let x;` initializes.
                        None => {
                            if matches!(kind, DeclKind::Var) {
                                continue;
                            }
                            self.emit(Op::Undef);
                        }
                    }
                    match home {
                        Home::Slot(slot, _) => {
                            self.emit(Op::StoreLocal(slot));
                        }
                        Home::Env(_) => {
                            let n = self.name_idx(name);
                            // A lexical declaration initializes (clearing TDZ); a `var` writes an
                            // already-initialized binding.
                            if matches!(kind, DeclKind::Var) {
                                self.emit(Op::StoreCap(n));
                            } else {
                                self.emit(Op::StoreCapInit(n));
                            }
                        }
                    }
                }
                Ok(())
            }
            Stmt::Return(arg) => {
                // Inside a spliced callee body, `return v` is "leave v on the stack and jump to
                // the join point" (the plan guarantees no handlers/for-of regions to unwind:
                // the callee chunk contains no PushHandler).
                if self.inline_depth > 0 {
                    match arg {
                        Some(e) => self.expr(e)?,
                        None => {
                            self.emit(Op::Undef);
                        }
                    }
                    let j = self.emit(Op::Jump(0));
                    self.inline_returns.push(j);
                    return Ok(());
                }
                // A return crossing compiled for-of loops must IteratorClose them (the value
                // evaluates first, spec order). One level is modeled exactly; more would need
                // the spec's cascading throw-mode closes — bail to the tree-walker.
                let fors: Vec<(u16, u32)> = self
                    .loops
                    .iter()
                    .filter_map(|c| c.foreach_iter.map(|it| (it, c.body_try_depth)))
                    .collect();
                if fors.len() > 1 {
                    return Err(Bail);
                }
                match arg {
                    Some(e) => self.expr(e)?,
                    None => {
                        self.emit(Op::Undef);
                    }
                }
                if let Some(&(iter_s, body_depth)) = fors.first() {
                    // Pop the regions inside the loop body, its handler, then close — a close
                    // error propagates to handlers *outside* the loop, replacing the return.
                    for _ in body_depth..self.try_depth {
                        self.emit(Op::PopHandler);
                    }
                    self.emit(Op::PopHandler);
                    self.emit(Op::IterCloseL(iter_s));
                }
                self.emit(Op::Return);
                Ok(())
            }
            Stmt::Throw(e) => {
                self.expr(e)?;
                self.emit(Op::Throw);
                Ok(())
            }
            Stmt::If { test, cons, alt } => {
                self.expr(test)?;
                let jf = self.emit(Op::JumpIfFalse(0));
                self.stmt(cons)?;
                match alt {
                    Some(a) => {
                        let jend = self.emit(Op::Jump(0));
                        self.patch(jf);
                        self.stmt(a)?;
                        self.patch(jend);
                    }
                    None => self.patch(jf),
                }
                Ok(())
            }
            Stmt::Block(body) => {
                self.scopes.push(Vec::new());
                let r = self.block_body(body);
                self.scopes.pop();
                r
            }
            Stmt::While { test, body } => {
                let labels = std::mem::take(&mut self.pending_labels);
                let start = self.ops.len();
                self.expr(test)?;
                let jf = self.emit(Op::JumpIfFalse(0));
                self.loops.push(LoopCtx {
                    labels,
                    entry_try_depth: self.try_depth,
                    ..LoopCtx::default()
                });
                let r = self.stmt(body);
                let ctx = self.loops.pop().unwrap();
                r?;
                for c in ctx.continues {
                    match &mut self.ops[c] {
                        Op::Jump(t) => *t = start as u32,
                        _ => unreachable!(),
                    }
                }
                self.emit(Op::Jump(start as u32));
                self.patch(jf);
                for b in ctx.breaks {
                    self.patch(b);
                }
                Ok(())
            }
            Stmt::DoWhile { body, test } => {
                let labels = std::mem::take(&mut self.pending_labels);
                let start = self.ops.len();
                self.loops.push(LoopCtx {
                    labels,
                    entry_try_depth: self.try_depth,
                    ..LoopCtx::default()
                });
                let r = self.stmt(body);
                let ctx = self.loops.pop().unwrap();
                r?;
                let cont = self.ops.len();
                for c in ctx.continues {
                    match &mut self.ops[c] {
                        Op::Jump(t) => *t = cont as u32,
                        _ => unreachable!(),
                    }
                }
                self.expr(test)?;
                let jf = self.emit(Op::JumpIfFalse(0));
                self.emit(Op::Jump(start as u32));
                self.patch(jf);
                for b in ctx.breaks {
                    self.patch(b);
                }
                Ok(())
            }
            Stmt::For {
                init,
                test,
                update,
                body,
            } => {
                self.scopes.push(Vec::new());
                let r = self.for_loop(init.as_deref(), test.as_deref(), update.as_deref(), body);
                self.scopes.pop();
                r
            }
            Stmt::Break(None) => {
                let idx = self
                    .loops
                    .iter()
                    .rposition(|c| c.target != JumpTarget::Label)
                    .ok_or(Bail)?;
                self.emit_exit_cleanup(idx, false)?;
                let j = self.emit(Op::Jump(0));
                self.loops[idx].breaks.push(j);
                Ok(())
            }
            Stmt::Continue(None) => {
                // `continue` skips switch contexts: it targets the innermost enclosing *loop*.
                let idx = self
                    .loops
                    .iter()
                    .rposition(|c| c.target == JumpTarget::Loop)
                    .ok_or(Bail)?;
                self.emit_exit_cleanup(idx, true)?;
                let j = self.emit(Op::Jump(0));
                self.loops[idx].continues.push(j);
                Ok(())
            }
            // Named breaks may also leave non-loop statements.
            Stmt::Break(Some(name)) => {
                let idx = self
                    .loops
                    .iter()
                    .rposition(|c| c.labels.iter().any(|l| l == name))
                    .ok_or(Bail)?;
                self.emit_exit_cleanup(idx, false)?;
                let j = self.emit(Op::Jump(0));
                self.loops[idx].breaks.push(j);
                Ok(())
            }
            Stmt::Continue(Some(name)) => {
                // A labelled continue must target a loop — a label on a switch is only a break
                // target (the parser rejects `continue` to it; not-found bails to the oracle).
                let idx = self
                    .loops
                    .iter()
                    .rposition(|c| {
                        c.target == JumpTarget::Loop && c.labels.iter().any(|l| l == name)
                    })
                    .ok_or(Bail)?;
                self.emit_exit_cleanup(idx, true)?;
                let j = self.emit(Op::Jump(0));
                self.loops[idx].continues.push(j);
                Ok(())
            }
            Stmt::Labeled { label, body } => {
                self.pending_labels.push(label.clone());
                match &**body {
                    Stmt::While { .. }
                    | Stmt::DoWhile { .. }
                    | Stmt::For { .. }
                    | Stmt::ForInOf { .. }
                    | Stmt::Switch { .. }
                    | Stmt::Labeled { .. } => self.stmt(body),
                    Stmt::Block(_) | Stmt::If { .. } => {
                        self.loops.push(LoopCtx {
                            labels: std::mem::take(&mut self.pending_labels),
                            target: JumpTarget::Label,
                            entry_try_depth: self.try_depth,
                            ..LoopCtx::default()
                        });
                        let result = self.stmt(body);
                        let ctx = self.loops.pop().unwrap();
                        result?;
                        for jump in ctx.breaks {
                            self.patch(jump);
                        }
                        Ok(())
                    }
                    _ => Err(Bail),
                }
            }
            // `switch`: the discriminant lands in a hidden slot; case tests run in source order
            // (exactly the oracle's two-phase evaluation), then bodies are laid out contiguously
            // so fall-through is just falling through. Any lexical/class/function declaration
            // directly in a case body bails — the oracle gives all cases one shared block scope
            // whose TDZ interleavings slots don't model.
            Stmt::Switch { disc, cases } => self.switch_statement(disc, cases),
            // `try { ... } catch (e?) { ... }` — no `finally` (bails), catch param an ident or none.
            // On a throw in the try region the VM unwinds to `catch_pc` with the exception pushed.
            Stmt::Try {
                block,
                handler,
                finalizer,
            } => {
                if finalizer.is_some() {
                    log_bail("stmt", "try/finally");
                    return Err(Bail);
                }
                let Some((param, catch_body)) = handler.as_deref() else {
                    return Err(Bail); // `try`/`finally` with no `catch`
                };
                if matches!(param, Some(p) if !matches!(p, Pattern::Ident(_))) {
                    return Err(Bail); // destructuring catch param
                }
                let push = self.emit(Op::PushHandler(0));
                self.try_depth += 1;
                self.scopes.push(Vec::new());
                let tr = self.block_body(block);
                self.scopes.pop();
                tr?;
                self.emit(Op::PopHandler);
                self.try_depth -= 1;
                let jmp_after = self.emit(Op::Jump(0));
                // Catch entry: the exception is on the stack.
                let catch_pc = self.ops.len() as u32;
                match &mut self.ops[push] {
                    Op::PushHandler(t) => *t = catch_pc,
                    _ => unreachable!(),
                }
                self.scopes.push(Vec::new());
                match param {
                    Some(Pattern::Ident(name)) => {
                        let slot = self.fresh_slot(name);
                        self.scope_bind(name, slot, false);
                        self.emit(Op::StoreLocal(slot));
                    }
                    _ => {
                        self.emit(Op::Pop); // no binding (or `catch {}`): discard the exception
                    }
                }
                let cr = self.block_body(catch_body);
                self.scopes.pop();
                cr?;
                self.patch(jmp_after);
                Ok(())
            }
            Stmt::ForInOf {
                decl: kind @ (None | Some(DeclKind::Var | DeclKind::Let | DeclKind::Const)),
                left,
                right,
                of: false,
                is_await: false,
                body,
            } => match &**left {
                Pattern::Ident(name) => self.for_in_statement(*kind, name, right, body),
                _ => Err(Bail),
            },
            // `for (x of it)`: the iterator and its `next` live in hidden slots; each step is
            // IterStepL + JumpIfFalse (existing branch machinery in both tiers); the body runs
            // under a per-iteration handler whose pad closes the iterator in throw mode and
            // rethrows. Exhaustion closes nothing (spec); break/return close via
            // `emit_exit_cleanup` / the Return arm. Other for-in heads, `for await`, and
            // captured loop variables stay on the tree-walker.
            Stmt::ForInOf {
                decl,
                left,
                right,
                of: true,
                is_await: false,
                body,
            } => {
                let labels = std::mem::take(&mut self.pending_labels);
                // The loop variable: a declaration binds a fresh (uncaptured — else the
                // per-iteration env freshness matters and we bail) slot scoped to the loop; a
                // bare identifier assigns an existing binding or a free name. Spec order for a
                // lexical declaration: the fresh binding exists — in TDZ — while the iterable
                // expression evaluates (`for (const x of [x])` throws a ReferenceError), so the
                // scope and Tdz emit BEFORE `right`.
                self.scopes.push(Vec::new());
                enum Bind {
                    Slot(u16),
                    Cap(u32),
                    Name(u32),
                    /// Destructuring lexical head: bound by `destructure_store` INSIDE the
                    /// body's handler region (a binding throw must IteratorClose in throw mode,
                    /// which is exactly what the body's abort pad does).
                    Pattern(DeclKind),
                }
                let bind = match (&**left, decl) {
                    (_, Some(DeclKind::Using | DeclKind::AwaitUsing)) => {
                        self.scopes.pop();
                        return Err(Bail);
                    }
                    (Pattern::Ident(name), Some(kind)) => {
                        // An env-homed name blocks a head slot — except a homed block lexical
                        // (`Compiler::homed_lexicals`), which a fresh slot shadows correctly.
                        if self.env_names.contains_key(name) && !self.homed_lexicals.contains(name)
                        {
                            self.scopes.pop();
                            return Err(Bail);
                        }
                        let slot = self.fresh_slot(name);
                        self.scope_bind(name, slot, matches!(kind, DeclKind::Const));
                        if matches!(kind, DeclKind::Let | DeclKind::Const) {
                            self.tdz_slots.insert(slot);
                            self.emit(Op::Tdz(slot));
                        }
                        Bind::Slot(slot)
                    }
                    (pat, Some(kind @ (DeclKind::Let | DeclKind::Const))) => {
                        // A destructuring lexical head: fresh uncaptured slots for every leaf,
                        // declared (in TDZ) before `right` like the ident path. `var` patterns
                        // would have to write hoisted function-scope bindings — those stay in
                        // the oracle.
                        let mut leaf_names = FastSet::default();
                        pat_idents(pat, &mut leaf_names);
                        if leaf_names.iter().any(|n| {
                            self.env_names.contains_key(n) && !self.homed_lexicals.contains(n)
                        }) || self
                            .declare_lexical_pattern(pat, matches!(kind, DeclKind::Const))
                            .is_err()
                        {
                            self.scopes.pop();
                            return Err(Bail);
                        }
                        Bind::Pattern(*kind)
                    }
                    (_, Some(DeclKind::Var)) => {
                        self.scopes.pop();
                        return Err(Bail);
                    }
                    (Pattern::Ident(name), None) => match self.home(name) {
                        Some(Home::Slot(slot, is_const)) => {
                            if is_const {
                                self.scopes.pop();
                                return Err(Bail);
                            }
                            Bind::Slot(slot)
                        }
                        Some(Home::Env(is_const)) => {
                            if is_const {
                                self.scopes.pop();
                                return Err(Bail);
                            }
                            Bind::Cap(self.name_idx(name))
                        }
                        None => Bind::Name(self.name_idx(name)),
                    },
                    // Destructuring *assignment* head (`for ([a, b] of xs)`) — oracle.
                    (_, None) => {
                        self.scopes.pop();
                        return Err(Bail);
                    }
                };
                let er = self.expr(right);
                if er.is_err() {
                    self.scopes.pop();
                    return er;
                }
                let iter_s = self.fresh_slot("%iter%");
                let next_s = self.fresh_slot("%next%");
                self.emit(Op::GetIter);
                self.emit(Op::StoreLocal(next_s));
                self.emit(Op::StoreLocal(iter_s));
                self.loops.push(LoopCtx {
                    labels,
                    entry_try_depth: self.try_depth,
                    foreach_iter: Some(iter_s),
                    ..Default::default()
                });
                let loop_head = self.ops.len();
                self.emit(Op::IterStepL(iter_s, next_s));
                let jexit = self.emit(Op::JumpIfFalse(0));
                match bind {
                    Bind::Slot(slot) => {
                        self.emit(Op::StoreLocal(slot));
                    }
                    Bind::Cap(n) => {
                        self.emit(Op::StoreCap(n));
                    }
                    Bind::Name(n) => {
                        self.emit_store_name(n);
                    }
                    Bind::Pattern(_) => {} // bound below, inside the handler region
                }
                let push = self.emit(Op::PushHandler(0));
                self.try_depth += 1;
                self.loops.last_mut().expect("just pushed").body_try_depth = self.try_depth;
                let body_start = self.ops.len();
                let r = match bind {
                    Bind::Pattern(kind) => self
                        .destructure_store(left, kind)
                        .and_then(|()| self.stmt(body)),
                    _ => self.stmt(body),
                };
                if let (Bind::Slot(slot), Pattern::Ident(name)) = (bind, &**left) {
                    if self.loop_consts.contains(name) {
                        // No closure in the RHS or initializer is rewritten.
                        // A method or nested snapshot needs a different environment layout.
                        for op in &mut self.ops[body_start..] {
                            match *op {
                                Op::MakeClosure(f, n) => *op = Op::MakeLoopClosure(f, n, slot),
                                Op::MakeLoopClosure(..) | Op::DefineLiteralMethod(..) => {
                                    return Err(Bail)
                                }
                                _ => {}
                            }
                        }
                    }
                }
                let ctx = self.loops.pop().expect("just pushed");
                self.scopes.pop();
                r?;
                self.emit(Op::PopHandler);
                self.try_depth -= 1;
                // continues re-enter at the step (the loop head re-pushes the body handler —
                // their cleanup already popped it).
                for j in ctx.continues {
                    match &mut self.ops[j] {
                        Op::Jump(t) => *t = loop_head as u32,
                        _ => unreachable!("continue is a jump"),
                    }
                }
                self.emit(Op::Jump(0));
                let jback = self.ops.len() - 1;
                match &mut self.ops[jback] {
                    Op::Jump(t) => *t = loop_head as u32,
                    _ => unreachable!(),
                }
                // The body's catch pad: swallow-close + rethrow (always abrupt).
                let abort_pc = self.ops.len() as u32;
                match &mut self.ops[push] {
                    Op::PushHandler(t) => *t = abort_pc,
                    _ => unreachable!(),
                }
                self.emit(Op::IterAbortL(iter_s));
                // Exhaustion lands here (the step's bool was false): drop the undefined
                // placeholder the step pushed; no close on a completed iterator.
                self.patch(jexit);
                self.emit(Op::Pop);
                // Breaks jump here too — their cleanup (pop handler + close) ran at the site.
                let after = self.ops.len() as u32;
                for j in ctx.breaks {
                    match &mut self.ops[j] {
                        Op::Jump(t) => *t = after,
                        _ => unreachable!("break is a jump"),
                    }
                }
                Ok(())
            }
            other => {
                log_bail_debug("stmt", other, 60);
                Err(Bail)
            }
        }
    }

    /// Emit the bookkeeping a `break`/`continue` targeting `self.loops[target]` must run before
    /// its jump: pop every `try`/for-of-body handler region opened since the target's entry (a
    /// stale handler would catch unrelated throws later in the frame), and IteratorClose each
    /// for-of iterator being abandoned — the target's own iterator too for a `break`, but not
    /// for a `continue` (the loop keeps iterating). Crossing more than one for-of level bails:
    /// the spec cascades close errors through the *outer* loop's throw-mode close, which this
    /// flat emission doesn't model (the tree-walker gets it right by unwinding).
    fn emit_exit_cleanup(&mut self, target: usize, is_continue: bool) -> CResult {
        // For-of levels whose iterator is abandoned by this jump.
        let closes: Vec<(usize, u16, u32)> = self
            .loops
            .iter()
            .enumerate()
            .skip(if is_continue { target + 1 } else { target })
            .filter_map(|(k, c)| c.foreach_iter.map(|it| (k, it, c.body_try_depth)))
            .collect();
        if closes.len() > 1 {
            return Err(Bail);
        }
        let mut depth_now = self.try_depth;
        if let Some(&(_, iter_s, body_depth)) = closes.last() {
            // Pop the regions inside the for-of body, then its own body handler, then close.
            for _ in body_depth..depth_now {
                self.emit(Op::PopHandler);
            }
            self.emit(Op::PopHandler);
            self.emit(Op::IterCloseL(iter_s));
            depth_now = body_depth - 1;
        }
        // Remaining regions down to the target's entry (plain `try`s between the loops — and for
        // a continue to a for-of, its own body handler, which the loop head re-pushes).
        let floor = self.loops[target].entry_try_depth;
        for _ in floor..depth_now {
            self.emit(Op::PopHandler);
        }
        Ok(())
    }

    fn record_statement(
        &mut self,
        locations: Option<&crate::diagnostics::Locations>,
        index: usize,
    ) {
        if let (Some(map), Some(locations)) = (&mut self.statements, locations) {
            if self.plan_stack.len() == 1 {
                if let Some(&offset) = locations.offsets.get(index) {
                    map.mark(self.ops.len(), offset);
                }
            }
        }
    }

    fn block_body(&mut self, body: &Block) -> CResult {
        self.declare_block_lexicals(body)?;
        let parent = self
            .statements
            .as_ref()
            .and_then(|map| map.locations.offsets.last().copied());
        for (index, s) in body.iter().enumerate() {
            self.record_statement(body.locations.as_deref(), index);
            self.stmt(s)?;
        }
        if let (Some(map), Some(offset)) = (&mut self.statements, parent) {
            if self.plan_stack.len() == 1 {
                map.mark(self.ops.len(), offset);
            }
        }
        Ok(())
    }

    fn for_loop(
        &mut self,
        init: Option<&ForInit>,
        test: Option<&Expr>,
        update: Option<&Expr>,
        body: &Stmt,
    ) -> CResult {
        // Claim any labels from an enclosing `Stmt::Labeled` before the head runs, so they land on
        // this loop's context (the head itself introduces no labelled break/continue targets).
        let labels = std::mem::take(&mut self.pending_labels);
        match init {
            Some(ForInit::VarDecl { kind, decls }) => {
                if matches!(kind, DeclKind::Using | DeclKind::AwaitUsing) {
                    return Err(Bail);
                }
                if matches!(kind, DeclKind::Let | DeclKind::Const) {
                    for (pat, _) in decls {
                        let Pattern::Ident(name) = pat else {
                            return Err(Bail);
                        };
                        let slot = self.fresh_slot(name);
                        self.scope_bind(name, slot, matches!(kind, DeclKind::Const));
                        self.tdz_slots.insert(slot);
                        self.emit(Op::Tdz(slot));
                    }
                }
                for (pat, initv) in decls {
                    let Pattern::Ident(name) = pat else {
                        return Err(Bail);
                    };
                    let home = self.home(name).ok_or(Bail)?;
                    match initv {
                        Some(e) => self.named_expr(e, name)?,
                        None if matches!(kind, DeclKind::Var) => continue,
                        None => {
                            self.emit(Op::Undef);
                        }
                    }
                    match home {
                        Home::Slot(slot, _) => self.emit(Op::StoreLocal(slot)),
                        Home::Env(false) if matches!(kind, DeclKind::Var) => {
                            let n = self.name_idx(name);
                            self.emit(Op::StoreCap(n))
                        }
                        Home::Env(_) => return Err(Bail),
                    };
                }
            }
            Some(ForInit::Expr(e)) => {
                self.expr_stmt(e)?;
            }
            None => {}
        }
        let start = self.ops.len();
        let jf = match test {
            Some(t) => {
                self.expr(t)?;
                Some(self.emit(Op::JumpIfFalse(0)))
            }
            None => None,
        };
        self.loops.push(LoopCtx {
            labels,
            entry_try_depth: self.try_depth,
            ..LoopCtx::default()
        });
        let r = self.stmt(body);
        let ctx = self.loops.pop().unwrap();
        r?;
        let cont = self.ops.len();
        for c in ctx.continues {
            match &mut self.ops[c] {
                Op::Jump(t) => *t = cont as u32,
                _ => unreachable!(),
            }
        }
        if let Some(u) = update {
            self.expr_stmt(u)?;
        }
        self.emit(Op::Jump(start as u32));
        if let Some(jf) = jf {
            self.patch(jf);
        }
        for b in ctx.breaks {
            self.patch(b);
        }
        Ok(())
    }

    /// Compile an expression whose value is discarded (an expression statement, or a `for`
    /// header's init / update). Assignments and `++`/`--` to a local drop their producing `Dup`
    /// (and the trailing `Pop`); everything else falls back to `expr` + `Pop`. Semantically
    /// identical to `self.expr(e)?; self.emit(Op::Pop)` — the only difference is the unobservable
    /// result value.
    fn expr_stmt(&mut self, e: &Expr) -> CResult {
        match e {
            Expr::Paren(inner) => return self.expr_stmt(inner),
            // A comma expression as a statement: every operand is evaluated for effect only.
            Expr::Seq(exprs) => {
                for ex in exprs {
                    self.expr_stmt(ex)?;
                }
                return Ok(());
            }
            Expr::Update { op, arg, .. } => {
                let kind = match **op {
                    "++" => UpdKind::IncDiscard,
                    "--" => UpdKind::DecDiscard,
                    _ => return Err(Bail),
                };
                return self.update_target(arg, kind);
            }
            Expr::Assign { op, target, value } => {
                return self.assign_discard(op, target, value);
            }
            _ => {}
        }
        self.expr(e)?;
        self.emit(Op::Pop);
        Ok(())
    }

    /// Compile a discarded assignment: the fast `Dup`-free lowering when the target is a plain
    /// local / free name / `obj.x` / `obj[k]`, otherwise the generic value-producing `assign`
    /// followed by `Pop` (identical to `self.expr(assign)?; Pop`).
    fn assign_discard(&mut self, op: &str, target: &Expr, value: &Expr) -> CResult {
        if self.try_assign_discard(op, target, value)? {
            return Ok(());
        }
        self.assign(op, target, value)?;
        self.emit(Op::Pop);
        Ok(())
    }

    /// Fast lowering for a discarded assignment (no `Dup`, no trailing `Pop`). Returns `Ok(true)`
    /// when it emitted the assignment, `Ok(false)` to defer to the generic `assign` + `Pop` path
    /// (which handles — or itself bails on — the forms not covered here). Any `Bail` from a
    /// compiled sub-expression propagates: the generic path would bail identically.
    fn try_assign_discard(&mut self, op: &str, target: &Expr, value: &Expr) -> Result<bool, Bail> {
        // Logical assignment needs the generic path's short-circuiting and retained Reference.
        if matches!(op, "&&=" | "||=" | "??=") {
            return Ok(false);
        }
        if let ("=", Expr::Array(lhs), Expr::Array(rhs)) = (op, target, value) {
            use ArrayElem::Item;
            if let ([Item(Expr::Ident(a)), Item(Expr::Ident(b))], [Item(x), Item(y)]) =
                (lhs.as_slice(), rhs.as_slice())
            {
                if let (Some(Home::Slot(a, false)), Some(Home::Slot(b, false))) =
                    (self.home(a), self.home(b))
                {
                    self.expr(x)?;
                    self.expr(y)?;
                    self.emit(Op::AssignPair(a, b));
                    return Ok(true);
                }
            }
        }
        match target {
            Expr::Ident(name) => match self.home(name) {
                Some(Home::Slot(slot, is_const)) => {
                    if is_const {
                        return Ok(false);
                    }
                    if op == "=" {
                        self.named_expr(value, name)?;
                    } else {
                        self.emit(Op::LoadLocal(slot));
                        self.expr(value)?;
                        self.emit_compound(op)?;
                    }
                    self.emit(Op::StoreLocal(slot));
                    Ok(true)
                }
                Some(Home::Env(is_const)) => {
                    if is_const {
                        return Ok(false); // runtime TypeError — the oracle's business
                    }
                    let n = self.name_idx(name);
                    if op == "=" {
                        self.named_expr(value, name)?;
                    } else {
                        self.emit(Op::LoadCap(n));
                        self.expr(value)?;
                        self.emit_compound(op)?;
                    }
                    self.emit(Op::StoreCap(n));
                    Ok(true)
                }
                None => {
                    let i = self.name_idx(name);
                    if op == "=" {
                        // StoreName already consumes the value without re-pushing it.
                        self.named_expr(value, name)?;
                    } else {
                        // Resolve/read before the RHS, as compound assignment requires. Compiled
                        // closures under `with` are rejected at entry and direct eval in this
                        // body prevents compilation, so no nearer binding can appear between
                        // this read and StoreName; re-resolution names the same Reference.
                        let c = self.new_name_cache(i);
                        self.emit(Op::LoadName(i, c));
                        self.expr(value)?;
                        self.emit_compound(op)?;
                    }
                    self.emit_store_name(i);
                    Ok(true)
                }
            },
            // Receiver-direct statement stores: `this.x = v` (always safe — `this` can't be
            // reassigned) and `slotlocal.x = v` when the RHS provably can't reassign the local
            // (the receiver is read at set time, after the RHS — evaluation order must agree).
            Expr::Member {
                obj: mobj,
                prop,
                optional: false,
                ..
            } if op == "="
                && !prop.starts_with('#')
                && match &**mobj {
                    Expr::This => self.direct_this_allowed(),
                    Expr::Ident(name) => {
                        matches!(self.home(name), Some(Home::Slot(..))) && no_assign_to(value, name)
                    }
                    _ => false,
                } =>
            {
                self.expr(value)?;
                let i = self.name_idx(prop);
                let c = self.new_cache(i);
                match &**mobj {
                    Expr::This => {
                        if self.inline_depth > 0 {
                            match self.inline_this {
                                Some(slot) => {
                                    self.emit(Op::SetPropLocalDrop(slot, i, c));
                                }
                                None => return Err(Bail), // splice without a this binding
                            }
                        } else {
                            self.uses_this = true;
                            self.emit(Op::SetPropThisDrop(i, c));
                        }
                    }
                    Expr::Ident(name) => {
                        let Some(Home::Slot(slot, _)) = self.home(name) else {
                            unreachable!()
                        };
                        self.emit(Op::SetPropLocalDrop(slot, i, c));
                    }
                    _ => unreachable!(),
                }
                Ok(true)
            }
            Expr::Member {
                obj,
                prop,
                optional: false,
                ..
            } if !matches!(**obj, Expr::Super) && !prop.starts_with('#') => {
                self.expr(obj)?;
                let i = self.name_idx(prop);
                if op == "+=" {
                    // Fused append: same evaluation order (read before RHS), and the op itself
                    // falls back to the generic Add + store when anything isn't plain strings.
                    self.emit(Op::Dup);
                    let cg = self.new_cache(i);
                    self.emit(Op::GetProp(i, cg));
                    self.expr(value)?;
                    let c = self.new_cache(i);
                    self.emit(Op::AppendProp(i, c));
                    return Ok(true);
                }
                if op == "=" {
                    self.expr(value)?;
                } else {
                    self.emit(Op::Dup);
                    let cg = self.new_cache(i);
                    self.emit(Op::GetProp(i, cg));
                    self.expr(value)?;
                    self.emit_compound(op)?;
                }
                let c = self.new_cache(i);
                self.emit(Op::SetPropDrop(i, c));
                Ok(true)
            }

            Expr::Index {
                obj,
                index,
                optional: false,
                ..
            } if !matches!(**obj, Expr::Super) => {
                if let Some(slot) = self.fused_elem_slot(obj, &[index.as_ref(), value]) {
                    self.expr(index)?;
                    if op == "=" {
                        self.expr(value)?;
                    } else {
                        // Compound: coerce a side-effecting key once (Num keys pass raw), then
                        // read-modify-write against the slot base — one Dup, no receiver churn.
                        self.emit(Op::ToPropKeyLocal(slot));
                        self.emit(Op::Dup);
                        self.emit(Op::GetElemLocal(slot));
                        self.expr(value)?;
                        self.emit_compound(op)?;
                    }
                    self.emit(Op::SetElemLocalDrop(slot));
                    return Ok(true);
                }
                self.expr(obj)?;
                self.expr(index)?;
                if op == "=" {
                    self.expr(value)?;
                } else {
                    self.emit(Op::ToPropKey);
                    self.emit(Op::Dup2);
                    self.emit(Op::GetElem);
                    self.expr(value)?;
                    self.emit_compound(op)?;
                }
                self.emit(Op::SetElemDrop);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Emit a closure over the current environment; `name` applies NamedEvaluation to an
    /// anonymous function expression (`var f = function(){}` → `f.name === "f"`).
    fn emit_closure(&mut self, f: &Rc<Function>, name: Option<&str>) {
        let fidx = self.funcs.len() as u32;
        self.funcs.push(f.clone());
        let name_idx = match name {
            Some(n) if f.name.is_none() => self.const_idx(Value::Str(n.into())),
            _ => u32::MAX,
        };
        self.emit(Op::MakeClosure(fidx, name_idx));
    }

    /// Compile a value expression in a naming position (declaration/assignment to `name`).
    fn named_expr(&mut self, e: &Expr, name: &str) -> CResult {
        if let Expr::Func(f) = e {
            self.emit_closure(f, Some(name));
            return Ok(());
        }
        self.expr(e)
    }

    fn expr(&mut self, e: &Expr) -> CResult {
        let parent = if let Some(map) = &mut self.statements {
            let offset = e.continuation();
            if offset != 0 && self.plan_stack.len() == 1 {
                let previous = map.locations.offsets.last().copied();
                map.mark(self.ops.len(), offset);
                previous
            } else {
                None
            }
        } else {
            None
        };
        self.expr_inner(e)?;
        if let (Some(map), Some(offset)) = (&mut self.statements, parent) {
            map.mark(self.ops.len(), offset);
        }
        Ok(())
    }

    fn expr_inner(&mut self, e: &Expr) -> CResult {
        match e {
            Expr::Func(f) => {
                self.emit_closure(f, None);
                Ok(())
            }
            Expr::Num(n) => {
                let i = self.const_idx(Value::Num(*n));
                self.emit(Op::Const(i));
                Ok(())
            }
            Expr::Str(s) => {
                let i = self.const_idx(Value::Str(s.clone()));
                self.emit(Op::Const(i));
                Ok(())
            }
            Expr::Bool(b) => {
                let i = self.const_idx(Value::Bool(*b));
                self.emit(Op::Const(i));
                Ok(())
            }
            Expr::Null => {
                let i = self.const_idx(Value::Null);
                self.emit(Op::Const(i));
                Ok(())
            }
            Expr::Undefined => {
                self.emit(Op::Undef);
                Ok(())
            }
            Expr::BigInt(n) => {
                let i = self.const_idx(Value::BigInt(n.clone()));
                self.emit(Op::Const(i));
                Ok(())
            }
            Expr::Ident(name) => {
                match self.home(name) {
                    Some(Home::Slot(slot, _)) => {
                        self.emit(Op::LoadLocal(slot));
                    }
                    Some(Home::Env(_)) => {
                        let i = self.name_idx(name);
                        self.emit(Op::LoadCap(i));
                    }
                    None => {
                        let i = self.name_idx(name);
                        let c = self.new_name_cache(i);
                        self.emit(Op::LoadName(i, c));
                    }
                };
                Ok(())
            }
            Expr::This => {
                self.emit_this();
                Ok(())
            }
            Expr::Paren(inner) => self.expr(inner),
            Expr::Seq(exprs) => {
                if let Some((last, discarded)) = exprs.split_last() {
                    for ex in discarded {
                        self.expr_stmt(ex)?;
                    }
                    self.expr(last)?;
                }
                Ok(())
            }
            Expr::Member {
                obj,
                prop,
                optional: false,
                ..
            } if !matches!(**obj, Expr::Super) && prop.starts_with('#') => {
                self.expr(obj)?;
                let i = self.name_idx(prop);
                self.emit(Op::GetPrivate(i));
                Ok(())
            }
            Expr::Member {
                obj,
                prop,
                optional: false,
                ..
            } if !matches!(**obj, Expr::Super) && !prop.starts_with('#') => {
                // Receiver-direct forms: `this.x` and `slotlocal.x` skip the operand-stack
                // round trip (push + refcount bump + drop) entirely.
                match &**obj {
                    // Inside a splice `this` is the receiver slot; otherwise the frame binding.
                    Expr::This if self.inline_depth > 0 => {
                        if let Some(slot) = self.inline_this {
                            let i = self.name_idx(prop);
                            let c = self.new_cache(i);
                            self.emit(Op::GetPropLocal(slot, i, c));
                            return Ok(());
                        }
                    }
                    Expr::This if self.direct_this_allowed() => {
                        self.uses_this = true;
                        let i = self.name_idx(prop);
                        let c = self.new_cache(i);
                        self.emit(Op::GetPropThis(i, c));
                        return Ok(());
                    }
                    Expr::Ident(name) => {
                        if let Some(Home::Slot(slot, _)) = self.home(name) {
                            let i = self.name_idx(prop);
                            let c = self.new_cache(i);
                            self.emit(Op::GetPropLocal(slot, i, c));
                            return Ok(());
                        }
                    }
                    _ => {}
                }
                self.expr(obj)?;
                let i = self.name_idx(prop);
                let c = self.new_cache(i);
                self.emit(Op::GetProp(i, c));
                Ok(())
            }
            Expr::Index {
                obj,
                index,
                optional: false,
                ..
            } if !matches!(**obj, Expr::Super) => {
                if let Some(slot) = self.fused_elem_slot(obj, &[index.as_ref()]) {
                    self.expr(index)?;
                    self.emit(Op::GetElemLocal(slot));
                } else {
                    self.expr(obj)?;
                    self.expr(index)?;
                    self.emit(Op::GetElem);
                }
                Ok(())
            }
            Expr::Binary { op, left, right } => {
                self.expr(left)?;
                self.expr(right)?;
                let bop = match **op {
                    "+" => Op::Add,
                    "-" => Op::Sub,
                    "*" => Op::Mul,
                    "/" => Op::Div,
                    "%" => Op::Mod,
                    "&" => Op::BitAnd,
                    "|" => Op::BitOr,
                    "^" => Op::BitXor,
                    "<<" => Op::Shl,
                    ">>" => Op::Shr,
                    ">>>" => Op::UShr,
                    "<" => Op::Lt,
                    ">" => Op::Gt,
                    "<=" => Op::Le,
                    ">=" => Op::Ge,
                    "==" => Op::EqEq,
                    "!=" => Op::NotEq,
                    "===" => Op::StrictEq,
                    "!==" => Op::StrictNotEq,
                    "instanceof" => Op::InstanceOf(self.new_single_cache()),
                    other => {
                        let i = self.name_idx(other);
                        Op::GenBin(i)
                    }
                };
                self.emit(bop);
                Ok(())
            }
            Expr::Logical { op, left, right } => {
                self.expr(left)?;
                let j = match **op {
                    "&&" => self.emit(Op::JumpIfFalsePeek(0)),
                    "||" => self.emit(Op::JumpIfTruePeek(0)),
                    "??" => self.emit(Op::JumpIfNotNullishPeek(0)),
                    _ => return Err(Bail),
                };
                self.emit(Op::Pop);
                self.expr(right)?;
                self.patch(j);
                Ok(())
            }
            Expr::Cond { test, cons, alt } => {
                self.expr(test)?;
                let jf = self.emit(Op::JumpIfFalse(0));
                self.expr(cons)?;
                let jend = self.emit(Op::Jump(0));
                self.patch(jf);
                self.expr(alt)?;
                self.patch(jend);
                Ok(())
            }
            Expr::Unary { op, arg } => {
                match **op {
                    "-" => {
                        self.expr(arg)?;
                        self.emit(Op::Neg);
                    }
                    "+" => {
                        self.expr(arg)?;
                        self.emit(Op::Plus);
                    }
                    "!" => {
                        self.expr(arg)?;
                        self.emit(Op::Not);
                    }
                    "~" => {
                        self.expr(arg)?;
                        self.emit(Op::BitNot);
                    }
                    "void" if matches!(&**arg, Expr::Num(_)) => {
                        self.emit(Op::Undef);
                    }
                    "void" => {
                        self.expr(arg)?;
                        self.emit(Op::Void);
                    }
                    "typeof" => {
                        if let Expr::Ident(n) = &**arg {
                            if self.home(n).is_none() {
                                let name = self.name_idx(n);
                                self.emit(Op::TypeofName(name));
                                return Ok(());
                            }
                        }
                        self.expr(arg)?;
                        self.emit(Op::Typeof);
                    }
                    "delete" => return self.delete_expr(arg),
                    _ => return Err(Bail),
                }
                Ok(())
            }
            Expr::Await(arg) => {
                self.expr(arg)?;
                self.emit(Op::Await);
                Ok(())
            }
            Expr::Yield { delegate, arg } => {
                if !GENERATOR_COMPILE.with(|g| g.get()) {
                    return Err(Bail);
                }
                // `return()` at this yield completes the body without unwinding, so an enclosing
                // for-of iterator would never see IteratorClose. Keep those on the coroutine.
                if self.loops.iter().any(|l| l.foreach_iter.is_some()) {
                    log_bail("expr", "yield inside for-of");
                    return Err(Bail);
                }
                match arg {
                    Some(a) => self.expr(a)?,
                    None => {
                        self.emit(Op::Undef);
                    }
                }
                self.emit(if *delegate {
                    Op::YieldDelegate
                } else {
                    Op::Yield
                });
                Ok(())
            }
            Expr::Update { op, prefix, arg } => {
                let kind = match (**op, *prefix) {
                    ("++", true) => UpdKind::PreInc,
                    ("--", true) => UpdKind::PreDec,
                    ("++", false) => UpdKind::PostInc,
                    ("--", false) => UpdKind::PostDec,
                    _ => return Err(Bail),
                };
                self.update_target(arg, kind)
            }
            Expr::Assign { op, target, value } => self.assign(op, target, value),
            Expr::ToStr(inner) => {
                self.expr(inner)?;
                self.emit(Op::ToStr);
                Ok(())
            }
            Expr::OptionalChain(inner) => {
                let mut shorts = Vec::new();
                self.opt_chain(inner, &mut shorts)?;
                if shorts.is_empty() {
                    return Ok(()); // no optional link actually taken a short path
                }
                let done = self.emit(Op::Jump(0));
                for j in shorts {
                    self.patch(j);
                }
                self.emit(Op::Undef);
                self.patch(done);
                Ok(())
            }
            Expr::Call {
                callee,
                args,
                optional: false,
            } => {
                // Direct eval can see the activation — bail the function.
                if matches!(&**callee, Expr::Ident(n) if n == "eval") {
                    return Err(Bail);
                }
                match &**callee {
                    Expr::Member {
                        obj,
                        prop,
                        optional: false,
                        ..
                    } if !matches!(**obj, Expr::Super) => {
                        self.expr(obj)?;
                        let i = self.name_idx(prop);
                        if prop.starts_with('#') {
                            self.emit(Op::GetPrivateMethod(i));
                        } else {
                            let c = self.new_cache(i);
                            self.emit(Op::GetMethod(i, c));
                        }
                        if self.call_args(args)? {
                            self.emit(Op::CallSpreadThis(args.len() as u16));
                        } else {
                            let plan_hit = self.plan_hit();
                            let cc = self.new_call_cache();
                            match plan_hit {
                                Some(entry) => {
                                    self.emit_call_with_inline(entry, args.len() as u16, cc, true)
                                }
                                None => {
                                    self.emit(Op::CallWithThis(args.len() as u16, cc));
                                }
                            }
                        }
                    }
                    Expr::Index {
                        obj,
                        index,
                        optional: false,
                        ..
                    } if !matches!(**obj, Expr::Super) => {
                        self.expr(obj)?;
                        self.expr(index)?;
                        self.emit(Op::GetMethodElem);
                        if self.call_args(args)? {
                            self.emit(Op::CallSpreadThis(args.len() as u16));
                        } else {
                            let plan_hit = self.plan_hit();
                            let cc = self.new_call_cache();
                            match plan_hit {
                                Some(entry) => {
                                    self.emit_call_with_inline(entry, args.len() as u16, cc, true)
                                }
                                None => {
                                    self.emit(Op::CallWithThis(args.len() as u16, cc));
                                }
                            }
                        }
                    }
                    Expr::Super => return Err(Bail),
                    Expr::Ident(name) if self.home(name).is_none() => {
                        // Free-name callee: resolved before the arguments (spec order), and a
                        // `with (obj) f()` hit supplies obj as `this`.
                        let i = self.name_idx(name);
                        let c = self.new_name_cache(i);
                        self.emit(Op::LoadNameForCall(i, c));
                        if self.call_args(args)? {
                            self.emit(Op::CallSpreadThis(args.len() as u16));
                        } else {
                            let plan_hit = self.plan_hit();
                            let cc = self.new_call_cache();
                            match plan_hit {
                                Some(entry) => {
                                    self.emit_call_with_inline(entry, args.len() as u16, cc, true)
                                }
                                None => {
                                    self.emit(Op::CallWithThis(args.len() as u16, cc));
                                }
                            }
                        }
                    }
                    other => {
                        self.expr(other)?;
                        if self.call_args(args)? {
                            self.emit(Op::CallSpread(args.len() as u16));
                        } else {
                            let plan_hit = self.plan_hit();
                            let cc = self.new_call_cache();
                            match plan_hit {
                                Some(entry) => {
                                    self.emit_call_with_inline(entry, args.len() as u16, cc, false)
                                }
                                None => {
                                    self.emit(Op::Call(args.len() as u16, cc));
                                }
                            }
                        }
                    }
                }
                Ok(())
            }
            Expr::New { callee, args } => {
                self.expr(callee)?;
                for a in args.iter() {
                    let ArrayElem::Item(a) = a else {
                        return Err(Bail);
                    };
                    self.expr(a)?;
                }
                let cache = self.new_construct_cache();
                self.emit(Op::New(args.len() as u16, cache));
                Ok(())
            }
            Expr::Regex { body, flags } => {
                let body = self.name_idx(body);
                let flags = self.name_idx(flags);
                self.emit(Op::MakeRegExp(body, flags));
                Ok(())
            }
            Expr::Array(elems) => self.array_literal(elems),
            Expr::Object(props) => self.object_literal(props),
            other => {
                log_bail_debug("expr", other, 60);
                Err(Bail)
            }
        }
    }

    /// `++`/`--` on a local slot, `obj.name`, or `obj[k]`; `kind` carries pre/post/discard.
    fn update_target(&mut self, arg: &Expr, kind: UpdKind) -> CResult {
        match arg {
            Expr::Paren(inner) => self.update_target(inner, kind),
            Expr::Ident(name) => match self.home(name) {
                Some(Home::Slot(slot, false)) => {
                    self.emit(Op::UpdateLocal(slot, kind));
                    Ok(())
                }
                Some(Home::Env(false)) => {
                    let n = self.name_idx(name);
                    self.emit(Op::UpdateCap(n, kind));
                    Ok(())
                }
                Some(Home::Slot(_, true)) | Some(Home::Env(true)) => Err(Bail),
                None => {
                    let n = self.name_idx(name);
                    let c = self.new_name_cache(n);
                    self.emit(Op::UpdateNameCached(n, c, kind));
                    Ok(())
                }
            },
            Expr::Member {
                obj,
                prop,
                optional: false,
                ..
            } if !matches!(**obj, Expr::Super) && prop.starts_with('#') => {
                self.expr(obj)?;
                let i = self.name_idx(prop);
                self.emit(Op::UpdatePrivate(i, kind));
                Ok(())
            }
            Expr::Member {
                obj,
                prop,
                optional: false,
                ..
            } if !matches!(**obj, Expr::Super) && !prop.starts_with('#') => {
                self.expr(obj)?;
                let i = self.name_idx(prop);
                let c = self.new_cache(i);
                self.emit(Op::UpdateProp(i, c, kind));
                Ok(())
            }
            Expr::Index {
                obj,
                index,
                optional: false,
                ..
            } if !matches!(**obj, Expr::Super) => {
                self.expr(obj)?;
                self.expr(index)?;
                self.emit(Op::UpdateElem(kind));
                Ok(())
            }
            other => {
                log_bail_debug("expr", other, 60);
                Err(Bail)
            }
        }
    }

    fn assign(&mut self, op: &str, target: &Expr, value: &Expr) -> CResult {
        if matches!(op, "&&=" | "||=" | "??=") {
            return self.logical_assign(op, target, value);
        }
        // Flat object assignment to mutable local slots. Leave the RHS on
        // the stack as the expression result. A getter can throw or observe
        // earlier stores, so interleave reads and writes in source order.
        if let ("=", Expr::Object(props)) = (op, target) {
            self.expr(value)?;
            self.emit(Op::DestructureGuard);
            for prop in props {
                let PropDef::KeyValue {
                    key,
                    value: Expr::Ident(name),
                } = prop
                else {
                    return Err(Bail);
                };
                let Some(Home::Slot(slot, false)) = self.home(name) else {
                    return Err(Bail);
                };
                let key = match key {
                    PropKey::Ident(k) => self.name_idx(k),
                    PropKey::Str(k) => self.name_idx(k),
                    _ => return Err(Bail),
                };
                self.emit(Op::Dup);
                let cache = self.new_cache(key);
                self.emit(Op::GetProp(key, cache));
                // StoreLocal also initializes declarations. Check TDZ here
                // at PutValue, after the potentially observable GetV.
                if self.tdz_slots.contains(&slot) {
                    self.emit(Op::LoadLocal(slot));
                    self.emit(Op::Pop);
                }
                self.emit(Op::StoreLocal(slot));
            }
            return Ok(());
        }
        match target {
            Expr::Ident(name) => match self.home(name) {
                Some(Home::Slot(slot, is_const)) => {
                    if is_const {
                        return Err(Bail);
                    }
                    if op == "=" {
                        self.named_expr(value, name)?;
                    } else {
                        self.emit(Op::LoadLocal(slot));
                        self.expr(value)?;
                        self.emit_compound(op)?;
                    }
                    self.emit(Op::Dup);
                    self.emit(Op::StoreLocal(slot));
                    Ok(())
                }
                Some(Home::Env(is_const)) => {
                    if is_const {
                        return Err(Bail);
                    }
                    let n = self.name_idx(name);
                    if op == "=" {
                        self.named_expr(value, name)?;
                    } else {
                        self.emit(Op::LoadCap(n));
                        self.expr(value)?;
                        self.emit_compound(op)?;
                    }
                    self.emit(Op::Dup);
                    self.emit(Op::StoreCap(n));
                    Ok(())
                }
                None => {
                    let i = self.name_idx(name);
                    if op == "=" {
                        self.named_expr(value, name)?;
                    } else {
                        // See the discarded-assignment path above for the stable-Reference proof.
                        let c = self.new_name_cache(i);
                        self.emit(Op::LoadName(i, c));
                        self.expr(value)?;
                        self.emit_compound(op)?;
                    }
                    self.emit(Op::Dup);
                    self.emit_store_name(i);
                    Ok(())
                }
            },
            Expr::Member {
                obj,
                prop,
                optional: false,
                ..
            } if !matches!(**obj, Expr::Super) && prop.starts_with('#') => {
                self.expr(obj)?;
                let i = self.name_idx(prop);
                if op == "=" {
                    self.expr(value)?;
                } else {
                    self.emit(Op::Dup);
                    self.emit(Op::GetPrivate(i));
                    self.expr(value)?;
                    self.emit_compound(op)?;
                }
                self.emit(Op::SetPrivate(i));
                Ok(())
            }
            Expr::Member {
                obj,
                prop,
                optional: false,
                ..
            } if !matches!(**obj, Expr::Super) && !prop.starts_with('#') => {
                self.expr(obj)?;
                let i = self.name_idx(prop);
                if op == "=" {
                    self.expr(value)?;
                } else {
                    // Compound: base evaluated once (Dup), get before the RHS — Reference order.
                    self.emit(Op::Dup);
                    let cg = self.new_cache(i);
                    self.emit(Op::GetProp(i, cg));
                    self.expr(value)?;
                    self.emit_compound(op)?;
                }
                let c = self.new_cache(i);
                self.emit(Op::SetProp(i, c));
                Ok(())
            }
            Expr::Index {
                obj,
                index,
                optional: false,
                ..
            } if !matches!(**obj, Expr::Super) => {
                if let Some(slot) = self.fused_elem_slot(obj, &[index.as_ref(), value]) {
                    self.expr(index)?;
                    if op == "=" {
                        self.expr(value)?;
                    } else {
                        self.emit(Op::ToPropKeyLocal(slot));
                        self.emit(Op::Dup);
                        self.emit(Op::GetElemLocal(slot));
                        self.expr(value)?;
                        self.emit_compound(op)?;
                    }
                    self.emit(Op::SetElemLocal(slot));
                    return Ok(());
                }
                self.expr(obj)?;
                self.expr(index)?;
                if op == "=" {
                    self.expr(value)?;
                } else {
                    // Compound: coerce a side-effecting key once, then read-modify-write.
                    self.emit(Op::ToPropKey);
                    self.emit(Op::Dup2);
                    self.emit(Op::GetElem);
                    self.expr(value)?;
                    self.emit_compound(op)?;
                }
                self.emit(Op::SetElem);
                Ok(())
            }
            _ => Err(Bail),
        }
    }

    /// Keep the original Reference until the short-circuit decision. Property receivers and
    /// computed keys stay on the stack across the RHS, including calls or async suspension.
    fn logical_assign(&mut self, op: &str, target: &Expr, value: &Expr) -> CResult {
        let reference_values = match target {
            Expr::Ident(name) => {
                if matches!(self.home(name), Some(Home::Slot(_, true) | Home::Env(true))) {
                    return Err(Bail); // The interpreter handles conditional writes to constants.
                }
                self.expr(target)?;
                0
            }
            Expr::Member {
                obj,
                prop,
                optional: false,
                ..
            } if !matches!(**obj, Expr::Super) && !prop.starts_with('#') => {
                self.expr(obj)?;
                self.emit(Op::Dup);
                let name = self.name_idx(prop);
                let cache = self.new_cache(name);
                self.emit(Op::GetProp(name, cache));
                1
            }
            Expr::Index {
                obj,
                index,
                optional: false,
                ..
            } if !matches!(**obj, Expr::Super) => {
                self.expr(obj)?;
                self.expr(index)?;
                self.emit(Op::ToPropKey);
                self.emit(Op::Dup2);
                self.emit(Op::GetElem);
                2
            }
            _ => return Err(Bail),
        };
        let skip = self.emit(match op {
            "&&=" => Op::JumpIfFalsePeek(0),
            "||=" => Op::JumpIfTruePeek(0),
            "??=" => Op::JumpIfNotNullishPeek(0),
            _ => return Err(Bail),
        });
        self.emit(Op::Pop);
        match target {
            Expr::Ident(name) => {
                self.named_expr(value, name)?;
                self.emit(Op::Dup);
                match self.home(name) {
                    Some(Home::Slot(slot, _)) => {
                        self.emit(Op::StoreLocal(slot));
                    }
                    Some(Home::Env(_)) => {
                        let name = self.name_idx(name);
                        self.emit(Op::StoreCap(name));
                    }
                    None => {
                        // As with compound assignment, direct eval/with prevent compilation,
                        // so RHS execution cannot introduce a nearer binding in this scope.
                        let name = self.name_idx(name);
                        self.emit_store_name(name);
                    }
                }
            }
            Expr::Member { prop, .. } => {
                self.expr(value)?;
                let name = self.name_idx(prop);
                let cache = self.new_cache(name);
                self.emit(Op::SetProp(name, cache));
            }
            Expr::Index { .. } => {
                self.expr(value)?;
                self.emit(Op::SetElem);
            }
            _ => unreachable!(),
        }
        if reference_values == 0 {
            self.patch(skip);
        } else {
            let done = self.emit(Op::Jump(0));
            self.patch(skip);
            // Remove the saved Reference without touching the result or invoking a setter.
            if self.slot_names.len() >= u16::MAX as usize {
                return Err(Bail);
            }
            let result = self.fresh_slot("%logical-result%");
            self.emit(Op::StoreLocal(result));
            for _ in 0..reference_values {
                self.emit(Op::Pop);
            }
            self.emit(Op::LoadLocal(result));
            self.patch(done);
        }
        Ok(())
    }

    fn emit_compound(&mut self, op: &str) -> CResult {
        let bop = match op {
            "+=" => Op::Add,
            "-=" => Op::Sub,
            "*=" => Op::Mul,
            "/=" => Op::Div,
            "%=" => Op::Mod,
            "&=" => Op::BitAnd,
            "|=" => Op::BitOr,
            "^=" => Op::BitXor,
            "<<=" => Op::Shl,
            ">>=" => Op::Shr,
            ">>>=" => Op::UShr,
            "**=" => {
                let i = self.name_idx("**");
                Op::GenBin(i)
            }
            _ => return Err(Bail),
        };
        self.emit(bop);
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// VM
// ---------------------------------------------------------------------------------------------

/// How one run of the VM ended: the body returned a value, suspended at an `await` (async bodies
/// only — see [`VmCoro`]), or — carried as `Err(Abrupt::Throw)` — threw.
pub enum VmStep {
    Done(Value),
    Await(Value),
    Yield(Value),
    /// `yield*` over this iterable.
    Delegate(Value),
}

/// Execute a compiled function body. `env` is the root for free-name resolution — the *definition*
/// environment when called leanly (see `Interp::call_user_inner`), since a compiled body has no
/// observable activation. Parameters seed straight into slots; `this_val` is the already-bound
/// `this` (computed only when the body reads it). Synchronous bodies only — an async body runs
/// through [`VmCoro`], which drives [`run_vm`] and can suspend it.
///
/// The slot and operand-stack buffers come from a per-interpreter pool ([`Interp::vm_pool`]) so a
/// hot call tree does not allocate two `Vec`s per call.
pub fn run(
    i: &mut Interp,
    chunk: &Chunk,
    env: &Env,
    this_val: Value,
    args: &[Value],
) -> Result<Value, Abrupt> {
    let orig_args = args;
    let params = chunk.prepare_parameters(i, args);
    let args = params.as_ref();
    // Captured locals (and a lexically-read `this`) live in a per-call activation env; slots
    // hold everything else. No captures → the definition env is used directly.
    let env = chunk.make_run_env(i, env, &this_val, args);
    let (mut slots, mut stack) = i.vm_pool.pop().unwrap_or_default();
    let seed = chunk.n_params.min(args.len());
    slots.extend_from_slice(&args[..seed]);
    slots.resize(chunk.n_slots, Value::Undefined);
    if let Some(s) = chunk.arguments_slot {
        slots[s as usize] = Value::Obj(i.make_compiled_arguments_object(args, &env));
    }
    drop(params);
    let mut cf_node = crate::interpreter::CompiledFrame {
        frame_index: i.fn_frames.len().saturating_sub(1),
        chunk: chunk as *const Chunk,
        slots: slots.as_ptr(),
        slots_packed: std::cell::Cell::new(std::ptr::null()),
        n_slots: slots.len(),
        raw_args: Some((orig_args.as_ptr(), orig_args.len())),
        argc: orig_args.len(),
        surplus: (std::ptr::null(), 0),
        prev: std::ptr::null(),
    };
    let _cf_guard = if chunk.needs_compiled_frame {
        unsafe { crate::interpreter::CompiledFrameGuard::push(i as *mut Interp, &mut cf_node) }
    } else {
        crate::interpreter::CompiledFrameGuard::inactive()
    };
    let mut pc = 0usize;
    let mut handlers: Vec<Handler> = Vec::new();
    let r = drive_vm(
        i,
        chunk,
        &env,
        &mut slots,
        &mut stack,
        &mut pc,
        &this_val,
        &mut handlers,
        false,
        None,
    );
    drop(_cf_guard);
    slots.clear();
    stack.clear();
    if i.vm_pool.len() < 64 {
        i.vm_pool.push((slots, stack));
    }
    match r? {
        VmStep::Done(v) => Ok(v),
        VmStep::Await(_) | VmStep::Yield(_) | VmStep::Delegate(_) => {
            unreachable!("a synchronous bytecode function cannot suspend")
        }
    }
}

/// Drive the VM through throws: run to `Done`/`Await`, or on an uncaught op throw unwind to the
/// innermost `try` handler (restore its stack depth, push the exception, jump to its catch) and
/// keep going — propagating only when no handler remains. `pending_throw` injects a throw *before*
/// the first step: a rejected `await` resuming inside a `try` (see [`VmCoro::resume`]).
#[allow(clippy::too_many_arguments)]
fn drive_vm(
    i: &mut Interp,
    chunk: &Chunk,
    env: &Env,
    slots: &mut [Value],
    stack: &mut Vec<Value>,
    pc: &mut usize,
    this_val: &Value,
    handlers: &mut Vec<Handler>,
    draining: bool,
    mut pending_throw: Option<Value>,
) -> Result<VmStep, Abrupt> {
    loop {
        let outcome = match pending_throw.take() {
            Some(e) => Err(Abrupt::Throw(e)),
            None => run_vm(
                i, chunk, env, slots, stack, pc, this_val, handlers, draining,
            ),
        };
        match outcome {
            Ok(step) => return Ok(step),
            Err(Abrupt::Throw(e)) => match handlers.pop() {
                Some(h) => {
                    i.reset_primitive_trace(&e);
                    stack.truncate(h.stack_depth);
                    stack.push(e);
                    *pc = h.catch_pc;
                }
                None => {
                    chunk.record_throw(i, pc.saturating_sub(1), &e);
                    return Err(Abrupt::Throw(e));
                }
            },
            // Return/Break/Continue never escape a compiled body as an Abrupt; propagate defensively.
            Err(other) => return Err(other),
        }
    }
}

/// Run from `*pc` until the body returns (`Done`), suspends at an `await` (`Await`, async bodies
/// only), or throws (`Err(Abrupt::Throw)`, caught by [`drive_vm`]). Operates on borrowed state so an
/// async [`VmCoro`] can save it at a suspension and restore it on resume.
#[allow(clippy::too_many_arguments)]
fn run_vm(
    i: &mut Interp,
    chunk: &Chunk,
    env: &Env,
    slots: &mut [Value],
    stack: &mut Vec<Value>,
    pc: &mut usize,
    this_val: &Value,
    handlers: &mut Vec<Handler>,
    draining: bool,
) -> Result<VmStep, Abrupt> {
    macro_rules! pop {
        () => {
            stack.pop().expect("vm stack underflow")
        };
    }
    loop {
        i.poll_execution()?;
        chunk.record_inline_location(i, *pc, slots);
        let op = chunk.ops[*pc];
        *pc += 1;
        match op {
            Op::Const(k) => stack.push(chunk.consts[k as usize].clone()),
            Op::Undef => stack.push(Value::Undefined),
            Op::Dup => {
                let t = stack.last().expect("vm stack underflow").clone();
                stack.push(t);
            }
            Op::Pop => {
                pop!();
            }
            Op::LoadLocal(s) => {
                let v = slots[s as usize].clone();
                if matches!(v, Value::Empty) {
                    return Err(i.throw(
                        "ReferenceError",
                        format!(
                            "cannot access '{}' before initialization",
                            chunk.slot_names[s as usize]
                        ),
                    ));
                }
                stack.push(v);
            }
            Op::StoreLocal(s) => slots[s as usize] = pop!(),
            Op::UpdateLocal(s, kind) => {
                let idx = s as usize;
                match &slots[idx] {
                    // Reading a slot still in its TDZ is the same ReferenceError as LoadLocal.
                    Value::Empty => {
                        return Err(i.throw(
                            "ReferenceError",
                            format!(
                                "cannot access '{}' before initialization",
                                chunk.slot_names[idx]
                            ),
                        ));
                    }
                    // Fast path: a numeric slot updates in place.
                    Value::Num(n) => {
                        let old = *n;
                        let new = match kind {
                            UpdKind::PreInc | UpdKind::PostInc | UpdKind::IncDiscard => old + 1.0,
                            UpdKind::PreDec | UpdKind::PostDec | UpdKind::DecDiscard => old - 1.0,
                        };
                        slots[idx] = Value::Num(new);
                        match kind {
                            UpdKind::PreInc | UpdKind::PreDec => stack.push(Value::Num(new)),
                            UpdKind::PostInc | UpdKind::PostDec => stack.push(Value::Num(old)),
                            UpdKind::IncDiscard | UpdKind::DecDiscard => {}
                        }
                    }
                    // BigInt updates stay BigInt (ToNumeric, not ToNumber) — never coerced to a
                    // Number and never thrown on like unary `+` would.
                    Value::BigInt(n) => {
                        let old = n.clone();
                        let one = crate::bigint::JsBigInt::from_u64(1);
                        let new = match kind {
                            UpdKind::PreInc | UpdKind::PostInc | UpdKind::IncDiscard => {
                                old.add(&one)
                            }
                            UpdKind::PreDec | UpdKind::PostDec | UpdKind::DecDiscard => {
                                old.sub(&one)
                            }
                        };
                        slots[idx] = Value::BigInt(new.clone());
                        match kind {
                            UpdKind::PreInc | UpdKind::PreDec => stack.push(Value::BigInt(new)),
                            UpdKind::PostInc | UpdKind::PostDec => stack.push(Value::BigInt(old)),
                            UpdKind::IncDiscard | UpdKind::DecDiscard => {}
                        }
                    }
                    // Anything else: ToNumber (may run user `valueOf`), then a Number update. The
                    // post value is the *coerced* number, matching the tree-walker's `eval_update`.
                    _ => {
                        let old = slots[idx].clone();
                        let coerced = i.to_number(&old)?;
                        let new = match kind {
                            UpdKind::PreInc | UpdKind::PostInc | UpdKind::IncDiscard => {
                                coerced + 1.0
                            }
                            UpdKind::PreDec | UpdKind::PostDec | UpdKind::DecDiscard => {
                                coerced - 1.0
                            }
                        };
                        slots[idx] = Value::Num(new);
                        match kind {
                            UpdKind::PreInc | UpdKind::PreDec => stack.push(Value::Num(new)),
                            UpdKind::PostInc | UpdKind::PostDec => stack.push(Value::Num(coerced)),
                            UpdKind::IncDiscard | UpdKind::DecDiscard => {}
                        }
                    }
                }
            }
            Op::Tdz(s) => slots[s as usize] = Value::Empty,
            Op::LoadCap(n) => {
                stack.push(chunk.load_cap_ic(i, env, n)?);
            }
            Op::StoreCap(n) => {
                let v = pop!();
                chunk.store_cap_ic(i, env, n, v, false)?;
            }
            Op::StoreCapInit(n) => {
                let v = pop!();
                chunk.store_cap_ic(i, env, n, v, true)?;
            }
            Op::UpdateCap(n, kind) => {
                let name = &chunk.names[n as usize];
                let old = {
                    let b = env.borrow();
                    let bd = b.vars.get(name).expect("captured binding missing");
                    if !bd.initialized {
                        let msg = format!("cannot access '{name}' before initialization");
                        drop(b);
                        return Err(i.throw("ReferenceError", msg));
                    }
                    bd.value.clone()
                };
                step_and_store(i, stack, kind, old, |_, v| {
                    if let Some(bd) = env.borrow_mut().vars.get_mut(name) {
                        bd.value = v;
                    }
                    Ok(())
                })?;
            }
            Op::UpdateName(n, kind) => {
                let name = &chunk.names[n as usize];
                let old = i.get_var(name, env)?;
                step_and_store(i, stack, kind, old, |i, v| i.assign_free_name(name, v, env))?;
            }
            Op::UpdateNameCached(n, c, kind) => {
                let name = &chunk.names[n as usize];
                let old = chunk.load_name_ic(i, env, n, c)?;
                step_and_store(i, stack, kind, old, |i, v| i.assign_free_name(name, v, env))?;
            }
            Op::MakeLoopClosure(fidx, name_n, slot) => {
                let v = chunk.make_loop_closure(i, env, slots, fidx, name_n, slot);
                stack.push(v);
            }
            Op::MakeClosure(fidx, name_n) => {
                let v = i.make_named_function(
                    chunk.funcs[fidx as usize].clone(),
                    env.clone(),
                    chunk.consts.get(name_n as usize),
                );
                stack.push(v);
            }
            Op::LoadClosureName(n, _, slot, call) => {
                let (value, receiver) =
                    inline_closure::read_name(i, &slots[slot as usize], &chunk.names[n as usize])?;
                if call {
                    stack.push(receiver.unwrap_or(Value::Undefined));
                }
                stack.push(value);
            }
            Op::LoadName(n, c) => {
                let v = chunk.load_name_ic(i, env, n, c)?;
                stack.push(v);
            }
            Op::StoreName(n) => {
                let v = pop!();
                i.assign_free_name(&chunk.names[n as usize], v, env)?;
            }
            Op::StoreNameCached(n, c) => {
                let v = pop!();
                chunk.store_name_ic(i, env, n, c, v)?;
            }
            Op::LoadThis => stack.push(this_val.clone()),
            Op::LoadCallee => stack.push(Value::Obj(i.fn_frames.last().unwrap().callee())),
            Op::LoadLexicalThis => stack.push(i.lexical_this(env)?),
            Op::GetProp(n, c) => {
                let obj = pop!();
                let v = i.get_prop_ic(&obj, &chunk.names[n as usize], &chunk.caches[c as usize])?;
                stack.push(v);
            }
            Op::GetPropThis(n, c) => {
                let v = i.get_prop_ic(
                    this_val,
                    &chunk.names[n as usize],
                    &chunk.caches[c as usize],
                )?;
                stack.push(v);
            }
            Op::GetPropLocal(s, n, c) => {
                let obj = slots[s as usize].clone();
                if matches!(obj, Value::Empty) {
                    return Err(i.throw(
                        "ReferenceError",
                        format!(
                            "cannot access '{}' before initialization",
                            chunk.slot_names[s as usize]
                        ),
                    ));
                }
                let v = i.get_prop_ic(&obj, &chunk.names[n as usize], &chunk.caches[c as usize])?;
                stack.push(v);
            }
            Op::SetProp(n, c) => {
                let v = pop!();
                let obj = pop!();
                i.set_prop_ic(
                    &obj,
                    &chunk.names[n as usize],
                    v.clone(),
                    &chunk.caches[c as usize],
                )?;
                stack.push(v);
            }
            Op::SetPropDrop(n, c) => {
                let v = pop!();
                let obj = pop!();
                i.set_prop_ic(&obj, &chunk.names[n as usize], v, &chunk.caches[c as usize])?;
            }
            Op::SetPropThisDrop(n, c) => {
                let v = pop!();
                i.set_prop_ic(
                    this_val,
                    &chunk.names[n as usize],
                    v,
                    &chunk.caches[c as usize],
                )?;
            }
            Op::SetPropLocalDrop(s, n, c) => {
                let v = pop!();
                let obj = slots[s as usize].clone();
                if matches!(obj, Value::Empty) {
                    return Err(i.throw(
                        "ReferenceError",
                        format!(
                            "cannot access '{}' before initialization",
                            chunk.slot_names[s as usize]
                        ),
                    ));
                }
                i.set_prop_ic(&obj, &chunk.names[n as usize], v, &chunk.caches[c as usize])?;
            }
            Op::DestructureGuard => {
                if matches!(
                    stack.last().expect("vm stack underflow"),
                    Value::Undefined | Value::Null
                ) {
                    return Err(i.throw("TypeError", "cannot destructure null or undefined"));
                }
            }
            Op::AssignPair(a, b) => {
                let right = pop!();
                let left = pop!();
                array_destructure::assign_pair(i, chunk, slots, [a, b], [left, right])?;
            }
            Op::ObjectRest(index) => {
                let source = pop!();
                let rest =
                    i.copy_data_properties(&source, &chunk.rest_exclusions[index as usize])?;
                stack.push(Value::Obj(rest));
            }
            Op::DestructureArr(n) => {
                let v = pop!();
                if array_destructure::try_dense_into(i, &v, n, |value| stack.push(value)).is_none()
                {
                    let (it, nx) = i.get_iterator(&v)?;
                    let mut done = false;
                    for _ in 0..n {
                        if !done {
                            match i.iterator_step(&it, &nx)? {
                                Some(x) => {
                                    stack.push(x);
                                    continue;
                                }
                                None => done = true,
                            }
                        }
                        stack.push(Value::Undefined);
                    }
                    if !done {
                        i.iterator_close_normal(&it)?;
                    }
                }
            }
            Op::GetPrivate(n) => {
                let obj = pop!();
                let v = i.get_private(&obj, &chunk.names[n as usize], env)?;
                stack.push(v);
            }
            Op::GetPrivateMethod(n) => {
                let obj = pop!();
                let v = i.get_private(&obj, &chunk.names[n as usize], env)?;
                stack.push(obj);
                stack.push(v);
            }
            Op::SetPrivate(n) => {
                let v = pop!();
                let obj = pop!();
                i.set_private(&obj, &chunk.names[n as usize], v.clone(), env)?;
                stack.push(v);
            }
            Op::UpdatePrivate(n, kind) => {
                let obj = pop!();
                let name = &chunk.names[n as usize];
                let old = i.get_private(&obj, name, env)?;
                step_and_store(i, stack, kind, old, |i, v| {
                    i.set_private(&obj, name, v, env)
                })?;
            }
            Op::DeleteProp(n, strict) => {
                let base = pop!();
                let prop = &chunk.names[n as usize];
                if matches!(base, Value::Undefined | Value::Null) {
                    return Err(i.throw(
                        "TypeError",
                        format!("cannot delete property '{prop}' of null or undefined"),
                    ));
                }
                let v = i.delete_prop_with(&base, prop, strict)?;
                stack.push(v);
            }
            Op::DeleteElem(strict) => {
                let idx = pop!();
                let base = pop!();
                if matches!(base, Value::Undefined | Value::Null) {
                    return Err(i.delete_nullish_elem_error(&idx));
                }
                let key = i.to_property_key(&idx)?;
                let v = i.delete_prop_with(&base, &key, strict)?;
                stack.push(v);
            }
            Op::CallSpread(argc) | Op::CallSpreadThis(argc) => {
                let spread = pop!();
                let at = stack.len() - (argc as usize - 1);
                let mut args: Vec<Value> = stack.split_off(at);
                let (it, nx) = i.get_iterator(&spread)?;
                while let Some(x) = i.iterator_step(&it, &nx)? {
                    args.push(x);
                }
                let callee = pop!();
                let this = if matches!(op, Op::CallSpreadThis(_)) {
                    pop!()
                } else {
                    Value::Undefined
                };
                let v = i.call(callee, this, &args)?;
                stack.push(v);
            }
            Op::AppendProp(n, c) => {
                let v = pop!();
                let lval = pop!();
                let obj = pop!();
                let name = &chunk.names[n as usize];
                let lval = if let (Value::Str(x), Value::Obj(o)) = (&v, &obj) {
                    match i.append_prop_fast(o, name, lval, x) {
                        Ok(()) => continue,
                        Err(l) => l,
                    }
                } else {
                    lval
                };
                let r = i.binary("+", lval, v)?;
                i.set_prop_ic(&obj, name, r, &chunk.caches[c as usize])?;
            }
            Op::GetElem => {
                let key = pop!();
                let obj = pop!();
                let v = get_element(i, &obj, &key)?;
                stack.push(v);
            }
            Op::SetElem => {
                let v = pop!();
                let key = pop!();
                let obj = pop!();
                if let (Value::Obj(o), Value::Num(n)) = (&obj, &key) {
                    let ret = v.clone();
                    match i.fast_set_elem(o, *n, v) {
                        Ok(()) => {
                            stack.push(ret);
                            continue;
                        }
                        Err(back) => {
                            let k = i.to_property_key(&key)?;
                            i.set_member(&obj, &k, back)?;
                            stack.push(ret);
                            continue;
                        }
                    }
                }
                set_element_key(i, &obj, &key, v.clone())?;
                stack.push(v);
            }
            Op::SetElemDrop => {
                let v = pop!();
                let key = pop!();
                let obj = pop!();
                if let (Value::Obj(o), Value::Num(n)) = (&obj, &key) {
                    match i.fast_set_elem(o, *n, v) {
                        Ok(()) => continue,
                        Err(back) => {
                            let k = i.to_property_key(&key)?;
                            i.set_member(&obj, &k, back)?;
                            continue;
                        }
                    }
                }
                set_element_key(i, &obj, &key, v)?;
            }
            Op::GetElemLocal(s) => {
                let key = pop!();
                let obj = &slots[s as usize];
                let v = get_element(i, obj, &key)?;
                stack.push(v);
            }
            Op::SetElemLocal(s) | Op::SetElemLocalDrop(s) => {
                let keep = matches!(op, Op::SetElemLocal(_));
                let v = pop!();
                let key = pop!();
                if keep {
                    stack.push(v.clone());
                }
                if let (Value::Obj(o), Value::Num(n)) = (&slots[s as usize], &key) {
                    match i.fast_set_elem(o, *n, v) {
                        Ok(()) => continue,
                        Err(back) => {
                            let obj = slots[s as usize].clone();
                            let k = i.to_property_key(&key)?;
                            i.set_member(&obj, &k, back)?;
                            continue;
                        }
                    }
                }
                let obj = slots[s as usize].clone();
                set_element_key(i, &obj, &key, v)?;
            }
            Op::UpdateProp(n, c, kind) => {
                let obj = pop!();
                let name = &chunk.names[n as usize];
                let cache = &chunk.caches[c as usize];
                let old = i.get_prop_ic(&obj, name, cache)?;
                step_and_store(i, stack, kind, old, |i, v| {
                    i.set_prop_ic(&obj, name, v, cache)
                })?;
            }
            Op::UpdateElem(kind) => {
                let key = pop!();
                let obj = pop!();
                // Dense-element fast path: numeric key on a plain array/object.
                if let (Value::Obj(o), Value::Num(nk)) = (&obj, &key) {
                    if let Some(Value::Num(old)) = i.fast_get_elem(o, *nk) {
                        let new = match kind {
                            UpdKind::PreInc | UpdKind::PostInc | UpdKind::IncDiscard => old + 1.0,
                            UpdKind::PreDec | UpdKind::PostDec | UpdKind::DecDiscard => old - 1.0,
                        };
                        if i.fast_set_elem(o, *nk, Value::Num(new)).is_ok() {
                            match kind {
                                UpdKind::PreInc | UpdKind::PreDec => stack.push(Value::Num(new)),
                                UpdKind::PostInc | UpdKind::PostDec => stack.push(Value::Num(old)),
                                UpdKind::IncDiscard | UpdKind::DecDiscard => {}
                            }
                            continue;
                        }
                    }
                }
                // General path: nullish check, one ToPropertyKey, [[Get]], ToNumeric, [[Set]] —
                // the oracle's Reference order exactly.
                if matches!(obj, Value::Undefined | Value::Null) {
                    return Err(i.throw("TypeError", "cannot read property of null or undefined"));
                }
                let k = i.to_property_key(&key)?;
                let old = i.get_member(&obj, &k)?;
                step_and_store(i, stack, kind, old, |i, v| i.set_member(&obj, &k, v))?;
            }
            Op::ToPropKeyLocal(s) => match stack.last().expect("vm stack underflow") {
                Value::Num(_) | Value::Str(_) => {}
                _ => {
                    let key = pop!();
                    if matches!(slots[s as usize], Value::Undefined | Value::Null) {
                        return Err(
                            i.throw("TypeError", "cannot access property of null or undefined")
                        );
                    }
                    let k = i.to_property_key(&key)?;
                    stack.push(Value::str(k));
                }
            },
            Op::ToPropKey => {
                match stack.last().expect("vm stack underflow") {
                    // Side-effect-free and deterministic to coerce later; numbers stay numeric
                    // so GetElem/SetElem keep their dense fast path.
                    Value::Num(_) | Value::Str(_) => {}
                    _ => {
                        let key = pop!();
                        if matches!(
                            stack.last().expect("vm stack underflow"),
                            Value::Undefined | Value::Null
                        ) {
                            return Err(i.throw(
                                "TypeError",
                                "cannot access property of null or undefined",
                            ));
                        }
                        let k = i.to_property_key(&key)?;
                        stack.push(Value::str(k));
                    }
                }
            }
            Op::Dup2 => {
                let len = stack.len();
                let a = stack[len - 2].clone();
                let b = stack[len - 1].clone();
                stack.push(a);
                stack.push(b);
            }
            Op::GetMethod(n, c) => {
                let obj = pop!();
                if &*chunk.names[n as usize] == "then" {
                    if let Some(promise) = promise_arrow::then(i, chunk, *pc, slots, &obj) {
                        *pc += 2;
                        stack.push(promise);
                        continue;
                    }
                }
                let m = i.get_prop_ic(&obj, &chunk.names[n as usize], &chunk.caches[c as usize])?;
                stack.push(obj);
                stack.push(m);
            }
            Op::GetMethodElem => {
                let key = pop!();
                let obj = pop!();
                let v = get_element(i, &obj, &key)?;
                stack.push(obj);
                stack.push(v);
            }
            Op::Add => bin_num(i, &mut *stack, "+", |a, b| a + b)?,
            Op::Sub => bin_num(i, &mut *stack, "-", |a, b| a - b)?,
            Op::Mul => bin_num(i, &mut *stack, "*", |a, b| a * b)?,
            Op::Div => bin_num(i, &mut *stack, "/", |a, b| a / b)?,
            Op::Mod => bin_num(i, &mut *stack, "%", crate::eval::js_mod)?,
            Op::BitAnd => bin_i32(i, &mut *stack, "&", |a, b| a & b)?,
            Op::BitOr => bin_i32(i, &mut *stack, "|", |a, b| a | b)?,
            Op::BitXor => bin_i32(i, &mut *stack, "^", |a, b| a ^ b)?,
            Op::Shl => bin_i32(i, &mut *stack, "<<", |a, b| a.wrapping_shl(b as u32 & 31))?,
            Op::Shr => bin_i32(i, &mut *stack, ">>", |a, b| a >> (b as u32 & 31))?,
            Op::UShr => {
                let b = pop!();
                let a = pop!();
                if let (Value::Num(x), Value::Num(y)) = (&a, &b) {
                    let r = (crate::eval::to_int32(*x) as u32)
                        >> (crate::eval::to_int32(*y) as u32 & 31);
                    stack.push(Value::Num(r as f64));
                } else {
                    let v = i.binary(">>>", a, b)?;
                    stack.push(v);
                }
            }
            Op::Lt => bin_cmp(i, &mut *stack, "<", |a, b| a < b)?,
            Op::Gt => bin_cmp(i, &mut *stack, ">", |a, b| a > b)?,
            Op::Le => bin_cmp(i, &mut *stack, "<=", |a, b| a <= b)?,
            Op::Ge => bin_cmp(i, &mut *stack, ">=", |a, b| a >= b)?,
            Op::EqEq => bin_cmp(i, &mut *stack, "==", |a, b| a == b)?,
            Op::NotEq => bin_cmp(i, &mut *stack, "!=", |a, b| a != b)?,
            Op::StrictEq => bin_cmp(i, &mut *stack, "===", |a, b| a == b)?,
            Op::StrictNotEq => bin_cmp(i, &mut *stack, "!==", |a, b| a != b)?,
            Op::InstanceOf(c) => {
                let b = pop!();
                let a = pop!();
                let v = i.instanceof_ic(&a, &b, &chunk.caches[c as usize])?;
                stack.push(v);
            }
            Op::GenBin(n) => {
                let b = pop!();
                let a = pop!();
                let v = i.binary(&chunk.names[n as usize], a, b)?;
                stack.push(v);
            }
            Op::Neg => {
                let a = pop!();
                match a {
                    Value::Num(n) => stack.push(Value::Num(-n)),
                    Value::BigInt(n) => stack.push(Value::BigInt(n.into_neg())),
                    other => {
                        let v = i.eval_unary_vm("-", other)?;
                        stack.push(v);
                    }
                }
            }
            Op::Plus => {
                let a = pop!();
                match a {
                    Value::Num(n) => stack.push(Value::Num(n)),
                    other => {
                        let v = i.eval_unary_vm("+", other)?;
                        stack.push(v);
                    }
                }
            }
            Op::Not => {
                let a = pop!();
                stack.push(Value::Bool(!i.to_boolean(&a)));
            }
            Op::BitNot => {
                let a = pop!();
                match a {
                    Value::Num(n) => stack.push(Value::Num(!crate::eval::to_int32(n) as f64)),
                    other => {
                        let v = i.eval_unary_vm("~", other)?;
                        stack.push(v);
                    }
                }
            }
            Op::Typeof => {
                let a = pop!();
                let v = i.eval_unary_vm("typeof", a)?;
                stack.push(v);
            }
            Op::TypeofName(n) => {
                stack.push(i.typeof_name_vm(&chunk.names[n as usize], env)?);
            }
            Op::Void => {
                pop!();
                stack.push(Value::Undefined);
            }
            Op::Jump(t) => {
                if (t as usize) < *pc {
                    i.check_interrupt()?;
                    // A loop that allocates cycles without a call has no other safe point.
                    i.gc_check_amortized()?;
                }
                if chunk.affine_loops.is_empty() || !affine_loop::run(chunk, *pc - 1, i, env, slots)
                {
                    *pc = t as usize;
                }
            }
            Op::InlineGuard(t, target) => {
                let it = &chunk.inline_targets[t as usize];
                let d = it.argc as usize + 1;
                let callee_ok = chunk.inline_guard_matches(
                    i,
                    t,
                    &stack[stack.len() - d],
                    it.check_this.then(|| &stack[stack.len() - d - 1]),
                    Rc::as_ptr(env),
                );
                if !callee_ok {
                    *pc = target as usize;
                }
            }
            Op::ResetSlots(start, count) => {
                for k in start as usize..start as usize + count as usize {
                    slots[k] = Value::Undefined;
                }
            }
            Op::JumpIfFalse(t) => {
                let a = pop!();
                if !i.to_boolean(&a) {
                    *pc = t as usize;
                }
            }
            Op::JumpIfFalsePeek(t) => {
                if !i.to_boolean(stack.last().expect("vm stack underflow")) {
                    *pc = t as usize;
                }
            }
            Op::JumpIfTruePeek(t) => {
                if i.to_boolean(stack.last().expect("vm stack underflow")) {
                    *pc = t as usize;
                }
            }
            Op::JumpIfNotNullishPeek(t) => {
                if !matches!(
                    stack.last().expect("vm stack underflow"),
                    Value::Undefined | Value::Null
                ) {
                    *pc = t as usize;
                }
            }
            // Calls pass the argument window as a slice of the operand stack — no per-call `Vec`.
            // The callee/receiver slots below the window are cloned out first, then the whole
            // region is truncated away after the call. On a throw the stack is left long, which is
            // fine: the handler unwind (or function exit) truncates it.
            Op::LoadNameForCall(n, c) => {
                // A depth-0 cache hit/fill can't have come through a `with` object: `this` is
                // undefined. Only the full walk can produce a with-object receiver.
                if let Some(v) = chunk
                    .name_ic_hit(i, env, c)
                    .or_else(|| chunk.name_ic_fill(i, env, n, c))
                {
                    stack.push(Value::Undefined);
                    stack.push(v);
                } else {
                    let (callee, with_this) = i.get_var_with(&chunk.names[n as usize], env)?;
                    stack.push(with_this.unwrap_or(Value::Undefined));
                    stack.push(callee);
                }
            }
            Op::Call(argc, _) | Op::CallWithThis(argc, _) => {
                let at = stack.len() - argc as usize;
                let with_this = matches!(op, Op::CallWithThis(..));
                let base = at - 1 - usize::from(with_this);
                #[cfg(lumen_jit)]
                if with_this
                    && argc == 1
                    && matches!(chunk.ops.get(*pc), Some(Op::CallWithThis(1, _)))
                {
                    if let Some(result) = promise_arrow::map_all(i, stack) {
                        stack.truncate(base - 2);
                        stack.push(result);
                        *pc += 1;
                        continue;
                    }
                }
                if draining
                    && matches!(chunk.ops.get(*pc), Some(Op::Await))
                    && i.microtasks.is_empty()
                {
                    if let Some(result) = async_inline::run(i, &stack[at - 1], &stack[at..]) {
                        stack.truncate(base);
                        stack.push(result?);
                        *pc += 1;
                        continue;
                    }
                }
                let this = if with_this {
                    stack[base].clone()
                } else {
                    Value::Undefined
                };
                let v = i.call(stack[at - 1].clone(), this, &stack[at..])?;
                stack.truncate(base);
                stack.push(v);
            }
            Op::New(argc, _) => {
                let at = stack.len() - argc as usize;
                let callee = stack[at - 1].clone();
                let v = i.construct(callee, &stack[at..])?;
                stack.truncate(at - 1);
                stack.push(v);
            }
            Op::MakeRegExp(body, flags) => {
                stack.push(chunk.make_regexp_literal(i, *pc - 1, body, flags)?);
            }
            Op::MakeConstArray(t) => stack.push(chunk.const_array(i, t)),
            Op::MakeArray(n) => {
                let at = stack.len() - n as usize;
                let items: Vec<Value> = stack.split_off(at);
                stack.push(i.make_array(items));
            }
            Op::ArrayLiteralItems(count) => {
                let at = stack.len() - count as usize;
                let values = stack.split_off(at);
                let array = pop!();
                stack.push(array_literal::append_items(array, values));
            }
            Op::ArrayLiteralAppend(spread) => {
                let value = pop!();
                let array = pop!();
                stack.push(array_literal::append(i, array, value, spread)?);
            }
            Op::MakeObject(start, count, tidx) => {
                let at = stack.len() - count as usize;
                let values: Vec<Value> = stack.split_off(at);
                let keys = &chunk.names[start as usize..start as usize + count as usize];
                let v = if tidx != u32::MAX {
                    i.make_plain_object_templated(&chunk.obj_maps[tidx as usize], keys, values)
                } else {
                    i.make_plain_object_vm(keys, values)
                };
                stack.push(v);
            }
            Op::SpreadLiteral => {
                let source = pop!();
                let target = pop!();
                let Value::Obj(ref obj) = target else {
                    unreachable!()
                };
                i.copy_data_properties_into(obj, &source, &[])?;
                stack.push(target);
            }
            Op::DefineLiteralMethod(index, kind) => {
                let key = pop!();
                let object = pop!();
                i.define_literal_method(object, key, &chunk.funcs[index as usize], kind, env)?;
            }
            Op::DefineLiteralData(infer_name) => {
                let value = pop!();
                let key = pop!();
                let object = pop!();
                i.define_literal_data(object, key, value, infer_name)?;
            }
            Op::ToStr => {
                let v = pop!();
                let s = i.to_string(&v)?;
                stack.push(Value::Str(s));
            }
            Op::ForInKeys => {
                let base = pop!();
                let keys = i.for_in_keys(&base)?;
                stack.push(i.make_array(keys));
            }
            Op::ForInStepL(base, keys, cursor) => {
                let value = for_in::step(i, slots, base, keys, cursor)?;
                let more = value.is_some();
                stack.push(value.unwrap_or(Value::Undefined));
                stack.push(Value::Bool(more));
            }
            Op::GetIter => {
                let v = pop!();
                let (it, nx) = array_iterator_step::start(chunk, i, v)?;
                stack.push(it);
                stack.push(nx);
            }
            Op::IterStepL(is, ns) => {
                if let Some(exit) = promise_arrow::chain_loop(i, chunk, *pc, slots, is, ns) {
                    *pc = exit;
                    continue;
                }
                // The pure fast path borrows rooted slots; only fallback crosses a callback.
                let stepped = match array_iterator_step::step(i, slots, is, ns) {
                    Some(value) => value,
                    None => {
                        let it = slots[is as usize].clone();
                        let nx = slots[ns as usize].clone();
                        iterator_entry::fallback(chunk, *pc - 1, i, it, nx)?
                    }
                };
                match stepped {
                    Some(v) => {
                        stack.push(v);
                        stack.push(Value::Bool(true));
                    }
                    None => {
                        stack.push(Value::Undefined);
                        stack.push(Value::Bool(false));
                    }
                }
            }
            Op::IterCloseL(s) => {
                let it = array_iterator_step::for_close(i, slots, s);
                i.iterator_close_normal(&it)?;
            }
            Op::IterAbortL(s) => {
                let exc = pop!();
                let it = array_iterator_step::for_close(i, slots, s);
                i.iterator_close(&it);
                return Err(Abrupt::Throw(exc));
            }
            Op::Throw => {
                let v = pop!();
                i.reset_primitive_trace(&v);
                return Err(Abrupt::Throw(v));
            }
            Op::Return => return Ok(VmStep::Done(pop!())),
            Op::ReturnUndef => return Ok(VmStep::Done(Value::Undefined)),
            Op::Await => return Ok(VmStep::Await(pop!())),
            Op::Yield => return Ok(VmStep::Yield(pop!())),
            Op::YieldDelegate => return Ok(VmStep::Delegate(pop!())),
            Op::PushHandler(catch_pc) => handlers.push(Handler {
                catch_pc: catch_pc as usize,
                stack_depth: stack.len(),
            }),
            Op::PopHandler => {
                handlers.pop();
            }
        }
    }
}

/// An async function body running on the bytecode VM, suspendable at each `await` without an OS
/// thread. It presents the same `resume(&mut Interp, Resume) -> Suspend` shape as the thread-backed
/// coroutine, so the promise driver (`Interp::drive_async`) treats both uniformly — the only cost
/// per await is now a couple of `Vec` swaps instead of a thread handoff.
pub struct VmCoro {
    chunk: Rc<Chunk>,
    env: Env,
    this_val: Value,
    slots: Vec<Value>,
    stack: Vec<Value>,
    pc: usize,
    /// The `try` handler stack, saved across suspensions so a rejected `await` inside a `try` still
    /// lands in its `catch`.
    handlers: Vec<Handler>,
    /// The inner iterator and its `next` while the body is suspended in a `yield*`.
    delegate: Option<(Value, Value)>,
    pub done: bool,
    pub started: bool,
    /// The body's strictness, installed on every resume and restored on suspension, completion or
    /// throw (a coroutine can be resumed from code of either mode, or from the microtask queue).
    strict: bool,
}

impl VmCoro {
    /// Fill a slot before the first resume.
    pub(crate) fn set_slot(&mut self, slot: u16, value: Value) {
        self.slots[slot as usize] = value;
    }

    /// Build a coroutine for `chunk`, the compiled body of a function whose strictness is `strict`,
    /// with params seeded from `args`, parked before its first step (run on the first `resume`).
    pub fn new(
        i: &Interp,
        chunk: Rc<Chunk>,
        strict: bool,
        env: Env,
        this_val: Value,
        args: &[Value],
    ) -> VmCoro {
        let params = chunk.prepare_parameters(i, args);
        let args = params.as_ref();
        let env = chunk.make_run_env(i, &env, &this_val, args);
        let mut slots = vec![Value::Undefined; chunk.n_slots];
        for (k, a) in args.iter().take(chunk.n_params).enumerate() {
            slots[k] = a.clone();
        }
        drop(params);
        VmCoro {
            chunk,
            env,
            this_val,
            slots,
            stack: Vec::with_capacity(16),
            pc: 0,
            handlers: Vec::new(),
            delegate: None,
            done: false,
            started: false,
            strict,
        }
    }

    /// Drive one step: run to the next `await` (`Suspend::Await`), to completion (`Done`), or to an
    /// uncaught throw (`Throw`). A `Resume::Throw` (rejected await) is injected at the await point so
    /// an enclosing `try`/`catch` in the body can catch it; only an uncaught one rejects the function.
    pub fn resume(
        &mut self,
        i: &mut Interp,
        signal: crate::coroutine::Resume,
    ) -> crate::coroutine::Suspend {
        self.resume_vm(i, signal, false)
    }

    pub(crate) fn resume_vm(
        &mut self,
        i: &mut Interp,
        signal: crate::coroutine::Resume,
        draining: bool,
    ) -> crate::coroutine::Suspend {
        use crate::coroutine::{Resume, Suspend};
        if self.done {
            return Suspend::Done(Value::Undefined);
        }
        if !self.started && !matches!(signal, Resume::Next(_)) {
            self.done = true;
            return match signal {
                Resume::Throw(e) => Suspend::Throw(e),
                Resume::Return(v) | Resume::Next(v) => Suspend::Done(v),
            };
        }
        let saved_strict = std::mem::replace(&mut i.strict, self.strict);
        let mut cf_node = crate::interpreter::CompiledFrame {
            frame_index: i.fn_frames.len().saturating_sub(1),
            chunk: Rc::as_ptr(&self.chunk),
            slots: self.slots.as_ptr(),
            slots_packed: std::cell::Cell::new(std::ptr::null()),
            n_slots: self.slots.len(),
            raw_args: None,
            argc: 0,
            surplus: (std::ptr::null(), 0),
            prev: std::ptr::null(),
        };
        let _cf_guard = if self.chunk.needs_compiled_frame {
            unsafe { crate::interpreter::CompiledFrameGuard::push(i as *mut Interp, &mut cf_node) }
        } else {
            crate::interpreter::CompiledFrameGuard::inactive()
        };
        let suspend = self.advance(i, signal, draining);
        drop(_cf_guard);
        i.strict = saved_strict;
        self.done = matches!(suspend, Suspend::Done(_) | Suspend::Throw(_));
        suspend
    }

    /// Run the body, and any iterator it delegates to, up to the next suspension or completion.
    fn advance(
        &mut self,
        i: &mut Interp,
        mut signal: crate::coroutine::Resume,
        draining: bool,
    ) -> crate::coroutine::Suspend {
        use crate::coroutine::{Resume, Suspend};
        loop {
            if let Some((iterator, next)) = self.delegate.take() {
                signal = match i.delegate_step(&iterator, &next, signal) {
                    Ok(DelegateStep::Yield(result)) => {
                        self.delegate = Some((iterator, next));
                        i.yield_raw_result = true;
                        return Suspend::Yield(result);
                    }
                    Ok(DelegateStep::Value(v)) => Resume::Next(v),
                    Ok(DelegateStep::Return(v)) => Resume::Return(v),
                    Err(Abrupt::Throw(e)) => Resume::Throw(e),
                    Err(_) => return Suspend::Done(Value::Undefined),
                };
            }
            let pending_throw = match signal {
                Resume::Next(v) => {
                    if self.started {
                        self.stack.push(v); // the value of the expression we parked at
                    }
                    None
                }
                // A rejected await: re-enter the VM throwing `e` at the suspension point.
                Resume::Throw(e) => Some(e),
                // Bodies with a `finally` or an open for-of around a yield are not compiled.
                Resume::Return(v) => return Suspend::Done(v),
            };
            self.started = true;
            let step = drive_vm(
                i,
                &self.chunk,
                &self.env,
                &mut self.slots,
                &mut self.stack,
                &mut self.pc,
                &self.this_val,
                &mut self.handlers,
                draining,
                pending_throw,
            );
            return match step {
                Ok(VmStep::Await(a)) => Suspend::Await(a),
                Ok(VmStep::Yield(v)) => Suspend::Yield(v),
                Ok(VmStep::Delegate(iterable)) => {
                    signal = match i.get_iterator(&iterable) {
                        Ok(opened) => {
                            self.delegate = Some(opened);
                            Resume::Next(Value::Undefined)
                        }
                        Err(Abrupt::Throw(e)) => Resume::Throw(e),
                        Err(_) => return Suspend::Done(Value::Undefined),
                    };
                    continue;
                }
                Ok(VmStep::Done(v)) => Suspend::Done(v),
                Err(Abrupt::Throw(e)) => Suspend::Throw(e),
                // Return/Break/Continue can't escape a function body; treat as completion.
                Err(_) => Suspend::Done(Value::Undefined),
            };
        }
    }
}

/// Shared `++`/`--` tail for property/element updates: ToNumeric the old value, write old±1 back
/// through `set`, and return the value to leave on the stack — old / new / nothing per `kind`.
/// Post variants yield the *coerced* old value, matching the oracle's `eval_update`; a BigInt
/// stays a BigInt.
fn step_value(
    i: &mut Interp,
    kind: UpdKind,
    old: Value,
    set: impl FnOnce(&mut Interp, Value) -> Result<(), Abrupt>,
) -> Result<Option<Value>, Abrupt> {
    let inc = matches!(
        kind,
        UpdKind::PreInc | UpdKind::PostInc | UpdKind::IncDiscard
    );
    Ok(match old {
        Value::BigInt(n) => {
            let one = crate::bigint::JsBigInt::from_u64(1);
            let new = if inc { n.add(&one) } else { n.sub(&one) };
            set(i, Value::BigInt(new.clone()))?;
            match kind {
                UpdKind::PreInc | UpdKind::PreDec => Some(Value::BigInt(new)),
                UpdKind::PostInc | UpdKind::PostDec => Some(Value::BigInt(n)),
                UpdKind::IncDiscard | UpdKind::DecDiscard => None,
            }
        }
        other => {
            let oldn = match other {
                Value::Num(n) => n,
                other => i.to_number(&other)?,
            };
            let new = if inc { oldn + 1.0 } else { oldn - 1.0 };
            set(i, Value::Num(new))?;
            match kind {
                UpdKind::PreInc | UpdKind::PreDec => Some(Value::Num(new)),
                UpdKind::PostInc | UpdKind::PostDec => Some(Value::Num(oldn)),
                UpdKind::IncDiscard | UpdKind::DecDiscard => None,
            }
        }
    })
}

/// [`step_value`] pushing its result onto the VM's operand stack.
fn step_and_store(
    i: &mut Interp,
    stack: &mut Vec<Value>,
    kind: UpdKind,
    old: Value,
    set: impl FnOnce(&mut Interp, Value) -> Result<(), Abrupt>,
) -> Result<(), Abrupt> {
    if let Some(v) = step_value(i, kind, old, set)? {
        stack.push(v);
    }
    Ok(())
}

#[inline]
fn bin_num(
    i: &mut Interp,
    stack: &mut Vec<Value>,
    op: &'static str,
    f: impl Fn(f64, f64) -> f64,
) -> Result<(), Abrupt> {
    let b = stack.pop().expect("vm stack underflow");
    let a = stack.pop().expect("vm stack underflow");
    if let (Value::Num(x), Value::Num(y)) = (&a, &b) {
        stack.push(Value::Num(f(*x, *y)));
        return Ok(());
    }
    let v = i.binary(op, a, b)?;
    stack.push(v);
    Ok(())
}

#[inline]
fn bin_i32(
    i: &mut Interp,
    stack: &mut Vec<Value>,
    op: &'static str,
    f: impl Fn(i32, i32) -> i32,
) -> Result<(), Abrupt> {
    let b = stack.pop().expect("vm stack underflow");
    let a = stack.pop().expect("vm stack underflow");
    if let (Value::Num(x), Value::Num(y)) = (&a, &b) {
        stack.push(Value::Num(
            f(crate::eval::to_int32(*x), crate::eval::to_int32(*y)) as f64,
        ));
        return Ok(());
    }
    let v = i.binary(op, a, b)?;
    stack.push(v);
    Ok(())
}

#[inline]
fn bin_cmp(
    i: &mut Interp,
    stack: &mut Vec<Value>,
    op: &'static str,
    f: impl Fn(f64, f64) -> bool,
) -> Result<(), Abrupt> {
    let b = stack.pop().expect("vm stack underflow");
    let a = stack.pop().expect("vm stack underflow");
    if let (Value::Num(x), Value::Num(y)) = (&a, &b) {
        stack.push(Value::Bool(f(*x, *y)));
        return Ok(());
    }
    let v = i.binary(op, a, b)?;
    stack.push(v);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// JIT support: Chunk accessors and the runtime helpers the machine-code templates call.
// The generic executor `jit_exec` runs exactly ONE op against a raw operand-stack pointer; the
// templates bake the op index in as an immediate and keep the stack top in a register. Control
// flow never reaches here — jumps, returns and try bookkeeping are real branches in the JIT.
// ---------------------------------------------------------------------------------------------

/// Rust helper scopes temporarily expand ARM64's packed local slots in place. The raw-pointer
/// guard deliberately does not borrow `JitCtx`, allowing the helper body to use it normally; on
/// every ordinary return it restores packed ownership before generated code resumes.
struct JitWideSlots {
    ctx: *mut crate::jit::JitCtx,
    repack: bool,
}

impl JitWideSlots {
    unsafe fn enter(ctx: *mut crate::jit::JitCtx) -> JitWideSlots {
        let repack = unsafe { (*ctx).slots_packed };
        if repack {
            unsafe { (*ctx).unpack_slots() };
        }
        JitWideSlots { ctx, repack }
    }
}

impl Drop for JitWideSlots {
    fn drop(&mut self) {
        if self.repack {
            unsafe { (*self.ctx).pack_slots() };
        }
    }
}

impl Chunk {
    pub(crate) fn jit_ops(&self) -> &[Op] {
        &self.ops
    }
    /// Leading slot names, for debug identification of a chunk (`LUMEN_JIT_DUMP`).
    pub(crate) fn jit_slot_names(&self) -> &[Rc<str>] {
        &self.slot_names
    }
    /// Guard data for a speculative-inline site (`Op::InlineGuard`'s first operand).
    pub(crate) fn jit_inline_target(&self, t: u32) -> &InlineTarget {
        &self.inline_targets[t as usize]
    }
    /// The interned name a property op refers to (the emitter gates array-receiver inlining on
    /// whether it could be an element key).
    pub(crate) fn jit_name(&self, n: u32) -> &str {
        &self.names[n as usize]
    }
    /// The stable address of inline-cache site `idx`'s `Cell<IcState>`. The `caches` `Vec` is
    /// fixed once compilation finishes (never reallocated), and the `Chunk` outlives its own JIT
    /// code, so the JIT bakes this address as an immediate to read the live cache from machine
    /// code. `None` if the emitter cannot use it (the address must be reachable — always is here).
    pub(crate) fn jit_cache_ptr(&self, idx: u32) -> usize {
        self.caches.as_ptr() as usize
            + idx as usize * std::mem::size_of::<std::cell::Cell<IcState>>()
    }
    /// A loop can reach machine code on the very first invocation, before
    /// any bytecode has populated its field caches. Seed empty own-data
    /// sites from entry values without performing a JS property read. The
    /// receiver is only a hint, even for a parameter reassigned in the body.
    /// Generated probes still check the actual shape, slot and descriptor.
    #[cfg(lumen_x64)]
    pub(crate) fn seed_entry_fields(&self, this: &Value, args: &[Value]) {
        if self.caches.is_empty() || self.pending_jit.borrow().is_some() {
            return;
        }
        let args = &args[..args.len().min(self.n_params)];
        // Recover a receiver hint for stack-based compound and chained
        // assignments. Bound the backwards walk independently of chunk size.
        // This never substitutes the entry value for the actual receiver.
        let stacked = |pc: usize, mut depth: usize| {
            for at in (pc.saturating_sub(24)..pc).rev() {
                let (pop, push) = self.jit_stack_effect(at)?;
                if depth < push {
                    match self.ops[at] {
                        Op::LoadThis => return Some(this),
                        Op::LoadLocal(s) => return args.get(s as usize),
                        Op::Dup => depth = 0,
                        _ => return None,
                    }
                } else {
                    depth = depth - push + pop;
                }
            }
            None
        };
        for (pc, &op) in self.ops.iter().enumerate() {
            let (base, name, cache) = match op {
                Op::GetProp(n, c)
                | Op::SetProp(n, c)
                | Op::SetPropDrop(n, c)
                | Op::AppendProp(n, c)
                | Op::UpdateProp(n, c, _) => {
                    let depth = match op {
                        Op::AppendProp(..) => 2,
                        Op::SetProp(..) | Op::SetPropDrop(..) => 1,
                        _ => 0,
                    };
                    let Some(base) = stacked(pc, depth) else {
                        continue;
                    };
                    (base, n, c)
                }
                Op::GetPropThis(n, c) | Op::SetPropThisDrop(n, c) => (this, n, c),
                Op::GetPropLocal(s, n, c) | Op::SetPropLocalDrop(s, n, c) => {
                    let Some(base) = args.get(s as usize) else {
                        continue;
                    };
                    (base, n, c)
                }
                _ => continue,
            };
            let Value::Obj(obj) = base else { continue };
            let site = &self.caches[cache as usize];
            if site.get().depth != IC_EMPTY {
                continue;
            }
            let key = &self.names[name as usize];
            if key.as_bytes().first().is_some_and(u8::is_ascii_digit) {
                continue;
            }
            let Ok(b) = obj.try_borrow() else { continue };
            if !b.ic_plain.get() || !matches!(b.exotic, crate::value::Exotic::None) {
                continue;
            }
            let Some(slot) = b.props.slot_of(key) else {
                continue;
            };
            let Some((_, prop)) = b.props.entry_at(slot) else {
                continue;
            };
            if prop.accessor() {
                continue;
            }
            let shape = b.props.shape();
            site.set(IcState {
                recv_shape: shape,
                holder_shape: shape,
                slot: slot as u32,
                depth: 0,
                ..IcState::EMPTY
            });
        }
    }

    /// The hottest property-cache way observed during bytecode warmup. A compact JIT site may
    /// bake this state behind full shape/prototype guards and route misses to the checked helper.
    pub(crate) fn jit_cache_preferred(&self, idx: u32) -> Option<IcState> {
        let st = self.caches[idx as usize].get();
        // A compact template bakes one shape. It is a win only for a truly monomorphic site;
        // choosing way 0 at a polymorphic virtual-method call makes every other stable way fall
        // through to Rust. Seeded second-stage chunks preserve all hot ways, so keep their full
        // native probe whenever warmup observed more than one receiver shape.
        let mono =
            (1..PROP_IC_WAYS).all(|way| self.caches[idx as usize + way].get().depth == IC_EMPTY);
        (st.depth != IC_EMPTY && mono).then_some(st)
    }
    /// A pair of own data layouts can share a borrowed field consumer.
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn jit_own_pair(&self, idx: u32) -> Option<[IcState; 2]> {
        let ways = &self.caches[idx as usize..][..PROP_IC_WAYS];
        let mut own = ways.iter().map(|way| way.get()).filter(|s| s.depth == 0);
        let pair = [own.next()?, own.next()?];
        own.next().is_none().then_some(pair)
    }

    /// The property-cache way for one exact receiver shape at a polymorphic site. Region
    /// planners use this when an earlier guarded discriminator has already proved the receiver
    /// shape (for example, one arm of a virtual task dispatch). Returning `None` for duplicate
    /// ways is defensive: a stable cache should contain a receiver shape at most once, and a
    /// contradictory snapshot is not worth specializing.
    #[cfg(lumen_arm64)]
    pub(crate) fn jit_cache_for_shape(&self, idx: u32, recv_shape: u32) -> Option<IcState> {
        let mut found = None;
        for way in 0..PROP_IC_WAYS {
            let st = self.caches[idx as usize + way].get();
            if st.depth == IC_EMPTY || st.recv_shape != recv_shape {
                continue;
            }
            if found.is_some() {
                return None;
            }
            found = Some(st);
        }
        found
    }
    /// The stable address of call site `idx`'s way-1 `Cell<CallIc>` (same contract as
    /// [`Chunk::jit_cache_ptr`]: `call_caches` is fixed once compilation finishes and the Chunk
    /// outlives its JIT code).
    pub(crate) fn jit_call_cache_ptr(&self, idx: u32) -> usize {
        self.call_caches[idx as usize].entries.as_ptr() as usize
    }
    /// The one live callee observed at a call site, together with a strong handle proving that
    /// the raw function/chunk pointers in [`CallIc`] remain valid while a region planner inspects
    /// them. A polymorphic site is deliberately rejected. Generated code must still guard the
    /// exact callee identity before relying on any child-chunk facts.
    pub(crate) fn jit_call_target(&self, idx: u32) -> Option<(CallIc, crate::value::Gc)> {
        let site = self.call_caches.get(idx as usize)?;
        let mut found = None;
        for entry in &site.entries {
            let ic = entry.get();
            if ic.callee == 0 {
                continue;
            }
            if found.is_some_and(|old: CallIc| old.callee != ic.callee) {
                return None;
            }
            found = Some(ic);
        }
        let ic = found?;
        let obj = self.call_pins.borrow().get(&ic.callee)?.upgrade()?;
        Some((ic, obj))
    }
    /// All distinct live callees recorded at a polymorphic call site. Region planners use this
    /// only at compile time to discover a structurally recognized child transaction (for
    /// example one arm of a four-way task dispatcher); generated code must still guard the
    /// selected callee identity before consuming any child-chunk cache pointer.
    #[cfg(lumen_arm64)]
    pub(crate) fn jit_call_targets(&self, idx: u32) -> Vec<(CallIc, crate::value::Gc)> {
        let Some(site) = self.call_caches.get(idx as usize) else {
            return Vec::new();
        };
        let pins = self.call_pins.borrow();
        let mut out: Vec<(CallIc, crate::value::Gc)> = Vec::new();
        for entry in &site.entries {
            let ic = entry.get();
            if ic.callee == 0 || out.iter().any(|(seen, _)| seen.callee == ic.callee) {
                continue;
            }
            if let Some(obj) = pins.get(&ic.callee).and_then(std::rc::Weak::upgrade) {
                out.push((ic, obj));
            }
        }
        out
    }
    /// The stable address of name-cache site `idx`'s `Cell<NameIc>` (same contract as
    /// [`Chunk::jit_cache_ptr`]).
    pub(crate) fn jit_name_cache_ptr(&self, idx: u32) -> usize {
        self.name_caches.as_ptr() as usize
            + idx as usize * std::mem::size_of::<std::cell::Cell<NameIc>>()
    }
    /// Stable address of the captured-binding cache for interned name `idx`.
    #[cfg(lumen_arm64)]
    pub(crate) fn jit_cap_cache_ptr(&self, idx: u32) -> usize {
        self.cap_caches.as_ptr() as usize
            + idx as usize * std::mem::size_of::<std::cell::Cell<NameIc>>()
    }
    /// Numeric value observed at this name site before second-stage compilation. Generated code
    /// compares the live binding/property bits before taking the specialized decode path.
    #[cfg(lumen_arm64)]
    pub(crate) fn jit_name_number(&self, idx: u32) -> Option<u64> {
        matches!(self.name_feedback[idx as usize].get(), NameFeedback::Number)
            .then(|| self.name_num_bits[idx as usize].get())
    }
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn jit_name_view(&self, idx: u32) -> Option<crate::value::TaKind> {
        match self.name_feedback[idx as usize].get() {
            NameFeedback::View(kind) => Some(kind),
            _ => None,
        }
    }
    /// A first-stage compile can run before the name sites are warm.
    /// Permit the existing one-shot recompile to consume the observed
    /// element kinds even if no JS call can be inlined.
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn has_view_feedback(&self) -> bool {
        self.name_feedback
            .iter()
            .any(|f| matches!(f.get(), NameFeedback::View(_)))
            && self
                .ops
                .iter()
                .any(|op| matches!(op, Op::GetElem | Op::SetElem | Op::SetElemDrop))
    }
    /// Name-cache hit check (see [`NameIc`] for the validation story): a pointer compare, a
    /// generation compare, and a value clone. `None` = miss (including TDZ — the slow path
    /// throws the proper error).
    #[inline]
    pub(crate) fn name_ic_hit(&self, i: &Interp, env: &Env, c: u32) -> Option<Value> {
        if let Some(value) = self.name_path_hit(i, env, c) {
            return Some(value);
        }
        let ic = self.name_caches[c as usize].get();
        let raw = Rc::as_ptr(env) as usize;
        if ic.env == raw {
            let b = env.borrow();
            if b.vars.generation() != ic.gen {
                return None;
            }
            // The unchanged generation proves the map is structurally untouched since the fill:
            // the pointer is live and the resolution unchanged (see NameIc). The value and TDZ
            // flag are read live — in-place writes flow through.
            let bd = unsafe { &*(ic.binding as usize as *const crate::interpreter::Binding) };
            return if bd.initialized {
                Some(bd.value.clone())
            } else {
                None
            };
        }
        if ic.env == raw | 1 {
            // Global-object mode (see NameIc): scope still empty of this name (generation),
            // global layout unchanged (shape) → the cached slot is still the resolution.
            if env.borrow().vars.generation() != ic.gen {
                return None;
            }
            let g = i.global.borrow();
            if !matches!(g.exotic, crate::value::Exotic::None)
                || g.props.shape() != (ic.binding >> 32) as u32
            {
                return None;
            }
            let (_, p) = g.props.entry_at(ic.binding as u32 as usize)?;
            if p.accessor() {
                return None;
            }
            return Some(p.value());
        }
        if ic.env & 2 != 0 || ic.matches_child(raw) {
            // Depth-1 mode (see NameIc): `env` is this chunk's fresh activation. Its expected
            // generation proves it holds exactly the chunk's cap_inits — which can never
            // include a LoadName'd free name — so the parent resolution still applies; the
            // parent's generation proves the binding pointer live and unmoved.
            let b = env.borrow();
            if b.vars.generation() != ic.act_gen {
                return None;
            }
            let p = b.parent.as_ref()?;
            if !ic.matches_child(raw) && Rc::as_ptr(p) as usize | 2 != ic.env {
                return None;
            }
            let pb = p.borrow();
            if pb.vars.generation() != ic.gen {
                return None;
            }
            let bd = unsafe { &*(ic.binding as usize as *const crate::interpreter::Binding) };
            return if bd.initialized {
                Some(bd.value.clone())
            } else {
                None
            };
        }
        None
    }
    /// Depth-0 cache fill: the name resolves directly in `env` as a plain initialized binding —
    /// no `with` object on the scope, no live import redirect. When `env` *is* the global scope
    /// and misses, an own data property of the ordinary global object fills the global mode
    /// instead. Returns the value on success; `None` = not cacheable at this site (the caller
    /// runs the interpreter's full walk, uncached).
    pub(crate) fn name_ic_fill(&self, i: &Interp, env: &Env, n: u32, c: u32) -> Option<Value> {
        {
            let b = env.borrow();
            if b.with_obj.is_some() {
                return None;
            }
            if let Some(bd) = b.vars.get(&self.names[n as usize]) {
                if !bd.initialized || bd.import_ref.is_some() {
                    return None;
                }
                let v = bd.value.clone();
                self.record_name(i, c as usize, &v);
                let previous = self.name_caches[c as usize].get().env;
                if previous != 0 && previous != Rc::as_ptr(env) as usize {
                    if let Some(layout) = b.vars.template_layout() {
                        self.cache_layout_slot(c, n, layout);
                    }
                }
                self.cache_binding(c, env, bd, b.vars.generation());
                return Some(v);
            }
            // A compiled activation has a known layout, so its generation
            // and the parent's identity suffice. A closure without its own
            // activation can instead pin the exact child on x64. Its parent
            // link is immutable, but both generations still need checking.
            let activation = self.makes_env();
            if activation || cfg!(target_arch = "x86_64") {
                if let Some(p) = &b.parent {
                    let pb = p.borrow();
                    if pb.with_obj.is_none() {
                        if let Some(bd) = pb.vars.get(&self.names[n as usize]) {
                            if bd.initialized && bd.import_ref.is_none() {
                                let v = bd.value.clone();
                                self.record_name(i, c as usize, &v);
                                let (owner, tag) = if activation {
                                    (p, 2)
                                } else {
                                    (env, NameIc::EXACT_PARENT)
                                };
                                self.name_caches[c as usize].set(NameIc {
                                    env: Rc::as_ptr(owner) as usize | tag,
                                    binding: bd as *const _ as usize as u64,
                                    gen: pb.vars.generation(),
                                    act_gen: b.vars.generation(),
                                });
                                let pin = Rc::downgrade(owner);
                                drop(pb);
                                drop(b);
                                self.name_pins.borrow_mut()[c as usize] = Some(pin);
                                return Some(v);
                            }
                        }
                    }
                }
            }
        }
        // Global mode: only when there are no intermediate scopes whose later mutation could
        // re-route the name — i.e. the chunk runs directly under the global scope.
        if !Rc::ptr_eq(env, &i.global_env) {
            return self.name_path_fill(i, env, n, c);
        }
        if !i.ordinary_get_ptr(Rc::as_ptr(&i.global) as usize) {
            return None;
        }
        let g = i.global.borrow();
        if !matches!(g.exotic, crate::value::Exotic::None) {
            return None;
        }
        let slot = g.props.slot_of(&self.names[n as usize])?;
        let (_, p) = g.props.entry_at(slot)?;
        if p.accessor() {
            return None;
        }
        let v = p.value();
        self.record_name(i, c as usize, &v);
        self.name_caches[c as usize].set(NameIc {
            env: Rc::as_ptr(env) as usize | 1,
            binding: ((g.props.shape() as u64) << 32) | slot as u64,
            gen: env.borrow().vars.generation(),
            act_gen: 0,
        });
        drop(g);
        self.name_pins.borrow_mut()[c as usize] = Some(Rc::downgrade(env));
        Some(v)
    }
    /// Cached free-name read: primary or guarded-path hit, refill, then the interpreter's
    /// full walk for dynamic resolutions, imports, TDZ and uncached global properties.
    pub(crate) fn load_name_ic(
        &self,
        i: &mut Interp,
        env: &Env,
        n: u32,
        c: u32,
    ) -> Result<Value, Abrupt> {
        if let Some(v) = self.name_ic_hit(i, env, c) {
            return Ok(v);
        }
        if let Some(v) = self.name_ic_fill(i, env, n, c) {
            return Ok(v);
        }
        i.get_var(&self.names[n as usize], env)
    }

    /// Resolve a captured binding in the current activation and cache its stable map-entry
    /// address. Structural `VarMap` mutations bump `generation`; the weak scope pin prevents an
    /// activation allocation from being recycled while its raw pointer remains cached.
    fn cap_binding_ptr(&self, env: &Env, n: u32) -> *mut crate::interpreter::Binding {
        let index = n as usize;
        let raw = Rc::as_ptr(env) as usize;
        let ic = self.cap_caches[index].get();
        {
            let b = env.borrow();
            if ic.env == raw && b.vars.generation() == ic.gen {
                return ic.binding as usize as *mut crate::interpreter::Binding;
            }
        }
        let name = &self.names[index];
        let (binding, generation) = {
            let mut b = env.borrow_mut();
            let generation = b.vars.generation();
            let binding = match self
                .activation_layout
                .as_ref()
                .and_then(|layout| layout.binding_mut(&mut b.vars, index))
            {
                Some(binding) => binding,
                None => b.vars.get_mut(name).expect("captured binding missing"),
            } as *mut crate::interpreter::Binding;
            (binding, generation)
        };
        self.cap_caches[index].set(NameIc {
            env: raw,
            binding: binding as usize as u64,
            gen: generation,
            act_gen: 0,
        });
        self.cap_pins.borrow_mut()[index] = Some(Rc::downgrade(env));
        binding
    }

    pub(crate) fn load_cap_ic(&self, i: &mut Interp, env: &Env, n: u32) -> Result<Value, Abrupt> {
        let binding = unsafe { &*self.cap_binding_ptr(env, n) };
        if !binding.initialized {
            return Err(i.throw(
                "ReferenceError",
                format!(
                    "cannot access '{}' before initialization",
                    self.names[n as usize]
                ),
            ));
        }
        Ok(binding.value.clone())
    }

    pub(crate) fn store_cap_ic(
        &self,
        i: &mut Interp,
        env: &Env,
        n: u32,
        value: Value,
        initialize: bool,
    ) -> Result<(), Abrupt> {
        let binding = unsafe { &mut *self.cap_binding_ptr(env, n) };
        if !initialize && !binding.initialized {
            return Err(i.throw(
                "ReferenceError",
                format!(
                    "cannot access '{}' before initialization",
                    self.names[n as usize]
                ),
            ));
        }
        binding.value = value;
        if initialize {
            binding.initialized = true;
        }
        Ok(())
    }

    /// Cached free-name write. A cache hit validates the same resolution proof as a read and
    /// updates a live mutable binding/plain writable global property in place. Misses perform the
    /// full PutValue operation, then side-effect-freely seed a cache when the resulting resolution
    /// is cacheable.
    fn store_name_ic(
        &self,
        i: &mut Interp,
        env: &Env,
        n: u32,
        c: u32,
        value: Value,
    ) -> Result<(), Abrupt> {
        let ic = self.name_caches[c as usize].get();
        let raw = Rc::as_ptr(env) as usize;
        let value = if ic.env == raw {
            let b = env.borrow_mut();
            if b.vars.generation() == ic.gen {
                let bd = unsafe { &mut *(ic.binding as usize as *mut crate::interpreter::Binding) };
                if bd.initialized && bd.mutable && bd.import_ref.is_none() {
                    bd.value = value;
                    return Ok(());
                }
            }
            value
        } else if ic.env == raw | 1 {
            if env.borrow().vars.generation() == ic.gen {
                let mut g = i.global.borrow_mut();
                if matches!(g.exotic, crate::value::Exotic::None)
                    && g.props.shape() == (ic.binding >> 32) as u32
                {
                    if let Some((_, p)) = g.props.entry_at_mut(ic.binding as u32 as usize) {
                        if !p.accessor() && p.writable() {
                            p.set_value(value);
                            return Ok(());
                        }
                    }
                }
            }
            value
        } else if ic.env & 2 != 0 || ic.matches_child(raw) {
            let parent = {
                let b = env.borrow();
                (b.vars.generation() == ic.act_gen)
                    .then(|| b.parent.clone())
                    .flatten()
            };
            if let Some(parent) = parent {
                if ic.matches_child(raw) || Rc::as_ptr(&parent) as usize | 2 == ic.env {
                    let pb = parent.borrow_mut();
                    if pb.vars.generation() == ic.gen {
                        let bd = unsafe {
                            &mut *(ic.binding as usize as *mut crate::interpreter::Binding)
                        };
                        if bd.initialized && bd.mutable && bd.import_ref.is_none() {
                            bd.value = value;
                            return Ok(());
                        }
                    }
                }
            }
            value
        } else {
            value
        };
        i.assign_free_name(&self.names[n as usize], value, env)?;
        let _ = self.name_ic_fill(i, env, n, c);
        Ok(())
    }
    pub(crate) fn jit_frame(&self) -> (usize, usize) {
        (self.n_params, self.n_slots)
    }
    #[cfg(lumen_jit)]
    pub(crate) fn virtual_arguments(&self) -> Option<u16> {
        let slot = self.arguments_slot?;
        *self.virtual_arguments.get_or_init(|| {
            // The call helper packs its bytecode PC in the low 16 bits.
            if self.n_params != 0
                || self.rest_slot.is_some()
                || self.makes_env()
                || self.ops.len() > u16::MAX as usize
            {
                return None;
            }
            crate::jit::kernels::arguments::analyze(&self.ops, slot)
        })
    }

    pub(crate) fn jit_arguments_slot(&self) -> Option<u16> {
        self.arguments_slot
    }
    /// Recognize the Prototype.js-style forwarding constructor
    /// `this.<initializer>.apply(this, arguments);`.
    ///
    /// The construct fast path can execute this exact, branch-free body without materializing
    /// the otherwise short-lived `arguments` exotic. Property and builtin-identity guards remain
    /// live there; any accessor, proxy, `apply` override, or other body shape runs normally.
    #[inline]
    pub(crate) fn jit_arguments_apply_forwarder(
        &self,
    ) -> Option<(PropertySite<'_>, PropertySite<'_>)> {
        let plan = self.arguments_forwarder.get_or_init(|| {
            let [Op::GetPropThis(initializer, initializer_cache), Op::GetMethod(apply, apply_cache), Op::LoadThis, Op::LoadLocal(arguments), Op::CallWithThis(2, _), Op::Pop, Op::ReturnUndef] =
                self.ops.as_slice()
            else {
                return None;
            };
            (self.arguments_slot == Some(*arguments) && &*self.names[*apply as usize] == "apply")
                .then_some(ArgumentsForwarder {
                    initializer: *initializer,
                    apply: *apply,
                    initializer_cache: *initializer_cache,
                    apply_cache: *apply_cache,
                })
        });
        let plan = plan.as_ref()?;
        Some((
            (
                &self.names[plan.initializer as usize],
                &self.caches[plan.initializer_cache as usize],
            ),
            (
                &self.names[plan.apply as usize],
                &self.caches[plan.apply_cache as usize],
            ),
        ))
    }

    /// A factory can share one constructor body across several prototypes.
    /// The prototype address only selects a candidate. Both property paths
    /// and the weakly pinned callable identities must still match.
    pub(crate) fn probe_forwarder(&self, prototype: &crate::value::Gc) -> Option<Rc<Chunk>> {
        use crate::value::{Exotic, Gc};
        // The receiver is freshly allocated and empty. Restrict this path to
        // one-hop ordinary lookups, checking the live holder and descriptor.
        // Deeper chains still use the general property IC in the caller.
        #[inline]
        fn read(holder: &Gc, path: IcState) -> Option<Gc> {
            let h = holder.borrow();
            if path.depth != 1
                || !h.ic_plain.get()
                || !matches!(h.exotic, Exotic::None)
                || h.props.shape() != path.holder_shape
            {
                return None;
            }
            let (_, prop) = h.props.entry_at(path.slot as usize)?;
            if prop.accessor() {
                return None;
            }
            let Value::Obj(found) = prop.value() else {
                return None;
            };
            Some(found)
        }
        let entries = self.arguments_forwarder_runtime.borrow();
        let entry = entries
            .iter()
            .find(|e| e.proto_hint == Rc::as_ptr(prototype) as usize)?;
        if entry.init_path.recv_shape != 0 {
            return None;
        }
        let init = read(prototype, entry.init_path)?;
        if entry.pin.as_ptr() != Rc::as_ptr(&init) {
            return None;
        }
        let f = init.borrow();
        if !f.ic_plain.get()
            || !matches!(f.exotic, Exotic::None)
            || f.props.shape() != entry.apply_path.recv_shape
        {
            return None;
        }
        let apply = read(f.proto.as_ref()?, entry.apply_path)?;
        (entry.apply.as_ptr() == Rc::as_ptr(&apply)).then(|| entry.chunk.clone())
    }

    pub(crate) fn jit_forwarder_runtime(
        &self,
        initializer: &crate::value::Gc,
        apply: usize,
    ) -> Option<Rc<Chunk>> {
        self.arguments_forwarder_runtime
            .borrow()
            .iter()
            .find(|e| {
                e.pin.as_ptr() == Rc::as_ptr(initializer) && e.apply.as_ptr() as usize == apply
            })
            .map(|e| e.chunk.clone())
    }

    pub(crate) fn cache_jit_forwarder_runtime(
        &self,
        proto: usize,
        initializer: &crate::value::Gc,
        apply: &crate::value::Gc,
        runtime_chunk: Rc<Chunk>,
    ) {
        let Some(((_, init_path), (_, apply_path))) = self.jit_arguments_apply_forwarder() else {
            return;
        };
        let mut entries = self.arguments_forwarder_runtime.borrow_mut();
        if let Some(i) = entries.iter().position(|e| e.proto_hint == proto) {
            entries.swap_remove(i);
        } else if entries.len() == CALL_IC_WAYS {
            entries.remove(0);
        }
        entries.push(ForwarderRuntime {
            proto_hint: proto,
            init_path: init_path.get(),
            apply_path: apply_path.get(),
            apply: Rc::downgrade(apply),
            pin: Rc::downgrade(initializer),
            chunk: runtime_chunk,
        });
    }

    /// Whether calls run without an activation environment (nothing captured, no lexical
    /// `this`) — the precondition for the JIT→JIT fast call's moved-argument entry.
    pub(crate) fn jit_no_activation(&self) -> bool {
        !self.needs_env()
    }
    /// Byte offset of `inline_attempted` within `Chunk` (self-probed; every Chunk shares the
    /// monomorphized layout, so the caller's offset is the callee's too).
    #[cfg(lumen_arm64)]
    pub(crate) fn jit_inline_attempted_off(&self) -> usize {
        &self.inline_attempted as *const _ as usize - self as *const Chunk as usize
    }
    /// [`CallIc::direct`] gates for this chunk (see its docs).
    pub(crate) fn jit_direct_flags(&self, code: &crate::jit::JitCode) -> u8 {
        #[cfg(lumen_jit)]
        if self.array_fold.is_some() {
            return 0;
        }
        if self.rest_slot.is_some() || (self.has_activation_properties && !self.simple_params) {
            return 0;
        }
        #[cfg(lumen_arm64)]
        if code.has_direct_array() {
            // Direct array kernels take `&Interp` and run no JavaScript, so
            // returning `CALL_IC_ARRAY_LOOP` (with bits 0 and 3 clear) keeps
            // the kernel entry in `H_CALL_HIT` while skipping `emit_direct_call`.
            // Any guard miss falls through to `run_moved`, which links a
            // `CompiledFrameGuard` when `self.needs_compiled_frame` is true.
            return CALL_IC_ARRAY_LOOP;
        }
        #[cfg(lumen_arm64)]
        if self.needs_compiled_frame {
            return 0;
        }
        #[cfg(lumen_arm64)]
        if self.closure_loop().is_some()
            || self
                .closure_sum
                .get_or_init(|| closure_sum::Plan::build(self))
                .is_some()
        {
            return 0;
        }
        let mut f = 1u8;
        #[cfg(all(
            any(target_arch = "aarch64", target_arch = "x86_64"),
            any(target_os = "macos", target_os = "linux", target_os = "windows")
        ))]
        {
            if code.needs_global {
                f |= 2;
            }
            // The direct sequence carves [slots|operand stack] from one fixed-size pooled
            // buffer, exactly like run_moved's fast path — a frame that doesn't fit must take
            // the layered path (run_moved falls back to growable Vecs there).
            let (_, n_slots) = self.jit_frame();
            if n_slots + code.max_stack <= crate::jit::FRAME_BUF {
                f |= 8;
            }
        }
        #[cfg(not(all(
            any(target_arch = "aarch64", target_arch = "x86_64"),
            any(target_os = "macos", target_os = "linux", target_os = "windows")
        )))]
        let _ = code;
        #[cfg(all(
            target_arch = "x86_64",
            any(target_os = "macos", target_os = "linux", target_os = "windows")
        ))]
        if code.numeric_entry != 0 {
            f |= CALL_IC_NUMERIC;
        }
        #[cfg(lumen_x64)]
        {
            if code.has_array_guards() {
                f |= CALL_IC_ARRAY_LOOP;
            }
            // The one-shot recompiler may still publish a graph on the
            // original chunk without invalidating an existing call site.
            if !self.inline_attempted.get() || self.graph_code.get().is_some() {
                f |= CALL_IC_GRAPH_PROBE;
            }
        }
        f
    }
    /// Whether const `k` is a trivially-copyable value the JIT may materialize inline.
    pub(crate) fn jit_const_copyable(&self, k: u32) -> bool {
        matches!(
            self.consts[k as usize],
            Value::Undefined | Value::Null | Value::Bool(_) | Value::Num(_)
        )
    }
    /// Stable address of const `k` (the chunk is pinned by any code that runs it): the JIT's
    /// string-const template copies the Value and bumps its refcount inline.
    pub(crate) fn jit_const_ptr(&self, k: u32) -> *const Value {
        &self.consts[k as usize] as *const Value
    }
    /// These typeof comparisons depend only on the wide Value tag.
    /// Object, function and undefined also need callable/HTMLDDA checks.
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn jit_typeof_tag(&self, k: u32) -> Option<u8> {
        let Value::Str(name) = &self.consts[k as usize] else {
            return None;
        };
        match &**name {
            "undefined" => Some(0),
            "boolean" => Some(3),
            "number" => Some(4),
            "bigint" => Some(5),
            "string" => Some(6),
            "symbol" => Some(7),
            _ => None,
        }
    }
    #[cfg(lumen_jit)]
    pub(crate) fn private_inputs(&self) -> Option<(&[CapInit], &[Rc<Function>])> {
        (!self.env_this && self.arguments_slot.is_none() && self.rest_slot.is_none())
            .then_some((&self.cap_inits, &self.funcs))
    }
    #[cfg(lumen_jit)]
    pub(crate) fn graph_array(&self, idx: u32) -> Option<Vec<Value>> {
        let props = self
            .array_templates
            .get(idx as usize)?
            .instantiate_array_literal();
        let Value::Num(len) = props.length_property()?.value() else {
            return None;
        };
        (0..len as u32)
            .map(|i| Some(props.get_index(i)?.value()))
            .collect()
    }
    #[cfg(lumen_jit)]
    pub(crate) fn graph_const(&self, k: u32) -> &Value {
        &self.consts[k as usize]
    }
    /// Whether const `k` is a string (payload strong count at offset 0 — the template's bump).
    pub(crate) fn jit_const_is_str(&self, k: u32) -> bool {
        matches!(self.consts[k as usize], Value::Str(_))
    }
    /// The f64 bits of a Num const (for the JIT's register-chain emitter).
    pub(crate) fn jit_const_num(&self, k: u32) -> Option<u64> {
        match &self.consts[k as usize] {
            Value::Num(n) => Some(n.to_bits()),
            _ => None,
        }
    }
    /// The first 16 bytes of a copyable const as two words, for inline materialization.
    /// repr(u8) puts each payload at its own alignment: Bool's byte sits in word0 at offset 1,
    /// Num's f64 fills word1 (offset 8).
    pub(crate) fn jit_const_bits(&self, k: u32) -> (u64, u64) {
        match &self.consts[k as usize] {
            Value::Undefined => (0, 0),
            Value::Null => (2, 0),
            Value::Bool(b) => (3 | ((*b as u64) << 8), 0),
            Value::Num(n) => (4, n.to_bits()),
            _ => unreachable!("non-copyable const in jit_const_bits"),
        }
    }
    /// Prepare a moved-frame call without copying ordinary parameters into a temporary list
    /// when no activation needs them. The owned actual arguments will seed the frame directly.
    pub(crate) fn jit_prepare_moved_entry(
        &self,
        i: &mut Interp,
        env: &Env,
        this_val: &Value,
        args: &[Value],
    ) -> (Env, Option<(usize, Value)>) {
        if self.activation_layout.is_none() {
            if let Some(slot) = self.rest_slot {
                let slot = slot as usize;
                let rest = i.make_array(args.get(slot..).unwrap_or_default().to_vec());
                return (env.clone(), Some((slot, rest)));
            }
        }
        let params = self.prepare_parameters(i, args);
        let activation = self.make_run_env(i, env, this_val, &params);
        // Rest and materialized arguments are mutually exclusive, so only
        // one slot needs replacing after the actual arguments move into the frame.
        let materialized = self
            .rest_slot
            .map(|slot| (slot as usize, params[slot as usize].clone()))
            .or_else(|| {
                self.arguments_slot.map(|slot| {
                    (
                        slot as usize,
                        Value::Obj(i.make_compiled_arguments_object(args, &activation)),
                    )
                })
            });
        (activation, materialized)
    }

    pub(crate) fn jit_make_run_env(
        &self,
        i: &Interp,
        env: &Env,
        this_val: &Value,
        args: &[Value],
    ) -> Env {
        self.make_run_env(i, env, this_val, args)
    }
    /// (pops, pushes) of the op at `pc`, for the static stack-depth analysis. `None` = an op the
    /// JIT can't account for (which refuses compilation).
    pub(crate) fn jit_stack_effect(&self, pc: usize) -> Option<(usize, usize)> {
        let upd = |k: &UpdKind| match k {
            UpdKind::IncDiscard | UpdKind::DecDiscard => 0,
            _ => 1,
        };
        Some(match &self.ops[pc] {
            Op::Const(_)
            | Op::Undef
            | Op::LoadLocal(_)
            | Op::LoadCap(_)
            | Op::LoadName(..)
            | Op::LoadThis
            | Op::LoadCallee
            | Op::LoadLexicalThis
            | Op::MakeClosure(..)
            | Op::MakeLoopClosure(..) => (0, 1),
            Op::Dup => (1, 2),
            Op::Dup2 => (2, 4),
            Op::Pop
            | Op::StoreLocal(_)
            | Op::StoreCap(_)
            | Op::StoreCapInit(_)
            | Op::StoreName(_)
            | Op::StoreNameCached(..) => (1, 0),
            Op::UpdateLocal(_, k) | Op::UpdateCap(_, k) | Op::UpdateName(_, k) => (0, upd(k)),
            Op::UpdateNameCached(_, _, k) => (0, upd(k)),
            Op::UpdateProp(_, _, k) => (1, upd(k)),
            Op::UpdateElem(k) => (2, upd(k)),
            Op::Tdz(_) => (0, 0),
            Op::GetProp(..) => (1, 1),
            Op::GetPropThis(..) => (0, 1),
            Op::GetPropLocal(..) => (0, 1),
            Op::SetProp(..) => (2, 1),
            Op::SetPropDrop(..) => (2, 0),
            Op::SetPropThisDrop(..) => (1, 0),
            Op::SetPropLocalDrop(..) => (1, 0),
            Op::GetElem => (2, 1),
            Op::SetElem => (3, 1),
            Op::SetElemDrop => (3, 0),
            Op::AppendProp(..) => (3, 0),
            Op::DestructureGuard | Op::ObjectRest(_) => (1, 1),
            Op::DestructureArr(n) => (1, *n as usize),
            Op::AssignPair(..) => (2, 0),
            Op::DeleteProp(..) => (1, 1),
            Op::GetPrivate(_) => (1, 1),
            Op::GetPrivateMethod(_) => (1, 2),
            Op::SetPrivate(_) => (2, 1),
            Op::UpdatePrivate(_, k) => (1, upd(k)),
            Op::DeleteElem(_) => (2, 1),
            Op::CallSpread(argc) => (*argc as usize + 1, 1),
            Op::CallSpreadThis(argc) => (*argc as usize + 2, 1),
            Op::ToStr => (1, 1),
            Op::ForInKeys => (1, 1),
            Op::ForInStepL(..) => (0, 2),
            Op::GetIter => (1, 2),
            Op::IterStepL(..) => (0, 2),
            Op::IterCloseL(_) => (0, 0),
            Op::IterAbortL(_) => (1, 0),
            Op::GetElemLocal(_) => (1, 1),
            Op::SetElemLocal(_) => (2, 1),
            Op::SetElemLocalDrop(_) => (2, 0),
            Op::ToPropKey => (2, 2),
            Op::ToPropKeyLocal(_) => (1, 1),
            Op::GetMethod(..) => (1, 2),
            Op::GetMethodElem => (2, 2),
            Op::Add
            | Op::Sub
            | Op::Mul
            | Op::Div
            | Op::Mod
            | Op::BitAnd
            | Op::BitOr
            | Op::BitXor
            | Op::Shl
            | Op::Shr
            | Op::UShr
            | Op::Lt
            | Op::Gt
            | Op::Le
            | Op::Ge
            | Op::EqEq
            | Op::NotEq
            | Op::StrictEq
            | Op::StrictNotEq
            | Op::InstanceOf(_)
            | Op::GenBin(_) => (2, 1),
            Op::Neg | Op::Plus | Op::Not | Op::BitNot | Op::Typeof | Op::Void => (1, 1),
            Op::TypeofName(_) => (0, 1),
            Op::Jump(_) => (0, 0),
            Op::InlineGuard(..) => (0, 0),
            Op::ResetSlots(..) => (0, 0),
            Op::JumpIfFalse(_) => (1, 0),
            Op::JumpIfFalsePeek(_) | Op::JumpIfTruePeek(_) | Op::JumpIfNotNullishPeek(_) => (1, 1),
            Op::Call(argc, _) => (*argc as usize + 1, 1),
            Op::LoadNameForCall(..) => (0, 2),
            Op::LoadClosureName(_, _, _, call) => (0, 1 + usize::from(*call)),
            Op::CallWithThis(argc, _) => (*argc as usize + 2, 1),
            Op::New(argc, _) => (*argc as usize + 1, 1),
            Op::MakeRegExp(..) => (0, 1),
            Op::MakeConstArray(_) => (0, 1),
            Op::MakeArray(n) => (*n as usize, 1),
            Op::ArrayLiteralAppend(_) => (2, 1),
            Op::ArrayLiteralItems(n) => (*n as usize + 1, 1),
            Op::MakeObject(_, count, _) => (*count as usize, 1),
            Op::DefineLiteralData(_) => (3, 0),
            Op::DefineLiteralMethod(..) => (2, 0),
            Op::SpreadLiteral => (2, 1),
            Op::Throw | Op::Return => (1, 0),
            Op::ReturnUndef => (0, 0),
            Op::Await => (1, 1),
            Op::Yield | Op::YieldDelegate => (1, 1),
            Op::PushHandler(_) | Op::PopHandler => (0, 0),
        })
    }
}

impl Chunk {
    fn record_throw(&self, i: &Interp, pc: usize, value: &Value) {
        if let Some(map) = &self.statements {
            let end = map.starts.partition_point(|start| *start <= pc);
            if let Some(index) = end.checked_sub(1) {
                i.add_file_frame(value, &map.locations, index, true);
            }
        }
    }
}

/// Called only on a helper's error path with the active JIT context. A local
/// catch handler consumes the throw without unwinding this activation.
unsafe fn jit_error(ctx: &mut crate::jit::JitCtx, pc: u32, error: Abrupt) {
    if let Abrupt::Throw(value) = &error {
        if ctx.handlers.len() == ctx.handler_floor {
            unsafe { (*ctx.chunk).record_throw(&*ctx.interp, pc as usize, value) };
        } else {
            unsafe { (*ctx.interp).reset_primitive_trace(value) };
        }
    }
    ctx.error = Some(error);
}

/// Execute the single (non-control-flow) op at `pc` against the raw operand stack `sp`. Returns
/// the updated stack top (reflecting any operands consumed *even on a throw* — the unwinder's
/// cleanup must never re-drop moved-out slots) plus a flag: 1 = threw (stored in `ctx.error`).
///
/// # Safety
/// Called from JIT code with `ctx` pointing at the live `JitCtx` for this activation and `sp`
/// inside its stack buffer, whose capacity covers the chunk's statically-computed maximum depth.
pub(crate) unsafe extern "C" fn jit_exec(
    ctx: *mut crate::jit::JitCtx,
    pc: u32,
    mut sp: *mut Value,
) -> crate::jit::SpFlag {
    // Packed local misses must remain O(1): widening every slot for a single object overwrite
    // dominates object-heavy kernels. These two ownership operations need no interpreter state;
    // TDZ loads retain the generic path so it can construct the precise ReferenceError.
    if unsafe { (*ctx).slots_packed } {
        let chunk = unsafe { &*(*ctx).chunk };
        let op = &chunk.ops[pc as usize];
        match *op {
            Op::LoadLocal(slot) => {
                let word = unsafe { (*ctx).slots.cast::<u64>().add(slot as usize) };
                let value = unsafe { crate::value::PackedValue::clone_raw(word) };
                if !matches!(value, Value::Empty) {
                    unsafe { sp.write(value) };
                    return crate::jit::SpFlag {
                        sp: unsafe { sp.add(1) },
                        flag: 0,
                    };
                }
            }
            Op::StoreLocal(slot) => {
                sp = unsafe { sp.sub(1) };
                let value = unsafe { sp.read() };
                let word = unsafe { (*ctx).slots.cast::<u64>().add(slot as usize) };
                unsafe { crate::value::PackedValue::replace_raw(word, value) };
                return crate::jit::SpFlag { sp, flag: 0 };
            }
            _ => {}
        }
    }
    let chunk = unsafe { &*(*ctx).chunk };
    let needs_wide_slots = matches!(
        chunk.ops[pc as usize],
        Op::LoadLocal(_)
            | Op::StoreLocal(_)
            | Op::UpdateLocal(..)
            | Op::Tdz(_)
            | Op::GetPropLocal(..)
            | Op::SetPropLocalDrop(..)
            | Op::GetElemLocal(_)
            | Op::LoadClosureName(..)
            | Op::SetElemLocal(_)
            | Op::SetElemLocalDrop(_)
            | Op::ToPropKeyLocal(_)
            | Op::IterStepL(..)
            | Op::ForInStepL(..)
            | Op::IterCloseL(_)
            | Op::IterAbortL(_)
            | Op::ResetSlots(..)
    );
    let _wide_slots = if needs_wide_slots {
        Some(unsafe { JitWideSlots::enter(ctx) })
    } else {
        None
    };
    let ctx = &mut *ctx;
    jit_opstat(ctx, pc);
    let chunk = &*ctx.chunk;
    let saved_strict = write_strictness::needed(chunk.ops[pc as usize])
        .then(|| write_strictness::enter(&mut *ctx.interp, chunk, pc));
    let result = jit_exec_inner(ctx, pc, &mut sp);
    if let Some(saved) = saved_strict {
        (*ctx.interp).strict = saved;
    }
    match result {
        Ok(()) => crate::jit::SpFlag { sp, flag: 0 },
        Err(ab) => {
            jit_error(ctx, pc, ab);
            crate::jit::SpFlag { sp, flag: 1 }
        }
    }
}

/// Drop the single `Value` at `sp` (rare path: the direct-call sequence's callee slot when its
/// refcount hits zero, or any slot the inline decrement can't handle).
pub(crate) unsafe extern "C" fn jit_drop_at(
    ctx: *mut crate::jit::JitCtx,
    _imm: u32,
    sp: *mut Value,
) -> *mut Value {
    let ctx = &mut *ctx;
    let addr = sp as usize;
    let slots = ctx.slots as usize;
    if ctx.slots_packed && addr >= slots && addr < slots + ctx.n_slots * 8 {
        crate::value::PackedValue::drop_raw(sp.cast::<u64>());
    } else {
        std::ptr::drop_in_place(sp);
    }
    sp
}

/// Drop one NaN-boxed property owner at `word`. Generated stores use this only after all
/// observable guards pass; packed destruction cannot execute JavaScript.
pub(crate) unsafe extern "C" fn jit_drop_packed_at(
    _ctx: *mut crate::jit::JitCtx,
    _imm: u32,
    word: *mut Value,
) -> *mut Value {
    unsafe { crate::value::PackedValue::drop_raw(word.cast::<u64>()) };
    word
}

/// Strict equality fallback for cases intentionally left out of the generated fast path:
/// equal-length string content, BigInts, and operands whose last owner must run a destructor.
/// This operation cannot throw, so it can bypass the generic bytecode decoder and stack/slot
/// adaptation while retaining ordinary `Value` ownership semantics.
pub(crate) unsafe extern "C" fn jit_strict_eq(
    ctx: *mut crate::jit::JitCtx,
    pc: u32,
    sp: *mut Value,
) -> crate::jit::SpFlag {
    let ctx = unsafe { &mut *ctx };
    let chunk = unsafe { &*ctx.chunk };
    let op = &chunk.ops[pc as usize];
    debug_assert!(matches!(op, Op::StrictEq | Op::StrictNotEq));
    let base = unsafe { sp.sub(2) };
    let left = unsafe { base.read() };
    let right = unsafe { base.add(1).read() };
    let mut equal = unsafe { (&*ctx.interp).strict_equals(&left, &right) };
    if matches!(op, Op::StrictNotEq) {
        equal = !equal;
    }
    unsafe { base.write(Value::Bool(equal)) };
    crate::jit::SpFlag {
        sp: unsafe { base.add(1) },
        flag: 0,
    }
}

// Enter only for a direct literal or a store/reload proven to be the
// last read of a private local. All declines leave the frame untouched.
// The first execution uses normal allocation to compile the expression.
#[cfg(lumen_jit)]
crate::jit::kernels::kernel! {
pub(crate) unsafe fn jit_literal_test(
    raw: *mut crate::jit::JitCtx,
    pc: usize,
    sp: *mut Value,
) -> bool {
    let ctx = &mut *raw;
    let chunk = &*ctx.chunk;
    let i = &mut *ctx.interp;
    let tick = i.gc_tick.wrapping_add(1);
    if ctx.slots_packed
        || tick & crate::interpreter::GC_CALL_POLL_MASK == 0
        || i.depth >= crate::interpreter::MAX_EVAL_DEPTH
        || !crate::builtins::literal_test_is_canonical(i)
    {
        return false;
    }
    let Some(re) = chunk.regexp_literals[pc].get() else {
        return false;
    };
    let (method, destination) = match chunk.ops[pc + 1] {
        Op::StoreLocal(slot) => (pc + 3, Some(slot)),
        _ => (pc + 1, None),
    };
    let Op::GetMethod(n, _) = chunk.ops[method] else {
        return false;
    };
    if &*chunk.names[n as usize] != "test" {
        return false;
    }
    let value = match chunk.ops[method + 1] {
        Op::Const(k) => chunk.consts[k as usize].clone(),
        Op::LoadLocal(s) if Some(s) != destination => (*ctx.slots.add(s as usize)).clone(),
        Op::LoadName(_, cache) => {
            // Same pinned activation as jit_exec_inner. Only take an
            // already validated plain binding, never a getter or proxy.
            let env = std::mem::ManuallyDrop::new(Rc::from_raw(
                ctx.env_raw
                    .cast::<std::cell::RefCell<crate::interpreter::Scope>>(),
            ));
            let Some(v) = chunk.name_ic_hit(i, &env, cache) else {
                return false;
            };
            v
        }
        _ => return false,
    };
    let Value::Str(input) = value else {
        return false;
    };
    // Decline before committing the fused call so ordinary execution can throw.
    let Ok(matched) = crate::builtins::test_literal(i, re, &input) else { return false };
    i.gc_tick = tick;
    if let Some(slot) = destination {
        *ctx.slots.add(slot as usize) = Value::Undefined;
    }
    sp.write(Value::Bool(matched));
    true
}
}

/// Allocate a fresh RegExp literal wrapper from the chunk's per-site compiled matcher.
pub(crate) unsafe extern "C" fn jit_make_regexp(
    ctx: *mut crate::jit::JitCtx,
    pc: u32,
    sp: *mut Value,
) -> crate::jit::SpFlag {
    (*(*ctx).chunk).record_jit_inline_location(&*ctx, pc as usize);
    let ctx = unsafe { &mut *ctx };
    let chunk = unsafe { &*ctx.chunk };
    let Op::MakeRegExp(body, flags) = chunk.ops[pc as usize] else {
        return unsafe { jit_exec(ctx, pc, sp) };
    };
    match chunk.make_regexp_literal(unsafe { &mut *ctx.interp }, pc as usize, body, flags) {
        Ok(value) => {
            unsafe { sp.write(value) };
            crate::jit::SpFlag {
                sp: unsafe { sp.add(1) },
                flag: 0,
            }
        }
        Err(abrupt) => {
            jit_error(ctx, pc, abrupt);
            crate::jit::SpFlag { sp, flag: 1 }
        }
    }
}

/// Small per-chunk cache for repeated concatenation of shared immutable
/// inputs. Holding both keys prevents address reuse and in-place mutation.
/// Unique temporaries (including string builders) stay on the growing path.
struct StringAdd {
    left: crate::lstr::LStr,
    right: crate::lstr::LStr,
    result: crate::lstr::LStr,
}

/// Operate on the two live operands only after proving that no conversion
/// can run JS or exceed the string limit. ASCII digits cannot join surrogates.
fn add_integer_string(left: &mut Value, right: &mut Value) -> Option<()> {
    let mut buf = [0; 11];
    match (&mut *left, &mut *right) {
        (Value::Str(s), Value::Num(n)) => {
            let digits = crate::jstr::integer_digits(*n, &mut buf)?;
            if s.len() + digits.len() > crate::interpreter::MAX_STR_LEN {
                return None;
            }
            if !s.append_in_place(digits) {
                *s = s.concat_grown(digits);
            }
        }
        (Value::Num(n), Value::Str(s)) => {
            let digits = crate::jstr::integer_digits(*n, &mut buf)?;
            if digits.len() + s.len() > crate::interpreter::MAX_STR_LEN {
                return None;
            }
            *left = Value::Str(crate::lstr::LStr::concat2(digits, s));
            *right = Value::Undefined;
        }
        _ => return None,
    }
    Some(())
}

/// An immediately following name store may own the only other handle to the
/// left string. Revalidate the cached binding or global resolution after
/// the RHS, then release the duplicate handle for the duration of the append.
/// No JS can intervene before the store.
fn append_name_in_place(
    i: &Interp,
    chunk: &Chunk,
    env_raw: *const u8,
    pc: usize,
    left: &mut crate::lstr::LStr,
    right: &str,
    tail: &str,
) -> bool {
    let Some(&Op::StoreNameCached(name, c)) = chunk.ops.get(pc + 1) else {
        return false;
    };
    let ic = chunk.name_caches[c as usize].get();
    if left.len() + right.len() + tail.len() > crate::interpreter::MAX_STR_LEN
        || crate::jstr::needs_join_fixup(left, right)
        || crate::jstr::needs_join_fixup(if right.is_empty() { left } else { right }, tail)
    {
        return false;
    }
    if ic.env == env_raw as usize {
        // Check the live binding after the RHS. A callback may have
        // replaced the accumulator or changed its declaration.
        let Some(owner) = chunk.name_pins.borrow()[c as usize]
            .as_ref()
            .and_then(std::rc::Weak::upgrade)
        else {
            return false;
        };
        let Ok(mut scope) = owner.try_borrow_mut() else {
            return false;
        };
        if Rc::as_ptr(&owner).cast::<u8>() != env_raw || scope.with_obj.is_some() {
            return false;
        }
        let Some(binding) = scope.vars.get_mut(&chunk.names[name as usize]) else {
            return false;
        };
        if !binding.initialized
            || !binding.mutable
            || binding.import_ref.is_some()
            || !matches!(&binding.value, Value::Str(cur) if crate::lstr::LStr::ptr_eq(cur, left))
        {
            return false;
        }
        binding.value = Value::Undefined;
        let appended = left.append_pair_in_place(right, tail);
        binding.value = Value::Str(left.clone());
        return appended;
    }
    if env_raw != Rc::as_ptr(&i.global_env).cast()
        || ic.env != (env_raw as usize | 1)
        || i.global_env.borrow().vars.generation() != ic.gen
    {
        return false;
    }
    let mut global = i.global.borrow_mut();
    if !global.ic_plain.get()
        || !matches!(global.exotic, crate::value::Exotic::None)
        || global.props.shape() != (ic.binding >> 32) as u32
    {
        return false;
    }
    let Some((_, p)) = global.props.entry_at_mut(ic.binding as u32 as usize) else {
        return false;
    };
    if p.accessor()
        || !p.writable()
        || !matches!(p.value(), Value::Str(cur) if crate::lstr::LStr::ptr_eq(&cur, left))
    {
        return false;
    }
    drop(p.take_value());
    let appended = left.append_pair_in_place(right, tail);
    p.set_value(Value::Str(left.clone()));
    appended
}

// Try a primitive string append, including `destination += a + b`.
// Emitted only on the nonnumeric edge of Add with an immediate store.
// Both addition boundaries are checked before transferring any owner.
#[cfg(lumen_jit)]
crate::jit::kernels::kernel! {
pub(crate) unsafe fn jit_append_global(
    raw: *mut crate::jit::JitCtx,
    pc: usize,
    sp: *mut Value,
) -> bool {
    let ctx = &*raw;
    let chunk = &*ctx.chunk;
    let pair = matches!(chunk.ops[pc + 1], Op::Add);
    let width = if pair { 3 } else { 2 };
    let base = sp.sub(width);
    let Value::Str(left) = &mut *base else {
        return false;
    };
    if left.strong_count() != 2 {
        return false;
    }
    let Value::Str(first) = &*base.add(1) else {
        return false;
    };
    let tail = if pair {
        let Value::Str(second) = &*base.add(2) else {
            return false;
        };
        second.as_str()
    } else {
        ""
    };
    if !append_name_in_place(
        &*ctx.interp,
        chunk,
        ctx.env_raw,
        pc + usize::from(pair),
        left,
        first,
        tail,
    ) {
        return false;
    }
    std::ptr::drop_in_place(std::ptr::slice_from_raw_parts_mut(base, width));
    true
}
}

/// Fast `String + String` after the generated-code tag guards. Moving the left operand out of
/// the stack lets a temporary concatenation grow in place; otherwise the replacement reserves
/// spare capacity so a following concatenation can do so. This is the ordinary string-add
/// operation, independent of source or benchmark identity.
pub(crate) unsafe extern "C" fn jit_add_strings(
    ctx: *mut crate::jit::JitCtx,
    pc: u32,
    sp: *mut Value,
) -> crate::jit::SpFlag {
    (*(*ctx).chunk).record_jit_inline_location(&*ctx, pc as usize);
    let base = unsafe { sp.sub(2) };
    if !matches!(unsafe { &*base }, Value::Str(_))
        || !matches!(unsafe { &*base.add(1) }, Value::Str(_))
    {
        if unsafe { add_integer_string(&mut *base, &mut *base.add(1)) }.is_some() {
            return crate::jit::SpFlag {
                sp: unsafe { base.add(1) },
                flag: 0,
            };
        }
        return unsafe { jit_exec(ctx, pc, sp) };
    }

    let Value::Str(mut left) = (unsafe { base.read() }) else {
        unreachable!()
    };
    let Value::Str(right) = (unsafe { base.add(1).read() }) else {
        unreachable!()
    };
    let ctx = unsafe { &mut *ctx };
    let i = unsafe { &mut *ctx.interp };
    let chunk = unsafe { &*ctx.chunk };
    if left.strong_count() == 1
        && left.len() + right.len() <= crate::interpreter::MAX_STR_LEN
        && !crate::jstr::needs_join_fixup(&left, &right)
        && left.append_in_place(&right)
    {
        base.write(Value::Str(left));
        return crate::jit::SpFlag {
            sp: base.add(1),
            flag: 0,
        };
    }
    #[cfg(not(lumen_x64))]
    if left.strong_count() == 2
        && append_name_in_place(i, chunk, ctx.env_raw, pc as usize, &mut left, &right, "")
    {
        unsafe { base.write(Value::Str(left)) };
        return crate::jit::SpFlag {
            sp: unsafe { base.add(1) },
            flag: 0,
        };
    }
    // At Add followed by StoreLocal, the old destination is dead once we
    // know the add cannot throw. The RHS may have changed the local, so
    // compare the live allocation, not just the preceding bytecode. Releasing
    // this last duplicate lets concat_string_values grow the buffer in place.
    let mut accumulating = false;
    if !ctx.slots_packed && left.len() + right.len() <= crate::interpreter::MAX_STR_LEN {
        if let Some(Op::StoreLocal(slot)) = chunk.ops.get(pc as usize + 1) {
            // SAFETY: StoreLocal identifies a valid wide slot of this frame.
            // No callback or safepoint occurs before the fallthrough store.
            let dst = unsafe { &mut *ctx.slots.add(*slot as usize) };
            if matches!(dst, Value::Str(old) if crate::lstr::LStr::ptr_eq(old, &left)) {
                accumulating = true;
                if left.strong_count() == 2 {
                    *dst = Value::Undefined;
                }
            }
        }
    }
    // Caching a growing result would keep the next prefix shared.
    let cacheable = !accumulating
        && right.len() > 1
        && left.strong_count() > 1
        && right.strong_count() > 1
        && left.len() + right.len() <= 128;
    let site = pc as usize % 4;
    if cacheable {
        if let Some(hit) = chunk
            .string_adds
            .borrow()
            .as_ref()
            .and_then(|entries| entries[site].as_ref())
            .filter(|hit| {
                // Short strings from distinct allocations can still have
                // identical contents. The combined comparison is bounded above.
                hit.left == left && hit.right == right
            })
        {
            unsafe { base.write(Value::Str(hit.result.clone())) };
            return crate::jit::SpFlag {
                sp: unsafe { base.add(1) },
                flag: 0,
            };
        }
    }
    let key = cacheable.then(|| (left.clone(), right.clone()));
    match concat_string_values(i, left, right) {
        Ok(value) => {
            if let (Some((left, right)), Value::Str(result)) = (key, &value) {
                chunk
                    .string_adds
                    .borrow_mut()
                    .get_or_insert_with(Default::default)[site] = Some(StringAdd {
                    left,
                    right,
                    result: result.clone(),
                });
            }
            unsafe { base.write(value) };
        }
        Err(abrupt) => {
            jit_error(ctx, pc, abrupt);
            return crate::jit::SpFlag { sp: base, flag: 1 };
        }
    }
    crate::jit::SpFlag {
        sp: unsafe { base.add(1) },
        flag: 0,
    }
}

fn concat_string_values(
    i: &mut Interp,
    mut left: crate::lstr::LStr,
    right: crate::lstr::LStr,
) -> Result<Value, Abrupt> {
    if left.len().saturating_add(right.len()) > crate::interpreter::MAX_STR_LEN {
        return Err(i.throw("RangeError", "Invalid string length"));
    }
    if crate::jstr::needs_join_fixup(&left, &right) {
        left = crate::jstr::concat(&left, &right).into();
    } else if !left.append_in_place(&right) {
        left = left.concat_grown(&right);
    }
    Ok(Value::Str(left))
}

/// Hot native intrinsics after the machine-code call IC has already proved builtin identity.
/// Emitted guards keep string/property intrinsics on non-coercing cases. Function#apply performs
/// its own dense-list guards; Array push/pop transfer ownership directly between the operand
/// stack and dense storage. Every guard miss invokes the exact builtin implementation.
pub(crate) unsafe extern "C" fn jit_intrinsic(
    ctx: *mut crate::jit::JitCtx,
    packed: u32,
    sp: *mut Value,
) -> crate::jit::SpFlag {
    (*(*ctx).chunk).record_jit_inline_location(&*ctx, (packed & 0xffff) as usize);
    let ctx = &mut *ctx;
    let i = &mut *ctx.interp;
    let intrinsic = (packed >> 16) as u8;
    let call_argc = (packed >> 24) as usize;
    let _pc = (packed & 0xffff) as usize;
    let width = match intrinsic {
        INTRINSIC_CHAR_AT | INTRINSIC_STRING_CONCAT => 3, // [receiver, callee, index]
        INTRINSIC_ARRAY_PUSH => 3,                        // [receiver, callee, arg]
        INTRINSIC_ARRAY_POP => 2,                         // [receiver, callee]
        INTRINSIC_FUNCTION_CALL => call_argc + 2,
        INTRINSIC_REGEXP_EXEC_DISCARD => 3,
        INTRINSIC_STRING_SPLIT_DISCARD => 3,
        _ => 4, // [receiver, callee, arg0, arg1]
    };
    let base = sp.sub(width);
    if intrinsic == INTRINSIC_STRING_CONCAT {
        // The call probe established builtin identity and a string receiver.
        // Integer conversion cannot run JS. Keep the result in the receiver
        // slot, dropping only the function (the argument is a number).
        let tick = i.gc_tick.wrapping_add(1);
        if tick & crate::interpreter::GC_CALL_POLL_MASK != 0
            && i.depth < crate::interpreter::MAX_EVAL_DEPTH
            && matches!(&*base.add(2), Value::Num(_))
            && add_integer_string(&mut *base, &mut *base.add(2)).is_some()
        {
            i.gc_tick = tick;
            std::ptr::drop_in_place(base.add(1));
            return crate::jit::SpFlag {
                sp: base.add(1),
                flag: 0,
            };
        }
    }
    if intrinsic == INTRINSIC_STRING_SUBSTRING {
        // The call probe established builtin identity, a string receiver and
        // Number bounds. An ASCII slice cannot run JS or throw.
        let tick = i.gc_tick.wrapping_add(1);
        if let (Value::Str(s), Value::Num(start), Value::Num(end)) =
            (&*base, &*base.add(2), &*base.add(3))
        {
            if tick & crate::interpreter::GC_CALL_POLL_MASK != 0
                && i.depth < crate::interpreter::MAX_EVAL_DEPTH
                && s.ascii_hint()
            {
                if let Some(part) = crate::builtins::ascii_substring(s, *start, *end) {
                    *base = Value::Str(part);
                }
                i.gc_tick = tick;
                std::ptr::drop_in_place(base.add(1));
                return crate::jit::SpFlag {
                    sp: base.add(1),
                    flag: 0,
                };
            }
        }
    }
    let mut this_moved = false;
    let mut push_arg_moved = false;
    let mut call_args_moved = 0usize;
    i.depth += 1;
    let r: Result<Value, Abrupt> = if i.depth > crate::interpreter::MAX_EVAL_DEPTH {
        Err(i.throw("RangeError", "Maximum call stack size exceeded"))
    } else {
        i.gc_check_amortized().and_then(|()| {
            // Match `call_native_committed`: native code and any observable fallback it invokes
            // run outside a pending construction. Dense push/pop themselves cannot observe
            // these fields, but a prototype setter or unusual array-like on the miss path can.
            let saved_ctor = std::mem::replace(&mut i.constructing, false);
            let saved_nt = std::mem::replace(&mut i.new_target, Value::Undefined);
            let r = match intrinsic {
                INTRINSIC_STRING_CONCAT => {
                    // The call cache checked builtin identity. Move the
                    // receiver so a last-use string can grow in place.
                    let receiver = base.replace(Value::Undefined);
                    crate::builtins::nf_string_concat(
                        i,
                        receiver,
                        std::slice::from_ref(&*base.add(2)),
                    )
                    .map_err(Abrupt::Throw)
                }
                INTRINSIC_STRING_SUBSTRING => crate::builtins::nf_string_substring(
                    i,
                    base.replace(Value::Undefined),
                    std::slice::from_raw_parts(base.add(2), 2),
                )
                .map_err(Abrupt::Throw),
                INTRINSIC_CHAR_AT => {
                    let Value::Str(s) = &*base else {
                        unreachable!("charAt intrinsic receiver guard")
                    };
                    let Value::Num(n) = &*base.add(2) else {
                        unreachable!("charAt intrinsic index guard")
                    };
                    let idx = if n.is_nan() { 0.0 } else { n.trunc() };
                    Ok(if idx < 0.0 || !idx.is_finite() {
                        Value::str("")
                    } else {
                        match i.unit_at(s, idx as usize) {
                            Some(unit) => Value::Str(crate::jstr::unit_lstr(unit)),
                            None => Value::str(""),
                        }
                    })
                }
                INTRINSIC_STRING_SLICE => {
                    let Value::Str(s) = &*base else {
                        unreachable!("slice intrinsic receiver guard")
                    };
                    let Value::Num(start) = &*base.add(2) else {
                        unreachable!("slice intrinsic start guard")
                    };
                    let Value::Num(end) = &*base.add(3) else {
                        unreachable!("slice intrinsic end guard")
                    };
                    debug_assert!(s.ascii_hint());
                    let len = s.len() as i64;
                    let norm = |n: f64| {
                        if n.is_nan() {
                            return 0;
                        }
                        let n = if n.is_infinite() {
                            if n > 0.0 {
                                len
                            } else {
                                -len - 1
                            }
                        } else {
                            n as i64
                        };
                        if n < 0 {
                            (len + n).max(0)
                        } else {
                            n.min(len)
                        }
                    };
                    let (start, end) = (norm(*start), norm(*end));
                    Ok(if start < end {
                        Value::str(&s[start as usize..end as usize])
                    } else {
                        Value::str("")
                    })
                }
                INTRINSIC_OBJECT_HAS_OWN => {
                    let Value::Obj(o) = &*base.add(2) else {
                        unreachable!("hasOwn intrinsic object guard")
                    };
                    let Value::Str(key) = &*base.add(3) else {
                        unreachable!("hasOwn intrinsic key guard")
                    };
                    crate::builtins::has_own_property(i, o, key.as_str())
                        .map(Value::Bool)
                        .map_err(Abrupt::Throw)
                }
                INTRINSIC_FUNCTION_CALL => {
                    // `target.call(thisArg, arg)`: transfer thisArg + the single forwarded argument
                    // directly into a compiled target frame. A failed applicability probe has no
                    // side effects, so proxies, native targets, and unusual closures invoke the
                    // exact Function.prototype.call builtin.
                    debug_assert!(call_argc >= 1);
                    let forwarded = call_argc - 1;
                    match i.call_jit_fast(&*base, base.add(2), base.add(3), forwarded, None) {
                        Some(r) => {
                            this_moved = true;
                            call_args_moved = forwarded;
                            r
                        }
                        None => crate::builtins::nf_function_call(
                            i,
                            (*base).clone(),
                            std::slice::from_raw_parts(base.add(2), call_argc),
                        )
                        .map_err(Abrupt::Throw),
                    }
                }
                #[cfg(lumen_jit)]
                crate::jit::kernels::arguments::FORWARD => {
                    let list = ctx.arguments.as_ref().expect("guarded virtual arguments");
                    i.call((*base).clone(), (*base.add(2)).clone(), &list.args)
                }
                INTRINSIC_FUNCTION_APPLY => {
                    // The dominant `initialize.apply(this, arguments)` shape has an unmapped,
                    // own-dense arguments object. Clone its entries once, then move them straight
                    // into an already-JIT-compiled target frame. No observable operation occurs
                    // before every list guard has passed; unusual array-likes and non-JIT targets
                    // execute the named builtin unchanged.
                    let dense = match (&*base, &*base.add(3)) {
                        (Value::Obj(_), Value::Obj(list))
                            if i.ordinary_get_ptr(Rc::as_ptr(list) as usize)
                                && !i
                                    .mapped_arguments
                                    .contains_key(&(Rc::as_ptr(list) as usize)) =>
                        {
                            let b = list.borrow();
                            let len = match b.props.get("length") {
                                Some(p) if !p.accessor() => match p.value() {
                                    Value::Num(n)
                                        if n >= 0.0
                                            && n.is_finite()
                                            && n.fract() == 0.0
                                            && n <= crate::interpreter::MAX_ARRAY_OP_LEN as f64 =>
                                    {
                                        Some(n as usize)
                                    }
                                    _ => None,
                                },
                                _ => None,
                            };
                            len.and_then(|len| {
                                let mut values = Vec::with_capacity(len);
                                for k in 0..len {
                                    let value = b
                                        .props
                                        .get_index(k as u32)
                                        .filter(|p| !p.accessor())
                                        .map(|p| p.value())?;
                                    values.push(value);
                                }
                                Some(values)
                            })
                        }
                        _ => None,
                    };
                    if let Some(mut values) = dense {
                        match i.call_jit_fast(
                            &*base,
                            base.add(2),
                            values.as_mut_ptr(),
                            values.len(),
                            None,
                        ) {
                            Some(r) => {
                                // `call_jit_fast` moved every Vec element and the original thisArg.
                                values.set_len(0);
                                this_moved = true;
                                r
                            }
                            None => crate::builtins::nf_function_apply(
                                i,
                                (*base).clone(),
                                std::slice::from_raw_parts(base.add(2), 2),
                            )
                            .map_err(Abrupt::Throw),
                        }
                    } else {
                        crate::builtins::nf_function_apply(
                            i,
                            (*base).clone(),
                            std::slice::from_raw_parts(base.add(2), 2),
                        )
                        .map_err(Abrupt::Throw)
                    }
                }
                INTRINSIC_ARRAY_PUSH => {
                    let Value::Obj(o) = &*base else {
                        unreachable!("push intrinsic receiver guard")
                    };
                    let arg = base.add(2).read();
                    push_arg_moved = true;
                    match crate::builtins::jit_array_push_one(i, o, arg) {
                        Ok(v) => Ok(v),
                        Err(arg) => {
                            // The transfer helper promises a guard miss has no side effects and
                            // returns the original owner, so the generic builtin sees the exact
                            // operand stack it would have seen without specialization.
                            base.add(2).write(arg);
                            push_arg_moved = false;
                            crate::builtins::nf_array_push(
                                i,
                                (*base).clone(),
                                std::slice::from_raw_parts(base.add(2), 1),
                            )
                            .map_err(Abrupt::Throw)
                        }
                    }
                }
                INTRINSIC_ARRAY_POP => {
                    let Value::Obj(o) = &*base else {
                        unreachable!("pop intrinsic receiver guard")
                    };
                    match crate::builtins::jit_array_pop(i, o) {
                        Some(v) => Ok(v),
                        None => crate::builtins::nf_array_pop(i, (*base).clone(), &[])
                            .map_err(Abrupt::Throw),
                    }
                }
                INTRINSIC_REGEXP_EXEC_DISCARD => {
                    let (Value::Obj(_), Value::Str(input)) = (&*base, &*base.add(2)) else {
                        unreachable!("regexp exec intrinsic guards")
                    };
                    match crate::builtins::regexp_exec_discard_fast(i, &*base, input) {
                        Some(r) => r.map(|_| Value::Undefined).map_err(Abrupt::Throw),
                        None => crate::builtins::regexp_exec(
                            i,
                            (*base).clone(),
                            std::slice::from_raw_parts(base.add(2), 1),
                        )
                        .map_err(Abrupt::Throw),
                    }
                }
                INTRINSIC_STRING_REPLACE_DISCARD => {
                    match crate::builtins::string_replace_discard_fast(
                        i,
                        &*base,
                        &*base.add(2),
                        &*base.add(3),
                    ) {
                        Some(r) => r.map_err(Abrupt::Throw),
                        None => crate::builtins::nf_string_replace(
                            i,
                            (*base).clone(),
                            std::slice::from_raw_parts(base.add(2), 2),
                        )
                        .map_err(Abrupt::Throw),
                    }
                }
                INTRINSIC_STRING_SPLIT_DISCARD => {
                    match crate::builtins::string_split_discard_fast(
                        i,
                        &*base,
                        &*base.add(2),
                        &Value::Undefined,
                    ) {
                        Some(r) => r.map_err(Abrupt::Throw),
                        None => crate::builtins::nf_string_split(
                            i,
                            (*base).clone(),
                            std::slice::from_raw_parts(base.add(2), 1),
                        )
                        .map_err(Abrupt::Throw),
                    }
                }
                _ => unreachable!("unknown JIT intrinsic"),
            };
            i.constructing = saved_ctor;
            i.new_target = saved_nt;
            r
        })
    };
    i.depth -= 1;
    // Every operand is still owned by the caller stack. Drop after the result has finished
    // borrowing any receiver/key storage, then reuse the receiver slot.
    for k in 0..width {
        if (!this_moved || k != 2)
            && (!push_arg_moved || k != 2)
            && (call_args_moved == 0 || k < 3 || k >= 3 + call_args_moved)
        {
            std::ptr::drop_in_place(base.add(k));
        }
    }
    match r {
        Ok(v) => {
            base.write(v);
            crate::jit::SpFlag {
                sp: base.add(1),
                flag: 0,
            }
        }
        Err(ab) => {
            jit_error(ctx, packed & 0xffff, ab);
            crate::jit::SpFlag { sp: base, flag: 1 }
        }
    }
}

/// A decline leaves the entire original loop available to the JIT.
pub(crate) unsafe extern "C" fn jit_regexp_exec_loop(
    ctx: *mut crate::jit::JitCtx,
    head: u32,
) -> u64 {
    (*(*ctx).chunk).record_jit_inline_location(&*ctx, head as usize);
    let _wide_slots = unsafe { JitWideSlots::enter(ctx) };
    let ctx = unsafe { &mut *ctx };
    let env_ptr = ctx
        .env_raw
        .cast::<std::cell::RefCell<crate::interpreter::Scope>>();
    if env_ptr.is_null() {
        return 0;
    }
    unsafe { Rc::increment_strong_count(env_ptr) };
    let env = unsafe { Rc::from_raw(env_ptr) };
    let chunk = unsafe { &*ctx.chunk };
    let Op::LoadLocal(local) = chunk.ops[head as usize] else {
        return 0;
    };
    if let Some(plan) = regexp_loop::collect::parse(&chunk.ops, head as usize) {
        // JitWideSlots has expanded the full live frame for this helper.
        let slots = unsafe { std::slice::from_raw_parts_mut(ctx.slots, ctx.n_slots) };
        return plan
            .run(
                unsafe { &mut *ctx.interp },
                chunk,
                &env,
                head as usize,
                slots,
            )
            .is_some() as u64;
    }
    let bound = match chunk.ops[head as usize + 1] {
        Op::Const(c) => &chunk.consts[c as usize],
        Op::LoadLocal(j) => unsafe { &*ctx.slots.add(j as usize) },
        _ => return 0,
    };
    let Value::Num(limit) = *bound else { return 0 };
    let index = unsafe { &mut *ctx.slots.add(local as usize) };
    regexp_loop::run(
        unsafe { &mut *ctx.interp },
        chunk,
        &env,
        head as usize,
        index,
        limit,
    )
    .is_some() as u64
}

/// Fuse a dead-result `/<literal>/.exec(strings[i])` or `/<literal>/.exec("<constant>")`
/// expression. The helper runs at the literal's original evaluation point, validates the live
/// inherited `exec` method before loading the argument, and declines without side effects when
/// any ordinary-array/name guard is unavailable.
/// Return: 0 = decline, 1 = completed expression, 2 = throw in `ctx.error`.
pub(crate) unsafe extern "C" fn jit_regexp_literal_exec_discard(
    ctx: *mut crate::jit::JitCtx,
    literal_pc: u32,
) -> u64 {
    (*(*ctx).chunk).record_jit_inline_location(&*ctx, literal_pc as usize);
    macro_rules! decline {
        () => {{
            return 0;
        }};
    }
    let _wide_slots = unsafe { JitWideSlots::enter(ctx) };
    let ctx = unsafe { &mut *ctx };
    let i = unsafe { &mut *ctx.interp };
    let chunk = unsafe { &*ctx.chunk };
    let pc = literal_pc as usize;
    enum Subject {
        DenseArray(u32, u32, u32),
        Constant(u32),
    }
    let (body, flags, exec, subject) = match chunk.ops.get(pc..) {
        Some(
            [Op::MakeRegExp(body, flags), Op::GetMethod(exec, _), Op::LoadName(array, array_cache), Op::LoadLocal(index), Op::GetElem, Op::CallWithThis(1, _), Op::Pop, ..],
        ) => (
            *body,
            *flags,
            *exec,
            Subject::DenseArray(*array, *array_cache, u32::from(*index)),
        ),
        Some(
            [Op::MakeRegExp(body, flags), Op::GetMethod(exec, _), Op::Const(subject), Op::CallWithThis(1, _), Op::Pop, ..],
        ) => (*body, *flags, *exec, Subject::Constant(*subject)),
        _ => decline!(),
    };
    if chunk.names[exec as usize].as_ref() != "exec"
        || !crate::builtins::regexp_literal_exec_is_canonical(i)
    {
        decline!();
    }

    let subject = match subject {
        Subject::Constant(index) => {
            let Value::Str(subject) = &chunk.consts[index as usize] else {
                decline!();
            };
            subject.clone()
        }
        Subject::DenseArray(array, array_cache, index) => {
            let env_ptr = ctx
                .env_raw
                .cast::<std::cell::RefCell<crate::interpreter::Scope>>();
            if env_ptr.is_null() {
                decline!();
            }
            unsafe { Rc::increment_strong_count(env_ptr) };
            let env = unsafe { Rc::from_raw(env_ptr) };
            let Some(array_value) = chunk
                .name_ic_hit(i, &env, array_cache)
                .or_else(|| chunk.name_ic_fill(i, &env, array, array_cache))
            else {
                decline!();
            };
            drop(env);
            let Value::Obj(array_obj) = array_value else {
                decline!();
            };
            if !i.ordinary_get_ptr(Rc::as_ptr(&array_obj) as usize) {
                decline!();
            }
            let Value::Num(index) = *ctx.slots.add(index as usize) else {
                decline!();
            };
            if !index.is_finite() || index < 0.0 || index.fract() != 0.0 || index > u32::MAX as f64
            {
                decline!();
            }
            let array = array_obj.borrow();
            if !matches!(array.exotic, crate::value::Exotic::Array) {
                decline!();
            }
            let Some(property) = array.props.get_index(index as u32) else {
                decline!();
            };
            if property.accessor() {
                decline!();
            }
            let Value::Str(subject) = property.value() else {
                decline!();
            };
            subject
        }
    };

    let re = match chunk.compiled_regexp_literal(i, pc, body, flags) {
        Ok(re) => re,
        Err(abrupt) => {
            jit_error(ctx, literal_pc, abrupt);
            return 2;
        }
    };
    match crate::builtins::regexp_literal_exec_discard(i, &re, &subject) {
        Ok(()) => 1,
        Err(abrupt) => {
            jit_error(ctx, literal_pc, abrupt);
            2
        }
    }
}

/// Fuse a dead-result `strings[i].replace(/<literal>/, "<constant>")` while preserving the
/// original dense subject read and every matcher/legacy-static effect. Return convention matches
/// [`jit_regexp_literal_exec_discard`].
pub(crate) unsafe extern "C" fn jit_regexp_literal_replace_discard(
    ctx: *mut crate::jit::JitCtx,
    start_pc: u32,
) -> u64 {
    (*(*ctx).chunk).record_jit_inline_location(&*ctx, start_pc as usize);
    macro_rules! decline {
        () => {{
            return 0;
        }};
    }
    let _wide_slots = unsafe { JitWideSlots::enter(ctx) };
    let ctx = unsafe { &mut *ctx };
    let i = unsafe { &mut *ctx.interp };
    let chunk = unsafe { &*ctx.chunk };
    let pc = start_pc as usize;
    let Some(
        [Op::LoadName(array, array_cache), Op::LoadLocal(index), Op::GetElem, Op::GetMethod(replace, _), Op::MakeRegExp(body, flags), Op::Const(replacement), Op::CallWithThis(2, _), Op::Pop],
    ) = chunk.ops.get(pc..pc + 8)
    else {
        decline!();
    };
    if chunk.names[*replace as usize].as_ref() != "replace"
        || !matches!(chunk.consts[*replacement as usize], Value::Str(_))
    {
        decline!();
    }

    // LoadName/GetElem precede GetMethod in the source evaluation order.
    let env_ptr = ctx
        .env_raw
        .cast::<std::cell::RefCell<crate::interpreter::Scope>>();
    if env_ptr.is_null() {
        decline!();
    }
    unsafe { Rc::increment_strong_count(env_ptr) };
    let env = unsafe { Rc::from_raw(env_ptr) };
    let Some(array_value) = chunk
        .name_ic_hit(i, &env, *array_cache)
        .or_else(|| chunk.name_ic_fill(i, &env, *array, *array_cache))
    else {
        decline!();
    };
    drop(env);
    let Value::Obj(array_obj) = array_value else {
        decline!();
    };
    if !i.ordinary_get_ptr(Rc::as_ptr(&array_obj) as usize) {
        decline!();
    }
    let Value::Num(index) = *ctx.slots.add(*index as usize) else {
        decline!();
    };
    if !index.is_finite() || index < 0.0 || index.fract() != 0.0 || index > u32::MAX as f64 {
        decline!();
    }
    let subject = {
        let array = array_obj.borrow();
        if !matches!(array.exotic, crate::value::Exotic::Array) {
            decline!();
        }
        let Some(property) = array.props.get_index(index as u32) else {
            decline!();
        };
        if property.accessor() {
            decline!();
        }
        let Value::Str(subject) = property.value() else {
            decline!();
        };
        subject
    };

    // These raw identity reads occur at the original GetMethod/call boundary. An accessor or
    // override declines, letting the untouched bytecode perform all observable operations.
    if !crate::builtins::regexp_literal_replace_is_canonical(i) {
        decline!();
    }
    let re = match chunk.compiled_regexp_literal(i, pc + 4, *body, *flags) {
        Ok(re) => re,
        Err(abrupt) => {
            jit_error(ctx, start_pc, abrupt);
            return 2;
        }
    };
    match crate::builtins::regexp_literal_replace_discard(i, &re, &subject) {
        Ok(()) => 1,
        Err(abrupt) => {
            jit_error(ctx, start_pc, abrupt);
            2
        }
    }
}

/// Fuse a dead-result `strings[i].match(/<literal>/)` while preserving the subject read and every
/// matcher/legacy-static effect. Return convention matches
/// [`jit_regexp_literal_exec_discard`].
pub(crate) unsafe extern "C" fn jit_regexp_literal_match_discard(
    ctx: *mut crate::jit::JitCtx,
    start_pc: u32,
) -> u64 {
    (*(*ctx).chunk).record_jit_inline_location(&*ctx, start_pc as usize);
    macro_rules! decline {
        () => {{
            return 0;
        }};
    }
    let _wide_slots = unsafe { JitWideSlots::enter(ctx) };
    let ctx = unsafe { &mut *ctx };
    let i = unsafe { &mut *ctx.interp };
    let chunk = unsafe { &*ctx.chunk };
    let pc = start_pc as usize;
    let Some(
        [Op::LoadName(array, array_cache), Op::LoadLocal(index), Op::GetElem, Op::GetMethod(method, _), Op::MakeRegExp(body, flags), Op::CallWithThis(1, _), Op::Pop],
    ) = chunk.ops.get(pc..pc + 7)
    else {
        decline!();
    };
    if chunk.names[*method as usize].as_ref() != "match" {
        decline!();
    }

    // The subject evaluation precedes the method and literal evaluation.
    let env_ptr = ctx
        .env_raw
        .cast::<std::cell::RefCell<crate::interpreter::Scope>>();
    if env_ptr.is_null() {
        decline!();
    }
    unsafe { Rc::increment_strong_count(env_ptr) };
    let env = unsafe { Rc::from_raw(env_ptr) };
    let Some(array_value) = chunk
        .name_ic_hit(i, &env, *array_cache)
        .or_else(|| chunk.name_ic_fill(i, &env, *array, *array_cache))
    else {
        decline!();
    };
    drop(env);
    let Value::Obj(array_obj) = array_value else {
        decline!();
    };
    if !i.ordinary_get_ptr(Rc::as_ptr(&array_obj) as usize) {
        decline!();
    }
    let Value::Num(index) = *ctx.slots.add(*index as usize) else {
        decline!();
    };
    if !index.is_finite() || index < 0.0 || index.fract() != 0.0 || index > u32::MAX as f64 {
        decline!();
    }
    let subject = {
        let array = array_obj.borrow();
        if !matches!(array.exotic, crate::value::Exotic::Array) {
            decline!();
        }
        let Some(property) = array.props.get_index(index as u32) else {
            decline!();
        };
        if property.accessor() {
            decline!();
        }
        let Value::Str(subject) = property.value() else {
            decline!();
        };
        subject
    };
    if !crate::builtins::regexp_literal_match_is_canonical(i) {
        decline!();
    }
    let re = match chunk.compiled_regexp_literal(i, pc + 4, *body, *flags) {
        Ok(re) => re,
        Err(abrupt) => {
            jit_error(ctx, start_pc, abrupt);
            return 2;
        }
    };
    match crate::builtins::regexp_literal_match_discard(i, &re, &subject) {
        Ok(()) => 1,
        Err(abrupt) => {
            jit_error(ctx, start_pc, abrupt);
            2
        }
    }
}

/// Teardown for a direct (shared-ctx) JIT→JIT call — the asm sequence already ran the callee
/// with the ctx fields swapped to the callee's frame; this drops whatever the callee left
/// (operand-stack range + slots, with the shared-reference decrement fast path), returns the
/// frame buffer to the pool, pops the FnFrame (including a materialized `extra`), drains a
/// pending tail call, and decrements the recursion depth. The caller's asm then restores the
/// swapped fields and pushes `ctx.ret` (still owned by ctx until the asm moves it out).
/// Returns 0 = ok (ret valid) / 1 = threw (ctx.error set).
///
/// # Safety
/// `ctx` must still hold the CALLEE's swapped frame fields (slots/stack_base/final_sp/n_slots),
/// with `ctx.slots` being the pooled buffer base.
pub(crate) unsafe extern "C" fn jit_direct_finish(
    ctx: *mut crate::jit::JitCtx,
    threw: u32,
    _sp: *mut Value,
) -> u64 {
    finish_frame(ctx, threw != 0, true) as u64
}

/// Non-pooled frames borrow storage from the caller. Drop their live values
/// on all exits but never publish an interior pointer to the frame pool.
pub(crate) unsafe fn finish_frame(
    ctx: *mut crate::jit::JitCtx,
    mut threw: bool,
    pooled: bool,
) -> bool {
    let ctx = &mut *ctx;
    let caller_uses_packed_slots = ctx.slots_packed;
    // Expand the packed callee once for the existing destructor loop. Assembly restores the
    // caller's still-packed slot pointer immediately after this helper, so only the flag is
    // restored after the callee buffer has been released.
    ctx.unpack_slots();
    let i = &mut *ctx.interp;
    // Leftover operand stack (only on throw; clean returns leave it empty).
    let mut p = ctx.stack_base;
    while p < ctx.final_sp {
        std::ptr::drop_in_place(p);
        p = p.add(1);
    }
    drop_frame_slots(ctx.slots, ctx.n_slots, i);
    if pooled {
        // Return the frame buffer (asm popped it from the freelist; base == ctx.slots).
        let buf = std::ptr::NonNull::new_unchecked(ctx.slots);
        if i.frame_pool.len() < crate::jit::FRAME_POOL_LIMIT {
            i.frame_pool.0.push(buf);
        } else {
            drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                ctx.slots as *mut std::mem::MaybeUninit<Value>,
                crate::jit::FRAME_BUF,
            )));
        }
    }
    // x64 direct calls borrow the receiver from the caller's operand stack.
    #[cfg(not(target_arch = "x86_64"))]
    {
        ctx.this_val = Value::Undefined;
    }
    // FnFrame pop (the asm pushed it; a materialized `extra` drops here).
    if let Some(extra) = i.fn_frames.pop().and_then(|frame| frame.extra) {
        drop(extra);
    }
    // Proper-tail-call trampoline, exactly like the layered paths.
    if !threw {
        while let Some(bx) = i.pending_tail.take() {
            let (f, t, a) = *bx;
            let r = i.gc_check_amortized().and_then(|()| i.call_inner(f, t, &a));
            match r {
                Ok(v) => ctx.ret = v,
                Err(e) => {
                    ctx.error = Some(e);
                    threw = true;
                    break;
                }
            }
        }
    }
    i.depth -= 1;
    ctx.slots_packed = caller_uses_packed_slots;
    threw
}

#[inline(always)]
pub(crate) unsafe fn drop_frame_slots(
    slots: *mut Value,
    count: usize,
    i: &crate::interpreter::Interp,
) {
    // Slot drops with the shared-reference fast path (mirrors run_moved's exit loop).
    let rc_dec_ok = i
        .jit_layout
        .get()
        .is_some_and(|l| l.valid && l.rc_strong_off == 0);
    for k in 0..count {
        let p = slots.add(k);
        let tag = *(p as *const u8);
        if tag < 5 {
            continue;
        }
        if rc_dec_ok && tag >= 6 {
            let strong = *(p as *const usize).add(1) as *mut usize;
            if *strong > 1 {
                *strong -= 1;
                continue;
            }
        }
        std::ptr::drop_in_place(p);
    }
}

/// The call template's inline-probe HIT entry: the emitted code already validated one way
/// (callee identity + epoch + realm — the way index rides in bits 16.. of `pc`, the pc itself
/// in the low 16), so this skips the probe loop — it re-reads that entry (nothing ran between
/// the machine-code compare and this call), bumps the recompile counter, and enters the
/// committed path directly. Same contract as [`jit_exec`].
pub(crate) unsafe extern "C" fn jit_call_hit(
    ctx: *mut crate::jit::JitCtx,
    pc: u32,
    mut sp: *mut Value,
) -> crate::jit::SpFlag {
    let ctx = &mut *ctx;
    // A secondary x64 hit has no primary way. If its direct entry
    // declined, repeat validation rather than reading an unrelated cell.
    #[cfg(target_arch = "x86_64")]
    if (pc >> 16) as usize == CALL_IC_WAYS {
        return jit_call(ctx, pc & 0xffff, sp);
    }
    let way = (pc >> 16) as usize & (CALL_IC_WAYS - 1);
    let pc = pc & 0xFFFF;
    jit_opstat(ctx, pc);
    let i = &mut *ctx.interp;
    let chunk = &*ctx.chunk;
    let (argc, c, with_this) = match chunk.ops[pc as usize] {
        Op::CallWithThis(argc, c) => (argc as usize, c, true),
        Op::Call(argc, c) => (argc as usize, c, false),
        _ => unreachable!("jit_call_hit emitted only for call ops"),
    };
    let ic = chunk.call_caches[c as usize].entries[way].get();
    jit_callstat(i, ctx, &ic, argc, with_this, sp);
    // ARM reaches this helper after validating the call identity and epoch.
    // Keep observable coercions and collection polls on the ordinary path.
    #[cfg(lumen_arm64)]
    if argc == 1
        && ic.native != 0
        && ic.intrinsic >= crate::builtins::scalar::BASE
        && !ctx.opstat_enabled
        && !ctx.callstat_enabled
        && i.pending_tail.is_none()
        && i.depth < crate::interpreter::MAX_EVAL_DEPTH
        && i.gc_tick.wrapping_add(1) & crate::interpreter::GC_CALL_POLL_MASK != 0
    {
        let tick = i.gc_tick.wrapping_add(1);
        if let Value::Num(x) = &*sp.sub(1) {
            if let Some(result) = crate::builtins::scalar::evaluate(ic.intrinsic, *x) {
                i.gc_tick = tick;
                let base = sp.sub(2 + usize::from(with_this));
                std::ptr::drop_in_place(std::ptr::slice_from_raw_parts_mut(
                    base,
                    1 + usize::from(with_this),
                ));
                base.write(Value::Num(result));
                return crate::jit::SpFlag {
                    sp: base.add(1),
                    flag: 0,
                };
            }
        }
    }
    if ic.native == 0 {
        let chunk_ref = &*ic.chunk;
        if chunk_ref.should_inline(ctx.inline_recompile_at) {
            i.try_inline_recompile(
                ic.func,
                chunk_ref,
                ic.env,
                if with_this {
                    &*sp.sub(argc + 2)
                } else {
                    &Value::Undefined
                },
                std::slice::from_raw_parts(sp.sub(argc), argc),
            );
        }
    }
    let args_ptr = sp.sub(argc);
    let mut undef = std::mem::ManuallyDrop::new(Value::Undefined);
    let this_slot: *const Value = if with_this {
        sp.sub(argc + 2)
    } else {
        &raw mut *undef as *const Value
    };
    let r = if ic.native != 0 {
        let callee = &*args_ptr.sub(1);
        let Some(call) = i.cached_native(ic.native, callee) else {
            // A native's prototype can change without changing its identity.
            // No operands have been consumed. Re-enter the ordinary call path.
            return jit_call(ctx, pc, sp);
        };
        i.call_local_native(call, this_slot, args_ptr, argc)
    } else {
        i.call_jit_committed(ic, this_slot, args_ptr, argc)
    };
    // Arguments and `this` were moved; pop them virtually and drop only the callee slot
    // (same ownership story as jit_call_inner's Some arm).
    sp = args_ptr.sub(1);
    match sp.read() {
        Value::Obj(o) => {
            if Rc::strong_count(&o) > 1 {
                unsafe { Rc::decrement_strong_count(Rc::into_raw(o)) };
            } else {
                drop(o);
            }
        }
        other => drop(other),
    }
    if with_this {
        sp = sp.sub(1); // `this` was consumed (moved) by the callee — skip, don't drop
    }
    match r {
        Ok(v) => {
            sp.write(v);
            crate::jit::SpFlag {
                sp: sp.add(1),
                flag: 0,
            }
        }
        Err(ab) => {
            jit_error(ctx, pc, ab);
            crate::jit::SpFlag { sp, flag: 1 }
        }
    }
}

/// Dedicated `Op::MakeObject` entry (same contract as [`jit_exec`]): clones the site's
/// pre-shaped map and moves the values straight off the operand stack — no generic op
/// dispatch, no intermediate `Vec`.
pub(crate) unsafe extern "C" fn jit_make_object(
    ctx: *mut crate::jit::JitCtx,
    pc: u32,
    mut sp: *mut Value,
) -> crate::jit::SpFlag {
    let ctx = &mut *ctx;
    jit_opstat(ctx, pc);
    let i = &mut *ctx.interp;
    let chunk = &*ctx.chunk;
    let Op::MakeObject(start, count, tidx) = chunk.ops[pc as usize] else {
        unreachable!("jit_make_object emitted only for MakeObject");
    };
    let count = count as usize;
    let base = sp.sub(count);
    let keys = &chunk.names[start as usize..start as usize + count];
    let v = if tidx != u32::MAX {
        i.make_plain_object_templated_from(&chunk.obj_maps[tidx as usize], keys, base, count)
    } else {
        let mut values = Vec::with_capacity(count);
        for k in 0..count {
            values.push(base.add(k).read());
        }
        i.make_plain_object_vm(keys, values)
    };
    sp = base;
    sp.write(v);
    crate::jit::SpFlag {
        sp: sp.add(1),
        flag: 0,
    }
}

/// Dedicated `Op::MakeArray` entry: moves the operand values directly into the fresh array's
/// dense property storage, avoiding both generic opcode dispatch and an intermediate `Vec`.
pub(crate) unsafe extern "C" fn jit_make_array(
    ctx: *mut crate::jit::JitCtx,
    pc: u32,
    mut sp: *mut Value,
) -> crate::jit::SpFlag {
    let ctx = unsafe { &mut *ctx };
    jit_opstat(ctx, pc);
    let chunk = unsafe { &*ctx.chunk };
    let value = match chunk.ops[pc as usize] {
        Op::MakeConstArray(t) => chunk.const_array(unsafe { &*ctx.interp }, t),
        Op::MakeArray(count) => {
            sp = unsafe { sp.sub(count as usize) };
            unsafe { (&*ctx.interp).make_array_from_raw(sp, count as usize) }
        }
        _ => unreachable!("expected array literal"),
    };
    unsafe { sp.write(value) };
    crate::jit::SpFlag {
        sp: unsafe { sp.add(1) },
        flag: 0,
    }
}

/// Dedicated element-store entry (same contract as [`jit_exec`]): handles the four element
/// assignment stack shapes without entering the full opcode dispatcher. Inline dense overwrites
/// never reach this helper; it primarily serves semantically checked array growth and sparse
/// writes after the generated guards decline.
pub(crate) unsafe extern "C" fn jit_set_elem(
    ctx: *mut crate::jit::JitCtx,
    pc: u32,
    mut sp: *mut Value,
) -> crate::jit::SpFlag {
    let _wide_slots = unsafe { JitWideSlots::enter(ctx) };
    let ctx = unsafe { &mut *ctx };
    jit_opstat(ctx, pc);
    let i = unsafe { &mut *ctx.interp };
    let chunk = unsafe { &*ctx.chunk };
    // A numeric TypedArray store cannot invoke JS or depend on strictness.
    // Probe borrowed operands first. On a miss the full stack is still owned
    // by the caller and ordinary conversion and exception handling apply.
    if !i.typed_arrays.is_empty() && matches!(chunk.ops[pc as usize], Op::SetElemDrop | Op::SetElem)
    {
        if let (Value::Obj(obj), Value::Num(key), Value::Num(value)) =
            (&*sp.sub(3), &*sp.sub(2), &*sp.sub(1))
        {
            let value = *value;
            if !obj.borrow().ic_plain.get() && i.fast_typed_array_set(obj, *key, value) {
                #[cfg(target_arch = "x86_64")]
                i.remember_view(obj);
                sp = sp.sub(3);
                // Both Number operands are trivially droppable.
                drop(sp.read());
                if matches!(chunk.ops[pc as usize], Op::SetElem) {
                    sp.write(Value::Num(value));
                    sp = sp.add(1);
                }
                return crate::jit::SpFlag { sp, flag: 0 };
            }
        }
    }
    let saved_strict = write_strictness::enter(i, chunk, pc);
    let result: Result<(), Abrupt> = (|| match chunk.ops[pc as usize] {
        Op::SetElem | Op::SetElemDrop => {
            let keep = matches!(chunk.ops[pc as usize], Op::SetElem);
            sp = unsafe { sp.sub(1) };
            let value = unsafe { sp.read() };
            sp = unsafe { sp.sub(1) };
            let key = unsafe { sp.read() };
            sp = unsafe { sp.sub(1) };
            let object = unsafe { sp.read() };
            let retained = keep.then(|| value.clone());
            if let (Value::Obj(o), Value::Num(n)) = (&object, &key) {
                match i.fast_set_elem(o, *n, value) {
                    Ok(()) => {}
                    Err(back) => {
                        let property_key = i.to_property_key(&key)?;
                        i.set_member(&object, &property_key, back)?;
                    }
                }
            } else {
                set_element_key(i, &object, &key, value)?;
            }
            if let Some(value) = retained {
                unsafe { sp.write(value) };
                sp = unsafe { sp.add(1) };
            }
            Ok(())
        }
        Op::SetElemLocal(slot) | Op::SetElemLocalDrop(slot) => {
            let keep = matches!(chunk.ops[pc as usize], Op::SetElemLocal(_));
            sp = unsafe { sp.sub(1) };
            let value = unsafe { sp.read() };
            sp = unsafe { sp.sub(1) };
            let key = unsafe { sp.read() };
            if keep {
                unsafe { sp.write(value.clone()) };
                sp = unsafe { sp.add(1) };
            }
            let local = unsafe { &*ctx.slots.add(slot as usize) };
            if let (Value::Obj(o), Value::Num(n)) = (local, &key) {
                match i.fast_set_elem(o, *n, value) {
                    Ok(()) =>
                    {
                        #[cfg(target_arch = "x86_64")]
                        if !i.typed_arrays.is_empty() && !o.borrow().ic_plain.get() {
                            i.remember_view(o);
                        }
                    }
                    Err(back) => {
                        let object = local.clone();
                        let property_key = i.to_property_key(&key)?;
                        i.set_member(&object, &property_key, back)?;
                    }
                }
            } else {
                let object = local.clone();
                set_element_key(i, &object, &key, value)?;
            }
            Ok(())
        }
        _ => unreachable!("jit_set_elem emitted only for element stores"),
    })();
    i.strict = saved_strict;
    match result {
        Ok(()) => crate::jit::SpFlag { sp, flag: 0 },
        Err(abrupt) => {
            jit_error(ctx, pc, abrupt);
            crate::jit::SpFlag { sp, flag: 1 }
        }
    }
}

/// Dedicated `Op::New` entry (same contract as [`jit_exec`]): enters the identity-cached
/// JIT-to-JIT constructor path without decoding the full opcode family.
pub(crate) unsafe extern "C" fn jit_new(
    ctx: *mut crate::jit::JitCtx,
    packed: u32,
    mut sp: *mut Value,
) -> crate::jit::SpFlag {
    let ctx = &mut *ctx;
    let pc = packed & 0xFFFF;
    let argc = packed >> 16;
    jit_opstat(ctx, pc);
    debug_assert!(matches!(
        (&*ctx.chunk).ops[pc as usize],
        Op::New(n, _) if n as u32 == argc
    ));
    let i = unsafe { &mut *ctx.interp };
    let cache = match (&*ctx.chunk).ops[pc as usize] {
        Op::New(_, cache) => cache,
        _ => unreachable!(),
    };
    match unsafe {
        jit_new_inner(
            i,
            Some(ctx as *mut crate::jit::JitCtx),
            Some((&*ctx.chunk, cache)),
            argc as usize,
            &mut sp,
        )
    } {
        Ok(()) => crate::jit::SpFlag { sp, flag: 0 },
        Err(ab) => {
            jit_error(ctx, pc, ab);
            crate::jit::SpFlag { sp, flag: 1 }
        }
    }
}

/// Dedicated checked `instanceof` entry for generated guards that cannot consume their operands.
/// It avoids generic opcode dispatch and benefits from `instanceof_ic`'s live cached RHS proof.
pub(crate) unsafe extern "C" fn jit_instanceof(
    ctx: *mut crate::jit::JitCtx,
    pc: u32,
    sp: *mut Value,
) -> crate::jit::SpFlag {
    let ctx = unsafe { &mut *ctx };
    jit_opstat(ctx, pc);
    let chunk = unsafe { &*ctx.chunk };
    let Op::InstanceOf(cache) = chunk.ops[pc as usize] else {
        unreachable!("jit_instanceof emitted only for InstanceOf");
    };
    let rhs = unsafe { sp.sub(1).read() };
    let lhs = unsafe { sp.sub(2).read() };
    let out = unsafe { &mut *ctx.interp }.instanceof_ic(&lhs, &rhs, &chunk.caches[cache as usize]);
    let base = unsafe { sp.sub(2) };
    drop(lhs);
    drop(rhs);
    match out {
        Ok(value) => {
            unsafe { base.write(value) };
            crate::jit::SpFlag {
                sp: unsafe { base.add(1) },
                flag: 0,
            }
        }
        Err(abrupt) => {
            jit_error(ctx, pc, abrupt);
            crate::jit::SpFlag { sp: base, flag: 1 }
        }
    }
}

unsafe fn jit_new_inner(
    i: &mut Interp,
    caller_ctx: Option<*mut crate::jit::JitCtx>,
    site: Option<(&Chunk, u32)>,
    argc: usize,
    sp: &mut *mut Value,
) -> Result<(), Abrupt> {
    let args_ptr = unsafe { sp.sub(argc) };
    // Identity-cached construct: on Some the arguments were MOVED into the callee's frame — pop
    // them virtually and drop only the callee slot.
    if let Some(r) =
        unsafe { i.construct_jit_fast(&*sp.sub(argc + 1), args_ptr, argc, caller_ctx, site) }
    {
        *sp = unsafe { args_ptr.sub(1) };
        match unsafe { sp.read() } {
            Value::Obj(o) => {
                if Rc::strong_count(&o) > 1 {
                    unsafe { Rc::decrement_strong_count(Rc::into_raw(o)) };
                } else {
                    drop(o);
                }
            }
            other => drop(other),
        }
        let v = r?;
        unsafe { sp.write(v) };
        *sp = unsafe { sp.add(1) };
        return Ok(());
    }
    let args = unsafe { std::slice::from_raw_parts(args_ptr, argc) };
    let callee = unsafe { (*sp.sub(argc + 1)).clone() };
    let v = i.construct(callee, args)?;
    *sp = unsafe { jit_consume(*sp, argc + 1) };
    unsafe { sp.write(v) };
    *sp = unsafe { sp.add(1) };
    Ok(())
}

impl IcState {
    /// The caller has proved an ordinary receiver with this entry's
    /// pre-transition shape. Recheck the live prototype and descriptors
    /// before moving the value. A miss leaves both operands untouched.
    #[inline]
    pub(crate) fn try_create(
        self,
        receiver: &mut crate::value::Object,
        name: &Rc<str>,
        value: &mut Value,
    ) -> bool {
        if self.depth != IC_CREATE || !receiver.extensible {
            return false;
        }
        let epoch = crate::value::proto_epoch();
        let proto = receiver
            .proto
            .as_ref()
            .map_or(0, |p| Rc::as_ptr(p) as usize);
        let cached = ((u64::from(self.mid2_shape) << 32) | u64::from(self.slot)) as usize;
        if self.mid_shape != epoch || epoch == u32::MAX || proto != cached {
            return false;
        }
        receiver.props.append_new(
            name.clone(),
            crate::value::Property::plain(std::mem::take(value)),
            self.holder_shape,
        );
        true
    }
}

/// Dedicated property-store entry (same contract as [`jit_exec`]): straight into
/// [`crate::interpreter::Interp::set_prop_ic`] for the four store shapes, skipping the
/// generic op decode — creation-heavy code (`node.value = x` on a shape that lacks the key)
/// funnels every write through here.
pub(crate) unsafe extern "C" fn jit_set_prop(
    ctx: *mut crate::jit::JitCtx,
    pc: u32,
    mut sp: *mut Value,
) -> crate::jit::SpFlag {
    let ctx = &mut *ctx;
    jit_opstat(ctx, pc);
    let i = &mut *ctx.interp;
    let chunk = &*ctx.chunk;
    // A cached creation cannot call JS or depend on strictness. Borrow
    // the receiver directly, before setting up a possibly reentrant write.
    #[cfg(lumen_jit)]
    if let Op::SetPropThisDrop(n, c) | Op::SetPropLocalDrop(_, n, c) = chunk.ops[pc as usize] {
        let st = chunk.caches[c as usize].get();
        if st.depth == IC_CREATE && !ctx.slots_packed {
            let receiver = match chunk.ops[pc as usize] {
                Op::SetPropLocalDrop(slot, ..) => &*ctx.slots.add(slot as usize),
                _ => &*ctx.this_raw,
            };
            if let Value::Obj(o) = receiver {
                let mut b = o.borrow_mut();
                if b.ic_plain.get()
                    && matches!(b.exotic, crate::value::Exotic::None)
                    && b.props.shape() == st.recv_shape
                    && st.try_create(&mut b, &chunk.names[n as usize], &mut *sp.sub(1))
                {
                    return crate::jit::SpFlag {
                        sp: sp.sub(1),
                        flag: 0,
                    };
                }
            }
        }
    }
    let saved_strict = write_strictness::enter(i, chunk, pc);
    let r: Result<(), Abrupt> = (|| match chunk.ops[pc as usize] {
        Op::SetProp(n, c) => {
            sp = sp.sub(1);
            let v = sp.read();
            sp = sp.sub(1);
            let obj = sp.read();
            i.set_prop_ic(
                &obj,
                &chunk.names[n as usize],
                v.clone(),
                &chunk.caches[c as usize],
            )?;
            sp.write(v);
            sp = sp.add(1);
            Ok(())
        }
        Op::SetPropDrop(n, c) => {
            sp = sp.sub(1);
            let v = sp.read();
            sp = sp.sub(1);
            let obj = sp.read();
            i.set_prop_ic(&obj, &chunk.names[n as usize], v, &chunk.caches[c as usize])
        }
        Op::SetPropThisDrop(n, c) => {
            sp = sp.sub(1);
            let v = sp.read();
            let this = &*ctx.this_raw;
            i.set_prop_ic(this, &chunk.names[n as usize], v, &chunk.caches[c as usize])
        }
        Op::SetPropLocalDrop(s, n, c) => {
            sp = sp.sub(1);
            let v = sp.read();
            // Only the receiver is needed. Leave packed locals in place,
            // including across a setter that re-enters JavaScript.
            let obj = if ctx.slots_packed {
                crate::value::PackedValue::clone_raw(ctx.slots.cast::<u64>().add(s as usize))
            } else {
                (*ctx.slots.add(s as usize)).clone()
            };
            if matches!(obj, Value::Empty) {
                return Err(i.throw(
                    "ReferenceError",
                    format!(
                        "cannot access '{}' before initialization",
                        chunk.slot_names[s as usize]
                    ),
                ));
            }
            i.set_prop_ic(&obj, &chunk.names[n as usize], v, &chunk.caches[c as usize])
        }
        _ => unreachable!("jit_set_prop emitted only for property stores"),
    })();
    i.strict = saved_strict;
    match r {
        Ok(()) => crate::jit::SpFlag { sp, flag: 0 },
        Err(ab) => {
            jit_error(ctx, pc, ab);
            crate::jit::SpFlag { sp, flag: 1 }
        }
    }
}

/// Handle computed stores after the numeric probe. A string key needs
/// no conversion, and an own writable data property wins OrdinarySet.
#[inline]
fn set_element_key(i: &mut Interp, obj: &Value, key: &Value, value: Value) -> Result<(), Abrupt> {
    if let Value::Str(name) = key {
        if let Value::Obj(o) = obj {
            let mut b = o.borrow_mut();
            if b.ic_plain.get()
                && matches!(b.exotic, crate::value::Exotic::None)
                && !name.as_bytes().first().is_some_and(u8::is_ascii_digit)
            {
                if let Some(p) = b.props.get_keyed_mut(name) {
                    if !p.accessor() && p.writable() {
                        p.set_value(value);
                        return Ok(());
                    }
                }
            }
        }
        return i.set_member(obj, name, value);
    }
    let name = i.to_property_key(key)?;
    i.set_member(obj, &name, value)
}

/// Computed keys have no fixed name to associate with a property IC. Borrow string
/// keys directly, including indices, and leave observable coercions to ToPropertyKey.
#[inline]
pub(crate) fn get_element(i: &mut Interp, obj: &Value, key: &Value) -> Result<Value, Abrupt> {
    if let (Value::Obj(o), Value::Num(n)) = (obj, key) {
        if let Some(v) = i.fast_get_elem(o, *n) {
            return Ok(v);
        }
    }
    // In-bounds string indices are own data properties. Avoid formatting
    // the number and parsing it back when byte and UTF-16 offsets agree.
    if let (Value::Str(s), Value::Num(n)) = (obj, key) {
        let index = *n as usize;
        if s.ascii_hint() && index < s.len() && index as f64 == *n {
            i.poll_execution()?;
            return Ok(Value::Str(crate::jstr::unit_lstr(
                s.as_bytes()[index] as u16,
            )));
        }
    }
    if matches!(obj, Value::Undefined | Value::Null) {
        return Err(i.throw("TypeError", "cannot read property of null or undefined"));
    }
    if let Value::Str(name) = key {
        if matches!(obj, Value::Obj(_)) && !name.as_bytes().first().is_some_and(u8::is_ascii_digit)
        {
            return i.get_prop_keyed(obj, name);
        }
        return i.get_member(obj, name);
    }
    let name = i.to_property_key(key)?;
    i.get_member(obj, &name)
}

/// Computed reads that missed the numeric element probe. Consume the key and
/// any stack receiver even on throw, leaving locals owned by the active frame.
///
/// # Safety
/// Same stack contract as [`jit_exec`]. The x64 emitter uses wide locals.
pub(crate) unsafe extern "C" fn jit_get_elem(
    ctx: *mut crate::jit::JitCtx,
    pc: u32,
    mut sp: *mut Value,
) -> crate::jit::SpFlag {
    let ctx = &mut *ctx;
    jit_opstat(ctx, pc);
    let i = &mut *ctx.interp;
    // Stack receivers have already missed the generated dense-array probe.
    // Keep both operands intact until the side table confirms a TypedArray.
    if !i.typed_arrays.is_empty() && matches!((&*ctx.chunk).ops[pc as usize], Op::GetElem) {
        if let (Value::Obj(obj), Value::Num(key)) = (&*sp.sub(2), &*sp.sub(1)) {
            if !obj.borrow().ic_plain.get() {
                if let Some(value) = i.fast_typed_array_get(obj, *key) {
                    #[cfg(target_arch = "x86_64")]
                    i.remember_view(obj);
                    sp = sp.sub(2);
                    // The numeric key needs no drop. Replace the owned receiver.
                    *sp = value;
                    return crate::jit::SpFlag {
                        sp: sp.add(1),
                        flag: 0,
                    };
                }
            }
        }
    }
    sp = sp.sub(1);
    let key = sp.read();
    let result = match (&*ctx.chunk).ops[pc as usize] {
        Op::GetElemLocal(slot) => {
            debug_assert!(!ctx.slots_packed);
            let local = &*ctx.slots.add(slot as usize);
            #[cfg(target_arch = "x86_64")]
            if let (Value::Obj(o), Value::Num(_)) = (local, &key) {
                if !i.typed_arrays.is_empty() && !o.borrow().ic_plain.get() {
                    i.remember_view(o);
                }
            }
            get_element(i, local, &key)
        }
        Op::GetElem => {
            sp = sp.sub(1);
            let obj = sp.read();
            get_element(i, &obj, &key)
        }
        _ => unreachable!("jit_get_elem emitted only for element reads"),
    };
    match result {
        Ok(value) => {
            sp.write(value);
            crate::jit::SpFlag {
                sp: sp.add(1),
                flag: 0,
            }
        }
        Err(error) => {
            jit_error(ctx, pc, error);
            crate::jit::SpFlag { sp, flag: 1 }
        }
    }
}

/// Dedicated property-read entry (same contract as [`jit_exec`]): straight into
/// [`crate::interpreter::Interp::get_prop_ic`] for the four read shapes, skipping the generic
/// op decode.
pub(crate) unsafe extern "C" fn jit_get_prop(
    ctx: *mut crate::jit::JitCtx,
    pc: u32,
    mut sp: *mut Value,
) -> crate::jit::SpFlag {
    let ctx = &mut *ctx;
    jit_opstat(ctx, pc);
    let i = &mut *ctx.interp;
    let chunk = &*ctx.chunk;
    let r: Result<(), Abrupt> = (|| {
        match chunk.ops[pc as usize] {
            Op::GetProp(n, c) => {
                sp = sp.sub(1);
                let obj = sp.read();
                let v = i.get_prop_ic(&obj, &chunk.names[n as usize], &chunk.caches[c as usize])?;
                sp.write(v);
                sp = sp.add(1);
                Ok(())
            }
            Op::GetPropThis(n, c) => {
                let this = &*ctx.this_raw;
                let v = i.get_prop_ic(this, &chunk.names[n as usize], &chunk.caches[c as usize])?;
                sp.write(v);
                sp = sp.add(1);
                Ok(())
            }
            Op::GetPropLocal(s, n, c) => {
                let v = crate::jit::local_slot::get_property(
                    i,
                    ctx.slots,
                    ctx.slots_packed,
                    s as usize,
                    &chunk.slot_names[s as usize],
                    &chunk.names[n as usize],
                    &chunk.caches[c as usize],
                )?;
                sp.write(v);
                sp = sp.add(1);
                Ok(())
            }
            Op::GetMethod(n, c) => {
                let obj = &*sp.sub(1); // receiver stays on the stack
                let m = i.get_prop_ic(obj, &chunk.names[n as usize], &chunk.caches[c as usize])?;
                sp.write(m);
                sp = sp.add(1);
                Ok(())
            }
            _ => unreachable!("jit_get_prop emitted only for property reads"),
        }
    })();
    match r {
        Ok(()) => crate::jit::SpFlag { sp, flag: 0 },
        Err(ab) => {
            jit_error(ctx, pc, ab);
            crate::jit::SpFlag { sp, flag: 1 }
        }
    }
}

/// Dedicated helper for `Op::Call` / `Op::CallWithThis` sites — the same contract as
/// [`jit_exec`], minus the full op dispatch (calls dominate helper traffic in call-heavy code,
/// so the two arms get a two-way decode of their own).
pub(crate) unsafe extern "C" fn jit_call(
    ctx: *mut crate::jit::JitCtx,
    pc: u32,
    mut sp: *mut Value,
) -> crate::jit::SpFlag {
    let ctx = &mut *ctx;
    jit_opstat(ctx, pc);
    match jit_call_inner(ctx, pc, &mut sp) {
        Ok(()) => crate::jit::SpFlag { sp, flag: 0 },
        Err(ab) => {
            jit_error(ctx, pc, ab);
            crate::jit::SpFlag { sp, flag: 1 }
        }
    }
}

unsafe fn jit_call_inner(
    ctx: &mut crate::jit::JitCtx,
    pc: u32,
    sp: &mut *mut Value,
) -> Result<(), Abrupt> {
    let i = &mut *ctx.interp;
    let chunk = &*ctx.chunk;
    macro_rules! push {
        ($v:expr) => {{
            sp.write($v);
            *sp = sp.add(1);
        }};
    }
    let (argc, c, with_this) = match chunk.ops[pc as usize] {
        Op::CallWithThis(argc, c) => (argc as usize, c, true),
        Op::Call(argc, c) => (argc as usize, c, false),
        _ => unreachable!("jit_call emitted only for call ops"),
    };
    let args_ptr = sp.sub(argc);
    // See the Op::Call arm of `jit_exec_inner` for the ownership story: on Some the arguments
    // and the `this` slot were MOVED into the callee.
    let mut undef = std::mem::ManuallyDrop::new(Value::Undefined);
    let this_slot: *const Value = if with_this {
        sp.sub(argc + 2)
    } else {
        &raw mut *undef as *const Value
    };
    let mut r = i.call_jit_cached(chunk, c, &*sp.sub(argc + 1), this_slot, args_ptr, argc);
    if r.is_none() {
        let callee = &*sp.sub(argc + 1);
        if let Value::Obj(o) = callee {
            if let Some(call) = i.local_native(o) {
                let native = match call {
                    crate::value::Callable::Native(nf) if !i.multi_realm() => nf as usize,
                    _ => CallIc::CHECKED_NATIVE,
                };
                chunk.cache_native(i, c, o, native);
                r = Some(i.call_local_native(call, this_slot, args_ptr, argc));
            }
        }
    }
    if r.is_none() {
        r = i.call_jit_fast(
            &*sp.sub(argc + 1),
            this_slot,
            args_ptr,
            argc,
            Some((&chunk.call_caches[c as usize], &chunk.call_pins)),
        );
    }
    if let Some(r) = r {
        *sp = args_ptr.sub(1);
        // Drop the callee/method slot. It is virtually always a function object with other
        // live references, so peel that case into a bare refcount decrement instead of the
        // outlined generic Value drop.
        match sp.read() {
            Value::Obj(o) => {
                if Rc::strong_count(&o) > 1 {
                    unsafe { Rc::decrement_strong_count(Rc::into_raw(o)) };
                } else {
                    drop(o);
                }
            }
            other => drop(other),
        }
        if with_this {
            *sp = sp.sub(1); // `this` was consumed by the callee
        }
        let v = r?;
        push!(v);
        return Ok(());
    }
    let args = std::slice::from_raw_parts(args_ptr, argc);
    let callee = (*sp.sub(argc + 1)).clone();
    let this = if with_this {
        (*sp.sub(argc + 2)).clone()
    } else {
        Value::Undefined
    };
    let v = i.call(callee, this, args)?;
    *sp = jit_consume(*sp, argc + 1 + with_this as usize);
    push!(v);
    Ok(())
}

/// Debug: `LUMEN_JIT_CALLSTAT=1` tallies, for every call that reaches the way-1 HIT helper,
/// which direct-call gate would have (or did) reject the shared-ctx fast path. Temporary
/// diagnostic mirroring `emit_direct_call`'s runtime checks in emission order.
pub(crate) fn jit_callstat_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("LUMEN_JIT_CALLSTAT").is_some()
            || std::env::var_os("LUMEN_JIT_NATIVESTAT").is_some()
    })
}

#[inline(always)]
unsafe fn jit_callstat(
    i: &crate::interpreter::Interp,
    ctx: &crate::jit::JitCtx,
    ic: &CallIc,
    argc: usize,
    with_this: bool,
    sp: *mut Value,
) {
    if !ctx.callstat_enabled {
        return;
    }
    struct Dump(crate::fasthash::FastMap<&'static str, u64>);
    impl Drop for Dump {
        fn drop(&mut self) {
            let mut v: Vec<_> = self.0.iter().collect();
            v.sort_by(|a, b| b.1.cmp(a.1));
            for (r, n) in v {
                eprintln!("[jit-callstat] {n:>12}  {r}");
            }
        }
    }
    thread_local! {
        static COUNTS: std::cell::RefCell<Dump> = std::cell::RefCell::new(Dump(Default::default()));
    }
    struct NativeDump(crate::fasthash::FastMap<(usize, usize, bool), (String, u64)>);
    impl Drop for NativeDump {
        fn drop(&mut self) {
            let mut v: Vec<_> = self.0.values().collect();
            v.sort_by_key(|entry| std::cmp::Reverse(entry.1));
            for (name, n) in v {
                eprintln!("[jit-nativestat] {n:>12}  {name}");
            }
        }
    }
    thread_local! {
        static NATIVES: std::cell::RefCell<NativeDump> =
            std::cell::RefCell::new(NativeDump(Default::default()));
    }
    static NATIVE_ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if ic.native != 0
        && *NATIVE_ON.get_or_init(|| std::env::var_os("LUMEN_JIT_NATIVESTAT").is_some())
    {
        NATIVES.with(|counts| {
            let mut counts = counts.borrow_mut();
            let target = if ic.native == CallIc::CHECKED_NATIVE {
                ic.callee
            } else {
                ic.native
            };
            let entry = counts
                .0
                .entry((target, argc, with_this))
                .or_insert_with(|| {
                    let name = match &*sp.sub(argc + 1) {
                        Value::Obj(o) => o
                            .borrow()
                            .props
                            .get("name")
                            .and_then(|p| match p.value() {
                                Value::Str(s) => Some(s.to_string()),
                                _ => None,
                            })
                            .unwrap_or_else(|| "<native>".to_string()),
                        _ => "<native>".to_string(),
                    };
                    (format!("{name} argc={argc} this={with_this}"), 0)
                });
            entry.1 += 1;
        });
    }
    let reason: &'static str = 'r: {
        if ic.native != 0 {
            break 'r "native entry";
        }
        if ic.direct & CALL_IC_NEEDS_ENV != 0 {
            break 'r "env entry";
        }
        if argc > 64 {
            break 'r "emit: argc > 64";
        }
        if ic.direct & 1 == 0 {
            break 'r "gate: rest parameter";
        }
        if ic.direct & 8 == 0 {
            break 'r "gate: frame > FRAME_BUF";
        }
        if !(*ic.chunk_raw).inline_attempted.get() {
            break 'r "gate: recompile not settled";
        }
        if ic.direct & 2 != 0 && ctx.global_body.is_null() {
            break 'r "gate: needs_global, no live global_body";
        }
        if ic.n_params as usize != argc {
            break 'r "gate: argc != n_params";
        }
        if ic.uses_this && !ic.strict {
            if !with_this {
                break 'r "gate: sloppy this-user, no receiver";
            }
            let tag = *(sp.sub(argc + 2) as *const u8);
            if tag != 8 {
                break 'r "gate: sloppy this-user, non-object receiver";
            }
        }
        if let Value::Obj(o) = &*sp.sub(argc + 1) {
            if Rc::strong_count(o) <= 1 {
                break 'r "gate: callee refcount <= 1";
            }
        }
        if i.depth >= crate::interpreter::MAX_EVAL_DEPTH {
            break 'r "gate: depth";
        }
        if (i.gc_tick + 1) & crate::interpreter::GC_CALL_POLL_MASK == 0 {
            break 'r "gate: gc tick due";
        }
        if i.fn_frames.len() == i.fn_frames.capacity() {
            break 'r "gate: fn_frames at capacity";
        }
        if i.frame_pool.is_empty() {
            break 'r "gate: frame pool empty";
        }
        break 'r "all gates pass (direct not emitted at site?)";
    };
    let _ = COUNTS.try_with(|c| *c.borrow_mut().0.entry(reason).or_insert(0) += 1);
}

/// Debug: `LUMEN_JIT_OPSTAT=1` tallies which ops still reach a helper (the JIT's slow path) and
/// prints the top offenders at process exit. Always-inlined so the disabled case is a single
/// predictable branch inside the helper.
pub(crate) fn jit_opstat_enabled() -> bool {
    static OPSTAT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OPSTAT.get_or_init(|| std::env::var_os("LUMEN_JIT_OPSTAT").is_some())
}

#[inline(always)]
unsafe fn jit_opstat(ctx: &mut crate::jit::JitCtx, pc: u32) {
    (*ctx.chunk).record_jit_inline_location(ctx, pc as usize);
    {
        if ctx.opstat_enabled {
            struct OpstatDump(crate::fasthash::FastMap<String, u64>);
            impl Drop for OpstatDump {
                fn drop(&mut self) {
                    let mut v: Vec<_> = self.0.iter().collect();
                    v.sort_by(|a, b| b.1.cmp(a.1));
                    for (op, n) in v.iter().take(24) {
                        eprintln!("[jit-opstat] {n:>12}  {op}");
                    }
                }
            }
            thread_local! {
                static COUNTS: std::cell::RefCell<OpstatDump> =
                    std::cell::RefCell::new(OpstatDump(Default::default()));
            }
            let chunk = &*ctx.chunk;
            let op = format!("{:?}", chunk.ops[pc as usize]);
            // Collapse operand differences so sites aggregate by opcode; `=2` adds the function
            // (identified by its leading slot names) and pc for pinpointing bail sites.
            let mut name = op.split(['(', ' ']).next().unwrap_or(&op).to_string();
            if std::env::var("LUMEN_JIT_OPSTAT").as_deref() == Ok("2") {
                let params: Vec<&str> = chunk.slot_names.iter().take(3).map(|s| &**s).collect();
                name = format!("{name} @ fn({}) pc{}", params.join(","), pc);
            }
            let _ = COUNTS.try_with(|c| *c.borrow_mut().0.entry(name).or_insert(0) += 1);
        }
    }
}

unsafe fn jit_exec_inner(
    ctx: &mut crate::jit::JitCtx,
    pc: u32,
    sp: &mut *mut Value,
) -> Result<(), Abrupt> {
    let i = &mut *ctx.interp;
    let chunk = &*ctx.chunk;
    // The activation env, reconstructed from the swapped `env_raw` (NOT a dedicated handle
    // pointer: the direct-call sequence swaps env_raw per activation, so this is the only
    // field that's correct for a shared-ctx callee — a separate `env_ref` silently resolved
    // free names in the CALLER's scope). The aliased handle outlives the run: `run` holds a
    // local, `run_moved`'s caller keeps one alive, and a direct call pins the callee object
    // (whose `Callable::User` owns the env) on the caller's operand stack until after finish.
    let env_h = std::mem::ManuallyDrop::new(unsafe {
        Rc::from_raw(ctx.env_raw as *const std::cell::RefCell<crate::interpreter::Scope>)
    });
    let env: &Env = &env_h;
    let slots = std::slice::from_raw_parts_mut(ctx.slots, ctx.n_slots);
    macro_rules! pop {
        () => {{
            *sp = sp.sub(1);
            sp.read()
        }};
    }
    macro_rules! push {
        ($v:expr) => {{
            sp.write($v);
            *sp = sp.add(1);
        }};
    }
    match chunk.ops[pc as usize] {
        Op::Const(k) => push!(chunk.consts[k as usize].clone()),
        Op::Undef => push!(Value::Undefined),
        Op::Dup => {
            let t = (*sp.sub(1)).clone();
            push!(t);
        }
        Op::Pop => {
            pop!();
        }
        Op::Dup2 => {
            let a = (*sp.sub(2)).clone();
            let b = (*sp.sub(1)).clone();
            push!(a);
            push!(b);
        }
        Op::LoadLocal(s) => {
            let v = slots[s as usize].clone();
            if matches!(v, Value::Empty) {
                return Err(i.throw(
                    "ReferenceError",
                    format!(
                        "cannot access '{}' before initialization",
                        chunk.slot_names[s as usize]
                    ),
                ));
            }
            push!(v);
        }
        Op::StoreLocal(s) => slots[s as usize] = pop!(),
        Op::UpdateLocal(s, kind) => {
            let idx = s as usize;
            if matches!(slots[idx], Value::Empty) {
                return Err(i.throw(
                    "ReferenceError",
                    format!(
                        "cannot access '{}' before initialization",
                        chunk.slot_names[idx]
                    ),
                ));
            }
            let old = slots[idx].clone();
            if let Some(v) = step_value(i, kind, old, |_, v| {
                slots[idx] = v;
                Ok(())
            })? {
                push!(v);
            }
        }
        Op::Tdz(s) => slots[s as usize] = Value::Empty,
        Op::LoadCap(n) => {
            push!(chunk.load_cap_ic(i, env, n)?);
        }
        Op::StoreCap(n) => {
            let v = pop!();
            chunk.store_cap_ic(i, env, n, v, false)?;
        }
        Op::StoreCapInit(n) => {
            let v = pop!();
            chunk.store_cap_ic(i, env, n, v, true)?;
        }
        Op::UpdateCap(n, kind) => {
            let name = &chunk.names[n as usize];
            let old = {
                let b = env.borrow();
                let bd = b.vars.get(name).expect("captured binding missing");
                if !bd.initialized {
                    let msg = format!("cannot access '{name}' before initialization");
                    drop(b);
                    return Err(i.throw("ReferenceError", msg));
                }
                bd.value.clone()
            };
            if let Some(v) = step_value(i, kind, old, |_, v| {
                if let Some(bd) = env.borrow_mut().vars.get_mut(name) {
                    bd.value = v;
                }
                Ok(())
            })? {
                push!(v);
            }
        }
        Op::UpdateName(n, kind) => {
            let name = &chunk.names[n as usize];
            let old = i.get_var(name, env)?;
            if let Some(v) = step_value(i, kind, old, |i, v| i.assign_free_name(name, v, env))? {
                push!(v);
            }
        }
        Op::UpdateNameCached(n, c, kind) => {
            let name = &chunk.names[n as usize];
            let old = chunk.load_name_ic(i, env, n, c)?;
            if let Some(v) = step_value(i, kind, old, |i, v| i.assign_free_name(name, v, env))? {
                push!(v);
            }
        }
        Op::MakeLoopClosure(fidx, name_n, slot) => {
            let v = chunk.make_loop_closure(i, env, slots, fidx, name_n, slot);
            push!(v);
        }
        Op::MakeClosure(fidx, name_n) => {
            let v = i.make_named_function(
                chunk.funcs[fidx as usize].clone(),
                env.clone(),
                chunk.consts.get(name_n as usize),
            );
            push!(v);
        }
        Op::LoadClosureName(n, _, slot, call) => {
            let (value, receiver) =
                inline_closure::read_name(i, &slots[slot as usize], &chunk.names[n as usize])?;
            if call {
                push!(receiver.unwrap_or(Value::Undefined));
            }
            push!(value);
        }
        Op::LoadName(n, c) => {
            let v = chunk.load_name_ic(i, env, n, c)?;
            push!(v);
        }
        Op::StoreName(n) => {
            let v = pop!();
            i.assign_free_name(&chunk.names[n as usize], v, env)?;
        }
        Op::StoreNameCached(n, c) => {
            let v = pop!();
            chunk.store_name_ic(i, env, n, c, v)?;
        }
        Op::LoadThis => push!((*ctx.this_raw).clone()),
        Op::LoadCallee => push!(Value::Obj(i.fn_frames.last().unwrap().callee())),
        Op::LoadLexicalThis => push!(i.lexical_this(env)?),
        Op::GetProp(n, c) => {
            let obj = pop!();
            let v = i.get_prop_ic(&obj, &chunk.names[n as usize], &chunk.caches[c as usize])?;
            push!(v);
        }
        Op::GetPropThis(n, c) => {
            let this = (*ctx.this_raw).clone();
            let v = i.get_prop_ic(&this, &chunk.names[n as usize], &chunk.caches[c as usize])?;
            push!(v);
        }
        Op::GetPropLocal(s, n, c) => {
            let obj = slots[s as usize].clone();
            if matches!(obj, Value::Empty) {
                return Err(i.throw(
                    "ReferenceError",
                    format!(
                        "cannot access '{}' before initialization",
                        chunk.slot_names[s as usize]
                    ),
                ));
            }
            let v = i.get_prop_ic(&obj, &chunk.names[n as usize], &chunk.caches[c as usize])?;
            push!(v);
        }
        Op::SetProp(n, c) => {
            let v = pop!();
            let obj = pop!();
            i.set_prop_ic(
                &obj,
                &chunk.names[n as usize],
                v.clone(),
                &chunk.caches[c as usize],
            )?;
            push!(v);
        }
        Op::SetPropDrop(n, c) => {
            let v = pop!();
            let obj = pop!();
            i.set_prop_ic(&obj, &chunk.names[n as usize], v, &chunk.caches[c as usize])?;
        }
        Op::SetPropThisDrop(n, c) => {
            let v = pop!();
            let this = (*ctx.this_raw).clone();
            i.set_prop_ic(
                &this,
                &chunk.names[n as usize],
                v,
                &chunk.caches[c as usize],
            )?;
        }
        Op::SetPropLocalDrop(s, n, c) => {
            let v = pop!();
            let obj = slots[s as usize].clone();
            if matches!(obj, Value::Empty) {
                return Err(i.throw(
                    "ReferenceError",
                    format!(
                        "cannot access '{}' before initialization",
                        chunk.slot_names[s as usize]
                    ),
                ));
            }
            i.set_prop_ic(&obj, &chunk.names[n as usize], v, &chunk.caches[c as usize])?;
        }
        Op::DestructureGuard => {
            if matches!(&*sp.sub(1), Value::Undefined | Value::Null) {
                return Err(i.throw("TypeError", "cannot destructure null or undefined"));
            }
        }
        Op::AssignPair(a, b) => {
            let right = pop!();
            let left = pop!();
            array_destructure::assign_pair(i, chunk, slots, [a, b], [left, right])?;
        }
        Op::ObjectRest(index) => {
            let source = pop!();
            let rest = i.copy_data_properties(&source, &chunk.rest_exclusions[index as usize])?;
            push!(Value::Obj(rest));
        }
        Op::DestructureArr(n) => {
            let v = pop!();
            if array_destructure::try_dense_into(i, &v, n, |value| push!(value)).is_none() {
                let (it, nx) = i.get_iterator(&v)?;
                let mut done = false;
                for _ in 0..n {
                    if !done {
                        match i.iterator_step(&it, &nx)? {
                            Some(x) => {
                                push!(x);
                                continue;
                            }
                            None => done = true,
                        }
                    }
                    push!(Value::Undefined);
                }
                if !done {
                    i.iterator_close_normal(&it)?;
                }
            }
        }
        Op::GetPrivate(n) => {
            let obj = pop!();
            let v = i.get_private(&obj, &chunk.names[n as usize], env)?;
            push!(v);
        }
        Op::GetPrivateMethod(n) => {
            let obj = pop!();
            let v = i.get_private(&obj, &chunk.names[n as usize], env)?;
            push!(obj);
            push!(v);
        }
        Op::SetPrivate(n) => {
            let v = pop!();
            let obj = pop!();
            i.set_private(&obj, &chunk.names[n as usize], v.clone(), env)?;
            push!(v);
        }
        Op::UpdatePrivate(n, kind) => {
            let obj = pop!();
            let name = &chunk.names[n as usize];
            let old = i.get_private(&obj, name, env)?;
            if let Some(v) = step_value(i, kind, old, |i, v| i.set_private(&obj, name, v, env))? {
                push!(v);
            }
        }
        Op::DeleteProp(n, strict) => {
            let base = pop!();
            let prop = &chunk.names[n as usize];
            if matches!(base, Value::Undefined | Value::Null) {
                return Err(i.throw(
                    "TypeError",
                    format!("cannot delete property '{prop}' of null or undefined"),
                ));
            }
            let v = i.delete_prop_with(&base, prop, strict)?;
            push!(v);
        }
        Op::DeleteElem(strict) => {
            let idx = pop!();
            let base = pop!();
            if matches!(base, Value::Undefined | Value::Null) {
                return Err(i.delete_nullish_elem_error(&idx));
            }
            let key = i.to_property_key(&idx)?;
            let v = i.delete_prop_with(&base, &key, strict)?;
            push!(v);
        }
        Op::CallSpread(argc) | Op::CallSpreadThis(argc) => {
            let spread = pop!();
            let mut plain: Vec<Value> = (1..argc).map(|_| pop!()).collect();
            plain.reverse();
            let callee = pop!();
            let this = if matches!(chunk.ops[pc as usize], Op::CallSpreadThis(_)) {
                pop!()
            } else {
                Value::Undefined
            };
            let mut args = plain;
            if let Some(dense) = call_spread::try_dense(i, &spread)? {
                args.extend(dense);
            } else {
                let (it, nx) = i.get_iterator(&spread)?;
                while let Some(x) = i.iterator_step(&it, &nx)? {
                    args.push(x);
                }
            }
            let v = i.call(callee, this, &args)?;
            push!(v);
        }
        Op::AppendProp(n, c) => {
            let v = pop!();
            let lval = pop!();
            let obj = pop!();
            let name = &chunk.names[n as usize];
            let lval = if let (Value::Str(x), Value::Obj(o)) = (&v, &obj) {
                match i.append_prop_fast(o, name, lval, x) {
                    Ok(()) => return Ok(()),
                    Err(l) => l,
                }
            } else {
                lval
            };
            let r = i.binary("+", lval, v)?;
            i.set_prop_ic(&obj, name, r, &chunk.caches[c as usize])?;
        }
        Op::GetElem => {
            let key = pop!();
            let obj = pop!();
            let v = get_element(i, &obj, &key)?;
            push!(v);
        }
        Op::SetElem => {
            let v = pop!();
            let key = pop!();
            let obj = pop!();
            if let (Value::Obj(o), Value::Num(n)) = (&obj, &key) {
                let ret = v.clone();
                match i.fast_set_elem(o, *n, v) {
                    Ok(()) => {
                        push!(ret);
                        return Ok(());
                    }
                    Err(back) => {
                        let k = i.to_property_key(&key)?;
                        i.set_member(&obj, &k, back)?;
                        push!(ret);
                        return Ok(());
                    }
                }
            }
            set_element_key(i, &obj, &key, v.clone())?;
            push!(v);
        }
        Op::SetElemDrop => {
            let v = pop!();
            let key = pop!();
            let obj = pop!();
            if let (Value::Obj(o), Value::Num(n)) = (&obj, &key) {
                match i.fast_set_elem(o, *n, v) {
                    Ok(()) => return Ok(()),
                    Err(back) => {
                        let k = i.to_property_key(&key)?;
                        i.set_member(&obj, &k, back)?;
                        return Ok(());
                    }
                }
            }
            set_element_key(i, &obj, &key, v)?;
        }
        Op::GetElemLocal(s) => {
            let key = pop!();
            let obj = &slots[s as usize];
            let v = get_element(i, obj, &key)?;
            push!(v);
        }
        Op::SetElemLocal(s) | Op::SetElemLocalDrop(s) => {
            let keep = matches!(chunk.ops[pc as usize], Op::SetElemLocal(_));
            let v = pop!();
            let key = pop!();
            if keep {
                push!(v.clone());
            }
            if let (Value::Obj(o), Value::Num(n)) = (&slots[s as usize], &key) {
                match i.fast_set_elem(o, *n, v) {
                    Ok(()) => return Ok(()),
                    Err(back) => {
                        let obj = slots[s as usize].clone();
                        let k = i.to_property_key(&key)?;
                        i.set_member(&obj, &k, back)?;
                        return Ok(());
                    }
                }
            }
            let obj = slots[s as usize].clone();
            set_element_key(i, &obj, &key, v)?;
        }
        Op::UpdateProp(n, c, kind) => {
            let obj = pop!();
            let name = &chunk.names[n as usize];
            let cache = &chunk.caches[c as usize];
            let old = i.get_prop_ic(&obj, name, cache)?;
            if let Some(v) = step_value(i, kind, old, |i, v| i.set_prop_ic(&obj, name, v, cache))? {
                push!(v);
            }
        }
        Op::UpdateElem(kind) => {
            let key = pop!();
            let obj = pop!();
            if let (Value::Obj(o), Value::Num(nk)) = (&obj, &key) {
                if let Some(Value::Num(old)) = i.fast_get_elem(o, *nk) {
                    let new = match kind {
                        UpdKind::PreInc | UpdKind::PostInc | UpdKind::IncDiscard => old + 1.0,
                        UpdKind::PreDec | UpdKind::PostDec | UpdKind::DecDiscard => old - 1.0,
                    };
                    if i.fast_set_elem(o, *nk, Value::Num(new)).is_ok() {
                        match kind {
                            UpdKind::PreInc | UpdKind::PreDec => push!(Value::Num(new)),
                            UpdKind::PostInc | UpdKind::PostDec => push!(Value::Num(old)),
                            UpdKind::IncDiscard | UpdKind::DecDiscard => {}
                        }
                        return Ok(());
                    }
                }
            }
            if matches!(obj, Value::Undefined | Value::Null) {
                return Err(i.throw("TypeError", "cannot read property of null or undefined"));
            }
            let k = i.to_property_key(&key)?;
            let old = i.get_member(&obj, &k)?;
            if let Some(v) = step_value(i, kind, old, |i, v| i.set_member(&obj, &k, v))? {
                push!(v);
            }
        }
        Op::ToPropKey => match &*sp.sub(1) {
            Value::Num(_) | Value::Str(_) => {}
            _ => {
                let key = pop!();
                if matches!(&*sp.sub(1), Value::Undefined | Value::Null) {
                    return Err(i.throw("TypeError", "cannot access property of null or undefined"));
                }
                let k = i.to_property_key(&key)?;
                push!(Value::str(k));
            }
        },
        Op::ToPropKeyLocal(s) => match &*sp.sub(1) {
            Value::Num(_) | Value::Str(_) => {}
            _ => {
                let key = pop!();
                if matches!(slots[s as usize], Value::Undefined | Value::Null) {
                    return Err(i.throw("TypeError", "cannot access property of null or undefined"));
                }
                let k = i.to_property_key(&key)?;
                push!(Value::str(k));
            }
        },
        Op::GetMethod(n, c) => {
            let obj = pop!();
            let m = i.get_prop_ic(&obj, &chunk.names[n as usize], &chunk.caches[c as usize])?;
            push!(obj);
            push!(m);
        }
        Op::GetMethodElem => {
            let key = pop!();
            let obj = pop!();
            let v = get_element(i, &obj, &key)?;
            push!(obj);
            push!(v);
        }
        Op::Add => jit_bin_num(i, sp, "+", |a, b| a + b)?,
        Op::Sub => jit_bin_num(i, sp, "-", |a, b| a - b)?,
        Op::Mul => jit_bin_num(i, sp, "*", |a, b| a * b)?,
        Op::Div => jit_bin_num(i, sp, "/", |a, b| a / b)?,
        Op::Mod => jit_bin_num(i, sp, "%", crate::eval::js_mod)?,
        Op::BitAnd => jit_bin_i32(i, sp, "&", |a, b| a & b)?,
        Op::BitOr => jit_bin_i32(i, sp, "|", |a, b| a | b)?,
        Op::BitXor => jit_bin_i32(i, sp, "^", |a, b| a ^ b)?,
        Op::Shl => jit_bin_i32(i, sp, "<<", |a, b| a.wrapping_shl(b as u32 & 31))?,
        Op::Shr => jit_bin_i32(i, sp, ">>", |a, b| a >> (b as u32 & 31))?,
        Op::UShr => {
            let b = pop!();
            let a = pop!();
            if let (Value::Num(x), Value::Num(y)) = (&a, &b) {
                let r =
                    (crate::eval::to_int32(*x) as u32) >> (crate::eval::to_int32(*y) as u32 & 31);
                push!(Value::Num(r as f64));
            } else {
                let v = i.binary(">>>", a, b)?;
                push!(v);
            }
        }
        Op::Lt => jit_bin_cmp(i, sp, "<", |a, b| a < b)?,
        Op::Gt => jit_bin_cmp(i, sp, ">", |a, b| a > b)?,
        Op::Le => jit_bin_cmp(i, sp, "<=", |a, b| a <= b)?,
        Op::Ge => jit_bin_cmp(i, sp, ">=", |a, b| a >= b)?,
        Op::EqEq => jit_bin_cmp(i, sp, "==", |a, b| a == b)?,
        Op::NotEq => jit_bin_cmp(i, sp, "!=", |a, b| a != b)?,
        Op::StrictEq => jit_bin_cmp(i, sp, "===", |a, b| a == b)?,
        Op::StrictNotEq => jit_bin_cmp(i, sp, "!==", |a, b| a != b)?,
        Op::InstanceOf(c) => {
            let b = pop!();
            let a = pop!();
            let v = i.instanceof_ic(&a, &b, &chunk.caches[c as usize])?;
            push!(v);
        }
        Op::GenBin(n) => {
            let b = pop!();
            let a = pop!();
            let v = i.binary(&chunk.names[n as usize], a, b)?;
            push!(v);
        }
        Op::Neg => {
            let a = pop!();
            match a {
                Value::Num(n) => push!(Value::Num(-n)),
                Value::BigInt(n) => push!(Value::BigInt(n.into_neg())),
                other => {
                    let v = i.eval_unary_vm("-", other)?;
                    push!(v);
                }
            }
        }
        Op::Plus => {
            let a = pop!();
            match a {
                Value::Num(n) => push!(Value::Num(n)),
                other => {
                    let v = i.eval_unary_vm("+", other)?;
                    push!(v);
                }
            }
        }
        Op::Not => {
            let a = pop!();
            let b = !i.to_boolean(&a);
            push!(Value::Bool(b));
        }
        Op::BitNot => {
            let a = pop!();
            match a {
                Value::Num(n) => push!(Value::Num(!crate::eval::to_int32(n) as f64)),
                other => {
                    let v = i.eval_unary_vm("~", other)?;
                    push!(v);
                }
            }
        }
        Op::Typeof => {
            let a = pop!();
            let v = i.eval_unary_vm("typeof", a)?;
            push!(v);
        }
        Op::TypeofName(n) => {
            push!(i.typeof_name_vm(&chunk.names[n as usize], env)?);
        }
        Op::Void => {
            pop!();
            push!(Value::Undefined);
        }
        Op::Call(argc, c) => {
            let argc = argc as usize;
            let args_ptr = sp.sub(argc);
            // JIT→JIT fast call: on Some the arguments and the `this` slot were MOVED into the
            // callee — rewind the stack past them without dropping, then drop only the callee
            // slot. The `this` here is a local Undefined in a ManuallyDrop: the callee owns it on
            // Some (no double drop), and leaking it on None is a no-op (no payload).
            // The per-site callee cache short-circuits the dispatch guards on an identity hit;
            // a miss falls into `call_jit_fast`, which refills it.
            let mut undef = std::mem::ManuallyDrop::new(Value::Undefined);
            let mut r = i.call_jit_cached(
                chunk,
                c,
                &*sp.sub(argc + 1),
                &raw mut *undef as *const Value,
                args_ptr,
                argc,
            );
            if r.is_none() {
                r = i.call_jit_fast(
                    &*sp.sub(argc + 1),
                    &raw mut *undef as *const Value,
                    args_ptr,
                    argc,
                    Some((&chunk.call_caches[c as usize], &chunk.call_pins)),
                );
            }
            if let Some(r) = r {
                *sp = args_ptr.sub(1);
                std::ptr::drop_in_place(*sp); // the callee
                let v = r?;
                push!(v);
                return Ok(());
            }
            let args = std::slice::from_raw_parts(args_ptr, argc);
            let callee = (*sp.sub(argc + 1)).clone();
            let v = i.call(callee, Value::Undefined, args)?;
            *sp = jit_consume(*sp, argc + 1);
            push!(v);
        }
        Op::LoadNameForCall(n, c) => {
            // A depth-0 cache hit/fill can't have come through a `with` object (see the VM arm).
            if let Some(v) = chunk
                .name_ic_hit(i, env, c)
                .or_else(|| chunk.name_ic_fill(i, env, n, c))
            {
                push!(Value::Undefined);
                push!(v);
            } else {
                let (callee, with_this) = i.get_var_with(&chunk.names[n as usize], env)?;
                push!(with_this.unwrap_or(Value::Undefined));
                push!(callee);
            }
        }
        Op::CallWithThis(argc, c) => {
            let argc = argc as usize;
            let args_ptr = sp.sub(argc);
            let mut r = i.call_jit_cached(
                chunk,
                c,
                &*sp.sub(argc + 1),
                sp.sub(argc + 2),
                args_ptr,
                argc,
            );
            if r.is_none() {
                r = i.call_jit_fast(
                    &*sp.sub(argc + 1),
                    sp.sub(argc + 2),
                    args_ptr,
                    argc,
                    Some((&chunk.call_caches[c as usize], &chunk.call_pins)),
                );
            }
            if let Some(r) = r {
                *sp = args_ptr.sub(1);
                std::ptr::drop_in_place(*sp); // the method
                *sp = sp.sub(1); // `this` was consumed by the callee
                let v = r?;
                push!(v);
                return Ok(());
            }
            let args = std::slice::from_raw_parts(args_ptr, argc);
            let m = (*sp.sub(argc + 1)).clone();
            let this = (*sp.sub(argc + 2)).clone();
            let v = i.call(m, this, args)?;
            *sp = jit_consume(*sp, argc + 2);
            push!(v);
        }
        Op::New(argc, cache) => {
            unsafe { jit_new_inner(i, None, Some((chunk, cache)), argc as usize, sp) }?;
        }
        Op::MakeRegExp(body, flags) => {
            push!(chunk.make_regexp_literal(i, pc as usize, body, flags)?);
        }
        Op::MakeConstArray(t) => {
            push!(chunk.const_array(i, t));
        }
        Op::MakeArray(n) => {
            let n = n as usize;
            let mut items = Vec::with_capacity(n);
            let base = sp.sub(n);
            for k in 0..n {
                items.push(base.add(k).read());
            }
            *sp = base;
            push!(i.make_array(items));
        }
        Op::ArrayLiteralItems(count) => {
            let count = count as usize;
            let base = sp.sub(count);
            let mut values = Vec::with_capacity(count);
            for k in 0..count {
                values.push(base.add(k).read());
            }
            *sp = base;
            let array = pop!();
            push!(array_literal::append_items(array, values));
        }
        Op::ArrayLiteralAppend(spread) => {
            let value = pop!();
            let array = pop!();
            push!(array_literal::append(i, array, value, spread)?);
        }
        Op::MakeObject(start, count, tidx) => {
            let count = count as usize;
            let mut values = Vec::with_capacity(count);
            let base = sp.sub(count);
            for k in 0..count {
                values.push(base.add(k).read());
            }
            *sp = base;
            let keys = &chunk.names[start as usize..start as usize + count];
            let v = if tidx != u32::MAX {
                i.make_plain_object_templated(&chunk.obj_maps[tidx as usize], keys, values)
            } else {
                i.make_plain_object_vm(keys, values)
            };
            push!(v);
        }
        Op::SpreadLiteral => {
            let source = pop!();
            let target = pop!();
            let Value::Obj(ref obj) = target else {
                unreachable!()
            };
            i.copy_data_properties_into(obj, &source, &[])?;
            push!(target);
        }
        Op::DefineLiteralMethod(index, kind) => {
            let key = pop!();
            let object = pop!();
            i.define_literal_method(object, key, &chunk.funcs[index as usize], kind, env)?;
        }
        Op::DefineLiteralData(infer_name) => {
            let value = pop!();
            let key = pop!();
            let object = pop!();
            i.define_literal_data(object, key, value, infer_name)?;
        }
        Op::ToStr => {
            let v = pop!();
            let s = i.to_string(&v)?;
            push!(Value::Str(s));
        }
        Op::ForInKeys => {
            let base = pop!();
            let keys = i.for_in_keys(&base)?;
            push!(i.make_array(keys));
        }
        Op::ForInStepL(base, keys, cursor) => {
            let value = for_in::step(i, slots, base, keys, cursor)?;
            let more = value.is_some();
            push!(value.unwrap_or(Value::Undefined));
            push!(Value::Bool(more));
        }
        Op::GetIter => {
            let v = pop!();
            let (it, nx) = array_iterator_step::start(chunk, i, v)?;
            push!(it);
            push!(nx);
        }
        Op::IterStepL(is, ns) => {
            // The pure fast path borrows rooted slots; only fallback crosses a callback.
            let stepped = match array_iterator_step::step(i, slots, is, ns) {
                Some(value) => value,
                None => {
                    let it = slots[is as usize].clone();
                    let nx = slots[ns as usize].clone();
                    iterator_entry::fallback(chunk, pc as usize, i, it, nx)?
                }
            };
            match stepped {
                Some(v) => {
                    push!(v);
                    push!(Value::Bool(true));
                }
                None => {
                    push!(Value::Undefined);
                    push!(Value::Bool(false));
                }
            }
        }
        Op::IterCloseL(s) => {
            let it = array_iterator_step::for_close(i, slots, s);
            i.iterator_close_normal(&it)?;
        }
        Op::IterAbortL(s) => {
            let exc = pop!();
            let it = array_iterator_step::for_close(i, slots, s);
            i.iterator_close(&it);
            return Err(Abrupt::Throw(exc));
        }
        Op::Throw => {
            let v = pop!();
            i.reset_primitive_trace(&v);
            return Err(Abrupt::Throw(v));
        }
        Op::ResetSlots(start, count) => {
            for k in start as usize..start as usize + count as usize {
                slots[k] = Value::Undefined;
            }
        }
        Op::Jump(_)
        | Op::JumpIfFalse(_)
        | Op::JumpIfFalsePeek(_)
        | Op::JumpIfTruePeek(_)
        | Op::JumpIfNotNullishPeek(_)
        | Op::InlineGuard(..)
        | Op::Return
        | Op::ReturnUndef
        | Op::Await
        | Op::Yield
        | Op::YieldDelegate
        | Op::PushHandler(_)
        | Op::PopHandler => unreachable!("control-flow op reached jit_exec"),
    }
    Ok(())
}

/// Drop `n` consumed operands below `sp` (post-call cleanup) and return the new top.
unsafe fn jit_consume(sp: *mut Value, n: usize) -> *mut Value {
    let base = sp.sub(n);
    for k in 0..n {
        // Tag peek: trivially-copyable tags (repr(u8) discriminants 0..=4) skip the outlined
        // drop — operands are overwhelmingly numbers.
        let p = base.add(k);
        if *(p as *const u8) >= 5 {
            std::ptr::drop_in_place(p);
        }
    }
    base
}

unsafe fn jit_bin_num(
    i: &mut Interp,
    sp: &mut *mut Value,
    op: &'static str,
    f: impl Fn(f64, f64) -> f64,
) -> Result<(), Abrupt> {
    *sp = sp.sub(1);
    let b = sp.read();
    *sp = sp.sub(1);
    let a = sp.read();
    let v = if op == "+" {
        match (a, b) {
            (Value::Str(left), Value::Str(right)) => concat_string_values(i, left, right)?,
            (a, b) => i.binary(op, a, b)?,
        }
    } else if let (Value::Num(x), Value::Num(y)) = (&a, &b) {
        Value::Num(f(*x, *y))
    } else {
        i.binary(op, a, b)?
    };
    sp.write(v);
    *sp = sp.add(1);
    Ok(())
}

/// Number-only modulo entry used by the native templates. Keeping the exact ECMAScript
/// edge handling in `js_mod` means the generated path can avoid the generic opcode decoder
/// without duplicating its NaN, infinity, and signed-zero rules.
#[inline(never)]
pub(crate) extern "C" fn jit_mod_num(a: f64, b: f64) -> f64 {
    crate::eval::js_mod(a, b)
}

unsafe fn jit_bin_i32(
    i: &mut Interp,
    sp: &mut *mut Value,
    op: &'static str,
    f: impl Fn(i32, i32) -> i32,
) -> Result<(), Abrupt> {
    *sp = sp.sub(1);
    let b = sp.read();
    *sp = sp.sub(1);
    let a = sp.read();
    let v = if let (Value::Num(x), Value::Num(y)) = (&a, &b) {
        Value::Num(f(crate::eval::to_int32(*x), crate::eval::to_int32(*y)) as f64)
    } else {
        i.binary(op, a, b)?
    };
    sp.write(v);
    *sp = sp.add(1);
    Ok(())
}

unsafe fn jit_bin_cmp(
    i: &mut Interp,
    sp: &mut *mut Value,
    op: &'static str,
    f: impl Fn(f64, f64) -> bool,
) -> Result<(), Abrupt> {
    *sp = sp.sub(1);
    let b = sp.read();
    *sp = sp.sub(1);
    let a = sp.read();
    let v = if let (Value::Num(x), Value::Num(y)) = (&a, &b) {
        Value::Bool(f(*x, *y))
    } else {
        i.binary(op, a, b)?
    };
    sp.write(v);
    *sp = sp.add(1);
    Ok(())
}

/// Conditional-branch helper: evaluates the branch predicate per `mode` (see `jit::COND_*`),
/// returning the new sp and the flag. `to_boolean` cannot throw, so sp is never null here.
pub(crate) unsafe extern "C" fn jit_cond(
    ctx: *mut crate::jit::JitCtx,
    mode: u32,
    mut sp: *mut Value,
) -> crate::jit::SpFlag {
    let ctx = &mut *ctx;
    let i = &mut *ctx.interp;
    let flag = match mode {
        crate::jit::COND_POP_TRUTHY => {
            sp = sp.sub(1);
            let v = sp.read();
            i.to_boolean(&v) as u64
        }
        crate::jit::COND_PEEK_TRUTHY => i.to_boolean(&*sp.sub(1)) as u64,
        _ => !matches!(&*sp.sub(1), Value::Undefined | Value::Null) as u64,
    };
    crate::jit::SpFlag { sp, flag }
}

/// Return helper: mode 1 pops the return value into `ctx.ret`; mode 0 returns undefined.
pub(crate) unsafe extern "C" fn jit_return(
    ctx: *mut crate::jit::JitCtx,
    mode: u32,
    mut sp: *mut Value,
) -> *mut Value {
    let ctx = &mut *ctx;
    ctx.ret = if mode == 1 {
        sp = sp.sub(1);
        sp.read()
    } else {
        Value::Undefined
    };
    sp
}

pub(crate) unsafe extern "C" fn jit_push_handler(
    ctx: *mut crate::jit::JitCtx,
    catch_pc: u32,
    sp: *mut Value,
) -> *mut Value {
    let ctx = &mut *ctx;
    let depth = sp.offset_from(ctx.stack_base) as usize;
    ctx.handlers.push((catch_pc, depth));
    sp
}

pub(crate) unsafe extern "C" fn jit_pop_handler(
    ctx: *mut crate::jit::JitCtx,
    _imm: u32,
    sp: *mut Value,
) -> *mut Value {
    (*ctx).handlers.pop();
    sp
}

/// Called only at canonical bytecode boundaries. No slot expansion or stack mutation
/// is needed: on interruption the normal throw epilogue owns all live operands.
pub(crate) unsafe extern "C" fn jit_poll(
    ctx: *mut crate::jit::JitCtx,
    _pc: u32,
    sp: *mut Value,
) -> crate::jit::SpFlag {
    let ctx = &mut *ctx;
    let i = &mut *ctx.interp;
    #[cfg(test)]
    if let Some(control) = &i.execution_control {
        control.record_native_poll();
    }
    if let Err(error) = i.gc_check_amortized() {
        ctx.error = Some(error);
        return crate::jit::SpFlag { sp, flag: 1 };
    }
    crate::jit::SpFlag { sp, flag: 0 }
}

/// Record an uncatchable termination abrupt completion on `ctx` (from a JIT loop safepoint).
pub(crate) unsafe extern "C" fn jit_terminate(
    ctx: *mut crate::jit::JitCtx,
    _imm: u32,
    sp: *mut Value,
) -> *mut Value {
    (*ctx).error = Some(Abrupt::Terminate);
    sp
}

/// Throw routing: land on the innermost `try` handler (returning its code address and the
/// unwound sp with the exception pushed), or (0, sp) to leave the function throwing.
pub(crate) unsafe extern "C" fn jit_unwind(
    ctx: *mut crate::jit::JitCtx,
    _imm: u32,
    sp: *mut Value,
) -> crate::jit::SpFlag {
    let ctx = &mut *ctx;
    // Only thrown completions are catchable; anything else propagates out.
    if (*ctx.interp).execution_cancelled() || !matches!(ctx.error, Some(Abrupt::Throw(_))) {
        return crate::jit::SpFlag {
            sp: std::ptr::null_mut(),
            flag: sp as u64,
        };
    }
    if ctx.handlers.len() <= ctx.handler_floor {
        // No handler belongs to THIS activation (a shared-ctx direct call must not consume
        // its caller's regions — their depths are relative to a different stack base).
        return crate::jit::SpFlag {
            sp: std::ptr::null_mut(),
            flag: sp as u64,
        };
    }
    match ctx.handlers.pop() {
        None => crate::jit::SpFlag {
            sp: std::ptr::null_mut(),
            flag: sp as u64,
        },
        Some((catch_pc, depth)) => {
            let target = ctx.stack_base.add(depth);
            // Drop operands above the handler's depth.
            let mut p = target;
            while p < sp {
                std::ptr::drop_in_place(p);
                p = p.add(1);
            }
            // A region may start with an operand it then consumes: `for (const [a] of xs)` pushes
            // its handler over the yielded value and binds the pattern inside. Those slots hold
            // moved-out bits, which must not be dropped again below the exception.
            let mut p = sp;
            while p < target {
                p.write(Value::Undefined);
                p = p.add(1);
            }
            let Some(Abrupt::Throw(exc)) = ctx.error.take() else {
                unreachable!()
            };
            target.write(exc);
            // Only a caught exception needs the code and landing-pad table.
            // x64 direct calls already install the owning chunk in the context.
            #[cfg(target_arch = "x86_64")]
            let addr = {
                let code = (*ctx.chunk)
                    .jit
                    .get()
                    .and_then(Option::as_ref)
                    .expect("active JIT code");
                code.mem_ptr() as usize + *code.pc_offsets_ptr().add(catch_pc as usize) as usize
            };
            #[cfg(not(target_arch = "x86_64"))]
            let addr = ctx.code_base as usize + *ctx.pc_offsets.add(catch_pc as usize) as usize;
            crate::jit::SpFlag {
                sp: addr as *mut Value,
                flag: target.add(1) as u64,
            }
        }
    }
}

#[test]
fn generator_self_reference_compiles_to_scope_lookup() {
    let body = crate::parser::parse_script("(function* selfName() { yield selfName; });", false)
        .unwrap_or_else(|e| panic!("{}", e.message));
    let [Stmt::Expr(Expr::Func(func))] = body.as_slice() else {
        panic!("expected generator")
    };
    let chunk = compile_generator(func).expect("generator should compile");
    assert!(chunk.ops.iter().any(
        |op| matches!(op, Op::LoadName(n, _) if chunk.names[*n as usize].as_ref() == "selfName")
    ));
    assert!(!chunk.ops.iter().any(|op| matches!(op, Op::LoadCallee)));
}

#[cfg(test)]
mod jit_string_add_tests {
    use super::Tier;
    use crate::{Completion, Engine};

    fn eval_jit(source: &str) -> Completion {
        let mut engine = Engine::new();
        engine.set_tier(Tier::Jit);
        engine.eval(source, false).expect("test source parses")
    }

    #[test]
    fn append_rechecks_the_destination_after_rhs_evaluation() {
        let source = r#"
            globalThis.text=""; var snapshot, events=[];
            function extend(suffix) { text += suffix(); }
            function chunk() { return "ñ"; }
            for (var i=0;i<250;i++) extend(chunk);
            snapshot=text;
            extend(function(){text="replacement";return "!"});
            if (text!==snapshot+"!") throw "lost left value";
            for (var i=0;i<250;i++) extend(chunk);
            snapshot=text;
            extend(function() {
                Object.defineProperty(globalThis, "text", {
                    get(){return "different";},
                    set(v){events.push(v);}
                });
                return "?";
            });
            if (events.length!==1 || events[0]!==snapshot+"?") throw "setter";
            "ok"
        "#;
        assert!(matches!(eval_jit(source), Completion::Value(value) if value == "ok"));
    }

    #[test]
    fn append_preserves_unicode_and_optional_captures() {
        let source = r#"
            var audit = "", saved;
            function record(re, input) {
                var pair = re.exec(input);
                if (!pair) return;
                if (!saved) saved = pair;
                audit += pair[1].concat("/", pair[2], ";");
            }
            var rules = [/^(\w+):(\d+)$/, /^(.)(.*)$/u, /^(x)(y)?$/];
            for (var i = 0; i < 100; i++) {
                record(rules[0], "id:" + i);
                record(rules[1], "😄é");
                record(rules[2], "x");
                record(rules[0], "invalid");
            }
            if (saved.input !== "id:0" || saved[1] !== "id" || saved[2] !== "0") throw "captures";
            if (!audit.endsWith("id/99;😄/é;x/undefined;")) throw "audit";
            "ok"
        "#;
        assert!(matches!(eval_jit(source), Completion::Value(value) if value == "ok"));
    }

    #[test]
    #[cfg(lumen_jit)]
    fn global_append_reuses_unaliased_storage() {
        let mut engine = Engine::new();
        engine.set_tier(Tier::Jit);
        engine.set_tier_threshold(0);
        engine
            .eval("var text = ''; function append(s) { text += s; }", false)
            .unwrap();
        let mut previous = std::ptr::null();
        let mut reused = 0;
        for _ in 0..40 {
            engine.eval("append('abcdefgh');", false).unwrap();
            let global = engine.interp.global.borrow();
            let crate::value::Value::Str(s) = global.props.get("text").unwrap().value() else {
                panic!("expected a string");
            };
            if s.as_ptr() == previous {
                reused += 1;
            }
            previous = s.as_ptr();
        }
        assert!(reused > 10, "only reused the buffer {reused} times");
    }

    #[test]
    fn concat_converts_in_order_and_compares_utf16() {
        let source = r#"
            function combine(x, y) { return x.concat(y, -0, -2147483648, 2.5); }
            for (let i = 0; i < 100; i++) {
                let original = "abc" + i;
                if (combine(original, i) !== original + i + "0-21474836482.5") throw i;
                if (original !== "abc" + i) throw "alias";
            }
            let order = "";
            let a = { toString() { order += "a"; return "a"; } };
            let b = { toString() { order += "b"; throw 42; } };
            try { String.prototype.concat.call(a, b, a); } catch (e) { if (e !== 42) throw e; }
            if (order !== "ab") throw order;
            let face = "".concat("\ud83d", "\ude00");
            if (face !== "😀" || !(face < "\ue000") || !("az" < "b")) throw "order";
            "ok"
        "#;
        assert!(matches!(eval_jit(source), Completion::Value(value) if value == "ok"));
    }

    #[test]
    fn global_append_rechecks_aliases_and_descriptors() {
        let source = r#"
            globalThis.text = ""; var saved = [], seen = [], calls = 0;
            function append(x) { text += x; }
            function check(b) { if (!b) throw Error("bad append"); }
            for (var i=0;i<250;i++) {
                if (i%25===0) saved.push(text);
                append("abc");
            }
            for (var j=0;j<saved.length;j++) check(saved[j]==="abc".repeat(25*j));
            append(text);
            check(text==="abc".repeat(500));
            append("\ud83d");
            append("\udcbb");
            check(text.slice(-2)==="💻" && text.length===1502);
            var old=text;
            append({toString(){text="replaced";return "!"}});
            check(text===old+"!");
            try {append({valueOf(){throw 17}});throw Error("expected throw")} catch(e){check(e===17)}
            check(text===old+"!");
            Object.defineProperty(globalThis,"text",{configurable:true,get(){calls++;return "x"},set(v){seen.push(v)}});
            append("y");
            check(calls===1 && seen.join("")==="xy");
            Object.defineProperty(globalThis,"text",{configurable:true,value:"readonly",writable:false});
            append("z");
            check(text==="readonly");
            Object.defineProperty(globalThis,"text",{configurable:true,value:"",writable:true});
            for(var t=0;t<150;t++) append("b");
            check(text==="b".repeat(150));
            "ok"
        "#;
        assert!(matches!(eval_jit(source), Completion::Value(value) if value == "ok"));
    }

    #[test]
    fn string_add_keeps_observable_coercion_and_exceptions() {
        assert!(matches!(
            eval_jit(
                "let log=''; let l={valueOf(){log+='L';return 1}}; let r={valueOf(){log+='R';return 2}}; l+r+':'+log"
            ),
            Completion::Value(value) if value == "3:LR"
        ));
        assert!(matches!(
            eval_jit("Symbol('x')+'y'"),
            Completion::Throw { name, .. } if name == "TypeError"
        ));
        assert!(matches!(
            eval_jit("1n+2"),
            Completion::Throw { name, .. } if name == "TypeError"
        ));
    }

    #[test]
    fn string_add_does_not_bypass_getters_or_proxy_traps() {
        assert!(matches!(
            eval_jit(
                "let gets=0; let o={get value(){gets++;return 'a'}}; o.value+'b'+':'+gets"
            ),
            Completion::Value(value) if value == "ab:1"
        ));
        assert!(matches!(
            eval_jit(
                "let gets=0; let p=new Proxy({value:'a'},{get(t,k,r){gets++;return Reflect.get(t,k,r)}}); p.value+'b'+':'+gets"
            ),
            Completion::Value(value) if value == "ab:1"
        ));
    }
}

#[cfg(test)]
mod jit_modulo_tests {
    use super::Tier;
    use crate::{Completion, Engine};

    #[test]
    fn numeric_modulo_fast_path_preserves_ieee_edges_and_bailouts() {
        let mut engine = Engine::new();
        engine.set_tier(Tier::Jit);
        engine.set_tier_threshold(0);
        let source = r#"
            function rem(a,b){return a%b;}
            for(let i=0;i<64;i++)if(rem(100+i,7)!==(100+i)%7)throw 'warmup';
            if(!Object.is(rem(-0,3),-0))throw 'negative zero';
            if(!Object.is(rem(-5,Infinity),-5))throw 'infinite divisor';
            if(!Number.isNaN(rem(1,0))||!Number.isNaN(rem(Infinity,3))||!Number.isNaN(rem(NaN,3)))throw 'nan';
            let order='';
            const left={valueOf(){order+='L';return 11;}};
            const right={valueOf(){order+='R';return 4;}};
            if(rem(left,right)!==3||order!=='LR')throw 'coercion order';
            let mixed=false;
            try{rem(1n,2);}catch(e){mixed=e instanceof TypeError;}
            if(!mixed)throw 'bigint mixing';
            'passed'
        "#;
        assert!(matches!(
            engine.eval(source, false).expect("test source parses"),
            Completion::Value(value) if value == "passed"
        ));
    }
}
