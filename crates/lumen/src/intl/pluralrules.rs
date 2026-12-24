//! `Intl.PluralRules` (CLDR cardinal and ordinal rules for a subset of languages; the digit
//! options, roundingMode, roundingPriority and trailingZeroDisplay round the number first,
//! roundingIncrement is read but not applied).

use super::numberformat::{round_fraction_dec, round_priority, round_significant_dec};
use super::service::{
    brand_slot, get_option, install_supported_locales, instance_proto, read_locale_matcher,
    resolve_locale,
};
use super::{
    ab, arg, canonicalize_locale_list, data, get_options_object as coerce_options, make_service,
};
use crate::eval::Hint;
use crate::interpreter::Interp;
use crate::value::{set_builtin, set_data, Gc, Value};

pub fn install(it: &mut Interp, ns: &crate::value::Gc) {
    let (ctor, proto) = make_service(it, ns, "PluralRules", 0, construct);
    install_supported_locales(it, &ctor);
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
    let min_int = read_digits(i, &options, "minimumIntegerDigits", 1, 21, 1)?;
    let min_frac = read_digits(i, &options, "minimumFractionDigits", 0, 100, 0)?;
    let max_frac_default = min_frac.max(3);
    let max_frac = read_digits(
        i,
        &options,
        "maximumFractionDigits",
        min_frac,
        100,
        max_frac_default,
    )?;
    let mnsd = read_digits_opt(i, &options, "minimumSignificantDigits", 1, 21)?;
    let mxsd = read_digits_opt(i, &options, "maximumSignificantDigits", 1, 21)?;
    let _rinc = {
        let v = ab(i.get_member(&options, "roundingIncrement"))?;
        if matches!(v, Value::Undefined) {
            1.0
        } else {
            ab(i.to_number(&v))?
        }
    };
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
    let rounding_priority = get_option(
        i,
        &options,
        "roundingPriority",
        &["auto", "morePrecision", "lessPrecision"],
        Some("auto"),
    )?
    .unwrap();
    let trailing_zero = get_option(
        i,
        &options,
        "trailingZeroDisplay",
        &["auto", "stripIfInteger"],
        Some("auto"),
    )?
    .unwrap();
    // Significant digits are in effect when either bound is present or when roundingPriority
    // compares them with the fraction digits; both are resolved (min->1, max->21).
    let (min_sig, max_sig) = if mnsd.is_some() || mxsd.is_some() || rounding_priority != "auto" {
        (Some(mnsd.unwrap_or(1)), Some(mxsd.unwrap_or(21)))
    } else {
        (None, None)
    };
    let resolved = resolve_locale(i, &requested, &[]);

    let obj = i.new_object();
    if let Some(proto) = instance_proto(i, "Intl.PluralRules")? {
        obj.borrow_mut().proto = Some(proto);
    }
    set_builtin(&obj, "__pr", Value::Bool(true));
    set_builtin(&obj, "__pr_locale", Value::from_string(resolved.locale));
    set_builtin(&obj, "__pr_type", Value::from_string(kind));
    set_builtin(&obj, "__pr_minint", Value::Num(min_int as f64));
    set_builtin(&obj, "__pr_minfrac", Value::Num(min_frac as f64));
    set_builtin(&obj, "__pr_maxfrac", Value::Num(max_frac as f64));
    set_builtin(&obj, "__pr_notation", Value::from_string(notation.clone()));
    set_builtin(
        &obj,
        "__pr_compactdisplay",
        Value::from_string(compact_display),
    );
    set_builtin(&obj, "__pr_roundingmode", Value::from_string(rounding_mode));
    set_builtin(
        &obj,
        "__pr_roundingpriority",
        Value::from_string(rounding_priority),
    );
    set_builtin(&obj, "__pr_trailingzero", Value::from_string(trailing_zero));
    if let (Some(mn), Some(mx)) = (min_sig, max_sig) {
        set_builtin(&obj, "__pr_minsig", Value::Num(mn as f64));
        set_builtin(&obj, "__pr_maxsig", Value::Num(mx as f64));
    }
    Ok(Value::Obj(obj))
}

fn read_digits(
    i: &mut Interp,
    options: &Value,
    prop: &str,
    lo: u32,
    hi: u32,
    fallback: u32,
) -> Result<u32, Value> {
    let v = ab(i.get_member(options, prop))?;
    if matches!(v, Value::Undefined) {
        return Ok(fallback);
    }
    let n = ab(i.to_number(&v))?;
    if n.is_nan() || n < lo as f64 || n > hi as f64 {
        return Err(i.make_error("RangeError", format!("{prop} out of range")));
    }
    Ok(n.floor() as u32)
}

fn read_digits_opt(
    i: &mut Interp,
    options: &Value,
    prop: &str,
    lo: u32,
    hi: u32,
) -> Result<Option<u32>, Value> {
    let v = ab(i.get_member(options, prop))?;
    if matches!(v, Value::Undefined) {
        return Ok(None);
    }
    let n = ab(i.to_number(&v))?;
    if n.is_nan() || n < lo as f64 || n > hi as f64 {
        return Err(i.make_error("RangeError", format!("{prop} out of range")));
    }
    Ok(Some(n.floor() as u32))
}

// Keep integer digits for BigInt inputs, including values beyond the f64 range.
enum Input {
    Number(f64),
    Integer(String),
}

fn operands(i: &mut Interp, value: &Value) -> Result<Input, Value> {
    let primitive = ab(i.to_primitive(value, Hint::Number))?;
    if let Value::BigInt(b) = &primitive {
        return Ok(Input::Integer(b.to_string_radix(10)));
    }
    Ok(Input::Number(ab(i.to_number(&primitive))?))
}

fn select(i: &mut Interp, this: &Value, n: &Value) -> Result<Value, Value> {
    let o = brand_slot(i, this, "__pr")?;
    Ok(Value::str(resolve_plural(&o, operands(i, n)?)))
}

/// ResolvePlural: the category of `x` once it is rounded with the rules' digit options, so the
/// visible fraction digits count (`minimumFractionDigits: 1` makes ru 5 "5.0", which is other).
/// roundingPriority picks between the significant-digit and fraction-digit roundings as
/// NumberFormat does, and trailingZeroDisplay "stripIfInteger" drops the fraction digits of a
/// rounded whole number. The rules' `type` picks the cardinal or ordinal rules.
fn resolve_plural(o: &Gc, input: Input) -> &'static str {
    let x = match &input {
        Input::Number(n) => *n,
        Input::Integer(s) => s.parse().unwrap_or(f64::INFINITY),
    };
    if matches!(input, Input::Number(_)) && !x.is_finite() {
        return "other";
    }
    let get = |k: &str| o.borrow().props.get(k).map(|p| p.value());
    let num = |k: &str| match get(k) {
        Some(Value::Num(n)) => Some(n as u32),
        _ => None,
    };
    let text = |k: &str| match get(k) {
        Some(Value::Str(s)) => s.to_string(),
        _ => String::new(),
    };
    let mode = match text("__pr_roundingmode") {
        m if m.is_empty() => "halfExpand".to_string(),
        m => m,
    };
    let min_frac = num("__pr_minfrac").unwrap_or(0);
    let max_frac = num("__pr_maxfrac").unwrap_or(3);
    let priority = text("__pr_roundingpriority");
    let integer = match &input {
        Input::Integer(s) => Some(s.trim_start_matches('-')),
        _ => None,
    };
    let mut digits =
        if let Some(int) = integer.filter(|_| !x.is_finite() || num("__pr_maxsig").is_none()) {
            if min_frac == 0 {
                int.to_owned()
            } else {
                format!("{int}.{}", "0".repeat(min_frac as usize))
            }
        } else {
            match (num("__pr_minsig"), num("__pr_maxsig")) {
                (Some(min_sig), Some(max_sig))
                    if priority == "morePrecision" || priority == "lessPrecision" =>
                {
                    let more = priority == "morePrecision";
                    round_priority(x, min_sig, max_sig, min_frac, max_frac, 1, &mode, more)
                }
                (Some(min_sig), Some(max_sig)) => round_significant_dec(x, max_sig, min_sig, &mode),
                _ => round_fraction_dec(x, min_frac, max_frac, 1, &mode),
            }
        };
    if text("__pr_trailingzero") == "stripIfInteger" {
        if let Some((int, frac)) = digits.split_once('.') {
            if frac.bytes().all(|c| c == b'0') {
                digits.truncate(int.len());
            }
        }
    }
    let (int, frac) = digits.split_once('.').unwrap_or((&digits, ""));
    let mut operands = data::PluralOperands::from_digits(int, frac, 0);
    if integer.is_some() {
        // Retain the low decimal digits exactly for modulo rules on large integers.
        let tail = &int[int.len().saturating_sub(18)..];
        operands.i = tail.parse::<u64>().unwrap_or(0)
            + if int.len() > 18 {
                1_000_000_000_000_000_000
            } else {
                0
            };
    }
    // The compact exponent operand `e`: the largest 10^(3k) tier not exceeding the magnitude.
    if text("__pr_notation") == "compact" {
        operands.e = (int.len().saturating_sub(1) / 3 * 3) as i32;
    }
    let locale = text("__pr_locale");
    let lang = data::plural_language(if locale.is_empty() { "en" } else { &locale });
    if text("__pr_type") == "ordinal" {
        data::plural_ordinal(lang, &operands)
    } else {
        data::plural_cardinal(lang, &operands)
    }
}

/// PluralRules.prototype.selectRange: both endpoints are required and must be numbers (NaN throws
/// RangeError). The categories of the two ends combine through the CLDR plural-range data, as in
/// ICU, for ordinal rules too (en ordinal 1 to 2 is "other", ru 1 to 2 is "few").
fn select_range(i: &mut Interp, this: &Value, start: &Value, end: &Value) -> Result<Value, Value> {
    let o = brand_slot(i, this, "__pr")?;
    if matches!(start, Value::Undefined) || matches!(end, Value::Undefined) {
        return Err(i.make_error("TypeError", "selectRange requires two numbers"));
    }
    let x = operands(i, start)?;
    let y = operands(i, end)?;
    if matches!(x, Input::Number(n) if n.is_nan()) || matches!(y, Input::Number(n) if n.is_nan()) {
        return Err(i.make_error("RangeError", "selectRange arguments must not be NaN"));
    }
    let (start, end) = (resolve_plural(&o, x), resolve_plural(&o, y));
    let locale = match o.borrow().props.get("__pr_locale").map(|p| p.value()) {
        Some(Value::Str(s)) => s.to_string(),
        _ => "en".to_string(),
    };
    Ok(Value::str(data::plural_range(
        data::plural_language(&locale),
        start,
        end,
    )))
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
    set_data(&res, "minimumIntegerDigits", get("__pr_minint"));
    set_data(&res, "minimumFractionDigits", get("__pr_minfrac"));
    set_data(&res, "maximumFractionDigits", get("__pr_maxfrac"));
    // Significant-digit bounds, when significant-digit rounding is in effect, precede pluralCategories.
    if !matches!(get("__pr_minsig"), Value::Undefined) {
        set_data(&res, "minimumSignificantDigits", get("__pr_minsig"));
        set_data(&res, "maximumSignificantDigits", get("__pr_maxsig"));
    }
    let locale = match get("__pr_locale") {
        Value::Str(s) => s.to_string(),
        _ => "en".to_string(),
    };
    let lang = data::plural_language(&locale);
    let cats = if matches!(get("__pr_type"), Value::Str(s) if &*s == "ordinal") {
        data::plural_ordinal_categories(lang)
    } else {
        data::plural_categories(lang)
    };
    let cats: Vec<Value> = cats.iter().map(|s| Value::str(*s)).collect();
    // pluralCategories precedes roundingMode in the resolvedOptions key order.
    set_data(&res, "pluralCategories", i.make_array(cats));
    set_data(&res, "roundingMode", get("__pr_roundingmode"));
    Ok(Value::Obj(res))
}
