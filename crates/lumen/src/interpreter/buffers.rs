//! The x64 element probes borrow backing addresses between calls. Keep their
//! invalidation at the storage boundary, including for host detachment, GC,
//! transfer, resizing and mutable slices handed to other builtins.
use crate::fasthash::FastMap;
use std::ops::{Deref, DerefMut};

#[derive(Default)]
pub(crate) struct ArrayBuffers {
    bytes: FastMap<usize, Vec<u8>>,
    #[cfg(target_arch = "x86_64")]
    pub(crate) views: Option<Box<[View; VIEW_COUNT]>>,
    #[cfg(target_arch = "x86_64")]
    pub(crate) epoch: u32,
}

impl Deref for ArrayBuffers {
    type Target = FastMap<usize, Vec<u8>>;

    fn deref(&self) -> &Self::Target {
        &self.bytes
    }
}

impl DerefMut for ArrayBuffers {
    fn deref_mut(&mut self) -> &mut Self::Target {
        #[cfg(target_arch = "x86_64")]
        {
            self.epoch = self.epoch.wrapping_add(1);
            if self.epoch == 0 {
                self.views = None;
            }
        }
        &mut self.bytes
    }
}

#[cfg(target_arch = "x86_64")]
pub(crate) const VIEW_COUNT: usize = 256;

#[cfg(target_arch = "x86_64")]
#[derive(Default, Clone, Copy)]
#[repr(C)]
pub(crate) struct View {
    pub(crate) object: usize,
    pub(crate) data: usize,
    pub(crate) len: usize,
    pub(crate) kind: u32,
    pub(crate) epoch: u32,
}

#[cfg(target_arch = "x86_64")]
impl super::Interp {
    /// Called on an element miss. The view and its buffer are GC-pinned.
    /// Evicting either pin mutates array_buffers, as does moving native slots
    /// onto a subclass instance. No generated probe calls JS between checking
    /// the identity, epoch and bounds and using the address.
    pub(super) fn remember_view(&mut self, object: &crate::value::Gc, info: crate::value::TaInfo) {
        use crate::value::TaKind::*;
        if self.tier != crate::bytecode::Tier::Jit
            || !matches!(info.kind, I8 | U8 | I16 | U16 | I32 | U32 | F32 | F64)
            || self.shared_buffers.contains_key(&info.buffer)
            || self.immutable_buffers.contains(&info.buffer)
        {
            return;
        }
        let Some(len) = self.ta_len(&info).filter(|&len| len > 0) else {
            return;
        };
        let buffers = &mut self.array_buffers;
        // Taking the pointer does not change the allocation or create a slice.
        let buf = buffers.bytes.get_mut(&info.buffer).unwrap();
        let object = object.as_ptr() as usize;
        let entry = View {
            object,
            data: buf.as_mut_ptr().wrapping_add(info.offset) as usize,
            len,
            kind: info.kind as u32,
            epoch: buffers.epoch,
        };
        let views = buffers
            .views
            .get_or_insert_with(|| Box::new([View::default(); VIEW_COUNT]));
        views[(object >> 5) & (VIEW_COUNT - 1)] = entry;
    }
}

impl ArrayBuffers {
    /// An in-place element write changes neither the allocation nor any
    /// view's bounds. Going through DerefMut here would evict all *other*
    /// views on every miss, even when writing two disjoint arrays in turn.
    pub(super) fn write_bytes(&mut self, id: usize, start: usize, bytes: &[u8]) {
        let Some(buf) = self.bytes.get_mut(&id) else {
            return;
        };
        if start <= buf.len() && bytes.len() <= buf.len() - start {
            // SAFETY: The source is independent of this exclusively borrowed
            // table and the destination range was checked above. Use the Vec
            // pointer API so we don't materialize a mutable slice that would
            // invalidate pointers held by other views of the same storage.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    buf.as_mut_ptr().add(start),
                    bytes.len(),
                );
            }
        }
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    #[test]
    fn view_cache_expires_on_gc_and_epoch_wrap() {
        let mut engine = Engine::new();
        engine.set_tier(Tier::Jit);
        engine.set_tier_threshold(0);
        let result = engine
            .eval(
                "var a=new Int32Array(16); function put(v){v[0]=42;return v[0]} put(a)",
                false,
            )
            .unwrap();
        assert!(matches!(result, Completion::Value(v) if v == "42"));
        let buffers = &engine.interp.array_buffers;
        let epoch = buffers.epoch;
        assert!(buffers
            .views
            .as_ref()
            .unwrap()
            .iter()
            .any(|v| v.object != 0 && v.epoch == epoch));
        engine.eval("a=null", false).unwrap();
        engine.interp.gc_collect();
        let buffers = &mut engine.interp.array_buffers;
        assert_ne!(buffers.epoch, epoch);
        buffers.epoch = u32::MAX;
        buffers.clear();
        assert!(buffers.views.is_none());
    }
}
