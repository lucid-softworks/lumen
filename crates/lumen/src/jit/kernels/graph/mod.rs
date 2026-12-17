//! Native calls over private object graphs. A region starts with fresh
//! records or a snapshot of a uniquely owned graph. Generated code cannot
//! call back into JS. Unsupported operations discard the working copy
//! before any fields or captured bindings are published.
mod emit;
mod link;
pub(crate) mod private;
mod records;
mod setup;

#[cfg(lumen_arm64)]
use super::integer::Asm;
#[cfg(lumen_x64)]
use super::Asm;
use super::{sys, Chunk, Op, UpdKind};
#[cfg(lumen_x64)]
type Entry = unsafe extern "sysv64" fn(*mut i32) -> i32;
#[cfg(lumen_arm64)]
type Entry = unsafe extern "C" fn(*mut i32) -> i32;
#[cfg(lumen_x64)]
type PrivateEntry = unsafe extern "sysv64" fn(*mut u64, i32) -> i64;
#[cfg(lumen_arm64)]
type PrivateEntry = unsafe extern "C" fn(*mut u64, i32) -> i64;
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
// In persistent regions [INT, MISS) indexes opaque objects, [TEXT,
// FRACTION) holds pending number-to-string conversions, and the next
// INT words encode exact positive multiples of 2^-28 below one.
const TEXT: i32 = 0x2000_0000 - 8;
const EMPTY: i32 = NULL - 2;
const MISS: i32 = TEXT - 1;
const FRACTION: i32 = TEXT + INT;
const _: () = assert!(FRACTION + INT < TRUE);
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
    records: Option<records::Plan>,
    setup: Option<RefCell<setup::Setup>>,
    pub(crate) local_only: bool,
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
    #[cfg(test)]
    pub(crate) fn run(&self, i: &Interp, args: &[Value]) -> Option<Value> {
        self.run_call(i, &Value::Undefined, args)
    }
    pub(crate) fn run_call(&self, i: &Interp, receiver: &Value, args: &[Value]) -> Option<Value> {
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
        // Most persistent graphs are tied to one owner. Reject a different
        // receiver or an unrepresentable argument before walking dependencies.
        // Only private frame slots are touched before the remaining guards.
        arena[OUT] = MISS;
        arena[2] = 0; // No address metadata survives across invocations.
        let frame = ((END - REF) as usize) / 4;
        arena[frame] = UNDEF;
        // Frame slot zero is this. Other slots are the arguments in order.
        // Only the exact owner linked at compile time may use the root ID.
        let owner_slot = self.records.as_ref().and_then(|p| p.owner_slot);
        if let Some(slot) = owner_slot {
            let input = if slot == 0 {
                receiver
            } else {
                args.get(slot - 1)?
            };
            let Value::Obj(o) = input else { return None };
            if self.guards[self.records.as_ref()?.owner].object.as_ptr() != Rc::as_ptr(o) {
                return None;
            }
            arena[frame + slot] = FRESH;
        }
        for (idx, v) in args.iter().enumerate() {
            if owner_slot == Some(idx + 1) {
                continue;
            }
            if !matches!(
                v,
                Value::Undefined | Value::Num(_) | Value::Bool(_) | Value::Null
            ) {
                return None;
            }
            arena[frame + 1 + idx] = word(v)?;
        }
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
                        if self.records.is_some() && matches!(n, TEXT | EMPTY) {
                            return None;
                        }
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
        // SAFETY: the emitter uses a private bounded arena, and can call
        // only labels within its own code. The allocation lives with self.
        let entry: Entry = unsafe { std::mem::transmute(self.mem) };
        if let Some(plan) = &self.records {
            return plan.run(i, self, &mut arena, entry);
        }
        let result = if let Some(setup) = &self.setup {
            setup.borrow_mut().run(&mut arena, entry)
        } else {
            unsafe { entry(arena.as_mut_ptr()) }
        };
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

#[cfg(test)]
pub(crate) fn compile(i: &Interp, c: &Chunk) -> Option<Box<Code>> {
    compile_call(i, c, &Value::Undefined, &[])
}

// A method defined in a class or module can share this path when it
// only depends on the receiver and the explicit inputs. Never resolve
// a captured name against the global object.
pub(crate) fn local_inputs(c: &Chunk) -> bool {
    !c.jit_ops().iter().any(|op| {
        matches!(
            op,
            Op::LoadName(..) | Op::LoadNameForCall(..) | Op::StoreNameCached(..)
        )
    })
}

pub(crate) fn compile_call(
    i: &Interp,
    c: &Chunk,
    receiver: &Value,
    args: &[Value],
) -> Option<Box<Code>> {
    let ops = c.jit_ops();
    let loops = |f: &Chunk| {
        f.jit_ops()
            .iter()
            .enumerate()
            .any(|(pc, op)| matches!(op, Op::Jump(t) if *t as usize <= pc))
    };
    let local_owner = if c.uses_this() {
        let Value::Obj(o) = receiver else { return None };
        Some((0, o))
    } else {
        args.iter().enumerate().find_map(|(idx, v)| match v {
            Value::Obj(o) => Some((idx + 1, o)),
            _ => None,
        })
    };
    let persistent = local_owner.is_some() || !ops.iter().any(|op| matches!(op, Op::New(..)));
    if !link::eligible(c)
        || c.jit_frame().0 > 4
        || (persistent
            && (!ops.iter().any(|op| {
                matches!(
                    op,
                    Op::UpdateLocal(..)
                        | Op::UpdateProp(..)
                        | Op::SetPropDrop(..)
                        | Op::SetPropThisDrop(..)
                        | Op::SetPropLocalDrop(..)
                        | Op::GetPropLocal(..)
                        | Op::GetPropThis(..)
                )
            }) || !loops(c)
                || (local_owner.is_none()
                    && !ops
                        .windows(2)
                        .any(|w| matches!(w, [Op::LoadName(..), Op::GetMethod(..)])))))
        || i.multi_realm()
        || !i.proxies.is_empty()
        || !i.array_prototypes_unshadowed()
        || std::env::var_os("LUMEN_JIT_NO_GRAPH").is_some()
    {
        return None;
    }
    let log = std::env::var_os("LUMEN_JIT_GRAPH_LOG").is_some();
    let mut model = link::Model::build(i, c, persistent, local_owner.map(|(_, o)| o))?;
    let records = if persistent {
        Some(records::Plan::build(
            &mut model,
            local_owner.map(|(slot, _)| slot),
        )?)
    } else {
        None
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
    let trace = if persistent {
        None
    } else {
        emit::trace::plan(&model, c, log)
    };
    let boundary = if !persistent && trace.is_none() {
        setup::boundary(c)
    } else {
        None
    };
    let setup = boundary.map(|end| RefCell::new(setup::Setup::new(&mut model, c, end)));
    let bytes = emit::generate(&model, c, log, None, trace.as_ref(), boundary)
        .or_else(|| emit::generate(&model, c, log, None, None, boundary))?;
    if log {
        eprintln!("[graph] compiled {} bytes", bytes.len());
    }
    let mem = unsafe { sys::alloc_exec(bytes.as_ptr(), bytes.len()) };
    if mem.is_null() {
        return None;
    }
    Some(Box::new(Code {
        local_only: persistent && local_inputs(c),
        records,
        setup,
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
