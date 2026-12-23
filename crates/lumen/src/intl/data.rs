//! Embedded CLDR-derived formatting data (a deliberate subset). Grown as the intl402 score climbs.

/// The (decimal, group) separators for a locale's `latn` number symbols, and the grouping sizes
/// (primary, secondary) — e.g. Indian `en-IN` groups as 3;2.
pub fn number_symbols(lang: &str, region: &str) -> (&'static str, &'static str, (usize, usize)) {
    // (decimal, group, (primary_group, secondary_group))
    match (lang, region) {
        ("en", "IN") | ("hi", _) | ("bn", "IN") | ("ta", "IN") => (".", ",", (3, 2)),
        ("ku", _)
        | ("de", _)
        | ("es", "ES")
        | ("it", _)
        | ("nl", _)
        | ("da", _)
        | ("id", _)
        | ("tr", _) => (",", ".", (3, 3)),
        // European Portuguese groups with a no-break space; Brazilian uses ".".
        ("pt", "PT") => (",", "\u{00a0}", (3, 3)),
        // Polish groups with a plain no-break space (U+00A0) and applies minimumGroupingDigits=2.
        ("pl", _) => (",", "\u{00a0}", (3, 3)),
        ("fr", _) | ("ru", _) | ("cs", _) | ("hu", _) | ("fi", _) | ("sv", _) => {
            (",", "\u{202f}", (3, 3))
        }
        ("es", _) => (",", ".", (3, 3)),
        ("pt", _) => (",", ".", (3, 3)),
        // English, Japanese, Chinese, Korean, and the default: "." decimal, "," group, 3;3.
        _ => (".", ",", (3, 3)),
    }
}

/// The localized "NaN" symbol (most locales use "NaN"; Traditional Chinese differs).
pub fn nan_symbol(lang: &str, region: &str) -> &'static str {
    match (lang, region) {
        ("zh", "TW") | ("zh", "HK") | ("zh", "MO") | ("yue", _) => "非數值",
        _ => "NaN",
    }
}

/// The four list patterns (two, start, middle, end) for a (language, type, style). Falls back to
/// English when the language is unknown. `{0}`/`{1}` are the placeholders.
pub fn list_patterns(lang: &str, kind: &str, style: &str) -> [&'static str; 4] {
    const COMMA: [&str; 4] = ["{0}, {1}", "{0}, {1}", "{0}, {1}", "{0}, {1}"];
    const SPACE: [&str; 4] = ["{0} {1}", "{0} {1}", "{0} {1}", "{0} {1}"];
    // Most unit lists here use a space for narrow and a comma for short/long.
    if kind == "unit" {
        return match (lang, style) {
            ("ja", "narrow") => ["{0}{1}"; 4],
            ("ja", "short" | "long") => SPACE,
            (_, "narrow") => SPACE,
            // Spanish unit lists: the 2-item form uses "y", but 3+ item lists are comma-joined in
            // short (only `long` keeps "y" before the final item).
            ("es", "long") => ["{0} y {1}", "{0}, {1}", "{0}, {1}", "{0} y {1}"],
            ("es", "short") => ["{0} y {1}", "{0}, {1}", "{0}, {1}", "{0}, {1}"],
            _ => COMMA,
        };
    }
    if lang == "es" {
        // Spanish always joins the final item with "y"/"o", in every width.
        return match kind {
            "conjunction" => ["{0} y {1}", "{0}, {1}", "{0}, {1}", "{0} y {1}"],
            "disjunction" => ["{0} o {1}", "{0}, {1}", "{0}, {1}", "{0} o {1}"],
            _ => COMMA,
        };
    }
    // English (and the default for any language we do not yet ship list data for).
    match (kind, style) {
        ("conjunction", "long") => ["{0} and {1}", "{0}, {1}", "{0}, {1}", "{0}, and {1}"],
        ("conjunction", "short") => ["{0} & {1}", "{0}, {1}", "{0}, {1}", "{0}, & {1}"],
        ("conjunction", "narrow") => SPACE,
        ("disjunction", "long") => ["{0} or {1}", "{0}, {1}", "{0}, {1}", "{0}, or {1}"],
        ("disjunction", "short") => ["{0} or {1}", "{0}, {1}", "{0}, {1}", "{0}, or {1}"],
        ("disjunction", "narrow") => ["{0} or {1}", "{0}, {1}", "{0}, {1}", "{0}, or {1}"],
        (_, _) => COMMA,
    }
}

/// The CLDR plural operands of a displayed decimal number (sign ignored): the integer digits `i`,
/// the number of visible fraction digits `v` (trailing zeros included), the visible fraction
/// digits `f` as an integer, and the exponent `e` (`1.2E3` is i=1200, v=0, f=0, e=3).
///
/// As in ICU, an integer part longer than 18 digits keeps only its last 18 digits in `i` (fr 1E21
/// is "one"), and `i` is rounded to the nearest double (ICU tests the operands as doubles), so
/// pl "12345678901234567890" is "few"; `i_truncated` records the truncation, so `n = k` tests
/// still fail. `f` longer than 18 digits keeps its last 18 digits plus 10^18, which preserves its
/// residues and zero test.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PluralOperands {
    pub i: u64,
    pub v: u32,
    pub f: u64,
    pub e: i32,
    pub i_truncated: bool,
}

impl PluralOperands {
    /// Operands of the number written with integer digits `int` and fraction digits `frac` (any
    /// non-digit is ignored) times 10^`exponent`; the exponent moves the decimal point, so it
    /// shifts digits between `i` and `f` and changes `v`.
    pub fn from_digits(int: &str, frac: &str, exponent: i32) -> Self {
        let int_len = int.bytes().filter(u8::is_ascii_digit).count();
        let mut digits: Vec<u8> = int
            .bytes()
            .chain(frac.bytes())
            .filter(u8::is_ascii_digit)
            .collect();
        let point = int_len as i64 + i64::from(exponent);
        if point < 0 {
            // 1E-3: the point moves left past the first digit, so zeros fill the gap.
            let mut padded = vec![b'0'; point.unsigned_abs() as usize];
            padded.append(&mut digits);
            digits = padded;
        }
        let point = point.max(0) as usize;
        if point > digits.len() {
            digits.resize(point, b'0');
        }
        let (integer, fraction) = digits.split_at(point);
        let (i, i_truncated) = digits_value(integer);
        let (f, f_truncated) = digits_value(fraction);
        PluralOperands {
            i: i as f64 as u64,
            v: fraction.len() as u32,
            f: if f_truncated {
                f + 1_000_000_000_000_000_000
            } else {
                f
            },
            e: exponent,
            i_truncated,
        }
    }

    /// Operands of a finite `x` written with its shortest round-trip digits (no rounding).
    pub fn from_f64(x: f64) -> Self {
        let s = format!("{}", x.abs());
        let (int, frac) = s.split_once('.').unwrap_or((&s, ""));
        Self::from_digits(int, frac, 0)
    }

    /// CLDR `n = k` for a whole `k`: the absolute value is exactly `k` (`1.0` counts).
    fn n_is(&self, k: u64) -> bool {
        self.i == k && self.f == 0 && !self.i_truncated
    }

    /// CLDR `e = 0 and i != 0 and i % 1000000 = 0 and v = 0 or e != 0..5`, the "many" rule of the
    /// Romance languages.
    fn romance_many(&self) -> bool {
        (self.e == 0 && self.i != 0 && self.i.is_multiple_of(1_000_000) && self.v == 0)
            || !(0..=5).contains(&self.e)
    }
}

/// The value of the last 18 digits of a run of decimal digits, and whether it is longer.
fn digits_value(d: &[u8]) -> (u64, bool) {
    let first = d.iter().position(|&c| c != b'0').unwrap_or(d.len());
    let d = &d[first..];
    let low = d[d.len().saturating_sub(18)..]
        .iter()
        .fold(0, |n, &c| n * 10 + u64::from(c - b'0'));
    (low, d.len() > 18)
}

/// The CLDR 48 cardinal plural category ("zero"/"one"/"two"/"few"/"many"/"other") for a plural
/// language (see `plural_language`). Languages without rules here use the English rule. Where
/// two rules match, the category that sorts first wins, as in ICU (fr 1E-3 is many, not one).
pub fn plural_cardinal(lang: &str, op: &PluralOperands) -> &'static str {
    let PluralOperands { i, v, f, .. } = *op;
    match lang {
        // one: i = 1 and v = 0
        "en" | "de" | "nl" | "sv" | "et" | "fi" => {
            if i == 1 && v == 0 {
                "one"
            } else {
                "other"
            }
        }
        // da one: n = 1 or t != 0 and i = 0,1
        "da" => {
            if op.n_is(1) || (f != 0 && i <= 1) {
                "one"
            } else {
                "other"
            }
        }
        // it, pt-PT one: i = 1 and v = 0; many: the Romance rule
        "it" | "pt-PT" => {
            if op.romance_many() {
                "many"
            } else if i == 1 && v == 0 {
                "one"
            } else {
                "other"
            }
        }
        // es one: n = 1; many: the Romance rule
        "es" => {
            if op.romance_many() {
                "many"
            } else if op.n_is(1) {
                "one"
            } else {
                "other"
            }
        }
        // fr, pt one: i = 0,1; many: the Romance rule (selected first, so 1E-3 is many)
        "fr" | "pt" => {
            if op.romance_many() {
                "many"
            } else if i <= 1 {
                "one"
            } else {
                "other"
            }
        }
        // gv one: v = 0 and i % 10 = 1; two: v = 0 and i % 10 = 2;
        // few: v = 0 and i % 100 = 0,20,40,60,80; many: v != 0
        "gv" => {
            if v != 0 {
                "many"
            } else if i % 10 == 1 {
                "one"
            } else if i % 10 == 2 {
                "two"
            } else if matches!(i % 100, 0 | 20 | 40 | 60 | 80) {
                "few"
            } else {
                "other"
            }
        }
        // pl one: i = 1 and v = 0; few: v = 0 and i % 10 = 2..4 and i % 100 != 12..14;
        // many: every other v = 0 number; other: v != 0
        "pl" => {
            if v != 0 {
                "other"
            } else if i == 1 {
                "one"
            } else if matches!(i % 10, 2..=4) && !matches!(i % 100, 12..=14) {
                "few"
            } else {
                "many"
            }
        }
        // ru, uk one: v = 0 and i % 10 = 1 and i % 100 != 11;
        // few: v = 0 and i % 10 = 2..4 and i % 100 != 12..14; many: every other v = 0 number;
        // other: v != 0
        "ru" | "uk" => {
            if v != 0 {
                "other"
            } else if i % 10 == 1 && i % 100 != 11 {
                "one"
            } else if matches!(i % 10, 2..=4) && !matches!(i % 100, 12..=14) {
                "few"
            } else {
                "many"
            }
        }
        // sl one: v = 0 and i % 100 = 1; two: v = 0 and i % 100 = 2;
        // few: v = 0 and i % 100 = 3..4 or v != 0
        "sl" => {
            if v != 0 || matches!(i % 100, 3 | 4) {
                "few"
            } else if i % 100 == 1 {
                "one"
            } else if i % 100 == 2 {
                "two"
            } else {
                "other"
            }
        }
        // ar zero: n = 0; one: n = 1; two: n = 2; few: n % 100 = 3..10; many: n % 100 = 11..99
        "ar" => match (f, i % 100) {
            _ if op.n_is(0) => "zero",
            _ if op.n_is(1) => "one",
            _ if op.n_is(2) => "two",
            (0, 3..=10) => "few",
            (0, 11..=99) => "many",
            _ => "other",
        },
        // sr one: v = 0 and i % 10 = 1 and i % 100 != 11 or f % 10 = 1 and f % 100 != 11;
        // few: v = 0 and i % 10 = 2..4 and i % 100 != 12..14 or f % 10 = 2..4 and f % 100 != 12..14
        "sr" => {
            let one = |d: u64| d % 10 == 1 && d % 100 != 11;
            let few = |d: u64| matches!(d % 10, 2..=4) && !matches!(d % 100, 12..=14);
            if (v == 0 && one(i)) || one(f) {
                "one"
            } else if (v == 0 && few(i)) || few(f) {
                "few"
            } else {
                "other"
            }
        }
        // si one: n = 0,1 or i = 0 and f = 1
        "si" => {
            if op.n_is(0) || op.n_is(1) || (i == 0 && f == 1) {
                "one"
            } else {
                "other"
            }
        }
        // ln one: n = 0..1
        "ln" => {
            if op.n_is(0) || op.n_is(1) {
                "one"
            } else {
                "other"
            }
        }
        // hi one: i = 0 or n = 1
        "hi" => {
            if i == 0 || op.n_is(1) {
                "one"
            } else {
                "other"
            }
        }
        "ja" | "zh" | "ko" | "th" | "id" | "vi" => "other",
        _ => {
            if i == 1 && v == 0 {
                "one"
            } else {
                "other"
            }
        }
    }
}

/// The CLDR 48 ordinal plural category for a plural language; languages without ordinal rules
/// here (including all whose CLDR ordinal rules have only "other") return "other".
pub fn plural_ordinal(lang: &str, op: &PluralOperands) -> &'static str {
    // Ordinal rules test `n`, so only whole numbers can match them.
    if op.f != 0 {
        return "other";
    }
    // A truncated `i` keeps `n % 10` and `n % 100`, but `n` is no small whole number.
    let n = op.i;
    let small = !op.i_truncated;
    match lang {
        "en" => match (n % 10, n % 100) {
            (1, r) if r != 11 => "one",
            (2, r) if r != 12 => "two",
            (3, r) if r != 13 => "few",
            _ => "other",
        },
        "fr" if small && n == 1 => "one",
        "it" if small && matches!(n, 8 | 11 | 80 | 800) => "many",
        "sv" if matches!(n % 10, 1 | 2) && !matches!(n % 100, 11 | 12) => "one",
        "hi" if small => match n {
            1 => "one",
            2 | 3 => "two",
            4 => "few",
            6 => "many",
            _ => "other",
        },
        _ => "other",
    }
}

/// The plural category of a range whose ends have the categories `start` and `end`, from the
/// CLDR 48 `pluralRanges` data, resolved as ICU does: a pair the data does not list is "other", so
/// the pairs that the data maps to "other" are left out here. ICU looks the data up by language
/// (pt-PT uses pt's) and applies it to ordinal categories too (fr ordinal 1 to 1 is "one").
pub fn plural_range(lang: &str, start: &str, end: &str) -> &'static str {
    match (lang, start, end) {
        ("ru" | "uk", _, "one") | ("sr", _, "one") | ("pl", "many" | "other", "one") => "one",
        ("ru" | "uk" | "pl" | "sr" | "sl" | "ar", _, "few") | ("sl", _, "one") => "few",
        ("ru" | "uk" | "pl" | "ar", _, "many") => "many",
        ("sl", _, "two") => "two",
        ("ar", "zero", "one" | "two") => "zero",
        ("de" | "nl" | "it" | "da", "other", "one") => "one",
        ("da" | "fr" | "pt" | "pt-PT" | "hi" | "si", "one", "one") => "one",
        _ => "other",
    }
}

/// The language whose plural rules a locale uses: its language subtag, except European
/// Portuguese, which has its own cardinal rule.
pub fn plural_language(locale: &str) -> &str {
    let mut parts = locale.split('-').take_while(|p| p.len() != 1);
    let lang = parts.next().unwrap_or("en");
    if lang == "pt" && parts.any(|p| p == "PT") {
        "pt-PT"
    } else {
        lang
    }
}

/// The plural categories a language distinguishes (for PluralRules.resolvedOptions().pluralCategories).
pub fn plural_categories(lang: &str) -> &'static [&'static str] {
    match lang {
        "ja" | "zh" | "ko" | "th" | "id" | "vi" => &["other"],
        "ar" => &["zero", "one", "two", "few", "many", "other"],
        "ru" | "uk" | "pl" => &["one", "few", "many", "other"],
        "cs" | "sk" => &["one", "few", "many", "other"],
        "fr" | "it" | "es" | "pt" | "pt-PT" => &["one", "many", "other"],
        "gv" => &["one", "two", "few", "many", "other"],
        "sl" => &["one", "two", "few", "other"],
        "sr" => &["one", "few", "other"],
        _ => &["one", "other"],
    }
}

/// The ordinal plural categories of a language, matching `plural_ordinal`.
pub fn plural_ordinal_categories(lang: &str) -> &'static [&'static str] {
    match lang {
        "en" => &["one", "two", "few", "other"],
        "fr" | "sv" => &["one", "other"],
        "it" => &["many", "other"],
        "hi" => &["one", "two", "few", "many", "other"],
        _ => &["other"],
    }
}
