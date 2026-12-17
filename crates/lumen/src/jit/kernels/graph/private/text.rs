use super::*;

#[repr(C)]
pub(super) struct Pair {
    value: i64,
    next: i64,
}
const FAIL: Pair = Pair {
    value: MISS,
    next: 0,
};

// Helpers only handle unboxed words and private arena storage. No JS or
// fallible allocation can intervene between validation and publication.
// SAFETY: The native caller supplies an aligned, live HEAP-byte region.
// Tagged offsets refer only to previously initialized allocations below
// the cursor. String headers store byte counts, and their bytes never
// change. Returned slices must not escape the current helper invocation.
unsafe fn bytes<'a>(base: *const u8, x: i64, buf: &'a mut [u8; 24]) -> Option<&'a [u8]> {
    if x >> 32 == STRING >> 32 {
        let p = base.add(x as u32 as usize);
        return Some(std::slice::from_raw_parts(
            p.add(8),
            p.cast::<usize>().read(),
        ));
    }
    if !(-LIMIT..LIMIT).contains(&x) {
        return None;
    }
    let mut n = x.unsigned_abs();
    let mut k = buf.len();
    loop {
        k -= 1;
        buf[k] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    if x < 0 {
        k -= 1;
        buf[k] = b'-'
    }
    Some(&buf[k..])
}
// SAFETY: As for bytes. The fresh destination starts at the bump cursor.
kernel! {
pub(super) unsafe fn join(base: *mut u8, at: usize, x: i64, y: i64) -> Pair {
    let mut a = [0; 24];
    let mut b = [0; 24];
    let Some(l) = bytes(base, x, &mut a) else {
        return FAIL;
    };
    let Some(r) = bytes(base, y, &mut b) else {
        return FAIL;
    };
    let len = l.len() + r.len();
    let end = (at + len + 15) & !7;
    if end > HEAP as usize {
        return FAIL;
    }
    let dst = base.add(at);
    dst.cast::<usize>().write(len);
    std::ptr::copy_nonoverlapping(l.as_ptr(), dst.add(8), l.len());
    std::ptr::copy_nonoverlapping(r.as_ptr(), dst.add(8 + l.len()), r.len());
    Pair {
        value: STRING + at as i64,
        next: end as i64,
    }
}
}

// Array header: length, capacity and byte offset of dense storage.
// Growing replaces only the data pointer; aliases keep the same header.
// SAFETY: The array tag can originate only from the checked array emitter.
// The header and backing storage are aligned and below at. Zero capacity
// also represents shared constants, so any write first detaches them.
kernel! {
pub(super) unsafe fn put(
    base: *mut u8,
    at: usize,
    array: i64,
    index: i64,
    v: i64,
) -> Pair {
    if array >> 32 != ARRAY >> 32 {
        return FAIL;
    }
    let h = base.add(array as u32 as usize).cast::<usize>();
    let len = h.read();
    let k = if index == MISS { len } else { index as usize };
    if k > len {
        return FAIL;
    }
    let mut next = at;
    if k >= h.add(1).read() {
        let cap = 8.max(len * 2);
        next += cap * 8;
        if next > HEAP as usize {
            return FAIL;
        }
        std::ptr::copy_nonoverlapping(base.add(h.add(2).read()), base.add(at), len * 8);
        h.add(1).write(cap);
        h.add(2).write(at)
    }
    base.add(h.add(2).read()).cast::<i64>().add(k).write(v);
    if k == len {
        h.write(len + 1)
    }
    Pair {
        value: h.read() as i64,
        next: next as i64,
    }
}
}
