//! Speculative execution of nested calls that build and consume private
//! records. No JS object is written while executing the region. The machine
//! code sees only compact words, never Rust pointers to JS objects.
//!
//! The first mode joins two adjacent calls with a single consumer. The
//! second starts at a function entry and handles closures with lexically
//! known bindings, private arrays and a scalar result. A failed speculation
//! restores the native stack and resumes at the original bytecode.
//!
//! Word zero is null. Handles in 1..CAP refer to two-field records.
//! Arrays, argument packs and closures have disjoint tags above CAP.
//! Their payloads are arena offsets, never native addresses. Only guarded
//! constructors and the input walk can introduce handles. Arithmetic
//! accepts and returns integers in ZERO +/- 2^28, disjoint from all tags.
//! Input objects are confined to the initial immutable arena prefix.
//! Only primitive results and primitive global assignments may escape.
use super::{Chunk, FastMap, Interp, Op, Value};
use crate::{
    jit::{sys, JitCtx},
    value::{Callable, Exotic, Gc, Object},
};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};
mod native;
mod storage;
mod unroll;

const CAP: u32 = 1 << 19;
const ARRAY: u32 = 0x10000000;
const FALSE: u32 = 0x20000000;
const TRUE: u32 = FALSE + 1;
const UNDEF: u32 = FALSE + 2;
const STRING: u32 = 0x30000000;
const FUNCTION: u32 = 0x40000000;
const ZERO: u32 = 0x80000000;
const CLOSURE: u32 = 0x50000000;
// Read-only argument packs share the array layout. The distinguishing
// bit lies outside the arena offset and below every other tag.
const ARGUMENTS: u32 = ARRAY | CAP;
const PUSH: u32 = 0x62000000;
const HOLE: u32 = 0x63000000;
const FAIL: u32 = u32::MAX;
const DEPTH: usize = 256;
const FRAME: usize = 128;

pub(super) fn active(c: &Chunk) -> bool {
    c.regions.borrow().iter().any(|s| s.hits > 0)
}

fn whole(ops: &[Op]) -> bool {
    ops.len() <= 128
        && !ops.iter().any(|op| {
            matches!(
                op,
                Op::Jump(0) | Op::JumpIfFalse(0) | Op::JumpIfTruePeek(0) | Op::JumpIfFalsePeek(0)
            )
        })
        && ops.iter().any(|op| matches!(op, Op::MakeClosure(..)))
        && ops.iter().any(|op| matches!(op, Op::Call(..)))
        && matches!(ops, [.., Op::CallWithThis(..), Op::Return, Op::ReturnUndef])
}
pub(crate) fn candidate(ops: &[Op], pc: usize) -> Option<usize> {
    if pc == 0 && whole(ops) {
        return Some(ops.len() - 2);
    }
    let [Op::LoadNameForCall(..), Op::LoadNameForCall(..), Op::LoadLocal(_), Op::CallWithThis(1, _), tail @ ..] =
        ops.get(pc..)?
    else {
        return None;
    };
    let n = tail
        .iter()
        .take_while(|op| matches!(op, Op::Const(_)))
        .count();
    (n <= 6
        && matches!(tail.get(n), Some(Op::CallWithThis(k,_)) if *k as usize == n+1)
        && tail.len() > n + 1)
        .then_some(pc + 5 + n)
}

pub(super) struct Site {
    pc: usize,
    count: u32,
    hits: u32,
    program: Option<Program>,
}

struct Global {
    name: Rc<str>,
    write: bool,
    pin: Option<Weak<RefCell<Object>>>,
}
struct Program {
    code: *mut u8,
    len: usize,
    globals: Vec<Global>,
    constructor: usize,
    array: Option<usize>,
    fields: [Rc<str>; 2],
    strings: FastMap<String, u32>,
    whole: bool,
    push: bool,
}
impl Drop for Program {
    fn drop(&mut self) {
        unsafe { sys::free_exec(self.code, self.len) }
    }
}

fn global(i: &Interp, name: &str, write: bool) -> Option<Value> {
    let scope = i.global_env.try_borrow().ok()?;
    if scope.with_obj.is_some() {
        return None;
    }
    if let Some(b) = scope.vars.get(name) {
        return (b.initialized && b.import_ref.is_none() && (!write || b.mutable))
            .then(|| b.value.clone());
    }
    let g = i.global.try_borrow().ok()?;
    let p = g.props.get(name)?;
    (!p.accessor() && (!write || p.writable())).then(|| p.value())
}
fn code(i: &Interp, o: &Gc) -> Option<Rc<Chunk>> {
    let b = o.try_borrow().ok()?;
    let Callable::User(u) = &b.call else {
        return None;
    };
    let f = &u.func;
    if !Rc::ptr_eq(&u.env, &i.global_env)
        || !b.ic_plain.get()
        || f.is_arrow
        || f.is_generator
        || f.is_async
        || f.is_method
        || i.class_info.contains_key(&(Rc::as_ptr(o) as usize))
    {
        return None;
    }
    let c = f.code.get()?.as_ref()?;
    eligible(c).then(|| c.clone())
}
fn eligible(c: &Chunk) -> bool {
    if c.n_params > c.n_slots
        || c.cap_inits.iter().enumerate().any(|(j, init)| {
            let name = match init {
                super::CapInit::Param(k, n) if (*k as usize) < c.n_params => n,
                super::CapInit::Var(n) => n,
                _ => return true,
            };
            c.cap_inits[..j].iter().any(
            |prior| matches!(prior,super::CapInit::Param(_,n)|super::CapInit::Var(n) if n==name),
        )
        })
    {
        return false;
    }
    c.rest_slot.is_none()
        && !c.env_this
        && c.inline_frames.is_none()
        && c.ops.len() <= 512
        && c.n_slots <= 64
        && c.cap_inits.len() <= 64
}
struct Graph {
    globals: Vec<Global>,
    functions: Vec<Option<Rc<Chunk>>>,
    parent: Vec<Option<usize>>,
    nested: FastMap<(usize, u32), usize>,
    whole: bool,
    push: bool,
    constructor: Option<usize>,
    array: Option<usize>,
    fields: Option<[Rc<str>; 2]>,
    strings: FastMap<String, u32>,
}
impl Graph {
    fn synthetic(&mut self, fun: Option<Rc<Chunk>>, parent: Option<usize>) -> Option<usize> {
        let k = self.functions.len();
        if k >= 96 {
            return None;
        }
        self.globals.push(Global {
            name: Rc::from(""),
            pin: None,
            write: false,
        });
        self.functions.push(fun);
        self.parent.push(parent);
        Some(k)
    }
    fn capture(&self, mut k: usize, name: &str) -> Option<(usize, usize)> {
        let mut depth = 0;
        for _ in 0..=96 {
            let c = self.functions[k].as_ref()?;
            for (slot, cap) in c.cap_inits.iter().enumerate() {
                let key = match cap {
                    super::CapInit::Param(_, n) | super::CapInit::Var(n) => n,
                    _ => return None,
                };
                if &**key == name {
                    return Some((depth, slot));
                }
            }
            // Functions without captured slots forward the parent directly.
            depth += usize::from(!c.cap_inits.is_empty());
            k = self.parent[k]?;
        }
        None
    }
    fn index(&self, name: &str) -> Option<usize> {
        self.globals.iter().position(|g| &*g.name == name)
    }
    fn add(&mut self, i: &Interp, name: &Rc<str>, write: bool) -> Option<usize> {
        if let Some(k) = self.index(name) {
            let g = &mut self.globals[k];
            g.write |= write;
            return (!g.write || g.pin.is_none()).then_some(k);
        }
        let k = self.globals.len();
        if k >= 96 {
            return None;
        }
        let mut pin = None;
        let mut fun = None;
        if let Some(Value::Obj(o)) = global(i, name, false) {
            let b = o.try_borrow().ok()?;
            if !matches!(b.call, Callable::None) {
                if write {
                    return None;
                }
                pin = Some(Rc::downgrade(&o));
                if matches!(b.call,Callable::Native(f) if f as usize == crate::builtins::nf_array_ctor as *const () as usize)
                {
                    self.array = Some(k);
                }
                if let Some(c) = code(i, &o) {
                    if let [Op::LoadLocal(0), Op::SetPropThisDrop(x, _), Op::LoadLocal(1), Op::SetPropThisDrop(y, _), Op::ReturnUndef] =
                        c.ops.as_slice()
                    {
                        let fields = [c.names[*x as usize].clone(), c.names[*y as usize].clone()];
                        if c.n_params == 2
                            && fields[0] != fields[1]
                            && fields.iter().all(|s| {
                                &**s != "__proto__" && crate::value::canonical_index(s).is_none()
                            })
                            && b.is_constructor
                        {
                            self.constructor = Some(k);
                            self.fields = Some(fields);
                        }
                    } else if !c.uses_this {
                        fun = Some(c)
                    }
                }
            }
        }
        self.globals.push(Global {
            name: name.clone(),
            write,
            pin,
        });
        self.functions.push(fun);
        self.parent.push(None);
        Some(k)
    }
    fn compile(i: &Interp, c: &Rc<Chunk>, pc: usize) -> Option<Program> {
        let end = candidate(&c.ops, pc)?;
        let all = pc == 0 && whole(&c.ops);
        let mut graph = Graph {
            parent: vec![],
            nested: Default::default(),
            whole: all,
            push: false,
            globals: vec![],
            functions: vec![],
            constructor: None,
            array: None,
            fields: None,
            strings: FastMap::default(),
        };
        if all {
            if c.needs_env() || !eligible(c) || c.uses_this || c.n_params > 8 {
                return None;
            }
            graph.synthetic(Some(c.clone()), None)?;
        } else {
            for op in &c.ops[pc..pc + 2] {
                let Op::LoadNameForCall(n, _) = op else {
                    return None;
                };
                let k = graph.add(i, &c.names[*n as usize], false)?;
                graph.functions[k].as_ref()?;
            }
        }
        let mut next = 0;
        while next < graph.functions.len() {
            let current = graph.functions[next].clone();
            next += 1;
            let Some(f) = current else { continue };
            for op in &f.ops {
                if let Op::MakeClosure(j, _) = *op {
                    let fun = &f.funcs[j as usize];
                    let child = fun
                        .code
                        .get()
                        .and_then(|c| c.as_ref())
                        .filter(|c| {
                            eligible(c)
                                && !c.uses_this
                                && !fun.is_async
                                && !fun.is_generator
                                && !fun.is_arrow
                                && !fun.is_method
                        })
                        .cloned();
                    let id = graph.synthetic(child, Some(next - 1))?;
                    graph.nested.insert((next - 1, j), id);
                    continue;
                }
                if let Op::GetMethod(n, _) = *op {
                    if &*f.names[n as usize] == "push" {
                        graph.push = true
                    }
                }
                let (n, write) = match *op {
                    Op::LoadNameForCall(n, _) | Op::LoadName(n, _) => (n, false),
                    Op::StoreNameCached(n, _) | Op::UpdateNameCached(n, _, _) => (n, true),
                    _ => continue,
                };
                let name = &f.names[n as usize];
                if graph.capture(next - 1, name).is_some() {
                    if write {
                        return None;
                    }
                    continue;
                }
                graph.add(i, name, write)?;
            }
        }
        let constructor = graph.constructor?;
        let mut extra = vec![];
        if !all {
            for op in &c.ops[pc + 4..end - 1] {
                let Op::Const(k) = *op else { return None };
                extra.push(scalar(&c.consts[k as usize], &mut graph.strings)?);
            }
        }
        let bytes = native::compile(&mut graph, &extra)?;
        let len = bytes.len();
        let code = unsafe { sys::alloc_exec(bytes.as_ptr(), len) };
        if code.is_null() {
            return None;
        }
        Some(Program {
            code,
            len,
            globals: graph.globals,
            constructor,
            array: graph.array,
            fields: graph.fields?,
            strings: graph.strings,
            whole: all,
            push: graph.push,
        })
    }
}

fn scalar(v: &Value, strings: &mut FastMap<String, u32>) -> Option<u32> {
    Some(match v {
        Value::Undefined => UNDEF,
        Value::Null => 0,
        Value::Bool(b) => FALSE + u32::from(*b),
        Value::Num(n)
            if n.abs() <= (1 << 28) as f64 && (*n as i32 as f64).to_bits() == n.to_bits() =>
        {
            ZERO.wrapping_add(*n as i32 as u32)
        }
        Value::Str(s) if s.is_empty() => STRING,
        Value::Str(s) => {
            if let Some(&k) = strings.get(s.as_str()) {
                return Some(k);
            }
            if strings.len() >= 65536 {
                return None;
            }
            let k = STRING + 1 + strings.len() as u32;
            strings.insert(s.as_str().to_owned(), k);
            k
        }
        _ => return None,
    })
}
fn unpack(x: u32) -> Option<Value> {
    Some(match x {
        UNDEF => Value::Undefined,
        0 => Value::Null,
        TRUE => Value::Bool(true),
        FALSE => Value::Bool(false),
        0x70000000..=0x90000000 => Value::Num(x.wrapping_sub(ZERO) as i32 as f64),
        _ => return None,
    })
}

fn prototype(i: &Interp, o: &Gc) -> Option<Gc> {
    let b = o.try_borrow().ok()?;
    let key = crate::builtins::well_known_key(i, "hasInstance")?;
    if !b.ic_plain.get()
        || b.props.contains(&key)
        || !Rc::ptr_eq(b.proto.as_ref()?, &i.function_proto)
    {
        return None;
    }
    let fp = i.function_proto.try_borrow().ok()?;
    let p = fp.props.get(&key)?;
    if p.accessor()
        || !matches!(p.value(),Value::Obj(f) if matches!(f.borrow().call,Callable::Native(n) if n as usize==crate::builtins::default_has_instance as *const () as usize))
    {
        return None;
    }
    let p = b.props.get("prototype")?;
    if p.accessor() {
        return None;
    }
    let Value::Obj(proto) = p.value() else {
        return None;
    };
    Some(proto)
}

// Each invocation rebuilds the entire input graph, retaining aliases and
// cycles. A record's identity is its index, with zero reserved for null.
struct Input<'a> {
    proto: &'a Gc,
    array: &'a Gc,
    strings: FastMap<String, u32>,
    seen: FastMap<usize, u32>,
    queue: Vec<(Gc, bool)>,
}
impl Input<'_> {
    fn encode(&mut self, v: &Value) -> Option<u32> {
        let Value::Obj(o) = v else {
            return scalar(v, &mut self.strings);
        };
        let ptr = Rc::as_ptr(o) as usize;
        if let Some(&x) = self.seen.get(&ptr) {
            return Some(x);
        }
        let b = o.try_borrow().ok()?;
        if !b.ic_plain.get() || !matches!(b.call, Callable::None) || self.queue.len() >= 65536 {
            return None;
        }
        let array = match b.exotic {
            Exotic::None if Rc::ptr_eq(b.proto.as_ref()?, self.proto) => false,
            Exotic::Array if Rc::ptr_eq(b.proto.as_ref()?, self.array) => true,
            _ => return None,
        };
        self.queue.push((o.clone(), array));
        let id = self.queue.len() as u32 + if array { ARRAY } else { 0 };
        self.seen.insert(ptr, id);
        Some(id)
    }
    fn fill(&mut self, fields: &[Rc<str>; 2], heap: &mut Vec<[u32; 2]>) -> Option<()> {
        heap.push([0, 0]);
        while heap.len() <= self.queue.len() {
            let (o, array) = self.queue[heap.len() - 1].clone();
            let b = o.try_borrow().ok()?;
            let mut pair = [0; 2];
            for k in 0..2 {
                let p = if array {
                    b.props.get_index(k as u32)?
                } else {
                    b.props.get(&fields[k])?
                };
                if p.accessor() {
                    return None;
                }
                pair[k] = self.encode(&p.value())?;
            }
            heap.push(pair);
        }
        Some(())
    }
}
impl Program {
    fn run(&self, i: &Interp, args: &[Value]) -> Option<Value> {
        let mut identities = super::FastSet::default();
        let mut values = Vec::with_capacity(self.globals.len());
        for g in &self.globals {
            if g.name.is_empty() {
                values.push(Value::Undefined);
                continue;
            }
            let v = global(i, &g.name, g.write)?;
            if let Some(pin) = &g.pin {
                if !identities.insert(pin.as_ptr())
                    || !matches!(&v,Value::Obj(o) if Rc::as_ptr(o)==pin.as_ptr() && o.borrow().ic_plain.get())
                {
                    return None;
                }
            }
            values.push(v);
        }
        let Value::Obj(ctor) = &values[self.constructor] else {
            return None;
        };
        let proto = prototype(i, ctor)?;
        {
            let b = proto.try_borrow().ok()?;
            let base = i.object_proto.try_borrow().ok()?;
            if !b.ic_plain.get()
                || !base.ic_plain.get()
                || !matches!(b.exotic, Exotic::None)
                || !Rc::ptr_eq(b.proto.as_ref()?, &i.object_proto)
                || base.proto.is_some()
                || self
                    .fields
                    .iter()
                    .any(|s| b.props.contains(s) || base.props.contains(s))
            {
                return None;
            }
        }
        if let Some(k) = self.array {
            let Value::Obj(ctor) = &values[k] else {
                return None;
            };
            if !Rc::ptr_eq(&prototype(i, ctor)?, &i.array_proto) {
                return None;
            }
        }
        let ap = i.array_proto.try_borrow().ok()?;
        if !Rc::ptr_eq(ap.proto.as_ref()?, &i.object_proto) || !ap.ic_plain.get() {
            return None;
        }
        if self.whole {
            if !i.array_prototypes_unshadowed() {
                return None;
            }
            if self.push {
                let p = ap.props.get("push")?;
                if p.accessor()
                    || !matches!(p.value(),Value::Obj(o) if matches!(o.borrow().call, Callable::Native(f) if f as usize==crate::builtins::nf_array_push as *const () as usize))
                {
                    return None;
                }
            }
        }
        drop(ap);
        let mut input = Input {
            proto: &proto,
            array: &i.array_proto,
            strings: self.strings.clone(),
            seen: FastMap::default(),
            queue: vec![],
        };
        let mut globals = Vec::with_capacity(values.len());
        for (k, (g, v)) in self.globals.iter().zip(&values).enumerate() {
            globals.push(if g.pin.is_some() {
                FUNCTION + k as u32
            } else {
                input.encode(v)?
            });
        }
        // Each function initializes its locals and each stack producer
        // dominates all uses. Reserve one word before the root frame for
        // its environment, as at every recursive call site.
        let mut stack = vec![0; FRAME * (DEPTH + 2)];
        for (k, arg) in args.iter().enumerate() {
            stack[1 + k] = input.encode(arg)?;
        }
        let mut heap = Vec::with_capacity(CAP as usize);
        input.fill(&self.fields, &mut heap)?;
        if self.whole && input.queue.iter().any(|x| x.1) {
            return None;
        }
        if input.seen.contains_key(&(Rc::as_ptr(&i.global) as usize)) {
            return None;
        }
        // Only the prefix populated above is readable. Generated allocation
        // writes both fields before exposing an index. No JS callbacks.
        #[cfg(lumen_arm64)]
        type Entry = unsafe extern "C" fn(*mut [u32; 2], *mut u32, *mut u32, u32) -> u32;
        #[cfg(lumen_x64)]
        type Entry = unsafe extern "sysv64" fn(*mut [u32; 2], *mut u32, *mut u32, u32) -> u32;
        let entry: Entry = unsafe { std::mem::transmute(self.code) };
        let result = unsafe {
            entry(
                heap.as_mut_ptr(),
                globals.as_mut_ptr(),
                stack.as_mut_ptr().add(1),
                heap.len() as u32,
            )
        };
        let result = unpack(result)?;
        let mut writes = vec![];
        for (g, x) in self.globals.iter().zip(globals) {
            if g.write {
                writes.push((&g.name, unpack(x)?))
            }
        }
        let mut scope = i.global_env.try_borrow_mut().ok()?;
        let mut obj = i.global.try_borrow_mut().ok()?;
        for (name, value) in writes {
            if let Some(binding) = scope.vars.get_mut(name) {
                binding.value = value
            } else {
                obj.props.get_mut(name).unwrap().set_value(value)
            }
        }
        Some(result)
    }
}

/// The x64 caller has an initialized slot frame and room for one result.
/// A miss leaves the operand stack and all observable JS state untouched.
#[cfg(lumen_arm64)]
pub(crate) unsafe extern "C" fn enter(ctx: *mut JitCtx, pc: u32, sp: *mut Value) -> u32 {
    try_enter(ctx, pc, sp)
}
#[cfg(lumen_x64)]
pub(crate) unsafe extern "sysv64" fn enter(ctx: *mut JitCtx, pc: u32, sp: *mut Value) -> u32 {
    try_enter(ctx, pc, sp)
}
unsafe fn try_enter(ctx: *mut JitCtx, pc: u32, sp: *mut Value) -> u32 {
    let ctx = &*ctx;
    let i = &*ctx.interp;
    let c = &*ctx.chunk;
    let pc = pc as usize;
    if ctx.slots_packed
        || ctx.opstat_enabled
        || ctx.callstat_enabled
        || i.constructing
        || i.multi_realm()
        || ctx.env_raw != Rc::as_ptr(&i.global_env).cast()
        || c.inline_frames.is_some()
        || !i.inline_ic_safe.get()
        || i.depth + DEPTH as u32 + 2 >= crate::interpreter::MAX_EVAL_DEPTH
        || !i.global.borrow().ic_plain.get()
        || !matches!(i.global.borrow().exotic, Exotic::None)
    {
        return 0;
    }
    let args = if pc == 0 && whole(&c.ops) {
        if c.n_params > ctx.n_slots || ctx.slots.is_null() {
            return 0;
        }
        std::slice::from_raw_parts(ctx.slots, c.n_params)
    } else {
        let Op::LoadLocal(s) = c.ops[pc + 2] else {
            return 0;
        };
        if s as usize >= ctx.n_slots {
            return 0;
        }
        std::slice::from_raw_parts(ctx.slots.add(s as usize), 1)
    };
    let Ok(mut sites) = c.regions.try_borrow_mut() else {
        return 0;
    };
    let index = sites.iter().position(|x| x.pc == pc).unwrap_or_else(|| {
        sites.push(Site {
            pc,
            hits: 0,
            count: 0,
            program: None,
        });
        sites.len() - 1
    });
    let site = &mut sites[index];
    site.count = site.count.saturating_add(1);
    if site.program.is_none() && matches!(site.count, 3 | 8 | 32) {
        // ctx.chunk points to the live Rc-owned chunk of this JIT frame.
        let owner = std::mem::ManuallyDrop::new(Rc::from_raw(ctx.chunk));
        site.program = Graph::compile(i, &owner, pc);
    }
    if let Some(program) = &site.program {
        let result = program.run(i, args);
        if let Some(value) = result {
            site.hits = site.hits.saturating_add(1);
            sp.write(value);
            return 1;
        }
        if site.hits == 0 {
            site.program = None
        }
    }
    0
}

#[cfg(test)]
mod tests;
