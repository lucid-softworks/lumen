//! RFC 8032 Ed25519, ported from the BigInt implementation in crypto.js.
//! The extended Edwards coordinates and signing equations are unchanged.
//! No constant-time guarantee is made for this implementation.
use super::{sha512_core, sha512_variant};
use std::ops::{Add, Mul, Sub};
use std::sync::OnceLock;

const MASK: u64 = (1 << 51) - 1;
#[derive(Clone, Copy)]
struct F([u64; 5]);
const ZERO: F = F([0; 5]);
const ONE: F = F([1, 0, 0, 0, 0]);
const D: F = F([
    929955233495203,
    466365720129213,
    1662059464998953,
    2033849074728123,
    1442794654840575,
]);
const SQRT_M1: F = F([
    1718705420411056,
    234908883556509,
    2233514472574048,
    2117202627021982,
    765476049583133,
]);

// Five radix-2^51 limbs modulo 2^255-19. Sums and differences are
// consumed by a product before another addition; 128-bit products have
// room for five terms, including the 19 multiplier for wrapped limbs.
impl Add for F {
    type Output = Self;
    fn add(self, b: Self) -> Self {
        Self(std::array::from_fn(|i| self.0[i] + b.0[i]))
    }
}
impl Sub for F {
    type Output = Self;
    fn sub(self, b: Self) -> Self {
        let twice_p = [2 * (MASK - 18), 2 * MASK, 2 * MASK, 2 * MASK, 2 * MASK];
        Self(std::array::from_fn(|i| self.0[i] + twice_p[i] - b.0[i]))
    }
}
impl Mul for F {
    type Output = Self;
    #[inline]
    fn mul(self, b: Self) -> Self {
        let a = self.0;
        let b = b.0;
        let mut t = [0u128; 5];
        for i in 0..5 {
            for j in 0..5 {
                let v = if i + j >= 5 { a[i] * 19 } else { a[i] };
                t[(i + j) % 5] += v as u128 * b[j] as u128;
            }
        }
        let mut r = [0; 5];
        for i in 0..4 {
            r[i] = t[i] as u64 & MASK;
            t[i + 1] += t[i] >> 51;
        }
        r[4] = t[4] as u64 & MASK;
        r[0] += 19 * (t[4] >> 51) as u64;
        r[1] += r[0] >> 51;
        r[0] &= MASK;
        Self(r)
    }
}
impl F {
    fn square(self) -> Self {
        self * self
    }
    fn squares(mut self, n: usize) -> Self {
        for _ in 0..n {
            self = self.square();
        }
        self
    }
    // z^(2^252-3), shared by square root recovery and inversion.
    fn pow252(self) -> Self {
        let z2 = self.square();
        let z9 = z2.squares(2) * self;
        let p5 = (z9 * z2).square() * z9;
        let p10 = p5.squares(5) * p5;
        let p20 = p10.squares(10) * p10;
        let p40 = p20.squares(20) * p20;
        let p50 = p40.squares(10) * p10;
        let p100 = p50.squares(50) * p50;
        let p200 = p100.squares(100) * p100;
        (p200.squares(50) * p50).squares(2) * self
    }
    fn inverse(self) -> Self {
        self.pow252().squares(3) * self.square() * self
    }
    fn encode(self) -> [u8; 32] {
        let mut a = self.0;
        // Propagate the small carry left in limb 1 by multiplication.
        for _ in 0..2 {
            for i in 0..4 {
                a[i + 1] += a[i] >> 51;
                a[i] &= MASK;
            }
            a[0] += 19 * (a[4] >> 51);
            a[4] &= MASK;
        }
        // Adding 19 overflows the top limb exactly when a >= p.
        let mut carry = 19;
        for x in a {
            carry = (x + carry) >> 51;
        }
        carry *= 19;
        let mut bytes = [0; 32];
        for (i, x) in a.into_iter().enumerate() {
            let word = x + carry;
            carry = word >> 51;
            let shifted = (word & MASK) << (i * 51 % 8);
            for (j, v) in shifted.to_le_bytes().iter().enumerate() {
                if i * 51 / 8 + j < 32 {
                    bytes[i * 51 / 8 + j] |= *v;
                }
            }
        }
        bytes
    }
    fn decode(bytes: &[u8; 32]) -> Self {
        Self(std::array::from_fn(|i| {
            let start = (51 * i / 8).min(24);
            (u64::from_le_bytes(bytes[start..start + 8].try_into().unwrap())
                >> (51 * i - start * 8))
                & MASK
        }))
    }
}

#[derive(Clone, Copy)]
struct Point {
    x: F,
    y: F,
    z: F,
    t: F,
}
const ID: Point = Point {
    x: ZERO,
    y: ONE,
    z: ONE,
    t: ZERO,
};
// Cached addend (Y-X, Y+X, 2Z, 2dT).
#[derive(Clone, Copy)]
struct Cached([F; 4]);
impl Point {
    fn affine(x: F, y: F) -> Self {
        Self {
            x,
            y,
            z: ONE,
            t: x * y,
        }
    }
    fn cached(self) -> Cached {
        Cached([
            self.y - self.x,
            self.y + self.x,
            self.z + self.z,
            self.t * (D + D),
        ])
    }
    fn add(self, q: Cached) -> Self {
        let a = (self.y - self.x) * q.0[0];
        let b = (self.y + self.x) * q.0[1];
        let c = self.t * q.0[3];
        let d = self.z * q.0[2];
        let (e, f, g, h) = (b - a, d - c, d + c, b + a);
        Self {
            x: e * f,
            y: g * h,
            z: f * g,
            t: e * h,
        }
    }
    fn double(self) -> Self {
        self.add(self.cached())
    }
    fn encode(self) -> [u8; 32] {
        let iz = self.z.inverse();
        let mut out = (self.y * iz).encode();
        out[31] |= ((self.x * iz).encode()[0] & 1) << 7;
        out
    }
    fn decode(mut bytes: [u8; 32]) -> Option<Self> {
        let sign = bytes[31] >> 7;
        bytes[31] &= 127;
        let y = F::decode(&bytes);
        if y.encode() != bytes {
            return None;
        }
        let y2 = y.square();
        let u = y2 - ONE;
        let v = D * y2 + ONE;
        // RFC 8032 section 5.1.3: recover x from u/v.
        let v3 = v.square() * v;
        let mut x = (u * v3) * (u * v3.square() * v).pow252();
        if (v * x.square()).encode() != u.encode() {
            x = x * SQRT_M1;
            if (v * x.square()).encode() != u.encode() {
                return None;
            }
        }
        if x.encode()[0] & 1 != sign {
            x = (ZERO - x) * ONE;
        }
        let p = Self::affine(x, y);
        if p.encode() != with_sign(bytes, sign) {
            return None;
        }
        let eight = p.double().double().double();
        if eight.x.encode() == [0; 32] && eight.y.encode() == eight.z.encode() {
            return None;
        }
        Some(p)
    }
}
fn with_sign(mut bytes: [u8; 32], sign: u8) -> [u8; 32] {
    bytes[31] |= sign << 7;
    bytes
}

// Each row holds multiples 1 through 8 of 256^i P. Signed radix-16
// digits let the odd and even halves share the same rows.
struct Table(Vec<[Cached; 8]>);
impl Table {
    fn new(mut p: Point) -> Self {
        let mut rows = Vec::with_capacity(32);
        for _ in 0..32 {
            let first = p.cached();
            let mut multiple = p;
            rows.push(std::array::from_fn(|i| {
                if i != 0 {
                    multiple = multiple.add(first);
                }
                multiple.cached()
            }));
            p = multiple;
            for _ in 0..5 {
                p = p.double();
            }
        }
        Self(rows)
    }
    fn base() -> &'static Self {
        static BASE: OnceLock<Table> = OnceLock::new();
        BASE.get_or_init(|| {
            Self::new(Point::affine(
                F([
                    1738742601995546,
                    1146398526822698,
                    2070867633025821,
                    562264141797630,
                    587772402128613,
                ]),
                F([
                    1801439850948184,
                    1351079888211148,
                    450359962737049,
                    900719925474099,
                    1801439850948198,
                ]),
            ))
        })
    }
    fn digits(s: &[u8; 32]) -> [i8; 64] {
        let mut d = [0i8; 64];
        for (i, b) in s.iter().enumerate() {
            d[2 * i] = (b & 15) as i8;
            d[2 * i + 1] = (b >> 4) as i8;
        }
        for i in 0..63 {
            let carry = (d[i] + 8) >> 4;
            d[i] -= carry * 16;
            d[i + 1] += carry;
        }
        d
    }
    fn mul(&self, s: &[u8; 32], secret: bool) -> Point {
        let d = Self::digits(s);
        let mut p = ID;
        for half in [1, 0] {
            if half == 0 {
                for _ in 0..4 {
                    p = p.double();
                }
            }
            for (i, row) in self.0.iter().enumerate() {
                let digit = d[2 * i + half];
                let index = digit.unsigned_abs() as usize;
                let mut q = if secret {
                    // Scan the entire row for secret scalars.
                    let mut selected = Cached([ONE, ONE, F([2, 0, 0, 0, 0]), ZERO]);
                    for (j, entry) in row.iter().enumerate() {
                        let mask = 0u64.wrapping_sub((index == j + 1) as u64);
                        for k in 0..4 {
                            for l in 0..5 {
                                let dst = &mut selected.0[k].0[l];
                                *dst ^= mask & (*dst ^ entry.0[k].0[l]);
                            }
                        }
                    }
                    selected
                } else {
                    if index == 0 {
                        continue;
                    }
                    row[index - 1]
                };
                let sign = (digit as i64 >> 63) as u64;
                let neg = ZERO - q.0[3];
                for k in 0..5 {
                    let swap = sign & (q.0[0].0[k] ^ q.0[1].0[k]);
                    q.0[0].0[k] ^= swap;
                    q.0[1].0[k] ^= swap;
                    q.0[3].0[k] ^= sign & (q.0[3].0[k] ^ neg.0[k]);
                }
                p = p.add(q);
            }
        }
        p
    }
}

const L: [u64; 4] = [0x5812631a5cf5d3ed, 0x14def9dea2f79cd6, 0, 1 << 60];
fn words(bytes: &[u8]) -> [u64; 4] {
    std::array::from_fn(|i| u64::from_le_bytes(bytes[8 * i..8 * i + 8].try_into().unwrap()))
}

fn add_product(out: &mut [u64], a: &[u64], b: &[u64]) {
    for (i, &x) in a.iter().enumerate() {
        let mut carry = 0u128;
        for (j, &y) in b.iter().enumerate() {
            carry += x as u128 * y as u128 + out[i + j] as u128;
            out[i + j] = carry as u64;
            carry >>= 64;
        }
        out[i + b.len()] = carry as u64;
    }
}

fn subtract(a: [u64; 5], b: &[u64]) -> ([u64; 5], u64) {
    let mut borrow = 0;
    let diff = std::array::from_fn(|i| {
        let (x, b1) = a[i].overflowing_sub(b[i]);
        let (x, b2) = x.overflowing_sub(borrow);
        borrow = (b1 | b2) as u64;
        x
    });
    (diff, borrow)
}

// Barrett reduction with four 64-bit limbs. The reciprocal is floor(2^512/L).
// The approximate quotient is at most two below the true quotient, so
// the low five limbs suffice for the remainder and both corrections.
fn reduce(input: [u64; 8]) -> [u8; 32] {
    const MU: [u64; 5] = [
        0xed9ce5a30a2c131b,
        0x2106215d086329a7,
        0xffffffffffffffeb,
        u64::MAX,
        15,
    ];
    let mut product = [0; 10];
    add_product(&mut product, &input[3..], &MU);
    let mut multiple = [0; 9];
    add_product(&mut multiple, &product[5..], &L);
    let (mut r, _) = subtract(input[..5].try_into().unwrap(), &multiple);
    for _ in 0..2 {
        let (diff, borrow) = subtract(r, &[L[0], L[1], L[2], L[3], 0]);
        let mask = borrow.wrapping_neg();
        for i in 0..5 {
            r[i] = (r[i] & mask) | (diff[i] & !mask);
        }
    }
    std::array::from_fn(|i| (r[i / 8] >> (8 * (i % 8))) as u8)
}
fn challenge(parts: &[&[u8]]) -> [u8; 32] {
    let h = sha512_core(&parts.concat(), sha512_variant(0).0, 64);
    let mut wide = [0; 8];
    wide[..4].copy_from_slice(&words(&h));
    wide[4..].copy_from_slice(&words(&h[32..]));
    reduce(wide)
}

pub(super) struct SigningKey {
    a: [u64; 4],
    prefix: [u8; 32],
    pub(super) public: [u8; 32],
}
impl SigningKey {
    pub(super) fn new(seed: &[u8; 32]) -> Self {
        let mut h = sha512_core(seed, sha512_variant(0).0, 64);
        h[0] &= 248;
        h[31] = (h[31] & 63) | 64;
        let public = Table::base()
            .mul(h[..32].try_into().unwrap(), true)
            .encode();
        Self {
            a: words(&h),
            prefix: h[32..].try_into().unwrap(),
            public,
        }
    }
    pub(super) fn sign(&self, msg: &[u8]) -> [u8; 64] {
        let r = challenge(&[&self.prefix, msg]);
        let encoded = Table::base().mul(&r, true).encode();
        let k = words(&challenge(&[&encoded, &self.public, msg]));
        let mut sum = [0; 8];
        sum[..4].copy_from_slice(&words(&r));
        add_product(&mut sum, &k, &self.a);
        let mut sig = [0; 64];
        sig[..32].copy_from_slice(&encoded);
        sig[32..].copy_from_slice(&reduce(sum));
        sig
    }
}

pub(super) struct Verifier {
    public: [u8; 32],
    negative: Table,
}
impl Verifier {
    pub(super) fn new(public: [u8; 32]) -> Option<Self> {
        let p = Point::decode(public)?;
        Some(Self {
            public,
            negative: Table::new(Point::affine((ZERO - p.x) * ONE, p.y)),
        })
    }
    pub(super) fn verify(&self, msg: &[u8], sig: &[u8]) -> bool {
        if sig.len() != 64 {
            return false;
        }
        let s: &[u8; 32] = sig[32..].try_into().unwrap();
        if words(s).iter().rev().cmp(L.iter().rev()).is_ge() {
            return false;
        }
        let k = challenge(&[&sig[..32], &self.public, msg]);
        // Comparing the canonical encoding of [S]B - [k]A with R also
        // validates R without needing a second point decompression.
        let r = Table::base()
            .mul(s, false)
            .add(self.negative.mul(&k, false).cached());
        r.encode() == sig[..32]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes<const N: usize>(hex: &str) -> [u8; N] {
        assert_eq!(hex.len(), N * 2);
        std::array::from_fn(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
    }

    #[test]
    fn rfc8032_empty_message() {
        let key = SigningKey::new(&bytes(
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
        ));
        assert_eq!(
            key.public,
            bytes("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
        );
        let mut sig = bytes(concat!(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155",
            "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
        ));
        let verifier = Verifier::new(key.public).unwrap();
        assert_eq!(key.sign(b""), sig);
        assert!(verifier.verify(b"", &sig));
        assert!(!verifier.verify(b"x", &sig));
        for (chunk, word) in sig[32..].as_chunks_mut::<8>().0.iter_mut().zip(L) {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        assert!(!verifier.verify(b"", &sig));
    }

    #[test]
    fn rejects_invalid_public_encodings() {
        assert!(Verifier::new([0xff; 32]).is_none());
        assert!(Verifier::new(ID.encode()).is_none());
        assert!(Verifier::new([0; 32]).is_none());
    }

    #[test]
    fn reduction_boundaries() {
        let mut n = [0; 8];
        n[..4].copy_from_slice(&L);
        assert_eq!(reduce(n), [0; 32]);
        n[0] += 1;
        assert_eq!(reduce(n), ONE.encode());
        n[0] -= 2;
        assert_eq!(words(&reduce(n)), n[..4]);
    }
}
