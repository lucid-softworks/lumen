//! A dense Map can own its records exclusively. Keep one numeric field
//! contiguous while the collection owns it. A point lookup publishes just
//! that row. Iteration, GC traversal and structural changes publish all rows.
//! No JS runs while the JIT borrows a column.
use super::{CollectionData, CollectionKind};
use crate::{
    lstr::LStr,
    value::{Callable, Exotic, Value},
};
use std::{cell::RefMut, rc::Rc};

pub(crate) struct Columns {
    field: Box<str>,
    key_field: Option<Box<str>>,
    write: bool,
    // These objects are authoritative until we can prove exclusivity again.
    exposed: Vec<usize>,
    dirty: bool,
    pub(crate) values: Vec<f64>,
    pub(crate) keys: Vec<LStr>,
    pub(crate) indices: Vec<u8>,
}

impl Columns {
    fn load(&mut self, map: &CollectionData, j: usize) -> Option<()> {
        let o = map.raw_dense_value(j)?.as_obj()?;
        // Includes aliases in other entries, prototypes, weak handles
        // and WeakRef.deref(). A later escape requires a Map read.
        if Rc::strong_count(o) != 1 || Rc::weak_count(o) != 0 {
            return None;
        }
        let b = o.try_borrow().ok()?;
        if !b.ic_plain.get()
            || !matches!(b.exotic, Exotic::None)
            || !matches!(b.call, Callable::None)
        {
            return None;
        }
        let p = b.props.get(&self.field)?;
        if p.accessor() || (self.write && !p.writable()) {
            return None;
        }

        self.values[j] = p.value().as_num_opt()?;
        if let Some(key) = &self.key_field {
            let p = b.props.get(key)?;
            if p.accessor() {
                return None;
            }
            let idx = if let Some(k) = self.keys.iter().position(|s| p.holds_string(s)) {
                k
            } else {
                if self.keys.len() >= 16 {
                    return None;
                }
                let Value::Str(s) = p.value() else {
                    return None;
                };
                self.keys.push(s);
                self.keys.len() - 1
            };
            self.indices[j] = idx as u8;
        }
        Some(())
    }

    fn publish(&self, map: &CollectionData, j: usize) {
        // No reference to a private row has escaped since load().
        map.raw_dense_value(j)
            .unwrap()
            .as_obj()
            .unwrap()
            .borrow_mut()
            .props
            .get_mut(&self.field)
            .unwrap()
            .set_value(Value::Num(self.values[j]));
    }

    pub(crate) fn commit(&mut self, mut values: Vec<f64>) {
        assert!(self.write && self.values.len() == values.len());
        // Match the representation of a store through PackedValue::pack.
        for x in &mut values {
            if x.is_nan() {
                *x = f64::from_bits(crate::value::PACK_CANON_NAN);
            }
        }
        self.values = values;
        self.dirty = true;
    }
}

impl CollectionData {
    pub(crate) fn columns(
        &self,
        count: usize,
        field: &str,
        key: Option<&str>,
        write: bool,
    ) -> Option<RefMut<'_, Columns>> {
        if self.kind != CollectionKind::Map || count > self.live_len || count > 65536 {
            return None;
        }
        let hit = self.columns.borrow().as_ref().is_some_and(|c| {
            c.field.as_ref() == field
                && c.values.len() == count
                && write == c.write
                && c.key_field.as_deref() == key
        });
        if !hit {
            self.materialize();
            let mut c = Columns {
                field: field.into(),
                key_field: key.map(Into::into),
                write,
                exposed: vec![],
                dirty: false,
                values: vec![0.; count],
                keys: vec![],
                indices: if key.is_some() {
                    vec![0; count]
                } else {
                    vec![]
                },
            };
            for j in 0..count {
                c.load(self, j)?;
            }
            self.columns.replace(Some(Box::new(c)));
        }
        let mut c = RefMut::map(self.columns.borrow_mut(), |c| c.as_deref_mut().unwrap());
        while let Some(&j) = c.exposed.last() {
            if c.load(self, j).is_none() {
                // Keep unvalidated rows authoritative, even when a getter,
                // alias or changed descriptor forces scalar execution.
                drop(c);
                self.materialize();
                return None;
            }
            c.exposed.pop();
        }
        Some(c)
    }

    #[inline]
    pub(super) fn expose(&self, index: usize) {
        let mut columns = self.columns.borrow_mut();
        let Some(c) = columns.as_mut() else { return };
        if index >= c.values.len() || c.exposed.contains(&index) {
            return;
        }
        // Keep the exceptional set small. A scan is better served by
        // releasing the projection at once.
        if c.exposed.len() == 16 {
            drop(columns);
            self.materialize();
            return;
        }
        if c.dirty {
            c.publish(self, index);
        }
        c.exposed.push(index);
    }

    pub(super) fn materialize(&self) {
        let Some(c) = self.columns.take() else { return };
        if c.dirty {
            for j in 0..c.values.len() {
                if !c.exposed.contains(&j) {
                    c.publish(self, j);
                }
            }
        }
    }
}

#[test]
fn point_reads_refresh_only_private_rows_and_never_overwrite_escaped_values() {
    use crate::value::{set_data, Object};
    let mut map = CollectionData::new(CollectionKind::Map);
    for j in 0..40 {
        let o = Object::new(None);
        set_data(&o, "v", Value::Num(j as f64));
        map.insert(Value::Num(j as f64), Value::Obj(o));
    }
    let row = |j| map.lookup(&Value::Num(j as f64)).unwrap().as_obj().unwrap();
    let read = |j| {
        row(j)
            .borrow()
            .props
            .get("v")
            .unwrap()
            .value()
            .as_num_opt()
            .unwrap()
    };
    map.columns(40, "v", None, true)
        .unwrap()
        .commit(vec![10.; 40]);
    assert_eq!(read(2), 10.);
    set_data(row(2), "v", Value::Num(42.));
    assert_eq!(read(2), 42.);
    assert_eq!(map.columns(40, "v", None, true).unwrap().values[2], 42.);
    map.columns(40, "v", None, true)
        .unwrap()
        .commit(vec![11.; 40]);
    let alias = row(3).clone();
    set_data(&alias, "v", Value::Num(99.));
    set_data(row(1), "v", Value::Num(55.));
    assert!(map.columns(40, "v", None, true).is_none());
    assert_eq!([read(0), read(1), read(2), read(3)], [11., 55., 11., 99.]);
    drop(alias);
    map.columns(40, "v", None, true)
        .unwrap()
        .commit(vec![12.; 40]);
    for j in 0..40 {
        assert_eq!(read(j), 12.);
        set_data(row(j), "v", Value::Num(j as f64));
    }
    assert_eq!(read(1), 1.);
}
