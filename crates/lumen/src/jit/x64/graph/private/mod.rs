//! Transactional native execution of closed computations. Only scalar
//! inputs and results cross this boundary. All records, indexed storage
//! and captured variables live in one invocation's scratch arena.
use super::*;
use crate::{
    ast::Function,
    builtins,
    bytecode::CapInit,
    interpreter::{Env, Scope},
};
mod emit;
mod link;
mod text;
use link::{Body, Dependency, Model};

// Exact integer arithmetic on the half-open interval [-2^53,2^53).
// Non-numeric tags occupy the high word; low words are arena offsets,
// never native pointers. No arithmetic operation may manufacture a tag.
const LIMIT: i64 = 1 << 53;
const UNDEF: i64 = 1 << 56;
const NULL: i64 = UNDEF + 1;
const FALSE: i64 = UNDEF + 2;
const TRUE: i64 = UNDEF + 3;
const MISS: i64 = UNDEF + 4;
const OBJECT: i64 = 2 << 56;
const ARRAY: i64 = 3 << 56;
const STRING: i64 = 4 << 56;
const FUNCTION: i64 = 5 << 56;
const DEPTH: usize = 96;
const STACK: usize = 256 * 1024;
const HEAP: i32 = 16 * 1024 * 1024;
const _: () = assert!(DEPTH * (96 + 128 + 2) * 8 <= STACK);
fn function(j: usize) -> i64 {
    FUNCTION + ((j as i64) << 32)
}
fn immediate(v: &Value) -> Option<i64> {
    Some(match v {
        Value::Undefined => UNDEF,
        Value::Null => NULL,
        Value::Bool(true) => TRUE,
        Value::Bool(false) => FALSE,
        Value::Num(n)
            if (-LIMIT..LIMIT).contains(&(*n as i64))
                && ((*n as i64) as f64).to_bits() == n.to_bits() =>
        {
            *n as i64
        }
        _ => return None,
    })
}
fn result(v: i64) -> Option<Value> {
    Some(match v {
        UNDEF => Value::Undefined,
        NULL => Value::Null,
        TRUE | FALSE => Value::Bool(v == TRUE),
        x if (-LIMIT..LIMIT).contains(&x) => Value::Num(x as f64),
        _ => return None,
    })
}
pub(crate) struct Code {
    mem: *mut u8,
    len: usize,
    root: Weak<RefCell<Scope>>,
    deps: Vec<Dependency>,
    data: Vec<u64>,
    first: i32,
    log: bool,
    reported: std::cell::Cell<bool>,
    failures: std::cell::Cell<u8>,
}
impl Drop for Code {
    fn drop(&mut self) {
        unsafe { sys::free_exec(self.mem, self.len) }
    }
}

thread_local! {
    // There is no reentry into JS. Reuse one arena across compiled functions.
    static SCRATCH: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn run(i: &Interp, f: &Function, env: &Env, args: &[Value]) -> Option<Value> {
    let c = f.code.get()?.as_ref()?;
    if args.len() != c.jit_frame().0
        || args.len() > 8
        || args.iter().any(|arg| immediate(arg).is_none())
        || c.uses_this()
        || i.depth as usize + DEPTH + 4 >= MAX_EVAL_DEPTH as usize
        || i.multi_realm()
        || !i.proxies.is_empty()
        || !i.array_prototypes_unshadowed()
        || env.borrow().under_with
    {
        return None;
    }
    let code = c
        .private_graph
        .get_or_init(|| compile(i, c, env))
        .as_ref()?;
    if code.failures.get() >= 4
        || !std::ptr::eq(code.root.as_ptr(), Rc::as_ptr(env))
        || !code.deps.iter().all(|d| d.valid(i))
    {
        return None;
    }
    SCRATCH.with(|scratch| {
        let mut arena = scratch.try_borrow_mut().ok()?;
        arena.resize((HEAP as usize + STACK) / 8, 0);
        arena[..code.data.len()].copy_from_slice(&code.data);
        // The operand stack begins immediately after the bump area.
        let base = HEAP as usize / 8;
        arena[base] = UNDEF as u64;
        for (slot, v) in arena[base + 1..].iter_mut().zip(args) {
            *slot = immediate(v)? as u64
        }
        // SAFETY: The code and its writable arena are disjoint and live for
        // this call. Generated code checks depth, tag, index and bump bounds
        // before access, and has no call-out that can reenter the engine.
        let entry: unsafe extern "C" fn(*mut u64, i32) -> i64 =
            unsafe { std::mem::transmute(code.mem) };
        let v = unsafe { entry(arena.as_mut_ptr(), code.first) };
        if code.log && !code.reported.replace(true) {
            eprintln!("[private] result {v:x}");
        }
        let value = result(v);
        code.failures.set(if value.is_none() {
            code.failures.get() + 1
        } else {
            0
        });
        value
    })
}

fn compile(i: &Interp, c: &Rc<Chunk>, env: &Env) -> Option<Box<Code>> {
    if !c
        .jit_ops()
        .iter()
        .any(|op| matches!(op, Op::MakeClosure(..)))
        || !c
            .jit_ops()
            .iter()
            .enumerate()
            .any(|(pc, op)| matches!(op,Op::Jump(t) if (*t as usize)<=pc))
        || std::env::var_os("LUMEN_JIT_NO_GRAPH").is_some()
    {
        return None;
    }
    let log = std::env::var_os("LUMEN_JIT_GRAPH_LOG").is_some();
    if log {
        eprintln!("[private] linking {:?}", c.jit_slot_names());
    }
    let mut m = Model::build(i, c, env)?;
    if log {
        eprintln!(
            "[private] {} functions, fields {:?}",
            m.funcs.len(),
            m.fields
        );
    }
    let bytes = emit::generate(&mut m, log)?;
    let first = i32::try_from(m.data.len() * 8).ok()?;
    if first >= HEAP / 4 || bytes.len() > 1024 * 1024 {
        return None;
    }
    let mem = unsafe { sys::alloc_exec(bytes.as_ptr(), bytes.len()) };
    if mem.is_null() {
        return None;
    }
    Some(Box::new(Code {
        mem,
        len: bytes.len(),
        root: Rc::downgrade(env),
        deps: m.deps,
        data: m.data,
        first,
        log,
        reported: Default::default(),
        failures: Default::default(),
    }))
}
