//! The buffer map owns all addresses used by the x64 integer-indexed leaf.
//! A mutable map borrow can resize, replace or detach a buffer and therefore
//! evicts every view before the borrow escapes. GC and subclass slot moves
//! also remove the old object's buffer entry (even when it was a view).
use crate::fasthash::FastMap;
use crate::value::TaInfo;
use std::ops::{Deref, DerefMut};

type Map = FastMap<usize, Vec<u8>>;

#[cfg(target_arch = "x86_64")]
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct View {
    pub receiver: usize,
    pub data: *mut u8,
    pub len: usize,
    pub kind: u8,
}

#[cfg(target_arch = "x86_64")]
pub(crate) const VIEW_COUNT: usize = 64;

pub(crate) struct Buffers {
    map: Map,
    #[cfg(target_arch = "x86_64")]
    pub(crate) views: Box<[View; VIEW_COUNT * 2]>,
    #[cfg(target_arch = "x86_64")]
    populated: bool,
}

impl Default for Buffers {
    fn default() -> Self {
        Self {
            map: Map::default(),
            #[cfg(target_arch = "x86_64")]
            views: Box::new([View::default(); VIEW_COUNT * 2]),
            #[cfg(target_arch = "x86_64")]
            populated: false,
        }
    }
}

impl Deref for Buffers {
    type Target = Map;
    fn deref(&self) -> &Map {
        &self.map
    }
}

impl DerefMut for Buffers {
    fn deref_mut(&mut self) -> &mut Map {
        #[cfg(target_arch = "x86_64")]
        if self.populated {
            self.views.fill(View::default());
            self.populated = false;
        }
        &mut self.map
    }
}

impl Buffers {
    // Only called for non-shared, mutable Number views after checking their
    // side-table identity. Never publish a pointer to an out-of-bounds view.
    #[cfg(target_arch = "x86_64")]
    pub(super) fn remember(&mut self, receiver: usize, info: TaInfo) {
        let Some(buf) = self.map.get_mut(&info.buffer) else {
            return;
        };
        let Some(bytes) = buf.len().checked_sub(info.offset) else {
            return;
        };
        let available = bytes / info.kind.elsize();
        if !info.track && info.len > available {
            return;
        }
        let index = ((receiver >> 4) ^ (receiver >> 12)) & (VIEW_COUNT - 1);
        let index = index * 2;
        if self.views[index].receiver != receiver {
            self.views[index + 1] = self.views[index];
        }
        self.views[index] = View {
            receiver,
            data: buf.as_mut_ptr().wrapping_add(info.offset),
            len: if info.track { available } else { info.len },
            kind: info.kind as u8,
        };
        self.populated = true;
    }

    // A checked overwrite never changes the allocation. As with the generated
    // leaf, write through Vec::as_mut_ptr without creating an exclusive slice
    // that could invalidate pointers cached for overlapping views.
    pub(super) fn overwrite(&mut self, info: &TaInfo, index: usize, value: f64) {
        let Some(buf) = self.map.get_mut(&info.buffer) else {
            return;
        };
        let Some(range) = super::element_access::element_range(info, index, buf.len()) else {
            return;
        };
        let mut bytes = [0; 8];
        let len = info.kind.write_into(value, &mut bytes);
        assert_eq!(len, range.len());
        // SAFETY: element_range checked the live length, the source is separate
        // scratch storage and this unshared allocation cannot change during the copy.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf.as_mut_ptr().add(range.start), len);
        }
    }
}
