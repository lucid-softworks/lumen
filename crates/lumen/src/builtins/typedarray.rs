//! Split out of builtins/mod.rs (behavior-preserving move).

use super::*;

pub(super) fn install_shared_array_buffer(it: &mut Interp) {
    let proto = Object::new(Some(it.object_proto.clone()));
    it.extra_protos.insert("SharedArrayBuffer", proto.clone());
    // byteLength/maxByteLength/growable accessor getters on the prototype.
    // SharedArrayBuffer.prototype accessors require a shared buffer: reject a plain ArrayBuffer
    // `this` with a TypeError (the shared side table is the discriminator).
    fn require_shared_buffer(i: &Interp, this: &Value) -> Result<(), Value> {
        let shared = matches!(this, Value::Obj(o) if i.shared_buffers.contains_key(&(Rc::as_ptr(o) as usize)));
        if !shared {
            return Err(i.make_error("TypeError", "requires a SharedArrayBuffer"));
        }
        Ok(())
    }
    let sab_getter = |it: &mut Interp, proto: &Gc, name: &str, f: NativeFn| {
        let g = it.make_native(&format!("get {name}"), 0, f);
        proto.borrow_mut().props.insert(
            name,
            Property::accessor_prop(Some(Value::Obj(g)), None, false, true),
        );
    };
    sab_getter(it, &proto, "byteLength", |i, this, _| {
        require_shared_buffer(i, &this)?;
        let p = this
            .as_obj()
            .map(|o| Rc::as_ptr(o) as usize)
            .ok_or_else(|| i.make_error("TypeError", "not a SharedArrayBuffer"))?;
        Ok(Value::Num(i.buffer_len(p).unwrap_or(0) as f64))
    });
    sab_getter(it, &proto, "maxByteLength", |i, this, _| {
        require_shared_buffer(i, &this)?;
        this.as_obj()
            .and_then(|o| o.borrow().buffer_limits())
            .map(|(max, _)| Value::Num(max as f64))
            .ok_or_else(|| i.make_error("TypeError", "not a SharedArrayBuffer"))
    });
    sab_getter(it, &proto, "growable", |i, this, _| {
        require_shared_buffer(i, &this)?;
        this.as_obj()
            .and_then(|o| o.borrow().buffer_limits())
            .map(|(_, growable)| Value::Bool(growable))
            .ok_or_else(|| i.make_error("TypeError", "not a SharedArrayBuffer"))
    });
    // grow(newLength): only allowed for a growable buffer and only to a larger size.
    it.def_method(&proto, "grow", 1, |i, this, a| {
        let o = this
            .as_obj()
            .cloned()
            .ok_or_else(|| i.make_error("TypeError", "not a SharedArrayBuffer"))?;
        require_shared_buffer(i, &this)?;
        let (max, growable) = o.borrow().buffer_limits().unwrap();
        if !growable {
            return Err(i.make_error("TypeError", "SharedArrayBuffer is not growable"));
        }
        let new_len = ab(i.to_number(&arg(a, 0)))?;
        let ptr = Rc::as_ptr(&o) as usize;
        let block = crate::interpreter::shared_mem_get(i.shared_buffers[&ptr])
            .expect("registered shared block");
        let mut bytes = block.lock().unwrap();
        if !new_len.is_finite() || new_len < bytes.len() as f64 || new_len as usize > max {
            drop(bytes);
            return Err(i.make_error("RangeError", "SharedArrayBuffer grow out of range"));
        }
        bytes.resize(new_len as usize, 0);
        Ok(Value::Undefined)
    });
    if let Some(key) = well_known_key(it, "toStringTag") {
        proto.borrow_mut().props.insert(
            key,
            Property::data(Value::str("SharedArrayBuffer"), false, false, true),
        );
    }
    it.def_method(&proto, "slice", 2, |i, this, a| {
        // RequireInternalSlot + IsSharedArrayBuffer(O).
        let o = this
            .as_obj()
            .filter(|o| i.shared_buffers.contains_key(&(Rc::as_ptr(o) as usize)))
            .ok_or_else(|| {
                i.make_error(
                    "TypeError",
                    "SharedArrayBuffer.prototype.slice requires a SharedArrayBuffer",
                )
            })?;
        let ptr = Rc::as_ptr(o) as usize;
        let len = i.buffer_len(ptr).unwrap_or(0) as i64;
        let begin = norm_index(ab(i.to_number(&arg(a, 0)))?, len);
        let end = match arg(a, 1) {
            Value::Undefined => len,
            v => norm_index(ab(i.to_number(&v))?, len),
        };
        let new_len = (end - begin).max(0) as usize;
        // SpeciesConstructor(O, %SharedArrayBuffer%) makes the result, validated as a distinct,
        // large-enough SharedArrayBuffer.
        let sab_ctor = i
            .global
            .borrow()
            .props
            .get("SharedArrayBuffer")
            .map(|p| p.value())
            .unwrap_or(Value::Undefined);
        let ctor = species_constructor(i, &this, &sab_ctor)?;
        let new_buf = ab(i.construct(ctor, &[Value::Num(new_len as f64)]))?;
        let nptr = match &new_buf {
            Value::Obj(no) if i.shared_buffers.contains_key(&(Rc::as_ptr(no) as usize)) => {
                Rc::as_ptr(no) as usize
            }
            _ => {
                return Err(i.make_error(
                    "TypeError",
                    "slice species did not create a SharedArrayBuffer",
                ));
            }
        };
        if nptr == ptr {
            return Err(i.make_error(
                "TypeError",
                "slice species returned the same SharedArrayBuffer",
            ));
        }
        // The new buffer must be at least `new_len` bytes.
        let dst_byte_len = i.buffer_len(nptr).unwrap_or(0);
        if dst_byte_len < new_len {
            return Err(i.make_error("TypeError", "slice species buffer is too small"));
        }
        let src = crate::interpreter::shared_mem_get(i.shared_buffers[&ptr])
            .map(|m| m.lock().unwrap().clone())
            .unwrap_or_default();
        if begin < end && (end as usize) <= src.len() {
            let slice = &src[begin as usize..end as usize];
            if let Some(m) = crate::interpreter::shared_mem_get(i.shared_buffers[&nptr]) {
                let mut buf = m.lock().unwrap();
                let n = slice.len().min(buf.len());
                buf[..n].copy_from_slice(&slice[..n]);
            }
        }
        Ok(new_buf)
    });
    let ctor = it.make_native("SharedArrayBuffer", 1, |i, _t, a| {
        if !i.constructing {
            return Err(i.make_error("TypeError", "SharedArrayBuffer constructor requires 'new'"));
        }
        // ToIndex(length), then the options bag's maxByteLength — both *before* object creation
        // (a poisoned newTarget.prototype getter fires next), with allocation limits checked last.
        let nraw = ab(i.to_number(&arg(a, 0)))?;
        let n = if nraw.is_nan() { 0.0 } else { nraw.trunc() };
        if !(0.0..=9007199254740991.0).contains(&n) {
            return Err(i.make_error("RangeError", "Invalid SharedArrayBuffer length"));
        }
        let mut max: Option<f64> = None;
        if let Value::Obj(_) = arg(a, 1) {
            let mbl = ab(i.get_member(&arg(a, 1), "maxByteLength"))?;
            if !matches!(mbl, Value::Undefined) {
                let m = ab(i.to_number(&mbl))?;
                let m = if m.is_nan() { 0.0 } else { m.trunc() };
                if !(0.0..=9007199254740991.0).contains(&m) || m < n {
                    return Err(i.make_error("RangeError", "Invalid maxByteLength"));
                }
                max = Some(m);
            }
        }
        // OrdinaryCreateFromConstructor: the prototype comes from newTarget (abrupt propagates).
        let obj = new_from_ctor(i, "SharedArrayBuffer")?;
        // Data allocation happens after the object exists — an oversized request fails here.
        let len = n as usize;
        if n as u128 > MAX_BUFFER_BYTES as u128
            || max.is_some_and(|m| m as u128 > MAX_BUFFER_BYTES as u128)
        {
            return Err(i.make_error("RangeError", "SharedArrayBuffer allocation too large"));
        }
        let bp = Rc::as_ptr(&obj) as usize;
        i.gc_pin(&obj);
        i.array_buffers.insert(bp, Vec::new());
        obj.borrow_mut().exotic = Exotic::SharedArrayBuffer {
            max_byte_length: max.unwrap_or(n) as usize,
            growable: max.is_some(),
        };
        let id = crate::interpreter::alloc_shared_mem(len);
        i.shared_buffers.insert(bp, id);
        Ok(Value::Obj(obj))
    });
    ctor.borrow_mut().props.insert(
        "prototype",
        Property::data(Value::Obj(proto.clone()), false, false, false),
    );
    proto
        .borrow_mut()
        .props
        .insert("constructor", Property::builtin(Value::Obj(ctor.clone())));
    install_species(it, &ctor); // SharedArrayBuffer[@@species] returns `this`
    set_builtin(&it.global, "SharedArrayBuffer", Value::Obj(ctor));
}

/// ArrayBuffer.prototype.transfer / transferToFixedLength: move the bytes into a fresh fixed-length
/// buffer and detach the source (a TypeError if it's already detached).
fn ab_transfer(i: &mut Interp, this: Value, a: &[Value]) -> Result<Value, Value> {
    ab_transfer_impl(i, this, a, false)
}
fn ab_transfer_fixed(i: &mut Interp, this: Value, a: &[Value]) -> Result<Value, Value> {
    ab_transfer_impl(i, this, a, true)
}
/// ArrayBuffer.prototype.transfer / transferToFixedLength: copy into a new buffer of `newLength` and
/// detach the source. `transfer` preserves the source's resizability (its maxByteLength);
/// `transferToFixedLength` always produces a fixed-length buffer.
fn ab_transfer_impl(i: &mut Interp, this: Value, a: &[Value], fixed: bool) -> Result<Value, Value> {
    let o = this
        .as_obj()
        .filter(|o| {
            matches!(o.borrow().exotic, Exotic::ArrayBuffer { .. })
                || i.shared_buffers.contains_key(&(Rc::as_ptr(o) as usize))
        })
        .cloned()
        .ok_or_else(|| i.make_error("TypeError", "not an ArrayBuffer"))?;
    let ptr = Rc::as_ptr(&o) as usize;
    if i.shared_buffers.contains_key(&ptr) {
        return Err(i.make_error("TypeError", "transfer requires a non-shared ArrayBuffer"));
    }
    // The newLength argument is read (observably) before detachability is verified.
    let new_len = match arg(a, 0) {
        Value::Undefined => None,
        v => {
            let n = ab(i.to_number(&v))?;
            let n = if n.is_nan() { 0.0 } else { n.trunc() };
            if n < 0.0 || !n.is_finite() || n as usize > MAX_BUFFER_BYTES {
                return Err(i.make_error("RangeError", "invalid transfer length"));
            }
            Some(n as usize)
        }
    };
    if i.array_buffers.is_host_owned(ptr) {
        return Err(i.make_error("TypeError", "cannot transfer a host ArrayBuffer"));
    }
    if i.immutable_buffers.contains(&ptr) {
        return Err(i.make_error("TypeError", "an immutable ArrayBuffer is not detachable"));
    }
    if !i.array_buffers.contains_key(&ptr) {
        return Err(i.make_error("TypeError", "ArrayBuffer is detached"));
    }
    let new_len = new_len.unwrap_or_else(|| i.array_buffers[&ptr].len());
    // transfer() preserves the source's resizability; transferToFixedLength() is always fixed.
    let (src_max, src_resizable) = o.borrow().buffer_limits().unwrap();
    if !fixed && src_resizable && new_len > src_max {
        return Err(i.make_error("RangeError", "ArrayBuffer transfer exceeds maxByteLength"));
    }
    let bytes = i.array_buffers[&ptr].clone();
    let (bv, bp) = make_array_buffer(i, new_len);
    if let Some(buf) = i.array_buffers.get_mut(&bp) {
        let n = bytes.len().min(new_len);
        buf[..n].copy_from_slice(&bytes[..n]);
    }
    if !fixed && src_resizable {
        if let Value::Obj(nb) = &bv {
            nb.borrow_mut().exotic = Exotic::ArrayBuffer {
                max_byte_length: src_max,
                resizable: true,
            };
        }
    }
    // Detach the source (drop its backing store; detached/byteLength derive from the side table).
    i.array_buffers.remove(&ptr);
    Ok(bv)
}

impl Interp {
    /// Move a fixed host allocation into this realm without exposing a detachable
    /// buffer. Reuse the old object when returning an unchanged allocation.
    pub fn publish_host_buffer(&mut self, old: &Value, bytes: Vec<u8>, replace: bool) -> Value {
        if let Some(obj) = old.as_obj() {
            let key = Rc::as_ptr(obj) as usize;
            if self.array_buffers.restore_host(key, bytes.len(), replace) {
                self.array_buffers.insert(key, bytes);
                return old.clone();
            }
        }
        let (buffer, key) = make_array_buffer_with_bytes(self, bytes);
        self.array_buffers.mark_host_owned(key);
        buffer
    }

    /// Take exclusive ownership while executing native code. Republish before
    /// entering JS. Removing the storage invalidates cached native view pointers.
    pub fn take_host_buffer(&mut self, buffer: &Value) -> Option<Vec<u8>> {
        let key = self.object_addr(buffer)?;
        if !self.array_buffers.is_host_owned(key) {
            return None;
        }
        self.array_buffers.take_storage(&key)
    }
}

fn make_array_buffer(i: &mut Interp, byte_len: usize) -> (Value, usize) {
    make_array_buffer_with_bytes(i, vec![0u8; byte_len])
}

pub(super) fn make_array_buffer_with_bytes(i: &mut Interp, bytes: Vec<u8>) -> (Value, usize) {
    let byte_len = bytes.len();
    let obj = Object::new(i.extra_protos.get("ArrayBuffer").cloned());
    obj.borrow_mut().exotic = Exotic::ArrayBuffer {
        max_byte_length: byte_len,
        resizable: false,
    };
    let p = Rc::as_ptr(&obj) as usize;
    i.gc_pin(&obj);
    i.array_buffers.insert(p, bytes);
    (Value::Obj(obj), p)
}

pub(super) fn install_array_buffer(it: &mut Interp) {
    let proto = Object::new(Some(it.object_proto.clone()));
    it.extra_protos.insert("ArrayBuffer", proto.clone());
    set_to_string_tag(it, &proto, "ArrayBuffer");
    // byteLength/maxByteLength/resizable/detached are accessor getters on the prototype.
    // ArrayBuffer.prototype accessors/methods require a non-shared buffer: reject a SharedArrayBuffer
    // `this` with a TypeError.
    fn reject_shared_buffer(i: &Interp, this: &Value) -> Result<(), Value> {
        if let Value::Obj(o) = this {
            if i.shared_buffers.contains_key(&(Rc::as_ptr(o) as usize)) {
                return Err(i.make_error("TypeError", "requires a non-shared ArrayBuffer"));
            }
        }
        Ok(())
    }
    let ab_getter = |it: &mut Interp, proto: &Gc, name: &str, f: NativeFn| {
        let g = it.make_native(&format!("get {name}"), 0, f);
        proto.borrow_mut().props.insert(
            name,
            Property::accessor_prop(Some(Value::Obj(g)), None, false, true),
        );
    };
    ab_getter(it, &proto, "byteLength", |i, this, _| {
        reject_shared_buffer(i, &this)?;
        let p = this
            .as_obj()
            .filter(|o| matches!(o.borrow().exotic, Exotic::ArrayBuffer { .. }))
            .map(|o| Rc::as_ptr(o) as usize)
            .ok_or_else(|| i.make_error("TypeError", "not an ArrayBuffer"))?;
        // Detached (absent from the side table) → 0.
        Ok(Value::Num(
            i.array_buffers.get(&p).map(|b| b.len()).unwrap_or(0) as f64,
        ))
    });
    ab_getter(it, &proto, "maxByteLength", |i, this, _| {
        reject_shared_buffer(i, &this)?;
        let Some(o) = this
            .as_obj()
            .filter(|o| matches!(o.borrow().exotic, Exotic::ArrayBuffer { .. }))
        else {
            return Err(i.make_error("TypeError", "not an ArrayBuffer"));
        };
        let detached = !i.array_buffers.contains_key(&(Rc::as_ptr(o) as usize));
        if detached {
            return Ok(Value::Num(0.0));
        }
        let (max, _) = o.borrow().buffer_limits().unwrap();
        Ok(Value::Num(max as f64))
    });
    ab_getter(it, &proto, "resizable", |i, this, _| {
        reject_shared_buffer(i, &this)?;
        let Some(o) = this
            .as_obj()
            .filter(|o| matches!(o.borrow().exotic, Exotic::ArrayBuffer { .. }))
        else {
            return Err(i.make_error("TypeError", "not an ArrayBuffer"));
        };
        let (_, resizable) = o.borrow().buffer_limits().unwrap();
        Ok(Value::Bool(resizable))
    });
    ab_getter(it, &proto, "detached", |i, this, _| {
        reject_shared_buffer(i, &this)?;
        let o = this
            .as_obj()
            .filter(|o| matches!(o.borrow().exotic, Exotic::ArrayBuffer { .. }))
            .ok_or_else(|| i.make_error("TypeError", "not an ArrayBuffer"))?;
        Ok(Value::Bool(
            !i.array_buffers.contains_key(&(Rc::as_ptr(o) as usize)),
        ))
    });
    ab_getter(it, &proto, "immutable", |i, this, _| {
        reject_shared_buffer(i, &this)?;
        let o = this
            .as_obj()
            .filter(|o| matches!(o.borrow().exotic, Exotic::ArrayBuffer { .. }))
            .ok_or_else(|| i.make_error("TypeError", "not an ArrayBuffer"))?;
        Ok(Value::Bool(
            i.immutable_buffers.contains(&(Rc::as_ptr(o) as usize)),
        ))
    });
    it.def_method(&proto, "slice", 2, |i, this, a| {
        // RequireInternalSlot([[ArrayBufferData]]), reject a shared buffer, then a detached one.
        reject_shared_buffer(i, &this)?;
        let o = this
            .as_obj()
            .filter(|o| matches!(o.borrow().exotic, Exotic::ArrayBuffer { .. }))
            .ok_or_else(|| {
                i.make_error(
                    "TypeError",
                    "ArrayBuffer.prototype.slice requires an ArrayBuffer",
                )
            })?;
        let ptr = Rc::as_ptr(o) as usize;
        if !i.array_buffers.contains_key(&ptr) {
            return Err(i.make_error("TypeError", "Cannot slice a detached ArrayBuffer"));
        }
        let len = i.array_buffers[&ptr].len() as i64;
        let begin = norm_index(ab(i.to_number(&arg(a, 0)))?, len);
        let end = match arg(a, 1) {
            Value::Undefined => len,
            v => norm_index(ab(i.to_number(&v))?, len),
        };
        let new_len = (end - begin).max(0) as usize;
        // SpeciesConstructor(O, %ArrayBuffer%) creates the result buffer, then it is validated.
        let ab_ctor = i
            .global
            .borrow()
            .props
            .get("ArrayBuffer")
            .map(|p| p.value())
            .unwrap_or(Value::Undefined);
        let ctor = species_constructor(i, &this, &ab_ctor)?;
        let new_buf = ab(i.construct(ctor, &[Value::Num(new_len as f64)]))?;
        let nptr = match &new_buf {
            Value::Obj(no)
                if matches!(no.borrow().exotic, Exotic::ArrayBuffer { .. })
                    || i.shared_buffers.contains_key(&(Rc::as_ptr(no) as usize)) =>
            {
                Rc::as_ptr(no) as usize
            }
            _ => {
                return Err(i.make_error("TypeError", "slice species did not create an ArrayBuffer"))
            }
        };
        if i.shared_buffers.contains_key(&nptr) {
            return Err(i.make_error("TypeError", "slice species returned a SharedArrayBuffer"));
        }
        if !i.array_buffers.contains_key(&nptr) {
            return Err(i.make_error("TypeError", "slice species returned a detached ArrayBuffer"));
        }
        if nptr == ptr {
            return Err(i.make_error("TypeError", "slice species returned the same ArrayBuffer"));
        }
        if i.immutable_buffers.contains(&nptr) {
            return Err(i.make_error("TypeError", "slice species returned an immutable buffer"));
        }
        if i.array_buffers[&nptr].len() < new_len {
            return Err(i.make_error("TypeError", "slice species buffer is too small"));
        }
        // The species constructor may have detached or shrunk the source.
        if !i.array_buffers.contains_key(&ptr) {
            return Err(i.make_error("TypeError", "source ArrayBuffer was detached during slice"));
        }
        let src = i.array_buffers[&ptr].clone();
        let (begin, end) = (begin.min(src.len() as i64), end.min(src.len() as i64));
        if begin < end {
            let slice = src[begin as usize..end as usize].to_vec();
            if let Some(buf) = i.array_buffers.get_mut(&nptr) {
                buf[..slice.len()].copy_from_slice(&slice);
            }
        }
        Ok(new_buf)
    });
    it.def_method(&proto, "resize", 1, |i, this, a| {
        let o = this
            .as_obj()
            .filter(|o| matches!(o.borrow().exotic, Exotic::ArrayBuffer { .. }))
            .ok_or_else(|| i.make_error("TypeError", "not an ArrayBuffer"))?;
        let (max, resizable) = o.borrow().buffer_limits().unwrap();
        if !resizable {
            return Err(i.make_error("TypeError", "ArrayBuffer is not resizable"));
        }
        let ptr = Rc::as_ptr(o) as usize;
        let new_len = ab(i.to_number(&arg(a, 0)))?;
        let new_len = if new_len.is_nan() {
            0.0
        } else {
            new_len.trunc()
        };
        if !new_len.is_finite() || new_len < 0.0 {
            return Err(i.make_error("RangeError", "ArrayBuffer resize out of range"));
        }
        // The coercion may have detached the buffer — that is a TypeError, checked before the
        // max-length RangeError.
        if !i.array_buffers.contains_key(&ptr) {
            return Err(i.make_error("TypeError", "ArrayBuffer is detached"));
        }
        if new_len as usize > max {
            return Err(i.make_error("RangeError", "ArrayBuffer resize out of range"));
        }
        let n = new_len as usize;
        if i.immutable_buffers.contains(&ptr) {
            return Err(i.make_error("TypeError", "ArrayBuffer is immutable"));
        }
        i.array_buffers.resize(ptr, n);
        // byteLength derives from the backing store length, which the resize above updated.
        Ok(Value::Undefined)
    });
    it.def_method(&proto, "transfer", 0, ab_transfer);
    it.def_method(&proto, "transferToFixedLength", 0, ab_transfer_fixed);
    // Immutable-ArrayBuffer proposal: move the bytes into a fresh immutable (always fixed-length)
    // buffer, detaching the source; or copy a range into an immutable buffer (source intact).
    it.def_method(&proto, "transferToImmutable", 0, |i, this, a| {
        let bv = ab_transfer_fixed(i, this, a)?;
        if let Value::Obj(o) = &bv {
            i.immutable_buffers.insert(Rc::as_ptr(o) as usize);
        }
        Ok(bv)
    });
    it.def_method(&proto, "sliceToImmutable", 2, |i, this, a| {
        reject_shared_buffer(i, &this)?;
        let ptr = this
            .as_obj()
            .filter(|o| matches!(o.borrow().exotic, Exotic::ArrayBuffer { .. }))
            .map(|o| Rc::as_ptr(o) as usize)
            .ok_or_else(|| i.make_error("TypeError", "not an ArrayBuffer"))?;
        if !i.array_buffers.contains_key(&ptr) {
            return Err(i.make_error("TypeError", "ArrayBuffer is detached"));
        }
        let len = i.array_buffers[&ptr].len() as i64;
        let begin = norm_index(ab(i.to_number(&arg(a, 0)))?, len);
        let end = match arg(a, 1) {
            Value::Undefined => len,
            v => norm_index(ab(i.to_number(&v))?, len),
        };
        // Coercing start/end may have detached or shrunk the source buffer: detachment is a
        // TypeError, and a resolved range past the current length is a RangeError.
        let bytes = i
            .array_buffers
            .get(&ptr)
            .ok_or_else(|| i.make_error("TypeError", "ArrayBuffer is detached"))?;
        let cur = bytes.len() as i64;
        if begin < end && end > cur {
            return Err(i.make_error(
                "RangeError",
                "source ArrayBuffer shrank below the resolved range",
            ));
        }
        let slice = if begin < end {
            bytes[begin as usize..end as usize].to_vec()
        } else {
            Vec::new()
        };
        let (bv, bp) = make_array_buffer(i, slice.len());
        if let Some(buf) = i.array_buffers.get_mut(&bp) {
            buf.copy_from_slice(&slice);
        }
        i.immutable_buffers.insert(bp);
        Ok(bv)
    });
    let ctor = it.make_native("ArrayBuffer", 1, |i, _t, a| {
        if !i.constructing {
            return Err(i.make_error("TypeError", "ArrayBuffer constructor requires 'new'"));
        }
        // ToIndex(length): NaN → 0, truncate; negative or non-finite is a RangeError.
        let n = ab(i.to_number(&arg(a, 0)))?;
        let n = if n.is_nan() { 0.0 } else { n.trunc() };
        if n < 0.0 || !n.is_finite() {
            return Err(i.make_error("RangeError", "Invalid ArrayBuffer length"));
        }
        // GetArrayBufferMaxByteLengthOption: coerced before the object is created.
        let max: Option<f64> = if let Value::Obj(_) = arg(a, 1) {
            let mbl = ab(i.get_member(&arg(a, 1), "maxByteLength"))?;
            if matches!(mbl, Value::Undefined) {
                None
            } else {
                let m = ab(i.to_number(&mbl))?;
                let m = if m.is_nan() { 0.0 } else { m.trunc() };
                if m < 0.0 || !m.is_finite() {
                    return Err(i.make_error("RangeError", "Invalid maxByteLength"));
                }
                Some(m)
            }
        } else {
            None
        };
        if let Some(m) = max {
            if m < n {
                return Err(i.make_error("RangeError", "maxByteLength is below the length"));
            }
        }
        // OrdinaryCreateFromConstructor: new.target's prototype is read (observably) before the
        // data block is allocated, so a poisoned getter beats an allocation RangeError.
        let obj = new_from_ctor(i, "ArrayBuffer")?;
        if n as usize > MAX_BUFFER_BYTES || max.is_some_and(|m| m as usize > MAX_BUFFER_BYTES) {
            return Err(i.make_error("RangeError", "ArrayBuffer allocation too large"));
        }
        let len = n as usize;
        let p = Rc::as_ptr(&obj) as usize;
        i.gc_pin(&obj);
        obj.borrow_mut().exotic = Exotic::ArrayBuffer {
            max_byte_length: max.unwrap_or(n) as usize,
            resizable: max.is_some(),
        };
        i.array_buffers.insert(p, vec![0u8; len]);
        Ok(Value::Obj(obj))
    });
    ctor.borrow_mut().props.insert(
        "prototype",
        Property::data(Value::Obj(proto.clone()), false, false, false),
    );
    proto
        .borrow_mut()
        .props
        .insert("constructor", Property::builtin(Value::Obj(ctor.clone())));
    it.def_method(&ctor, "isView", 1, |i, _t, a| {
        let is_view = match arg(a, 0) {
            Value::Obj(o) => {
                i.typed_arrays.contains_key(&(Rc::as_ptr(&o) as usize))
                    || matches!(o.borrow().exotic, Exotic::DataView(_))
            }
            _ => false,
        };
        Ok(Value::Bool(is_view))
    });
    install_species(it, &ctor); // ArrayBuffer[@@species] returns `this`
    set_builtin(&it.global, "ArrayBuffer", Value::Obj(ctor));
}

/// A %TypedArray%.prototype method: brand-check the receiver, then delegate to the like-named
/// Array.prototype method.
fn ta_delegate(i: &mut Interp, this: &Value, method: &str, args: &[Value]) -> Result<Value, Value> {
    let info = map_ptr(this).and_then(|p| i.typed_arrays.get(&p).copied());
    let info = match info {
        Some(info) => info,
        None => return Err(i.make_error("TypeError", "method called on a non-TypedArray receiver")),
    };
    // ValidateTypedArray: a detached (or out-of-bounds, after a resizable buffer shrank) backing
    // buffer makes the operation throw.
    if i.ta_len(&info).is_none() {
        return Err(i.make_error(
            "TypeError",
            "Cannot perform operation on a detached or out-of-bounds TypedArray",
        ));
    }
    // %TypedArray%.prototype.with has TypedArray-specific semantics (value coerced to the element
    // type *before* the index bounds check) that the generic Array delegation can't reproduce.
    if method == "with" {
        let len = i.ta_len(&info).unwrap_or(0);
        let rel = ab(i.to_number(&arg(args, 0)))?;
        let rel = if rel.is_nan() { 0.0 } else { rel.trunc() };
        let actual = if rel >= 0.0 { rel } else { len as f64 + rel };
        // Coerce the value to the element type (this can run user code).
        let coerced = if info.kind.is_bigint() {
            Value::BigInt(ab(i.to_bigint(&arg(args, 1)))?)
        } else {
            Value::Num(ab(i.to_number(&arg(args, 1)))?)
        };
        // IsValidIntegerIndex is re-checked against the *current* length: coercing the value may
        // have grown or shrunk a resizable backing buffer.
        let cur_len = i.ta_len(&info).unwrap_or(0);
        if actual < 0.0 || actual >= cur_len as f64 {
            return Err(i.make_error("RangeError", "invalid TypedArray index"));
        }
        let actual = actual as usize;
        // `with` uses TypedArrayCreateSameType — it ignores `@@species`.
        let (new_ta, new_info) = ta_create_same(i, info.kind, len)?;
        for k in 0..len {
            let val = if k == actual {
                coerced.clone()
            } else {
                i.ta_read(&info, k)
            };
            ab(i.ta_store(&new_info, k, &val))?;
        }
        return Ok(new_ta);
    }
    // Most iteration / search / mutation methods have TypedArray-specific semantics the generic
    // Array delegation can't reproduce: the length is captured once up front, out-of-bounds reads
    // (after a mid-operation detach or resizable-buffer shrink) yield `undefined` instead of
    // stopping early, and the mutators re-validate the buffer after argument coercion.
    if let Some(r) = ta_native(i, this, &info, method, args) {
        return r;
    }
    let f = it_array_method(i, method);
    let result = ab(i.call(f, this.clone(), args))?;
    // Methods that produce a new collection return a TypedArray built via TypedArraySpeciesCreate
    // (the receiver's `constructor[@@species]`, falling back to the kind's intrinsic constructor).
    if matches!(
        method,
        "map" | "filter" | "slice" | "toReversed" | "toSorted" | "with"
    ) {
        let len = ab(i.get_member(&result, "length"))?;
        let len = ab(i.to_number(&len))? as usize;
        let new_ta = ta_species_create(i, this, info.kind, &[Value::Num(len as f64)], true)?;
        // SpeciesConstructor access can run user code that detaches the source — re-validate.
        if !i.array_buffers.contains_key(&info.buffer) {
            return Err(i.make_error(
                "TypeError",
                "Cannot perform operation on a detached ArrayBuffer",
            ));
        }
        for k in 0..len {
            let v = ab(i.get_member(&result, &k.to_string()))?;
            ab(i.set_member(&new_ta, &k.to_string(), v))?;
        }
        return Ok(new_ta);
    }
    Ok(result)
}

/// Construct a fresh TypedArray of the same element kind via its intrinsic constructor (ignoring
/// `@@species`), as `TypedArrayCreateSameType` does for toSorted/toReversed/with.
fn ta_create_same(i: &mut Interp, kind: TaKind, len: usize) -> Result<(Value, TaInfo), Value> {
    let ctor = ab(i.get_member(&Value::Obj(i.global.clone()), kind.name()))?;
    let r = ab(i.construct(ctor, &[Value::Num(len as f64)]))?;
    let info = map_ptr(&r)
        .and_then(|p| i.typed_arrays.get(&p).copied())
        .ok_or_else(|| i.make_error("TypeError", "TypedArray constructor did not return a view"))?;
    Ok((r, info))
}

/// CompareTypedArrayElements default (no comparefn): a total order over numbers where NaN sorts last
/// and -0 precedes +0.
fn ta_default_cmp_num(a: &f64, b: &f64) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (false, false) => a.total_cmp(b),
        (a_nan, b_nan) => a_nan.cmp(&b_nan),
    }
}

/// SortCompare for a TypedArray element pair: a user comparefn (result ToNumber, NaN treated as 0)
/// or the default numeric order.
fn ta_sort_compare(
    i: &mut Interp,
    a: &Value,
    b: &Value,
    cmp: &Value,
    is_bigint: bool,
) -> Result<i32, Value> {
    if cmp.is_callable() {
        let r = ab(i.call(cmp.clone(), Value::Undefined, &[a.clone(), b.clone()]))?;
        let n = ab(i.to_number(&r))?;
        return Ok(if n.is_nan() {
            0
        } else if n < 0.0 {
            -1
        } else if n > 0.0 {
            1
        } else {
            0
        });
    }
    if is_bigint {
        let ord = match (a, b) {
            (Value::BigInt(x), Value::BigInt(y)) => x.cmp(y),
            _ => std::cmp::Ordering::Equal,
        };
        Ok(ord as i32)
    } else {
        let x = if let Value::Num(x) = a { *x } else { f64::NAN };
        let y = if let Value::Num(y) = b { *y } else { f64::NAN };
        Ok(ta_default_cmp_num(&x, &y) as i32)
    }
}

/// ToIntegerOrInfinity then clamp to a relative index in `[0, len]` (negatives count from the end).
fn rel_index(n: f64, len: usize) -> usize {
    if n.is_nan() {
        return 0;
    }
    let n = if n.is_infinite() {
        if n > 0.0 {
            len as f64
        } else {
            0.0
        }
    } else {
        n.trunc()
    };
    if n < 0.0 {
        (len as f64 + n).max(0.0) as usize
    } else {
        n.min(len as f64) as usize
    }
}

/// A synchronous arrow with two plain parameters and a single addition
/// cannot observe the index, receiver or intermediate accumulator.
fn byte_sum(i: &Interp, info: &TaInfo, len: usize, args: &[Value]) -> Option<Value> {
    use crate::ast::{Expr, Pattern, Stmt};
    if len == 0
        || !matches!(info.kind, TaKind::U8 | TaKind::U8Clamped)
        || i.shared_buffers.contains_key(&info.buffer)
        || i.depth + 1 >= crate::interpreter::MAX_EVAL_DEPTH
        || i.multi_realm()
    {
        return None;
    }
    let initial = match args.get(1) {
        None => 0.0,
        Some(Value::Num(n)) if n.fract() == 0.0 => *n,
        _ => return None,
    };
    // Only combine terms while *every* intermediate sum is exact.
    let bound = (1u64 << 53).checked_sub((len as u64).checked_mul(255)?)?;
    if initial.abs() > bound as f64 {
        return None;
    }
    let obj = args.first()?.as_obj()?.try_borrow().ok()?;
    let Callable::User(user) = &obj.call else {
        return None;
    };
    let f = &user.func;
    let [a, b] = f.params.as_slice() else {
        return None;
    };
    if !f.is_arrow
        || f.is_async
        || f.is_generator
        || a.rest
        || b.rest
        || a.default.is_some()
        || b.default.is_some()
    {
        return None;
    }
    let (Pattern::Ident(a), Pattern::Ident(b)) = (&a.pattern, &b.pattern) else {
        return None;
    };
    let [Stmt::Return(Some(Expr::Binary { op, left, right }))] = f.body.as_slice() else {
        return None;
    };
    if **op != "+"
        || a == b
        || !matches!((&**left,&**right),
        (Expr::Ident(l),Expr::Ident(r)) if l.as_str()==a && r.as_str()==b)
    {
        return None;
    }
    let bytes = i
        .array_buffers
        .get(&info.buffer)?
        .get(info.offset..)?
        .get(..len)?;
    Some(Value::Num(
        initial + bytes.iter().map(|&v| u64::from(v)).sum::<u64>() as f64,
    ))
}

/// Skip blocks with no match using a vectorizable reduction. Only the
/// matching block (or the short tail) needs a byte-by-byte position search.
fn byte_position(bytes: &[u8], needle: u8) -> Option<usize> {
    const BLOCK: usize = 32;
    let (blocks, tail) = bytes.as_chunks::<BLOCK>();
    for (index, block) in blocks.iter().enumerate() {
        if block.iter().fold(false, |hit, &b| hit | (b == needle)) {
            return block
                .iter()
                .position(|&b| b == needle)
                .map(|p| index * BLOCK + p);
        }
    }
    tail.iter()
        .position(|&b| b == needle)
        .map(|p| bytes.len() - tail.len() + p)
}

fn ta_search(
    i: &mut Interp,
    info: &TaInfo,
    len: usize,
    method: &str,
    args: &[Value],
) -> Result<Value, Value> {
    let last = method == "lastIndexOf";
    let includes = method == "includes";
    let missed = if includes {
        Value::Bool(false)
    } else {
        Value::Num(-1.0)
    };
    if len == 0 {
        return Ok(missed);
    }

    // Normalize against the original length. Only an omitted lastIndexOf start
    // defaults to the end; explicit undefined converts to NaN, hence zero.
    let mut range = 0..len;
    if let Some(v) = args.get(1) {
        let from = ab(i.to_number(v))?;
        if last {
            let n = if from.is_nan() { 0.0 } else { from.trunc() };
            let k = if n < 0.0 { len as f64 + n } else { n };
            range.end = (k + 1.0).clamp(0.0, len as f64) as usize;
        } else {
            range.start = rel_index(from, len);
        }
    }
    if range.is_empty() {
        return Ok(missed);
    }

    // Coercion may have detached or resized the view. Only includes reads
    // vanished elements as undefined. Growth never extends the captured range.
    let search = args.first().unwrap_or(&Value::Undefined);
    let live = i.ta_len(info).unwrap_or(0);
    if includes && matches!(search, Value::Undefined) {
        return Ok(Value::Bool(live < len));
    }
    range.end = range.end.min(live);
    if range.is_empty() {
        return Ok(missed);
    }

    let found = if matches!(info.kind, TaKind::U8 | TaKind::U8Clamped | TaKind::I8)
        && !i.shared_buffers.contains_key(&info.buffer)
    {
        // Require an exact numeric match without coercion, wrapping or clamping.
        let Value::Num(n) = search else {
            return Ok(missed);
        };
        let byte = match info.kind {
            TaKind::I8 if (*n as i8) as f64 == *n => *n as i8 as u8,
            TaKind::U8 | TaKind::U8Clamped if (*n as u8) as f64 == *n => *n as u8,
            _ => return Ok(missed),
        };
        let buffer = i.array_buffers.get(&info.buffer).expect("live view");
        let bytes = &buffer[info.offset + range.start..info.offset + range.end];
        let pos = if last {
            bytes.iter().rposition(|&b| b == byte)
        } else {
            byte_position(bytes, byte)
        };
        pos.map(|p| range.start + p)
    } else {
        let matches = |&k: &usize| {
            let v = i.ta_read(info, k);
            if includes {
                same_value_zero(&v, search)
            } else {
                i.strict_equals(&v, search)
            }
        };
        if last {
            range.rfind(matches)
        } else {
            range.find(matches)
        }
    };
    Ok(if includes {
        Value::Bool(found.is_some())
    } else {
        Value::Num(found.map_or(-1.0, |k| k as f64))
    })
}

/// TypedArray-specific implementations of the iteration/search/mutation prototype methods. Returns
/// `None` for methods handled by the generic Array delegation. `len` semantics: captured once here,
/// so out-of-bounds element reads (after a detach/shrink during a callback) surface as `undefined`.
fn ta_native(
    i: &mut Interp,
    this: &Value,
    info: &TaInfo,
    method: &str,
    args: &[Value],
) -> Option<Result<Value, Value>> {
    let info = *info;
    let len = i.ta_len(&info).unwrap_or(0);
    let cb = arg(args, 0);
    let this_arg = arg(args, 1);
    // A predicate/callback method requires its first argument to be callable.
    let require_cb = |i: &mut Interp| {
        if cb.is_callable() {
            Ok(())
        } else {
            Err(i.make_error("TypeError", "callback is not a function"))
        }
    };
    match method {
        "at" => Some((|| {
            // Uses [[ArrayLength]], never a `length` Get (an own accessor must not run).
            let rel = ab(i.to_number(&arg(args, 0)))?;
            let rel = if rel.is_nan() { 0.0 } else { rel.trunc() };
            let k = if rel >= 0.0 { rel } else { len as f64 + rel };
            if k < 0.0 || k >= len as f64 {
                return Ok(Value::Undefined);
            }
            Ok(i.ta_read(&info, k as usize))
        })()),
        "forEach" => Some((|| {
            require_cb(i)?;
            for k in 0..len {
                let v = i.ta_read(&info, k);
                ab(i.call(
                    cb.clone(),
                    this_arg.clone(),
                    &[v, Value::Num(k as f64), this.clone()],
                ))?;
            }
            Ok(Value::Undefined)
        })()),
        "every" => Some((|| {
            require_cb(i)?;
            for k in 0..len {
                let v = i.ta_read(&info, k);
                let r = ab(i.call(
                    cb.clone(),
                    this_arg.clone(),
                    &[v, Value::Num(k as f64), this.clone()],
                ))?;
                if !i.to_boolean(&r) {
                    return Ok(Value::Bool(false));
                }
            }
            Ok(Value::Bool(true))
        })()),
        "some" => Some((|| {
            require_cb(i)?;
            for k in 0..len {
                let v = i.ta_read(&info, k);
                let r = ab(i.call(
                    cb.clone(),
                    this_arg.clone(),
                    &[v, Value::Num(k as f64), this.clone()],
                ))?;
                if i.to_boolean(&r) {
                    return Ok(Value::Bool(true));
                }
            }
            Ok(Value::Bool(false))
        })()),
        "find" | "findIndex" | "findLast" | "findLastIndex" => Some((|| {
            require_cb(i)?;
            let want_value = method == "find" || method == "findLast";
            let reverse = method == "findLast" || method == "findLastIndex";
            let order: Vec<usize> = if reverse {
                (0..len).rev().collect()
            } else {
                (0..len).collect()
            };
            for k in order {
                let v = i.ta_read(&info, k);
                let r = ab(i.call(
                    cb.clone(),
                    this_arg.clone(),
                    &[v.clone(), Value::Num(k as f64), this.clone()],
                ))?;
                if i.to_boolean(&r) {
                    return Ok(if want_value { v } else { Value::Num(k as f64) });
                }
            }
            Ok(if want_value {
                Value::Undefined
            } else {
                Value::Num(-1.0)
            })
        })()),
        "map" => Some((|| {
            require_cb(i)?;
            let new_ta = ta_species_create(i, this, info.kind, &[Value::Num(len as f64)], true)?;
            let new_info = map_ptr(&new_ta)
                .and_then(|p| i.typed_arrays.get(&p).copied())
                .ok_or_else(|| {
                    i.make_error("TypeError", "map: species did not return a TypedArray")
                })?;
            for k in 0..len {
                let v = i.ta_read(&info, k);
                let mapped = ab(i.call(
                    cb.clone(),
                    this_arg.clone(),
                    &[v, Value::Num(k as f64), this.clone()],
                ))?;
                ab(i.ta_store(&new_info, k, &mapped))?;
            }
            Ok(new_ta)
        })()),
        "filter" => Some((|| {
            require_cb(i)?;
            let mut kept: Vec<Value> = Vec::new();
            for k in 0..len {
                let v = i.ta_read(&info, k);
                let r = ab(i.call(
                    cb.clone(),
                    this_arg.clone(),
                    &[v.clone(), Value::Num(k as f64), this.clone()],
                ))?;
                if i.to_boolean(&r) {
                    kept.push(v);
                }
            }
            let new_ta =
                ta_species_create(i, this, info.kind, &[Value::Num(kept.len() as f64)], true)?;
            let new_info = map_ptr(&new_ta)
                .and_then(|p| i.typed_arrays.get(&p).copied())
                .ok_or_else(|| {
                    i.make_error("TypeError", "filter: species did not return a TypedArray")
                })?;
            for (n, v) in kept.iter().enumerate() {
                ab(i.ta_store(&new_info, n, v))?;
            }
            Ok(new_ta)
        })()),
        "reduce" | "reduceRight" => Some((|| {
            require_cb(i)?;
            if let Some(sum) = byte_sum(i, &info, len, args) {
                return Ok(sum);
            }
            let right = method == "reduceRight";
            let order: Vec<usize> = if right {
                (0..len).rev().collect()
            } else {
                (0..len).collect()
            };
            let mut acc: Value;
            let mut start = 0;
            if args.len() >= 2 {
                acc = arg(args, 1);
            } else {
                if len == 0 {
                    return Err(
                        i.make_error("TypeError", "Reduce of empty array with no initial value")
                    );
                }
                acc = i.ta_read(&info, order[0]);
                start = 1;
            }
            for &k in &order[start..] {
                let v = i.ta_read(&info, k);
                acc = ab(i.call(
                    cb.clone(),
                    Value::Undefined,
                    &[acc, v, Value::Num(k as f64), this.clone()],
                ))?;
            }
            Ok(acc)
        })()),
        "indexOf" | "lastIndexOf" | "includes" => Some(ta_search(i, &info, len, method, args)),
        "fill" => Some((|| {
            if i.immutable_buffers.contains(&info.buffer) {
                return Err(i.make_error("TypeError", "Cannot write to an immutable ArrayBuffer"));
            }
            // The fill value is coerced to the element type exactly once.
            let value = if info.kind.is_bigint() {
                Value::BigInt(ab(i.to_bigint(&arg(args, 0)))?)
            } else {
                Value::Num(ab(i.to_number(&arg(args, 0)))?)
            };
            let start = rel_index(ab(i.to_number(&arg(args, 1)))?, len);
            let end = match args.get(2) {
                Some(v) if !matches!(v, Value::Undefined) => rel_index(ab(i.to_number(v))?, len),
                _ => len,
            };
            // Re-validate after coercions: a detach/shrink that put the view out of bounds throws.
            let curlen = i
                .ta_len(&info)
                .ok_or_else(|| i.make_error("TypeError", "TypedArray is out of bounds"))?;
            let start = start.min(curlen);
            let end = end.min(curlen);
            // Buffer and other byte views can repeat one converted byte.
            // Keep shared memory on the synchronized element-store path.
            if start < end
                && info.kind.elsize() == 1
                && !i.shared_buffers.contains_key(&info.buffer)
            {
                if let (Value::Num(n), Some(buf)) = (&value, i.array_buffers.get_mut(&info.buffer))
                {
                    let mut bytes = [0; 8];
                    info.kind.write_into(*n, &mut bytes);
                    buf[info.offset + start..info.offset + end].fill(bytes[0]);
                    return Ok(this.clone());
                }
            }
            for k in start..end {
                ab(i.ta_store(&info, k, &value))?;
            }
            Ok(this.clone())
        })()),
        "copyWithin" => Some((|| {
            if i.immutable_buffers.contains(&info.buffer) {
                return Err(i.make_error("TypeError", "Cannot write to an immutable ArrayBuffer"));
            }
            let to = rel_index(ab(i.to_number(&arg(args, 0)))?, len);
            let from = rel_index(ab(i.to_number(&arg(args, 1)))?, len);
            let final_ = match args.get(2) {
                Some(v) if !matches!(v, Value::Undefined) => rel_index(ab(i.to_number(v))?, len),
                _ => len,
            };
            let count = (final_ as i64 - from as i64).min(len as i64 - to as i64);
            // Re-validate after coercions.
            let curlen = i
                .ta_len(&info)
                .ok_or_else(|| i.make_error("TypeError", "TypedArray is out of bounds"))?;
            let to = to.min(curlen);
            let from = from.min(curlen);
            let count = count
                .min(curlen as i64 - to as i64)
                .min(curlen as i64 - from as i64);
            if count > 0 {
                // The revalidated view bounds both ranges. Moving the bytes
                // directly also preserves NaN payloads across overlapping copies.
                // Shared buffers use the synchronized element accessors below.
                if !i.shared_buffers.contains_key(&info.buffer) {
                    if let Some(buf) = i.array_buffers.get_mut(&info.buffer) {
                        let size = info.kind.elsize();
                        let src = info.offset + from * size;
                        let dst = info.offset + to * size;
                        buf.copy_within(src..src + count as usize * size, dst);
                        return Ok(this.clone());
                    }
                }
                let snap: Vec<Value> = (0..count as usize)
                    .map(|j| i.ta_read(&info, from + j))
                    .collect();
                for (j, v) in snap.iter().enumerate() {
                    ab(i.ta_store(&info, to + j, v))?;
                }
            }
            Ok(this.clone())
        })()),
        "sort" | "toSorted" => Some((|| {
            let cmp = arg(args, 0);
            if !matches!(cmp, Value::Undefined) && !cmp.is_callable() {
                return Err(i.make_error("TypeError", "comparefn must be a function"));
            }
            let in_place = method == "sort";
            if in_place && i.immutable_buffers.contains(&info.buffer) {
                return Err(i.make_error("TypeError", "Cannot write to an immutable ArrayBuffer"));
            }
            // Default (no comparator) numeric sort runs natively — the Value-boxed merge sort
            // is far too slow for the quarter-million-element perf tests.
            if matches!(cmp, Value::Undefined) && !info.kind.is_bigint() {
                let mut nums: Vec<f64> = (0..len)
                    .map(|k| match i.ta_read(&info, k) {
                        Value::Num(n) => n,
                        _ => f64::NAN,
                    })
                    .collect();
                // Integer elements cannot be NaN. Only floating point views
                // need the extra check to put NaNs of either sign last.
                if matches!(info.kind, TaKind::F16 | TaKind::F32 | TaKind::F64) {
                    nums.sort_unstable_by(ta_default_cmp_num);
                } else {
                    nums.sort_unstable_by(f64::total_cmp);
                }
                if in_place {
                    for (k, n) in nums.iter().enumerate() {
                        ab(i.ta_store(&info, k, &Value::Num(*n)))?;
                    }
                    return Ok(this.clone());
                }
                let (new_ta, new_info) = ta_create_same(i, info.kind, len)?;
                for (k, n) in nums.iter().enumerate() {
                    ab(i.ta_store(&new_info, k, &Value::Num(*n)))?;
                }
                return Ok(new_ta);
            }
            let mut vals: Vec<Value> = (0..len).map(|k| i.ta_read(&info, k)).collect();
            let is_bigint = info.kind.is_bigint();
            merge_sort_by(&mut vals, |a, b| {
                Ok(ta_sort_compare(i, a, b, &cmp, is_bigint)? > 0)
            })?;
            if in_place {
                for (k, v) in vals.iter().enumerate() {
                    ab(i.ta_store(&info, k, v))?;
                }
                Ok(this.clone())
            } else {
                let (new_ta, new_info) = ta_create_same(i, info.kind, len)?;
                for (k, v) in vals.iter().enumerate() {
                    ab(i.ta_store(&new_info, k, v))?;
                }
                Ok(new_ta)
            }
        })()),
        "toReversed" => Some((|| {
            let (new_ta, new_info) = ta_create_same(i, info.kind, len)?;
            for k in 0..len {
                let v = i.ta_read(&info, len - 1 - k);
                ab(i.ta_store(&new_info, k, &v))?;
            }
            Ok(new_ta)
        })()),
        "reverse" => Some((|| {
            if i.immutable_buffers.contains(&info.buffer) {
                return Err(i.make_error("TypeError", "Cannot write to an immutable ArrayBuffer"));
            }
            for k in 0..len / 2 {
                let a = i.ta_read(&info, k);
                let b = i.ta_read(&info, len - 1 - k);
                ab(i.ta_store(&info, k, &b))?;
                ab(i.ta_store(&info, len - 1 - k, &a))?;
            }
            Ok(this.clone())
        })()),
        "slice" => Some((|| {
            let start = rel_index(ab(i.to_number(&arg(args, 0)))?, len);
            let end = match args.get(1) {
                Some(v) if !matches!(v, Value::Undefined) => rel_index(ab(i.to_number(v))?, len),
                _ => len,
            };
            let count = end.saturating_sub(start);
            let new_ta = ta_species_create(i, this, info.kind, &[Value::Num(count as f64)], true)?;
            let new_info = map_ptr(&new_ta)
                .and_then(|p| i.typed_arrays.get(&p).copied())
                .ok_or_else(|| i.make_error("TypeError", "slice: species did not return a view"))?;
            if count > 0 {
                // The species constructor ran user code; re-validate the source view.
                let curlen = i.ta_len(&info).ok_or_else(|| {
                    i.make_error("TypeError", "TypedArray source is out of bounds")
                })?;
                if new_info.kind == info.kind {
                    // Same element type: copy bitwise (NaN payloads must survive) — but element
                    // by element, forward: a species constructor may hand back a view aliasing
                    // the source buffer, and the spec's sequential Set makes later reads observe
                    // earlier writes.
                    let es = info.kind.elsize();
                    let n = count.min(curlen.saturating_sub(start));
                    for j in 0..n {
                        if let Some(bytes) = i.ta_read_bytes(&info, start + j, 1) {
                            debug_assert_eq!(bytes.len(), es);
                            i.ta_write_bytes(&new_info, j, &bytes);
                        }
                    }
                } else {
                    for j in 0..count {
                        let src_idx = start + j;
                        // Indices past the (possibly shrunk) source stay zero-initialised.
                        if src_idx < curlen {
                            let v = i.ta_read(&info, src_idx);
                            ab(i.ta_store(&new_info, j, &v))?;
                        }
                    }
                }
            }
            Ok(new_ta)
        })()),
        "join" => Some((|| {
            let sep = match args.first() {
                Some(v) if !matches!(v, Value::Undefined) => ab(i.to_string(v))?.to_string(),
                _ => ",".to_string(),
            };
            let mut out = String::new();
            for k in 0..len {
                if k > 0 {
                    out.push_str(&sep);
                }
                let v = i.ta_read(&info, k);
                if !matches!(v, Value::Undefined | Value::Null) {
                    out.push_str(&ab(i.to_string(&v))?);
                }
            }
            Ok(Value::from_string(out))
        })()),
        _ => None,
    }
}

/// TypedArraySpeciesCreate(O, args): construct a new TypedArray using `O.constructor[@@species]`,
/// falling back to the receiver kind's intrinsic constructor. Validates the result is a TypedArray.
fn ta_species_create(
    i: &mut Interp,
    this: &Value,
    kind: TaKind,
    args: &[Value],
    write: bool,
) -> Result<Value, Value> {
    let default_ctor = ab(i.get_member(&Value::Obj(i.global.clone()), kind.name()))?;
    let ctor = ab(i.get_member(this, "constructor"))?;
    let chosen = if matches!(ctor, Value::Undefined) {
        default_ctor
    } else if matches!(ctor, Value::Obj(_)) {
        let species_key = well_known_key(i, "species").unwrap_or_default();
        let species = ab(i.get_member(&ctor, &species_key))?;
        if matches!(species, Value::Undefined | Value::Null) {
            default_ctor
        } else {
            species
        }
    } else {
        return Err(i.make_error(
            "TypeError",
            "TypedArray constructor property is not an object",
        ));
    };
    if !chosen.is_callable() {
        return Err(i.make_error("TypeError", "TypedArray species is not a constructor"));
    }
    // A fieldless subclass with an implicit constructor (e.g. Buffer)
    // forwards the argument list directly. Preserve the selected species as
    // new.target so the native constructor creates the right prototype and
    // owns the view from the outset. Check the live parent after @@species.
    let parent = chosen.as_obj().and_then(|ctor| {
        let class = i.class_info.get(&(Rc::as_ptr(ctor) as usize))?;
        if !class.implicit_super
            || !class.fields.is_empty()
            || !class.private_members.is_empty()
            || !class.instance_initializers.is_empty()
        {
            return None;
        }
        let parent = ctor.borrow().proto.clone()?;
        let Callable::Native(f) = parent.borrow().call else {
            return None;
        };
        TYPED_ARRAY_CTORS
            .iter()
            .any(|(_, native)| std::ptr::fn_addr_eq(f, *native))
            .then_some(parent)
    });
    let result = match parent {
        Some(parent) => ab(i.construct_nt(Value::Obj(parent), args, chosen))?,
        None => ab(i.construct(chosen, args))?,
    };
    ta_validate_created(i, result, args, write)
}

/// TypedArrayCreate validation of a just-constructed result: it must be a TypedArray, in bounds
/// (not detached/shrunk), and — for a single-Number argument list — at least that long. When
/// `write` is set (the result will be written into), an immutable backing buffer is also rejected.
fn ta_validate_created(
    i: &mut Interp,
    result: Value,
    args: &[Value],
    write: bool,
) -> Result<Value, Value> {
    let new_info = match map_ptr(&result).and_then(|p| i.typed_arrays.get(&p).copied()) {
        Some(info) => info,
        None => {
            return Err(i.make_error(
                "TypeError",
                "TypedArray constructor did not return a TypedArray",
            ));
        }
    };
    let actual_len = match i.ta_len(&new_info) {
        Some(l) => l,
        None => {
            return Err(i.make_error(
                "TypeError",
                "TypedArray destination is detached or out of bounds",
            ));
        }
    };
    if write && i.immutable_buffers.contains(&new_info.buffer) {
        return Err(i.make_error(
            "TypeError",
            "TypedArray destination is backed by an immutable buffer",
        ));
    }
    if args.len() == 1 {
        if let Value::Num(n) = args[0] {
            if (actual_len as f64) < n {
                return Err(i.make_error("TypeError", "TypedArray destination is too small"));
            }
        }
    }
    Ok(result)
}
fn it_array_method(i: &Interp, method: &str) -> Value {
    i.array_proto
        .borrow()
        .props
        .get(method)
        .map(|p| p.value())
        .unwrap_or(Value::Undefined)
}
macro_rules! ta_methods {
    ($($name:literal => $fname:ident),* $(,)?) => {
        $(fn $fname(i: &mut Interp, this: Value, a: &[Value]) -> Result<Value, Value> {
            ta_delegate(i, &this, $name, a)
        })*
        const TA_METHODS: &[(&str, NativeFn)] = &[$(($name, $fname)),*];
    };
}
ta_methods! {
    "forEach" => tad_foreach, "map" => tad_map, "filter" => tad_filter, "reduce" => tad_reduce,
    "reduceRight" => tad_reduceright, "some" => tad_some, "every" => tad_every, "find" => tad_find,
    "findIndex" => tad_findindex, "findLast" => tad_findlast, "findLastIndex" => tad_findlastindex,
    "indexOf" => tad_indexof, "lastIndexOf" => tad_lastindexof, "includes" => tad_includes,
    "join" => tad_join, "fill" => tad_fill, "reverse" => tad_reverse, "sort" => tad_sort,
    "slice" => tad_slice, "at" => tad_at, "keys" => tad_keys, "values" => tad_values,
    "entries" => tad_entries, "copyWithin" => tad_copywithin,
    "toReversed" => tad_toreversed, "toSorted" => tad_tosorted, "with" => tad_with,
}

/// Numeric own data properties need neither iterator callbacks nor user
/// coercions. Encode directly into the destination bytes, avoiding an
/// intermediate Vec<Value> and its generic iterator collection limit.
fn dense_number_bytes(i: &Interp, input: &Value, method: &Value, kind: TaKind) -> Option<Vec<u8>> {
    if kind.is_bigint() {
        return None;
    }
    let array = input.as_obj()?;
    let len = crate::bytecode::array_destructure::intrinsic_values_len(i, array, method)?;
    let es = kind.elsize();
    if len > MAX_BUFFER_BYTES / es {
        return None;
    }
    let array = array.borrow();
    if !array.props.eager_storage() {
        return None;
    }
    // A sparse array can have a huge length. Grow only as we encounter
    // actual elements. A miss discards the bytes without running JS.
    let mut bytes = Vec::with_capacity(len.min(1024) * es);
    let complete = array.props.all_indexed_data(len, |_, prop| {
        let Value::Num(n) = prop.value() else {
            return false;
        };
        let mut scratch = [0; 8];
        let width = kind.write_into(n, &mut scratch);
        bytes.extend_from_slice(&scratch[..width]);
        true
    });
    complete.then_some(bytes)
}

fn ta_construct(i: &mut Interp, args: &[Value], kind: TaKind) -> Result<Value, Value> {
    // With an Object first argument (buffer / typed array / iterable) — or none —
    // AllocateTypedArray runs before the argument coercions: newTarget's `prototype` getter
    // (which may throw or revoke) is observed first. A non-object first argument instead runs
    // ToIndex first (spec step 6.c). The value is re-read cheaply below.
    if matches!(
        args.first(),
        None | Some(Value::Obj(_)) | Some(Value::Undefined)
    ) {
        if let nt @ Value::Obj(_) = &i.new_target.clone() {
            if !matches!(ab(i.get_member(nt, "prototype"))?, Value::Obj(_)) {
                ctor_realm_proto(i, nt, kind.name())?;
            }
        }
    }
    if !i.constructing {
        return Err(i.make_error("TypeError", "TypedArray constructor requires 'new'"));
    }
    let es = kind.elsize();
    let mut private = false;
    let (buf_val, buf_ptr, offset, len, track) = match args.first() {
        None => {
            let (bv, bp) = make_array_buffer(i, 0);
            (bv, bp, 0, 0, false)
        }
        // The buffer's brand survives detachment and must precede the array-like path.
        Some(Value::Obj(o)) if o.borrow().buffer_limits().is_some() => {
            let bp = Rc::as_ptr(o) as usize;
            let bv = Value::Obj(o.clone());
            // byteOffset is a ToIndex value and must be a multiple of the element size — both
            // observed BEFORE the detached-buffer check (spec steps 6-7 precede step 9).
            let offset = match args.get(1) {
                Some(v) if !matches!(v, Value::Undefined) => to_index(i, v)?,
                _ => 0,
            };
            if offset % es != 0 {
                return Err(i.make_error(
                    "RangeError",
                    "byteOffset is not aligned to the element size",
                ));
            }
            let explicit = matches!(args.get(2), Some(v) if !matches!(v, Value::Undefined));
            let len_arg = match args.get(2) {
                Some(v) if !matches!(v, Value::Undefined) => Some(to_index(i, v)?),
                _ => None,
            };
            // Coercing byteOffset/length above may have detached the buffer.
            let Some(buflen) = i.buffer_len(bp) else {
                return Err(i.make_error("TypeError", "ArrayBuffer is detached"));
            };
            // A resizable ArrayBuffer or a growable SharedArrayBuffer makes an auto-length view
            // length-tracking.
            let (_, resizable) = o.borrow().buffer_limits().unwrap();
            let len = match len_arg {
                Some(l) => {
                    if offset + l * es > buflen {
                        return Err(i.make_error("RangeError", "invalid typed array length"));
                    }
                    l
                }
                None => {
                    // The "not a multiple of element size" rule only applies to a fixed-length
                    // buffer; over a resizable buffer the view is length-tracking (auto length).
                    if !resizable && !buflen.is_multiple_of(es) {
                        return Err(i.make_error(
                            "RangeError",
                            "buffer length is not a multiple of the element size",
                        ));
                    }
                    if offset > buflen {
                        return Err(i.make_error("RangeError", "byteOffset is out of bounds"));
                    }
                    buflen.saturating_sub(offset) / es
                }
            };
            (bv, bp, offset, len, !explicit && resizable)
        }
        // A non-object first argument is a length (ToIndex): NaN→0, negative/too-large→RangeError,
        // a Symbol/BigInt → TypeError via ToNumber.
        Some(v) if !matches!(v, Value::Obj(_)) => {
            let len = to_index(i, v)?;
            // This path allocates raw bytes, with no intermediate list of Values.
            if len > MAX_BUFFER_BYTES / es {
                return Err(i.make_error("RangeError", "Invalid typed array length"));
            }
            // No buffer argument was supplied. Capture the prototype now,
            // but let the view own the buffer until its first exposure.
            private = true;
            let buffer = Object::new(i.extra_protos.get("ArrayBuffer").cloned());
            let key = Rc::as_ptr(&buffer) as usize;
            (Value::Obj(buffer), key, 0, len, false)
        }
        Some(Value::Obj(o)) if i.typed_arrays.contains_key(&(Rc::as_ptr(o) as usize)) => {
            // TypedArray inputs bypass @@iterator and array-like properties. Same-kind
            // copies preserve raw bits, including NaN payloads, in a fresh backing store.
            let source = i.typed_arrays[&(Rc::as_ptr(o) as usize)];
            let len = i
                .ta_len(&source)
                .ok_or_else(|| i.make_error("TypeError", "TypedArray source is out of bounds"))?;
            if source.kind.is_bigint() != kind.is_bigint() {
                return Err(i.make_error("TypeError", "TypedArray content types differ"));
            }
            if len > MAX_BUFFER_BYTES / es {
                return Err(i.make_error("RangeError", "Invalid typed array length"));
            }
            let (bv, bp) = make_array_buffer(i, len * es);
            let target = TaInfo {
                buffer: bp,
                offset: 0,
                len,
                kind,
                track: false,
            };
            if source.kind == kind {
                let bytes = i.ta_read_bytes(&source, 0, len).ok_or_else(|| {
                    i.make_error("TypeError", "TypedArray source is out of bounds")
                })?;
                i.ta_write_bytes(&target, 0, &bytes);
            } else {
                for index in 0..len {
                    let value = i.ta_read(&source, index);
                    ab(i.ta_store(&target, index, &value))?;
                }
            }
            (bv, bp, 0, len, false)
        }
        Some(other) => {
            // TypedArray / array-like / iterable object: copy element values into a fresh buffer.
            // GetMethod(@@iterator): a non-callable non-nullish value is a TypeError, and a
            // callable one is used (so a patched Array.prototype[@@iterator] is honored).
            let iter_key = well_known_key(i, "iterator");
            let iter_method = match &iter_key {
                Some(k) => ab(i.get_member(other, k))?,
                None => Value::Undefined,
            };
            if !matches!(iter_method, Value::Undefined | Value::Null) && !iter_method.is_callable()
            {
                return Err(i.make_error("TypeError", "@@iterator is not callable"));
            }
            if let Some(bytes) = dense_number_bytes(i, other, &iter_method, kind) {
                let len = bytes.len() / es;
                let (bv, bp) = make_array_buffer_with_bytes(i, bytes);
                (bv, bp, 0, len, false)
            } else {
                let items = if iter_method.is_callable() {
                    ab(i.iterate_with(other, iter_method))?
                } else {
                    let lenv = ab(i.get_member(other, "length"))?;
                    let n = ab(i.to_number(&lenv))?.max(0.0) as usize;
                    if n > MAX_ARRAY_OP_LEN {
                        return Err(i.make_error("RangeError", "Invalid typed array length"));
                    }
                    let mut v = Vec::with_capacity(n.min(1024));
                    for k in 0..n {
                        v.push(ab(i.get_member(other, &k.to_string()))?);
                    }
                    v
                };
                let len = items.len();
                if len > MAX_BUFFER_BYTES / es {
                    return Err(i.make_error("RangeError", "Invalid typed array length"));
                }
                let (bv, bp) = make_array_buffer(i, len * es);
                let info = TaInfo {
                    buffer: bp,
                    offset: 0,
                    len,
                    kind,
                    track: false,
                };
                for (idx, item) in items.iter().enumerate() {
                    ab(i.ta_store(&info, idx, item))?;
                }
                (bv, bp, 0, len, false)
            }
        }
    };
    // The instance prototype comes from new.target.prototype when it's an object (subclassing /
    // Reflect.construct), else the intrinsic %TypedArray.prototype% for this element type in
    // new.target's realm (GetPrototypeFromConstructor).
    let proto = match &i.new_target {
        nt @ Value::Obj(_) => match ab(i.get_member(&nt.clone(), "prototype"))? {
            Value::Obj(p) => Some(p),
            _ => ctor_realm_proto(i, &i.new_target.clone(), kind.name())?
                .or_else(|| i.extra_protos.get(kind.name()).cloned()),
        },
        _ => i.extra_protos.get(kind.name()).cloned(),
    };
    let info = TaInfo {
        buffer: buf_ptr,
        offset,
        len,
        kind,
        track,
    };
    let Value::Obj(buffer) = buf_val else {
        unreachable!()
    };
    // Do not register unpinned bytes across a throwing prototype read.
    let bytes = private.then(|| vec![0u8; len * es]);
    Ok(new_view(i, proto, info, buffer, bytes))
}

pub(super) fn new_view(
    i: &mut Interp,
    proto: Option<Gc>,
    info: TaInfo,
    buffer: Gc,
    private_bytes: Option<Vec<u8>>,
) -> Value {
    use crate::interpreter::buffers::Backing;
    let obj = Object::new(proto);
    let p = Rc::as_ptr(&obj) as usize;
    i.gc_pin(&obj);
    obj.borrow().ic_plain.set(false);
    let backing = if let Some(bytes) = private_bytes {
        i.track_private_view(p);
        i.array_buffers.insert(info.buffer, bytes);
        Backing::Private(buffer)
    } else {
        Backing::Published(buffer)
    };
    i.typed_arrays.insert(p, (info, backing));
    Value::Obj(obj)
}

impl Interp {
    /// Make a fresh byte view with the host's prototype (e.g. Node Buffer)
    /// without calling a user constructor or allocating intermediate views.
    pub fn make_uint8array_with_proto(
        &mut self,
        bytes: &[u8],
        proto: &Value,
    ) -> Result<Value, Value> {
        self.byte_view_with_proto(std::borrow::Cow::Borrowed(bytes), proto)
    }

    /// Adopt a host allocation as a fresh view without copying its contents.
    pub fn make_owned_uint8array_with_proto(
        &mut self,
        bytes: Vec<u8>,
        proto: &Value,
    ) -> Result<Value, Value> {
        let len = bytes.len();
        let view = self.byte_view_with_proto(std::borrow::Cow::Owned(bytes), proto)?;
        if let Some(key) = map_ptr(&view) {
            self.track_host_buffer(key, len);
        }
        Ok(view)
    }

    /// Adopt an owned byte buffer as a fresh `Uint8Array` backed by the realm's intrinsic
    /// `%Uint8Array.prototype%` without copying its contents or invoking the JS constructor.
    pub fn make_owned_uint8array(&mut self, bytes: Vec<u8>) -> Result<Value, Value> {
        let proto = self
            .extra_protos
            .get("Uint8Array")
            .cloned()
            .ok_or_else(|| self.make_error("TypeError", "Uint8Array intrinsic missing"))?;
        self.make_owned_uint8array_with_proto(bytes, &Value::Obj(proto))
    }

    /// Create a fresh `Uint8Array` from a borrowed slice backed by `%Uint8Array.prototype%`
    /// without invoking the JS constructor or zero-filling before copying.
    pub fn make_uint8array_fast(&mut self, bytes: &[u8]) -> Result<Value, Value> {
        let proto = self
            .extra_protos
            .get("Uint8Array")
            .cloned()
            .ok_or_else(|| self.make_error("TypeError", "Uint8Array intrinsic missing"))?;
        self.make_uint8array_with_proto(bytes, &Value::Obj(proto))
    }

    fn byte_view_with_proto(
        &mut self,
        bytes: std::borrow::Cow<'_, [u8]>,
        proto: &Value,
    ) -> Result<Value, Value> {
        let Some(proto) = proto.as_obj() else {
            return Err(self.make_error("TypeError", "Expected a byte array prototype"));
        };
        if bytes.len() > MAX_BUFFER_BYTES {
            return Err(self.make_error("RangeError", "Invalid typed array length"));
        }
        let buffer = Object::new(self.extra_protos.get("ArrayBuffer").cloned());
        let info = TaInfo {
            buffer: Rc::as_ptr(&buffer) as usize,
            offset: 0,
            len: bytes.len(),
            kind: TaKind::U8,
            track: false,
        };
        Ok(new_view(
            self,
            Some(proto.clone()),
            info,
            buffer,
            Some(bytes.into_owned()),
        ))
    }
}

fn ta_set(i: &mut Interp, this: Value, args: &[Value]) -> Result<Value, Value> {
    let ptr = map_ptr(&this).ok_or_else(|| i.make_error("TypeError", "set on non-TypedArray"))?;
    let info = *i
        .typed_arrays
        .get(&ptr)
        .ok_or_else(|| i.make_error("TypeError", "set on non-TypedArray"))?;
    // An immutable target buffer can't be written — verified before any argument is coerced.
    if i.immutable_buffers.contains(&info.buffer) {
        return Err(i.make_error("TypeError", "Cannot write to an immutable ArrayBuffer"));
    }
    // targetOffset = ToIntegerOrInfinity(offset); a negative offset is a RangeError.
    let offset_n = match arg(args, 1) {
        Value::Undefined => 0.0,
        v => {
            let n = ab(i.to_number(&v))?;
            if n.is_nan() {
                0.0
            } else {
                n.trunc()
            }
        }
    };
    if offset_n < 0.0 {
        return Err(i.make_error("RangeError", "TypedArray.prototype.set offset is negative"));
    }
    // Re-validate the target after offset coercion: an out-of-bounds (detached or shrunk-resizable)
    // target is a TypeError, and an immutable target buffer can't be written.
    let target_len = i
        .ta_len(&info)
        .ok_or_else(|| i.make_error("TypeError", "TypedArray target is out of bounds"))?;
    let source = arg(args, 0);
    let src_info = source
        .as_obj()
        .and_then(|o| i.typed_arrays.get(&(Rc::as_ptr(o) as usize)).copied());
    if let Some(src_info) = src_info {
        // SetTypedArrayFromTypedArray: the source view must be in bounds, the target long enough,
        // and the content types must match (mixing BigInt and Number is a TypeError).
        let src_len = i
            .ta_len(&src_info)
            .ok_or_else(|| i.make_error("TypeError", "TypedArray source is out of bounds"))?;
        if offset_n + src_len as f64 > target_len as f64 {
            return Err(i.make_error("RangeError", "source is too large for the target at offset"));
        }
        if src_info.kind.is_bigint() != info.kind.is_bigint() {
            return Err(i.make_error(
                "TypeError",
                "TypedArray content types (BigInt vs Number) differ",
            ));
        }
        let offset = offset_n as usize;
        // Same-kind copies preserve the source representation (including NaN payloads).
        // Snapshot bytes before writing so overlapping views behave like memmove. All
        // bounds/content checks above still apply, including to empty source views.
        if src_info.kind == info.kind {
            let bytes = i
                .ta_read_bytes(&src_info, 0, src_len)
                .ok_or_else(|| i.make_error("TypeError", "TypedArray source is out of bounds"))?;
            i.ta_write_bytes(&info, offset, &bytes);
            return Ok(Value::Undefined);
        }
        // Snapshot the source first so an overlapping same-buffer copy reads pre-write values.
        let vals: Vec<Value> = (0..src_len).map(|k| i.ta_read(&src_info, k)).collect();
        for (k, v) in vals.iter().enumerate() {
            ab(i.ta_store(&info, offset + k, v))?;
        }
        return Ok(Value::Undefined);
    }
    // SetTypedArrayFromArrayLike: ToObject(source), read its length, bounds-check, then copy element
    // by element (coercing each value; a throwing getter leaves earlier elements written).
    let src = to_object_arg(i, source, "TypedArray.prototype.set")?;
    let src_len = ab(i.to_length(&src))?;
    if offset_n + src_len as f64 > target_len as f64 {
        return Err(i.make_error("RangeError", "source is too large for the target at offset"));
    }
    let offset = offset_n as usize;
    let src = Value::Obj(src);
    for k in 0..src_len {
        let item = ab(i.get_member(&src, &k.to_string()))?;
        ab(i.ta_store(&info, offset + k, &item))?;
    }
    Ok(Value::Undefined)
}

fn ta_subarray(i: &mut Interp, this: Value, args: &[Value]) -> Result<Value, Value> {
    let ptr =
        map_ptr(&this).ok_or_else(|| i.make_error("TypeError", "subarray on non-TypedArray"))?;
    let info = *i
        .typed_arrays
        .get(&ptr)
        .ok_or_else(|| i.make_error("TypeError", "subarray on non-TypedArray"))?;
    let es = info.kind.elsize();
    // srcLength is the length at entry (0 if the view is already out of bounds); the begin/end
    // coercions below clamp against it even if they resize the buffer.
    let len = i.ta_len(&info).unwrap_or(0);
    let begin = rel_index(ab(i.to_number(&arg(args, 0)))?, len);
    let new_offset = info.offset + begin * es;
    let buf_val = ab(i.get_member(&this, "buffer"))?;
    // A length-tracking source subarrayed with no explicit end stays length-tracking: pass only
    // «buffer, byteOffset» so the result auto-sizes to the buffer (TypedArraySpeciesCreate honors
    // a subclass `@@species`).
    let end_absent = matches!(args.get(1), None | Some(Value::Undefined));
    if info.track && end_absent {
        return ta_species_create(
            i,
            &this,
            info.kind,
            &[buf_val, Value::Num(new_offset as f64)],
            false,
        );
    }
    let end = match arg(args, 1) {
        Value::Undefined => len,
        v => rel_index(ab(i.to_number(&v))?, len),
    };
    let new_len = end.saturating_sub(begin);
    ta_species_create(
        i,
        &this,
        info.kind,
        &[
            buf_val,
            Value::Num(new_offset as f64),
            Value::Num(new_len as f64),
        ],
        false,
    )
}

macro_rules! ta_ctor {
    ($name:ident, $kind:expr) => {
        fn $name(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
            ta_construct(i, a, $kind)
        }
    };
}
ta_ctor!(ta_ctor_i8, TaKind::I8);
ta_ctor!(ta_ctor_u8, TaKind::U8);
ta_ctor!(ta_ctor_u8c, TaKind::U8Clamped);
ta_ctor!(ta_ctor_i16, TaKind::I16);
ta_ctor!(ta_ctor_u16, TaKind::U16);
ta_ctor!(ta_ctor_i32, TaKind::I32);
ta_ctor!(ta_ctor_u32, TaKind::U32);
ta_ctor!(ta_ctor_f16, TaKind::F16);
ta_ctor!(ta_ctor_f32, TaKind::F32);
ta_ctor!(ta_ctor_f64, TaKind::F64);
ta_ctor!(ta_ctor_i64, TaKind::I64);
ta_ctor!(ta_ctor_u64, TaKind::U64);

const TYPED_ARRAY_CTORS: [(TaKind, NativeFn); 12] = [
    (TaKind::I8, ta_ctor_i8),
    (TaKind::U8, ta_ctor_u8),
    (TaKind::U8Clamped, ta_ctor_u8c),
    (TaKind::I16, ta_ctor_i16),
    (TaKind::U16, ta_ctor_u16),
    (TaKind::I32, ta_ctor_i32),
    (TaKind::U32, ta_ctor_u32),
    (TaKind::F16, ta_ctor_f16),
    (TaKind::F32, ta_ctor_f32),
    (TaKind::F64, ta_ctor_f64),
    (TaKind::I64, ta_ctor_i64),
    (TaKind::U64, ta_ctor_u64),
];

pub(super) fn install_typed_arrays(it: &mut Interp) {
    install_array_buffer(it);

    // Shared %TypedArray% prototype. Each method brand-checks the receiver is a TypedArray, then
    // delegates to the generic Array method (which works through get_member/array_length/set_member).
    let ta_proto = Object::new(Some(it.object_proto.clone()));
    for (name, f) in TA_METHODS {
        // Each method's `length` matches its required-parameter count.
        let len = match *name {
            "copyWithin" | "slice" | "subarray" | "with" => 2,
            "keys" | "values" | "entries" | "toReversed" | "reverse" => 0,
            _ => 1,
        };
        it.def_method(&ta_proto, name, len, *f);
    }
    // %TypedArray%.prototype.toString is the very same function object as %Array.prototype.toString%.
    if let Some(p) = it.array_proto.borrow().props.get("toString").cloned() {
        ta_proto.borrow_mut().props.insert("toString", p);
    }
    // %TypedArray%.prototype[@@iterator] is the same function object as its own `values`.
    if let Some(sym) = it.iterator_sym.clone() {
        let k = Interp::sym_key(&sym);
        let values_prop = ta_proto.borrow().props.get("values").cloned();
        if let Some(p) = values_prop {
            ta_proto.borrow_mut().props.insert(k, p);
        }
    }
    it.def_method(&ta_proto, "set", 1, ta_set);
    it.def_method(&ta_proto, "subarray", 2, ta_subarray);
    it.def_method(&ta_proto, "toLocaleString", 0, |i, this, a| {
        // ValidateTypedArray then Invoke `toLocaleString` on each element, joining with ",". The
        // length is captured once; an out-of-bounds/detached receiver throws, but an element that
        // reads back `undefined` after a mid-iteration shrink is skipped.
        let info = map_ptr(&this).and_then(|p| i.typed_arrays.get(&p).copied());
        let info = info.ok_or_else(|| i.make_error("TypeError", "not a TypedArray"))?;
        let len = i
            .ta_len(&info)
            .ok_or_else(|| i.make_error("TypeError", "TypedArray is out of bounds"))?;
        let mut out = String::new();
        for k in 0..len {
            if k > 0 {
                out.push(',');
            }
            let v = i.ta_read(&info, k);
            if matches!(v, Value::Undefined | Value::Null) {
                continue;
            }
            let tls = ab(i.get_member(&v, "toLocaleString"))?;
            if !tls.is_callable() {
                return Err(i.make_error("TypeError", "toLocaleString is not a function"));
            }
            let s = ab(i.call(tls, v, &[arg(a, 0), arg(a, 1)]))?;
            out.push_str(&ab(i.to_string(&s))?);
        }
        Ok(Value::from_string(out))
    });
    // length / byteLength / byteOffset / buffer are accessor getters on %TypedArray.prototype% that
    // brand-check the receiver (calling one on a non-TypedArray is a TypeError).
    for (name, getter) in [
        (
            "length",
            ta_length_get as fn(&mut Interp, Value, &[Value]) -> Result<Value, Value>,
        ),
        ("byteLength", ta_bytelength_get),
        ("byteOffset", ta_byteoffset_get),
        ("buffer", ta_buffer_get),
    ] {
        let g = it.make_native(&format!("get {name}"), 0, getter);
        if name == "length" {
            it.array_buffers.length_getter = Rc::downgrade(&g);
        }
        ta_proto.borrow_mut().props.insert(
            name,
            Property::accessor_prop(Some(Value::Obj(g)), None, false, true),
        );
    }
    // %TypedArray.prototype%[@@toStringTag]: a getter returning the kind name (e.g. "Int8Array")
    // for a TypedArray receiver, else undefined (no throw, no setter).
    if let Some(key) = well_known_key(it, "toStringTag") {
        let g = it.make_native("get [Symbol.toStringTag]", 0, |i, this, _| {
            Ok(match map_ptr(&this).and_then(|p| i.typed_arrays.get(&p)) {
                Some(info) => Value::str(info.kind.name()),
                None => Value::Undefined,
            })
        });
        ta_proto.borrow_mut().props.insert(
            key,
            Property::accessor_prop(Some(Value::Obj(g)), None, false, true),
        );
    }

    // The abstract %TypedArray% intrinsic: each concrete TypedArray constructor inherits from it,
    // and its `.prototype` is the shared `ta_proto`. Tests reach it via Object.getPrototypeOf(Int8Array).
    let ta_ctor = it.make_native("TypedArray", 0, |i, t, _a| {
        // Abstract: a direct `new %TypedArray%()` throws; subclass `super()` (this is set) is allowed.
        if matches!(t, Value::Undefined) {
            return Err(i.make_error(
                "TypeError",
                "Abstract class TypedArray not directly constructable",
            ));
        }
        Ok(t)
    });
    ta_ctor.borrow_mut().is_constructor = true;
    ta_ctor.borrow_mut().props.insert(
        "prototype",
        Property::data(Value::Obj(ta_proto.clone()), false, false, false),
    );
    ta_proto.borrow_mut().props.insert(
        "constructor",
        Property::builtin(Value::Obj(ta_ctor.clone())),
    );
    it.def_method(&ta_ctor, "of", 0, ta_of);
    it.def_method(&ta_ctor, "from", 1, ta_from);
    install_species(it, &ta_ctor);

    for (kind, ctor_fn) in TYPED_ARRAY_CTORS {
        let proto = Object::new(Some(ta_proto.clone()));
        it.extra_protos.insert(kind.name(), proto.clone());
        // BYTES_PER_ELEMENT is a non-writable, non-enumerable, non-configurable constant.
        proto.borrow_mut().props.insert(
            "BYTES_PER_ELEMENT",
            Property::data(Value::Num(kind.elsize() as f64), false, false, false),
        );
        let ctor = it.make_native(kind.name(), 3, ctor_fn);
        ctor.borrow_mut().proto = Some(ta_ctor.clone()); // [[Prototype]] is %TypedArray%
        ctor.borrow_mut().props.insert(
            "prototype",
            Property::data(Value::Obj(proto.clone()), false, false, false),
        );
        proto
            .borrow_mut()
            .props
            .insert("constructor", Property::builtin(Value::Obj(ctor.clone())));
        ctor.borrow_mut().props.insert(
            "BYTES_PER_ELEMENT",
            Property::data(Value::Num(kind.elsize() as f64), false, false, false),
        );
        // from/of are inherited from %TypedArray% (they construct through `this`), not own here.
        set_builtin(&it.global, kind.name(), Value::Obj(ctor));
    }
    install_uint8_base64(it);
}

// --- Uint8Array base64 / hex (the Stage-3 proposal) -------------------------------------------

const B64_STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const B64_URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn b64_encode(bytes: &[u8], url: bool, pad: bool) -> String {
    let alpha = if url { B64_URL } else { B64_STD };
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(alpha[(n >> 18 & 63) as usize] as char);
        out.push(alpha[(n >> 12 & 63) as usize] as char);
        match chunk.len() {
            1 => {
                if pad {
                    out.push_str("==");
                }
            }
            2 => {
                out.push(alpha[(n >> 6 & 63) as usize] as char);
                if pad {
                    out.push('=');
                }
            }
            _ => {
                out.push(alpha[(n >> 6 & 63) as usize] as char);
                out.push(alpha[(n & 63) as usize] as char);
            }
        }
    }
    out
}
/// FromBase64: decode at most `max_len` bytes honoring `handling` (loose / strict /
/// stop-before-partial). Returns `(read, bytes)` where `read` is the code units consumed through
/// the last fully decoded chunk; `Err(())` is a syntax error.
fn b64_decode_spec(s: &str, url: bool, handling: &str, max_len: usize) -> (usize, Vec<u8>, bool) {
    let chars: Vec<char> = s.chars().collect();
    let len = chars.len();
    let is_ws = |c: char| matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ');
    let decode_chunk = |chunk: &[u8], throw_extra: bool, bytes: &mut Vec<u8>| -> Result<(), ()> {
        let mut n = 0u32;
        for (idx, &v) in chunk.iter().enumerate() {
            n |= (v as u32) << (18 - 6 * idx);
        }
        match chunk.len() {
            2 => {
                if throw_extra && n & 0xFFFF != 0 {
                    return Err(());
                }
                bytes.push((n >> 16) as u8);
            }
            3 => {
                if throw_extra && n & 0xFF != 0 {
                    return Err(());
                }
                bytes.extend([(n >> 16) as u8, (n >> 8) as u8]);
            }
            _ => bytes.extend([(n >> 16) as u8, (n >> 8) as u8, n as u8]),
        }
        Ok(())
    };
    let mut bytes = Vec::new();
    if max_len == 0 {
        return (0, bytes, false);
    }
    let (mut read, mut index) = (0usize, 0usize);
    let mut chunk: Vec<u8> = Vec::new();
    loop {
        while index < len && is_ws(chars[index]) {
            index += 1;
        }
        if index == len {
            if !chunk.is_empty() {
                match handling {
                    "stop-before-partial" => return (read, bytes, false),
                    "loose" => {
                        if chunk.len() == 1 {
                            return (read, bytes, true);
                        }
                        if decode_chunk(&chunk, false, &mut bytes).is_err() {
                            return (read, bytes, true);
                        }
                    }
                    _ => return (read, bytes, true), // strict: a partial chunk must be padded
                }
            }
            return (len, bytes, false);
        }
        let mut c = chars[index];
        index += 1;
        if c == '=' {
            if chunk.len() < 2 {
                return (read, bytes, true);
            }
            while index < len && is_ws(chars[index]) {
                index += 1;
            }
            if chunk.len() == 2 {
                if index == len {
                    if handling == "stop-before-partial" {
                        return (read, bytes, false);
                    }
                    return (read, bytes, true);
                }
                if chars[index] != '=' {
                    return (read, bytes, true);
                }
                index += 1;
                while index < len && is_ws(chars[index]) {
                    index += 1;
                }
            }
            if index < len {
                return (read, bytes, true); // trailing characters after padding
            }
            if decode_chunk(&chunk, handling == "strict", &mut bytes).is_err() {
                return (read, bytes, true);
            }
            return (len, bytes, false);
        }
        if url {
            c = match c {
                '+' | '/' => return (read, bytes, true),
                '-' => '+',
                '_' => '/',
                other => other,
            };
        }
        let Some(v) = B64_STD.iter().position(|&a| a as char == c) else {
            return (read, bytes, true);
        };
        let remaining = max_len - bytes.len();
        if (remaining == 1 && chunk.len() == 2) || (remaining == 2 && chunk.len() == 3) {
            return (read, bytes, false); // the next chunk wouldn't fit: stop before it
        }
        chunk.push(v as u8);
        if chunk.len() == 4 {
            if decode_chunk(&chunk, false, &mut bytes).is_err() {
                return (read, bytes, true);
            }
            chunk.clear();
            read = index;
            if bytes.len() == max_len {
                return (read, bytes, false);
            }
        }
    }
}
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// FromHex: decode at most `max_len` bytes; `read` is the number of code units consumed.
fn hex_decode_spec(s: &str, max_len: usize) -> (usize, Vec<u8>, bool) {
    if s.is_ascii() {
        let bytes = s.as_bytes();
        if !bytes.len().is_multiple_of(2) {
            return (0, Vec::new(), true);
        }
        let mut out = Vec::with_capacity((bytes.len() / 2).min(max_len));
        let mut index = 0;
        while index < bytes.len() && out.len() < max_len {
            let (Some(hi), Some(lo)) = (hex_nibble(bytes[index]), hex_nibble(bytes[index + 1]))
            else {
                return (index, out, true);
            };
            out.push((hi << 4) | lo);
            index += 2;
        }
        return (index, out, false);
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    if !chars.len().is_multiple_of(2) {
        return (0, out, true);
    }
    let mut index = 0;
    while index < chars.len() && out.len() < max_len {
        let (Some(hi), Some(lo)) = (chars[index].to_digit(16), chars[index + 1].to_digit(16))
        else {
            return (index, out, true);
        };
        out.push((hi * 16 + lo) as u8);
        index += 2;
    }
    (index, out, false)
}

/// Read a Uint8Array receiver's bytes; errors if `this` isn't a (non-detached) Uint8Array.
fn u8_bytes(i: &mut Interp, this: &Value) -> Result<Vec<u8>, Value> {
    let ptr = map_ptr(this).ok_or_else(|| i.make_error("TypeError", "not a Uint8Array"))?;
    let info = *i
        .typed_arrays
        .get(&ptr)
        .ok_or_else(|| i.make_error("TypeError", "not a Uint8Array"))?;
    if !matches!(info.kind, TaKind::U8) {
        return Err(i.make_error("TypeError", "method requires a Uint8Array"));
    }
    i.typed_array_bytes(this)
        .ok_or_else(|| i.make_error("TypeError", "detached buffer"))
}
fn make_u8array(i: &mut Interp, bytes: Vec<u8>) -> Result<Value, Value> {
    let ctor = ab(i.get_member(&Value::Obj(i.global.clone()), "Uint8Array"))?;
    let ta = ab(i.construct(ctor, &[Value::Num(bytes.len() as f64)]))?;
    if let Some(ptr) = map_ptr(&ta) {
        if let Some(info) = i.typed_arrays.get(&ptr).copied() {
            i.ta_write_bytes(&info, 0, &bytes);
        }
    }
    Ok(ta)
}
fn b64_option_url(i: &mut Interp, opts: &Value) -> Result<bool, Value> {
    if let Value::Obj(_) = opts {
        let a = ab(i.get_member(opts, "alphabet"))?;
        match a {
            Value::Undefined => Ok(false),
            Value::Str(s) if &*s == "base64" => Ok(false),
            Value::Str(s) if &*s == "base64url" => Ok(true),
            _ => Err(i.make_error("TypeError", "alphabet must be 'base64' or 'base64url'")),
        }
    } else if matches!(opts, Value::Undefined) {
        Ok(false)
    } else {
        Err(i.make_error("TypeError", "options must be an object"))
    }
}

/// Read `{alphabet, lastChunkHandling}` for the base64 decode methods.
fn b64_decode_options(i: &mut Interp, opts: &Value) -> Result<(bool, Rc<str>), Value> {
    let url = b64_option_url(i, opts)?;
    let handling = if let Value::Obj(_) = opts {
        match ab(i.get_member(opts, "lastChunkHandling"))? {
            Value::Undefined => crate::lstr::LStr::from("loose"),
            Value::Str(s) if matches!(&*s, "loose" | "strict" | "stop-before-partial") => s,
            _ => {
                return Err(i.make_error(
                    "TypeError",
                    "lastChunkHandling must be 'loose', 'strict', or 'stop-before-partial'",
                ));
            }
        }
    } else {
        crate::lstr::LStr::from("loose")
    };
    Ok((url, (&handling).into()))
}

pub(super) fn install_uint8_base64(it: &mut Interp) {
    let proto = it.extra_protos.get("Uint8Array").cloned().unwrap();
    let ctor = match it
        .global
        .borrow()
        .props
        .get("Uint8Array")
        .map(|p| p.value())
    {
        Some(Value::Obj(c)) => c,
        _ => return,
    };
    it.def_method(&proto, "toHex", 0, |i, this, _| {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let bytes = u8_bytes(i, &this)?;
        let mut s = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            s.push(HEX[(b >> 4) as usize] as char);
            s.push(HEX[(b & 0x0f) as usize] as char);
        }
        Ok(Value::from_string(s))
    });
    it.def_method(&proto, "toBase64", 0, |i, this, a| {
        // Receiver validation, then options, then the (detachment-sensitive) byte read.
        u8_validate(i, &this)?;
        let url = b64_option_url(i, &arg(a, 0))?;
        let omit_padding = if let Value::Obj(_) = arg(a, 0) {
            let op = ab(i.get_member(&arg(a, 0), "omitPadding"))?;
            i.to_boolean(&op)
        } else {
            false
        };
        let bytes = u8_bytes(i, &this)?;
        Ok(Value::from_string(b64_encode(&bytes, url, !omit_padding)))
    });
    it.def_method(&ctor, "fromHex", 1, |i, _t, a| {
        let s = match arg(a, 0) {
            Value::Str(s) => s,
            _ => return Err(i.make_error("TypeError", "fromHex requires a string")),
        };
        let (_, bytes, err) = hex_decode_spec(&s, usize::MAX);
        if err {
            return Err(i.make_error("SyntaxError", "invalid hex string"));
        }
        make_u8array(i, bytes)
    });
    it.def_method(&ctor, "fromBase64", 1, |i, _t, a| {
        let s = match arg(a, 0) {
            Value::Str(s) => s,
            _ => return Err(i.make_error("TypeError", "fromBase64 requires a string")),
        };
        let (url, handling) = b64_decode_options(i, &arg(a, 1))?;
        let (_, bytes, err) = b64_decode_spec(&s, url, &handling, usize::MAX);
        if err {
            return Err(i.make_error("SyntaxError", "invalid base64 string"));
        }
        make_u8array(i, bytes)
    });
    it.def_method(&proto, "setFromHex", 1, |i, this, a| {
        let info = u8_validate_writable(i, &this)?;
        let s = match arg(a, 0) {
            Value::Str(s) => s,
            _ => return Err(i.make_error("TypeError", "setFromHex requires a string")),
        };
        let max = i
            .ta_len(&info)
            .ok_or_else(|| i.make_error("TypeError", "detached buffer"))?;
        // Valid chunks decoded before an error are still written, then the SyntaxError surfaces.
        let (read, bytes, err) = hex_decode_spec(&s, max);
        let result = u8_set_bytes(i, &info, read, &bytes)?;
        if err {
            return Err(i.make_error("SyntaxError", "invalid hex string"));
        }
        Ok(result)
    });
    it.def_method(&proto, "setFromBase64", 1, |i, this, a| {
        let info = u8_validate_writable(i, &this)?;
        let s = match arg(a, 0) {
            Value::Str(s) => s,
            _ => return Err(i.make_error("TypeError", "setFromBase64 requires a string")),
        };
        let (url, handling) = b64_decode_options(i, &arg(a, 1))?;
        let max = i
            .ta_len(&info)
            .ok_or_else(|| i.make_error("TypeError", "detached buffer"))?;
        // Valid chunks decoded before an error are still written, then the SyntaxError surfaces.
        let (read, bytes, err) = b64_decode_spec(&s, url, &handling, max);
        let result = u8_set_bytes(i, &info, read, &bytes)?;
        if err {
            return Err(i.make_error("SyntaxError", "invalid base64 string"));
        }
        Ok(result)
    });
}

/// ValidateUint8Array for the mutating methods: also rejects an immutable backing buffer
/// (before any argument is read).
fn u8_validate_writable(i: &mut Interp, this: &Value) -> Result<TaInfo, Value> {
    let info = u8_validate(i, this)?;
    if i.immutable_buffers.contains(&info.buffer) {
        return Err(i.make_error(
            "TypeError",
            "cannot write into a view over an immutable ArrayBuffer",
        ));
    }
    Ok(info)
}

/// ValidateUint8Array: the receiver must be a Uint8Array (detachment is checked separately).
fn u8_validate(i: &mut Interp, this: &Value) -> Result<TaInfo, Value> {
    let ptr = map_ptr(this).ok_or_else(|| i.make_error("TypeError", "not a Uint8Array"))?;
    let info = *i
        .typed_arrays
        .get(&ptr)
        .ok_or_else(|| i.make_error("TypeError", "not a Uint8Array"))?;
    if !matches!(info.kind, TaKind::U8) {
        return Err(i.make_error("TypeError", "requires a Uint8Array"));
    }
    Ok(info)
}

impl Interp {
    /// Write the largest complete UTF-8 prefix that fits, reporting UTF-16 units read.
    pub fn write_utf8_prefix(&mut self, dest: &Value, source: &str) -> Result<Value, Value> {
        let info = u8_validate_writable(self, dest)?;
        let room = self
            .ta_len(&info)
            .ok_or_else(|| self.make_error("TypeError", "detached or out-of-bounds buffer"))?;
        let mut end = room.min(source.len());
        while !source.is_char_boundary(end) {
            end -= 1;
        }
        // An escaped lone surrogate occupies four storage bytes but needs only
        // three output bytes. Include the first excluded scalar in this check.
        if !source.as_bytes()[..source.len().min(end + 1)].contains(&0xf4) {
            let prefix = &source[..end];
            let read = if prefix.is_ascii() {
                end
            } else {
                prefix.encode_utf16().count()
            };
            return u8_set_bytes(self, &info, read, prefix.as_bytes());
        }

        let mut bytes = String::with_capacity(end);
        let mut read = 0;
        for scalar in char::decode_utf16(crate::jstr::UnitIter::new(source)) {
            let c = scalar.unwrap_or(char::REPLACEMENT_CHARACTER);
            if bytes.len() + c.len_utf8() > room {
                break;
            }
            bytes.push(c);
            read += c.len_utf16();
        }
        u8_set_bytes(self, &info, read, bytes.as_bytes())
    }
}

/// SetUint8ArrayBytes + result object: write decoded `bytes` into the view, report `{read, written}`.
fn u8_set_bytes(i: &mut Interp, info: &TaInfo, read: usize, bytes: &[u8]) -> Result<Value, Value> {
    if !bytes.is_empty() && i.immutable_buffers.contains(&info.buffer) {
        return Err(i.make_error(
            "TypeError",
            "cannot write into a view over an immutable ArrayBuffer",
        ));
    }
    i.ta_write_bytes(info, 0, bytes);
    let result = i.new_object();
    set_data(&result, "read", Value::Num(read as f64));
    set_data(&result, "written", Value::Num(bytes.len() as f64));
    Ok(Value::Obj(result))
}

fn ta_of(i: &mut Interp, this: Value, args: &[Value]) -> Result<Value, Value> {
    if !is_constructor_value(&this) {
        return Err(i.make_error("TypeError", "TypedArray.of requires a constructor receiver"));
    }
    let len_args = [Value::Num(args.len() as f64)];
    let ta = ab(i.construct(this, &len_args))?;
    let ta = ta_validate_created(i, ta, &len_args, true)?;
    for (k, v) in args.iter().enumerate() {
        ab(i.set_member(&ta, &k.to_string(), v.clone()))?;
    }
    Ok(ta)
}
fn ta_from(i: &mut Interp, this: Value, args: &[Value]) -> Result<Value, Value> {
    if !is_constructor_value(&this) {
        return Err(i.make_error(
            "TypeError",
            "TypedArray.from requires a constructor receiver",
        ));
    }
    let mapfn = arg(args, 1);
    if !matches!(mapfn, Value::Undefined) && !mapfn.is_callable() {
        return Err(i.make_error("TypeError", "mapfn is not callable"));
    }
    let this_arg = arg(args, 2);
    let source = arg(args, 0);
    // GetMethod(source, @@iterator): reading @@iterator off undefined/null throws, and a throwing
    // getter propagates. A callable result means the source is iterated; otherwise it is array-like.
    let iter_key = well_known_key(i, "iterator");
    let using_iter = match &iter_key {
        Some(k) => ab(i.get_member(&source, k))?,
        None => Value::Undefined,
    };
    if !matches!(using_iter, Value::Undefined | Value::Null) && !using_iter.is_callable() {
        return Err(i.make_error("TypeError", "@@iterator is not callable"));
    }
    if using_iter.is_callable() {
        // Iterable source: collect all values (reusing the already-fetched @@iterator), then
        // construct the target and fill it.
        let items = ab(i.iterate_with(&source, using_iter))?;
        let len_args = [Value::Num(items.len() as f64)];
        let ta = ab(i.construct(this, &len_args))?;
        let ta = ta_validate_created(i, ta, &len_args, true)?;
        for (k, v) in items.into_iter().enumerate() {
            let val = if mapfn.is_callable() {
                ab(i.call(mapfn.clone(), this_arg.clone(), &[v, Value::Num(k as f64)]))?
            } else {
                v
            };
            ab(i.set_member(&ta, &k.to_string(), val))?;
        }
        return Ok(ta);
    }
    // Array-like source: ToObject, read its length, construct the target *before* visiting any
    // element, then read and set each element in turn.
    let src = Value::Obj(to_object_arg(i, source, "TypedArray.from")?);
    let len = ab(i.to_length(src.as_obj().unwrap()))?;
    let len_args = [Value::Num(len as f64)];
    let ta = ab(i.construct(this, &len_args))?;
    let ta = ta_validate_created(i, ta, &len_args, true)?;
    for k in 0..len {
        let v = ab(i.get_member(&src, &k.to_string()))?;
        let val = if mapfn.is_callable() {
            ab(i.call(mapfn.clone(), this_arg.clone(), &[v, Value::Num(k as f64)]))?
        } else {
            v
        };
        ab(i.set_member(&ta, &k.to_string(), val))?;
    }
    Ok(ta)
}

// ---------------------------------------------------------------------------------------------
// Date  (treated entirely as UTC — getTimezoneOffset is 0 — which is enough for most test262 Date
// tests, which use explicit timestamps. Calendar math uses the days-from-civil algorithm.)
// ---------------------------------------------------------------------------------------------
