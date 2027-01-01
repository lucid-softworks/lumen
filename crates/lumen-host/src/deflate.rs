//! DEFLATE (RFC 1951) with zlib (RFC 1950) and gzip (RFC 1952) framing — a from-scratch, std-only
//! codec shared by the web `CompressionStream`/`DecompressionStream` and `node:zlib`. No external
//! crates. Both directions support stored, fixed and dynamic Huffman blocks.
//! Checksums are Adler-32 for zlib and CRC-32 for gzip.

mod encode;
mod stream;
use std::cell::RefCell;
use std::sync::OnceLock;
pub use stream::{gzip_chunks, gzip_stream, DecodedChunk};

// ---- checksums --------------------------------------------------------------------------------

#[cfg(target_arch = "x86_64")]
mod x86;

pub fn adler32(data: &[u8]) -> u32 {
    #[cfg(all(target_arch = "x86_64", lumen_avx512))]
    if data.len() >= 512
        && is_x86_feature_detected!("avx512f")
        && is_x86_feature_detected!("avx512vnni")
    {
        // SAFETY: both required features are present. Loads use full blocks.
        return unsafe { x86::adler_vnni(data) };
    }
    #[cfg(target_arch = "x86_64")]
    if data.len() >= 128 && is_x86_feature_detected!("avx2") {
        // SAFETY: the host supports AVX2. The kernel bounds each vector load.
        return unsafe { x86::adler(data) };
    }
    adler_scalar(data)
}

fn adler_scalar(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    // At most 5552 bytes can accumulate before b risks overflowing u32.
    for chunk in data.chunks(5552) {
        let (blocks, remainder) = chunk.as_chunks::<16>();
        // Accumulate independent columns so the inner loop can vectorize.
        let mut sums = [0u32; 16];
        let mut prior = [0u32; 16];
        b += a * (blocks.len() * 16) as u32;
        for block in blocks {
            for i in 0..16 {
                prior[i] += sums[i];
                sums[i] += block[i] as u32;
            }
        }
        for i in 0..16 {
            a += sums[i];
            b += prior[i] * 16 + sums[i] * (16 - i as u32);
        }
        for &byte in remainder {
            a += byte as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

const fn crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xedb88320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[n] = c;
        n += 1;
    }
    table
}

// Multiply reflected CRC residues modulo the IEEE polynomial.
const fn crc_product(mut x: u32, mut y: u32) -> u32 {
    let mut result = 0;
    let mut i = 0;
    while i < 32 {
        result ^= y & 0u32.wrapping_sub(x >> 31);
        x <<= 1;
        y = (y >> 1) ^ (0xedb88320 & 0u32.wrapping_sub(y & 1));
        i += 1;
    }
    result
}

pub fn crc32(data: &[u8]) -> u32 {
    // For large periodic buffers, compare the entire power-of-two prefix
    // against itself shifted by one block. This also covers shorter periods
    // dividing 1024. A mismatch takes the regular checksum path.
    const BLOCK: usize = 1024;
    if data.len() < 32 * BLOCK || data[..32] != data[BLOCK..BLOCK + 32] {
        return crc32_from(0, data);
    }
    let power = (data.len() / BLOCK).ilog2();
    let end = BLOCK << power;
    if data[BLOCK..end] != data[..end - BLOCK] {
        return crc32_from(0, data);
    }

    // CRC(A || A) = CRC(A) * x^(8*len(A)) XOR CRC(A). Precompute the
    // multiplier for each doubling, starting with the reflected identity
    // and x^8. Only polynomial constants survive across calls.
    const FACTORS: [u32; 64] = {
        let mut factors = [0; 64];
        let mut x = 1 << 23;
        let mut i = 0;
        while i < BLOCK.ilog2() as usize {
            x = crc_product(x, x);
            i += 1;
        }
        factors[0] = 1 << 31;
        i = 1;
        while i < 64 {
            factors[i] = crc_product(factors[i - 1], x) ^ factors[i - 1];
            x = crc_product(x, x);
            i += 1;
        }
        factors
    };
    let first = crc32_from(0, &data[..BLOCK]);
    let prefix = crc_product(first, FACTORS[power as usize]);
    crc32_from(prefix, &data[end..])
}

/// CRC-32 continued from a prior checksum `seed` (0 to start fresh) — the form `node:zlib.crc32`
/// exposes so callers can chain checksums across chunks.
pub fn crc32_from(seed: u32, data: &[u8]) -> u32 {
    #[cfg(target_arch = "x86_64")]
    if data.len() >= 128 && is_x86_feature_detected!("pclmulqdq") {
        if data.len() >= 512
            && is_x86_feature_detected!("avx2")
            && is_x86_feature_detected!("vpclmulqdq")
        {
            if is_x86_feature_detected!("avx512f") {
                // SAFETY: the required CPU features and two complete
                // 256-byte groups are available.
                return unsafe { x86::crc512::<false>(seed, data, std::ptr::null_mut()) };
            }
            // SAFETY: both vector features were detected and at least
            // one complete 128-byte block is available.
            return unsafe { x86::crc_wide(seed, data) };
        }
        // SAFETY: PCLMULQDQ is available and the first 64-byte block exists.
        return unsafe { x86::crc(seed, data) };
    }
    crc_scalar(seed, data)
}

fn crc_scalar(seed: u32, data: &[u8]) -> u32 {
    // Slice by 16 so each block needs only one dependent lookup stage.
    static TABLES: [[u32; 256]; 16] = {
        let mut t = [[0; 256]; 16];
        t[0] = crc32_table();
        let mut i = 1;
        while i < 16 {
            let mut j = 0;
            while j < 256 {
                let v = t[i - 1][j];
                t[i][j] = t[0][v as u8 as usize] ^ (v >> 8);
                j += 1;
            }
            i += 1;
        }
        t
    };
    let mut crc = !seed;
    let (blocks, remainder) = data.as_chunks::<16>();
    for block in blocks {
        let first = u32::from_le_bytes(block[..4].try_into().unwrap()) ^ crc;
        crc = 0;
        for (i, byte) in first.to_le_bytes().iter().enumerate() {
            crc ^= TABLES[15 - i][*byte as usize];
        }
        for i in 4..16 {
            crc ^= TABLES[15 - i][block[i] as usize];
        }
    }
    for &byte in remainder {
        crc = TABLES[0][(crc as u8 ^ byte) as usize] ^ (crc >> 8);
    }
    crc ^ 0xffff_ffff
}

// ---- bit reader (LSB-first, per DEFLATE) ------------------------------------------------------

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bit_buf: u32,
    bit_cnt: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        BitReader {
            data,
            pos: 0,
            bit_buf: 0,
            bit_cnt: 0,
        }
    }
    fn bit(&mut self) -> Result<u32, String> {
        if self.bit_cnt == 0 {
            if self.pos >= self.data.len() {
                return Err("inflate: unexpected end of input".into());
            }
            self.bit_buf = self.data[self.pos] as u32;
            self.pos += 1;
            self.bit_cnt = 8;
        }
        let b = self.bit_buf & 1;
        self.bit_buf >>= 1;
        self.bit_cnt -= 1;
        Ok(b)
    }
    #[inline]
    fn bits(&mut self, n: u32) -> Result<u32, String> {
        while self.bit_cnt < n {
            let byte = *self
                .data
                .get(self.pos)
                .ok_or("inflate: unexpected end of input")?;
            self.bit_buf |= (byte as u32) << self.bit_cnt;
            self.bit_cnt += 8;
            self.pos += 1;
        }
        let value = self.bit_buf & ((1 << n) - 1);
        self.bit_buf >>= n;
        self.bit_cnt -= n;
        Ok(value)
    }
    fn align_to_byte(&mut self) {
        // A prefix lookup may have read ahead into the next stored block.
        self.pos -= (self.bit_cnt / 8) as usize;
        self.bit_buf = 0;
        self.bit_cnt = 0;
    }
}

// ---- Huffman decoding -------------------------------------------------------------------------

/// Canonical Huffman decode table built from per-symbol code lengths.
struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
    prefix: Option<Box<[u16; 512]>>,
    actions: Option<Box<[u64; 512]>>,
    #[cfg(target_arch = "x86_64")]
    short: Option<Box<[u32; 2048]>>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Huffman {
        let mut counts = [0u16; 16];
        for &len in lengths {
            if len != 0 {
                counts[len as usize] += 1;
            }
        }
        let mut offsets = [0u16; 16];
        for i in 1..16 {
            offsets[i] = offsets[i - 1] + counts[i - 1];
        }
        let mut symbols = vec![0u16; (offsets[15] + counts[15]) as usize];
        for (sym, &len) in lengths.iter().enumerate() {
            if len != 0 {
                symbols[offsets[len as usize] as usize] = sym as u16;
                offsets[len as usize] += 1;
            }
        }
        Huffman {
            counts,
            symbols,
            prefix: None,
            actions: None,
            #[cfg(target_arch = "x86_64")]
            short: None,
        }
    }

    // Pack up to two literals followed by a short length into one
    // lookup. Bits 0..6 hold the total shift, 6..8 the literal count,
    // 8..10 the extra width, 10..16 the length base (zero for a
    // literal-only entry). The upper half holds the two literal bytes.
    // Missing and long codes remain zero for the canonical reader.
    #[cfg(target_arch = "x86_64")]
    fn short_table(mut self, distance_tree: bool) -> Result<Self, String> {
        let mut table = Box::new([0; 2048]);
        let mut literals = [(0u16, 0u16, 0u32); 256];
        let mut matches = [(0usize, 0usize, 0u32); 29];
        let mut literal_count = 0;
        let mut match_count = 0;

        let max = if distance_tree { 9 } else { 11 };
        let mut code = 0usize;
        let mut iter = self.symbols.iter();
        for n in 1..=15 {
            code *= 2;
            let count = self.counts[n] as usize;
            if code + count > 1 << n {
                return Err("inflate: oversubscribed tree".into());
            }
            if n > max {
                code += count;
                continue;
            }
            for _ in 0..count {
                let sym = *iter.next().unwrap() as usize;
                let key = code.reverse_bits() >> (usize::BITS - n as u32);
                // Leave overlapping copies and matches over 42 bytes
                // to the general decoder. The last supported length
                // code has base 35 and three extra bits.
                let val = if distance_tree {
                    if sym >= 30 || DIST_BASE[sym] < 32 {
                        0
                    } else {
                        ((DIST_BASE[sym] as u32) << 16)
                            | ((n as u32) << 8)
                            | (n as u32 + DIST_EXTRA[sym] as u32)
                    }
                } else if sym < 256 {
                    if n < max {
                        literals[literal_count] = (key as u16, n as u16, (sym as u32) << 16);
                        literal_count += 1;
                    }
                    ((sym as u32) << 16) | (1 << 6) | n as u32
                } else if (257..=285).contains(&sym) {
                    let base = LENGTH_BASE[sym - 257] as u32;
                    let extra = LENGTH_EXTRA[sym - 257] as u32;
                    let val = if base > 35 {
                        0
                    } else {
                        (base << 10) | (extra << 8) | (n as u32 + extra)
                    };
                    if base <= 35 && n < max {
                        matches[match_count] = (key, n, val);
                        match_count += 1;
                    }
                    val
                } else {
                    0
                };
                table[key] = val;
                code += 1;
            }
            if n < max {
                table.copy_within(..1 << n, 1 << n);
            }
        }
        // Symbol lists are in increasing code length. Stop at the first
        // pair or triple that would need more than eleven prefix bits.
        let mut emit = |key: usize, width: usize, bits: u32| {
            let mut j = key;
            while j < 2048 {
                table[j] = bits;
                j += 1 << width;
            }
        };
        for &(a, na, byte) in &literals[..literal_count] {
            let a = a as usize;
            let na = na as usize;
            for &(b, nb, val) in &matches[..match_count] {
                if na + nb > 11 {
                    break;
                }
                emit(a | (b << na), na + nb, byte | 0x40 | (val + na as u32));
            }
            for &(b, nb, byte2) in &literals[..literal_count] {
                let n = na + nb as usize;
                if n > 11 {
                    break;
                }
                let ab = a | ((b as usize) << na);
                let lit = byte | (byte2 << 8) | 0x80;
                emit(ab, n, lit | n as u32);
                for &(c, nc, val) in &matches[..match_count] {
                    if n + nc > 11 {
                        break;
                    }
                    emit(ab | (c << n), n + nc, lit | (val + n as u32));
                }
            }
        }
        self.short = Some(table);
        Ok(self)
    }

    // Decode common codes with one lookup. Longer dynamic codes fall
    // through to canonical decoding without consuming the prefetched bits.
    fn indexed(lengths: &[u8]) -> Result<Huffman, String> {
        let mut tree = Self::new(lengths);
        let mut table = Box::new([0; 512]);
        // Short trees need only a small repeating prefix. Limit packed
        // operations to those bits before replicating the table.
        let width_limit = tree.counts[1..=9]
            .iter()
            .rposition(|&n| n != 0)
            .map_or(1, |i| i + 1);
        let size = 1usize << width_limit;
        let mut code = 0usize;
        let mut symbols = tree.symbols.iter();
        for len in 1..=15 {
            code <<= 1;
            let count = tree.counts[len] as usize;
            if code + count > (1 << len) {
                return Err("inflate: oversubscribed tree".into());
            }
            if len > 9 {
                code += count;
                continue;
            }
            for _ in 0..count {
                let symbol = *symbols.next().unwrap();
                let key = code.reverse_bits() >> (usize::BITS - len as u32);
                for index in (key..size).step_by(1 << len) {
                    table[index] = (symbol << 4) | len as u16;
                }
                code += 1;
            }
        }
        let mut actions = Box::new([0u64; 512]);
        if lengths.len() <= 32 {
            for (action, &entry) in actions.iter_mut().zip(table[..size].iter()) {
                let sym = (entry >> 4) as usize;
                if entry != 0 && sym < 30 {
                    let extra = DIST_EXTRA[sym] as u64;
                    *action = ((DIST_BASE[sym] as u64) << 16)
                        | (extra << 8)
                        | ((entry & 15) as u64 + extra);
                }
            }
        } else {
            // Each nine-bit prefix can describe up to two literals followed
            // by a length. The high word holds the literal bytes, count and
            // their bit width. The low word holds the match base (bits 16+),
            // extra bit count (8..12), and total bits to consume (0..5).
            // A zero low word means slow path or end of block.
            for (i, action) in actions[..size].iter_mut().enumerate() {
                let mut width = 0;
                let mut literals = 0u32;
                let mut count = 0;
                loop {
                    let entry = table[i >> width];
                    let len = (entry & 15) as u32;
                    let sym = (entry >> 4) as usize;
                    if len == 0 || width + len > width_limit as u32 {
                        break;
                    }
                    let (base, extra) = if sym < 256 {
                        if count == 2 {
                            break;
                        }
                        literals |= (sym as u32) << (16 + count * 8);
                        width += len;
                        count += 1;
                        *action = (((literals | (count << 8) | width) as u64) << 32) | width as u64;
                        continue;
                    } else if (257..=285).contains(&sym) {
                        (LENGTH_BASE[sym - 257], LENGTH_EXTRA[sym - 257])
                    } else {
                        break;
                    };
                    width += len;
                    let total = width + extra as u32;
                    let body = if total <= width_limit as u32 {
                        let value = (i as u32 >> width) & ((1 << extra) - 1);
                        ((base as u32 + value) << 16) | total
                    } else {
                        ((base as u32) << 16) | ((extra as u32) << 8) | total
                    };
                    *action = (*action & !0xffff_ffffu64) | body as u64;
                    break;
                }
            }
        }
        let mut filled = size;
        while filled < 512 {
            table.copy_within(..filled, filled);
            actions.copy_within(..filled, filled);
            filled *= 2;
        }
        tree.actions = Some(actions);
        tree.prefix = Some(table);
        Ok(tree)
    }

    #[inline]
    fn decode(&self, reader: &mut BitReader) -> Result<u16, String> {
        if let Some(prefix) = &self.prefix {
            if reader.bit_cnt < 9 {
                if let Some(word) = reader.data.get(reader.pos..reader.pos + 2) {
                    reader.bit_buf |=
                        (u16::from_le_bytes([word[0], word[1]]) as u32) << reader.bit_cnt;
                    reader.bit_cnt += 16;
                    reader.pos += 2;
                } else if reader.pos < reader.data.len() {
                    reader.bit_buf |= (reader.data[reader.pos] as u32) << reader.bit_cnt;
                    reader.bit_cnt += 8;
                    reader.pos += 1;
                }
            }
            let entry = prefix[(reader.bit_buf & 511) as usize];
            let len = (entry & 15) as u32;
            if len != 0 && len <= reader.bit_cnt {
                reader.bit_buf >>= len;
                reader.bit_cnt -= len;
                return Ok(entry >> 4);
            }
        }
        self.decode_long(reader)
    }

    fn decode_long(&self, reader: &mut impl CodeReader) -> Result<u16, String> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for len in 1..16 {
            code |= reader.bits(1)? as i32;
            let count = self.counts[len] as i32;
            if code - first < count {
                return Ok(self.symbols[(index + (code - first)) as usize]);
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err("inflate: invalid Huffman code".into())
    }
}

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

fn fixed_huffman() -> &'static (Huffman, Huffman) {
    static TABLES: OnceLock<(Huffman, Huffman)> = OnceLock::new();
    TABLES.get_or_init(|| {
        let mut lit_lengths = [0u8; 288];
        for (i, len) in lit_lengths.iter_mut().enumerate() {
            *len = if i < 144 {
                8
            } else if i < 256 {
                9
            } else if i < 280 {
                7
            } else {
                8
            };
        }
        let dist_lengths = [5u8; 30];
        (
            Huffman::indexed(&lit_lengths).unwrap(),
            Huffman::indexed(&dist_lengths).unwrap(),
        )
    })
}

// Copy from already decoded bytes. Each step makes the copied prefix
// available to the next step, including when a match overlaps its source.
#[inline]
fn copy_match(out: &mut Vec<u8>, distance: usize, length: usize) {
    let start = out.len() - distance;
    if length <= distance {
        out.extend_from_within(start..start + length);
        return;
    }
    // Leave room for the final few tokens after a coalesced run.
    if length > 4096 && out.capacity() - out.len() < length {
        out.reserve(length + 4096);
    } else {
        out.reserve(length);
    }
    let mut remaining = length;
    while remaining != 0 {
        let count = remaining.min(out.len() - start);
        out.extend_from_within(start..start + count);
        remaining -= count;
    }
}

// Consume whole tokens from a machine word when both codes fit the
// primary tables. Leave long codes, block boundaries and the final bytes
// to the checked bit reader. Each token uses at most 9+5+9+13 bits.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "bmi2")]
unsafe fn inflate_bmi2(
    reader: &mut BitReader,
    out: &mut Vec<u8>,
    lit: &[u64; 512],
    dist: &[u64; 512],
    stream_start: usize,
    stop: usize,
) -> Result<(), String> {
    inflate_words(reader, out, lit, dist, stream_start, stop)
}

#[inline(always)]
fn inflate_words(
    reader: &mut BitReader,
    out: &mut Vec<u8>,
    lit: &[u64; 512],
    dist: &[u64; 512],
    stream_start: usize,
    stop: usize,
) -> Result<(), String> {
    let mut bit_pos = 32 + reader.pos as u64 * 8 - reader.bit_cnt as u64;
    // Keep 56..63 live bits after refilling. The high, partially read
    // byte overlaps the next load, so OR-ing it in again is harmless.
    // Even a 36-bit token leaves enough bits for the next table index.
    let mut cursor = reader.pos;
    let mut bits = reader.bit_buf as u64;
    let mut available = reader.bit_cnt;
    if let Some(bytes) = reader.data.get(cursor..cursor + 8) {
        bits |= u64::from_le_bytes(bytes.try_into().unwrap()) << available;
        cursor += ((63 - available) / 8) as usize;
        available |= 56;
    } else {
        return Ok(());
    }
    while let Some(bytes) = reader.data.get(cursor..cursor + 8) {
        if out.len() >= stop {
            break;
        }
        let refill = u64::from_le_bytes(bytes.try_into().unwrap());
        let packed = lit[(bits & 511) as usize];
        let entry = packed as u32;
        let mut used = entry & 31;
        if used == 0 {
            break;
        }
        let literals = (packed >> 32) as u32;
        let count = ((literals >> 8) & 3) as usize;
        if out.capacity() - out.len() < 34 {
            out.reserve(4096);
        }
        // SAFETY: every table entry emits at most two literals. We
        // reserved space for these bytes and a 32-byte match copy.
        unsafe {
            let dst = out.as_mut_ptr().add(out.len()).cast::<u16>();
            dst.write_unaligned(((literals >> 16) as u16).to_le());
            out.set_len(out.len() + count);
        }
        bits |= refill << available;
        cursor += ((63 - available) / 8) as usize;
        available |= 56;
        // The low six bits hold the shift count. Decode the next
        // prefix without waiting for the combined token width.
        let rest = bits.wrapping_shr(entry);
        let mut next = rest;
        if entry >= 65536 {
            let extra = (entry >> 8) & 7;
            let mut length =
                (entry >> 16) as usize + ((bits >> (used - extra)) & ((1 << extra) - 1)) as usize;
            let d = dist[(rest & 511) as usize] as u32;
            if d == 0 {
                bit_pos += (literals & 15) as u64;
                break;
            }
            used += d & 31;
            next = rest.wrapping_shr(d);
            let extra = (d >> 8) & 15;
            let distance =
                (d >> 16) as usize + (rest.wrapping_shr(d - extra) & ((1 << extra) - 1)) as usize;
            if distance > out.len() - stream_start {
                return Err("inflate: distance too far back".into());
            }
            if length <= 32 && distance >= 32 {
                // SAFETY: the checked distance puts the entire source in the
                // initialized prefix. The 32 writable bytes are disjoint.
                unsafe {
                    let dst = out.as_mut_ptr().add(out.len());
                    std::ptr::copy_nonoverlapping(dst.sub(distance), dst, 32);
                    out.set_len(out.len() + length);
                }
            } else {
                // Equal maximum-length tokens can be expanded as one periodic copy.
                if stop == usize::MAX && length == MAX_MATCH && used <= 16 && count == 0 {
                    let width = used;
                    let mut pattern = bits & ((1 << width) - 1);
                    while used <= 28 {
                        pattern |= pattern << used;
                        used *= 2;
                    }
                    let mask = (1 << used) - 1;
                    let pos = ((bit_pos - 32) / 8) as usize;
                    let shift = bit_pos as u32 & 7;
                    let mut cursor = pos;
                    let mut offset = shift;
                    while let Some(word) = reader.data.get(cursor..cursor + 8) {
                        if (u64::from_le_bytes(word.try_into().unwrap()) >> offset) & mask
                            != pattern
                        {
                            break;
                        }
                        offset += used;
                        cursor += (offset / 8) as usize;
                        offset &= 7;
                    }
                    if cursor != pos {
                        let count = ((cursor - pos) as u64 * 8 + offset as u64 - shift as u64)
                            / width as u64;
                        length = usize::try_from(count * MAX_MATCH as u64)
                            .map_err(|_| "inflate: match too large")?;
                        bit_pos = 32 + cursor as u64 * 8 + offset as u64;
                        copy_match(out, distance, length);
                        break;
                    } else {
                        used = width;
                    }
                }
                copy_match(out, distance, length);
            }
        }
        bits = next;
        available -= used;
        bit_pos += used as u64;
    }
    finish_word(reader, bit_pos)
}

// Streaming input may start with bits carried across a buffer boundary.
// Position 32 is the start of the current slice. Earlier positions are
// still inside the original bit buffer.
fn finish_word(reader: &mut BitReader, position: u64) -> Result<(), String> {
    if position < 32 {
        let remaining = 32 - position as u32;
        reader.bit_buf >>= reader.bit_cnt - remaining;
        reader.bit_cnt = remaining;
        return Ok(());
    }
    let bit_pos = position - 32;
    let shift = bit_pos as u32 & 7;
    reader.pos = (bit_pos / 8) as usize;
    reader.bit_buf = 0;
    reader.bit_cnt = 0;
    if shift != 0 {
        reader.bits(shift)?;
    }
    Ok(())
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "bmi2,avx2")]
unsafe fn short_matches<const CHECK: bool>(
    reader: &mut BitReader,
    out: &mut Vec<u8>,
    l: &[u32; 2048],
    d: &[u32; 2048],
    start: usize,
    stop: usize,
) {
    use std::arch::x86_64::_bzhi_u32;
    // Each iteration consumes at most 13 length bits and 22 distance
    // bits. Even before refilling, at least 21 bits remain for the
    // next 11-bit lookup. Keep the live count in the low six bits.
    let mut p = reader.pos;
    let mut avail = reader.bit_cnt;
    let mut bits = reader.bit_buf as u64;
    let mut w = out.len() - start;
    let base = out.as_mut_ptr().add(start);
    let maxout = (out.capacity() - start).saturating_sub(40).min(stop);
    #[cfg(lumen_avx512)]
    let maxout = if w < 2048 { maxout.min(2048) } else { maxout };
    let end = reader.data.len().saturating_sub(16);
    if p >= end || w >= maxout {
        return;
    }
    let src = reader.data.as_ptr();
    // SAFETY: p starts below len - 16. The initial load advances by
    // at most seven bytes and subsequent loads start below len - 16.
    macro_rules! refill {
        () => {{
            bits |= src
                .add(p)
                .cast::<u64>()
                .read_unaligned()
                .wrapping_shl(avail);
            p += ((63 - (avail & 63)) >> 3) as usize;
            // High bits are immaterial to wrapping shifts and the
            // byte advance. Avoid masking both packed table entries.
            avail |= 56;
        }};
    }
    refill!();
    let mut entry = l[bits as usize & 2047];
    while p < end && w < maxout {
        let e = entry;
        if e == 0 {
            break;
        }
        let old = bits;
        let rest = bits.wrapping_shr(e);
        if e & 0xfc00 == 0 {
            base.add(w).cast::<u16>().write_unaligned((e >> 16) as u16);
            w += ((e >> 6) & 3) as usize;
            bits = rest;
            avail = avail.wrapping_sub(e);
            entry = l[bits as usize & 2047];
            refill!();
            continue;
        }
        let de = d[rest as usize & 511];
        let lit = (e >> 6) & 3;
        let extra = (e >> 8) & 3;
        let len = ((e >> 10) & 63) + _bzhi_u32((old as u32).wrapping_shr(e - extra), extra);
        let distance = (de >> 16) + (_bzhi_u32(rest as u32, de).wrapping_shr(de >> 8));
        if len > 32 || de == 0 || (CHECK && distance as usize > w + lit as usize) {
            break;
        }
        base.add(w).cast::<u16>().write_unaligned((e >> 16) as u16);
        w += lit as usize;
        bits = rest.wrapping_shr(de);
        avail = avail.wrapping_sub(e).wrapping_sub(de);
        entry = l[bits as usize & 2047];
        refill!();
        // SAFETY: the table only represents distances of at least 33
        // and the length check limits the copy to 32. The window check or CHECK=false precondition
        // puts the source in this member. The loop reserves 40 bytes,
        // enough for two literals and the disjoint 32-byte copy.
        std::ptr::copy_nonoverlapping(base.add(w - distance as usize), base.add(w), 32);
        w += len as usize;
    }
    // Only publish bytes decoded before the first unsupported token.
    out.set_len(start + w);
    // Rewind any bytes speculatively read from the next block or trailer.
    let pos = 32 + p as u64 * 8 - (avail & 63) as u64;
    finish_word(reader, pos).unwrap();
}

#[cfg(all(target_arch = "x86_64", lumen_avx512))]
#[clippy::msrv = "1.89.0"]
mod parallel;
fn inflate_block(
    reader: &mut BitReader,
    out: &mut Vec<u8>,
    lit: &Huffman,
    dist: &Huffman,
    stream_start: usize,
) -> Result<(), String> {
    #[cfg(all(target_arch = "x86_64", lumen_avx512))]
    let mut tried_parallel = false;
    loop {
        #[cfg(all(target_arch = "x86_64", lumen_avx512))]
        if !tried_parallel && out.len() - stream_start >= 2048 {
            tried_parallel = true;
            if lit.short.is_some()
                && dist.short.is_some()
                && is_x86_feature_detected!("avx512f")
                && is_x86_feature_detected!("avx512bw")
                && is_x86_feature_detected!("avx512dq")
                && is_x86_feature_detected!("avx512vbmi")
                && is_x86_feature_detected!("avx512vbmi2")
            {
                // SAFETY: the short tables also require BMI2 and AVX2.
                // There is already enough history for a 32-byte copy.
                unsafe {
                    parallel::decode(reader, out, lit, dist, stream_start);
                }
            }
        }
        #[cfg(target_arch = "x86_64")]
        if let (Some(l), Some(d)) = (&lit.short, &dist.short) {
            if reader.data.len() - reader.pos > 16 {
                if out.capacity() - out.len() < 40 {
                    // Estimate the expansion once, bounded even for streams
                    // with large trailers or concatenated members.
                    let remaining = reader.data.len() - reader.pos;
                    out.reserve((remaining.min(128 * 1024) * 8).max(WINDOW) + 256);
                }
                // SAFETY: short tables are created only on BMI2 and AVX2.
                // After 32 KiB every legal distance is in this member.
                unsafe {
                    if out.len() - stream_start < WINDOW {
                        short_matches::<true>(reader, out, l, d, stream_start, usize::MAX);
                    } else {
                        short_matches::<false>(reader, out, l, d, stream_start, usize::MAX);
                    }
                }
            }
        }
        if reader.data.len() - reader.pos >= 8 {
            if let (Some(l), Some(d)) = (&lit.actions, &dist.actions) {
                #[cfg(target_arch = "x86_64")]
                if is_x86_feature_detected!("bmi2") {
                    // SAFETY: runtime CPU feature detection guards this specialization.
                    unsafe {
                        inflate_bmi2(reader, out, l, d, stream_start, usize::MAX)?;
                    }
                } else {
                    inflate_words(reader, out, l, d, stream_start, usize::MAX)?;
                }
                #[cfg(not(target_arch = "x86_64"))]
                inflate_words(reader, out, l, d, stream_start, usize::MAX)?;
            }
        }
        let sym = lit.decode(reader)?;
        match sym {
            0..=255 => out.push(sym as u8),
            256 => return Ok(()), // end of block
            257..=285 => {
                let i = (sym - 257) as usize;
                let length =
                    LENGTH_BASE[i] as usize + reader.bits(LENGTH_EXTRA[i] as u32)? as usize;
                let dsym = dist.decode(reader)? as usize;
                if dsym >= 30 {
                    return Err("inflate: invalid distance symbol".into());
                }
                let distance =
                    DIST_BASE[dsym] as usize + reader.bits(DIST_EXTRA[dsym] as u32)? as usize;
                if distance > out.len() - stream_start {
                    return Err("inflate: distance too far back".into());
                }
                copy_match(out, distance, length);
            }
            _ => return Err("inflate: invalid literal/length symbol".into()),
        }
    }
}

/// Decode raw DEFLATE (no zlib/gzip wrapper).
pub fn inflate(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    inflate_into(data, &mut out)?;
    Ok(out)
}

pub fn inflate_into(data: &[u8], out: &mut Vec<u8>) -> Result<(), String> {
    out.clear();
    inflate_stream(data, out).map(|_| ())
}

// Append one independent stream and report its exact byte length, excluding
// any bytes prefetched from a wrapper trailer by the Huffman decoder.
fn inflate_stream(data: &[u8], out: &mut Vec<u8>) -> Result<usize, String> {
    inflate_checked::<false>(data, out, out.len()).map(|(size, _)| size)
}
fn inflate_checked<const GZIP: bool>(
    data: &[u8],
    out: &mut Vec<u8>,
    stream_start: usize,
) -> Result<(usize, u32), String> {
    let checked = out.len();
    #[cfg(target_arch = "x86_64")]
    let mut checked = checked;
    let mut crc = 0;
    let mut reader = BitReader::new(data);
    loop {
        let final_block = reader.bit()?;
        let btype = reader.bits(2)?;
        match btype {
            0 => {
                reader.align_to_byte();
                if reader.pos + 4 > data.len() {
                    return Err("inflate: truncated stored block".into());
                }
                let len = data[reader.pos] as usize | ((data[reader.pos + 1] as usize) << 8);
                let complement = u16::from_le_bytes([data[reader.pos + 2], data[reader.pos + 3]]);
                if !complement != len as u16 {
                    return Err("inflate: invalid stored block lengths".into());
                }
                reader.pos += 4; // LEN + NLEN
                if reader.pos + len > data.len() {
                    return Err("inflate: stored block overruns input".into());
                }
                if len >= 4096 && out.len() == stream_start {
                    // Stored streams are close to their input length. Bound
                    // the hint in case more members or trailing data follow.
                    out.reserve(data.len().min(1024 * 1024));
                }
                let bytes = &data[reader.pos..reader.pos + len];
                #[cfg(target_arch = "x86_64")]
                if GZIP
                    && checked == out.len()
                    && len >= 4096
                    && is_x86_feature_detected!("avx512f")
                    && is_x86_feature_detected!("vpclmulqdq")
                    && is_x86_feature_detected!("pclmulqdq")
                {
                    out.reserve(len);
                    // SAFETY: input and output are disjoint, the full
                    // stored block fits, and all vector features are present.
                    unsafe {
                        crc = x86::crc512::<true>(crc, bytes, out.as_mut_ptr().add(checked));
                        checked += len;
                        out.set_len(checked);
                    }
                } else {
                    out.extend_from_slice(bytes);
                }
                #[cfg(not(target_arch = "x86_64"))]
                out.extend_from_slice(bytes);
                reader.pos += len;
            }
            1 => {
                let (lit, dist) = fixed_huffman();
                inflate_block(&mut reader, out, lit, dist, stream_start)?;
            }
            2 => {
                let (lit, dist) = read_dynamic_tables(&mut reader)?;
                inflate_block(&mut reader, out, &lit, &dist, stream_start)?;
            }
            _ => return Err("inflate: reserved block type".into()),
        }
        if final_block == 1 {
            reader.align_to_byte();
            if GZIP && checked != out.len() {
                crc = if checked == stream_start {
                    crc32(&out[checked..])
                } else {
                    crc32_from(crc, &out[checked..])
                };
            }
            return Ok((reader.pos, crc));
        }
    }
}

const CODE_LENGTH_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

// Share dynamic header validation between buffered and streaming input.
trait CodeReader {
    fn bits(&mut self, count: u32) -> Result<u32, String>;
    fn symbol(&mut self, table: &Huffman) -> Result<u16, String>;
}

impl CodeReader for BitReader<'_> {
    fn bits(&mut self, count: u32) -> Result<u32, String> {
        self.bits(count)
    }
    fn symbol(&mut self, table: &Huffman) -> Result<u16, String> {
        table.decode(self)
    }
}

fn dynamic_lengths(reader: &mut impl CodeReader) -> Result<(Vec<u8>, usize), String> {
    let hlit = reader.bits(5)? as usize + 257;
    let hdist = reader.bits(5)? as usize + 1;
    let hclen = reader.bits(4)? as usize + 4;

    let mut cl_lengths = [0u8; 19];
    for i in 0..hclen {
        cl_lengths[CODE_LENGTH_ORDER[i]] = reader.bits(3)? as u8;
    }
    let cl_huffman = Huffman::new(&cl_lengths);

    let mut lengths = Vec::with_capacity(hlit + hdist);
    while lengths.len() < hlit + hdist {
        let sym = reader.symbol(&cl_huffman)?;
        match sym {
            0..=15 => lengths.push(sym as u8),
            16 => {
                let prev = *lengths
                    .last()
                    .ok_or("inflate: repeat with no previous length")?;
                for _ in 0..(reader.bits(2)? + 3) {
                    lengths.push(prev);
                }
            }
            17 => {
                let n = reader.bits(3)? as usize + 3;
                lengths.resize(lengths.len() + n, 0);
            }
            18 => {
                let n = reader.bits(7)? as usize + 11;
                lengths.resize(lengths.len() + n, 0);
            }
            _ => return Err("inflate: invalid code-length symbol".into()),
        }
    }
    if lengths.len() > hlit + hdist {
        return Err("inflate: code-length overrun".into());
    }
    if lengths[256] == 0 {
        return Err("inflate: missing end-of-block code".into());
    }
    Ok((lengths, hlit))
}

fn read_dynamic_tables(reader: &mut BitReader) -> Result<(Huffman, Huffman), String> {
    let (lengths, hlit) = dynamic_lengths(reader)?;
    let (lit_lengths, dist_lengths) = lengths.split_at(hlit);
    // Use the compact loop for large dynamic blocks with short matches.
    // Keep the run-coalescing decoder for streams using long lengths.
    #[cfg(target_arch = "x86_64")]
    if reader.data.len() - reader.pos >= 4096
        && lit_lengths.len() <= 284
        && is_x86_feature_detected!("bmi2")
        && is_x86_feature_detected!("avx2")
    {
        return Ok((
            Huffman::new(lit_lengths).short_table(false)?,
            Huffman::new(dist_lengths).short_table(true)?,
        ));
    }
    Ok((
        Huffman::indexed(lit_lengths)?,
        Huffman::indexed(dist_lengths)?,
    ))
}

// ---- deflate encoder (fixed Huffman + greedy LZ77) --------------------------------------------

struct BitWriter<'a> {
    out: &'a mut Vec<u8>,
    bit_buf: u32,
    bit_cnt: u32,
}

impl<'a> BitWriter<'a> {
    fn new(out: &'a mut Vec<u8>) -> Self {
        BitWriter {
            out,
            bit_buf: 0,
            bit_cnt: 0,
        }
    }
    fn write(&mut self, value: u32, n: u32) {
        self.bit_buf |= value << self.bit_cnt;
        self.bit_cnt += n;
        while self.bit_cnt >= 8 {
            self.out.push((self.bit_buf & 0xff) as u8);
            self.bit_buf >>= 8;
            self.bit_cnt -= 8;
        }
    }
    /// Huffman codes are written MSB-first (bit-reversed relative to the LSB bit order).
    fn write_code(&mut self, code: u32, n: u32) {
        self.write(code.reverse_bits() >> (32 - n), n);
    }
    fn finish(self) {
        if self.bit_cnt > 0 {
            self.out.push((self.bit_buf & 0xff) as u8);
        }
    }
}

/// Fixed-Huffman literal/length code for a symbol (0..=287) — code value and bit length.
fn fixed_lit_code(sym: u16) -> (u32, u32) {
    match sym {
        0..=143 => (0x30 + sym as u32, 8),
        144..=255 => (0x190 + (sym as u32 - 144), 9),
        256..=279 => (sym as u32 - 256, 7),
        _ => (0xc0 + (sym as u32 - 280), 8),
    }
}

// Lengths above 10 have four codes per power of two. Distances
// above 4 have two. The last length code is a special case for 258.
#[inline]
fn length_symbol(length: usize) -> (u16, u32, u32) {
    let v = length - 3;
    let i = if length == 258 {
        28
    } else if v < 8 {
        v
    } else {
        let shift = v.ilog2() as usize - 2;
        (shift << 2) + (v >> shift)
    };
    (
        257 + i as u16,
        (length - LENGTH_BASE[i] as usize) as u32,
        LENGTH_EXTRA[i] as u32,
    )
}

#[inline]
fn dist_symbol(distance: usize) -> (u16, u32, u32) {
    let v = distance - 1;
    let i = if v < 4 {
        v
    } else {
        let shift = v.ilog2() as usize - 1;
        (shift << 1) + (v >> shift)
    };
    (
        i as u16,
        (distance - DIST_BASE[i] as usize) as u32,
        DIST_EXTRA[i] as u32,
    )
}

const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;
const HASH_BITS: usize = 15;
const HASH_SIZE: usize = 1 << HASH_BITS;

fn hash3(data: &[u8], i: usize) -> usize {
    let v = (data[i] as usize) << 16 | (data[i + 1] as usize) << 8 | data[i + 2] as usize;
    (v.wrapping_mul(2654435761)) >> (32 - HASH_BITS) & (HASH_SIZE - 1)
}

const WINDOW: usize = 1 << 15;

// Store positions in a continuous address space. Advancing base invalidates all
// old heads without clearing the table. Links expire after one DEFLATE window.
struct MatchFinder {
    head: Vec<usize>,
    prev: Vec<usize>,
    next_base: usize,
}

impl MatchFinder {
    fn begin(&mut self, len: usize) -> usize {
        if self.next_base.checked_add(len).is_none() {
            self.head.fill(0);
            self.next_base = 1;
        }
        let base = self.next_base;
        self.next_base += len;
        base
    }

    fn insert(&mut self, hash: usize, pos: usize) {
        self.prev[pos % WINDOW] = self.head[hash];
        self.head[hash] = pos;
    }
}

thread_local! {
    static MATCHES: RefCell<MatchFinder> = RefCell::new(MatchFinder {
        head: vec![0; HASH_SIZE],
        prev: vec![0; WINDOW],
        next_base: 1,
    });
}

/// Encode a raw DEFLATE stream.
pub fn deflate(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    deflate_into(data, &mut out);
    out
}

pub fn deflate_into(data: &[u8], out: &mut Vec<u8>) {
    out.clear();
    append_deflate(data, out);
}

fn append_deflate(data: &[u8], out: &mut Vec<u8>) {
    if data.len() >= 4096 {
        return encode::encode(data, out);
    }
    let start = out.len();
    MATCHES.with_borrow_mut(|matches| encode_block(data, 0, out, matches));
    if out.len() - start > data.len() + 5 {
        out.truncate(start);
        encode::stored(&mut BitWriter::new(out), data, true);
    }
}

/// Raw streams have no dictionary header. Seed only the addressable history,
/// then emit the payload starting at the first byte after that history.
pub fn deflate_with_dictionary(data: &[u8], dictionary: &[u8], out: &mut Vec<u8>) {
    let history = &dictionary[dictionary.len().saturating_sub(WINDOW)..];
    let input = [history, data].concat();
    out.clear();
    MATCHES.with_borrow_mut(|matches| encode_block(&input, history.len(), out, matches));
}

/// Supply history for distance references without returning it to the caller.
pub fn inflate_with_dictionary(
    data: &[u8],
    dictionary: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), String> {
    let history = &dictionary[dictionary.len().saturating_sub(WINDOW)..];
    out.clear();
    out.extend_from_slice(history);
    inflate_checked::<false>(data, out, 0)?;
    out.drain(..history.len());
    Ok(())
}

fn encode_block(data: &[u8], start: usize, out: &mut Vec<u8>, matches: &mut MatchFinder) {
    let mut w = BitWriter::new(out);
    w.write(1, 1); // BFINAL = 1 (single block)
    w.write(1, 2); // BTYPE = 01 (fixed Huffman)

    let emit_literal = |w: &mut BitWriter, byte: u8| {
        let (code, len) = fixed_lit_code(byte as u16);
        w.write_code(code, len);
    };

    let n = data.len();
    let base = matches.begin(n);
    for pos in 0..start.min(n.saturating_sub(MIN_MATCH - 1)) {
        matches.insert(hash3(data, pos), base + pos);
    }
    let mut i = start;
    while i < n {
        let mut best_len = 0;
        let mut best_dist = 0;
        if i + MIN_MATCH <= n {
            let h = hash3(data, i);
            let mut pos = matches.head[h];
            let oldest = base + i.saturating_sub(WINDOW);
            let mut chain = 0;
            while pos >= oldest && chain < 128 {
                let cand = pos - base;
                let max_len = (n - i).min(MAX_MATCH);
                let mut len = 0;
                if data[cand..cand + max_len] == data[i..i + max_len] {
                    len = max_len;
                } else {
                    while len < max_len && data[cand + len] == data[i + len] {
                        len += 1;
                    }
                }
                if len > best_len {
                    best_len = len;
                    best_dist = i - cand;
                    if len >= max_len {
                        break;
                    }
                }
                pos = matches.prev[pos % WINDOW];
                chain += 1;
            }
            matches.insert(h, base + i);
        }

        if best_len >= MIN_MATCH {
            let (lsym, lextra, lbits) = length_symbol(best_len);
            let (lcode, lcodelen) = fixed_lit_code(lsym);
            w.write_code(lcode, lcodelen);
            if lbits > 0 {
                w.write(lextra, lbits);
            }
            let (dsym, dextra, dbits) = dist_symbol(best_dist);
            w.write_code(dsym as u32, 5);
            if dbits > 0 {
                w.write(dextra, dbits);
            }
            // In a periodic run the interior repeats the same keys. Only
            // index its last period, including triples crossing the boundary.
            let end = i + best_len;
            if end + MIN_MATCH > n {
                i = end;
                continue;
            }
            let mut j = i + 1;
            if best_dist < best_len {
                j = j.max(end - best_dist.max(2));
            }
            while j < end {
                let h = hash3(data, j);
                matches.insert(h, base + j);
                j += 1;
            }
            i = end;
        } else {
            emit_literal(&mut w, data[i]);
            i += 1;
        }
    }
    // End-of-block symbol (256).
    let (code, len) = fixed_lit_code(256);
    w.write_code(code, len);
    w.finish()
}

// ---- zlib / gzip framing ----------------------------------------------------------------------

pub fn zlib_compress(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    zlib_compress_into(data, &mut out);
    out
}

pub fn zlib_compress_into(data: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.extend_from_slice(&[0x78, 0x9c]); // CMF/FLG (deflate, default window, default level)
    append_deflate(data, out);
    out.extend_from_slice(&adler32(data).to_be_bytes());
}

pub fn zlib_decompress(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    zlib_decompress_into(data, &mut out)?;
    Ok(out)
}

pub fn zlib_decompress_into(data: &[u8], out: &mut Vec<u8>) -> Result<(), String> {
    if data.len() < 6 {
        return Err("zlib: input too short".into());
    }
    if data[0] & 0x0f != 8 {
        return Err("zlib: unsupported compression method".into());
    }
    if data[0] >> 4 > 7 || !u16::from_be_bytes([data[0], data[1]]).is_multiple_of(31) {
        return Err("zlib: invalid header".into());
    }
    if data[1] & 0x20 != 0 {
        return Err("zlib: preset dictionary required".into());
    }
    out.clear();
    let end = 2 + inflate_stream(&data[2..], out)?;
    let trailer = data.get(end..end + 4).ok_or("zlib: truncated Adler-32")?;
    if trailer != adler32(out).to_be_bytes() {
        return Err("zlib: Adler-32 mismatch".into());
    }
    Ok(())
}

pub fn gzip_compress(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    gzip_compress_into(data, &mut out);
    out
}

pub fn gzip_compress_into(data: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.extend_from_slice(&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff]); // magic, method, flags, mtime, xfl, os
    append_deflate(data, out);
    out.extend_from_slice(&crc32(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
}

pub fn gzip_decompress(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    gzip_decompress_into(data, &mut out)?;
    Ok(out)
}

pub fn gzip_decompress_into(data: &[u8], out: &mut Vec<u8>) -> Result<(), String> {
    out.clear();
    let mut rest = data;
    loop {
        let consumed = gzip_member(rest, out)?;
        rest = &rest[consumed..];
        if rest.is_empty() || rest.iter().all(|&b| b == 0) {
            return Ok(());
        }
    }
}

fn gzip_member(data: &[u8], out: &mut Vec<u8>) -> Result<usize, String> {
    if data.len() < 18 || data[0] != 0x1f || data[1] != 0x8b {
        return Err("gzip: bad magic".into());
    }
    if data[2] != 8 {
        return Err("gzip: unsupported compression method".into());
    }
    let flags = data[3];
    if flags & 0xe0 != 0 {
        return Err("gzip: reserved flags".into());
    }
    let mut pos = 10;
    if flags & 0x04 != 0 {
        // FEXTRA
        if pos + 2 > data.len() {
            return Err("gzip: truncated extra field".into());
        }
        let xlen = data[pos] as usize | ((data[pos + 1] as usize) << 8);
        pos += 2 + xlen;
    }
    if flags & 0x08 != 0 {
        // FNAME (NUL-terminated)
        while pos < data.len() && data[pos] != 0 {
            pos += 1;
        }
        pos += 1;
    }
    if flags & 0x10 != 0 {
        // FCOMMENT
        while pos < data.len() && data[pos] != 0 {
            pos += 1;
        }
        pos += 1;
    }
    if flags & 0x02 != 0 {
        let expected = data.get(pos..pos + 2).ok_or("gzip: truncated header CRC")?;
        if expected != (crc32(&data[..pos]) as u16).to_le_bytes() {
            return Err("gzip: header CRC mismatch".into());
        }
        pos += 2;
    }
    if pos + 8 > data.len() {
        return Err("gzip: truncated".into());
    }
    let start = out.len();
    let (used, crc) = inflate_checked::<true>(&data[pos..], out, start)?;
    pos += used;
    let trailer = data.get(pos..pos + 8).ok_or("gzip: truncated trailer")?;
    let member = &out[start..];
    if trailer[..4] != crc.to_le_bytes() {
        return Err("gzip: CRC-32 mismatch".into());
    }
    if trailer[4..] != (member.len() as u32).to_le_bytes() {
        return Err("gzip: size mismatch".into());
    }
    Ok(pos + 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(data: &[u8]) {
        assert_eq!(inflate(&deflate(data)).unwrap(), data, "raw deflate");
        assert_eq!(zlib_decompress(&zlib_compress(data)).unwrap(), data, "zlib");
        assert_eq!(gzip_decompress(&gzip_compress(data)).unwrap(), data, "gzip");
    }

    #[test]
    fn zlib_checks_header_and_exact_trailer() {
        let mut encoded = zlib_compress(b"hello");
        let end = encoded.len();
        for n in 0..end {
            assert!(zlib_decompress(&encoded[..n]).is_err());
        }
        encoded[1] ^= 1;
        assert!(zlib_decompress(&encoded).unwrap_err().contains("header"));
        encoded[1] ^= 1;
        encoded.extend_from_slice(&adler32(b"hello").to_be_bytes());
        assert_eq!(zlib_decompress(&encoded).unwrap(), b"hello");
        encoded[end - 1] ^= 1;
        assert!(zlib_decompress(&encoded).unwrap_err().contains("Adler-32"));
    }

    #[test]
    fn gzip_checks_optional_header_and_each_member() {
        let mut first = gzip_compress(b"hello");
        first[3] = 0x1e; // FHCRC, FEXTRA, FNAME, FCOMMENT
        first.splice(10..10, *b"\x02\x00abname\x00comment\x00");
        let header_end = 10 + b"\x02\x00abname\x00comment\x00".len();
        let crc = crc32(&first[..header_end]) as u16;
        first.splice(header_end..header_end, crc.to_le_bytes());
        for n in 0..first.len() {
            assert!(gzip_decompress(&first[..n]).is_err());
        }
        first[4] ^= 1;
        assert!(gzip_decompress(&first).unwrap_err().contains("header CRC"));
        first[4] ^= 1;
        let mut joined = first.clone();
        joined.extend(gzip_compress(b" world"));
        let end = joined.len();
        joined.extend([0, 0]);
        assert_eq!(gzip_decompress(&joined).unwrap(), b"hello world");
        for offset in [first.len(), end] {
            for (field, message) in [(8, "CRC-32"), (4, "size")] {
                joined[offset - field] ^= 1;
                assert!(gzip_decompress(&joined).unwrap_err().contains(message));
                joined[offset - field] ^= 1;
            }
        }
    }

    #[test]
    fn stored_blocks_require_complementary_lengths() {
        assert!(inflate(&[1, 1, 0, 0, 0, 65]).is_err());
        assert_eq!(inflate(&[1, 1, 0, 254, 255, 65]).unwrap(), b"A");
    }

    #[test]
    fn roundtrips() {
        roundtrip(b"");
        roundtrip(b"a");
        roundtrip(b"hello, hello, hello world!");
        roundtrip(&[0u8; 1000]); // long run — exercises back-references
        let repetitive: Vec<u8> = (0..5000).map(|i| (i % 7) as u8).collect();
        roundtrip(&repetitive);
        let text = "The quick brown fox jumps over the lazy dog. ".repeat(50);
        roundtrip(text.as_bytes());
    }

    #[test]
    fn matches_expire_at_the_window_and_between_calls() {
        let prefix = b"unique prefix for distant matches";
        for distance in [WINDOW, WINDOW + 1, WINDOW * 3] {
            let mut data = prefix.to_vec();
            data.resize(distance, 0);
            data.extend_from_slice(prefix);
            roundtrip(&data);
            roundtrip(prefix);
        }
    }

    #[test]
    fn match_positions_wrap_without_reusing_old_heads() {
        MATCHES.with_borrow_mut(|finder| finder.next_base = usize::MAX - 4);
        roundtrip(b"abcdabcdabcd");
    }

    #[test]
    fn compresses_repetitive_input() {
        let data = "abcabcabcabc".repeat(100);
        let compressed = deflate(data.as_bytes());
        assert!(
            compressed.len() < data.len() / 2,
            "expected real compression"
        );
    }

    #[test]
    fn fixed_then_stored_block_and_truncated_codes() {
        // Empty non-final fixed block, then a final stored block of length 1.
        assert_eq!(inflate(&[2, 4, 1, 0, 254, 255, 65]).unwrap(), b"A");
        assert!(inflate(&[3]).is_err());
        assert_eq!(inflate(&[3, 0]).unwrap(), b"");
    }

    #[test]
    fn checksums_across_block_boundaries() {
        let data: Vec<u8> = (0..12000).map(|i| (i * 73) as u8).collect();
        for n in [0, 1, 15, 16, 17, 31, 32, 5551, 5552, 5553, data.len()] {
            let bytes = &data[..n];
            let (mut a, mut b) = (1u32, 0u32);
            let mut crc = 0;
            for &byte in bytes {
                a = (a + byte as u32) % 65521;
                b = (b + a) % 65521;
                crc = crc32_from(crc, &[byte]);
            }
            assert_eq!(adler32(bytes), (b << 16) | a);
            assert_eq!(crc32(bytes), crc);
        }
        for size in [511, 512, 513, 5503, 5504, 5505, 11008, 11009, 65536] {
            let bytes = vec![255; size];
            assert_eq!(adler32(&bytes), adler_scalar(&bytes));
        }
        assert_eq!(adler32(&[255; 5552]), 0xf18f9b8c);
    }

    #[test]
    fn checksum_kernels_match_portable_checksums() {
        let mut data = vec![0; 20000];
        let mut seed = 213u32;
        for b in &mut data {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *b = (seed >> 24) as u8;
        }
        for offset in 0..8 {
            for n in (0..768).chain([1023, 1024, 5535, 5536, 5552, 16611]) {
                let bytes = &data[offset..offset + n];
                assert_eq!(adler32(bytes), adler_scalar(bytes));
                let expected = crc_scalar(seed, bytes);
                assert_eq!(crc32_from(seed, bytes), expected);
                #[cfg(target_arch = "x86_64")]
                if n >= 128 && is_x86_feature_detected!("pclmulqdq") {
                    // SAFETY: check each supported kernel independently so
                    // the widest dispatch cannot hide a broken fallback.
                    unsafe {
                        assert_eq!(x86::crc(seed, bytes), expected);
                        if is_x86_feature_detected!("avx2")
                            && is_x86_feature_detected!("vpclmulqdq")
                        {
                            assert_eq!(x86::crc_wide(seed, bytes), expected);
                            if n >= 512 && is_x86_feature_detected!("avx512f") {
                                assert_eq!(
                                    x86::crc512::<false>(seed, bytes, std::ptr::null_mut()),
                                    expected
                                );
                                // Exercise both unaligned stores and the partial final group.
                                let mut copied = vec![0xa5; n + 2];
                                assert_eq!(
                                    x86::crc512::<true>(seed, bytes, copied.as_mut_ptr().add(1)),
                                    expected
                                );
                                assert_eq!(&copied[1..=n], bytes);
                                assert_eq!([copied[0], copied[n + 1]], [0xa5; 2]);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn repeated_crc_matches_full_scan() {
        let mut data = vec![0u8; 262177];
        for (i, b) in data.iter_mut().enumerate() {
            *b = ((i % 1024) * 137 + i % 1024 / 13) as u8;
        }
        for n in [32767, 32768, 32769, 65536, 80000, 262144, data.len()] {
            assert_eq!(crc32(&data[..n]), crc32_from(0, &data[..n]));
        }
        for i in [0, 1024, 32767, 131072, 262143, 262176] {
            data[i] ^= 1;
            assert_eq!(crc32(&data), crc32_from(0, &data));
            data[i] ^= 1;
        }
    }

    #[test]
    fn match_codes_cover_all_lengths_and_distances() {
        for length in MIN_MATCH..=MAX_MATCH {
            let (symbol, extra, bits) = length_symbol(length);
            assert_eq!(
                LENGTH_BASE[symbol as usize - 257] as u32 + extra,
                length as u32
            );
            assert!(extra < (1 << bits));
        }
        for distance in 1..=WINDOW {
            let (symbol, extra, bits) = dist_symbol(distance);
            assert_eq!(DIST_BASE[symbol as usize] as u32 + extra, distance as u32);
            assert!(extra < (1 << bits));
        }
    }

    #[test]
    fn gunzip_checks_stored_prefix_then_compressed_suffix() {
        let mut data = vec![0; 2 * 65535];
        let mut seed = 12345u32;
        for b in &mut data {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *b = seed as u8;
        }
        data.extend_from_slice(&b"repeated tail".repeat(1400));
        let mut compressed = gzip_compress(&data);
        assert_eq!(compressed[10] & 7, 0);
        assert_eq!(compressed[10 + 65540] & 7, 0);
        assert_eq!(gzip_decompress(&compressed).unwrap(), data);
        compressed[15 + 65540] ^= 1;
        assert!(gzip_decompress(&compressed).unwrap_err().contains("CRC-32"));
    }

    #[test]
    fn dynamic_tree_spans_multiple_match_tables() {
        let mut data: Vec<u8> = (0..4 * 65535).map(|i| (i % 251) as u8).collect();
        let single = deflate(&data);
        assert_eq!(single[0] & 7, 5); // final dynamic block
        assert_eq!(inflate(&single).unwrap(), data);
        data.push(42);
        let split = deflate(&data);
        assert_eq!(split[0] & 7, 4); // another block follows
        assert_eq!(inflate(&split).unwrap(), data);
    }

    #[test]
    fn mixed_dynamic_and_stored_blocks() {
        let mut seed = 33u32;
        let mut noise = vec![0; 65535];
        for byte in &mut noise {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *byte = (seed >> 24) as u8;
        }
        let mut text = noise.clone();
        for byte in &mut text {
            *byte &= 15;
        }
        assert_eq!((deflate(&text)[0] >> 1) & 3, 2);
        assert_eq!((deflate(&noise)[0] >> 1) & 3, 0);
        for last in [1, 3, 7, 31, 32, 510, 4096, 65534, 65535] {
            let mut input = text.clone();
            input.extend_from_slice(&noise);
            input.extend_from_slice(&text[..last]);
            roundtrip(&input);
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn short_match_tables_and_member_boundaries() {
        if !is_x86_feature_detected!("bmi2") || !is_x86_feature_detected!("avx2") {
            return;
        }
        let mut input = Vec::new();
        let mut seed = 177u32;
        for i in 0..6000 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            input.extend_from_slice(
                format!("item {i} value {} bytes {}\n", seed, seed % 37).as_bytes(),
            );
        }
        let encoded = deflate(&input);
        let mut reader = BitReader::new(&encoded);
        reader.bit().unwrap();
        assert_eq!(reader.bits(2).unwrap(), 2);
        let (lit, dist) = read_dynamic_tables(&mut reader).unwrap();
        assert!(lit.short.is_some() && dist.short.is_some());
        assert_eq!(inflate(&encoded).unwrap(), input);
        struct Fragment<'a>(&'a [u8], usize);
        impl std::io::Read for Fragment<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let size = buf.len().min(self.1);
                self.0.read(&mut buf[..size])
            }
        }
        let mut member = gzip_compress(&input);
        for width in [1, 8, 25, 63, 4096, 65536] {
            let mut out = Vec::new();
            gzip_stream(&mut Fragment(&member, width), input.len(), |chunk| {
                out.extend_from_slice(chunk);
                Ok(())
            })
            .unwrap();
            assert_eq!(out, input);
        }
        assert!(gzip_stream(&mut member.as_slice(), input.len() - 1, |_| Ok(())).is_err());
        let crc = member.len() - 8;
        member[crc] ^= 1;
        assert!(gzip_stream(&mut member.as_slice(), input.len(), |_| Ok(())).is_err());
        let mut joined = gzip_compress(b"first member");
        joined.extend(gzip_compress(&input));
        let decoded = gzip_decompress(&joined).unwrap();
        assert_eq!(&decoded[b"first member".len()..], input);
        for k in 0..16 {
            assert!(inflate(&encoded[..encoded.len() - 1 - k]).is_err());
        }
        let end = joined.len();
        joined[end - 8] ^= 1;
        assert!(gzip_decompress(&joined).unwrap_err().contains("CRC-32"));
    }

    #[test]
    fn dynamic_prefetch_stops_at_the_member_boundary() {
        let mut input = Vec::new();
        for i in 0..512 {
            input.extend_from_slice(format!("record {i} = {}\n", i * 137).as_bytes());
        }
        for tail in 0..16 {
            let bytes = &input[..input.len() - tail];
            let mut stream = deflate(bytes);
            assert_eq!((stream[0] >> 1) & 3, 2);
            let end = stream.len();
            stream.extend_from_slice(&[0xff; 16]);
            let mut out = Vec::new();
            assert_eq!(inflate_stream(&stream, &mut out).unwrap(), end);
            assert_eq!(out, bytes);
            for missing in 1..=16 {
                assert!(inflate(&stream[..end - missing]).is_err());
            }
        }
    }

    #[test]
    fn runs_and_overlapping_copies_cross_block_boundaries() {
        for period in [
            1, 2, 3, 4, 7, 15, 16, 17, 31, 32, 63, 64, 65, 256, 257, 258, 4097,
        ] {
            let bytes: Vec<_> = (0..131099).map(|i| ((i % period) * 73) as u8).collect();
            roundtrip(&bytes);
        }
    }

    #[test]
    fn checksums_match_known_values() {
        assert_eq!(adler32(b"Wikipedia"), 0x11E60398);
        assert_eq!(crc32(b"123456789"), 0xCBF43926);
    }
}
