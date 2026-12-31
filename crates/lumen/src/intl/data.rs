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

/// Cardinal plural category of `n` (an already-formatted non-negative number, given as its integer
/// value `i` plus whether it had a fractional part) for a language. Returns one of
/// "zero"/"one"/"two"/"few"/"many"/"other". A small subset of the CLDR plural rules.
/// The CLDR cardinal plural category. `e` is the compact/scientific exponent operand (0 for standard
/// notation); `has_fraction` proxies the CLDR `v != 0` operand test.
pub fn plural_cardinal(lang: &str, i: u64, has_fraction: bool, e: i32) -> &'static str {
    match lang {
        "da" if has_fraction && i <= 1 => "one",
        // English-like: one iff i==1 and no fraction.
        "en" | "de" | "nl" | "it" | "es" | "pt" | "sv" | "da" | "et" | "fi" => {
            if i == 1 && !has_fraction {
                "one"
            } else {
                "other"
            }
        }
        // Arabic (ar): zero/one/two on 0/1/2; few on n % 100 in 3..=10; many on n % 100 in 11..=99;
        // fractions and other integers are other.
        "ar" => {
            if has_fraction {
                "other"
            } else if i == 0 {
                "zero"
            } else if i == 1 {
                "one"
            } else if i == 2 {
                "two"
            } else {
                match i % 100 {
                    3..=10 => "few",
                    11..=99 => "many",
                    _ => "other",
                }
            }
        }
        // French: one iff i = 0,1; many when e=0 and i is a non-zero whole 10^6 multiple, or e∉0..5.
        "fr" => {
            if i == 0 || i == 1 {
                "one"
            } else if (e == 0 && i != 0 && i.is_multiple_of(1_000_000) && !has_fraction)
                || !(0..=5).contains(&e)
            {
                "many"
            } else {
                "other"
            }
        }
        // Manx (gv): one/two/few on i mod 10/100 with v=0; many when v!=0.
        "gv" => {
            if has_fraction {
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
        // Polish (pl) — also ru/uk/be: one iff i=1; few for i%10=2..4 (excluding i%100=12..14);
        // everything else (integers) many; fractions other.
        "pl" => {
            if has_fraction {
                "other"
            } else if i == 1 {
                "one"
            } else if matches!(i % 10, 2..=4) && !matches!(i % 100, 12..=14) {
                "few"
            } else {
                "many"
            }
        }
        // Slovenian (sl): one/two/few on i mod 100 with v=0; few also when v!=0.
        "sl" => {
            if !has_fraction && i % 100 == 1 {
                "one"
            } else if !has_fraction && i % 100 == 2 {
                "two"
            } else if has_fraction || matches!(i % 100, 3 | 4) {
                "few"
            } else {
                "other"
            }
        }
        // Japanese/Chinese/Korean: always other.
        "ja" | "zh" | "ko" | "th" | "id" | "vi" => "other",
        _ => {
            if i == 1 && !has_fraction {
                "one"
            } else {
                "other"
            }
        }
    }
}

/// The cardinal category of a value that was rounded first (standard, scientific or engineering notation).
/// Where a language's zero differs from its unrounded rules, this is the CLDR rule for a rounded value:
/// Portuguese is one for integer part 0 or 1, Hindi for integer part 0 or an exact 1, Lingala for an
/// exact 0 or 1, and Sinhala for an exact 0 or 1 or for integer part 0 with `fraction_is_one` (the
/// visible fraction digits read as an integer are 1: 0.1 and 0.01, not 0.10). Every other language
/// uses `plural_cardinal`.
pub fn plural_cardinal_rounded(
    lang: &str,
    i: u64,
    has_fraction: bool,
    fraction_is_one: bool,
    e: i32,
) -> &'static str {
    match lang {
        "pt" => {
            if i <= 1 {
                "one"
            } else {
                "other"
            }
        }
        "hi" => {
            if i == 0 || (i == 1 && !has_fraction) {
                "one"
            } else {
                "other"
            }
        }
        "si" | "ln" => {
            if (i <= 1 && !has_fraction) || (lang == "si" && i == 0 && fraction_is_one) {
                "one"
            } else {
                "other"
            }
        }
        _ => plural_cardinal(lang, i, has_fraction, e),
    }
}

/// Whether a language's cardinal rules test `v`, the count of visible fraction digits, so that a
/// visible zero can change the category (English "1.0" is "other", not "one").
pub fn plural_counts_zeros(lang: &str) -> bool {
    matches!(
        lang,
        "en" | "de" | "nl" | "it" | "sv" | "fr" | "gv" | "pl" | "sl" | "ru" | "sr"
    )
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
        "fr" => &["one", "many", "other"],
        "gv" => &["one", "two", "few", "many", "other"],
        "sl" => &["one", "two", "few", "other"],
        _ => &["one", "other"],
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
