//! A compact binary (de)serializer for the parse AST, so the runtime's static JS glue can be
//! parsed once at build time and *decoded* (much cheaper than lex+parse) on every boot.
//!
//! Design points:
//! - **Optimization, not source of truth.** [`decode_owned`] can fail (version skew, truncation); the
//!   caller falls back to re-parsing the original source, so a codec bug can never miscompile —
//!   at worst it costs a parse. A `MAGIC`+`VERSION` header makes skew a clean decode error.
//! - **Ordinary snapshots encode only parser output.** `Function`'s `scan`/`hoist`/`calls`/`code` are lazy
//!   runtime caches (`Cell`/`OnceCell`); decode initializes them empty, exactly as the parser
//!   leaves them. The versioned disk cache also saves checked bytecode and activation flags and reuses the
//!   checked input source. The separate executable image format in `aot` opts into compiled functions
//!   with its own reader and writer mode.
//! - Function bodies are validated on load but materialized only when execution or analysis
//!   needs them. Nested body boundaries share an immutable byte buffer, avoiding repeated scans.
//!   Immediately called function expressions decode eagerly to avoid an extra validation pass.
//! - Interned `&'static str` operators are re-interned from the lexer's keyword/punctuation tables on
//!   decode (every op the parser emits comes from those tables).
//!
//! The format is a preorder walk with a `u8` tag per enum, LEB128 lengths, little-endian `f64`,
//! and a trailing table of shared source texts. Function/class source records reference UTF-8
//! ranges in that table. It is an internal build/runtime contract, never persisted across builds.

use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use crate::ast::*;
use crate::bigint::JsBigInt;
use crate::diagnostics::{Locations, SourceFile};
use crate::token::{keyword_ref, punctuation_ref};

pub(crate) mod aot;
mod validate;

#[derive(Debug)]
pub(crate) enum Bytes {
    Plain(Cow<'static, [u8]>),
    #[cfg(lumen_reflink)]
    Mapped(Rc<crate::compile_cache::mapping::Mapping>, usize),
}

impl std::ops::Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Self::Plain(bytes) => bytes,
            #[cfg(lumen_reflink)]
            Self::Mapped(map, start) => &map[*start..],
        }
    }
}

pub(crate) type BodyDirectory = Rc<RefCell<Vec<(usize, usize)>>>;

struct DecodedSource {
    file: Option<Rc<SourceFile>>,
    bytes: Rc<Bytes>,
    body_end: usize,
    roots: Vec<SharedSource>,
    index: &'static [(u32, u32, u8)],
    next_body: Cell<usize>,
    // Validation visits bodies in increasing offset order, so a flat
    // directory needs no hashing or sorting. Mappings share this directory.
    nested: BodyDirectory,
    disk: bool,
}

impl DecodedSource {
    fn indexed_body(&self, start: usize) -> R<(usize, u8)> {
        // The bootstrap walks sibling functions in source order. Skip over
        // small nested subtrees, but bound the scan when a deferred body is
        // materialized later, potentially in arbitrary order.
        let next = self.next_body.get();
        let pos = self.index[next..]
            .iter()
            .take(8)
            .position(|entry| entry.0 as usize == start)
            .map(|offset| next + offset)
            .or_else(|| {
                self.index
                    .binary_search_by_key(&start, |entry| entry.0 as usize)
                    .ok()
            })
            .ok_or("snapshot: missing embedded body")?;
        self.next_body.set(pos + 1);
        let (_, end, flags) = self.index[pos];
        Ok((end as usize, flags))
    }
}

/// A body range is exposed only after every tag, field and nested body has been validated.
#[derive(Clone)]
pub(crate) struct DeferredBody {
    image: std::ops::Range<usize>,
    source: Rc<DecodedSource>,
    start: usize,
    end: usize,
    depth: usize,
}

impl DeferredBody {
    pub(crate) fn image(&self) -> Option<(Rc<Bytes>, std::ops::Range<usize>)> {
        (!self.image.is_empty()).then(|| (self.source.bytes.clone(), self.image.clone()))
    }

    pub(crate) fn decode(&self) -> Vec<Stmt> {
        let mut reader = Reader {
            native: None,
            aot: None,
            buf: &self.source.bytes[..self.source.body_end],
            pos: self.start,
            depth: self.depth,
            source: Some(&self.source),
            roots: &self.source.roots,
        };
        let body = dec_stmts(&mut reader).expect("validated snapshot body must decode");
        assert_eq!(reader.pos, self.end, "validated snapshot body boundary");
        body
    }
}

const MAGIC: u32 = 0x4c_53_4e_31; // "LSN1"
/// Bump on any AST or format change. A mismatch makes `decode` fail → caller re-parses.
const VERSION: u32 = 2;

// ---- writer / reader --------------------------------------------------------------------------

struct Writer {
    disk: bool,
    functions: usize,
    file: bool,
    operands: Option<aot::Operands>,
    native: Option<aot::Generator>,
    aot: bool,
    portable: bool,
    imports: Vec<String>,
    requires: Option<Vec<String>>,
    buf: Vec<u8>,
    limit: Option<usize>,
    depth: usize,
    failed: bool,
    index: Option<Vec<(u32, u32, u8)>>,
    source_ids: crate::fasthash::FastMap<(u8, usize), usize>,
    source_roots: Vec<FunctionSource>,
}

impl Writer {
    fn new(limit: Option<usize>) -> Self {
        Self {
            disk: false,
            functions: 0,
            file: false,
            operands: None,
            native: None,
            aot: false,
            portable: false,
            imports: Vec::new(),
            requires: None,
            buf: Vec::new(),
            limit,
            depth: 0,
            failed: false,
            index: None,
            source_ids: Default::default(),
            source_roots: Vec::new(),
        }
    }
    fn bytes(&mut self, bytes: &[u8]) {
        if self.failed || self.operands.is_some() {
            return;
        }
        if self
            .limit
            .is_some_and(|limit| bytes.len() > limit.saturating_sub(self.buf.len()))
        {
            self.failed = true;
            return;
        }
        self.buf.extend_from_slice(bytes);
    }
    fn enter(&mut self) -> bool {
        if self.failed || (self.limit.is_some() && self.depth >= 128) {
            // A parent must never look up a child that was skipped at the limit.
            self.native = None;
            self.failed = true;
            return false;
        }
        self.depth += 1;
        true
    }
    fn u8(&mut self, v: u8) {
        self.bytes(&[v]);
    }
    /// LEB128 unsigned varint (small counts/tags stay one byte).
    fn uv(&mut self, mut v: u64) {
        loop {
            let byte = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                self.u8(byte);
                break;
            }
            self.u8(byte | 0x80);
        }
    }
    fn f64(&mut self, v: f64) {
        self.bytes(&v.to_le_bytes());
    }
    fn bool(&mut self, v: bool) {
        self.u8(v as u8);
    }
    fn str(&mut self, s: &str) {
        self.uv(s.len() as u64);
        self.bytes(s.as_bytes());
    }
}

struct Reader<'a> {
    native: Option<&'static [aot::Entry]>,
    aot: Option<crate::bytecode::Tier>,
    buf: &'a [u8],
    pos: usize,
    depth: usize,
    source: Option<&'a Rc<DecodedSource>>,
    roots: &'a [SharedSource],
}

type R<T> = Result<T, String>;

impl<'a> Reader<'a> {
    fn activation(&mut self) -> R<(u8, std::ops::Range<usize>)> {
        if !self.source.is_some_and(|s| s.disk) {
            return Ok((0, 0..0));
        }
        let flags = self.u8()?;
        if flags & SCAN_DONE == 0 || flags & 0x80 != 0 {
            return Err("snapshot: invalid activation flags".into());
        }
        let n = self.string_bytes()?.len();
        Ok((flags, self.pos - n..self.pos))
    }
    fn count(&mut self) -> R<usize> {
        let n = usize::try_from(self.uv()?).map_err(|_| "snapshot: length overflow")?;
        if n > self.buf.len() - self.pos {
            return Err("snapshot: truncated sequence".into());
        }
        Ok(n)
    }
    fn nested<T>(&mut self, read: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        if self.depth >= 128 {
            return Err("snapshot: nesting limit".into());
        }
        self.depth += 1;
        let result = read(self);
        self.depth -= 1;
        result
    }
    fn u8(&mut self) -> R<u8> {
        let b = *self.buf.get(self.pos).ok_or("snapshot: truncated")?;
        self.pos += 1;
        Ok(b)
    }
    #[inline]
    fn uv(&mut self) -> R<u64> {
        if let Some(&byte @ 0..=127) = self.buf.get(self.pos) {
            self.pos += 1;
            return Ok(byte as u64);
        }
        self.long_varint()
    }
    fn long_varint(&mut self) -> R<u64> {
        let mut result = 0u64;
        let mut shift = 0;
        loop {
            let byte = self.u8()?;
            if shift == 63 && byte > 1 {
                return Err("snapshot: varint overflow".into());
            }
            result |= ((byte & 0x7f) as u64) << shift;
            if byte & 0x80 == 0 {
                return Ok(result);
            }
            shift += 7;
            if shift >= 64 {
                return Err("snapshot: varint overflow".into());
            }
        }
    }
    fn f64(&mut self) -> R<f64> {
        let end = self.pos + 8;
        let bytes = self
            .buf
            .get(self.pos..end)
            .ok_or("snapshot: truncated f64")?;
        self.pos = end;
        Ok(f64::from_le_bytes(bytes.try_into().unwrap()))
    }
    fn bool(&mut self) -> R<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("snapshot: bad boolean".into()),
        }
    }
    #[inline]
    fn string_bytes(&mut self) -> R<&'a [u8]> {
        let len = usize::try_from(self.uv()?).map_err(|_| "snapshot: length overflow")?;
        let end = self
            .pos
            .checked_add(len)
            .ok_or("snapshot: length overflow")?;
        let bytes = self
            .buf
            .get(self.pos..end)
            .ok_or("snapshot: truncated str")?;
        self.pos = end;
        Ok(bytes)
    }
    #[inline]
    fn str_slice(&mut self) -> R<&'a str> {
        std::str::from_utf8(self.string_bytes()?).map_err(|_| "snapshot: bad utf8".into())
    }
    fn str(&mut self) -> R<String> {
        Ok(self.str_slice()?.to_owned())
    }
    fn rcstr(&mut self) -> R<Rc<str>> {
        Ok(Rc::from(self.str_slice()?))
    }
}

/// Re-intern an operator string to the `&'static str` the parser would have used.
fn intern_op(s: &str) -> R<Operator> {
    let found = if s.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
        keyword_ref(s)
    } else {
        // Require a complete canonical spelling; a valid prefix followed by garbage
        // must still invalidate the snapshot.
        punctuation_ref(s)
    };
    found.ok_or_else(|| format!("snapshot: unknown operator {s:?}"))
}

// ---- public API -------------------------------------------------------------------------------

/// Encode a parsed script body to a snapshot blob.
pub fn encode(body: &[Stmt]) -> Vec<u8> {
    encode_with_limit(body, None).expect("unbounded snapshot writer")
}

/// Encode a bounded prepared script. Disk entries use a separate writer mode.
#[cfg(any(test, feature = "embed"))]
pub(crate) fn encode_limited(body: &[Stmt], limit: usize) -> Option<Vec<u8>> {
    encode_with_limit(body, Some(limit))
}

fn encode_with_limit(body: &[Stmt], limit: Option<usize>) -> Option<Vec<u8>> {
    write_script(Writer::new(limit), body).map(|w| w.buf)
}

/// Generate a Rust constant alongside an embedded snapshot. Only the build
/// scripts supply this index. Disk caches and ordinary snapshots still validate
/// every body when loaded. Check the full round trip before publishing offsets.
pub fn embedded_index(bytes: &[u8]) -> R<String> {
    let body = decode_owned(bytes.to_vec())?;
    let mut writer = Writer::new(None);
    writer.index = Some(Vec::new());
    let writer = write_script(writer, &body).ok_or("cannot re-encode snapshot")?;
    if writer.buf != bytes {
        return Err("embedded snapshot did not round trip".into());
    }
    let mut index = writer.index.unwrap();
    index.sort_unstable_by_key(|entry| entry.0);
    Ok(format!("({}, &{:?})", fingerprint(bytes), index))
}

/// Detect stale or mismatched build artifacts. This is not an authentication
/// check for external inputs.
fn fingerprint(bytes: &[u8]) -> u64 {
    use crate::fasthash::FxHasher;
    use std::hash::Hasher;
    // Independent accumulators let the CPU process multiple words per cycle
    // while still checking every byte of the embedded artifact.
    let mut lanes: [FxHasher; 4] = Default::default();
    let (blocks, tail) = bytes.as_chunks::<32>();
    for block in blocks {
        for (lane, &word) in lanes.iter_mut().zip(block.as_chunks::<8>().0) {
            lane.write_u64(u64::from_le_bytes(word));
        }
    }
    let mut hash = FxHasher::default();
    hash.write_u64(bytes.len() as u64);
    for lane in lanes {
        hash.write_u64(lane.finish());
    }
    hash.write(tail);
    hash.finish()
}

fn write_script(w: Writer, body: &[Stmt]) -> Option<Writer> {
    write_program(w, body, None, None)
}

/// Disk entries already contain the full source for collision checks. Refer
/// to it as root zero instead of serializing it again inside the snapshot.
/// The loader supplies the current path for files with diagnostic offsets.
pub(crate) fn encode_cache(
    body: &[Stmt],
    limit: usize,
    locations: Option<&Locations>,
    source: &str,
) -> Option<Vec<u8>> {
    write_program(Writer::new(Some(limit)), body, locations, Some(source)).map(|w| w.buf)
}

pub(crate) mod bundle;

fn write_header(w: &mut Writer) -> usize {
    w.uv(MAGIC as u64);
    w.uv(VERSION as u64);
    let at = w.buf.len();
    w.bytes(&0u64.to_le_bytes());
    at
}

fn write_program(
    mut w: Writer,
    body: &[Stmt],
    locations: Option<&Locations>,
    disk: Option<&str>,
) -> Option<Writer> {
    if let Some(source) = disk {
        w.buf
            .reserve(source.len().min(w.limit.unwrap_or(usize::MAX)));
    }
    w.disk = disk.is_some();
    w.file = locations.is_some();
    let offset_position = write_header(&mut w);
    enc_locations(&mut w, locations);
    enc_stmts(&mut w, body);
    if w.failed {
        return None;
    }
    // Roots were discovered while encoding the AST, so no extra AST traversal is needed.
    let table_start = w.buf.len();
    w.uv(w.source_roots.len() as u64);
    if let Some(source) = disk {
        // Decline synthetic programs or mixed-source ASTs.
        match w.source_roots.as_slice() {
            [] => {}
            [root] if &**root == source => {}
            _ => return None,
        }
    } else {
        for root in std::mem::take(&mut w.source_roots) {
            w.str(&root);
        }
    }
    if !w.failed {
        w.buf[offset_position..offset_position + 8]
            .copy_from_slice(&(table_start as u64).to_le_bytes());
    }
    (!w.failed).then_some(w)
}

/// Load every root before decoding any AST node. Deferred bodies then see an immutable table
/// regardless of when they are materialized; the AST reader cannot run into the table bytes.
fn decode_header(
    bytes: &[u8],
    backing: Option<&Rc<Bytes>>,
) -> R<(usize, usize, Vec<SharedSource>)> {
    read_header(bytes, backing, None)
}

fn read_header(
    bytes: &[u8],
    backing: Option<&Rc<Bytes>>,
    disk: Option<(&str, Option<&Locations>)>,
) -> R<(usize, usize, Vec<SharedSource>)> {
    let mut r = Reader {
        native: None,
        aot: None,
        buf: bytes,
        pos: 0,
        depth: 0,
        source: None,
        roots: &[],
    };
    if r.uv()? != MAGIC as u64 {
        return Err("snapshot: bad magic".into());
    }
    if r.uv()? != VERSION as u64 {
        return Err("snapshot: version mismatch".into());
    }
    let offset_end = r.pos.checked_add(8).ok_or("snapshot: offset overflow")?;
    let offset = bytes
        .get(r.pos..offset_end)
        .ok_or("snapshot: missing source table offset")?;
    let body_end = usize::try_from(u64::from_le_bytes(offset.try_into().unwrap()))
        .map_err(|_| "snapshot: source table offset overflow")?;
    let body_start = offset_end;
    if body_end < body_start || body_end >= bytes.len() {
        return Err("snapshot: invalid source table offset".into());
    }
    r.pos = body_end;
    if let Some((source, locations)) = disk {
        let roots = match &bytes[body_end..] {
            [0] => Vec::new(),
            [1] => vec![match locations {
                Some(loc) if loc.file.source.bytes() == source.as_bytes() => {
                    loc.file.source.clone()
                }
                _ => match backing.map(Rc::as_ref) {
                    #[cfg(lumen_reflink)]
                    Some(Bytes::Mapped(map, start)) => {
                        let offset = start
                            .checked_sub(source.len())
                            .ok_or("invalid mapped source")?;
                        let text = std::str::from_utf8(&map[offset..*start])
                            .map_err(|_| "invalid mapped UTF-8")?;
                        SharedSource::snapshot(Rc::new(Bytes::Mapped(map.clone(), 0)), offset, text)
                    }
                    _ => SharedSource::text(source.to_owned()),
                },
            }],
            _ => return Err("snapshot: invalid cache root".into()),
        };
        return Ok((body_start, body_end, roots));
    }
    let count = r.count()?;
    // Every emitted root has a reference with at least four bytes in the AST. Also avoid
    // preallocating from an untrusted count before validating the corresponding strings.
    if count > (body_end - body_start) / 4 {
        return Err("snapshot: excessive source roots".into());
    }
    let mut roots = Vec::new();
    for _ in 0..count {
        let text = r.str_slice()?;
        roots.push(match backing {
            Some(bytes) => SharedSource::snapshot(bytes.clone(), r.pos - text.len(), text),
            None => SharedSource::text(text.to_owned()),
        });
    }
    if r.pos != bytes.len() {
        return Err("snapshot: trailing data".into());
    }
    Ok((body_start, body_end, roots))
}

/// Decode a snapshot blob back into a script body. `Err` (skew/truncation/corruption) tells the
/// caller to fall back to parsing the original source.
#[cfg(any(test, feature = "bench"))]
pub fn decode(bytes: &[u8]) -> R<Vec<Stmt>> {
    decode_owned(bytes.to_vec())
}

pub(crate) fn decode_file(path: &std::path::Path) -> R<Vec<Stmt>> {
    use crate::compile_cache::{open_entry, MAX_ENTRY};
    use std::io::Read;
    let file = open_entry(path).ok_or("snapshot: cannot open file")?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > MAX_ENTRY as u64 {
        return Err("snapshot: expected a regular file up to 64 MiB".into());
    }
    #[cfg(lumen_reflink)]
    {
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        if let Some(map) = crate::compile_cache::mapping::Mapping::open(dir, &file, &metadata, None)
        {
            return decode_indexed(Bytes::Mapped(Rc::new(map), 0), &[], None, None);
        }
    }
    let len = metadata.len() as usize;
    let mut bytes = Vec::with_capacity(len + 1);
    file.take(len as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() != len {
        return Err("snapshot: length changed during read".into());
    }
    decode_owned(bytes)
}

/// Keep the cache reader's allocation alive for deferred bodies and source views.
pub(crate) fn decode_owned(bytes: Vec<u8>) -> R<Vec<Stmt>> {
    decode_shared(Cow::Owned(bytes))
}

/// Embedded snapshots can back deferred bodies and source views for the lifetime
/// of the process without copying the blob into each realm.
pub(crate) fn decode_shared(bytes: Cow<'static, [u8]>) -> R<Vec<Stmt>> {
    decode_indexed(Bytes::Plain(bytes), &[], None, None)
}

/// Trusted Rust metadata generated by `embedded_index` for the matching static blob.
pub type EmbeddedIndex = (u64, &'static [(u32, u32, u8)]);

pub(crate) fn decode_embedded(bytes: &'static [u8], index: EmbeddedIndex) -> R<Vec<Stmt>> {
    if fingerprint(bytes) != index.0 {
        return Err("snapshot: mismatched embedded index".into());
    }
    decode_indexed(Bytes::Plain(Cow::Borrowed(bytes)), index.1, None, None)
}

pub(crate) fn decode_cache(
    bytes: Bytes,
    source: &str,
    locations: Option<&mut Locations>,
) -> R<Vec<Stmt>> {
    decode_indexed(bytes, &[], locations, Some(source))
}

fn decode_indexed(
    bytes: Bytes,
    index: &'static [(u32, u32, u8)],
    locations: Option<&mut Locations>,
    disk: Option<&str>,
) -> R<Vec<Stmt>> {
    decode_backing(Rc::new(bytes), index, locations, disk, None)
}

fn decode_backing(
    bytes: Rc<Bytes>,
    index: &'static [(u32, u32, u8)],
    locations: Option<&mut Locations>,
    disk: Option<&str>,
    fresh: Option<BodyDirectory>,
) -> R<Vec<Stmt>> {
    let (body_start, body_end, roots) = read_header(
        &bytes,
        Some(&bytes),
        disk.map(|src| (src, locations.as_deref())),
    )?;
    let nested = match &*bytes {
        #[cfg(lumen_reflink)]
        Bytes::Mapped(map, _) => map.bodies.clone(),
        _ => fresh.unwrap_or_default(),
    };
    let source = Rc::new(DecodedSource {
        file: locations.as_ref().map(|loc| loc.file.clone()),
        bytes,
        body_end,
        roots,
        index,
        next_body: Cell::new(0),
        nested,
        disk: disk.is_some(),
    });
    let mut reader = Reader {
        native: None,
        aot: None,
        buf: &source.bytes[..body_end],
        pos: body_start,
        depth: 0,
        source: Some(&source),
        roots: &source.roots,
    };
    let offsets = dec_offsets(&mut reader, true)?;
    let body = decode_reader(reader)?;
    if let Some(loc) = locations {
        if offsets.len() != body.len() {
            return Err("snapshot: missing top-level locations".into());
        }
        loc.offsets = offsets;
    }
    Ok(body)
}

/// Non-static callers can release their input immediately after decoding.
pub(crate) fn decode_eager(bytes: &[u8]) -> R<Vec<Stmt>> {
    let (body_start, body_end, roots) = decode_header(bytes, None)?;
    decode_reader(Reader {
        native: None,
        aot: None,
        buf: &bytes[..body_end],
        pos: body_start,
        depth: 0,
        source: None,
        roots: &roots,
    })
}

fn decode_reader(mut r: Reader) -> R<Vec<Stmt>> {
    let body = dec_stmts(&mut r)?;
    if r.pos != r.buf.len() {
        return Err("snapshot: trailing data".into());
    }
    Ok(body)
}

// ---- Vec / Option helpers (monomorphized by hand to keep the reader borrow simple) ------------

fn enc_locations(w: &mut Writer, loc: Option<&Locations>) {
    if w.file {
        let offsets = loc.map_or(&[][..], |loc| &loc.offsets);
        w.uv(offsets.len() as u64);
        for &offset in offsets {
            w.uv(offset as u64);
        }
    }
}

fn dec_offset(r: &mut Reader) -> R<u32> {
    let Some(file) = r.source.and_then(|s| s.file.as_ref()) else {
        return Ok(0);
    };
    let offset = u32::try_from(r.uv()?).map_err(|_| "snapshot: invalid offset")?;
    if offset as usize > file.end {
        return Err("snapshot: offset outside source".into());
    }
    Ok(offset)
}

// Validate deferred functions without allocating their statement tables.
fn dec_offsets(r: &mut Reader, collect: bool) -> R<Vec<u32>> {
    if r.source.and_then(|s| s.file.as_ref()).is_none() {
        return Ok(Vec::new());
    }
    let n = r.count()?;
    let mut offsets = Vec::new();
    for _ in 0..n {
        let offset = dec_offset(r)?;
        if collect {
            offsets.push(offset);
        }
    }
    if n != 0 {
        let saved = r.pos;
        if r.count()? != n {
            return Err("snapshot: mismatched statement locations".into());
        }
        r.pos = saved;
    }
    Ok(offsets)
}

fn dec_locations(r: &mut Reader) -> R<Option<Rc<Locations>>> {
    let offsets = dec_offsets(r, true)?;
    if offsets.is_empty() {
        return Ok(None);
    }
    Ok(r.source.and_then(|s| s.file.as_ref()).map(|file| {
        Rc::new(Locations {
            file: file.clone(),
            offsets,
        })
    }))
}

fn dec_block(r: &mut Reader) -> R<Block> {
    let locations = dec_locations(r)?;
    Ok(Block {
        statements: dec_stmts(r)?,
        locations,
    })
}

fn enc_stmts(w: &mut Writer, v: &[Stmt]) {
    w.uv(v.len() as u64);
    for s in v {
        enc_stmt(w, s);
    }
}
fn dec_stmts(r: &mut Reader) -> R<Vec<Stmt>> {
    let n = r.count()?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(dec_stmt(r)?);
    }
    Ok(out)
}

fn enc_exprs(w: &mut Writer, v: &[Expr]) {
    w.uv(v.len() as u64);
    for e in v {
        enc_expr(w, e);
    }
}
fn dec_exprs(r: &mut Reader) -> R<Vec<Expr>> {
    let n = r.count()?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(dec_expr(r)?);
    }
    Ok(out)
}

fn enc_opt_expr(w: &mut Writer, o: &Option<Expr>) {
    enc_opt_expr_ref(w, o.as_ref());
}

fn enc_opt_expr_ref(w: &mut Writer, o: Option<&Expr>) {
    match o {
        Some(e) => {
            w.u8(1);
            enc_expr(w, e);
        }
        None => w.u8(0),
    }
}
fn dec_opt_expr(r: &mut Reader) -> R<Option<Expr>> {
    Ok(if r.u8()? == 1 {
        Some(dec_expr(r)?)
    } else {
        None
    })
}

fn enc_opt_str(w: &mut Writer, o: &Option<String>) {
    match o {
        Some(s) => {
            w.u8(1);
            w.str(s);
        }
        None => w.u8(0),
    }
}
fn dec_opt_str(r: &mut Reader) -> R<Option<String>> {
    Ok(if r.u8()? == 1 { Some(r.str()?) } else { None })
}

fn enc_opt_rcstr(w: &mut Writer, o: &Option<Rc<str>>) {
    match o {
        Some(s) => {
            w.u8(1);
            w.str(s);
        }
        None => w.u8(0),
    }
}
fn dec_opt_rcstr(r: &mut Reader) -> R<Option<Rc<str>>> {
    Ok(if r.u8()? == 1 { Some(r.rcstr()?) } else { None })
}

fn enc_opt_source(w: &mut Writer, source: &Option<FunctionSource>) {
    if w.failed || w.operands.is_some() {
        return;
    }
    if let Some(source) = source {
        w.u8(1);
        let key = source.root_key();
        let id = match w.source_ids.get(&key) {
            Some(id) => *id,
            None => {
                let id = w.source_roots.len();
                w.source_ids.insert(key, id);
                w.source_roots.push(source.root());
                id
            }
        };
        let (start, end) = source.offsets();
        w.uv(id as u64);
        w.uv(start as u64);
        w.uv(end as u64);
    } else {
        w.u8(0);
    }
}

fn dec_opt_source(r: &mut Reader) -> R<Option<FunctionSource>> {
    if r.u8()? != 1 {
        return Ok(None);
    }
    let id = usize::try_from(r.uv()?).map_err(|_| "snapshot: source id overflow")?;
    let start = usize::try_from(r.uv()?).map_err(|_| "snapshot: source start overflow")?;
    let end = usize::try_from(r.uv()?).map_err(|_| "snapshot: source end overflow")?;
    let root = r.roots.get(id).ok_or("snapshot: missing source root")?;
    root.checked_range(start, end)
        .map(Some)
        .ok_or_else(|| "snapshot: invalid source range".into())
}

// ---- Stmt -------------------------------------------------------------------------------------

fn enc_stmt(w: &mut Writer, s: &Stmt) {
    if !w.enter() {
        return;
    }
    enc_stmt_inner(w, s);
    if let Some(gen) = &mut w.native {
        gen.stmt(s);
    }
    if let Some(nodes) = &mut w.operands {
        nodes.statements.push(std::ptr::from_ref(s));
    }
    w.depth -= 1;
}
fn enc_stmt_inner(w: &mut Writer, s: &Stmt) {
    match s {
        Stmt::Expr(e) => {
            w.u8(0);
            enc_expr(w, e);
        }
        Stmt::VarDecl { kind, decls } => {
            w.u8(1);
            enc_declkind(w, *kind);
            w.uv(decls.len() as u64);
            for (pat, init) in decls {
                enc_pattern(w, pat);
                enc_opt_expr(w, init);
            }
        }
        Stmt::FuncDecl(f) => {
            w.u8(2);
            enc_function(w, f);
        }
        Stmt::Return(e) => {
            w.u8(3);
            enc_opt_expr(w, e);
        }
        Stmt::If { test, cons, alt } => {
            w.u8(4);
            enc_expr(w, test);
            enc_stmt(w, cons);
            match alt {
                Some(a) => {
                    w.u8(1);
                    enc_stmt(w, a);
                }
                None => w.u8(0),
            }
        }
        Stmt::Block(b) => {
            w.u8(5);
            enc_locations(w, b.locations.as_deref());
            enc_stmts(w, b);
        }
        Stmt::While { test, body } => {
            w.u8(6);
            enc_expr(w, test);
            enc_stmt(w, body);
        }
        Stmt::DoWhile { body, test } => {
            w.u8(7);
            enc_stmt(w, body);
            enc_expr(w, test);
        }
        Stmt::For {
            init,
            test,
            update,
            body,
        } => {
            w.u8(8);
            match init {
                Some(fi) => {
                    w.u8(1);
                    enc_forinit(w, fi);
                }
                None => w.u8(0),
            }
            enc_opt_expr_ref(w, test.as_deref());
            enc_opt_expr_ref(w, update.as_deref());
            enc_stmt(w, body);
        }
        Stmt::ForInOf {
            decl,
            left,
            right,
            of,
            is_await,
            body,
        } => {
            w.u8(9);
            match decl {
                Some(k) => {
                    w.u8(1);
                    enc_declkind(w, *k);
                }
                None => w.u8(0),
            }
            enc_pattern(w, left);
            enc_expr(w, right);
            w.bool(*of);
            w.bool(*is_await);
            enc_stmt(w, body);
        }
        Stmt::Break(l) => {
            w.u8(10);
            enc_opt_str(w, l);
        }
        Stmt::Continue(l) => {
            w.u8(11);
            enc_opt_str(w, l);
        }
        Stmt::Throw(e) => {
            w.u8(12);
            enc_expr(w, e);
        }
        Stmt::Try {
            block,
            handler,
            finalizer,
        } => {
            w.u8(13);
            enc_locations(w, block.locations.as_deref());
            enc_stmts(w, block);
            match handler.as_deref() {
                Some((param, hbody)) => {
                    w.u8(1);
                    match param {
                        Some(p) => {
                            w.u8(1);
                            enc_pattern(w, p);
                        }
                        None => w.u8(0),
                    }
                    enc_locations(w, hbody.locations.as_deref());
                    enc_stmts(w, hbody);
                }
                None => w.u8(0),
            }
            match finalizer {
                Some(f) => {
                    w.u8(1);
                    enc_locations(w, f.locations.as_deref());
                    enc_stmts(w, f);
                }
                None => w.u8(0),
            }
        }
        Stmt::Switch { disc, cases } => {
            w.u8(14);
            enc_expr(w, disc);
            w.uv(cases.len() as u64);
            for c in cases {
                enc_opt_expr(w, &c.test);
                enc_stmts(w, &c.body);
            }
        }
        Stmt::Labeled { label, body } => {
            w.u8(15);
            w.str(label);
            enc_stmt(w, body);
        }
        Stmt::With { obj, body } => {
            w.u8(16);
            enc_expr(w, obj);
            enc_stmt(w, body);
        }
        Stmt::ClassDecl(c) => {
            w.u8(17);
            enc_class(w, c);
        }
        Stmt::Empty => w.u8(18),
        Stmt::Debugger => w.u8(19),
        Stmt::Import(d) => {
            w.u8(20);
            w.str(&d.source);
            w.uv(d.specs.len() as u64);
            for s in &d.specs {
                enc_importspec(w, s);
            }
            enc_opt_str(w, &d.attr_type);
        }
        Stmt::ExportNamed { specs, source } => {
            w.u8(21);
            w.uv(specs.len() as u64);
            for s in specs {
                w.str(&s.local);
                w.str(&s.exported);
            }
            enc_opt_rcstr(w, source);
        }
        Stmt::ExportDecl(s) => {
            w.u8(22);
            enc_stmt(w, s);
        }
        Stmt::ExportDefault(s) => {
            w.u8(23);
            enc_stmt(w, s);
        }
        Stmt::ExportAll { source, exported } => {
            w.u8(24);
            w.str(source);
            enc_opt_str(w, exported);
        }
    }
}

fn dec_stmt(r: &mut Reader) -> R<Stmt> {
    r.nested(dec_stmt_inner)
}

// Separate tag groups keep unoptimized stack frames small enough for the
// 128-level decoder limit on ordinary 2 MiB test/embedder threads.
fn dec_stmt_inner(r: &mut Reader) -> R<Stmt> {
    let tag = r.u8()?;
    match tag {
        0..=5 => dec_stmt_group_0(r, tag),
        6..=11 => dec_stmt_group_1(r, tag),
        12..=17 => dec_stmt_group_2(r, tag),
        18..=23 => dec_stmt_group_3(r, tag),
        24 => dec_stmt_group_4(r, tag),
        t => Err(format!("snapshot: bad Stmt tag {t}")),
    }
}

#[inline(never)]
fn dec_stmt_group_0(r: &mut Reader, tag: u8) -> R<Stmt> {
    Ok(match tag {
        0 => Stmt::Expr(dec_expr(r)?),
        1 => {
            let kind = dec_declkind(r)?;
            let n = r.count()?;
            let mut decls = Vec::with_capacity(n);
            for _ in 0..n {
                decls.push((dec_pattern(r)?, dec_opt_expr(r)?));
            }
            Stmt::VarDecl { kind, decls }
        }
        2 => Stmt::FuncDecl(Rc::new(dec_function(r)?)),
        3 => Stmt::Return(dec_opt_expr(r)?),
        4 => {
            let test = dec_expr(r)?;
            let cons = P::new(dec_stmt(r)?);
            let alt = if r.u8()? == 1 {
                Some(P::new(dec_stmt(r)?))
            } else {
                None
            };
            Stmt::If { test, cons, alt }
        }
        5 => Stmt::Block(dec_block(r)?),
        _ => unreachable!("validated Stmt tag group"),
    })
}

#[inline(never)]
fn dec_stmt_group_1(r: &mut Reader, tag: u8) -> R<Stmt> {
    Ok(match tag {
        6 => Stmt::While {
            test: dec_expr(r)?,
            body: P::new(dec_stmt(r)?),
        },
        7 => Stmt::DoWhile {
            body: P::new(dec_stmt(r)?),
            test: dec_expr(r)?,
        },
        8 => {
            let init = if r.u8()? == 1 {
                Some(P::new(dec_forinit(r)?))
            } else {
                None
            };
            Stmt::For {
                init,
                test: dec_opt_expr(r)?.map(P::new),
                update: dec_opt_expr(r)?.map(P::new),
                body: P::new(dec_stmt(r)?),
            }
        }
        9 => {
            let decl = if r.u8()? == 1 {
                Some(dec_declkind(r)?)
            } else {
                None
            };
            Stmt::ForInOf {
                decl,
                left: P::new(dec_pattern(r)?),
                right: dec_expr(r)?,
                of: r.bool()?,
                is_await: r.bool()?,
                body: P::new(dec_stmt(r)?),
            }
        }
        10 => Stmt::Break(dec_opt_str(r)?),
        11 => Stmt::Continue(dec_opt_str(r)?),
        _ => unreachable!("validated Stmt tag group"),
    })
}

#[inline(never)]
fn dec_stmt_group_2(r: &mut Reader, tag: u8) -> R<Stmt> {
    Ok(match tag {
        12 => Stmt::Throw(dec_expr(r)?),
        13 => {
            let block = dec_block(r)?;
            let handler = if r.u8()? == 1 {
                let param = if r.u8()? == 1 {
                    Some(dec_pattern(r)?)
                } else {
                    None
                };
                Some(P::new((param, dec_block(r)?)))
            } else {
                None
            };
            let finalizer = if r.u8()? == 1 {
                Some(dec_block(r)?)
            } else {
                None
            };
            Stmt::Try {
                block,
                handler,
                finalizer,
            }
        }
        14 => {
            let disc = dec_expr(r)?;
            let n = r.count()?;
            let mut cases = Vec::with_capacity(n);
            for _ in 0..n {
                cases.push(SwitchCase {
                    test: dec_opt_expr(r)?,
                    body: dec_stmts(r)?,
                });
            }
            Stmt::Switch { disc, cases }
        }
        15 => Stmt::Labeled {
            label: r.str()?,
            body: P::new(dec_stmt(r)?),
        },
        16 => Stmt::With {
            obj: dec_expr(r)?,
            body: P::new(dec_stmt(r)?),
        },
        17 => Stmt::ClassDecl(Rc::new(dec_class(r)?)),
        _ => unreachable!("validated Stmt tag group"),
    })
}

#[inline(never)]
fn dec_stmt_group_3(r: &mut Reader, tag: u8) -> R<Stmt> {
    Ok(match tag {
        18 => Stmt::Empty,
        19 => Stmt::Debugger,
        20 => {
            let source = r.rcstr()?;
            let n = r.count()?;
            let mut specs = Vec::with_capacity(n);
            for _ in 0..n {
                specs.push(dec_importspec(r)?);
            }
            Stmt::Import(ImportDecl {
                source,
                specs,
                attr_type: dec_opt_str(r)?,
            })
        }
        21 => {
            let n = r.count()?;
            let mut specs = Vec::with_capacity(n);
            for _ in 0..n {
                specs.push(ExportSpec {
                    local: r.str()?,
                    exported: r.str()?,
                });
            }
            Stmt::ExportNamed {
                specs,
                source: dec_opt_rcstr(r)?,
            }
        }
        22 => Stmt::ExportDecl(P::new(dec_stmt(r)?)),
        23 => Stmt::ExportDefault(P::new(dec_stmt(r)?)),
        _ => unreachable!("validated Stmt tag group"),
    })
}

#[inline(never)]
fn dec_stmt_group_4(r: &mut Reader, tag: u8) -> R<Stmt> {
    Ok(match tag {
        24 => Stmt::ExportAll {
            source: r.rcstr()?,
            exported: dec_opt_str(r)?,
        },
        _ => unreachable!("validated Stmt tag group"),
    })
}

// ---- Expr -------------------------------------------------------------------------------------

fn enc_expr(w: &mut Writer, e: &Expr) {
    if !w.enter() {
        return;
    }
    enc_expr_inner(w, e);
    if let Some(gen) = &mut w.native {
        gen.expr(e);
    }
    if let Some(nodes) = &mut w.operands {
        nodes.expressions.push(std::ptr::from_ref(e));
    }
    w.depth -= 1;
}
fn enc_expr_inner(w: &mut Writer, e: &Expr) {
    match e {
        Expr::Paren(x) => {
            w.u8(0);
            enc_expr(w, x);
        }
        Expr::Num(n) => {
            w.u8(1);
            w.f64(*n);
        }
        Expr::BigInt(b) => {
            w.u8(2);
            w.str(&b.to_string_radix(16));
        }
        Expr::Str(s) => {
            w.u8(3);
            w.str(s);
        }
        Expr::ToStr(x) => {
            w.u8(4);
            enc_expr(w, x);
        }
        Expr::Bool(b) => {
            w.u8(5);
            w.bool(*b);
        }
        Expr::Null => w.u8(6),
        Expr::Undefined => w.u8(7),
        Expr::Ident(n) => {
            w.u8(8);
            if w.file {
                w.uv(n.offset() as u64);
            }
            w.str(n);
        }
        Expr::This => w.u8(9),
        Expr::Regex { body, flags } => {
            w.u8(10);
            w.str(body);
            w.str(flags);
        }
        Expr::Array(elems) => {
            w.u8(11);
            enc_array_elems(w, elems);
        }
        Expr::Object(props) => {
            w.u8(12);
            w.uv(props.len() as u64);
            for p in props {
                enc_propdef(w, p);
            }
        }
        Expr::Func(f) => {
            w.u8(13);
            enc_function(w, f);
        }
        Expr::Class(c) => {
            w.u8(14);
            enc_class(w, c);
        }
        Expr::Yield { delegate, arg } => {
            w.u8(15);
            w.bool(*delegate);
            match arg {
                Some(a) => {
                    w.u8(1);
                    enc_expr(w, a);
                }
                None => w.u8(0),
            }
        }
        Expr::Await(x) => {
            w.u8(16);
            enc_expr(w, x);
        }
        Expr::Super => w.u8(17),
        Expr::Unary { op, arg } => {
            w.u8(18);
            w.str(op);
            enc_expr(w, arg);
        }
        Expr::Update { op, prefix, arg } => {
            w.u8(19);
            w.str(op);
            w.bool(*prefix);
            enc_expr(w, arg);
        }
        Expr::Binary { op, left, right } => {
            w.u8(20);
            w.str(op);
            enc_expr(w, left);
            enc_expr(w, right);
        }
        Expr::Logical { op, left, right } => {
            w.u8(21);
            w.str(op);
            enc_expr(w, left);
            enc_expr(w, right);
        }
        Expr::Assign { op, target, value } => {
            w.u8(22);
            w.str(op);
            enc_expr(w, target);
            enc_expr(w, value);
        }
        Expr::Cond { test, cons, alt } => {
            w.u8(23);
            enc_expr(w, test);
            enc_expr(w, cons);
            enc_expr(w, alt);
        }
        Expr::Call {
            callee,
            args,
            optional,
        } => {
            if let (Some(specs), Expr::Ident(name), [ArrayElem::Item(Expr::Str(spec))]) =
                (&mut w.requires, &**callee, &args[..])
            {
                if name == "require" {
                    specs.push(spec.to_string());
                }
            }
            w.u8(24);
            enc_expr(w, callee);
            enc_array_elems(w, args);
            w.bool(*optional);
        }
        Expr::New { callee, args } => {
            w.u8(25);
            enc_expr(w, callee);
            enc_array_elems(w, args);
        }
        Expr::Member {
            obj,
            prop,
            optional,
            offset,
        } => {
            w.u8(26);
            if w.file {
                w.uv(*offset as u64);
            }
            enc_expr(w, obj);
            w.str(prop);
            w.bool(*optional);
        }
        Expr::Index {
            obj,
            index,
            optional,
            offset,
        } => {
            w.u8(27);
            if w.file {
                w.uv(*offset as u64);
            }
            enc_expr(w, obj);
            enc_expr(w, index);
            w.bool(*optional);
        }
        Expr::Seq(exprs) => {
            w.u8(28);
            enc_exprs(w, exprs);
        }
        Expr::TaggedTemplate { tag, parts } => {
            w.u8(29);
            enc_expr(w, tag);
            w.uv(parts.quasis.len() as u64);
            for (cooked, raw) in parts.quasis.iter() {
                enc_opt_str(w, cooked);
                w.str(raw);
            }
            enc_exprs(w, &parts.subs);
        }
        Expr::OptionalChain(x) => {
            w.u8(30);
            enc_expr(w, x);
        }
        Expr::PrivateIn { name, obj } => {
            w.u8(31);
            w.str(name);
            enc_expr(w, obj);
        }
        Expr::ImportCall {
            spec,
            phase,
            options,
        } => {
            if w.aot && options.is_none() && !matches!(phase, ImportPhase::Source) {
                if let Expr::Str(literal) = &**spec {
                    w.imports.push(literal.to_string());
                }
            }
            w.u8(32);
            enc_expr(w, spec);
            w.u8(match phase {
                ImportPhase::Evaluation => 0,
                ImportPhase::Source => 1,
                ImportPhase::Defer => 2,
            });
            match options {
                Some(o) => {
                    w.u8(1);
                    enc_expr(w, o);
                }
                None => w.u8(0),
            }
        }
        Expr::ImportMeta => w.u8(33),
        Expr::NewTarget => w.u8(34),
    }
}

fn dec_expr(r: &mut Reader) -> R<Expr> {
    r.nested(dec_expr_inner)
}

fn dec_callee(r: &mut Reader) -> R<Expr> {
    r.nested(|r| dec_expr_inner_mode(r, true))
}

// Separate tag groups keep unoptimized stack frames small enough for the
// 128-level decoder limit on ordinary 2 MiB test/embedder threads.
fn dec_expr_inner(r: &mut Reader) -> R<Expr> {
    dec_expr_inner_mode(r, false)
}

fn dec_expr_inner_mode(r: &mut Reader, directly_called: bool) -> R<Expr> {
    let tag = r.u8()?;
    match tag {
        // An immediately invoked function needs its body as soon as this expression runs.
        // Decode it once now, while still deferring functions declared inside that body.
        0 if directly_called => Ok(Expr::Paren(P::new(dec_callee(r)?))),
        13 if directly_called && !r.source.is_some_and(|s| s.disk) => Ok(Expr::Func(Rc::new(
            r.nested(|r| dec_function_inner(r, false))?,
        ))),
        0..=5 => dec_expr_group_0(r, tag),
        6..=11 => dec_expr_group_1(r, tag),
        12..=17 => dec_expr_group_2(r, tag),
        18..=23 => dec_expr_group_3(r, tag),
        24..=29 => dec_expr_group_4(r, tag),
        30..=34 => dec_expr_group_5(r, tag),
        t => Err(format!("snapshot: bad Expr tag {t}")),
    }
}

#[inline(never)]
fn dec_expr_group_0(r: &mut Reader, tag: u8) -> R<Expr> {
    Ok(match tag {
        0 => Expr::Paren(P::new(dec_expr(r)?)),
        1 => Expr::Num(r.f64()?),
        2 => Expr::BigInt(JsBigInt::parse_radix(&r.str()?, 16).ok_or("snapshot: bad bigint")?),
        3 => Expr::Str(r.str_slice()?.into()),
        4 => Expr::ToStr(P::new(dec_expr(r)?)),
        5 => Expr::Bool(r.bool()?),
        _ => unreachable!("validated Expr tag group"),
    })
}

#[inline(never)]
fn dec_expr_group_1(r: &mut Reader, tag: u8) -> R<Expr> {
    Ok(match tag {
        6 => Expr::Null,
        7 => Expr::Undefined,
        8 => {
            let offset = dec_offset(r)?;
            Expr::Ident(IdentName::from(r.str_slice()?).at(offset))
        }
        9 => Expr::This,
        10 => Expr::Regex {
            body: r.str_slice()?.into(),
            flags: r.str_slice()?.into(),
        },
        11 => Expr::Array(dec_array_elems(r)?),
        _ => unreachable!("validated Expr tag group"),
    })
}

#[inline(never)]
fn dec_expr_group_2(r: &mut Reader, tag: u8) -> R<Expr> {
    Ok(match tag {
        12 => {
            let n = r.count()?;
            let mut props = Vec::with_capacity(n);
            for _ in 0..n {
                props.push(dec_propdef(r)?);
            }
            Expr::Object(props)
        }
        13 => Expr::Func(Rc::new(dec_function(r)?)),
        14 => Expr::Class(Rc::new(dec_class(r)?)),
        15 => {
            let delegate = r.bool()?;
            let arg = if r.u8()? == 1 {
                Some(P::new(dec_expr(r)?))
            } else {
                None
            };
            Expr::Yield { delegate, arg }
        }
        16 => Expr::Await(P::new(dec_expr(r)?)),
        17 => Expr::Super,
        _ => unreachable!("validated Expr tag group"),
    })
}

#[inline(never)]
fn dec_expr_group_3(r: &mut Reader, tag: u8) -> R<Expr> {
    Ok(match tag {
        18 => Expr::Unary {
            op: intern_op(r.str_slice()?)?,
            arg: P::new(dec_expr(r)?),
        },
        19 => Expr::Update {
            op: intern_op(r.str_slice()?)?,
            prefix: r.bool()?,
            arg: P::new(dec_expr(r)?),
        },
        20 => Expr::Binary {
            op: intern_op(r.str_slice()?)?,
            left: P::new(dec_expr(r)?),
            right: P::new(dec_expr(r)?),
        },
        21 => Expr::Logical {
            op: intern_op(r.str_slice()?)?,
            left: P::new(dec_expr(r)?),
            right: P::new(dec_expr(r)?),
        },
        22 => Expr::Assign {
            op: intern_op(r.str_slice()?)?,
            target: P::new(dec_expr(r)?),
            value: P::new(dec_expr(r)?),
        },
        23 => Expr::Cond {
            test: P::new(dec_expr(r)?),
            cons: P::new(dec_expr(r)?),
            alt: P::new(dec_expr(r)?),
        },
        _ => unreachable!("validated Expr tag group"),
    })
}

#[inline(never)]
fn dec_expr_group_4(r: &mut Reader, tag: u8) -> R<Expr> {
    Ok(match tag {
        24 => Expr::Call {
            callee: P::new(dec_callee(r)?),
            args: dec_array_elems(r)?.into_boxed_slice(),
            optional: r.bool()?,
        },
        25 => Expr::New {
            callee: P::new(dec_callee(r)?),
            args: dec_array_elems(r)?.into_boxed_slice(),
        },
        26 => Expr::Member {
            offset: dec_offset(r)?,
            obj: P::new(dec_expr(r)?),
            prop: r.str()?.into_boxed_str(),
            optional: r.bool()?,
        },
        27 => Expr::Index {
            offset: dec_offset(r)?,
            obj: P::new(dec_expr(r)?),
            index: P::new(dec_expr(r)?),
            optional: r.bool()?,
        },
        28 => Expr::Seq(dec_exprs(r)?),
        29 => {
            let tag = P::new(dec_expr(r)?);
            let n = r.count()?;
            let mut quasis = Vec::with_capacity(n);
            for _ in 0..n {
                quasis.push((dec_opt_str(r)?, r.str()?));
            }
            Expr::TaggedTemplate {
                tag,
                parts: Box::new(TemplateParts {
                    quasis,
                    subs: dec_exprs(r)?.into_boxed_slice(),
                }),
            }
        }
        _ => unreachable!("validated Expr tag group"),
    })
}

#[inline(never)]
fn dec_expr_group_5(r: &mut Reader, tag: u8) -> R<Expr> {
    Ok(match tag {
        30 => Expr::OptionalChain(P::new(dec_expr(r)?)),
        31 => Expr::PrivateIn {
            name: r.str_slice()?.into(),
            obj: P::new(dec_expr(r)?),
        },
        32 => Expr::ImportCall {
            spec: P::new(dec_expr(r)?),
            phase: match r.u8()? {
                0 => ImportPhase::Evaluation,
                1 => ImportPhase::Source,
                2 => ImportPhase::Defer,
                t => return Err(format!("snapshot: bad ImportPhase {t}")),
            },
            options: if r.u8()? == 1 {
                Some(P::new(dec_expr(r)?))
            } else {
                None
            },
        },
        33 => Expr::ImportMeta,
        34 => Expr::NewTarget,
        _ => unreachable!("validated Expr tag group"),
    })
}

// ---- shared sub-structures --------------------------------------------------------------------

fn enc_array_elems(w: &mut Writer, elems: &[ArrayElem]) {
    w.uv(elems.len() as u64);
    for el in elems {
        match el {
            ArrayElem::Item(e) => {
                w.u8(0);
                enc_expr(w, e);
            }
            ArrayElem::Spread(e) => {
                w.u8(1);
                enc_expr(w, e);
            }
            ArrayElem::Hole => w.u8(2),
        }
    }
}
fn dec_array_elems(r: &mut Reader) -> R<Vec<ArrayElem>> {
    let n = r.count()?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(match r.u8()? {
            0 => ArrayElem::Item(dec_expr(r)?),
            1 => ArrayElem::Spread(dec_expr(r)?),
            2 => ArrayElem::Hole,
            t => return Err(format!("snapshot: bad ArrayElem {t}")),
        });
    }
    Ok(out)
}

fn enc_propdef(w: &mut Writer, p: &PropDef) {
    match p {
        PropDef::KeyValue { key, value } => {
            w.u8(0);
            enc_propkey(w, key);
            enc_expr(w, value);
        }
        PropDef::Cover { key, value } => {
            w.u8(1);
            enc_propkey(w, key);
            enc_expr(w, value);
        }
        PropDef::Method { key, func } => {
            w.u8(2);
            enc_propkey(w, key);
            enc_function(w, func);
        }
        PropDef::Getter { key, func } => {
            w.u8(3);
            enc_propkey(w, key);
            enc_function(w, func);
        }
        PropDef::Setter { key, func } => {
            w.u8(4);
            enc_propkey(w, key);
            enc_function(w, func);
        }
        PropDef::Spread(e) => {
            w.u8(5);
            enc_expr(w, e);
        }
        PropDef::Proto(e) => {
            w.u8(6);
            enc_expr(w, e);
        }
    }
}
fn dec_propdef(r: &mut Reader) -> R<PropDef> {
    Ok(match r.u8()? {
        0 => PropDef::KeyValue {
            key: dec_propkey(r)?,
            value: dec_expr(r)?,
        },
        1 => PropDef::Cover {
            key: dec_propkey(r)?,
            value: dec_expr(r)?,
        },
        2 => PropDef::Method {
            key: dec_propkey(r)?,
            func: Rc::new(dec_function(r)?),
        },
        3 => PropDef::Getter {
            key: dec_propkey(r)?,
            func: Rc::new(dec_function(r)?),
        },
        4 => PropDef::Setter {
            key: dec_propkey(r)?,
            func: Rc::new(dec_function(r)?),
        },
        5 => PropDef::Spread(dec_expr(r)?),
        6 => PropDef::Proto(dec_expr(r)?),
        t => return Err(format!("snapshot: bad PropDef {t}")),
    })
}

fn enc_propkey(w: &mut Writer, k: &PropKey) {
    match k {
        PropKey::Ident(n) => {
            w.u8(0);
            w.str(n);
        }
        PropKey::Str(s) => {
            w.u8(1);
            w.str(s);
        }
        PropKey::Num(n) => {
            w.u8(2);
            w.f64(*n);
        }
        PropKey::Computed(e) => {
            w.u8(3);
            enc_expr(w, e);
        }
    }
}
fn dec_propkey(r: &mut Reader) -> R<PropKey> {
    Ok(match r.u8()? {
        0 => PropKey::Ident(r.str()?),
        1 => PropKey::Str(r.rcstr()?),
        2 => PropKey::Num(r.f64()?),
        3 => PropKey::Computed(dec_expr(r)?),
        t => return Err(format!("snapshot: bad PropKey {t}")),
    })
}

fn enc_pattern(w: &mut Writer, p: &Pattern) {
    if !w.enter() {
        return;
    }
    enc_pattern_inner(w, p);
    w.depth -= 1;
}
fn enc_pattern_inner(w: &mut Writer, p: &Pattern) {
    match p {
        Pattern::Ident(n) => {
            w.u8(0);
            w.str(n);
        }
        Pattern::Array(elems) => {
            w.u8(1);
            w.uv(elems.len() as u64);
            for el in elems {
                match el {
                    ArrayPatElem::Hole => w.u8(0),
                    ArrayPatElem::Elem { pattern, default } => {
                        w.u8(1);
                        enc_pattern(w, pattern);
                        enc_opt_expr(w, default);
                    }
                    ArrayPatElem::Rest(p) => {
                        w.u8(2);
                        enc_pattern(w, p);
                    }
                }
            }
        }
        Pattern::Object(op) => {
            w.u8(2);
            w.uv(op.props.len() as u64);
            for prop in &op.props {
                enc_propkey(w, &prop.key);
                enc_pattern(w, &prop.value);
                enc_opt_expr(w, &prop.default);
            }
            enc_opt_str(w, &op.rest);
        }
        Pattern::Member(e) => {
            w.u8(3);
            enc_expr(w, e);
        }
    }
}
fn dec_pattern(r: &mut Reader) -> R<Pattern> {
    r.nested(dec_pattern_inner)
}

fn dec_pattern_inner(r: &mut Reader) -> R<Pattern> {
    Ok(match r.u8()? {
        0 => Pattern::Ident(r.str()?),
        1 => {
            let n = r.count()?;
            let mut elems = Vec::with_capacity(n);
            for _ in 0..n {
                elems.push(match r.u8()? {
                    0 => ArrayPatElem::Hole,
                    1 => ArrayPatElem::Elem {
                        pattern: dec_pattern(r)?,
                        default: dec_opt_expr(r)?,
                    },
                    2 => ArrayPatElem::Rest(dec_pattern(r)?),
                    t => return Err(format!("snapshot: bad ArrayPatElem {t}")),
                });
            }
            Pattern::Array(elems)
        }
        2 => {
            let n = r.count()?;
            let mut props = Vec::with_capacity(n);
            for _ in 0..n {
                props.push(ObjPatProp {
                    key: dec_propkey(r)?,
                    value: dec_pattern(r)?,
                    default: dec_opt_expr(r)?,
                });
            }
            Pattern::Object(ObjectPat {
                props,
                rest: dec_opt_str(r)?,
            })
        }
        3 => Pattern::Member(P::new(dec_expr(r)?)),
        t => return Err(format!("snapshot: bad Pattern {t}")),
    })
}

fn enc_function(w: &mut Writer, f: &Function) {
    if !w.enter() {
        return;
    }
    enc_function_inner(w, f);
    w.depth -= 1;
}
fn enc_function_inner(w: &mut Writer, f: &Function) {
    enc_opt_str(w, &f.name);
    w.uv(f.params.len() as u64);
    for p in &f.params {
        enc_pattern(w, &p.pattern);
        enc_opt_expr(w, &p.default);
        w.bool(p.rest);
    }
    enc_locations(w, f.body.locations.as_deref());
    let start = w.buf.len();
    let functions = w.functions;
    enc_stmts(w, &f.body);
    if let Some(index) = &mut w.index {
        match (u32::try_from(start), u32::try_from(w.buf.len())) {
            (Ok(start), Ok(end)) => index.push((start, end, f.scan_flags())),
            _ => w.failed = true,
        }
    }
    // Flags packed into one byte.
    let flags = (f.is_arrow as u8)
        | (f.is_strict as u8) << 1
        | (f.expr_body as u8) << 2
        | (f.is_generator as u8) << 3
        | (f.is_async as u8) << 4
        | (f.is_method as u8) << 5
        | (f.is_fn_expr as u8) << 6;
    w.u8(flags);
    if w.disk && !w.failed {
        w.u8(f.scan_flags());
        // Closures are outside the portable subset. Skip lowering their
        // parent entirely, including the capture analysis.
        let image = (w.functions == functions && w.buf.len() - start <= 2048)
            .then(|| crate::bytecode::cache::encode(f))
            .flatten()
            .unwrap_or_default();
        w.uv(image.len() as u64);
        w.bytes(&image);
        if !image.is_empty() && f.scan_flags() & SCAN_EAGER_LOOP != 0 && !w.failed {
            f.body.keep_cold_image(image);
        }
        w.functions += 1;
    }
    enc_opt_source(w, &f.source);
    if let Some(gen) = &mut w.native {
        let id = gen.add_function(f);
        w.uv(id as u64);
    } else if w.aot {
        let image = crate::bytecode::aot::compile(f, w.portable).unwrap_or_default();
        w.uv(image.len() as u64);
        w.bytes(&image);
    }
}
fn dec_function(r: &mut Reader) -> R<Function> {
    r.nested(|r| dec_function_inner(r, true))
}

fn dec_function_inner(r: &mut Reader, defer_body: bool) -> R<Function> {
    let name = dec_opt_str(r)?;
    let n = r.count()?;
    let mut params = Vec::with_capacity(n);
    for _ in 0..n {
        params.push(Param {
            pattern: dec_pattern(r)?,
            default: dec_opt_expr(r)?,
            rest: r.bool()?,
        });
    }
    let mut scan = 0;
    let locations = dec_locations(r)?;
    let (mut body, flags, activation) = if let Some(source) = r.source.filter(|_| defer_body) {
        let start = r.pos;
        let known_end = if source.index.is_empty() {
            let nested = source.nested.borrow();
            if nested.last().is_some_and(|&(last, _)| start <= last) {
                let i = nested
                    .binary_search_by_key(&start, |&(offset, _)| offset)
                    .map_err(|_| "snapshot: missing nested body")?;
                Some(nested[i].1)
            } else {
                None
            }
        } else {
            let (end, flags) = source.indexed_body(start)?;
            if end <= start || end > r.buf.len() {
                return Err("snapshot: invalid embedded body".into());
            }
            scan = flags;
            Some(end)
        };
        if let Some(end) = known_end {
            r.pos = end;
        } else if source.disk {
            let idx = source.nested.borrow().len();
            source.nested.borrow_mut().push((start, 0));
            validate::statements(r)?;
            source.nested.borrow_mut()[idx].1 = r.pos;
        } else {
            validate::statements(r)?;
        }
        let end = r.pos;
        let flags = r.u8()?;
        let (activation, image) = r.activation()?;
        (
            FunctionBody::deferred(DeferredBody {
                source: source.clone(),
                start,
                end,
                image,
                depth: r.depth,
            }),
            flags,
            activation,
        )
    } else {
        (dec_stmts(r)?.into(), r.u8()?, r.activation()?.0)
    };
    body.locations = locations;
    scan |= activation;
    let source = dec_opt_source(r)?;
    let mut function = Function {
        name,
        params,
        body,
        is_arrow: flags & 1 != 0,
        is_strict: flags & 2 != 0,
        expr_body: flags & 4 != 0,
        is_generator: flags & 8 != 0,
        is_async: flags & 16 != 0,
        is_method: flags & 32 != 0,
        is_fn_expr: flags & 64 != 0,
        source,
        // Embedded indexes and versioned disk caches carry activation flags.
        scan: Cell::new(scan),
        hoist: OnceCell::new(),
        calls: Cell::new(0),
        code: OnceCell::new(),
        code2: OnceCell::new(),
        fn_maps: OnceCell::new(),
    };
    if let Some(table) = r.native {
        function.body.native = Some(
            table
                .get(usize::try_from(r.uv()?).map_err(|_| "invalid native index")?)
                .ok_or("invalid native function index")?,
        );
        let _ = function.code.set(None);
    } else if let Some(tier) = r.aot {
        let bytes = r.string_bytes()?;
        if !bytes.is_empty() && tier != crate::bytecode::Tier::Interp {
            let chunk = crate::bytecode::aot::load(&function, bytes, tier)?;
            let _ = function.code.set(Some(chunk));
        }
    }
    Ok(function)
}

fn enc_class(w: &mut Writer, c: &Class) {
    enc_opt_str(w, &c.name);
    match &c.superclass {
        Some(sc) => {
            w.u8(1);
            enc_expr(w, sc);
        }
        None => w.u8(0),
    }
    // Materialize implicit constructors during lowering, including the
    // derived super(...args) call. Runtime class creation needs no new JS body.
    let implicit = (w.native.is_some()
        && !c.members.iter().any(|m| m.kind == MemberKind::Constructor))
    .then(|| ClassMember {
        key: PropKey::Ident("constructor".into()),
        kind: MemberKind::Constructor,
        is_static: false,
        func: Some(Rc::new(crate::eval::default_constructor(
            c.superclass.is_some(),
        ))),
        value: None,
        decorators: Vec::new(),
    });
    w.uv((c.members.len() + usize::from(implicit.is_some())) as u64);
    for m in c.members.iter().chain(implicit.iter()) {
        enc_propkey(w, &m.key);
        w.u8(match m.kind {
            MemberKind::Constructor => 0,
            MemberKind::Method => 1,
            MemberKind::Get => 2,
            MemberKind::Set => 3,
            MemberKind::Field => 4,
            MemberKind::Accessor => 5,
            MemberKind::StaticBlock => 6,
        });
        w.bool(m.is_static);
        match &m.func {
            Some(f) => {
                w.u8(1);
                enc_function(w, f);
            }
            None => w.u8(0),
        }
        enc_opt_expr(w, &m.value);
        enc_exprs(w, &m.decorators);
    }
    enc_exprs(w, &c.decorators);
    enc_opt_source(w, &c.source);
}
fn dec_class(r: &mut Reader) -> R<Class> {
    let name = dec_opt_str(r)?;
    let superclass = if r.u8()? == 1 {
        Some(P::new(dec_expr(r)?))
    } else {
        None
    };
    let n = r.count()?;
    let mut members = Vec::with_capacity(n);
    for _ in 0..n {
        let key = dec_propkey(r)?;
        let kind = match r.u8()? {
            0 => MemberKind::Constructor,
            1 => MemberKind::Method,
            2 => MemberKind::Get,
            3 => MemberKind::Set,
            4 => MemberKind::Field,
            5 => MemberKind::Accessor,
            6 => MemberKind::StaticBlock,
            t => return Err(format!("snapshot: bad MemberKind {t}")),
        };
        let is_static = r.bool()?;
        let func = if r.u8()? == 1 {
            Some(Rc::new(dec_function(r)?))
        } else {
            None
        };
        members.push(ClassMember {
            key,
            kind,
            is_static,
            func,
            value: dec_opt_expr(r)?,
            decorators: dec_exprs(r)?,
        });
    }
    let decorators = dec_exprs(r)?;
    let source = dec_opt_source(r)?;
    if r.native.is_some() {
        // Install the class's toString source before linking. Cloning an
        // explicit constructor later would lose the identity of its operands.
        for member in &mut members {
            if member.kind == MemberKind::Constructor {
                if let Some(func) = member.func.as_mut() {
                    Rc::make_mut(func).source = source.clone();
                }
            }
        }
    }
    Ok(Class {
        name,
        superclass,
        members,
        decorators,
        source,
    })
}

fn enc_forinit(w: &mut Writer, fi: &ForInit) {
    match fi {
        ForInit::VarDecl { kind, decls } => {
            w.u8(0);
            enc_declkind(w, *kind);
            w.uv(decls.len() as u64);
            for (pat, init) in decls {
                enc_pattern(w, pat);
                enc_opt_expr(w, init);
            }
        }
        ForInit::Expr(e) => {
            w.u8(1);
            enc_expr(w, e);
        }
    }
}
fn dec_forinit(r: &mut Reader) -> R<ForInit> {
    Ok(match r.u8()? {
        0 => {
            let kind = dec_declkind(r)?;
            let n = r.count()?;
            let mut decls = Vec::with_capacity(n);
            for _ in 0..n {
                decls.push((dec_pattern(r)?, dec_opt_expr(r)?));
            }
            ForInit::VarDecl { kind, decls }
        }
        1 => ForInit::Expr(dec_expr(r)?),
        t => return Err(format!("snapshot: bad ForInit {t}")),
    })
}

fn enc_importspec(w: &mut Writer, s: &ImportSpec) {
    match s {
        ImportSpec::Default(n) => {
            w.u8(0);
            w.str(n);
        }
        ImportSpec::Namespace(n) => {
            w.u8(1);
            w.str(n);
        }
        ImportSpec::DeferNamespace(n) => {
            w.u8(2);
            w.str(n);
        }
        ImportSpec::Source(n) => {
            w.u8(3);
            w.str(n);
        }
        ImportSpec::Named { imported, local } => {
            w.u8(4);
            w.str(imported);
            w.str(local);
        }
    }
}
fn dec_importspec(r: &mut Reader) -> R<ImportSpec> {
    Ok(match r.u8()? {
        0 => ImportSpec::Default(r.str()?),
        1 => ImportSpec::Namespace(r.str()?),
        2 => ImportSpec::DeferNamespace(r.str()?),
        3 => ImportSpec::Source(r.str()?),
        4 => ImportSpec::Named {
            imported: r.str()?,
            local: r.str()?,
        },
        t => return Err(format!("snapshot: bad ImportSpec {t}")),
    })
}

fn enc_declkind(w: &mut Writer, k: DeclKind) {
    w.u8(match k {
        DeclKind::Var => 0,
        DeclKind::Let => 1,
        DeclKind::Const => 2,
        DeclKind::Using => 3,
        DeclKind::AwaitUsing => 4,
    });
}
fn dec_declkind(r: &mut Reader) -> R<DeclKind> {
    Ok(match r.u8()? {
        0 => DeclKind::Var,
        1 => DeclKind::Let,
        2 => DeclKind::Const,
        3 => DeclKind::Using,
        4 => DeclKind::AwaitUsing,
        t => return Err(format!("snapshot: bad DeclKind {t}")),
    })
}

#[cfg(test)]
mod tests {
    use super::{decode, decode_eager as eager, encode, Expr, Stmt, Writer, MAGIC, VERSION};

    fn indexed_script(source: &str) -> (&'static [u8], super::EmbeddedIndex) {
        let bytes = crate::compile_snapshot(source).unwrap().leak();
        let mut writer = Writer::new(None);
        writer.index = Some(Vec::new());
        let writer = super::write_script(writer, &eager(bytes).unwrap()).unwrap();
        let mut entries = writer.index.unwrap();
        entries.sort_unstable_by_key(|entry| entry.0);
        let index = (super::fingerprint(bytes), entries.leak() as &[_]);
        (bytes, index)
    }

    #[cfg(feature = "embed")]
    #[test]
    fn embedded_values_keep_closures_exceptions_and_host_microtasks() {
        use crate::{bytecode::Tier, embed::Value, Engine};

        let (bytes, index) = indexed_script(
            "(() => { let n = 1; Promise.resolve().then(() => n++); return () => n; })()",
        );
        let mut engine = Engine::new();
        engine.set_tier(Tier::Bytecode);
        let Ok(handler) = engine.eval_embedded_snapshot_value(bytes, index).unwrap() else {
            panic!("bootstrap threw");
        };
        assert_eq!(engine.interp.tier, Tier::Bytecode);
        let call = |engine: &mut Engine| {
            engine
                .call_function(&handler, Value::Undefined, &[])
                .ok()
                .and_then(|n| n.as_num_opt())
        };
        assert_eq!(call(&mut engine), Some(1.0));
        engine.run_microtasks();
        assert_eq!(call(&mut engine), Some(2.0));

        let (throwing, thrown_index) = indexed_script("throw 42");
        let thrown = engine
            .eval_embedded_snapshot_value(throwing, thrown_index)
            .unwrap();
        assert_eq!(thrown.err().and_then(|n| n.as_num_opt()), Some(42.0));
        assert_eq!(engine.interp.tier, Tier::Bytecode);
        assert!(engine
            .eval_embedded_snapshot_value(throwing, index)
            .is_err());
        let (empty, empty_index) = indexed_script("var a;");
        assert!(matches!(
            engine.eval_embedded_snapshot_value(empty, empty_index),
            Ok(Ok(Value::Undefined))
        ));
    }

    #[test]
    fn embedded_bootstrap_restores_application_tier() {
        use crate::{bytecode::Tier, Completion, Engine};

        let (bytes, index) = indexed_script(
            "(() => { let n = 0; while (n < 5) n++; globalThis.readN = () => n; })();",
        );
        for tier in [Tier::Bytecode, Tier::Jit, Tier::Interp] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            engine.eval_embedded_snapshot(bytes, index, false).unwrap();
            assert_eq!(engine.interp.tier, tier);
            assert!(matches!(engine.eval("readN()", false), Ok(Completion::Value(v)) if v == "5"));
            assert!(engine
                .eval_embedded_snapshot(b"stale", index, false)
                .is_err());
            assert_eq!(engine.interp.tier, tier);
        }
    }

    #[test]
    fn last_materialized_body_releases_the_snapshot_directory() {
        let mut writer = Writer::new(None);
        super::enc_stmts(&mut writer, &[]);
        let source = std::rc::Rc::new(super::DecodedSource {
            file: None,
            body_end: writer.buf.len(),
            bytes: std::rc::Rc::new(super::Bytes::Plain(std::borrow::Cow::Owned(writer.buf))),
            roots: vec![],
            index: &[],
            next_body: Default::default(),
            nested: Default::default(),
            disk: false,
        });
        let weak = std::rc::Rc::downgrade(&source);
        let body = super::FunctionBody::deferred(super::DeferredBody {
            image: 0..0,
            start: 0,
            end: source.body_end,
            source,
            depth: 0,
        });
        assert!(weak.upgrade().is_some());
        assert!(body.is_empty());
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn indexed_functions_can_be_materialized_in_reverse_order() {
        let mut code = String::new();
        for n in 0..16 {
            code.push_str(&format!("function f{n}() {{ return () => {n}; }}\n"));
        }
        let (bytes, index) = indexed_script(&code);
        let body = super::decode_embedded(bytes, index).unwrap();
        for stmt in body.iter().rev() {
            let Stmt::FuncDecl(f) = stmt else {
                panic!("expected function")
            };
            assert!(!f.body.is_materialized());
            assert_eq!(f.body.len(), 1);
        }
        assert_eq!(encode(&body), bytes);
        for pos in [0, 8, 16, 24, 32, bytes.len() - 1] {
            let mut changed = bytes.to_vec();
            changed[pos] ^= 1;
            assert_ne!(super::fingerprint(&changed), index.0);
        }
    }

    #[test]
    fn indexed_bodies_match_eager_scans_and_reject_stale_bytes() {
        let code = "function outer(n) { return () => this.value + n + arguments.length; }";
        let bytes = crate::compile_snapshot(code).unwrap();
        let mut writer = Writer::new(None);
        writer.index = Some(Vec::new());
        let writer = super::write_script(writer, &eager(&bytes).unwrap()).unwrap();
        let mut entries = writer.index.unwrap();
        entries.sort_unstable_by_key(|entry| entry.0);
        assert_eq!(entries.len(), 2);
        let index = (super::fingerprint(&bytes), entries.leak() as &[_]);
        let body = super::decode_embedded(bytes.leak(), index).unwrap();
        let Stmt::FuncDecl(outer) = &body[0] else {
            panic!("outer function");
        };
        assert_ne!(outer.scan_flags() & crate::ast::SCAN_THIS, 0);
        assert_ne!(outer.scan_flags() & crate::ast::SCAN_ARGUMENTS, 0);
        assert!(!outer.body.is_materialized());
        assert_eq!(encode(&body), writer.buf);
        let other = crate::compile_snapshot("function outer() {}").unwrap();
        assert!(super::decode_embedded(other.leak(), index).is_err());
    }

    #[test]
    fn source_table_stores_one_root_for_nested_functions_and_classes() {
        let input = "function first() { function nested() { return '🌙'; } return nested; }\nfunction second() { function later() { return 'é'; } return later; }\nclass Café { constructor() {} method() { return 1; } }";
        let bytes = crate::compile_snapshot(input).unwrap();
        let (_, _, roots) = super::decode_header(&bytes, None).unwrap();
        assert_eq!(roots.len(), 1);
        assert_eq!(&*roots[0].checked_range(0, input.len()).unwrap(), input);
        assert_eq!(
            bytes
                .windows(input.len())
                .filter(|part| *part == input.as_bytes())
                .count(),
            1
        );
        let lazy = decode(&bytes).unwrap();
        // Materialize later bodies first: their source references must not depend on
        // definitions encountered while materializing an earlier deferred body.
        for (index, expected) in [
            (1, "function later() { return 'é'; }"),
            (0, "function nested() { return '🌙'; }"),
        ] {
            let Stmt::FuncDecl(outer) = &lazy[index] else {
                panic!("outer")
            };
            assert!(!outer.body.is_materialized());
            let Stmt::FuncDecl(inner) = &outer.body[0] else {
                panic!("inner")
            };
            assert_eq!(inner.source.as_deref(), Some(expected));
        }
        assert_eq!(encode(&lazy), bytes);
        assert_roundtrips("const f = (a = function defaultValue() {}) => `${function hole() { return `${() => 2}`; }}`; class C { [(() => 'x')()]() {} }");
    }

    #[test]
    fn source_table_rejects_bad_offsets_utf8_and_ranges() {
        let input = "function f() { return '🌙'; }";
        let bytes = crate::compile_snapshot(input).unwrap();
        let (body_start, body_end, _) = super::decode_header(&bytes, None).unwrap();
        // This small function ends in Some(source), root 0, start 0, end input.len().
        assert_eq!(
            &bytes[body_end - 4..body_end],
            &[1, 0, 0, input.len() as u8]
        );
        let rejected = |damaged: &[u8]| {
            assert!(decode(damaged).is_err());
            assert!(eager(damaged).is_err());
        };
        for offset in [0, body_start - 1, bytes.len(), usize::MAX] {
            let mut damaged = bytes.clone();
            damaged[body_start - 8..body_start].copy_from_slice(&(offset as u64).to_le_bytes());
            rejected(&damaged);
        }
        let moon = input.find('🌙').unwrap() as u8;
        for (field, value) in [
            (3, 1),
            (2, moon + 1),
            (1, moon + 1),
            (2, input.len() as u8 + 1),
            (1, input.len() as u8 + 1),
        ] {
            let mut damaged = bytes.clone();
            damaged[body_end - field] = value;
            rejected(&damaged);
        }
        let mut damaged = bytes.clone();
        // Corrupt only the root, including text inside a deferred body.
        damaged[body_end + 2 + moon as usize] = 0xff;
        rejected(&damaged);
        let mut damaged = bytes.clone();
        damaged[body_end] = 127;
        rejected(&damaged);
        let mut old = Writer::new(None);
        old.uv(MAGIC as u64);
        old.uv(1);
        old.uv(0);
        rejected(&old.buf);
        assert!(super::encode_limited(
            &crate::parser::parse_script(input, false).unwrap_or_else(|e| panic!("{}", e.message)),
            bytes.len() - 1
        )
        .is_none());
    }

    #[test]
    fn function_source_survives_input_mutation_and_deferred_body_decoding() {
        let outer_text =
            "function outer(π) { /* 🌙 */ function inner() { return π; } return inner; }";
        let class_text = "class Café { constructor() {} method() { return '🌙'; } }";
        let mut input = format!("/* prefix é */ {outer_text}\n{class_text}");
        let body =
            crate::parser::parse_script(&input, false).unwrap_or_else(|e| panic!("{}", e.message));
        input.clear();
        input.push_str("overwritten caller source");
        drop(input);
        let encoded = encode(&body);
        let mut temporary = encoded.clone();
        let lazy = decode(&temporary).unwrap();
        temporary.fill(0xff);
        drop(temporary);
        for body in [&body, &lazy] {
            let Stmt::FuncDecl(outer) = &body[0] else {
                panic!("outer")
            };
            assert_eq!(outer.source.as_deref(), Some(outer_text));
            let Stmt::FuncDecl(inner) = &outer.body[0] else {
                panic!("inner")
            };
            assert_eq!(
                inner.source.as_deref(),
                Some("function inner() { return π; }")
            );
            let Stmt::ClassDecl(class) = &body[1] else {
                panic!("class")
            };
            assert_eq!(class.source.as_deref(), Some(class_text));
            assert_eq!(
                class.members[0].func.as_ref().unwrap().source.as_deref(),
                Some(class_text)
            );
            assert_eq!(
                class.members[1].func.as_ref().unwrap().source.as_deref(),
                Some("method() { return '🌙'; }")
            );
            assert_eq!(encode(body), encoded);
        }
    }

    #[test]
    fn unused_function_bodies_remain_encoded() {
        let bytes = crate::compile_snapshot(
            "function outer() { function inner() { return 3; } return inner; }",
        )
        .unwrap();
        let body = decode(&bytes).unwrap();
        let Stmt::FuncDecl(outer) = &body[0] else {
            panic!("outer function");
        };
        assert!(!outer.body.is_materialized());
        assert_eq!(outer.name.as_deref(), Some("outer"));
        assert!(!outer.body.is_materialized());
        assert_eq!(outer.body.len(), 2);
        let Stmt::FuncDecl(inner) = &outer.body[0] else {
            panic!("inner function");
        };
        assert!(!inner.body.is_materialized());
        assert_eq!(encode(&body), bytes);
        assert!(inner.body.is_materialized());
    }

    #[test]
    fn immediately_called_bodies_decode_once_but_nested_functions_stay_deferred() {
        let bytes = crate::compile_snapshot(
            "(function boot() { function unused() { return 3; } return 1; })()",
        )
        .unwrap();
        let body = decode(&bytes).unwrap();
        let Stmt::Expr(Expr::Call { callee, .. }) = &body[0] else {
            panic!("immediate call");
        };
        let Expr::Func(function) = &**callee else {
            panic!("function callee");
        };
        assert!(function.body.is_materialized());
        let Stmt::FuncDecl(unused) = &function.body[0] else {
            panic!("nested function");
        };
        assert!(!unused.body.is_materialized());
        assert_eq!(encode(&body), bytes);
    }

    #[test]
    fn deferred_validation_matches_eager_decoder_on_corrupt_inputs() {
        let bytes = crate::compile_snapshot(
            r#"
            async function outer(a = 3, ...rest) {
              const {x = 1, ...tail} = {x: a};
              function* g() { yield* [1, 2n, /x/u, ...rest]; }
              class C { #x = 2; get x() { return this.#x; } static { this.y = 4; } }
              try { for (let k in tail) { if (k) break; } }
              catch (error) { throw error; } finally { a += 1; }
              return tag`head${await a}tail`;
            }
            (function boot() { function unused() { return 3; } return 1; })();
        "#,
        )
        .unwrap();
        let mut damaged = bytes.clone();
        for index in 0..bytes.len() {
            for mask in [1, 0x20, 0x80, 0xff] {
                damaged[index] = bytes[index] ^ mask;
                let lazy = decode(&damaged);
                let original = eager(&damaged);
                assert_eq!(lazy.is_ok(), original.is_ok(), "byte {index}, mask {mask}");
                if let (Ok(lazy), Ok(original)) = (lazy, original) {
                    // Force every deferred body and compare all decoded fields.
                    assert_eq!(
                        encode(&lazy),
                        encode(&original),
                        "byte {index}, mask {mask}"
                    );
                }
            }
            damaged[index] = bytes[index];
        }
    }

    #[test]
    fn every_lexer_operator_can_be_reinterned() {
        for &op in crate::token::KEYWORDS
            .iter()
            .chain(crate::token::PUNCTUATORS)
        {
            assert_eq!(*super::intern_op(op).unwrap(), op);
        }
        for invalid in ["", "unknownKeyword", "@@@@", "+x", ">>>==", "é", "in "] {
            assert!(super::intern_op(invalid).is_err());
        }
    }

    /// `encode` and `decode` must be exact inverses: re-encoding a decoded tree reproduces the
    /// bytes. This catches every tag/field-order asymmetry (a *dropped* field is caught instead
    /// by the behavioral suites that run the decoded glue).
    fn assert_roundtrips(src: &str) {
        let blob = crate::compile_snapshot(src).unwrap_or_else(|e| panic!("compile {src:?}: {e}"));
        let ast = decode(&blob).unwrap_or_else(|e| panic!("decode {src:?}: {e}"));
        assert_eq!(blob, encode(&ast), "re-encode differs for: {src}");
        assert_eq!(
            blob,
            encode(&eager(&blob).unwrap()),
            "eager decode differs for: {src}"
        );
    }

    #[test]
    fn roundtrip_diverse_constructs() {
        for src in [
            "1; 'two'; true; null; undefined; 0xffn; 1.5e10;",
            "let { a, b: [c, ...d] = [], ...rest } = obj; const [x = 1, , z] = arr;",
            "class C extends B { #f = 1; static s = 2; get g(){return this.#f} set g(v){} accessor a; static { init(); } has(o){ return #f in o } ['x'+y]() {} }",
            "async function* gen(a, b = 1, ...c) { yield* a; await b; for await (const x of c) {} }",
            "const f = (x) => x ? a?.b.c?.() : `t${x}${'raw'}`; tag`a${1}b`;",
            "try { throw new E(); } catch { } finally { } with (o) { o.p = 1; } label: for (k in o) break label;",
            "a ??= b; c ||= d; e &&= f; g **= h; -x; !y; typeof z; void 0; delete o.p; a in b; a instanceof B;",
            "switch (x) { case 1: break; default: } do { i++ } while (i < 10); function ctor(){ return new.target; }",
            "const p = import('m'); const q = import('m', { with: { type: 'json' } });",
            "obj = { __proto__: p, shorthand, key: v, [comp]: w, m() {}, get g() {}, *gen() {}, async am() {}, ...spread };",
        ] {
            assert_roundtrips(src);
        }
    }

    #[test]
    fn roundtrip_real_web_glue() {
        // Embed the fixtures so archived tests work without the original checkout.
        // Cover each script assembled by lumen-web/build.rs.
        for src in [
            include_str!("../../lumen-web/src/js/preamble.js"),
            include_str!("../../lumen-web/src/js/events.js"),
            include_str!("../../lumen-web/src/js/messaging.js"),
            include_str!("../../lumen-web/src/js/encoding.js"),
            include_str!("../../lumen-web/src/js/serialize.js"),
            include_str!("../../lumen-web/src/js/url.js"),
            include_str!("../../lumen-web/src/js/urlpattern.js"),
            include_str!("../../lumen-web/src/js/streams.js"),
            include_str!("../../lumen-web/src/js/writable.js"),
            include_str!("../../lumen-web/src/js/compression.js"),
            include_str!("../../lumen-web/src/js/blob.js"),
            include_str!("../../lumen-web/src/js/fetch.js"),
            include_str!("../../lumen-web/src/js/websocket.js"),
            include_str!("../../lumen-web/src/js/eventsource.js"),
            include_str!("../../lumen-web/src/js/server.js"),
            include_str!("../../lumen-web/src/js/crypto.js"),
            include_str!("../../lumen-web/src/js/platform.js"),
            include_str!("../../lumen-web/src/js/wasm.js"),
        ] {
            assert_roundtrips(src);
        }
    }
    #[test]
    fn malformed_snapshots_are_bounded_and_rejected() {
        let body = crate::parser::parse_script("function f(x) { return x+1; } f(2)", false)
            .unwrap_or_else(|e| panic!("{}", e.message));
        let bytes = encode(&body);
        for n in 0..bytes.len() {
            assert!(decode(&bytes[..n]).is_err(), "prefix {n}");
        }
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(decode(&trailing).is_err());
        let mut huge = Writer::new(None);
        huge.uv(MAGIC as u64);
        huge.uv(VERSION as u64);
        let offset_position = huge.buf.len();
        huge.bytes(&0u64.to_le_bytes());
        huge.uv(u64::MAX);
        let table_start = huge.buf.len();
        huge.uv(0);
        huge.buf[offset_position..offset_position + 8]
            .copy_from_slice(&(table_start as u64).to_le_bytes());
        assert!(super::decode_header(&huge.buf, None).is_ok());
        assert!(decode(&huge.buf).is_err());
        let mut nested = Stmt::Empty;
        for _ in 0..160 {
            nested = Stmt::Block(vec![nested].into());
        }
        let nested = [nested];
        assert!(decode(&encode(&nested)).is_err());
        assert!(super::encode_limited(&nested, 1024 * 1024).is_none());
        assert!(super::encode_limited(&body, 4).is_none());
    }

    #[test]
    fn nesting_limit_is_safe_on_a_two_megabyte_stack() {
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                for depth in [128, 129] {
                    let mut statement = Stmt::Empty;
                    for _ in 1..depth {
                        statement = Stmt::Block(vec![statement].into());
                    }
                    let bytes = encode(&[statement]);
                    assert_eq!(decode(&bytes).is_ok(), depth == 128, "blocks: {depth}");

                    // The enclosing expression statement also consumes one depth level.
                    let mut expression = crate::ast::Expr::Num(1.0);
                    for _ in 2..depth {
                        expression = crate::ast::Expr::Paren(crate::ast::P::new(expression));
                    }
                    let bytes = encode(&[Stmt::Expr(expression)]);
                    assert_eq!(decode(&bytes).is_ok(), depth == 128, "expressions: {depth}");
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
