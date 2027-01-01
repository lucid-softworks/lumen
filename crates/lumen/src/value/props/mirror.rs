//! Numeric mirror synchronization and indexed value updates.
use super::{
    f64_exact_i32, Props, MIRROR_ALL_I32, MIRROR_HOLE, MIRROR_NO_HOLES, MIRROR_OK, NO_SLOT,
};
use crate::value::{canonical_index, Value};

impl Props {
    /// Drop the element mirror (a foreign mutable escape or an unmirrorable element).
    #[inline]
    pub(crate) fn mirror_invalidate(&mut self) {
        if self.mirror_flags & MIRROR_OK != 0 {
            self.mirror_flags = 0;
            self.elems.mirror_clear();
        }
    }

    /// Re-mirror element `n` from `entries[slot]` (both already linked via `elems`).
    /// `filled_hole` = position `n` had no element before this (structural — a *data* value
    /// that happens to equal the hole sentinel must not confuse the accounting).
    pub(super) fn mirror_sync(&mut self, n: usize, slot: usize, filled_hole: bool) {
        if self.mirror_flags & MIRROR_OK == 0 {
            return;
        }
        if self.elems.mirror_len() != self.elems.len() {
            // Lockstep was broken by a path this code doesn't know — fail safe.
            self.mirror_invalidate();
            return;
        }
        let p = &self.entries[slot].1;
        match p.value() {
            Value::Num(f) if !p.accessor() && p.writable() && f.to_bits() != MIRROR_HOLE => {
                if !f64_exact_i32(f) {
                    self.mirror_flags &= !MIRROR_ALL_I32;
                }
                if filled_hole {
                    self.mirror_holes -= 1;
                    if self.mirror_holes == 0 {
                        self.mirror_flags |= MIRROR_NO_HOLES;
                    }
                }
                *self.elems.mirror_get_mut(n).unwrap() = f;
            }
            _ => self.mirror_invalidate(),
        }
    }

    /// Grow the mirror alongside `elems` with `pads` holes plus one freshly-linked element.
    pub(super) fn mirror_grow(&mut self, pads: usize, slot: usize) {
        if self.mirror_flags & MIRROR_OK == 0 {
            return;
        }
        // Decode once and append the actual value. Check lockstep before
        // growing, including on paths that inserted a run of absent slots.
        let p = &self.entries[slot].1;
        let value = match p.value() {
            Value::Num(f)
                if !p.accessor()
                    && p.writable()
                    && f.to_bits() != MIRROR_HOLE
                    && self.elems.mirror_len() + pads + 1 == self.elems.len() =>
            {
                f
            }
            _ => return self.mirror_invalidate(),
        };
        if !f64_exact_i32(value) {
            self.mirror_flags &= !MIRROR_ALL_I32;
        }
        if pads > 0 {
            self.mirror_flags &= !MIRROR_NO_HOLES;
            self.mirror_holes += pads as u32;
            self.elems
                .mirror_extend(std::iter::repeat_n(f64::from_bits(MIRROR_HOLE), pads));
        }
        self.elems.mirror_push(value);
    }

    /// Every mirrored entry in this view is an own numeric data property.
    pub(crate) fn dense_numbers(&self) -> Option<&[f64]> {
        let mask = MIRROR_OK | MIRROR_NO_HOLES;
        (self.mirror_flags & mask == mask).then_some(&self.elems.mirror)
    }

    /// One-load dense element read: `Some(f)` is the element's Num value; `None` means the
    /// mirror can't answer (off, out of range, or a hole) — fall back to the classic path,
    /// which is always correct.
    #[inline]
    pub(crate) fn mirror_get(&self, n: u32) -> Option<f64> {
        if self.mirror_flags & MIRROR_OK == 0 {
            return None;
        }
        let f = *self.elems.mirror_get(n as usize)?;
        if f.to_bits() == MIRROR_HOLE {
            return None;
        }
        Some(f)
    }

    /// Overwrite dense element `n`'s value keeping the mirror coherent. `Err` hands the value
    /// back: no such element, or it isn't a plain writable data property — the caller runs the
    /// generic path.
    #[inline]
    pub(crate) fn set_index_value(&mut self, n: u32, v: Value) -> Result<(), Value> {
        if let Some(packed) = self.elems.packed_slice_mut() {
            let Some(p) = packed.get_mut(n as usize) else {
                return Err(v);
            };
            if p.is_hole() || p.accessor() || !p.writable() {
                return Err(v);
            }
            p.set_value(v);
            return Ok(());
        }
        let Some(&slot) = self.elems.get(n as usize) else {
            return Err(v);
        };
        if slot == NO_SLOT {
            return Err(v);
        }
        let p = &mut self.entries[slot as usize].1;
        if p.accessor() || !p.writable() {
            return Err(v);
        }
        if self.mirror_flags & MIRROR_OK != 0 {
            match &v {
                Value::Num(f) if f.to_bits() != MIRROR_HOLE => {
                    if !f64_exact_i32(*f) {
                        self.mirror_flags &= !MIRROR_ALL_I32;
                    }
                    // Lockstep holds whenever the flag does; guard anyway.
                    match self.elems.mirror_get_mut(n as usize) {
                        Some(m) => *m = *f,
                        None => self.mirror_invalidate(),
                    }
                }
                _ => self.mirror_invalidate(),
            }
        }
        let p = &mut self.entries[slot as usize].1;
        p.set_value(v);
        Ok(())
    }

    /// Record a fresh entry at `slot` in the dense map when its key is a canonical index at (or
    /// within a small pad of) the dense frontier. Far-past-the-frontier keys stay map-only.
    pub(super) fn note_inserted(&mut self, slot: usize) {
        if slot >= NO_SLOT as usize {
            return;
        }
        let key = &self.entries[slot].0;
        if !key.as_bytes().first().is_some_and(|b| b.is_ascii_digit()) {
            return;
        }
        if let Some(n) = canonical_index(key) {
            let n = n as usize;
            if n < self.elems.len() {
                let filled_hole = self.elems[n] == NO_SLOT;
                self.elems[n] = slot as u32;
                self.mirror_sync(n, slot, filled_hole);
            } else if n <= self.elems.len() + 256 {
                // The pad tolerates *descending* first-fills (`while (--i >= 0) a[i] = 0`,
                // `r[i+n] = x[i]` from the top — bignum/matrix code does this constantly): the
                // first write lands well past the frontier, and a too-small pad would leave the
                // whole upper range map-only for the array's lifetime, killing every dense fast
                // path. 256 covers real dense workloads; a truly sparse `a[1e6]` still stays
                // map-only at ≤1KB of hole slots per object.
                let pads = n - self.elems.len();
                while self.elems.len() < n {
                    self.elems.push(NO_SLOT);
                }
                self.elems.push(slot as u32);
                self.mirror_grow(pads, slot);
            } else {
                self.has_far.set(true);
            }
        }
    }
}

#[cfg(all(
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
impl Props {
    /// Borrow the complete hole-free mirror while the owning array is borrowed.
    pub(crate) fn int_slice(&self) -> Option<&[f64]> {
        let mask = MIRROR_OK | MIRROR_NO_HOLES | MIRROR_ALL_I32;
        (self.mirror_flags & mask == mask).then_some(&self.elems.mirror)
    }

    /// Arrays grown from an empty literal can have ordinary indexed
    /// entries but no mirror. Adopt a complete, validated kernel input.
    /// Never enable a mirror for packed storage, holes, non-writable
    /// descriptors or a prefix of a larger slot table.
    #[cfg(lumen_jit)]
    pub(crate) fn promote_numeric_input(&mut self, values: &mut Vec<f64>) -> bool {
        if values.is_empty()
            || self.mirror_flags & MIRROR_OK != 0
            || self.has_far.get()
            || !self.elem_mode.get()
            || self.proto_flag.get()
            || self.elems.packed_is_some()
            || self.elems.len() != values.len()
            || !self.all_indexed_data(values.len(), |i, p| {
                let bits = values[i].to_bits();
                p.writable()
                    && bits != MIRROR_HOLE
                    && p.packed_bits() == bits
                    && bits & (u64::MAX >> 1) < crate::value::PACK_UNDEFINED
            })
        {
            return false;
        }
        let ints = values.iter().all(|&x| f64_exact_i32(x));
        self.elems.buffers_mut().mirror = std::mem::take(values);
        self.mirror_holes = 0;
        self.mirror_flags = MIRROR_OK | MIRROR_NO_HOLES;
        if ints {
            self.mirror_flags |= MIRROR_ALL_I32;
        }
        true
    }

    /// A read-only numeric prefix for synchronous kernels. Unlike a mutable
    /// range this does not detach shared literals or change integer flags.
    pub(crate) fn numeric_prefix(&self, len: usize) -> Option<&[f64]> {
        let mask = MIRROR_OK | MIRROR_NO_HOLES;
        if self.mirror_flags & mask != mask || len > self.elems.len() {
            return None;
        }
        self.elems.mirror.get(..len)
    }

    /// The caller must guard every load from this table. Missing
    /// elements have a nonnumeric NaN payload in the mirror.
    pub(crate) fn jit_lookup_range(&mut self, len: usize) -> Option<&[f64]> {
        if self.mirror_flags & MIRROR_OK == 0 || len == 0 || len > self.elems.mirror_len() {
            return None;
        }
        Some(&self.elems.buffers_mut().mirror[..len])
    }

    /// Borrow a dense interval until the next call or structural mutation.
    /// The generated kernel must update both the mirror and the authoritative
    /// entry for each store. A declined guard may conservatively clear ALL_I32.
    pub(crate) fn jit_numeric_range(
        &mut self,
        start: usize,
        end: usize,
        write: bool,
    ) -> Option<[*mut u8; 3]> {
        let required = MIRROR_OK | MIRROR_NO_HOLES;
        if self.mirror_flags & required != required
            || end > self.elems.mirror_len()
            || end > self.elems.len()
            || start >= end
        {
            return None;
        }
        if write {
            self.mirror_flags &= !MIRROR_ALL_I32;
        }
        let dense = self.elems.buffers_mut();
        Some([
            dense.mirror.as_mut_ptr().wrapping_add(start).cast(),
            dense.elems.as_mut_ptr().wrapping_add(start).cast(),
            self.entries.as_mut_ptr().cast(),
        ])
    }
}

#[test]
fn overwrite_keeps_small_arrays_inline_and_detaches_literals() {
    let template = Props::packed_array_from_values([Value::Num(1.0), Value::Num(2.0)].into_iter());
    let mut left = template.instantiate_array_literal();
    let right = template.instantiate_array_literal();
    assert!(left.set_index_value(1, Value::Num(9.0)).is_ok());
    assert!(left.elems.packed.is_none());
    assert!(matches!(
        left.get_index(1).unwrap().value(),
        Value::Num(9.0)
    ));
    assert!(matches!(
        right.get_index(1).unwrap().value(),
        Value::Num(2.0)
    ));
}

#[cfg(all(test, lumen_jit))]
#[test]
fn promoted_mirror_observes_writes_and_rejects_stale_input() {
    let mut p = Props::dense_numeric_array(vec![Value::Num(2.0), Value::Num(4.0)]);
    p.mirror_invalidate();
    let mut values = vec![2.0, 4.0];
    assert!(p.set_index_value(0, Value::Num(8.0)).is_ok());
    assert!(!p.promote_numeric_input(&mut values));
    values[0] = 8.0;
    let ptr = values.as_ptr();
    assert!(p.promote_numeric_input(&mut values));
    assert_eq!(p.numeric_prefix(2).unwrap().as_ptr(), ptr);
    assert!(p.set_index_value(1, Value::Num(-0.0)).is_ok());
    assert_eq!(p.mirror_get(1).unwrap().to_bits(), (-0.0f64).to_bits());
    assert!(p.int_slice().is_none());
    assert!(p.set_index_value(0, Value::Null).is_ok());
    assert!(p.numeric_prefix(2).is_none());
}
