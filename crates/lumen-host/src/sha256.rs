//! SHA-256 (FIPS 180-4), shared by Web Crypto and Node.

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::default();
    hash.update(data);
    hash.finalize()
}

#[derive(Clone)]
pub struct Sha256 {
    h: [u32; 8],
    tail: [u8; 64],
    len: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            tail: [0; 64],
            len: 0,
        }
    }
}

impl Sha256 {
    pub fn update(&mut self, mut data: &[u8]) {
        let used = self.len as usize % 64;
        self.len = self.len.wrapping_add(data.len() as u64);
        if used > 0 {
            let n = data.len().min(64 - used);
            self.tail[used..used + n].copy_from_slice(&data[..n]);
            if used + n < 64 {
                return;
            }
            compress(&mut self.h, &self.tail);
            data = &data[n..];
        }
        let full = data.len() / 64 * 64;
        compress(&mut self.h, &data[..full]);
        self.tail[..data.len() - full].copy_from_slice(&data[full..]);
    }

    pub fn finalize(mut self) -> [u8; 32] {
        let used = self.len as usize % 64;
        self.tail[used] = 0x80;
        self.tail[used + 1..].fill(0);
        if used >= 56 {
            compress(&mut self.h, &self.tail);
            self.tail.fill(0);
        }
        self.tail[56..].copy_from_slice(&self.len.wrapping_mul(8).to_be_bytes());
        compress(&mut self.h, &self.tail);
        let mut out = [0u8; 32];
        for (chunk, word) in out.chunks_exact_mut(4).zip(self.h) {
            chunk.copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

fn compress(h: &mut [u32; 8], msg: &[u8]) {
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("sha") && std::is_x86_feature_detected!("ssse3") {
        // SAFETY: both instruction sets were checked on this CPU.
        return unsafe { compress_sha(h, msg) };
    }
    portable(h, msg)
}

fn portable(h: &mut [u32; 8], msg: &[u8]) {
    let mut w = [0u32; 64];
    for block in msg.chunks_exact(64) {
        for (i, word) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (v, add) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *v = v.wrapping_add(add);
        }
    }
}

// SHA256RNDS2 takes the working state in two groups of four words,
// ordered ABEF and CDGH (most significant lane first).
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sha,ssse3")]
unsafe fn compress_sha(h: &mut [u32; 8], msg: &[u8]) {
    use std::arch::x86_64::*;
    let mut abef = _mm_set_epi32(h[0] as i32, h[1] as i32, h[4] as i32, h[5] as i32);
    let mut cdgh = _mm_set_epi32(h[2] as i32, h[3] as i32, h[6] as i32, h[7] as i32);
    let swap = _mm_setr_epi8(3, 2, 1, 0, 7, 6, 5, 4, 11, 10, 9, 8, 15, 14, 13, 12);
    for block in msg.chunks_exact(64) {
        let saved = (abef, cdgh);
        let mut w = [_mm_setzero_si128(); 4];
        for i in 0..16 {
            let j = i % 4;
            w[j] = if i < 4 {
                // Each load covers one complete 16-byte group of this block.
                _mm_shuffle_epi8(_mm_loadu_si128(block.as_ptr().add(16 * i).cast()), swap)
            } else {
                let lo = _mm_sha256msg1_epu32(w[j], w[(j + 1) % 4]);
                let mid = _mm_alignr_epi8::<4>(w[(j + 3) % 4], w[(j + 2) % 4]);
                _mm_sha256msg2_epu32(_mm_add_epi32(lo, mid), w[(j + 3) % 4])
            };
            // Four of the 64 round constants per iteration.
            let wk = _mm_add_epi32(w[j], _mm_loadu_si128(K.as_ptr().add(4 * i).cast()));
            cdgh = _mm_sha256rnds2_epu32(cdgh, abef, wk);
            abef = _mm_sha256rnds2_epu32(abef, cdgh, _mm_srli_si128::<8>(wk));
        }
        abef = _mm_add_epi32(abef, saved.0);
        cdgh = _mm_add_epi32(cdgh, saved.1);
    }
    let mut lanes = [0u32; 8];
    _mm_storeu_si128(lanes.as_mut_ptr().cast(), abef);
    _mm_storeu_si128(lanes.as_mut_ptr().add(4).cast(), cdgh);
    *h = [
        lanes[3], lanes[2], lanes[7], lanes[6], lanes[1], lanes[0], lanes[5], lanes[4],
    ];
}
#[cfg(test)]
mod tests {
    #[test]
    fn streaming_boundaries() {
        let data: Vec<u8> = (0..513).map(|n| n as u8).collect();
        let mut expected = Sha256::default().h;
        portable(&mut expected, &data[..512]);
        let mut hash = Sha256::default();
        hash.update(&data[..512]);
        assert_eq!(hash.h, expected);
        for end in [55, 56, 63, 64, 65, 119, 120, 128, 513] {
            for split in 0..=end {
                let mut hash = Sha256::default();
                hash.update(&data[..split]);
                hash.update(&data[split..end]);
                assert_eq!(hash.finalize(), sha256(&data[..end]));
            }
        }
    }
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn fips_vectors() {
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha256(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // Multi-block (>64 bytes).
        assert_eq!(
            hex(&sha256(&[b'a'; 1000])),
            "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3"
        );
    }
}
