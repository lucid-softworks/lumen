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

/// Whether a Spanish region follows Latin American conventions (CLDR parent locale es-419) instead
/// of those of Spain.
fn latin_american_spanish(region: &str) -> bool {
    matches!(
        region,
        "AR" | "BO"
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
        "de" | "fr" | "fi" | "sv" | "cs" | "sk" | "hu" | "pl" | "ru" | "pt" => true,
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

/// The four list patterns (two, start, middle, end) for a (language, type, style). Falls back to
/// English when the language is unknown. `{0}`/`{1}` are the placeholders.
pub fn list_patterns(lang: &str, kind: &str, style: &str) -> [&'static str; 4] {
    const COMMA: [&str; 4] = ["{0}, {1}", "{0}, {1}", "{0}, {1}", "{0}, {1}"];
    const SPACE: [&str; 4] = ["{0} {1}", "{0} {1}", "{0} {1}", "{0} {1}"];
    // Most unit lists here use a space for narrow and a comma for short/long.
    if kind == "unit" {
        return match (lang, style) {
            // Arabic long and short unit lists add a comma only for three or more items.
            ("ar", "long" | "short") => ["{0} و{1}", "{0}، و{1}", "{0}، و{1}", "{0}، و{1}"],
            ("ar", "narrow") => ["{0} و{1}"; 4],
            ("ja", "narrow") => ["{0}{1}"; 4],
            ("ja", "short" | "long") => SPACE,
            (_, "narrow") => SPACE,
            // Spanish unit lists: the 2-item form uses "y", but 3+ item lists are comma-joined in
            // short (only `long` keeps "y" before the final item).
            ("es", "long") => ["{0} y {1}", "{0}, {1}", "{0}, {1}", "{0} y {1}"],
            // CLDR uses a literal vav-dash in the Hebrew long-unit end pattern, even
            // before Hebrew text; unlike the conjunction, this pattern is not contextual.
            ("he", "long") => ["{0}, {1}", "{0}, {1}", "{0}, {1}", "{0} ו-{1}"],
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
    if lang == "he" {
        return match kind {
            "conjunction" => ["{0} ו{1}", "{0}, {1}", "{0}, {1}", "{0} ו{1}"],
            "disjunction" => ["{0} או {1}", "{0}, {1}", "{0}, {1}", "{0} או {1}"],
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

/// Cardinal plural category of `n` (an already-formatted non-negative number, given as its integer
/// value `i` plus whether it had a fractional part) for a language. Returns one of
/// "zero"/"one"/"two"/"few"/"many"/"other". A small subset of the CLDR plural rules.
/// The CLDR cardinal plural category. `e` is the compact/scientific exponent operand (0 for standard
/// notation); `has_fraction` proxies the CLDR `v != 0` operand test.
pub fn plural_cardinal(lang: &str, i: u64, has_fraction: bool, e: i32) -> &'static str {
    match lang {
        // English-like: one iff i==1 and no fraction.
        "en" | "de" | "nl" | "it" | "es" | "pt" | "sv" | "da" | "et" | "fi" => {
            if i == 1 && !has_fraction {
                "one"
            } else {
                "other"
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
