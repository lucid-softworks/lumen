//! Inline the entry checks for a group of lockstep streams. The only
//! unchecked memory accesses after entry are within the proven ranges.
//! r8 holds the trip count, r9 the stream offset, r11 the object, and
//! rdx the dense sidecar. No caller reference is consumed on a miss.
use super::{view, Affine, Asm, Bound, JitLayout};
use crate::value::{MIRROR_ALL_I32, MIRROR_NO_HOLES, MIRROR_OK};

fn index(a: &mut Asm, slot: u16, miss: usize) {
    let off = i32::from(slot) * 16;
    a.mem(&[0x41, 0x80], 0xbf, off);
    a.bytes(&[4]);
    a.jcc(0x85, miss);
    a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x87, off + 8);
    // Truncate through i64, then zero-extend the low 32 bits and
    // round-trip. The unordered check excludes NaN. -0 indexes slot 0.
    a.bytes(&[
        0xf2, 0x48, 0x0f, 0x2c, 0xc0, 0x89, 0xc0, 0xf2, 0x48, 0x0f, 0x2a, 0xc8, 0x66, 0x0f, 0x2e,
        0xc8,
    ]);
    a.jcc(0x85, miss);
    a.jcc(0x8a, miss);
}

pub(super) fn emit(
    a: &mut Asm,
    g: &Affine,
    layout: &JitLayout,
    size: u32,
    shadow: usize,
    miss: usize,
) -> bool {
    if !matches!(g.bound, Bound::Countdown)
        || g.reverse
        || g.streams.len() < 2
        || g.streams.iter().any(|s| {
            !matches!(s.array, super::Base::Local(_))
                || s.index.scale.is_some()
                || s.index.delta != 0
                || s.index.offset.is_some()
        })
        || g.increments
            .iter()
            .any(|&s| !g.streams.iter().any(|v| v.index.slot == s))
    {
        return false;
    }
    a.bytes(&[0x48, 0x81, 0xec]);
    a.bytes(&size.to_le_bytes());
    index(a, g.counter, miss);
    a.bytes(&[0x85, 0xc0]);
    a.jcc(0x84, miss);
    a.bytes(&[0x49, 0x89, 0xc0]);
    for &s in &g.scalars {
        a.load_byte_r15(16 * i32::from(s));
        if g.scratch.contains(&s) {
            a.bytes(&[0x83, 0xe0, 0xfb]); // undefined or number
            a.jcc(0x85, miss);
        } else {
            a.bytes(&[0x3c, 4]);
            a.jcc(0x85, miss);
        }
    }
    let props = layout.obj_props;
    for (i, s) in g.streams.iter().enumerate() {
        index(a, s.index.slot, miss);
        a.bytes(&[0x49, 0x89, 0xc1]); // start
        let super::Base::Local(slot) = s.array else {
            unreachable!()
        };
        let off = 16 * i32::from(slot);
        a.mem(&[0x41, 0x80], 0xbf, off);
        a.bytes(&[8]);
        a.jcc(0x85, miss);
        a.mem(&[0x4d, 0x8b], 0x9f, off + 8);
        a.mem(&[0x4d, 0x8d], 0x9b, layout.obj_from_rc as i32);
        a.mem(&[0x41, 0x80], 0xbb, layout.obj_exotic as i32);
        a.bytes(&[layout.exotic_array_tag]);
        a.jcc(0x85, miss);
        a.mem(&[0x41, 0x80], 0xbb, layout.obj_ic_plain as i32);
        a.bytes(&[0]);
        a.jcc(0x84, miss);
        let flags = (props + layout.props_mirror_flags) as i32;
        let mask = MIRROR_OK | MIRROR_NO_HOLES;
        a.mem(&[0x41, 0x0f, 0xb6], 0x83, flags);
        a.bytes(&[0x24, mask, 0x3c, mask]);
        a.jcc(0x85, miss);
        a.mem(&[0x49, 0x8b], 0x93, (props + layout.props_elems) as i32);
        a.bytes(&[0x48, 0x85, 0xd2]);
        a.jcc(0x84, miss);
        a.bytes(&[0x4b, 0x8d, 0x0c, 0x01]); // rcx=r9+r8 <= 2*(2^32-1)
        a.mem(
            &[0x48, 0x3b],
            0x8a,
            (layout.dense_mirror + layout.vec_len_off) as i32,
        );
        a.jcc(0x87, miss);
        a.mem(
            &[0x48, 0x8b],
            0x82,
            (layout.dense_mirror + layout.vec_ptr_off) as i32,
        );
        a.bytes(&[0x4a, 0x8d, 0x04, 0xc8, 0x48, 0x89, 0x84, 0x24]);
        a.bytes(&view(shadow, i, 0));
        if s.write {
            // MIRROR_OK with no holes guarantees a writable data slot
            // for each element. Shared literal sidecars have no mirror.
            a.mem(
                &[0x48, 0x3b],
                0x8a,
                (layout.dense_elems + layout.vec_len_off) as i32,
            );
            a.jcc(0x87, miss);
            a.mem(
                &[0x48, 0x8b],
                0x82,
                (layout.dense_elems + layout.vec_ptr_off) as i32,
            );
            a.bytes(&[0x4a, 0x8d, 0x04, 0x88, 0x48, 0x89, 0x84, 0x24]);
            a.bytes(&view(shadow, i, 1));
            a.entries(layout, (props + layout.props_entries + 8) as i32, 3, 0);
            a.bytes(&[0x48, 0x89, 0x84, 0x24]);
            a.bytes(&view(shadow, i, 2));
            // Conservative metadata even if a later stream declines.
            a.mem(&[0x41, 0x80], 0xa3, flags);
            a.bytes(&[!MIRROR_ALL_I32]);
        }
    }
    #[cfg(test)]
    {
        // Mirror the checked preparation path's trip counter in tests.
        // Only r8 is live. The stack already includes ABI shadow space.
        extern "C" fn record(count: usize) -> usize {
            super::TRIPS.set(super::TRIPS.get() + count);
            count
        }
        #[cfg(not(windows))]
        a.bytes(&[0x4c, 0x89, 0xc7]);
        #[cfg(windows)]
        a.bytes(&[0x4c, 0x89, 0xc1]);
        a.bytes(&[0x48, 0xb8]);
        a.bytes(&(record as *const () as usize).to_le_bytes());
        a.bytes(&[0xff, 0xd0, 0x49, 0x89, 0xc0]);
    }
    // All guards succeeded. Every scratch local is definitely assigned
    // before its first use, including on an integer-to-double bailout.
    for &s in &g.scratch {
        a.mem(&[0x41, 0xc6], 0x87, 16 * i32::from(s));
        a.bytes(&[4]);
    }
    true
}
