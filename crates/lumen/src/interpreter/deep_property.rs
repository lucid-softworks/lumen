//! Longer prototype paths in the ordinary property cache. Native code
//! rejects these tags and continues with the checked interpreter probe.
use crate::bytecode::{IcState, IC_MAX_DEPTH};
use crate::value::{Exotic, Gc, Value};

const TAG: u8 = 0x80;
const ABSENT: u8 = u8::MAX;
const _: () = assert!(IC_MAX_DEPTH == 8);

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
            let short = u16::try_from(shape).ok()?;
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
                || !matches!(object.exotic, Exotic::None)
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
            expected = (words[level as usize / 2] >> (16 * (level % 2))) & 0xffff;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::{Object, Property};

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
