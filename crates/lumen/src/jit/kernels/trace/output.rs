//! Trace a loop nest from its first entry through return. A single array
//! may receive consecutive numeric writes. No effect escapes on a miss.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Entry<'a> {
    pub scope: &'a RefCell<Scope>,
    pub head: usize,
    pub output: usize,
}
const MAX_PATHS: usize = 8;
const MAX_CODE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Cache {
    paths: Vec<Code>,
    #[cfg(lumen_x64)]
    pub(super) counted: counted::Cache,
    failures: u8,
}

pub(crate) fn candidate(ops: &[Op]) -> Option<usize> {
    let (end, head) = ops
        .iter()
        .enumerate()
        .filter_map(|(pc, op)| match op {
            Op::Jump(t) if (*t as usize) < pc => Some((pc, *t as usize)),
            _ => None,
        })
        .min_by_key(|&(_, head)| head)?;
    if !ops[end..].iter().any(|op| matches!(op, Op::Return)) {
        return None;
    }
    let body = &ops[head..end];
    (body.iter().any(|o| matches!(o, Op::SetElemLocalDrop(_)))
        && body.iter().any(|o| matches!(o, Op::CallWithThis(..)))
        && body
            .iter()
            .enumerate()
            .any(|(k, o)| matches!(o,Op::Jump(t) if (*t as usize)<k+head)))
    .then_some(head)
}

pub(super) fn resolve(i: &Interp, scope: &RefCell<Scope>, key: &str) -> Option<Value> {
    let b = scope.try_borrow().ok()?;
    if b.under_with {
        return None;
    }
    let mut parent = b.parent.clone();
    if b.vars.contains_key(key) || parent.is_none() {
        return captured(i, scope, key);
    }
    for _ in 0..16 {
        let env = parent?;
        let b = env.try_borrow().ok()?;
        if b.vars.contains_key(key) || b.parent.is_none() {
            return captured(i, &env, key);
        }
        parent = b.parent.clone();
    }
    None
}

pub(super) fn captured(i: &Interp, scope: &RefCell<Scope>, key: &str) -> Option<Value> {
    let b = scope.try_borrow().ok()?;
    if b.under_with {
        return None;
    }
    if std::ptr::eq(scope, Rc::as_ptr(&i.global_env)) && !b.vars.contains_key(key) {
        if !plain(i, &i.global) {
            return None;
        }
        let global = i.global.try_borrow().ok()?;
        let prop = global.props.get(key)?;
        return (!prop.accessor()).then(|| prop.value());
    }
    let v = b.vars.get(key)?;
    (v.initialized && v.import_ref.is_none()).then(|| v.value.clone())
}

// SAFETY: called at a bytecode boundary with the live x64 frame and stack top.
kernel! {
pub(crate) unsafe fn enter(
    ctx: *mut crate::jit::JitCtx,
    head: u32,
    sp: *mut Value,
) -> u32 {
    let ctx = &mut *ctx;
    if ctx.stack_base != sp
        || ctx.handlers.len() != ctx.handler_floor
        || ctx.env_raw.is_null()
        || ctx.slots_packed
    {
        return 0;
    }
    let c = &*ctx.chunk;
    let i = &*ctx.interp;
    if !allowed(i) || !c.jit_no_activation() || ctx.n_slots > 64 || i.constructing {
        return 0;
    }
    let scope = &*ctx.env_raw.cast::<RefCell<Scope>>();
    let slots = std::slice::from_raw_parts(ctx.slots, ctx.n_slots);
    if let Some(value) = run(i, c, scope, slots, head as usize) {
        ctx.ret = value;
        return 1;
    }
    0
}
}
fn run(
    i: &Interp,
    c: &Chunk,
    scope: &RefCell<Scope>,
    slots: &[Value],
    head: usize,
) -> Option<Value> {
    let mut cache = c.output_traces.try_borrow_mut().ok()?;
    for path in &cache.paths {
        if let Some(v) = path.execute(i, slots.get(path.plan.output?)?, slots, Some(scope)) {
            return Some(v);
        }
    }
    if cache.failures >= 2
        || cache.paths.len() >= MAX_PATHS
        || std::env::var_os("LUMEN_JIT_NO_TRACE").is_some()
    {
        return None;
    }
    // Callees may still be waiting for bytecode on the first entry.
    // Bound unsuccessful recording even when the loop is unsupported.
    cache.failures += 1;
    let output = c.jit_ops()[head..].iter().find_map(|op| match op {
        Op::SetElemLocalDrop(j) => Some(*j as usize),
        _ => None,
    })?;
    let recv = slots.get(output)?;
    let path = record::build(
        i,
        c,
        recv,
        slots,
        Some(Entry {
            scope,
            head,
            output,
        }),
    )?;
    if cache.paths.iter().map(|p| p.len).sum::<usize>() + path.len > MAX_CODE_BYTES {
        return None;
    }
    let v = path.execute(i, recv, slots, Some(scope))?;
    cache.paths.push(*path);
    cache.failures = 0;
    Some(v)
}

#[cfg(test)]
impl Cache {
    pub(super) fn has_paths(&self) -> bool {
        !self.paths.is_empty()
    }
}
