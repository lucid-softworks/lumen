//! Count UTF-16 code units in a valid Lumen string. Only the leading
//! byte contributes, including when a scalar spans two vector loads.
pub(super) fn count(s: &str) -> usize {
    if s.len() >= 128 {
        #[cfg(lumen_avx512)]
        if s.len() >= 512
            && std::is_x86_feature_detected!("avx512bw")
            && std::is_x86_feature_detected!("popcnt")
        {
            // SAFETY: CPU and OS support the instructions.
            return unsafe { avx512(s) };
        }
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("popcnt") {
            // SAFETY: CPU and OS support the instructions.
            return unsafe { avx2(s) };
        }
        #[cfg(target_arch = "aarch64")]
        if std::arch::is_aarch64_feature_detected!("neon") {
            // SAFETY: CPU and OS support the instructions.
            return unsafe { neon(s) };
        }
    }
    scalar(s)
}

pub(super) fn scalar(s: &str) -> usize {
    s.chars()
        .map(|c| {
            if (c as u32) >= 0x10f800 {
                1
            } else {
                c.len_utf16()
            }
        })
        .sum()
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[inline]
fn smuggled(bytes: &[u8], k: usize) -> bool {
    // F4 8F A0..BF 80..BF encodes U+10F800 through U+10FFFF.
    bytes[k] == 0xf4 && bytes[k + 1] == 0x8f && bytes[k + 2] >= 0xa0
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[inline]
fn tail(bytes: &[u8], at: usize) -> usize {
    let mut units = 0;
    for k in at..bytes.len() {
        let b = bytes[k];
        units += usize::from((b as i8) >= -64) + usize::from(b >= 0xf0 && !smuggled(bytes, k));
    }
    units
}

#[cfg(target_arch = "x86_64")]
#[inline]
fn surrogates(bytes: &[u8], at: usize, mut f4: u64) -> usize {
    let mut count = 0;
    while f4 != 0 {
        count += usize::from(smuggled(bytes, at + f4.trailing_zeros() as usize));
        f4 &= f4 - 1;
    }
    count
}

// Each non-continuation byte begins one UTF-16 unit. Four-byte
// sequences contribute another, except for Lumen's lone-surrogate
// encoding. Count only leading bytes, even across a block boundary.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,popcnt")]
pub(super) unsafe fn avx2(s: &str) -> usize {
    use std::arch::x86_64::*;
    let bytes = s.as_bytes();
    let mut at = 0;
    let mut units = 0;

    while at + 32 <= bytes.len() {
        // SAFETY: a full unaligned 32-byte block remains in the slice.
        let v = unsafe { _mm256_loadu_si256(bytes.as_ptr().add(at).cast()) };
        let continuation = _mm256_cmpgt_epi8(_mm256_set1_epi8(-64), v);
        let four = _mm256_cmpeq_epi8(_mm256_max_epu8(v, _mm256_set1_epi8(-16)), v);
        units += 32 - (_mm256_movemask_epi8(continuation) as u32).count_ones() as usize;
        units += (_mm256_movemask_epi8(four) as u32).count_ones() as usize;
        let f4 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v, _mm256_set1_epi8(-12))) as u32;
        units -= surrogates(bytes, at, u64::from(f4));
        at += 32;
    }
    units + tail(bytes, at)
}

#[cfg(lumen_avx512)]
#[target_feature(enable = "avx512bw,popcnt")]
pub(super) unsafe fn avx512(s: &str) -> usize {
    use std::arch::x86_64::*;
    let bytes = s.as_bytes();
    let mut units = 0;
    let mut at = 0;
    for block in bytes.as_chunks::<64>().0 {
        // SAFETY: unaligned load of one complete 64-byte block.
        let v = unsafe { _mm512_loadu_si512(block.as_ptr().cast()) };
        let leading = _mm512_cmpge_epi8_mask(v, _mm512_set1_epi8(-64));
        let four = _mm512_cmpge_epu8_mask(v, _mm512_set1_epi8(-16));
        units += leading.count_ones() as usize + four.count_ones() as usize;
        let f4 = _mm512_cmpeq_epi8_mask(v, _mm512_set1_epi8(-12));
        units -= surrogates(bytes, at, f4);
        at += 64;
    }
    units + tail(bytes, at)
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
pub(super) unsafe fn neon(s: &str) -> usize {
    use std::arch::aarch64::*;
    let bytes = s.as_bytes();
    let mut units = 0;
    let mut at = 0;
    for block in bytes.as_chunks::<16>().0 {
        // SAFETY: one unaligned load from a complete block.
        let v = unsafe { vld1q_u8(block.as_ptr()) };
        let leading = vcgeq_s8(vreinterpretq_s8_u8(v), vdupq_n_s8(-64));
        let four = vcgeq_u8(v, vdupq_n_u8(240));
        // True comparison lanes represent -1. At most 32 units fit.
        units += vaddvq_u8(vaddq_u8(leading, four)).wrapping_neg() as usize;
        if vmaxvq_u8(v) == 244 {
            for j in 0..16 {
                units -= usize::from(smuggled(bytes, at + j));
            }
        }
        at += 16;
    }
    units + tail(bytes, at)
}

#[test]
fn every_backend_agrees_on_unaligned_input() {
    for lead in 0..70 {
        for suffix in 0..65 {
            let input = format!(
                "{}{}{}",
                "x".repeat(lead),
                "é🍪漢\u{10f7ff}\u{10f800}\u{10ffff}".repeat(41),
                "z".repeat(suffix)
            );
            let expected = scalar(&input);
            assert_eq!(count(&input), expected);
            #[cfg(target_arch = "x86_64")]
            if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("popcnt") {
                assert_eq!(unsafe { avx2(&input) }, expected);
            }
            #[cfg(lumen_avx512)]
            if std::is_x86_feature_detected!("avx512bw") && std::is_x86_feature_detected!("popcnt")
            {
                assert_eq!(unsafe { avx512(&input) }, expected);
            }
        }
    }
}
