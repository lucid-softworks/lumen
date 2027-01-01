//! Admission planning for guarded speculative user-call inlining.
pub(super) mod compiled;
mod diagnostics;
use super::{CallIc, Chunk, InlinePlanEntry, InlineWay, Op};
use crate::ast::Function;
use std::rc::Rc;

const INLINE_MAX_DEPTH: u32 = 3;
const INLINE_MAX_WAYS: usize = 4;

macro_rules! skip {
    ($log:expr,$idx:expr,$why:expr) => {{
        if $log {
            eprintln!("[tier] inline skip site {}: {}", $idx, $why);
        }
        continue;
    }};
}

/// Build the speculative-inline plan for a hot chunk: for each monomorphic, filled call site,
/// the callee qualifies when it is a plain same-strictness function whose compiled body is
/// small, needs no activation environment, permits guarded global/shared free-name reads, and hides no control-flow
/// the splice can't reproduce (handlers, closures). The plan keys are the sites' `CallIc`
/// indices, which equal the second compile's caller-level site ordinals (same AST, same
/// emission order).
pub(crate) fn plan_inlines(
    chunk: &Chunk,
    caller: &Function,
    global_env: &crate::interpreter::Env,
    caller_env: *const std::cell::RefCell<crate::interpreter::Scope>,
) -> crate::fasthash::FastMap<u32, InlinePlanEntry> {
    // Splicing ordinary calls over an active native region would discard
    // the guarded graph compiled for that site.
    #[cfg(lumen_jit)]
    if super::region::active(chunk) {
        return Default::default();
    }
    // Bound the *whole* optimized body rather than stopping after one arbitrary nesting level.
    // OO hot loops tend to be call chains (dispatcher -> virtual method -> small scheduler
    // helper); a depth-one cap leaves the most valuable dispatch intact.  The shared source-op
    // budget prevents four-way polymorphic sites from growing exponentially.  It is deliberately
    // conservative: an inline property op can expand to substantially more machine code than a
    // simple arithmetic op.
    const INLINE_SOURCE_OP_BUDGET: usize = 320;
    let pipeline = loop_pipeline(chunk);
    let limit = std::env::var("LUMEN_INLINE_BUDGET")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(if pipeline {
            1024
        } else if cfg!(lumen_x64)
            && chunk.ops.len() > INLINE_SOURCE_OP_BUDGET - 96
            && chunk
                .ops
                .iter()
                .any(|op| matches!(op, Op::SetElemLocal(_) | Op::SetElemLocalDrop(_)))
            && chunk.loop_calls(usize::MAX).next().is_some()
        {
            (chunk.ops.len() + 96).min(512)
        } else {
            INLINE_SOURCE_OP_BUDGET
        });
    let mut budget = limit.saturating_sub(chunk.ops.len());
    plan_inlines_at(
        chunk,
        caller,
        global_env,
        caller_env,
        0,
        &mut budget,
        pipeline,
    )
}

// Keep a short method pipeline in one frame if multiple hot callees
// contain indexed loops. This makes consecutive loops visible together
// without duplicating the whole pipeline at each of its callers.
fn loop_pipeline(chunk: &Chunk) -> bool {
    cfg!(lumen_jit)
        && chunk.ops.len() <= 48
        && chunk
            .call_caches
            .iter()
            .filter(|site| {
                let ways = filled(site);
                if ways.len() != 1 {
                    return false;
                }
                let Some(obj) = chunk
                    .call_pins
                    .borrow()
                    .get(&ways[0].1.callee)
                    .and_then(|w| w.upgrade())
                else {
                    return false;
                };
                let Ok(b) = obj.try_borrow() else {
                    return false;
                };
                let crate::value::Callable::User(user) = &b.call else {
                    return false;
                };
                let Some(Some(c)) = user.func.code.get() else {
                    return false;
                };
                c.ops
                    .iter()
                    .any(|op| matches!(op, Op::SetElemLocalDrop(_) | Op::SetElemLocal(_)))
                    && c.ops
                        .iter()
                        .enumerate()
                        .any(|(pc, op)| matches!(op, Op::Jump(k) if (*k as usize)<pc))
            })
            .take(2)
            .count()
            >= 2
}

fn plan_inlines_at(
    chunk: &Chunk,
    caller: &Function,
    global_env: &crate::interpreter::Env,
    caller_env: *const std::cell::RefCell<crate::interpreter::Scope>,
    depth: u32,
    budget: &mut usize,
    pipeline: bool,
) -> crate::fasthash::FastMap<u32, InlinePlanEntry> {
    let max_ops = std::env::var("LUMEN_INLINE_MAX_OPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| {
            if depth == 0 && pipeline {
                192
            } else if depth == 1 && pipeline {
                // Splicing an outer loop alone can strand its inner loop
                // behind a call. Give each stage the direct-call allowance,
                // including calls in its prologue and tail. All splices
                // still share the pipeline's source-op budget.
                96
            } else if depth > 0
                && (cfg!(lumen_x64)
                    || (cfg!(lumen_arm64)
                        && chunk.ops.iter().all(closure_op)
                        && chunk
                            .ops
                            .iter()
                            .any(|op| matches!(op, Op::LoadNameForCall(..)))))
            {
                // Nested splices duplicate the callee in every enclosing caller.
                // Keep the full budget for direct calls, but limit expansion down
                // a call chain where guards and fallback code accumulate. ARM64
                // method regions need the full budget to recognize linked dispatch.
                48
            } else {
                96
            }
        });
    let mut planner = Planner {
        chunk,
        caller,
        global_env,
        caller_env,
        depth,
        budget,
        max_ops,
        pipeline,
        log: std::env::var_os("LUMEN_TIER_LOG").is_some(),
        admission: std::env::var_os("LUMEN_INLINE_ADMISSION").is_some(),
    };
    let mut plan = crate::fasthash::FastMap::default();
    // Spend the shared budget on repeated calls before straight-line setup.
    let sites = chunk.call_caches.iter().enumerate();
    let mut repeated = Vec::new();
    if (cfg!(lumen_x64) || pipeline) && !chunk.call_caches.is_empty() {
        for c in chunk.loop_calls(usize::MAX) {
            repeated.resize(chunk.call_caches.len(), false);
            repeated[c as usize] = true;
        }
    }
    // The register entry is already guarded by callee identity and arity.
    // A bytecode splice splits the surrounding numeric expression with
    // InlineGuard and activation setup, forcing a loop exit on every call.
    #[cfg(lumen_x64)]
    let numeric_loop = depth == 0 && !repeated.is_empty() && chunk.has_view_feedback();
    let in_loop = |idx: usize| repeated.get(idx).copied().unwrap_or(false);
    for (idx, site) in sites
        .clone()
        .filter(|(idx, _)| in_loop(*idx))
        .chain(sites.filter(|(idx, _)| !in_loop(*idx)))
    {
        #[cfg(lumen_x64)]
        if numeric_loop && in_loop(idx) {
            if let [(0, ic)] = filled(site).as_slice() {
                if ic.n_params == 1 && ic.direct & super::CALL_IC_NUMERIC != 0 {
                    continue;
                }
            }
        }
        let ways = planner.ways(idx, site, in_loop(idx));
        if !ways.is_empty() {
            plan.insert(idx as u32, InlinePlanEntry { ways });
        }
    }
    plan
}
struct Planner<'a> {
    chunk: &'a Chunk,
    caller: &'a Function,
    global_env: &'a crate::interpreter::Env,
    caller_env: *const std::cell::RefCell<crate::interpreter::Scope>,
    depth: u32,
    budget: &'a mut usize,
    max_ops: usize,
    pipeline: bool,
    log: bool,
    admission: bool,
}
impl Planner<'_> {
    fn ways(&mut self, idx: usize, site: &super::CallSite, in_loop: bool) -> Vec<InlineWay> {
        let (chunk, caller, global_env, caller_env, depth, max_ops) = (
            self.chunk,
            self.caller,
            self.global_env,
            self.caller_env,
            self.depth,
            self.max_ops,
        );
        let budget = &mut *self.budget;
        let log = self.log;
        let pins = chunk.call_pins.borrow();
        let filled = filled(site);
        let mut ways: Vec<InlineWay> = Vec::new();
        for (way, ic) in filled.iter().take(INLINE_MAX_WAYS) {
            let Some(weak) = pins.get(&ic.callee) else {
                skip!(log, idx, "no pin")
            };
            let Some(obj) = weak.upgrade() else {
                skip!(log, idx, "dead callee")
            };
            let b = obj.borrow();
            let crate::value::Callable::User(user) = &b.call else {
                continue;
            };
            let global_closure = Rc::ptr_eq(&user.env, global_env);
            let callee_env = Rc::as_ptr(&user.env);
            let shared_closure = !caller_env.is_null() && callee_env == caller_env;
            let f = &user.func;
            let callee_chunk = match eligible(
                f,
                caller,
                chunk,
                ic,
                max_ops,
                cfg!(lumen_jit) && shared_closure && global_closure,
            ) {
                Ok(chunk) => chunk,
                Err(why) => skip!(log, idx, why),
            };
            // In larger callers, copying a wrapper also duplicates its
            // nested dispatch and the outer guard's fallback call. Outside
            // loops, spend the budget on leaves instead. Preserve the
            // existing pipeline and explicit tuning paths.
            #[cfg(lumen_x64)]
            if !in_loop
                && !self.pipeline
                && chunk.ops.len() >= 48
                && (!callee_chunk.call_caches.is_empty()
                    || !callee_chunk.construct_caches.is_empty())
                && std::env::var_os("LUMEN_INLINE_MAX_OPS").is_none()
                && std::env::var_os("LUMEN_INLINE_BUDGET").is_none()
            {
                skip!(log, idx, "non-leaf in a large caller");
            }
            // Call probes and guarded property operations expand to many more
            // bytes than simple bytecodes. Outside loops, prefer reusing a
            // sizeable compiled body over copying it into each caller. Preserve
            // simple arithmetic, small wrappers, loop fusion and explicit overrides.
            // Pipeline stages often run before their wrapper gets hot. Keep
            // them and their helpers eligible under the shared pipeline budget
            // even when their standalone machine code is already available.
            if cfg!(lumen_x64)
                && !in_loop
                && !self.pipeline
                && callee_chunk.ops.len() > 12
                && (!callee_chunk.caches.is_empty() || !callee_chunk.call_caches.is_empty())
                && callee_chunk
                    .jit
                    .get()
                    .and_then(Option::as_ref)
                    .is_some_and(|code| {
                        // A shared write stub occupies only a call in the
                        // caller image but still executes the full guarded
                        // store. Count that work when deciding what to inline.
                        // Approximate size of the former inline x64 sequence.
                        const STORE_BYTES: usize = 320;
                        let stores = callee_chunk
                            .ops
                            .iter()
                            .filter(|op| {
                                matches!(
                                    op,
                                    Op::SetPropThisDrop(..)
                                        | Op::SetPropLocalDrop(..)
                                        | Op::SetPropDrop(..)
                                        | Op::AppendProp(..)
                                )
                            })
                            .count();
                        code.machine_code_len() + stores * STORE_BYTES > 2048
                    })
                && std::env::var_os("LUMEN_INLINE_MAX_OPS").is_none()
            {
                skip!(log, idx, "native code size");
            }
            if loop_pipeline(callee_chunk) {
                continue;
            }
            let free_names = free_names(callee_chunk);
            let record = diagnostics::Record {
                caller,
                chunk,
                callee: f,
                callee_chunk,
                depth,
                site: idx,
                way: *way,
                callee_object: ic.callee,
                caller_env: caller_env as usize,
                callee_env: callee_env as usize,
                budget: *budget,
                free_names: &free_names,
            };
            let closure_reads = !free_names.is_empty() && !global_closure && !shared_closure;
            if closure_reads && !closure_candidate(callee_chunk) {
                diagnostics::rejected(self.admission, record);
                skip!(log, idx, "free names in a non-global closure");
            }
            let inline_cost = callee_chunk.ops.len();
            if inline_cost > *budget {
                skip!(log, idx, "optimized-body budget");
            }
            *budget -= inline_cost;
            let uses_this = callee_chunk.uses_this();
            let nested = if !closure_reads && depth < INLINE_MAX_DEPTH && *budget > 0 {
                plan_inlines_at(
                    callee_chunk,
                    f,
                    global_env,
                    callee_env,
                    depth + 1,
                    budget,
                    self.pipeline,
                )
            } else {
                Default::default()
            };
            record.accepted(self.admission, global_closure, shared_closure, *budget);
            let f = f.clone();
            drop(b);
            ways.push(InlineWay {
                check_this: uses_this && !f.is_strict,
                uses_this,
                f,
                obj,
                free_names,
                expected_env: expected_env(shared_closure, callee_env as usize),
                shared_lexical: shared_closure && !global_closure,
                closure_reads,
                nested,
            });
        }
        ways
    }
}

// Keep cross-environment inlining to small straight-line wrappers. Only the
// two read opcodes below can depend on a lexical environment. The compiler
// checks the emitted body again before publishing the splice.
fn closure_candidate(chunk: &Chunk) -> bool {
    cfg!(lumen_jit) && chunk.ops.len() <= 24 && chunk.ops.iter().all(closure_op)
}

pub(super) fn closure_op(op: &Op) -> bool {
    matches!(
        op,
        Op::LoadName(..)
            | Op::LoadNameForCall(..)
            | Op::LoadLocal(_)
            | Op::LoadThis
            | Op::Const(_)
            | Op::Undef
            | Op::Pop
            | Op::GetProp(..)
            | Op::GetPropLocal(..)
            | Op::GetPropThis(..)
            | Op::GetMethod(..)
            | Op::GetElem
            | Op::GetElemLocal(_)
            | Op::GetMethodElem
            | Op::Call(..)
            | Op::CallWithThis(..)
            | Op::New(..)
            | Op::Return
            | Op::ReturnUndef
    )
}

fn eligible<'a>(
    f: &'a Function,
    caller: &Function,
    chunk: &Chunk,
    ic: &CallIc,
    max_ops: usize,
    same_global: bool,
) -> Result<&'a Rc<Chunk>, &'static str> {
    if f.is_async || f.is_generator || f.is_strict != caller.is_strict {
        return Err("async/generator/strictness");
    }
    // A splice binds a dynamic receiver. Admit cached arrows only when
    // lexical call state is unobservable, even via eval or a nested arrow.
    if f.is_arrow && f.observes_lexical_call_state() {
        return Err("lexical call state");
    }
    if f.params.iter().any(|p| {
        p.rest || p.default.is_some() || !matches!(p.pattern, crate::ast::Pattern::Ident(_))
    }) {
        return Err("param shape");
    }
    let Some(Some(callee_chunk)) = f.code.get() else {
        return Err("callee not compiled");
    };
    if matches!(callee_chunk.ops.first(), Some(Op::LoadCallee)) {
        return Err("requires physical callee frame");
    }
    if std::ptr::eq(&**callee_chunk, chunk) {
        return Err("self-recursion");
    }
    #[cfg(lumen_jit)]
    if crate::jit::kernels::trace::candidate(&callee_chunk.ops).is_some() {
        return Err("preserve numeric array loop entry");
    }
    if callee_chunk.ops.len() > max_ops
        || callee_chunk.n_slots > 32
        || !callee_chunk.jit_no_activation()
        || callee_chunk.env_this
        || ic.n_params > 8
    {
        return Err("callee size/shape");
    }
    // The splice runs under the caller's frame: no handler regions to relocate, no inner
    // closures. Cached name writes require the same global environment. The
    // planner separately checks whether free reads can use the caller's scope
    // or must be resolved through the exact callee.
    if callee_chunk.ops.iter().any(|op| {
        matches!(
            op,
            Op::PushHandler(_)
                | Op::MakeClosure(..)
                | Op::MakeLoopClosure(..)
                | Op::StoreName(_)
                | Op::UpdateName(..)
        ) || (!same_global && matches!(op, Op::StoreNameCached(..) | Op::UpdateNameCached(..)))
    }) {
        return Err("callee ops (handlers/closures/name writes)");
    }
    Ok(callee_chunk)
}

fn free_names(callee_chunk: &Chunk) -> Vec<Rc<str>> {
    let mut free_names: Vec<Rc<str>> = Vec::new();
    for op in callee_chunk.ops.iter() {
        if let Op::LoadName(n, _) | Op::LoadNameForCall(n, _) = op {
            let name = callee_chunk.names[*n as usize].clone();
            if !free_names.contains(&name) {
                free_names.push(name);
            }
        }
    }
    free_names
}

fn filled(site: &super::CallSite) -> Vec<(usize, CallIc)> {
    let mut filled: Vec<_> = site
        .entries
        .iter()
        .enumerate()
        .map(|(way, e)| (way, e.get()))
        .filter(|(_, c)| c.callee != 0)
        .collect();
    // Preserve existing adjacent-only dedup and PIC order exactly.
    filled.dedup_by_key(|(_, c)| c.callee);
    filled
}

fn expected_env(shared: bool, address: usize) -> usize {
    if shared {
        address
    } else {
        0
    }
}
