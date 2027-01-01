//! Shared array construction from owned values.
use super::shapes::{fn_key, shape_transition, ARRAY_LENGTH_SHAPE, SHAPE_EMPTY};
use super::storage::{DenseBuffers, DenseStorage, InlinePacked, INLINE_PACKED_CAPACITY};
use super::{f64_exact_i32, index_key, Props, MIRROR_ALL_I32, MIRROR_NO_HOLES, MIRROR_OK, NO_SLOT};
use crate::value::{Property, Value};
use std::cell::Cell;

impl Props {
    pub(crate) const INLINE_CAPACITY: usize = INLINE_PACKED_CAPACITY;

    /// Construct from initialized stack values relinquished by the caller.
    ///
    /// # Safety
    /// Every value in `items..items+len` is initialized and ownership is transferred
    /// exactly once. The caller must not subsequently read or drop those values.
    pub(crate) unsafe fn packed_array_from_raw(items: *mut Value, len: usize) -> Props {
        assert!(len <= 32);
        Self::packed_array_from_values((0..len).map(|index| unsafe { items.add(index).read() }))
    }

    /// Construct packed elements without per-index keys or incremental insertion.
    pub(crate) fn packed_array_from_values(values: impl ExactSizeIterator<Item = Value>) -> Props {
        assert!(values.len() <= 32);
        Self::packed_builtin_array(values)
    }

    /// Owned builtin results can also use the heap-backed packed representation
    /// above the literal and raw-stack builder limit.
    pub(crate) fn packed_builtin_array(values: impl ExactSizeIterator<Item = Value>) -> Props {
        let len = values.len();
        let inline = len <= INLINE_PACKED_CAPACITY;
        let (inline_packed, packed) = if inline {
            let inline = InlinePacked::from_values(values);
            assert_eq!(
                inline.as_slice().len(),
                len,
                "incorrect exact iterator length"
            );
            (inline, None)
        } else {
            let packed: Vec<_> = values.map(Property::plain).collect();
            assert_eq!(packed.len(), len, "incorrect exact iterator length");
            (InlinePacked::default(), Some(Box::new(packed)))
        };
        let elems = DenseStorage(Some(std::rc::Rc::new(DenseBuffers {
            index: Default::default(),
            packed,
            inline_packed,
            elems: Vec::new(),
            mirror: Vec::new(),
            column: None,
        })));
        Self::array_with_length(len, elems, 1)
    }

    #[cfg(lumen_jit)]
    pub(crate) fn record_array(
        len: usize,
        records: crate::bytecode::map_literal::Records,
        data: Vec<f64>,
    ) -> Props {
        use super::storage::{Column, Factory};
        let mut elems = DenseStorage::default();
        elems.buffers_mut().column = Some(Box::new(Column {
            factory: Some(Factory::Records(records)),
            data: data.into(),
            offset: 0,
            width: 1,
            properties: Default::default(),
        }));
        Self::array_with_length(len, elems, 1)
    }

    /// Build the ordinary dense slots and JIT mirror together. The fresh map
    /// has only length at slot zero, so every element's slot is known up front.
    pub(crate) fn dense_numeric_array(values: Vec<Value>) -> Props {
        let len = values.len();
        let mut props = Self::array_with_length(len, DenseStorage::default(), len + 1);
        props.mirror_flags = MIRROR_OK | MIRROR_NO_HOLES | MIRROR_ALL_I32;
        // Empty arrays can grow numeric elements later. Keep their initial
        // flags without allocating any element storage.
        if len == 0 {
            return props;
        }
        let buffers = props.elems.buffers_mut();
        buffers.elems.reserve_exact(len);
        buffers.mirror.reserve_exact(len);
        for (i, value) in values.into_iter().enumerate() {
            assert!(matches!(value, Value::Num(_)));
            let property = Property::plain(value);
            // A packed number is its f64 bits with NaNs canonicalized. This
            // also prevents a user-provided NaN from encoding a mirror hole.
            let n = f64::from_bits(property.packed_bits());
            props.entries.push((index_key(i), property));
            buffers.elems.push((i + 1) as u32);
            buffers.mirror.push(n);
            if !f64_exact_i32(n) {
                props.mirror_flags &= !MIRROR_ALL_I32;
            }
        }
        props
    }

    /// A template has only primitive inline elements, never heap object
    /// edges or raw JIT write targets. Each instance owns its length and
    /// named properties. The first mutable access detaches the sidecar.
    pub(crate) fn instantiate_array_literal(&self) -> Props {
        let len = self.elems.inline_packed.len as usize;
        debug_assert!(len > 0 && self.elems.packed.is_none());
        debug_assert!(self
            .elems
            .inline_packed
            .as_slice()
            .iter()
            .all(|p| !p.accessor() && !matches!(p.value(), Value::Obj(_))));
        Self::array_with_length(len, DenseStorage(self.elems.0.clone()), 1)
    }

    /// A fresh match array has only length in its named map. Replay the same
    /// transitions as insert once, then share only the keys and final shape.
    pub(crate) fn init_regexp_result(
        &mut self,
        layout: &std::cell::OnceCell<(u32, [std::rc::Rc<str>; 3])>,
        values: [Value; 3],
    ) {
        debug_assert_eq!(self.entries.len(), 1);
        debug_assert_eq!(&*self.entries[0].0, "length");
        let (shape, keys) = layout.get_or_init(|| {
            let keys = ["index", "input", "groups"].map(std::rc::Rc::from);
            let shape = keys.iter().fold(self.shape, shape_transition);
            (shape, keys)
        });
        for (key, value) in keys.iter().zip(values) {
            self.entries.push((key.clone(), Property::plain(value)));
        }
        self.shape = *shape;
    }

    fn array_with_length(len: usize, elems: DenseStorage, capacity: usize) -> Props {
        let length_key = fn_key(0);
        let shape = ARRAY_LENGTH_SHAPE.with(|cached| {
            let shape = cached.get();
            if shape != 0 {
                shape
            } else {
                let shape = shape_transition(SHAPE_EMPTY, &length_key);
                cached.set(shape);
                shape
            }
        });
        Props {
            entries: {
                let mut entries = super::Entries::with_capacity(capacity);
                entries.push((
                    length_key,
                    Property::data(Value::Num(len as f64), true, false, false),
                ));
                entries
            },
            shape,
            elems,
            mirror_flags: 0,
            mirror_holes: 0,
            proto_flag: Cell::new(false),
            has_far: Cell::new(false),
            elem_mode: Cell::new(true),
            proto_slot: Cell::new(NO_SLOT),
            len_slot: Cell::new(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::MIRROR_HOLE;
    use super::*;
    use crate::value::Object;
    use std::rc::Rc;

    #[test]
    fn boundaries_preserve_inline_heap_shape_and_length_descriptors() {
        let mut shape = None;
        for len in [0, 1, 10, 11, 32] {
            let props = Props::packed_array_from_values((0..len).map(|n| Value::Num(n as f64)));
            let buffers = props.elems.0.as_ref().unwrap();
            assert_eq!(buffers.packed.is_none(), len <= INLINE_PACKED_CAPACITY);
            assert_eq!(
                buffers.inline_packed.as_slice().len(),
                if len <= 10 { len } else { 0 }
            );
            let length = props.get("length").unwrap();
            assert!(length.writable() && !length.enumerable() && !length.configurable());
            assert!(matches!(length.value(), Value::Num(n) if n == len as f64));
            assert_eq!(props.entries.len(), 1);
            assert_eq!(props.mirror_flags, 0);
            assert_eq!(*shape.get_or_insert(props.shape), props.shape);
            for index in 0..len {
                assert!(
                    matches!(props.get_index(index as u32).unwrap().value(), Value::Num(n) if n == index as f64)
                );
            }
            assert!(props.get_index(len as u32).is_none());
        }
    }

    #[test]
    fn empty_numeric_array_allocates_elements_only_on_growth() {
        let mut props = Props::dense_numeric_array(Vec::new());
        assert!(props.elems.0.is_none());
        assert!(matches!(
            props.length_property().unwrap().value(),
            Value::Num(0.0)
        ));
        props.push_dense(Property::plain(Value::Num(42.0)));
        assert_eq!(props.mirror_get(0), Some(42.0));
        assert_eq!(
            props.mirror_flags,
            MIRROR_OK | MIRROR_NO_HOLES | MIRROR_ALL_I32
        );
    }

    #[test]
    fn numeric_builder_keeps_mirror_and_properties_in_sync() {
        for len in [33, 64, 65, 257] {
            let mut props = Props::dense_numeric_array(vec![Value::Num(1.0); len]);
            assert_eq!(
                props.mirror_flags,
                MIRROR_OK | MIRROR_NO_HOLES | MIRROR_ALL_I32
            );
            let last = (len - 1) as u32;
            assert!(props.set_index_value(last, Value::Num(-0.0)).is_ok());
            assert_eq!(
                props.mirror_get(last).unwrap().to_bits(),
                (-0.0f64).to_bits()
            );
            assert_eq!(props.mirror_flags, MIRROR_OK | MIRROR_NO_HOLES);
            assert!(props.set_index_value(last, Value::Null).is_ok());
            assert!(props.mirror_get(0).is_none());
            assert!(matches!(
                props.get_index(last).unwrap().value(),
                Value::Null
            ));
        }

        for n in [
            -0.0,
            1.25,
            f64::INFINITY,
            f64::NAN,
            f64::from_bits(MIRROR_HOLE),
        ] {
            let mut values = vec![Value::Num(1.0); 33];
            values[1] = Value::Num(n);
            let props = Props::dense_numeric_array(values);
            let Value::Num(stored) = props.get_index(1).unwrap().value() else {
                panic!("numeric property expected");
            };
            assert!(n.is_nan() && stored.is_nan() || stored.to_bits() == n.to_bits());
            assert_eq!(props.mirror_flags, MIRROR_OK | MIRROR_NO_HOLES);
            assert_ne!(stored.to_bits(), MIRROR_HOLE);
            assert_eq!(props.mirror_get(1).unwrap().to_bits(), stored.to_bits());
            assert_eq!(props.mirror_get(32), Some(1.0));
        }
    }

    #[test]
    fn owned_and_raw_builders_transfer_duplicate_owners_once() {
        for len in [2, 10, 11, 32] {
            let child = Object::new(None);
            let initial = Rc::strong_count(&child);
            let values: Vec<_> = (0..len).map(|_| Value::Obj(child.clone())).collect();
            let props = Props::packed_array_from_values(values.into_iter());
            assert_eq!(Rc::strong_count(&child), initial + len);
            drop(props);
            assert_eq!(Rc::strong_count(&child), initial);
            let mut values: Vec<_> = (0..len).map(|_| Value::Obj(child.clone())).collect();
            let ptr = values.as_mut_ptr();
            // Relinquish the initialized prefix before the raw ownership transfer.
            unsafe { values.set_len(0) };
            let props = unsafe { Props::packed_array_from_raw(ptr, len) };
            assert_eq!(Rc::strong_count(&child), initial + len);
            drop(props);
            drop(values);
            assert_eq!(Rc::strong_count(&child), initial);
        }
    }

    #[test]
    fn iterator_panic_releases_initialized_inline_and_heap_owners() {
        for len in [10, 11] {
            let child = Object::new(None);
            let initial = Rc::strong_count(&child);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                Props::packed_array_from_values((0..len).map(|index| {
                    assert!(index != 3, "deliberate iterator panic");
                    Value::Obj(child.clone())
                }))
            }));
            assert!(result.is_err());
            assert_eq!(Rc::strong_count(&child), initial);
        }
    }

    #[test]
    fn holes_undefined_and_rejected_oversize_keep_ownership() {
        let props = Props::packed_array_from_values([Value::Empty, Value::Undefined].into_iter());
        assert!(props.get_index(0).is_none());
        assert!(matches!(
            props.get_index(1).unwrap().value(),
            Value::Undefined
        ));
        let child = Object::new(None);
        let values = vec![Value::Obj(child.clone()); 33];
        let initial = Rc::strong_count(&child) - 33;
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            Props::packed_array_from_values(values.into_iter())
        }))
        .is_err());
        assert_eq!(Rc::strong_count(&child), initial);
    }
}
