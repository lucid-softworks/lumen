//! Keep native view lifetimes tied to the buffer registry. Ordinary byte writes
//! can only borrow a slice. Any operation that can relocate or drop storage
//! invalidates the x64 lookup table before changing it.
use crate::{fasthash::FastMap, value::TaInfo};

/// A length-constructed view owns its fresh fixed buffer until the
/// buffer is exposed. Keep its object and original realm prototype
/// from construction, so the key in every copy of TaInfo stays stable.
pub(crate) enum Backing {
    Private(crate::value::Gc),
    Published(crate::value::Gc),
}

/// A view's metadata and buffer owner move and die together. Keeping
/// them in one allocation also makes subclass migration a single move.
#[derive(Default)]
pub(crate) struct Views {
    entries: FastMap<usize, (crate::value::TaInfo, Backing)>,
    recent_private: Option<usize>,
    // Non-owning hints. Recheck ownership after a bounded amount of I/O.
    pending_reads: std::collections::VecDeque<(usize, usize)>,
    pending_bytes: usize,
}

impl Views {
    pub(crate) fn get(&self, key: &usize) -> Option<&crate::value::TaInfo> {
        self.entries.get(key).map(|v| &v.0)
    }

    pub(crate) fn get_mut(&mut self, key: &usize) -> Option<&mut crate::value::TaInfo> {
        self.entries.get_mut(key).map(|v| &mut v.0)
    }

    pub(crate) fn backing(&self, key: &usize) -> Option<&Backing> {
        self.entries.get(key).map(|v| &v.1)
    }

    pub(crate) fn publish(&mut self, key: usize, owner: crate::value::Gc) {
        self.entries.get_mut(&key).unwrap().1 = Backing::Published(owner);
    }

    pub(crate) fn contains_key(&self, key: &usize) -> bool {
        self.entries.contains_key(key)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&usize, &crate::value::TaInfo)> {
        self.entries.iter().map(|(k, v)| (k, &v.0))
    }

    pub(crate) fn insert(&mut self, key: usize, view: (crate::value::TaInfo, Backing)) {
        self.entries.insert(key, view);
    }

    pub(crate) fn remove(&mut self, key: &usize) -> Option<(crate::value::TaInfo, Backing)> {
        if self.recent_private == Some(*key) {
            self.recent_private = None;
        }
        self.entries.remove(key)
    }
}

impl super::Interp {
    /// Check just the last length-constructed view. When its GC pin is the
    /// sole owner, a temporary can die here instead of growing three tables
    /// until the next cycle collection. Published buffers, subclass moves
    /// and any retained references stay on the normal collection path.
    pub(crate) fn track_private_view(&mut self, key: usize) {
        if let Some(old) = self.typed_arrays.recent_private.replace(key) {
            self.release_private_view(old);
        }
    }

    /// A stream often buffers several reads before the consumer runs. Give
    /// each host allocation one more chance to retire after that burst.
    /// Bound both the bookkeeping and the bytes between checks. Retained
    /// views stay on the regular GC path, with no repeated scans.
    pub(crate) fn track_host_buffer(&mut self, key: usize, bytes: usize) {
        const MAX_BYTES: usize = 4 * 1024 * 1024;
        const MAX_VIEWS: usize = 256;
        if bytes == 0 {
            return;
        }
        let views = &mut self.typed_arrays;
        views.pending_reads.push_back((key, bytes));
        views.pending_bytes += bytes;
        while self.typed_arrays.pending_reads.len() > MAX_VIEWS
            || self.typed_arrays.pending_bytes > MAX_BYTES
                && self.typed_arrays.pending_reads.len() > 1
        {
            let (old, size) = self.typed_arrays.pending_reads.pop_front().unwrap();
            self.typed_arrays.pending_bytes -= size;
            self.release_private_view(old);
        }
    }

    fn release_private_view(&mut self, old: usize) {
        use std::rc::Rc;
        // A hint may outlive the original allocation. Only the current
        // registry entry and its current owners determine eligibility.
        let Some(pin) = self.gc_pins.get(&old) else {
            return;
        };
        if Rc::strong_count(pin) != 1 || Rc::weak_count(pin) != 0 {
            return;
        }
        let Some(Backing::Private(buffer)) = self.typed_arrays.backing(&old) else {
            return;
        };
        // No other view can alias a private backing. Evict cached pointers
        // before either allocation can be reused, leaving other views hot.
        #[cfg(target_arch = "x86_64")]
        if let Some(views) = self.array_buffers.views.as_mut() {
            let start = view_index(old);
            for view in &mut views[start..start + 2] {
                if view.receiver == old {
                    *view = View::default();
                }
            }
        }
        self.array_buffers
            .storage
            .remove(&(Rc::as_ptr(buffer) as usize));
        self.typed_arrays.remove(&old);
        self.gc_pins.remove(&old);
    }
}

impl std::ops::Index<&usize> for Views {
    type Output = crate::value::TaInfo;
    fn index(&self, key: &usize) -> &Self::Output {
        &self.entries[key].0
    }
}

#[derive(Default)]
pub(crate) struct Buffers {
    storage: FastMap<usize, Vec<u8>>,
    // A live host allocation cannot be transferred or detached by script.
    host_owned: FastMap<usize, usize>,
    pub(crate) length_getter: std::rc::Weak<std::cell::RefCell<crate::value::Object>>,
    #[cfg(target_arch = "x86_64")]
    pub(crate) views: Option<Box<[View; SLOTS]>>,
}

impl std::ops::Deref for Buffers {
    type Target = FastMap<usize, Vec<u8>>;

    fn deref(&self) -> &Self::Target {
        &self.storage
    }
}

impl Buffers {
    pub(crate) fn get_mut(&mut self, key: &usize) -> Option<&mut [u8]> {
        self.invalidate();
        self.storage.get_mut(key).map(Vec::as_mut_slice)
    }

    pub(crate) fn insert(&mut self, key: usize, bytes: Vec<u8>) {
        // Growing the registry moves Vec headers but not their allocations.
        if self.storage.insert(key, bytes).is_some() {
            self.invalidate();
        }
    }

    pub(crate) fn remove(&mut self, key: &usize) -> Option<Vec<u8>> {
        self.host_owned.remove(key);
        self.take_storage(key)
    }

    pub(crate) fn is_host_owned(&self, key: usize) -> bool {
        self.host_owned.contains_key(&key)
    }

    pub(crate) fn mark_host_owned(&mut self, key: usize) {
        self.host_owned.insert(key, self.storage[&key].len());
    }

    pub(crate) fn restore_host(&mut self, key: usize, len: usize, replace: bool) -> bool {
        if self.storage.contains_key(&key) {
            return false;
        }
        if !replace && self.host_owned.get(&key) == Some(&len) {
            return true;
        }
        self.host_owned.remove(&key);
        false
    }

    pub(crate) fn take_storage(&mut self, key: &usize) -> Option<Vec<u8>> {
        let bytes = self.storage.remove(key)?;
        self.invalidate();
        Some(bytes)
    }

    // A checked overwrite never changes the allocation. As with the generated
    // leaf, write through Vec::as_mut_ptr without creating an exclusive slice
    // that could invalidate pointers cached for overlapping views.
    pub(super) fn overwrite(&mut self, info: &TaInfo, index: usize, value: f64) {
        let Some(buf) = self.storage.get_mut(&info.buffer) else {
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

    pub(crate) fn resize(&mut self, key: usize, len: usize) {
        self.invalidate();
        if let Some(bytes) = self.storage.get_mut(&key) {
            bytes.resize(len, 0);
        }
    }

    pub(crate) fn invalidate(&mut self) {
        #[cfg(target_arch = "x86_64")]
        {
            self.views = None;
        }
    }
}

#[cfg(target_arch = "x86_64")]
pub(crate) const SLOTS: usize = 128;

// Keep the byte-offset computation in jit/x64/typed.rs in sync.
#[cfg(target_arch = "x86_64")]
fn view_index(receiver: usize) -> usize {
    (((receiver >> 4) ^ (receiver >> 12)) & (SLOTS / 2 - 1)) * 2
}

#[cfg(target_arch = "x86_64")]
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct View {
    pub(crate) receiver: usize,
    pub(crate) data: usize,
    pub(crate) len: usize,
    pub(crate) kind: u32,
    pub(crate) length_epoch: u32,
}

#[cfg(target_arch = "x86_64")]
impl super::Interp {
    // Sweep and subclass migration flush all views. Early private-view
    // eviction clears this receiver's cache entries before unpinning it.
    pub(super) fn cache_view(&mut self, receiver: usize, info: &crate::value::TaInfo) {
        use crate::value::TaKind;
        if !matches!(self.tier, crate::bytecode::Tier::Jit) {
            return;
        }
        let index = view_index(receiver);
        if self
            .array_buffers
            .views
            .as_ref()
            .is_some_and(|v| v[index].receiver == receiver)
        {
            return;
        }
        if matches!(info.kind, TaKind::I64 | TaKind::U64 | TaKind::F16)
            || self.shared_buffers.contains_key(&info.buffer)
            || self.immutable_buffers.contains(&info.buffer)
        {
            return;
        }
        let Some(buf) = self.array_buffers.storage.get_mut(&info.buffer) else {
            return;
        };
        let Some(len) = Self::ta_view_len(info, buf.len()) else {
            return;
        };
        let Some(bytes) = buf.len().checked_sub(info.offset) else {
            return;
        };
        if len == 0 || len > bytes / info.kind.elsize() {
            return;
        }
        let view = View {
            receiver,
            data: buf.as_mut_ptr().wrapping_add(info.offset) as usize,
            len,
            kind: info.kind as u32,
            length_epoch: 0,
        };
        let views = self
            .array_buffers
            .views
            .get_or_insert_with(|| Box::new([View::default(); SLOTS]));
        views[index + 1] = views[index];
        views[index] = view;
    }
}

// A length proof is separate from the integer-index proof. Check the
// ordinary prototype chain and the getter's identity before recording it.
// The JIT also checks for own properties at every use.
impl super::Interp {
    pub(crate) fn intrinsic_view_length(
        &mut self,
        object: &crate::value::Gc,
        info: &crate::value::TaInfo,
    ) -> Option<usize> {
        use std::rc::Rc;
        let proto = object.borrow().proto.clone()?;
        let proto = proto.borrow();
        if !proto.ic_plain.get() || proto.props.contains("length") {
            return None;
        }
        let owner = proto.proto.as_ref()?.borrow();
        if !owner.ic_plain.get() {
            return None;
        }
        let getter = owner.props.get("length")?.getter()?.as_obj()?;
        if !Rc::ptr_eq(getter, &self.array_buffers.length_getter.upgrade()?) {
            return None;
        }
        #[cfg(target_arch = "x86_64")]
        {
            let receiver = Rc::as_ptr(object) as usize;
            self.cache_view(receiver, info);
            if let Some(views) = self.array_buffers.views.as_mut() {
                let view = &mut views[view_index(receiver)];
                if view.receiver == receiver {
                    proto.props.mark_proto();
                    owner.props.mark_proto();
                    let epoch = crate::value::proto_epoch();
                    if epoch != u32::MAX {
                        view.length_epoch = epoch;
                    }
                }
            }
        }
        Some(self.ta_len(info).unwrap_or(0))
    }
}

#[cfg(lumen_jit)]
impl super::Interp {
    /// Borrow a synchronous range for a call-free compiled loop. No cache
    /// entry is required. The frame holds the view and collection cannot run.
    pub(crate) fn typed_loop_range(
        &mut self,
        object: &crate::value::Gc,
        start: usize,
        count: usize,
        write: bool,
    ) -> Option<(*mut u8, crate::value::TaKind)> {
        use crate::value::TaKind;
        let info = self
            .typed_arrays
            .get(&(std::rc::Rc::as_ptr(object) as usize))?;
        if self.shared_buffers.contains_key(&info.buffer)
            || (write && self.immutable_buffers.contains(&info.buffer))
        {
            return None;
        }
        let kind = match info.kind {
            TaKind::I64 | TaKind::U64 | TaKind::F16 => return None,
            TaKind::U8Clamped if write => return None,
            TaKind::U8Clamped => TaKind::U8,
            kind => kind,
        };
        let buf = self.array_buffers.storage.get_mut(&info.buffer)?;
        let end = start.checked_add(count)?;
        if end > Self::ta_view_len(info, buf.len())? {
            return None;
        }
        let offset = info.offset.checked_add(start.checked_mul(kind.elsize())?)?;
        if offset.checked_add(count.checked_mul(kind.elsize())?)? > buf.len() {
            return None;
        }
        // as_mut_ptr does not create a slice over the allocation. Distinct
        // streams may alias, even through views of different widths.
        Some((buf.as_mut_ptr().wrapping_add(offset), kind))
    }
}

#[test]
fn private_and_exposed_buffers_have_independent_lifetimes() {
    use crate::{Completion, Engine};
    let mut engine = Engine::new();
    engine.interp.gc_collect();
    let initial = engine.interp.array_buffers.len();
    let eval = |engine: &mut Engine, text: &str| match engine.eval(text, false).unwrap() {
        Completion::Value(v) => assert_eq!(v, "ok"),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    };
    eval(
        &mut engine,
        r#"
        var held = new Uint16Array(4);
        held[0] = 427;
        for (var i = 0; i < 300; i++) void new Float32Array(i);
        'ok'
    "#,
    );
    // Only the retained view and the last temporary need pins.
    assert!(engine.interp.array_buffers.len() <= initial + 2);
    engine.interp.gc_collect();
    assert_eq!(engine.interp.array_buffers.len(), initial + 1);
    eval(
        &mut engine,
        r#"
        var saved = Object.getOwnPropertyDescriptor(
            Object.getPrototypeOf(Uint16Array.prototype), 'buffer').get.call(held);
        if (saved !== held.buffer || saved.byteLength !== 8 ||
            saved.maxByteLength !== 8 || saved.resizable) throw Error('identity');
        held = null;
        'ok'
    "#,
    );
    engine.interp.gc_collect();
    assert_eq!(engine.interp.array_buffers.len(), initial + 1);
    eval(
        &mut engine,
        r#"
        if (new Uint16Array(saved)[0] !== 427) throw Error('data');
        saved = null;
        'ok'
    "#,
    );
    // The last temporary view can retain its exposed buffer for one sweep.
    engine.interp.gc_collect();
    engine.interp.gc_collect();
    assert_eq!(engine.interp.array_buffers.len(), initial);
}
