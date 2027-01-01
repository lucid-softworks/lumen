//! Incremental Node digests. Keep only a partial block between calls. HMAC
//! snapshots the keyed inner and outer states so KDF rounds can reuse them.
use lumen_host::{sha1::Sha1, sha256::Sha256, sha512::Sha512};

#[derive(Clone)]
enum Hash {
    Md5(Md5),
    Sha1(Sha1),
    Sha256(Sha256),
    Sha512(Sha512),
}

impl Hash {
    fn new(id: u32) -> Self {
        match id {
            0 => Self::Md5(Md5::default()),
            1 => Self::Sha1(Sha1::default()),
            2 => Self::Sha256(Sha256::default()),
            _ => Self::Sha512(Sha512::new(id - 3)),
        }
    }

    fn update(&mut self, input: &[u8]) {
        match self {
            Self::Md5(h) => h.update(input),
            Self::Sha1(h) => h.update(input),
            Self::Sha256(h) => h.update(input),
            Self::Sha512(h) => h.update(input),
        }
    }

    fn finish(self) -> Vec<u8> {
        match self {
            Self::Md5(h) => h.finalize().to_vec(),
            Self::Sha1(h) => h.finalize().to_vec(),
            Self::Sha256(h) => h.finalize().to_vec(),
            Self::Sha512(h) => h.finalize(),
        }
    }
}

#[derive(Clone)]
pub(super) struct Digest {
    inner: Hash,
    outer: Option<Hash>,
}

impl Digest {
    pub(super) fn new(id: u32, key: Option<&[u8]>) -> Self {
        let mut inner = Hash::new(id);
        let Some(key) = key else {
            return Self { inner, outer: None };
        };
        let mut outer = inner.clone();
        let mut block = [0; 128];
        let pad = &mut block[..if id >= 3 { 128 } else { 64 }];
        if key.len() > pad.len() {
            let mut hash = inner.clone();
            hash.update(key);
            let short = hash.finish();
            pad[..short.len()].copy_from_slice(&short);
        } else {
            pad[..key.len()].copy_from_slice(key);
        }
        for b in &mut *pad {
            *b ^= 0x36;
        }
        inner.update(pad);
        for b in &mut *pad {
            *b ^= 0x36 ^ 0x5c;
        }
        outer.update(pad);
        Self {
            inner,
            outer: Some(outer),
        }
    }

    pub(super) fn update(&mut self, input: &[u8]) {
        self.inner.update(input);
    }

    pub(super) fn finalize(self) -> Vec<u8> {
        let digest = self.inner.finish();
        if let Some(mut outer) = self.outer {
            outer.update(&digest);
            outer.finish()
        } else {
            digest
        }
    }

    fn mac(&self, parts: &[&[u8]]) -> Vec<u8> {
        let mut state = self.clone();
        for part in parts {
            state.update(part);
        }
        state.finalize()
    }
}

pub(super) fn pbkdf2(id: u32, password: &[u8], salt: &[u8], rounds: u32, out: &mut [u8]) {
    let hmac = Digest::new(id, Some(password));
    let size = hmac.clone().finalize().len();
    for (i, block) in out.chunks_mut(size).enumerate() {
        let mut u = hmac.mac(&[salt, &(i as u32 + 1).to_be_bytes()]);
        block.copy_from_slice(&u[..block.len()]);
        for _ in 1..rounds {
            u = hmac.mac(&[&u]);
            for (byte, next) in block.iter_mut().zip(&u) {
                *byte ^= next;
            }
        }
    }
}

pub(super) fn hkdf(id: u32, ikm: &[u8], salt: &[u8], info: &[u8], out: &mut [u8]) {
    let prk = Digest::new(id, Some(salt)).mac(&[ikm]);
    let expand = Digest::new(id, Some(&prk));
    let mut prev = Vec::new();
    for (i, block) in out.chunks_mut(prk.len()).enumerate() {
        prev = expand.mac(&[&prev, info, &[i as u8 + 1]]);
        block.copy_from_slice(&prev[..block.len()]);
    }
}

// Legacy MD5 compatibility, ported from the Node shim.
use lumen_host::blocks::Blocks;

#[derive(Clone)]
struct Md5 {
    h: [u32; 4],
    blocks: Blocks<64>,
}
impl Default for Md5 {
    fn default() -> Self {
        Self {
            h: [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476],
            blocks: Blocks::default(),
        }
    }
}
impl Md5 {
    fn update(&mut self, data: &[u8]) {
        self.blocks
            .update(data, |block| compress(&mut self.h, block));
    }
    fn finalize(mut self) -> [u8; 16] {
        self.blocks.finish(
            |bits| (bits as u64).to_le_bytes(),
            |block| compress(&mut self.h, block),
        );
        let mut out = [0; 16];
        for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(self.h) {
            *chunk = word.to_le_bytes();
        }
        out
    }
}
fn compress(h: &mut [u32; 4], block: &[u8; 64]) {
    const S: [u32; 16] = [7, 12, 17, 22, 5, 9, 14, 20, 4, 11, 16, 23, 6, 10, 15, 21];
    // RFC 1321 table T, fixed here to avoid platform-dependent sin rounding.
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x2441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x4881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let m = (*block.as_chunks::<4>().0.first_chunk::<16>().unwrap()).map(u32::from_le_bytes);
    let [mut a, mut b, mut c, mut d] = *h;
    for (i, k) in K.into_iter().enumerate() {
        let (f, g) = match i {
            0..=15 => ((b & c) | (!b & d), i),
            16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
            32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
            _ => (c ^ (b | !d), (7 * i) % 16),
        };
        let v = a.wrapping_add(f).wrapping_add(k).wrapping_add(m[g]);
        (a, b, c, d) = (
            d,
            b.wrapping_add(v.rotate_left(S[(i / 16) * 4 + i % 4])),
            b,
            c,
        );
    }
    for (word, add) in h.iter_mut().zip([a, b, c, d]) {
        *word = word.wrapping_add(add);
    }
}
