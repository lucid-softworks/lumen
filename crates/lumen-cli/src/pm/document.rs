//! Data formats used by npm manifests and lockfiles. Keep object order (it
//! matters for conditional exports) and number spelling across manifest edits.
use super::{Dependencies, Result};
use std::{
    borrow::Cow,
    fmt::Write,
    ops::{Index, Range},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Object(Vec<(String, Value)>),
    Array(Vec<Value>),
    String(String),
    Literal(String),
    Null,
}

impl Index<&str> for Value {
    type Output = Self;
    fn index(&self, key: &str) -> &Self {
        self.get(key).unwrap_or(&Self::Null)
    }
}

impl Value {
    pub fn object() -> Self {
        Self::Object(Vec::new())
    }

    pub fn string(text: impl Into<String>) -> Self {
        Self::String(text.into())
    }

    pub fn entries(&self) -> Result<&[(String, Value)]> {
        match self {
            Self::Object(map) => Ok(map),
            _ => Err("expected a mapping".into()),
        }
    }

    pub fn get(&self, key: &str) -> Option<&Self> {
        self.entries()
            .ok()?
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    pub fn section(&self, key: &str) -> Result<&[(String, Value)]> {
        self.get(key).map_or(Ok(&[]), Self::entries)
    }

    pub fn text(&self) -> Result<&str> {
        match self {
            Self::String(s) => Ok(s),
            _ => Err("expected a string".into()),
        }
    }

    pub fn set(&mut self, key: &str, value: Self) -> Result<()> {
        let Self::Object(map) = self else {
            return Err("expected a mapping".into());
        };
        if let Some((_, item)) = map.iter_mut().find(|(k, _)| k == key) {
            *item = value;
        } else {
            map.push((key.into(), value));
        }
        Ok(())
    }

    pub fn remove(&mut self, key: &str) {
        if let Self::Object(map) = self {
            map.retain(|(k, _)| k != key);
        }
    }

    pub fn strings(map: &Dependencies) -> Self {
        Self::Object(
            map.iter()
                .map(|(name, s)| (name.clone(), Self::string(s)))
                .collect(),
        )
    }

    pub fn json(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, 0);
        out.push('\n');
        out
    }

    // Use block mappings like pnpm, quoting strings so numeric version ranges
    // retain their type. Inline collections are valid YAML flow syntax.
    pub fn yaml(&self) -> String {
        fn mapping(value: &Value, out: &mut String, depth: usize) {
            if let Value::Object(entries) = value {
                for (key, item) in entries {
                    out.push_str(&"  ".repeat(depth));
                    quote(out, key);
                    if matches!(item, Value::Object(fields) if !fields.is_empty()) {
                        out.push_str(":\n");
                        mapping(item, out, depth + 1);
                    } else {
                        out.push_str(": ");
                        for line in item.json().lines() {
                            out.push_str(line.trim());
                        }
                        out.push('\n');
                    }
                }
            }
        }
        let mut out = String::new();
        mapping(self, &mut out, 0);
        out
    }

    fn write(&self, out: &mut String, depth: usize) {
        match self {
            Self::String(s) => quote(out, s),
            Self::Literal(s) => out.push_str(s),
            Self::Null => out.push_str("null"),
            Self::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i != 0 {
                        out.push_str(", ");
                    }
                    item.write(out, depth + 1);
                }
                out.push(']');
            }
            Self::Object(map) => {
                out.push('{');
                for (i, (key, value)) in map.iter().enumerate() {
                    if i != 0 {
                        out.push(',');
                    }
                    out.push('\n');
                    out.push_str(&"  ".repeat(depth + 1));
                    quote(out, key);
                    out.push_str(": ");
                    value.write(out, depth + 1);
                }
                if !map.is_empty() {
                    out.push('\n');
                    out.push_str(&"  ".repeat(depth));
                }
                out.push('}');
            }
        }
    }
}

fn quote(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => write!(out, "\\u{:04x}", c as u32).unwrap(),
            _ => out.push(c),
        }
    }
    out.push('"');
}

#[derive(Clone, Copy, PartialEq)]
pub enum Format {
    Json,
    Bun,
    Pnpm,
}

pub fn parse(source: &str, format: Format) -> Result<Value> {
    let source = source.trim_start_matches('\u{feff}').trim();
    if format == Format::Pnpm && !source.starts_with('{') {
        let mut lines = source
            .lines()
            .filter_map(|line| {
                let body = line.trim();
                (!body.is_empty() && !body.starts_with('#') && body != "---")
                    .then_some((line.len() - line.trim_start().len(), body))
            })
            .peekable();
        let doc = block(&mut lines, 0)?;
        if lines.next().is_some() {
            return Err("unexpected YAML indentation".into());
        }
        return Ok(doc);
    }
    let mut p = Parser {
        rest: source,
        format,
    };
    let value = p.value(0)?;
    p.space()?;
    if !p.rest.is_empty() {
        return Err("unexpected trailing input".into());
    }
    Ok(value)
}

// pnpm uses block mappings, sequences and inline flow collections. Reject
// unsupported syntax instead of silently dropping fields on the next write.
fn block<'a>(
    lines: &mut std::iter::Peekable<impl Iterator<Item = (usize, &'a str)>>,
    depth: usize,
) -> Result<Value> {
    if depth > 96 {
        return Err("YAML nesting too deep".into());
    }
    let &(indent, first) = lines.peek().ok_or("empty YAML")?;
    let sequence = first.starts_with("- ");
    let mut map = Vec::new();
    let mut items = Vec::new();
    while let Some(&(n, line)) = lines.peek() {
        if n < indent {
            break;
        }
        if n != indent {
            return Err("unexpected YAML indentation".into());
        }
        lines.next();
        let mut p = Parser {
            rest: line,
            format: Format::Pnpm,
        };
        let key = if sequence {
            p.expect("- ")?;
            String::new()
        } else {
            p.key()?
        };
        let value = if p.rest.is_empty() || p.rest.starts_with('#') {
            if lines.peek().is_some_and(|(n, _)| *n > indent) {
                block(lines, depth + 1)?
            } else {
                Value::Null
            }
        } else {
            let value = p.value(depth)?;
            p.space()?;
            if !p.rest.is_empty() && !p.rest.starts_with('#') {
                return Err("unexpected YAML value".into());
            }
            value
        };
        if sequence {
            items.push(value);
        } else {
            map.push((key, value));
        }
    }
    if sequence {
        Ok(Value::Array(items))
    } else {
        object(map)
    }
}

fn object(map: Vec<(String, Value)>) -> Result<Value> {
    // Most registry objects are small. Check them without a hash allocation.
    if map.len() <= 8 {
        for (i, (key, _)) in map.iter().enumerate() {
            if map[..i].iter().any(|(other, _)| other == key) {
                return Err(format!("duplicate key {key}").into());
            }
        }
        return Ok(Value::Object(map));
    }
    let mut keys = std::collections::HashSet::with_capacity(map.len());
    for (k, _) in &map {
        if !keys.insert(k) {
            return Err(format!("duplicate key {k}").into());
        }
    }
    Ok(Value::Object(map))
}

// Registry responses describe every historical release. Validate the whole
// document once, but materialize only the records the resolver selects.
pub(super) struct Metadata {
    source: String,
    pub tags: Value,
    releases: std::sync::OnceLock<super::version::Releases>,
    pub versions: Vec<(String, Range<usize>)>,
}

// Commit an index entry only after its delimiter arrives. A later
// chunk can extend e.g. a partially received numeric literal.
#[derive(Default)]
pub(super) struct Indexer {
    offset: usize,
    retry: usize,
    root: std::collections::HashSet<String>,
    seen: std::collections::HashSet<String>,
    tags: Option<Value>,
    versions: Vec<(String, Range<usize>)>,
    in_versions: bool,
    first: bool,
    done: bool,
}

impl Indexer {
    pub fn progress(&mut self, bytes: &[u8]) {
        if bytes.len() < self.retry || self.done {
            return;
        }
        let remaining = &bytes[self.offset..];
        let valid = std::str::from_utf8(remaining)
            .unwrap_or_else(|e| std::str::from_utf8(&remaining[..e.valid_up_to()]).unwrap());
        let end = self.offset + valid.len();
        // An incomplete field is retried at geometrically increasing
        // intervals, so a giant release cannot cause quadratic rescanning.
        if self.advance(valid, end).is_err() {
            self.retry = end + (end - self.offset).max(4096);
        }
    }

    // Only expose a complete record. The resolver may use its children
    // as lookup hints, never as a selection or an archive URL.
    pub fn hint(&self, bytes: &[u8], range: &str) -> Option<Value> {
        if self.done {
            return None;
        }
        let version = if super::version::valid(range) {
            range
        } else {
            let tags = self.tags.as_ref()?;
            if let Some(tag) = tags.get(range) {
                tag.text().ok()?
            } else {
                let latest = tags["latest"].text().ok()?;
                if !super::extras::compatible(latest, range) {
                    return None;
                }
                latest
            }
        };
        if !self.seen.contains(version) {
            return None;
        }
        let (_, span) = self.versions.iter().rev().find(|(v, _)| v == version)?;
        parse(
            std::str::from_utf8(bytes.get(span.clone())?).ok()?,
            Format::Json,
        )
        .ok()
    }

    fn advance(&mut self, suffix: &str, end: usize) -> Result<()> {
        let mut p = Parser {
            rest: suffix,
            format: Format::Json,
        };
        if self.offset == 0 {
            p.rest = p.rest.trim_start_matches('\u{feff}').trim_start();
            p.expect("{")?;
            self.offset = end - p.rest.len();
            self.first = true;
        }
        while !self.done {
            p.space()?;
            if p.take("}") {
                if self.in_versions {
                    self.in_versions = false;
                    self.first = false;
                } else {
                    self.done = true;
                }
                self.offset = end - p.rest.len();
                continue;
            }
            if !self.first {
                p.expect(",")?;
                p.space()?;
            }
            let key = p.json_string()?.into_owned();
            p.space()?;
            p.expect(":")?;
            p.space()?;
            if !self.in_versions && key == "versions" {
                p.expect("{")?;
                if !self.root.insert(key) {
                    return Err("duplicate metadata key".into());
                }
                self.in_versions = true;
                self.first = true;
            } else {
                let start = end - p.rest.len();
                let tags = if !self.in_versions && key == "dist-tags" {
                    Some(p.value(1)?)
                } else {
                    p.skip_json(if self.in_versions { 2 } else { 1 })?;
                    None
                };
                let finish = end - p.rest.len();
                p.space()?;
                if !p.rest.starts_with([',', '}']) {
                    return Err("missing metadata delimiter".into());
                }
                if self.in_versions {
                    if !self.seen.insert(key.clone()) {
                        return Err("duplicate metadata key".into());
                    }
                    self.versions.push((key, start..finish));
                } else {
                    if !self.root.insert(key) {
                        return Err("duplicate metadata key".into());
                    }
                    if tags.is_some() {
                        self.tags = tags;
                    }
                }
                self.first = false;
            }
            self.offset = end - p.rest.len();
        }
        if !p.rest.trim().is_empty() {
            return Err("unexpected trailing metadata".into());
        }
        Ok(())
    }

    pub fn finish(mut self, source: String) -> Result<Metadata> {
        self.advance(&source[self.offset..], source.len())?;
        Ok(Metadata {
            source,
            releases: Default::default(),
            tags: self.tags.unwrap_or(Value::Null),
            versions: self.versions,
        })
    }
}

impl Metadata {
    #[cfg(test)]
    pub fn parse(source: String) -> Result<Self> {
        Indexer::default().finish(source)
    }

    pub fn highest(&self, range: &str) -> Result<&str> {
        let releases = self.releases.get_or_init(|| {
            super::version::Releases::new(self.versions.iter().map(|(v, _)| v.as_str()))
        });
        Ok(&self.versions[releases.select(range)?].0)
    }

    pub fn record(&self, version: &str) -> Result<Value> {
        let (_, span) = self
            .versions
            .iter()
            .find(|(v, _)| v == version)
            .ok_or("missing release")?;
        parse(&self.source[span.clone()], Format::Json)
    }
}

// Find the boundary of a borrowed JSON string. Escapes and control
// characters go through the normal decoder, including surrogate checks.
fn string_boundary(input: &[u8]) -> Option<usize> {
    let offset = 0;
    #[cfg(target_arch = "x86_64")]
    let mut offset = offset;
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::*;
        // SAFETY: SSE2 is baseline on x86-64. Each unaligned load reads
        // exactly one complete 16-byte chunk within input.
        unsafe {
            let quote = _mm_set1_epi8(b'"' as i8);
            let slash = _mm_set1_epi8(b'\\' as i8);
            let control = _mm_set1_epi8(31);
            for chunk in input.as_chunks::<16>().0 {
                let bytes = _mm_loadu_si128(chunk.as_ptr().cast());
                let special =
                    _mm_or_si128(_mm_cmpeq_epi8(bytes, quote), _mm_cmpeq_epi8(bytes, slash));
                let low = _mm_cmpeq_epi8(_mm_min_epu8(bytes, control), bytes);
                let mask = _mm_movemask_epi8(_mm_or_si128(special, low));
                if mask != 0 {
                    return Some(offset + mask.trailing_zeros() as usize);
                }
                offset += 16;
            }
        }
    }
    input[offset..]
        .iter()
        .position(|&b| b == b'"' || b == b'\\' || b < 32)
        .map(|i| offset + i)
}

struct Parser<'a> {
    rest: &'a str,
    format: Format,
}
impl<'a> Parser<'a> {
    fn json_string(&mut self) -> Result<Cow<'a, str>> {
        let input = self.rest.strip_prefix('"').ok_or("expected string")?;
        let end = string_boundary(input.as_bytes()).ok_or("unclosed string")?;
        if input.as_bytes()[end] == b'"' {
            self.rest = &input[end + 1..];
            Ok(Cow::Borrowed(&input[..end]))
        } else {
            self.string().map(Cow::Owned)
        }
    }

    fn fields(&mut self, mut visit: impl FnMut(&mut Self, &str) -> Result<()>) -> Result<()> {
        self.expect("{")?;
        self.space()?;
        if self.take("}") {
            return Ok(());
        }
        let mut keys = std::collections::HashSet::new();
        loop {
            let key = self.json_string()?;
            self.space()?;
            self.expect(":")?;
            self.space()?;
            visit(self, &key)?;
            if !keys.insert(key) {
                return Err("duplicate metadata key".into());
            }
            self.space()?;
            if self.take("}") {
                return Ok(());
            }
            self.expect(",")?;
            self.space()?;
        }
    }

    fn skip_json(&mut self, depth: usize) -> Result<()> {
        if depth > 96 {
            return Err("document nesting too deep".into());
        }
        if self.rest.starts_with('{') {
            return self.fields(|p, _| p.skip_json(depth + 1));
        }
        if self.take("[") {
            self.space()?;
            if self.take("]") {
                return Ok(());
            }
            loop {
                self.skip_json(depth + 1)?;
                self.space()?;
                if self.take("]") {
                    return Ok(());
                }
                self.expect(",")?;
                self.space()?;
            }
        }
        if self.rest.starts_with('"') {
            self.json_string()?;
        } else {
            self.value(depth)?;
        }
        Ok(())
    }

    fn take(&mut self, token: &str) -> bool {
        if let Some(rest) = self.rest.strip_prefix(token) {
            self.rest = rest;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, token: &str) -> Result<()> {
        if !self.take(token) {
            return Err(format!("expected {token}").into());
        }
        Ok(())
    }
    fn space(&mut self) -> Result<()> {
        loop {
            self.rest = self.rest.trim_start();
            if self.format != Format::Bun {
                break;
            }
            if self.take("//") {
                self.rest = self.rest.split_once('\n').map_or("", |(_, r)| r);
            } else if self.take("/*") {
                self.rest = self.rest.split_once("*/").ok_or("unclosed comment")?.1;
            } else {
                break;
            }
        }
        Ok(())
    }
    fn key(&mut self) -> Result<String> {
        let key = if self.format == Format::Pnpm && !self.rest.starts_with(['"', '\'']) {
            let (key, _) = self.rest.split_once(':').ok_or("missing YAML colon")?;
            self.rest = &self.rest[key.len()..];
            key.trim().to_owned()
        } else {
            self.string()?
        };
        self.space()?;
        self.expect(":")?;
        self.space()?;
        Ok(key)
    }
    fn value(&mut self, depth: usize) -> Result<Value> {
        if depth > 96 {
            return Err("document nesting too deep".into());
        }
        self.space()?;
        let map = self.take("{");
        if map || self.take("[") {
            let end = if map { "}" } else { "]" };
            let mut entries = Vec::new();
            let mut items = Vec::new();
            self.space()?;
            if !self.take(end) {
                loop {
                    if map {
                        entries.push((self.key()?, self.value(depth + 1)?));
                    } else {
                        items.push(self.value(depth + 1)?);
                    }
                    self.space()?;
                    if self.take(end) {
                        break;
                    }
                    self.expect(",")?;
                    self.space()?;
                    if self.format != Format::Json && self.take(end) {
                        break;
                    }
                }
            }
            return if map {
                object(entries)
            } else {
                Ok(Value::Array(items))
            };
        }
        if self.rest.starts_with('"')
            || (self.format == Format::Pnpm && self.rest.starts_with('\''))
        {
            return Ok(Value::String(self.string()?));
        }
        let mut end = self.rest.find([',', ']', '}']).unwrap_or(self.rest.len());
        if self.format == Format::Pnpm {
            end = end.min(self.rest.find(" #").unwrap_or(end));
        } else {
            end = end.min(
                self.rest[..end]
                    .find(|c: char| c.is_whitespace() || c == '/')
                    .unwrap_or(end),
            );
        }
        let token = self.rest[..end].trim();
        self.rest = &self.rest[end..];
        match token {
            "" => Err("missing value".into()),
            "null" => Ok(Value::Null),
            "true" | "false" => Ok(Value::Literal(token.into())),
            _ if number(token) => Ok(Value::Literal(token.into())),
            _ if self.format == Format::Pnpm && !token.starts_with(['!', '&', '*', '|', '>']) => {
                Ok(Value::string(token))
            }
            _ => Err(format!("unsupported value {token}").into()),
        }
    }

    fn unit(&mut self) -> Result<u16> {
        let digits = self.rest.get(..4).ok_or("short unicode escape")?;
        self.rest = &self.rest[4..];
        Ok(u16::from_str_radix(digits, 16)?)
    }
    fn string(&mut self) -> Result<String> {
        let single = self.format == Format::Pnpm && self.take("'");
        if !single {
            self.expect("\"")?;
        }
        let mut s = String::new();
        loop {
            let quote = if single { b'\'' } else { b'"' };
            let end = self
                .rest
                .bytes()
                .position(|b| b == quote || (!single && b == b'\\') || b < 32)
                .ok_or("unclosed string")?;
            if self.rest.as_bytes()[end] < 32 {
                return Err("control character in string".into());
            }
            let chunk = &self.rest[..end];
            s.push_str(chunk);
            self.rest = &self.rest[end..];
            if single {
                self.expect("'")?;
                if self.take("'") {
                    s.push('\'');
                    continue;
                }
                break;
            }
            if self.take("\"") {
                break;
            }
            self.expect("\\")?;
            let c = self.rest.chars().next().ok_or("short escape")?;
            self.rest = &self.rest[c.len_utf8()..];
            s.push(match c {
                '"' | '\\' | '/' => c,
                'b' => '\x08',
                'f' => '\x0c',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'u' => {
                    let hi = self.unit()?;
                    let code = if (0xd800..=0xdbff).contains(&hi) {
                        self.expect("\\u")?;
                        let lo = self.unit()?;
                        if !(0xdc00..=0xdfff).contains(&lo) {
                            return Err("invalid surrogate".into());
                        }
                        0x10000 + ((hi as u32 - 0xd800) << 10) + (lo as u32 - 0xdc00)
                    } else {
                        hi as u32
                    };
                    char::from_u32(code).ok_or("invalid unicode escape")?
                }
                _ => return Err("invalid string escape".into()),
            });
        }
        Ok(s)
    }
}

fn number(s: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let s = s.strip_prefix('-').unwrap_or(s);
    let (base, exp) = s
        .split_once(['e', 'E'])
        .map_or((s, None), |(a, b)| (a, Some(b)));
    let (int, frac) = base
        .split_once('.')
        .map_or((base, None), |(a, b)| (a, Some(b)));
    digits(int)
        && (int == "0" || !int.starts_with('0'))
        && frac.is_none_or(digits)
        && exp.is_none_or(|e| digits(e.strip_prefix(['+', '-']).unwrap_or(e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_scanner_handles_unaligned_unicode_and_chunk_boundaries() {
        for i in 0..80 {
            let mut bytes = vec![0xc3; i];
            assert_eq!(string_boundary(&bytes), None);
            for special in [b'"', b'\\', 0, 31] {
                bytes.push(special);
                bytes.extend_from_slice(b"0123456789abcdef");
                assert_eq!(string_boundary(&bytes), Some(i));
                bytes.truncate(i);
            }
        }
    }

    #[test]
    fn registry_spans_preserve_release_order_and_escaped_strings() {
        let raw = r#" {"note":"λ", "versions":{"2.0.0":{"nested":[true,null,12]},
            "1.0.\u0030":{"name":"a\"}b"}},"dist-tags":{"latest":"1.0.0"}}  "#;
        let doc = Metadata::parse(format!("\u{feff}{raw}")).unwrap();
        let full = parse(raw, Format::Json).unwrap();
        assert_eq!(doc.versions[0].0, "2.0.0");
        assert_eq!(doc.tags, full["dist-tags"]);
        for (version, _) in &doc.versions {
            assert_eq!(doc.record(version).unwrap(), full["versions"][version]);
        }
    }

    #[test]
    fn hints_need_a_complete_matching_release_and_never_commit_the_document() {
        let prefix=br#"{"dist-tags":{"latest":"1.2.3"},"versions":{"1.2.3":{"dependencies":{"child":"^1"}},"2.0.0":{"x":"#;
        let mut index = Indexer::default();
        index.progress(prefix);
        for range in ["1.2.3", "latest", "^1.0.0"] {
            assert_eq!(
                index.hint(prefix, range).unwrap()["dependencies"]["child"]
                    .text()
                    .unwrap(),
                "^1"
            );
        }
        assert!(index.hint(prefix, "^2.0.0").is_none());
        assert!(index.hint(prefix, "2.0.0").is_none());
        assert!(index
            .finish(String::from_utf8(prefix.to_vec()).unwrap())
            .is_err());
    }

    #[test]
    fn incremental_index_handles_every_chunk_boundary() {
        let raw =
            r#"{"versions":{"a":{"x":"λ"},"b":1234,"c":[true,null]},"dist-tags":{"latest":"b"}}"#;
        for i in 0..=raw.len() {
            let mut index = Indexer::default();
            index.progress(&raw.as_bytes()[..i]);
            let doc = index.finish(raw.into()).unwrap();
            assert_eq!(doc.record("b").unwrap(), Value::Literal("1234".into()));
            assert_eq!(doc.versions.len(), 3);
            assert_eq!(doc.tags["latest"].text().unwrap(), "b");
        }
        for raw in [
            r#"{"versions":{"a":1,"a":2}}"#,
            r#"{"versions":{},"versions":{}}"#,
            r#"{"versions":{"a":1,}}"#,
            r#"{}{}"#,
        ] {
            for i in 0..=raw.len() {
                let mut index = Indexer::default();
                index.progress(&raw.as_bytes()[..i]);
                assert!(index.finish(raw.into()).is_err());
            }
        }
    }

    #[test]
    fn registry_rejects_invalid_unselected_fields() {
        for raw in [
            r#"{"versions":{"old":{"x":1,"\u0078":2}}}"#,
            r#"{"versions":{"old":[false,]}}"#,
            r#"{"versions":{"old":"\uD800"}}"#,
            r#"{"versions":{}} []"#,
        ] {
            assert!(Metadata::parse(raw.into()).is_err());
        }
        let deep = format!(r#"{{"ignored":{}null{}}}"#, "[".repeat(96), "]".repeat(96));
        assert!(Metadata::parse(deep).is_err());
    }

    #[test]
    fn jsonc_preserves_urls_unicode_numbers_and_key_order() {
        let source = r#"{
            // Bun allows comments and trailing commas.
            "url": "https://example.org/a/*b*/",
            "emoji": "\uD83D\uDE00", /* inline */
            "exports": {"import":"./esm.js","default":"./fallback.js"},
            "number": -1.250e+6,
        }"#;
        assert!(parse(source, Format::Json).is_err());
        let doc = parse(source, Format::Bun).unwrap();
        assert_eq!(doc["emoji"].text().unwrap(), "😀");
        assert_eq!(doc["url"].text().unwrap(), "https://example.org/a/*b*/");
        assert_eq!(doc["exports"].entries().unwrap()[0].0, "import");
        assert_eq!(parse(&doc.json(), Format::Json).unwrap(), doc);
    }

    #[test]
    fn pnpm_mapping_and_flow_round_trip() {
        let source = "lockfileVersion: '9.0'\npackages:\n  '@scope/a@1.0.0':\n    resolution: {integrity: abc, tarball: 'https://example.org/a.tgz'}\n    cpu: [arm64, x64]\n    os:\n      - linux\n      - darwin\n";
        let doc = parse(source, Format::Pnpm).unwrap();
        assert_eq!(parse(&doc.yaml(), Format::Pnpm).unwrap(), doc);
    }

    #[test]
    fn malformed_documents_fail_closed() {
        for s in [
            r#"{"k":1,"k":2}"#,
            r#"{"k":1,"a":0,"b":0,"c":0,"d":0,"e":0,"f":0,"g":0,"k":2}"#,
            r#""\udfff""#,
            r#"["x",]"#,
            "/*",
            "1e",
            "00",
        ] {
            assert!(parse(s, Format::Json).is_err(), "{s}");
        }
        assert!(parse(&"[".repeat(200), Format::Json).is_err());
        assert!(parse("a:\n  b: 2\n c: 3", Format::Pnpm).is_err());
    }
}
