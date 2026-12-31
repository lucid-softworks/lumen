//! Find the first byte requiring the scalar JSON string decoder/encoder.
//! The input is already valid UTF-8. Output also stops on F4, the lead
//! byte of plane-16 surrogate encodings. Never read past a slice boundary.
#[inline]
fn tail<const WRITE: bool>(bytes: &[u8]) -> usize {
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
            if bytes.len() - pos >= 64 && std::is_x86_feature_detected!("avx2") {
                // SAFETY: runtime detection above includes operating system support.
                return pos + unsafe { wide::<WRITE>(&bytes[pos..]) };
            }
        }
        pos + tail::<WRITE>(&bytes[pos..])
    }
    #[cfg(not(target_arch = "x86_64"))]
    tail::<WRITE>(bytes)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn wide<const WRITE: bool>(bytes: &[u8]) -> usize {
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
    pos + tail::<WRITE>(&bytes[pos..])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_byte_classes_match_scalar_at_block_boundaries() {
        for offset in [
            0, 1, 7, 15, 16, 17, 31, 32, 33, 47, 48, 63, 64, 79, 80, 81, 95, 96, 127, 128, 159,
        ] {
            for byte in 0..=255 {
                let mut bytes = [b'a'; 192];
                bytes[offset] = byte;
                for data in [&bytes[..=offset], &bytes[..]] {
                    assert_eq!(span::<false>(data), tail::<false>(data));
                    assert_eq!(span::<true>(data), tail::<true>(data));
                }
            }
        }
    }
}
