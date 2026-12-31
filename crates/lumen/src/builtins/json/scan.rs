//! Find the first byte requiring the scalar JSON string decoder/encoder.
//! The input is already valid UTF-8. Output also stops on F4, the lead
//! byte of plane-16 surrogate encodings. Never read past a slice boundary.
#[inline]
pub(super) fn tail<const WRITE: bool>(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .position(|&b| b < 32 || b == b'"' || b == b'\\' || (WRITE && b == 0xf4))
        .unwrap_or(bytes.len())
}

#[inline]
pub(super) fn span<const WRITE: bool>(bytes: &[u8]) -> usize {
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::*;
        let mut pos = 0;
        // SSE2 is part of x86-64. Check the first block before dispatch:
        // short keys often end near the start of a long remaining input.
        while bytes.len() - pos >= 16 {
            // SAFETY: all 16 bytes are in the slice; unaligned loads are allowed.
            let mask = unsafe {
                let v = _mm_loadu_si128(bytes.as_ptr().add(pos).cast());
                let low = _mm_cmpeq_epi8(_mm_min_epu8(v, _mm_set1_epi8(31)), v);
                let special = _mm_or_si128(
                    _mm_cmpeq_epi8(v, _mm_set1_epi8(34)),
                    _mm_cmpeq_epi8(v, _mm_set1_epi8(92)),
                );
                let mut hits = _mm_or_si128(special, low);
                if WRITE {
                    hits = _mm_or_si128(hits, _mm_cmpeq_epi8(v, _mm_set1_epi8(-12)));
                }
                _mm_movemask_epi8(hits) as u32
            };
            if mask != 0 {
                return pos + mask.trailing_zeros() as usize;
            }
            pos += 16;
            #[cfg(lumen_avx512)]
            if bytes.len() - pos >= 256 && std::is_x86_feature_detected!("avx512bw") {
                // SAFETY: the CPU and OS support the masked comparisons.
                return pos + unsafe { wide512::<WRITE>(&bytes[pos..]) };
            }
            if bytes.len() - pos >= 64 && std::is_x86_feature_detected!("avx2") {
                // SAFETY: runtime detection above includes operating system support.
                return pos + unsafe { wide::<WRITE>(&bytes[pos..]) };
            }
        }
        pos + portable::<WRITE>(&bytes[pos..])
    }
    #[cfg(target_arch = "aarch64")]
    if bytes.len() >= 16 && std::arch::is_aarch64_feature_detected!("neon") {
        // SAFETY: NEON is present and the routine only reads full blocks.
        return unsafe { neon::<WRITE>(bytes) };
    }
    #[cfg(not(target_arch = "x86_64"))]
    portable::<WRITE>(bytes)
}

// Use little-endian lanes even on big-endian hosts. A borrow can flag
// later bytes but cannot change the first match.
#[inline]
pub(super) fn portable<const WRITE: bool>(bytes: &[u8]) -> usize {
    const ONES: u64 = 0x0101010101010101;
    const HIGH: u64 = ONES * 128;
    let zero = |x: u64| x.wrapping_sub(ONES) & !x;
    let mut pos = 0;
    for block in bytes.as_chunks::<8>().0 {
        let x = u64::from_le_bytes(*block);
        let mut mask =
            (x.wrapping_sub(32 * ONES) & !x) | zero(x ^ (34 * ONES)) | zero(x ^ (92 * ONES));
        if WRITE {
            mask |= zero(x ^ (244 * ONES));
        }
        mask &= HIGH;
        if mask != 0 {
            return pos + mask.trailing_zeros() as usize / 8;
        }
        pos += 8;
    }
    pos + tail::<WRITE>(&bytes[pos..])
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
pub(super) unsafe fn neon<const WRITE: bool>(bytes: &[u8]) -> usize {
    use std::arch::aarch64::*;
    let mut pos = 0;
    for block in bytes.as_chunks::<16>().0 {
        // SAFETY: block contains 16 bytes. The load need not be aligned.
        let v = unsafe { vld1q_u8(block.as_ptr()) };
        let low = vcltq_u8(v, vdupq_n_u8(32));
        let special = vorrq_u8(vceqq_u8(v, vdupq_n_u8(34)), vceqq_u8(v, vdupq_n_u8(92)));
        let mut hits = vorrq_u8(low, special);
        if WRITE {
            hits = vorrq_u8(hits, vceqq_u8(v, vdupq_n_u8(244)));
        }
        if vmaxvq_u8(hits) != 0 {
            return pos + portable::<WRITE>(block);
        }
        pos += 16;
    }
    pos + portable::<WRITE>(&bytes[pos..])
}

#[cfg(lumen_avx512)]
#[target_feature(enable = "avx512bw")]
pub(super) unsafe fn wide512<const WRITE: bool>(bytes: &[u8]) -> usize {
    use std::arch::x86_64::*;
    // The three exceptional bytes have distinct low nibbles.
    // Other lanes contain zero, which is already a control character.
    let mut keys = [0i8; 64];
    for lane in keys.chunks_exact_mut(16) {
        lane[2] = 34;
        lane[12] = 92;
        if WRITE {
            lane[4] = -12;
        }
    }
    // SAFETY: the four complete shuffle tables fill one vector.
    let lookup = unsafe { _mm512_loadu_si512(keys.as_ptr().cast()) };
    let mut pos = 0;
    for block in bytes.as_chunks::<64>().0 {
        // SAFETY: block contains a full unaligned 64-byte register.
        let v = unsafe { _mm512_loadu_si512(block.as_ptr().cast()) };
        let indices = if WRITE {
            _mm512_and_si512(v, _mm512_set1_epi8(15))
        } else {
            v
        };
        let key = _mm512_shuffle_epi8(lookup, indices);
        let mask = _mm512_cmplt_epu8_mask(v, _mm512_set1_epi8(32)) | _mm512_cmpeq_epi8_mask(v, key);
        if mask != 0 {
            return pos + mask.trailing_zeros() as usize;
        }
        pos += 64;
    }
    pos + portable::<WRITE>(&bytes[pos..])
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
pub(super) unsafe fn wide<const WRITE: bool>(bytes: &[u8]) -> usize {
    use std::arch::x86_64::*;
    let mut pos = 0;
    for block in bytes.as_chunks::<32>().0 {
        // SAFETY: chunks_exact guarantees a full, possibly unaligned register.
        let v = unsafe { _mm256_loadu_si256(block.as_ptr().cast()) };
        let low = _mm256_cmpeq_epi8(_mm256_min_epu8(v, _mm256_set1_epi8(31)), v);
        let special = _mm256_or_si256(
            _mm256_cmpeq_epi8(v, _mm256_set1_epi8(34)),
            _mm256_cmpeq_epi8(v, _mm256_set1_epi8(92)),
        );
        let mut hits = _mm256_or_si256(special, low);
        if WRITE {
            hits = _mm256_or_si256(hits, _mm256_cmpeq_epi8(v, _mm256_set1_epi8(-12)));
        }
        let mask = _mm256_movemask_epi8(hits) as u32;
        if mask != 0 {
            return pos + mask.trailing_zeros() as usize;
        }
        pos += 32;
    }
    pos + portable::<WRITE>(&bytes[pos..])
}

#[cfg(test)]
mod tests {
    use super::*;
    fn verify<const WRITE: bool>(data: &[u8]) {
        let expected = tail::<WRITE>(data);
        assert_eq!(portable::<WRITE>(data), expected);
        assert_eq!(span::<WRITE>(data), expected);
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx2") {
            assert_eq!(unsafe { wide::<WRITE>(data) }, expected);
        }
        #[cfg(lumen_avx512)]
        if std::is_x86_feature_detected!("avx512bw") {
            assert_eq!(unsafe { wide512::<WRITE>(data) }, expected);
        }
    }
    #[test]
    fn all_byte_classes_match_scalar_at_block_boundaries() {
        for offset in [
            0, 1, 7, 15, 16, 17, 31, 32, 33, 47, 48, 63, 64, 79, 80, 81, 95, 96, 127, 128, 159,
            255, 256, 257, 319, 320,
        ] {
            for byte in 0..=255 {
                let mut bytes = [b'a'; 384];
                bytes[offset] = byte;
                for data in [&bytes[..=offset], &bytes[..]] {
                    verify::<false>(data);
                    verify::<true>(data);
                }
            }
        }
    }
}
