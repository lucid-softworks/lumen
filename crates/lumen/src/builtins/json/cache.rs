//! Two bounded per-interpreter caches. Neither holds any JS objects.
//! Parsing reuses only a validated recipe. Stringification validates all
//! current property descriptors and primitive values before reusing text.
use super::*;
use crate::lstr::LStr;

#[derive(Default)]
pub(crate) struct Cache {
    #[cfg(any(target_arch = "x86_64", lumen_arm64))]
    input: Option<(LStr, Option<Literal>)>,
    last_array: usize,
    rows: Option<Rows>,
}

#[cfg(any(target_arch = "x86_64", lumen_arm64))]
pub(super) fn parsed(i: &Interp, text: &LStr) -> Option<Value> {
    let (source, recipe) = i.json_cache.input.as_ref()?;
    if source != text {
        return None;
    }
    Some(
        recipe
            .as_ref()?
            .instantiate_value(&i.object_proto, &i.array_proto, &Default::default()),
    )
}

#[cfg(any(target_arch = "x86_64", lumen_arm64))]
pub(super) fn remember_input(i: &mut Interp, text: LStr, result: &Value) {
    if !(4096..=1_048_576).contains(&text.len()) || !matches!(result, Value::Obj(_)) {
        return;
    }
    // A one-off document never pays the extra traversal. Only build
    // from a freshly parsed result, before user code can mutate it.
    if let Some((source, recipe)) = &mut i.json_cache.input {
        if *source == text {
            *recipe = capture(result, 0, &mut 65536);
            if recipe.is_none() {
                i.json_cache.input = None;
            }
            return;
        }
    }
    i.json_cache.input = Some((text, None));
}

#[cfg(any(target_arch = "x86_64", lumen_arm64))]
fn capture(v: &Value, depth: u32, remaining: &mut usize) -> Option<Literal> {
    if depth > 64 || *remaining == 0 {
        return None;
    }
    *remaining -= 1;
    let Value::Obj(o) = v else {
        return Some(Literal::Primitive(v.clone()));
    };
    let obj = o.borrow();
    if matches!(obj.exotic, Exotic::Array) {
        let n = obj.props.length_property()?.value().as_num_opt()? as usize;
        if n > *remaining {
            return None;
        }
        let mut items = Vec::with_capacity(n);
        for k in 0..n {
            items.push(capture(
                &obj.props.get_index(k as u32)?.value(),
                depth + 1,
                remaining,
            )?);
        }
        return Some(Literal::List(items.into()));
    }
    let mut fields = Vec::new();
    for (key, prop) in obj.props.iter() {
        // Deferred literal storage only models ordinary named data.
        if fields.len() >= 16
            || canonical_index(key).is_some()
            || key.starts_with('\0')
            || matches!(&**key, "length" | "prototype")
            || prop.accessor()
            || !prop.enumerable()
        {
            return None;
        }
        fields.push((key.clone(), capture(&prop.value(), depth + 1, remaining)?));
    }
    Some(Literal::Object(Rc::new(LiteralObject {
        shape: obj.props.shape(),
        fields,
        nodes: 1,
        observed: Default::default(),
        depth: 1,
    })))
}

// A record batch can be serialized repeatedly between edits. Store only
// the last layout, packed primitive words and their string owners. Holding
// each string prevents both allocation-address reuse and in-place append.
struct Rows {
    keys: Vec<Rc<str>>,
    words: Vec<u64>,
    strings: Vec<LStr>,
    encoded: LStr,
}

fn regular(obj: &Object, proto: &Gc) -> bool {
    obj.ic_plain.get()
        && matches!(obj.call, Callable::None)
        && obj.proto.as_ref().is_some_and(|p| Rc::ptr_eq(p, proto))
}

fn array_len(i: &Interp, obj: &Object) -> Option<usize> {
    if !matches!(obj.exotic, Exotic::Array)
        || !regular(obj, &i.array_proto)
        || obj.props.contains("toJSON")
        || obj.props.contains("\0raw_json")
    {
        return None;
    }
    let array = i.array_proto.borrow();
    let object = i.object_proto.borrow();
    if !regular(&array, &i.object_proto)
        || !matches!(array.exotic, Exotic::Array)
        || !object.ic_plain.get()
        || !matches!(object.exotic, Exotic::None)
        || object.proto.is_some()
        || array.props.contains("toJSON")
        || object.props.contains("toJSON")
    {
        return None;
    }
    obj.props
        .length_property()?
        .value()
        .as_num_opt()
        .map(|n| n as usize)
}

pub(super) fn encoded(i: &Interp, v: &Value) -> Option<Value> {
    let rows = i.json_cache.rows.as_ref()?;
    let root = v.as_obj()?;
    if Rc::as_ptr(root) as usize != i.json_cache.last_array {
        return None;
    }
    let a = root.borrow();
    let n = array_len(i, &a)?;
    let width = rows.keys.len();
    if n != rows.words.len() / width {
        return None;
    }
    let valid = a.props.all_indexed_data(n, |idx, prop| {
        let Value::Obj(row) = prop.value() else {
            return false;
        };
        let row = row.borrow();
        if !regular(&row, &i.object_proto) || !matches!(row.exotic, Exotic::None) {
            return false;
        }
        let mut fields = row.props.iter();
        for (j, key) in rows.keys.iter().enumerate() {
            let Some((k, p)) = fields.next() else {
                return false;
            };
            if !Rc::ptr_eq(k, key) && k != key
                || p.accessor()
                || !p.enumerable()
                || p.packed_bits() != rows.words[idx * width + j]
            {
                return false;
            }
        }
        fields.next().is_none()
    });
    valid.then(|| Value::Str(rows.encoded.clone()))
}

pub(super) fn remember_rows(i: &mut Interp, v: &Value, result: &Value) {
    let (Some(root), Value::Str(text)) = (v.as_obj(), result) else {
        return;
    };
    if !(4096..=1_048_576).contains(&text.len()) {
        return;
    }
    let a = root.borrow();
    if !matches!(a.exotic, Exotic::Array) {
        return;
    }
    let identity = Rc::as_ptr(root) as usize;
    if std::mem::replace(&mut i.json_cache.last_array, identity) != identity {
        i.json_cache.rows = None;
        return;
    }
    i.json_cache.rows = None;
    let Some(n) = array_len(i, &a) else { return };
    if !(64..=32768).contains(&n) {
        return;
    }
    let mut rows = Rows {
        keys: Vec::new(),
        words: Vec::new(),
        strings: Vec::new(),
        encoded: text.clone(),
    };
    let accepted = a.props.all_indexed_data(n, |idx, prop| {
        let Value::Obj(row) = prop.value() else {
            return false;
        };
        let row = row.borrow();
        if !regular(&row, &i.object_proto) || !matches!(row.exotic, Exotic::None) {
            return false;
        }
        let mut count = 0;
        for (key, p) in row.props.iter() {
            if count >= 16 || p.accessor() || !p.enumerable() {
                return false;
            }
            if idx == 0 {
                if matches!(&**key, "toJSON" | "\0raw_json")
                    || Interp::is_sym_key(key)
                    || Interp::is_private_key(key)
                    || canonical_index(key).is_some()
                {
                    return false;
                }
                rows.keys.push(key.clone());
            } else if rows.keys.get(count) != Some(key) {
                return false;
            }
            match p.value() {
                Value::Str(s) => rows.strings.push(s),
                Value::Bool(_) | Value::Num(_) | Value::Null => {}
                _ => return false,
            }
            rows.words.push(p.packed_bits());
            count += 1;
        }
        count > 0 && count == rows.keys.len() && rows.words.len() <= 65536
    });
    if accepted {
        i.json_cache.rows = Some(rows);
    }
}
