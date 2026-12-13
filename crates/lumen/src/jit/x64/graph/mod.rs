//! Native calls over temporary object graphs. The compiled code takes live
//! parameters, executes the original loops, and builds a new graph on every
//! entry. A region cannot mutate existing objects or call back into JS.
//! Unsupported operations abandon the private arena before publication.
mod emit;
mod link;

use super::{sys, Asm, Chunk, Op, UpdKind};
use crate::{
    fasthash::FastMap,
    interpreter::{Interp, MAX_EVAL_DEPTH},
    value::{Callable, Exotic, Gc, Object, Property, Value},
};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};
type Pin = Weak<RefCell<Object>>;

// Signed integers in [-2^28,2^28), disjoint singleton tags and checked
// references. References are byte offsets, never host pointers.
const INT: i32 = 1 << 28;
const NULL: i32 = REF - 1;
const UNDEF: i32 = NULL - 1;
const FALSE: i32 = NULL - 3;
const TRUE: i32 = NULL - 4;
const TEXT: i32 = 0x2000_0000;
const EMPTY: i32 = NULL - 2;
const MISS: i32 = TEXT + 1;
const REF: i32 = 0x4000_0000;
const FRESH: i32 = REF + (1 << 17);
const END: i32 = FRESH + (1 << 20);
const FRAME: usize = 64 * 1024;
const STRIDE: i32 = 512;
// Record allocations are eight-byte aligned. Arrays start four bytes
// into an aligned allocation, so bit 2 distinguishes their layout.
const HEADER: i32 = 8;
const OUT: usize = 0;
const MAX_DEPTH: u32 = 48;
const _: () = assert!((MAX_DEPTH as usize + 1) * (1 + 64 + 64) * 4 < FRAME / 2);

fn word(v: &Value) -> Option<i32> {
    Some(match v {
        Value::Undefined => UNDEF,
        Value::Null => NULL,
        Value::Bool(b) => {
            if *b {
                TRUE
            } else {
                FALSE
            }
        }
        Value::Num(n)
            if *n >= -f64::from(INT)
                && *n < f64::from(INT)
                && (*n as i32 as f64).to_bits() == n.to_bits() =>
        {
            *n as i32
        }
        Value::Str(s) => {
            if s.is_empty() {
                EMPTY
            } else {
                TEXT
            }
        }
        _ => return None,
    })
}
fn scalar(x: i32) -> Option<Value> {
    Some(match x {
        UNDEF => Value::Undefined,
        NULL => Value::Null,
        FALSE | TRUE => Value::Bool(x == TRUE),
        n if (-INT..INT).contains(&n) => Value::Num(n as f64),
        _ => return None,
    })
}
fn ordinary(i: &Interp, o: &Gc) -> bool {
    let id = Rc::as_ptr(o) as usize;
    let b = o.borrow();
    b.ic_plain.get()
        && (matches!(b.exotic, Exotic::None) || Rc::ptr_eq(o, &i.array_proto))
        && i.ordinary_get_ptr(id)
        && !i.class_info.contains_key(&id)
        && !i.htmldda.iter().any(|v| Rc::ptr_eq(v, o))
}

struct Guard {
    object: Pin,
    parent: Option<Pin>,
    shape: u32,
    reads: Vec<(usize, Input)>,
}
enum Input {
    Identity(u64, bool),
    Number(Vec<usize>),
}
pub(crate) struct Code {
    mem: *mut u8,
    len: usize,
    guards: Vec<Guard>,
    globals: Vec<Rc<str>>,
    fields: Vec<Rc<str>>,
    output: Option<Rc<str>>,
    params: usize,
    arena: RefCell<Vec<i32>>,
    log: bool,
    reported: std::cell::Cell<bool>,
}
impl Drop for Code {
    fn drop(&mut self) {
        unsafe { sys::free_exec(self.mem, self.len) }
    }
}

impl Code {
    pub(crate) fn run(&self, i: &Interp, args: &[Value]) -> Option<Value> {
        if args.len() != self.params
            || i.depth + MAX_DEPTH + 4 >= MAX_EVAL_DEPTH
            || !i.proxies.is_empty()
            || i.multi_realm()
            || self.guards[0].object.as_ptr() != Rc::as_ptr(&i.global)
            || !i.array_prototypes_unshadowed()
        {
            return None;
        }
        let mut arena = self.arena.try_borrow_mut().ok()?;
        let env = i.global_env.borrow();
        if self
            .globals
            .iter()
            .any(|n| env.vars.contains_key(n.as_ref()))
        {
            return None;
        }
        drop(env);
        for guard in &self.guards {
            let object = guard.object.upgrade()?;
            if !ordinary(i, &object) {
                return None;
            }
            let b = object.borrow();
            if b.props.shape() != guard.shape
                || b.proto.as_ref().map(Rc::as_ptr) != guard.parent.as_ref().map(Weak::as_ptr)
            {
                return None;
            }
            for (slot, input) in &guard.reads {
                let (_, p) = b.props.entry_at(*slot)?;
                if p.accessor() {
                    return None;
                }
                match input {
                    Input::Identity(bits, writable)
                        if *bits == p.packed_bits() && *writable == p.writable() => {}
                    Input::Number(offsets) => {
                        let bits = p.packed_bits();
                        let raw = f64::from_bits(bits);
                        let x = raw as i32;
                        let n = if (-INT..INT).contains(&x) && (x as f64).to_bits() == bits {
                            x
                        } else {
                            word(&p.value())?
                        };
                        for off in offsets {
                            arena[*off] = n
                        }
                    }
                    _ => return None,
                }
            }
        }
        if let Some(key) = &self.output {
            let global = i.global.borrow();
            let p = global.props.get(key)?;
            if p.accessor() || !p.writable() {
                return None;
            }
        }
        arena[OUT] = MISS;
        arena[2] = 0; // No address metadata survives across invocations.
        let frame = ((END - REF) as usize) / 4;
        arena[frame] = UNDEF;
        for (idx, v) in args.iter().enumerate() {
            if !matches!(
                v,
                Value::Undefined | Value::Num(_) | Value::Bool(_) | Value::Null
            ) {
                return None;
            }
            arena[frame + 1 + idx] = word(v)?;
        }
        // SAFETY: the emitter uses a private bounded arena, and can call
        // only labels within its own code. The allocation lives with self.
        let entry: unsafe extern "C" fn(*mut i32) -> i32 = unsafe { std::mem::transmute(self.mem) };
        let result = unsafe { entry(arena.as_mut_ptr()) };
        if self.log && !self.reported.replace(true) {
            eprintln!(
                "[graph] native return {result:x} output {:x} pc {}",
                arena[OUT], arena[1]
            );
        }
        let result = scalar(result)?;
        if arena[OUT] != MISS {
            let key = self.output.as_ref()?;
            let record = arena[OUT];
            if !(FRESH..END).contains(&record) {
                return None;
            }
            let base = ((record - REF) / 4) as usize;
            let class = *arena.get(base)?;
            let proto = self
                .guards
                .get(((class.checked_sub(REF)?) / STRIDE) as usize)?
                .object
                .upgrade()?;
            if Rc::ptr_eq(&proto, &i.array_proto) {
                return None;
            }
            let mut field = None;
            for (j, name) in self.fields.iter().enumerate() {
                let v = *arena.get(base + HEADER as usize / 4 + j)?;
                if v != MISS {
                    // Multiple properties would require insertion-order metadata.
                    if field.is_some() {
                        return None;
                    }
                    field = Some((name.clone(), scalar(v)?));
                }
            }
            let o = Object::new(Some(proto));
            if let Some((name, v)) = field {
                o.borrow_mut().props.insert(name, Property::plain(v));
            }
            i.global
                .borrow_mut()
                .props
                .get_mut(key)?
                .set_value(Value::Obj(o));
        }
        Some(result)
    }
}

pub(crate) fn compile(i: &Interp, c: &Chunk) -> Option<Box<Code>> {
    if c.uses_this()
        || !link::eligible(c)
        || c.jit_frame().0 > 4
        || !c.jit_ops().iter().any(|op| matches!(op, Op::New(..)))
        || i.multi_realm()
        || !i.proxies.is_empty()
        || !i.array_prototypes_unshadowed()
        || std::env::var_os("LUMEN_JIT_NO_GRAPH").is_some()
    {
        return None;
    }
    let log = std::env::var_os("LUMEN_JIT_GRAPH_LOG").is_some();
    let model = link::Model::build(i, c)?;
    let loops = |f: &Chunk| {
        f.jit_ops()
            .iter()
            .enumerate()
            .any(|(pc, op)| matches!(op, Op::Jump(t) if *t as usize <= pc))
    };
    if !loops(c)
        && !model
            .bodies
            .iter()
            .any(|b| matches!(b, Some(link::Body::Js(f)) if loops(f)))
    {
        return None;
    }
    if log {
        eprintln!(
            "[graph] {:?} objects={} fields={:?}",
            c.jit_slot_names(),
            model.objects.len(),
            model.fields
        );
    }
    let trace = emit::trace::plan(&model, c, log);
    let bytes = emit::generate(&model, c, log, None, trace.as_ref())
        .or_else(|| emit::generate(&model, c, log, None, None))?;
    if log {
        eprintln!("[graph] compiled {} bytes", bytes.len());
    }
    let mem = unsafe { sys::alloc_exec(bytes.as_ptr(), bytes.len()) };
    if mem.is_null() {
        return None;
    }
    Some(Box::new(Code {
        mem,
        len: bytes.len(),
        guards: model.guards,
        globals: model.globals.into_keys().collect(),
        output: model.output,
        fields: model.fields,
        params: c.jit_frame().0,
        arena: RefCell::new(model.arena),
        log,
        reported: Default::default(),
    }))
}

#[cfg(test)]
mod tests;
