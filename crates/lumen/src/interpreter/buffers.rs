//! ArrayBuffer storage and the x64 integer-view probes. Keep invalidation at
//! the storage boundary so a new detach or resize caller cannot bypass it.
use crate::fasthash::FastMap;

#[cfg(target_arch = "x86_64")]
#[derive(Default, Clone, Copy)]
#[repr(C)]
pub(crate) struct IntegerView {
    pub object: usize,
    pub data: usize,
    pub len: usize,
    buffer: usize,
    pub width: u8,
    pub signed: bool,
    pub clamped: bool,
}

#[derive(Default)]
pub(crate) struct Buffers {
    bytes: FastMap<usize, Vec<u8>>,
    #[cfg(target_arch = "x86_64")]
    pub(super) views: [IntegerView; 2],
}

impl std::ops::Deref for Buffers {
    type Target = FastMap<usize, Vec<u8>>;

    fn deref(&self) -> &Self::Target {
        &self.bytes
    }
}

impl Buffers {
    // No DerefMut. A mutable Vec borrow can resize or replace the store.
    #[inline]
    fn invalidate(&mut self, _buffer: usize) {
        #[cfg(target_arch = "x86_64")]
        for view in &mut self.views {
            if view.buffer == _buffer {
                view.object = 0;
            }
        }
    }

    pub(crate) fn get_mut(&mut self, buffer: &usize) -> Option<&mut Vec<u8>> {
        self.invalidate(*buffer);
        self.bytes.get_mut(buffer)
    }

    pub(crate) fn insert(&mut self, buffer: usize, bytes: Vec<u8>) {
        self.invalidate(buffer);
        self.bytes.insert(buffer, bytes);
    }

    pub(crate) fn remove(&mut self, buffer: &usize) -> Option<Vec<u8>> {
        self.invalidate(*buffer);
        self.bytes.remove(buffer)
    }

    pub(crate) fn forget_views(&mut self) {
        #[cfg(target_arch = "x86_64")]
        for view in &mut self.views {
            view.object = 0;
        }
    }
}

#[cfg(target_arch = "x86_64")]
impl super::Interp {
    // The GC pins both side-table keys. A sweep or a constructor moving
    // internal slots forgets the receiver before its address can be reused.
    pub(super) fn remember_integer_view(
        &mut self,
        object: &crate::value::Gc,
        info: &crate::value::TaInfo,
    ) {
        use crate::value::TaKind::*;
        let signed = match info.kind {
            U8 | U16 | U32 | U8Clamped => false,
            I8 | I16 | I32 => true,
            _ => return,
        };
        if self.shared_buffers.contains_key(&info.buffer)
            || self.immutable_buffers.contains(&info.buffer)
            || self.jit_latin1_units.is_none()
        {
            return;
        }
        let Some(bytes) = self.array_buffers.bytes.get_mut(&info.buffer) else {
            return;
        };
        let Some(len) = Self::view_length(info, bytes.len()) else {
            return;
        };
        // Two recent views share the same read and write permissions.
        // Keep both hot when alternating between source and destination.
        self.array_buffers.views[1] = self.array_buffers.views[0];
        self.array_buffers.views[0] = IntegerView {
            object: object.as_ptr() as usize,
            data: bytes.as_mut_ptr().wrapping_add(info.offset) as usize,
            len,
            buffer: info.buffer,
            width: info.kind.elsize() as u8,
            signed,
            clamped: matches!(info.kind, U8Clamped),
        };
    }
}
