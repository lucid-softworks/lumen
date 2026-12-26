//! `Intl.RelativeTimeFormat`, with the CLDR patterns of each supported language.

use super::service::{
    brand_slot, get_option, install_supported_locales, instance_proto, read_locale_matcher,
};
use super::{ab, arg, canonicalize_locale_list, coerce_options, make_service};
use crate::interpreter::Interp;
use crate::value::{set_builtin, set_data, Value};

const UNITS: &[&str] = &[
    "year", "years", "quarter", "quarters", "month", "months", "week", "weeks", "day", "days",
    "hour", "hours", "minute", "minutes", "second", "seconds",
];

pub fn install(it: &mut Interp, ns: &crate::value::Gc) {
    let (ctor, proto) = make_service(it, ns, "RelativeTimeFormat", 0, construct);
    install_supported_locales(it, &ctor);
    it.def_method(&proto, "format", 2, |i, this, a| {
        format(i, &this, &arg(a, 0), &arg(a, 1), false)
    });
    it.def_method(&proto, "formatToParts", 2, |i, this, a| {
        format(i, &this, &arg(a, 0), &arg(a, 1), true)
    });
    it.def_method(&proto, "resolvedOptions", 0, resolved_options);
}

fn construct(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    if !i.constructing {
        return Err(i.make_error("TypeError", "Intl.RelativeTimeFormat requires 'new'"));
    }
    let requested = canonicalize_locale_list(i, &arg(a, 0))?;
    let options = coerce_options(i, &arg(a, 1))?;
    read_locale_matcher(i, &options)?;
    // Read order: numberingSystem, style, numeric.
    let nu_option = get_option(i, &options, "numberingSystem", &[], None)?;
    if let Some(ns) = &nu_option {
        if !ns
            .split('-')
            .all(|p| p.len() >= 3 && p.len() <= 8 && p.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            return Err(i.make_error("RangeError", format!("invalid numberingSystem: {ns}")));
        }
    }
    let style = get_option(
        i,
        &options,
        "style",
        &["long", "short", "narrow"],
        Some("long"),
    )?
    .unwrap();
    let numeric = get_option(i, &options, "numeric", &["always", "auto"], Some("always"))?.unwrap();
    let (resolved_locale, numbering) =
        super::service::resolve_locale_nu(&requested, nu_option.as_deref());

    let obj = i.new_object();
    if let Some(proto) = instance_proto(i, "Intl.RelativeTimeFormat")? {
        obj.borrow_mut().proto = Some(proto);
    }
    set_builtin(&obj, "__rtf", Value::Bool(true));
    set_builtin(&obj, "__rtf_locale", Value::from_string(resolved_locale));
    set_builtin(&obj, "__rtf_numeric", Value::from_string(numeric));
    set_builtin(&obj, "__rtf_style", Value::from_string(style));
    set_builtin(&obj, "__rtf_nu", Value::from_string(numbering));
    set_builtin(
        &obj,
        "__rtf_nu_option",
        nu_option.map_or(Value::Undefined, Value::from_string),
    );
    Ok(Value::Obj(obj))
}

/// Singular unit name from an accepted unit string (strips a trailing plural "s").
fn singular(unit: &str) -> Option<&'static str> {
    match unit {
        "year" | "years" => Some("year"),
        "quarter" | "quarters" => Some("quarter"),
        "month" | "months" => Some("month"),
        "week" | "weeks" => Some("week"),
        "day" | "days" => Some("day"),
        "hour" | "hours" => Some("hour"),
        "minute" | "minutes" => Some("minute"),
        "second" | "seconds" => Some("second"),
        _ => None,
    }
}

/// The CLDR locale whose patterns a formatter locale uses: Chinese splits by script (or by region
/// when no script is given), and European Portuguese has patterns of its own.
fn pattern_locale(locale: &str) -> &str {
    let mut subtags = locale.split('-').take_while(|p| p.len() > 1);
    let lang = subtags.next().unwrap_or("en");
    let rest: Vec<&str> = subtags.collect();
    match lang {
        "zh" if rest.contains(&"Hant")
            || (!rest.contains(&"Hans")
                && rest.iter().any(|p| matches!(*p, "TW" | "HK" | "MO"))) =>
        {
            "zh-Hant"
        }
        "pt" if rest.contains(&"PT") => "pt-PT",
        _ => lang,
    }
}

/// The CLDR plural category of a non-negative number as it is displayed (at most three fraction
/// digits). The languages listed here have patterns for categories that `plural_cardinal`, which
/// also selects from tables with only "one" and "other", does not tell apart.
fn plural_category(lang: &str, n: f64) -> &'static str {
    let digits = super::numberformat::relative_time_digits(n);
    let (int, frac) = digits.split_once('.').unwrap_or((digits.as_str(), ""));
    // The last digits are all that the rules look at in a number too large for u64.
    let i: u64 = int[int.len().saturating_sub(18)..].parse().unwrap_or(0);
    let small = int.len() <= 18;
    let f: u64 = frac.parse().unwrap_or(0);
    let whole = frac.is_empty();
    let one = |k: u64| k % 10 == 1 && k % 100 != 11;
    let few = |k: u64| matches!(k % 10, 2..=4) && !matches!(k % 100, 12..=14);
    match lang {
        "ar" => match i % 100 {
            _ if !whole => "other",
            0 if i == 0 && small => "zero",
            1 if i == 1 && small => "one",
            2 if i == 2 && small => "two",
            3..=10 => "few",
            11..=99 => "many",
            _ => "other",
        },
        "ru" if !whole => "other",
        "ru" if one(i) => "one",
        "ru" if few(i) => "few",
        "ru" => "many",
        "sr" if (whole && one(i)) || one(f) => "one",
        "sr" if (whole && few(i)) || few(f) => "few",
        "sr" => "other",
        "hi" if small && (i == 0 || (i == 1 && whole)) => "one",
        "si" if small && ((whole && i <= 1) || (i == 0 && f == 1)) => "one",
        "pt" if small && i <= 1 => "one",
        "hi" | "si" | "pt" => "other",
        _ => crate::intl::data::plural_cardinal(
            lang.split('-').next().unwrap_or("en"),
            if small {
                i
            } else {
                i + 1_000_000_000_000_000_000
            },
            !whole,
            0,
        ),
    }
}

/// The CLDR pattern for a unit and style. Rows that repeat the "other" count or a longer style are
/// left out of the table (see scripts/gen-cldr-relative.py), so look for those next.
fn relative_pattern(
    loc: &str,
    unit: &str,
    style: &str,
    kind: &str,
    count: &str,
) -> Option<&'static str> {
    let styles: &[&str] = match style {
        "narrow" => &["narrow", "short", "long"],
        "short" => &["short", "long"],
        _ => &["long"],
    };
    styles.iter().find_map(|style| {
        crate::cldr::relative_pattern(loc, unit, style, kind, count).or_else(|| {
            (!count.is_empty())
                .then(|| crate::cldr::relative_pattern(loc, unit, style, kind, "other"))
                .flatten()
        })
    })
}

fn format(
    i: &mut Interp,
    this: &Value,
    value: &Value,
    unit: &Value,
    to_parts: bool,
) -> Result<Value, Value> {
    let o = brand_slot(i, this, "__rtf")?;
    let numeric = match o.borrow().props.get("__rtf_numeric").map(|p| p.value()) {
        Some(Value::Str(s)) => s.to_string(),
        _ => "always".to_string(),
    };
    let v = ab(i.to_number(value))?;
    if !v.is_finite() {
        return Err(i.make_error("RangeError", "value must be finite"));
    }
    let unit_s = ab(i.to_string(unit))?.to_string();
    let sing = singular(&unit_s)
        .ok_or_else(|| i.make_error("RangeError", format!("invalid unit: {unit_s}")))?;

    let style = match o.borrow().props.get("__rtf_style").map(|p| p.value()) {
        Some(Value::Str(s)) => s.to_string(),
        _ => "long".to_string(),
    };
    let locale = match o.borrow().props.get("__rtf_locale").map(|p| p.value()) {
        Some(Value::Str(s)) => s.to_string(),
        _ => "en".to_string(),
    };
    let lang = locale.split('-').next().unwrap_or("en");
    let loc = pattern_locale(&locale);
    let literal = |i: &mut Interp, text: &str| {
        let ob = i.new_object();
        set_data(&ob, "type", Value::str("literal"));
        set_data(&ob, "value", Value::from_string(text.to_string()));
        Value::Obj(ob)
    };

    let past = v < 0.0 || (v == 0.0 && v.is_sign_negative());
    let n = v.abs();
    let phrase = if numeric == "auto" && v.fract() == 0.0 && n <= 9.0 {
        relative_pattern(loc, sing, &style, &(v as i64).to_string(), "")
    } else {
        None
    };
    let pattern = phrase.or_else(|| {
        let kind = if past { "past" } else { "future" };
        relative_pattern(loc, sing, &style, kind, plural_category(loc, n))
    });
    let pattern = pattern.unwrap_or("{0}");
    // A phrase, or a pattern whose words already say the number (ar "قبل شهرين").
    let Some((before, after)) = pattern.split_once("{0}") else {
        if to_parts {
            let part = literal(i, pattern);
            return Ok(i.make_array(vec![part]));
        }
        return Ok(Value::str(pattern));
    };

    // Format the number through NumberFormat so grouping and the numbering system apply. Polish uses
    // minimumGroupingDigits=2 ("min2" grouping): 1000 stays "1000", 123456 groups as "123 456".
    // The user's option, not the resolved system: a default must not look like a request.
    let nu_option = o.borrow().props.get("__rtf_nu_option").map(|p| p.value());
    let nf_opts = i.new_object();
    set_data(
        &nf_opts,
        "numberingSystem",
        nu_option.unwrap_or(Value::Undefined),
    );
    if lang == "pl" {
        set_data(&nf_opts, "useGrouping", Value::str("min2"));
    }
    let nf = new_service(i, "NumberFormat", &locale, nf_opts)?;
    let nfmt = ab(i.get_member(&nf, "format"))?;
    let num_str = match ab(i.call(nfmt, nf.clone(), &[Value::Num(n)]))? {
        Value::Str(s) => s.to_string(),
        _ => fmt_num(n),
    };
    if to_parts {
        let mut arr: Vec<Value> = Vec::new();
        if !before.is_empty() {
            arr.push(literal(i, before));
        }
        // The number expands into its NumberFormat parts, each tagged with the relative-time unit.
        let ntp = ab(i.get_member(&nf, "formatToParts"))?;
        let nparts = ab(i.call(ntp, nf, &[Value::Num(n)]))?;
        let nlen = match ab(i.get_member(&nparts, "length"))? {
            Value::Num(x) => x as usize,
            _ => 0,
        };
        for k in 0..nlen {
            let el = ab(i.get_member(&nparts, &k.to_string()))?;
            let ty = ab(i.get_member(&el, "type"))?;
            let va = ab(i.get_member(&el, "value"))?;
            let ob = i.new_object();
            set_data(&ob, "type", ty);
            set_data(&ob, "value", va);
            set_data(&ob, "unit", Value::from_string(sing.to_string()));
            arr.push(Value::Obj(ob));
        }
        if !after.is_empty() {
            arr.push(literal(i, after));
        }
        return Ok(i.make_array(arr));
    }
    Ok(Value::from_string(format!("{before}{num_str}{after}")))
}

/// Construct `new Intl.<service>(locale, options)`.
fn new_service(
    i: &mut Interp,
    service: &str,
    locale: &str,
    opts: crate::value::Gc,
) -> Result<Value, Value> {
    let intl = ab(i.get_member(&Value::Obj(i.global.clone()), "Intl"))?;
    let ctor = ab(i.get_member(&intl, service))?;
    ab(i.construct(
        ctor,
        &[Value::from_string(locale.to_string()), Value::Obj(opts)],
    ))
}

/// Format a non-negative number the way our minimal number formatter would (integer or decimal).
pub(crate) fn fmt_num(n: f64) -> String {
    if n.fract() == 0.0 {
        format!("{}", n as i64)
    } else {
        let s = format!("{n}");
        s
    }
}

fn resolved_options(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    let o = brand_slot(i, &this, "__rtf")?;
    let get = |k: &str| {
        o.borrow()
            .props
            .get(k)
            .map(|p| p.value())
            .unwrap_or(Value::Undefined)
    };
    let res = i.new_object();
    set_data(&res, "locale", get("__rtf_locale"));
    set_data(&res, "style", get("__rtf_style"));
    set_data(&res, "numeric", get("__rtf_numeric"));
    set_data(&res, "numberingSystem", get("__rtf_nu"));
    Ok(Value::Obj(res))
}

// Keep UNITS referenced (used by the validity table above conceptually).
#[allow(dead_code)]
fn _units() -> &'static [&'static str] {
    UNITS
}
