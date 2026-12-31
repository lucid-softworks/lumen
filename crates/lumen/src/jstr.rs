//! UTF-16 string semantics over Rust strings.
//!
//! JS strings are sequences of UTF-16 code units, including lone surrogates, which a Rust `str`
//! cannot hold. Lone surrogates are *smuggled* as the plane-16 private-use scalars
//! `U+10F800 + (unit - 0xD800)` (the same trick as Python's surrogateescape), so any unit
//! sequence round-trips through `Value::Str` while remaining a valid `str`. Everything that
//! speaks spec semantics — `length`, indexing, `charCodeAt`, JSON escapes, relational
//! comparison — goes through this module. A *real* character in the smuggle range
//! (U+10F800..U+10FFFF) is itself represented as its smuggled surrogate PAIR, so the encoding is
//! total: adjacent smuggled high+low is the canonical form of those two code points' character,
//! and a solitary smuggled scalar is always a lone surrogate.

/// First smuggled scalar: encodes the lone surrogate U+D800.
pub const SMUGGLE_BASE: u32 = 0x10F800;

/// If `c` is a smuggled lone surrogate, the surrogate code unit it encodes.
#[inline]
pub fn smuggled(c: char) -> Option<u16> {
    let v = c as u32;
    if (SMUGGLE_BASE..SMUGGLE_BASE + 0x800).contains(&v) {
        Some((v - SMUGGLE_BASE + 0xD800) as u16)
    } else {
        None
    }
}

/// Smuggle a surrogate code unit (0xD800..=0xDFFF) into its private-use scalar.
#[inline]
pub fn smuggle(unit: u16) -> char {
    debug_assert!((0xD800..0xE000).contains(&(unit as u32)));
    char::from_u32(SMUGGLE_BASE + (unit as u32 - 0xD800)).unwrap()
}

/// The UTF-16 code units of `s` (smuggled scalars decode to their lone surrogates).
pub fn units(s: &str) -> Vec<u16> {
    // ASCII fast path: units are exactly the bytes (no surrogates, no smuggling possible).
    if s.is_ascii() {
        return s.as_bytes().iter().map(|&b| b as u16).collect();
    }
    wide_units(s)
}

/// Widen ASCII runs in bulk, decoding scalars at the boundaries. A regex
/// subject can request u32 slots directly without staging a second vector.
pub(crate) fn wide_units<T: From<u16> + Copy>(mut s: &str) -> Vec<T> {
    let mut out = Vec::with_capacity(s.len());
    while !s.is_empty() {
        if s.len() >= 16 && s.as_bytes()[0].is_ascii() && s.as_bytes()[..16].is_ascii() {
            out.extend(s.as_bytes()[..16].iter().map(|&b| T::from(b as u16)));
            s = &s[16..];
            continue;
        }
        let c = s.chars().next().unwrap();
        s = &s[c.len_utf8()..];
        if let Some(u) = smuggled(c) {
            out.push(T::from(u));
        } else {
            let mut buf = [0u16; 2];
            for &u in c.encode_utf16(&mut buf).iter() {
                out.push(T::from(u));
            }
        }
    }
    out
}

/// Byte offsets in `s` of the UTF-16 unit indices `start <= end`, so a code-unit slice can copy the
/// stored UTF-8 directly instead of round-tripping through code units. `None` when either index
/// falls inside a surrogate pair (the slice would split a supplementary character into lone
/// surrogates) or lies past the end; callers then take the code-unit path. A smuggled scalar is one
/// unit, so slicing between a smuggled high and low keeps both halves in canonical form.
pub fn unit_range_bytes(s: &str, start: usize, end: usize) -> Option<(usize, usize)> {
    debug_assert!(start <= end);
    let bytes = s.as_bytes();
    let (mut units, mut at) = (0usize, 0usize);
    let mut lo = None;
    loop {
        if lo.is_none() && units == start {
            lo = Some(at);
        }
        if units == end {
            return Some((lo?, at));
        }
        let target = if lo.is_none() { start } else { end };
        let b = *bytes.get(at)?;
        if b < 0x80 {
            // Every ASCII byte is one unit: skip the run toward the next boundary in 64-byte windows
            // (std's `is_ascii` checks a word at a time), then finish byte by byte.
            let window = &bytes[at..at + (target - units).min(bytes.len() - at)];
            let mut run = 0;
            for chunk in window.as_chunks::<64>().0 {
                if !chunk.is_ascii() {
                    break;
                }
                run += 64;
            }
            run += window[run..].iter().take_while(|b| b.is_ascii()).count();
            at += run;
            units += run;
            continue;
        }
        let c = s[at..].chars().next()?;
        let width = if smuggled(c).is_some() {
            1
        } else {
            c.len_utf16()
        };
        if units + width > target {
            return None;
        }
        units += width;
        at += c.len_utf8();
    }
}

/// Whether [`unit_range_bytes`] beats re-encoding cached code units for the slice `start..end`.
/// The byte scan walks O(end) bytes, mostly 16 at a time; the unit path re-encodes O(end - start)
/// units at several times the per-byte cost. Prefer bytes while the slice is at least 1/32 of the
/// scanned prefix, so a short slice deep inside a long string still uses the cached units.
#[inline]
pub fn byte_slice_pays(start: usize, end: usize) -> bool {
    (end - start).saturating_mul(32) >= end
}

/// The UTF-16 length of `s` without materializing the units.
pub fn unit_len(s: &str) -> usize {
    if s.is_ascii() {
        return s.len();
    }
    #[cfg(target_arch = "x86_64")]
    if s.len() >= 128
        && std::is_x86_feature_detected!("avx2")
        && std::is_x86_feature_detected!("popcnt")
    {
        // SAFETY: both instructions are supported by this CPU and OS.
        return unsafe { wide_unit_len(s) };
    }
    s.chars()
        .map(|c| {
            if smuggled(c).is_some() {
                1
            } else {
                c.len_utf16()
            }
        })
        .sum()
}

// Each non-continuation byte begins one UTF-16 unit. Four-byte
// sequences contribute another, except for Lumen's lone-surrogate
// encoding. Count only leading bytes, even across a block boundary.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,popcnt")]
unsafe fn wide_unit_len(s: &str) -> usize {
    use std::arch::x86_64::*;
    let bytes = s.as_bytes();
    let mut at = 0;
    let mut units = 0;
    let extra = |k: usize| bytes[k] != 0xf4 || bytes[k + 1] != 0x8f || bytes[k + 2] < 0xa0;
    while at + 32 <= bytes.len() {
        // SAFETY: a full unaligned 32-byte block remains in the slice.
        let v = unsafe { _mm256_loadu_si256(bytes.as_ptr().add(at).cast()) };
        let continuation = _mm256_cmpgt_epi8(_mm256_set1_epi8(-64), v);
        let four = _mm256_cmpeq_epi8(_mm256_max_epu8(v, _mm256_set1_epi8(-16)), v);
        units += 32 - (_mm256_movemask_epi8(continuation) as u32).count_ones() as usize;
        units += (_mm256_movemask_epi8(four) as u32).count_ones() as usize;
        let mut f4 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v, _mm256_set1_epi8(-12))) as u32;
        while f4 != 0 {
            // Valid UTF-8 guarantees three following bytes, even when
            // this lead byte is the final byte of a vector.
            units -= usize::from(!extra(at + f4.trailing_zeros() as usize));
            f4 &= f4 - 1;
        }
        at += 32;
    }
    for k in at..bytes.len() {
        let b = bytes[k];
        units += usize::from((b as i8) >= -64) + usize::from(b >= 0xf0 && extra(k));
    }
    units
}

#[test]
fn utf16_lengths_across_vector_boundaries() {
    for n in 0..96 {
        for c in [
            'a',
            'é',
            '漢',
            '🍪',
            '\u{100000}',
            '\u{10f7ff}',
            '\u{10f800}',
            '\u{10ffff}',
        ] {
            let text = format!("{}{}{}{}", "a".repeat(n), c, "🍪β🧡小".repeat(12), c);
            assert_eq!(unit_len(&text), units(&text).len());
        }
    }
}

/// Rebuild a string from code units: valid surrogate pairs combine into their code point, lone
/// surrogates are smuggled.
pub fn from_units(units: &[u16]) -> String {
    // ASCII fast path: no pairs or smuggling below 0x80.
    if units.iter().all(|&u| u < 0x80) {
        let bytes: Vec<u8> = units.iter().map(|&u| u as u8).collect();
        return String::from_utf8(bytes).unwrap();
    }
    // Leave room for occasional multibyte characters without doubling
    // and copying an almost complete, predominantly ASCII buffer.
    let mut out = String::with_capacity(units.len() + units.len() / 8);
    append_units(&mut out, units);
    out
}

/// Non-Unicode RegExp subjects store UTF-16 units in u32 slots. Consume
/// either representation directly, including spans that split a pair.
pub(crate) fn append_units<T: Copy + Into<u32>>(out: &mut String, units: &[T]) {
    let mut i = 0;
    let mut next_probe = 0;
    while i < units.len() {
        // A failed probe covers this whole block. Decode scalars through
        // its end before trying again, even on densely non-ASCII input.
        if i >= next_probe && units.len() - i >= 16 {
            next_probe = i + 16;
            let chunk: &[T; 16] = units[i..i + 16].try_into().unwrap();
            let wide = chunk.map(Into::<u32>::into);
            if wide.iter().fold(0, |bits, &u| bits | u) < 128 {
                let bytes = wide.map(|u| u as u8);
                out.push_str(std::str::from_utf8(&bytes).unwrap());
                i += 16;
                continue;
            }
        }
        let u: u32 = units[i].into();
        if (0xD800..0xDC00).contains(&u)
            && i + 1 < units.len()
            && (0xDC00..0xE000).contains(&units[i + 1].into())
        {
            let low: u32 = units[i + 1].into();
            let c = 0x10000 + ((u - 0xD800) << 10) + (low - 0xDC00);
            if c < SMUGGLE_BASE {
                out.push(char::from_u32(c).unwrap());
            } else {
                // A real character in the smuggle range is stored as its smuggled pair.
                out.push(smuggle(u as u16));
                out.push(smuggle(low as u16));
            }
            i += 2;
            continue;
        }
        if (0xD800..0xE000).contains(&u) {
            out.push(smuggle(u as u16));
        } else {
            out.push(char::from_u32(u).unwrap());
        }
        i += 1;
    }
}

/// The single-unit string for one code unit.
pub fn unit_str(unit: u16) -> String {
    unit_char(unit).encode_utf8(&mut [0; 4]).to_owned()
}

fn unit_char(unit: u16) -> char {
    if (0xD800..=0xDFFF).contains(&unit) {
        smuggle(unit)
    } else {
        char::from_u32(unit as u32).unwrap()
    }
}

thread_local! {
    /// Immutable one-code-unit ASCII strings are returned constantly by `charAt`, string
    /// indexing, and string iterators. Share their buffers instead of allocating the same 128
    /// values repeatedly.
    static ASCII_UNITS: [crate::lstr::LStr; 128] =
        std::array::from_fn(|unit| unit_str(unit as u16).into());
}

/// The engine string for one UTF-16 code unit, interned for ASCII.
pub fn unit_lstr(unit: u16) -> crate::lstr::LStr {
    if unit < 128 {
        ASCII_UNITS.with(|units| units[unit as usize].clone())
    } else {
        unit_char(unit).into()
    }
}

/// The spec's code-unit-wise string comparison (differs from `str` byte order for strings mixing
/// supplementary-plane characters with U+E000..U+FFFF, and for smuggled surrogates).
pub fn cmp_units(a: &str, b: &str) -> std::cmp::Ordering {
    let mut ia = UnitIter::new(a);
    let mut ib = UnitIter::new(b);
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(&y);
                }
            }
        }
    }
}

/// Iterator over `s`'s UTF-16 code units.
pub struct UnitIter<'a> {
    chars: std::str::Chars<'a>,
    trail: Option<u16>,
}

impl<'a> UnitIter<'a> {
    pub fn new(s: &'a str) -> Self {
        UnitIter {
            chars: s.chars(),
            trail: None,
        }
    }
}

impl Iterator for UnitIter<'_> {
    type Item = u16;
    fn next(&mut self) -> Option<u16> {
        if let Some(t) = self.trail.take() {
            return Some(t);
        }
        let c = self.chars.next()?;
        if let Some(u) = smuggled(c) {
            return Some(u);
        }
        let mut buf = [0u16; 2];
        let enc = c.encode_utf16(&mut buf);
        if enc.len() == 2 {
            self.trail = Some(enc[1]);
        }
        Some(enc[0])
    }
}

/// Byte offsets and stored scalars for lone surrogates. A smuggled high+low pair
/// represents a real character and must be skipped as a unit.
fn lone_surrogates(s: &str) -> impl Iterator<Item = (usize, char)> + '_ {
    let mut chars = s.char_indices().peekable();
    std::iter::from_fn(move || {
        while let Some((at, c)) = chars.next() {
            if smuggled(c).is_none() {
                continue;
            }
            if chars
                .next_if(|&(_, next)| paired_char(c, next).is_some())
                .is_none()
            {
                return Some((at, c));
            }
        }
        None
    })
}

pub fn has_lone_surrogate(s: &str) -> bool {
    lone_surrogates(s).next().is_some()
}

/// Copy intact spans in their stored form, allocating only when a replacement is needed.
pub(crate) fn replace_lone_surrogates(s: &str) -> Option<String> {
    let mut lone = lone_surrogates(s).peekable();
    lone.peek()?;
    let mut out = String::with_capacity(s.len());
    let mut start = 0;
    for (at, c) in lone {
        out.push_str(&s[start..at]);
        out.push(char::REPLACEMENT_CHARACTER);
        start = at + c.len_utf8();
    }
    out.push_str(&s[start..]);
    Some(out)
}

/// The bytes `units` add when appended after the unit `prev` and stored by [`from_units`].
pub fn stored_len_after(mut prev: Option<u16>, units: &[u16]) -> usize {
    let mut len = 0;
    for &unit in units {
        len += match unit {
            0..0x80 => 1,
            0x80..0x800 => 2,
            // A high half is stored in four bytes, and so is the character a low half completes.
            // Characters in the smuggle range (high halves from 0xDBFE) keep both halves.
            0xDC00..0xE000 if matches!(prev, Some(0xD800..0xDBFE)) => 0,
            0xD800..0xE000 => 4,
            _ => 3,
        };
        prev = Some(unit);
    }
    len
}

/// Whether a literal search for `needle` can match only one half of a surrogate pair in `s`. A
/// byte search misses those matches, because a paired character is stored as one scalar. An empty
/// needle also matches between the two halves.
pub fn search_can_split_pair(s: &str, needle: &str) -> bool {
    let splits = match (needle.chars().next(), needle.chars().next_back()) {
        (Some(first), Some(last)) => smuggled_low(first).is_some() || smuggled_high(last).is_some(),
        _ => true,
    };
    // Four-byte scalars, the only ones that need a pair, start at the lead byte 0xF0.
    splits && s.bytes().any(|b| b >= 0xF0)
}

/// The start of every non-overlapping match of `needle` in `text`, left to right. An empty needle
/// matches at every position, including the end.
pub fn unit_matches<'a>(text: &'a [u16], needle: &'a [u16]) -> impl Iterator<Item = usize> + 'a {
    let mut from = 0;
    std::iter::from_fn(move || {
        let at = (from..=text.len().checked_sub(needle.len())?)
            .find(|&at| text[at..].starts_with(needle))?;
        from = at + needle.len().max(1);
        Some(at)
    })
}

/// If `a` and `b` are a smuggled high+low pair, the real character they encode.
pub fn paired_char(a: char, b: char) -> Option<char> {
    let hi = smuggled_high(a)?;
    let lo = smuggled_low(b)?;
    char::from_u32(0x10000 + ((hi as u32 - 0xD800) << 10) + (lo as u32 - 0xDC00))
}

/// Whether `c` is a smuggled HIGH surrogate (U+D800..U+DBFF).
#[inline]
fn smuggled_high(c: char) -> Option<u16> {
    smuggled(c).filter(|u| (0xD800..0xDC00).contains(&(*u as u32)))
}

/// Whether `c` is a smuggled LOW surrogate (U+DC00..U+DFFF).
#[inline]
fn smuggled_low(c: char) -> Option<u16> {
    smuggled(c).filter(|u| (0xDC00..0xE000).contains(&(*u as u32)))
}

/// Format exact i32 operands without allocating an intermediate JS string.
/// The round-trip guard also accepts -0, whose string representation is "0".
pub(crate) fn integer_digits(n: f64, buf: &mut [u8; 11]) -> Option<&str> {
    let integer = n as i32;
    if integer as f64 != n {
        return None;
    }
    let mut magnitude = integer.unsigned_abs();
    let mut pos = buf.len();
    loop {
        pos -= 1;
        buf[pos] = b'0' + (magnitude % 10) as u8;
        magnitude /= 10;
        if magnitude == 0 {
            break;
        }
    }
    if integer < 0 {
        pos -= 1;
        buf[pos] = b'-';
    }
    // Every byte written above is an ASCII digit or a leading minus.
    Some(unsafe { std::str::from_utf8_unchecked(&buf[pos..]) })
}

/// String concatenation with the canonical-form fix-up: a smuggled high surrogate at the end of
/// `a` followed by a smuggled low surrogate at the start of `b` combines into the astral scalar,
/// so `"\uD834" + "\uDF06"` equals the literal `"𝌆"`.
pub fn concat(a: &str, b: &str) -> String {
    if let (Some(last), Some(first)) = (a.chars().next_back(), b.chars().next()) {
        if let (Some(hi), Some(lo)) = (smuggled_high(last), smuggled_low(first)) {
            let cp = 0x10000 + ((hi as u32 - 0xD800) << 10) + (lo as u32 - 0xDC00);
            // Adjacent smuggled high+low IS the canonical form for smuggle-range characters.
            if cp < SMUGGLE_BASE {
                let mut out = String::with_capacity(a.len() + b.len());
                out.push_str(&a[..a.len() - last.len_utf8()]);
                out.push(char::from_u32(cp).unwrap());
                out.push_str(&b[first.len_utf8()..]);
                return out;
            }
        }
    }
    let mut out = String::with_capacity(a.len() + b.len());
    out.push_str(a);
    out.push_str(b);
    out
}

/// Whether joining `a + b` needs the smuggled-surrogate canonicalization fix-up (a smuggled
/// high surrogate ending `a` meeting a smuggled low starting `b` — see [`concat`]). Callers
/// building the result allocation directly must take the slow [`concat`] path when this holds.
#[inline]
pub fn needs_join_fixup(a: &str, b: &str) -> bool {
    // A smuggled low surrogate always begins with this UTF-8 lead byte.
    // Most joins can skip decoding both boundary characters.
    if b.as_bytes().first() != Some(&0xF4) {
        return false;
    }
    match (a.chars().next_back(), b.chars().next()) {
        (Some(last), Some(first)) => smuggled_high(last).is_some() && smuggled_low(first).is_some(),
        _ => false,
    }
}

/// Canonicalize any adjacent smuggled high+low surrogate pairs inside `s` (needed after building
/// a string from independently produced pieces, e.g. `join` or `repeat`).
pub fn canonicalize(s: &str) -> Option<String> {
    // Every smuggled surrogate starts with the UTF-8 lead byte 0xF4.
    if !s.as_bytes().contains(&0xF4) {
        return None;
    }
    let mut prev_high = false;
    for c in s.chars() {
        if prev_high && smuggled_low(c).is_some() {
            // Slow path: rebuild through the unit round-trip.
            return Some(from_units(&units(s)));
        }
        prev_high = smuggled_high(c).is_some();
    }
    None
}

/// The code points of `s`, with lone surrogates as their surrogate values (paired smuggled
/// high+low decode to the real character they canonically encode — see module docs).
pub fn code_points(s: &str) -> Vec<u32> {
    if s.is_ascii() {
        return s.as_bytes().iter().map(|&b| b as u32).collect();
    }
    let units = units(s);
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let u = units[i] as u32;
        if (0xD800..0xDC00).contains(&u)
            && i + 1 < units.len()
            && (0xDC00..0xE000).contains(&(units[i + 1] as u32))
        {
            out.push(0x10000 + ((u - 0xD800) << 10) + (units[i + 1] as u32 - 0xDC00));
            i += 2;
        } else {
            out.push(u);
            i += 1;
        }
    }
    out
}

/// Rebuild a string from code points (surrogate values become lone surrogates).
pub fn from_code_points(cps: &[u32]) -> String {
    let mut units: Vec<u16> = Vec::with_capacity(cps.len());
    for &cp in cps {
        if cp < 0x10000 {
            units.push(cp as u16);
        } else {
            let v = cp - 0x10000;
            units.push(0xD800 + (v >> 10) as u16);
            units.push(0xDC00 + (v & 0x3FF) as u16);
        }
    }
    from_units(&units)
}

#[cfg(test)]
mod tests {
    #[test]
    fn unit_range_bytes_maps_code_unit_boundaries_to_utf8_offsets() {
        use super::unit_range_bytes as r;
        let ascii = "x".repeat(150);
        assert_eq!(r(&ascii, 3, 140), Some((3, 140)));
        assert_eq!(r(&ascii, 150, 150), Some((150, 150)));
        assert_eq!(r(&ascii, 0, 151), None);
        // é is 2 bytes and 1 unit; 😀 is 4 bytes and 2 units.
        let mixed = format!("{}é{}😀z", "a".repeat(70), "b".repeat(64));
        assert_eq!(r(&mixed, 70, 71), Some((70, 72)));
        assert_eq!(r(&mixed, 71, 135), Some((72, 136)));
        assert_eq!(r(&mixed, 135, 137), Some((136, 140)));
        assert_eq!(r(&mixed, 137, 138), Some((140, 141)));
        // A boundary inside the surrogate pair falls back to code units.
        assert_eq!(r(&mixed, 136, 138), None);
        assert_eq!(r(&mixed, 0, 136), None);
        // A smuggled lone surrogate is one unit; slicing between a smuggled high and low is allowed.
        let lone = format!("q{}{}r", super::smuggle(0xd83d), super::smuggle(0xde00));
        assert_eq!(r(&lone, 1, 2), Some((1, 5)));
        assert_eq!(r(&lone, 2, 4), Some((5, 10)));
    }

    #[test]
    fn join_fixup_only_combines_adjacent_high_and_low_surrogates() {
        let high = super::unit_str(0xd83d);
        let low = super::unit_str(0xde80);
        assert!(super::needs_join_fixup(&high, &low));
        assert_eq!(super::concat(&high, &low), "🚀");
        for right in ["", "ascii", "🚀", "\u{100000}", &high] {
            assert!(!super::needs_join_fixup(&high, right));
        }
        assert!(!super::needs_join_fixup(&low, &low));
    }

    #[test]
    fn mixed_unit_blocks_preserve_surrogate_boundaries() {
        for prefix in 0..=32 {
            let mut units = vec![b'x' as u16; prefix];
            units.extend([0xd801, 0x61, 0xde80, 0xd83d, 0xde80, 0x20ac, 0xdbff, 0xdfff]);
            units.extend([0x7f; 33]);
            let text = super::from_units(&units);
            assert_eq!(super::units(&text), units);
            let wide = super::wide_units::<u32>(&text);
            assert!(wide
                .iter()
                .copied()
                .eq(units.iter().copied().map(u32::from)));
            let mut joined = String::new();
            super::append_units(&mut joined, &wide);
            assert_eq!(joined, text);
        }
    }

    #[test]
    fn single_unit_strings_preserve_every_utf16_code_unit() {
        for unit in 0..=u16::MAX {
            let expected = super::from_units(&[unit]);
            let owned = super::unit_str(unit);
            let shared = super::unit_lstr(unit);
            assert_eq!(owned, expected, "unit {unit:04x}");
            assert_eq!(shared.as_str(), expected, "unit {unit:04x}");
            assert_eq!(super::units(&shared), [unit], "unit {unit:04x}");
            assert_eq!(super::unit_len(&shared), 1, "unit {unit:04x}");
        }
    }
}
