//! Live Map and Set iteration across mutation.

use crate::builtins::collection_data::CollectionKind;
use crate::builtins::{ab, arg, coll_ptr, coll_ptr_kind, iter_result, map_ptr, set_internal};
use crate::interpreter::Interp;
use crate::value::{set_builtin, Gc, Object, Value};

/// Build a live iterator over a Map/Set. `kind`: 0 = values, 1 = keys, 2 = [key,value].
/// Like [`collection_iter`] but brand-checks the exact collection kind ("Set" / "Map").
pub(super) fn collection_iter_kind(
    i: &mut Interp,
    this: &Value,
    kind: u8,
    want: &str,
) -> Result<Value, Value> {
    coll_ptr_kind(i, this, Some(want))?;
    collection_iter(i, this, kind)
}

/// forEach shared by Map/Set, brand-checking the exact kind.
pub(super) fn collection_for_each(
    i: &mut Interp,
    this: Value,
    a: &[Value],
    want: Option<&str>,
) -> Result<Value, Value> {
    let ptr = coll_ptr_kind(i, &this, want)?;
    let cb = arg(a, 0);
    if !cb.is_callable() {
        return Err(i.make_error("TypeError", "forEach callback is not callable"));
    }
    let cb_this = arg(a, 1);
    // Iterate the LIVE backing list by index (positions are stable — deletes leave tombstones), so
    // entries appended during the callback are visited and deleted entries are skipped.
    let mut idx = 0usize;
    loop {
        let entry = i.map_data.get(&ptr).and_then(|e| e.next(&mut idx).cloned());
        let (k, v) = match entry {
            Some(kv) => kv,
            None => break,
        };
        ab(i.call(cb.clone(), cb_this.clone(), &[v, k, this.clone()]))?;
    }
    Ok(Value::Undefined)
}

fn collection_iter(i: &mut Interp, this: &Value, kind: u8) -> Result<Value, Value> {
    let ptr = coll_ptr(i, this)?;
    let is_set = i.map_data[&ptr].kind() == CollectionKind::Set;
    let key = if is_set {
        "%SetIteratorPrototype%"
    } else {
        "%MapIteratorPrototype%"
    };
    let proto = i
        .extra_protos
        .get(key)
        .cloned()
        .or_else(|| i.extra_protos.get("%IteratorPrototype%").cloned());
    let obj = Object::new(proto);
    set_builtin(&obj, "__ci_coll", this.clone());
    set_builtin(&obj, "__ci_index", Value::Num(0.0));
    set_builtin(&obj, "__ci_kind", Value::Num(kind as f64));
    Ok(Value::Obj(obj))
}

/// `next()` for a Map/Set iterator: reads the live backing entries at the current index (so entries
/// appended during iteration are observed). The `__ci_coll` slot is the brand, and the collection it
/// holds must be the kind this `next` belongs to.
pub(super) fn map_iter_next(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    iter_next(i, &this, CollectionKind::Map)
}

pub(super) fn set_iter_next(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    iter_next(i, &this, CollectionKind::Set)
}

fn iter_next(i: &mut Interp, this: &Value, want: CollectionKind) -> Result<Value, Value> {
    let result = collection_step(i, this, want)?;
    Ok(match result {
        Some((first, second)) => {
            let value = match second {
                Some(v) => i.make_array(vec![first, v]),
                None => first,
            };
            iter_result(i, value, false)
        }
        None => iter_result(i, Value::Undefined, true),
    })
}

impl Interp {
    /// Only a captured intrinsic from this realm can skip the intermediate
    /// result object. The real cursor still drives mutation and IteratorClose.
    /// Returns the kind of iterator that `next` accepts.
    pub(crate) fn collection_next_intrinsic(&self, next: &Value) -> Option<CollectionKind> {
        let Value::Obj(next) = next else {
            return None;
        };
        [
            ("%MapIteratorNext%", CollectionKind::Map),
            ("%SetIteratorNext%", CollectionKind::Set),
        ]
        .into_iter()
        .find(|(key, _)| {
            self.extra_protos
                .get(*key)
                .is_some_and(|f| std::rc::Rc::ptr_eq(next, f))
        })
        .map(|(_, kind)| kind)
    }

    /// A second value denotes a fresh entries() pair, still unobserved by JS.
    pub(crate) fn collection_step(
        &mut self,
        iter: &Value,
        want: CollectionKind,
    ) -> Result<Option<(Value, Option<Value>)>, Value> {
        collection_step(self, iter, want)
    }
}

fn collection_step(
    i: &mut Interp,
    this: &Value,
    want: CollectionKind,
) -> Result<Option<(Value, Option<Value>)>, Value> {
    let coll_ptr = this
        .as_obj()
        .and_then(|o| o.borrow().props.get("__ci_coll").map(|p| p.value()))
        .and_then(|coll| map_ptr(&coll))
        .filter(|p| i.map_data.get(p).is_some_and(|e| e.kind() == want));
    let Some(coll_ptr) = coll_ptr else {
        return Err(i.make_error("TypeError", format!("not a {} Iterator", want.name())));
    };
    let obj = this.as_obj().unwrap();
    let num = |o: &Gc, k: &str| -> f64 {
        match o.borrow().props.get(k).map(|p| p.value()) {
            Some(Value::Num(n)) => n,
            _ => 0.0,
        }
    };
    // A once-exhausted iterator stays done, even if the collection later grows.
    if matches!(
        obj.borrow().props.get("__ci_done").map(|p| p.value()),
        Some(Value::Bool(true))
    ) {
        return Ok(None);
    }
    let mut idx = num(obj, "__ci_index") as usize;
    let kind = num(obj, "__ci_kind") as u8;
    // Skip tombstoned (deleted) slots so the iterator observes a live view.
    let entry = i
        .map_data
        .get(&coll_ptr)
        .and_then(|e| e.next(&mut idx).cloned());
    match entry {
        Some((k, v)) => {
            set_internal(obj, "__ci_index", Value::Num(idx as f64));
            let val = match kind {
                1 => (k, None),
                2 => (k, Some(v)),
                _ => (v, None),
            };
            Ok(Some(val))
        }
        None => {
            set_internal(obj, "__ci_index", Value::Num(idx as f64));
            set_internal(obj, "__ci_done", Value::Bool(true));
            Ok(None)
        }
    }
}
