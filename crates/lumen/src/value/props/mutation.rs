//! Property insertion, removal, and secondary index maintenance.
use super::shapes::{shape_fresh, shape_transition, INDEX_THRESHOLD};
use super::{Props, MIRROR_ALL_I32, MIRROR_HOLE, MIRROR_NO_HOLES, MIRROR_OK, NO_SLOT};
use crate::value::{canonical_index, Property, Value};
use std::rc::Rc;

impl Props {
    pub(crate) fn set_array_integrity(&mut self, freeze: bool) {
        self.note_descriptor_change();
        if freeze {
            // The numeric mirror assumes all indexed data is writable.
            self.mirror_invalidate();
        }
        let restrict = |p: &mut Property| {
            p.set_configurable(false);
            if freeze && !p.accessor() {
                p.set_writable(false);
            }
        };
        if let Some(packed) = self.elems.packed_slice_mut() {
            for p in packed {
                if !p.is_hole() {
                    restrict(p);
                }
            }
        }
        for (key, p) in self.entries.iter_mut() {
            if !crate::interpreter::Interp::is_private_key(key) {
                restrict(p);
            }
        }
    }

    /// Whether adding `key` should create the string-key hash index. Dense array elements already
    /// have O(1) lookup through `elems`, so counting them toward the generic-map threshold creates
    /// a redundant hash table for every modest-sized array. Sparse elements, however, may
    /// have no dense storage at all, so lookup cannot lazily install an index there. Count
    /// all entries once a map-only index has appeared to avoid quadratic sparse inserts.
    pub(super) fn should_build_index(&self, key: &str) -> bool {
        if !self.elem_mode.get() || self.has_far.get() {
            return self.entries.len() + 1 > INDEX_THRESHOLD;
        }
        if canonical_index(key).is_some() {
            return false;
        }
        self.entries
            .iter()
            .filter(|(k, _)| canonical_index(k).is_none())
            .count()
            + 1
            > INDEX_THRESHOLD
    }

    /// Build the hash index for every current entry (crossing the small-map threshold).
    pub(super) fn build_index(&mut self) {
        self.elems.set_index(Some(self.make_index()));
    }

    pub(super) fn make_index(&self) -> Box<super::storage::NamedIndex> {
        let mut index = Box::<super::storage::NamedIndex>::default();
        index.slots.reserve(self.entries.len() + 1);
        for (j, (k, _)) in self.entries.iter().enumerate() {
            index.slots.insert(k.clone(), j);
        }
        index
    }

    /// Drop every property (used by the GC to break a garbage object's reference cycles).
    pub(crate) fn clear(&mut self) {
        self.note_structural();
        self.entries.clear();
        self.elems.clear();
        self.mirror_flags = MIRROR_OK | MIRROR_ALL_I32 | MIRROR_NO_HOLES;
        self.mirror_holes = 0;
        self.len_slot.set(NO_SLOT);
        self.proto_slot.set(NO_SLOT);
        // All keys are gone. Reuse the empty shape instead of consuming
        // a new shape id for every unreachable object in a cycle.
        self.shape = super::SHAPE_EMPTY;
    }

    fn index_append(&mut self, key: &Rc<str>, slot: usize, next_shape: u32) {
        if self.elems.index.get().is_none() {
            if !self.should_build_index(key) {
                return;
            }
            self.build_index();
        }
        self.elems.index_mut().unwrap().insert(key.clone(), slot);
        let index = self.elems.buffers_mut().index.get_mut().unwrap();
        index.last_append = Some((self.shape, next_shape));
    }

    /// Insert a key *known to be absent* (the caller shape-validated the map), landing on a
    /// *known* child shape: skips both the existence scan and the transition-table lookup that
    /// [`Props::insert`] pays. `new_shape` must be the memoized `shape_transition(shape, key)`
    /// result recorded when this (shape, key) pair was first inserted the slow way.
    #[inline]
    pub(crate) fn append_new(&mut self, key: Rc<str>, prop: Property, new_shape: u32) {
        self.note_structural();
        let slot = self.entries.len();
        // Creation ICs exclude digit-leading names. Small ordinary maps
        // have no secondary index to maintain. Entries::push handles growth.
        #[cfg(target_arch = "x86_64")]
        if slot < INDEX_THRESHOLD && self.elems.0.is_none() {
            debug_assert!(!key.as_bytes().first().is_some_and(u8::is_ascii_digit));
            self.entries.push((key, prop));
            self.shape = new_shape;
            return;
        }
        self.index_append(&key, slot, new_shape);
        self.shape = new_shape;
        self.reserve_entry();
        self.entries.push((key, prop));
        self.note_inserted(slot);
    }

    /// Build the named-property prefix of a brand-new ordinary object after creation ICs proved
    /// every key absent/non-indexed and supplied the complete shape chain. Up to the small-map
    /// threshold no dense/index sidecar or special-slot memo can be required, so the whole batch
    /// is just entry appends followed by its already-known final shape.
    pub(crate) fn append_proven_plain(&mut self, key: Rc<str>, prop: Property) {
        debug_assert!(self.entries.len() < INDEX_THRESHOLD);
        debug_assert!(canonical_index(&key).is_none());
        debug_assert!(self.elems.0.is_none());
        #[cfg(not(target_arch = "x86_64"))]
        self.reserve_entry();
        self.entries.push((key, prop));
    }

    pub(crate) fn finish_proven_plain_shape(&mut self, shape: u32) {
        debug_assert!(!self.entries.is_empty());
        debug_assert!(self.entries.len() <= INDEX_THRESHOLD);
        self.shape = shape;
    }

    /// Install an ordinary builtin data property. Small maps with no hash
    /// index need no side-table updates for a non-index, non-memoized name.
    pub(crate) fn insert_data(&mut self, name: &str, value: Value) {
        if self.entries.len() < INDEX_THRESHOLD
            && self.elems.index.get().is_none()
            && !name.as_bytes().first().is_some_and(u8::is_ascii_digit)
            && !matches!(name, "length" | "prototype")
            && name.len() <= 64
            && !self.entries.iter().any(|(key, _)| &**key == name)
        {
            let (key, shape) = super::shapes::named_transition(self.shape, name);
            self.note_structural();
            self.reserve_entry();
            self.entries.push((key, Property::plain(value)));
            self.shape = shape;
        } else {
            self.insert(name, Property::plain(value));
        }
    }

    pub(crate) fn insert(&mut self, key: impl AsRef<str> + Into<Rc<str>>, prop: Property) {
        // Updates retain the entry's existing key. Delay owning a borrowed name until a new
        // entry actually needs it (iterator state and array metadata are updated frequently).
        let name = key.as_ref();
        // Named properties must not force deferred array elements.
        if let Some((n, packed)) =
            canonical_index(name).and_then(|n| Some((n, self.elems.packed_ref()?)))
        {
            let n = n as usize;
            if n < packed.len() {
                self.note_structural();
                self.elems.packed_mut().unwrap()[n] = prop;
                return;
            }
            if !self.has_far.get() && n <= packed.len() + 256 {
                self.note_structural();
                let packed = self.elems.packed_mut().unwrap();
                packed.resize_with(n, || Property::plain(Value::Empty));
                packed.push(prop);
                return;
            }
            self.has_far.set(true);
        }
        if let Some(i) = self.find(name) {
            self.entries[i].1 = prop;
            if self.mirror_flags & MIRROR_OK != 0
                && name.as_bytes().first().is_some_and(|b| b.is_ascii_digit())
            {
                match canonical_index(name) {
                    Some(n) if (n as usize) < self.elems.mirror_len() => {
                        // Replacing an existing entry: position n already had the element.
                        self.mirror_sync(n as usize, i, false)
                    }
                    // A far/map-only index entry stays outside the mirror's range: fine.
                    Some(_) => {}
                    None => self.mirror_invalidate(), // "007"-style: not canonical, be safe
                }
            }
        } else {
            let slot = self.entries.len();
            // Repeated small records can reuse both the key and the edge. Keep
            // index-like names on the normal path for array mirrors and holes.
            let (key, next_shape) = if slot < INDEX_THRESHOLD
                && name.len() <= 64
                && !name.as_bytes().first().is_some_and(u8::is_ascii_digit)
            {
                super::shapes::named_transition(self.shape, name)
            } else {
                let key = key.into();
                let shape = if self.elem_mode.get() && canonical_index(&key).is_some() {
                    self.shape
                } else {
                    shape_transition(self.shape, &key)
                };
                (key, shape)
            };
            self.note_structural();
            self.index_append(&key, slot, next_shape);
            self.shape = next_shape;
            if &*key == "length" {
                self.len_slot.set(slot as u32);
            } else if &*key == "prototype" {
                self.proto_slot.set(slot as u32);
            }
            self.reserve_entry();
            self.entries.push((key, prop));
            self.note_inserted(slot);
        }
    }

    /// Remove every canonical-index key `>= from` in one pass — array truncation
    /// (`arr.length = n`). Entries compact and the lookup/dense maps rebuild once: O(n) total,
    /// where the per-key [`Props::remove`] loop it replaces was O(n) *per key*.
    pub(crate) fn remove_indices_from(&mut self, from: usize) {
        let keep = |k: &str| match canonical_index(k) {
            Some(n) => (n as usize) < from,
            None => true,
        };
        let packed_remove = self
            .elems
            .packed_ref()
            .is_some_and(|p| p.len() > from && p[from..].iter().any(|p| !p.is_hole()));
        if !packed_remove && self.entries.iter().all(|(k, _)| keep(k)) {
            return;
        }
        self.note_structural();
        if let Some(packed) = self.elems.packed_mut() {
            packed.truncate(from);
        }
        self.entries.retain(|(k, _)| keep(k));
        self.len_slot.set(NO_SLOT);
        self.proto_slot.set(NO_SLOT);
        self.elems.set_index(None);
        if self.entries.len() > INDEX_THRESHOLD {
            self.build_index();
        }
        self.elems.clear_elems();
        self.mirror_flags = MIRROR_OK | MIRROR_ALL_I32 | MIRROR_NO_HOLES;
        self.mirror_holes = 0;
        for slot in 0..self.entries.len() {
            self.note_inserted(slot);
        }
        // A removal shifts slots: it can't be a tree transition, so deopt to a fresh unique id.
        self.shape = shape_fresh();
    }

    pub(crate) fn remove(&mut self, key: &str) -> bool {
        // Named properties must not force deferred array elements.
        if let Some((n, packed)) =
            canonical_index(key).and_then(|n| Some((n, self.elems.packed_ref()?)))
        {
            if packed.get(n as usize).is_some_and(|p| !p.is_hole()) {
                self.note_structural();
                self.elems.packed_mut().unwrap()[n as usize] = Property::plain(Value::Empty);
                return true;
            }
        }
        let Some(i) = self.find(key) else {
            return false;
        };
        self.note_structural();
        #[cfg(target_arch = "x86_64")]
        if i == 0
            && self.elems.len() == 0
            && self.elems.index.get().is_some()
            && canonical_index(key).is_none()
            && self.entries.remove_front()
        {
            let index = self.elems.buffers_mut().index.get_mut().unwrap();
            index.strings.take();
            index.slots.remove(key);
            index.front += 1;
            self.shape = shape_fresh();
            self.len_slot.set(NO_SLOT);
            self.proto_slot.set(NO_SLOT);
            return true;
        }
        // A tail delete leaves all earlier slots intact. Only reverse a
        // recorded append on an ordinary map whose shape tracks every key.
        let previous = if i + 1 == self.entries.len()
            && !self.elem_mode.get()
            && canonical_index(key).is_none()
        {
            self.elems
                .index
                .get()
                .and_then(|index| index.last_append)
                .filter(|&(_, child)| child == self.shape)
                .map(|(parent, _)| parent)
        } else {
            None
        };
        self.entries.remove(i);
        // Slots shifted — deopt to a fresh shape id (see remove_indices_from). Array maps skip
        // this for ELEMENT keys: their shape tracks named keys only, and array entry slots are
        // only ever trusted through key-checked ICs (IC_ARR_KEYCHK), which re-verify on hit.
        if !(self.elem_mode.get() && canonical_index(key).is_some()) {
            self.shape = previous.unwrap_or_else(shape_fresh);
        }
        self.len_slot.set(NO_SLOT);
        self.proto_slot.set(NO_SLOT);
        if let Some(index) = self.elems.index_mut() {
            index.remove(key);
            // index_mut rebases front deletions. A middle deletion changes only
            // slot numbers, so avoid hashing and cloning every shifted key.
            // For short tails (or a mostly empty table), touch just the suffix.
            let shifted = self.entries.len() - i;
            if shifted > index.capacity() / 8 {
                for slot in index.values_mut() {
                    *slot -= usize::from(*slot > i);
                }
            } else {
                for (j, (k, _)) in self.entries.iter().enumerate().skip(i) {
                    index.insert(k.clone(), j);
                }
            }
        }
        if self.mirror_flags & MIRROR_OK != 0 {
            match canonical_index(key) {
                Some(n) if (n as usize) < self.elems.mirror_len() => {
                    if self.elems.mirror_get(n as usize).unwrap().to_bits() != MIRROR_HOLE {
                        *self.elems.mirror_get_mut(n as usize).unwrap() =
                            f64::from_bits(MIRROR_HOLE);
                        self.mirror_flags &= !MIRROR_NO_HOLES;
                        self.mirror_holes += 1;
                    }
                }
                Some(_) | None => {}
            }
        }
        // Dense slots shift down past the removed entry; the removed key's own slot holes.
        for e in self.elems.iter_mut() {
            if *e == NO_SLOT {
                continue;
            }
            match (*e as usize).cmp(&i) {
                std::cmp::Ordering::Equal => *e = NO_SLOT,
                std::cmp::Ordering::Greater => *e -= 1,
                std::cmp::Ordering::Less => {}
            }
        }
        true
    }
}

#[test]
fn sparse_arrays_index_map_only_keys_without_allocating_dense_slots() {
    let mut props = Props::new();
    props.mark_array();
    for n in 0..=INDEX_THRESHOLD {
        props.insert(
            (10000 + n).to_string(),
            Property::plain(Value::Num(n as f64)),
        );
    }
    assert_eq!(props.elems.len(), 0);
    assert_eq!(
        props.elems.index.get().unwrap().slots.len(),
        INDEX_THRESHOLD + 1
    );
    assert!(props.remove("10000"));
    assert_eq!(props.slot_of("10001"), Some(0));
    props.remove_indices_from(10003);
    assert!(props.contains("10002"));
    assert!(!props.contains("10003"));

    let mut dense = Props::new();
    dense.mark_array();
    for n in 0..=INDEX_THRESHOLD {
        dense.insert(n.to_string(), Property::plain(Value::Num(n as f64)));
    }
    assert!(dense.elems.index.get().is_none());
}

#[test]
fn named_slots_survive_index_creation_and_reinsertion() {
    let mut props = Props::new();
    for n in 0..INDEX_THRESHOLD {
        props.insert(format!("field{n}"), Property::plain(Value::Num(n as f64)));
    }
    assert!(props.elems.index.get().is_none());
    props.insert("field1", Property::plain(Value::Bool(true)));
    assert_eq!(props.slot_of("field1"), Some(1));
    props.insert("extra", Property::plain(Value::Null));
    assert_eq!(
        props.elems.index.get().unwrap().slots.len(),
        INDEX_THRESHOLD + 1
    );
    assert!(props.get_keyed("field1").is_some());
    assert_eq!(props.elems.index.get().unwrap().hint.get(), 1);
    props
        .get_keyed_mut("field1")
        .unwrap()
        .set_value(Value::Null);
    assert!(matches!(props.get("field1").unwrap().value(), Value::Null));
    assert!(props.remove("field1"));
    assert!(props.get_keyed_mut("field1").is_none());
    assert!(matches!(
        props.get("field2").unwrap().value(),
        Value::Num(2.0)
    ));
    assert_eq!(props.slot_of("extra"), Some(INDEX_THRESHOLD - 1));
    props.insert("field1", Property::plain(Value::Bool(false)));
    assert_eq!(props.slot_of("field1"), Some(INDEX_THRESHOLD));
    for n in 2..INDEX_THRESHOLD {
        assert_eq!(props.slot_of(&format!("field{n}")), Some(n - 1));
    }
}

#[test]
fn borrowed_data_names_match_generic_insertion() {
    for array in [false, true] {
        for _ in 0..3 {
            let mut cached = Props::new();
            let mut generic = Props::new();
            if array {
                cached.mark_array();
                generic.mark_array();
            }
            let names = [
                "alpha",
                "beta",
                "alpha",
                "3",
                "length",
                "prototype",
                "00",
                "constructor",
                "x",
                "y",
                "z",
                "longer",
                "beta",
            ];
            for (idx, name) in names.into_iter().enumerate() {
                cached.insert_data(name, Value::Num(idx as f64));
                generic.insert(name, Property::plain(Value::Num(idx as f64)));
                assert_eq!(cached.shape(), generic.shape());
                assert_eq!(cached.slot_of(name), generic.slot_of(name));
                assert!(
                    matches!(cached.get(name).unwrap().value(), Value::Num(n) if n == idx as f64)
                );
            }
            assert_eq!(cached.entries.len(), generic.entries.len());
        }
    }
}

#[test]
fn deleting_from_indexed_objects_preserves_order_and_shared_snapshots() {
    let mut props = Props::new();
    let mut keys: Vec<_> = (0..128).map(|n| format!("item{n}")).collect();
    for key in &keys {
        props.insert_data(key, Value::from_string(key.clone()));
    }
    let original = props.clone();
    // Exercise the front offset, large and small suffixes, and a tail delete.
    for at in [0, 0, 36, 120, 123, 1, 60] {
        let removed = keys.remove(at);
        assert!(props.remove(&removed));
        assert!(props.get(&removed).is_none());
        assert!(original.get(&removed).is_some());
        for (slot, key) in keys.iter().enumerate() {
            assert_eq!(props.slot_of(key), Some(slot));
            assert!(matches!(props.get(key).unwrap().value(), Value::Str(s) if &*s == key));
        }
    }
}

#[test]
fn enumeration_cache_validates_shifted_slots() {
    let mut props = Props::new();
    for n in 0..=INDEX_THRESHOLD {
        props.insert(format!("field{n}"), Property::plain(Value::Num(n as f64)));
    }
    let before = props.enumeration_string(1, "field1");
    assert_eq!(
        before.as_ptr(),
        props.enumeration_string(1, "field1").as_ptr()
    );
    assert!(props.contains_enumerated("field1", 1));
    assert!(props.remove("field0"));
    assert!(matches!(
        props.get_keyed("field1").unwrap().value(),
        Value::Num(1.0)
    ));
    assert_eq!(&*props.enumeration_string(1, "field2"), "field2");
    assert_eq!(&*before, "field1");
    assert!(props.remove("field1"));
    assert!(props.get_keyed("field1").is_none());
}

#[test]
fn only_a_matching_tail_delete_restores_the_prefix_shape() {
    let mut props = Props::new();
    for i in 0..100 {
        props.insert(format!("key{i}"), Property::plain(Value::Null));
    }
    let prefix = props.shape();
    for _ in 0..100 {
        props.insert("last", Property::plain(Value::Null));
        assert!(props.remove("last"));
        assert_eq!(props.shape(), prefix);
    }
    props.insert("last", Property::plain(Value::Null));
    assert!(props.remove("key30"));
    assert!(props.remove("last"));
    assert_ne!(props.shape(), prefix);
    assert_eq!(props.slot_of("key31"), Some(30));
}
