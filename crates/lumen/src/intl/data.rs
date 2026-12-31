//! Embedded CLDR-derived formatting data (a deliberate subset). Grown as the intl402 score climbs.

/// The (decimal, group) separators for a locale's `latn` number symbols, and the grouping sizes
/// (primary, secondary) — e.g. Indian `en-IN` groups as 3;2.
pub fn number_symbols(lang: &str, region: &str) -> (&'static str, &'static str, (usize, usize)) {
    // (decimal, group, (primary_group, secondary_group))
    match (lang, region) {
        ("en", "IN") | ("hi", _) | ("bn", "IN") | ("ta", "IN") => (".", ",", (3, 2)),
        // Regional separators that differ from the language's (CLDR). Left out: the European en-*
        // regions except en-AT (their currency keeps the English pair), and de-AT (its currency
        // already matches Node). One pair per region.
        ("de", "CH" | "LI") | ("it", "CH") => (".", "'", (3, 3)),
        ("fr", "CH") => (",", "'", (3, 3)),
        // Comma decimal, no-break group: en-ZA, fr-CA, es-CR and the Portuguese regions below.
        ("en", "ZA")
        | ("fr", "CA")
        | ("es", "CR")
        | ("pt", "AO" | "CH" | "CV" | "GQ" | "GW" | "LU" | "MO" | "MZ" | "PT" | "ST" | "TL") => {
            (",", "\u{a0}", (3, 3))
        }
        (
            "es",
            "419" | "BR" | "BZ" | "CU" | "DO" | "GT" | "HN" | "MX" | "NI" | "PA" | "PE" | "PR"
            | "SV" | "US",
        ) => (".", ",", (3, 3)),
        ("ku" | "sl" | "sr" | "ln", _)
        | ("de", _)
        | ("es", "ES")
        | ("it", _)
        | ("nl", _)
        | ("da", _)
        | ("id", _)
        | ("tr", _)
        | ("en", "AT" | "ID")
        | ("fr", "LU" | "MA")
        | ("sw", "CD")
        | ("ar", "DZ" | "LY" | "MA" | "TN") => (",", ".", (3, 3)),
        // Polish groups with a plain no-break space (U+00A0) and applies minimumGroupingDigits=2.
        ("pl", _) => (",", "\u{00a0}", (3, 3)),
        ("ru" | "sv", _) => (",", "\u{00a0}", (3, 3)),
        ("fr", _) | ("cs", _) | ("hu", _) | ("fi", _) => (",", "\u{202f}", (3, 3)),
        ("es", _) => (",", ".", (3, 3)),
        ("pt", _) => (",", ".", (3, 3)),
        // English, Japanese, Chinese, Korean, and the default: "." decimal, "," group, 3;3.
        _ => (".", ",", (3, 3)),
    }
}

/// Whether a Spanish region follows Latin American conventions (CLDR parent locale es-419) instead
/// of those of Spain.
fn latin_american_spanish(region: &str) -> bool {
    matches!(
        region,
        "419"
            | "AR"
            | "BO"
            | "BR"
            | "BZ"
            | "CL"
            | "CO"
            | "CR"
            | "CU"
            | "DO"
            | "EC"
            | "GT"
            | "HN"
            | "MX"
            | "NI"
            | "PA"
            | "PE"
            | "PR"
            | "PY"
            | "SV"
            | "US"
            | "UY"
            | "VE"
    )
}

/// CLDR `minimumGroupingDigits`: how many digits must come before the first separator. With 2,
/// 1234 is not grouped and 12345 is.
pub fn minimum_grouping_digits(lang: &str, region: &str) -> usize {
    match (lang, region) {
        ("es", r) if !latin_american_spanish(r) => 2,
        ("it", _) => 2,
        ("pl", _) | ("pt", "PT") => 2,
        _ => 1,
    }
}

/// Whether the currency symbol follows the amount (with a NBSP) in this locale.
pub fn currency_symbol_after(lang: &str, region: &str) -> bool {
    match lang {
        "de" => region != "CH",
        "pt" => !matches!(region, "" | "BR"),
        "ar" | "fr" | "fi" | "sv" | "cs" | "sk" | "hu" | "pl" | "ru" | "sr" => true,
        "es" => !latin_american_spanish(region),
        "it" => region != "CH",
        _ => false,
    }
}

/// The text between the endpoints of a number range (the CLDR `range` pattern, `{0}–{1}` in root).
pub fn number_range_separator(lang: &str, region: &str) -> &'static str {
    match (lang, region) {
        ("da" | "es" | "eu" | "it" | "nl" | "th" | "zh", _) => "-",
        ("pt", "AO" | "CH" | "CV" | "GQ" | "GW" | "LU" | "MO" | "MZ" | "PT" | "ST" | "TL") => " - ",
        ("ja", _) => "～",
        ("ko", _) => "~",
        _ => "\u{2013}",
    }
}

/// The CLDR `approximatelySign` of the Latin digits.
pub fn approximately_sign(lang: &str, region: &str) -> &'static str {
    match (lang, region) {
        ("de" | "ru", _) | ("fr", "CA") => "≈",
        ("fr", _) => "≃",
        ("ja", _) => "約",
        _ => "~",
    }
}

/// The localized "NaN" symbol (most locales use "NaN"; Traditional Chinese differs).
pub fn nan_symbol(lang: &str, region: &str) -> &'static str {
    match (lang, region) {
        ("zh", "TW") | ("zh", "HK") | ("zh", "MO") | ("yue", _) => "非數值",
        _ => "NaN",
    }
}

/// Whether English in `region` joins lists as `en-001` does: the regions whose CLDR 48.2 parent
/// locale is `en-001` or `en-150` (supplemental/parentLocales.json), and Canada, whose own data
/// repeats those patterns. India differs in one pattern, so it is handled separately.
/// See LICENSES/Unicode-3.0.txt.
pub(super) fn is_world_english_region(region: &str) -> bool {
    [
        "001", "150", "AG", "AI", "AT", "AU", "BB", "BE", "BM", "BS", "BW", "BZ", "CA", "CC", "CH",
        "CK", "CM", "CX", "CY", "CZ", "DE", "DG", "DK", "DM", "EE", "ER", "ES", "FI", "FJ", "FK",
        "FM", "FR", "GB", "GD", "GE", "GG", "GH", "GI", "GM", "GS", "GY", "HK", "HU", "ID", "IE",
        "IL", "IM", "IO", "IT", "JE", "JM", "KE", "KI", "KN", "KY", "LC", "LR", "LS", "LT", "LV",
        "MG", "MO", "MS", "MT", "MU", "MV", "MW", "MY", "NA", "NF", "NG", "NL", "NO", "NR", "NU",
        "NZ", "PG", "PK", "PL", "PN", "PT", "PW", "RO", "RW", "SB", "SC", "SD", "SE", "SG", "SH",
        "SI", "SK", "SL", "SS", "SX", "SZ", "TC", "TK", "TO", "TT", "TV", "TZ", "UA", "UG", "VC",
        "VG", "VU", "WS", "ZA", "ZM", "ZW",
    ]
    .contains(&region)
}

/// The four list patterns (two, start, middle, end) for a (language, type, style), from CLDR 48.2
/// listPatterns.json. `lang` is a language subtag, `zh-Hant`, `pt-PT`, `en-001` or `en-IN`.
/// `{0}`/`{1}` are the placeholders.
pub fn list_patterns(lang: &str, kind: &str, style: &str) -> [&'static str; 4] {
    /// Items joined by one separator throughout.
    macro_rules! every {
        ($sep:literal) => {
            [concat!("{0}", $sep, "{1}"); 4]
        };
    }
    /// Commas, with a separator of its own before the last item.
    macro_rules! last {
        ($sep:literal) => {
            last!($sep, $sep)
        };
        ($pair:literal, $end:literal) => {
            [
                concat!("{0}", $pair, "{1}"),
                "{0}, {1}",
                "{0}, {1}",
                concat!("{0}", $end, "{1}"),
            ]
        };
    }
    const COMMA: [&str; 4] = every!(", ");
    const SPACE: [&str; 4] = every!(" ");
    const JOINED: [&str; 4] = every!("");
    match kind {
        "conjunction" => match (lang, style) {
            ("fr" | "nl" | "pt" | "pt-PT" | "ru" | "sv" | "tr", "narrow") => COMMA,
            ("de", _) => last!(" und "),
            ("fr", _) => last!(" et "),
            ("es", _) => last!(" y "),
            ("it" | "pt" | "pt-PT", _) => last!(" e "),
            ("nl", "long") => last!(" en "),
            ("nl", _) => last!(" & "),
            ("ru" | "sr", _) => last!(" и "),
            ("sv", _) => last!(" och "),
            ("tr", _) => last!(" ve "),
            ("pl", _) => last!(" i "),
            ("sl", _) => last!(" in "),
            ("ko", _) => last!(" 및 "),
            ("he", _) => last!(" ו"),
            ("ar", _) => every!(" و"),
            ("hi", "long") => last!(" और ", ", और "),
            ("hi", _) => last!(" और "),
            ("si", _) => last!(" සහ ", ", සහ "),
            ("th", _) => ["{0}และ{1}", "{0} {1}", "{0} {1}", "{0} และ{1}"],
            ("ja", _) | ("zh", "narrow") => every!("、"),
            ("zh-Hant", "narrow") => ["{0}、{1}", "{0}、{1}", "{0}、{1}", "{0}和{1}"],
            ("zh" | "zh-Hant", _) => ["{0}和{1}", "{0}、{1}", "{0}、{1}", "{0}和{1}"],
            ("gv" | "ln", _) => COMMA,
            ("en-001" | "en-IN", "long" | "short") => last!(" and "),
            ("en-IN", _) => last!(", ", ", and "),
            // English, and the default for any language without list data.
            (_, "long") => last!(" and ", ", and "),
            (_, "short") => last!(" & ", ", & "),
            _ => COMMA,
        },
        "disjunction" => match (lang, style) {
            ("de", _) => last!(" oder "),
            ("fr" | "pt" | "pt-PT", _) => last!(" ou "),
            ("es" | "it", _) => last!(" o "),
            ("nl", _) => last!(" of "),
            ("ru" | "sr", _) => last!(" или "),
            ("sv", _) => last!(" eller "),
            ("tr", _) => last!(" veya "),
            ("pl", _) => last!(" lub "),
            ("sl", _) => last!(" ali "),
            ("ko", _) => last!(" 또는 "),
            ("he", _) => last!(" או "),
            ("ar", _) => every!(" أو "),
            ("hi", _) => last!(" या "),
            ("si", _) => last!(" හෝ ", ", හෝ "),
            ("th", "long") => last!(" หรือ "),
            ("th", _) => last!("หรือ", " หรือ "),
            ("ja", _) => ["{0}または{1}", "{0}、{1}", "{0}、{1}", "{0}、または{1}"],
            ("zh" | "zh-Hant", _) => ["{0}或{1}", "{0}、{1}", "{0}、{1}", "{0}或{1}"],
            ("en-001" | "en-IN", _) => last!(" or "),
            _ => last!(" or ", ", or "),
        },
        // Unit lists.
        _ => match (lang, style) {
            // Arabic long and short unit lists add a comma only for three or more items.
            ("ar", "long" | "short") => ["{0} و{1}", "{0}، و{1}", "{0}، و{1}", "{0}، و{1}"],
            ("ar", _) => every!(" و"),
            ("ja", "narrow") | ("zh-Hant", "narrow") | ("zh", _) => JOINED,
            ("ja" | "zh-Hant" | "ko" | "ru" | "tr", _) => SPACE,
            ("de", _) => last!(", ", " und "),
            ("pl", _) => last!(" i "),
            ("sl", _) => last!(" in "),
            ("sr", _) => last!(" и "),
            ("pt-PT", _) => last!(" e "),
            ("si", _) => last!(" සහ ", ", සහ "),
            ("nl", "long") => last!(" en "),
            ("nl" | "gv" | "ln", _) => COMMA,
            ("hi", "narrow") => ["{0} {1}", "{0}, {1}", "{0}, {1}", "{0} {1}"],
            (_, "narrow") => SPACE,
            ("fr", _) => last!(" et "),
            ("it" | "pt", _) => last!(" e "),
            ("hi", "long") => last!(" और ", ", और "),
            ("th", "long") => ["{0} และ {1}", "{0} {1}", "{0} {1}", "{0} และ {1}"],
            ("th", _) => ["{0} {1}", "{0} {1}", "{0} {1}", "{0} และ {1}"],
            // Spanish unit lists: the 2-item form uses "y", but 3+ item lists are comma-joined in
            // short (only `long` keeps "y" before the final item).
            ("es", "long") => last!(" y "),
            ("es", _) => last!(" y ", ", "),
            // CLDR uses a literal vav-dash in the Hebrew long-unit end pattern, even
            // before Hebrew text; unlike the conjunction, this pattern is not contextual.
            ("he", "long") => last!(", ", " ו-"),
            _ => COMMA,
        },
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
        "tr" if op.n_is(1) => "one",
        "tr" => "other",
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
        "uk" if n % 10 == 3 && n % 100 != 13 => "few",
        "cy" if small => match n {
            0 | 7..=9 => "zero",
            1 => "one",
            2 => "two",
            3 | 4 => "few",
            5 | 6 => "many",
            _ => "other",
        },
        "fr" | "ro" if small && n == 1 => "one",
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
        ("de" | "nl" | "it" | "da" | "tr", "other", "one") => "one",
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

/// The line direction of a script, from the RTL column of CLDR's scriptMetadata.txt. `None` when
/// CLDR marks it UNKNOWN or does not list the script.
pub fn script_direction(script: &str) -> Option<&'static str> {
    match script {
        "Adlm" | "Arab" | "Armi" | "Avst" | "Chrs" | "Cprt" | "Elym" | "Gara" | "Hatr" | "Hebr"
        | "Hung" | "Khar" | "Lydi" | "Mand" | "Mani" | "Mend" | "Merc" | "Mero" | "Narb"
        | "Nbat" | "Nkoo" | "Orkh" | "Ougr" | "Palm" | "Phli" | "Phlp" | "Phnx" | "Prti"
        | "Rohg" | "Samr" | "Sarb" | "Sidt" | "Sogd" | "Sogo" | "Syrc" | "Thaa" | "Yezi" => {
            Some("rtl")
        }
        "Aghb" | "Ahom" | "Armn" | "Bali" | "Bamu" | "Bass" | "Batk" | "Beng" | "Berf" | "Bhks"
        | "Bopo" | "Brah" | "Bugi" | "Buhd" | "Cakm" | "Cans" | "Cari" | "Cham" | "Cher"
        | "Copt" | "Cpmn" | "Cyrl" | "Deva" | "Diak" | "Dogr" | "Dsrt" | "Dupl" | "Egyp"
        | "Elba" | "Ethi" | "Geor" | "Glag" | "Gong" | "Gonm" | "Goth" | "Gran" | "Grek"
        | "Gujr" | "Gukh" | "Guru" | "Hanb" | "Hang" | "Hani" | "Hano" | "Hans" | "Hant"
        | "Hira" | "Hluw" | "Hmng" | "Hmnp" | "Ital" | "Jamo" | "Java" | "Jpan" | "Jurc"
        | "Kali" | "Kana" | "Kawi" | "Khmr" | "Khoj" | "Kits" | "Knda" | "Kore" | "Krai"
        | "Kthi" | "Lana" | "Laoo" | "Latn" | "Lepc" | "Limb" | "Lina" | "Linb" | "Lisu"
        | "Lyci" | "Mahj" | "Maka" | "Marc" | "Medf" | "Mlym" | "Modi" | "Mong" | "Mroo"
        | "Mtei" | "Mult" | "Mymr" | "Nagm" | "Nand" | "Newa" | "Nshu" | "Ogam" | "Olck"
        | "Onao" | "Orya" | "Osge" | "Osma" | "Pauc" | "Pcun" | "Perm" | "Phag" | "Plrd"
        | "Rjng" | "Runr" | "Saur" | "Seal" | "Sgnw" | "Shaw" | "Shrd" | "Sidd" | "Sind"
        | "Sinh" | "Sora" | "Soyo" | "Sund" | "Sunu" | "Sylo" | "Tagb" | "Takr" | "Tale"
        | "Talu" | "Taml" | "Tang" | "Tavt" | "Tayo" | "Telu" | "Tfng" | "Tglg" | "Thai"
        | "Tibt" | "Tirh" | "Tnsa" | "Todr" | "Tols" | "Toto" | "Tutg" | "Ugar" | "Vaii"
        | "Vith" | "Wara" | "Wcho" | "Xpeo" | "Xsux" | "Yiii" | "Zanb" => Some("ltr"),
        _ => None,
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
        "uk" => &["few", "other"],
        "cy" => &["zero", "one", "two", "few", "many", "other"],
        "fr" | "ro" | "sv" => &["one", "other"],
        "it" => &["many", "other"],
        "hi" => &["one", "two", "few", "many", "other"],
        _ => &["other"],
    }
}

/// Regular CLDR territories plus the world default. Unknown region overrides must not
/// displace the locale's own region.
/// Source: unicode-org/cldr@release-48-2 (common/validity/region.xml).
fn is_territory_or_world(region: &str) -> bool {
    const REGIONS: &[&str] = &[
        "001", "AC", "AD", "AE", "AF", "AG", "AI", "AL", "AM", "AO", "AQ", "AR", "AS", "AT", "AU",
        "AW", "AX", "AZ", "BA", "BB", "BD", "BE", "BF", "BG", "BH", "BI", "BJ", "BL", "BM", "BN",
        "BO", "BQ", "BR", "BS", "BT", "BV", "BW", "BY", "BZ", "CA", "CC", "CD", "CF", "CG", "CH",
        "CI", "CK", "CL", "CM", "CN", "CO", "CP", "CQ", "CR", "CU", "CV", "CW", "CX", "CY", "CZ",
        "DE", "DG", "DJ", "DK", "DM", "DO", "DZ", "EA", "EC", "EE", "EG", "EH", "ER", "ES", "ET",
        "FI", "FJ", "FK", "FM", "FO", "FR", "GA", "GB", "GD", "GE", "GF", "GG", "GH", "GI", "GL",
        "GM", "GN", "GP", "GQ", "GR", "GS", "GT", "GU", "GW", "GY", "HK", "HM", "HN", "HR", "HT",
        "HU", "IC", "ID", "IE", "IL", "IM", "IN", "IO", "IQ", "IR", "IS", "IT", "JE", "JM", "JO",
        "JP", "KE", "KG", "KH", "KI", "KM", "KN", "KP", "KR", "KW", "KY", "KZ", "LA", "LB", "LC",
        "LI", "LK", "LR", "LS", "LT", "LU", "LV", "LY", "MA", "MC", "MD", "ME", "MF", "MG", "MH",
        "MK", "ML", "MM", "MN", "MO", "MP", "MQ", "MR", "MS", "MT", "MU", "MV", "MW", "MX", "MY",
        "MZ", "NA", "NC", "NE", "NF", "NG", "NI", "NL", "NO", "NP", "NR", "NU", "NZ", "OM", "PA",
        "PE", "PF", "PG", "PH", "PK", "PL", "PM", "PN", "PR", "PS", "PT", "PW", "PY", "QA", "RE",
        "RO", "RS", "RU", "RW", "SA", "SB", "SC", "SD", "SE", "SG", "SH", "SI", "SJ", "SK", "SL",
        "SM", "SN", "SO", "SR", "SS", "ST", "SV", "SX", "SY", "SZ", "TA", "TC", "TD", "TF", "TG",
        "TH", "TJ", "TK", "TL", "TM", "TN", "TO", "TR", "TT", "TV", "TW", "TZ", "UA", "UG", "UM",
        "US", "UY", "UZ", "VA", "VC", "VE", "VG", "VI", "VN", "VU", "WF", "WS", "XK", "YE", "YT",
        "ZA", "ZM", "ZW",
    ];
    REGIONS.binary_search(&region).is_ok()
}

/// Week and time data also use the CLDR world defaults for recognized macroregions.
fn is_week_or_time_region(region: &str) -> bool {
    const MACROREGIONS: &[&str] = &[
        "002", "003", "005", "009", "011", "013", "014", "015", "017", "018", "019", "021", "029",
        "030", "034", "035", "039", "053", "054", "057", "061", "142", "143", "145", "150", "151",
        "154", "155", "202", "419", "EU", "EZ", "QO", "UN",
    ];
    is_territory_or_world(region) || MACROREGIONS.binary_search(&region).is_ok()
}

/// CLDR 48.2.0 calendarPreferenceData, in order, limited to the engine's available
/// calendar types. Regular territories without a specific row inherit 001; unassigned
/// region overrides have no data and must not displace the locale's original region.
/// CLDR region validity data © 1991–2024 Unicode, Inc.
/// Sources: unicode-org/cldr-json@48.2.0 (supplemental/calendarPreferenceData.json)
/// and unicode-org/cldr@release-48-2 (common/validity/region.xml). See LICENSES/Unicode-3.0.txt.
pub(super) fn regional_calendars(region: &str) -> Option<&'static [&'static str]> {
    Some(match region {
        "TH" => &["buddhist", "gregory"],
        "CN" | "CX" | "HK" | "MO" | "SG" => &["gregory", "chinese"],
        "EG" => &["gregory", "coptic", "islamic-civil", "islamic-tbla"],
        "KR" => &["gregory", "dangi"],
        "ET" => &["gregory", "ethiopic"],
        "IL" => &["gregory", "hebrew", "islamic-civil", "islamic-tbla"],
        "IN" => &["gregory", "indian"],
        "AL" | "AZ" | "BD" | "DJ" | "DZ" | "EH" | "ER" | "ID" | "IQ" | "JO" | "KM" | "LB"
        | "LY" | "MA" | "MR" | "MV" | "MY" | "NE" | "OM" | "PK" | "PS" | "SD" | "SY" | "TD"
        | "TJ" | "TM" | "TN" | "TR" | "UZ" | "XK" | "YE" => {
            &["gregory", "islamic-civil", "islamic-tbla"]
        }
        "SA" => &["gregory", "islamic-umalqura"],
        "AE" | "BH" | "KW" | "QA" => &[
            "gregory",
            "islamic-umalqura",
            "islamic-civil",
            "islamic-tbla",
        ],
        "JP" => &["gregory", "japanese"],
        "TW" => &["gregory", "roc", "chinese"],
        "AF" | "IR" => &["persian", "gregory", "islamic-civil", "islamic-tbla"],
        _ if is_territory_or_world(region) => &["gregory"],
        _ => return None,
    })
}

/// CLDR 48.2.0 timeData (supplemental/timeData.json). Prefer the language-region row
/// over the region row. Use the preferred hour format first, followed by the distinct
/// cycles in the allowed formats; day-period modifiers (b/B) do not change the cycle.
/// See LICENSES/Unicode-3.0.txt.
pub(super) fn regional_hour_cycles(
    language: &str,
    region: &str,
) -> Option<&'static [&'static str]> {
    match (language, region) {
        ("ar", "001")
        | ("en", "001")
        | ("en", "HK")
        | ("en", "MY")
        | ("gu", "IN")
        | ("hi", "IN")
        | ("kn", "IN")
        | ("ml", "IN")
        | ("mr", "IN")
        | ("pa", "IN")
        | ("ta", "IN")
        | ("te", "IN") => return Some(&["h12", "h23"]),
        ("af", "ZA")
        | ("ca", "ES")
        | ("en", "IL")
        | ("es", "BR")
        | ("es", "ES")
        | ("es", "GQ")
        | ("fr", "CA")
        | ("gl", "ES")
        | ("it", "CH")
        | ("it", "IT")
        | ("ku", "SY")
        | ("zu", "ZA") => return Some(&["h23", "h12"]),
        _ => {}
    }
    Some(match region {
        "419" | "AE" | "AG" | "AL" | "AR" | "AS" | "AU" | "BB" | "BD" | "BH" | "BM" | "BN"
        | "BO" | "BS" | "BT" | "CA" | "CL" | "CO" | "CR" | "CU" | "CY" | "DJ" | "DM" | "DO"
        | "DZ" | "EC" | "EG" | "EH" | "ER" | "ET" | "FJ" | "FM" | "GD" | "GH" | "GM" | "GR"
        | "GT" | "GU" | "GY" | "HK" | "HN" | "IN" | "IQ" | "JM" | "JO" | "KH" | "KI" | "KN"
        | "KP" | "KR" | "KW" | "KY" | "LB" | "LC" | "LR" | "LS" | "LY" | "MH" | "MO" | "MP"
        | "MR" | "MW" | "MX" | "MY" | "NA" | "NI" | "NZ" | "OM" | "PA" | "PE" | "PG" | "PH"
        | "PK" | "PR" | "PS" | "PW" | "PY" | "QA" | "SA" | "SB" | "SD" | "SG" | "SL" | "SO"
        | "SS" | "SV" | "SY" | "SZ" | "TC" | "TD" | "TN" | "TO" | "TT" | "TW" | "UM" | "US"
        | "UY" | "VC" | "VE" | "VG" | "VI" | "VU" | "WS" | "YE" | "ZM" => &["h12", "h23"],
        "AX" | "BQ" | "CP" | "CZ" | "DK" | "FI" | "ID" | "IS" | "ML" | "NE" | "RU" | "SE"
        | "SJ" | "SK" => &["h23"],
        "JP" => &["h23", "h11", "h12"],
        _ if is_week_or_time_region(region) => &["h23", "h12"],
        _ => return None,
    })
}

/// CLDR 48.2.0 weekData (supplemental/weekData.json), defaulting missing firstDay,
/// weekendStart and weekendEnd entries to 001. Days are numbered Mon=1 to Sun=7.
/// See LICENSES/Unicode-3.0.txt.
pub(super) fn regional_week_info(region: &str) -> Option<(u8, &'static [u8])> {
    if !is_week_or_time_region(region) {
        return None;
    }
    let first_day = match region {
        "MV" => 5,
        "AF" | "BH" | "DJ" | "DZ" | "EG" | "IQ" | "IR" | "JO" | "KW" | "LY" | "OM" | "QA"
        | "SD" | "SY" => 6,
        "AG" | "AS" | "BD" | "BR" | "BS" | "BT" | "BW" | "BZ" | "CA" | "CO" | "DM" | "DO"
        | "ET" | "GT" | "GU" | "HK" | "HN" | "ID" | "IL" | "IN" | "IS" | "JM" | "JP" | "KE"
        | "KH" | "KR" | "LA" | "MH" | "MM" | "MO" | "MT" | "MX" | "MZ" | "NI" | "NP" | "PA"
        | "PE" | "PH" | "PK" | "PR" | "PT" | "PY" | "SA" | "SG" | "SV" | "TH" | "TT" | "TW"
        | "UM" | "US" | "VE" | "VI" | "WS" | "YE" | "ZA" | "ZW" => 7,
        _ => 1,
    };
    let weekend: &[u8] = match region {
        "AF" => &[4, 5],
        "IR" => &[5],
        "BH" | "DZ" | "EG" | "IL" | "IQ" | "JO" | "KW" | "LY" | "OM" | "QA" | "SA" | "SD"
        | "SY" | "YE" => &[5, 6],
        "IN" | "UG" => &[7],
        _ => &[6, 7],
    };
    Some((first_day, weekend))
}
