//! Split out of builtins/mod.rs (behavior-preserving move).

use super::*;
mod cache;
mod scan;
pub(crate) use cache::Cache;

pub(super) fn install_json(it: &mut Interp) {
    let j = it.new_object();
    it.def_method(&j, "stringify", 3, |i, _t, args| {
        let value = arg(args, 0);
        let replacer = arg(args, 1);
        // The replacer is either a function, or an array PropertyList of keys (strings/numbers).
        let opts = if replacer.is_callable() {
            JsonOpts {
                func: Some(replacer),
                keys: None,
            }
        } else if json_is_array(i, &replacer)? {
            let len = match &replacer {
                Value::Obj(o) if proxy_pair(i, &replacer).is_none() => i.array_length(o),
                Value::Obj(o) => ab(i.to_length(o))?,
                _ => 0,
            };
            let mut list: Vec<String> = Vec::new();
            for k in 0..len {
                let item = ab(i.get_member(&replacer, &k.to_string()))?;
                // String/Number primitives and their wrappers contribute a key via ToString.
                let key = match &item {
                    Value::Str(s) => Some(s.to_string()),
                    Value::Num(n) => Some(i.num_to_str(*n)),
                    Value::Obj(o)
                        if matches!(o.borrow().exotic, Exotic::StrWrap(_) | Exotic::NumWrap(_)) =>
                    {
                        Some(ab(i.to_string(&item))?.to_string())
                    }
                    _ => None,
                };
                if let Some(key) = key {
                    if !list.contains(&key) {
                        list.push(key);
                    }
                }
            }
            JsonOpts {
                func: None,
                keys: Some(list),
            }
        } else {
            JsonOpts {
                func: None,
                keys: None,
            }
        };
        // The `space` argument: a Number/String wrapper is unwrapped first; then a Number becomes
        // that many spaces (clamped 0..10), a String its first 10 code units, else no indentation.
        let mut space = arg(args, 2);
        if let Value::Obj(o) = &space {
            let exotic = o.borrow().exotic.clone();
            match exotic {
                Exotic::NumWrap(_) => space = Value::Num(ab(i.to_number(&space))?),
                Exotic::StrWrap(_) => space = Value::Str(ab(i.to_string(&space))?),
                _ => {}
            }
        }
        let gap = match space {
            Value::Num(n) => {
                let n = if n.is_nan() { 0.0 } else { n.trunc() };
                " ".repeat(n.clamp(0.0, 10.0) as usize)
            }
            Value::Str(s) => crate::jstr::from_units(
                &crate::jstr::UnitIter::new(&s).take(10).collect::<Vec<_>>(),
            ),
            _ => String::new(),
        };
        let mut out = if matches!(value, Value::Obj(_)) {
            String::with_capacity(64)
        } else {
            String::new()
        };
        if opts.func.is_none()
            && opts.keys.is_none()
            && gap.is_empty()
            && matches!(value, Value::Obj(_))
        {
            if let Some(hit) = cache::encoded(i, &value) {
                return Ok(hit);
            }
            if write_json_data(i, &value, &mut out, &mut DataWalk::default()).is_some() {
                let result = Value::from_string(out);
                cache::remember_rows(i, &value, &result);
                return Ok(result);
            }
            out.clear();
        }
        // SerializeJSONProperty starts from a wrapper holder `{ "": value }`.
        let wrapper = i.new_object();
        set_data(&wrapper, "", value);
        if json_stringify_iter(i, &Value::Obj(wrapper), &opts, &gap, &mut out)? {
            // Repeated gaps can join a high surrogate with the low one that starts the next copy.
            Ok(Value::from_string(
                crate::jstr::canonicalize(&out).unwrap_or(out),
            ))
        } else {
            Ok(Value::Undefined)
        }
    });
    it.def_method(&j, "parse", 2, |i, _t, args| {
        let text = ab(i.to_string(&arg(args, 0)))?;
        let mut pos = 0;
        let reviver = arg(args, 1);
        // A callable reviver walks the result via InternalizeJSONProperty from a `{ "": v }` root,
        // recording primitive source spans for its `context` argument.
        if reviver.is_callable() {
            let (v, record) = json_parse_recorded(i, &text, &mut pos)?;
            json_skip_ws(text.as_bytes(), &mut pos);
            if pos != text.len() {
                return Err(i.make_error("SyntaxError", "Unexpected non-whitespace after JSON"));
            }
            let root = i.new_object();
            set_data(&root, "", v);
            return internalize_json_property(i, &Value::Obj(root), "", &reviver, Some(&record));
        }
        #[cfg(any(target_arch = "x86_64", lumen_arm64))]
        if let Some(hit) = cache::parsed(i, &text) {
            return Ok(hit);
        }
        let v = json_parse_value(i, &text, &mut pos)?;
        json_skip_ws(text.as_bytes(), &mut pos);
        if pos != text.len() {
            return Err(i.make_error("SyntaxError", "Unexpected non-whitespace after JSON"));
        }
        #[cfg(any(target_arch = "x86_64", lumen_arm64))]
        cache::remember_input(i, text, &v);
        Ok(v)
    });
    it.def_method(&j, "rawJSON", 1, |i, _t, args| {
        let text = ab(i.to_string(&arg(args, 0)))?.to_string();
        let bytes = text.as_bytes();
        if bytes.is_empty() {
            return Err(i.make_error("SyntaxError", "JSON.rawJSON: empty string"));
        }
        let is_ws = |c: u8| matches!(c, b'\t' | b'\n' | b'\r' | b' ');
        if is_ws(bytes[0]) || is_ws(*bytes.last().unwrap()) {
            return Err(i.make_error("SyntaxError", "JSON.rawJSON: leading/trailing whitespace"));
        }
        if bytes[0] == b'{' || bytes[0] == b'[' {
            return Err(i.make_error("SyntaxError", "JSON.rawJSON value must be a primitive"));
        }
        // Validate it is exactly one JSON value.
        let mut pos = 0;
        json_parse_value(i, &text, &mut pos)?;
        json_skip_ws(bytes, &mut pos);
        if pos != bytes.len() {
            return Err(i.make_error("SyntaxError", "JSON.rawJSON: invalid JSON text"));
        }
        let o = i.new_object();
        o.borrow_mut().proto = None;
        set_data(&o, "rawJSON", Value::from_string(text.clone()));
        set_internal(&o, "\u{0}raw_json", Value::from_string(text));
        i.freeze_object(&Value::Obj(o.clone()));
        Ok(Value::Obj(o))
    });
    it.def_method(&j, "isRawJSON", 1, |_i, _t, args| {
        Ok(Value::Bool(
            matches!(arg(args, 0), Value::Obj(o) if o.borrow().props.contains("\u{0}raw_json")),
        ))
    });
    set_to_string_tag(it, &j, "JSON");
    set_builtin(&it.global, "JSON", Value::Obj(j));
}

fn push_unicode_escape(out: &mut String, u: u16) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push('\\');
    out.push('u');
    out.push(HEX[((u >> 12) & 0x0f) as usize] as char);
    out.push(HEX[((u >> 8) & 0x0f) as usize] as char);
    out.push(HEX[((u >> 4) & 0x0f) as usize] as char);
    out.push(HEX[(u & 0x0f) as usize] as char);
}

fn write_json_quote(out: &mut String, s: &str) {
    out.push('"');
    let mut rest = s;
    loop {
        let index = scan::span::<true>(rest.as_bytes());
        if index == rest.len() {
            // Leave room for quotes and closing delimiters. Otherwise
            // a large last value can trigger another full-size growth
            // on the very next byte.
            if index >= 4096 {
                out.reserve(index + 64);
            }
            out.push_str(rest);
            out.push('"');
            return;
        };
        out.push_str(&rest[..index]);
        rest = &rest[index..];
        match rest.as_bytes()[0] {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            _ => break,
        }
        rest = &rest[1..];
    }
    let mut chars = rest.chars().peekable();
    while let Some(mut c) = chars.next() {
        // A smuggled pair round-trips as its real character. If that character itself falls in
        // the smuggle range (a real plane-16 PUA code point), keep the smuggled representation so
        // it isn't re-read as a lone surrogate below.
        if let Some(real) = chars.peek().and_then(|&n| crate::jstr::paired_char(c, n)) {
            if crate::jstr::smuggled(real).is_some() {
                out.push(c);
                out.push(chars.next().unwrap());
                continue;
            }
            chars.next();
            c = real;
        }
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => push_unicode_escape(out, c as u16),
            c => match crate::jstr::smuggled(c) {
                // Well-formed JSON.stringify: a lone surrogate is written as its \u escape.
                Some(u) => push_unicode_escape(out, u),
                None => out.push(c),
            },
        }
    }
    out.push('"');
}

#[derive(Default)]
struct DataWalk {
    seen: Vec<usize>,
    // No JavaScript runs on this path. A checked prototype chain remains
    // valid for siblings until this walk ends or restarts on the general path.
    checked_proto: [Option<Gc>; 2],
    // An ordinary shape identifies the ordered name sequence. Only remember
    // names that need no escaping, reordering, filtering or hook checks.
    // Property attributes and values are still read for every object.
    plain_keys: [[u32; 32]; 4],
}

// Reserve once per token. This common path receives a name already checked
// for escapes, or a string whose bytes have just passed the same test.
#[inline(always)]
fn append_token(out: &mut String, prefix: &str, text: &str, suffix: &str) {
    out.reserve(prefix.len() + text.len() + suffix.len());
    out.push_str(prefix);
    out.push_str(text);
    out.push_str(suffix);
}

#[inline(always)]
fn data_key(out: &mut String, key: &str, first: &mut bool, simple: bool) {
    let initial = std::mem::replace(first, false);
    if simple {
        append_token(out, if initial { "\"" } else { ",\"" }, key, "\":");
    } else {
        if !initial {
            out.push(',');
        }
        write_json_quote(out, key);
        out.push(':');
    }
}

#[inline(always)]
fn append_text(out: &mut String, s: &str) {
    // Limit this shortcut to short fields to avoid a second scan of
    // long escaped strings. The full serializer handles surrogate pairs.
    if s.len() <= 32 && scan::portable::<true>(s.as_bytes()) == s.len() {
        append_token(out, "\"", s, "\"");
    } else {
        write_json_quote(out, s);
    }
}

/// Compact JSON for data trees. No user code may run here: if any read could
/// be observable, discard the partial output and start SerializeJSONProperty
/// from the root. In particular, never resume with a borrowed parent after a
/// getter, proxy trap or toJSON call could have changed it.
fn write_json_data(i: &Interp, value: &Value, out: &mut String, walk: &mut DataWalk) -> Option<()> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Num(n) if !n.is_finite() => out.push_str("null"),
        Value::Num(n) => Interp::write_finite_number(out, *n),
        Value::Str(s) => write_json_quote(out, s),
        Value::Obj(o) => {
            let obj = o.borrow();
            let ptr = Rc::as_ptr(o) as usize;
            if !matches!(obj.call, Callable::None)
                || walk.seen.len() >= 128
                || walk.seen.contains(&ptr)
                || !obj.ic_plain.get()
                || !matches!(obj.exotic, Exotic::None | Exotic::Array)
            {
                return None;
            }
            if let Some(proto) = &obj.proto {
                let slot = usize::from(matches!(obj.exotic, Exotic::Array));
                if !walk.checked_proto[slot]
                    .as_ref()
                    .is_some_and(|prior| Rc::ptr_eq(prior, proto))
                {
                    let mut current = Some(proto.clone());
                    for _ in 1..32 {
                        let Some(node) = current.take() else { break };
                        let b = node.borrow();
                        if !b.ic_plain.get()
                            || !matches!(b.exotic, Exotic::None | Exotic::Array)
                            || b.props.contains("toJSON")
                        {
                            return None;
                        }
                        current = b.proto.clone();
                    }
                    if current.is_some() {
                        return None;
                    }
                    walk.checked_proto[slot] = Some(proto.clone());
                }
            }
            walk.seen.push(ptr);
            if matches!(obj.exotic, Exotic::Array) {
                // Arrays only visit indices below, so check named hooks here.
                if obj.props.contains("toJSON") || obj.props.contains("\0raw_json") {
                    return None;
                }
                out.push('[');
                for k in 0..i.array_length(o) {
                    // A hole can read an inherited property.
                    let prop = obj.props.get_index(k as u32)?;
                    if prop.accessor() {
                        return None;
                    }
                    if k != 0 {
                        out.push(',');
                    }
                    match prop.value() {
                        Value::Undefined | Value::Empty | Value::Sym(_) => out.push_str("null"),
                        v => write_json_data(i, &v, out, walk)?,
                    }
                }
                out.push(']');
            } else {
                out.push('{');
                let shape = obj.props.shape();
                let slot = shape as usize % 128;
                let known = shape != 0 && walk.plain_keys[slot / 32][slot % 32] == shape;
                let mut plain = !known;
                let mut first = true;
                for (key, prop) in obj.props.iter() {
                    if !known {
                        if matches!(&**key, "toJSON" | "\0raw_json") {
                            return None;
                        }
                        if !prop.enumerable()
                            || Interp::is_sym_key(key)
                            || Interp::is_private_key(key)
                        {
                            plain = false;
                            continue;
                        }
                        if canonical_index(key).is_some() {
                            return None;
                        }
                        plain &= scan::span::<true>(key.as_bytes()) == key.len();
                    } else if !prop.enumerable() {
                        continue;
                    }
                    if prop.accessor() {
                        return None;
                    }
                    // Packed property tags occupy NaN encodings. Finite
                    // numbers can be emitted without unpacking a JS value.
                    let n = f64::from_bits(prop.packed_bits());
                    if n.is_finite() {
                        data_key(out, key, &mut first, known || plain);
                        if let Some(text) = crate::jstr::integer_digits(n, &mut [0; 11]) {
                            out.push_str(text);
                        } else {
                            Interp::write_finite_number(out, n);
                        }
                        continue;
                    }
                    if prop
                        .with_string(|text| {
                            data_key(out, key, &mut first, known || plain);
                            append_text(out, text);
                        })
                        .is_some()
                    {
                        continue;
                    }
                    let v = prop.value();
                    if matches!(v, Value::Undefined | Value::Empty | Value::Sym(_)) {
                        continue;
                    }
                    data_key(out, key, &mut first, known || plain);
                    write_json_data(i, &v, out, walk)?;
                }
                if plain {
                    walk.plain_keys[slot / 32][slot % 32] = shape;
                }
                out.push('}');
            }
            walk.seen.pop();
        }
        _ => return None,
    }
    Some(())
}

/// JSON.stringify options: an optional function replacer and/or an array PropertyList of keys.
struct JsonOpts {
    func: Option<Value>,
    keys: Option<Vec<String>>,
}

/// [[Delete]] for the JSON reviver: trap-aware, discarding the boolean status (per `Perform ?`).
fn json_delete_prop(i: &mut Interp, holder: &Value, key: &str) -> Result<(), Value> {
    if let Some((target, handler)) = proxy_pair(i, holder) {
        ab(i.proxy_delete(target, handler, key))?;
        return Ok(());
    }
    if let Value::Obj(o) = holder {
        let configurable = o
            .borrow()
            .props
            .get(key)
            .map(|p| p.configurable())
            .unwrap_or(true);
        if configurable {
            o.borrow_mut().props.remove(key);
        }
    }
    Ok(())
}

/// CreateDataProperty for the JSON reviver: a { value, writable, enumerable, configurable: true }
/// data property, trap-aware for proxy holders.
fn json_create_data_prop(i: &mut Interp, holder: &Value, key: &str, v: Value) -> Result<(), Value> {
    // A false [[DefineOwnProperty]] result is ignored by InternalizeJSONProperty.
    ab(create_data_property(i, holder, key, v))?;
    Ok(())
}

/// InternalizeJSONProperty: recursively walk the parsed value, applying the reviver bottom-up. The
/// optional record carries primitive source text for the reviver's `context.source`.
fn internalize_json_property(
    i: &mut Interp,
    holder: &Value,
    name: &str,
    reviver: &Value,
    record: Option<&JsonRecord>,
) -> Result<Value, Value> {
    let val = ab(i.get_member(holder, name))?;
    if matches!(val, Value::Obj(_)) {
        if json_is_array(i, &val)? {
            let len = match val.as_obj() {
                Some(o) => ab(i.to_length(o))?,
                None => 0,
            };
            for idx in 0..len {
                let k = idx.to_string();
                let child = match record {
                    Some(JsonRecord::Arr(elems)) => elems.get(idx),
                    _ => None,
                };
                let new_el = internalize_json_property(i, &val, &k, reviver, child)?;
                if matches!(new_el, Value::Undefined) {
                    json_delete_prop(i, &val, &k)?;
                } else {
                    json_create_data_prop(i, &val, &k, new_el)?;
                }
            }
        } else {
            let keys: Vec<String> = if proxy_pair(i, &val).is_some() {
                proxy_enum_string_keys(i, &val)?
                    .iter()
                    .filter_map(|k| match k {
                        Value::Str(s) => Some(s.to_string()),
                        _ => None,
                    })
                    .collect()
            } else if let Some(info) = val.as_obj().and_then(|o| ta_info(i, o)) {
                // A TypedArray holder (a reviver may graft one in) walks its integer indices.
                (0..i.ta_len(&info).unwrap_or(0))
                    .map(|k| k.to_string())
                    .collect()
            } else {
                val.as_obj()
                    .map(|o| ordered_enum_keys(o).iter().map(|k| k.to_string()).collect())
                    .unwrap_or_default()
            };
            for k in keys {
                let child = match record {
                    Some(JsonRecord::Obj(entries)) => {
                        entries.iter().find(|(key, _)| key == &k).map(|(_, r)| r)
                    }
                    _ => None,
                };
                let new_el = internalize_json_property(i, &val, &k, reviver, child)?;
                if matches!(new_el, Value::Undefined) {
                    json_delete_prop(i, &val, &k)?;
                } else {
                    json_create_data_prop(i, &val, &k, new_el)?;
                }
            }
        }
    }
    // The `context` argument: a primitive leaf whose value is still the originally-parsed one (i.e.
    // not forward-modified by the reviver) exposes its exact source text.
    let context = i.new_object();
    if let Some(JsonRecord::Prim(src, parsed)) = record {
        if !matches!(val, Value::Obj(_)) && same_value(&val, parsed) {
            set_data(&context, "source", Value::from_string(src.clone()));
        }
    }
    ab(i.call(
        reviver.clone(),
        holder.clone(),
        &[
            Value::from_string(name.to_string()),
            val,
            Value::Obj(context),
        ],
    ))
}

enum StringifyFrame {
    Array {
        holder: Value,
        ptr: usize,
        len: usize,
        next_idx: usize,
    },
    Object {
        holder: Value,
        ptr: usize,
        keys: Vec<String>,
        next_idx: usize,
        start: usize,
    },
}

enum PropOutcome {
    Wrote,
    Omitted,
    Pushed,
}

/// Serialize one property (`SerializeJSONProperty`). Primitives and `JSON.rawJSON` write directly
/// into `out`; nested arrays/objects push a frame onto `stack` so arbitrarily deep acyclic graphs
/// serialize iteratively without consuming native call-stack frames.
fn serialize_json_prop(
    i: &mut Interp,
    holder: &Value,
    key: &str,
    opts: &JsonOpts,
    gap: &str,
    indent: &mut String,
    seen: &mut crate::fasthash::FastSet<usize>,
    stack: &mut Vec<StringifyFrame>,
    out: &mut String,
) -> Result<PropOutcome, Value> {
    // SerializeJSONProperty: fetch the value, then apply toJSON, then the function replacer.
    let mut value = ab(i.get_member(holder, key))?;
    if matches!(value, Value::Obj(_) | Value::BigInt(_)) {
        let tojson = ab(i.get_member(&value, "toJSON"))?;
        if tojson.is_callable() {
            value = ab(i.call(
                tojson,
                value.clone(),
                &[Value::from_string(key.to_string())],
            ))?;
        }
    }
    if let Some(func) = &opts.func {
        value = ab(i.call(
            func.clone(),
            holder.clone(),
            &[Value::from_string(key.to_string()), value],
        ))?;
    }
    // A JSON.rawJSON object serializes as its stored raw text, verbatim.
    if let Value::Obj(o) = &value {
        if let Some(Value::Str(raw)) = o.borrow().props.get("\u{0}raw_json").map(|p| p.value()) {
            out.push_str(&raw);
            return Ok(PropOutcome::Wrote);
        }
    }
    // A primitive-wrapper object re-coerces through ToNumber/ToString (so an overridden
    // valueOf/toString is observed); booleans read the wrapped datum directly.
    if let Value::Obj(o) = &value {
        let exotic = o.borrow().exotic.clone();
        match exotic {
            Exotic::NumWrap(_) => value = Value::Num(ab(i.to_number(&value))?),
            Exotic::StrWrap(_) => value = Value::Str(ab(i.to_string(&value))?),
            Exotic::BoolWrap(b) => value = Value::Bool(b),
            Exotic::BigIntWrap(_) => {
                return Err(i.make_error("TypeError", "Do not know how to serialize a BigInt"));
            }
            _ => {}
        }
    }
    match &value {
        Value::Undefined | Value::Empty | Value::Sym(_) => Ok(PropOutcome::Omitted),
        Value::BigInt(_) => Err(i.make_error("TypeError", "Do not know how to serialize a BigInt")),
        Value::Null => {
            out.push_str("null");
            Ok(PropOutcome::Wrote)
        }
        Value::Bool(b) => {
            out.push_str(if *b { "true" } else { "false" });
            Ok(PropOutcome::Wrote)
        }
        Value::Num(n) if !n.is_finite() => {
            out.push_str("null");
            Ok(PropOutcome::Wrote)
        }
        Value::Num(n) => {
            Interp::write_finite_number(out, *n);
            Ok(PropOutcome::Wrote)
        }
        Value::Str(s) => {
            write_json_quote(out, s);
            Ok(PropOutcome::Wrote)
        }
        Value::Obj(o) => {
            if !matches!(o.borrow().call, Callable::None) {
                return Ok(PropOutcome::Omitted); // functions are omitted
            }
            let ptr = Rc::as_ptr(o) as usize;
            if !seen.insert(ptr) {
                return Err(i.make_error("TypeError", "Converting circular structure to JSON"));
            }
            // IsArray sees through proxies; key enumeration / length use proxy-aware operations.
            let is_array = json_is_array(i, &value)?;
            let is_proxy = proxy_pair(i, &value).is_some();
            if is_array {
                let len = if is_proxy {
                    ab(i.to_length(o))?
                } else {
                    i.array_length(o)
                };
                out.push('[');
                indent.push_str(gap);
                stack.push(StringifyFrame::Array {
                    holder: value,
                    ptr,
                    len,
                    next_idx: 0,
                });
            } else {
                // An array replacer restricts the keys (in its order); else all enumerable keys.
                let keys: Vec<String> = match &opts.keys {
                    Some(list) => list.clone(),
                    None if is_proxy => proxy_enum_string_keys(i, &value)?
                        .iter()
                        .filter_map(|k| match k {
                            Value::Str(s) => Some(s.to_string()),
                            _ => None,
                        })
                        .collect(),
                    None => {
                        // A TypedArray's elements are not in its property map.
                        let elements = ta_info(i, o).and_then(|info| i.ta_len(&info));
                        (0..elements.unwrap_or(0))
                            .map(|k| k.to_string())
                            .chain(ordered_enum_keys(o).iter().map(|k| k.to_string()))
                            .collect()
                    }
                };
                out.push('{');
                let start = out.len();
                indent.push_str(gap);
                stack.push(StringifyFrame::Object {
                    holder: value,
                    ptr,
                    keys,
                    next_idx: 0,
                    start,
                });
            }
            Ok(PropOutcome::Pushed)
        }
    }
}

/// Iterative `SerializeJSONProperty` driver starting from the `{ "": value }` wrapper.
/// Returns `false` when the top-level value is omitted (`JSON.stringify` returns `undefined`).
fn json_stringify_iter(
    i: &mut Interp,
    wrapper: &Value,
    opts: &JsonOpts,
    gap: &str,
    out: &mut String,
) -> Result<bool, Value> {
    let mut seen = crate::fasthash::FastSet::default();
    let mut stack = Vec::new();
    let mut indent = String::new();

    match serialize_json_prop(
        i,
        wrapper,
        "",
        opts,
        gap,
        &mut indent,
        &mut seen,
        &mut stack,
        out,
    )? {
        PropOutcome::Omitted => return Ok(false),
        PropOutcome::Wrote => return Ok(true),
        PropOutcome::Pushed => {}
    }

    while let Some(frame) = stack.last_mut() {
        match frame {
            StringifyFrame::Array {
                holder,
                len,
                next_idx,
                ..
            } => {
                if *next_idx < *len {
                    let k = *next_idx;
                    *next_idx += 1;
                    if k != 0 {
                        out.push(',');
                    }
                    if !gap.is_empty() {
                        out.push('\n');
                        out.push_str(&indent);
                    }
                    let holder = holder.clone();
                    let key = k.to_string();
                    if matches!(
                        serialize_json_prop(
                            i,
                            &holder,
                            &key,
                            opts,
                            gap,
                            &mut indent,
                            &mut seen,
                            &mut stack,
                            out,
                        )?,
                        PropOutcome::Omitted
                    ) {
                        out.push_str("null");
                    }
                } else if let Some(StringifyFrame::Array { ptr, len, .. }) = stack.pop() {
                    seen.remove(&ptr);
                    indent.truncate(indent.len() - gap.len());
                    if len != 0 && !gap.is_empty() {
                        out.push('\n');
                        out.push_str(&indent);
                    }
                    out.push(']');
                }
            }
            StringifyFrame::Object {
                holder,
                keys,
                next_idx,
                start,
                ..
            } => {
                if *next_idx < keys.len() {
                    let idx = *next_idx;
                    *next_idx += 1;
                    let start = *start;
                    // An omitted property takes its comma, indentation and key with it.
                    let checkpoint = out.len();
                    if checkpoint != start {
                        out.push(',');
                    }
                    if !gap.is_empty() {
                        out.push('\n');
                        out.push_str(&indent);
                    }
                    let key = keys[idx].clone();
                    write_json_quote(out, &key);
                    out.push(':');
                    if !gap.is_empty() {
                        out.push(' ');
                    }
                    let holder = holder.clone();
                    if matches!(
                        serialize_json_prop(
                            i,
                            &holder,
                            &key,
                            opts,
                            gap,
                            &mut indent,
                            &mut seen,
                            &mut stack,
                            out,
                        )?,
                        PropOutcome::Omitted
                    ) {
                        out.truncate(checkpoint);
                    }
                } else if let Some(StringifyFrame::Object { ptr, start, .. }) = stack.pop() {
                    seen.remove(&ptr);
                    indent.truncate(indent.len() - gap.len());
                    if out.len() != start && !gap.is_empty() {
                        out.push('\n');
                        out.push_str(&indent);
                    }
                    out.push('}');
                }
            }
        }
    }
    Ok(true)
}

fn json_skip_ws(chars: &[u8], pos: &mut usize) {
    while *pos < chars.len() && matches!(chars[*pos], b' ' | b'\t' | b'\n' | b'\r') {
        *pos += 1;
    }
}

fn json_parse_value(i: &mut Interp, source: &str, pos: &mut usize) -> Result<Value, Value> {
    let chars = source.as_bytes();
    json_skip_ws(chars, pos);
    let c = *chars
        .get(*pos)
        .ok_or_else(|| i.make_error("SyntaxError", "Unexpected end of JSON input"))?;
    match c {
        b'{' => {
            *pos += 1;
            let obj = i.new_object();
            json_skip_ws(chars, pos);
            if chars.get(*pos) == Some(&b'}') {
                *pos += 1;
                return Ok(Value::Obj(obj));
            }
            loop {
                json_skip_ws(chars, pos);
                if chars.get(*pos) != Some(&b'"') {
                    return Err(i.make_error("SyntaxError", "Expected string key in JSON object"));
                }
                let key = json_parse_string(i, source, pos)?;
                json_skip_ws(chars, pos);
                if chars.get(*pos) != Some(&b':') {
                    return Err(i.make_error("SyntaxError", "Expected ':' in JSON object"));
                }
                *pos += 1;
                let v = json_parse_value(i, source, pos)?;
                set_data(&obj, &key, v);
                json_skip_ws(chars, pos);
                match chars.get(*pos) {
                    Some(b',') => {
                        *pos += 1;
                    }
                    Some(b'}') => {
                        *pos += 1;
                        break;
                    }
                    _ => {
                        return Err(
                            i.make_error("SyntaxError", "Expected ',' or '}' in JSON object")
                        );
                    }
                }
            }
            Ok(Value::Obj(obj))
        }
        b'[' => {
            *pos += 1;
            let mut items = Vec::new();
            json_skip_ws(chars, pos);
            if chars.get(*pos) == Some(&b']') {
                *pos += 1;
                return Ok(i.make_array(items));
            }
            loop {
                items.push(json_parse_value(i, source, pos)?);
                json_skip_ws(chars, pos);
                match chars.get(*pos) {
                    Some(b',') => {
                        *pos += 1;
                    }
                    Some(b']') => {
                        *pos += 1;
                        break;
                    }
                    _ => {
                        return Err(
                            i.make_error("SyntaxError", "Expected ',' or ']' in JSON array")
                        );
                    }
                }
            }
            Ok(i.make_array(items))
        }
        b'"' => Ok(Value::str(json_parse_string(i, source, pos)?.as_ref())),
        b't' => json_parse_lit(i, source, pos, "true", Value::Bool(true)),
        b'f' => json_parse_lit(i, source, pos, "false", Value::Bool(false)),
        b'n' => json_parse_lit(i, source, pos, "null", Value::Null),
        b'-' | b'0'..=b'9' => {
            let start = *pos;
            // Strict JSON number grammar: -?(0|[1-9]\d*)(\.\d+)?([eE][+-]?\d+)? — no leading
            // zeros, a mandatory integer part, and at least one digit after `.` / exponent.
            let err = || i.make_error("SyntaxError", "Invalid number in JSON");
            let at = |p: usize| chars.get(p).copied();
            let negative = c == b'-';
            *pos += usize::from(negative);
            // Up to 15 digits always fit exactly in a JS Number. Accumulate
            // while checking the grammar, preserving the sign of -0.
            let digits = *pos;
            let mut integer = 0u64;
            match at(*pos) {
                Some(b'0') => *pos += 1,
                Some(b'1'..=b'9') => {
                    while let Some(d @ b'0'..=b'9') = at(*pos) {
                        integer = integer.wrapping_mul(10).wrapping_add(u64::from(d - b'0'));
                        *pos += 1;
                    }
                }
                _ => return Err(err()),
            }
            if *pos - digits <= 15 && !matches!(at(*pos), Some(b'.' | b'e' | b'E')) {
                let value = integer as f64;
                return Ok(Value::Num(if negative { -value } else { value }));
            }
            if at(*pos) == Some(b'.') {
                *pos += 1;
                if !matches!(at(*pos), Some(b'0'..=b'9')) {
                    return Err(err());
                }
                while matches!(at(*pos), Some(b'0'..=b'9')) {
                    *pos += 1;
                }
            }
            if matches!(at(*pos), Some(b'e' | b'E')) {
                *pos += 1;
                if matches!(at(*pos), Some(b'+' | b'-')) {
                    *pos += 1;
                }
                if !matches!(at(*pos), Some(b'0'..=b'9')) {
                    return Err(err());
                }
                while matches!(at(*pos), Some(b'0'..=b'9')) {
                    *pos += 1;
                }
            }
            let s = &source[start..*pos];
            s.parse::<f64>().map(Value::Num).map_err(|_| err())
        }
        _ => Err(i.make_error("SyntaxError", "Unexpected token in JSON")),
    }
}

/// A parallel parse tree recording the source text of every primitive leaf, so the JSON.parse
/// reviver can receive a `context` argument with a `source` property (ES2025 source-text access).
enum JsonRecord {
    Prim(String, Value),
    Arr(Vec<JsonRecord>),
    Obj(Vec<(String, JsonRecord)>),
}

/// Mirror of `json_parse_value` that also returns a `JsonRecord`. Containers are framed inline;
/// primitive leaves delegate to `json_parse_value` and capture their exact source span.
fn json_parse_recorded(
    i: &mut Interp,
    source: &str,
    pos: &mut usize,
) -> Result<(Value, JsonRecord), Value> {
    let chars = source.as_bytes();
    json_skip_ws(chars, pos);
    let c = *chars
        .get(*pos)
        .ok_or_else(|| i.make_error("SyntaxError", "Unexpected end of JSON input"))?;
    match c {
        b'{' => {
            *pos += 1;
            let obj = i.new_object();
            let mut rec: Vec<(String, JsonRecord)> = Vec::new();
            json_skip_ws(chars, pos);
            if chars.get(*pos) == Some(&b'}') {
                *pos += 1;
                return Ok((Value::Obj(obj), JsonRecord::Obj(rec)));
            }
            loop {
                json_skip_ws(chars, pos);
                if chars.get(*pos) != Some(&b'"') {
                    return Err(i.make_error("SyntaxError", "Expected string key in JSON object"));
                }
                let key = json_parse_string(i, source, pos)?;
                json_skip_ws(chars, pos);
                if chars.get(*pos) != Some(&b':') {
                    return Err(i.make_error("SyntaxError", "Expected ':' in JSON object"));
                }
                *pos += 1;
                let (v, vr) = json_parse_recorded(i, source, pos)?;
                let key = key.into_owned();
                set_data(&obj, &key, v);
                rec.retain(|(k, _)| k != &key);
                rec.push((key, vr));
                json_skip_ws(chars, pos);
                match chars.get(*pos) {
                    Some(b',') => *pos += 1,
                    Some(b'}') => {
                        *pos += 1;
                        break;
                    }
                    _ => {
                        return Err(
                            i.make_error("SyntaxError", "Expected ',' or '}' in JSON object")
                        );
                    }
                }
            }
            Ok((Value::Obj(obj), JsonRecord::Obj(rec)))
        }
        b'[' => {
            *pos += 1;
            let mut items = Vec::new();
            let mut rec = Vec::new();
            json_skip_ws(chars, pos);
            if chars.get(*pos) == Some(&b']') {
                *pos += 1;
                return Ok((i.make_array(items), JsonRecord::Arr(rec)));
            }
            loop {
                let (v, vr) = json_parse_recorded(i, source, pos)?;
                items.push(v);
                rec.push(vr);
                json_skip_ws(chars, pos);
                match chars.get(*pos) {
                    Some(b',') => *pos += 1,
                    Some(b']') => {
                        *pos += 1;
                        break;
                    }
                    _ => {
                        return Err(
                            i.make_error("SyntaxError", "Expected ',' or ']' in JSON array")
                        );
                    }
                }
            }
            Ok((i.make_array(items), JsonRecord::Arr(rec)))
        }
        _ => {
            let start = *pos;
            let v = json_parse_value(i, source, pos)?;
            let src = source[start..*pos].to_owned();
            Ok((v.clone(), JsonRecord::Prim(src, v)))
        }
    }
}

fn json_parse_lit(
    i: &mut Interp,
    source: &str,
    pos: &mut usize,
    lit: &str,
    val: Value,
) -> Result<Value, Value> {
    let chars = source.as_bytes();
    for expect in lit.bytes() {
        if chars.get(*pos) != Some(&expect) {
            return Err(i.make_error("SyntaxError", "Invalid literal in JSON"));
        }
        *pos += 1;
    }
    Ok(val)
}

/// All delimiters are ASCII. Scan the UTF-8 input in place and borrow the
/// common unescaped case. Byte slicing only happens at ASCII boundaries.
fn json_parse_string<'a>(
    i: &mut Interp,
    source: &'a str,
    pos: &mut usize,
) -> Result<std::borrow::Cow<'a, str>, Value> {
    use std::borrow::Cow;
    let bytes = source.as_bytes();
    *pos += 1;
    let mut start = *pos;
    let mut out = String::new();
    while *pos < bytes.len() {
        *pos += scan::span::<false>(&bytes[*pos..]);
        let Some(&c) = bytes.get(*pos) else { break };
        *pos += 1;
        match c {
            b'"' => {
                let tail = &source[start..*pos - 1];
                if out.is_empty() {
                    return Ok(Cow::Borrowed(tail));
                }
                out.push_str(tail);
                return Ok(Cow::Owned(out));
            }
            b'\\' => {
                out.push_str(&source[start..*pos - 1]);
                let e = *bytes
                    .get(*pos)
                    .ok_or_else(|| i.make_error("SyntaxError", "Bad escape in JSON"))?;
                *pos += 1;
                match e {
                    b'"' | b'\\' | b'/' => out.push(e as char),
                    b'n' => out.push('\n'),
                    b't' => out.push('\t'),
                    b'r' => out.push('\r'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'u' => {
                        let n = json_hex(bytes, *pos)
                            .ok_or_else(|| i.make_error("SyntaxError", "Bad \\u escape in JSON"))?;
                        *pos += 4;
                        if (0xD800..0xDC00).contains(&n) && bytes[*pos..].starts_with(b"\\u") {
                            if let Some(low @ 0xDC00..=0xDFFF) = json_hex(bytes, *pos + 2) {
                                *pos += 6;
                                crate::jstr::append_units(&mut out, &[n, low]);
                                start = *pos;
                                continue;
                            }
                        }
                        out.push(
                            char::from_u32(n).unwrap_or_else(|| crate::jstr::smuggle(n as u16)),
                        );
                    }
                    _ => return Err(i.make_error("SyntaxError", "Bad escape in JSON")),
                }
                start = *pos;
            }
            0..=0x1f => {
                return Err(
                    i.make_error("SyntaxError", "Unescaped control character in JSON string")
                )
            }
            _ => {}
        }
    }
    Err(i.make_error("SyntaxError", "Unterminated JSON string"))
}

fn json_hex(bytes: &[u8], start: usize) -> Option<u32> {
    let mut value = 0;
    for &byte in bytes.get(start..start + 4)? {
        value = (value << 4) | (byte as char).to_digit(16)?;
    }
    Some(value)
}
