//! `Intl.Collator` (a locale-independent case-aware comparison; option surface complete).

use super::service::{
    brand_slot, collation_language, get_option, install_matching_locales, instance_proto,
    read_locale_matcher, resolve_matching,
};
use super::{ab, arg, canonicalize_locale_list, coerce_options, make_service};
use crate::interpreter::Interp;
use crate::value::{set_builtin, set_data, Gc, Value};

pub fn install(it: &mut Interp, ns: &Gc) {
    let (ctor, proto) = make_service(it, ns, "Collator", 0, construct);
    install_matching_locales(it, &ctor, collation_language);
    it.def_method(&proto, "resolvedOptions", 0, resolved_options);
    install_compare_getter(it, &proto);
}

fn install_compare_getter(it: &mut Interp, proto: &Gc) {
    let g = it.make_native("get compare", 0, |i, this, _| {
        let o = brand_slot(i, &this, "__co")?;
        if let Some(f) = o.borrow().props.get("__co_bound").map(|p| p.value()) {
            return Ok(f);
        }
        let f = i.make_native("", 2, |i, that, a| {
            compare(i, &that, &arg(a, 0), &arg(a, 1))
        });
        let bound = crate::intl::numberformat::bind_this(i, Value::Obj(f), this.clone());
        set_builtin(&o, "__co_bound", bound.clone());
        Ok(bound)
    });
    proto.borrow_mut().props.insert(
        "compare",
        crate::value::Property::accessor_prop(Some(Value::Obj(g)), None, false, true),
    );
}

fn construct(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    // Legacy service: callable without `new` (returns a fresh instance either way).
    let requested = canonicalize_locale_list(i, &arg(a, 0))?;
    let options = coerce_options(i, &arg(a, 1))?;
    let usage = get_option(i, &options, "usage", &["sort", "search"], Some("sort"))?.unwrap();
    read_locale_matcher(i, &options)?;
    let mut collation_opt = get_option(i, &options, "collation", &[], None)?;
    if let Some(c) = &mut collation_opt {
        if !super::locale::valid_type(c) {
            return Err(i.make_error("RangeError", format!("invalid collation: {c}")));
        }
        c.make_ascii_lowercase();
    }
    let numeric = {
        let v = ab(i.get_member(&options, "numeric"))?;
        if matches!(v, Value::Undefined) {
            None
        } else {
            Some(i.to_boolean(&v))
        }
    };
    let case_first = get_option(i, &options, "caseFirst", &["upper", "lower", "false"], None)?;
    let sensitivity = get_option(
        i,
        &options,
        "sensitivity",
        &["base", "accent", "case", "variant"],
        Some("variant"),
    )?
    .unwrap();
    let ignore_punct_opt = {
        let v = ab(i.get_member(&options, "ignorePunctuation"))?;
        if matches!(v, Value::Undefined) {
            None
        } else {
            Some(i.to_boolean(&v))
        }
    };
    let resolved = resolve_matching(&requested, &["co", "kn", "kf"], collation_language);
    // ignorePunctuation defaults per locale: the dictionary-ordered locales (Thai) default to true.
    let ignore_punct =
        ignore_punct_opt.unwrap_or_else(|| resolved.locale.split('-').next() == Some("th"));
    let kw = |k: &str| {
        resolved
            .keywords
            .iter()
            .find(|(kk, _)| kk == k)
            .map(|(_, v)| v.clone())
    };
    let numeric_opt = numeric;
    let case_first_opt = case_first.clone();
    // The option wins over the locale's -u- keyword; a bare -u-kn (empty value) means numeric=true.
    let numeric = numeric_opt.unwrap_or_else(|| match kw("kn") {
        Some(v) => v != "false",
        None => false,
    });
    let case_first = case_first_opt
        .clone()
        .or_else(|| kw("kf"))
        .unwrap_or_else(|| "false".to_string());
    // The `-u-co-` value must be a known collation type (never the reserved standard/search); an
    // unknown one falls back to "default".
    const COLLATIONS: [&str; 15] = [
        "compat", "dict", "emoji", "eor", "phonebk", "phonetic", "pinyin", "reformed", "searchjl",
        "stroke", "trad", "unihan", "zhuyin", "big5han", "gb2312",
    ];
    // A collation is *supported* per locale (phonebk for German; eor broadly). The `collation`
    // option overrides the -u-co extension when supported; an unsupported value is ignored.
    let res_lang = resolved
        .locale
        .split('-')
        .next()
        .unwrap_or("en")
        .to_string();
    let supported = |c: &str| supported_collation(&res_lang, c);
    let opt_co = collation_opt
        .filter(|c| COLLATIONS.contains(&c.as_str()) && supported(c))
        .filter(|_| usage == "sort");
    let ext_co = kw("co").filter(|c| COLLATIONS.contains(&c.as_str()) && supported(c));
    let collation = opt_co
        .clone()
        .or_else(|| ext_co.clone())
        .unwrap_or_else(|| "default".to_string());

    // ResolveLocale: reflect the surviving `-u-` keywords in the resolved locale string. A keyword
    // survives when its value came from the locale extension and no differing option overrode it
    // (keys are emitted in alphabetical order: co, kf, kn).
    let mut additions: Vec<(&str, String)> = Vec::new();
    if let Some(co) = ext_co {
        if opt_co.as_ref().is_none_or(|o| *o == co) {
            additions.push(("co", co));
        }
    }
    if let Some(kf) = kw("kf") {
        if ["upper", "lower", "false"].contains(&kf.as_str())
            && case_first_opt.as_deref().is_none_or(|o| o == kf)
        {
            additions.push(("kf", kf));
        }
    }
    if let Some(kn) = kw("kn") {
        let kn_bool = kn != "false";
        if numeric_opt.is_none_or(|o| o == kn_bool) {
            // Canonical form: the `true` value is elided (`-u-kn`), `false` is spelled out.
            additions.push((
                "kn",
                if kn_bool {
                    String::new()
                } else {
                    "false".to_string()
                },
            ));
        }
    }
    let locale = if additions.is_empty() {
        resolved.locale.clone()
    } else {
        let ext: String = additions
            .iter()
            .map(|(k, v)| {
                if v.is_empty() {
                    format!("-{k}")
                } else {
                    format!("-{k}-{v}")
                }
            })
            .collect();
        format!("{}-u{}", resolved.locale, ext)
    };

    // The letter order also knows languages that resolve to `en` here, such as Croatian, so it comes
    // from the requested locales.
    let letter_order = requested
        .iter()
        .find_map(|tag| LetterOrder::for_locale(tag, &usage))
        .unwrap_or(LetterOrder::Root);

    let obj = i.new_object();
    if let Some(proto) = instance_proto(i, "Intl.Collator")? {
        obj.borrow_mut().proto = Some(proto);
    }
    set_builtin(&obj, "__co", Value::Bool(true));
    set_builtin(&obj, "__co_locale", Value::from_string(locale));
    set_builtin(&obj, "__co_usage", Value::from_string(usage));
    set_builtin(&obj, "__co_sensitivity", Value::from_string(sensitivity));
    set_builtin(&obj, "__co_ignorepunct", Value::Bool(ignore_punct));
    set_builtin(&obj, "__co_numeric", Value::Bool(numeric));
    set_builtin(&obj, "__co_collation", Value::from_string(collation));
    set_builtin(&obj, "__co_casefirst", Value::from_string(case_first));
    set_builtin(
        &obj,
        "__co_letter_order",
        Value::from_string(letter_order.name().to_string()),
    );
    Ok(Value::Obj(obj))
}

fn compare(i: &mut Interp, this: &Value, a: &Value, b: &Value) -> Result<Value, Value> {
    let o = brand_slot(i, this, "__co")?;
    let get = |k: &str| match o.borrow().props.get(k).map(|p| p.value()) {
        Some(Value::Str(s)) => s.to_string(),
        _ => String::new(),
    };
    let getb = |k: &str| {
        matches!(
            o.borrow().props.get(k).map(|p| p.value()),
            Some(Value::Bool(true))
        )
    };
    let sa = ab(i.to_string(a))?.to_string();
    let sb = ab(i.to_string(b))?.to_string();
    let order = LetterOrder::from_name(&get("__co_letter_order"));
    let locale = get("__co_locale");
    let lang = locale.split('-').next().unwrap_or("");
    let sort = get("__co_usage") == "sort";
    let opts = CollateOpts {
        kurdish: lang == "ku" && sort,
        alphabet: if sort { lang } else { "" },
        backwards: lang == "fr" && locale.split('-').any(|p| p == "CA"),
        order,
        // Search imports Swedish standard; emoji and European ordering use their own tailoring.
        expand_thorn: order == LetterOrder::Sv
            && (!sort || !matches!(get("__co_collation").as_str(), "emoji" | "eor")),
        sensitivity: get("__co_sensitivity"),
        numeric: getb("__co_numeric"),
        ignore_punct: getb("__co_ignorepunct"),
        upper_first: get("__co_casefirst") == "upper",
        // German ä/ö/ü expand to ae/oe/ue under the phonebook collation and in search usage.
        expand_umlaut: lang == "de" && (get("__co_collation") == "phonebk" || !sort),
    };
    let ord = match collate(&sa, &sb, &opts) {
        std::cmp::Ordering::Less => -1.0,
        std::cmp::Ordering::Greater => 1.0,
        std::cmp::Ordering::Equal => 0.0,
    };
    Ok(Value::Num(ord))
}

struct CollateOpts<'a> {
    alphabet: &'a str,
    backwards: bool,
    kurdish: bool,
    order: LetterOrder,
    sensitivity: String,
    numeric: bool,
    ignore_punct: bool,
    upper_first: bool,
    expand_umlaut: bool,
    expand_thorn: bool,
}

/// Where a language sorts the Latin letters that have no canonical decomposition (ß, ł, æ, ...).
#[derive(Clone, Copy, PartialEq, Eq)]
enum LetterOrder {
    /// The CLDR root order of `special_letter`.
    Root,
    /// Root, plus the letters that Swedish, Spanish, Polish, Catalan search, or the languages with
    /// đ after d move (see `tailored_letter` and `tailored_decomposed`).
    Sv,
    Es,
    Pl,
    CaSearch,
    DStroke,
}

impl LetterOrder {
    const ALL: [LetterOrder; 6] = [
        LetterOrder::Root,
        LetterOrder::Sv,
        LetterOrder::Es,
        LetterOrder::Pl,
        LetterOrder::CaSearch,
        LetterOrder::DStroke,
    ];

    fn for_locale(tag: &str, usage: &str) -> Option<LetterOrder> {
        let mut subtags = tag.split('-');
        let language = subtags.next().unwrap_or("");
        Some(match (language, usage) {
            ("sv", _) => LetterOrder::Sv,
            ("es", _) => LetterOrder::Es,
            ("pl", "sort") => LetterOrder::Pl,
            ("ca", "search") => LetterOrder::CaSearch,
            ("hr" | "bs", _) | ("sl" | "vi", "sort") => LetterOrder::DStroke,
            ("sr", _) if subtags.next() == Some("Latn") => LetterOrder::DStroke,
            _ if collation_language(language) => LetterOrder::Root,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            LetterOrder::Root => "root",
            LetterOrder::Sv => "sv",
            LetterOrder::Es => "es",
            LetterOrder::Pl => "pl",
            LetterOrder::CaSearch => "ca-search",
            LetterOrder::DStroke => "d-stroke",
        }
    }

    fn from_name(name: &str) -> LetterOrder {
        Self::ALL
            .into_iter()
            .find(|order| order.name() == name)
            .unwrap_or(LetterOrder::Root)
    }
}

/// How a letter differs from its base letters when the primary weights and marks are equal.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    Plain,
    /// ß, æ and œ differ from ss, ae and oe at the accent and variant levels.
    Expansion,
    /// ſ differs from s at the accent and variant levels.
    LongS,
    /// ĳ differs from ij at the variant level only.
    Ligature,
    /// Distinct after its base at tertiary strength, within the same case (Swedish thorn).
    TailoredVariant,
}

/// One collation element: a primary (a lowercased letter and a slot that orders it after that
/// letter), the marks attached to it (secondary), its case (tertiary) and its class.
struct El {
    prim: u32,
    slot: u8,
    marks: Vec<u32>,
    upper: bool,
    class: Class,
}

impl El {
    fn plain(prim: u32, upper: bool) -> El {
        El {
            prim,
            slot: 0,
            marks: Vec::new(),
            upper,
            class: Class::Plain,
        }
    }

    fn placed(place: Place, upper: bool) -> El {
        El {
            slot: place.slot,
            marks: place.mark.into_iter().collect(),
            ..El::plain(place.letter as u32, upper)
        }
    }

    /// The primary weight: the letter, then the slot after that letter.
    fn primary(&self) -> u32 {
        (self.prim << 8) | u32::from(self.slot)
    }

    fn secondary(&self) -> (Class, &[u32]) {
        let class = match self.class {
            Class::Ligature | Class::TailoredVariant => Class::Plain,
            class => class,
        };
        (class, &self.marks)
    }

    fn tertiary(&self, upper_first: bool, variant: bool) -> (Class, bool, bool) {
        let tailored = self.class == Class::TailoredVariant;
        let class = if variant && !tailored {
            self.class
        } else {
            Class::Plain
        };
        (class, self.upper != upper_first, variant && tailored)
    }
}

/// Where a special letter sorts: after every word that starts with `letter` when `slot` is not 0,
/// or as `letter` with an accent when it has a mark.
struct Place {
    letter: char,
    slot: u8,
    mark: Option<u32>,
}

fn after(letter: char, slot: u8) -> Place {
    Place {
        letter,
        slot,
        mark: None,
    }
}

fn accented(letter: char, slot: u8, mark: u32) -> Place {
    Place {
        letter,
        slot,
        mark: Some(mark),
    }
}

/// Pseudo marks (private use, so they never equal a real combining mark) for letters that do not
/// decompose. They sort after the real marks, so ö comes before ø.
const PSEUDO: u32 = 0xF0000;
const AE_SV: u32 = PSEUDO + 1;
// The ogonek of sv ę is absorbed into a pseudo mark, so ę sorts after æ and after ä (U+0308).
const OGONEK_E_SV: u32 = PSEUDO + 2;
const STROKE: u32 = PSEUDO + 3;
const ETH: u32 = PSEUDO + 4;
const DOUBLE_ACUTE_SV: u32 = PSEUDO + 5;
const MIDDLE_DOT: u32 = PSEUDO + 6;
const OE_SV: u32 = PSEUDO + 7;
const CIRCUMFLEX_SV: u32 = PSEUDO + 8;
const SV_U_MARK: u32 = PSEUDO + 9;

/// Letters that sort as two base letters.
fn expansion(c: char) -> Option<([char; 2], Class)> {
    Some(match c {
        'æ' => (['a', 'e'], Class::Expansion),
        'œ' => (['o', 'e'], Class::Expansion),
        'ß' => (['s', 's'], Class::Expansion),
        'ĳ' => (['i', 'j'], Class::Ligature),
        _ => return None,
    })
}

/// The CLDR root place of the other lowercase letters without a canonical decomposition.
fn special_letter(c: char) -> Option<Place> {
    Some(match c {
        'ø' => accented('o', 0, STROKE),
        'đ' => accented('d', 0, STROKE),
        'ð' => accented('d', 0, ETH),
        'ħ' => accented('h', 0, STROKE),
        'ł' => accented('l', 0, STROKE),
        'ŀ' => accented('l', 0, MIDDLE_DOT),
        'ƒ' => after('f', 1),
        'ǥ' => after('g', 1),
        'ı' => after('i', 1),
        'ŋ' => after('n', 2),
        'ĸ' => after('q', 1),
        'ŧ' => after('t', 1),
        'ȝ' => after('y', 1),
        'þ' => after('z', 1),
        'ƿ' => after('z', 2),
        'ŉ' => after('z', 3),
        _ => return None,
    })
}

/// Letters that a tailoring moves away from their root place.
fn tailored_letter(order: LetterOrder, c: char) -> Option<Place> {
    Some(match (order, c) {
        (LetterOrder::Sv, 'æ') => accented('z', 4, AE_SV),
        (LetterOrder::Sv, 'ø') => accented('z', 5, STROKE),
        (LetterOrder::Sv, 'œ') => accented('z', 5, OE_SV),
        (LetterOrder::Sv, 'ŧ') => after('t', 2),
        (LetterOrder::Pl, 'ł') => after('l', 1),
        (LetterOrder::Pl, 'þ') => after('z', 3),
        (LetterOrder::Pl, 'ƿ') => after('z', 4),
        (LetterOrder::Pl, 'ŉ') => after('z', 5),
        // Swedish moves thorn away from z and reserves the third slot for å.
        (LetterOrder::Sv, 'ƿ') => after('z', 1),
        (LetterOrder::Sv, 'ŉ') => after('z', 2),
        (LetterOrder::CaSearch, 'ŀ') => after('l', 1),
        (LetterOrder::DStroke, 'đ') => after('d', 1),
        _ => return None,
    })
}

/// A tailored letter that decomposes into a base letter and a mark: its place, and whether the
/// mark is absorbed (the ring of å) instead of kept as a secondary weight.
fn tailored_decomposed(order: LetterOrder, base: char, mark: u32) -> Option<(Place, bool)> {
    Some(match (order, base, mark) {
        (LetterOrder::Sv, 'a', 0x30A) => (after('z', 3), true),
        (LetterOrder::Sv, 'a', 0x308) => (after('z', 4), false),
        (LetterOrder::Sv, 'e', 0x328) => (accented('z', 4, OGONEK_E_SV), true),
        (LetterOrder::Sv, 'o', 0x308) => (after('z', 5), false),
        (LetterOrder::Sv, 'o', 0x302) => (accented('z', 5, CIRCUMFLEX_SV), true),
        (LetterOrder::Sv, 'o', 0x30B) => (accented('z', 5, DOUBLE_ACUTE_SV), true),
        (LetterOrder::Sv, 'u', 0x308 | 0x30B) => (accented('y', 0, SV_U_MARK), false),
        (LetterOrder::Es, 'n', 0x303) => (after('n', 1), false),
        (LetterOrder::Pl, 'a' | 'e', 0x328) => (after(base, 1), true),
        (LetterOrder::Pl, 'c' | 'n' | 'o' | 's' | 'z', 0x301) => (after(base, 1), true),
        (LetterOrder::Pl, 'z', 0x307) => (after('z', 2), true),
        _ => return None,
    })
}

/// Return the position and whether the following NFD code point belongs to this letter.
fn alphabet_place(lang: &str, base: char, upper: bool, next: Option<u32>) -> Option<(Place, bool)> {
    let next = next
        .and_then(char::from_u32)
        .map(|c| c.to_ascii_lowercase());
    let nordic = matches!(lang, "da" | "nb" | "nn" | "no" | "fo" | "kl");
    let turkic = matches!(lang, "tr" | "az");
    let place = match (lang, base, next) {
        // Root reserves the first three slots after z for þ, ƿ and ŉ.
        (_, 'a', Some('a')) if nordic => accented('z', 6, PSEUDO),
        (_, 'a', Some('\u{30a}')) if nordic || lang == "is" => after('z', 6),
        (_, 'a', Some('\u{308}')) if nordic || lang == "is" => accented('z', 4, PSEUDO),
        (_, 'o', Some('\u{308}')) if nordic => accented('z', 5, PSEUDO),
        ("is", 'o', Some('\u{308}')) => after('z', 5),
        ("fi", 'a', Some('\u{30a}')) => after('z', 4),
        ("fi", 'a', Some('\u{308}')) => after('z', 5),
        ("fi", 'o', Some('\u{308}')) => after('z', 6),
        ("se" | "smn", 'a', Some('\u{30a}')) => after('z', 6),
        ("se" | "smn", 'a', Some('\u{308}')) => after('z', 7),
        ("se" | "smn", 'o', Some('\u{308}')) => after('z', 8),
        ("se", 'o', Some('\u{303}')) => after('z', 9),
        ("et", 's', Some('\u{30c}')) => after('s', 1),
        ("et", 'z', Some('\u{30c}')) => after('s', 3),
        ("et", 'o', Some('\u{303}')) => after('w', 1),
        ("et", 'a', Some('\u{308}')) => after('w', 2),
        ("et", 'o', Some('\u{308}')) => after('w', 3),
        ("et", 'u', Some('\u{308}')) => after('w', 4),
        ("tk", 'z', Some('\u{30c}')) => after('j', 1),
        ("cy", 'n', Some('g')) => after('g', 1),
        ("cs" | "sk" | "cy", 'c', Some('h')) => after(if lang == "cy" { 'c' } else { 'h' }, 1),
        (_, 'i', Some('\u{307}')) if turkic && upper => after('i', 0),
        _ => {
            let single = match (lang, base) {
                (_, 'æ') if nordic || lang == "is" => after('z', 4),
                (_, 'ø') if nordic => after('z', 5),
                ("is", 'ø') => accented('z', 5, STROKE),
                ("is", 'ð') => after('d', 1),
                ("fi", 'æ') => accented('z', 5, AE_SV),
                ("fi", 'ø') => accented('z', 6, STROKE),
                ("se", 'ø') | ("smn", 'æ') => after('z', 4),
                ("se", 'æ') | ("smn", 'ø') => after('z', 5),
                ("smn", 'þ') => after('z', 9),
                ("smn", 'ƿ') => after('z', 10),
                ("smn", 'ŉ') => after('z', 11),
                ("cy", 'ǥ') => after('g', 2),
                ("se", 'þ') => after('t', 2),
                ("et", 'z') => after('s', 2),
                ("lt" | "lv" | "fy", 'y') => accented('i', 0, PSEUDO),
                ("az" | "ee", 'x') => after('h', 1),
                ("az", 'q') => after('k', 1),
                (_, 'ı') if turkic => after('h', 2),
                (_, 'i') if turkic && upper => after('h', 2),
                ("mt", 'ħ') => after('h', 1),
                ("af", 'ŉ') => after('n', 1),
                ("haw", 'e' | 'i' | 'o' | 'u') => after('a', base as u8),
                _ => return None,
            };
            return Some((single, false));
        }
    };
    Some((place, true))
}

fn elements(s: &str, opts: &CollateOpts<'_>) -> Vec<El> {
    let cps = crate::jstr::code_points(s);
    let nfd = crate::unicode_norm_impl::decompose(&cps, false);
    let mut els: Vec<El> = Vec::with_capacity(nfd.len());
    let mut k = 0;
    while k < nfd.len() {
        let cp = nfd[k];
        k += 1;
        if crate::unicode_norm_impl::ccc(cp) != 0 {
            if let Some(last) = els.last_mut() {
                // The root secondary order places the ring before the diaeresis.
                last.marks.push(match cp {
                    0x30a => 0x308,
                    0x308 => 0x30a,
                    _ => cp,
                });
                continue;
            }
        }
        if opts.ignore_punct && is_collation_ignorable(cp) {
            continue;
        }
        let ch = char::from_u32(cp);
        let upper = ch.map(|c| c.is_uppercase()).unwrap_or(false);
        let lower = ch.map(|c| c.to_lowercase().next().unwrap_or(c));
        let prim = lower.map(|c| c as u32).unwrap_or(cp);
        // German phonebook/search expansion: ä → "ae" at the primary level, with the umlaut
        // kept as a secondary difference (so AE < Ä).
        if opts.expand_umlaut && matches!(prim, 0x61 | 0x6F | 0x75) && nfd.get(k) == Some(&0x308) {
            k += 1;
            els.push(El {
                marks: vec![0x308],
                ..El::plain(prim, upper)
            });
            els.push(El::plain('e' as u32, false));
            continue;
        }
        if let Some(mut base) = lower {
            if base == 'l' && nfd.get(k) == Some(&0xb7) {
                base = 'ŀ';
                k += 1;
            }
            if let Some((place, consume)) =
                alphabet_place(opts.alphabet, base, upper, nfd.get(k).copied())
            {
                k += usize::from(consume);
                els.push(El::placed(place, upper));
                continue;
            }
            if let Some((place, absorbs_mark)) = nfd
                .get(k)
                .and_then(|&mark| tailored_decomposed(opts.order, base, mark))
            {
                if absorbs_mark {
                    k += 1;
                }
                els.push(El::placed(place, upper));
                continue;
            }
            // CLDR Swedish standard: &t<<<þ/h and &T<<<Þ/H. Only the first element
            // gets the tailored tertiary weight; the h (or H) is the ordinary extension.
            if base == 'þ' && opts.expand_thorn {
                els.push(El {
                    class: Class::TailoredVariant,
                    ..El::plain('t' as u32, upper)
                });
                els.push(El::plain('h' as u32, upper));
                continue;
            }
            if let Some(place) = tailored_letter(opts.order, base).or_else(|| special_letter(base))
            {
                // The stroke and eth secondary sequences sort in reverse order in fr-CA.
                let place = if opts.backwards && base == 'ð' {
                    accented('d', 0, STROKE - 1)
                } else {
                    place
                };
                els.push(El::placed(place, upper));
                continue;
            }
            if let Some((letters, class)) = expansion(base) {
                els.extend(letters.map(|letter| El {
                    class,
                    ..El::plain(letter as u32, upper)
                }));
                continue;
            }
            if base == 'ſ' {
                els.push(El {
                    class: Class::LongS,
                    ..El::plain('s' as u32, upper)
                });
                continue;
            }
        }
        els.push(El::plain(prim, upper));
    }
    if opts.kurdish {
        // Kurdish treats ç, ê, î, ş and û as separate primary letters.
        // Leave ASCII digit weights intact for numeric collation.
        for el in &mut els {
            if el.prim < 0x61 {
                continue;
            }
            let mark = match el.prim {
                0x63 | 0x73 => Some(0x327),
                0x65 | 0x69 | 0x75 => Some(0x302),
                _ => None,
            };
            el.prim *= 2;
            if let Some(index) = el.marks.iter().position(|m| Some(*m) == mark) {
                el.marks.remove(index);
                el.prim += 1;
            }
        }
    }
    els
}

fn is_collation_ignorable(cp: u32) -> bool {
    match char::from_u32(cp) {
        Some(c) => c.is_whitespace() || c.is_ascii_punctuation() || (0x2000..=0x206F).contains(&cp),
        None => false,
    }
}

/// A three-level (primary letters / secondary accents / tertiary case) comparison, with an
/// optional numeric mode that compares digit runs by value at the primary level.
fn collate(a: &str, b: &str, opts: &CollateOpts<'_>) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let ea = elements(a, opts);
    let eb = elements(b, opts);
    // Primary.
    let prim = if opts.numeric {
        cmp_primary_numeric(&ea, &eb)
    } else {
        ea.iter().map(El::primary).cmp(eb.iter().map(El::primary))
    };
    if prim != Ordering::Equal {
        return prim;
    }
    let sens = opts.sensitivity.as_str();
    // Secondary (accents, and the class of expansions).
    if sens == "accent" || sens == "variant" {
        let left = ea.iter().map(El::secondary);
        let right = eb.iter().map(El::secondary);
        let sec = if opts.backwards {
            left.rev().cmp(right.rev())
        } else {
            left.cmp(right)
        };
        if sec != Ordering::Equal {
            return sec;
        }
    }
    // Tertiary (case): lowercase first unless caseFirst is "upper".
    if sens == "case" || sens == "variant" {
        let variant = sens == "variant";
        let weight = |e: &El| e.tertiary(opts.upper_first, variant);
        let ter = ea.iter().map(weight).cmp(eb.iter().map(weight));
        if ter != Ordering::Equal {
            return ter;
        }
    }
    Ordering::Equal
}

fn cmp_primary_numeric(a: &[El], b: &[El]) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let is_digit = |e: &El| (0x30..=0x39).contains(&e.prim);
    let (mut i, mut j) = (0, 0);
    loop {
        match (a.get(i), b.get(j)) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                if is_digit(x) && is_digit(y) {
                    // Compare whole digit runs by numeric value, then by run position.
                    let (si, sj) = (i, j);
                    while a.get(i).map(is_digit).unwrap_or(false) {
                        i += 1;
                    }
                    while b.get(j).map(is_digit).unwrap_or(false) {
                        j += 1;
                    }
                    let da: String = a[si..i].iter().map(|e| (e.prim as u8) as char).collect();
                    let db: String = b[sj..j].iter().map(|e| (e.prim as u8) as char).collect();
                    let (ta, tb) = (da.trim_start_matches('0'), db.trim_start_matches('0'));
                    let c = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                    if c != Ordering::Equal {
                        return c;
                    }
                } else {
                    let c = x.primary().cmp(&y.primary());
                    if c != Ordering::Equal {
                        return c;
                    }
                    i += 1;
                    j += 1;
                }
            }
        }
    }
}

fn resolved_options(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    let o = brand_slot(i, &this, "__co")?;
    let get = |k: &str| {
        o.borrow()
            .props
            .get(k)
            .map(|p| p.value())
            .unwrap_or(Value::Undefined)
    };
    let res = i.new_object();
    set_data(&res, "locale", get("__co_locale"));
    set_data(&res, "usage", get("__co_usage"));
    set_data(&res, "sensitivity", get("__co_sensitivity"));
    set_data(&res, "ignorePunctuation", get("__co_ignorepunct"));
    set_data(&res, "collation", get("__co_collation"));
    set_data(&res, "numeric", get("__co_numeric"));
    set_data(&res, "caseFirst", get("__co_casefirst"));
    Ok(Value::Obj(res))
}

/// Whether a locale's Collator supports a collation type (mirrors the CLDR availability that
/// Intl.supportedValuesOf("collation") reflects). "eor"/"emoji" are available everywhere.
fn supported_collation(lang: &str, c: &str) -> bool {
    match c {
        "eor" | "emoji" => true,
        "phonebk" => lang == "de",
        "compat" => lang == "ar",
        "trad" => lang == "es",
        "dict" => lang == "si",
        "phonetic" => lang == "ln",
        "reformed" => lang == "sv",
        "searchjl" => lang == "ko",
        "pinyin" | "stroke" | "zhuyin" | "big5han" | "gb2312" | "unihan" => lang == "zh",
        _ => false,
    }
}
