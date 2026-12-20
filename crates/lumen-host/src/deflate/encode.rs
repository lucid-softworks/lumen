//! Block selection and canonical Huffman coding for large inputs.
use super::*;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

// Keep random-access tables small and let an incompressible block
// fall back to a single stored block with a 16-bit LEN.
const BLOCK: usize = u16::MAX as usize;

#[derive(Clone, Copy, Default)]
struct Code {
    bits: u16,
    len: u8,
}

impl Code {
    fn emit(self, w: &mut BitWriter) {
        w.write(self.bits as u32, self.len as u32);
    }
}

// Construct a full binary tree, smoothing skewed weights only when a
// code exceeds the RFC 1951 limit. Zero-frequency symbols stay absent.
fn tree<const N: usize>(freq: &[u32; N], limit: u8) -> [Code; N] {
    let mut weights = *freq;
    let mut heap = BinaryHeap::with_capacity(N);
    let mut depth = [0u8; 2 * 286];
    let mut parent = [0usize; 2 * 286];
    loop {
        heap.clear();
        for (i, &weight) in weights.iter().enumerate() {
            if weight != 0 {
                heap.push(Reverse((weight, i)));
            }
        }
        if heap.len() == 1 {
            let &Reverse((_, i)) = heap.peek().unwrap();
            heap.push(Reverse((0, usize::from(i == 0))));
        }
        let mut next = N;
        while heap.len() > 1 {
            let Reverse((a, left)) = heap.pop().unwrap();
            let Reverse((b, right)) = heap.pop().unwrap();
            parent[left] = next;
            parent[right] = next;
            heap.push(Reverse((a + b, next)));
            next += 1;
        }
        depth[next - 1] = 0;
        for i in (0..next - 1).rev() {
            depth[i] = if parent[i] == 0 {
                0
            } else {
                depth[parent[i]] + 1
            };
        }
        if depth[..N].iter().all(|&len| len <= limit) {
            break;
        }
        for weight in &mut weights {
            *weight = weight.div_ceil(2);
        }
    }
    let mut codes = [Code::default(); N];
    let mut counts = [0u32; 16];
    for &len in &depth[..N] {
        counts[len as usize] += 1;
    }
    let mut next = [0u32; 16];
    for len in 2..=limit as usize {
        next[len] = (next[len - 1] + counts[len - 1]) << 1;
    }
    for i in 0..N {
        let len = depth[i];
        if len != 0 {
            let value = &mut next[len as usize];
            codes[i] = Code {
                bits: (value.reverse_bits() >> (32 - len)) as u16,
                len,
            };
            *value += 1;
        }
    }
    codes
}

fn used(codes: &[Code]) -> usize {
    codes.iter().rposition(|c| c.len != 0).map_or(0, |i| i + 1)
}

// Emit the two alphabets as one run-length encoded sequence of code lengths.
fn header(w: &mut BitWriter, lit: &[Code], dist: &[Code]) {
    let nl = used(lit).max(257);
    let nd = used(dist).max(1);
    let mut lengths = [0u8; 316];
    for (slot, c) in lengths.iter_mut().zip(lit[..nl].iter().chain(&dist[..nd])) {
        *slot = c.len;
    }
    let mut runs = Vec::new();
    let mut freq = [0; 19];
    let mut emit = |sym: usize, extra: usize, bits: u32| {
        freq[sym] += 1;
        runs.push((sym, extra as u32, bits));
    };
    let mut i = 0;
    while i < nl + nd {
        let len = lengths[i];
        let start = i;
        while i < nl + nd && lengths[i] == len {
            i += 1;
        }
        let mut n = i - start;
        if len == 0 {
            while n >= 11 {
                let count = n.min(138);
                emit(18, count - 11, 7);
                n -= count;
            }
            if n >= 3 {
                emit(17, n - 3, 3);
                n = 0;
            }
        } else {
            emit(len as usize, 0, 0);
            n -= 1;
            while n >= 3 {
                let count = n.min(6);
                emit(16, count - 3, 2);
                n -= count;
            }
        }
        for _ in 0..n {
            emit(len as usize, 0, 0);
        }
    }
    let codes = tree(&freq, 7);
    let nc = CODE_LENGTH_ORDER
        .iter()
        .rposition(|&s| codes[s].len != 0)
        .unwrap()
        .max(3)
        + 1;
    w.write((nl - 257) as u32, 5);
    w.write((nd - 1) as u32, 5);
    w.write((nc - 4) as u32, 4);
    for &sym in &CODE_LENGTH_ORDER[..nc] {
        w.write(codes[sym].len as u32, 3);
    }
    for (sym, extra, bits) in runs {
        codes[sym].emit(w);
        w.write(extra, bits);
    }
}

#[derive(Clone, Copy)]
struct Token {
    symbol: u16,
    distance: u16,
    extra: u8,
    dsym: u8,
    count: u16,
}

#[derive(Default)]
struct Workspace {
    tokens: Vec<Token>,
    heads: Vec<u16>,
}

struct Block<'a> {
    tokens: &'a mut Vec<Token>,
    lit: [u32; 286],
    dist: [u32; 30],
}

impl Block<'_> {
    fn literal(&mut self, byte: u8) {
        self.lit[byte as usize] += 1;
        self.tokens.push(Token {
            symbol: byte as u16,
            distance: 0,
            extra: 0,
            dsym: 30,
            count: 1,
        });
    }

    #[inline]
    fn matched(&mut self, length: usize, distance: usize, count: u32) {
        const LENGTHS: [(u16, u8); 259] = {
            let mut arr = [(0, 0); 259];
            let mut i = 0;
            while i < 29 {
                let mut j = LENGTH_BASE[i] as usize;
                while j <= 258 && (i == 28 || j < LENGTH_BASE[i + 1] as usize) {
                    arr[j] = (257 + i as u16, (j - LENGTH_BASE[i] as usize) as u8);
                    j += 1;
                }
                i += 1;
            }
            arr
        };
        let (symbol, extra) = LENGTHS[length];
        let dsym = dist_symbol(distance).0 as u8;
        self.lit[symbol as usize] += count;
        self.dist[dsym as usize] += count;
        self.tokens.push(Token {
            symbol,
            distance: distance as u16,
            extra,
            dsym,
            count: count as u16,
        });
    }

    fn write(&mut self, w: &mut BitWriter) {
        self.lit[256] = 1;
        if self.dist.iter().all(|&n| n == 0) {
            self.dist[0] = 1;
        }
        let lit = tree(&self.lit, 15);
        let dist = tree(&self.dist, 15);
        header(w, &lit, &dist);
        // Slot 30 emits no distance bits for literals. This lets a
        // single word store handle both literals and complete matches.
        let mut dists = [(Code::default(), 0u16, 0u8); 31];
        for i in 0..30 {
            dists[i] = (dist[i], DIST_BASE[i], dist[i].len + DIST_EXTRA[i]);
        }
        let mut extras = [0u8; 286];
        extras[257..].copy_from_slice(&LENGTH_EXTRA);
        let mut pending = w.bit_buf as u64;
        let mut nbits = w.bit_cnt;
        for t in self.tokens.iter() {
            if t.count > 1 {
                while nbits >= 8 {
                    w.out.push(pending as u8);
                    pending >>= 8;
                    nbits -= 8;
                }
                w.bit_buf = pending as u32;
                w.bit_cnt = nbits;
                // Long runs consist of repeated maximum-length matches.
                let l = lit[285];
                let d = t.dsym as usize;
                let code = dist[d];
                let n = l.len + code.len;
                let bits = l.bits as u64
                    | ((code.bits as u64) << l.len)
                    | (((t.distance - DIST_BASE[d]) as u64) << n);
                let len = n + DIST_EXTRA[d];
                if len <= 24 {
                    let mut packed = bits as u32;
                    let mut width = len;
                    while width * 2 <= 24 {
                        packed |= packed << width;
                        width *= 2;
                    }
                    let batch = (width / len) as u16;
                    for _ in 0..t.count / batch {
                        w.write(packed, width as u32);
                    }
                    for _ in 0..t.count % batch {
                        w.write(bits as u32, len as u32);
                    }
                } else {
                    for _ in 0..t.count {
                        l.emit(w);
                        code.emit(w);
                        w.write((t.distance - DIST_BASE[d]) as u32, DIST_EXTRA[d] as u32);
                    }
                }
                pending = w.bit_buf as u64;
                nbits = w.bit_cnt;
                continue;
            }
            let code = lit[t.symbol as usize];
            let d = t.dsym as usize;
            let (dc, base, width) = dists[d];
            let extra = extras[t.symbol as usize];
            let dist_bits = dc.bits as u64 | (((t.distance - base) as u64) << dc.len);
            let bits = code.bits as u64 | (((dist_bits << extra) | t.extra as u64) << code.len);
            pending |= bits << nbits;
            nbits += (code.len + extra + width) as u32;
            let pos = w.out.len();
            // SAFETY: a token occupies at most 48 bits and the pending
            // prefix at most seven. Reserve a full word but expose only
            // complete bytes, overwriting the partial byte next time.
            w.out.reserve(8);
            unsafe {
                w.out
                    .as_mut_ptr()
                    .add(pos)
                    .cast::<u64>()
                    .write_unaligned(pending.to_le());
                w.out.set_len(pos + (nbits / 8) as usize);
            }
            pending >>= nbits & !7;
            nbits &= 7;
        }
        while nbits >= 8 {
            w.out.push(pending as u8);
            pending >>= 8;
            nbits -= 8;
        }
        w.bit_buf = pending as u32;
        w.bit_cnt = nbits;
        lit[256].emit(w);
    }
}

pub(super) fn stored(w: &mut BitWriter, data: &[u8], last: bool) {
    let mut chunks = data.chunks(u16::MAX as usize);
    while let Some(chunk) = chunks.next() {
        w.write(u32::from(last && chunks.len() == 0), 3);
        if w.bit_cnt != 0 {
            w.write(0, 8 - w.bit_cnt);
        }
        let len = chunk.len() as u16;
        w.out.extend_from_slice(&len.to_le_bytes());
        w.out.extend_from_slice(&(!len).to_le_bytes());
        w.out.extend_from_slice(chunk);
    }
}

// A sparse probe across the block avoids filling match tables for noise.
// Require both a broad byte distribution and few repeated four-byte words.
fn looks_incompressible(data: &[u8]) -> bool {
    if data.len() < 4096 {
        return false;
    }
    let mut seen = [0u64; 4];
    let mut words = [0u32; 256];
    let mut hits = 0;
    for sample in data.chunks(data.len() / 8).take(8) {
        for chunk in sample[..64].chunks_exact(4) {
            for &b in chunk {
                seen[b as usize >> 6] |= 1u64 << (b & 63);
            }
            let v = u32::from_le_bytes(chunk.try_into().unwrap());
            let index = (v.wrapping_mul(2654435761) >> 24) as usize;
            if words[index] == v {
                hits += 1;
                if hits > 2 {
                    return false;
                }
            }
            words[index] = v;
        }
    }
    if seen.iter().map(|v| v.count_ones()).sum::<u32>() < 200 {
        return false;
    }
    // Sparse samples can miss a repeating binary pattern whose period
    // is coprime with the sample stride. Check for a nearby prefix match.
    let mut rest = &data[1..1024];
    while let Some(i) = rest.iter().position(|&byte| byte == data[0]) {
        rest = &rest[i..];
        if rest.starts_with(&data[..16]) {
            return false;
        }
        rest = &rest[1..];
    }
    true
}

fn hash(bytes: &[u8]) -> usize {
    let word = u64::from_le_bytes(bytes[..8].try_into().unwrap()) << 16;
    (word.wrapping_mul(11400714819323198485) >> 50) as usize
}

fn tokenize(block: &mut Block, data: &[u8], heads: &mut Vec<u16>) {
    heads.clear();
    heads.resize(1 << 14, 0);
    block.literal(data[0]);
    let mut i = 1;
    while i + 8 <= data.len() {
        let slot = hash(&data[i..]);
        // Zero is a valid initial candidate. Always compare the bytes,
        // including on an unused slot or a hash collision.
        let prev = std::mem::replace(&mut heads[slot], i as u16) as usize;
        let distance = i - prev;
        let a = u64::from_le_bytes(data[i..i + 8].try_into().unwrap());
        let b = u64::from_le_bytes(data[prev..prev + 8].try_into().unwrap());
        if distance > WINDOW || (a ^ b) as u32 != 0 {
            block.literal(data[i]);
            i += 1;
            continue;
        }
        let mut end = i + ((a ^ b).trailing_zeros() / 8) as usize;
        // Compare the next two words together before extending long matches.
        if a == b && end + 16 <= data.len() {
            let diff = |p: usize| {
                u64::from_le_bytes(data[p..p + 8].try_into().unwrap())
                    ^ u64::from_le_bytes(data[p - distance..p - distance + 8].try_into().unwrap())
            };
            let first = diff(end);
            let second = diff(end + 8);
            end += (first.trailing_zeros() / 8) as usize
                + if first == 0 {
                    (second.trailing_zeros() / 8) as usize
                } else {
                    0
                };
        }
        if a == b && (end - i == 24 || end + 16 > data.len()) {
            while end + 8 <= data.len() {
                let a = u64::from_le_bytes(data[end..end + 8].try_into().unwrap());
                let b = u64::from_le_bytes(
                    data[end - distance..end - distance + 8].try_into().unwrap(),
                );
                if a != b {
                    end += ((a ^ b).trailing_zeros() / 8) as usize;
                    break;
                }
                end += 8;
            }
            while end < data.len() && data[end] == data[end - distance] {
                end += 1;
            }
        }
        if end - i >= MAX_MATCH {
            let count = (end - i) / MAX_MATCH;
            block.matched(MAX_MATCH, distance, count as u32);
            i += MAX_MATCH * count;
        }
        if end - i >= MIN_MATCH {
            block.matched(end - i, distance, 1);
            i = end;
        }
    }
    for &b in &data[i..] {
        block.literal(b);
    }
}

// A long periodic run needs only one literal prefix and a run of
// identical matches. Verify the full input before skipping tokenization.
fn short_period(data: &[u8]) -> Option<usize> {
    if data.len() < 256 {
        return None;
    }
    (1..=64).find(|&period| {
        data[..16] == data[period..period + 16] && data[period..] == data[..data.len() - period]
    })
}

fn periodic(block: &mut Block, data: &[u8], period: usize) {
    for &b in &data[..period] {
        block.literal(b);
    }
    let count = (data.len() - period) / MAX_MATCH;
    if count != 0 {
        block.matched(MAX_MATCH, period, count as u32);
    }
    let rem = (data.len() - period) % MAX_MATCH;
    if rem >= MIN_MATCH {
        block.matched(rem, period, 1);
    } else {
        for &b in &data[data.len() - rem..] {
            block.literal(b);
        }
    }
}

pub(super) fn encode(data: &[u8], out: &mut Vec<u8>) {
    thread_local! { static WORK: RefCell<Workspace> = RefCell::default(); }
    WORK.with_borrow_mut(|work| {
        let mut w = BitWriter::new(out);
        // Large uniform streams can use a single tree. Limit the count
        // of 258-byte matches in a token to u16::MAX.
        let period = (data.len() <= MAX_MATCH * u16::MAX as usize)
            .then(|| short_period(data))
            .flatten();
        let mut remaining = data;
        while !remaining.is_empty() {
            // Share a Huffman tree across up to four compressible chunks.
            // Reset match positions per chunk so they still fit in u16.
            // Stop before noise to preserve the stored-block fast path.
            let mut size = remaining.len().min(BLOCK);
            let store = period.is_none() && (size < 32 || looks_incompressible(&remaining[..size]));
            if period.is_some() {
                size = remaining.len();
            } else if !store {
                while size < remaining.len() && size < 4 * BLOCK {
                    let end = (size + BLOCK).min(remaining.len());
                    if looks_incompressible(&remaining[size..end]) {
                        break;
                    }
                    size = end;
                }
            }
            let chunk = &remaining[..size];
            remaining = &remaining[size..];
            let last = remaining.is_empty();
            if store {
                if w.out.len() < 16 {
                    w.out
                        .reserve(data.len() + 5 * data.len().div_ceil(BLOCK) + 8);
                }
                stored(&mut w, chunk, last);
                continue;
            }
            work.tokens.clear();
            let mut block = Block {
                tokens: &mut work.tokens,
                lit: [0; 286],
                dist: [0; 30],
            };
            if let Some(p) = period {
                periodic(&mut block, chunk, p);
            } else {
                for part in chunk.chunks(BLOCK) {
                    tokenize(&mut block, part, &mut work.heads);
                }
            }
            let checkpoint = (w.out.len(), w.bit_buf, w.bit_cnt);
            w.write(4 | u32::from(last), 3);
            block.write(&mut w);
            if w.out.len() - checkpoint.0 >= chunk.len() {
                w.out.truncate(checkpoint.0);
                w.bit_buf = checkpoint.1;
                w.bit_cnt = checkpoint.2;
                stored(&mut w, chunk, last);
            }
        }
        w.finish();
    });
}
