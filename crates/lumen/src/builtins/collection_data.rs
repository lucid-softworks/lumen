//! Insertion-ordered collection storage. The index owns only slot numbers, never JS values.
//! Deleted slots remain in place so live iterators and forEach can observe later appends.

#[cfg(lumen_x64)]
pub(crate) mod columns;
mod dense;
use dense::DenseIndex;

use super::same_value_zero;
use crate::fasthash::{FastMap, FxHasher};
use crate::value::Value;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

const NO_SLOT: usize = usize::MAX;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CollectionKind {
    #[default]
    Map,
    Set,
    WeakMap,
    WeakSet,
}

impl CollectionKind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Map => "Map",
            Self::Set => "Set",
            Self::WeakMap => "WeakMap",
            Self::WeakSet => "WeakSet",
        }
    }
}

struct Entry {
    pair: Option<(Value, Value)>,
    // Intrusive collision chain avoids allocating a Vec for every distinct key hash.
    next: usize,
}

#[derive(Default)]
pub(crate) struct CollectionData {
    kind: CollectionKind,
    entries: Vec<Entry>,
    // Logical position of entries[0], retained when clear releases the backing list.
    base: usize,
    // Hash collisions are resolved with SameValueZero, not hash equality alone.
    index: FastMap<u64, usize>,
    dense: DenseIndex,
    live_len: usize,
    #[cfg(lumen_x64)]
    columns: std::cell::RefCell<Option<Box<columns::Columns>>>,
}

impl CollectionData {
    pub(crate) fn new(kind: CollectionKind) -> Self {
        Self {
            kind,
            ..Self::default()
        }
    }

    pub(crate) fn kind(&self) -> CollectionKind {
        self.kind
    }

    pub(crate) fn len(&self) -> usize {
        self.live_len
    }

    pub(crate) fn next(&self, cursor: &mut usize) -> Option<&(Value, Value)> {
        #[cfg(lumen_x64)]
        self.materialize();
        *cursor = (*cursor).max(self.base);
        while let Some(entry) = self.entries.get(*cursor - self.base) {
            *cursor += 1;
            if let Some(pair) = &entry.pair {
                return Some(pair);
            }
        }
        None
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &(Value, Value)> {
        #[cfg(lumen_x64)]
        self.materialize();
        self.entries.iter().filter_map(|entry| entry.pair.as_ref())
    }

    /// Each occupied slot owns both values, even when a Set stores the
    /// same object twice. The index and tombstones own no references.
    /// Count these ownership edges even for weak collections during root discovery.
    pub(crate) fn visit_objects(&self, mut visit: impl FnMut(&crate::value::Gc)) {
        for (key, value) in self.iter() {
            if let Value::Obj(object) = key {
                visit(object);
            }
            if let Value::Obj(object) = value {
                visit(object);
            }
        }
    }

    pub(crate) fn is_weak(&self) -> bool {
        matches!(self.kind, CollectionKind::WeakMap | CollectionKind::WeakSet)
    }

    /// The collector still holds its snapshot while removing these entries.
    /// Symbols are outside the object graph and are retained conservatively.
    pub(crate) fn sweep_weak_keys(&mut self) {
        if !self.is_weak() {
            return;
        }
        let dead: Vec<_> = self
            .iter()
            .filter_map(|(key, _)| match key {
                Value::Obj(o) if !o.borrow().gc_marked() => Some(key.clone()),
                _ => None,
            })
            .collect();
        for key in dead {
            self.remove_weak(&key);
        }
    }

    fn find(&self, key: &Value, hash: u64) -> Option<usize> {
        let mut slot = *self.index.get(&hash)?;
        while slot != NO_SLOT {
            let entry = &self.entries[slot];
            if same_value_zero(&entry.pair.as_ref().unwrap().0, key) {
                return Some(slot);
            }
            slot = entry.next;
        }
        None
    }

    /// Borrow a direct-addressed entry for a checked numeric loop. A miss
    /// can still be a sparse key and must fall back to ordinary lookup.
    #[cfg(lumen_x64)]
    #[inline]
    pub(crate) fn dense_value(&self, index: usize) -> Option<&Value> {
        self.expose(index);
        self.raw_dense_value(index)
    }

    #[cfg(lumen_x64)]
    fn raw_dense_value(&self, index: usize) -> Option<&Value> {
        let slot = self.dense.get(index)?;
        Some(&self.entries[slot].pair.as_ref()?.1)
    }

    pub(crate) fn lookup(&self, key: &Value) -> Option<&Value> {
        if let Value::Num(_index) = key {
            if let Some(slot) = self.dense.lookup(key) {
                #[cfg(lumen_x64)]
                self.expose(*_index as usize);
                return Some(&self.entries[slot].pair.as_ref().unwrap().1);
            }
            if self.index.is_empty() {
                return None;
            }
        }
        self.find(key, key_hash(key))
            .map(|slot| &self.entries[slot].pair.as_ref().unwrap().1)
    }

    pub(crate) fn contains(&self, key: &Value) -> bool {
        self.lookup(key).is_some()
    }

    pub(crate) fn insert(&mut self, key: Value, value: Value) {
        #[cfg(lumen_x64)]
        self.materialize();
        let key = match key {
            Value::Num(n) if n == 0.0 && n.is_sign_negative() => Value::Num(0.0),
            other => other,
        };
        if let Some(index) = self.dense.candidate(&key, self.entries.len()) {
            // A formerly sparse integer can still live in the hash index after the direct
            // frontier grows past it. A direct miss never proves that such a key is absent.
            let found = self.dense.get(index).or_else(|| {
                (!self.index.is_empty())
                    .then(|| self.find(&key, key_hash(&key)))
                    .flatten()
            });
            if let Some(slot) = found {
                self.entries[slot].pair.as_mut().unwrap().1 = value;
            } else {
                self.dense.insert(index, self.entries.len());
                self.entries.push(Entry {
                    pair: Some((key, value)),
                    next: NO_SLOT,
                });
                self.record_append();
            }
            return;
        }
        let hash = key_hash(&key);
        let next = match self.index.entry(hash) {
            std::collections::hash_map::Entry::Occupied(mut head) => {
                let mut slot = *head.get();
                while slot != NO_SLOT {
                    let entry = &mut self.entries[slot];
                    let pair = entry.pair.as_mut().unwrap();
                    if same_value_zero(&pair.0, &key) {
                        pair.1 = value;
                        return;
                    }
                    slot = entry.next;
                }
                head.insert(self.entries.len())
            }
            std::collections::hash_map::Entry::Vacant(head) => {
                head.insert(self.entries.len());
                NO_SLOT
            }
        };
        self.entries.push(Entry {
            pair: Some((key, value)),
            next,
        });
        self.record_append();
    }

    fn record_append(&mut self) {
        self.live_len += 1;
        if self.entries.len() == self.entries.capacity() && self.entries.len() >= 64 {
            self.trim_deleted_prefix();
        }
    }

    pub(crate) fn remove(&mut self, key: &Value) -> bool {
        #[cfg(lumen_x64)]
        self.materialize();
        if let Some(slot) = self.dense.remove(key) {
            self.entries[slot].pair = None;
            self.live_len -= 1;
            return true;
        }
        let hash = key_hash(key);
        let std::collections::hash_map::Entry::Occupied(mut head) = self.index.entry(hash) else {
            return false;
        };
        let mut slot = *head.get();
        let mut previous = NO_SLOT;
        while slot != NO_SLOT {
            let entry = &self.entries[slot];
            let next = entry.next;
            if same_value_zero(&entry.pair.as_ref().unwrap().0, key) {
                if previous != NO_SLOT {
                    self.entries[previous].next = next;
                } else if next == NO_SLOT {
                    head.remove();
                } else {
                    head.insert(next);
                }
                self.entries[slot].pair = None;
                self.live_len -= 1;
                return true;
            }
            previous = slot;
            slot = next;
        }
        false
    }

    /// Weak collections have no live iterators, so periodically discard their vacant slots.
    pub(crate) fn remove_weak(&mut self, key: &Value) -> bool {
        let removed = self.remove(key);
        if removed && self.entries.len() > self.live_len.saturating_mul(2) {
            self.entries.retain(|entry| entry.pair.is_some());
            self.rebuild_index();
        }
        removed
    }

    // FIFO eviction leaves a growing prefix of tombstones. Only move entries
    // when we can avoid a resize and reclaim at least half of the slots.
    // Advancing base preserves logical positions even for suspended iterators.
    #[cold]
    fn trim_deleted_prefix(&mut self) {
        if self.live_len > self.entries.len() / 2 {
            return;
        }
        let count = self.entries.iter().take_while(|e| e.pair.is_none()).count();
        if count >= self.entries.len() / 2 {
            self.entries.drain(..count);
            self.base += count;
            self.rebuild_index();
        }
    }

    fn rebuild_index(&mut self) {
        self.index.clear();
        self.dense.clear();
        for (slot, entry) in self.entries.iter_mut().enumerate() {
            let Some((key, _)) = &entry.pair else {
                continue;
            };
            if let Some(index) = self.dense.candidate(key, slot) {
                self.dense.insert(index, slot);
                entry.next = NO_SLOT;
            } else {
                entry.next = self.index.insert(key_hash(key), slot).unwrap_or(NO_SLOT);
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        #[cfg(lumen_x64)]
        self.materialize();
        // Older cursors jump to this base, so clear can release every key/value and slot.
        self.base += self.entries.len();
        self.entries.clear();
        self.index.clear();
        self.dense.clear();
        self.live_len = 0;
    }
}

impl FromIterator<(Value, Value)> for CollectionData {
    fn from_iter<T: IntoIterator<Item = (Value, Value)>>(iter: T) -> Self {
        let mut data = Self::default();
        for (key, value) in iter {
            data.insert(key, value);
        }
        data
    }
}

fn key_hash(key: &Value) -> u64 {
    let mut hash = FxHasher::default();
    std::mem::discriminant(key).hash(&mut hash);
    match key {
        Value::Num(n) => {
            let bits = if n.is_nan() {
                f64::NAN.to_bits()
            } else if *n == 0.0 {
                0
            } else {
                n.to_bits()
            };
            bits.hash(&mut hash);
        }
        Value::Bool(v) => v.hash(&mut hash),
        Value::BigInt(v) => v.hash(&mut hash),
        Value::Str(v) => (**v).hash(&mut hash),
        Value::Sym(v) => Rc::as_ptr(v).hash(&mut hash),
        Value::Obj(v) => Rc::as_ptr(v).hash(&mut hash),
        Value::Undefined | Value::Empty | Value::Null => {}
    }
    // FxHash preserves common low bits in integer-valued doubles. Avalanche before using
    // this fingerprint as a FastMap key, otherwise even distinct hashes cluster quadratically.
    let mut bits = hash.finish();
    bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    bits ^ (bits >> 31)
}

#[cfg(test)]
mod tests {
    use super::{key_hash, CollectionData};
    use crate::fasthash::FxHasher;
    use crate::value::{Object, Value};
    use std::hash::{Hash, Hasher};
    use std::rc::Rc;

    #[test]
    fn rotating_string_cache_keeps_latest_values() {
        let mut data = CollectionData::default();
        for n in 0..1024 {
            let key = Value::str(&format!("item{}", n % 64));
            assert_eq!(data.remove(&key), n >= 64);
            assert!(!data.remove(&key));
            data.insert(key, Value::Num(n as f64));
        }
        assert_eq!(data.live_len, 64);
        let mut cursor = 0;
        for n in 960..1024 {
            assert!(matches!(data.next(&mut cursor), Some((_, Value::Num(v))) if *v == n as f64));
        }
    }

    #[test]
    fn fifo_eviction_preserves_cursors_and_interior_holes() {
        let mut data = CollectionData::default();
        for n in 0..63 {
            data.insert(Value::Num(n as f64), Value::Null);
        }
        let mut cursor = 40;
        for n in (0..32).chain([42]) {
            assert!(data.remove(&Value::Num(n as f64)));
        }
        data.insert(Value::str("tail"), Value::Null);
        assert_eq!(data.base, 32);
        assert!(matches!(data.next(&mut 0), Some((Value::Num(32.0), _))));
        for n in [40.0, 41.0, 43.0] {
            assert!(matches!(data.next(&mut cursor), Some((Value::Num(k), _)) if *k == n));
        }
        assert!(!data.contains(&Value::Num(42.0)));
        assert!(data.contains(&Value::Num(43.0)));
        assert!(data.contains(&Value::str("tail")));
    }

    #[test]
    fn colliding_keys_remain_distinct_through_updates_and_deletes() {
        let text = Value::str("collision");
        // Invert FxHasher's final multiply/xor step to create a real Number/String collision.
        let mut prefix = FxHasher::default();
        std::mem::discriminant(&Value::Num(1.0)).hash(&mut prefix);
        let mut text_hash = FxHasher::default();
        std::mem::discriminant(&text).hash(&mut text_hash);
        "collision".hash(&mut text_hash);
        let bits =
            text_hash.finish().wrapping_mul(0x2040_003d_7809_70bd) ^ prefix.finish().rotate_left(5);
        let number = Value::Num(f64::from_bits(bits));
        assert_eq!(key_hash(&number), key_hash(&text));
        let mut data = CollectionData::default();
        data.insert(text.clone(), Value::Num(1.0));
        data.insert(number.clone(), Value::Num(2.0));
        data.insert(text.clone(), Value::Num(3.0));
        assert_eq!(data.len(), 2);
        assert!(matches!(data.lookup(&text), Some(Value::Num(3.0))));
        assert!(matches!(data.lookup(&number), Some(Value::Num(2.0))));
        assert!(data.remove(&text));
        assert!(!data.contains(&text));
        assert!(data.contains(&number));
        data.insert(text.clone(), Value::Num(4.0));
        assert!(data.remove(&number));
        assert!(matches!(data.lookup(&text), Some(Value::Num(4.0))));
    }

    #[test]
    fn nan_payloads_and_signed_zero_share_entries() {
        let mut data = CollectionData::default();
        data.insert(Value::Num(-0.0), Value::Num(1.0));
        data.insert(Value::Num(0.0), Value::Num(2.0));
        data.insert(Value::Num(f64::NAN), Value::Num(3.0));
        let other_nan = Value::Num(f64::from_bits(0xfff8_0000_0000_0042));
        data.insert(other_nan.clone(), Value::Num(4.0));
        assert_eq!(data.len(), 2);
        assert!(matches!(data.iter().next(), Some((Value::Num(n), _)) if n.to_bits() == 0));
        assert!(matches!(
            data.lookup(&Value::Num(f64::NAN)),
            Some(Value::Num(4.0))
        ));
        assert!(data.remove(&other_nan));
        assert!(data.remove(&Value::Num(-0.0)));
        assert_eq!(data.len(), 0);
    }

    #[test]
    fn clear_releases_entries_without_invalidating_cursors() {
        let mut data = CollectionData::default();
        let key = Object::new(None);
        let value = Object::new(None);
        data.insert(Value::Obj(key.clone()), Value::Obj(value.clone()));
        let mut cursor = 0;
        assert!(data.next(&mut cursor).is_some());
        data.clear();
        assert_eq!(Rc::strong_count(&key), 1);
        assert_eq!(Rc::strong_count(&value), 1);
        assert!(data.entries.is_empty());
        data.insert(Value::Num(42.0), Value::Undefined);
        assert!(matches!(
            data.next(&mut cursor),
            Some((Value::Num(42.0), _))
        ));
        // An iterator created before clear but never started sees the new entry too.
        assert!(matches!(data.next(&mut 0), Some((Value::Num(42.0), _))));
    }

    #[test]
    fn delete_releases_references_and_reinsertion_appends() {
        let mut data = CollectionData::default();
        let key = Object::new(None);
        let value = Object::new(None);
        data.insert(Value::Obj(key.clone()), Value::Obj(value.clone()));
        data.insert(Value::Num(1.0), Value::Undefined);
        assert!(data.remove(&Value::Obj(key.clone())));
        assert_eq!(Rc::strong_count(&key), 1);
        assert_eq!(Rc::strong_count(&value), 1);
        data.insert(Value::Obj(key.clone()), Value::Undefined);
        let mut cursor = 0;
        assert!(matches!(data.next(&mut cursor), Some((Value::Num(1.0), _))));
        assert!(matches!(data.next(&mut cursor), Some((Value::Obj(o), _)) if Rc::ptr_eq(o, &key)));
        assert!(data.next(&mut cursor).is_none());
    }
    #[test]
    fn weak_deletion_churn_does_not_accumulate_vacant_slots() {
        let mut data = CollectionData::default();
        let stable = Object::new(None);
        data.insert(Value::Obj(stable.clone()), Value::Num(42.0));
        for _ in 0..1000 {
            let temporary = Value::Obj(Object::new(None));
            data.insert(temporary.clone(), Value::Undefined);
            assert!(data.remove_weak(&temporary));
            assert!(!data.contains(&temporary));
        }
        assert!(data.entries.len() <= 2);
        assert!(matches!(
            data.lookup(&Value::Obj(stable)),
            Some(Value::Num(42.0))
        ));
    }
}
