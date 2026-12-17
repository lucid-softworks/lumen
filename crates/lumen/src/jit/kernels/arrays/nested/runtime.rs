//! Resolve dependencies, prepare the private frame and publish successful
//! execution. No JavaScript runs between validation and publication.
use super::*;
use crate::{
    interpreter::Interp,
    value::{Exotic, Gc},
};
use std::{mem::ManuallyDrop, rc::Rc};
pub(super) fn integer(n: f64) -> Option<i32> {
    // SSE2 is baseline on x86-64. The indefinite result on overflow
    // can only round-trip for the valid input i32::MIN.
    #[cfg(lumen_x64)]
    use std::arch::x86_64::{_mm_cvttsd_si32, _mm_set_sd};
    #[cfg(lumen_arm64)]
    let v = n as i32;
    #[cfg(lumen_x64)]
    let v = unsafe { _mm_cvttsd_si32(_mm_set_sd(n)) };
    ((v as f64).to_bits() == n.to_bits()).then_some(v)
}
// Check the exact bit pattern of the round trip, including the sign
// bit of zero. Never expose a partially converted input on failure.
#[cfg(lumen_x64)]
#[target_feature(enable = "avx2")]
unsafe fn convert_blocks(src: &[f64], dst: &mut [i32]) -> Option<()> {
    use std::arch::x86_64::*;
    let mut valid = _mm256_set1_epi64x(-1);
    for (from, to) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        let x = _mm256_loadu_pd(from.as_ptr());
        let words = _mm256_cvttpd_epi32(x);
        let round = _mm256_cvtepi32_pd(words);
        valid = _mm256_and_si256(
            valid,
            _mm256_cmpeq_epi64(_mm256_castpd_si256(x), _mm256_castpd_si256(round)),
        );
        _mm_storeu_si128(to.as_mut_ptr().cast(), words);
    }
    (_mm256_movemask_epi8(valid) == -1).then_some(())
}
fn convert(src: &[f64], dst: &mut [i32]) -> Option<()> {
    debug_assert_eq!(src.len(), dst.len());
    #[cfg(lumen_arm64)]
    let done = {
        use std::arch::aarch64::*;
        // Compare the bits after narrowing, including negative zero and
        // out-of-range values. No writes escape the scratch frame on failure.
        for (from, to) in src.chunks_exact(2).zip(dst.chunks_exact_mut(2)) {
            // SAFETY: each pair is in bounds. NEON is baseline on ARM64.
            unsafe {
                let x = vld1q_f64(from.as_ptr());
                let words = vmovn_s64(vcvtq_s64_f64(x));
                let round = vcvtq_f64_s64(vmovl_s32(words));
                let same = vceqq_u64(vreinterpretq_u64_f64(x), vreinterpretq_u64_f64(round));
                if vminvq_u32(vreinterpretq_u32_u64(same)) != u32::MAX {
                    return None;
                }
                vst1_s32(to.as_mut_ptr(), words);
            }
        }
        src.len() / 2 * 2
    };
    #[cfg(lumen_x64)]
    let mut done = 0;
    #[cfg(lumen_x64)]
    if src.len() >= 8 && std::is_x86_feature_detected!("avx2") {
        unsafe { convert_blocks(src, dst)? };
        done = src.len() / 4 * 4;
    }
    for (to, &from) in dst[done..].iter_mut().zip(&src[done..]) {
        *to = integer(from)?
    }
    Some(())
}
fn object(v: &Value) -> Option<&Gc> {
    if let Value::Obj(o) = v {
        Some(o)
    } else {
        None
    }
}
#[cfg(lumen_arm64)]
type Kernel = extern "C" fn(*mut i32) -> u8;
#[cfg(lumen_x64)]
type Kernel = extern "sysv64" fn(*mut i32) -> u8;
crate::jit::kernels::kernel! {
pub(super) unsafe fn run(
    raw: *mut JitCtx,
    p: *const Guards,
    kernel: Kernel,
) -> u8 {
    let Guards::Nested(plan) = &*p else {
        return 0;
    };
    let ctx = &mut *raw;
    if ctx.opstat_enabled || ctx.callstat_enabled {
        return 0;
    }
    let frame = Frame {
        interp: &*ctx.interp,
        chunk: &*ctx.chunk,
        env_raw: ctx.env_raw,
        this_val: &*ctx.this_raw,
    };
    execute(
        &frame,
        std::slice::from_raw_parts_mut(ctx.slots, ctx.n_slots),
        plan,
        kernel,
    )
    .unwrap_or(0)
}
}
struct Frame<'a> {
    interp: &'a Interp,
    chunk: &'a crate::bytecode::Chunk,
    env_raw: *const u8,
    this_val: &'a Value,
}
// The caller's inline cache validated the realm, environment, callee
// and code lifetime. A whole function returning undefined can operate
// directly on borrowed arguments without allocating its inline frames.
pub(crate) unsafe fn direct(
    i: &Interp,
    ic: &crate::bytecode::CallIc,
    this_val: &Value,
    slots: &mut [Value],
) -> bool {
    #[cfg(lumen_x64)]
    let guards = &(*ic.code)._array_guards;
    #[cfg(lumen_arm64)]
    let guards = &(*ic.code)._array_plans;
    let Some(Guards::Nested(p)) = guards.first().map(Box::as_ref) else {
        return false;
    };
    let Some(offset) = p.entry else {
        return false;
    };
    let kernel = std::mem::transmute::<*const u8, Kernel>(ic.code_mem.add(offset));
    let frame = Frame {
        interp: i,
        chunk: &*ic.chunk_raw,
        env_raw: ic.env.cast(),
        this_val,
    };
    let hit = execute(&frame, slots, p, kernel).is_some();
    #[cfg(all(test, lumen_arm64))]
    if hit {
        DIRECT_HITS.set(DIRECT_HITS.get() + 1);
    }
    hit
}
// Group ordinary own-property reads by shape. Each access still reads
// the live value and descriptor. No pointer or JavaScript value survives
// a call, and inherited reads check both ends of the prototype edge.
pub(super) struct Access {
    simple: bool,
    scope: usize,
    numeric_roots: Vec<usize>,
    writes: Vec<(usize, usize, usize)>,
    groups: Vec<Group>,
    roots: Vec<usize>,
    distinct: Vec<(usize, usize)>,
}
struct Group {
    base: usize,
    shape: u32,
    proto: Option<u32>,
    reads: Vec<Read>,
}
struct Read {
    id: u16,
    slot: u32,
    inherited: bool,
    write: bool,
    numeric: bool,
    method: Option<usize>,
}
impl Access {
    fn derive(ctx: &Frame, p: &Plan, values: &[Value]) -> Option<Self> {
        let c = ctx.chunk;
        let mut groups = vec![];
        let mut writes = vec![];
        let mut roots = vec![];
        let mut distinct = vec![];
        for (base, input) in p.inputs.iter().enumerate() {
            match input {
                Input::Characters(..) => return None,
                Input::Field(..) => {}
                _ => roots.push(base),
            }
            let mut group = None;
            for (id, input) in p.inputs.iter().enumerate() {
                let Input::Field(receiver, key) = *input else {
                    continue;
                };
                if receiver != base {
                    continue;
                }
                let b = object(&values[base])?.try_borrow().ok()?;
                let g = group.get_or_insert_with(|| Group {
                    base,
                    shape: b.props.shape(),
                    proto: None,
                    reads: vec![],
                });
                let name = c.jit_name(key);
                let write = p.fields.iter().any(|x| x.2 == id);
                let read = |slot: usize, inherited| Read {
                    id: id as u16,
                    slot: slot as u32,
                    inherited,
                    write,
                    numeric: p.numbers.contains(&id),
                    method: p.methods.iter().find(|x| x.1 == id).map(|x| x.2),
                };
                if let Some(slot) = b.props.slot_of(name) {
                    if write {
                        writes.push((base, slot, id));
                    }
                    g.reads.push(read(slot, false));
                } else {
                    if write {
                        return None;
                    }
                    let proto = b.proto.as_ref()?.try_borrow().ok()?;
                    g.proto = Some(proto.props.shape());
                    g.reads.push(read(proto.props.slot_of(name)?, true));
                }
                for &(other, k, field) in &p.fields {
                    if id != field && c.jit_name(k) == name {
                        if b.props.slot_of(name).is_none() {
                            return None;
                        }
                        if !distinct.contains(&(base, other)) {
                            distinct.push((base, other));
                        }
                    }
                }
            }
            if let Some(g) = group {
                groups.push(g);
            }
        }
        let scope = p
            .methods
            .iter()
            .map(|x| x.3)
            .find(|&env| env != 0)
            .unwrap_or(0);
        Some(Self {
            scope,
            numeric_roots: roots
                .iter()
                .copied()
                .filter(|id| p.numbers.contains(id))
                .collect(),
            simple: p.methods.iter().all(|&(r, f, _, env)| {
                matches!(p.inputs[f], Input::Field(..))
                    && (env == 0 || env == scope)
                    && r.is_none_or(|id| groups.iter().any(|g| g.base == id))
            }) && p.methods.iter().all(|&(_, f, expected, _)| {
                !p.numbers.contains(&f) && p.methods.iter().all(|x| x.1 != f || x.2 == expected)
            }),
            groups,
            writes,
            roots,
            distinct,
        })
    }
    // Closed, numeric whole-function regions need no tagged result
    // slots. Load directly into the scratch frame and keep only owners
    // of object inputs. A shape miss retries the descriptor path.
    fn dense(
        &self,
        ctx: &Frame,
        p: &Plan,
        slots: &[Value],
        env: &crate::interpreter::Env,
        data: &mut [i32],
        kernel: Kernel,
    ) -> Option<u8> {
        const CAP: usize = 48;
        if self.scope != 0 && ctx.env_raw as usize != self.scope
            || p.inputs.len() > CAP
            || !self.simple
            || !p.floats.is_empty()
            || !p.floor.is_empty()
        {
            return None;
        }
        let i = ctx.interp;
        let mut owners: [Option<Gc>; CAP] = [const { None }; CAP];
        for &id in &self.roots {
            let v = match p.inputs[id] {
                Input::Local(k) => slots.get(k as usize)?.clone(),
                Input::This => ctx.this_val.clone(),
                Input::Name(_, n) => ctx.chunk.name_ic_hit(i, env, n)?,
                _ => return None,
            };
            match v {
                Value::Obj(o) => owners[id] = Some(o),
                Value::Num(n) => data[id + 1] = integer(n)?,
                _ => return None,
            }
        }
        for g in &self.groups {
            let o = owners[g.base].as_ref()?.clone();
            let b = o.try_borrow().ok()?;
            if b.props.shape() != g.shape
                || !b.ic_plain.get()
                || !matches!(b.exotic, Exotic::None)
                || !i.ordinary_get_ptr(Rc::as_ptr(&o) as usize)
            {
                return None;
            }
            let proto = if let Some(shape) = g.proto {
                let r = b.proto.as_ref()?;
                let h = r.try_borrow().ok()?;
                if h.props.shape() != shape
                    || !h.ic_plain.get()
                    || !matches!(h.exotic, Exotic::None)
                    || !i.ordinary_get_ptr(Rc::as_ptr(r) as usize)
                {
                    return None;
                }
                Some(h)
            } else {
                None
            };
            for read in &g.reads {
                let holder = if read.inherited { proto.as_ref()? } else { &b };
                let prop = &holder.props.entry_at(read.slot as usize)?.1;
                if prop.accessor()
                    || read.write
                        && (!prop.writable()
                            || Rc::ptr_eq(&o, &i.global)
                            || i.class_info.contains_key(&(Rc::as_ptr(&o) as usize)))
                {
                    return None;
                }
                let id = read.id as usize;
                if read.numeric {
                    data[id + 1] = integer(f64::from_bits(prop.packed_bits()))?;
                } else if let Some(expected) = read.method {
                    if prop.object_identity()? != expected {
                        return None;
                    }
                } else {
                    let Value::Obj(child) = prop.value() else {
                        return None;
                    };
                    owners[id] = Some(child);
                }
            }
        }
        let get = |id: usize| owners[id].as_ref();
        for &id in &self.numeric_roots {
            if get(id).is_some() {
                return None;
            }
        }
        for &id in &p.nonnull {
            get(id)?;
        }
        for &id in &p.maximum {
            if !matches!(get(id)?.try_borrow().ok()?.call,crate::value::Callable::Native(func) if func as usize==crate::builtins::nf_math_max as *const () as usize)
            {
                return None;
            }
        }
        for &(a, b) in &self.distinct {
            if Rc::ptr_eq(get(a)?, get(b)?) {
                return None;
            }
        }
        let mut views = [([std::ptr::null_mut::<u8>(); 3], 0); ARRAYS];
        data[LIMIT - 3 * ARRAYS..LIMIT + 2 * p.locals.len()].fill(0);
        data[0] = 1 << 20;
        for (j, &(id, write)) in p.arrays.iter().enumerate() {
            let o = get(id)?;
            for &(prev, _) in &p.arrays[..j] {
                if Rc::ptr_eq(o, get(prev)?) {
                    return None;
                }
            }
            let mut b = o.try_borrow_mut().ok()?;
            if !b.ic_plain.get() || !matches!(b.exotic, Exotic::Array) {
                return None;
            }
            let n = f64::from_bits(b.props.length_property()?.packed_bits());
            let len = super::super::natural(n)?.min(WIDTH);
            if write {
                data[LIMIT - 3 * ARRAYS + j] = WIDTH as i32;
            }
            let base = BASE + j * WIDTH;
            data[LIMIT - ARRAYS + j] = len as i32;
            data[LIMIT - 2 * ARRAYS + j] = base as i32;
            // Empty outputs have no mirror to borrow. As with later growth,
            // validate the prototype and descriptors before committing any
            // writes. Reads still see length zero until the kernel stores.
            if len == 0 && write {
                continue;
            }
            let view = b.props.jit_numeric_range(0, len, write)?;
            let src = unsafe { std::slice::from_raw_parts(view[0].cast::<f64>(), len) };
            convert(src, &mut data[base..][..len])?;
            views[j] = (view, if write { len } else { 0 });
        }
        if kernel(data.as_mut_ptr()) == 0 {
            return Some(0);
        }
        for (j, &(id, write)) in p.arrays.iter().enumerate() {
            if write && data[LIMIT - ARRAYS + j] as usize > views[j].1 && !can_grow(i, get(id)?) {
                return Some(0);
            }
        }
        #[cfg(test)]
        HITS.set(HITS.get() + 1);
        for &(base, slot, id) in &self.writes {
            let mut b = get(base).unwrap().borrow_mut();
            b.props
                .entry_at_mut(slot)
                .unwrap()
                .1
                .set_mirrored_int(data[1 + id]);
        }
        for (j, &(view, len)) in views[..p.arrays.len()].iter().enumerate() {
            publish(view, &data[BASE + j * WIDTH..][..len]);
            if p.arrays[j].1 && data[LIMIT - ARRAYS + j] as usize > len {
                extend(
                    get(p.arrays[j].0).unwrap(),
                    len,
                    &data[BASE + j * WIDTH..][..data[LIMIT - ARRAYS + j] as usize],
                );
            }
        }
        Some(1)
    }
    fn read(
        &self,
        ctx: &Frame,
        p: &Plan,
        values: &mut Vec<Value>,
        slots: &[Value],
        env: &crate::interpreter::Env,
    ) -> Option<()> {
        let c = ctx.chunk;
        let i = ctx.interp;
        values.resize(p.inputs.len(), Value::Undefined);
        for &id in &self.roots {
            values[id] = match p.inputs[id] {
                Input::Local(k) => slots.get(k as usize)?.clone(),
                Input::This => ctx.this_val.clone(),
                Input::Name(key, n) => c
                    .name_ic_hit(i, env, n)
                    .or_else(|| c.name_ic_fill(i, env, key, n))?,
                _ => return None,
            };
        }
        for g in &self.groups {
            let o = object(&values[g.base])?.clone();
            let b = o.try_borrow().ok()?;
            if b.props.shape() != g.shape
                || !b.ic_plain.get()
                || !matches!(b.exotic, Exotic::None)
                || !i.ordinary_get_ptr(Rc::as_ptr(&o) as usize)
            {
                return None;
            }
            let proto = if let Some(shape) = g.proto {
                let r = b.proto.as_ref()?;
                let h = r.try_borrow().ok()?;
                if h.props.shape() != shape
                    || !h.ic_plain.get()
                    || !matches!(h.exotic, Exotic::None)
                    || !i.ordinary_get_ptr(Rc::as_ptr(r) as usize)
                {
                    return None;
                }
                Some(h)
            } else {
                None
            };
            for &Read {
                id,
                slot,
                inherited,
                write,
                numeric,
                ..
            } in &g.reads
            {
                let slot = slot as usize;
                let id = id as usize;
                let holder = if inherited { proto.as_ref()? } else { &b };
                let prop = &holder.props.entry_at(slot)?.1;
                if prop.accessor()
                    || write
                        && (!prop.writable()
                            || Rc::ptr_eq(&o, &i.global)
                            || i.class_info.contains_key(&(Rc::as_ptr(&o) as usize)))
                {
                    return None;
                }
                // A NaN-boxed reference also decodes as NaN. The exact
                // integer round trip rejects it before entering native code.
                let v = if numeric {
                    Value::Num(f64::from_bits(prop.packed_bits()))
                } else {
                    prop.value()
                };
                // The roots and receiver groups partition the input IDs.
                debug_assert!(matches!(values[id], Value::Undefined));
                unsafe { std::ptr::write(&mut values[id], v) };
            }
        }
        for &(a, b) in &self.distinct {
            if Rc::ptr_eq(object(&values[a])?, object(&values[b])?) {
                return None;
            }
        }
        Some(())
    }
}
fn can_grow(i: &Interp, o: &Gc) -> bool {
    let Ok(b) = o.try_borrow() else { return false };
    b.extensible
        && b.props.length_property().is_some_and(|p| p.writable())
        && b.proto
            .as_ref()
            .is_some_and(|p| Rc::ptr_eq(p, &i.array_proto))
        && i.array_prototypes_unshadowed()
}
fn extend(o: &Gc, old: usize, words: &[i32]) {
    let mut b = o.borrow_mut();
    if old != 0 || !b.props.jit_init_integers(words) {
        for (index, &word) in words.iter().enumerate().skip(old) {
            let prop = crate::value::Property::plain(Value::Num(f64::from(word)));
            if let Err(prop) = b.props.try_append_element(index as u32, prop) {
                b.props.insert(crate::value::index_key(index), prop);
            }
        }
    }
    b.props
        .get_mut("length")
        .unwrap()
        .set_value(Value::Num(words.len() as f64));
}
#[inline]
fn publish(view: [*mut u8; 3], words: &[i32]) {
    for (k, &word) in words.iter().enumerate() {
        unsafe {
            *view[0].cast::<f64>().add(k) = f64::from(word);
            let slot = *view[1].cast::<u32>().add(k) as usize;
            (*view[2]
                .cast::<(Rc<str>, crate::value::Property)>()
                .add(slot))
            .1
            .set_mirrored_int(word);
        }
    }
}
// Back off on repeated whole-function misses, including a cold call
// reached late in a loop. Re-probe periodically as input types change.
fn execute(ctx: &Frame, slots: &mut [Value], plan: &Plan, kernel: Kernel) -> Option<u8> {
    use std::sync::atomic::Ordering::Relaxed;
    if plan.entry.is_none() {
        return attempt(ctx, slots, plan, kernel);
    }
    let misses = plan.misses.load(Relaxed);
    if misses >= 4 {
        plan.misses
            .store(if misses >= 67 { 0 } else { misses + 1 }, Relaxed);
        return None;
    }
    let result = attempt(ctx, slots, plan, kernel);
    if result.is_none() {
        plan.misses.store(misses + 1, Relaxed)
    } else if misses != 0 {
        plan.misses.store(0, Relaxed)
    }
    result
}
fn attempt(ctx: &Frame, slots: &mut [Value], plan: &Plan, kernel: Kernel) -> Option<u8> {
    let i = ctx.interp;
    if ctx.env_raw.is_null() || i.multi_realm() || !i.proxies.is_empty() {
        return None;
    }
    let c = ctx.chunk;
    let env = ManuallyDrop::new(unsafe { Rc::from_raw(ctx.env_raw.cast()) });

    if plan.entry.is_some() {
        if let Some(access) = plan.access.get() {
            if let Some(result) = BUFFER.with(|buffer| {
                let mut data = buffer.try_borrow_mut().ok()?;
                data.resize(WORDS, 0);
                access.dense(ctx, plan, slots, &env, &mut data, kernel)
            }) {
                return (result != 0).then_some(result);
            }
        }
    }
    let mut values: Vec<Value> = Vec::with_capacity(plan.inputs.len());
    if !plan
        .access
        .get()
        .is_some_and(|access| access.read(ctx, plan, &mut values, slots, &env).is_some())
    {
        values.clear();
        let intrinsic = if plan.text.is_some() {
            crate::builtins::nf_char_at as *const () as usize
        } else {
            crate::builtins::nf_char_code_at as *const () as usize
        };
        for &input in &plan.inputs {
            let value = match input {
                Input::Local(s) => slots.get(s as usize)?.clone(),
                Input::This => ctx.this_val.clone(),
                Input::Name(key, n) => c
                    .name_ic_hit(i, &env, n)
                    .or_else(|| c.name_ic_fill(i, &env, key, n))?,
                // A zero length causes a precise side exit only if the call
                // executes. Never substitute a different function by name.
                Input::Characters(receiver, method) => match (&values[receiver], &values[method]) {
                    (Value::Str(text), Value::Obj(f))
                        if text.as_str().is_ascii()
                            && matches!(f.try_borrow().ok()?.call,
                                crate::value::Callable::Native(native)
                                    if native as usize == intrinsic
                            ) =>
                    {
                        values[receiver].clone()
                    }
                    _ => Value::Undefined,
                },
                Input::Field(base, key) => {
                    let name = c.jit_name(key);
                    let string = matches!(values[base], Value::Str(_));
                    let mut receiver = if string {
                        if name == "length" {
                            return None;
                        }
                        i.string_proto.clone()
                    } else {
                        object(&values[base])?.clone()
                    };
                    if Interp::is_sym_key(name)
                        || Interp::is_private_key(name)
                        || matches!(name, "arguments" | "caller" | "__proto__")
                        || crate::value::canonical_index(name).is_some()
                    {
                        return None;
                    }
                    let mut depth = 0;
                    loop {
                        let b = receiver.try_borrow().ok()?;
                        if (!(string && depth == 0)
                            && ((!matches!(b.exotic, Exotic::None)
                                && !(plan.build && matches!(b.exotic, Exotic::Array)))
                                || !b.ic_plain.get()))
                            || !i.ordinary_get_ptr(Rc::as_ptr(&receiver) as usize)
                            || depth >= 16
                        {
                            return None;
                        }
                        if let Some(p) = b.props.get(name) {
                            if p.accessor() {
                                return None;
                            }
                            break p.value();
                        }
                        let Some(next) = b.proto.clone() else {
                            if plan.creates.contains(&values.len()) {
                                break Value::Num(0.0);
                            }
                            break Value::Undefined;
                        };
                        drop(b);
                        receiver = next;
                        depth += 1;
                    }
                }
            };
            values.push(value);
        }
        for &(base, key, id) in &plan.fields {
            let o = object(&values[base])?;
            if Rc::ptr_eq(o, &i.global) || i.class_info.contains_key(&(Rc::as_ptr(o) as usize)) {
                return None;
            }
            let b = o.try_borrow().ok()?;
            let name = c.jit_name(key);
            if !matches!(b.exotic, Exotic::None) || !b.ic_plain.get() {
                return None;
            }
            if let Some(prop) = b.props.get(name) {
                if prop.accessor() || !prop.writable() {
                    return None;
                }
            } else if !plan.creates.contains(&id)
                || !b.extensible
                || b.proto.as_ref().is_some_and(|proto| {
                    let mut next = Some(proto.clone());
                    while let Some(obj) = next {
                        let Ok(parent) = obj.try_borrow() else {
                            return true;
                        };
                        if parent.props.get(name).is_some() {
                            return true;
                        }
                        next = parent.proto.clone();
                    }
                    false
                })
            {
                return None;
            }
            for (other, input) in plan.inputs.iter().enumerate() {
                if let Input::Field(receiver, k) = *input {
                    if id != other && c.jit_name(k) == name {
                        let obj = object(&values[receiver])?;
                        if Rc::ptr_eq(o, obj) || obj.try_borrow().ok()?.props.get(name).is_none() {
                            return None;
                        }
                    }
                }
            }
        }
        if !plan.dynamic && !plan.build {
            if let Some(access) = Access::derive(ctx, plan, &values) {
                let _ = plan.access.set(access);
            }
        }
    }
    for &id in &plan.nonnull {
        object(&values[id])?;
    }
    for &id in &plan.floor {
        if !matches!(object(&values[id])?.try_borrow().ok()?.call,crate::value::Callable::Native(func) if func as usize==crate::builtins::nf_math_floor as *const () as usize)
        {
            return None;
        }
    }
    for &id in &plan.maximum {
        if !matches!(object(&values[id])?.try_borrow().ok()?.call,crate::value::Callable::Native(func) if func as usize==crate::builtins::nf_math_max as *const () as usize)
        {
            return None;
        }
    }
    for &(receiver, f, expected, env) in &plan.methods {
        if let Some(receiver) = receiver {
            object(&values[receiver])?;
        }
        if (env != 0 && ctx.env_raw as usize != env)
            || Rc::as_ptr(object(&values[f])?) as usize != expected
        {
            return None;
        }
    }
    // Reuse private scratch space per engine thread. No nested callback is
    // possible while the kernel runs. On reentry the borrow check fails.
    thread_local! {
        static BUFFER: std::cell::RefCell<Vec<i32>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    BUFFER.with(|buffer| {
        let mut data = buffer.try_borrow_mut().ok()?;
        data.resize(WORDS, 0);
        data[LIMIT - 3 * ARRAYS..LIMIT + 2 * plan.locals.len()].fill(0);
        data[0] = 1 << 20;
        data[TEXT] = 0;
        for &id in &plan.floats {
            let Value::Num(n) = values[id] else {
                return None;
            };
            let bits = n.to_bits();
            data[FLOATS + 2 * id] = bits as i32;
            data[FLOATS + 2 * id + 1] = (bits >> 32) as i32;
        }
        for &k in &plan.numbers {
            let Value::Num(n) = values[k] else {
                return None;
            };
            data[1 + k] = integer(n)?;
        }
        // Mutable registers have a separate tag. Zero preserves an untouched
        // slot, one denotes a number, two a reference and three undefined.
        for &j in &plan.published {
            let (s, path) = plan.locals[j];
            let v = slots.get(s as usize)?;
            if Some(s) == plan.text {
                if !matches!(v,Value::Str(text) if text.as_str().is_ascii()) {
                    return None;
                }
                continue;
            }
            if path.is_none() {
                match v {
                    Value::Num(n) => {
                        data[LIMIT + 2 * j] = integer(*n)?;
                        data[LIMIT + 2 * j + 1] = 1;
                    }
                    Value::Undefined => {}
                    Value::Bool(b) => data[LIMIT + 2 * j + 1] = 4 + i32::from(*b),
                    _ => return None,
                }
            } else if !matches!(v, Value::Undefined | Value::Obj(_) | Value::Str(_)) {
                return None;
            }
        }
        let mut holes = [None; ARRAYS];
        let mut fresh = [None; ARRAYS];
        let mut indexed = [None; ARRAYS];
        let mut views = [([std::ptr::null_mut::<u8>(); 3], 0); ARRAYS];
        for (j, &(k, write)) in plan.arrays.iter().enumerate() {
            if matches!(plan.inputs[k], Input::Characters(..)) {
                if write {
                    return None;
                }
                if let Value::Str(text) = &values[k] {
                    let bytes = text.as_str().as_bytes();
                    let len = bytes.len().min(WIDTH);
                    data[LIMIT - ARRAYS + j] = len as i32;
                    data[LIMIT - 2 * ARRAYS + j] = (BASE + j * WIDTH) as i32;
                    for (dst, &v) in data[BASE + j * WIDTH..][..len].iter_mut().zip(bytes) {
                        *dst = i32::from(v)
                    }
                }
                continue;
            }
            if !write && matches!(values[k], Value::Str(_)) {
                continue;
            }
            let o = object(&values[k])?;
            if let Some(prev) = plan.arrays[..j]
                .iter()
                .position(|&(other, _)| object(&values[other]).is_some_and(|v| Rc::ptr_eq(o, v)))
            {
                if fresh[prev].is_some() || holes[prev].is_some() {
                    return None;
                }
                data[LIMIT - ARRAYS + j] = data[LIMIT - ARRAYS + prev];
                data[LIMIT - 2 * ARRAYS + j] = data[LIMIT - 2 * ARRAYS + prev];
                continue;
            }
            data[LIMIT - 2 * ARRAYS + j] = (BASE + j * WIDTH) as i32;
            let write = write
                || plan.arrays[j + 1..].iter().any(|&(other, w)| {
                    w && object(&values[other]).is_some_and(|v| Rc::ptr_eq(o, v))
                });
            let mut b = o.try_borrow_mut().ok()?;
            if !b.ic_plain.get() || !matches!(b.exotic, Exotic::Array) {
                return None;
            }
            let Value::Num(n) = b.props.length_property()?.value() else {
                return None;
            };
            let len = super::super::natural(n)?.min(WIDTH);
            if plan.dynamic && n > WIDTH as f64 {
                return None;
            }
            if (plan.build || plan.dynamic || plan.entry.is_some()) && len == 0 && write {
                if !b.extensible
                    || !b.props.length_property()?.writable()
                    || !b
                        .proto
                        .as_ref()
                        .is_some_and(|v| Rc::ptr_eq(v, &i.array_proto))
                    || !i.array_prototypes_unshadowed()
                {
                    return None;
                }
                if plan.build && !plan.read.contains(&k) {
                    // Write-only initialization may start above index zero.
                    // The kernel rejects sentinel stores for this stream.
                    data[BASE + j * WIDTH..][..WIDTH].fill(i32::MIN);
                    data[LIMIT - ARRAYS + j] = WIDTH as i32;
                    holes[j] = Some((o, WIDTH));
                    continue;
                }
                fresh[j] = Some(o);
                data[LIMIT - 3 * ARRAYS + j] = WIDTH as i32;
                continue;
            }
            let Some(view) = b.props.jit_numeric_range(0, len, write) else {
                if plan.dynamic
                    && write
                    && !plan.read.contains(&k)
                    && b.extensible
                    && len > 0
                    && b.proto
                        .as_ref()
                        .is_some_and(|proto| Rc::ptr_eq(proto, &i.array_proto))
                    && i.array_prototypes_unshadowed()
                {
                    data[LIMIT - ARRAYS + j] = len as i32;
                    data[BASE + j * WIDTH..][..len].fill(i32::MIN);
                    holes[j] = Some((o, len));
                    continue;
                }
                if !plan.build || write {
                    // Packed arrays have no numeric mirror. Validate the entire
                    // private copy before publishing through the property API.
                    if len == 0 {
                        return None;
                    }
                    for (index, word) in data[BASE + j * WIDTH..][..len].iter_mut().enumerate() {
                        let prop = b.props.get_index(index as u32)?;
                        if prop.accessor() || (write && !prop.writable()) {
                            return None;
                        }
                        let Value::Num(value) = prop.value() else {
                            return None;
                        };
                        *word = integer(value)?;
                    }
                    data[LIMIT - ARRAYS + j] = len as i32;
                    if write {
                        indexed[j] = Some((o, len));
                    }
                    continue;
                }
                data[LIMIT - ARRAYS + j] = len as i32;
                if let Some(table) = b.props.jit_lookup_range(len) {
                    for (out, &v) in data[BASE + j * WIDTH..][..len].iter_mut().zip(table) {
                        *out = integer(v).unwrap_or(i32::MIN);
                    }
                    continue;
                }
                for index in 0..len {
                    data[BASE + j * WIDTH + index] = b
                        .props
                        .get_index(index as u32)
                        .and_then(|p| {
                            if p.accessor() {
                                return None;
                            }
                            if let Value::Num(v) = p.value() {
                                integer(v)
                            } else {
                                None
                            }
                        })
                        .unwrap_or(i32::MIN)
                }
                continue;
            };
            data[LIMIT - ARRAYS + j] = len as i32;
            let src = unsafe { std::slice::from_raw_parts(view[0].cast::<f64>(), len) };
            convert(src, &mut data[BASE + j * WIDTH..][..len])?;
            views[j] = (view, if write { len } else { 0 });
        }
        let result = kernel(data.as_mut_ptr());
        if result == 0 {
            return None;
        }
        if plan.dynamic {
            for (j, view) in holes.iter().enumerate() {
                if let Some((o, len)) = *view {
                    let b = o.try_borrow().ok()?;
                    for (n, &v) in data[BASE + j * WIDTH..][..len].iter().enumerate() {
                        if v != i32::MIN && b.props.get_index(n as u32).is_some() {
                            return None;
                        }
                    }
                }
            }
        }
        #[cfg(test)]
        HITS.set(HITS.get() + 1);
        // There are no further exits. All views are disjoint and the values
        // vector pins the owners until publication finishes.
        for &(base, key, id) in &plan.fields {
            let o = object(&values[base]).unwrap();
            let name = c.jit_name(key);
            let n = data[1 + id];
            let mut b = o.borrow_mut();
            let value = Value::Num(f64::from(n));
            if let Some(prop) = b.props.get_mut(name) {
                prop.set_value(value);
            } else {
                b.props
                    .insert(Rc::from(name), crate::value::Property::plain(value));
            }
        }
        for j in 0..plan.arrays.len() {
            if let Some((o, len)) = holes[j] {
                let mut b = o.borrow_mut();
                if plan.build {
                    let words = &data[BASE + j * WIDTH..][..len];
                    let end = words
                        .iter()
                        .rposition(|&n| n != i32::MIN)
                        .map_or(0, |i| i + 1);
                    if end == 0 {
                        continue;
                    }
                    if !b.props.jit_init_sparse(&words[..end]) {
                        for (index, &word) in words[..end].iter().enumerate() {
                            if word != i32::MIN {
                                b.props.insert(
                                    crate::value::index_key(index),
                                    crate::value::Property::plain(Value::Num(f64::from(word))),
                                );
                            }
                        }
                    }
                    b.props
                        .get_mut("length")
                        .unwrap()
                        .set_value(Value::Num(end as f64));
                    continue;
                }
                for (n, &word) in data[BASE + j * WIDTH..][..len].iter().enumerate() {
                    if word == i32::MIN {
                        continue;
                    }
                    let prop = crate::value::Property::plain(Value::Num(f64::from(word)));
                    if let Err(prop) = b.props.try_define_dense_element(n as u32, prop) {
                        b.props.insert(crate::value::index_key(n), prop);
                    }
                }
            }
            if let Some((o, len)) = indexed[j] {
                let mut b = o.borrow_mut();
                for (index, &word) in data[BASE + j * WIDTH..][..len].iter().enumerate() {
                    b.props
                        .set_index_value(index as u32, Value::Num(f64::from(word)))
                        .unwrap_or_else(|_| unreachable!("validated writable element"));
                }
            }
            if let Some(o) = fresh[j] {
                let len = data[LIMIT - ARRAYS + j] as usize;
                extend(o, 0, &data[BASE + j * WIDTH..][..len]);
            }
            let (view, len) = views[j];
            publish(view, &data[BASE + j * WIDTH..][..len]);
        }
        for &j in &plan.published {
            let (s, path) = plan.locals[j];
            slots[s as usize] = match data[LIMIT + 2 * j + 1] {
                1 => Value::Num(f64::from(data[LIMIT + 2 * j])),
                2 => values[path.unwrap()].clone(),
                3 => Value::Undefined,
                tag @ (4 | 5) => Value::Bool(tag == 5),
                _ => continue,
            };
        }
        if let Some(s) = plan.text {
            if let Value::Str(prefix) = &mut slots[s as usize] {
                let mut buffer = prefix.as_str().to_owned();
                for &v in &data[TEXT + 1..TEXT + 1 + data[TEXT] as usize] {
                    buffer.push(v as u8 as char)
                }
                *prefix = buffer.into();
            }
        }
        Some(result)
    })
}

#[test]
fn conversion_checks_every_lane_and_tail() {
    let mut src = [-12.0; 13];
    src[1] = f64::from(i32::MIN);
    src[7] = f64::from(i32::MAX);
    let mut dst = [0; 13];
    convert(&src, &mut dst).unwrap();
    assert_eq!(dst.map(f64::from), src);
    for invalid in [
        -0.0,
        0.25,
        f64::NAN,
        f64::INFINITY,
        2147483648.0,
        -2147483649.0,
    ] {
        for k in 0..src.len() {
            let mut bad = src;
            bad[k] = invalid;
            assert_eq!(convert(&bad, &mut dst), None);
        }
    }
}
