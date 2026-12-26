//! `Intl.PluralRules` (a subset: cardinal rules for a few languages, plus a coarse ordinal).

use super::numberformat::{
    check_rounding_increment, format_magnitude, interpret_digits, read_raw_digits,
    read_rounding_increment, to_intl_number, ExactDec,
};
use super::service::{
    brand_slot, get_option, install_matching_locales, instance_proto, read_locale_matcher,
    resolve_matching, supported_language,
};
use super::{
    ab, arg, canonicalize_locale_list, data, get_options_object as coerce_options, make_service,
    tags,
};
use crate::eval::Hint;
use crate::interpreter::Interp;
use crate::value::{set_builtin, set_data, Gc, Value};

fn plural_language(lang: &str) -> bool {
    matches!(lang, "da" | "tr") || supported_language(lang)
}

fn only_other(o: &Gc, lang: &str) -> bool {
    matches!(lang, "da" | "tr")
        && matches!(
            o.borrow().props.get("__pr_type").map(|p| p.value()),
            Some(Value::Str(s)) if &*s == "ordinal"
        )
}

pub fn install(it: &mut Interp, ns: &crate::value::Gc) {
    let (ctor, proto) = make_service(it, ns, "PluralRules", 0, construct);
    install_matching_locales(it, &ctor, plural_language);
    it.def_method(&proto, "select", 1, |i, this, a| {
        select(i, &this, &arg(a, 0))
    });
    it.def_method(&proto, "selectRange", 2, |i, this, a| {
        select_range(i, &this, &arg(a, 0), &arg(a, 1))
    });
    it.def_method(&proto, "resolvedOptions", 0, resolved_options);
}

fn construct(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    if !i.constructing {
        return Err(i.make_error("TypeError", "Intl.PluralRules requires 'new'"));
    }
    let requested = canonicalize_locale_list(i, &arg(a, 0))?;
    let options = coerce_options(i, &arg(a, 1))?;
    read_locale_matcher(i, &options)?;
    let kind = get_option(
        i,
        &options,
        "type",
        &["cardinal", "ordinal"],
        Some("cardinal"),
    )?
    .unwrap();
    // Read order: type, notation, compactDisplay, then the digit + rounding options.
    let notation = get_option(
        i,
        &options,
        "notation",
        &["standard", "scientific", "engineering", "compact"],
        Some("standard"),
    )?
    .unwrap();
    let compact_display = get_option(
        i,
        &options,
        "compactDisplay",
        &["short", "long"],
        Some("short"),
    )?
    .unwrap();
    let raw = read_raw_digits(i, &options)?;
    let rounding_increment = read_rounding_increment(i, &options)?;
    let rounding_mode = get_option(
        i,
        &options,
        "roundingMode",
        &[
            "ceil",
            "floor",
            "expand",
            "trunc",
            "halfCeil",
            "halfFloor",
            "halfExpand",
            "halfTrunc",
            "halfEven",
        ],
        Some("halfExpand"),
    )?
    .unwrap();
    let priority = get_option(
        i,
        &options,
        "roundingPriority",
        &["auto", "morePrecision", "lessPrecision"],
        Some("auto"),
    )?
    .unwrap();
    // Every digit option is read before they are validated together.
    let trailing_zero = get_option(
        i,
        &options,
        "trailingZeroDisplay",
        &["auto", "stripIfInteger"],
        Some("auto"),
    )?
    .unwrap();
    // The digit bounds and rounding type, derived as NumberFormat derives them (SetNumberFormatDigitOptions).
    // Compact uses the standard defaults in resolvedOptions; its select stays unrounded.
    let digit_notation = if notation == "compact" {
        "standard"
    } else {
        notation.as_str()
    };
    let digits = interpret_digits(
        i,
        &raw,
        "decimal",
        digit_notation,
        &priority,
        2,
        rounding_increment,
    )?;
    check_rounding_increment(i, &digits, rounding_increment)?;
    let resolved = resolve_matching(&requested, &[], plural_language);
    let resolved_lang = resolved
        .locale
        .split('-')
        .next()
        .unwrap_or("en")
        .to_string();
    // Rounding applies to cardinal rules for a language in `plural_language`. Compact notation is not
    // rounded. pt-PT has a visible-zero rule that lumen's pt rules lack, so it keeps the unrounded
    // selection. A request for an unsupported language resolves to English and keeps it too. With no
    // request the locale is the resolved one, so it is judged by its language like any other.
    let supported = kind == "cardinal"
        && notation != "compact"
        && resolved.locale != "pt-PT"
        && plural_language(&resolved_lang)
        && (requested.is_empty()
            || requested.iter().any(|tag| {
                tags::parse(tag).is_some_and(|parsed| parsed.language == resolved_lang)
            }));
    let zeros = supported && data::plural_counts_zeros(&resolved_lang);

    let obj = i.new_object();
    if let Some(proto) = instance_proto(i, "Intl.PluralRules")? {
        obj.borrow_mut().proto = Some(proto);
    }
    set_builtin(&obj, "__pr", Value::Bool(true));
    set_builtin(&obj, "__pr_locale", Value::from_string(resolved.locale));
    set_builtin(&obj, "__pr_type", Value::from_string(kind));
    set_builtin(&obj, "__pr_round", Value::Bool(supported));
    set_builtin(&obj, "__pr_zeros", Value::Bool(zeros));
    // Named as NumberFormat names them, whose rounding `operands` shares.
    set_builtin(&obj, "__nf_minint", Value::Num(digits.min_int as f64));
    set_builtin(&obj, "__nf_minfrac", Value::Num(digits.min_frac as f64));
    set_builtin(&obj, "__nf_maxfrac", Value::Num(digits.max_frac as f64));
    set_builtin(&obj, "__pr_notation", Value::from_string(notation.clone()));
    set_builtin(
        &obj,
        "__pr_compactdisplay",
        Value::from_string(compact_display),
    );
    set_builtin(
        &obj,
        "__nf_roundingincrement",
        Value::Num(rounding_increment as f64),
    );
    set_builtin(&obj, "__nf_roundingmode", Value::from_string(rounding_mode));
    set_builtin(&obj, "__nf_roundingpriority", Value::from_string(priority));
    set_builtin(&obj, "__nf_roundingtype", Value::str(digits.rounding_type));
    set_builtin(&obj, "__nf_trailingzero", Value::from_string(trailing_zero));
    if let (Some(mn), Some(mx)) = (digits.min_sig, digits.max_sig) {
        set_builtin(&obj, "__nf_minsig", Value::Num(mn as f64));
        set_builtin(&obj, "__nf_maxsig", Value::Num(mx as f64));
    }
    Ok(Value::Obj(obj))
}

/// The operands of a plural rule for one input value.
struct Operands {
    /// The integer part. A BigInt too large for `u64` keeps its last 18 digits and stays large,
    /// which is all the rules look at.
    int: u64,
    has_fraction: bool,
    /// Whether the visible fraction digits, read as an integer, are 1 (CLDR `f = 1`). Only the rounded
    /// path sets it.
    fraction_is_one: bool,
    /// The largest multiple of three not above the decimal exponent. Only `unrounded_operands` sets it,
    /// because compact notation is the only notation that reads it and it never takes the rounded path.
    exponent: i32,
}

/// ToIntlMathematicalValue, rounded with the digit options as NumberFormat rounds it, then reduced to
/// plural operands. NaN is `Err(true)` and an infinity is `Err(false)`. `zeros` says whether visible
/// fraction zeros count.
fn operands(
    i: &mut Interp,
    o: &Gc,
    zeros: bool,
    value: &Value,
) -> Result<Result<Operands, bool>, Value> {
    let number = to_intl_number(i, value)?;
    if number.exact.is_none() && !number.value.is_finite() {
        return Ok(Err(number.value.is_nan()));
    }
    let x = number
        .exact
        .unwrap_or_else(|| ExactDec::from_f64(number.value));
    // The category is that of the number as it is printed in standard, scientific and engineering
    // notation. Scientific and engineering select on the unscaled number, as they do in Node.
    let mut text = format_magnitude(&x, number.value.is_sign_negative(), o);
    // stripIfInteger drops a fraction made only of zeros, as NumberFormat does for an integer result.
    let strip = matches!(
        o.borrow().props.get("__nf_trailingzero").map(|p| p.value()),
        Some(Value::Str(s)) if &*s == "stripIfInteger"
    );
    if let Some(dot) = text.find('.') {
        if strip && text[dot + 1..].bytes().all(|b| b == b'0') {
            text.truncate(dot);
        }
    }
    let (int, frac) = text.split_once('.').unwrap_or((text.as_str(), ""));
    Ok(Ok(Operands {
        int: int_operand(int),
        has_fraction: frac.bytes().any(|b| b != b'0') || (zeros && !frac.is_empty()),
        fraction_is_one: frac.trim_start_matches('0') == "1",
        exponent: 0,
    }))
}

/// ToIntlMathematicalValue without rounding: a Number's digits as they are, a BigInt's exact digits.
/// Used for selectRange, for ordinals, for compact notation and for unsupported languages, where the
/// selection is what it was before rounding was added.
fn unrounded_operands(i: &mut Interp, value: &Value) -> Result<Result<Operands, bool>, Value> {
    let primitive = ab(i.to_primitive(value, Hint::Number))?;
    if let Value::BigInt(b) = &primitive {
        let text = b.to_string_radix(10);
        let digits = text.trim_start_matches('-');
        return Ok(Ok(Operands {
            int: int_operand(digits),
            has_fraction: false,
            fraction_is_one: false,
            exponent: (digits.len() as i32 - 1) / 3 * 3,
        }));
    }
    let x = ab(i.to_number(&primitive))?.abs();
    if !x.is_finite() {
        return Ok(Err(x.is_nan()));
    }
    let mut exponent = 0;
    let mut scaled = x;
    while scaled >= 1000.0 {
        scaled /= 1000.0;
        exponent += 3;
    }
    Ok(Ok(Operands {
        int: x.trunc() as u64,
        has_fraction: x.fract() != 0.0,
        fraction_is_one: false,
        exponent,
    }))
}

/// The integer operand of a digit string. A string too long for `u64` keeps its last 18 digits and
/// stays large, which is all the rules look at.
fn int_operand(digits: &str) -> u64 {
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return 0;
    }
    digits.parse().unwrap_or_else(|_| {
        const TAIL: usize = 18;
        10u64.pow(TAIL as u32) + digits[digits.len() - TAIL..].parse::<u64>().unwrap_or(0)
    })
}

/// A boolean that `construct` stored on the instance.
fn stored_flag(o: &Gc, key: &str) -> bool {
    matches!(
        o.borrow().props.get(key).map(|p| p.value()),
        Some(Value::Bool(true))
    )
}

fn select(i: &mut Interp, this: &Value, n: &Value) -> Result<Value, Value> {
    let o = brand_slot(i, this, "__pr")?;
    let locale = match o.borrow().props.get("__pr_locale").map(|p| p.value()) {
        Some(Value::Str(s)) => s.to_string(),
        _ => "en".to_string(),
    };
    let lang = locale.split('-').next().unwrap_or("en");
    let rounded = stored_flag(&o, "__pr_round");
    let x = if rounded {
        operands(i, &o, stored_flag(&o, "__pr_zeros"), n)?
    } else {
        unrounded_operands(i, n)?
    };
    let compact = matches!(
        o.borrow().props.get("__pr_notation").map(|p| p.value()),
        Some(Value::Str(s)) if &*s == "compact"
    );
    let cat = match x {
        _ if only_other(&o, lang) => "other",
        Ok(x) => {
            let e = if compact { x.exponent } else { 0 };
            if rounded {
                data::plural_cardinal_rounded(lang, x.int, x.has_fraction, x.fraction_is_one, e)
            } else {
                data::plural_cardinal(lang, x.int, x.has_fraction, e)
            }
        }
        Err(_) => "other",
    };
    Ok(Value::str(cat))
}

/// PluralRules.prototype.selectRange: both endpoints are required and must be numbers (NaN throws
/// RangeError). Turkish one–one ranges are an exception to using the end category.
fn select_range(i: &mut Interp, this: &Value, start: &Value, end: &Value) -> Result<Value, Value> {
    let o = brand_slot(i, this, "__pr")?;
    if matches!(start, Value::Undefined) || matches!(end, Value::Undefined) {
        return Err(i.make_error("TypeError", "selectRange requires two numbers"));
    }
    let locale = match o.borrow().props.get("__pr_locale").map(|p| p.value()) {
        Some(Value::Str(s)) => s.to_string(),
        _ => "en".to_string(),
    };
    let lang = locale.split('-').next().unwrap_or("en");
    let endpoint = |i: &mut Interp, value: &Value| {
        if matches!(lang, "da" | "tr") && stored_flag(&o, "__pr_round") {
            operands(i, &o, false, value)
        } else {
            unrounded_operands(i, value)
        }
    };
    let x = endpoint(i, start)?;
    let y = endpoint(i, end)?;
    if matches!(x, Err(true)) || matches!(y, Err(true)) {
        return Err(i.make_error("RangeError", "selectRange arguments must not be NaN"));
    }
    let cat = match y {
        _ if only_other(&o, lang) => "other",
        // Turkish one–one ranges are plural, unlike other–one ranges.
        Ok(_) if lang == "tr" && matches!(x, Ok(ref a) if a.int == 1 && !a.has_fraction) => "other",
        Ok(y) => data::plural_cardinal(lang, y.int, y.has_fraction, 0),
        Err(_) => "other",
    };
    Ok(Value::str(cat))
}

fn resolved_options(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    let o = brand_slot(i, &this, "__pr")?;
    let get = |k: &str| {
        o.borrow()
            .props
            .get(k)
            .map(|p| p.value())
            .unwrap_or(Value::Undefined)
    };
    let res = i.new_object();
    set_data(&res, "locale", get("__pr_locale"));
    set_data(&res, "type", get("__pr_type"));
    set_data(&res, "notation", get("__pr_notation"));
    // compactDisplay is present only for compact notation.
    if matches!(get("__pr_notation"), Value::Str(s) if &*s == "compact") {
        set_data(&res, "compactDisplay", get("__pr_compactdisplay"));
    }
    set_data(&res, "minimumIntegerDigits", get("__nf_minint"));
    // As NumberFormat reports them: fraction digits unless only significant digits apply, and both
    // under a *Precision rounding type.
    let precision = matches!(get("__nf_roundingtype"), Value::Str(s) if s.contains("Precision"));
    let has_sig = !matches!(get("__nf_minsig"), Value::Undefined);
    if !has_sig || precision {
        set_data(&res, "minimumFractionDigits", get("__nf_minfrac"));
        set_data(&res, "maximumFractionDigits", get("__nf_maxfrac"));
    }
    // Significant-digit bounds, when significant-digit rounding is in effect, precede pluralCategories.
    if has_sig {
        set_data(&res, "minimumSignificantDigits", get("__nf_minsig"));
        set_data(&res, "maximumSignificantDigits", get("__nf_maxsig"));
    }
    let locale = match get("__pr_locale") {
        Value::Str(s) => s.to_string(),
        _ => "en".to_string(),
    };
    let lang = locale.split('-').next().unwrap_or("en").to_string();
    let categories: &[&str] = if only_other(&o, &lang) {
        &["other"]
    } else {
        data::plural_categories(&lang)
    };
    let cats: Vec<Value> = categories.iter().map(|s| Value::str(*s)).collect();
    // pluralCategories precedes roundingMode in the resolvedOptions key order.
    set_data(&res, "pluralCategories", i.make_array(cats));
    set_data(&res, "roundingIncrement", get("__nf_roundingincrement"));
    set_data(&res, "roundingMode", get("__nf_roundingmode"));
    set_data(&res, "roundingPriority", get("__nf_roundingpriority"));
    set_data(&res, "trailingZeroDisplay", get("__nf_trailingzero"));
    Ok(Value::Obj(res))
}
