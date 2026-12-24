//! Runtime-dispatched x86-64 checksum kernels. All loads are from complete chunks.
use std::arch::x86_64::*;

#[target_feature(enable = "avx2")]
pub(super) unsafe fn adler(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    let weights = _mm256_setr_epi8(
        32, 31, 30, 29, 28, 27, 26, 25, 24, 23, 22, 21, 20, 19, 18, 17, 16, 15, 14, 13, 12, 11, 10,
        9, 8, 7, 6, 5, 4, 3, 2, 1,
    );
    // Reduce modulo 65521 before the scalar sum of lanes could overflow.
    for chunk in data.chunks(5536) {
        let (blocks, remainder) = chunk.as_chunks::<32>();
        b += a * (blocks.len() * 32) as u32;
        let mut sum = _mm256_setzero_si256();
        let mut prior = sum;
        let mut weighted = sum;
        for block in blocks {
            let bytes = _mm256_loadu_si256(block.as_ptr().cast());
            prior = _mm256_add_epi32(prior, sum);
            sum = _mm256_add_epi32(sum, _mm256_sad_epu8(bytes, _mm256_setzero_si256()));
            let pairs = _mm256_maddubs_epi16(bytes, weights);
            weighted = _mm256_add_epi32(weighted, _mm256_madd_epi16(pairs, _mm256_set1_epi16(1)));
        }
        let total = _mm256_add_epi32(weighted, _mm256_slli_epi32(prior, 5));
        let lanes: [u32; 8] = std::mem::transmute(sum);
        a += lanes.iter().sum::<u32>();
        let lanes: [u32; 8] = std::mem::transmute(total);
        b += lanes.iter().sum::<u32>();
        for &byte in remainder {
            a += byte as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    b << 16 | a
}

// Reflected IEEE CRC-32 multipliers for advancing by a whole number
// of bits. Calculate at compile time to keep the polynomial explicit.
const fn multiplier(bits: usize) -> i64 {
    let mut v = 1u32;
    let mut i = 0;
    while i <= bits {
        v = (v >> 1) ^ if v & 1 == 0 { 0 } else { 0xedb88320 };
        i += 1;
    }
    (v as i64) << 1
}

#[target_feature(enable = "pclmulqdq")]
unsafe fn fold(v: __m128i, k: __m128i) -> __m128i {
    _mm_xor_si128(
        _mm_clmulepi64_si128(v, k, 0),
        _mm_clmulepi64_si128(v, k, 0x11),
    )
}

#[target_feature(enable = "pclmulqdq")]
pub(super) unsafe fn crc(seed: u32, data: &[u8]) -> u32 {
    let k512 = _mm_set_epi64x(const { multiplier(448) }, const { multiplier(512) });
    let (chunks, remainder) = data.as_chunks::<64>();
    let (first, chunks) = chunks.split_first().unwrap();
    let mut lanes = [_mm_setzero_si128(); 4];
    for i in 0..4 {
        lanes[i] = _mm_loadu_si128(first.as_ptr().add(i * 16).cast());
    }
    lanes[0] = _mm_xor_si128(lanes[0], _mm_cvtsi32_si128(!seed as i32));
    for chunk in chunks {
        for i in 0..4 {
            let bytes = _mm_loadu_si128(chunk.as_ptr().add(i * 16).cast());
            lanes[i] = _mm_xor_si128(fold(lanes[i], k512), bytes);
        }
    }
    finish(lanes, remainder)
}

// VPCLMULQDQ operates independently in the two 128-bit halves. Use
// inline assembly for this single instruction on Rust 1.82.
#[target_feature(enable = "avx2,pclmulqdq")]
pub(super) unsafe fn crc_wide(seed: u32, data: &[u8]) -> u32 {
    let k1024 = _mm256_broadcastsi128_si256(_mm_set_epi64x(
        const { multiplier(960) },
        const { multiplier(1024) },
    ));
    let (chunks, remainder) = data.as_chunks::<128>();
    let (first, chunks) = chunks.split_first().unwrap();
    let mut lanes = [_mm256_setzero_si256(); 4];
    for i in 0..4 {
        lanes[i] = _mm256_loadu_si256(first.as_ptr().add(i * 32).cast());
    }
    lanes[0] = _mm256_xor_si256(
        lanes[0],
        _mm256_setr_epi32(!seed as i32, 0, 0, 0, 0, 0, 0, 0),
    );
    for chunk in chunks {
        for i in 0..4 {
            let lo: __m256i;
            let hi: __m256i;
            std::arch::asm!(
                "vpclmulqdq {lo:y}, {v:y}, {k:y}, 0",
                "vpclmulqdq {hi:y}, {v:y}, {k:y}, 17",
                lo = out(ymm_reg) lo, hi = lateout(ymm_reg) hi,
                v = in(ymm_reg) lanes[i], k = in(ymm_reg) k1024,
                options(pure,nomem,nostack,preserves_flags)
            );
            let bytes = _mm256_loadu_si256(chunk.as_ptr().add(i * 32).cast());
            lanes[i] = _mm256_xor_si256(_mm256_xor_si256(lo, hi), bytes);
        }
    }
    let k512 = _mm_set_epi64x(const { multiplier(448) }, const { multiplier(512) });
    let halves: [__m128i; 8] = std::mem::transmute(lanes);
    let mut reduced = [_mm_setzero_si128(); 4];
    for i in 0..4 {
        reduced[i] = _mm_xor_si128(fold(halves[i], k512), halves[i + 4]);
    }
    finish(reduced, remainder)
}

#[target_feature(enable = "pclmulqdq")]
pub(super) unsafe fn crc512<const COPY: bool>(seed: u32, data: &[u8], target: *mut u8) -> u32 {
    let k = _mm_set_epi64x(const { multiplier(1984) }, const { multiplier(2048) });
    let mut wide = [_mm_setzero_si128(); 16];
    let full = data.len() & !255;
    if COPY {
        std::ptr::copy_nonoverlapping(data.as_ptr(), target, 256);
        std::ptr::copy_nonoverlapping(data.as_ptr().add(full), target.add(full), data.len() - full);
    }
    // SAFETY: dispatch requires AVX-512F and VPCLMULQDQ and at least
    // two 256-byte groups. Load exactly those groups, then spill the
    // sixteen 128-bit residues for the shared reduction. Explicit XMM
    // clobbers cover the corresponding full ZMM registers on Rust 1.82.
    std::arch::asm!(
        "vbroadcasti32x4 zmm4, [{k}]",
        "vmovd xmm0, {seed:e}",
        "vpxord zmm0, zmm0, [{src}]",
        "vmovdqu64 zmm1, [{src}+64]",
        "vmovdqu64 zmm2, [{src}+128]",
        "vmovdqu64 zmm3, [{src}+192]",
        "add {src}, 256",
        "2:",
        "vpclmulqdq zmm5, zmm0, zmm4, 0",
        "vpclmulqdq zmm6, zmm1, zmm4, 0",
        "vpclmulqdq zmm7, zmm2, zmm4, 0",
        "vpclmulqdq zmm8, zmm3, zmm4, 0",
        "vpclmulqdq zmm0, zmm0, zmm4, 17",
        "vpclmulqdq zmm1, zmm1, zmm4, 17",
        "vpclmulqdq zmm2, zmm2, zmm4, 17",
        "vpclmulqdq zmm3, zmm3, zmm4, 17",
        ".if {copy}",
        "vmovdqu64 zmm9, [{src}+0]",
        "vmovdqu64 zmm10, [{src}+64]",
        "vmovdqu64 zmm11, [{src}+128]",
        "vmovdqu64 zmm12, [{src}+192]",
        "vpternlogd zmm0, zmm5, zmm9, 0x96",
        "vpternlogd zmm1, zmm6, zmm10, 0x96",
        "vpternlogd zmm2, zmm7, zmm11, 0x96",
        "vpternlogd zmm3, zmm8, zmm12, 0x96",
        "vmovdqu64 [{target}+256], zmm9",
        "vmovdqu64 [{target}+320], zmm10",
        "vmovdqu64 [{target}+384], zmm11",
        "vmovdqu64 [{target}+448], zmm12",
        "add {target}, 256",
        ".else",
        "vpternlogd zmm0, zmm5, [{src}+0], 0x96",
        "vpternlogd zmm1, zmm6, [{src}+64], 0x96",
        "vpternlogd zmm2, zmm7, [{src}+128], 0x96",
        "vpternlogd zmm3, zmm8, [{src}+192], 0x96",
        ".endif",
        "add {src}, 256",
        "cmp {src}, {end}",
        "jb 2b",
        "vmovdqu64 [{dst}], zmm0",
        "vmovdqu64 [{dst}+64], zmm1",
        "vmovdqu64 [{dst}+128], zmm2",
        "vmovdqu64 [{dst}+192], zmm3",
        copy=const COPY as usize,target=inout(reg) target=>_,
        out("xmm9") _,out("xmm10") _,out("xmm11") _,out("xmm12") _,
        src=inout(reg) data.as_ptr()=>_, end=in(reg) data.as_ptr().add(full),
        seed=in(reg) !seed, k=in(reg) &k, dst=in(reg) wide.as_mut_ptr(),
        out("xmm0") _,out("xmm1") _,out("xmm2") _,out("xmm3") _,
        out("xmm4") _,out("xmm5") _,out("xmm6") _,out("xmm7") _,out("xmm8") _,
        options(nostack)
    );
    let k1024 = _mm_set_epi64x(const { multiplier(960) }, const { multiplier(1024) });

    let mut halves = [_mm_setzero_si128(); 8];
    for i in 0..8 {
        halves[i] = _mm_xor_si128(fold(wide[i], k1024), wide[i + 8]);
    }
    let k512 = _mm_set_epi64x(const { multiplier(448) }, const { multiplier(512) });

    let mut reduced = [_mm_setzero_si128(); 4];
    for i in 0..4 {
        reduced[i] = _mm_xor_si128(fold(halves[i], k512), halves[i + 4]);
    }
    finish(reduced, &data[full..])
}

#[target_feature(enable = "pclmulqdq")]
unsafe fn finish(lanes: [__m128i; 4], rest: &[u8]) -> u32 {
    let k128 = _mm_set_epi64x(const { multiplier(64) }, const { multiplier(128) });
    let k256 = _mm_set_epi64x(const { multiplier(192) }, const { multiplier(256) });
    let a = _mm_xor_si128(fold(lanes[0], k256), lanes[2]);
    let b = _mm_xor_si128(fold(lanes[1], k256), lanes[3]);
    let mut v = _mm_xor_si128(fold(a, k128), b);
    let (tail, remainder) = rest.as_chunks::<16>();
    for bytes in tail {
        v = _mm_xor_si128(fold(v, k128), _mm_loadu_si128(bytes.as_ptr().cast()));
    }
    let bytes: [u8; 16] = std::mem::transmute(v);
    let reduced = super::crc_scalar(u32::MAX, &bytes);
    super::crc_scalar(reduced, remainder)
}

#[cfg(lumen_avx512)]
#[clippy::msrv = "1.89.0"]
#[target_feature(enable = "avx512f,avx512vnni")]
pub(super) unsafe fn adler_vnni(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    // Weights 127..0 fit signed bytes. Add the unweighted sum once
    // to recover the Adler weights 128..1.
    const WEIGHTS: [u8; 128] = {
        let mut w = [0; 128];
        let mut i = 0;
        while i < 128 {
            w[i] = 127 - i as u8;
            i += 1;
        }
        w
    };
    let high = _mm512_loadu_si512(WEIGHTS.as_ptr().cast());
    let low = _mm512_loadu_si512(WEIGHTS.as_ptr().add(64).cast());
    let ones = _mm512_set1_epi32(0x01010101);
    // 43 full pairs of vectors stay within Adler's 5552-byte limit.
    for chunk in data.chunks(5504) {
        let (blocks, tail) = chunk.as_chunks::<128>();
        b += a * (blocks.len() * 128) as u32;
        let zero = _mm512_setzero_si512();
        let (mut x, mut y, mut left, mut right, mut prior) = (zero, zero, zero, zero, zero);
        for block in blocks {
            let l = _mm512_loadu_si512(block.as_ptr().cast());
            let r = _mm512_loadu_si512(block.as_ptr().add(64).cast());
            prior = _mm512_add_epi32(prior, _mm512_add_epi32(x, y));
            x = _mm512_dpbusd_epi32(x, l, ones);
            y = _mm512_dpbusd_epi32(y, r, ones);
            left = _mm512_dpbusd_epi32(left, l, high);
            right = _mm512_dpbusd_epi32(right, r, low);
        }
        let sum = _mm512_reduce_add_epi32(_mm512_add_epi32(x, y)) as u32;
        let total = _mm512_add_epi32(_mm512_add_epi32(left, right), _mm512_slli_epi32(prior, 7));
        a += sum;
        b += sum + _mm512_reduce_add_epi32(total) as u32;
        for &byte in tail {
            a += byte as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    b << 16 | a
}
