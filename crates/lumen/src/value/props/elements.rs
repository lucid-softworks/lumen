//! Dense element storage and array length access.

use super::{Props, MIRROR_HOLE, MIRROR_NO_HOLES, MIRROR_OK, NO_SLOT};
use crate::value::{index_key, Property, Value};

impl Props {
    // A loop may tier up after an ordinary prefix. Only convert consecutive
    // default numeric properties, leaving the length descriptor in place.
    #[cfg(lumen_jit)]
    pub(crate) fn fill_prefix(&self, start: usize, len: usize) -> Option<Vec<f64>> {
        if self.proto_flag.get()
            || self.has_far.get()
            || !self.elem_mode.get()
            || self.elems.index.get().is_some()
            || self.elems.packed_is_some()
            || self.entries.len() != start + 1
            || self.elems.len() != start
            || !matches!(self.length_property()?.value(),Value::Num(n) if n==len as f64)
            || self.len_slot.get() != 0
        {
            return None;
        }
        let mut data = Vec::with_capacity(start);
        for n in 0..start {
            let p = self.get_index(n as u32)?;
            if p.accessor() || !p.writable() || !p.configurable() || !p.enumerable() {
                return None;
            }
            let Value::Num(x) = p.value() else {
                return None;
            };
            data.push(x);
        }
        Some(data)
    }

    #[cfg(lumen_jit)]
    pub(crate) fn publish_fill(
        &mut self,
        data: std::sync::Arc<Vec<f64>>,
        offset: usize,
        width: usize,
    ) {
        while self.entries.len() > 1 {
            self.entries.pop();
        }
        self.elems.clear_elems();
        self.mirror_flags = 0;
        self.mirror_holes = 0;
        self.elems.buffers_mut().column = Some(Box::new(super::storage::Column {
            factory: None,
            data,
            offset,
            width,
            properties: Default::default(),
        }));
    }

    #[cfg(lumen_jit)]
    pub(crate) fn affine_read(
        &mut self,
        start: usize,
        end: usize,
        scaled: bool,
    ) -> Option<([*mut u8; 3], usize)> {
        if let Some(c) = &self.elems.column {
            if c.factory.is_some() {
                return None;
            }
            if start >= end || end > c.data.len() / c.width || (!scaled && c.width != 1) {
                return None;
            }
            let base = c.data.as_ptr().wrapping_add(c.offset + start * c.width);
            return Some((
                [
                    base.cast_mut().cast(),
                    std::ptr::null_mut(),
                    std::ptr::from_ref(&c.data).cast_mut().cast(),
                ],
                c.width,
            ));
        }
        let mut view = self.jit_numeric_range(start, end, false)?;
        // Read-only views use the last word for immutable backing identity.
        view[2] = std::ptr::null_mut();
        Some((view, 1))
    }

    /// A synchronous loop may borrow packed numeric data after proving
    /// that every indexed read resolves to a plain own property.
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn jit_packed_input(&self, start: usize, end: usize) -> Option<*const Property> {
        let input = self.elems.packed_ref()?.get(start..end)?;
        input
            .iter()
            .all(|p| !p.accessor() && matches!(p.value(), Value::Num(_)))
            .then_some(input.as_ptr())
    }

    /// Reserve initialized data properties for a proven full overwrite.
    /// The compiled loop has no exits after this commit. No previous
    /// element, prototype observer or descriptor may be displaced.
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn jit_new_numeric_output(&mut self, count: usize) -> Option<*mut Property> {
        if count == 0
            || count > crate::interpreter::MAX_ARRAY_OP_LEN
            || !self.elem_mode.get()
            || self.proto_flag.get()
            || self.has_far.get()
            || self.entries.len() != 1
            || self.elems.len() != 0
            || self.elems.mirror_len() != 0
            || self.elems.index.get().is_some()
            || self.elems.packed_ref().is_some_and(|s| !s.is_empty())
        {
            return None;
        }
        let length = self.length_property()?;
        if length.accessor()
            || !length.writable()
            || !matches!(length.value(), Value::Num(n) if n == 0.0 || n == count as f64)
        {
            return None;
        }
        let mut elements = Box::new(vec![Property::plain(Value::Num(0.0)); count]);
        let data = elements.as_mut_ptr();
        self.note_structural();
        self.elems.set_packed(Some(elements));
        self.mirror_flags = 0;
        self.entries[0].1.set_value(Value::Num(count as f64));
        Some(data)
    }

    /// Publish a complete numeric fill, preserving the existing length descriptor.
    /// Caller checks extensibility, array identity and prototype semantics.
    pub(crate) fn fill_empty_numeric(&mut self, slots: &[usize], data: &[f64]) -> Option<()> {
        if self.proto_flag.get()
            || self.has_far.get()
            || !self.elem_mode.get()
            || !matches!(self.length_property()?.value(), Value::Num(n) if n == slots.len() as f64)
            || self.entries.len() != 1
            || self.elems.len() != 0
            || self.elems.mirror_len() != 0
            || self.elems.index.get().is_some()
            || self
                .elems
                .packed_ref()
                .is_some_and(|p| p.iter().any(|v| !v.is_hole()))
        {
            return None;
        }
        let packed = slots
            .iter()
            .map(|&n| Property::plain(Value::Num(data[n])))
            .collect();
        self.note_structural();
        self.elems.set_packed(Some(Box::new(packed)));
        self.mirror_flags = 0;
        Some(())
    }

    /// Reserve the exact backing storage for a dense array whose initial length is known.
    /// `entries` needs one additional slot for the array's own `length` property. Small arrays
    /// and nonnumeric arrays use the keyless packed representation: it avoids allocating/cloning
    /// one decimal string key per element, while indexed/reflection paths understand packed properties.
    /// Larger numeric arrays retain the raw-f64 mirror used by numeric JIT regions.
    pub(crate) fn reserve_dense_exact(&mut self, len: usize, numeric: bool) {
        if len > 0 && (len <= 32 || !numeric) {
            self.entries.reserve_exact(1); // own `length`
            self.elems
                .set_packed(Some(Box::new(Vec::with_capacity(len))));
            self.mirror_flags = 0;
        } else {
            self.entries.reserve_exact(len.saturating_add(1));
            self.elems.reserve_exact(len);
        }
        if numeric && !self.elems.packed_is_some() {
            self.elems.mirror_reserve_exact(len);
        }
    }

    /// Commit a batch of plain elements to an empty or packed ordinary array.
    /// The caller proves extensibility and absence of inherited indexed setters.
    /// A decline must leave the array untouched.
    pub(crate) fn extend_packed_array(&mut self, values: Vec<Value>) -> Option<()> {
        self.extend_packed_at(None, values.into_iter().map(Property::plain))
    }

    pub(crate) fn extend_packed_at(
        &mut self,
        start: Option<usize>,
        values: impl ExactSizeIterator<Item = Property>,
    ) -> Option<()> {
        if !self.elem_mode.get()
            || self.proto_flag.get()
            || self.has_far.get()
            || self.entries.len() != 1
            || self.elems.len() != 0
            || self.elems.index.get().is_some()
        {
            return None;
        }
        let length = self.length_property()?;
        let len = self.elems.packed_ref().map_or(0, |p| p.len());
        if start.is_some_and(|s| s != len)
            || length.accessor()
            || !length.writable()
            || !matches!(length.value(), Value::Num(n) if n == len as f64)
            || len + values.len() > crate::interpreter::MAX_ARRAY_OP_LEN
        {
            return None;
        }
        self.note_structural();
        if !self.elems.packed_is_some() {
            self.reserve_dense_exact(values.len(), false);
        }
        let packed = self.elems.packed_mut().unwrap();
        packed.extend(values);
        self.entries[0].1.set_value(Value::Num(packed.len() as f64));
        Some(())
    }

    /// Replace a range after species construction and copying the removed elements.
    /// The caller proves ordinary extensible array and prototype semantics. Validate
    /// affected descriptors before moving anything, so a miss can restart the shift.
    /// Convert classic sequential element entries (`[length, "0", "1", ...]`, every element a
    /// plain data property) into keyless packed slots. The only remaining named slot is length,
    /// so neither its index nor the named shape changes. `false` = layout didn't match, unchanged.
    fn pack_sequential(&mut self, len: usize, capacity: usize) -> bool {
        let plain = |p: &Property| {
            !p.is_hole() && !p.accessor() && p.writable() && p.configurable() && p.enumerable()
        };
        if self.len_slot.get() != 0
            || self.entries.len() != len + 1
            || self.elems.len() != len
            || !(0..len).all(|k| {
                self.elems.get(k) == Some(&((k + 1) as u32)) && plain(&self.entries[k + 1].1)
            })
        {
            return false;
        }
        let mut packed = Vec::with_capacity(len.max(capacity));
        while self.entries.len() > 1 {
            packed.push(self.entries.pop().unwrap().1);
        }
        packed.reverse();
        self.elems.clear();
        self.elems.set_packed(Some(Box::new(packed)));
        self.mirror_flags = 0;
        self.mirror_holes = 0;
        true
    }

    pub(crate) fn splice_dense(
        &mut self,
        len: usize,
        start: usize,
        delete: usize,
        items: impl ExactSizeIterator<Item = Value>,
    ) -> Option<()> {
        let new_len = len - delete + items.len();
        if !self.elem_mode.get()
            || self.proto_flag.get()
            || self.has_far.get()
            || new_len > crate::interpreter::MAX_ARRAY_OP_LEN
            || self.len_slot.get() != 0
            || !self.entries[0].1.writable()
            || !matches!(self.entries[0].1.value(), Value::Num(n) if n == len as f64)
        {
            return None;
        }
        let plain = |p: &Property| {
            !p.is_hole() && !p.accessor() && p.writable() && p.configurable() && p.enumerable()
        };
        if let Some(packed) = self.elems.packed_ref() {
            if packed.len() != len || !packed[start..].iter().all(plain) {
                return None;
            }
        } else if !self.pack_sequential(len, new_len) {
            return None;
        }
        let packed = self.elems.packed_mut().unwrap();
        packed.splice(start..start + delete, items.map(Property::plain));
        self.entries[0].1.set_value(Value::Num(new_len as f64));
        Some(())
    }

    /// Represent a very small holey array with keyless packed property slots. `Value::Empty`
    /// remains an absent property to every reflective operation, but a later indexed write can
    /// activate the already-allocated slot without allocating an index string or growing the
    /// entry/dense vectors. Keep this deliberately tiny: an untouched `new Array(n)` must not
    /// turn a length word into an unbounded allocation, and eight slots cap the speculative
    /// footprint at 128 bytes while becoming smaller than the classic representation once filled.
    #[cfg(lumen_arm64)]
    pub(crate) fn reserve_small_holes(&mut self, len: usize) {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*ENABLED.get_or_init(|| std::env::var_os("LUMEN_JIT_NO_PACKED_HOLES").is_none())
            || len == 0
            || len > 8
            || self.elems.packed_is_some()
        {
            return;
        }
        debug_assert_eq!(self.elems.len(), 0);
        let mut packed = Vec::with_capacity(len);
        packed.resize_with(len, || Property::plain(Value::Empty));
        self.elems.set_packed(Some(Box::new(packed)));
        // The raw-f64 mirror describes classic `elems` slots, not keyless packed properties.
        self.mirror_flags = 0;
    }

    /// Validate the storage contract used by the numeric CFG region and return the stable boxed
    /// Vec header. The caller separately proves ordinary Array prototype semantics and keeps the
    /// owning object rooted; no helper or vector resize may run while the returned pointer lives.
    #[cfg(lumen_arm64)]
    pub(crate) fn jit_packed_numeric_slots(&mut self, len: usize) -> Option<*mut Vec<Property>> {
        if len == 0 || self.proto_flag.get() || self.has_far.get() {
            return None;
        }
        let packed = self.elems.packed_mut()?;
        if packed.len() < len
            || packed[..len].iter().any(|p| {
                p.accessor() || !p.writable() || !matches!(p.value(), Value::Empty | Value::Num(_))
            })
        {
            return None;
        }
        Some(packed as *mut Vec<Property>)
    }

    /// Mark this map as an array's (see `elem_mode`). One-way, set when the owning object
    /// becomes `Exotic::Array`.
    #[inline]
    pub(crate) fn mark_array(&self) {
        self.elem_mode.set(true);
    }

    /// The `"length"` property, resolved through the `len_slot` memo (one compare, no hashing).
    /// `None` when there is no own `length`.
    pub(crate) fn length_property(&self) -> Option<&Property> {
        let s = self.len_slot.get();
        if s != NO_SLOT {
            debug_assert!(matches!(self.entries.get(s as usize), Some((k, _)) if &**k == "length"));
            return self.entries.get(s as usize).map(|(_, p)| p);
        }
        let slot = self.find("length")?;
        self.len_slot.set(slot as u32);
        Some(&self.entries[slot].1)
    }

    /// The own property for canonical index `n`, without hashing. `None` only means "not in the
    /// dense map" — the caller must fall back to the string-keyed path, not conclude absence.
    #[inline]
    pub(crate) fn get_index(&self, n: u32) -> Option<&Property> {
        if let Some(packed) = self.elems.packed_ref() {
            return packed.get(n as usize).filter(|p| !p.is_hole());
        }
        let slot = *self.elems.get(n as usize)?;
        if slot == NO_SLOT {
            return None;
        }
        Some(&self.entries[slot as usize].1)
    }

    /// Check a prefix of own data properties without resolving the storage
    /// mode at each index. A hole must fall back to prototype lookup.
    #[inline]
    pub(crate) fn all_indexed_data(
        &self,
        count: usize,
        mut test: impl FnMut(usize, &Property) -> bool,
    ) -> bool {
        if let Some(packed) = self.elems.packed_ref() {
            return packed.get(..count).is_some_and(|items| {
                items
                    .iter()
                    .enumerate()
                    .all(|(k, p)| !p.is_hole() && !p.accessor() && test(k, p))
            });
        }
        self.elems.elems.get(..count).is_some_and(|slots| {
            slots.iter().enumerate().all(|(k, &slot)| {
                slot != NO_SLOT && {
                    let p = &self.entries[slot as usize].1;
                    !p.accessor() && test(k, p)
                }
            })
        })
    }

    /// Dense tail append: insert element `n` when `n` is exactly the dense frontier and no
    /// map-only ("far") canonical key exists — which together prove the key is absent, so the
    /// whole existence scan and key-string hashing of [`Props::insert`] can be skipped. Array
    /// (`elem_mode`) maps only: the shape is untouched. Returns `false` (nothing changed) when
    /// the gates don't hold; the caller runs the generic path.
    pub(crate) fn try_append_element(&mut self, n: u32, prop: Property) -> Result<(), Property> {
        if let Some(packed) = self.elems.packed_ref() {
            if self.has_far.get() || !self.elem_mode.get() || n as usize != packed.len() {
                return Err(prop);
            }
            self.note_structural();
            self.elems.push_packed(prop);
            return Ok(());
        }
        if self.has_far.get() || !self.elem_mode.get() || n as usize != self.elems.len() {
            return Err(prop);
        }
        self.note_structural();
        // A fresh array growing from an object or string does not benefit
        // from a numeric mirror. Keep its elements keyless, just like a
        // literal array. Numeric-first arrays retain their existing layout.
        if n == 0
            && self.entries.len() == 1
            && self.len_slot.get() == 0
            && matches!(
                prop.packed_bits() & !crate::value::PACK_PAYLOAD,
                crate::value::PACK_OBJ | crate::value::PACK_STR
            )
        {
            self.mirror_flags = 0;
            self.elems.push_packed(prop);
            return Ok(());
        }
        let slot = self.entries.len();
        let key = index_key(n as usize);
        if let Some(index) = self.elems.index_mut() {
            index.insert(key.clone(), slot);
        }
        self.reserve_entry();
        self.entries.push((key, prop));
        self.elems.push(slot as u32);
        self.mirror_grow(0, slot);
        Ok(())
    }

    /// Commit a validated, contiguous integer prefix into a fresh array.
    /// No key index or preexisting dense storage may need updating.
    #[cfg(lumen_jit)]
    pub(crate) fn jit_init_integers(&mut self, words: &[i32]) -> bool {
        self.jit_init_words(words, false)
    }

    #[cfg(lumen_jit)]
    pub(crate) fn jit_init_sparse(&mut self, words: &[i32]) -> bool {
        self.jit_init_words(words, true)
    }

    #[cfg(lumen_jit)]
    fn jit_init_words(&mut self, words: &[i32], sparse: bool) -> bool {
        if self.has_far.get()
            || !self.elem_mode.get()
            || self.entries.len() != 1
            || self.elems.packed_is_some()
            || self.elems.len() != 0
            || self.elems.index.get().is_some()
            || self.mirror_flags & MIRROR_OK == 0
            || self.elems.mirror_len() != 0
        {
            return false;
        }
        self.note_structural();
        self.entries.reserve_exact(words.len());
        let buffers = self.elems.buffers_mut();
        buffers.elems.reserve_exact(words.len());
        buffers.mirror.reserve_exact(words.len());
        // Keep the same interned decimal keys across repeated bulk
        // initializations. Grow only to the largest observed scratch array.
        thread_local! {static KEYS:std::cell::RefCell<Vec<std::rc::Rc<str>>>=const{std::cell::RefCell::new(Vec::new())};}
        KEYS.with(|keys| {
            let mut keys = keys.borrow_mut();
            for k in keys.len()..words.len() {
                keys.push(index_key(k));
            }
            for (index, &word) in words.iter().enumerate() {
                if sparse && word == i32::MIN {
                    self.mirror_holes += 1;
                    self.mirror_flags &= !MIRROR_NO_HOLES;
                    buffers.elems.push(NO_SLOT);
                    buffers.mirror.push(f64::from_bits(MIRROR_HOLE));
                    continue;
                }
                let n = f64::from(word);
                buffers.elems.push(self.entries.len() as u32);
                buffers.mirror.push(n);
                self.entries
                    .push((keys[index].clone(), Property::plain(Value::Num(n))));
            }
        });
        true
    }

    /// Insert an absent canonical index directly into the classic dense map, including a bounded
    /// run of holes. The caller has already proved ordinary Array prototype semantics. This is
    /// the numeric-key counterpart of `insert`: it avoids parsing/comparing a decimal key we
    /// already know, while retaining the JIT-addressable entry/slot layout.
    pub(crate) fn try_define_dense_element(
        &mut self,
        n: u32,
        prop: Property,
    ) -> Result<(), Property> {
        if self.elems.packed_is_some() || self.has_far.get() || !self.elem_mode.get() {
            return Err(prop);
        }
        let n = n as usize;
        let old_len = self.elems.len();
        if n < old_len {
            if self.elems[n] != NO_SLOT {
                return Err(prop);
            }
        } else if n > old_len + 256 {
            return Err(prop);
        }
        self.note_structural();
        let slot = self.entries.len();
        let key = index_key(n);
        if let Some(index) = self.elems.index_mut() {
            index.insert(key.clone(), slot);
        }
        self.reserve_entry();
        self.entries.push((key, prop));
        if n < old_len {
            self.elems[n] = slot as u32;
            self.mirror_sync(n, slot, true);
        } else {
            let pads = n - old_len;
            while self.elems.len() < n {
                self.elems.push(NO_SLOT);
            }
            self.elems.push(slot as u32);
            self.mirror_grow(pads, slot);
        }
        Ok(())
    }

    pub(crate) fn append_element(&mut self, n: u32, prop: Property) -> bool {
        self.try_append_element(n, prop).is_ok()
    }

    /// Own data slots need no prototype lookup or getter call. Preserve the
    /// identity of referenced values but leave the backing store independent.
    pub(crate) fn dense_range(&self, start: usize, count: usize) -> Option<Vec<Value>> {
        if self.has_far.get() || !self.elem_mode.get() {
            return None;
        }
        let end = start.checked_add(count)?;
        if let Some(items) = self.elems.packed_ref() {
            let items = items.get(start..end)?;
            // Validate while copying so long packed tails are read only once.
            let mut values = Vec::with_capacity(count);
            for item in items {
                if item.is_hole() || item.accessor() {
                    return None;
                }
                values.push(item.value());
            }
            return Some(values);
        }
        // Numeric-first arrays use a dense slot map instead of packed storage.
        let slots = self.elems.elems.get(start..end)?;
        slots
            .iter()
            .map(|&slot| {
                let p = &self.entries.get(slot as usize)?.1;
                (!p.accessor() && !p.is_hole()).then(|| p.value())
            })
            .collect()
    }

    /// Shift only a complete run of own, default data properties. Moving whole
    /// descriptors is equivalent to setting their values only when their flags
    /// agree. Check every slot before any write so fallback sees the original
    /// array (including holes, inherited properties and partial-write errors).
    pub(crate) fn shift_packed(&mut self, len: usize) -> Option<Value> {
        if self.has_far.get() || !self.elem_mode.get() || len == 0 {
            return None;
        }
        let length = self.length_property()?;
        if length.accessor() || !length.writable() {
            return None;
        }
        if !self.elems.packed_is_some()
            && (self.proto_flag.get() || !self.pack_sequential(len, len))
        {
            return None;
        }
        let items = self.elems.packed_ref()?;
        if items.len() != len
            || items.iter().any(|p| {
                p.is_hole() || p.accessor() || !p.writable() || !p.enumerable() || !p.configurable()
            })
        {
            return None;
        }
        self.note_structural();
        self.elems.packed_slice_mut().unwrap().rotate_left(1);
        let first = self.elems.pop_packed().unwrap();
        let slot = self.slot_of("length").unwrap();
        self.entry_at_mut(slot)
            .unwrap()
            .1
            .set_value(Value::Num((len - 1) as f64));
        Some(first.into_value())
    }

    /// Dense tail pop: remove element `n` (the array's last) when it is also the last *entry*
    /// (the common stack discipline — elements are appended last) and the last dense slot, and
    /// no "far" canonical key exists. Everything is O(1) pops: no entry shift, no re-index, no
    /// shape change (`elem_mode` maps keep their shape — element keys aren't part of it).
    /// `Some(value)` = removed; `None` = gates failed, nothing changed, caller goes generic.
    pub(crate) fn pop_last_element(&mut self, n: u32) -> Option<Value> {
        if self.has_far.get() || !self.elem_mode.get() {
            return None;
        }
        if let Some(packed) = self.elems.packed_ref() {
            if n as usize + 1 != packed.len() {
                return None;
            }
            let p = packed.last()?;
            if p.is_hole() || p.accessor() || !p.configurable() {
                return None;
            }
            self.note_structural();
            return self.elems.pop_packed().map(Property::into_value);
        }
        if n as usize + 1 != self.elems.len() {
            return None;
        }
        let slot = self.elems[n as usize];
        if slot == NO_SLOT || slot as usize + 1 != self.entries.len() {
            return None;
        }
        let p = &self.entries[slot as usize].1;
        if p.accessor() || !p.configurable() {
            return None;
        }
        self.note_structural();
        let (_, p) = self.entries.pop().unwrap();
        self.elems.pop();
        if let Some(index) = self.elems.index_mut() {
            index.remove(&index_key(n as usize));
        }
        if self.mirror_flags & MIRROR_OK != 0 {
            debug_assert_eq!(self.elems.mirror_len(), self.elems.len() + 1);
            let m = self.elems.mirror_pop();
            if m.map(f64::to_bits) == Some(MIRROR_HOLE) {
                // (Unreachable while the slot was live, but keep the accounting exact.)
                self.mirror_holes -= 1;
                if self.mirror_holes == 0 {
                    self.mirror_flags |= MIRROR_NO_HOLES;
                }
            }
        }
        Some(p.into_value())
    }

    /// Append the next dense element while building a fresh array in order. Named metadata
    /// such as `length` may precede the elements: the dense frontier supplies the index key,
    /// while the entry position supplies its storage slot. Only valid during construction,
    /// with consecutive elements and no holes or far indices.
    pub(crate) fn push_dense(&mut self, prop: Property) {
        if let Some(packed) = self.elems.packed_mut() {
            packed.push(prop);
            return;
        }
        let slot = self.entries.len();
        let key = index_key(self.elems.len());
        if let Some(index) = self.elems.index_mut() {
            index.insert(key.clone(), slot);
        }
        self.reserve_entry();
        self.entries.push((key, prop));
        self.elems.push(slot as u32);
        self.mirror_grow(0, slot);
    }
}

#[cfg(lumen_jit)]
impl Props {
    pub(crate) fn record_factory(&self) -> Option<&crate::bytecode::map_literal::Records> {
        match self.elems.column.as_ref()?.factory.as_ref()? {
            super::storage::Factory::Records(r) => Some(r),
            _ => None,
        }
    }

    /// Once any row has been exposed, its fields may have changed.
    pub(crate) fn record_column<'a, 'k>(
        &'a self,
        len: usize,
        path: impl Iterator<Item = &'k str>,
    ) -> Option<&'a [f64]> {
        let column = self.elems.column.as_ref()?;
        if column.properties.get().is_some() {
            return None;
        }
        self.record_factory()?.column(&column.data, len, path)
    }

    pub(crate) fn arrow_factory(&self) -> Option<&crate::bytecode::closure_loop::Factory> {
        match self.elems.column.as_ref()?.factory.as_ref()? {
            super::storage::Factory::Arrows(f) => Some(f),
            _ => None,
        }
    }

    pub(crate) fn objects_pending(&self) -> bool {
        self.elems
            .column
            .as_ref()
            .is_some_and(|c| c.factory.is_some() && c.properties.get().is_none())
    }

    /// Only replace a complete set of ordinary own data slots. Length,
    /// descriptors and named properties must remain unchanged.
    pub(crate) fn can_replace_arrows(&self, len: usize) -> bool {
        if self.proto_flag.get()
            || self.has_far.get()
            || !self.elem_mode.get()
            || self.elems.len() != 0
            || self.entries.len() != 1
            || !matches!(self.length_property().map(Property::value),Some(Value::Num(n)) if n==len as f64)
        {
            return false;
        }
        if let Some(c) = &self.elems.column {
            return matches!(c.factory, Some(super::storage::Factory::Arrows(_)))
                && c.data.len() == len;
        }
        self.elems.packed_ref().is_some_and(|p| {
            p.len() == len
                && p.iter().all(|v| {
                    !v.is_hole()
                        && !v.accessor()
                        && v.writable()
                        && v.configurable()
                        && v.enumerable()
                })
        })
    }

    pub(crate) fn replace_arrows(
        &mut self,
        len: usize,
        factory: crate::bytecode::closure_loop::Factory,
    ) -> &mut [f64] {
        use super::storage::Column;
        use std::sync::Arc;
        let factory = super::storage::Factory::Arrows(factory);
        self.mirror_invalidate();
        let dense = self.elems.buffers_mut();
        if let Some(c) = dense.column.as_mut() {
            c.properties.take();
            c.factory = Some(factory);
        } else {
            dense.inline_packed = Default::default();
            dense.packed = None;
            dense.column = Some(Box::new(Column {
                data: Arc::new(vec![0.; len]),
                width: 1,
                offset: 0,
                properties: Default::default(),
                factory: Some(factory),
            }));
        }
        Arc::make_mut(&mut dense.column.as_mut().unwrap().data).as_mut_slice()
    }
}

#[cfg(test)]
mod tests {
    use crate::{value::Value, Engine};

    #[test]
    fn numeric_array_construction_keeps_dense_lookup_and_mirror_without_hash_index() {
        let engine = Engine::new();
        for len in [33, 128, 4096] {
            let Value::Obj(array) = engine
                .interp
                .make_array((0..len).map(|n| Value::Num(n as f64)).collect())
            else {
                panic!("array object expected");
            };
            let array = array.borrow();
            let props = &array.props;
            assert!(props.elems.index.get().is_none());
            assert!(
                matches!(props.length_property().unwrap().value(), Value::Num(n) if n == len as f64)
            );
            for n in 0..len {
                assert!(
                    matches!(props.get_index(n).unwrap().value(), Value::Num(v) if v == n as f64)
                );
                assert_eq!(props.mirror_get(n), Some(n as f64));
            }
            assert!(props.elems.index.get().is_none());
        }
    }
}
