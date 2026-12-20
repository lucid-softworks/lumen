//! DEFLATE (RFC 1951) with zlib (RFC 1950) and gzip (RFC 1952) framing — a from-scratch, std-only
//! codec shared by the web `CompressionStream`/`DecompressionStream` and `node:zlib`. No external
//! crates: inflate handles stored/fixed/dynamic Huffman blocks; deflate emits fixed-Huffman blocks
//! with greedy LZ77 matching (real compression, not stored-only). Checksums: Adler-32 (zlib) and
//! CRC-32 (gzip).

// ---- checksums --------------------------------------------------------------------------------

pub fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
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

pub fn crc32(data: &[u8]) -> u32 {
    crc32_from(0, data)
}

/// CRC-32 continued from a prior checksum `seed` (0 to start fresh) — the form `node:zlib.crc32`
/// exposes so callers can chain checksums across chunks.
pub fn crc32_from(seed: u32, data: &[u8]) -> u32 {
    #[cfg(target_arch = "x86_64")]
    if data.len() >= 512 && std::is_x86_feature_detected!("pclmulqdq") {
        // SAFETY: CPU support checked above and at least one full block.
        return unsafe { crc_fold(seed, data) };
    }
    crc_scalar(seed, data)
}

// Fold reflected IEEE CRC blocks forward in four independent lanes. The
// final 16 bytes and the unaligned tail use the portable lookup tables.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "pclmulqdq")]
unsafe fn crc_fold(seed: u32, data: &[u8]) -> u32 {
    use std::arch::x86_64::*;
    const fn shift(n: usize) -> i64 {
        let mut v = 1u32;
        let mut i = 0;
        while i < n {
            v = (v >> 1) ^ if v & 1 != 0 { 0xedb88320 } else { 0 };
            i += 1;
        }
        v as i64
    }
    const FAR: (i64, i64) = (shift(448), shift(512));
    const NEAR: (i64, i64) = (shift(64), shift(128));
    let far = _mm_set_epi64x(FAR.0, FAR.1);
    let near = _mm_set_epi64x(NEAR.0, NEAR.1);
    let fold = |a, b, k| {
        _mm_xor_si128(
            b,
            _mm_xor_si128(
                _mm_clmulepi64_si128::<0>(a, k),
                _mm_clmulepi64_si128::<17>(a, k),
            ),
        )
    };
    let mut blocks = data.chunks_exact(64);
    let mut lanes = [_mm_setzero_si128(); 4];
    for (index, block) in blocks.by_ref().enumerate() {
        for (lane, bytes) in lanes.iter_mut().zip(block.chunks_exact(16)) {
            // SAFETY: each chunk covers a complete unaligned vector.
            *lane = fold(
                *lane,
                unsafe { _mm_loadu_si128(bytes.as_ptr().cast()) },
                far,
            );
        }
        if index == 0 {
            lanes[0] = _mm_xor_si128(lanes[0], _mm_cvtsi32_si128(!seed as i32));
        }
    }
    let value = lanes.into_iter().reduce(|a, b| fold(a, b, near)).unwrap();
    let mut last = [0u8; 16];
    // SAFETY: last is exactly one vector wide.
    unsafe { _mm_storeu_si128(last.as_mut_ptr().cast(), value) };
    crc_scalar(crc_scalar(!0, &last), blocks.remainder())
}

#[test]
fn folded_crc_matches_portable() {
    let data: Vec<_> = (0usize..131200)
        .map(|n| n.wrapping_mul(173).rotate_left((n % 9) as u32) as u8)
        .collect();
    for n in (510..650).chain([8192, 131072, 131199]) {
        for seed in [0, 0xdeadbeef] {
            assert_eq!(
                crc32_from(seed, &data[1..=n]),
                crc_scalar(seed, &data[1..=n])
            );
        }
    }
}

fn crc_scalar(seed: u32, data: &[u8]) -> u32 {
    // Slicing by eight removes the per-byte dependency chain on large
    // decompressed buffers. The tail also handles small incremental writes.
    static TABLE: [[u32; 256]; 8] = {
        let mut tables = [crc32_table(); 8];
        let mut row = 1;
        while row < 8 {
            let mut i = 0;
            while i < 256 {
                let prev = tables[row - 1][i];
                tables[row][i] = (prev >> 8) ^ tables[0][(prev & 255) as usize];
                i += 1;
            }
            row += 1;
        }
        tables
    };
    let mut crc = seed ^ 0xffff_ffff;
    let mut chunks = data.chunks_exact(8);
    for bytes in &mut chunks {
        let v = (crc ^ u32::from_le_bytes(bytes[..4].try_into().unwrap())).to_le_bytes();
        crc = TABLE[7][v[0] as usize]
            ^ TABLE[6][v[1] as usize]
            ^ TABLE[5][v[2] as usize]
            ^ TABLE[4][v[3] as usize]
            ^ TABLE[3][bytes[4] as usize]
            ^ TABLE[2][bytes[5] as usize]
            ^ TABLE[1][bytes[6] as usize]
            ^ TABLE[0][bytes[7] as usize];
    }
    for &byte in chunks.remainder() {
        crc = TABLE[0][((crc ^ byte as u32) & 0xff) as usize] ^ (crc >> 8);
    }
    crc ^ 0xffff_ffff
}

// ---- bit reader (LSB-first, per DEFLATE) ------------------------------------------------------

struct BitReader<'a> {
    data: std::io::BufReader<&'a mut dyn std::io::Read>,
    bit_buf: u64,
    bit_cnt: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a mut dyn std::io::Read) -> Self {
        BitReader {
            data: std::io::BufReader::new(data),
            bit_buf: 0,
            bit_cnt: 0,
        }
    }

    fn fill(&mut self, n: u32) -> Result<(), String> {
        use std::io::BufRead;
        while self.bit_cnt < n {
            let bytes = self.data.fill_buf().map_err(|e| e.to_string())?;
            if bytes.is_empty() {
                break;
            }
            // Callers request at most 16 bits, so there are at least
            // 49 free bits on refill. Leave the last two bytes in the
            // reader until the next refill, including at block boundaries.
            if let Some(word) = bytes.first_chunk::<8>() {
                self.bit_buf |= (u64::from_le_bytes(*word) & 0xffff_ffff_ffff) << self.bit_cnt;
                self.data.consume(6);
                self.bit_cnt += 48;
            } else {
                self.bit_buf |= u64::from(bytes[0]) << self.bit_cnt;
                self.data.consume(1);
                self.bit_cnt += 8;
            }
        }
        Ok(())
    }

    fn bit(&mut self) -> Result<u32, String> {
        self.bits(1)
    }

    fn bits(&mut self, n: u32) -> Result<u32, String> {
        self.fill(n)?;
        if self.bit_cnt < n {
            return Err("inflate: unexpected end of input".into());
        }
        let v = self.bit_buf & ((1 << n) - 1);
        self.bit_buf >>= n;
        self.bit_cnt -= n;
        Ok(v as u32)
    }
    fn align_to_byte(&mut self) {
        self.bit_buf >>= self.bit_cnt % 8;
        self.bit_cnt -= self.bit_cnt % 8;
    }
}

// ---- Huffman decoding -------------------------------------------------------------------------

/// Canonical Huffman decode table built from per-symbol code lengths.
struct Huffman {
    short: [u16; 512],
    first_long_code: usize,
    first_long_index: usize,
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Huffman {
        let mut counts = [0u16; 16];
        for &len in lengths {
            counts[len as usize] += 1;
        }
        counts[0] = 0;
        let mut offsets = [0u16; 16];
        for i in 1..16 {
            offsets[i] = offsets[i - 1] + counts[i - 1];
        }
        let mut symbols = vec![0u16; lengths.len()];
        for (sym, &len) in lengths.iter().enumerate() {
            if len != 0 {
                symbols[offsets[len as usize] as usize] = sym as u16;
                offsets[len as usize] += 1;
            }
        }
        // Lookup the common short codes in one step. Deflate stores codes MSB
        // first inside a little-endian bit stream.
        let mut short = [0; 512];
        let mut code = 0usize;
        let mut index = 0;
        for (len, &count) in counts.iter().enumerate().take(10).skip(1) {
            for _ in 0..count {
                let prefix = code.reverse_bits() >> (usize::BITS as usize - len);
                for slot in short[prefix..].iter_mut().step_by(1 << len) {
                    *slot = (symbols[index] << 4) | len as u16;
                }
                code += 1;
                index += 1;
            }
            code <<= 1;
        }
        Huffman {
            first_long_code: code,
            first_long_index: index,
            counts,
            symbols,
            short,
        }
    }
    fn decode(&self, reader: &mut BitReader) -> Result<u16, String> {
        reader.fill(9)?;
        let entry = self.short[(reader.bit_buf & 511) as usize];
        let len = u32::from(entry & 15);
        if len != 0 && len <= reader.bit_cnt {
            reader.bit_buf >>= len;
            reader.bit_cnt -= len;
            return Ok(entry >> 4);
        }
        // The nine-bit table ruled out every short code. Read the
        // remaining prefix once and compare it in canonical bit order.
        reader.fill(15)?;
        let prefix = (reader.bit_buf as u16).reverse_bits() as usize;
        let mut first = self.first_long_code;
        let mut index = self.first_long_index;
        for len in 10..=15 {
            if reader.bit_cnt < len {
                return Err("inflate: unexpected end of input".into());
            }
            let offset = (prefix >> (16 - len)).wrapping_sub(first);
            let count = self.counts[len as usize] as usize;
            if offset < count {
                reader.bit_buf >>= len;
                reader.bit_cnt -= len;
                return Ok(self.symbols[index + offset]);
            }
            index += count;
            first = (first + count) << 1;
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

fn fixed_huffman() -> (Huffman, Huffman) {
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
    (Huffman::new(&lit_lengths), Huffman::new(&dist_lengths))
}

struct Window<'a> {
    data: Vec<u8>,
    sent: usize,
    limit: usize,
    emit: &'a mut dyn FnMut(&[u8]) -> Result<(), String>,
}

impl Window<'_> {
    fn flush(&mut self) -> Result<(), String> {
        (self.emit)(&self.data[self.sent..])?;
        // Only the last 32 KiB can be referenced by subsequent matches.
        let discard = self.data.len().saturating_sub(32768);
        self.data.drain(..discard);
        self.limit -= discard;
        self.sent = self.data.len();
        Ok(())
    }
}

fn inflate_block(
    reader: &mut BitReader,
    window: &mut Window,
    lit: &Huffman,
    dist: &Huffman,
) -> Result<(), String> {
    loop {
        if window.data.len() >= 131072 {
            window.flush()?;
        }
        let out = &mut window.data;
        let limit = window.limit;
        let sym = lit.decode(reader)?;
        if sym != 256 && out.len() >= limit {
            return Err("inflate: output too large".into());
        }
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
                if distance > out.len() {
                    return Err("inflate: distance too far back".into());
                }
                if length > limit - out.len() {
                    return Err("inflate: output too large".into());
                }
                let start = out.len() - distance;
                let end = out.len() + length;
                if distance >= length {
                    out.extend_from_within(start..start + length);
                } else if distance == 1 {
                    out.resize(end, out[start]);
                } else {
                    while out.len() < end {
                        out.extend_from_within(start..out.len().min(start + end - out.len()));
                    }
                }
            }
            _ => return Err("inflate: invalid literal/length symbol".into()),
        }
    }
}

/// Decode raw DEFLATE (no zlib/gzip wrapper).
pub fn inflate(data: &[u8]) -> Result<Vec<u8>, String> {
    inflate_limited(data, usize::MAX)
}

fn inflate_limited(data: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    inflate_to(&mut BitReader::new(&mut &*data), limit, &mut |chunk| {
        out.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(out)
}

fn inflate_to(
    reader: &mut BitReader,
    limit: usize,
    emit: &mut dyn FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    thread_local! {
        static BUFFER: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    let mut window = Window {
        data: BUFFER.with(|b| b.take()),
        sent: 0,
        limit,
        emit,
    };
    loop {
        let final_block = reader.bit()?;
        let btype = reader.bits(2)?;
        match btype {
            0 => {
                reader.align_to_byte();
                let len = reader.bits(16)? as usize;
                if reader.bits(16)? as usize != (len ^ 65535) {
                    return Err("inflate: invalid stored length".into());
                }
                if len > window.limit - window.data.len() {
                    return Err("inflate: output too large".into());
                }
                let start = window.data.len();
                window.data.resize(start + len, 0);
                use std::io::Read;
                // A refill can have prefetched stored payload.
                let mut offset = start;
                while reader.bit_cnt >= 8 && offset < window.data.len() {
                    window.data[offset] = reader.bits(8)? as u8;
                    offset += 1;
                }
                reader
                    .data
                    .read_exact(&mut window.data[offset..])
                    .map_err(|e| e.to_string())?;
                if window.data.len() >= 131072 {
                    window.flush()?;
                }
            }
            1 => {
                static FIXED: std::sync::OnceLock<(Huffman, Huffman)> = std::sync::OnceLock::new();
                let (lit, dist) = FIXED.get_or_init(fixed_huffman);
                inflate_block(reader, &mut window, lit, dist)?;
            }
            2 => {
                let (lit, dist) = read_dynamic_tables(reader)?;
                inflate_block(reader, &mut window, &lit, &dist)?;
            }
            _ => return Err("inflate: reserved block type".into()),
        }
        if final_block == 1 {
            window.flush()?;
            window.data.clear();
            BUFFER.with(|b| b.replace(window.data));
            return Ok(());
        }
    }
}

const CODE_LENGTH_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

fn read_dynamic_tables(reader: &mut BitReader) -> Result<(Huffman, Huffman), String> {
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
        let sym = cl_huffman.decode(reader)?;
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
    let (lit_lengths, dist_lengths) = lengths.split_at(hlit);
    Ok((Huffman::new(lit_lengths), Huffman::new(dist_lengths)))
}

// ---- deflate encoder (fixed Huffman + greedy LZ77) --------------------------------------------

struct BitWriter {
    out: Vec<u8>,
    bit_buf: u32,
    bit_cnt: u32,
}

impl BitWriter {
    fn new() -> Self {
        BitWriter {
            out: Vec::new(),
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
        let mut reversed = 0;
        for i in 0..n {
            reversed |= ((code >> i) & 1) << (n - 1 - i);
        }
        self.write(reversed, n);
    }
    fn finish(mut self) -> Vec<u8> {
        if self.bit_cnt > 0 {
            self.out.push((self.bit_buf & 0xff) as u8);
        }
        self.out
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

fn length_symbol(length: usize) -> (u16, u32, u32) {
    for i in (0..29).rev() {
        if length >= LENGTH_BASE[i] as usize {
            let extra = length - LENGTH_BASE[i] as usize;
            return (257 + i as u16, extra as u32, LENGTH_EXTRA[i] as u32);
        }
    }
    (257, 0, 0)
}

fn dist_symbol(distance: usize) -> (u16, u32, u32) {
    for i in (0..30).rev() {
        if distance >= DIST_BASE[i] as usize {
            let extra = distance - DIST_BASE[i] as usize;
            return (i as u16, extra as u32, DIST_EXTRA[i] as u32);
        }
    }
    (0, 0, 0)
}

const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;
const HASH_BITS: usize = 15;
const HASH_SIZE: usize = 1 << HASH_BITS;

fn hash3(data: &[u8], i: usize) -> usize {
    let v = (data[i] as usize) << 16 | (data[i + 1] as usize) << 8 | data[i + 2] as usize;
    (v.wrapping_mul(2654435761)) >> (32 - HASH_BITS) & (HASH_SIZE - 1)
}

/// Encode raw DEFLATE: one fixed-Huffman block with greedy LZ77 (hash-chain match finder).
pub fn deflate(data: &[u8]) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.write(1, 1); // BFINAL = 1 (single block)
    w.write(1, 2); // BTYPE = 01 (fixed Huffman)

    let emit_literal = |w: &mut BitWriter, byte: u8| {
        let (code, len) = fixed_lit_code(byte as u16);
        w.write_code(code, len);
    };

    let n = data.len();
    let mut head = vec![usize::MAX; HASH_SIZE];
    let mut prev = vec![usize::MAX; n.max(1)];
    let mut i = 0;
    while i < n {
        let mut best_len = 0;
        let mut best_dist = 0;
        if i + MIN_MATCH <= n {
            let h = hash3(data, i);
            let mut cand = head[h];
            let mut chain = 0;
            while cand != usize::MAX && i - cand <= 32768 && chain < 128 {
                let max_len = (n - i).min(MAX_MATCH);
                let mut len = 0;
                while len < max_len && data[cand + len] == data[i + len] {
                    len += 1;
                }
                if len > best_len {
                    best_len = len;
                    best_dist = i - cand;
                    if len >= max_len {
                        break;
                    }
                }
                cand = prev[cand];
                chain += 1;
            }
            prev[i] = head[h];
            head[h] = i;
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
            // Insert hash entries for the bytes the match covers (skip the first, already inserted).
            let end = i + best_len;
            let mut j = i + 1;
            while j < end && j + MIN_MATCH <= n {
                let h = hash3(data, j);
                prev[j] = head[h];
                head[h] = j;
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
    let mut out = vec![0x78, 0x9c]; // CMF/FLG (deflate, default window, default level)
    out.extend_from_slice(&deflate(data));
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

pub fn zlib_decompress(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < 6 {
        return Err("zlib: input too short".into());
    }
    if data[0] & 0x0f != 8 {
        return Err("zlib: unsupported compression method".into());
    }
    let out = inflate(&data[2..])?;
    Ok(out)
}

pub fn gzip_compress(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff]; // magic, method, flags, mtime, xfl, os
    out.extend_from_slice(&deflate(data));
    out.extend_from_slice(&crc32(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

/// Stream one gzip member with bounded history and verify its trailer. The caller
/// must keep the output private until this returns and archive integrity passes.
pub fn gzip_stream(
    input: &mut dyn std::io::Read,
    limit: usize,
    mut emit: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    use std::io::Read;
    let mut reader = BitReader::new(input);
    let mut header = [0; 10];
    reader
        .data
        .read_exact(&mut header)
        .map_err(|e| e.to_string())?;
    let flags = header[3];
    if header[..3] != [31, 139, 8] || flags & 224 != 0 {
        return Err("invalid gzip header".into());
    }
    if flags & 4 != 0 {
        for _ in 0..reader.bits(16)? {
            reader.bits(8)?;
        }
    }
    for flag in [8, 16] {
        if flags & flag != 0 {
            while reader.bits(8)? != 0 {}
        }
    }
    if flags & 2 != 0 {
        reader.bits(16)?;
    }
    let mut crc = 0;
    let mut size = 0u32;
    inflate_to(&mut reader, limit, &mut |bytes| {
        crc = crc32_from(crc, bytes);
        size = size.wrapping_add(bytes.len() as u32);
        emit(bytes)
    })?;
    reader.align_to_byte();
    for expected in [crc, size] {
        let value = reader.bits(16)? | (reader.bits(16)? << 16);
        if value != expected {
            return Err("invalid gzip trailer".into());
        }
    }
    if reader.bit_cnt != 0 || reader.data.read(&mut [0]).map_err(|e| e.to_string())? != 0 {
        return Err("trailing gzip data".into());
    }
    Ok(())
}

pub fn gzip_decompress(data: &[u8]) -> Result<Vec<u8>, String> {
    gzip_decompress_limited(data, usize::MAX)
}

/// Stop before a compressed input expands beyond the caller’s byte budget.
pub fn gzip_decompress_limited(data: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    if data.len() < 18 || data[0] != 0x1f || data[1] != 0x8b {
        return Err("gzip: bad magic".into());
    }
    if data[2] != 8 {
        return Err("gzip: unsupported compression method".into());
    }
    let flags = data[3];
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
        pos += 2; // FHCRC
    }
    if pos + 8 > data.len() {
        return Err("gzip: truncated".into());
    }
    inflate_limited(&data[pos..data.len() - 8], limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_codes_consume_only_the_matching_bits() {
        // One symbol at each length, then a second 15-bit symbol.
        let table = Huffman::new(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 15]);
        for len in 1..=15 {
            let bytes = ((1u16 << (len - 1)) - 1).to_le_bytes();
            let mut input = bytes.as_slice();
            let mut reader = BitReader::new(&mut input);
            assert_eq!(table.decode(&mut reader).unwrap(), len - 1);
            assert_eq!(table.decode(&mut reader).unwrap(), 0);
        }
        let mut input = &[255, 255][..];
        let mut reader = BitReader::new(&mut input);
        assert_eq!(table.decode(&mut reader).unwrap(), 15);
        assert!(table.decode(&mut reader).is_err());
    }

    #[test]
    fn crc_matches_bytewise_updates_at_all_chunk_boundaries() {
        let bytes: Vec<u8> = (0..=255).collect();
        assert_eq!(crc32(b"123456789"), 0xcbf43926);
        let expected = bytes
            .iter()
            .fold(0, |crc, b| crc32_from(crc, std::slice::from_ref(b)));
        for i in 0..=bytes.len() {
            assert_eq!(crc32_from(crc32(&bytes[..i]), &bytes[i..]), expected);
        }
    }

    #[test]
    fn stored_blocks_drain_prefetched_bytes_and_gzip_rejects_extra_input() {
        let raw = [0, 1, 0, 254, 255, b'a', 1, 2, 0, 253, 255, b'b', b'c'];
        assert_eq!(inflate(&raw).unwrap(), b"abc");
        let mut gzip = gzip_compress(b"abc");
        gzip.push(0);
        assert!(gzip_stream(&mut gzip.as_slice(), 3, |_| Ok(())).is_err());
    }

    fn roundtrip(data: &[u8]) {
        assert_eq!(inflate(&deflate(data)).unwrap(), data, "raw deflate");
        assert_eq!(zlib_decompress(&zlib_compress(data)).unwrap(), data, "zlib");
        assert_eq!(gzip_decompress(&gzip_compress(data)).unwrap(), data, "gzip");
    }

    #[test]
    fn streamed_gzip_retains_history_and_checks_trailer() {
        let original: Vec<u8> = (0..260_000).map(|i| (i % 251) as u8).collect();
        let mut archive = gzip_compress(&original);
        let mut parts = Vec::new();
        gzip_stream(&mut archive.as_slice(), original.len(), |data| {
            parts.push(data.to_owned());
            Ok(())
        })
        .unwrap();
        assert!(parts.len() > 2);
        assert_eq!(parts.concat(), original);
        assert!(gzip_stream(&mut archive.as_slice(), original.len() - 1, |_| Ok(())).is_err());
        let trailer = archive.len() - 8;
        archive[trailer] ^= 1;
        assert!(gzip_stream(&mut archive.as_slice(), original.len(), |_| Ok(())).is_err());
        assert!(gzip_stream(&mut &archive[..trailer], original.len(), |_| Ok(())).is_err());
    }

    #[test]
    fn gzip_expansion_limit() {
        let data = [b'a'; 4096];
        let gzip = gzip_compress(&data);
        assert_eq!(gzip_decompress_limited(&gzip, data.len()).unwrap(), data);
        assert!(gzip_decompress_limited(&gzip, data.len() - 1).is_err());
        assert!(gzip_decompress_limited(&gzip, 0).is_err());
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
    fn compresses_repetitive_input() {
        let data = "abcabcabcabc".repeat(100);
        let compressed = deflate(data.as_bytes());
        assert!(
            compressed.len() < data.len() / 2,
            "expected real compression"
        );
    }

    #[test]
    fn checksums_match_known_values() {
        assert_eq!(adler32(b"Wikipedia"), 0x11E60398);
        assert_eq!(crc32(b"123456789"), 0xCBF43926);
    }
}
