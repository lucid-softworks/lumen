//! Split out of builtins/mod.rs (behavior-preserving move).

use super::*;

fn dv_info(i: &mut Interp, this: &Value) -> Result<(usize, usize, usize, bool), Value> {
    let ptr =
        map_ptr(this).ok_or_else(|| i.make_error("TypeError", "receiver is not a DataView"))?;
    i.data_views
        .get(&ptr)
        .copied()
        .ok_or_else(|| i.make_error("TypeError", "receiver is not a DataView"))
}

/// Decode a bounded slice in place. Shared memory remains locked until the
/// decoder returns, so no borrowed bytes escape the lock.
fn dv_read<T>(
    i: &Interp,
    buf: usize,
    start: usize,
    n: usize,
    decode: impl FnOnce(&[u8]) -> T,
) -> Option<T> {
    let end = start.checked_add(n)?;
    if let Some(&id) = i.shared_buffers.get(&buf) {
        let m = crate::interpreter::shared_mem_get(id)?;
        let g = m.lock().unwrap();
        return g.get(start..end).map(decode);
    }
    i.array_buffers.get(&buf)?.get(start..end).map(decode)
}

/// Write raw bytes into a (possibly shared) buffer (bounds-checked, silently dropped otherwise).
fn dv_put(i: &mut Interp, buf: usize, start: usize, bytes: &[u8]) {
    if let Some(&id) = i.shared_buffers.get(&buf) {
        if let Some(m) = crate::interpreter::shared_mem_get(id) {
            let mut g = m.lock().unwrap();
            if start + bytes.len() <= g.len() {
                g[start..start + bytes.len()].copy_from_slice(bytes);
            }
        }
        return;
    }
    if let Some(b) = i.array_buffers.get_mut(&buf) {
        if start + bytes.len() <= b.len() {
            b[start..start + bytes.len()].copy_from_slice(bytes);
        }
    }
}

/// A valid empty view retains its offset. Only detached or out-of-bounds views return `None`.
fn dv_view_len(i: &Interp, buf: usize, off: usize, len: usize, track: bool) -> Option<usize> {
    let blen = i.array_buffers.get(&buf)?.len();
    if track {
        if off > blen {
            None
        } else {
            Some(blen - off)
        }
    } else if off + len > blen {
        None
    } else {
        Some(len)
    }
}
fn dv_buffer_get(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    if let Some(object) = this.as_obj() {
        if let Exotic::DataView(buffer) = &object.borrow().exotic {
            return Ok(Value::Obj(buffer.clone()));
        }
    }
    Err(i.make_error("TypeError", "not a DataView"))
}
fn dv_bytelength_get(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    let (buf, off, len, track) = dv_info(i, &this)?;
    let length = dv_view_len(i, buf, off, len, track).unwrap_or(0);
    Ok(Value::Num(length as f64))
}
fn dv_byteoffset_get(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    let (buf, off, len, track) = dv_info(i, &this)?;
    let offset = dv_view_len(i, buf, off, len, track).map_or(0, |_| off);
    Ok(Value::Num(offset as f64))
}

fn dv_get(i: &mut Interp, this: &Value, args: &[Value], kind: TaKind) -> Result<Value, Value> {
    let ptr = map_ptr(this).ok_or_else(|| i.make_error("TypeError", "not a DataView"))?;
    let (buf, off, len, track) = *i
        .data_views
        .get(&ptr)
        .ok_or_else(|| i.make_error("TypeError", "not a DataView"))?;
    let byte_off = to_index(i, &arg(args, 0))?;
    let little = i.to_boolean(&arg(args, 1));
    let es = kind.elsize();
    // GetViewByteLength: re-derived after coercion (a detached/out-of-bounds view throws TypeError).
    let vlen = dv_view_len(i, buf, off, len, track).ok_or_else(|| {
        i.make_error(
            "TypeError",
            "DataView's buffer is detached or out of bounds",
        )
    })?;
    if byte_off.checked_add(es).is_none_or(|e| e > vlen) {
        return Err(i.make_error("RangeError", "Offset is outside the bounds of the DataView"));
    }
    let start = off + byte_off;
    let value = dv_read(i, buf, start, es, |b| {
        // `kind.read` is little-endian. Reverse big-endian reads into a
        // fixed-size scratch buffer, never changing the original bytes.
        if little || es == 1 {
            kind.read(b)
        } else {
            let mut scratch = [0; 8];
            let scratch = &mut scratch[..es];
            scratch.copy_from_slice(b);
            scratch.reverse();
            kind.read(scratch)
        }
    })
    .ok_or_else(|| i.make_error("TypeError", "detached buffer"))?;
    Ok(Value::Num(value))
}

fn dv_set(i: &mut Interp, this: &Value, args: &[Value], kind: TaKind) -> Result<Value, Value> {
    let ptr = map_ptr(this).ok_or_else(|| i.make_error("TypeError", "not a DataView"))?;
    let (buf, off, len, track) = *i
        .data_views
        .get(&ptr)
        .ok_or_else(|| i.make_error("TypeError", "not a DataView"))?;
    // IsImmutableBuffer is checked before ToIndex(byteOffset)/ToNumber(value) read any arguments.
    if i.immutable_buffers.contains(&buf) {
        return Err(i.make_error("TypeError", "Cannot write to an immutable ArrayBuffer"));
    }
    let byte_off = to_index(i, &arg(args, 0))?;
    let value = ab(i.to_number(&arg(args, 1)))?;
    let little = i.to_boolean(&arg(args, 2));
    // Coercing the index/value can detach or resize the buffer — re-derive the view length.
    let vlen = dv_view_len(i, buf, off, len, track).ok_or_else(|| {
        i.make_error(
            "TypeError",
            "DataView's buffer is detached or out of bounds",
        )
    })?;
    let es = kind.elsize();
    if byte_off.checked_add(es).is_none_or(|e| e > vlen) {
        return Err(i.make_error("RangeError", "Offset is outside the bounds of the DataView"));
    }
    let mut bytes = [0; 8];
    let len = kind.write_into(value, &mut bytes);
    let bytes = &mut bytes[..len];
    if !little {
        bytes.reverse();
    }
    let start = off + byte_off;
    dv_put(i, buf, start, bytes);
    Ok(Value::Undefined)
}

fn dv_get_big(i: &mut Interp, this: &Value, args: &[Value], signed: bool) -> Result<Value, Value> {
    let ptr = map_ptr(this).ok_or_else(|| i.make_error("TypeError", "not a DataView"))?;
    let (buf, off, len, track) = *i
        .data_views
        .get(&ptr)
        .ok_or_else(|| i.make_error("TypeError", "not a DataView"))?;
    let byte_off = to_index(i, &arg(args, 0))?;
    let little = i.to_boolean(&arg(args, 1));
    let vlen = dv_view_len(i, buf, off, len, track).ok_or_else(|| {
        i.make_error(
            "TypeError",
            "DataView's buffer is detached or out of bounds",
        )
    })?;
    if byte_off.checked_add(8).is_none_or(|e| e > vlen) {
        return Err(i.make_error("RangeError", "Offset is outside the bounds of the DataView"));
    }
    let start = off + byte_off;
    let raw = dv_read(i, buf, start, 8, |b| {
        let bytes: [u8; 8] = b.try_into().unwrap();
        if little {
            u64::from_le_bytes(bytes)
        } else {
            u64::from_be_bytes(bytes)
        }
    })
    .ok_or_else(|| i.make_error("TypeError", "detached buffer"))?;
    Ok(Value::BigInt(if signed {
        crate::bigint::JsBigInt::from_i128(raw as i64 as i128)
    } else {
        crate::bigint::JsBigInt::from_u64(raw)
    }))
}

fn dv_set_big(i: &mut Interp, this: &Value, args: &[Value]) -> Result<Value, Value> {
    let ptr = map_ptr(this).ok_or_else(|| i.make_error("TypeError", "not a DataView"))?;
    let (buf, off, len, track) = *i
        .data_views
        .get(&ptr)
        .ok_or_else(|| i.make_error("TypeError", "not a DataView"))?;
    if i.immutable_buffers.contains(&buf) {
        return Err(i.make_error("TypeError", "Cannot write to an immutable ArrayBuffer"));
    }
    let byte_off = to_index(i, &arg(args, 0))?;
    let value = ab(i.to_bigint(&arg(args, 1)))?;
    let little = i.to_boolean(&arg(args, 2));
    let vlen = dv_view_len(i, buf, off, len, track).ok_or_else(|| {
        i.make_error(
            "TypeError",
            "DataView's buffer is detached or out of bounds",
        )
    })?;
    if byte_off.checked_add(8).is_none_or(|e| e > vlen) {
        return Err(i.make_error("RangeError", "Offset is outside the bounds of the DataView"));
    }
    let mut bytes = (value.to_i128_wrapping() as u64).to_le_bytes();
    if !little {
        bytes.reverse();
    }
    let start = off + byte_off;
    dv_put(i, buf, start, &bytes);
    Ok(Value::Undefined)
}

pub(super) fn install_dataview(it: &mut Interp) {
    let proto = Object::new(Some(it.object_proto.clone()));
    it.extra_protos.insert("DataView", proto.clone());
    // All three accessors require a DataView receiver.
    for (name, getter) in [
        (
            "buffer",
            dv_buffer_get as fn(&mut Interp, Value, &[Value]) -> Result<Value, Value>,
        ),
        ("byteLength", dv_bytelength_get),
        ("byteOffset", dv_byteoffset_get),
    ] {
        let g = it.make_native(&format!("get {name}"), 0, getter);
        proto.borrow_mut().props.insert(
            name,
            Property::accessor_prop(Some(Value::Obj(g)), None, false, true),
        );
    }
    // DataView.prototype[@@toStringTag] = "DataView" (non-writable, non-enumerable, configurable).
    set_to_string_tag(it, &proto, "DataView");
    macro_rules! dvm {
        ($getname:expr, $setname:expr, $kind:expr) => {
            it.def_method(&proto, $getname, 1, |i, this, a| dv_get(i, &this, a, $kind));
            it.def_method(&proto, $setname, 2, |i, this, a| dv_set(i, &this, a, $kind));
        };
    }
    dvm!("getInt8", "setInt8", TaKind::I8);
    dvm!("getUint8", "setUint8", TaKind::U8);
    dvm!("getInt16", "setInt16", TaKind::I16);
    dvm!("getUint16", "setUint16", TaKind::U16);
    dvm!("getInt32", "setInt32", TaKind::I32);
    dvm!("getUint32", "setUint32", TaKind::U32);
    dvm!("getFloat16", "setFloat16", TaKind::F16);
    dvm!("getFloat32", "setFloat32", TaKind::F32);
    dvm!("getFloat64", "setFloat64", TaKind::F64);
    it.def_method(&proto, "getBigInt64", 1, |i, this, a| {
        dv_get_big(i, &this, a, true)
    });
    it.def_method(&proto, "getBigUint64", 1, |i, this, a| {
        dv_get_big(i, &this, a, false)
    });
    it.def_method(&proto, "setBigInt64", 2, |i, this, a| {
        dv_set_big(i, &this, a)
    });
    it.def_method(&proto, "setBigUint64", 2, |i, this, a| {
        dv_set_big(i, &this, a)
    });

    let ctor = it.make_native("DataView", 1, |i, _t, a| {
        if !i.constructing {
            return Err(i.make_error("TypeError", "DataView constructor requires 'new'"));
        }
        // The buffer's brand survives detachment, so offset coercion still runs first.
        let buffer = match arg(a, 0) {
            Value::Obj(o) if o.borrow().buffer_limits().is_some() => o,
            _ => return Err(i.make_error("TypeError", "DataView requires an ArrayBuffer")),
        };
        let bp = Rc::as_ptr(&buffer) as usize;
        let (_, resizable) = buffer.borrow().buffer_limits().unwrap();
        // ToIndex(byteOffset) may run user code that detaches/resizes the buffer.
        let offset = match arg(a, 1) {
            Value::Undefined => 0,
            v => to_index(i, &v)?,
        };
        let has_len = !matches!(arg(a, 2), Value::Undefined);
        let len_arg = if has_len {
            Some(to_index(i, &arg(a, 2))?)
        } else {
            None
        };
        // Re-read the (possibly mutated) buffer state after all coercions.
        if !i.array_buffers.contains_key(&bp) {
            return Err(i.make_error("TypeError", "ArrayBuffer is detached"));
        }
        let buflen = i.array_buffers[&bp].len();
        if offset > buflen {
            return Err(i.make_error("RangeError", "DataView byteOffset is out of bounds"));
        }
        if let Some(l) = len_arg {
            if offset + l > buflen {
                return Err(i.make_error("RangeError", "DataView byteLength is out of bounds"));
            }
        }
        // OrdinaryCreateFromConstructor does Get(newTarget, "prototype"), which can run a custom
        // proto getter that detaches or resizes the buffer — re-validate everything afterwards.
        let obj = new_from_ctor(i, "DataView")?;
        if !i.array_buffers.contains_key(&bp) {
            return Err(i.make_error("TypeError", "ArrayBuffer is detached"));
        }
        let buflen = i.array_buffers[&bp].len();
        if offset > buflen {
            return Err(i.make_error("RangeError", "DataView byteOffset is out of bounds"));
        }
        let len = match len_arg {
            Some(l) => {
                if offset + l > buflen {
                    return Err(i.make_error("RangeError", "DataView byteLength is out of bounds"));
                }
                l
            }
            None => buflen - offset,
        };
        // A length-tracking DataView (no explicit byteLength) over a resizable buffer follows the
        // buffer's current length; its stored `len` is only the initial snapshot.
        let track = !has_len && resizable;
        let p = Rc::as_ptr(&obj) as usize;
        i.gc_pin(&obj);
        i.data_views.insert(p, (bp, offset, len, track));
        obj.borrow_mut().exotic = Exotic::DataView(buffer);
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
    set_builtin(&it.global, "DataView", Value::Obj(ctor));
}
