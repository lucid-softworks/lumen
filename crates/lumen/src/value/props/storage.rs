//! Optional dense buffers and inline packed property ownership.
use crate::value::{Property, Value};
use std::cell::OnceCell;
use std::rc::Rc;
/// Insertion-ordered string-keyed property map. A `Vec` of entries preserves order (good enough for
/// `for-in`/`Object.keys`); a side `HashMap` keeps lookup O(1).
pub(super) const INLINE_PACKED_CAPACITY: usize = 10;

pub(super) struct InlinePacked {
    pub(in crate::value) len: u8,
    pub(in crate::value) slots: [std::mem::MaybeUninit<Property>; INLINE_PACKED_CAPACITY],
}

impl InlinePacked {
    pub(in crate::value) const EMPTY: InlinePacked = InlinePacked {
        len: 0,
        slots: [const { std::mem::MaybeUninit::uninit() }; INLINE_PACKED_CAPACITY],
    };

    pub(super) fn from_values(values: impl ExactSizeIterator<Item = Value>) -> InlinePacked {
        assert!(values.len() <= INLINE_PACKED_CAPACITY);
        let mut packed = InlinePacked::default();
        for value in values {
            let index = packed.len as usize;
            assert!(index < INLINE_PACKED_CAPACITY);
            packed.slots[index].write(Property::plain(value));
            // Count every initialized owner immediately, including during unwinding.
            packed.len += 1;
        }
        packed
    }

    pub(in crate::value) fn as_slice(&self) -> &[Property] {
        unsafe {
            std::slice::from_raw_parts(self.slots.as_ptr().cast::<Property>(), self.len as usize)
        }
    }

    pub(in crate::value) fn into_vec(&mut self) -> Vec<Property> {
        let len = self.len as usize;
        let mut values = Vec::with_capacity(len);
        for index in 0..len {
            values.push(unsafe { self.slots[index].assume_init_read() });
        }
        self.len = 0;
        values
    }
}

impl Default for InlinePacked {
    fn default() -> Self {
        InlinePacked::EMPTY
    }
}

impl Clone for InlinePacked {
    fn clone(&self) -> Self {
        let mut clone = InlinePacked::default();
        for (index, property) in self.as_slice().iter().enumerate() {
            clone.slots[index].write(property.clone());
        }
        clone.len = self.len;
        clone
    }
}

impl Drop for InlinePacked {
    fn drop(&mut self) {
        for index in 0..self.len as usize {
            unsafe { self.slots[index].assume_init_drop() };
        }
    }
}

// A numeric map may create multiple arrays at once. Keep their initial
// values in iteration order. Each array owns a distinct view and detaches
// independently on its first write. No JS references are held by the data.
#[derive(Clone)]
#[cfg(lumen_jit)]
pub(super) enum Factory {
    Arrows(crate::bytecode::closure_loop::Factory),
    Records(crate::bytecode::map_literal::Records),
}

#[derive(Clone)]
pub(super) struct Column {
    #[cfg(lumen_jit)]
    pub(super) factory: Option<Factory>,
    pub(super) data: std::sync::Arc<Vec<f64>>,
    pub(super) offset: usize,
    pub(super) width: usize,
    pub(super) properties: OnceCell<Vec<Property>>,
}

impl Column {
    fn properties(&self) -> &Vec<Property> {
        self.properties.get_or_init(|| {
            #[cfg(lumen_jit)]
            if let Some(factory) = &self.factory {
                return match factory {
                    Factory::Arrows(f) => self.data.iter().map(|&n| f.make(n)).collect(),
                    Factory::Records(r) => r.materialize(&self.data),
                };
            }
            self.data[self.offset..]
                .iter()
                .step_by(self.width)
                .map(|&x| Property::plain(Value::Num(x)))
                .collect()
        })
    }
}

/// Only maps with a hash index pay for enumeration metadata. The slot
/// hint is always checked against the live key. The cached strings own no
/// object edges and are discarded whenever the key-to-slot map changes.
#[derive(Clone, Default)]
pub(in crate::value) struct NamedIndex {
    // The previous and resulting shapes of the last named append. Only
    // removal of that exact tail can return to the previous layout.
    pub(super) last_append: Option<(u32, u32)>,
    pub(super) front: usize,
    pub(super) slots: crate::fasthash::FastMap<Rc<str>, usize>,
    pub(super) hint: std::cell::Cell<usize>,
    pub(super) strings: OnceCell<Box<[OnceCell<crate::lstr::LStr>]>>,
}

#[allow(
    clippy::box_collection,
    reason = "Keep the optional packed buffer pointer-sized"
)]
type PackedProperties = Box<Vec<Property>>;

#[derive(Clone, Default)]
pub(in crate::value) struct DenseBuffers {
    pub(in crate::value) index: OnceCell<Box<NamedIndex>>,
    pub(in crate::value) packed: Option<PackedProperties>,
    pub(super) inline_packed: InlinePacked,
    pub(in crate::value) elems: Vec<u32>,
    pub(in crate::value) mirror: Vec<f64>,
    pub(super) column: Option<Box<Column>>,
}

impl DenseBuffers {
    fn detach_column(&mut self) {
        if let Some(column) = self.column.take() {
            column.properties();
            self.packed = Some(Box::new(column.properties.into_inner().unwrap()));
        }
    }

    pub(in crate::value) const fn inline_len_offset() -> usize {
        std::mem::offset_of!(Self, inline_packed) + std::mem::offset_of!(InlinePacked, len)
    }

    pub(in crate::value) const fn inline_slots_offset() -> usize {
        std::mem::offset_of!(Self, inline_packed) + std::mem::offset_of!(InlinePacked, slots)
    }
}

struct EmptyDenseBuffers(DenseBuffers);
// This one value contains only `None` and empty Vec dangling sentinels and is never mutated; no
// non-Sync payload is reachable through it. Live DenseBuffers remain thread-local as before.
unsafe impl Sync for EmptyDenseBuffers {}

static EMPTY_DENSE_BUFFERS: EmptyDenseBuffers = EmptyDenseBuffers(DenseBuffers {
    index: OnceCell::new(),
    packed: None,
    inline_packed: InlinePacked::EMPTY,
    elems: Vec::new(),
    mirror: Vec::new(),
    column: None,
});

#[derive(Default)]
#[repr(transparent)]
pub(in crate::value) struct DenseStorage(pub(in crate::value) Option<Rc<DenseBuffers>>);

impl Clone for DenseStorage {
    fn clone(&self) -> Self {
        // Generic clones can contain heap edges or writable JIT buffers.
        // Only compiler-proven primitive literals may share their slots.
        // A shallow copy must share the identities of retained objects.
        #[cfg(lumen_jit)]
        if let Some(column) = &self.column {
            if column.factory.is_some() {
                column.properties();
            }
        }
        Self(self.0.as_deref().cloned().map(Rc::new))
    }
}

impl std::ops::Deref for DenseStorage {
    type Target = DenseBuffers;
    fn deref(&self) -> &DenseBuffers {
        self.0.as_deref().unwrap_or(&EMPTY_DENSE_BUFFERS.0)
    }
}

impl DenseStorage {
    #[inline]
    pub(in crate::value) fn buffers_mut(&mut self) -> &mut DenseBuffers {
        Rc::make_mut(self.0.get_or_insert_with(Default::default))
    }
    pub(in crate::value) fn index_mut(
        &mut self,
    ) -> Option<&mut crate::fasthash::FastMap<Rc<str>, usize>> {
        let index = Rc::make_mut(self.0.as_mut()?).index.get_mut()?;
        index.strings.take();
        // General mutations expect physical slots. Rebase once after a run of front deletes.
        if index.front != 0 {
            for slot in index.slots.values_mut() {
                *slot -= index.front;
            }
            index.front = 0;
        }
        Some(&mut index.slots)
    }
    /// Keep short stacks in the sidecar's existing inline storage. Detach
    /// shared literal storage before writing, including on the first pop.
    pub(super) fn push_packed(&mut self, prop: Property) {
        let dense = self.buffers_mut();
        dense.detach_column();
        if let Some(packed) = &mut dense.packed {
            packed.push(prop);
            return;
        }
        let inline = &mut dense.inline_packed;
        if inline.len as usize == INLINE_PACKED_CAPACITY {
            let mut values = inline.into_vec();
            values.push(prop);
            dense.packed = Some(Box::new(values));
        } else {
            inline.slots[inline.len as usize].write(prop);
            inline.len += 1;
        }
    }

    pub(super) fn pop_packed(&mut self) -> Option<Property> {
        let dense = self.buffers_mut();
        dense.detach_column();
        if let Some(packed) = &mut dense.packed {
            return packed.pop();
        }
        let inline = &mut dense.inline_packed;
        inline.len = inline.len.checked_sub(1)?;
        // SAFETY: only the prefix below the old length was initialized.
        // The updated length excludes this transferred owner from Drop.
        Some(unsafe { inline.slots[inline.len as usize].assume_init_read() })
    }

    /// Overwriting a live element needs no spare capacity or stable Vec header.
    /// Detach shared literals before exposing the initialized prefix for writes.
    pub(super) fn packed_slice_mut(&mut self) -> Option<&mut [Property]> {
        let dense = self.0.as_mut().map(Rc::make_mut)?;
        dense.detach_column();
        if let Some(packed) = &mut dense.packed {
            return Some(packed.as_mut_slice());
        }
        let inline = &mut dense.inline_packed;
        if inline.len == 0 {
            return None;
        }
        // As in as_slice, len counts exactly the initialized owners.
        Some(unsafe {
            std::slice::from_raw_parts_mut(
                inline.slots.as_mut_ptr().cast::<Property>(),
                inline.len as usize,
            )
        })
    }

    pub(in crate::value) fn packed_mut(&mut self) -> Option<&mut Vec<Property>> {
        let dense = self.0.as_mut().map(Rc::make_mut)?;
        dense.detach_column();
        if dense.packed.is_none() && dense.inline_packed.len != 0 {
            dense.packed = Some(Box::new(dense.inline_packed.into_vec()));
        }
        dense.packed.as_deref_mut()
    }
    pub(in crate::value) fn packed_ref(&self) -> Option<&[Property]> {
        let dense = self.0.as_deref()?;
        if let Some(column) = &dense.column {
            return Some(column.properties());
        }
        match dense.packed.as_deref() {
            Some(packed) => Some(packed),
            None if dense.inline_packed.len != 0 => Some(dense.inline_packed.as_slice()),
            None => None,
        }
    }
    pub(in crate::value) fn packed_is_some(&self) -> bool {
        self.0.as_deref().is_some_and(|dense| {
            dense.packed.is_some() || dense.inline_packed.len != 0 || dense.column.is_some()
        })
    }
    pub(in crate::value) fn set_index(&mut self, index: Option<Box<NamedIndex>>) {
        if let Some(index) = index {
            self.buffers_mut().index = index.into();
        } else if let Some(d) = self.0.as_mut().map(Rc::make_mut) {
            d.index.take();
        }
    }
    pub(in crate::value) fn set_packed(&mut self, packed: Option<PackedProperties>) {
        if packed.is_some() {
            let dense = self.buffers_mut();
            dense.inline_packed = InlinePacked::default();
            dense.column = None;
            dense.packed = packed;
        } else if let Some(d) = self.0.as_mut().map(Rc::make_mut) {
            d.column = None;
            d.packed = None;
            d.inline_packed = InlinePacked::default();
        }
    }
    #[inline]
    pub(in crate::value) fn len(&self) -> usize {
        self.0.as_deref().map_or(0, |d| d.elems.len())
    }
    #[inline]
    pub(in crate::value) fn get(&self, index: usize) -> Option<&u32> {
        self.0.as_deref().and_then(|d| d.elems.get(index))
    }
    #[inline]
    pub(in crate::value) fn get_mut(&mut self, index: usize) -> Option<&mut u32> {
        self.0
            .as_mut()
            .map(Rc::make_mut)
            .and_then(|d| d.elems.get_mut(index))
    }
    pub(in crate::value) fn reserve_exact(&mut self, additional: usize) {
        if additional != 0 {
            self.buffers_mut().elems.reserve_exact(additional);
        }
    }
    #[inline]
    pub(in crate::value) fn push(&mut self, value: u32) {
        self.buffers_mut().elems.push(value);
    }
    #[inline]
    pub(in crate::value) fn pop(&mut self) -> Option<u32> {
        self.0
            .as_mut()
            .map(Rc::make_mut)
            .and_then(|d| d.elems.pop())
    }
    pub(in crate::value) fn clear(&mut self) {
        self.0 = None;
    }
    pub(in crate::value) fn clear_elems(&mut self) {
        if let Some(d) = self.0.as_mut().map(Rc::make_mut) {
            d.elems.clear();
            d.mirror.clear();
        }
    }
    pub(in crate::value) fn iter_mut(&mut self) -> std::slice::IterMut<'_, u32> {
        self.buffers_mut().elems.iter_mut()
    }

    pub(in crate::value) fn mirror_reserve_exact(&mut self, additional: usize) {
        if additional != 0 {
            self.buffers_mut().mirror.reserve_exact(additional);
        }
    }
    pub(in crate::value) fn mirror_len(&self) -> usize {
        self.0.as_deref().map_or(0, |d| d.mirror.len())
    }
    pub(in crate::value) fn mirror_get(&self, index: usize) -> Option<&f64> {
        self.0.as_deref().and_then(|d| d.mirror.get(index))
    }
    pub(in crate::value) fn mirror_get_mut(&mut self, index: usize) -> Option<&mut f64> {
        self.0
            .as_mut()
            .map(Rc::make_mut)
            .and_then(|d| d.mirror.get_mut(index))
    }
    pub(in crate::value) fn mirror_push(&mut self, value: f64) {
        self.buffers_mut().mirror.push(value);
    }
    pub(in crate::value) fn mirror_pop(&mut self) -> Option<f64> {
        self.0
            .as_mut()
            .map(Rc::make_mut)
            .and_then(|d| d.mirror.pop())
    }
    pub(in crate::value) fn mirror_clear(&mut self) {
        if let Some(d) = self.0.as_mut().map(Rc::make_mut) {
            d.mirror.clear();
        }
    }
    pub(in crate::value) fn mirror_extend<I: IntoIterator<Item = f64>>(&mut self, iter: I) {
        self.buffers_mut().mirror.extend(iter);
    }
}

impl std::ops::Index<usize> for DenseStorage {
    type Output = u32;
    fn index(&self, index: usize) -> &u32 {
        self.get(index).expect("dense index out of bounds")
    }
}

impl std::ops::IndexMut<usize> for DenseStorage {
    fn index_mut(&mut self, index: usize) -> &mut u32 {
        self.get_mut(index).expect("dense index out of bounds")
    }
}
