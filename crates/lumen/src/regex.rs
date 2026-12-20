//! A from-scratch regular-expression engine (no dependencies).
//!
//! Pipeline: [`parse`] turns a pattern string into a [`Node`] AST, `compile` lowers it to a flat
//! [`Inst`] program, and [`Regex::exec_at`] runs a recursive backtracking matcher over it. Supports
//! the commonly-used syntax: literals, `.`, character classes (`[...]`, `\d\w\s` and negations),
//! anchors (`^ $ \b \B`), quantifiers (`* + ? {n} {n,} {n,m}`, greedy + lazy), groups (capturing,
//! `(?:)`), alternation, backreferences, and lookahead (`(?= )` / `(?! )`), with the `g i m s y`
//! flags. Backtracking is bounded by a step budget so pathological patterns can report exhaustion.

use std::rc::Rc;

const MAX_REPEAT: usize = 1000;
const STEP_LIMIT: u64 = 20_000_000;

/// Execution stopped before the matcher could prove either answer.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Exhausted;
pub(crate) type Search<T> = Result<Option<T>, Exhausted>;
const INLINE_CAPTURES: usize = 4;

#[derive(Clone)]
pub(crate) enum Captures {
    Inline {
        len: u8,
        spans: [Option<(usize, usize)>; INLINE_CAPTURES],
    },
    Heap(Rc<[Option<(usize, usize)>]>),
}

impl Captures {
    fn from_slots(slots: &[Option<usize>], groups: usize) -> Self {
        let len = groups + 1;
        if len <= INLINE_CAPTURES {
            let mut inline = [None; INLINE_CAPTURES];
            for (group, span) in inline[..len].iter_mut().enumerate() {
                *span = match (slots[2 * group], slots[2 * group + 1]) {
                    (Some(a), Some(b)) => Some((a.min(b), a.max(b))),
                    _ => None,
                };
            }
            Captures::Inline {
                len: len as u8,
                spans: inline,
            }
        } else {
            let mut spans = Vec::with_capacity(len);
            for group in 0..len {
                spans.push(match (slots[2 * group], slots[2 * group + 1]) {
                    (Some(a), Some(b)) => Some((a.min(b), a.max(b))),
                    _ => None,
                });
            }
            Captures::Heap(spans.into())
        }
    }

    fn one(span: (usize, usize)) -> Self {
        let mut spans = [None; INLINE_CAPTURES];
        spans[0] = Some(span);
        Captures::Inline { len: 1, spans }
    }
}

impl std::ops::Deref for Captures {
    type Target = [Option<(usize, usize)>];
    fn deref(&self) -> &Self::Target {
        match self {
            Captures::Inline { len, spans } => &spans[..*len as usize],
            Captures::Heap(spans) => spans,
        }
    }
}

impl AsRef<[Option<(usize, usize)>]> for Captures {
    fn as_ref(&self) -> &[Option<(usize, usize)>] {
        self
    }
}

struct AsciiLiteral {
    ignore_case: bool,
    bytes: Box<[u8]>,
    start: bool,
    end: bool,
}

/// A compiled regular expression.
pub struct Regex {
    identity: Rc<()>,
    prog: Vec<Inst>,
    nmarks: usize,
    /// Start-position prescan derived from the program (see [`first_filter`]): lets the scan
    /// skip positions that cannot begin a match instead of running the backtracker at each.
    first: FirstFilter,
    /// Exact leading ASCII byte, when the first-set proof has only one case-sensitive literal.
    /// The byte input scans for this byte in blocks before entering the backtracker.
    first_byte: Option<u8>,
    /// Required ASCII bytes after the first byte, before any branch or modifier.
    prefix_tail: Box<[u8]>,
    /// Capture-free ASCII literal program, used only on ASCII subjects. Searching it directly is equivalent
    /// to executing the literal and any non-multiline boundary assertions in the VM.
    literal_ascii: Option<AsciiLiteral>,
    /// [`FirstFilter::Atoms`] baked into a byte-indexed table (elements < 256): the scan loop
    /// becomes one load per position.
    first_lut: Option<Box<[bool; 256]>>,
    pub unicode: bool,
    pub ngroups: usize,
    pub source: String,
    pub flags: String,
    pub global: bool,
    pub ignore_case: bool,
    pub multiline: bool,
    pub dotall: bool,
    pub sticky: bool,
    /// `(?<name>…)` group names paired with their capture index.
    pub names: Vec<(String, usize)>,
}

#[derive(Clone)]
enum Inst {
    Char(u32),
    Any,
    Class(Rc<CharClass>),
    Save(usize),
    Split(usize, usize),
    Jmp(usize),
    Match,
    AssertStart,
    AssertEnd,
    WordBoundary(bool),
    Backref(usize),
    /// `\k<name>` where the name is shared by several groups: matches via whichever captured.
    BackrefAlt(Rc<Vec<usize>>),
    /// Reset capture slots for groups `lo..=hi` at the start of a quantifier iteration.
    ClearCaps(usize, usize),
    Look {
        negate: bool,
        prog: Rc<Vec<Inst>>,
    },
    /// `(?<=…)` / `(?<!…)`: the body must match text ending at the current position.
    LookBehind {
        negate: bool,
        prog: Rc<Vec<Inst>>,
    },
    /// A repeated single-character matcher (`a*`, `\w+`, `.{2,5}`, `\p{L}+`). Consumed iteratively so
    /// a long run doesn't recurse once per character (which overflows the backtracking depth limit).
    Many {
        rep: Rep,
        min: usize,
        max: Option<usize>,
        greedy: bool,
    },
    /// `(?ims-ims:…)` inline modifiers: push a new `(icase, multiline, dotall)` flag set for the
    /// group body (`Some` = add/remove, `None` = inherit), then `PopFlags` restores it.
    PushFlags(Option<bool>, Option<bool>, Option<bool>),
    PopFlags,
    /// RepeatMatcher's empty-iteration rule: `SetMark` records the position entering an optional
    /// quantifier iteration; `CheckProgress` FAILS (forcing backtracking into the body or out of
    /// the loop) when the iteration consumed nothing.
    SetMark(usize),
    CheckProgress(usize),
}

/// A single-codepoint matcher, for the `Inst::Many` fast path.
#[derive(Clone)]
enum Rep {
    Char(u32),
    Any,
    Class(Rc<CharClass>),
}

/// What the compiled program says about how a match can begin.
enum FirstFilter {
    /// No usable information — the scan tries every position.
    None,
    /// Every path first asserts `^` in non-multiline mode: a match can only begin at position 0,
    /// so one attempt decides the whole scan.
    Anchored,
    /// Every path begins by consuming one element matching one of these atoms; positions whose
    /// element matches none can be skipped without entering the backtracker. The predicate is a
    /// superset of what the matcher accepts, so a pass is never wrong — only a reject is binding.
    Atoms(Vec<Rep>),
}

/// Compute the [`FirstFilter`] by ε-walking the program from its entry: through saves, jumps,
/// splits, capture clears and marks. A successful assertion consumes no input, so the
/// following atom is still required at the same position. The matcher checks the assertion
/// and any captures at each candidate. Backreferences, inline flags and paths reaching
/// Match without consuming input disable the filter.
fn first_filter(prog: &[Inst], multiline: bool) -> FirstFilter {
    let mut atoms: Vec<Rep> = Vec::new();
    let mut asserts = 0usize;
    let mut stack = vec![0usize];
    let mut seen = vec![false; prog.len()];
    while let Some(pc) = stack.pop() {
        if seen[pc] {
            continue;
        }
        seen[pc] = true;
        match &prog[pc] {
            Inst::Save(_)
            | Inst::ClearCaps(..)
            | Inst::SetMark(_)
            | Inst::WordBoundary(_)
            | Inst::Look { .. }
            | Inst::LookBehind { .. }
            | Inst::AssertEnd => stack.push(pc + 1),
            Inst::Jmp(t) => stack.push(*t),
            Inst::Split(a, b) => {
                stack.push(*a);
                stack.push(*b);
            }
            Inst::Char(c) => atoms.push(Rep::Char(*c)),
            Inst::Any => atoms.push(Rep::Any),
            Inst::Class(cc) => atoms.push(Rep::Class(cc.clone())),
            Inst::Many { rep, min, .. } => {
                atoms.push(rep.clone());
                if *min == 0 {
                    stack.push(pc + 1); // may consume nothing — the next inst also "begins" a path
                }
            }
            Inst::AssertStart => asserts += 1,
            _ => return FirstFilter::None,
        }
    }
    if asserts > 0 {
        if atoms.is_empty() && !multiline {
            FirstFilter::Anchored
        } else {
            FirstFilter::None
        }
    } else if !atoms.is_empty() {
        FirstFilter::Atoms(atoms)
    } else {
        FirstFilter::None
    }
}

#[derive(Default, Clone)]
struct CharClass {
    // Filled when lowering to matcher instructions. One bit per ASCII character.
    ascii: [u64; 2],
    negate: bool,
    ranges: Vec<(u32, u32)>,
    /// Builtin sub-classes by letter: 'd','w','s' (and uppercase negated forms expanded inline).
    builtins: Vec<char>,
    /// Unicode property escapes `\p{…}` / `\P{…}`: `(negated, sorted codepoint ranges)`.
    props: Vec<(bool, &'static [(u32, u32)])>,
}

impl CharClass {
    // Ranges are inclusive. Construct the bitmap in O(number of class atoms)
    // without enumerating large Unicode ranges or testing every ASCII value.
    fn ascii_mask(&self) -> [u64; 2] {
        const fn range(lo: u32, hi: u32) -> u128 {
            (u128::MAX << lo) & (u128::MAX >> (127 - hi))
        }
        const DIGIT: u128 = range(b'0' as u32, b'9' as u32);
        const WORD: u128 =
            DIGIT | range(b'A' as u32, b'Z' as u32) | (1 << b'_') | range(b'a' as u32, b'z' as u32);
        const SPACE: u128 = range(9, 13) | (1 << b' ');
        let mut bits = 0;
        for &(lo, hi) in &self.ranges {
            if lo < 128 {
                bits |= range(lo, hi.min(127));
            }
        }
        for b in &self.builtins {
            bits |= match b {
                'd' => DIGIT,
                'D' => !DIGIT,
                'w' => WORD,
                'W' => !WORD,
                's' => SPACE,
                'S' => !SPACE,
                _ => unreachable!(),
            };
        }
        if self.negate {
            bits = !bits;
        }
        [bits as u64, (bits >> 64) as u64]
    }

    #[inline]
    fn matches(&self, u: u32, icase: bool, unicode: bool) -> bool {
        // Scoped modifiers can switch case folding on and off at run time.
        if u < 128 && !icase && self.props.is_empty() {
            return self.ascii[(u >> 6) as usize] & (1 << (u & 63)) != 0;
        }
        self.matches_slow(u, icase, unicode)
    }

    fn matches_slow(&self, u: u32, icase: bool, unicode: bool) -> bool {
        let mut hit = self.matches_raw2(u, icase, unicode);
        let c = char::from_u32(u);
        if !hit && icase {
            if let Some(c) = c {
                if unicode {
                    // Try every member of the character's case-fold orbit.
                    for alt in fold_orbit(u) {
                        if alt != u && self.matches_raw2(alt, icase, unicode) {
                            hit = true;
                            break;
                        }
                    }
                } else {
                    // Legacy Canonicalize: compare via simple uppercase, never folding a
                    // non-ASCII character onto an ASCII one.
                    let cu = canonicalize_legacy(c);
                    if cu != c && self.matches_raw2(cu as u32, icase, unicode) {
                        hit = true;
                    }
                    // A member whose canonical form equals cu also matches (/[k]/i vs 'K').
                    if !hit {
                        for alt in c.to_lowercase().chain(c.to_uppercase()) {
                            if alt != c
                                && canonicalize_legacy(alt) == cu
                                && self.matches_raw2(alt as u32, icase, unicode)
                            {
                                hit = true;
                                break;
                            }
                        }
                    }
                }
            }
        }
        hit ^ self.negate
    }
    fn matches_raw2(&self, u: u32, icase: bool, unicode: bool) -> bool {
        // Class membership is decided in true code-point space: smuggled surrogate atoms in the
        // class's own ranges decode to their surrogate values.
        for &(lo, hi) in &self.ranges {
            if u >= lo && u <= hi {
                return true;
            }
        }
        for &b in &self.builtins {
            if builtin_matches_ic(b, u, icase, unicode) {
                return true;
            }
        }
        for &(neg, ranges) in &self.props {
            // Ranges are sorted and disjoint: binary-search for the one that could contain `u`.
            let in_range = ranges
                .binary_search_by(|&(lo, hi)| {
                    if u < lo {
                        std::cmp::Ordering::Greater
                    } else if u > hi {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .is_ok();
            if in_range ^ neg {
                return true;
            }
        }
        false
    }
}

fn builtin_matches_ic(b: char, u: u32, icase: bool, unicode: bool) -> bool {
    let c = char::from_u32(u);
    match b {
        'd' => c.map(|c| c.is_ascii_digit()).unwrap_or(false),
        'D' => !c.map(|c| c.is_ascii_digit()).unwrap_or(false),
        'w' => is_word_ic(u, icase, unicode),
        'W' => !is_word_ic(u, icase, unicode),
        's' => c.map(js_whitespace).unwrap_or(false),
        'S' => !c.map(js_whitespace).unwrap_or(false),
        _ => false,
    }
}

/// A JS LineTerminator code point.
fn is_line_terminator_u32(c: u32) -> bool {
    matches!(c, 0x0A | 0x0D | 0x2028 | 0x2029)
}

fn is_word(c: u32) -> bool {
    char::from_u32(c)
        .map(|c| c.is_ascii_alphanumeric() || c == '_')
        .unwrap_or(false)
}

/// GetWordCharacters: under unicode case-insensitive matching, characters whose case fold lands
/// in [A-Za-z0-9_] (ſ, K) are word characters too.
fn is_word_ic(c: u32, icase: bool, unicode: bool) -> bool {
    if is_word(c) {
        return true;
    }
    if !(icase && unicode) {
        return false;
    }
    fold_orbit(c).any(is_word)
}

/// The canonical full case-folding representative of a code point (identity outside any orbit).
fn fold_canon(u: u32) -> u32 {
    match crate::regex_fold::FOLD_CANON.binary_search_by_key(&u, |&(m, _)| m) {
        Ok(k) => crate::regex_fold::FOLD_CANON[k].1,
        Err(_) => u,
    }
}

/// Every member of `u`'s case-fold orbit (just `u` when it has none).
fn fold_orbit(u: u32) -> impl Iterator<Item = u32> {
    let canon = fold_canon(u);
    let t = crate::regex_fold::FOLD_ORBITS;
    let lo = t.partition_point(|&(c, _)| c < canon);
    let hi = t.partition_point(|&(c, _)| c <= canon);
    let mut own = if lo == hi { Some(u) } else { None };
    t[lo..hi]
        .iter()
        .map(|&(_, m)| m)
        .chain(std::iter::from_fn(move || own.take()))
}

/// The JS WhiteSpace + LineTerminator set: includes U+FEFF and NBSP, but NOT U+0085 (NEL) or
/// other control characters Rust's `is_whitespace` accepts.
fn js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

fn uprop_has(name: &str, c: char) -> bool {
    let u = c as u32;
    crate::unicode_props::lookup(name, None).is_some_and(|r| {
        r.binary_search_by(|&(lo, hi)| {
            if u < lo {
                std::cmp::Ordering::Greater
            } else if u > hi {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
    })
}
/// IdentifierStart for a RegExp capture-group name (ID_Start ∪ {$, _}).
/// The legacy (non-Unicode) Canonicalize: the simple uppercase mapping, except that a non-ASCII
/// character never canonicalizes onto an ASCII one (so /\u212a/i does not match 'K' without /u).
fn canonicalize_legacy(c: char) -> char {
    let mut up = c.to_uppercase();
    let (first, rest) = (up.next(), up.next());
    match (first, rest) {
        (Some(u), None) => {
            if (c as u32) >= 128 && (u as u32) < 128 {
                c
            } else {
                u
            }
        }
        _ => c,
    }
}

/// A regular-expression SyntaxCharacter (the only chars an identity escape may name in /u mode).
fn is_regex_syntax_char(c: char) -> bool {
    matches!(
        c,
        '^' | '$' | '\\' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|'
    )
}

fn regex_ident_start(c: char) -> bool {
    if c.is_ascii() {
        return c == '$' || c == '_' || c.is_ascii_alphabetic();
    }
    uprop_has("ID_Start", c)
}
/// IdentifierPart for a capture-group name (ID_Continue ∪ {$, _, ZWNJ, ZWJ}).
fn regex_ident_part(c: char) -> bool {
    if c.is_ascii() {
        return c == '$' || c == '_' || c.is_ascii_alphanumeric();
    }
    c == '\u{200C}' || c == '\u{200D}' || uprop_has("ID_Continue", c)
}

// ---------------------------------------------------------------------------------------------
// AST
// ---------------------------------------------------------------------------------------------

#[derive(Clone)]
enum Node {
    Empty,
    Char(u32),
    Any,
    Class(CharClass),
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Group(Option<usize>, Box<Node>),
    Repeat(Box<Node>, usize, Option<usize>, bool),
    Start,
    End,
    WordB(bool),
    Backref(usize),
    /// `\k<name>` — resolved to a group index after the whole pattern is parsed.
    NamedBackref(String),
    /// `\k<name>` naming several duplicate groups — matches via whichever of them captured.
    BackrefAlt(Vec<usize>),
    Look(bool, Box<Node>),
    /// `(?<=…)` / `(?<!…)` lookbehind: assert the body matches text *ending* at the current position.
    LookBehind(bool, Box<Node>),
    /// `(?ims-ims:…)` inline-modifier group: `(add, remove)` flag deltas over `(i, m, s)`.
    Modifier {
        add: (bool, bool, bool),
        remove: (bool, bool, bool),
        inner: Box<Node>,
    },
}

struct Parser {
    nesting: usize,
    stack_base: usize,
    chars: Vec<char>,
    /// Total capturing groups in the whole pattern (prescanned): Annex B decides decimal escapes
    /// (backreference vs legacy octal) against this count.
    total_groups: usize,
    pos: usize,
    ngroups: usize,
    names: Vec<(String, usize)>,
    /// `u` or `v` flag: enables Unicode mode (notably `\p{…}` property escapes).
    unicode: bool,
    /// Whether `\k` is a named back-reference here: true in Unicode mode, or when the pattern
    /// contains a named group (`(?<name>…)`). Otherwise `\k` is the literal character `k` (Annex B).
    /// The `v` flag: classes are ClassSetExpressions (nested classes, `&&`, `--`, `\q{}`).
    unicode_sets: bool,
    /// The active i flag, including inline modifiers, for v-mode set arithmetic.
    ignore_case: bool,
    named_mode: bool,
    /// `\k<name>` references collected during parsing, validated against `names` afterwards.
    name_refs: Vec<String>,
}

/// The element sequence regular expressions operate over. In unicode (`u`/`v`) mode an element
/// is a code point; otherwise it is a UTF-16 code unit. Surrogate units/code points are carried
/// as their jstr-smuggled plane-16 scalars so every element is a valid `char` — an astral
/// character in a non-unicode pattern or subject is therefore TWO elements (its two halves).
pub fn pattern_elements(unicode: bool, s: &str) -> Vec<char> {
    if unicode {
        crate::jstr::code_points(s)
            .into_iter()
            .map(elem_of_cp)
            .collect()
    } else {
        crate::jstr::units(s)
            .into_iter()
            .map(|u| {
                if (0xD800..0xE000).contains(&(u as u32)) {
                    crate::jstr::smuggle(u)
                } else {
                    char::from_u32(u as u32).unwrap()
                }
            })
            .collect()
    }
}

/// The true code-point value of a pattern/subject element (smuggled surrogates decode).
fn cp_of_elem(c: char) -> u32 {
    match crate::jstr::smuggled(c) {
        Some(u) => u as u32,
        None => c as u32,
    }
}

fn elem_of_cp(cp: u32) -> char {
    if (0xD800..0xE000).contains(&cp) {
        crate::jstr::smuggle(cp as u16)
    } else {
        char::from_u32(cp).unwrap()
    }
}

/// A subject string prepared for matching: its elements plus each element's unit offset.
/// `unit_of` is `None` when element index == unit offset (always true in non-unicode mode, and in
/// unicode mode for BMP-only subjects); otherwise `unit_of.len() == elems.len() + 1` with the last
/// entry the total unit length. JS-visible indices (lastIndex, match.index) are unit offsets.
pub struct ReText {
    // Cache the first search and its immediate continuation per immutable subject. A weak
    // token prevents address reuse without retaining the compiled program.
    // Only immutable data is cached. lastIndex, legacy statics and any observable
    // method lookups remain the responsibility of the caller on each use.
    first_match: std::cell::RefCell<Option<FirstMatch>>,
    /// Wide elements — EMPTY for an ASCII subject, which matches over `ascii_src`'s bytes
    /// directly (see `Regex::exec_text`) with no per-element materialization at all.
    pub elems: Vec<u32>,
    pub unit_of: Option<Vec<usize>>,
    /// Element count (== `ascii_src` byte length for ASCII, else `elems.len()`).
    n_elems: usize,
    unicode: bool,
    /// The source string when it is pure ASCII (element index == byte index): matching runs
    /// over its bytes and `slice` copies straight out of it.
    ascii_src: Option<crate::lstr::LStr>,
    wide_src: Option<ShortUtf16>,
}

// Outside the non-ASCII region the byte offset is either the unit
// offset or that offset plus a constant. Keep just those two runs inline.
// Interior boundaries, including surrogate halves, use the unit encoder.
struct ShortUtf16 {
    src: crate::lstr::LStr,
    prefix: u8,
    suffix_start: u8,
    extra: u8,
}

impl ShortUtf16 {
    fn slice(&self, a: usize, b: usize) -> Option<&str> {
        let byte = |unit: usize| {
            if unit <= self.prefix as usize {
                Some(unit)
            } else if unit >= self.suffix_start as usize {
                Some(unit + self.extra as usize)
            } else {
                None
            }
        };
        Some(&self.src[byte(a)?..byte(b)?])
    }
}

struct FirstMatch {
    // Present only for a successful full exec with subgroups. A missing
    // span represents a cached failure even when no groups were requested.
    groups: Option<Box<Captures>>,
    replacement: Option<(crate::lstr::LStr, crate::lstr::LStr)>,
    continuation: Option<Option<(usize, usize)>>,
    program: std::rc::Weak<()>,
    span: Option<(usize, usize)>,
}

impl ReText {
    /// Prepare `s` for matching, keeping the caller's `Rc` for zero-copy ASCII slicing.
    pub fn new_rc(unicode: bool, s: &crate::lstr::LStr) -> ReText {
        // Engine strings maintain an exact one-way ASCII hint in their allocation header.
        // RegExp workloads commonly stream many distinct ASCII subjects through the tiny
        // identity cache; consulting the hint avoids rescanning every subject just to select
        // the byte matcher.
        if s.ascii_hint() {
            return ReText {
                first_match: Default::default(),
                wide_src: None,
                elems: Vec::new(),
                unit_of: None,
                n_elems: s.len(),
                unicode,
                ascii_src: Some(s.clone()),
            };
        }
        // Keep the engine string itself: `LStr::clone` is one refcount bump and its immutable
        // bytes can be matched and sliced directly.
        Self::build(unicode, s, Some(s.clone()))
    }

    fn build(unicode: bool, s: &str, src: Option<crate::lstr::LStr>) -> ReText {
        // ASCII: elements are the bytes, and element index == unit offset in both modes.
        if s.is_ascii() {
            return ReText {
                first_match: Default::default(),
                wide_src: None,
                elems: Vec::new(),
                unit_of: None,
                n_elems: s.len(),
                unicode,
                ascii_src: Some(src.unwrap_or_else(|| crate::lstr::LStr::from(s))),
            };
        }
        if unicode {
            let cps = crate::jstr::code_points(s);
            if cps.iter().all(|&cp| cp < 0x10000) {
                // BMP-only: one unit per element.
                return ReText {
                    first_match: Default::default(),
                    wide_src: None,
                    n_elems: cps.len(),
                    elems: cps,
                    unit_of: None,
                    unicode,
                    ascii_src: None,
                };
            }
            let mut unit_of = Vec::with_capacity(cps.len() + 1);
            let mut u = 0usize;
            for &cp in &cps {
                unit_of.push(u);
                u += if cp >= 0x10000 { 2 } else { 1 };
            }
            unit_of.push(u);
            ReText {
                first_match: Default::default(),
                wide_src: None,
                n_elems: cps.len(),
                elems: cps,
                unit_of: Some(unit_of),
                unicode,
                ascii_src: None,
            }
        } else {
            // Smuggled surrogate pairs can require canonicalization, so
            // leave strings containing their lead byte on the general path.
            if s.len() <= 64 && !s.as_bytes().contains(&0xf4) {
                let mut elems = Vec::with_capacity(s.len());
                let mut prefix = None;
                let mut suffix_start = 0;
                for c in s.chars() {
                    if c.is_ascii() {
                        elems.push(c as u32);
                    } else {
                        prefix.get_or_insert(elems.len() as u8);
                        elems.extend(c.encode_utf16(&mut [0; 2]).iter().map(|&u| u as u32));
                        suffix_start = elems.len() as u8;
                    }
                }
                let extra = (s.len() - elems.len()) as u8;
                return ReText {
                    first_match: Default::default(),
                    n_elems: elems.len(),
                    elems,
                    unit_of: None,
                    unicode,
                    ascii_src: None,
                    wide_src: Some(ShortUtf16 {
                        src: src.unwrap_or_else(|| s.into()),
                        prefix: prefix.expect("non-ASCII input"),
                        suffix_start,
                        extra,
                    }),
                };
            }
            let elems = crate::jstr::wide_units(s);
            ReText {
                first_match: Default::default(),
                wide_src: None,
                n_elems: elems.len(),
                elems,
                unit_of: None,
                unicode,
                ascii_src: None,
            }
        }
    }

    /// The element index containing unit offset `u` (== len when `u` is at/past the end).
    pub fn elem_at_unit(&self, u: usize) -> usize {
        match &self.unit_of {
            None => u.min(self.n_elems),
            Some(unit_of) => match unit_of.binary_search(&u) {
                Ok(k) => k.min(self.n_elems),
                Err(k) => k - 1,
            },
        }
    }

    /// The unit offset of element `e`.
    pub fn unit_index(&self, e: usize) -> usize {
        match &self.unit_of {
            None => e.min(self.n_elems),
            Some(unit_of) => unit_of[e.min(self.n_elems)],
        }
    }

    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.n_elems
    }

    pub(crate) fn capture_string(&self, a: usize, b: usize) -> crate::lstr::LStr {
        match &self.ascii_src {
            Some(src) => crate::lstr::LStr::from(&src[a..b]),
            None => self.slice(a, b).into(),
        }
    }

    /// The canonical string for elements `a..b` (surrogate halves recombine).
    pub fn slice(&self, a: usize, b: usize) -> String {
        // ASCII subject: element index == byte index — copy straight from the source.
        if let Some(src) = &self.ascii_src {
            return src[a..b].to_string();
        }
        if let Some(piece) = self.wide_src.as_ref().and_then(|src| src.slice(a, b)) {
            return piece.to_owned();
        }
        let elems = &self.elems[a..b];
        // ASCII fast path: elements are the bytes.
        if elems.iter().all(|&e| e < 0x80) {
            let bytes: Vec<u8> = elems.iter().map(|&e| e as u8).collect();
            return String::from_utf8(bytes).unwrap();
        }
        if self.unicode {
            crate::jstr::from_code_points(elems)
        } else {
            let mut out = String::with_capacity(elems.len() + 4);
            crate::jstr::append_units(&mut out, elems);
            out
        }
    }

    /// Copy ASCII and UTF-16 spans directly into an existing output.
    pub(crate) fn append_slice(&self, out: &mut String, a: usize, b: usize) {
        if let Some(src) = &self.ascii_src {
            out.push_str(&src[a..b]);
        } else if let Some(piece) = self.wide_src.as_ref().and_then(|src| src.slice(a, b)) {
            out.push_str(piece);
        } else if self.unicode {
            out.push_str(&self.slice(a, b));
        } else {
            crate::jstr::append_units(out, &self.elems[a..b]);
        }
    }
}

/// Count the capturing groups in a pattern (escapes and classes skipped): `(` not followed by
/// `?`, plus named groups `(?<name>`.
fn count_capture_groups(chars: &[char]) -> usize {
    let mut n = 0;
    let mut i = 0;
    let mut in_class = false;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 1,
            '[' if !in_class => in_class = true,
            ']' if in_class => in_class = false,
            '(' if !in_class => {
                let plain = chars.get(i + 1) != Some(&'?');
                let named = chars.get(i + 2) == Some(&'<')
                    && !matches!(chars.get(i + 3), Some('=') | Some('!'));
                if plain || named {
                    n += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    n
}

/// Whether `pattern` contains a named capture group `(?<name>…)` (not a lookbehind `(?<=`/`(?<!`).
fn has_named_group(pattern: &str) -> bool {
    let b: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    while i + 2 < b.len() {
        if b[i] == '(' && b[i + 1] == '?' && b[i + 2] == '<' {
            let after = b.get(i + 3).copied();
            if after != Some('=') && after != Some('!') {
                return true;
            }
        }
        i += 1;
    }
    false
}

struct CompiledPattern {
    prog: Vec<Inst>,
    nmarks: usize,
    ngroups: usize,
    names: Vec<(String, usize)>,
    unicode: bool,
}

impl Regex {
    /// Check a literal's early errors without constructing the runtime search tables.
    /// Lowering is still required: it also checks the engine's repetition limits.
    pub(crate) fn validate(pattern: &str, flags: &str) -> Result<(), String> {
        Self::compile_pattern(pattern, flags).map(|_| ())
    }

    fn compile_pattern(pattern: &str, flags: &str) -> Result<CompiledPattern, String> {
        let mut seen = String::new();
        for f in flags.chars() {
            if !"dgimsuvy".contains(f) {
                return Err(format!("invalid regular expression flag {f}"));
            }
            if seen.contains(f) {
                return Err(format!("duplicate regular expression flag {f}"));
            }
            seen.push(f);
        }
        if flags.contains('u') && flags.contains('v') {
            return Err("the u and v regular expression flags are mutually exclusive".into());
        }
        let unicode = flags.contains('u') || flags.contains('v');
        let unicode_sets = flags.contains('v');
        let named_mode = unicode || has_named_group(pattern);
        let elems = pattern_elements(unicode, pattern);
        let total_groups = count_capture_groups(&elems);
        let mut p = Parser {
            nesting: 0,
            stack_base: stack_position(),
            chars: elems,
            pos: 0,
            total_groups,
            ngroups: 0,
            names: Vec::new(),
            unicode,
            unicode_sets,
            ignore_case: flags.contains('i'),
            named_mode,
            name_refs: Vec::new(),
        };
        let mut ast = p.parse_alt()?;
        if p.pos != p.chars.len() {
            return Err("unexpected character in pattern".into());
        }
        // Resolve `\k<name>` references now that every group name is known.
        for name in &p.name_refs {
            if !p.names.iter().any(|(n, _)| n == name) {
                return Err(format!("invalid named back reference <{name}>"));
            }
        }
        // Duplicate group names are allowed only across distinct alternation branches.
        validate_group_names(&ast, &p.names)?;
        // In Unicode mode a decimal escape must name an existing capture group.
        if unicode {
            let mut max_ref = 0usize;
            max_backref(&ast, &mut max_ref);
            if max_ref > p.ngroups {
                return Err(format!(
                    "back reference \\{max_ref} exceeds the number of capture groups"
                ));
            }
        }
        resolve_named_backrefs(&mut ast, &p.names);
        // Wrap the whole match in group-0 saves.
        let mut prog = vec![Inst::Save(0)];
        let mut lowering = Lowering::default();
        compile(&ast, &mut prog, &mut lowering)?;
        let nmarks = lowering.marks;
        prog.push(Inst::Save(1));
        prog.push(Inst::Match);
        Ok(CompiledPattern {
            prog,
            nmarks,
            ngroups: p.ngroups,
            names: p.names,
            unicode,
        })
    }

    pub fn new(pattern: &str, flags: &str) -> Result<Regex, String> {
        let CompiledPattern {
            prog,
            nmarks,
            ngroups,
            names,
            unicode,
        } = Self::compile_pattern(pattern, flags)?;
        // The `flags` accessor returns flags in canonical order.
        let canonical: String = "dgimsuvy".chars().filter(|c| flags.contains(*c)).collect();
        let first = first_filter(&prog, flags.contains('m'));
        let first_byte = if !flags.contains('i') {
            match &first {
                FirstFilter::Atoms(atoms) if atoms.len() == 1 => match &atoms[0] {
                    Rep::Char(c) if *c < 0x80 => Some(*c as u8),
                    _ => None,
                },
                _ => None,
            }
        } else {
            None
        };
        let literal_ascii = if ngroups == 0 {
            let mut start = false;
            let mut end = false;
            let chars = if prog.len() >= 4
                && matches!(prog.first(), Some(Inst::Save(0)))
                && matches!(prog.get(prog.len() - 2), Some(Inst::Save(1)))
                && matches!(prog.last(), Some(Inst::Match))
            {
                let mut body = &prog[1..prog.len() - 2];
                if !flags.contains('m') {
                    if let [Inst::AssertStart, tail @ ..] = body {
                        start = true;
                        body = tail;
                    }
                    if let [head @ .., Inst::AssertEnd] = body {
                        end = true;
                        body = head;
                    }
                }
                body.iter()
                    .map(|inst| match inst {
                        Inst::Char(c) if *c < 0x80 => Some(*c as u8),
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>()
            } else {
                None
            }
            .filter(|literal| !literal.is_empty());
            chars.map(|v| AsciiLiteral {
                ignore_case: flags.contains('i'),
                bytes: v.into_boxed_slice(),
                start,
                end,
            })
        } else {
            None
        };
        // A straight-line literal prefix can reject candidates before setting up
        // captures or checking assertions. Stop at all control flow and flag changes.
        let mut prefix = Vec::new();
        if first_byte.is_some() && literal_ascii.is_none() {
            for inst in &prog {
                match inst {
                    Inst::Save(_) | Inst::WordBoundary(_) => continue,
                    Inst::Char(c) if *c < 128 => prefix.push(*c as u8),
                    _ => break,
                }
            }
        }
        let mut re = Regex {
            identity: Rc::new(()),
            unicode,
            nmarks,
            first,
            first_byte,
            prefix_tail: prefix.get(1..).unwrap_or_default().into(),
            literal_ascii,
            first_lut: None,
            prog,
            ngroups,
            source: if pattern.is_empty() {
                "(?:)".into()
            } else {
                pattern.to_string()
            },
            flags: canonical,
            global: flags.contains('g'),
            ignore_case: flags.contains('i'),
            multiline: flags.contains('m'),
            dotall: flags.contains('s'),
            sticky: flags.contains('y'),
            names,
        };
        let lut = if let FirstFilter::Atoms(atoms) = &re.first {
            let mut lut = Box::new([false; 256]);
            for (c, slot) in lut.iter_mut().enumerate() {
                *slot = re.first_matches(atoms, c as u32);
            }
            Some(lut)
        } else {
            None
        };
        re.first_lut = lut;
        Ok(re)
    }

    /// Whether a match could begin with element `c` — the [`FirstFilter::Atoms`] predicate.
    /// Only a rejection skips work. Every candidate still runs the full matcher.
    fn first_matches(&self, atoms: &[Rep], c: u32) -> bool {
        let unicode = self.unicode || self.flags.contains('v');
        atoms.iter().any(|rep| match rep {
            Rep::Char(ch) => {
                *ch == c
                    || (self.ignore_case && {
                        match (char::from_u32(c), char::from_u32(*ch)) {
                            (Some(x), Some(y)) => {
                                if unicode {
                                    fold_canon(x as u32) == fold_canon(y as u32)
                                } else {
                                    canonicalize_legacy(x) == canonicalize_legacy(y)
                                }
                            }
                            _ => false,
                        }
                    })
            }
            Rep::Any => self.dotall || !is_line_terminator_u32(c),
            Rep::Class(cc) => cc.matches(c, self.ignore_case, unicode),
        })
    }

    /// Anchored ASCII literals can reject a subject before preparing its element
    /// representation. Success still goes through the normal capture/state path.
    #[inline]
    pub(crate) fn rejects_start(&self, input: &crate::lstr::LStr) -> bool {
        self.literal_ascii.as_ref().is_some_and(|literal| {
            literal.start && !literal.ignore_case && !input.as_bytes().starts_with(&literal.bytes)
        })
    }

    pub(crate) fn cacheable_global_search(&self) -> bool {
        // Only cache inline spans. Literal searches already bypass the backtracker.
        self.global && self.ngroups < INLINE_CAPTURES && self.literal_ascii.is_none()
    }

    /// Match a prepared subject and return shared capture spans.
    pub fn exec_text_shared(&self, text: &ReText, start: usize) -> Search<Captures> {
        match &text.ascii_src {
            Some(s) => {
                if let Some(literal) = &self.literal_ascii {
                    Ok(
                        find_ascii_literal(s.as_bytes(), start, literal, self.sticky)
                            .map(Captures::one),
                    )
                } else {
                    self.exec_impl(s.as_bytes(), start)
                }
            }
            None => self.exec_impl(&text.elems[..], start),
        }
    }

    /// Share immutable capture offsets with whole-match queries. Only use
    /// this for the initial search on a prepared subject. Avoid retaining
    /// unbounded group vectors. Array creation, lastIndex and legacy statics
    /// still run for every JS call, including on a hit.
    pub(crate) fn initial_captures(&self, text: &ReText) -> Search<Captures> {
        if self.literal_ascii.is_some() || self.ngroups > 32 {
            return self.exec_text_shared(text, 0);
        }
        if let Some(hit) = text.first_match.borrow().as_ref() {
            if hit.program.as_ptr() == Rc::as_ptr(&self.identity) {
                let Some(span) = hit.span else {
                    return Ok(None);
                };
                if self.ngroups == 0 {
                    return Ok(Some(Captures::one(span)));
                }
                if let Some(groups) = &hit.groups {
                    return Ok(Some((**groups).clone()));
                }
            }
        }
        let result = self.exec_text_shared(text, 0)?;
        text.first_match.replace(Some(FirstMatch {
            groups: result
                .as_ref()
                .filter(|_| self.ngroups != 0)
                .map(|c| Box::new(c.clone())),
            replacement: None,
            continuation: None,
            program: Rc::downgrade(&self.identity),
            span: result.as_ref().and_then(|c| c[0]),
        }));
        Ok(result)
    }

    /// A complete global search from zero with exactly one match has a
    /// stable literal substitution. Keep at most one short pair alongside
    /// its span. The caller still runs both searches and updates statics.
    pub(crate) fn single_substitution(
        &self,
        text: &ReText,
        replacement: &crate::lstr::LStr,
        output: Option<&crate::lstr::LStr>,
    ) -> Option<crate::lstr::LStr> {
        let mut entry = text.first_match.borrow_mut();
        let hit = entry.as_mut()?;
        if hit.program.as_ptr() != Rc::as_ptr(&self.identity) || hit.continuation != Some(None) {
            return None;
        }
        if let Some(result) = output {
            if result.len() <= 64 {
                hit.replacement = Some((replacement.clone(), result.clone()));
            }
            return None;
        }
        let (key, result) = hit.replacement.as_ref()?;
        (key == replacement).then(|| result.clone())
    }

    /// Whole-match search for callers that do not need individual captures. Capture groups
    /// can be recovered lazily if a legacy RegExp static is subsequently observed.
    pub(crate) fn find_text_shared(&self, text: &ReText, start: usize) -> Search<(usize, usize)> {
        let search = || {
            self.exec_text_shared(text, start)
                .map(|found| found.and_then(|captures| captures[0]))
        };
        if let (Some(literal), Some(subject)) = (&self.literal_ascii, &text.ascii_src) {
            return Ok(find_ascii_literal(
                subject.as_bytes(),
                start,
                literal,
                self.sticky,
            ));
        }
        if let Some(hit) = text.first_match.borrow_mut().as_mut() {
            if hit.program.as_ptr() == Rc::as_ptr(&self.identity) {
                if start == 0 {
                    return Ok(hit.span);
                }
                // A global search resumes at the previous end, advancing past
                // empty matches. Other offsets must never reuse this answer.
                if let Some((a, b)) = hit.span {
                    if start == b + usize::from(a == b) {
                        if hit.continuation.is_none() {
                            hit.continuation = Some(search()?);
                        }
                        return Ok(hit.continuation.unwrap());
                    }
                }
            }
        }
        if start != 0 {
            return search();
        }
        let span = search()?;
        text.first_match.replace(Some(FirstMatch {
            groups: None,
            replacement: None,
            continuation: None,
            program: Rc::downgrade(&self.identity),
            span,
        }));
        Ok(span)
    }

    fn exec_impl<I: ReInput>(&self, input: I, start: usize) -> Search<Captures> {
        if start > input.len() {
            return Ok(None);
        }
        // One matcher for the whole scan, its working buffers recycled across `exec` calls via a
        // thread-local (the engine is single-threaded per Interp).
        let mut scratch = MATCH_SCRATCH
            .with(|s| s.borrow_mut().take())
            .unwrap_or_default();
        scratch.caps.clear();
        scratch.caps.resize(2 * (self.ngroups + 1), None);
        scratch.marks.clear();
        scratch.marks.resize(self.nmarks, None);
        scratch.flags.clear();
        scratch
            .flags
            .push((self.ignore_case, self.multiline, self.dotall));
        let mut m = Matcher {
            input,
            caps: scratch.caps,
            marks: scratch.marks,
            steps: 0,
            depth: 0,
            back: false,
            flags: scratch.flags,
            unicode: self.unicode,
        };
        let mut from = start;
        let result = 'scan: loop {
            if from > input.len() {
                break 'scan None;
            }
            // Prescan: skip positions that cannot begin a match. Sticky regexes get exactly one
            // attempt at `start`, so the filter only ever saves that single attempt for them.
            if !self.sticky {
                if let Some(byte) = self.first_byte {
                    let Some(found) = input.find_byte(from, byte) else {
                        break 'scan None;
                    };
                    from = found;
                    if !self.prefix_tail.is_empty()
                        && !input.matches_bytes(from + 1, &self.prefix_tail)
                    {
                        from += 1;
                        continue;
                    }
                } else {
                    match &self.first {
                        FirstFilter::Anchored => {
                            // `^` (non-multiline) can only match at position 0: one attempt at
                            // `from` decides the scan (any later position fails the assert too).
                            if from > 0 {
                                break 'scan None;
                            }
                        }
                        FirstFilter::Atoms(atoms) => {
                            // Every path consumes an element first: find the next viable one. Small
                            // elements go through the precomputed table (one load per position).
                            let len = input.len();
                            loop {
                                if from >= len {
                                    break 'scan None;
                                }
                                let c = input.at(from);
                                let viable = match &self.first_lut {
                                    Some(lut) if (c as usize) < 256 => lut[c as usize],
                                    _ => self.first_matches(atoms, c),
                                };
                                if viable {
                                    break;
                                }
                                from += 1;
                            }
                        }
                        FirstFilter::None => {}
                    }
                }
            }
            // The first attempt already has freshly initialized scratch.
            if m.steps != 0 {
                m.caps.fill(None);
                m.marks.fill(None);
                m.flags.truncate(1);
            }
            let matched = m.run(&self.prog, 0, from);
            if m.steps > STEP_LIMIT {
                break 'scan None;
            }
            if matched {
                break 'scan Some(Captures::from_slots(&m.caps, self.ngroups));
            }
            if self.sticky {
                break 'scan None;
            }
            from += 1;
        };
        MATCH_SCRATCH.with(|s| {
            *s.borrow_mut() = Some(MatchScratch {
                caps: m.caps,
                marks: m.marks,
                flags: m.flags,
            });
        });
        if m.steps > STEP_LIMIT {
            Err(Exhausted)
        } else {
            Ok(result)
        }
    }
}

/// Recycled matcher working buffers (see `Regex::exec_at`).
#[derive(Default)]
struct MatchScratch {
    caps: Vec<Option<usize>>,
    marks: Vec<Option<usize>>,
    flags: Vec<(bool, bool, bool)>,
}

thread_local! {
    static MATCH_SCRATCH: std::cell::RefCell<Option<MatchScratch>> =
        const { std::cell::RefCell::new(None) };
}

// ---------------------------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------------------------

#[inline(never)]
fn stack_position() -> usize {
    let marker = 0u8;
    std::ptr::addr_of!(marker) as usize
}

impl Parser {
    // Keep a depth limit even on platforms where stack addresses are unreliable.
    // Debug builds have larger frames and can hit the byte limit first.
    fn enter(&mut self) -> Result<(), String> {
        if self.nesting >= 500 || self.stack_base.abs_diff(stack_position()) > 1024 * 1024 {
            return Err("regular expression nested too deeply".into());
        }
        self.nesting += 1;
        Ok(())
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }
    fn bump(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }

    fn parse_alt(&mut self) -> Result<Node, String> {
        self.enter()?;
        let result = self.parse_alt_inner();
        self.nesting -= 1;
        result
    }

    fn parse_alt_inner(&mut self) -> Result<Node, String> {
        let mut branches = vec![self.parse_concat()?];
        while self.peek() == Some('|') {
            self.bump();
            branches.push(self.parse_concat()?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().unwrap())
        } else {
            Ok(Node::Alt(branches))
        }
    }

    fn parse_concat(&mut self) -> Result<Node, String> {
        let mut seq = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            seq.push(self.parse_quantified()?);
        }
        match seq.len() {
            0 => Ok(Node::Empty),
            1 => Ok(seq.pop().unwrap()),
            _ => Ok(Node::Concat(seq)),
        }
    }

    fn parse_quantified(&mut self) -> Result<Node, String> {
        // A quantifier at the start of a term (after `(`, `|`, or `^`) has nothing to repeat.
        if matches!(self.peek(), Some('*' | '+' | '?')) {
            return Err("nothing to repeat".into());
        }
        // A *braced* quantifier at term start too (`/{2}/`); a non-quantifier `{` stays a
        // literal (Annex B) and is handled by parse_atom.
        if self.peek() == Some('{') && self.try_parse_brace()?.is_some() {
            return Err("nothing to repeat".into());
        }
        let atom = self.parse_atom()?;
        let (min, max) = match self.peek() {
            Some('*') => {
                self.bump();
                (0, None)
            }
            Some('+') => {
                self.bump();
                (1, None)
            }
            Some('?') => {
                self.bump();
                (0, Some(1))
            }
            Some('{') => match self.try_parse_brace()? {
                Some(mm) => mm,
                None => return Ok(atom),
            },
            _ => return Ok(atom),
        };
        // Annex B allows only lookaheads to be quantified, and only outside Unicode mode.
        if matches!(
            atom,
            Node::Start | Node::End | Node::WordB(_) | Node::LookBehind(..)
        ) || (self.unicode && matches!(atom, Node::Look(..)))
        {
            return Err("quantifier on an assertion".into());
        }
        let greedy = if self.peek() == Some('?') {
            self.bump();
            false
        } else {
            true
        };
        // A quantifier cannot itself be quantified (`a**`, `a+?` is lazy and already consumed).
        if matches!(self.peek(), Some('*' | '+' | '?')) {
            return Err("nothing to repeat".into());
        }
        Ok(Node::Repeat(Box::new(atom), min, max, greedy))
    }

    /// `{n}` / `{n,}` / `{n,m}`. Returns `None` (and leaves position) if it is not a valid quantifier
    /// (a literal `{`).
    fn try_parse_brace(&mut self) -> Result<Option<(usize, Option<usize>)>, String> {
        let save = self.pos;
        self.bump(); // {
        let mut digits = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                digits.push(c);
                self.bump();
            } else {
                break;
            }
        }
        if digits.is_empty() {
            self.pos = save;
            return Ok(None);
        }
        // Both bounds contain only digits. On overflow, saturate above any possible input length.
        let min = digits.parse().unwrap_or(usize::MAX);
        let max = if self.peek() == Some(',') {
            self.bump();
            let mut d2 = String::new();
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() {
                    d2.push(c);
                    self.bump();
                } else {
                    break;
                }
            }
            if d2.is_empty() {
                None
            } else {
                Some(d2.parse().unwrap_or(usize::MAX))
            }
        } else {
            Some(min)
        };
        if self.peek() != Some('}') {
            self.pos = save;
            return Ok(None);
        }
        self.bump(); // }
        if let Some(mx) = max {
            if min > mx {
                return Err("numbers out of order in {} quantifier".into());
            }
        }
        Ok(Some((min, max)))
    }

    fn parse_atom(&mut self) -> Result<Node, String> {
        match self.bump() {
            None => Ok(Node::Empty),
            Some('.') => Ok(Node::Any),
            Some('^') => Ok(Node::Start),
            Some('$') => Ok(Node::End),
            Some('(') => self.parse_group(),
            Some('[') => self.parse_class(),
            Some('\\') => self.parse_escape(),
            // In Unicode mode a PatternCharacter excludes the remaining SyntaxCharacters.
            Some(c @ ('{' | '}' | ']')) if self.unicode => {
                Err(format!("lone '{c}' is not valid in a unicode pattern"))
            }
            Some(c) => Ok(Node::Char(cp_of_elem(c))),
        }
    }

    fn parse_group(&mut self) -> Result<Node, String> {
        // Detect (?:...), (?=...), (?!...), (?<name>...), and lookbehind (?<= / (?<! .
        if self.peek() == Some('?') {
            self.bump();
            match self.peek() {
                Some(':') => {
                    self.bump();
                    let inner = self.parse_alt()?;
                    self.expect(')')?;
                    Ok(Node::Group(None, Box::new(inner)))
                }
                Some('=') => {
                    self.bump();
                    let inner = self.parse_alt()?;
                    self.expect(')')?;
                    Ok(Node::Look(false, Box::new(inner)))
                }
                Some('!') => {
                    self.bump();
                    let inner = self.parse_alt()?;
                    self.expect(')')?;
                    Ok(Node::Look(true, Box::new(inner)))
                }
                Some('<') => {
                    self.bump();
                    // Named group (?<name>...) -> treat as a normal capturing group; lookbehind
                    // (?<= / (?<! is approximated as a non-capturing group (best effort).
                    match self.peek() {
                        Some(c @ ('=' | '!')) => {
                            self.bump();
                            let inner = self.parse_alt()?;
                            self.expect(')')?;
                            Ok(Node::LookBehind(c == '!', Box::new(inner)))
                        }
                        _ => {
                            let name = self.parse_group_name()?;
                            self.ngroups += 1;
                            let idx = self.ngroups;
                            // Duplicate names are allowed (ES2025) — they're distinct capture groups
                            // in different alternatives; the `groups` object reports whichever matched.
                            self.names.push((name, idx));
                            let inner = self.parse_alt()?;
                            self.expect(')')?;
                            Ok(Node::Group(Some(idx), Box::new(inner)))
                        }
                    }
                }
                Some('i' | 'm' | 's' | '-') => self.parse_modifier_group(),
                _ => Err("unsupported group".into()),
            }
        } else {
            self.ngroups += 1;
            let idx = self.ngroups;
            let inner = self.parse_alt()?;
            self.expect(')')?;
            Ok(Node::Group(Some(idx), Box::new(inner)))
        }
    }

    /// Parse `(?ims-ims:body)` after the `(?`. Flags before `-` are added, after `-` removed.
    fn parse_modifier_group(&mut self) -> Result<Node, String> {
        let mut add = (false, false, false);
        let mut remove = (false, false, false);
        let mut neg = false;
        let mut seen_any = false;
        loop {
            match self.peek() {
                Some('-') if !neg => {
                    self.bump();
                    neg = true;
                }
                Some(c @ ('i' | 'm' | 's')) => {
                    self.bump();
                    seen_any = true;
                    let slot = if neg { &mut remove } else { &mut add };
                    let f = match c {
                        'i' => &mut slot.0,
                        'm' => &mut slot.1,
                        _ => &mut slot.2,
                    };
                    if *f {
                        return Err("duplicate inline modifier flag".into());
                    }
                    *f = true;
                }
                Some(':') => break,
                _ => return Err("invalid inline modifier".into()),
            }
        }
        self.bump(); // ':'
        let _ = seen_any;
        // Only a wholly-empty modifier list (`(?:` is handled elsewhere; `(?-:` reaches here) is
        // invalid — `(?s-:…)` (add some, remove none) is fine.
        if add == (false, false, false) && remove == (false, false, false) {
            return Err("empty inline modifier".into());
        }
        // A flag may not be both added and removed.
        if (add.0 && remove.0) || (add.1 && remove.1) || (add.2 && remove.2) {
            return Err("inline modifier flag added and removed".into());
        }
        let outer = self.ignore_case;
        self.ignore_case = (outer || add.0) && !remove.0;
        let inner = self.parse_alt()?;
        self.ignore_case = outer;
        self.expect(')')?;
        Ok(Node::Modifier {
            add,
            remove,
            inner: Box::new(inner),
        })
    }

    /// `v`-mode `[...]`: parse a ClassSetExpression, computing the concrete set, and compile it
    /// to a match node (an alternation of its strings — longest first — plus a range class).
    fn parse_class_set(&mut self) -> Result<Node, String> {
        let negate = if self.peek() == Some('^') {
            self.bump();
            true
        } else {
            false
        };
        let mut set = self.parse_class_set_expression()?;
        self.expect(']')?;
        if negate {
            set = set.folded(self.ignore_case).complement()?;
        }
        Ok(class_set_to_node(set))
    }

    fn parse_class_set_expression(&mut self) -> Result<ClassSet, String> {
        self.enter()?;
        let result = self.parse_class_set_expression_inner();
        self.nesting -= 1;
        result
    }

    fn parse_class_set_expression_inner(&mut self) -> Result<ClassSet, String> {
        // Empty class.
        if self.peek() == Some(']') {
            return Ok(ClassSet::default());
        }
        let first = self.parse_class_set_operand()?;
        // Decide the expression kind from the following operator.
        if self.peek() == Some('&') && self.chars.get(self.pos + 1) == Some(&'&') {
            let mut acc = first.folded(self.ignore_case);
            while self.peek() == Some('&') && self.chars.get(self.pos + 1) == Some(&'&') {
                self.bump();
                self.bump();
                if self.peek() == Some('&') {
                    return Err("unexpected '&&&' in class set".into());
                }
                let rhs = self.parse_class_set_operand()?.folded(self.ignore_case);
                acc = acc.intersect(rhs);
            }
            return Ok(acc);
        }
        if self.peek() == Some('-') && self.chars.get(self.pos + 1) == Some(&'-') {
            let mut acc = first.folded(self.ignore_case);
            while self.peek() == Some('-') && self.chars.get(self.pos + 1) == Some(&'-') {
                self.bump();
                self.bump();
                let rhs = self.parse_class_set_operand()?.folded(self.ignore_case);
                acc = acc.subtract(rhs);
            }
            return Ok(acc);
        }
        // Union (with a-z ranges).
        let mut acc = self.maybe_class_set_range(first)?;
        while self.peek() != Some(']') && self.peek().is_some() {
            if self.peek() == Some('&') && self.chars.get(self.pos + 1) == Some(&'&') {
                return Err("cannot mix '&&' with a union in a class set".into());
            }
            if self.peek() == Some('-') && self.chars.get(self.pos + 1) == Some(&'-') {
                return Err("cannot mix '--' with a union in a class set".into());
            }
            let next = self.parse_class_set_operand()?;
            let next = self.maybe_class_set_range(next)?;
            acc = acc.union(next);
        }
        Ok(acc)
    }

    /// After a single-character operand, `-x` extends it to a range.
    fn maybe_class_set_range(&mut self, operand: ClassSet) -> Result<ClassSet, String> {
        let single = operand.strings.is_empty()
            && operand.ranges.len() == 1
            && operand.ranges[0].0 == operand.ranges[0].1;
        if single
            && self.peek() == Some('-')
            && self.chars.get(self.pos + 1) != Some(&'-')
            && self.chars.get(self.pos + 1) != Some(&']')
        {
            self.bump(); // '-'
            let hi = self.parse_class_set_operand()?;
            let hi_single =
                hi.strings.is_empty() && hi.ranges.len() == 1 && hi.ranges[0].0 == hi.ranges[0].1;
            if !hi_single {
                return Err("invalid character class range".into());
            }
            let (a, b) = (operand.ranges[0].0, hi.ranges[0].0);
            if a > b {
                return Err("range out of order in character class".into());
            }
            return Ok(ClassSet {
                ranges: vec![(a, b)],
                strings: Vec::new(),
            });
        }
        Ok(operand)
    }

    fn parse_class_set_operand(&mut self) -> Result<ClassSet, String> {
        match self.peek() {
            None => Err("unterminated character class".into()),
            Some('[') => {
                self.bump();
                let negate = if self.peek() == Some('^') {
                    self.bump();
                    true
                } else {
                    false
                };
                let mut set = self.parse_class_set_expression()?;
                self.expect(']')?;
                if negate {
                    set = set.folded(self.ignore_case).complement()?;
                }
                Ok(set)
            }
            Some('\\') => {
                self.bump();
                match self.peek() {
                    Some('q') => {
                        self.bump();
                        if self.bump() != Some('{') {
                            return Err("expected '{' after \\q".into());
                        }
                        let mut set = ClassSet::default();
                        let mut cur: Vec<u32> = Vec::new();
                        loop {
                            match self.peek() {
                                None => return Err("unterminated \\q{...}".into()),
                                Some('}') => {
                                    self.bump();
                                    push_q_alternative(&mut set, std::mem::take(&mut cur));
                                    break;
                                }
                                Some('|') => {
                                    self.bump();
                                    push_q_alternative(&mut set, std::mem::take(&mut cur));
                                }
                                Some('\\') => {
                                    self.bump();
                                    let v = self.class_set_escape_char()?;
                                    cur.push(v);
                                }
                                Some(c) => {
                                    self.bump();
                                    cur.push(cp_of_elem(c));
                                }
                            }
                        }
                        set.normalize();
                        Ok(set)
                    }
                    Some(b @ ('d' | 'D' | 'w' | 'W' | 's' | 'S')) => {
                        self.bump();
                        Ok(builtin_class_set(b, self.ignore_case))
                    }
                    Some(pc @ ('p' | 'P')) => {
                        self.bump();
                        self.parse_class_set_property(pc == 'P')
                    }
                    _ => Ok(ClassSet::from_cp(self.class_set_escape_char()?)),
                }
            }
            // ClassSetSyntaxCharacters may not appear literally.
            Some(c @ ('(' | ')' | '{' | '}' | '/' | '|' | '-')) => {
                Err(format!("'{c}' must be escaped in a v-mode class"))
            }
            Some(c) => {
                // Doubled punctuators are reserved.
                if "&!#$%*+,.:;<=>?@^`~\"'".contains(c) && self.chars.get(self.pos + 1) == Some(&c)
                {
                    return Err(format!("reserved doubled punctuator '{c}{c}' in class set"));
                }
                self.bump();
                Ok(ClassSet::from_cp(cp_of_elem(c)))
            }
        }
    }

    /// A single-character escape inside a v-mode class (`\n`, `\u{...}`, `\-`, identity escapes).
    fn class_set_escape_char(&mut self) -> Result<u32, String> {
        match self.bump() {
            None => Err("trailing backslash in class".into()),
            Some('n') => Ok('\n' as u32),
            Some('t') => Ok('\t' as u32),
            Some('r') => Ok('\r' as u32),
            Some('f') => Ok(0x0C),
            Some('v') => Ok(0x0B),
            Some('b') => Ok(0x08),
            Some('0') => Ok(0),
            Some('x') => self.hex_strict(2),
            Some('u') => self.unicode_escape_strict(),
            Some('c') => match self.peek() {
                Some(l) if l.is_ascii_alphabetic() => {
                    self.bump();
                    Ok((l as u8 % 32) as u32)
                }
                _ => Err("invalid \\c escape in class set".into()),
            },
            Some(c) if is_regex_syntax_char(c) || "/-&!#%,:;<=>@`~\"'".contains(c) => Ok(c as u32),
            Some(c) => Err(format!("invalid identity escape \\{c} in v-mode class")),
        }
    }

    fn parse_class_set_property(&mut self, negate: bool) -> Result<ClassSet, String> {
        if self.bump() != Some('{') {
            return Err("invalid property escape: expected '{'".into());
        }
        let mut body = String::new();
        loop {
            match self.bump() {
                Some('}') => break,
                Some(c) if c.is_ascii_alphanumeric() || c == '_' || c == '=' => body.push(c),
                Some(_) => return Err("invalid character in property escape".into()),
                None => return Err("unterminated property escape".into()),
            }
        }
        let (name, value) = match body.split_once('=') {
            Some((n, v)) => (n, Some(v)),
            None => (body.as_str(), None),
        };
        if value.is_none() {
            if let Some(set) = property_of_strings(name) {
                if negate {
                    return Err("\\P of a property of strings is invalid".into());
                }
                return Ok(set);
            }
        }
        match crate::unicode_props::lookup_strict(name, value) {
            Some((complement, ranges)) => {
                let set = ClassSet {
                    ranges: ranges.to_vec(),
                    strings: Vec::new(),
                };
                let set = if complement { set.complement()? } else { set };
                if negate {
                    set.folded(self.ignore_case).complement()
                } else {
                    Ok(set)
                }
            }
            None => Err(format!("invalid unicode property {body}")),
        }
    }

    fn parse_class(&mut self) -> Result<Node, String> {
        if self.unicode_sets {
            return self.parse_class_set();
        }
        let mut cc = CharClass::default();
        if self.peek() == Some('^') {
            self.bump();
            cc.negate = true;
        }
        // `]` always closes — `[]` is the empty class (matches nothing), `[^]` matches anything.
        loop {
            match self.peek() {
                None => return Err("unterminated character class".into()),
                Some(']') => {
                    self.bump();
                    break;
                }
                _ => {}
            }
            let lo = self.class_atom()?;
            // Range a-z (but `-` at end or before `]` is literal).
            if self.peek() == Some('-') && self.chars.get(self.pos + 1) != Some(&']') {
                self.bump();
                let hi = self.class_atom()?;
                match (lo, hi) {
                    (ClassAtom::Char(a), ClassAtom::Char(b)) => {
                        if a > b {
                            return Err("range out of order in character class".into());
                        }
                        cc.ranges.push((a, b));
                    }
                    (a, b) => {
                        // In Unicode mode a class escape (`\d`, `\p{…}`) can't be a range bound.
                        if self.unicode {
                            return Err("invalid character class range".into());
                        }
                        push_class_atom(&mut cc, a);
                        cc.ranges.push(('-' as u32, '-' as u32));
                        push_class_atom(&mut cc, b);
                    }
                }
            } else {
                push_class_atom(&mut cc, lo);
            }
        }
        Ok(Node::Class(cc))
    }

    fn class_atom(&mut self) -> Result<ClassAtom, String> {
        match self.bump() {
            None => Err("unterminated character class".into()),
            Some('\\') => match self.bump() {
                None => Err("bad escape in class".into()),
                Some(c @ ('d' | 'D' | 'w' | 'W' | 's' | 'S')) => Ok(ClassAtom::Builtin(c)),
                Some(c @ ('p' | 'P')) if self.unicode => {
                    let prop = self.parse_prop_escape(c == 'P')?;
                    Ok(ClassAtom::Prop(prop))
                }
                Some('n') => Ok(ClassAtom::Char('\n' as u32)),
                Some('t') => Ok(ClassAtom::Char('\t' as u32)),
                Some('r') => Ok(ClassAtom::Char('\r' as u32)),
                Some('f') => Ok(ClassAtom::Char(0x0C)),
                Some('v') => Ok(ClassAtom::Char(0x0B)),
                Some('0') => {
                    if self.unicode && self.peek().is_some_and(|d| d.is_ascii_digit()) {
                        return Err("legacy octal escape in unicode pattern".into());
                    }
                    // Annex B: `\0` continues as a LegacyOctalEscapeSequence in a class.
                    let mut v = 0u32;
                    if !self.unicode {
                        for _ in 0..2 {
                            match self.peek() {
                                Some(d @ '0'..='7') => {
                                    v = v * 8 + d.to_digit(8).unwrap();
                                    self.bump();
                                }
                                _ => break,
                            }
                        }
                    }
                    Ok(ClassAtom::Char(v))
                }
                Some(c) if !self.unicode && c.is_ascii_digit() => {
                    // Annex B class octal escape; \8 and \9 are identity digits.
                    if c >= '8' {
                        return Ok(ClassAtom::Char(c as u32));
                    }
                    let mut v = c.to_digit(8).unwrap();
                    let max_more = if c <= '3' { 2 } else { 1 };
                    for _ in 0..max_more {
                        match self.peek() {
                            Some(d @ '0'..='7') => {
                                v = v * 8 + d.to_digit(8).unwrap();
                                self.bump();
                            }
                            _ => break,
                        }
                    }
                    Ok(ClassAtom::Char(v))
                }
                Some('b') => Ok(ClassAtom::Char(0x08)),
                Some('c') => match self.peek() {
                    Some(l) if l.is_ascii_alphabetic() => {
                        self.bump();
                        Ok(ClassAtom::Char((l as u8 % 32) as u32))
                    }
                    // Annex B ClassControlLetter also admits digits and '_'.
                    Some(l) if !self.unicode && (l.is_ascii_digit() || l == '_') => {
                        self.bump();
                        Ok(ClassAtom::Char((l as u8 % 32) as u32))
                    }
                    _ if self.unicode => Err("invalid \\c escape in unicode pattern".into()),
                    _ => {
                        self.pos -= 1; // un-consume the 'c': `\` is a literal backslash member
                        Ok(ClassAtom::Char('\\' as u32))
                    }
                },
                Some('x') => {
                    if self.unicode {
                        Ok(ClassAtom::Char(self.hex_strict(2)?))
                    } else {
                        Ok(ClassAtom::Char(self.hex(2, 'x')))
                    }
                }
                Some('u') => {
                    if self.unicode {
                        Ok(ClassAtom::Char(self.unicode_escape_strict()?))
                    } else {
                        Ok(ClassAtom::Char(self.unicode_escape()))
                    }
                }
                Some(c) if self.unicode && !is_regex_syntax_char(c) && c != '/' && c != '-' => {
                    Err(format!("invalid identity escape \\{c} in unicode class"))
                }
                Some(c) => Ok(ClassAtom::Char(cp_of_elem(c))),
            },
            Some(c) => Ok(ClassAtom::Char(cp_of_elem(c))),
        }
    }

    fn parse_escape(&mut self) -> Result<Node, String> {
        match self.bump() {
            None => Err("trailing backslash".into()),
            Some(c @ ('d' | 'D' | 'w' | 'W' | 's' | 'S')) => Ok(Node::Class(CharClass {
                builtins: vec![c],
                ..Default::default()
            })),
            Some(c @ ('p' | 'P')) if self.unicode => {
                // In v-mode a property escape may be a property of *strings* (a computed set).
                if self.unicode_sets {
                    let set = self.parse_class_set_property(c == 'P')?;
                    return Ok(class_set_to_node(set));
                }
                let prop = self.parse_prop_escape(c == 'P')?;
                Ok(Node::Class(CharClass {
                    props: vec![prop],
                    ..Default::default()
                }))
            }
            Some('b') => Ok(Node::WordB(true)),
            Some('B') => Ok(Node::WordB(false)),
            Some('k') if self.named_mode => {
                // `\k<name>` — a named back-reference (resolved after the full parse).
                if self.peek() != Some('<') {
                    return Err("expected '<' in named back reference".into());
                }
                self.bump();
                let name = self.parse_group_name()?;
                self.name_refs.push(name.clone());
                Ok(Node::NamedBackref(name))
            }
            Some('n') => Ok(Node::Char('\n' as u32)),
            Some('t') => Ok(Node::Char('\t' as u32)),
            Some('r') => Ok(Node::Char('\r' as u32)),
            Some('f') => Ok(Node::Char(0x0C)),
            Some('v') => Ok(Node::Char(0x0B)),
            Some('0') => {
                // `\0` may not be followed by a digit in Unicode mode (a legacy octal escape).
                if self.unicode && self.peek().is_some_and(|d| d.is_ascii_digit()) {
                    return Err("legacy octal escape in unicode pattern".into());
                }
                // Annex B: `\0` continues as a LegacyOctalEscapeSequence (up to 2 more digits).
                let mut v = 0u32;
                if !self.unicode {
                    for _ in 0..2 {
                        match self.peek() {
                            Some(d @ '0'..='7') => {
                                v = v * 8 + d.to_digit(8).unwrap();
                                self.bump();
                            }
                            _ => break,
                        }
                    }
                }
                Ok(Node::Char(v))
            }
            Some('c') => {
                // `\cX` (a letter) is a control escape; otherwise Annex B treats the `\` as a
                // literal backslash and reparses the `c` as a plain character.
                match self.peek() {
                    Some(l) if l.is_ascii_alphabetic() => {
                        self.bump();
                        Ok(Node::Char((l as u8 % 32) as u32))
                    }
                    _ if self.unicode => Err("invalid \\c escape in unicode pattern".into()),
                    _ => {
                        self.pos -= 1; // un-consume the 'c'
                        Ok(Node::Char('\\' as u32))
                    }
                }
            }
            Some('x') => {
                if self.unicode {
                    Ok(Node::Char(self.hex_strict(2)?))
                } else {
                    Ok(Node::Char(self.hex(2, 'x')))
                }
            }
            Some('u') => {
                if self.unicode {
                    Ok(Node::Char(self.unicode_escape_strict()?))
                } else {
                    Ok(Node::Char(self.unicode_escape()))
                }
            }
            Some(c) if c.is_ascii_digit() => {
                let start = self.pos;
                let mut num = c.to_digit(10).unwrap() as usize;
                while let Some(d) = self.peek() {
                    if d.is_ascii_digit() {
                        num = num
                            .saturating_mul(10)
                            .saturating_add(d.to_digit(10).unwrap() as usize);
                        self.bump();
                    } else {
                        break;
                    }
                }
                if self.unicode || (num >= 1 && num <= self.total_groups) {
                    return Ok(Node::Backref(num));
                }
                // Annex B: a decimal escape naming no capture group is a LegacyOctalEscapeSequence
                // (\8 and \9 are identity escapes); trailing digits reparse as literal atoms.
                self.pos = start;
                if c >= '8' {
                    return Ok(Node::Char(c as u32));
                }
                let mut v = c.to_digit(8).unwrap();
                let max_more = if c <= '3' { 2 } else { 1 };
                for _ in 0..max_more {
                    match self.peek() {
                        Some(d @ '0'..='7') => {
                            v = v * 8 + d.to_digit(8).unwrap();
                            self.bump();
                        }
                        _ => break,
                    }
                }
                Ok(Node::Char(v))
            }
            // IdentityEscape in Unicode mode is a SyntaxCharacter or '/' only.
            Some(c) if self.unicode && !is_regex_syntax_char(c) && c != '/' => {
                Err(format!("invalid identity escape \\{c} in unicode pattern"))
            }
            Some(c) => Ok(Node::Char(cp_of_elem(c))),
        }
    }

    /// Parse a `\p{Name}` / `\p{Name=Value}` body (the `\p`/`\P` already consumed). `negate` is true
    /// for `\P`. Returns `(negated, ranges)`. Only valid in Unicode mode; an unknown property errors.
    fn parse_prop_escape(&mut self, negate: bool) -> Result<(bool, &'static [(u32, u32)]), String> {
        if self.bump() != Some('{') {
            return Err("invalid property escape: expected '{'".into());
        }
        let mut body = String::new();
        loop {
            match self.bump() {
                Some('}') => break,
                // The grammar is `[A-Za-z0-9_]` names, optionally `name=value` — no spaces or other
                // characters (so `\p{ Gc=L }` with spaces is a SyntaxError, not loose-matched).
                Some(c) if c.is_ascii_alphanumeric() || c == '_' || c == '=' => body.push(c),
                Some(_) => return Err("invalid character in property escape".into()),
                None => return Err("unterminated property escape".into()),
            }
        }
        let (name, value) = match body.split_once('=') {
            Some((n, v)) => (n, Some(v)),
            None => (body.as_str(), None),
        };
        // Exact spellings only — `\p{…}` does not do UAX44 loose matching.
        match crate::unicode_props::lookup_strict(name, value) {
            Some((complement, ranges)) => Ok((negate != complement, ranges)),
            None => Err(format!("invalid unicode property {body}")),
        }
    }

    /// Read a `(?<name>` capture-group name (the `>` is consumed). A name is a `RegExpIdentifierName`:
    /// an IdentifierName, optionally using `\u` escapes, validated against ID_Start / ID_Continue.
    fn parse_group_name(&mut self) -> Result<String, String> {
        let mut name = String::new();
        loop {
            match self.peek() {
                Some('>') => {
                    self.bump();
                    break;
                }
                Some('\\') => {
                    self.bump();
                    if self.peek() == Some('u') {
                        self.bump();
                        let mut cp = self.unicode_escape_u32();
                        // A `\uD8xx\uDCxx` lead/trail escape pair combines into one code point.
                        if (0xD800..=0xDBFF).contains(&cp)
                            && self.peek() == Some('\\')
                            && self.chars.get(self.pos + 1) == Some(&'u')
                        {
                            let save = self.pos;
                            self.bump();
                            self.bump();
                            let trail = self.unicode_escape_u32();
                            if (0xDC00..=0xDFFF).contains(&trail) {
                                cp = 0x10000 + ((cp - 0xD800) << 10) + (trail - 0xDC00);
                            } else {
                                self.pos = save;
                            }
                        }
                        name.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                    } else {
                        return Err("invalid escape in capture group name".into());
                    }
                }
                Some(c) => {
                    self.bump();
                    // In non-unicode mode the elements are code units: recombine a smuggled
                    // surrogate pair into the character it encodes.
                    if let Some(&next) = self.chars.get(self.pos) {
                        if let Some(real) = crate::jstr::paired_char(c, next) {
                            self.bump();
                            name.push(real);
                            continue;
                        }
                    }
                    match crate::jstr::smuggled(c) {
                        // A truly lone surrogate can never be part of an identifier.
                        Some(_) => return Err("invalid capture group name".into()),
                        None => name.push(c),
                    }
                }
                None => return Err("unterminated capture group name".into()),
            }
        }
        let mut chars = name.chars();
        let valid =
            matches!(chars.next(), Some(c) if regex_ident_start(c)) && chars.all(regex_ident_part);
        if !valid {
            return Err(format!("invalid capture group name <{name}>"));
        }
        Ok(name)
    }

    /// Annex B ExtendedHexEscapeSequence: `\x` needs exactly `n` hex digits, otherwise the whole
    /// escape is an IdentityEscape for `esc` (consuming nothing past it).
    fn hex(&mut self, n: usize, esc: char) -> u32 {
        let save = self.pos;
        let mut s = String::new();
        for _ in 0..n {
            match self.peek() {
                Some(c) if c.is_ascii_hexdigit() => {
                    s.push(c);
                    self.bump();
                }
                _ => {
                    self.pos = save;
                    return esc as u32;
                }
            }
        }
        u32::from_str_radix(&s, 16).unwrap_or(0xFFFD)
    }

    /// Four hex digits as a raw value (surrogate halves pass through).
    fn hex4_u32(&mut self) -> u32 {
        let mut s = String::new();
        for _ in 0..4 {
            if let Some(c) = self.peek() {
                if c.is_ascii_hexdigit() {
                    s.push(c);
                    self.bump();
                }
            }
        }
        u32::from_str_radix(&s, 16).unwrap_or(0xFFFD)
    }

    /// A non-strict (Annex B) `\u` escape: exactly four hex digits or `{…}`, otherwise the
    /// whole escape is an IdentityEscape for `u` (consuming nothing).
    fn unicode_escape(&mut self) -> u32 {
        // Annex B (no `u` flag): `\u{` is an identity escape for `u` followed by a quantifier —
        // braced code-point escapes exist only in Unicode mode.
        let save = self.pos;
        let mut v: u32 = 0;
        for _ in 0..4 {
            match self.peek().and_then(|c| c.to_digit(16)) {
                Some(d) => {
                    v = v * 16 + d;
                    self.bump();
                }
                None => {
                    self.pos = save;
                    return 'u' as u32;
                }
            }
        }
        v
    }

    /// Exactly `n` hex digits, or a SyntaxError (Unicode mode).
    fn hex_strict(&mut self, n: usize) -> Result<u32, String> {
        let mut v: u32 = 0;
        for _ in 0..n {
            match self.peek().and_then(|c| c.to_digit(16)) {
                Some(d) => {
                    v = v * 16 + d;
                    self.bump();
                }
                None => return Err("invalid hexadecimal escape".into()),
            }
        }
        Ok(v)
    }

    /// A Unicode-mode `\u` escape: `{…}` bodies are strictly hex and capped at U+10FFFF, plain
    /// escapes are exactly four hex digits, and a lead/trail surrogate escape pair combines into
    /// one code point.
    fn unicode_escape_strict(&mut self) -> Result<u32, String> {
        if self.peek() == Some('{') {
            self.bump();
            let mut v: u32 = 0;
            let mut any = false;
            loop {
                match self.peek() {
                    Some('}') => {
                        self.bump();
                        break;
                    }
                    Some(c) if c.is_ascii_hexdigit() => {
                        any = true;
                        v = v.saturating_mul(16).saturating_add(c.to_digit(16).unwrap());
                        self.bump();
                    }
                    _ => return Err("invalid code point escape".into()),
                }
            }
            if !any || v > 0x10FFFF {
                return Err("invalid code point escape".into());
            }
            return Ok(v);
        }
        let mut lead: u32 = 0;
        for _ in 0..4 {
            match self.peek().and_then(|c| c.to_digit(16)) {
                Some(d) => {
                    lead = lead * 16 + d;
                    self.bump();
                }
                None => return Err("invalid unicode escape".into()),
            }
        }
        // Combine a surrogate escape pair into a single code point.
        if (0xD800..=0xDBFF).contains(&lead)
            && self.peek() == Some('\\')
            && self.chars.get(self.pos + 1) == Some(&'u')
        {
            let save = self.pos;
            self.bump();
            self.bump();
            let mut trail: u32 = 0;
            let mut ok = true;
            for _ in 0..4 {
                match self.peek().and_then(|c| c.to_digit(16)) {
                    Some(d) => {
                        trail = trail * 16 + d;
                        self.bump();
                    }
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok && (0xDC00..=0xDFFF).contains(&trail) {
                let cp = 0x10000 + ((lead - 0xD800) << 10) + (trail - 0xDC00);
                return Ok(cp);
            }
            self.pos = save;
        }
        Ok(lead)
    }

    /// The raw code-point value of a `\u` escape body (surrogate values pass through).
    fn unicode_escape_u32(&mut self) -> u32 {
        if self.peek() == Some('{') {
            self.bump();
            let mut s = String::new();
            while let Some(c) = self.peek() {
                if c == '}' {
                    self.bump();
                    break;
                }
                s.push(c);
                self.bump();
            }
            u32::from_str_radix(&s, 16).unwrap_or(0xFFFD)
        } else {
            self.hex4_u32()
        }
    }

    fn expect(&mut self, c: char) -> Result<(), String> {
        if self.bump() == Some(c) {
            Ok(())
        } else {
            Err(format!("expected '{c}' in pattern"))
        }
    }
}

enum ClassAtom {
    Char(u32),
    Builtin(char),
    Prop((bool, &'static [(u32, u32)])),
}

fn push_class_atom(cc: &mut CharClass, a: ClassAtom) {
    match a {
        ClassAtom::Char(c) => cc.ranges.push((c, c)),
        ClassAtom::Builtin(b) => cc.builtins.push(b),
        ClassAtom::Prop(p) => cc.props.push(p),
    }
}

// ---------------------------------------------------------------------------------------------
// Compiler
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct Lowering {
    marks: usize,
    nodes: usize,
}

fn compile(node: &Node, prog: &mut Vec<Inst>, lowering: &mut Lowering) -> Result<(), String> {
    // Count each unrolled copy, including work inside assertion subprograms.
    lowering.nodes += 1;
    if lowering.nodes > 500_000 {
        return Err("regular expression too large".into());
    }
    match node {
        Node::Empty => {}
        Node::Char(c) => prog.push(Inst::Char(*c)),
        Node::Any => prog.push(Inst::Any),
        Node::Class(cc) => prog.push(Inst::Class(Rc::new(compile_class(cc)))),
        Node::Start => prog.push(Inst::AssertStart),
        Node::End => prog.push(Inst::AssertEnd),
        Node::WordB(b) => prog.push(Inst::WordBoundary(*b)),
        Node::Backref(n) => prog.push(Inst::Backref(*n)),
        Node::BackrefAlt(v) => prog.push(Inst::BackrefAlt(Rc::new(v.clone()))),
        // Resolved to `Backref` before compile; treat any stray one as group 0 (never matches).
        Node::NamedBackref(_) => prog.push(Inst::Backref(0)),
        Node::Modifier { add, remove, inner } => {
            let opt = |a: bool, r: bool| {
                if a {
                    Some(true)
                } else if r {
                    Some(false)
                } else {
                    None
                }
            };
            prog.push(Inst::PushFlags(
                opt(add.0, remove.0),
                opt(add.1, remove.1),
                opt(add.2, remove.2),
            ));
            compile(inner, prog, lowering)?;
            prog.push(Inst::PopFlags);
        }
        Node::Concat(v) => {
            for n in v {
                compile(n, prog, lowering)?;
            }
        }
        Node::Alt(v) => {
            let mut jmp_ends = Vec::new();
            for (i, alt) in v.iter().enumerate() {
                if i < v.len() - 1 {
                    let sp = prog.len();
                    prog.push(Inst::Split(0, 0));
                    let a_start = prog.len();
                    compile(alt, prog, lowering)?;
                    jmp_ends.push(prog.len());
                    prog.push(Inst::Jmp(0));
                    let next = prog.len();
                    prog[sp] = Inst::Split(a_start, next);
                } else {
                    compile(alt, prog, lowering)?;
                }
            }
            let end = prog.len();
            for j in jmp_ends {
                prog[j] = Inst::Jmp(end);
            }
        }
        Node::Group(idx, inner) => {
            if let Some(i) = idx {
                prog.push(Inst::Save(2 * i));
            }
            compile(inner, prog, lowering)?;
            if let Some(i) = idx {
                prog.push(Inst::Save(2 * i + 1));
            }
        }
        Node::Look(negate, inner) => {
            let mut sub = Vec::new();
            compile(inner, &mut sub, lowering)?;
            sub.push(Inst::Match);
            prog.push(Inst::Look {
                negate: *negate,
                prog: Rc::new(sub),
            });
        }
        Node::LookBehind(negate, inner) => {
            // The body is compiled from the REVERSED AST and executed right-to-left.
            let mut sub = Vec::new();
            compile(&reverse_node(inner), &mut sub, lowering)?;
            sub.push(Inst::Match);
            prog.push(Inst::LookBehind {
                negate: *negate,
                prog: Rc::new(sub),
            });
        }
        Node::Repeat(inner, min, max, greedy) => {
            compile_repeat(inner, *min, *max, *greedy, prog, lowering)?
        }
    }
    Ok(())
}

fn compile_repeat(
    inner: &Node,
    min: usize,
    max: Option<usize>,
    greedy: bool,
    prog: &mut Vec<Inst>,
    lowering: &mut Lowering,
) -> Result<(), String> {
    // Fast path: a repeated single-character atom consumes iteratively (no per-character
    // recursion), so arbitrarily large counts (up to 2^53-1) cost nothing to compile.
    if let Some(rep) = single_char_rep(inner) {
        prog.push(Inst::Many {
            rep,
            min,
            max,
            greedy,
        });
        return Ok(());
    }
    // The general path unrolls `min` copies, so bound it to keep compiled programs small.
    if min > MAX_REPEAT || max.map(|m| m > MAX_REPEAT).unwrap_or(false) {
        return Err("repetition count too large".into());
    }
    // RepeatMatcher clears the captures inside the atom at the start of every iteration.
    let span = cap_span(inner);
    let body_with_clear = |prog: &mut Vec<Inst>, lowering: &mut Lowering| -> Result<(), String> {
        if let Some((lo, hi)) = span {
            prog.push(Inst::ClearCaps(lo, hi));
        }
        compile(inner, prog, lowering)
    };
    for _ in 0..min {
        body_with_clear(prog, lowering)?;
    }
    // Optional iterations enforce the RepeatMatcher empty-iteration rule: an iteration that
    // consumes nothing fails, backtracking into the body's other alternatives or out of the loop.
    // Mark ids are globally unique across the whole pattern (nested sub-programs included).
    fn next_mark(lowering: &mut Lowering) -> usize {
        let id = lowering.marks;
        lowering.marks += 1;
        id
    }
    match max {
        None => {
            // Greedy: L1: Split(body, end); body; Jmp(L1); end.
            let id = next_mark(lowering);
            let l1 = prog.len();
            let sp = prog.len();
            prog.push(Inst::Split(0, 0));
            let body = prog.len();
            prog.push(Inst::SetMark(id));
            body_with_clear(prog, lowering)?;
            prog.push(Inst::CheckProgress(id));
            prog.push(Inst::Jmp(l1));
            let end = prog.len();
            prog[sp] = if greedy {
                Inst::Split(body, end)
            } else {
                Inst::Split(end, body)
            };
        }
        Some(m) => {
            // A consuming prefix proves progress on success. Omitting the
            // mark also exposes literal choices to the matcher.
            fn consumes(node: &Node) -> bool {
                match node {
                    Node::Char(_) | Node::Class(_) | Node::Any => true,
                    Node::Group(_, inner) => consumes(inner),
                    Node::Concat(nodes) => nodes.first().is_some_and(consumes),
                    _ => false,
                }
            }
            let needs_mark = !consumes(inner);
            let extra = m.saturating_sub(min);
            let mut splits = Vec::new();
            for _ in 0..extra {
                let id = needs_mark.then(|| next_mark(lowering));
                let sp = prog.len();
                prog.push(Inst::Split(0, 0));
                let body = prog.len();
                splits.push((sp, body));
                if let Some(id) = id {
                    prog.push(Inst::SetMark(id));
                }
                body_with_clear(prog, lowering)?;
                if let Some(id) = id {
                    prog.push(Inst::CheckProgress(id));
                }
            }
            let end = prog.len();
            for (sp, body) in splits {
                prog[sp] = if greedy {
                    Inst::Split(body, end)
                } else {
                    Inst::Split(end, body)
                };
            }
        }
    }
    Ok(())
}

/// The AST with every concatenation reversed, so a forward compile of the result consumed
/// right-to-left implements backwards matching. Alternative ORDER is preserved; nested
/// lookarounds keep their own orientation (their compile handles direction independently).
fn reverse_node(node: &Node) -> Node {
    match node {
        Node::Concat(v) => Node::Concat(v.iter().rev().map(reverse_node).collect()),
        Node::Alt(v) => Node::Alt(v.iter().map(reverse_node).collect()),
        Node::Group(idx, inner) => Node::Group(*idx, Box::new(reverse_node(inner))),
        Node::Repeat(inner, min, max, greedy) => {
            Node::Repeat(Box::new(reverse_node(inner)), *min, *max, *greedy)
        }
        Node::Modifier { add, remove, inner } => Node::Modifier {
            add: *add,
            remove: *remove,
            inner: Box::new(reverse_node(inner)),
        },
        other => other.clone(),
    }
}

/// The min/max capture-group indices inside `node`, if any (for per-iteration capture resets).
fn cap_span(node: &Node) -> Option<(usize, usize)> {
    let merge = |a: Option<(usize, usize)>, b: Option<(usize, usize)>| match (a, b) {
        (Some((l1, h1)), Some((l2, h2))) => Some((l1.min(l2), h1.max(h2))),
        (x, None) | (None, x) => x,
    };
    match node {
        Node::Group(idx, inner) => merge(idx.map(|i| (i, i)), cap_span(inner)),
        Node::Concat(v) | Node::Alt(v) => v.iter().fold(None, |acc, n| merge(acc, cap_span(n))),
        Node::Repeat(inner, ..)
        | Node::Look(_, inner)
        | Node::LookBehind(_, inner)
        | Node::Modifier { inner, .. } => cap_span(inner),
        _ => None,
    }
}

/// The largest numeric back reference in the pattern (0 when there are none).
fn max_backref(node: &Node, out: &mut usize) {
    match node {
        Node::Backref(n) => *out = (*out).max(*n),
        Node::Concat(items) | Node::Alt(items) => {
            for n in items {
                max_backref(n, out);
            }
        }
        Node::Group(_, inner)
        | Node::Repeat(inner, _, _, _)
        | Node::Look(_, inner)
        | Node::LookBehind(_, inner)
        | Node::Modifier { inner, .. } => max_backref(inner, out),
        _ => {}
    }
}

/// Replace each `\k<name>` (`Node::NamedBackref`) with the numeric `Backref` of its group. Names are
/// validated before this runs, so an unknown name resolves to group 0 (never matches), harmlessly.
/// Reject same-name capture groups that could both match (i.e. live in the same concatenation);
/// duplicates spread across different alternation branches are allowed (ES2025).
fn validate_group_names(node: &Node, names: &[(String, usize)]) -> Result<(), String> {
    collect_group_names(node, names)?;
    Ok(())
}

fn collect_group_names(
    node: &Node,
    names: &[(String, usize)],
) -> Result<std::collections::HashSet<String>, String> {
    use std::collections::HashSet;
    match node {
        Node::Group(idx, inner) => {
            let mut s = collect_group_names(inner, names)?;
            if let Some(idx) = idx {
                if let Some((name, _)) = names.iter().find(|(_, i)| i == idx) {
                    if !s.insert(name.clone()) {
                        return Err(format!("duplicate group name {name}"));
                    }
                }
            }
            Ok(s)
        }
        Node::Look(_, inner) | Node::LookBehind(_, inner) | Node::Repeat(inner, _, _, _) => {
            collect_group_names(inner, names)
        }
        Node::Modifier { inner, .. } => collect_group_names(inner, names),
        Node::Concat(children) => {
            let mut all = HashSet::new();
            for c in children {
                for n in collect_group_names(c, names)? {
                    if !all.insert(n.clone()) {
                        return Err(format!("duplicate group name {n}"));
                    }
                }
            }
            Ok(all)
        }
        Node::Alt(branches) => {
            let mut union = HashSet::new();
            for b in branches {
                union.extend(collect_group_names(b, names)?);
            }
            Ok(union)
        }
        _ => Ok(std::collections::HashSet::new()),
    }
}

fn resolve_named_backrefs(node: &mut Node, names: &[(String, usize)]) {
    match node {
        Node::NamedBackref(name) => {
            let idxs: Vec<usize> = names
                .iter()
                .filter(|(n, _)| n == name)
                .map(|(_, i)| *i)
                .collect();
            *node = match idxs.len() {
                0 => Node::Backref(0),
                1 => Node::Backref(idxs[0]),
                _ => Node::BackrefAlt(idxs),
            };
        }
        Node::Concat(v) | Node::Alt(v) => {
            v.iter_mut().for_each(|n| resolve_named_backrefs(n, names))
        }
        Node::Group(_, inner)
        | Node::Repeat(inner, ..)
        | Node::Look(_, inner)
        | Node::LookBehind(_, inner)
        | Node::Modifier { inner, .. } => resolve_named_backrefs(inner, names),
        _ => {}
    }
}

/// If `node` matches exactly one code point, return it as a `Rep` (for the `Inst::Many` fast path).
fn single_char_rep(node: &Node) -> Option<Rep> {
    match node {
        Node::Char(c) => Some(Rep::Char(*c)),
        Node::Any => Some(Rep::Any),
        Node::Class(cc) => Some(Rep::Class(Rc::new(compile_class(cc)))),
        _ => None,
    }
}

fn compile_class(cc: &CharClass) -> CharClass {
    CharClass {
        ascii: cc.ascii_mask(),
        negate: cc.negate,
        ranges: cc.ranges.clone(),
        builtins: cc.builtins.clone(),
        props: cc.props.clone(),
    }
}

// ---------------------------------------------------------------------------------------------
// Backtracking matcher
// ---------------------------------------------------------------------------------------------

/// Recursion-depth ceiling for the backtracking matcher (separate from the step budget): a long
/// input against a greedy quantifier recurses once per consumed char, which would overflow the
/// native stack on big inputs.
const MAX_MATCH_DEPTH: u32 = 3000;

fn find_ascii_literal(
    subject: &[u8],
    start: usize,
    pattern: &AsciiLiteral,
    sticky: bool,
) -> Option<(usize, usize)> {
    let literal = &pattern.bytes;
    if start > subject.len() || literal.len() > subject.len().saturating_sub(start) {
        return None;
    }
    if pattern.start && start != 0 {
        return None;
    }
    // Both operands are ASCII, so legacy and Unicode folding agree.
    let matches_at = |at: usize| {
        let candidate = &subject[at..at + literal.len()];
        if pattern.ignore_case {
            candidate.eq_ignore_ascii_case(literal)
        } else {
            candidate == &**literal
        }
    };
    if pattern.end {
        let at = subject.len() - literal.len();
        return ((!sticky && !pattern.start || at == start) && matches_at(at))
            .then_some((at, subject.len()));
    }
    if sticky || pattern.start {
        return matches_at(start).then_some((start, start + literal.len()));
    }
    let mut from = start;
    while from + literal.len() <= subject.len() {
        let found = if pattern.ignore_case && literal[0].is_ascii_alphabetic() {
            from + subject[from..]
                .iter()
                .position(|b| b.eq_ignore_ascii_case(&literal[0]))?
        } else {
            subject.find_byte(from, literal[0])?
        };
        if found + literal.len() > subject.len() {
            return None;
        }
        if matches_at(found) {
            return Some((found, found + literal.len()));
        }
        from = found + 1;
    }
    None
}

/// The matcher's view of a subject: element `i` as a code point / code unit. Monomorphized for
/// bytes (an ASCII subject — the common case, matched with no `Vec<u32>` materialization at all)
/// and for wide elements (anything non-ASCII).
pub trait ReInput: Copy {
    fn len(&self) -> usize;
    fn at(&self, i: usize) -> u32;

    #[inline]
    fn matches_bytes(&self, from: usize, bytes: &[u8]) -> bool {
        bytes.len() <= self.len() - from
            && bytes
                .iter()
                .enumerate()
                .all(|(k, &b)| self.at(from + k) == u32::from(b))
    }

    #[inline]
    fn find_byte(&self, mut from: usize, byte: u8) -> Option<usize> {
        while from < self.len() {
            if self.at(from) == byte as u32 {
                return Some(from);
            }
            from += 1;
        }
        None
    }
}

impl ReInput for &[u8] {
    #[inline]
    fn matches_bytes(&self, from: usize, bytes: &[u8]) -> bool {
        self[from..].starts_with(bytes)
    }
    #[inline(always)]
    fn len(&self) -> usize {
        <[u8]>::len(self)
    }
    #[inline(always)]
    fn at(&self, i: usize) -> u32 {
        self[i] as u32
    }

    #[inline]
    fn find_byte(&self, from: usize, byte: u8) -> Option<usize> {
        let bytes = self.get(from..)?;
        #[cfg(target_arch = "x86_64")]
        let (from, bytes) = {
            // SSE2 is baseline on x86-64. Every unaligned load is wholly
            // contained in its chunk, including the last full vector.
            use std::arch::x86_64::*;
            let mut blocks = bytes.chunks_exact(16);
            unsafe {
                let needle = _mm_set1_epi8(byte as i8);
                for (index, block) in blocks.by_ref().enumerate() {
                    let input = _mm_loadu_si128(block.as_ptr().cast());
                    let mask = _mm_movemask_epi8(_mm_cmpeq_epi8(input, needle));
                    if mask != 0 {
                        return Some(from + index * 16 + mask.trailing_zeros() as usize);
                    }
                }
            }
            let tail = blocks.remainder();
            (from + bytes.len() - tail.len(), tail)
        };
        let repeated = u64::from_ne_bytes([byte; 8]);
        let low_bits = 0x0101_0101_0101_0101u64;
        let high_bits = 0x8080_8080_8080_8080u64;
        let mut chunks = bytes.chunks_exact(8);
        for (chunk_index, chunk) in chunks.by_ref().enumerate() {
            let word = u64::from_ne_bytes(chunk.try_into().unwrap());
            let different = word ^ repeated;
            if different.wrapping_sub(low_bits) & !different & high_bits != 0 {
                if let Some(offset) = chunk.iter().position(|candidate| *candidate == byte) {
                    return Some(from + chunk_index * 8 + offset);
                }
            }
        }
        let tail_start = from + bytes.len() - chunks.remainder().len();
        chunks
            .remainder()
            .iter()
            .position(|candidate| *candidate == byte)
            .map(|offset| tail_start + offset)
    }
}

impl ReInput for &[u32] {
    #[inline(always)]
    fn len(&self) -> usize {
        <[u32]>::len(self)
    }
    #[inline(always)]
    fn at(&self, i: usize) -> u32 {
        self[i]
    }
}

struct Matcher<I: ReInput> {
    input: I,
    caps: Vec<Option<usize>>,
    marks: Vec<Option<usize>>,
    steps: u64,
    depth: u32,
    /// Matching direction: a lookbehind body (compiled from the reversed AST) consumes leftward.
    back: bool,
    /// `(icase, multiline, dotall)` stack — the base flags, plus an entry per active `(?ims-ims:…)`
    /// inline-modifier group. Reads use the top; the group's Push/Pop instructions undo on backtrack.
    flags: Vec<(bool, bool, bool)>,
    /// Unicode mode (`u`/`v`): case-insensitive matching uses full case folding instead of the
    /// legacy Canonicalize (simple uppercase, never folding non-ASCII to ASCII).
    unicode: bool,
}

impl<I: ReInput> Matcher<I> {
    #[inline(always)]
    fn icase(&self) -> bool {
        self.flags.last().unwrap().0
    }
    #[inline(always)]
    fn multiline(&self) -> bool {
        self.flags.last().unwrap().1
    }
    #[inline(always)]
    fn dotall(&self) -> bool {
        self.flags.last().unwrap().2
    }
    /// Compare two subject/pattern code points under the active case rules.
    #[inline(always)]
    fn eqc_uu(&self, a: u32, b: u32) -> bool {
        if a == b {
            return true;
        }
        if self.icase() {
            let (ca, cb) = match (char::from_u32(a), char::from_u32(b)) {
                (Some(x), Some(y)) => (x, y),
                _ => return false, // lone surrogates have no case
            };
            if self.unicode {
                // Full case folding via the generated orbit table (ſ≡s, ΐ≡ΐ, K≡k, ...).
                return fold_canon(ca as u32) == fold_canon(cb as u32);
            }
            return canonicalize_legacy(ca) == canonicalize_legacy(cb);
        }
        false
    }

    /// The next element to consume and the position after it, honouring the match direction.
    #[inline(always)]
    fn step(&self, pos: usize) -> Option<(u32, usize)> {
        if self.back {
            if pos > 0 {
                Some((self.input.at(pos - 1), pos - 1))
            } else {
                None
            }
        } else if pos < self.input.len() {
            Some((self.input.at(pos), pos + 1))
        } else {
            None
        }
    }

    #[inline(always)]
    fn rep_matches(&self, rep: &Rep, c: u32) -> bool {
        match rep {
            Rep::Char(ch) => self.eqc_uu(c, *ch),
            Rep::Any => self.dotall() || !is_line_terminator_u32(c),
            Rep::Class(cc) => cc.matches(c, self.icase(), self.unicode),
        }
    }

    /// Conservative viability test for the continuation at `pc` and `pos`.
    ///
    /// `Some(false)` proves that its first consuming instruction cannot match here; `Some(true)`
    /// is only a possible match, and `None` means stateful bytecode prevented a proof. Lazy
    /// quantifiers use this to skip impossible retry positions without changing match order.
    fn continuation_viable(
        &self,
        prog: &[Inst],
        mut pc: usize,
        pos: usize,
        mut budget: usize,
        mut tainted_groups: u128,
    ) -> Option<bool> {
        while budget > 0 {
            budget -= 1;
            match &prog[pc] {
                Inst::Char(expected) => {
                    return Some(
                        self.step(pos)
                            .is_some_and(|(found, _)| self.eqc_uu(found, *expected)),
                    );
                }
                Inst::Any => {
                    return Some(self.step(pos).is_some_and(|(found, _)| {
                        self.dotall() || !is_line_terminator_u32(found)
                    }));
                }
                Inst::Class(class) => {
                    return Some(self.step(pos).is_some_and(|(found, _)| {
                        class.matches(found, self.icase(), self.unicode)
                    }));
                }
                Inst::Many { rep, min, .. } => {
                    let matches_here = self
                        .step(pos)
                        .is_some_and(|(found, _)| self.rep_matches(rep, found));
                    if *min > 0 || matches_here {
                        return Some(matches_here);
                    }
                    pc += 1;
                }
                Inst::Backref(group) => {
                    let group = *group;
                    if group >= 128 || tainted_groups & (1u128 << group) != 0 {
                        return None;
                    }
                    if group == 0 || 2 * group + 1 >= self.caps.len() {
                        pc += 1;
                        continue;
                    }
                    match (self.caps[2 * group], self.caps[2 * group + 1]) {
                        (Some(a), Some(b)) if a != b => {
                            let first =
                                self.input
                                    .at(if self.back { a.max(b) - 1 } else { a.min(b) });
                            return Some(
                                self.step(pos)
                                    .is_some_and(|(found, _)| self.eqc_uu(found, first)),
                            );
                        }
                        _ => {
                            pc += 1; // an empty or unset backreference consumes nothing
                        }
                    }
                }
                Inst::BackrefAlt(groups) => {
                    if groups
                        .iter()
                        .any(|&group| group >= 128 || tainted_groups & (1u128 << group) != 0)
                    {
                        return None;
                    }
                    let captured = groups.iter().copied().find_map(|group| {
                        match (self.caps[2 * group], self.caps[2 * group + 1]) {
                            (Some(a), Some(b)) => Some((a.min(b), a.max(b))),
                            _ => None,
                        }
                    });
                    match captured {
                        Some((a, b)) if a != b => {
                            let first = self.input.at(if self.back { b - 1 } else { a });
                            return Some(
                                self.step(pos)
                                    .is_some_and(|(found, _)| self.eqc_uu(found, first)),
                            );
                        }
                        _ => pc += 1,
                    }
                }
                Inst::AssertStart => {
                    if pos != 0
                        && !(self.multiline() && is_line_terminator_u32(self.input.at(pos - 1)))
                    {
                        return Some(false);
                    }
                    pc += 1;
                }
                Inst::AssertEnd => {
                    if pos != self.input.len()
                        && !(self.multiline() && is_line_terminator_u32(self.input.at(pos)))
                    {
                        return Some(false);
                    }
                    pc += 1;
                }
                Inst::WordBoundary(want) => {
                    let before =
                        pos > 0 && is_word_ic(self.input.at(pos - 1), self.icase(), self.unicode);
                    let after = pos < self.input.len()
                        && is_word_ic(self.input.at(pos), self.icase(), self.unicode);
                    if (before != after) != *want {
                        return Some(false);
                    }
                    pc += 1;
                }
                Inst::Jmp(target) => pc = *target,
                Inst::Split(a, b) => {
                    let left = self.continuation_viable(prog, *a, pos, budget, tainted_groups);
                    let right = self.continuation_viable(prog, *b, pos, budget, tainted_groups);
                    return match (left, right) {
                        (Some(false), Some(false)) => Some(false),
                        (Some(true), _) | (_, Some(true)) => Some(true),
                        _ => None,
                    };
                }
                Inst::Match => return Some(true),
                // Capture writes do not themselves consume input. Keep walking, but remember
                // which groups have changed so a following backreference never consults stale
                // state. This is especially valuable for `.*?\k` continuations: the compiler's
                // group-end Save no longer hides the backreference's first-character filter.
                Inst::Save(slot) => {
                    let group = *slot / 2;
                    if group >= 128 {
                        return None;
                    }
                    tainted_groups |= 1u128 << group;
                    pc += 1;
                }
                Inst::ClearCaps(lo, hi) => {
                    if *hi >= 128 {
                        return None;
                    }
                    for group in *lo..=*hi {
                        tainted_groups |= 1u128 << group;
                    }
                    pc += 1;
                }
                Inst::SetMark(_) => pc += 1,
                // These affect the next predicate or can branch on mutable state.
                Inst::Look { .. }
                | Inst::LookBehind { .. }
                | Inst::PushFlags(..)
                | Inst::PopFlags
                | Inst::CheckProgress(_) => return None,
            }
        }
        None
    }

    fn run(&mut self, prog: &[Inst], pc: usize, pos: usize) -> bool {
        if self.depth > MAX_MATCH_DEPTH || self.steps > STEP_LIMIT {
            self.steps = STEP_LIMIT + 1;
            return false;
        }
        self.depth += 1;
        let r = self.run_inner(prog, pc, pos);
        self.depth -= 1;
        r
    }

    fn run_inner(&mut self, prog: &[Inst], mut pc: usize, mut pos: usize) -> bool {
        // Straight-line regexp bytecode is overwhelmingly common. Execute it iteratively and
        // reserve Rust recursion for genuine backtracking points and state that needs rollback.
        // Besides avoiding a host call per character, this keeps the semantic step budget exact.
        loop {
            self.steps += 1;
            if self.steps > STEP_LIMIT {
                return false;
            }
            match &prog[pc] {
                Inst::Match => return true,
                Inst::Char(c) => match self.step(pos) {
                    Some((e, next)) if self.eqc_uu(e, *c) => {
                        pc += 1;
                        pos = next;
                        continue;
                    }
                    _ => return false,
                },
                Inst::Any => match self.step(pos) {
                    Some((e, next)) if self.dotall() || !is_line_terminator_u32(e) => {
                        pc += 1;
                        pos = next;
                        continue;
                    }
                    _ => return false,
                },
                Inst::Class(cc) => match self.step(pos) {
                    Some((e, next)) if cc.matches(e, self.icase(), self.unicode) => {
                        pc += 1;
                        pos = next;
                        continue;
                    }
                    _ => return false,
                },
                Inst::Save(slot) => {
                    let slot = *slot;
                    // At the root of an attempt there is no caller to roll
                    // back to. The scan clears all slots before its next try.
                    if self.depth == 1 {
                        self.caps[slot] = Some(pos);
                        pc += 1;
                        continue;
                    }
                    let old = self.caps[slot];
                    self.caps[slot] = Some(pos);
                    return if self.run(prog, pc + 1, pos) {
                        true
                    } else {
                        self.caps[slot] = old;
                        false
                    };
                }
                Inst::Split(a, b) => {
                    let (a, b) = (*a, *b);
                    // When the alternatives start with different literals
                    // at most one can succeed. Stay in the current frame.
                    if let (Inst::Char(x), Inst::Char(y)) = (&prog[a], &prog[b]) {
                        if x != y && !self.icase() {
                            let Some((c, next)) = self.step(pos) else {
                                return false;
                            };
                            pc = if c == *x {
                                a + 1
                            } else if c == *y {
                                b + 1
                            } else {
                                return false;
                            };
                            self.steps += 1;
                            pos = next;
                            continue;
                        }
                    }
                    return self.run(prog, a, pos) || self.run(prog, b, pos);
                }
                Inst::SetMark(id) => {
                    let id = *id;
                    let old = self.marks[id];
                    self.marks[id] = Some(pos);
                    return if self.run(prog, pc + 1, pos) {
                        true
                    } else {
                        self.marks[id] = old;
                        false
                    };
                }
                Inst::CheckProgress(id) => {
                    if self.marks[*id] == Some(pos) {
                        return false;
                    } else {
                        pc += 1;
                        continue;
                    }
                }
                Inst::Many {
                    rep,
                    min,
                    max,
                    greedy,
                } => {
                    let (min, max, greedy) = (*min, *max, *greedy);
                    // A lazy repeat can finish at its minimum. Scanning the full
                    // suffix first makes repeated short matches quadratic.
                    let room = if self.back {
                        pos
                    } else {
                        self.input.len() - pos
                    };
                    let limit = max.unwrap_or(room).min(room);
                    if min > limit {
                        return false;
                    }
                    let cap = if greedy { limit } else { min };
                    let back = self.back;
                    let idx = |k: usize| if back { pos - 1 - k } else { pos + k };
                    let mut avail = 0;
                    // Hoist the active flags and class dispatch out of the
                    // ASCII run. Resume the ordinary predicate at a wide element.
                    if let Rep::Class(class) = rep {
                        if !self.icase() && class.props.is_empty() {
                            let bits = class.ascii;
                            while avail < cap {
                                let c = self.input.at(idx(avail));
                                if c >= 128 || bits[(c >> 6) as usize] & (1 << (c & 63)) == 0 {
                                    break;
                                }
                                avail += 1;
                            }
                        }
                    }
                    while avail < cap && self.rep_matches(rep, self.input.at(idx(avail))) {
                        avail += 1;
                    }
                    self.steps += avail as u64;
                    if self.steps > STEP_LIMIT || avail < min {
                        return false;
                    }
                    // A fixed count has no alternatives. A greedy run also
                    // cannot give back a character to a disjoint literal,
                    // even across capture boundaries.
                    let disjoint_literal = || {
                        let mut next = pc + 1;
                        while matches!(prog.get(next), Some(Inst::Save(_))) {
                            next += 1;
                        }
                        let excludes = |at| matches!(prog.get(at), Some(Inst::Char(c)) if !self.rep_matches(rep, *c));
                        match prog.get(next) {
                            Some(Inst::Split(a, b)) => excludes(*a) && excludes(*b),
                            _ => excludes(next),
                        }
                    };
                    if min == limit
                        || (greedy && (avail == min || (!self.icase() && disjoint_literal())))
                    {
                        pos = if back { pos - avail } else { pos + avail };
                        pc += 1;
                        continue;
                    }
                    // Backtrack the count (greedy: high→min; lazy: min→high), recursing only on the
                    // continuation, so a run of N characters costs O(N) here plus one match per attempt.
                    let cont = |m: &mut Self, n: usize| {
                        let p = if m.back { pos - n } else { pos + n };
                        m.run(prog, pc + 1, p)
                    };
                    if greedy {
                        let mut n = avail;
                        loop {
                            if cont(self, n) {
                                return true;
                            }
                            if self.steps > STEP_LIMIT || n == min {
                                return false;
                            }
                            n -= 1;
                        }
                    } else {
                        let mut n = min;
                        loop {
                            let candidate = if self.back { pos - n } else { pos + n };
                            if self.continuation_viable(prog, pc + 1, candidate, 16, 0)
                                != Some(false)
                                && cont(self, n)
                            {
                                return true;
                            }
                            self.steps += 1;
                            if self.steps > STEP_LIMIT
                                || n == limit
                                || !self.rep_matches(rep, self.input.at(idx(n)))
                            {
                                return false;
                            }
                            n += 1;
                        }
                    }
                }
                Inst::PushFlags(i, m, s) => {
                    let cur = *self.flags.last().unwrap();
                    let new = (i.unwrap_or(cur.0), m.unwrap_or(cur.1), s.unwrap_or(cur.2));
                    self.flags.push(new);
                    return if self.run(prog, pc + 1, pos) {
                        true
                    } else {
                        self.flags.pop();
                        false
                    };
                }
                Inst::PopFlags => {
                    let popped = self.flags.pop().unwrap();
                    return if self.run(prog, pc + 1, pos) {
                        true
                    } else {
                        self.flags.push(popped);
                        false
                    };
                }
                Inst::Jmp(t) => {
                    pc = *t;
                    continue;
                }
                Inst::AssertStart => {
                    let ok = pos == 0
                        || (self.multiline() && is_line_terminator_u32(self.input.at(pos - 1)));
                    if !ok {
                        return false;
                    }
                    pc += 1;
                    continue;
                }
                Inst::AssertEnd => {
                    let ok = pos == self.input.len()
                        || (self.multiline() && is_line_terminator_u32(self.input.at(pos)));
                    if !ok {
                        return false;
                    }
                    pc += 1;
                    continue;
                }
                Inst::WordBoundary(want) => {
                    let (icase, unicode) = (self.icase(), self.unicode);
                    let before = pos > 0 && is_word_ic(self.input.at(pos - 1), icase, unicode);
                    let after =
                        pos < self.input.len() && is_word_ic(self.input.at(pos), icase, unicode);
                    let boundary = before != after;
                    if boundary != *want {
                        return false;
                    }
                    pc += 1;
                    continue;
                }
                Inst::Backref(g) => {
                    let g = *g;
                    if g == 0 || 2 * g + 1 >= self.caps.len() {
                        pc += 1; // invalid group: matches empty
                        continue;
                    }
                    match (self.caps[2 * g], self.caps[2 * g + 1]) {
                        (Some(a), Some(b)) => {
                            let (a, b) = (a.min(b), a.max(b));
                            let n = b - a;
                            let start = if self.back {
                                if pos < n {
                                    return false;
                                }
                                pos - n
                            } else {
                                if pos + n > self.input.len() {
                                    return false;
                                }
                                pos
                            };
                            if !(0..n).all(|index| {
                                self.eqc_uu(self.input.at(start + index), self.input.at(a + index))
                            }) {
                                return false;
                            }
                            pos = if self.back { pos - n } else { pos + n };
                            pc += 1;
                            continue;
                        }
                        _ => {
                            pc += 1; // unset group matches empty
                            continue;
                        }
                    }
                }
                Inst::BackrefAlt(idxs) => {
                    // At most one same-named group can have captured; match through that one.
                    let g = idxs.iter().copied().find(|&g| {
                        2 * g + 1 < self.caps.len()
                            && self.caps[2 * g].is_some()
                            && self.caps[2 * g + 1].is_some()
                    });
                    match g {
                        None => {
                            pc += 1; // no group captured: matches empty
                            continue;
                        }
                        Some(g) => {
                            let (a, b) = (self.caps[2 * g].unwrap(), self.caps[2 * g + 1].unwrap());
                            let (a, b) = (a.min(b), a.max(b));
                            let n = b - a;
                            let start = if self.back {
                                if pos < n {
                                    return false;
                                }
                                pos - n
                            } else {
                                if pos + n > self.input.len() {
                                    return false;
                                }
                                pos
                            };
                            if !(0..n).all(|index| {
                                self.eqc_uu(self.input.at(start + index), self.input.at(a + index))
                            }) {
                                return false;
                            }
                            pos = if self.back { pos - n } else { pos + n };
                            pc += 1;
                            continue;
                        }
                    }
                }
                Inst::ClearCaps(lo, hi) => {
                    let (lo, hi) = (*lo, *hi);
                    let saved: Vec<Option<usize>> = self.caps[2 * lo..2 * hi + 2].to_vec();
                    for slot in &mut self.caps[2 * lo..2 * hi + 2] {
                        *slot = None;
                    }
                    return if self.run(prog, pc + 1, pos) {
                        true
                    } else {
                        self.caps[2 * lo..2 * hi + 2].copy_from_slice(&saved);
                        false
                    };
                }
                Inst::Look { negate, prog: sub } | Inst::LookBehind { negate, prog: sub } => {
                    let saved = self.caps.clone();
                    // Each assertion sets its own direction, even inside another lookaround.
                    let behind = matches!(prog[pc], Inst::LookBehind { .. });
                    let saved_back = std::mem::replace(&mut self.back, behind);
                    let matched = self.run(sub, 0, pos);
                    self.back = saved_back;
                    if *negate {
                        self.caps = saved;
                        return !matched && self.run(prog, pc + 1, pos);
                    }
                    // Positive captures are visible to the continuation, but must be discarded
                    // if we backtrack past the assertion.
                    if matched && self.run(prog, pc + 1, pos) {
                        return true;
                    }
                    self.caps = saved;
                    return false;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// `v`-flag (unicodeSets) character classes: ClassSetExpressions are evaluated at parse time into
// a concrete set of code-point ranges plus a set of multi-code-point strings.
// ---------------------------------------------------------------------------------------------

/// A `v`-mode class set: sorted, disjoint code-point ranges plus multi-code-point strings.
#[derive(Default, Clone)]
struct ClassSet {
    ranges: Vec<(u32, u32)>,
    // JavaScript strings can include isolated surrogates, which Rust char excludes.
    strings: Vec<Vec<u32>>,
}

impl ClassSet {
    fn normalize(&mut self) {
        self.ranges.sort_unstable();
        let mut out: Vec<(u32, u32)> = Vec::with_capacity(self.ranges.len());
        for &(lo, hi) in &self.ranges {
            if let Some(last) = out.last_mut() {
                if lo <= last.1.saturating_add(1) {
                    last.1 = last.1.max(hi);
                    continue;
                }
            }
            out.push((lo, hi));
        }
        self.ranges = out;
        self.strings.sort();
        self.strings.dedup();
    }

    /// Close character ranges under the matcher's case equivalence *before*
    /// complement, intersection or subtraction. Only the table's nontrivial
    /// orbits need checking, even for a range spanning all of Unicode.
    /// String alternatives use one representative per element for set comparisons.
    fn folded(mut self, ignore_case: bool) -> Self {
        if !ignore_case {
            return self;
        }
        let original = self.ranges.len();
        for orbit in crate::regex_fold::FOLD_ORBITS.chunk_by(|a, b| a.0 == b.0) {
            let contains = |&(_, point): &(u32, u32)| {
                let ranges = &self.ranges[..original];
                let k = ranges.partition_point(|&(_, hi)| hi < point);
                ranges.get(k).is_some_and(|&(lo, _)| lo <= point)
            };
            if orbit.iter().any(contains) && !orbit.iter().all(contains) {
                self.ranges
                    .extend(orbit.iter().map(|&(_, point)| (point, point)));
            }
        }
        for point in self.strings.iter_mut().flatten() {
            *point = fold_canon(*point);
        }
        self.normalize();
        self
    }

    fn union(mut self, other: ClassSet) -> ClassSet {
        self.ranges.extend(other.ranges);
        self.strings.extend(other.strings);
        self.normalize();
        self
    }

    fn intersect(mut self, other: ClassSet) -> ClassSet {
        let mut ranges = Vec::new();
        for &(a, b) in &self.ranges {
            for &(c, d) in &other.ranges {
                let lo = a.max(c);
                let hi = b.min(d);
                if lo <= hi {
                    ranges.push((lo, hi));
                }
            }
        }
        self.strings.retain(|s| other.strings.contains(s));
        self.ranges = ranges;
        self.normalize();
        self
    }

    fn subtract(mut self, other: ClassSet) -> ClassSet {
        let mut ranges = self.ranges.clone();
        for &(c, d) in &other.ranges {
            let mut next = Vec::with_capacity(ranges.len() + 1);
            for &(a, b) in &ranges {
                if d < a || c > b {
                    next.push((a, b));
                    continue;
                }
                if a < c {
                    next.push((a, c - 1));
                }
                if b > d {
                    next.push((d + 1, b));
                }
            }
            ranges = next;
        }
        self.strings.retain(|s| !other.strings.contains(s));
        self.ranges = ranges;
        self.normalize();
        self
    }

    /// Complement over the full code-point space. A set containing strings may not be negated.
    fn complement(mut self) -> Result<ClassSet, String> {
        if !self.strings.is_empty() {
            return Err("cannot negate a class set containing strings".into());
        }
        self.normalize();
        let mut out = Vec::new();
        let mut next = 0u32;
        for &(lo, hi) in &self.ranges {
            if lo > next {
                out.push((next, lo - 1));
            }
            next = hi.saturating_add(1);
        }
        if next <= 0x10FFFF {
            out.push((next, 0x10FFFF));
        }
        self.ranges = out;
        Ok(self)
    }

    fn from_cp(c: u32) -> ClassSet {
        ClassSet {
            ranges: vec![(c, c)],
            strings: Vec::new(),
        }
    }
}

/// The concrete ranges of a `\d`/`\w`/`\s` class escape (for `v`-mode set arithmetic).
fn builtin_class_set(b: char, ignore_case: bool) -> ClassSet {
    let base = match b.to_ascii_lowercase() {
        'd' => vec![(0x30, 0x39)],
        'w' => vec![(0x30, 0x39), (0x41, 0x5A), (0x5F, 0x5F), (0x61, 0x7A)],
        's' => {
            let mut r = vec![
                (0x09, 0x0D),
                (0x20, 0x20),
                (0x85, 0x85),
                (0xA0, 0xA0),
                (0x1680, 0x1680),
                (0x2000, 0x200A),
                (0x2028, 0x2029),
                (0x202F, 0x202F),
                (0x205F, 0x205F),
                (0x3000, 0x3000),
                (0xFEFF, 0xFEFF),
            ];
            r.sort_unstable();
            r
        }
        _ => Vec::new(),
    };
    let mut set = ClassSet {
        ranges: base,
        strings: Vec::new(),
    };
    if b.is_ascii_uppercase() {
        set = set.folded(ignore_case).complement().unwrap();
    }
    set
}

/// The derivable Unicode "properties of strings" (UTS #51 definitions built from the bundled
/// emoji binary-property tables). The RGI_* curated lists are not derivable and stay unsupported.
fn property_of_strings(name: &str) -> Option<ClassSet> {
    let ranges_of = |prop: &str| -> Vec<(u32, u32)> {
        crate::unicode_props::lookup(prop, None)
            .map(|r| r.to_vec())
            .unwrap_or_default()
    };
    match name {
        "Basic_Emoji" => {
            // Emoji_Presentation singletons, plus (Emoji minus Emoji_Presentation) + FE0F.
            let ep = ClassSet {
                ranges: ranges_of("Emoji_Presentation"),
                strings: Vec::new(),
            };
            let emoji = ClassSet {
                ranges: ranges_of("Emoji"),
                strings: Vec::new(),
            };
            let text_only = emoji.subtract(ep.clone());
            let mut strings = Vec::new();
            for &(lo, hi) in &text_only.ranges {
                for u in lo..=hi {
                    strings.push(vec![u, 0xFE0F]);
                }
            }
            let mut set = ep;
            set.strings = strings;
            set.normalize();
            Some(set)
        }
        "Emoji_Keycap_Sequence" => {
            let mut strings = Vec::new();
            for c in "#*0123456789".chars() {
                strings.push(vec![c as u32, 0xFE0F, 0x20E3]);
            }
            Some(ClassSet {
                ranges: Vec::new(),
                strings,
            })
        }
        "RGI_Emoji_Modifier_Sequence" => {
            let bases = ranges_of("Emoji_Modifier_Base");
            let mut strings = Vec::new();
            for &(lo, hi) in &bases {
                for u in lo..=hi {
                    for m in 0x1F3FB..=0x1F3FF {
                        strings.push(vec![u, m]);
                    }
                }
            }
            Some(ClassSet {
                ranges: Vec::new(),
                strings,
            })
        }
        "RGI_Emoji_Flag_Sequence" => Some(ClassSet {
            ranges: Vec::new(),
            strings: crate::regex_emoji::RGI_FLAG_SEQUENCES
                .iter()
                .map(|s| s.chars().map(u32::from).collect())
                .collect(),
        }),
        "RGI_Emoji_ZWJ_Sequence" => Some(ClassSet {
            ranges: Vec::new(),
            strings: crate::regex_emoji::RGI_ZWJ_SEQUENCES
                .iter()
                .map(|s| s.chars().map(u32::from).collect())
                .collect(),
        }),
        "RGI_Emoji" => {
            // The union table: single code points join the ranges, sequences the strings.
            let mut set = ClassSet {
                ranges: Vec::new(),
                strings: Vec::new(),
            };
            for s in crate::regex_emoji::RGI_EMOJI_ALL {
                let cs: Vec<u32> = s.chars().map(u32::from).collect();
                if cs.len() == 1 {
                    set.ranges.push((cs[0], cs[0]));
                } else {
                    set.strings.push(cs);
                }
            }
            set.normalize();
            Some(set)
        }
        "RGI_Emoji_Tag_Sequence" => {
            // The three RGI tag sequences: england, scotland, wales.
            let mk = |tags: &str| {
                let mut v = vec![0x1F3F4];
                for c in tags.chars() {
                    v.push(0xE0000 + c as u32);
                }
                v.push(0xE007F);
                v
            };
            Some(ClassSet {
                ranges: Vec::new(),
                strings: vec![mk("gbeng"), mk("gbsct"), mk("gbwls")],
            })
        }
        _ => None,
    }
}

/// A `\q{...}` alternative: a single char joins the ranges; longer sequences join the strings.
fn push_q_alternative(set: &mut ClassSet, alt: Vec<u32>) {
    match alt.len() {
        0 => set.strings.push(Vec::new()),
        1 => set.ranges.push((alt[0], alt[0])),
        _ => set.strings.push(alt),
    }
}

/// Compile a computed class set: an alternation of its strings (longest first, so the greedy
/// match prefers the longest sequence) plus a plain range class. Both operate on the same u32
/// code points as ReText, including unmatched UTF-16 surrogates.
fn class_set_to_node(mut set: ClassSet) -> Node {
    set.normalize();
    let class = Node::Class(CharClass {
        ascii: [0; 2],
        negate: false,
        ranges: set.ranges,
        builtins: Vec::new(),
        props: Vec::new(),
    });
    if set.strings.is_empty() {
        return class;
    }
    let mut strings = set.strings;
    strings.sort_by_key(|b| std::cmp::Reverse(b.len()));
    let mut alts: Vec<Node> = strings
        .into_iter()
        .map(|cs| {
            if cs.is_empty() {
                Node::Empty
            } else {
                Node::Concat(cs.into_iter().map(Node::Char).collect())
            }
        })
        .collect();
    alts.push(class);
    Node::Group(None, Box::new(Node::Alt(alts)))
}

#[cfg(test)]
mod internal_engine_diagnostics {
    #[test]
    fn unused_literals_still_report_all_early_errors() {
        for literal in [
            "/(/",
            "/[z-a]/",
            "/x/gg",
            "/x/uv",
            "/x/z",
            "/\\2/u",
            "/(?<a>x)\\k<b>/u",
            "/(?<a>x)(?<a>y)/u",
            "/(?:ab){1001}/",
        ] {
            let source = format!("function unused() {{ return {literal}; }}");
            assert!(
                crate::parser::parse_script(&source, false).is_err(),
                "{literal}"
            );
        }
        for literal in [
            "/a{1001}/",
            "/(?:ab){2,4}/",
            "/(?<a>x)\\k<a>/u",
            "/[a-z]/gi",
            "/(?<a>x)|(?<a>y)/u",
            "/[\\p{ASCII}&&\\p{Letter}]/v",
        ] {
            let source = format!("function unused() {{ return {literal}; }}");
            assert!(
                crate::parser::parse_script(&source, false).is_ok(),
                "{literal}"
            );
        }
    }

    #[test]
    fn escaped_open_bracket_patterns_compile() {
        for pattern in [r"\s*([+>~\s])\s*([a-zA-Z#.*:\[])", r"^[\s[]?shapgvba"] {
            super::Regex::new(pattern, "g")
                .unwrap_or_else(|error| panic!("internal matcher rejected {pattern:?}: {error}"));
        }
    }

    #[test]
    fn legacy_identity_escaped_punctuation_compiles() {
        super::Regex::new(r#"(^|[^\\])\"\\\/Qngr\((-?[0-9]+)\)\\\/\""#, "g")
            .expect("internal matcher should accept legacy identity escapes");
    }

    #[test]
    fn ascii_class_masks_agree_with_general_membership() {
        for pattern in [
            r"[]",
            r"[^]",
            r"[\x00-\x7f]",
            r"[^@-~]",
            r"[?-@]",
            r"[a-Ω]",
            r"[\d._]",
            r"[^\D]",
            r"\w",
            r"\W",
            r"\s",
            r"\S",
            r"[\p{Letter}0-9]",
        ] {
            let re = super::Regex::new(pattern, "u").unwrap();
            let super::Inst::Class(class) = &re.prog[1] else {
                panic!("expected character class for {pattern}");
            };
            for c in 0..=255 {
                assert_eq!(
                    class.matches(c, false, true),
                    class.matches_slow(c, false, true),
                    "{pattern} on {c}"
                );
            }
        }
        let re = super::Regex::new(r"^(?i:[a-z]+)(?-i:[a-z]+)$", "u").unwrap();
        for (s, expected) in [("KZz", true), ("KZZ", false)] {
            let text = super::ReText::new_rc(true, &s.into());
            assert_eq!(re.exec_text_shared(&text, 0).unwrap().is_some(), expected);
        }
    }

    #[test]
    fn regexp_mixed_subject_byte_boundaries_preserve_surrogate_halves() {
        for len in [0, 54, 55, 56] {
            let s = format!("{}é中🚀", "x".repeat(len));
            let units = crate::jstr::units(&s);
            let text = super::ReText::new_rc(false, &s.as_str().into());
            assert_eq!(text.wide_src.is_some(), s.len() <= 64);
            for a in 0..=units.len() {
                for b in a..=units.len() {
                    let expected = crate::jstr::from_units(&units[a..b]);
                    assert_eq!(text.slice(a, b), expected);
                    let mut buf = String::new();
                    text.append_slice(&mut buf, a, b);
                    assert_eq!(buf, expected);
                }
            }
        }
    }

    #[test]
    fn regexp_append_preserves_every_utf16_slice_boundary() {
        let units = [
            0x61, 0xd83d, 0xde80, 0xd800, 0x61, 0xdfff, 0xdbff, 0xdfff, 0x4e2d,
        ];
        let input = crate::jstr::from_units(&units).into();
        let text = super::ReText::new_rc(false, &input);
        for start in 0..=units.len() {
            for end in start..=units.len() {
                let mut output = String::from("prefix");
                text.append_slice(&mut output, start, end);
                assert_eq!(crate::jstr::units(&output[6..]), units[start..end]);
                assert_eq!(&output[6..], text.slice(start, end));
            }
        }
    }

    #[test]
    fn assertions_filter_search_starts_but_still_check_each_candidate() {
        let input = crate::lstr::LStr::from("xaa xab ab");
        let text = super::ReText::new_rc(false, &input);
        for (pattern, span) in [
            (r"\bab", Some((8, 10))),
            (r"\Bab", Some((5, 7))),
            (r"(?<=x)ab", Some((5, 7))),
            (r"(?<!x)ab", Some((8, 10))),
            (r"(?=ab)aa", None),
            (r"(?!aa)a", Some((2, 3))),
            (r"\b(?:ab|)", Some((0, 0))),
            (r"(?=x)|ab", Some((0, 0))),
        ] {
            let re = super::Regex::new(pattern, "").unwrap();
            assert_eq!(
                re.exec_text_shared(&text, 0).unwrap().and_then(|m| m[0]),
                span,
                "{pattern}"
            );
        }
        let re = super::Regex::new(r"(?=(ab))a", "y").unwrap();
        assert!(re.exec_text_shared(&text, 4).unwrap().is_none());
        let caps = re.exec_text_shared(&text, 5).unwrap().unwrap();
        assert_eq!(caps[0], Some((5, 6)));
        assert_eq!(caps[1], Some((5, 7)));
    }

    #[test]
    fn repeated_dot_respects_all_line_terminators_and_scoped_flags() {
        for separator in ["\n", "\r", "\u{2028}", "\u{2029}"] {
            let input = crate::lstr::LStr::from(format!("a{separator}b").as_str());
            let text = super::ReText::new_rc(false, &input);
            for pattern in [r"^.+$", r"^.*?b$", r"^.{3}$", r"(?=.{2})a", r"(?<=.{2})b"] {
                for (flags, matches) in [("", false), ("s", true)] {
                    let re = super::Regex::new(pattern, flags).unwrap();
                    assert_eq!(
                        re.exec_text_shared(&text, 0).unwrap().is_some(),
                        matches,
                        "{pattern}"
                    );
                }
            }
            for (pattern, flags, matches) in [(r"^(?s:.*)b", "", true), (r"^(?-s:.*)b", "s", false)]
            {
                let re = super::Regex::new(pattern, flags).unwrap();
                assert_eq!(re.exec_text_shared(&text, 0).unwrap().is_some(), matches);
            }
        }
    }

    #[test]
    fn lazy_repeat_bounds_and_reverse_backreferences() {
        let input = crate::lstr::LStr::from("ab12abX");
        let text = super::ReText::new_rc(false, &input);
        for pattern in [
            r"(?<=\1.*?(ab))X",
            r"(?<=\1.{1,2}?(ab))X",
            r"(?<=\k<t>.*?(?:(?<t>ab)|(?<t>cd)))X",
        ] {
            let re = super::Regex::new(pattern, "").unwrap();
            let m = re.exec_text_shared(&text, 0).unwrap().unwrap();
            assert_eq!(m[0], Some((6, 7)));
            assert_eq!(m[1], Some((4, 6)));
        }
        for (pattern, span) in [
            (r"^a.*?b", Some((0, 2))),
            (r"^a.{1,3}?b", None),
            (r"^a.{1,4}?b", Some((0, 6))),
            (r"^a.{0,0}?b", Some((0, 2))),
            (r"^a\d*?X", None),
        ] {
            let re = super::Regex::new(pattern, "").unwrap();
            assert_eq!(
                re.exec_text_shared(&text, 0).unwrap().and_then(|m| m[0]),
                span,
                "{pattern}"
            );
        }
    }

    #[test]
    fn guaranteed_ascii_backreference_matches() {
        let re =
            super::Regex::new(r#"^(\[) *@?([\w-]+) *([!*$^~=]*) *('?"?)(.*?)\4 *\]"#, "").unwrap();
        let input = crate::lstr::LStr::from("[glcr=fhozvg]");
        let text = super::ReText::new_rc(false, &input);
        let caps = re.exec_text_shared(&text, 0).unwrap().unwrap();
        assert_eq!(caps[0], Some((0, 13)));
    }

    #[test]
    fn capture_free_ascii_lookahead_matches() {
        let re = super::Regex::new("HF(?=;)", "i").unwrap();
        let input = crate::lstr::LStr::from("xhf;y");
        let text = super::ReText::new_rc(false, &input);
        assert_eq!(
            re.exec_text_shared(&text, 0).unwrap().unwrap()[0],
            Some((1, 3))
        );
    }

    #[test]
    fn legacy_pattern_uses_utf16_element_offsets() {
        let re = super::Regex::new(r"Qngr\((-?[0-9]+)\)", "").unwrap();
        let input = crate::lstr::LStr::from("‰Qngr(-12)");
        let text = super::ReText::new_rc(false, &input);
        let caps = re.exec_text_shared(&text, 0).unwrap().unwrap();
        assert_eq!(caps[0], Some((1, 10)));
        assert_eq!(caps[1], Some((6, 9)));
    }

    #[test]
    fn internal_literal_plan_honors_start_and_sticky() {
        let input = crate::lstr::LStr::from("xxneedle--needle");
        let text = super::ReText::new_rc(false, &input);
        let search = super::Regex::new("needle", "").unwrap();
        assert_eq!(
            search.exec_text_shared(&text, 3).unwrap().unwrap()[0],
            Some((10, 16))
        );

        let sticky = super::Regex::new("needle", "y").unwrap();
        assert!(sticky.exec_text_shared(&text, 3).unwrap().is_none());
        assert_eq!(
            sticky.exec_text_shared(&text, 10).unwrap().unwrap()[0],
            Some((10, 16))
        );
    }

    #[test]
    fn compilation_limits_cover_groups_sets_and_unrolled_assertions() {
        for (open, close, flags) in [("(", ")", ""), ("(?=", ")", ""), ("[", "]", "v")] {
            let nested = |n| format!("{}a{}", open.repeat(n), close.repeat(n));
            assert!(super::Regex::new(&nested(12), flags).is_ok());
            let pattern = nested(100_000);
            assert!(super::Regex::validate(&pattern, flags)
                .unwrap_err()
                .contains("nested too deeply"));
            assert!(super::Regex::new(&pattern, flags).is_err());
        }
        let large = "(?:(?=(?:ab){1000})){1000}";
        assert_eq!(
            super::Regex::validate(large, "").unwrap_err(),
            "regular expression too large"
        );
        assert!(super::Regex::new("(?:ab){1000}", "").is_ok());
    }
}

pub(crate) mod units;
