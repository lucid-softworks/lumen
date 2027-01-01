//! Binding maps with generation-checked entry addresses.
use super::{Binding, Env, Interp, Scope};
use crate::value::Value;
use crate::{ast::Function, value::Gc};
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

mod layout;
pub(crate) use layout::BindingLayout;

/// One scope's binding map, wrapping the raw hash map so every *structural* mutation — anything
/// that can move entries or change what a name resolves to (insert, remove, clear) — bumps a
/// generation counter. The bytecode tier's per-site name caches hold a raw `&Binding` pointer
/// plus the generation they resolved it at (see `bytecode::NameIc`): a matching generation
/// proves the map hasn't changed shape since, so the pointer is still valid *and* still the
/// right resolution. In-place binding writes (`get_mut`) intentionally don't bump — they can't
/// move entries, and a cache read-through observes the new value, which is exactly correct.
/// Reads pass through via `Deref`; mutations only exist as the inherent methods below, so a new
/// mutation site can't forget the bump (it won't compile).
pub struct VarMap {
    map: VarStorage,
    generation: std::cell::Cell<u32>,
}

const SMALL_VAR_MAP_CAPACITY: usize = 8;

// An empty cell is a hoisted declaration. Its lexical owner is weak until
// observation, so an unused declaration doesn't create a scope cycle.
struct DeferredBindings {
    layout: Rc<BindingLayout>,
    slots: Vec<OnceCell<Binding>>,
    #[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
    functions: Rc<[Option<Rc<Function>>]>,
    #[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
    owner: std::rc::Weak<RefCell<Scope>>,
    prototypes: [Gc; 2],
}

impl DeferredBindings {
    fn at(&self, slot: usize) -> &Binding {
        #[cfg(not(target_arch = "x86_64"))]
        unreachable!("deferred binding slot {slot} is only available on x86-64");
        #[cfg(target_arch = "x86_64")]
        self.slots[slot].get_or_init(|| {
            let value = Interp::local_function(
                self.functions[slot].as_ref().unwrap().clone(),
                self.owner.upgrade().expect("live activation"),
                self.prototypes[0].clone(),
                self.prototypes[1].clone(),
                None,
            );
            Binding::data(value, true, true)
        })
    }

    fn at_mut(&mut self, slot: usize) -> &mut Binding {
        self.at(slot);
        self.slots[slot].get_mut().unwrap()
    }
}

enum VarStorage {
    Deferred(Box<DeferredBindings>),
    Template(Rc<BindingLayout>, Vec<Binding>),
    // A lossy membership mask skips linear scans of intervening scopes.
    // A hit always checks the full key. Deletions can leave stale bits.
    Small(Vec<(std::rc::Rc<str>, Binding)>, u64),
    Large(crate::fasthash::FastMap<std::rc::Rc<str>, Binding>),
}

#[inline]
fn name_bit(name: &str) -> u64 {
    let first = name.as_bytes().first().copied().unwrap_or(0);
    1u64.wrapping_shl(u32::from(first) ^ (name.len() as u32).wrapping_mul(17))
}

impl Default for VarMap {
    fn default() -> Self {
        Self {
            map: VarStorage::Small(Vec::new(), 0),
            generation: std::cell::Cell::new(0),
        }
    }
}

pub enum VarIter<'a> {
    Deferred(Box<dyn Iterator<Item = (&'a Rc<str>, &'a Binding)> + 'a>),
    Template(std::iter::Zip<std::slice::Iter<'a, Rc<str>>, std::slice::Iter<'a, Binding>>),
    Small(std::slice::Iter<'a, (std::rc::Rc<str>, Binding)>),
    Large(std::collections::hash_map::Iter<'a, std::rc::Rc<str>, Binding>),
}

impl<'a> Iterator for VarIter<'a> {
    type Item = (&'a std::rc::Rc<str>, &'a Binding);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            VarIter::Small(iter) => iter.next().map(|(name, binding)| (name, binding)),
            VarIter::Deferred(iter) => iter.next(),
            VarIter::Large(iter) => iter.next(),
            VarIter::Template(iter) => iter.next(),
        }
    }
}

pub enum VarKeys<'a> {
    Template(std::slice::Iter<'a, Rc<str>>),
    Small(std::slice::Iter<'a, (std::rc::Rc<str>, Binding)>),
    Large(std::collections::hash_map::Keys<'a, std::rc::Rc<str>, Binding>),
}

impl<'a> Iterator for VarKeys<'a> {
    type Item = &'a std::rc::Rc<str>;
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            VarKeys::Small(iter) => iter.next().map(|(name, _)| name),
            VarKeys::Large(iter) => iter.next(),
            VarKeys::Template(iter) => iter.next(),
        }
    }
}

pub enum VarValues<'a> {
    Deferred(std::slice::Iter<'a, OnceCell<Binding>>),
    Template(std::slice::Iter<'a, Binding>),
    Small(std::slice::Iter<'a, (std::rc::Rc<str>, Binding)>),
    Large(std::collections::hash_map::Values<'a, std::rc::Rc<str>, Binding>),
}

impl<'a> Iterator for VarValues<'a> {
    type Item = &'a Binding;
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            VarValues::Small(iter) => iter.next().map(|(_, binding)| binding),
            VarValues::Deferred(iter) => iter.find_map(OnceCell::get),
            VarValues::Large(iter) => iter.next(),
            VarValues::Template(iter) => iter.next(),
        }
    }
}

impl VarMap {
    pub(crate) fn deferred(
        layout: Rc<BindingLayout>,
        functions: Rc<[Option<Rc<Function>>]>,
        owner: &Env,
        interp: &Interp,
    ) -> Self {
        let slots = functions
            .iter()
            .map(|f| {
                if f.is_some() {
                    OnceCell::new()
                } else {
                    OnceCell::from(Binding::data(Value::Undefined, true, true))
                }
            })
            .collect();
        Self {
            map: VarStorage::Deferred(Box::new(DeferredBindings {
                layout,
                slots,
                functions,
                owner: Rc::downgrade(owner),
                prototypes: [interp.function_proto.clone(), interp.object_proto.clone()],
            })),
            generation: std::cell::Cell::new(0),
        }
    }
    pub(super) fn deferred_prototypes(&self) -> &[Gc] {
        match &self.map {
            VarStorage::Deferred(d) => &d.prototypes,
            _ => &[],
        }
    }

    pub(crate) fn template_layout(&self) -> Option<&Rc<BindingLayout>> {
        match &self.map {
            VarStorage::Deferred(d) if self.generation() == 0 => Some(&d.layout),
            VarStorage::Template(layout, _) if self.generation() == 0 => Some(layout),
            _ => None,
        }
    }

    pub(crate) fn template_binding(&self, slot: usize) -> Option<&Binding> {
        match &self.map {
            VarStorage::Deferred(d) if self.generation() == 0 && slot < d.slots.len() => {
                Some(d.at(slot))
            }
            VarStorage::Template(_, values) if self.generation() == 0 => values.get(slot),
            _ => None,
        }
    }

    pub(crate) fn layout_base(&mut self, expected: &Rc<BindingLayout>) -> Option<*mut Binding> {
        match &mut self.map {
            VarStorage::Template(layout, values) if Rc::ptr_eq(layout, expected) => {
                Some(values.as_mut_ptr())
            }
            _ => None,
        }
    }

    pub(crate) fn from_layout(layout: Rc<BindingLayout>) -> Self {
        let values = layout
            .names
            .iter()
            .map(|_| Binding::data(Value::Undefined, true, true))
            .collect();
        Self {
            map: VarStorage::Template(layout, values),
            generation: std::cell::Cell::new(0),
        }
    }

    /// The layout identity proves the slot's name without a string/hash lookup. In-place
    /// writes keep entry addresses stable, just like get_mut on the dynamic representation.
    pub(crate) fn layout_binding_mut(
        &mut self,
        expected: &Rc<BindingLayout>,
        slot: usize,
    ) -> Option<&mut Binding> {
        match &mut self.map {
            VarStorage::Deferred(d) if Rc::ptr_eq(&d.layout, expected) && slot < d.slots.len() => {
                Some(d.at_mut(slot))
            }
            VarStorage::Template(layout, values) if Rc::ptr_eq(layout, expected) => {
                values.get_mut(slot)
            }
            _ => None,
        }
    }

    fn make_dynamic(&mut self) {
        if let VarStorage::Deferred(d) = &mut self.map {
            for i in 0..d.slots.len() {
                d.at(i);
            }
            self.map = VarStorage::Template(
                d.layout.clone(),
                std::mem::take(&mut d.slots)
                    .into_iter()
                    .map(|cell| cell.into_inner().unwrap())
                    .collect(),
            );
        }
        if !matches!(self.map, VarStorage::Template(..)) {
            return;
        }
        let VarStorage::Template(layout, values) =
            std::mem::replace(&mut self.map, VarStorage::Small(Vec::new(), 0))
        else {
            unreachable!()
        };
        self.map = VarStorage::Large(layout.names.iter().cloned().zip(values).collect());
    }

    pub(crate) fn with_capacity(capacity: usize) -> VarMap {
        VarMap {
            map: if capacity <= SMALL_VAR_MAP_CAPACITY {
                VarStorage::Small(Vec::with_capacity(capacity), 0)
            } else {
                VarStorage::Large(crate::fasthash::FastMap::with_capacity_and_hasher(
                    capacity,
                    Default::default(),
                ))
            },
            generation: std::cell::Cell::new(0),
        }
    }

    /// The structural generation (name-cache validation token).
    #[inline]
    pub(crate) fn generation(&self) -> u32 {
        self.generation.get()
    }
    #[inline]
    fn bump(&self) {
        // Zero is reserved for pristine compiled layouts. Once structural mutation has
        // invalidated an activation's native binding base, wrapping must never revive it.
        self.generation
            .set(self.generation.get().wrapping_add(1).max(1));
    }
    pub fn insert(&mut self, k: impl Into<std::rc::Rc<str>>, v: Binding) -> Option<Binding> {
        self.bump();
        let k = k.into();
        if matches!(&self.map, VarStorage::Deferred(_))
            || matches!(&self.map, VarStorage::Template(layout, _) if layout.slot(&k).is_none())
        {
            self.make_dynamic();
        }
        match &mut self.map {
            VarStorage::Deferred(_) => unreachable!("promoted above"),
            VarStorage::Template(layout, values) => {
                let slot = layout.slot(&k).expect("existing layout binding");
                Some(std::mem::replace(&mut values[slot], v))
            }
            VarStorage::Small(entries, mask) => {
                *mask |= name_bit(&k);
                if let Some((_, old)) = entries.iter_mut().find(|(name, _)| **name == *k) {
                    return Some(std::mem::replace(old, v));
                }
                if entries.len() < SMALL_VAR_MAP_CAPACITY {
                    entries.push((k, v));
                    return None;
                }
                let mut large = crate::fasthash::FastMap::with_capacity_and_hasher(
                    entries.len() + 1,
                    Default::default(),
                );
                for (name, binding) in std::mem::take(entries) {
                    large.insert(name, binding);
                }
                let old = large.insert(k, v);
                self.map = VarStorage::Large(large);
                old
            }
            VarStorage::Large(entries) => entries.insert(k, v),
        }
    }
    pub fn remove(&mut self, k: &str) -> Option<Binding> {
        self.bump();
        self.make_dynamic();
        match &mut self.map {
            VarStorage::Small(entries, _) => entries
                .iter()
                .position(|(name, _)| &**name == k)
                .map(|index| entries.swap_remove(index).1),
            VarStorage::Large(entries) => entries.remove(k),
            VarStorage::Deferred(_) | VarStorage::Template(..) => unreachable!("promoted above"),
        }
    }
    pub fn clear(&mut self) {
        self.bump();
        match &mut self.map {
            VarStorage::Small(entries, mask) => {
                *mask = 0;
                entries.clear();
            }
            VarStorage::Large(entries) => entries.clear(),
            VarStorage::Deferred(_) | VarStorage::Template(..) => {
                self.map = VarStorage::Small(Vec::new(), 0)
            }
        }
    }
    /// In-place binding write: entries don't move, so the generation stays (see the type docs).
    pub fn get_mut(&mut self, k: &str) -> Option<&mut Binding> {
        match &mut self.map {
            VarStorage::Small(entries, _) => entries
                .iter_mut()
                .find(|(name, _)| &**name == k)
                .map(|(_, binding)| binding),
            VarStorage::Large(entries) => entries.get_mut(k),
            VarStorage::Deferred(d) => d.layout.slot(k).map(|slot| d.at_mut(slot)),
            VarStorage::Template(layout, values) => layout.slot(k).map(|slot| &mut values[slot]),
        }
    }
    pub fn get(&self, k: &str) -> Option<&Binding> {
        match &self.map {
            VarStorage::Small(_, mask) if mask & name_bit(k) == 0 => None,
            VarStorage::Small(entries, _) => entries
                .iter()
                .find(|(name, _)| &**name == k)
                .map(|(_, binding)| binding),
            VarStorage::Large(entries) => entries.get(k),
            VarStorage::Deferred(d) => d.layout.slot(k).map(|slot| d.at(slot)),
            VarStorage::Template(layout, values) => layout.slot(k).map(|slot| &values[slot]),
        }
    }
    pub fn contains_key(&self, k: &str) -> bool {
        self.get(k).is_some()
    }
    pub fn iter(&self) -> VarIter<'_> {
        match &self.map {
            VarStorage::Deferred(d) => VarIter::Deferred(Box::new(
                d.layout
                    .names
                    .iter()
                    .enumerate()
                    .map(move |(i, k)| (k, d.at(i))),
            )),
            VarStorage::Small(entries, _) => VarIter::Small(entries.iter()),
            VarStorage::Large(entries) => VarIter::Large(entries.iter()),
            VarStorage::Template(layout, values) => {
                VarIter::Template(layout.names.iter().zip(values.iter()))
            }
        }
    }
    pub fn keys(&self) -> VarKeys<'_> {
        match &self.map {
            VarStorage::Deferred(d) => VarKeys::Template(d.layout.names.iter()),
            VarStorage::Small(entries, _) => VarKeys::Small(entries.iter()),
            VarStorage::Large(entries) => VarKeys::Large(entries.keys()),
            VarStorage::Template(layout, _) => VarKeys::Template(layout.names.iter()),
        }
    }
    /// GC and cycle detection must leave unobserved declarations untouched.
    pub(crate) fn resident_values(&self) -> VarValues<'_> {
        match &self.map {
            VarStorage::Deferred(d) => VarValues::Deferred(d.slots.iter()),
            VarStorage::Small(entries, _) => VarValues::Small(entries.iter()),
            VarStorage::Large(entries) => VarValues::Large(entries.values()),
            VarStorage::Template(_, values) => VarValues::Template(values.iter()),
        }
    }
    /// Byte offset of the generation counter within a `VarMap` (for the JIT's inline template).
    pub(crate) fn generation_offset() -> usize {
        std::mem::offset_of!(VarMap, generation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_scope_filter_survives_collisions_removal_and_promotion() {
        let mut vars = VarMap::default();
        let binding = |n| Binding::data(Value::Num(n), true, true);
        assert_eq!(name_bit("aa"), name_bit("ab"));
        vars.insert("aa", binding(1.0));
        vars.insert("ab", binding(2.0));
        vars.remove("aa");
        assert!(vars.get("aa").is_none());
        assert!(matches!(vars.get("ab").unwrap().value, Value::Num(2.0)));
        vars.clear();
        for key in ["", "α", "β", "a", "b", "c", "d", "e", "f"] {
            vars.insert(key, binding(3.0));
            assert!(vars.contains_key(key));
        }
        assert!(vars.contains_key("α"));
        assert!(!vars.contains_key("ab"));
    }
}
