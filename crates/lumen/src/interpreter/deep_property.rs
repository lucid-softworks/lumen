//! Longer prototype paths in the ordinary property cache. Native code
//! rejects these tags and continues with the checked interpreter probe.
use crate::bytecode::{IcState, IC_MAX_DEPTH};
use crate::value::{Exotic, Gc, Value};

const TAG: u8 = 0x80;
const ABSENT: u8 = u8::MAX;
const _: () = assert!(IC_MAX_DEPTH == 8);

impl Exotic {
    // A HostHandle has ordinary property storage. Its token is visible
    // only through the embedder API. Callers must still check ic_plain.
    #[inline]
    pub(super) fn ordinary_read_slots(&self) -> bool {
        matches!(self, Self::None | Self::HostHandle { .. })
    }

    // String wrappers also pin named slots, but their virtual length
    // and indices prevent using them for general absence or getter hits.
    #[inline]
    pub(super) fn shape_pinned_named_slots(&self) -> bool {
        self.ordinary_read_slots() || matches!(self, Self::StrWrap(_))
    }
}

#[inline]
fn expand_shape(receiver: u32, short: u16) -> u32 {
    if short == 0 {
        0
    } else {
        (receiver & 0xffff_0000) | u32::from(short)
    }
}

impl IcState {
    /// The receiver retains its full shape for the stub cache. Four other
    /// words fit eight 16-bit prototype shapes. Never truncate a shape or
    /// slot that cannot be represented. The last byte distinguishes a
    /// missing key from a data property at slots 0..254.
    pub(super) fn deep(shapes: &[u32], slot: Option<usize>) -> Option<Self> {
        let (&recv_shape, tail) = shapes.split_first()?;
        if !(4..=8).contains(&tail.len()) {
            return None;
        }
        let mut words = [0u32; 4];
        for (i, &shape) in tail.iter().enumerate() {
            // Shape IDs include a thread-specific high byte. Store the low
            // word only when the receiver can supply the exact high word.
            // Zero always denotes the shared empty shape.
            let short = shape as u16;
            if expand_shape(recv_shape, short) != shape {
                return None;
            }
            words[i / 2] |= u32::from(short) << (16 * (i % 2));
        }
        let mid_ok = match slot {
            Some(s) if s < ABSENT as usize => s as u8,
            Some(_) => return None,
            None => ABSENT,
        };
        Some(Self {
            recv_shape,
            depth: TAG + tail.len() as u8,
            mid_ok,
            holder_shape: words[0],
            mid_shape: words[1],
            mid2_shape: words[2],
            slot: words[3],
        })
    }

    pub(super) fn read_deep(&self, receiver: &Gc) -> Option<Value> {
        let depth = self.depth.checked_sub(TAG)?;
        if !(4..=IC_MAX_DEPTH).contains(&depth) {
            return None;
        }
        let words = [
            self.holder_shape,
            self.mid_shape,
            self.mid2_shape,
            self.slot,
        ];
        let mut current = receiver;
        let mut expected = self.recv_shape;
        for level in 0..=depth {
            // SAFETY: receiver owns this live chain. No JS, mutation or
            // collection can occur before this walk returns. Accessors miss.
            let object = unsafe { current.try_borrow_unguarded() }.ok()?;
            if object.props.shape() != expected
                || !object.ic_plain.get()
                || !object.exotic.ordinary_read_slots()
            {
                return None;
            }
            if level == depth {
                if self.mid_ok == ABSENT {
                    return object.proto.is_none().then_some(Value::Undefined);
                }
                let (_, property) = object.props.entry_at(self.mid_ok as usize)?;
                return (!property.accessor()).then(|| property.value());
            }
            current = object.proto.as_ref()?;
            let short = (words[level as usize / 2] >> (16 * (level % 2))) as u16;
            expected = expand_shape(self.recv_shape, short);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::{Object, Property};

    #[cfg(feature = "embed")]
    #[test]
    fn host_handle_reads_guard_the_live_prototype_chain() {
        use crate::bytecode::PROP_IC_WAYS;
        use crate::value::HostHandle;
        use std::{cell::Cell, rc::Rc};

        let mut vm = crate::interpreter::Interp::new();
        let holder = Object::new(None);
        holder
            .borrow_mut()
            .props
            .insert("read", Property::plain(Value::Num(1.0)));
        for depth in [1, 4] {
            let mut proto = holder.clone();
            for _ in 1..depth {
                proto = Object::new(Some(proto));
            }
            let receiver = HostHandle::new(&Value::Obj(proto.clone()), 128, 7).into_value();
            let o = receiver.as_obj().unwrap();
            o.borrow_mut()
                .props
                .insert("own", Property::plain(Value::Num(2.0)));
            let name = Rc::from("read");
            let ways = [const { Cell::new(IcState::EMPTY) }; PROP_IC_WAYS];
            assert!(matches!(
                vm.try_ic_get(o, &name, &ways[0]),
                Some(Value::Num(1.0))
            ));
            let entry = ways[0].get();
            assert!(matches!(
                vm.ic_shape_probe(o, &name, entry),
                Some(Value::Num(1.0))
            ));
            let getter = vm.new_native_fn("get read", 0, Rc::new(|_, this, _| Ok(this)));
            vm.define_accessor_value(&receiver, "read", Some(getter), None, false);
            assert!(vm.ic_shape_probe(o, &name, entry).is_none());
            let value = vm.get_prop_ic(&receiver, &name, &ways[0]).ok().unwrap();
            assert!(vm.values_strict_equal(&value, &receiver));
        }
    }

    #[test]
    fn deep_shapes_reconstruct_only_matching_prefixes() {
        let r = 0xab00_0001;
        assert_eq!(expand_shape(r, 0), 0);
        assert_eq!(expand_shape(r, 2), 0xab00_0002);
        assert!(IcState::deep(&[r, 0, 0, 0, 0xab00_0002], Some(1)).is_some());
        for other in [2, 0xab00_0000, 0xab01_0002, 0xac00_0002] {
            assert!(IcState::deep(&[r, 0, 0, 0, other], Some(1)).is_none());
        }
    }

    #[test]
    fn deep_cache_rejects_truncation_and_checks_the_end_of_the_chain() {
        assert!(IcState::deep(&[1, 2, 3, 4, 65536], Some(1)).is_none());
        assert!(IcState::deep(&[0; 9], Some(255)).is_none());
        assert!(IcState::deep(&[0; 10], None).is_none());
        let root = Object::new(None);
        let mut leaf = root.clone();
        for _ in 0..8 {
            leaf = Object::new(Some(leaf));
        }
        let absent = IcState::deep(&[0; 9], None).unwrap();
        assert!(matches!(absent.read_deep(&leaf), Some(Value::Undefined)));
        root.borrow_mut().proto = Some(Object::new(None));
        assert!(absent.read_deep(&leaf).is_none());
        root.borrow_mut()
            .props
            .insert("x", Property::plain(Value::Num(1.0)));
        let mut shapes = [0; 9];
        shapes[8] = root.borrow().props.shape();
        // Shape ordinals on test worker threads may exceed the packed range.
        if let Some(entry) = IcState::deep(&shapes, Some(0)) {
            assert!(matches!(entry.read_deep(&leaf), Some(Value::Num(1.0))));
        }
        assert!(absent.read_deep(&leaf).is_none());
    }
}
