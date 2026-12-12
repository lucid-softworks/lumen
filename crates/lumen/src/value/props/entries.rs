//! Keep small named maps in the owning object. The length precedes a
//! tagged storage union so inline entries survive arbitrary moves. Native
//! readers check the tag before following the vector or borrowing the
//! inline slice. Only the first `len` inline slots are initialized.
use super::{Property, Rc};
use std::{
    mem::MaybeUninit,
    ops::{Deref, DerefMut},
    ptr, slice,
};

type Entry = (Rc<str>, Property);
const N: usize = 2;

#[repr(C, u8)]
enum Storage {
    Inline([MaybeUninit<Entry>; N]),
    Heap(Vec<Entry>),
}

#[repr(C)]
pub(in crate::value) struct Entries {
    len: usize,
    storage: Storage,
}

const _: () = {
    assert!(std::mem::offset_of!(Entries, len) == 0);
    assert!(std::mem::offset_of!(Entries, storage) == 8);
    assert!(std::mem::align_of::<Vec<Entry>>() == 8);
    assert!(std::mem::align_of::<Entry>() == 8);
};

impl Entries {
    pub(super) fn with_capacity(n: usize) -> Self {
        let storage = if n <= N {
            Storage::Inline([const { MaybeUninit::uninit() }; N])
        } else {
            Storage::Heap(Vec::with_capacity(n))
        };
        Self { len: 0, storage }
    }

    #[inline]
    pub(super) fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub(super) fn capacity(&self) -> usize {
        match &self.storage {
            Storage::Inline(_) => N,
            Storage::Heap(v) => v.capacity(),
        }
    }

    // Constructors usually fill a pre-sized map. Keep the common
    // append to a single storage dispatch and one bounds check.
    #[inline(always)]
    pub(super) fn push(&mut self, item: Entry) {
        match &mut self.storage {
            Storage::Inline(a) if self.len < N => {
                a[self.len].write(item);
            }
            Storage::Heap(v) => v.push(item),
            _ => return self.grow_and_push(item),
        }
        self.len += 1;
    }

    #[cold]
    fn grow_and_push(&mut self, item: Entry) {
        self.spill(2 * N);
        let Storage::Heap(v) = &mut self.storage else {
            unreachable!()
        };
        v.push(item);
        self.len += 1;
    }

    pub(super) fn pop(&mut self) -> Option<Entry> {
        if self.len == 0 {
            return None;
        }
        self.len -= 1;
        match &mut self.storage {
            Storage::Inline(a) => Some(unsafe { a[self.len].assume_init_read() }),
            Storage::Heap(v) => v.pop(),
        }
    }

    pub(super) fn reserve_exact(&mut self, extra: usize) {
        if let Storage::Heap(v) = &mut self.storage {
            v.reserve_exact(extra);
            return;
        }
        let capacity = self
            .len
            .checked_add(extra)
            .expect("entry capacity overflow");
        if capacity > N {
            self.spill(capacity);
        }
    }

    #[cold]
    fn spill(&mut self, capacity: usize) {
        let mut v = Vec::with_capacity(capacity);
        // No operation after the move can panic. MaybeUninit does
        // not drop the transferred entries on replacing Storage.
        unsafe {
            ptr::copy_nonoverlapping(self.as_ptr(), v.as_mut_ptr(), self.len);
            v.set_len(self.len);
        }
        self.storage = Storage::Heap(v);
    }

    pub(super) fn clear(&mut self) {
        while let Some(item) = self.pop() {
            drop(item);
        }
    }

    pub(super) fn remove(&mut self, index: usize) -> Entry {
        assert!(index < self.len);
        let removed = match &mut self.storage {
            Storage::Heap(v) => v.remove(index),
            Storage::Inline(a) => {
                let old = unsafe { a[index].assume_init_read() };
                a[index..self.len].rotate_left(1);
                old
            }
        };
        self.len -= 1;
        removed
    }

    pub(super) fn retain(&mut self, mut keep: impl FnMut(&Entry) -> bool) {
        if let Storage::Heap(v) = &mut self.storage {
            // Publish a conservative length even during unwinding.
            self.len = 0;
            v.retain(keep);
            self.len = v.len();
        } else {
            let mut i = 0;
            while i < self.len {
                if keep(&self[i]) {
                    i += 1;
                } else {
                    self.remove(i);
                }
            }
        }
    }
}

impl Clone for Entries {
    fn clone(&self) -> Self {
        let mut copy = Self::with_capacity(self.len());
        for item in self.iter() {
            copy.push(item.clone());
        }
        copy
    }
}

impl Deref for Entries {
    type Target = [Entry];
    #[inline]
    fn deref(&self) -> &Self::Target {
        match &self.storage {
            Storage::Inline(a) => unsafe { slice::from_raw_parts(a.as_ptr().cast(), self.len) },
            Storage::Heap(v) => v,
        }
    }
}
impl DerefMut for Entries {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        match &mut self.storage {
            Storage::Inline(a) => unsafe {
                slice::from_raw_parts_mut(a.as_mut_ptr().cast(), self.len)
            },
            Storage::Heap(v) => v,
        }
    }
}

impl Drop for Entries {
    fn drop(&mut self) {
        if let Storage::Inline(a) = &mut self.storage {
            unsafe {
                ptr::drop_in_place(ptr::slice_from_raw_parts_mut(
                    a.as_mut_ptr().cast::<Entry>(),
                    self.len,
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Value;

    #[test]
    fn moves_clones_spills_and_removals_balance_ownership() {
        let name: Rc<str> = Rc::from("key");
        let item = || (name.clone(), Property::plain(Value::Num(1.0)));
        let mut map = Entries::with_capacity(0);
        map.push(item());
        map.push(item());
        assert!(matches!(map.storage, Storage::Inline(_)));
        let mut copy = map.clone();
        assert_eq!(Rc::strong_count(&name), 5);
        map.remove(0);
        map.push(item());
        map.push(item());
        assert!(matches!(map.storage, Storage::Heap(_)));
        map.pop();
        assert_eq!(map.len(), 2);
        copy.retain(|_| false);
        assert_eq!(Rc::strong_count(&name), 3);
        copy.push(item());
        map.clear();
        assert_eq!(Rc::strong_count(&name), 2);
        drop(copy);
        assert_eq!(Rc::strong_count(&name), 1);
    }

    #[test]
    fn storage_displacements_match_machine_code() {
        for n in [0, N, N + 1, 32] {
            let map = Entries::with_capacity(n);
            let tag = std::ptr::addr_of!(map.storage).cast::<u8>();
            let payload = match &map.storage {
                Storage::Inline(a) => std::ptr::from_ref(a).cast::<u8>(),
                Storage::Heap(v) => std::ptr::from_ref(v).cast::<u8>(),
            };
            assert_eq!(tag.wrapping_add(8), payload);
            assert_eq!(unsafe { *tag }, u8::from(n > N));
        }
    }
}
