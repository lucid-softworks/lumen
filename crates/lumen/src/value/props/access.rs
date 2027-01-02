//! Named lookup, slot access, and ordered reflection.
use super::shapes::index_key;
use super::{Props, NO_SLOT};
use crate::value::{canonical_index, Property};
use std::rc::Rc;

impl Props {
    /// After a dense miss, far-ahead writes may still have a named entry.
    /// Keep the dense-only case allocation free, including out-of-bounds reads.
    pub(crate) fn far_index(&self, index: u32) -> Option<&Property> {
        if !self.has_far.get() {
            return None;
        }
        self.find_entry(&index_key(index as usize))
            .map(|slot| &self.entries[slot].1)
    }

    /// The entry slot for `key`. Small maps (≤ [`super::shapes::INDEX_THRESHOLD`] entries — most objects) have
    /// no hash index at all: lookup is a short linear scan and inserts never hash or rehash.
    /// The index is built once when a map grows past the threshold and is authoritative from
    /// then on (an emptied-but-once-large map keeps using it).
    #[inline(always)]
    pub(super) fn find(&self, key: &str) -> Option<usize> {
        // Canonical indices already have an entry-slot map. In particular, inserting every
        // element through defineProperty must not scan the growing array to prove each new
        // key absent. Sparse/map-only indices retain the generic lookup below.
        if let Some(n) = canonical_index(key) {
            if let Some(&slot) = self.elems.get(n as usize) {
                if slot != NO_SLOT {
                    return Some(slot as usize);
                }
            }
            if !self.has_far.get() {
                return None;
            }
        }
        self.find_entry(key)
    }

    /// Look in the string-key entry storage after the caller has checked dense indices.
    #[inline(always)]
    fn find_entry(&self, key: &str) -> Option<usize> {
        // `length` and `prototype` are the hottest keys in array-heavy / allocation-heavy code
        // (every push/pop/length read; every `new`); their slots are memoized — answer without
        // hashing or scanning.
        if key == "length" {
            let s = self.len_slot.get();
            if s != NO_SLOT {
                debug_assert!(
                    matches!(self.entries.get(s as usize), Some((k, _)) if &**k == "length")
                );
                return Some(s as usize);
            }
        } else if key == "prototype" {
            let s = self.proto_slot.get();
            if s != NO_SLOT {
                debug_assert!(
                    matches!(self.entries.get(s as usize), Some((k, _)) if &**k == "prototype")
                );
                return Some(s as usize);
            }
        }
        // Dense appends deliberately avoid a second index. Once a large array needs
        // generic lookup, build it lazily: repeated missing names must not scan every
        // element. Only mutate a live sidecar, never the shared empty sentinel.
        let index = self.elems.index.get().or_else(|| {
            (self.entries.len() > super::shapes::INDEX_THRESHOLD)
                .then(|| {
                    self.elems
                        .0
                        .as_ref()
                        .filter(|dense| Rc::strong_count(dense) == 1)
                        .map(|dense| dense.index.get_or_init(|| self.make_index()))
                })
                .flatten()
        });
        let found = match index {
            Some(index) => index.slots.get(key).map(|slot| slot - index.front),
            None => self.entries.iter().position(|(k, _)| &**k == key),
        };
        if let Some(s) = found {
            if key == "length" {
                self.len_slot.set(s as u32);
            } else if key == "prototype" {
                self.proto_slot.set(s as u32);
            }
        }
        found
    }

    pub(crate) fn get(&self, key: &str) -> Option<&Property> {
        // Without a sidecar every property lives in the entries slice. A
        // small record needs neither index parsing nor a hash table probe.
        if self.elems.0.is_none() && self.entries.len() <= 2 && self.eager_storage() {
            return self
                .entries
                .iter()
                .find(|(k, _)| &**k == key)
                .map(|(_, p)| p);
        }
        if let Some(n) = canonical_index(key) {
            if let Some(p) = self.get_index(n) {
                return Some(p);
            }
            // Every canonical index is recorded in the dense sidecar unless a deliberately
            // sparse, far-ahead insertion has ever occurred. With no such insertion, a dense
            // miss proves absence; scanning every string-key entry is both redundant and
            // especially costly for a hole read from a large array.
            if !self.has_far.get() {
                return None;
            }
        }
        self.find_entry(key).map(|i| &self.entries[i].1)
    }

    /// A for-in snapshot often follows the live entry positions. Hidden
    /// properties, reordered indices and deletions can break that alignment.
    pub(crate) fn contains_enumerated(&self, key: &str, position: usize) -> bool {
        if let Some(index) = self.elems.index.get() {
            if self
                .entry_at(position)
                .is_some_and(|(name, _)| &**name == key)
            {
                index.hint.set(position);
                return true;
            }
        }
        self.contains(key)
    }

    /// Computed non-index reads and writes can share the last lookup or enumeration position.
    /// Never cache a value or trust the position after mutation or reentry.
    #[inline]
    pub(crate) fn get_keyed(&self, key: &str) -> Option<&Property> {
        if let Some(index) = self.elems.index.get() {
            if let Some((name, p)) = self.entry_at(index.hint.get()) {
                if &**name == key {
                    return Some(p);
                }
            }
            let slot = index.slots.get(key)? - index.front;
            index.hint.set(slot);
            return Some(&self.entries[slot].1);
        }
        self.get(key)
    }

    /// A read followed by an overwrite need only hash the key once. The RHS
    /// may have shifted or removed entries, so verify the live name again.
    #[inline]
    pub(crate) fn get_keyed_mut(&mut self, key: &str) -> Option<&mut Property> {
        if let Some(index) = self.elems.index.get() {
            let slot = index.hint.get();
            if self.entry_at(slot).is_some_and(|(name, _)| &**name == key) {
                return Some(&mut self.entries[slot].1);
            }
        }
        self.get_mut(key)
    }

    /// The memoized own `prototype` slot, for guarded constructor fast paths.
    #[inline]
    pub(crate) fn prototype_slot(&self) -> Option<u32> {
        self.find("prototype").map(|slot| slot as u32)
    }

    /// A reusable one-field object must have no indexed storage, extra keys,
    /// or prototype dependencies from earlier uses.
    pub(crate) fn sole_property_mut(&mut self, key: &str) -> Option<&mut Property> {
        if self.proto_flag.get() || self.elems.0.is_some() || self.entries.len() != 1 {
            return None;
        }
        let (name, property) = self.entry_at_mut(0)?;
        (&**name == key).then_some(property)
    }

    pub(crate) fn get_mut(&mut self, key: &str) -> Option<&mut Property> {
        if let Some(n) = canonical_index(key) {
            if self
                .elems
                .packed_ref()
                .and_then(|p| p.get(n as usize))
                .is_some_and(|p| !p.is_hole())
            {
                return self.elems.packed_mut().and_then(|p| p.get_mut(n as usize));
            }
        }
        if key.as_bytes().first().is_some_and(|b| b.is_ascii_digit()) {
            self.mirror_invalidate(); // could be an element (see `mirror`)
        }
        match self.find(key) {
            Some(i) => Some(&mut self.entries[i].1),
            None => None,
        }
    }

    pub(crate) fn contains(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// The `entries` slot for `key`, or `None`. Backs the bytecode property inline cache: a hit
    /// records the slot so the next access can skip the lookup (see `Interp::try_ic_get`).
    #[inline]
    pub(crate) fn slot_of(&self, key: &str) -> Option<usize> {
        self.find(key)
    }

    /// The (key, property) at `slot`, or `None` if out of range. The caller re-checks the key —
    /// slots shift on `remove`, so a cached slot is only trusted after the key matches.
    #[inline]
    pub(crate) fn entry_at(&self, slot: usize) -> Option<&(Rc<str>, Property)> {
        self.entries.get(slot)
    }

    /// Mutable [`entry_at`], for the property write inline cache.
    #[inline]
    pub(crate) fn entry_at_mut(&mut self, slot: usize) -> Option<&mut (Rc<str>, Property)> {
        if self
            .entries
            .get(slot)
            .is_some_and(|(k, _)| k.as_bytes().first().is_some_and(|b| b.is_ascii_digit()))
        {
            self.mirror_invalidate(); // could be an element (see `mirror`)
        }
        self.entries.get_mut(slot)
    }

    /// With no indexed storage or sparse keys, insertion order already is
    /// string-key order. Borrow descriptors directly, without hashing the
    /// keys again. Callers must finish the walk before running user code.
    pub(crate) fn enumerable_named(
        &self,
    ) -> Option<impl Iterator<Item = (usize, &Rc<str>, &Property)> + Clone> {
        if self.has_far.get()
            || !self.eager_storage()
            || self.elems.len() != 0
            || self.elems.packed_is_some()
        {
            return None;
        }
        Some(
            self.entries
                .iter()
                .enumerate()
                .map(|(slot, (key, p))| (slot, key, p))
                .filter(|(_, key, p)| {
                    p.enumerable()
                        && !crate::interpreter::Interp::is_sym_key(key)
                        && !crate::interpreter::Interp::is_private_key(key)
                }),
        )
    }

    /// Convert a named slot to an engine string once. Bound retention for
    /// large dictionaries and long keys. Recheck visibility separately on
    /// every walk, since descriptor changes need not change the index.
    pub(crate) fn enumeration_string(&self, slot: usize, name: &str) -> crate::lstr::LStr {
        if let Some(index) = self.elems.index.get() {
            if name.len() <= 64 && self.entries.len() <= 1024 {
                let strings = index.strings.get_or_init(|| {
                    (0..self.entries.len())
                        .map(|_| std::cell::OnceCell::new())
                        .collect()
                });
                if let Some(cell) = strings.get(slot) {
                    let text = cell.get_or_init(|| name.into());
                    if &**text == name {
                        return text.clone();
                    }
                }
            }
        }
        name.into()
    }

    /// Keys in insertion order. Private-name slots (`#x`) are never enumerable/observable, so they
    /// are excluded here (and from [`ordered_keys`]); private access reads them via [`get`] directly.
    pub(crate) fn keys(&self) -> Vec<Rc<str>> {
        self.elems
            .packed_ref()
            .into_iter()
            .flat_map(|p| p.iter().enumerate())
            .filter(|(_, p)| !p.is_hole())
            .map(|(n, _)| index_key(n))
            .chain(self.entries.iter().map(|(k, _)| k.clone()))
            .filter(|k| !crate::interpreter::Interp::is_private_key(k))
            .collect()
    }

    /// Keys in spec [[OwnPropertyKeys]] order: array-index keys ascending, then other string keys
    /// in insertion order, then symbol keys in insertion order.
    pub(crate) fn ordered_keys(&self) -> Vec<Rc<str>> {
        let mut ints: Vec<(u32, Rc<str>)> = Vec::new();
        let mut strs: Vec<Rc<str>> = Vec::new();
        let mut syms: Vec<Rc<str>> = Vec::new();
        if let Some(packed) = self.elems.packed_ref() {
            ints.extend(
                packed
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| !p.is_hole())
                    .map(|(n, _)| (n as u32, index_key(n))),
            );
        }
        for (k, _) in self.entries.iter() {
            if crate::interpreter::Interp::is_private_key(k) {
                continue; // private-element slot — not an observable own key
            }
            if crate::interpreter::Interp::is_sym_key(k) {
                syms.push(k.clone());
            } else if let Some(n) = canonical_index(k) {
                ints.push((n, k.clone()));
            } else {
                strs.push(k.clone());
            }
        }
        ints.sort_by_key(|(n, _)| *n);
        ints.into_iter()
            .map(|(_, k)| k)
            .chain(strs)
            .chain(syms)
            .collect()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&Rc<str>, &Property)> {
        self.entries.iter().map(|(k, p)| (k, p))
    }

    /// Trace the two stores separately so small named records don't pay
    /// for the packed-element iterator on every property.
    #[inline]
    pub(in crate::value) fn visit_values(&self, mut visit: impl FnMut(&Property)) {
        if let Some(packed) = self.elems.packed_ref() {
            for property in packed {
                if !property.is_empty() {
                    visit(property);
                }
            }
        }
        for (_, property) in self.entries.iter() {
            visit(property);
        }
    }

    pub(crate) fn highest_nonconfig_index_from(&self, from: usize) -> Option<usize> {
        let packed = self
            .elems
            .packed_ref()
            .into_iter()
            .flat_map(|p| p.iter().enumerate())
            .filter_map(|(n, p)| (!p.is_hole() && !p.configurable() && n >= from).then_some(n));
        let entries = self.entries.iter().filter_map(|(k, p)| {
            (!p.configurable())
                .then(|| canonical_index(k).map(|n| n as usize))
                .flatten()
                .filter(|&n| n >= from)
        });
        packed.chain(entries).max()
    }

    pub(crate) fn integrity_ok(&self, frozen: bool) -> bool {
        let valid = |p: &Property| !p.configurable() && (!frozen || p.accessor() || !p.writable());
        self.elems
            .packed_ref()
            .into_iter()
            .flat_map(|p| p.iter())
            .filter(|p| !p.is_hole())
            .all(valid)
            && self
                .entries
                .iter()
                .all(|(k, p)| crate::interpreter::Interp::is_private_key(k) || valid(p))
    }
}
