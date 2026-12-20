//! Decode several candidate DEFLATE streams in parallel. A Huffman
//! decoder starting between symbols often reaches a real boundary
//! after a few steps. A candidate is usable only when its exact bit
//! position matches the checked cursor. All copies then run in order.
use super::{BitReader, Huffman, DIST_BASE, DIST_EXTRA, LENGTH_BASE, LENGTH_EXTRA, WINDOW};
use std::arch::x86_64::*;

// Two vectors of 16 cursors. Each cursor can consume at most 36 bits
// per row. The last position always fits in 16 bits, including the
// initial bit offset and the final step.
const ROWS: usize = 96;
const SPACING: usize = 18;
const _: () = assert!(7 + 31 * ROWS * SPACING + ROWS * 36 <= u16::MAX as usize);

#[inline(always)]
unsafe fn replay<const CHECK: bool>(
    mut cur: *const u64,
    mut dst: *mut u8,
    begin: *mut u8,
    bound: usize,
) -> (usize, *mut u8) {
    let mut steps = 0;
    while steps < bound {
        let t = cur.read();
        let dist = (t >> 32) as u16 as usize;
        let count = (t >> 8) as u8 as usize;
        let width = t as u8 as usize;
        let q = dst.add(count);
        if dist == 0 || (CHECK && dist > q.offset_from(begin) as usize) {
            break;
        }
        // Entries contain at most two literals, then a match of up to
        // 42 bytes. Even a literal-only entry has a legal dummy distance.
        // Copy in two steps so a distance of 32 can overlap a long match.
        dst.cast::<u16>().write_unaligned((t >> 16) as u16);
        std::ptr::copy_nonoverlapping(q.sub(dist), q, 32);
        if width > 32 {
            std::ptr::copy_nonoverlapping(q.sub(dist).add(32), q.add(32), 16);
        }
        dst = dst.add(width);
        cur = cur.wrapping_add(32);
        steps += 1;
    }
    (steps, dst)
}

#[inline(always)]
fn distance_slots(d: &[u32; 2048]) -> Option<([u8; 64], [u32; 32])> {
    // Keep the distance lookup in registers. Six prefix bits select
    // a short code, or the all-ones prefix uses three more bits. If
    // another prefix needs more bits, resume in the scalar decoder.
    let mut indices = [0u8; 64];
    let mut codes = [0u32; 32];
    for i in 0..63 {
        let entry = d[i];
        if entry == 0 {
            continue;
        }
        let width = (entry >> 8) & 31;
        if width > 6 {
            return None;
        }
        // Each extra-bit width has two bases. Short-table distances
        // start at 33, so widths 4..=13 occupy slots 2..=21.
        let extra = (entry & 31) - width;
        let index = 2 * (extra - 4) + (((entry >> 16) - 1) >> extra);
        codes[index as usize] = entry;
        indices[i] = index as u8;
    }
    // Low five bits select slot 24. Bit 5 enables the suffix.
    indices[63] = 0x38;
    for i in 0..8 {
        codes[24 + i] = d[63 + i * 64];
    }
    Some((indices, codes))
}

#[target_feature(enable = "avx512f,avx512vbmi,avx512vbmi2,avx512bw,avx512dq,avx2,bmi2")]
pub(super) unsafe fn decode(
    r: &mut BitReader,
    out: &mut Vec<u8>,
    lt: &Huffman,
    dt: &Huffman,
    start: usize,
) {
    let l = lt.short.as_ref().unwrap();
    let d = dt.short.as_ref().unwrap();
    let mut pos = r.pos * 8 - r.bit_cnt as usize;
    let mut w = out.len();
    if r.data.len() - r.pos < 4096 || out.capacity() - w < 1024 {
        return;
    }
    let Some((indices, codes)) = distance_slots(d) else {
        return;
    };
    let prefix = _mm512_loadu_si512(indices.as_ptr().cast());
    let lower = _mm512_loadu_si512(codes.as_ptr().cast());
    let upper = _mm512_loadu_si512(codes.as_ptr().add(16).cast());
    // The columns contain speculative tokens. Low to high, each u64
    // holds the output advance, literal count, two literal bytes,
    // distance (zero means stop), and starting bit offset.
    let mut mem = std::mem::MaybeUninit::<[[u64; 32]; ROWS]>::uninit();

    let lim = out.capacity() - 64;
    let base = out.as_mut_ptr();
    let end = (r.data.len() - 8) * 8;
    let batches = (end - pos).div_ceil(32 * ROWS * SPACING);
    // Use full batches on long streams. Spread the final few batches
    // evenly on shorter inputs so there is no long scalar tail.
    let rows = if batches > 4 {
        ROWS
    } else {
        (end - pos).div_ceil(batches * 32 * SPACING)
    };
    let gap = rows * SPACING;
    'many: while pos + gap * 18 < end && w < lim {
        let origin = pos / 8;
        let offset = pos % 8;
        let ptr = r.data.as_ptr().add(origin);
        let mut at = _mm512_add_epi32(
            _mm512_set1_epi32(offset as i32),
            _mm512_mullo_epi32(
                _mm512_set1_epi32(gap as i32),
                _mm512_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15),
            ),
        );
        let splat = |x| _mm512_set1_epi32(x);
        let mask = |x, y| _mm512_and_si512(x, splat(y));
        let limit = splat((r.data.len() - origin - 4).min(65536) as i32);
        let mut lo = _mm512_i32gather_epi32::<1>(
            _mm512_min_epu32(_mm512_srli_epi32(at, 3), limit),
            ptr.cast(),
        );
        let mut at2 = _mm512_add_epi32(at, splat((gap * 16) as i32));
        let mut lo2 = _mm512_i32gather_epi32::<1>(
            _mm512_min_epu32(_mm512_srli_epi32(at2, 3), limit),
            ptr.cast(),
        );
        // Gather only one new word per token. When the distance straddles
        // this word and the next, the next cursor supplies the high bits.
        // A jump of more than four bytes or an incomplete word forces scalar
        // recovery. Clamp *all* speculative reads, including past block end.
        let step = |at: __m512i, lo: __m512i, row: *mut u64| {
            let b = _mm512_srlv_epi32(lo, mask(at, 7));
            let e = _mm512_i32gather_epi32::<4>(mask(b, 2047), l.as_ptr().cast());
            let ew = mask(e, 63);
            let extra = mask(_mm512_srli_epi32(e, 8), 3);
            let rot = _mm512_rorv_epi32(b, ew);
            let len = _mm512_add_epi32(
                mask(_mm512_srli_epi32(e, 10), 63),
                _mm512_srlv_epi32(rot, _mm512_sub_epi32(splat(32), extra)),
            );
            // Only the low byte of each lane contributes to the index.
            let slot = _mm512_permutexvar_epi8(rot, prefix);
            let extended = _mm512_test_epi32_mask(slot, splat(32));
            let index =
                _mm512_mask_or_epi32(slot, extended, slot, mask(_mm512_srli_epi32(rot, 6), 7));
            let mut de = _mm512_permutex2var_epi32(lower, index, upper);
            de = _mm512_mask_mov_epi32(
                de,
                _mm512_testn_epi32_mask(e, splat(0xfc00)),
                splat(32 << 16),
            );
            let n = mask(_mm512_add_epi32(e, de), 63);
            let used = _mm512_add_epi32(
                mask(at, 7),
                _mm512_add_epi32(ew, mask(_mm512_srli_epi32(de, 8), 31)),
            );
            let extra_d = mask(_mm512_sub_epi32(de, _mm512_srli_epi32(de, 8)), 31);
            // A missing entry consumes no bits. Advance that speculative
            // cursor by one so it can find a later symbol boundary.
            let missing = _mm512_cmpeq_epi32_mask(e, splat(0));
            let cursor = _mm512_mask_add_epi32(at, missing, at, splat(1));
            let next = _mm512_add_epi32(cursor, n);
            let index = _mm512_min_epu32(_mm512_srli_epi32(next, 3), limit);
            let hi = _mm512_i32gather_epi32::<1>(index, ptr.cast());
            let stream = _mm512_shrdv_epi32(lo, hi, used);
            let distance = _mm512_add_epi32(
                _mm512_srli_epi32(de, 16),
                _mm512_and_si512(
                    stream,
                    _mm512_sub_epi32(_mm512_sllv_epi32(splat(1), extra_d), splat(1)),
                ),
            );
            let count = mask(_mm512_srli_epi32(e, 6), 3);
            let info = _mm512_or_si512(
                mask(e, 0xffff0000u32 as i32),
                _mm512_or_si512(_mm512_add_epi32(len, count), _mm512_slli_epi32(count, 8)),
            );
            let invalid = _mm512_cmpgt_epi32_mask(_mm512_add_epi32(n, mask(at, 7)), splat(39))
                | missing
                | _mm512_cmpgt_epi32_mask(
                    at,
                    _mm512_slli_epi32(_mm512_sub_epi32(limit, splat(4)), 3),
                );
            let distance = _mm512_mask_mov_epi32(distance, invalid, splat(0));
            let second = _mm512_or_si512(_mm512_slli_epi32(at, 16), distance);
            _mm512_storeu_si512(row.cast(), _mm512_unpacklo_epi32(info, second));
            _mm512_storeu_si512(row.add(8).cast(), _mm512_unpackhi_epi32(info, second));
            (next, hi)
        };
        for i in 0..rows {
            let row = mem.as_mut_ptr().cast::<u64>().add(i * 32);
            (at, lo) = step(at, lo, row);
            (at2, lo2) = step(at2, lo2, row.add(16));
        }
        // Every row receives two stores per group of 16 lanes. The tail
        // of the stack allocation is uninitialized and must remain hidden.
        let buf = std::slice::from_raw_parts(mem.as_ptr().cast::<[u64; 32]>(), rows);
        let last = pos;
        let ends: [u32; 32] = std::mem::transmute([at, at2]);
        for lane in 0..32 {
            // Invert the 128-bit sublane order of the two unpack operations.
            let col = (lane & 1) + (lane % 16 / 4) * 2 + ((lane & 2) * 4) + (lane / 16) * 16;
            let next = origin * 8 + ends[lane] as usize;
            let mut j = 0;
            while j < rows && ((buf[j][col] >> 48) as usize) + origin * 8 < pos {
                j += 1;
            }
            while j < rows {
                let t = buf[j][col];
                if (t >> 48) as usize + origin * 8 != pos || t >> 32 & 65535 == 0 {
                    if pos >= end || w >= lim {
                        break 'many;
                    }

                    // Until the positions coincide, advance from the real
                    // position only. Unsupported codes are read canonically.
                    let b =
                        r.data.as_ptr().add(pos / 8).cast::<u64>().read_unaligned() >> (pos & 7);
                    let e = l[b as usize & 2047];

                    let count = (e >> 6 & 3) as usize;
                    let mut n = e & 63;
                    let ex = e >> 8 & 3;
                    let len = (e >> 10 & 63) + _bzhi_u32((b >> (n - ex)) as u32, ex);
                    let rest = b >> n;
                    let de = if len == 0 {
                        32 << 16
                    } else {
                        d[rest as usize & 511]
                    };
                    if e == 0 || de == 0 {
                        let mut a = BitReader::new(r.data);
                        a.pos = pos / 8;
                        a.bits((pos & 7) as u32).unwrap();
                        let Ok(sym) = lt.decode(&mut a) else {
                            break 'many;
                        };
                        if sym < 256 {
                            base.add(w).write(sym as u8);
                            w += 1;
                        } else if (257..=285).contains(&sym) {
                            let i = sym as usize - 257;
                            let len = LENGTH_BASE[i] as usize
                                + a.bits(LENGTH_EXTRA[i] as u32).unwrap() as usize;
                            let Ok(index) = dt.decode(&mut a) else {
                                break 'many;
                            };
                            let i = index as usize;
                            if i >= 30 {
                                break 'many;
                            }
                            let distance = DIST_BASE[i] as usize
                                + a.bits(DIST_EXTRA[i] as u32).unwrap() as usize;
                            if distance > w - start || w + len > lim {
                                break 'many;
                            }
                            for k in 0..len {
                                base.add(w + k).write(base.add(w + k - distance).read());
                            }
                            w += len;
                        } else {
                            break 'many;
                        }
                        pos = a.pos * 8 - a.bit_cnt as usize;
                        while j < rows && ((buf[j][col] >> 48) as usize) + origin * 8 < pos {
                            j += 1;
                        }
                        continue;
                    }
                    n += de & 63;
                    let dist =
                        ((de >> 16) + _bzhi_u32(rest as u32, de).wrapping_shr(de >> 8)) as usize;
                    if dist > w + count - start && len != 0 {
                        break 'many;
                    }
                    base.add(w).cast::<u16>().write_unaligned((e >> 16) as u16);
                    w += count;
                    if len != 0 {
                        std::ptr::copy_nonoverlapping(base.add(w - dist), base.add(w), 32);
                        if len > 32 {
                            std::ptr::copy_nonoverlapping(
                                base.add(w - dist + 32),
                                base.add(w + 32),
                                16,
                            );
                        }
                    }
                    w += len as usize;
                    pos += n as usize;
                    while j < rows && ((buf[j][col] >> 48) as usize) + origin * 8 < pos {
                        j += 1;
                    }
                    continue;
                }
                if w >= lim {
                    break 'many;
                }
                let bound = (rows - j).min((lim - w).div_ceil(44));
                let cur = buf.as_ptr().cast::<u64>().add(j * 32 + col);
                // The remaining capacity allows 44 output bytes per token
                // plus 64 bytes of slack. After a full window, every nonzero
                // distance in a table is already in range.
                let (steps, dst) = if w - start >= WINDOW {
                    replay::<false>(cur, base.add(w), base.add(start), bound)
                } else {
                    replay::<true>(cur, base.add(w), base.add(start), bound)
                };
                w = dst.offset_from(base) as usize;
                j += steps;
                if j < rows && (buf[j][col] >> 32) as u16 != 0 {
                    pos = origin * 8 + (buf[j][col] >> 48) as usize;
                    break 'many;
                }
                pos = if j == rows {
                    next
                } else {
                    origin * 8 + (buf[j][col] >> 48) as usize
                };
            }
        }
        if pos == last {
            break;
        }
    }
    out.set_len(w);
    r.pos = pos / 8;
    r.bit_buf = 0;
    r.bit_cnt = 0;
    if pos & 7 != 0 {
        r.bits((pos & 7) as u32).unwrap();
    }
}

#[test]
fn distance_prefixes_cover_short_and_extended_codes() {
    // Shift a complete tree across all distance symbols, including
    // overlapping matches that must return to the canonical decoder.
    for first in 0..=20 {
        let mut lengths = [0; 30];
        lengths[first..first + 10].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 9]);
        let tree = Huffman::new(&lengths).short_table(true).unwrap();
        let table = tree.short.unwrap();
        let (indices, codes) = distance_slots(&table).unwrap();
        for bits in 0..512 {
            let slot = indices[bits & 63] as usize;
            let index = (slot & 31) | if slot & 32 != 0 { bits >> 6 } else { 0 };
            assert_eq!(codes[index], table[bits]);
        }
    }
    let mut lengths = [0; 30];
    lengths[10..19].copy_from_slice(&[1, 2, 3, 4, 5, 7, 7, 7, 7]);
    let tree = Huffman::new(&lengths).short_table(true).unwrap();
    assert!(distance_slots(&tree.short.unwrap()).is_none());
}
