//! `Intl.PluralRules`.

use super::numberformat::{get_num, get_str, round_fraction_dec, round_significant_dec, ExactDec};
use super::service::{
    brand_slot, get_option, install_matching_locales, instance_proto, read_locale_matcher,
    resolve_matching, supported_language,
};
use super::{
    ab, arg, canonicalize_locale_list, data, get_options_object as coerce_options, make_service,
};
use crate::eval::Hint;
use crate::interpreter::Interp;
use crate::value::{set_builtin, set_data, Gc, Value};

fn supports_plural(lang: &str) -> bool {
    supported_language(lang) || matches!(lang, "he" | "cs" | "ro" | "cy" | "sk" | "uk")
}

pub fn install(it: &mut Interp, ns: &crate::value::Gc) {
    let (ctor, proto) = make_service(it, ns, "PluralRules", 0, construct);
    install_matching_locales(it, &ctor, supports_plural);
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
    // When either significant-digit bound is present, both are resolved (min->1, max->21).
    let (min_sig, max_sig) = if mnsd.is_some() || mxsd.is_some() {
        (Some(mnsd.unwrap_or(1)), Some(mxsd.unwrap_or(21)))
    } else {
        (None, None)
    };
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
    let _rprio = get_option(
        i,
        &options,
        "roundingPriority",
        &["auto", "morePrecision", "lessPrecision"],
        Some("auto"),
    )?;
    let trailing = get_option(
        i,
        &options,
        "trailingZeroDisplay",
        &["auto", "stripIfInteger"],
        Some("auto"),
    )?;
    let resolved = resolve_matching(&requested, &[], supports_plural);

    let obj = i.new_object();
    if let Some(proto) = instance_proto(i, "Intl.PluralRules")? {
        obj.borrow_mut().proto = Some(proto);
    }
    set_builtin(&obj, "__pr_trailing", Value::from_string(trailing.unwrap()));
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

/// The operands of a plural rule for one input value.
struct Operands {
    int: u64,
    // Last two visible fraction digits, including any padding (Serbian f mod 100).
    fraction: Option<u64>,
    integral: bool,
    exponent: i32,
}

fn operands(i: &mut Interp, o: &Gc, value: &Value) -> Result<Result<Operands, bool>, Value> {
    let primitive = ab(i.to_primitive(value, Hint::Number))?;
    let (digits, negative) = if let Value::BigInt(b) = &primitive {
        let text = b.to_string_radix(10);
        (
            ExactDec {
                int: text.trim_start_matches('-').to_string(),
                frac: String::new(),
            },
            text.starts_with('-'),
        )
    } else {
        let x = ab(i.to_number(&primitive))?;
        if !x.is_finite() {
            return Ok(Err(x.is_nan()));
        }
        (ExactDec::from_f64(x.abs()), x.is_sign_negative())
    };
    let mode = get_str(o, "__pr_roundingmode");
    let rounded = if let Some(max) = get_num(o, "__pr_maxsig") {
        round_significant_dec(
            &digits,
            negative,
            max,
            get_num(o, "__pr_minsig").unwrap_or(1),
            &mode,
        )
    } else {
        round_fraction_dec(
            &digits,
            negative,
            get_num(o, "__pr_minfrac").unwrap_or(0),
            get_num(o, "__pr_maxfrac").unwrap_or(3),
            1,
            &mode,
        )
    };
    let (whole, frac) = rounded.split_once('.').unwrap_or((&rounded, ""));
    // Preserve the digits used by modulo rules without turning a large BigInt into a small number.
    let int = whole
        .parse()
        .unwrap_or_else(|_| 10u64.pow(18) + whole[whole.len() - 18..].parse::<u64>().unwrap_or(0));
    let integral = frac.bytes().all(|b| b == b'0');
    let fraction = if integral && get_str(o, "__pr_trailing") == "stripIfInteger" {
        None
    } else {
        frac[frac.len().saturating_sub(2)..].parse().ok()
    };
    Ok(Ok(Operands {
        int,
        fraction,
        integral,
        exponent: (whole.len() as i32 - 1) / 3 * 3,
    }))
}

fn category(o: &Gc, x: &Operands) -> &'static str {
    let locale = get_str(o, "__pr_locale");
    let lang = locale.split('-').next().unwrap_or("en");
    let n = x.int;
    let visible = x.fraction.is_some();
    let e = if get_str(o, "__pr_notation") == "compact" {
        x.exponent
    } else {
        0
    };
    if lang == "en" && get_str(o, "__pr_type") == "ordinal" {
        if !x.integral || matches!(n % 100, 11..=13) {
            return "other";
        }
        return match n % 10 {
            1 => "one",
            2 => "two",
            3 => "few",
            _ => "other",
        };
    }
    match lang {
        "ru" | "uk" if visible => "other",
        "ru" | "uk" | "sr" => {
            let k = x.fraction.unwrap_or(n);
            match (k % 10, k % 100) {
                (1, 11) | (2..=4, 12..=14) => {
                    if lang == "sr" {
                        "other"
                    } else {
                        "many"
                    }
                }
                (1, _) => "one",
                (2..=4, _) => "few",
                _ if lang == "sr" => "other",
                _ => "many",
            }
        }
        "he" => match (n, visible) {
            (1, false) | (0, true) => "one",
            (2, false) => "two",
            _ => "other",
        },
        "cs" | "sk" if visible => "many",
        "cs" | "sk" => match n {
            1 => "one",
            2..=4 => "few",
            _ => "other",
        },
        "ro" if n == 1 && !visible => "one",
        "ro" if visible || n == 0 || matches!(n % 100, 1..=19) => "few",
        "ro" => "other",
        "cy" | "ar" if !x.integral => "other",
        "cy" => match n {
            0 => "zero",
            1 => "one",
            2 => "two",
            3 => "few",
            6 => "many",
            _ => "other",
        },
        "ar" => match n {
            0 => "zero",
            1 => "one",
            2 => "two",
            _ => match n % 100 {
                3..=10 => "few",
                11..=99 => "many",
                _ => "other",
            },
        },
        "it" | "es" | "pt" => {
            let one = match lang {
                "pt" if !locale.split('-').any(|part| part == "PT") => n <= 1,
                "es" => n == 1 && x.integral,
                _ => n == 1 && !visible,
            };
            if one {
                "one"
            } else if e >= 6 || (e == 0 && n != 0 && n.is_multiple_of(1_000_000) && !visible) {
                "many"
            } else {
                "other"
            }
        }
        _ => data::plural_cardinal(lang, n, visible, e),
    }
}

fn select(i: &mut Interp, this: &Value, n: &Value) -> Result<Value, Value> {
    let o = brand_slot(i, this, "__pr")?;
    let x = operands(i, &o, n)?;
    Ok(Value::str(x.as_ref().map_or("other", |v| category(&o, v))))
}

/// PluralRules.prototype.selectRange: both endpoints are required and must be numbers (NaN throws
/// RangeError). Apply language-specific range exceptions after selecting both endpoints.
fn select_range(i: &mut Interp, this: &Value, start: &Value, end: &Value) -> Result<Value, Value> {
    let o = brand_slot(i, this, "__pr")?;
    if matches!(start, Value::Undefined) || matches!(end, Value::Undefined) {
        return Err(i.make_error("TypeError", "selectRange requires two numbers"));
    }
    let x = operands(i, &o, start)?;
    let y = operands(i, &o, end)?;
    if matches!(x, Err(true)) || matches!(y, Err(true)) {
        return Err(i.make_error("RangeError", "selectRange arguments must not be NaN"));
    }
    let start_cat = x.as_ref().map_or("other", |v| category(&o, v));
    let end_cat = y.as_ref().map_or("other", |v| category(&o, v));
    let locale = get_str(&o, "__pr_locale");
    let cat = match (locale.split('-').next().unwrap_or("en"), start_cat, end_cat) {
        ("en", _, _) => "other",
        ("ro", "few", "one") => "few",
        ("ro", _, "one") => "other",
        _ => end_cat,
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
    let lang = locale.split('-').next().unwrap_or("en").to_string();
    let categories: &[&str] = match lang.as_str() {
        "en" if get_str(&o, "__pr_type") == "ordinal" => &["one", "two", "few", "other"],
        "he" => &["one", "two", "other"],
        "ro" | "sr" => &["one", "few", "other"],
        "cy" => &["zero", "one", "two", "few", "many", "other"],
        "it" | "es" | "pt" => &["one", "many", "other"],
        _ => data::plural_categories(&lang),
    };
    let cats: Vec<Value> = categories.iter().map(|s| Value::str(*s)).collect();
    // pluralCategories precedes roundingMode in the resolvedOptions key order.
    set_data(&res, "pluralCategories", i.make_array(cats));
    set_data(&res, "roundingMode", get("__pr_roundingmode"));
    Ok(Value::Obj(res))
}
