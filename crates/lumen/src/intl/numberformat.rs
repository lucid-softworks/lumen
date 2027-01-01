//! `Intl.NumberFormat` (standard notation; decimal/percent/currency/unit; English grouping).

use super::service::{
    brand_slot, get_option, install_matching_locales, instance_proto, number_format_language,
    read_locale_matcher,
};
use super::set_slot;
use super::{ab, arg, canonicalize_locale_list, coerce_options, make_service};
use crate::bigint::JsBigInt;
use crate::eval::Hint;
use crate::interpreter::Interp;
use crate::value::{set_data, Gc, Value};

pub fn install(it: &mut Interp, ns: &Gc) {
    let (ctor, proto) = make_service(it, ns, "NumberFormat", 0, construct);
    install_matching_locales(it, &ctor, number_format_language);
    it.def_method(&proto, "format", 1, |i, this, a| {
        // `format` is a bound-ish getter in the spec; here it's a plain method (sufficient for most
        // tests) — but many tests read `.format` then call it, so return a stable per-instance fn.
        format_number(i, &this, &arg(a, 0))
    });
    it.def_method(&proto, "formatToParts", 1, |i, this, a| {
        format_to_parts(i, &this, &arg(a, 0))
    });
    it.def_method(&proto, "resolvedOptions", 0, resolved_options);
    it.def_method(&proto, "formatRange", 2, |i, this, a| {
        format_range(i, &this, &arg(a, 0), &arg(a, 1))
    });
    it.def_method(&proto, "formatRangeToParts", 2, |i, this, a| {
        format_range_to_parts(i, &this, &arg(a, 0), &arg(a, 1))
    });
    // A `format` accessor that returns a bound function is what the spec mandates; provide it.
    install_format_getter(it, &proto);
}

/// The two range endpoints as intl mathematical values, rejecting NaN/undefined per
/// FormatNumericRange step 1 (`start`/`end` must not be undefined; NaN throws RangeError).
fn range_endpoints(
    i: &mut Interp,
    this: &Value,
    x: &Value,
    y: &Value,
) -> Result<(Gc, IntlNumber, IntlNumber, bool), Value> {
    let o = instance(i, this)?;
    if matches!(x, Value::Undefined) || matches!(y, Value::Undefined) {
        return Err(i.make_error("TypeError", "formatRange requires two arguments"));
    }
    let x = ab(i.to_primitive(x, Hint::Number))?;
    let a = intl_number_from_primitive(i, &x)?;
    let y = ab(i.to_primitive(y, Hint::Number))?;
    let b = intl_number_from_primitive(i, &y)?;
    if a.value.is_nan() || b.value.is_nan() {
        return Err(i.make_error("RangeError", "formatRange arguments must not be NaN"));
    }
    // ICU distinguishes opposite signs even when formatting hides them. Signed zeros
    // compare equal within the same input representation (two doubles or two decimals).
    let compatible = a.value.is_sign_negative() == b.value.is_sign_negative()
        || (a.value == 0.0 && b.value == 0.0 && decimal_zero(&x) == decimal_zero(&y));
    Ok((o, a, b, compatible))
}

/// Called only for inputs already converted to numeric zero. An exponent can
/// accompany a decimal zero, while a nonzero mantissa can underflow to double zero.
fn decimal_zero(primitive: &Value) -> bool {
    match primitive {
        Value::BigInt(_) => true,
        Value::Str(s) => {
            let text = s.trim_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}');
            let mantissa = text.split(['e', 'E']).next().unwrap_or_default();
            mantissa.contains('0')
                && mantissa
                    .bytes()
                    .all(|c| matches!(c, b'0' | b'.' | b'+' | b'-'))
        }
        _ => false,
    }
}

fn format_range(i: &mut Interp, this: &Value, x: &Value, y: &Value) -> Result<Value, Value> {
    let (o, parts) = range_parts(i, this, x, y)?;
    let nu = get_str(&o, "__nf_nu");
    let text = parts.iter().map(|(t, v, _)| localize_part(t, v, &nu));
    Ok(Value::from_string(text.collect()))
}

fn format_range_to_parts(
    i: &mut Interp,
    this: &Value,
    x: &Value,
    y: &Value,
) -> Result<Value, Value> {
    let (o, parts) = range_parts(i, this, x, y)?;
    let nu = get_str(&o, "__nf_nu");
    let mut out = Vec::new();
    for (t, v, source) in parts {
        let ob = i.new_object();
        set_data(&ob, "type", Value::str(t));
        set_data(&ob, "value", Value::from_string(localize_part(t, &v, &nu)));
        set_data(&ob, "source", Value::str(source));
        out.push(Value::Obj(ob));
    }
    Ok(i.make_array(out))
}

type Part = (&'static str, String);

/// The typed parts of a range with their sources, joined by the rules of ICU's
/// NumberRangeFormatter (automatic collapse, approximately sign for equal endpoints).
fn range_parts(
    i: &mut Interp,
    this: &Value,
    x: &Value,
    y: &Value,
) -> Result<(Gc, Vec<(&'static str, String, &'static str)>), Value> {
    let (o, a, b, compatible) = range_endpoints(i, this, x, y)?;
    let a = assemble_with_affixes(i, &o, a.value, a.exact);
    let b = assemble_with_affixes(i, &o, b.value, b.exact);
    let locale = get_str(&o, "__nf_locale");
    let lang = locale.split('-').next().unwrap_or("en");
    let region = symbol_region(&locale);
    let mut out = Vec::new();
    let mut push = |parts: Vec<Part>, source: &'static str| {
        out.extend(parts.into_iter().map(|(t, v)| (t, v, source)));
    };

    // Endpoints that FORMAT identically collapse to a single approximate value.
    if compatible && a.text == b.text {
        let mut parts = formatted_parts(&o, &a);
        if let Some(at) = approximately_sign_index(&parts) {
            let sign = match get_str(&o, "__nf_nu").as_str() {
                "arab" | "arabext" => "~",
                _ => crate::intl::data::approximately_sign(lang, region),
            };
            parts.insert(at, ("approximatelySign", sign.to_string()));
        }
        push(parts, "shared");
        return Ok((o, out));
    }

    // A unit or currency name is always shared, in the plural form of the range. A short percent
    // unit is a percent sign, which belongs to the number pattern except in compact notation.
    let percent_sign = get_str(&o, "__nf_unit") == "percent"
        && get_str(&o, "__nf_unitdisplay") != "long"
        && get_str(&o, "__nf_notation") != "compact";
    let named = a.text != a.number && !percent_sign;
    let (name_before, mut name_after) = if named {
        let category = super::pluralrules::range_category(&locale, a.category, b.category);
        match name_of(&o, category) {
            Some(name) => name_parts(&o, name),
            // A unit without CLDR data.
            None => {
                let unit = b.text.strip_prefix(b.number.as_str()).unwrap_or("");
                (Vec::new(), unit_affix_parts(unit, false))
            }
        }
    } else {
        Default::default()
    };
    let mut split = |endpoint: &Formatted| {
        let parts = if named {
            decompose_parts(&endpoint.number, number_affix_type(&o), &o)
        } else {
            formatted_parts(&o, endpoint)
        };
        let (prefix, number, mut suffix) = split_affixes(parts);
        // The sign of a compact percent is typed as a unit, and shared like one.
        if let Some(at) = suffix.iter().position(|p| p.0 == "unit" && !percent_sign) {
            let spaced = at > 0 && suffix[at - 1].0 == "literal";
            name_after = suffix.split_off(at - usize::from(spaced));
        }
        (prefix, number, suffix)
    };
    let (a_prefix, a_number, a_suffix) = split(&a);
    let (b_prefix, b_number, b_suffix) = split(&b);

    // Equal affixes are shared unless they are a single character ("$2 – $5", "-$5–2").
    let affix_len = |parts: &[Part]| parts.iter().map(|p| p.1.chars().count()).sum::<usize>();
    let start_affixes = affix_len(&a_prefix) + affix_len(&a_suffix);
    let share = start_affixes > 1 && a_prefix == b_prefix && a_suffix == b_suffix;
    // The separator is spaced when the start keeps something besides its digits.
    let exponent = a_number.iter().any(|p| p.0 == "exponentInteger");
    let mut separator = crate::intl::data::number_range_separator(lang, region).to_string();
    if (exponent || (start_affixes > 0 && !share)) && !separator.starts_with(' ') {
        separator = format!(" {separator} ");
    }
    let (start, end) = if share {
        ("shared", "shared")
    } else {
        ("startRange", "endRange")
    };

    // A compact pattern can be a word with no digits (Italian "mille").
    // If the entire word is shared, no endpoints remain to separate.
    let needs_separator = !share || !a_number.is_empty() || !b_number.is_empty();
    push(name_before, "shared");
    push(a_prefix, start);
    push(a_number, "startRange");
    if !share {
        push(a_suffix, start);
    }
    if needs_separator {
        push(vec![("literal", separator)], "shared");
    }
    if !share {
        push(b_prefix, end);
    }
    push(b_number, "endRange");
    push(b_suffix, end);
    push(name_after, "shared");
    Ok((o, out))
}

/// Where the approximately sign goes: the place of the sign, so before a displayed sign and after a
/// unit that precedes the number. An accounting negative has no such place.
fn approximately_sign_index(parts: &[Part]) -> Option<usize> {
    if let Some(at) = parts
        .iter()
        .position(|p| matches!(p.0, "minusSign" | "plusSign"))
    {
        return Some(at);
    }
    match parts {
        [("literal", open), ..] if open == "(" => None,
        [("unit", _), ("literal", _), _, ..] => Some(2),
        _ => Some(0),
    }
}

/// Split a formatted number into its prefix, the number itself and its suffix.
fn split_affixes(mut parts: Vec<Part>) -> (Vec<Part>, Vec<Part>, Vec<Part>) {
    let is_number = |p: &Part| {
        matches!(
            p.0,
            "integer" | "group" | "decimal" | "fraction" | "infinity"
        ) || p.0.starts_with("exponent")
    };
    let start = parts.iter().position(is_number).unwrap_or(parts.len());
    let end = parts.iter().rposition(is_number).map_or(start, |at| at + 1);
    let suffix = parts.split_off(end);
    let number = parts.split_off(start);
    (parts, number, suffix)
}

fn install_format_getter(it: &mut Interp, proto: &Gc) {
    let g = it.make_native("get format", 0, |i, this, _| {
        let o = instance_unwrap(i, &this)?;
        // Cache a bound function on the instance so repeated reads return the same object.
        if let Some(f) = o.borrow().builtin_slot("__nf_boundformat") {
            return Ok(f);
        }
        let f = i.make_native("", 1, |i, that, a| format_number(i, &that, &arg(a, 0)));
        // Bind `this` = the (possibly unwrapped) NumberFormat instance.
        let bound = crate::intl::numberformat::bind_this(i, Value::Obj(f), Value::Obj(o.clone()));
        set_slot(&o, "__nf_boundformat", bound.clone());
        Ok(bound)
    });
    proto.borrow_mut().props.insert(
        "format",
        crate::value::Property::accessor_prop(Some(Value::Obj(g)), None, false, true),
    );
}

/// Bind `this_arg` onto `target` via Function.prototype.bind, then normalise the result to match the
/// spec's `format`/`compare` bound functions: name `""`, length 1, and not a constructor.
pub(crate) fn bind_this(i: &mut Interp, target: Value, this_arg: Value) -> Value {
    if let Ok(bindfn) = i.get_member(&target, "bind") {
        if let Ok(bound) = i.call(bindfn, target.clone(), &[this_arg]) {
            if let Value::Obj(o) = &bound {
                o.borrow_mut().is_constructor = false;
                o.borrow_mut().props.insert(
                    "name",
                    crate::value::Property::data(Value::str(""), false, false, true),
                );
            }
            return bound;
        }
    }
    target
}

pub(super) struct DigitOpts {
    pub(super) min_int: u32,
    pub(super) min_frac: u32,
    pub(super) max_frac: u32,
    pub(super) min_sig: Option<u32>,
    pub(super) max_sig: Option<u32>,
    /// "significant" | "fraction" | "morePrecision" | "lessPrecision".
    pub(super) rounding_type: &'static str,
}

/// The raw significant/fraction-digit options, read in spec order before the rounding options.
pub(super) struct RawDigits {
    min_int: u32,
    mnfd: Value,
    mxfd: Value,
    mnsd: Value,
    mxsd: Value,
}

fn construct(i: &mut Interp, t: Value, a: &[Value]) -> Result<Value, Value> {
    // Legacy service: callable without `new` (returns a fresh instance either way).
    let requested = canonicalize_locale_list(i, &arg(a, 0))?;
    let options = coerce_options(i, &arg(a, 1))?;
    read_locale_matcher(i, &options)?;
    // numberingSystem is read right after localeMatcher, and must be a valid type identifier.
    let nu_option = get_option(i, &options, "numberingSystem", &[], None)?;
    if let Some(ns) = &nu_option {
        if !ns
            .split('-')
            .all(|p| p.len() >= 3 && p.len() <= 8 && p.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            return Err(i.make_error("RangeError", format!("invalid numberingSystem: {ns}")));
        }
    }
    let (resolved_locale, numbering) =
        super::service::resolve_number_nu(&requested, nu_option.as_deref(), number_format_language);
    let style = get_option(
        i,
        &options,
        "style",
        &["decimal", "percent", "currency", "unit"],
        Some("decimal"),
    )?
    .unwrap();

    // currency
    let currency = get_option(i, &options, "currency", &[], None)?;
    if style == "currency" && currency.is_none() {
        return Err(i.make_error("TypeError", "currency is required for currency style"));
    }
    if let Some(c) = &currency {
        if !is_well_formed_currency(c) {
            return Err(i.make_error("RangeError", format!("invalid currency: {c}")));
        }
    }
    let currency_display = get_option(
        i,
        &options,
        "currencyDisplay",
        &["code", "symbol", "narrowSymbol", "name"],
        Some("symbol"),
    )?
    .unwrap();
    let currency_sign = get_option(
        i,
        &options,
        "currencySign",
        &["standard", "accounting"],
        Some("standard"),
    )?
    .unwrap();

    // unit
    let unit = get_option(i, &options, "unit", &[], None)?;
    if style == "unit" && unit.is_none() {
        return Err(i.make_error("TypeError", "unit is required for unit style"));
    }
    if let Some(u) = &unit {
        if !is_well_formed_unit(u) {
            return Err(i.make_error("RangeError", format!("invalid unit: {u}")));
        }
    }
    let unit_display = get_option(
        i,
        &options,
        "unitDisplay",
        &["short", "narrow", "long"],
        Some("short"),
    )?
    .unwrap();

    // notation is read before the digit options.
    let notation = get_option(
        i,
        &options,
        "notation",
        &["standard", "scientific", "engineering", "compact"],
        Some("standard"),
    )?
    .unwrap();

    // digit options (minInt, min/maxFrac, min/maxSig), then the rounding options.
    let cur_digits = currency
        .as_deref()
        .map(|c| currency_fraction_digits(&c.to_uppercase()))
        .unwrap_or(2);
    let raw_digits = read_raw_digits(i, &options)?;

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
    let rounding_priority = get_option(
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
    let digits = interpret_digits(
        i,
        &raw_digits,
        &style,
        &notation,
        &rounding_priority,
        cur_digits,
        rounding_increment,
    )?;
    check_rounding_increment(i, &digits, rounding_increment)?;

    let compact_display = get_option(
        i,
        &options,
        "compactDisplay",
        &["short", "long"],
        Some("short"),
    )?
    .unwrap();
    let use_grouping = read_use_grouping(i, &options, &notation)?;
    let sign_display = get_option(
        i,
        &options,
        "signDisplay",
        &["auto", "never", "always", "exceptZero", "negative"],
        Some("auto"),
    )?
    .unwrap();

    let obj = i.new_object();
    if let Some(proto) = instance_proto(i, "Intl.NumberFormat")? {
        obj.borrow_mut().proto = Some(proto);
    }
    set_slot(&obj, "__nf", Value::Bool(true));
    set_slot(&obj, "__nf_locale", Value::from_string(resolved_locale));
    set_slot(&obj, "__nf_nu", Value::from_string(numbering));
    set_slot(
        &obj,
        "__nf_roundingincrement",
        Value::Num(rounding_increment as f64),
    );
    set_slot(
        &obj,
        "__nf_roundingpriority",
        Value::from_string(rounding_priority),
    );
    set_slot(&obj, "__nf_trailingzero", Value::from_string(trailing_zero));
    set_slot(&obj, "__nf_style", Value::from_string(style));
    if let Some(c) = currency.filter(|_| get_str(&obj, "__nf_style") == "currency") {
        set_slot(&obj, "__nf_currency", Value::from_string(c.to_uppercase()));
        set_slot(
            &obj,
            "__nf_currencydisplay",
            Value::from_string(currency_display),
        );
        set_slot(&obj, "__nf_currencysign", Value::from_string(currency_sign));
    }
    if let Some(u) = unit {
        set_slot(&obj, "__nf_unit", Value::from_string(u));
        set_slot(&obj, "__nf_unitdisplay", Value::from_string(unit_display));
    }
    set_slot(&obj, "__nf_minint", Value::Num(digits.min_int as f64));
    set_slot(&obj, "__nf_minfrac", Value::Num(digits.min_frac as f64));
    set_slot(&obj, "__nf_maxfrac", Value::Num(digits.max_frac as f64));
    if let Some(v) = digits.min_sig {
        set_slot(&obj, "__nf_minsig", Value::Num(v as f64));
    }
    if let Some(v) = digits.max_sig {
        set_slot(&obj, "__nf_maxsig", Value::Num(v as f64));
    }
    set_slot(&obj, "__nf_notation", Value::from_string(notation));
    set_slot(
        &obj,
        "__nf_compactdisplay",
        Value::from_string(compact_display),
    );
    set_slot(&obj, "__nf_grouping", use_grouping);
    set_slot(&obj, "__nf_signdisplay", Value::from_string(sign_display));
    set_slot(&obj, "__nf_roundingmode", Value::from_string(rounding_mode));
    set_slot(&obj, "__nf_roundingtype", Value::str(digits.rounding_type));
    // Legacy "ChainNumberFormat" (see datetimeformat.rs).
    if !i.constructing {
        if let Some(chained) = crate::intl::legacy_chain(i, &t, "Intl.NumberFormat", &obj) {
            return Ok(chained);
        }
    }
    Ok(Value::Obj(obj))
}

/// The CLDR default fraction-digit count for a currency (ISO 4217 minor units).
fn currency_fraction_digits(code: &str) -> u32 {
    match code {
        "JPY" | "KRW" | "CLP" | "ISK" | "HUF" | "VND" | "BIF" | "UYI" | "UGX" | "XOF" | "XAF"
        | "XPF" | "PYG" | "RWF" | "DJF" | "GNF" | "KMF" | "VUV" | "AFN" => 0,
        "CLF" | "UYW" => 4,
        "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
        _ => 2,
    }
}

/// SetNumberFormatDigitOptions, phase 1: read the raw digit options (spec order: minInt, minFrac,
/// maxFrac, minSig, maxSig). The rounding options are read by the caller afterwards; interpretation
/// happens in `interpret_digits` once the rounding priority is known.
pub(super) fn read_raw_digits(i: &mut Interp, options: &Value) -> Result<RawDigits, Value> {
    // Only minimumIntegerDigits is converted immediately. The remaining getters
    // run now, but their results may never be used under automatic priority.
    let integer = ab(i.get_member(options, "minimumIntegerDigits"))?;
    let min_int = digit_in_range(i, &integer, "minimumIntegerDigits", 1, 21)?.unwrap_or(1);
    Ok(RawDigits {
        min_int,
        mnfd: ab(i.get_member(options, "minimumFractionDigits"))?,
        mxfd: ab(i.get_member(options, "maximumFractionDigits"))?,
        mnsd: ab(i.get_member(options, "minimumSignificantDigits"))?,
        mxsd: ab(i.get_member(options, "maximumSignificantDigits"))?,
    })
}

/// The `roundingIncrement` option: one of the allowed increments, or 1 when absent.
pub(super) fn read_rounding_increment(i: &mut Interp, options: &Value) -> Result<u32, Value> {
    let v = ab(i.get_member(options, "roundingIncrement"))?;
    if matches!(v, Value::Undefined) {
        return Ok(1);
    }
    // GetNumberOption(options, "roundingIncrement", 1, 5000, 1): NaN and out-of-range values throw
    // before the value is floored, so 1.5 reads as 1 and 5000.5 throws.
    let n = ab(i.to_number(&v))?;
    if !(1.0..=5000.0).contains(&n) {
        return Err(i.make_error("RangeError", "invalid roundingIncrement"));
    }
    let n = n.floor() as u32;
    let allowed = [
        1u32, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 2500, 5000,
    ];
    if !allowed.contains(&n) {
        return Err(i.make_error("RangeError", "invalid roundingIncrement"));
    }
    Ok(n)
}

/// A roundingIncrement other than 1 requires fraction-digit rounding (TypeError otherwise), and then
/// maximumFractionDigits must equal minimumFractionDigits (RangeError otherwise).
pub(super) fn check_rounding_increment(
    i: &mut Interp,
    digits: &DigitOpts,
    increment: u32,
) -> Result<(), Value> {
    if increment == 1 {
        return Ok(());
    }
    if digits.rounding_type != "fraction" {
        return Err(i.make_error(
            "TypeError",
            "roundingIncrement is only supported with fractionDigits rounding",
        ));
    }
    if digits.min_frac != digits.max_frac {
        return Err(i.make_error(
            "RangeError",
            "maximumFractionDigits must equal minimumFractionDigits with roundingIncrement",
        ));
    }
    Ok(())
}

/// SetNumberFormatDigitOptions, phase 2: derive the effective digit bounds and rounding type from the
/// raw options, the style/notation defaults, and the rounding priority.
pub(super) fn interpret_digits(
    i: &mut Interp,
    raw: &RawDigits,
    style: &str,
    notation: &str,
    priority: &str,
    cur_digits: u32,
    rounding_increment: u32,
) -> Result<DigitOpts, Value> {
    // The currency minor-unit defaults only apply in standard notation.
    let (mnfd_default, mut mxfd_default) = if style == "currency" && notation == "standard" {
        (cur_digits, cur_digits)
    } else if style == "percent" {
        (0, 0)
    } else {
        (0, 3)
    };
    if rounding_increment != 1 {
        mxfd_default = mnfd_default;
    }
    let has_sd = !matches!(raw.mnsd, Value::Undefined) || !matches!(raw.mxsd, Value::Undefined);
    let has_fd = !matches!(raw.mnfd, Value::Undefined) || !matches!(raw.mxfd, Value::Undefined);
    let mut need_sd = true;
    let mut need_fd = true;
    if priority == "auto" {
        need_sd = has_sd;
        if need_sd || (!has_fd && notation == "compact") {
            need_fd = false;
        }
    }

    let (mut min_sig, mut max_sig) = (None, None);
    if need_sd {
        if has_sd {
            let mn = digit_in_range(i, &raw.mnsd, "minimumSignificantDigits", 1, 21)?.unwrap_or(1);
            let mx = digit_in_range(i, &raw.mxsd, "maximumSignificantDigits", 1, 21)?.unwrap_or(21);
            if mn > mx {
                return Err(i.make_error(
                    "RangeError",
                    "minimumSignificantDigits > maximumSignificantDigits",
                ));
            }
            min_sig = Some(mn);
            max_sig = Some(mx);
        } else {
            min_sig = Some(1);
            max_sig = Some(21);
        }
    }

    let (mut min_frac, mut max_frac) = (0u32, 0u32);
    if need_fd {
        let (mn, mx) = if has_fd {
            let min = digit_in_range(i, &raw.mnfd, "minimumFractionDigits", 0, 100)?;
            let max = digit_in_range(i, &raw.mxfd, "maximumFractionDigits", 0, 100)?;
            match (min, max) {
                (None, Some(mx)) => (mnfd_default.min(mx), mx),
                (Some(mn), None) => (mn, mxfd_default.max(mn)),
                (Some(mn), Some(mx)) => {
                    if mn > mx {
                        return Err(i.make_error(
                            "RangeError",
                            "minimumFractionDigits > maximumFractionDigits",
                        ));
                    }
                    (mn, mx)
                }
                (None, None) => (mnfd_default, mxfd_default),
            }
        } else {
            (mnfd_default, mxfd_default)
        };
        min_frac = mn;
        max_frac = mx;
    }

    let rounding_type = if !need_sd && !need_fd {
        // Neither range requested (compact, auto): the default rounding is morePrecision over 0
        // fraction and (1..2) significant digits.
        min_frac = 0;
        max_frac = 0;
        min_sig = Some(1);
        max_sig = Some(2);
        "morePrecision"
    } else if priority == "morePrecision" {
        "morePrecision"
    } else if priority == "lessPrecision" {
        "lessPrecision"
    } else if has_sd {
        "significant"
    } else {
        "fraction"
    };

    Ok(DigitOpts {
        min_int: raw.min_int,
        min_frac,
        max_frac,
        min_sig,
        max_sig,
        rounding_type,
    })
}

fn digit_in_range(
    i: &mut Interp,
    v: &Value,
    prop: &str,
    lo: u32,
    hi: u32,
) -> Result<Option<u32>, Value> {
    if matches!(v, Value::Undefined) {
        return Ok(None);
    }
    let n = ab(i.to_number(v))?;
    if n.is_nan() {
        return Err(i.make_error("RangeError", format!("{prop} is NaN")));
    }
    if n < lo as f64 || n > hi as f64 {
        return Err(i.make_error("RangeError", format!("{prop} out of range")));
    }
    Ok(Some(n.floor() as u32))
}

fn read_use_grouping(i: &mut Interp, options: &Value, notation: &str) -> Result<Value, Value> {
    // GetStringOrBooleanOption: undefined → fallback; `true` → "always"; a falsy value → false;
    // otherwise ToString and validate against ["min2","auto","always"] (so the string "true" is a
    // RangeError, not "always"). The fallback is "auto" (or "min2" for compact notation).
    let v = ab(i.get_member(options, "useGrouping"))?;
    let default = Value::str(if notation == "compact" {
        "min2"
    } else {
        "auto"
    });
    if matches!(v, Value::Undefined) {
        return Ok(default);
    }
    if matches!(v, Value::Bool(true)) {
        return Ok(Value::str("always"));
    }
    if !i.to_boolean(&v) {
        return Ok(Value::Bool(false));
    }
    let s = ab(i.to_string(&v))?.to_string();
    // The strings "true"/"false" fall back to the default (they are not valid values, but
    // GetBooleanOrStringNumberFormatOption returns the fallback for them instead of throwing).
    if s == "true" || s == "false" {
        return Ok(default);
    }
    if !["always", "auto", "min2"].contains(&s.as_str()) {
        return Err(i.make_error("RangeError", format!("invalid useGrouping: {s}")));
    }
    Ok(Value::from_string(s))
}

fn is_well_formed_currency(c: &str) -> bool {
    c.len() == 3 && c.bytes().all(|b| b.is_ascii_alphabetic())
}
fn is_well_formed_unit(u: &str) -> bool {
    // A sanctioned single unit, or "X-per-Y" with both X and Y sanctioned (IsWellFormedUnitIdentifier).
    let sanctioned = |s: &str| crate::units::SANCTIONED_UNITS.contains(&s);
    match u.split_once("-per-") {
        Some((a, b)) => sanctioned(a) && sanctioned(b),
        None => sanctioned(u),
    }
}

// ---- formatting ------------------------------------------------------------------------------

fn instance(i: &mut Interp, this: &Value) -> Result<Gc, Value> {
    brand_slot(i, this, "__nf")
}

/// UnwrapNumberFormat: like `instance`, but follows a legacy chained receiver.
fn instance_unwrap(i: &mut Interp, this: &Value) -> Result<Gc, Value> {
    crate::intl::brand_slot_legacy(i, this, "__nf", "Intl.NumberFormat")
}

pub(super) fn get_str(o: &Gc, k: &str) -> String {
    match o.borrow().builtin_slot(k) {
        Some(Value::Str(s)) => s.to_string(),
        _ => String::new(),
    }
}
fn get_num(o: &Gc, k: &str) -> Option<u32> {
    match o.borrow().builtin_slot(k) {
        Some(Value::Num(n)) => Some(n as u32),
        _ => None,
    }
}

/// The digit string for |x| per digit options. The sign only steers the directed rounding modes.
pub(super) fn format_magnitude(x: &ExactDec, negative: bool, o: &Gc) -> String {
    let min_int = get_num(o, "__nf_minint").unwrap_or(1);
    let min_frac = get_num(o, "__nf_minfrac").unwrap_or(0);
    let max_frac = get_num(o, "__nf_maxfrac").unwrap_or(0);
    let min_sig = get_num(o, "__nf_minsig");
    let max_sig = get_num(o, "__nf_maxsig");

    let increment = get_num(o, "__nf_roundingincrement").unwrap_or(1);
    let mode = get_str(o, "__nf_roundingmode");
    let mode = if mode.is_empty() {
        "halfExpand".to_string()
    } else {
        mode
    };
    let rtype = get_str(o, "__nf_roundingtype");
    let mut s = match rtype.as_str() {
        "significant" => round_significant_dec(
            x,
            negative,
            max_sig.unwrap_or(21),
            min_sig.unwrap_or(1),
            &mode,
        ),
        "morePrecision" | "lessPrecision" => round_priority(
            x,
            negative,
            min_sig.unwrap_or(1),
            max_sig.unwrap_or(21),
            min_frac,
            max_frac,
            increment,
            &mode,
            rtype == "morePrecision",
        ),
        "fraction" => round_fraction_dec(x, negative, min_frac, max_frac, increment, &mode),
        // Fallback for formatters created without a stored rounding type.
        _ if max_sig.is_some() => {
            round_significant_dec(x, negative, max_sig.unwrap(), min_sig.unwrap_or(1), &mode)
        }
        _ => round_fraction_dec(x, negative, min_frac, max_frac, increment, &mode),
    };
    // Pad integer digits to min_int.
    {
        let (int_part, frac_part) = match s.split_once('.') {
            Some((a, b)) => (a.to_string(), Some(b.to_string())),
            None => (s.clone(), None),
        };
        let int_digits = int_part.trim_start_matches('0');
        let int_len = int_digits.len().max(1);
        let padded_int = if (int_len as u32) < min_int {
            format!("{:0>width$}", int_digits.max(""), width = min_int as usize)
        } else if int_digits.is_empty() {
            "0".to_string()
        } else {
            int_digits.to_string()
        };
        // FormatNumericToString: "stripIfInteger" drops the fraction of a number that rounded to an
        // integer.
        let strip_zeros = get_str(o, "__nf_trailingzero") == "stripIfInteger";
        s = match frac_part {
            Some(f) if !(strip_zeros && f.bytes().all(|b| b == b'0')) => {
                format!("{padded_int}.{f}")
            }
            _ => padded_int,
        };
    }
    s
}

/// Round the decimal `int_str.frac_str` to `keep` fraction digits (may be negative, rounding integer
/// places), snapping to a multiple of `inc` at that scale, per the ECMA-402 `mode`. Returns the exact
/// decimal string (unsigned, `keep` fraction digits when `keep > 0`, no min-frac padding).
fn round_decimal(
    int_str: &str,
    frac_str: &str,
    keep: i32,
    inc: u32,
    mode: &str,
    negative: bool,
) -> String {
    let mut digits: Vec<u8> = int_str
        .bytes()
        .chain(frac_str.bytes())
        .map(|b| b - b'0')
        .collect();
    let point = int_str.len() as i32;
    let cut = point + keep; // number of leading digits retained as the coefficient
    if cut <= 0 {
        // Everything is discarded; the only possible non-zero result is a single rounded-up unit.
        let any = digits.iter().any(|&d| d != 0);
        let up = round_up_decision(
            mode,
            negative,
            /*rem*/ 0.0,
            /*frac*/ if any { 0.5001 } else { 0.0 },
            inc,
            0,
        );
        let val = if up { inc as u128 } else { 0 };
        return place_decimal(&val.to_string(), keep);
    }
    let cut = cut as usize;
    if digits.len() < cut {
        digits.resize(cut, 0);
    }
    let retained: String = digits[..cut].iter().map(|d| (d + b'0') as char).collect();
    let discarded = &digits[cut..];
    // The discarded tail as a fraction of one retained unit. Ten digits plus a marker for anything
    // non-zero after them order it exactly against zero and one half.
    let frac = if discarded.is_empty() {
        0.0
    } else {
        let (head, rest) = discarded.split_at(discarded.len().min(10));
        let s: String = head.iter().map(|d| (d + b'0') as char).collect();
        let more = u8::from(rest.iter().any(|&d| d != 0));
        format!("0.{s}{more}").parse::<f64>().unwrap_or(0.0)
    };
    let Ok(c) = retained.parse::<u128>() else {
        if inc <= 1 && frac == 0.0 {
            return place_decimal(&retained, keep);
        }
        let step = JsBigInt::from_u64(inc.max(1) as u64);
        let c = JsBigInt::parse_dec(&retained).unwrap_or_else(JsBigInt::zero);
        let rem = c.rem(&step).unwrap_or_else(JsBigInt::zero);
        let base = c.sub(&rem);
        // Only the parity of the quotient matters: an odd one leaves a remainder of one step.
        let odd = base.rem(&step.add(&step)).is_some_and(|r| !r.is_zero());
        let up = round_up_decision(mode, negative, rem.to_f64(), frac, inc, odd as u128);
        let result = if up { base.add(&step) } else { base };
        return place_decimal(&result.to_string_radix(10), keep);
    };
    let rem = (c % inc.max(1) as u128) as f64;
    let quotient = c / inc.max(1) as u128;
    let up = round_up_decision(mode, negative, rem, frac, inc, quotient);
    let base = c - (c % inc.max(1) as u128);
    let result = if up { base + inc as u128 } else { base };
    place_decimal(&result.to_string(), keep)
}

/// Reconstruct a decimal string from an integer coefficient at scale `10^-keep`.
fn place_decimal(coeff: &str, keep: i32) -> String {
    if keep <= 0 {
        return format!("{coeff}{}", "0".repeat((-keep) as usize));
    }
    let keep = keep as usize;
    let padded = if coeff.len() <= keep {
        format!("{:0>width$}", coeff, width = keep + 1)
    } else {
        coeff.to_string()
    };
    let split = padded.len() - keep;
    format!("{}.{}", &padded[..split], &padded[split..])
}

/// Whether to round the coefficient up by one increment, given the discarded position `rem + frac`
/// (in increment units, `rem` an integer remainder and `frac` in [0,1)) under ECMA-402 `mode`.
fn round_up_decision(
    mode: &str,
    negative: bool,
    rem: f64,
    frac: f64,
    inc: u32,
    quotient: u128,
) -> bool {
    let position = rem + frac;
    let half = inc as f64 / 2.0;
    let some = position > 0.0;
    match mode {
        "trunc" => false,
        "expand" => some,
        "ceil" => some && !negative,
        "floor" => some && negative,
        "halfTrunc" => position > half,
        "halfExpand" => position >= half,
        "halfCeil" => position > half || (position == half && !negative),
        "halfFloor" => position > half || (position == half && negative),
        "halfEven" => {
            // Tie → round toward the multiple whose quotient is even (parity of the retained value).
            position > half || (position == half && quotient % 2 == 1)
        }
        _ => position >= half, // halfExpand default
    }
}

/// RelativeTimeFormat uses NumberFormat's default fraction rounding.
pub(super) fn relative_time_digits(n: f64) -> String {
    round_fraction_dec(&ExactDec::from_f64(n), false, 0, 3, 1, "halfExpand")
}

/// Round `x` to at most `max_frac` fraction digits, snapping to `increment`, per `mode`; pad to
/// `min_frac`.
fn round_fraction_dec(
    x: &ExactDec,
    negative: bool,
    min_frac: u32,
    max_frac: u32,
    increment: u32,
    mode: &str,
) -> String {
    let mut s = round_decimal(
        &x.int,
        &x.frac,
        max_frac as i32,
        increment.max(1),
        mode,
        negative,
    );
    // Trim trailing zeros beyond min_frac (only meaningful without an increment > 1).
    if increment <= 1 && max_frac > min_frac && s.contains('.') {
        while s.ends_with('0') {
            let frac_len = s.split('.').nth(1).map(|f| f.len()).unwrap_or(0);
            if frac_len as u32 <= min_frac {
                break;
            }
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    s
}

/// The base-10 exponent of the most-significant digit of `x` (0 for the ones place). Zero maps to 0,
/// matching ToRawPrecision's handling.
fn msd_exponent(x: &ExactDec) -> i32 {
    if x.is_zero() {
        return 0;
    }
    let int = x.int.trim_start_matches('0');
    if !int.is_empty() {
        int.len() as i32 - 1
    } else {
        -(1 + x.frac.bytes().take_while(|&b| b == b'0').count() as i32)
    }
}

/// PartitionNumberPattern's morePrecision/lessPrecision disambiguation: round `x` both ways and pick
/// the significant-digit or fraction-digit result. The rounding magnitude uses the *maximum*
/// settings (ToRawPrecision: `e - maxSig + 1`; ToRawFixed: `-maxFrac`).
#[allow(clippy::too_many_arguments)]
fn round_priority(
    x: &ExactDec,
    negative: bool,
    min_sig: u32,
    max_sig: u32,
    min_frac: u32,
    max_frac: u32,
    increment: u32,
    mode: &str,
    more: bool,
) -> String {
    let s_result = round_significant_dec(x, negative, max_sig, min_sig, mode);
    let f_result = round_fraction_dec(x, negative, min_frac, max_frac, increment.max(1), mode);
    // ToRawPrecision: the rounding magnitude uses the exponent after rounding, so 9.96 with two
    // significant digits (10) has e = 1, not the e = 0 of the unrounded value.
    let e = ExactDec::parse(&s_result).map_or(0, |rounded| msd_exponent(&rounded));
    let s_mag = e - max_sig as i32 + 1;
    let f_mag = -(max_frac as i32);
    let fixed_is_more_precise = f_mag < s_mag;
    if (more && fixed_is_more_precise) || (!more && !fixed_is_more_precise) {
        f_result
    } else {
        s_result
    }
}

/// Round `x` to `max_sig` significant digits (per `mode`), keeping at least `min_sig`.
fn round_significant_dec(
    x: &ExactDec,
    negative: bool,
    max_sig: u32,
    min_sig: u32,
    mode: &str,
) -> String {
    if x.is_zero() {
        if min_sig > 1 {
            return format!("0.{}", "0".repeat((min_sig - 1) as usize));
        }
        return "0".to_string();
    }
    let keep = max_sig as i32 - 1 - msd_exponent(x); // fraction digits to retain
    let mut s = round_decimal(&x.int, &x.frac, keep, 1, mode, negative);
    // Trim trailing fractional zeros down to min_sig significant digits.
    if s.contains('.') {
        let significant = |t: &str| {
            t.chars()
                .filter(|c| c.is_ascii_digit())
                .skip_while(|c| *c == '0')
                .count()
        };
        while s.ends_with('0') && significant(&s) as u32 > min_sig {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    s
}

/// `min_digits` is the locale's own minimum before the first separator; "always" ignores it.
fn group_integer(
    int_part: &str,
    grouping: &Value,
    sep: &str,
    sizes: (usize, usize),
    min_digits: usize,
) -> String {
    let enabled = !matches!(grouping, Value::Bool(false));
    let min_digits = match grouping {
        Value::Str(s) if &**s == "always" => 1,
        Value::Str(s) if &**s == "min2" => min_digits.max(2),
        _ => min_digits,
    };
    let (primary, secondary) = sizes;
    if !enabled || int_part.len() < primary + min_digits {
        return int_part.to_string();
    }
    // Insert separators right-to-left: the first (rightmost) group is `primary` digits, the rest are
    // `secondary` digits (Indian-style 3;2 when they differ).
    let digits: Vec<char> = int_part.chars().collect();
    let n = digits.len();
    let mut out = String::new();
    for (idx, c) in digits.iter().enumerate() {
        let from_right = n - idx;
        let boundary =
            idx > 0 && from_right >= primary && (from_right - primary).is_multiple_of(secondary);
        if boundary {
            out.push_str(sep);
        }
        out.push(*c);
    }
    out
}

/// The integer and fraction digits of an unsigned decimal value. A BigInt or a plain decimal
/// string input keeps all of its digits here instead of rounding through f64.
#[derive(Clone)]
pub(super) struct ExactDec {
    pub int: String,
    pub frac: String,
}

impl ExactDec {
    /// Parse a simple decimal literal (`[+-]?digits[.digits]`, surrounding whitespace allowed);
    /// anything fancier (exponents, hex, Infinity) falls back to the f64 path.
    fn parse(s: &str) -> Option<ExactDec> {
        let t = s.trim();
        let t = t.strip_prefix(['-', '+']).unwrap_or(t);
        let (int, frac) = match t.split_once('.') {
            Some((a, b)) => (a, b),
            None => (t, ""),
        };
        if int.is_empty() && frac.is_empty() {
            return None;
        }
        if !int.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let mut i = int.trim_start_matches('0').to_string();
        if i.is_empty() {
            i.push('0');
        }
        Some(ExactDec {
            int: i,
            frac: frac.to_string(),
        })
    }

    /// The digits of a finite `|x|` as Number::toString prints them. Rounding is performed on this
    /// decimal expansion (not the binary f64) so `1.015` rounds like the source `1.015`.
    pub(super) fn from_f64(x: f64) -> ExactDec {
        let text = Interp::format_number(x.abs());
        let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
        let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let mut digits = ExactDec {
            int: int.to_string(),
            frac: frac.to_string(),
        };
        digits.scale(exponent.parse().unwrap_or(0));
        digits
    }

    fn is_zero(&self) -> bool {
        self.int.bytes().chain(self.frac.bytes()).all(|b| b == b'0')
    }

    /// Multiply by `10^places` by moving the decimal point.
    fn scale(&mut self, places: i32) {
        let count = places.unsigned_abs() as usize;
        if places >= 0 {
            while self.frac.len() < count {
                self.frac.push('0');
            }
            let rest = self.frac.split_off(count);
            self.int.push_str(&self.frac);
            self.frac = rest;
        } else {
            if self.int.len() <= count {
                self.int = format!("{:0>width$}", self.int, width = count + 1);
            }
            let mut moved = self.int.split_off(self.int.len() - count);
            moved.push_str(&self.frac);
            self.frac = moved;
        }
    }
}

/// `exact` carries a BigInt or decimal-string input whose digits must not round through f64.
fn assemble_number_exact(i: &mut Interp, o: &Gc, x: f64, exact: Option<ExactDec>) -> String {
    assemble_with_affixes(i, o, x, exact).text
}

/// The rendered number with its selected name. Re-selecting it from the raw input in formatToParts
/// can pick a different plural after compact scaling or rounding.
struct Formatted {
    text: String,
    /// `text` without the unit or currency name.
    number: String,
    /// The CLDR unit pattern, or the currency name.
    name: Option<&'static str>,
    /// The plural category that selected `name`.
    category: &'static str,
}

fn assemble_with_affixes(i: &mut Interp, o: &Gc, x: f64, exact: Option<ExactDec>) -> Formatted {
    let style = get_str(o, "__nf_style");
    // Scaling and rounding work on the decimal digits. `value` follows along for the sign and the
    // plural category: a BigInt past the f64 range is infinite there but still has finite digits.
    let mut value = x;
    let mut digits = exact.or_else(|| x.is_finite().then(|| ExactDec::from_f64(x)));
    let finite = digits.is_some();
    if style == "percent" {
        value *= 100.0;
        if let Some(digits) = &mut digits {
            digits.scale(2);
        }
    }
    // Negative zero counts as negative for sign display (so -0 formats as "-0").
    let negative = value.is_sign_negative() && !value.is_nan();
    // scientific / engineering notation: mantissa in [1,10) or [1,1000), plus an exponent.
    let notation = get_str(o, "__nf_notation");
    let exponent_step = match notation.as_str() {
        "scientific" => 1,
        "engineering" => 3,
        _ => 0,
    };
    let mut exponent: Option<i32> = None;
    if let Some(digits) = digits.as_mut().filter(|_| exponent_step > 0) {
        let e = msd_exponent(digits);
        let e = e - e.rem_euclid(exponent_step);
        digits.scale(-e);
        exponent = Some(e);
    }
    // compact notation: scale by the CLDR compact pattern for the value's magnitude; the pattern
    // itself (prefix and/or suffix, or a word with no digits) is chosen once the number is rounded.
    let unscaled = value;
    // CLDR has no long compact currency patterns, so a currency symbol or code uses the short ones
    // (as ICU does: de long 1e6 USD is "1 Mio. $"); a currency name keeps the decimal patterns.
    let short_currency = style == "currency" && get_str(o, "__nf_currencydisplay") != "name";
    let compact_style = if get_str(o, "__nf_compactdisplay") == "long" && !short_currency {
        "long"
    } else {
        "short"
    };
    let compacting = notation == "compact" && digits.as_ref().is_some_and(|d| !d.is_zero());
    let compact_loc = &if compacting {
        compact_locale(&get_str(o, "__nf_locale"))
    } else {
        String::new()
    };
    let unscaled_unit = digits
        .as_ref()
        .filter(|_| compacting && style == "unit")
        .map(|d| format_magnitude(d, negative, o));
    let mut compact = None;
    if let Some(digits) = digits.as_mut().filter(|_| compacting) {
        compact = compact_scale(compact_loc, compact_style, msd_exponent(digits));
        if let Some((_, e)) = compact {
            value = unscaled / 10f64.powi(e);
            digits.scale(-e);
        }
    }
    let (int_part, frac_part) = if let Some(mut digits) = digits {
        // Pass the sign so the sign-sensitive rounding modes (ceil/floor and their half-variants)
        // see it; the returned magnitude is unsigned.
        let mut mag = format_magnitude(&digits, negative, o);
        if let Some(e) = &mut exponent {
            // Rounding can carry the mantissa to 10 (or 1000), which belongs to the next exponent.
            let int = mag.split('.').next().unwrap_or("");
            if int.trim_start_matches('0').len() > exponent_step as usize {
                digits.scale(-exponent_step);
                *e += exponent_step;
                mag = format_magnitude(&digits, negative, o);
            }
        }
        // A rounding carry into the next power of ten picks the compact pattern again (ECMA-402
        // ComputeExponent), so 999999 is "1M" rather than "1000K".
        if compacting {
            let int_digits = mag.split('.').next().unwrap_or("").trim_start_matches('0');
            let shown = int_digits.len() as i32 - 1;
            if shown > msd_exponent(&digits) {
                let scale = compact.map_or(0, |(_, e)| e);
                let next = compact_scale(compact_loc, compact_style, scale + shown);
                let next_scale = next.map_or(0, |(_, e)| e);
                if next_scale != scale {
                    compact = next;
                    value = unscaled / 10f64.powi(next_scale);
                    digits.scale(scale - next_scale);
                    mag = format_magnitude(&digits, negative, o);
                }
            }
        }
        match mag.split_once('.') {
            Some((a, b)) => (a.to_string(), Some(b.to_string())),
            None => (mag, None),
        }
    } else if value.is_nan() {
        let loc = get_str(o, "__nf_locale");
        let mut lp = loc.split('-');
        let lang = lp.next().unwrap_or("en");
        let region = lp
            .find(|p| {
                (p.len() == 2 && p.bytes().all(|b| b.is_ascii_uppercase()))
                    || (p.len() == 3 && p.bytes().all(|b| b.is_ascii_digit()))
            })
            .unwrap_or("");
        (
            crate::intl::data::nan_symbol(lang, region).to_string(),
            None,
        )
    } else {
        ("\u{221e}".to_string(), None)
    };
    // The compact pattern follows the plural category of the rounded, scaled number; CLDR's
    // explicit "1" pattern (fr "mille") applies when that number is exactly one.
    let compact_pattern = compact.and_then(|(typ, _)| {
        let one = !negative
            && int_part == "1"
            && frac_part
                .as_deref()
                .unwrap_or("")
                .bytes()
                .all(|b| b == b'0');
        let count = crate::intl::data::plural_cardinal(
            compact_loc.split('-').next().unwrap_or("en"),
            &crate::intl::data::PluralOperands::from_digits(
                &int_part,
                frac_part.as_deref().unwrap_or(""),
                0,
            ),
        );
        one.then(|| crate::cldr::compact_pattern(compact_loc, compact_style, typ, "1"))
            .flatten()
            .or_else(|| crate::cldr::compact_pattern(compact_loc, compact_style, typ, count))
            .or_else(|| crate::cldr::compact_pattern(compact_loc, compact_style, typ, "other"))
    });
    // A value that rounds to zero (e.g. -0.0001 with the default 3 fraction digits) is "zero" for
    // the purpose of the `exceptZero`/`negative` sign rules, even though its sign bit is negative.
    let rounded_zero = finite
        && int_part.chars().all(|c| c == '0')
        && frac_part.as_deref().unwrap_or("").chars().all(|c| c == '0');
    let grouping = o
        .borrow()
        .builtin_slot("__nf_grouping")
        .unwrap_or(Value::str("auto"));
    // Locale number symbols (decimal separator, grouping separator + sizes).
    let locale = get_str(o, "__nf_locale");
    let lang = locale.split('-').next().unwrap_or("en");
    let region = symbol_region(&locale);
    let (dec_sep, grp_sep, sizes) = number_symbols(o, lang, region);
    // Grouping is suppressed in scientific/engineering notation.
    let grouped = if exponent.is_some() || !finite {
        int_part.clone()
    } else {
        let min_digits = crate::intl::data::minimum_grouping_digits(lang, region);
        group_integer(&int_part, &grouping, grp_sep, sizes, min_digits)
    };
    let category = if style != "unit" || !finite {
        "other"
    } else {
        // Scientific notation shifts the rounded digits. Compact units use the
        // rounded, unscaled magnitude, independently of the compact suffix.
        let operands = if let Some(mag) = unscaled_unit.filter(|_| compact.is_some()) {
            let (int, frac) = mag.split_once('.').unwrap_or((&mag, ""));
            crate::intl::data::PluralOperands::from_digits(int, frac, 0)
        } else {
            crate::intl::data::PluralOperands::from_digits(
                &int_part,
                frac_part.as_deref().unwrap_or(""),
                exponent.unwrap_or(0),
            )
        };
        crate::intl::data::plural_cardinal(crate::intl::data::plural_language(&locale), &operands)
    };
    let unit_pattern = if style == "unit" {
        unit_pattern_of(o, category)
    } else {
        None
    };
    let mut num = match &frac_part {
        Some(f) => format!("{grouped}{dec_sep}{f}"),
        None => grouped,
    };
    if let Some(e) = exponent {
        let separator = exponent_separator(o, lang);
        let sign = if e < 0 { minus_sign(lang) } else { "" };
        num = format!("{num}{separator}{sign}{}", e.unsigned_abs());
    }
    // Sign display. `auto`/`always` key off the sign bit (so -0 and values rounding to zero still
    // show "-0"); `exceptZero`/`negative` suppress the sign when the displayed value is zero or NaN.
    let sign_display = get_str(o, "__nf_signdisplay");
    let zeroish = rounded_zero || value.is_nan();
    let mut sign = match sign_display.as_str() {
        "never" => "",
        "always" => {
            if negative {
                minus_sign(lang)
            } else {
                "+"
            }
        }
        "exceptZero" => {
            if zeroish {
                ""
            } else if negative {
                minus_sign(lang)
            } else {
                "+"
            }
        }
        "negative" => {
            if negative && !zeroish {
                minus_sign(lang)
            } else {
                ""
            }
        }
        _ => {
            if negative {
                minus_sign(lang)
            } else {
                ""
            }
        }
    };
    if let Some(pattern) = compact_pattern {
        let (positive, negative_pattern) = pattern.split_once(';').unwrap_or((pattern, ""));
        // An explicit negative subpattern (sw "elfu -0") puts the sign inside the pattern, and a
        // displayed plus sign takes the same place; otherwise the sign precedes the pattern.
        let sub = if !sign.is_empty() && negative_pattern.contains('-') {
            let signed = negative_pattern.replacen('-', sign, 1);
            sign = "";
            signed
        } else {
            positive.to_string()
        };
        num = match (sub.find('0'), sub.rfind('0')) {
            (Some(a), Some(b)) => format!("{}{num}{}", &sub[..a], &sub[b + 1..]),
            // A pattern without digits (it "mille") replaces the number.
            _ => sub,
        };
    }

    let mut number = None;
    // Style wrapping.
    match style.as_str() {
        "percent" => {
            // Most European locales separate the percent sign with a NBSP (CLDR "#,##0 %").
            let lang = get_str(o, "__nf_locale");
            let lang = lang.split('-').next().unwrap_or("en");
            let sep = if matches!(
                lang,
                "de" | "fr"
                    | "sv"
                    | "fi"
                    | "cs"
                    | "ru"
                    | "nb"
                    | "no"
                    | "da"
                    | "pl"
                    | "uk"
                    | "hu"
                    | "sk"
                    | "lv"
                    | "lt"
                    | "et"
                    | "bg"
                    | "is"
            ) {
                "\u{a0}"
            } else {
                ""
            };
            num = match (lang, get_str(o, "__nf_nu").as_str()) {
                ("tr", _) => format!("{sign}%{num}"),
                ("eu", _) => format!("{sign}%\u{a0}{num}"),
                (_, "arab") => format!("{sign}{num}٪\u{61c}"),
                (_, "arabext") => format!("{sign}{num}٪"),
                ("de", _) if notation == "compact" => format!("{sign}{num} %"),
                _ => format!("{sign}{num}{sep}%"),
            };
        }
        "currency" => {
            let code = get_str(o, "__nf_currency");
            let disp = get_str(o, "__nf_currencydisplay");
            if disp == "name" {
                // Count visible fraction digits after rounding, including trailing zeros.
                let one = finite
                    && exponent.unwrap_or(0) == 0
                    && compact.map_or(0, |(_, scale)| scale) == 0
                    && crate::intl::data::plural_cardinal(
                        lang,
                        &crate::intl::data::PluralOperands::from_digits(
                            &int_part,
                            frac_part.as_deref().unwrap_or(""),
                            0,
                        ),
                    ) == "one";
                if let Some(name) = currency_name(lang, &code, one) {
                    return Formatted {
                        text: format!("{sign}{num} {name}"),
                        number: format!("{sign}{num}"),
                        name: Some(name),
                        category: if one { "one" } else { "other" },
                    };
                }
            }
            let sym = currency_symbol_loc(lang, region, &code, &disp);
            // Symbol placement is locale-specific (de puts it after with a NBSP).
            // Scaled compact amounts use the language's compact currency placement.
            let scaled = compact_pattern.is_some();
            let after = match (lang, region) {
                ("en", "CZ" | "DK" | "HU" | "NO" | "PL" | "RO" | "SE" | "UA") => {
                    !scaled && code != "EUR"
                }
                ("de", "AT") => scaled,
                _ => crate::intl::data::currency_symbol_after(lang, region),
            };
            // Swiss English places the sign between the non-euro symbol and digits.
            let body = if !scaled && (lang, region) == ("en", "CH") && code != "EUR" {
                let sep = if sign.is_empty() { "\u{a0}" } else { sign };
                sign = "";
                format!("{}{sep}{num}", sym.trim_end_matches(is_space))
            } else if after {
                let mark = if lang == "ar" { "\u{200f}" } else { "" };
                format!("{mark}{num}\u{a0}{}", sym.trim_end_matches(is_space))
            } else {
                let space = if (matches!(lang, "sw" | "nl")
                    || matches!((lang, region), ("de", "CH" | "AT") | ("en", "AT"))
                    || (lang == "pt" && matches!(region, "" | "BR")))
                    && !sym.ends_with(is_space)
                {
                    "\u{a0}"
                } else {
                    ""
                };
                format!("{sym}{space}{num}")
            };
            let parentheses = match (lang, region) {
                ("sw", _) | ("de", "AT") | ("en", "AT" | "CH") => false,
                ("en", "PL" | "RO") => !scaled && code != "EUR",
                ("en", "CZ" | "DK" | "HU" | "NO" | "SE" | "UA") | ("pt", "" | "BR") => false,
                _ => !after,
            };
            if sign == minus_sign(lang)
                && parentheses
                && get_str(o, "__nf_currencysign") == "accounting"
            {
                num = format!("({body})");
            } else {
                num = format!("{sign}{body}");
            }
        }
        "unit" => {
            let signed = format!("{sign}{num}");
            num = match unit_pattern {
                Some(p) => p.replace("{0}", &signed),
                None => {
                    let unit = get_str(o, "__nf_unit");
                    let disp = get_str(o, "__nf_unitdisplay");
                    format!("{sign}{}", unit_wrap(&num, &unit, &disp, category != "one"))
                }
            };
            number = Some(signed);
        }
        _ => {
            num = format!("{sign}{num}");
        }
    }
    let _ = i;
    Formatted {
        number: number.unwrap_or_else(|| num.clone()),
        text: num,
        name: unit_pattern,
        category,
    }
}

fn currency_name(lang: &str, code: &str, one: bool) -> Option<&'static str> {
    let (singular, plural) = match (lang, code) {
        ("en", "USD") => ("US dollar", "US dollars"),
        ("en" | "fr", "EUR") => ("euro", "euros"),
        ("en", "JPY") => ("Japanese yen", "Japanese yen"),
        ("en", "KWD") => ("Kuwaiti dinar", "Kuwaiti dinars"),
        ("en", "GBP") => ("British pound", "British pounds"),
        ("en", "CNY") => ("Chinese yuan", "Chinese yuan"),
        ("en", "CAD") => ("Canadian dollar", "Canadian dollars"),
        ("en", "AUD") => ("Australian dollar", "Australian dollars"),
        ("de", "USD") => ("US-Dollar", "US-Dollar"),
        ("de", "EUR") => ("Euro", "Euro"),
        ("fr", "USD") => ("dollar des États-Unis", "dollars des États-Unis"),
        _ => return None,
    };
    Some(if one { singular } else { plural })
}

fn currency_symbol_loc(lang: &str, region: &str, code: &str, display: &str) -> String {
    if display == "symbol" || display.is_empty() {
        return match (lang, region, code) {
            ("en", "GB" | "SG", "USD") => "US$",
            ("en" | "de" | "ja", _, "USD") => "$",
            (_, _, "USD") => "US$",
            ("en", "SG", "SGD") => "$",
            ("zh", "" | "CN", "CNY") => "¥",
            ("en" | "ko", _, "KRW") => "₩",
            ("en", _, "HKD") => "HK$",
            ("de", "CH", "EUR") => "EUR",
            _ => return currency_symbol(code, display),
        }
        .to_string();
    }
    if code == "USD" && display == "narrowSymbol" {
        return "$".to_string();
    }
    currency_symbol(code, display)
}

fn currency_symbol(code: &str, display: &str) -> String {
    if display == "code" {
        return format!("{code}\u{00a0}");
    }
    let sym = match code {
        "USD" => "$",
        "EUR" => "€",
        "GBP" => "£",
        "JPY" => "¥",
        "CNY" => "CN¥",
        "AUD" => "A$",
        "CAD" => "CA$",
        _ => return format!("{code}\u{00a0}"),
    };
    sym.to_string()
}

fn unit_short_name(u: &str) -> Option<&'static str> {
    Some(match u {
        "kilometer-per-hour" => "km/h",
        "meter" => "m",
        "kilometer" => "km",
        "centimeter" => "cm",
        "percent" => "%",
        "liter" => "L",
        "kilobyte" => "kB",
        "megabyte" => "MB",
        "celsius" => "°C",
        "fahrenheit" => "°F",
        _ => return None,
    })
}

/// The CLDR locale whose compact patterns a formatter locale uses (zh by script, or by region when
/// no script is given; en-IN by region; English when the language has no compact data).
fn compact_locale(locale: &str) -> String {
    // Language, script and region subtags come before any extension ("-u-nu-latn").
    let mut parts = locale.split('-').take_while(|p| p.len() != 1);
    let lang = parts.next().unwrap_or("en");
    let (mut script, mut region) = ("", "");
    for p in parts {
        if p.len() == 4 && p.bytes().all(|b| b.is_ascii_alphabetic()) {
            script = p;
        } else if p.len() == 2 {
            region = p;
        }
    }
    let key = match (lang, script, region) {
        ("zh", "Hant", _) | ("zh", "", "TW" | "HK" | "MO") => "zh-Hant",
        ("en", _, "IN") => "en-IN",
        _ => lang,
    };
    if crate::cldr::compact_pattern(key, "short", "1000", "other").is_some() {
        key.to_string()
    } else {
        "en".to_string()
    }
}

/// The power-of-ten pattern key and the exponent a number of
/// magnitude `mag` is scaled by in compact notation, or `None` when the locale leaves it whole
/// (below 1000, or a "0" pattern such as ja 1000).
fn compact_scale(loc: &str, style: &str, mag: i32) -> Option<(&'static str, i32)> {
    const TYPES: [&str; 17] = [
        "1000",
        "10000",
        "100000",
        "1000000",
        "10000000",
        "100000000",
        "1000000000",
        "10000000000",
        "100000000000",
        "1000000000000",
        "10000000000000",
        "100000000000000",
        "1000000000000000",
        "10000000000000000",
        "100000000000000000",
        "1000000000000000000",
        "10000000000000000000",
    ];
    if mag < 3 {
        return None;
    }
    // The last available pattern depends on the locale and display style.
    let (typ, other) = TYPES
        .iter()
        .take((mag - 2) as usize)
        .rev()
        .find_map(|&typ| {
            crate::cldr::compact_pattern(loc, style, typ, "other").map(|other| (typ, other))
        })?;
    let positive = other.split(';').next().unwrap_or(other);
    if positive == "0" {
        return None;
    }
    // The pattern's zeros are the digits kept before scaling: "00K" shows 10^4 as "10K".
    let zeros = positive.bytes().filter(|&b| b == b'0').count().max(1) as i32;
    Some((typ, typ.len() as i32 - zeros))
}

fn unit_wrap(num: &str, unit: &str, display: &str, plural: bool) -> String {
    if display == "long" {
        return format!("{num} {}", unit_long_en(unit, plural));
    }
    let name = unit_short_name(unit).unwrap_or(unit);
    // The narrow style attaches the unit with no space ("987km/h"); short keeps a space.
    if display == "narrow" {
        format!("{num}{name}")
    } else {
        format!("{num} {name}")
    }
}

/// The English long display name of a sanctioned unit (regular +s plural; "X-per-Y" pluralizes the
/// numerator and keeps a singular denominator).
fn unit_long_en(unit: &str, plural: bool) -> String {
    if let Some((a, b)) = unit.split_once("-per-") {
        return format!("{} per {}", unit_long_en(a, plural), unit_long_en(b, false));
    }
    let name = unit.replace('-', " ");
    if plural {
        format!("{name}s")
    } else {
        name
    }
}

/// Replace the ASCII digits of a formatted number with the glyphs of numbering system `nu` (a no-op
/// for `latn` or an unknown system).
pub(crate) fn xlate_digits(s: &str, nu: &str) -> String {
    if nu == "latn" {
        return s.to_string();
    }
    match crate::numbering::NUMBERING.iter().find(|(id, _)| *id == nu) {
        Some((_, glyphs)) => s
            .chars()
            .map(|c| {
                if c.is_ascii_digit() {
                    glyphs[c as usize - '0' as usize]
                } else {
                    c
                }
            })
            .collect(),
        None => s.to_string(),
    }
}

fn format_number(i: &mut Interp, this: &Value, x: &Value) -> Result<Value, Value> {
    let o = instance(i, this)?;
    let IntlNumber { value, exact } = to_intl_number(i, x)?;
    let s = assemble_number_exact(i, &o, value, exact);
    Ok(Value::from_string(xlate_digits(
        &s,
        &get_str(&o, "__nf_nu"),
    )))
}

/// The trailing-affix classification for this formatter's parts (compact suffix vs plain).
fn suffix_type_of(o: &Gc) -> String {
    if get_str(o, "__nf_style") == "unit" {
        "unit".to_string()
    } else if get_str(o, "__nf_style") == "currency" {
        "currency".to_string()
    } else if get_str(o, "__nf_notation") == "compact" {
        "compact".to_string()
    } else {
        "literal".to_string()
    }
}

/// An intl mathematical value: the nearest Number, plus the digits when the input was a BigInt or a
/// decimal string.
pub(super) struct IntlNumber {
    pub(super) value: f64,
    pub(super) exact: Option<ExactDec>,
}

/// ToIntlMathematicalValue. Objects convert to a primitive once, so `valueOf` can return a BigInt.
pub(super) fn to_intl_number(i: &mut Interp, x: &Value) -> Result<IntlNumber, Value> {
    let primitive = ab(i.to_primitive(x, Hint::Number))?;
    intl_number_from_primitive(i, &primitive)
}

fn intl_number_from_primitive(i: &mut Interp, primitive: &Value) -> Result<IntlNumber, Value> {
    if let Value::BigInt(b) = primitive {
        return Ok(IntlNumber {
            value: b.to_f64(),
            exact: Some(ExactDec {
                int: b.to_string_radix(10).trim_start_matches('-').to_string(),
                frac: String::new(),
            }),
        });
    }
    let value = ab(i.to_number(primitive))?;
    let exact = match primitive {
        Value::Str(s) if value.is_finite() => ExactDec::parse(s),
        _ => None,
    };
    Ok(IntlNumber { value, exact })
}

/// The name for a plural category: a CLDR unit pattern, or a currency name.
fn name_of(o: &Gc, category: &str) -> Option<&'static str> {
    if get_str(o, "__nf_style") == "unit" {
        return unit_pattern_of(o, category);
    }
    let locale = get_str(o, "__nf_locale");
    let lang = locale.split('-').next().unwrap_or("en");
    currency_name(lang, &get_str(o, "__nf_currency"), category == "one")
}

/// The parts a unit pattern or currency name puts before and after the number.
fn name_parts(o: &Gc, name: &str) -> (Vec<Part>, Vec<Part>) {
    if get_str(o, "__nf_style") == "unit" {
        let (pre, post) = name.split_once("{0}").unwrap_or((name, ""));
        return (unit_affix_parts(pre, true), unit_affix_parts(post, false));
    }
    let name = vec![("literal", " ".to_string()), ("currency", name.to_string())];
    (Vec::new(), name)
}

/// The affix type of a number inside a unit pattern or before a currency name: a compact affix
/// there ("1,2 k km") is still a compact part.
fn number_affix_type(o: &Gc) -> &'static str {
    if get_str(o, "__nf_notation") == "compact" {
        "compact"
    } else {
        "literal"
    }
}

/// Localize the digits of numeric parts to the numbering system.
fn localize_part(part_type: &str, value: &str, nu: &str) -> String {
    if matches!(
        part_type,
        "integer" | "fraction" | "exponentSeparator" | "exponentInteger"
    ) {
        xlate_digits(value, nu)
    } else {
        value.to_string()
    }
}

fn format_to_parts(i: &mut Interp, this: &Value, x: &Value) -> Result<Value, Value> {
    let o = instance(i, this)?;
    let IntlNumber { value, exact } = to_intl_number(i, x)?;
    let formatted = assemble_with_affixes(i, &o, value, exact);
    let nu = get_str(&o, "__nf_nu");
    let arr: Vec<Value> = formatted_parts(&o, &formatted)
        .into_iter()
        .map(|(t, v)| {
            let ob = i.new_object();
            set_data(&ob, "type", Value::str(t));
            set_data(&ob, "value", Value::from_string(localize_part(t, &v, &nu)));
            Value::Obj(ob)
        })
        .collect();
    Ok(i.make_array(arr))
}

fn formatted_parts(o: &Gc, formatted: &Formatted) -> Vec<Part> {
    let whole = &formatted.text;
    if let Some(name) = formatted.name {
        if get_str(o, "__nf_style") == "unit" && !name.contains("{0}") {
            return vec![("unit", whole.clone())];
        }
        let (mut parts, after) = name_parts(o, name);
        parts.extend(decompose_parts(&formatted.number, number_affix_type(o), o));
        parts.extend(after);
        return parts;
    }
    if get_str(o, "__nf_style") != "currency"
        || get_str(o, "__nf_notation") != "compact"
        || whole.contains('\u{221e}')
        || whole.starts_with('(')
    {
        return decompose_parts(whole, &suffix_type_of(o), o);
    }
    // Separate the currency before parsing the compact affixes, which can hold a sign.
    let locale = get_str(o, "__nf_locale");
    let symbol = currency_symbol_loc(
        locale.split('-').next().unwrap_or("en"),
        symbol_region(&locale),
        &get_str(o, "__nf_currency"),
        &get_str(o, "__nf_currencydisplay"),
    );
    let mut p = Vec::new();
    let mut rest = whole.as_str();
    if let Some(unsigned) = rest.strip_prefix(['-', '−', '+']) {
        let sign = &rest[..rest.len() - unsigned.len()];
        p.push((
            if sign == "+" { "plusSign" } else { "minusSign" },
            sign.to_string(),
        ));
        rest = unsigned;
    }
    let currency = symbol.trim_end_matches(is_space);
    let mut after = Vec::new();
    if let Some(body) = rest.strip_suffix(currency) {
        rest = body.trim_end_matches(is_space);
        if body.len() > rest.len() {
            after.push(("literal", body[rest.len()..].to_string()));
        }
        after.push(("currency", currency.to_string()));
    } else if let Some(body) = rest.strip_prefix(currency) {
        p.push(("currency", currency.to_string()));
        rest = body.trim_start_matches(is_space);
        if body.len() > rest.len() {
            p.push(("literal", body[..body.len() - rest.len()].to_string()));
        }
    }
    p.extend(decompose_parts(rest, "compact", o));
    p.extend(after);
    p
}

/// The CLDR unit-display pattern ("{0} km/h") for a formatter and value (plural category from the
/// rounded amount; zh split by script, en-IN region-specific).
fn unit_pattern_of(o: &Gc, cat: &str) -> Option<&'static str> {
    let unit = get_str(o, "__nf_unit");
    let disp = get_str(o, "__nf_unitdisplay");
    let style = if disp.is_empty() {
        "short"
    } else {
        disp.as_str()
    };
    let loc = get_str(o, "__nf_locale");
    let mut lp = loc.split('-');
    let lang = lp.next().unwrap_or("en");
    let region = lp
        .find(|p| {
            (p.len() == 2 && p.bytes().all(|b| b.is_ascii_uppercase()))
                || (p.len() == 3 && p.bytes().all(|b| b.is_ascii_digit()))
        })
        .unwrap_or("");
    // For a percent unit outside compact notation, the short and narrow forms use the
    // Swahili percent number pattern (#,##0%), without the percent style's factor of 100.
    if lang == "sw"
        && unit == "percent"
        && style != "long"
        && get_str(o, "__nf_notation") != "compact"
    {
        return Some("{0}%");
    }
    let cldr_loc = match (lang, region) {
        ("zh", "TW" | "HK" | "MO") => "zh-Hant",
        ("zh", _) => "zh-Hans",
        ("en", "IN") => "en-IN",
        _ => lang,
    };
    crate::cldr::unit_pattern(cldr_loc, &unit, style, cat)
        .or_else(|| crate::cldr::unit_pattern(cldr_loc, &unit, style, "other"))
        .or_else(|| crate::cldr::unit_pattern(lang, &unit, style, "other"))
}

/// Tokenize a unit pattern's pre/post affix into (unit, literal) parts: the unit name is the
/// non-space run, adjoining spaces are literals (a `pre` affix ends with the separator, a `post`
/// affix begins with it).
fn unit_affix_parts(text: &str, is_pre: bool) -> Vec<(&'static str, String)> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut v = Vec::new();
    if is_pre {
        let unit = text.trim_end_matches(is_space);
        if !unit.is_empty() {
            v.push(("unit", unit.to_string()));
        }
        let tail = &text[unit.len()..];
        if !tail.is_empty() {
            v.push(("literal", tail.to_string()));
        }
    } else {
        let unit = text.trim_start_matches(is_space);
        let lead = &text[..text.len() - unit.len()];
        if !lead.is_empty() {
            v.push(("literal", lead.to_string()));
        }
        if !unit.is_empty() {
            v.push(("unit", unit.to_string()));
        }
    }
    v
}

/// The region whose number symbols apply. A script subtag (es-Latn-MX) makes CLDR fall back to the
/// language, so the region is ignored there.
fn symbol_region(locale: &str) -> &str {
    let subtags = || locale.split('-').skip(1).take_while(|p| p.len() != 1);
    if subtags().any(|p| p.len() == 4 && p.bytes().all(|b| b.is_ascii_alphabetic())) {
        return "";
    }
    subtags()
        .find(|p| {
            (p.len() == 2 && p.bytes().all(|b| b.is_ascii_uppercase()))
                || (p.len() == 3 && p.bytes().all(|b| b.is_ascii_digit()))
        })
        .unwrap_or("")
}

fn minus_sign(lang: &str) -> &'static str {
    match lang {
        "sv" | "sl" => "−",
        _ => "-",
    }
}

fn exponent_separator(o: &Gc, lang: &str) -> &'static str {
    match (lang, get_str(o, "__nf_nu").as_str()) {
        ("ar", "arab") => "أس",
        ("sv", "arab") | (_, "arabext") => "×۱۰^",
        (_, "arab") => "اس",
        ("sv", _) => "×10^",
        ("sl", _) => "e",
        _ => "E",
    }
}

fn number_symbols(
    o: &Gc,
    lang: &str,
    region: &str,
) -> (&'static str, &'static str, (usize, usize)) {
    if matches!(get_str(o, "__nf_nu").as_str(), "arab" | "arabext") {
        return ("٫", "٬", (3, 3));
    }
    // Currency patterns may override either separator. Keep formatting and
    // formatToParts on the same pair, including the Cape Verde dollar decimal.
    let currency = get_str(o, "__nf_style") == "currency";
    match (lang, region, currency) {
        ("en", "CH" | "CZ" | "DK" | "HU" | "NO" | "PL" | "RO" | "SE" | "UA", true)
            if get_str(o, "__nf_currency") == "EUR" =>
        {
            (".", ",", (3, 3))
        }
        ("en", "CH", _) | ("fr", "CH", true) => (".", "'", (3, 3)),
        ("de", "AT", false) => (",", "\u{a0}", (3, 3)),
        ("pt", "CV", true) => ("$", "\u{a0}", (3, 3)),
        ("en", "DK" | "PL" | "RO", _) | ("en", "BE" | "DE" | "ES" | "IT" | "NL" | "SI", false) => {
            (",", ".", (3, 3))
        }
        ("en", "CZ" | "HU" | "NO" | "SE" | "UA", _)
        | ("en", "EE" | "FI" | "LT" | "LV" | "PT" | "SK", false) => (",", "\u{a0}", (3, 3)),
        ("en", "FR", false) => (",", "\u{202f}", (3, 3)),
        _ => crate::intl::data::number_symbols(lang, region),
    }
}

/// The (decimal, group) separator chars for a formatter's locale.
fn loc_seps(o: &Gc) -> (char, char) {
    let loc = get_str(o, "__nf_locale");
    let lang = loc.split('-').next().unwrap_or("en");
    let (dec, grp, _) = number_symbols(o, lang, symbol_region(&loc));
    (
        dec.chars().next().unwrap_or('.'),
        grp.chars().next().unwrap_or(','),
    )
}

/// The localized NaN symbol for a formatter's locale.
fn loc_nan(o: &Gc) -> &'static str {
    let loc = get_str(o, "__nf_locale");
    let mut lp = loc.split('-');
    let lang = lp.next().unwrap_or("en");
    let region = lp
        .find(|p| {
            (p.len() == 2 && p.bytes().all(|b| b.is_ascii_uppercase()))
                || (p.len() == 3 && p.bytes().all(|b| b.is_ascii_digit()))
        })
        .unwrap_or("");
    crate::intl::data::nan_symbol(lang, region)
}

/// A space that separates a number from its affix (regular, no-break or narrow no-break).
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\u{a0}' | '\u{202f}')
}

/// Break an assembled number string into typed parts (minusSign/plusSign, currency/percentSign/
/// literal affixes, grouped integer, decimal, fraction, and the exponent group). `suffix_type`
/// classifies the trailing affix ("compact" for compact notation, else percent/literal by content).
fn decompose_parts(s: &str, suffix_type: &str, o: &Gc) -> Vec<Part> {
    let (dec, grp) = loc_seps(o);
    let nan_sym = loc_nan(o);
    let locale = get_str(o, "__nf_locale");
    let lang = locale.split('-').next().unwrap_or("en");
    let separator = exponent_separator(o, lang);
    let mut parts: Vec<(&'static str, String)> = Vec::new();
    // Split off the exponent, if any: its separator right after a digit. Any other match belongs
    // to a currency code or a unit. What follows the exponent is the trailing affix.
    let exponent = s
        .match_indices(separator)
        .map(|(at, _)| at)
        .find(|&at| s[..at].ends_with(|c: char| c.is_ascii_digit()));
    let (main, exp, tail) = match exponent {
        Some(at) => {
            let rest = &s[at + separator.len()..];
            let end = rest
                .find(|c: char| !matches!(c, '-' | '−') && !c.is_ascii_digit())
                .unwrap_or(rest.len());
            (&s[..at], Some(&rest[..end]), &rest[end..])
        }
        None => (s, None, ""),
    };
    let bytes: Vec<char> = main.chars().collect();
    let nan_chars: Vec<char> = nan_sym.chars().collect();
    let mut idx = 0;
    // Leading affix: a sign, then any non-digit prefix (currency symbol).
    if idx < bytes.len() && matches!(bytes[idx], '-' | '−' | '+') {
        parts.push((
            if bytes[idx] != '+' {
                "minusSign"
            } else {
                "plusSign"
            },
            bytes[idx].to_string(),
        ));
        idx += 1;
    }
    // Accounting notation's opening parenthesis is its own literal part.
    if idx < bytes.len() && bytes[idx] == '(' {
        parts.push(("literal", "(".to_string()));
        idx += 1;
    }
    // The number body is either digits, the infinity glyph, or the (possibly localized) NaN symbol;
    // the prefix loop stops there.
    let is_nan_at =
        |b: &[char], k: usize| !nan_chars.is_empty() && b[k..].starts_with(&nan_chars[..]);
    let mut prefix = String::new();
    while idx < bytes.len()
        && !bytes[idx].is_ascii_digit()
        && bytes[idx] != '.'
        && bytes[idx] != '\u{221e}'
        && !is_nan_at(&bytes, idx)
    {
        prefix.push(bytes[idx]);
        idx += 1;
    }
    if let Some(rest) = prefix.strip_prefix('%') {
        parts.push(("percentSign", "%".to_string()));
        if !rest.is_empty() {
            parts.push(("literal", rest.to_string()));
        }
    } else if prefix == "\u{200f}" {
        parts.push(("literal", prefix));
    } else if !prefix.is_empty() && matches!(suffix_type, "compact" | "currency") {
        // Currency (en-CH "CHF-1") and compact prefixes can contain a sign.
        // A compact prefix (si "දහස 1") or a pattern with no digits (it "mille"); the space
        // before the number is its own literal, and a sign placed inside the pattern (sw
        // "elfu -1") follows it.
        let (body, sign) = match prefix.strip_suffix(['-', '−', '+']) {
            Some(body) => (body, &prefix[body.len()..]),
            None => (prefix.as_str(), ""),
        };
        let word = body.trim_end_matches(is_space);
        if !word.is_empty() {
            parts.push((
                if suffix_type == "compact" {
                    "compact"
                } else {
                    "currency"
                },
                word.to_string(),
            ));
        }
        if word.len() < body.len() {
            parts.push(("literal", body[word.len()..].to_string()));
        }
        match sign {
            "-" | "−" => parts.push(("minusSign", sign.to_string())),
            "+" => parts.push(("plusSign", "+".to_string())),
            _ => {}
        }
    } else if !prefix.is_empty() {
        // A leading currency symbol vs. a stray literal — classify a $ / letters as currency.
        // The space between a currency code and the number is its own literal.
        let symbol = prefix.trim_end_matches(is_space);
        if !symbol.is_empty() {
            parts.push(("currency", symbol.to_string()));
        }
        if symbol.len() < prefix.len() {
            parts.push(("literal", prefix[symbol.len()..].to_string()));
        }
    }
    // Non-finite body: emit a single infinity/nan part, then fall through to any trailing affix.
    if idx < bytes.len() && bytes[idx] == '\u{221e}' {
        parts.push(("infinity", "\u{221e}".to_string()));
        idx += 1;
    } else if is_nan_at(&bytes, idx) {
        parts.push(("nan", nan_sym.to_string()));
        idx += nan_chars.len();
    }
    // Integer digits (with grouping separators between digits; a no-break space that follows the
    // digits, as in pl "1 tys.", is not a group separator).
    let int_start = idx;
    while idx < bytes.len()
        && (bytes[idx].is_ascii_digit()
            || (bytes[idx] == grp && bytes.get(idx + 1).is_some_and(char::is_ascii_digit)))
    {
        idx += 1;
    }
    let int_str: String = bytes[int_start..idx].iter().collect();
    for seg in split_grouped(&int_str, grp) {
        parts.push(seg);
    }
    // Decimal + fraction.
    if idx < bytes.len() && bytes[idx] == dec {
        parts.push(("decimal", dec.to_string()));
        idx += 1;
        let frac_start = idx;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            idx += 1;
        }
        parts.push(("fraction", bytes[frac_start..idx].iter().collect()));
    }
    // Exponent group.
    if let Some(e) = exp {
        parts.push(("exponentSeparator", separator.to_string()));
        let digits = if let Some(digits) = e.strip_prefix(minus_sign(lang)) {
            parts.push(("exponentMinusSign", minus_sign(lang).to_string()));
            digits
        } else {
            e
        };
        parts.push(("exponentInteger", digits.to_string()));
    }
    // Trailing affix (percent sign, unit, compact suffix, or literal).
    let mut suffix: String = bytes[idx..].iter().collect();
    suffix.push_str(tail);
    // A percent sign is its own part, typed as a unit in compact notation as CLDR's pattern does.
    // The affix before it is labelled below like any other affix.
    let percent = matches!(suffix_type, "literal" | "compact")
        .then(|| suffix.find(['%', '٪']))
        .flatten()
        .map(|at| suffix.split_off(at));
    let percent_tag = if suffix_type == "compact" {
        "unit"
    } else {
        "percentSign"
    };

    if !suffix.is_empty() {
        if suffix_type == "unit" || suffix_type == "currency" {
            // The leading separator space(s) are a literal; the rest is the unit/currency symbol
            // (a trailing ")" from accounting notation stays a literal).
            let tag = if suffix_type == "unit" {
                "unit"
            } else {
                "currency"
            };
            let trimmed = suffix.trim_start_matches(is_space);
            let lead = &suffix[..suffix.len() - trimmed.len()];
            if !lead.is_empty() {
                parts.push(("literal", lead.to_string()));
            }
            if let Some(rest) = trimmed.strip_suffix(')') {
                if !rest.is_empty() {
                    parts.push((tag, rest.to_string()));
                }
                parts.push(("literal", ")".to_string()));
            } else if !trimmed.is_empty() {
                parts.push((tag, trimmed.to_string()));
            }
        } else if suffix_type == "compact" {
            // A leading space (regular, NBSP as in de "988 Mio.", or narrow NBSP as in en-IN
            // "10 lakh") separates the number from the compact word and is its own literal.
            let trimmed = suffix.trim_start_matches(is_space);
            let lead = &suffix[..suffix.len() - trimmed.len()];
            if !lead.is_empty() {
                parts.push(("literal", lead.to_string()));
            }
            // A space after the compact word (CLDR's "1,2 Mio. %") is a literal too.
            let word = trimmed.trim_end_matches(is_space);
            if trimmed == ")" {
                parts.push(("literal", ")".to_string()));
            } else if !word.is_empty() {
                parts.push(("compact", word.to_string()));
            }
            if word.len() < trimmed.len() {
                parts.push(("literal", trimmed[word.len()..].to_string()));
            }
        } else {
            parts.push(("literal", suffix));
        }
    }
    if let Some(percent) = percent {
        let mut chars = percent.chars();
        if let Some(sign) = chars.next() {
            parts.push((percent_tag, sign.to_string()));
        }
        if !chars.as_str().is_empty() {
            parts.push(("literal", chars.as_str().to_string()));
        }
    }
    parts
}

/// Split a grouped integer like "12,345" into integer/group parts (group char is locale-specific).
fn split_grouped(int_str: &str, grp: char) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in int_str.chars() {
        if c == grp {
            if !cur.is_empty() {
                out.push(("integer", std::mem::take(&mut cur)));
            }
            out.push(("group", grp.to_string()));
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(("integer", cur));
    }
    out
}

fn resolved_options(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    let o = instance_unwrap(i, &this)?;
    let res = i.new_object();
    let put = |i: &mut Interp, res: &Gc, k: &str, slot: &str| {
        if let Some(v) = o.borrow().builtin_slot(slot) {
            set_data(res, k, v);
        }
        let _ = i;
    };
    put(i, &res, "locale", "__nf_locale");
    put(i, &res, "numberingSystem", "__nf_nu");
    put(i, &res, "style", "__nf_style");
    put(i, &res, "currency", "__nf_currency");
    put(i, &res, "currencyDisplay", "__nf_currencydisplay");
    put(i, &res, "currencySign", "__nf_currencysign");
    put(i, &res, "unit", "__nf_unit");
    put(i, &res, "unitDisplay", "__nf_unitdisplay");
    put(i, &res, "minimumIntegerDigits", "__nf_minint");
    {
        // Spec key order: fraction digits, then significant digits. Under a *Precision rounding
        // type (e.g. the compact-notation default) BOTH pairs are present.
        let rtype = get_str(&o, "__nf_roundingtype");
        let has_sig = o.borrow().has_builtin_slot("__nf_minsig");
        if !has_sig || rtype.contains("Precision") {
            put(i, &res, "minimumFractionDigits", "__nf_minfrac");
            put(i, &res, "maximumFractionDigits", "__nf_maxfrac");
        }
        if has_sig {
            put(i, &res, "minimumSignificantDigits", "__nf_minsig");
            put(i, &res, "maximumSignificantDigits", "__nf_maxsig");
        }
    }
    // useGrouping/notation/compactDisplay/signDisplay precede the rounding options in key order.
    set_data(
        &res,
        "useGrouping",
        o.borrow()
            .builtin_slot("__nf_grouping")
            .unwrap_or(Value::str("auto")),
    );
    put(i, &res, "notation", "__nf_notation");
    // compactDisplay only appears when notation is compact.
    if matches!(o.borrow().builtin_slot("__nf_notation"), Some(Value::Str(s)) if &*s == "compact") {
        put(i, &res, "compactDisplay", "__nf_compactdisplay");
    }
    put(i, &res, "signDisplay", "__nf_signdisplay");
    put(i, &res, "roundingIncrement", "__nf_roundingincrement");
    put(i, &res, "roundingMode", "__nf_roundingmode");
    put(i, &res, "roundingPriority", "__nf_roundingpriority");
    put(i, &res, "trailingZeroDisplay", "__nf_trailingzero");
    Ok(Value::Obj(res))
}
