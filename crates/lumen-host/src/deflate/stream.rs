//! Single-member gzip input for bounded registry downloads. Keep a sliding
//! history window and stream output to a private staging area.
use super::{
    copy_match, crc32_from, dynamic_lengths, fixed_huffman, CodeReader, Huffman, DIST_BASE,
    DIST_EXTRA, LENGTH_BASE, LENGTH_EXTRA,
};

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

impl CodeReader for BitReader<'_> {
    fn bits(&mut self, count: u32) -> Result<u32, String> {
        self.bits(count)
    }
    #[inline]
    fn symbol(&mut self, table: &Huffman) -> Result<u16, String> {
        if let Some(prefix) = &table.prefix {
            self.fill(9)?;
            let entry = prefix[(self.bit_buf & 511) as usize];
            let len = (entry & 15) as u32;
            if len != 0 && len <= self.bit_cnt {
                self.bit_buf >>= len;
                self.bit_cnt -= len;
                return Ok(entry >> 4);
            }
        }
        table.decode_long(self)
    }
}

/// A decoded span with up to 32 KiB of private DEFLATE history.
/// The consumer can borrow the span or transfer its backing allocation
/// to a worker in exchange for a recycled buffer.
pub struct DecodedChunk<'a> {
    data: &'a mut Vec<u8>,
    start: usize,
}
impl DecodedChunk<'_> {
    pub fn bytes(&self) -> &[u8] {
        &self.data[self.start..]
    }
    pub fn exchange(self, mut spare: Vec<u8>) -> (Vec<u8>, usize) {
        spare.clear();
        spare.extend_from_slice(&self.data[self.data.len().saturating_sub(32768)..]);
        (std::mem::replace(self.data, spare), self.start)
    }
}

struct Window<'a> {
    data: Vec<u8>,
    sent: usize,
    limit: usize,
    emit: &'a mut dyn FnMut(DecodedChunk<'_>) -> Result<(), String>,
}

impl Window<'_> {
    fn flush(&mut self) -> Result<(), String> {
        let before = self.data.len();
        (self.emit)(DecodedChunk {
            data: &mut self.data,
            start: self.sent,
        })?;
        // Only the last 32 KiB can be referenced by subsequent matches.
        let discard = self.data.len().saturating_sub(32768);
        self.data.drain(..discard);
        self.limit -= before - self.data.len();
        self.sent = self.data.len();
        Ok(())
    }
}

// Decode only complete tokens from the currently buffered input. Leave
// room for two literals and a maximum match, then use the checked reader
// for long codes, partial tokens, and the last bytes before the limit.
fn fast(
    reader: &mut BitReader,
    window: &mut Window,
    lit: &Huffman,
    dist: &Huffman,
) -> Result<(), String> {
    use std::io::BufRead;
    let out = &mut window.data;
    let stop = window.limit.min(131072).saturating_sub(260);
    if reader.bit_cnt > 31 || out.len() >= stop || reader.data.buffer().len() < 24 {
        return Ok(());
    }
    let mut input = super::BitReader::new(reader.data.buffer());
    input.bit_buf = reader.bit_buf as u32;
    input.bit_cnt = reader.bit_cnt;
    #[cfg(target_arch = "x86_64")]
    if let (Some(l), Some(d)) = (&lit.short, &dist.short) {
        out.reserve((stop - out.len()).min(8192) + 40);
        // SAFETY: short tables are constructed only on BMI2+AVX2 hosts.
        // CHECK=true validates every distance against retained history.
        unsafe {
            super::short_matches::<true>(&mut input, out, l, d, 0, stop);
        }
    }
    if let (Some(l), Some(d)) = (&lit.actions, &dist.actions) {
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("bmi2") {
            // SAFETY: BMI2 support was detected above.
            unsafe {
                super::inflate_bmi2(&mut input, out, l, d, 0, stop)?;
            }
        } else {
            super::inflate_words(&mut input, out, l, d, 0, stop)?;
        }
        #[cfg(not(target_arch = "x86_64"))]
        super::inflate_words(&mut input, out, l, d, 0, stop)?;
    }
    reader.bit_buf = input.bit_buf as u64;
    reader.bit_cnt = input.bit_cnt;
    let consumed = input.pos;
    reader.data.consume(consumed);
    Ok(())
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
        fast(reader, window, lit, dist)?;
        let out = &mut window.data;
        let limit = window.limit;
        let sym = reader.symbol(lit)?;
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
                let dsym = reader.symbol(dist)? as usize;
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
                if distance == 1 {
                    out.resize(out.len() + length, out[out.len() - 1]);
                } else {
                    copy_match(out, distance, length);
                }
            }
            _ => return Err("inflate: invalid literal/length symbol".into()),
        }
    }
}

fn inflate_to(
    reader: &mut BitReader,
    limit: usize,
    emit: &mut dyn FnMut(DecodedChunk<'_>) -> Result<(), String>,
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
                let (lit, dist) = fixed_huffman();
                inflate_block(reader, &mut window, lit, dist)?;
            }
            2 => {
                let (lengths, split) = dynamic_lengths(reader)?;
                #[cfg(target_arch = "x86_64")]
                if split <= 284
                    && reader.data.buffer().len() >= 4096
                    && is_x86_feature_detected!("bmi2")
                    && is_x86_feature_detected!("avx2")
                {
                    let lit = Huffman::new(&lengths[..split]).short_table(false)?;
                    let dist = Huffman::new(&lengths[split..]).short_table(true)?;
                    inflate_block(reader, &mut window, &lit, &dist)?;
                } else {
                    inflate_indexed(reader, &mut window, &lengths, split)?;
                }
                #[cfg(not(target_arch = "x86_64"))]
                inflate_indexed(reader, &mut window, &lengths, split)?;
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

fn inflate_indexed(
    reader: &mut BitReader,
    window: &mut Window,
    lengths: &[u8],
    split: usize,
) -> Result<(), String> {
    let lit = Huffman::indexed(&lengths[..split])?;
    let dist = Huffman::indexed(&lengths[split..])?;
    inflate_block(reader, window, &lit, &dist)
}

/// Stream one gzip member with bounded history and verify its trailer. The caller
/// must keep the output private until this returns and archive integrity passes.
pub fn gzip_stream(
    input: &mut dyn std::io::Read,
    limit: usize,
    mut emit: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    gzip_chunks(input, limit, |chunk| emit(chunk.bytes()))
}

/// Like gzip_stream, with ownership transfer for pipelined consumers.
pub fn gzip_chunks(
    input: &mut dyn std::io::Read,
    limit: usize,
    mut emit: impl FnMut(DecodedChunk<'_>) -> Result<(), String>,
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
    let mut header_crc = crc32_from(0, &header);
    let mut next = || -> Result<u8, String> {
        let byte = reader.bits(8)? as u8;
        if flags & 2 != 0 {
            header_crc = crc32_from(header_crc, &[byte]);
        }
        Ok(byte)
    };
    if flags & 4 != 0 {
        let count = u16::from_le_bytes([next()?, next()?]);
        for _ in 0..count {
            next()?;
        }
    }
    for flag in [8, 16] {
        if flags & flag != 0 {
            while next()? != 0 {}
        }
    }
    if flags & 2 != 0 && reader.bits(16)? != header_crc & 0xffff {
        return Err("gzip: header CRC mismatch".into());
    }
    let mut crc = 0;
    let mut size = 0u32;
    inflate_to(&mut reader, limit, &mut |bytes| {
        crc = crc32_from(crc, bytes.bytes());
        size = size.wrapping_add(bytes.bytes().len() as u32);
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

#[cfg(test)]
mod tests {
    use super::super::{crc32, gzip_compress, inflate};
    use super::*;

    #[test]
    fn long_codes_consume_only_the_matching_bits() {
        // One symbol at each length, then a second 15-bit symbol.
        let table =
            Huffman::indexed(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 15]).unwrap();
        for len in 1..=15 {
            let bytes = ((1u16 << (len - 1)) - 1).to_le_bytes();
            let mut input = bytes.as_slice();
            let mut reader = BitReader::new(&mut input);
            assert_eq!(reader.symbol(&table).unwrap(), len - 1);
            assert_eq!(reader.symbol(&table).unwrap(), 0);
        }
        let mut input = &[255, 255][..];
        let mut reader = BitReader::new(&mut input);
        assert_eq!(reader.symbol(&table).unwrap(), 15);
        assert!(reader.symbol(&table).is_err());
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
        gzip.splice(10..gzip.len() - 8, raw);
        let mut decoded = Vec::new();
        gzip_stream(&mut gzip.as_slice(), 3, |chunk| {
            decoded.extend_from_slice(chunk);
            Ok(())
        })
        .unwrap();
        assert_eq!(decoded, b"abc");
        gzip.push(0);
        assert!(gzip_stream(&mut gzip.as_slice(), 3, |_| Ok(())).is_err());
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
    fn validates_header_crc() {
        let mut data = gzip_compress(b"header");
        data[3] = 2;
        let crc = crc32(&data[..10]) as u16;
        data.splice(10..10, crc.to_le_bytes());
        gzip_stream(&mut data.as_slice(), 6, |_| Ok(())).unwrap();
        data[10] ^= 1;
        assert!(gzip_stream(&mut data.as_slice(), 6, |_| Ok(())).is_err());
    }
}

#[test]
fn exchanged_buffers_preserve_history_limits_and_crc() {
    let bytes: Vec<u8> = (0..900_000).map(|i| (i % 251) as u8).collect();
    let gz = super::gzip_compress(&bytes);
    for limit in [bytes.len(), bytes.len() - 1] {
        let mut spare = Vec::new();
        let mut out = Vec::new();
        let res = gzip_chunks(&mut gz.as_slice(), limit, |chunk| {
            let (data, start) = chunk.exchange(std::mem::take(&mut spare));
            out.extend_from_slice(&data[start..]);
            spare = data;
            Ok(())
        });
        if limit == bytes.len() {
            res.unwrap();
            assert_eq!(out, bytes);
        } else {
            assert!(res.is_err());
        }
    }
}
