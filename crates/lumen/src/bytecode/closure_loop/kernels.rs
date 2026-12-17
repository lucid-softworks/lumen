//! 1024 terms at most. The largest product in a dispatch is i32 * 1023.
//! Prefix sums use at most three signed words per term and a triangular
//! weight <= 1024. Thus all original and regrouped sums stay below 2^53.
use super::{Binary, Kernel, Temps};
#[cfg(lumen_x64)]
use std::arch::x86_64::*;

impl Kernel {
    pub(super) fn reduce(&self, data: &[f64], arg: i32, t: &Temps) -> Option<i64> {
        let n = data.len() as i64;
        match self {
            Self::Retained(_) => None,
            Self::Sum {
                op,
                rhs,
                offset,
                prefix,
            } => {
                let y = rhs.get(arg, t);
                let base = prefix.map_or(0, |v| i64::from(v.get(arg, t)) * n);
                let count = if prefix.is_some() { n * (n + 1) / 2 } else { n };
                let bias = i64::from(offset.get(arg, t)) * count;
                let result: i64 = match op {
                    Binary::Mul => return None,
                    #[cfg(lumen_arm64)]
                    Binary::Xor => xor_sum(data, y, prefix.is_some()),
                    #[cfg(lumen_x64)]
                    Binary::Xor if is_x86_feature_detected!("avx2") => {
                        // SAFETY: CPU support checked, all lanes are exact i32.
                        unsafe {
                            if prefix.is_some() {
                                xor_sum::<true>(data, y)
                            } else {
                                xor_sum::<false>(data, y)
                            }
                        }
                    }
                    _ => data
                        .iter()
                        .enumerate()
                        .map(|(j, &x)| {
                            let weight = if prefix.is_some() { n - j as i64 } else { 1 };
                            op.apply(x as i32, y) * weight
                        })
                        .sum(),
                };
                Some(base + bias + result)
            }
            Self::Table(arms, mask) => {
                let mut choices = [(Binary::Add, 0); 16];
                for (dst, (op, rhs)) in choices.iter_mut().zip(arms) {
                    *dst = (*op, rhs.get(arg, t));
                }
                let mut total = 0;
                for (j, &x) in data.iter().enumerate() {
                    let (op, y) = choices[(x as i32 as u32 & mask) as usize];
                    total += op.apply(j as i32, y);
                }
                Some(total)
            }
        }
    }
}

// A sum of running sums is a dot product with descending weights. Widen
// before accumulating so no prefix can wrap, even for INT_MIN.
#[cfg(lumen_x64)]
#[target_feature(enable = "avx2")]
unsafe fn xor_sum<const PREFIX: bool>(data: &[f64], y: i32) -> i64 {
    let n = data.len() as i64;
    let mask = _mm_set1_epi32(y);
    let mut sum = _mm256_setzero_si256();
    let mut weights = _mm256_setr_epi64x(n, n - 1, n - 2, n - 3);
    let mut blocks = data.chunks_exact(4);
    for block in &mut blocks {
        let v = _mm256_cvttpd_epi32(_mm256_loadu_pd(block.as_ptr()));
        let v = _mm256_cvtepi32_epi64(_mm_xor_si128(v, mask));
        let term = if PREFIX {
            _mm256_mul_epi32(v, weights)
        } else {
            v
        };
        sum = _mm256_add_epi64(sum, term);
        weights = _mm256_sub_epi64(weights, _mm256_set1_epi64x(4));
    }
    let mut lanes = [0i64; 4];
    _mm256_storeu_si256(lanes.as_mut_ptr().cast(), sum);
    let mut total = lanes.into_iter().sum::<i64>();
    for (j, &x) in blocks.remainder().iter().rev().enumerate() {
        total += i64::from((x as i32) ^ y) * if PREFIX { j as i64 + 1 } else { 1 };
    }
    total
}

// Widen each exact pair before applying the descending prefix weights.
#[cfg(lumen_arm64)]
fn xor_sum(data: &[f64], y: i32, prefix: bool) -> i64 {
    use std::arch::aarch64::*;
    let mut pairs = data.chunks_exact(2);
    // SAFETY: NEON is part of the supported ARM64 ABI. Loads cover two
    // validated i32-valued doubles and each product fits in i64.
    unsafe {
        let n = data.len() as i32;
        let mask = vdup_n_s32(y);
        let mut weights = vld1_s32([n, n - 1].as_ptr());
        let mut sum = vdupq_n_s64(0);
        for pair in &mut pairs {
            let words = vmovn_s64(vcvtq_s64_f64(vld1q_f64(pair.as_ptr())));
            let x = veor_s32(words, mask);
            sum = if prefix {
                vmlal_s32(sum, x, weights)
            } else {
                vaddw_s32(sum, x)
            };
            weights = vsub_s32(weights, vdup_n_s32(2));
        }
        vaddvq_s64(sum)
            + pairs
                .remainder()
                .first()
                .map_or(0, |&v| i64::from((v as i32) ^ y))
    }
}
