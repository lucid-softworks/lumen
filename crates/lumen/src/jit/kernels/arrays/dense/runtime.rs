use super::*;
use crate::value::{Callable, Exotic, Gc};
use std::{mem::ManuallyDrop, rc::Rc};
fn integer(n: f64) -> Option<i32> {
    let x = n as i32;
    ((x as f64).to_bits() == n.to_bits()).then_some(x)
}

fn object(v: &Value) -> Option<&Gc> {
    if let Value::Obj(o) = v {
        Some(o)
    } else {
        None
    }
}
fn length(o: &Gc) -> Option<usize> {
    let b = o.try_borrow().ok()?;
    if !b.ic_plain.get() || !matches!(b.exotic, Exotic::Array) {
        return None;
    }
    let Value::Num(n) = b.props.length_property()?.value() else {
        return None;
    };
    super::super::natural(n)
}

struct Array {
    // Keep borrowed mirrors rooted until the synchronous kernel returns.
    // Only private copies can receive speculative stores.
    owner: Gc,
    base: *const f64,
    copy: Vec<f64>,
    write: bool,
}

#[derive(Default)]
struct Buffers {
    arrays: Vec<Array>,
    tables: Vec<Vec<*const f64>>,
    // A matrix may have thousands of distinct rows. Keep the small
    // linear scan for plain vectors and index larger transactions.
    owners: Option<crate::fasthash::FastMap<usize, usize>>,
    elements: usize,
}
impl Buffers {
    fn snapshot(&mut self, o: &Gc, write: bool) -> Option<*const f64> {
        // Reuse read-only rows. Reject writable aliases across distinct
        // roots. Reads and writes via one root use the same backing store.
        let owner = Rc::as_ptr(o) as usize;
        let existing = match &self.owners {
            Some(ids) => ids.get(&owner).map(|&id| &self.arrays[id]),
            None => self.arrays.iter().find(|a| Rc::ptr_eq(&a.owner, o)),
        };
        if let Some(array) = existing {
            return (!array.write && !write).then_some(array.base);
        }
        let len = length(o)?;
        self.elements += len;
        if self.elements > 1 << 23 || self.arrays.len() >= 4096 {
            return None;
        }
        // Preserve the exclusive-borrow guard for the later commit.
        let mut b = o.try_borrow_mut().ok()?;
        let mut copy = Vec::new();
        let base = if let Some(input) = b.props.numeric_prefix(len) {
            if write {
                copy = input.to_vec();
                copy.as_mut_ptr().cast_const()
            } else {
                // No user code or structural mutation can run during input
                // collection or the kernel. Aliasing outputs are rejected.
                input.as_ptr()
            }
        } else {
            // Resolve packed vs indexed storage once for the whole prefix.
            // Packed numbers are IEEE doubles with canonical NaNs. All
            // object and primitive tags lie above that range in magnitude.
            copy.reserve_exact(len);
            if !b.props.all_indexed_data(len, |_, p| {
                let bits = p.packed_bits();
                if (write && !p.writable())
                    || bits & (u64::MAX >> 1) >= crate::value::PACK_UNDEFINED
                {
                    return false;
                }
                copy.push(f64::from_bits(bits));
                true
            }) {
                return None;
            }
            // The input is already a snapshot of every indexed value.
            // Reuse its allocation on future kernel entries. Writes
            // always remain private until the transaction commits.
            if !write && b.props.promote_numeric_input(&mut copy) {
                b.props.numeric_prefix(len)?.as_ptr()
            } else {
                copy.as_mut_ptr().cast_const()
            }
        };
        if let Some(ids) = &mut self.owners {
            ids.insert(owner, self.arrays.len());
        }
        self.arrays.push(Array {
            owner: o.clone(),
            base,
            copy,
            write,
        });
        Some(base)
    }
    fn rows(&mut self, o: &Gc, slot: &mut Slot) -> Option<()> {
        let len = length(o)?;
        if len > 4096 {
            return None;
        }
        let b = o.try_borrow().ok()?;
        if len > 16 && self.owners.is_none() {
            let mut ids = crate::fasthash::FastMap::default();
            ids.reserve(self.arrays.len() + len);
            for (id, a) in self.arrays.iter().enumerate() {
                ids.insert(Rc::as_ptr(&a.owner) as usize, id);
            }
            self.owners = Some(ids);
            self.arrays.reserve(len);
        }
        let mut table = Vec::with_capacity(len);
        for k in 0..len {
            let p = b.props.get_index(k as u32)?;
            if p.accessor() {
                return None;
            }
            let v = p.value();
            let row = object(&v)?;
            let cols = length(row)? as u32;
            if k > 0 && cols != slot.columns {
                return None;
            }
            slot.columns = cols;
            table.push(self.snapshot(row, false)?);
        }
        slot.payload = table.as_ptr() as u64;
        slot.len = len as u32;
        self.tables.push(table);
        Some(())
    }
}
#[cfg(lumen_x64)]
type Kernel = extern "sysv64" fn(*mut Slot) -> u8;
#[cfg(lumen_arm64)]
type Kernel = extern "C" fn(*mut Slot) -> u8;
#[cfg(lumen_arm64)]
pub(super) unsafe extern "C" fn run(raw: *mut JitCtx, p: *const Guards, kernel: Kernel) -> u32 {
    let Guards::Dense(plan) = &*p else { return 0 };
    u32::from(execute(&mut *raw, plan, kernel).is_some())
}
#[cfg(lumen_x64)]
pub(super) unsafe extern "sysv64" fn run(raw: *mut JitCtx, p: *const Guards, kernel: Kernel) -> u8 {
    let Guards::Dense(plan) = &*p else { return 0 };
    execute(&mut *raw, plan, kernel).is_some() as u8
}
fn execute(ctx: &mut JitCtx, plan: &Plan, kernel: Kernel) -> Option<()> {
    let i = unsafe { &*ctx.interp };
    if ctx.opstat_enabled
        || ctx.callstat_enabled
        || ctx.env_raw.is_null()
        || i.multi_realm()
        || !i.proxies.is_empty()
    {
        return None;
    }
    let c = unsafe { &*ctx.chunk };
    let locals = unsafe { std::slice::from_raw_parts_mut(ctx.slots, ctx.n_slots) };
    let env = ManuallyDrop::new(unsafe { Rc::from_raw(ctx.env_raw.cast()) });
    let mut buffers = Buffers::default();
    let mut frame = Vec::with_capacity(plan.0.len());
    for input in &plan.0 {
        let v = match input.root {
            Root::Local(k) => locals.get(k as usize)?.clone(),
            Root::Name(key, n) => c
                .name_ic_hit(i, &env, n)
                .or_else(|| c.name_ic_fill(i, &env, key, n))?,
        };
        let mut slot = Slot::default();
        match input.kind {
            Kind::Unknown => return None,
            Kind::Abs(key) => {
                let o = object(&v)?;
                let b = o.try_borrow().ok()?;
                if !i.ordinary_get_ptr(Rc::as_ptr(o) as usize)
                    || !matches!(b.exotic, Exotic::None)
                    || !b.ic_plain.get()
                {
                    return None;
                }
                let p = b.props.get(c.jit_name(key))?;
                if p.accessor() {
                    return None;
                }
                let f = p.value();
                if !matches!(object(&f)?.try_borrow().ok()?.call,Callable::Native(fnptr) if fnptr as usize==crate::builtins::nf_math_abs as *const () as usize)
                {
                    return None;
                }
            }
            Kind::Int | Kind::Float => {
                if !input.output || input.required {
                    let Value::Num(n) = v else { return None };
                    slot.payload = if input.kind == Kind::Int {
                        integer(n)? as u32 as u64
                    } else {
                        n.to_bits()
                    };
                    slot.assigned = 1;
                }
            }
            Kind::Array(write) => {
                let o = object(&v)?;
                slot.len = length(o)? as u32;
                slot.payload = buffers.snapshot(o, write)? as u64;
            }
            Kind::Rows => buffers.rows(object(&v)?, &mut slot)?,
        }
        slot.vector_len = if input.kind == Kind::Rows {
            slot.columns
        } else {
            slot.len
        }
        .saturating_sub(3);
        frame.push(slot);
    }
    if kernel(frame.as_mut_ptr()) == 0 {
        return None;
    }
    #[cfg(test)]
    HITS.set(HITS.get() + 1);
    // No user code or structural mutation can intervene between validation
    // and commit. Use the normal setter to maintain packed and mirror state.
    for array in buffers.arrays {
        if array.write {
            let mut b = array.owner.borrow_mut();
            for (k, n) in array.copy.into_iter().enumerate() {
                assert!(b.props.set_index_value(k as u32, Value::Num(n)).is_ok());
            }
        }
    }
    for (input, slot) in plan.0.iter().zip(frame) {
        if input.output && slot.assigned != 0 {
            let Root::Local(k) = input.root else {
                unreachable!()
            };
            locals[k as usize] = Value::Num(if input.kind == Kind::Int {
                slot.payload as i32 as f64
            } else {
                f64::from_bits(slot.payload)
            });
        }
    }
    Some(())
}

#[test]
fn dense_inputs_borrow_the_mirror_and_outputs_stay_private() {
    let engine = crate::Engine::new();
    let Value::Obj(array) = engine.interp.make_array(vec![Value::Num(2.5); 64]) else {
        panic!()
    };
    let ptr = array.borrow().props.numeric_prefix(64).unwrap().as_ptr();
    let mut reads = Buffers::default();
    assert_eq!(reads.snapshot(&array, false), Some(ptr));
    assert_eq!(reads.snapshot(&array, false), Some(ptr));
    assert!(reads.arrays[0].copy.is_empty());
    assert!(reads.snapshot(&array, true).is_none());
    drop(reads);

    let mut writes = Buffers::default();
    assert_ne!(writes.snapshot(&array, true).unwrap(), ptr);
    assert!(writes.snapshot(&array, false).is_none());
    writes.arrays[0].copy[3] = 4.0;
    drop(writes);
    assert_eq!(array.borrow().props.mirror_get(3), Some(2.5));

    let Value::Obj(mixed) = engine
        .interp
        .make_array(vec![Value::Num(3.0), Value::Obj(array)])
    else {
        panic!()
    };
    assert!(Buffers::default().snapshot(&mixed, false).is_none());
}
