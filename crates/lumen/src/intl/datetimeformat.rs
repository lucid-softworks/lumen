//! Locale negotiation, date/time field selection and rendering for Intl.DateTimeFormat.

use super::service::{
    brand_slot, formatting_language, get_option, install_matching_locales, instance_proto,
    read_locale_matcher, resolve_matching,
};
use super::{ab, arg, canonicalize_locale_list, coerce_options, make_service};
use crate::interpreter::Interp;
use crate::value::{Gc, Value, set_builtin, set_data};
use std::rc::Rc;

#[path = "datetimeformat/localized.rs"]
mod localized;

fn datetime_language(lang: &str) -> bool {
    formatting_language(lang) || localized::is_date_language(lang)
}

/// Days since the Unix epoch for a proleptic-Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// The epoch-milliseconds a Temporal value formats at (ISO calendar, UTC).
fn temporal_to_ms(t: &crate::temporal::Temporal) -> f64 {
    use crate::temporal::Temporal as T;
    let date_ms = |d: &crate::temporal::IsoDate| {
        days_from_civil(d.year, d.month as i64, d.day as i64) as f64 * 86_400_000.0
    };
    let time_ms = |t: &crate::temporal::IsoTime| {
        (t.hour as f64) * 3_600_000.0
            + (t.minute as f64) * 60_000.0
            + (t.second as f64) * 1000.0
            + (t.ms as f64)
    };
    match t {
        T::Date(d) | T::YearMonth(d) | T::MonthDay(d) => date_ms(d),
        T::DateTime(d, tm) => date_ms(d) + time_ms(tm),
        T::Time(tm) => time_ms(tm),
        T::Instant(ns) => (*ns / 1_000_000) as f64,
        // A ZonedDateTime formats at its *local* wall-clock time (epoch + offset), since our
        // DateTimeFormat renders components in UTC.
        T::Zoned {
            epoch_ns,
            offset_ns,
            ..
        } => ((*epoch_ns + *offset_ns as i128) / 1_000_000) as f64,
        T::Duration(_) => 0.0,
    }
}

pub fn install(it: &mut Interp, ns: &Gc) {
    let (ctor, proto) = make_service(it, ns, "DateTimeFormat", 0, construct);
    install_matching_locales(it, &ctor, datetime_language);
    it.def_method(&proto, "formatToParts", 1, |i, this, a| {
        let o = brand_slot(i, &this, "__dtf")?;
        let (ms, kind) = dtf_ms_kind(i, &o, &arg(a, 0))?;
        let nu = dtf_nu(&o);
        let parts = build_parts(&o, ms, kind);
        let arr: Vec<Value> = parts
            .into_iter()
            .map(|(t, v)| {
                let ob = i.new_object();
                set_data(&ob, "type", Value::str(t));
                // Localize digits to the numbering system (name/literal parts have no ASCII digits).
                set_data(
                    &ob,
                    "value",
                    Value::from_string(crate::intl::numberformat::xlate_digits(&v, &nu)),
                );
                Value::Obj(ob)
            })
            .collect();
        Ok(i.make_array(arr))
    });
    it.def_method(&proto, "resolvedOptions", 0, resolved_options);
    it.def_method(&proto, "formatRange", 2, |i, this, a| {
        let o = brand_slot(i, &this, "__dtf")?;
        let (s, e, kind) = range_dates(i, &o, &arg(a, 0), &arg(a, 1))?;
        let (pa, pb) = range_endpoint_parts(&o, s, e, kind);
        let join = |ps: &[(&'static str, String)]| -> String {
            ps.iter().map(|(_, v)| v.as_str()).collect()
        };
        let locale = o.borrow().props.get("__dtf_locale").map(|p| p.value());
        let localized =
            matches!(locale, Some(Value::Str(tag)) if localized::lookup(&tag).is_some());
        // "Practically equal" (the two endpoints render identically) collapses to a single date,
        // laid out as format() lays it out.
        if join(&pa) == join(&pb) {
            let out = if localized {
                do_format_ms(&o, s, kind)
            } else {
                join(&build_parts(&o, s, kind))
            };
            return Ok(Value::from_string(out));
        }
        let (p, sfx) = range_split(&pa, &pb).unwrap_or((0, 0));
        let out = format!(
            "{}{}\u{2009}\u{2013}\u{2009}{}{}",
            join(&pa[..p]),
            join(&pa[p..pa.len() - sfx]),
            join(&pb[p..pb.len() - sfx]),
            join(&pa[pa.len() - sfx..]),
        );
        let out = if localized {
            crate::intl::numberformat::xlate_digits(&out, &dtf_nu(&o))
        } else {
            out
        };
        Ok(Value::from_string(out))
    });
    it.def_method(&proto, "formatRangeToParts", 2, |i, this, a| {
        let o = brand_slot(i, &this, "__dtf")?;
        let (s, e, kind) = range_dates(i, &o, &arg(a, 0), &arg(a, 1))?;
        let nu = dtf_nu(&o);
        let equal = do_format_ms(&o, s, kind) == do_format_ms(&o, e, kind);
        let mut arr: Vec<Value> = Vec::new();
        let emit = |i: &mut Interp, arr: &mut Vec<Value>, ty: &str, val: &str, src: &str| {
            let ob = i.new_object();
            set_data(&ob, "type", Value::str(ty));
            set_data(
                &ob,
                "value",
                Value::from_string(crate::intl::numberformat::xlate_digits(val, &nu)),
            );
            set_data(&ob, "source", Value::str(src));
            arr.push(Value::Obj(ob));
        };
        // Equal endpoints: one date, every part "shared". Otherwise fields coarser than the
        // largest differing field collapse into shared prefix/suffix sections around the two
        // ranges' own parts.
        if equal {
            for (ty, val) in build_parts(&o, s, kind) {
                emit(i, &mut arr, ty, &val, "shared");
            }
        } else {
            let (pa, pb) = range_endpoint_parts(&o, s, e, kind);
            let (p, sfx) = range_split(&pa, &pb).unwrap_or((0, 0));
            for (ty, val) in &pa[..p] {
                emit(i, &mut arr, ty, val, "shared");
            }
            for (ty, val) in &pa[p..pa.len() - sfx] {
                emit(i, &mut arr, ty, val, "startRange");
            }
            emit(i, &mut arr, "literal", "\u{2009}\u{2013}\u{2009}", "shared");
            for (ty, val) in &pb[p..pb.len() - sfx] {
                emit(i, &mut arr, ty, val, "endRange");
            }
            for (ty, val) in &pa[pa.len() - sfx..] {
                emit(i, &mut arr, ty, val, "shared");
            }
        }
        Ok(i.make_array(arr))
    });
    install_format_getter(it, &proto);
}

/// Resolve both range endpoints (numbers or Temporal objects) to epoch-ms + kind. The two endpoints
/// must be the same kind; NaN or start > end throws.
fn range_dates(i: &mut Interp, o: &Gc, a: &Value, b: &Value) -> Result<(f64, f64, u8), Value> {
    if matches!(a, Value::Undefined) || matches!(b, Value::Undefined) {
        return Err(i.make_error("TypeError", "formatRange requires two dates"));
    }
    // ToDateTimeFormattable each endpoint IN ORDER: a Temporal value keeps its type, a non-Temporal
    // is ToNumber-coerced now (its valueOf side-effects must run before the kind-mismatch check).
    let ta = range_type_tag(i, a);
    let na = if ta == 0 {
        Some(ab(i.to_number(a))?)
    } else {
        None
    };
    let tb = range_type_tag(i, b);
    let nb = if tb == 0 {
        Some(ab(i.to_number(b))?)
    } else {
        None
    };
    // Two Temporal endpoints must share a calendar (RangeError otherwise).
    let cal_of = |i: &Interp, v: &Value| -> Option<String> {
        let ptr = Rc::as_ptr(v.as_obj()?) as usize;
        if i.temporal.contains_key(&ptr) {
            Some(
                i.temporal_cal
                    .get(&ptr)
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "iso8601".to_string()),
            )
        } else {
            None
        }
    };
    if let (Some(ca), Some(cb)) = (cal_of(i, a), cal_of(i, b)) {
        if ca != cb {
            return Err(i.make_error(
                "RangeError",
                "formatRange endpoints have different calendars",
            ));
        }
    }
    // The two endpoints must be the same type (checked AFTER coercion, before TimeClip).
    if ta != tb {
        return Err(i.make_error("TypeError", "formatRange endpoints must be the same type"));
    }
    // TimeClip a coerced number; a Temporal reads its own fields (no re-coercion).
    let resolve = |i: &mut Interp, v: &Value, n: Option<f64>| -> Result<(f64, u8), Value> {
        match n {
            Some(x) => {
                if !x.is_finite() || x.abs() > 8.64e15 {
                    return Err(i.make_error("RangeError", "Invalid time value"));
                }
                Ok((x.trunc() + 0.0, 0))
            }
            None => dtf_ms_kind(i, o, v),
        }
    };
    let (s, _) = resolve(i, a, na)?;
    let (e, ks) = resolve(i, b, nb)?;
    Ok((s, e, ks))
}

/// Map a temporal era CODE to its CLDR era index for name lookup (single-era calendars are "0";
/// two-era calendars split by sign; japanese eras have no simple index so fall back to the code).
fn era_cldr_index(cal: &str, code: &str) -> &'static str {
    match code {
        "ce" | "ad" => "1",
        "bce" | "bc" => "0",
        "ah" => "0",
        "bh" => "1",
        "roc" | "minguo" => "1",
        "broc" => "0",
        "am" if cal == "coptic" || cal == "ethiopic" => "1",
        _ => "0",
    }
}

/// A type discriminant for formatRange: 0 = non-Temporal (number/Date), else the Temporal variant.
fn range_type_tag(i: &Interp, v: &Value) -> u8 {
    use crate::temporal::Temporal as T;
    if let Some(o) = v.as_obj() {
        if let Some(t) = i.temporal.get(&(Rc::as_ptr(o) as usize)) {
            return match t {
                T::Date(_) => 1,
                T::Time(_) => 2,
                T::DateTime(..) => 3,
                T::YearMonth(_) => 4,
                T::MonthDay(_) => 5,
                T::Instant(_) => 6,
                T::Zoned { .. } => 7,
                T::Duration(_) => 8,
            };
        }
    }
    0
}

fn install_format_getter(it: &mut Interp, proto: &Gc) {
    let g = it.make_native("get format", 0, |i, this, _| {
        let o = crate::intl::brand_slot_legacy(i, &this, "__dtf", "Intl.DateTimeFormat")?;
        if let Some(f) = o.borrow().props.get("__dtf_bound").map(|p| p.value()) {
            return Ok(f);
        }
        let f = i.make_native("", 1, |i, that, a| {
            Ok(Value::from_string(do_format(i, &that, &arg(a, 0))?))
        });
        let bound = crate::intl::numberformat::bind_this(i, Value::Obj(f), Value::Obj(o.clone()));
        set_builtin(&o, "__dtf_bound", bound.clone());
        Ok(bound)
    });
    proto.borrow_mut().props.insert(
        "format",
        crate::value::Property::accessor_prop(Some(Value::Obj(g)), None, false, true),
    );
}

/// A Unicode key type identifier: one or more "-"-joined 3..8 alnum subtags.
fn valid_type_id(s: &str) -> bool {
    !s.is_empty()
        && s.split('-')
            .all(|p| p.len() >= 3 && p.len() <= 8 && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn construct(i: &mut Interp, t: Value, a: &[Value]) -> Result<Value, Value> {
    // Legacy service: callable without `new` (returns a fresh instance either way).
    let requested = canonicalize_locale_list(i, &arg(a, 0))?;
    let options = coerce_options(i, &arg(a, 1))?;
    read_locale_matcher(i, &options)?;

    // Spec option read order: calendar, numberingSystem, hour12, hourCycle, timeZone, then the
    // component options, then formatMatcher, dateStyle, timeStyle.
    let calendar = get_option(i, &options, "calendar", &[], None)?.map(|c| {
        // A deprecated calendar id canonicalizes (e.g. ethiopic-amete-alem -> ethioaa).
        let lc = c.to_lowercase();
        crate::intl::tags::canonical_ca(&lc).unwrap_or(lc)
    });
    if let Some(c) = &calendar {
        if !valid_type_id(c) {
            return Err(i.make_error("RangeError", format!("invalid calendar: {c}")));
        }
    }
    // "islamic"/"islamic-rgsa" are not directly available; fall back to a concrete Islamic calendar.
    // Deprecated islamic ids fall back to islamic-civil; any calendar not in AvailableCalendars
    // (a not-yet-supported one like "bangla") falls back to gregory.
    const AVAILABLE_CALENDARS: [&str; 17] = [
        "buddhist",
        "chinese",
        "coptic",
        "dangi",
        "ethioaa",
        "ethiopic",
        "gregory",
        "hebrew",
        "indian",
        "islamic-civil",
        "islamic-tbla",
        "islamic-umalqura",
        "iso8601",
        "japanese",
        "persian",
        "roc",
        "islamicc",
    ];
    // Resolve a calendar VALUE: islamic/islamic-rgsa → islamic-civil, an available id is kept, any
    // other (unsupported) value is None so it is ignored (the -u-ca extension, then gregory, apply).
    let resolve_cal = |c: &str| -> Option<String> {
        if c == "islamic" || c == "islamic-rgsa" {
            Some("islamic-civil".to_string())
        } else if AVAILABLE_CALENDARS.contains(&c) {
            Some(c.to_string())
        } else {
            None
        }
    };
    let calendar = calendar.and_then(|c| resolve_cal(&c));
    let numbering = get_option(i, &options, "numberingSystem", &[], None)?;
    if let Some(ns) = &numbering {
        if !valid_type_id(ns) {
            return Err(i.make_error("RangeError", format!("invalid numberingSystem: {ns}")));
        }
    }
    let hour12 = {
        let v = ab(i.get_member(&options, "hour12"))?;
        if matches!(v, Value::Undefined) {
            None
        } else {
            Some(i.to_boolean(&v))
        }
    };
    let hour_cycle = get_option(
        i,
        &options,
        "hourCycle",
        &["h11", "h12", "h23", "h24"],
        None,
    )?;
    let time_zone = {
        let v = ab(i.get_member(&options, "timeZone"))?;
        if matches!(v, Value::Undefined) {
            "UTC".to_string()
        } else {
            let raw = ab(i.to_string(&v))?.to_string();
            match canonicalize_time_zone(&raw) {
                Some(tz) => tz,
                None => return Err(i.make_error("RangeError", format!("invalid time zone: {raw}"))),
            }
        }
    };

    let weekday = get_option(i, &options, "weekday", &["narrow", "short", "long"], None)?;
    let era = get_option(i, &options, "era", &["narrow", "short", "long"], None)?;
    let year = get_option(i, &options, "year", &["2-digit", "numeric"], None)?;
    let month = get_option(
        i,
        &options,
        "month",
        &["2-digit", "numeric", "narrow", "short", "long"],
        None,
    )?;
    let day = get_option(i, &options, "day", &["2-digit", "numeric"], None)?;
    let day_period = get_option(i, &options, "dayPeriod", &["narrow", "short", "long"], None)?;
    let hour = get_option(i, &options, "hour", &["2-digit", "numeric"], None)?;
    let minute = get_option(i, &options, "minute", &["2-digit", "numeric"], None)?;
    let second = get_option(i, &options, "second", &["2-digit", "numeric"], None)?;
    let frac_sec = {
        let v = ab(i.get_member(&options, "fractionalSecondDigits"))?;
        if matches!(v, Value::Undefined) {
            None
        } else {
            // GetNumberOption(1, 3): reject NaN/out-of-range, otherwise floor into [1,3].
            let n = ab(i.to_number(&v))?;
            if n.is_nan() || !(1.0..=3.0).contains(&n) {
                return Err(i.make_error("RangeError", "fractionalSecondDigits out of range"));
            }
            Some(n.floor() as u32)
        }
    };
    let tz_name = get_option(
        i,
        &options,
        "timeZoneName",
        &[
            "short",
            "long",
            "shortOffset",
            "longOffset",
            "shortGeneric",
            "longGeneric",
        ],
        None,
    )?;
    let _format_matcher = get_option(
        i,
        &options,
        "formatMatcher",
        &["basic", "best fit"],
        Some("best fit"),
    )?;
    let date_style = get_option(
        i,
        &options,
        "dateStyle",
        &["full", "long", "medium", "short"],
        None,
    )?;
    let time_style = get_option(
        i,
        &options,
        "timeStyle",
        &["full", "long", "medium", "short"],
        None,
    )?;

    // A dateStyle/timeStyle may not be combined with explicit component options.
    let has_components = weekday.is_some()
        || era.is_some()
        || year.is_some()
        || month.is_some()
        || day.is_some()
        || day_period.is_some()
        || hour.is_some()
        || minute.is_some()
        || second.is_some()
        || frac_sec.is_some()
        || tz_name.is_some();
    if (date_style.is_some() || time_style.is_some()) && has_components {
        return Err(i.make_error(
            "TypeError",
            "dateStyle/timeStyle cannot be combined with explicit date-time components",
        ));
    }

    // era and timeZoneName do not count toward ToDateTimeOptions' needDefaults check (only the date
    // and time components do), so a formatter with only `era` still gets the default date components.
    let has_explicit = weekday.is_some()
        || year.is_some()
        || month.is_some()
        || day.is_some()
        || hour.is_some()
        || minute.is_some()
        || second.is_some()
        || day_period.is_some()
        || frac_sec.is_some();
    let resolved = resolve_matching(&requested, &["ca", "nu", "hc"], datetime_language);
    // The `-u-hc-` locale-extension hour cycle (the `hourCycle` option, read later, overrides it).
    let hc_ext = resolved
        .keywords
        .iter()
        .find(|(k, _)| k == "hc")
        .map(|(_, v)| v.clone());
    // ResolveLocale for the `nu` key gives both the numbering system and the resolved locale string
    // (reflecting a surviving `-u-nu-` extension).
    let (resolved_locale, nu_final) =
        super::service::resolve_matching_nu(&requested, numbering.as_deref(), datetime_language);

    let obj = i.new_object();
    if let Some(proto) = instance_proto(i, "Intl.DateTimeFormat")? {
        obj.borrow_mut().proto = Some(proto);
    }
    set_builtin(&obj, "__dtf", Value::Bool(true));
    let locale_lang = resolved_locale.split('-').next().unwrap_or("").to_string();
    let locale_time = localized::lookup(&resolved_locale).and_then(|data| data.time.as_ref());
    // ResolveLocale for the `ca` key: the locale's -u-ca- extension value (if supported) is used and
    // reflected in the resolved locale, unless a supported calendar option overrides it with a
    // different value (then the reflection is dropped).
    let ca_ext = resolved
        .keywords
        .iter()
        .find(|(k, _)| k == "ca")
        .and_then(|(_, v)| {
            let lc = v.to_lowercase();
            resolve_cal(&crate::intl::tags::canonical_ca(&lc).unwrap_or(lc))
        });
    let mut ca_addition = ca_ext.clone();
    if let Some(opt) = &calendar {
        if ca_ext.as_ref() != Some(opt) {
            ca_addition = None;
        }
    }
    let eff_cal = calendar
        .clone()
        .or(ca_ext)
        .unwrap_or_else(|| "gregory".to_string());
    // ResolveLocale for the `hc` key: reflect a valid -u-hc- unless the hourCycle/hour12 options
    // override it with a different value.
    let hc_valid = hc_ext
        .clone()
        .filter(|v| matches!(v.as_str(), "h11" | "h12" | "h23" | "h24"));
    let hc_addition = match (&hc_valid, &hour_cycle, hour12) {
        (Some(e), Some(opt), _) if opt != e => None,
        (Some(_), _, Some(_)) => None,
        (Some(e), _, _) => Some(e.clone()),
        _ => None,
    };
    // Rebuild the -u- extension from the surviving ca/hc/nu additions (keys sorted alphabetically).
    let base = resolved_locale
        .split("-u-")
        .next()
        .unwrap_or(&resolved_locale)
        .to_string();
    let nu_add = resolved_locale
        .strip_prefix(&format!("{base}-u-nu-"))
        .map(|s| s.to_string());
    let mut ext = String::new();
    if let Some(ca) = &ca_addition {
        ext.push_str(&format!("-ca-{ca}"));
    }
    if let Some(hc) = &hc_addition {
        ext.push_str(&format!("-hc-{hc}"));
    }
    if let Some(nu) = &nu_add {
        ext.push_str(&format!("-nu-{nu}"));
    }
    let resolved_locale = if ext.is_empty() {
        base
    } else {
        format!("{base}-u{ext}")
    };
    set_builtin(&obj, "__dtf_locale", Value::from_string(resolved_locale));
    set_builtin(&obj, "__dtf_ca", Value::from_string(eff_cal.clone()));
    set_builtin(&obj, "__dtf_nu", Value::from_string(nu_final));
    set_builtin(&obj, "__dtf_tz", Value::from_string(time_zone));
    let put = |obj: &Gc, k: &str, v: &Option<String>| {
        if let Some(v) = v {
            set_builtin(obj, k, Value::from_string(v.clone()));
        }
    };
    put(&obj, "__dtf_weekday", &weekday);
    put(&obj, "__dtf_era", &era);
    put(&obj, "__dtf_year", &year);
    put(&obj, "__dtf_month", &month);
    put(&obj, "__dtf_day", &day);
    put(&obj, "__dtf_dayperiod", &day_period);
    put(&obj, "__dtf_hour", &hour);
    put(&obj, "__dtf_minute", &minute);
    put(&obj, "__dtf_second", &second);
    if let Some(f) = frac_sec {
        set_builtin(&obj, "__dtf_fracsec", Value::Num(f as f64));
    }
    put(&obj, "__dtf_tzname", &tz_name);
    put(&obj, "__dtf_datestyle", &date_style);
    put(&obj, "__dtf_timestyle", &time_style);
    // dateStyle / timeStyle expand to a preset component set (en; used by build_parts).
    if let Some(ds) = &date_style {
        let (wd, mo, dy, yr): (Option<&str>, &str, &str, &str) = match ds.as_str() {
            "full" => (Some("long"), "long", "numeric", "numeric"),
            "long" => (None, "long", "numeric", "numeric"),
            "medium" => (None, "short", "numeric", "numeric"),
            _ => (None, "numeric", "numeric", "2-digit"), // short
        };
        if let Some(w) = wd {
            set_builtin(&obj, "__dtfx_weekday", Value::str(w));
        }
        if eff_cal == "japanese" && matches!(ds.as_str(), "full" | "long" | "medium") {
            set_builtin(&obj, "__dtfx_era", Value::str("long"));
        }
        set_builtin(&obj, "__dtfx_month", Value::str(mo));
        set_builtin(&obj, "__dtfx_day", Value::str(dy));
        set_builtin(&obj, "__dtfx_year", Value::str(yr));
    }
    if let Some(ts) = &time_style {
        set_builtin(&obj, "__dtfx_hour", Value::str("numeric"));
        set_builtin(&obj, "__dtfx_minute", Value::str("2-digit"));
        if matches!(ts.as_str(), "medium" | "long" | "full") {
            set_builtin(&obj, "__dtfx_second", Value::str("2-digit"));
        }
        // full/long time styles include the time-zone name (long / short respectively).
        match ts.as_str() {
            "full" => set_builtin(&obj, "__dtfx_tzname", Value::str("long")),
            "long" => set_builtin(&obj, "__dtfx_tzname", Value::str("short")),
            _ => {}
        }
    }
    // The hour cycle is always resolved (a Temporal PlainTime/Instant/PlainDateTime toLocaleString
    // shows a defaulted hour that must honor hour12/hourCycle), but only *reported* in
    // resolvedOptions when the formatter's own pattern shows an hour (explicit hour or a timeStyle).
    let shows_hour = hour.is_some() || time_style.is_some();
    {
        // hour12 overrides hourCycle: true → the locale's 12-hour cycle (h11 for ja, else h12);
        // false → h23. Absent both, fall back to the requested hourCycle or h23.
        let lang = locale_lang.as_str();
        let hc = if let Some(h12) = hour12 {
            if h12 {
                if lang == "ja" { "h11" } else { "h12" }.to_string()
            } else {
                "h23".to_string()
            }
        } else {
            // The `hourCycle` option wins, then the locale's `-u-hc-` extension, then the locale
            // default (en is 12-hour; most others are h23).
            hour_cycle
                .clone()
                .or_else(|| hc_ext.clone())
                .unwrap_or_else(|| {
                    if lang == "en" || locale_time.is_some_and(localized::TimeData::uses_hour12) {
                        "h12"
                    } else {
                        "h23"
                    }
                    .to_string()
                })
        };
        let h12 = matches!(hc.as_str(), "h11" | "h12");
        set_builtin(&obj, "__dtf_hourcycle", Value::from_string(hc));
        set_builtin(&obj, "__dtf_hour12", Value::Bool(h12));
        set_builtin(&obj, "__dtf_hourshown", Value::Bool(shows_hour));
    }
    // Default components when nothing was requested: year/month/day numeric. Flagged so a Temporal
    // receiver's compatibility check ignores them (only *explicit* options can conflict).
    if !has_explicit && date_style.is_none() && time_style.is_none() {
        set_builtin(&obj, "__dtf_year", Value::str("numeric"));
        set_builtin(&obj, "__dtf_month", Value::str("numeric"));
        set_builtin(&obj, "__dtf_day", Value::str("numeric"));
        set_builtin(&obj, "__dtf_defaults", Value::Bool(true));
    }
    // Legacy "ChainDateTimeFormat": called without `new` on an object inheriting from
    // %DateTimeFormat.prototype%, the fresh instance is stored ON that object under the realm's
    // [[FallbackSymbol]] and the object itself is returned.
    if !i.constructing {
        if let Some(chained) = crate::intl::legacy_chain(i, &t, "Intl.DateTimeFormat", &obj) {
            return Ok(chained);
        }
    }
    Ok(Value::Obj(obj))
}

/// Break epoch-ms into UTC (Y, M, D, h, m, s, weekday).
fn ymd(ms: f64) -> (i64, u32, u32, u32, u32, u32, u32) {
    let ms_i = ms.floor() as i64;
    let mut days = ms_i.div_euclid(86_400_000);
    let mut rem = ms_i.rem_euclid(86_400_000);
    let h = (rem / 3_600_000) as u32;
    rem %= 3_600_000;
    let mi = (rem / 60_000) as u32;
    rem %= 60_000;
    let sec = (rem / 1000) as u32;
    let weekday = ((days % 7 + 4) % 7 + 7) as u32 % 7; // 0=Sun; 1970-01-01 was Thursday(4)
    // civil from days
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = if m <= 2 { y + 1 } else { y };
    let _ = &mut days;
    (year, m, d, h, mi, sec, weekday)
}

const WD_LONG: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const WD_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// Resolve the format argument to epoch-milliseconds. A Temporal receiver uses its ISO fields and
/// must be compatible with the formatter's requested components (else TypeError/RangeError).
/// Resolve to (epoch-ms, Temporal-kind); kind gates the components a Temporal receiver may show
/// (1=Date, 2=Time, 3=DateTime, 4=YearMonth, 5=MonthDay, 0=any/number/instant/zoned).
fn dtf_ms_kind(i: &mut Interp, o: &Gc, date: &Value) -> Result<(f64, u8), Value> {
    use crate::temporal::Temporal as T;
    if matches!(date, Value::Undefined) {
        return Ok((0.0, 0));
    }
    if let Some(dobj) = date.as_obj() {
        let ptr = Rc::as_ptr(dobj) as usize;
        if let Some(t) = i.temporal.get(&ptr).cloned() {
            // format()/formatRange() do not accept Temporal.ZonedDateTime directly (the caller can't
            // know which time zone to use); Temporal.ZonedDateTime.prototype.toLocaleString handles it.
            if matches!(t, T::Zoned { .. }) {
                return Err(i.make_error(
                    "TypeError",
                    "Intl.DateTimeFormat does not support Temporal.ZonedDateTime; use zonedDateTime.toLocaleString()",
                ));
            }
            temporal_compat_check(i, o, &t)?;
            // Calendar mismatch: a non-ISO Temporal calendar must equal the formatter's calendar.
            let tcal = i
                .temporal_cal
                .get(&ptr)
                .map(|c| c.to_string())
                .unwrap_or_else(|| "iso8601".to_string());
            let dcal = match o.borrow().props.get("__dtf_ca").map(|p| p.value()) {
                Some(Value::Str(s)) => s.to_string(),
                _ => "iso8601".to_string(),
            };
            let kind = match t {
                T::Date(_) => 1,
                T::Time(_) => 2,
                T::DateTime(..) => 3,
                T::YearMonth(_) => 4,
                T::MonthDay(_) => 5,
                T::Instant(_) => 6, // absolute (tz-shifted like kind 0) but defaults to date+time
                _ => 0,
            };
            // YearMonth/MonthDay require an EXACT calendar match (no ISO exception, since a bare
            // month-day/year-month is calendar-specific); other types accept an ISO instance.
            let exact = matches!(kind, 4 | 5);
            if tcal != dcal && (exact || tcal != "iso8601") {
                return Err(
                    i.make_error("RangeError", format!("calendar mismatch: {tcal} vs {dcal}"))
                );
            }
            return Ok((temporal_to_ms(&t), kind));
        }
    }
    let n = ab(i.to_number(date))?;
    // TimeClip: the representable range is ±8.64e15 ms; anything outside (or non-finite) is invalid.
    if !n.is_finite() || n.abs() > 8.64e15 {
        return Err(i.make_error("RangeError", "Invalid time value"));
    }
    // TimeClip truncates toward zero (so -0.9 -> +0, not floor's -1).
    Ok((n.trunc() + 0.0, 0))
}

/// A Temporal receiver must overlap the formatter's requested fields, else TypeError. The requested
/// set includes both explicit component options and any dateStyle/timeStyle expansion, so e.g. a
/// lone `timeStyle` (time fields only) has no overlap with a `PlainDate` and throws, while a
/// `dateStyle`+`timeStyle` formatter overlaps every receiver.
fn temporal_compat_check(
    i: &mut Interp,
    o: &Gc,
    t: &crate::temporal::Temporal,
) -> Result<(), Value> {
    use crate::temporal::Temporal as T;
    // Field set of the receiver (era is auxiliary to year and never stands alone, so it is omitted).
    let recv: &[&str] = match t {
        T::Date(_) => &["weekday", "year", "month", "day"],
        T::YearMonth(_) => &["year", "month"],
        T::MonthDay(_) => &["month", "day"],
        T::Time(_) => &["hour", "minute", "second", "fracsec", "dayperiod"],
        _ => return Ok(()), // DateTime / Instant / Zoned overlap everything
    };
    // A fully-defaulted formatter adapts its fields to the receiver, so it always overlaps.
    if o.borrow().props.contains("__dtf_defaults") {
        return Ok(());
    }
    // A field is requested if set explicitly (`__dtf_`) or via a dateStyle/timeStyle (`__dtfx_`).
    let present = |field: &str| {
        let b = o.borrow();
        b.props.contains(&format!("__dtf_{field}")) || b.props.contains(&format!("__dtfx_{field}"))
    };
    const ALL: &[&str] = &[
        "weekday",
        "year",
        "month",
        "day",
        "hour",
        "minute",
        "second",
        "fracsec",
        "dayperiod",
    ];
    let requested: Vec<&str> = ALL.iter().copied().filter(|f| present(f)).collect();
    if !requested.is_empty() && !requested.iter().any(|f| recv.contains(f)) {
        return Err(i.make_error(
            "TypeError",
            "no overlap between the formatter and the Temporal value",
        ));
    }
    Ok(())
}

fn do_format(i: &mut Interp, this: &Value, date: &Value) -> Result<String, Value> {
    let o = brand_slot(i, this, "__dtf")?;
    let (ms, kind) = dtf_ms_kind(i, &o, date)?;
    Ok(do_format_ms(&o, ms, kind))
}

/// The formatter's numbering system id (`latn` unless set).
fn dtf_nu(o: &Gc) -> String {
    match o.borrow().props.get("__dtf_nu").map(|p| p.value()) {
        Some(Value::Str(s)) => s.to_string(),
        _ => "latn".to_string(),
    }
}
/// Format an already-resolved epoch-ms + Temporal kind to the joined string.
fn do_format_ms(o: &Gc, ms: f64, kind: u8) -> String {
    let s: String = build_parts(o, ms, kind)
        .into_iter()
        .map(|(_, v)| v)
        .collect();
    // ICU uses the original narrow no-break space in parts. Its single
    // formatted string uses an ordinary space for these patterns.
    let locale = o.borrow().props.get("__dtf_locale").map(|p| p.value());
    let s = match locale {
        Some(Value::Str(tag)) if localized::lookup(&tag).is_some() && s.contains('\u{202f}') => {
            s.replace('\u{202f}', " ")
        }
        _ => s,
    };
    crate::intl::numberformat::xlate_digits(&s, &dtf_nu(o))
}

/// CLDR 48 patterns for the locales with Gregorian month names. Columns: short, medium, long and full
/// dateStyle, then the numeric year-month-day, month-day and year-month skeletons. `d`, `M`, `y` and
/// `E` are fields and `'…'` is literal text. A region key (`en-GB`) overrides its language. An empty
/// entry leaves that style to the older layout (German long and full dates are still empty).
#[rustfmt::skip]
const DATE_PATTERNS: &[(&str, [&str; 7])] = &[
    ("en", ["M/d/yy", "MMM d, y", "MMMM d, y", "EEEE, MMMM d, y", "M/d/y", "M/d", "M/y"]),
    ("en-GB", ["dd/MM/y", "d MMM y", "d MMMM y", "EEEE, d MMMM y", "dd/MM/y", "dd/MM", "MM/y"]),
    ("en-AU", ["d/M/yy", "d MMM y", "d MMMM y", "EEEE, d MMMM y", "dd/MM/y", "d/M", "MM/y"]),
    ("en-IN", ["dd/MM/yy", "d MMM y", "d MMMM y", "EEEE, d MMMM y", "d/M/y", "dd/MM", "MM/y"]),
    ("en-CA", ["y-MM-dd", "MMM d, y", "MMMM d, y", "EEEE, MMMM d, y", "y-MM-dd", "MM-dd", "y-MM"]),
    ("fr", ["dd/MM/y", "d MMM y", "d MMMM y", "EEEE d MMMM y", "dd/MM/y", "dd/MM", "MM/y"]),
    ("fr-BE", ["d/MM/yy", "", "", "", "", "", ""]),
    ("fr-CA", ["y-MM-dd", "d MMM y", "d MMMM y", "EEEE d MMMM y", "y-MM-dd", "MM-dd", "y-MM"]),
    ("de", ["dd.MM.yy", "dd.MM.y", "", "", "d.M.y", "d.M.", "M/y"]),
    ("es", ["d/M/yy", "d MMM y", "d 'de' MMMM 'de' y", "EEEE, d 'de' MMMM 'de' y", "d/M/y", "d/M", "M/y"]),
    ("es-MX", ["dd/MM/yy", "d MMM y", "d 'de' MMMM 'de' y", "EEEE, d 'de' MMMM 'de' y", "d/M/y", "d/M", "M/y"]),
    ("it", ["dd/MM/yy", "d MMM y", "d MMMM y", "EEEE d MMMM y", "dd/MM/y", "dd/MM", "MM/y"]),
    ("pt", ["dd/MM/y", "d 'de' MMM 'de' y", "d 'de' MMMM 'de' y", "EEEE, d 'de' MMMM 'de' y", "dd/MM/y", "dd/MM", "MM/y"]),
    ("pt-PT", ["dd/MM/yy", "dd/MM/y", "d 'de' MMMM 'de' y", "EEEE, d 'de' MMMM 'de' y", "dd/MM/y", "dd/MM", "MM/y"]),
    ("nl", ["dd-MM-y", "d MMM y", "d MMMM y", "EEEE d MMMM y", "d-M-y", "d-M", "M-y"]),
    ("ru", ["dd.MM.y", "d MMM y 'г.'", "d MMMM y 'г.'", "EEEE, d MMMM y 'г.'", "dd.MM.y", "dd.MM", "MM.y"]),
    ("ja", ["y/MM/dd", "y/MM/dd", "y年M月d日", "y年M月d日EEEE", "y/M/d", "M/d", "y/M"]),
    ("ko", ["yy. M. d.", "y. M. d.", "y년 MMMM d일", "y년 MMMM d일 EEEE", "y. M. d.", "M. d.", "y. M."]),
    ("zh-Hans", ["y/M/d", "y年M月d日", "y年M月d日", "y年M月d日EEEE", "y/M/d", "M/d", "y/M"]),
    ("zh-Hant", ["y/M/d", "y年M月d日", "y年M月d日", "y年M月d日 EEEE", "y/M/d", "M/d", "y/M"]),
];

/// How one endpoint of a date is laid out: a single date, a range, or a same-day range that shows a time.
#[derive(Clone, Copy, PartialEq)]
enum RangeLayout {
    Single,
    Range,
    TimedRange,
}

/// Short-date patterns where a range's layout differs from `format()`'s short date. Keyed by region
/// or language.
const SHORT_RANGE_PATTERNS: &[(&str, RangeLayout, &str)] = &[
    ("es-MX", RangeLayout::Range, "d/M/yy"),
    ("de", RangeLayout::TimedRange, "d.M.yy"),
    ("fr-BE", RangeLayout::TimedRange, "d/M/yy"),
];

/// The region subtag of a locale tag (`GB` in `en-GB`), or "" when there is none.
fn region_of(tag: &str) -> &str {
    tag.split('-')
        .skip(1)
        .find(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_uppercase()))
        .unwrap_or("")
}

/// The language and region of a locale tag as one key (`en-GB`, or `en-` without a region). Only a
/// region right after the language counts: Node formats `en-Latn-GB` as `en`.
fn locale_key(tag: &str) -> String {
    let mut parts = tag.split('-');
    let lang = parts.next().unwrap_or("en");
    let region = parts
        .next()
        .filter(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_uppercase()))
        .unwrap_or("");
    format!("{lang}-{region}")
}

/// The pattern in `slot` (0-6, see [`DATE_PATTERNS`]) for a locale tag: a region entry first, then
/// the language entry `lang_key` (which carries the script for zh).
fn date_pattern(tag: &str, lang_key: &str, slot: usize) -> Option<&'static str> {
    let regional = locale_key(tag);
    let entry = |key: &str| {
        DATE_PATTERNS
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, p)| p[slot])
            .filter(|p| !p.is_empty())
    };
    entry(&regional).or_else(|| entry(lang_key))
}

/// The short-range pattern for a locale tag and layout: a region key, then the language key.
fn short_range_pattern(tag: &str, lang_key: &str, layout: RangeLayout) -> Option<&'static str> {
    let regional = locale_key(tag);
    SHORT_RANGE_PATTERNS
        .iter()
        .find(|(k, l, _)| *l == layout && (*k == regional || *k == lang_key))
        .map(|(_, _, p)| *p)
}

/// Render a dateStyle pattern as typed parts. Returns None when a field has no data (a weekday or a
/// named month), so the caller keeps the older layout.
fn date_style_parts(
    pattern: &str,
    d: u32,
    mo: u32,
    y: i64,
    loc: &str,
    weekday: Option<&str>,
) -> Option<Vec<(&'static str, String)>> {
    let mut out: Vec<(&'static str, String)> = Vec::new();
    let mut lit = String::new();
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            for q in chars.by_ref() {
                if q == '\'' {
                    break;
                }
                lit.push(q);
            }
            continue;
        }
        if !matches!(c, 'd' | 'M' | 'y' | 'E') {
            lit.push(c);
            continue;
        }
        let mut n = 1;
        while chars.peek() == Some(&c) {
            chars.next();
            n += 1;
        }
        if !lit.is_empty() {
            out.push(("literal", std::mem::take(&mut lit)));
        }
        out.push(match c {
            'd' if n == 2 => ("day", format!("{d:02}")),
            'd' => ("day", format!("{d}")),
            'M' if n == 1 => ("month", format!("{mo}")),
            'M' if n == 2 => ("month", format!("{mo:02}")),
            'M' => {
                let width = if n == 3 { "short" } else { "long" };
                let name = crate::cldr::month_name(loc, "gregory", width, mo as u8)?;
                ("month", name.to_string())
            }
            'y' if n == 2 => ("year", format!("{:02}", y % 100)),
            'y' => ("year", format!("{y}")),
            _ => ("weekday", weekday?.to_string()),
        });
    }
    if !lit.is_empty() {
        out.push(("literal", lit));
    }
    Some(out)
}

/// Typed parts of a single date.
fn build_parts(o: &Gc, ms: f64, kind: u8) -> Vec<(&'static str, String)> {
    build_parts_for(o, ms, kind, RangeLayout::Single)
}

/// Both endpoints of a range. Same-day endpoints use the timed short layout where the locale has one
/// (de, fr-BE); otherwise each endpoint keeps its own date layout.
fn range_endpoint_parts(
    o: &Gc,
    s: f64,
    e: f64,
    kind: u8,
) -> (Vec<(&'static str, String)>, Vec<(&'static str, String)>) {
    let pa = build_parts_for(o, s, kind, RangeLayout::Range);
    let pb = build_parts_for(o, e, kind, RangeLayout::Range);
    // Same date fields; only the time fields may differ.
    let time_types = [
        "hour",
        "minute",
        "second",
        "dayPeriod",
        "fractionalSecond",
        "timeZoneName",
        "literal",
    ];
    let same_day = pa.len() == pb.len()
        && pa
            .iter()
            .zip(&pb)
            .all(|(x, y)| x.0 == y.0 && (x.1 == y.1 || time_types.contains(&x.0)));
    if same_day {
        (
            build_parts_for(o, s, kind, RangeLayout::TimedRange),
            build_parts_for(o, e, kind, RangeLayout::TimedRange),
        )
    } else {
        (pa, pb)
    }
}

/// Whether CLDR separates a month name from a year with a comma when no day is shown:
/// abbreviated Kurdish months ("MMM, y"), and Indian English in the calendars that inherit its
/// generic patterns ("MMMM, y G").
fn comma_after_month(locale_tag: &str, cldr_loc: &str, calendar: &str, width: &str) -> bool {
    match cldr_loc {
        "ku" => width != "long",
        "en" => {
            locale_key(locale_tag) == "en-IN"
                && !matches!(
                    calendar,
                    "" | "gregory" | "iso8601" | "japanese" | "hebrew" | "chinese" | "dangi"
                )
        }
        _ => false,
    }
}

/// Build the typed (type, value) parts for the given epoch-ms per the stored components (en, UTC).
/// `kind` gates which components a Temporal receiver may show (see [`dtf_ms_kind`]).
/// Range collapse decision: (shared-prefix, shared-suffix) part counts, or None to repeat both
/// endpoints in full. Fields coarser than the largest differing one collapse; a year difference
/// or a numeric-month date pattern never collapses (CLDR only defines range patterns for named
/// months); a pure time difference shares the whole date section.
fn range_split(
    pa: &[(&'static str, String)],
    pb: &[(&'static str, String)],
) -> Option<(usize, usize)> {
    if pa.len() != pb.len() || pa.iter().zip(pb).any(|(x, y)| x.0 != y.0) {
        return None;
    }
    let time_ty = |t: &str| {
        matches!(
            t,
            "hour" | "minute" | "second" | "dayPeriod" | "fractionalSecond" | "timeZoneName"
        )
    };
    let (mut date_diff, mut time_diff, mut year_diff, mut month_diff) =
        (false, false, false, false);
    for (x, y) in pa.iter().zip(pb) {
        if x.1 != y.1 {
            match x.0 {
                t if time_ty(t) => time_diff = true,
                "era" | "year" | "relatedYear" | "yearName" => {
                    date_diff = true;
                    year_diff = true;
                }
                "month" => {
                    date_diff = true;
                    month_diff = true;
                }
                "day" | "weekday" => date_diff = true,
                _ => return None, // a differing literal: repeat in full
            }
        }
    }
    if date_diff && time_diff {
        return None;
    }
    if !date_diff && time_diff {
        let p = pa.iter().position(|(t, _)| time_ty(t)).unwrap_or(0);
        return Some((p, 0));
    }
    let named_month = pa
        .iter()
        .any(|(t, v)| *t == "month" && v.chars().any(|c| !c.is_ascii_digit()));
    if !named_month || year_diff {
        return None;
    }
    let n = pa.len();
    let mut prefix = 0;
    while prefix < n && pa[prefix].1 == pb[prefix].1 {
        prefix += 1;
    }
    if month_diff {
        prefix = 0;
    }
    let mut suffix = 0;
    while suffix < n - prefix - 1 && pa[n - 1 - suffix].1 == pb[n - 1 - suffix].1 {
        suffix += 1;
    }
    Some((prefix, suffix))
}

fn build_parts_for(o: &Gc, ms: f64, kind: u8, layout: RangeLayout) -> Vec<(&'static str, String)> {
    let epoch_sec = (ms / 1000.0).floor() as i64;
    // An absolute instant (number/Date kind 0, Temporal.Instant kind 6) is shifted into the
    // formatter's time zone; Temporal wall-clock values (kinds 1-5) already carry their local time.
    let ms = if kind == 0 || kind == 6 {
        match o.borrow().props.get("__dtf_tz").map(|p| p.value()) {
            Some(Value::Str(tz)) => {
                let off_ms = crate::tz::offset_at(&tz, epoch_sec)
                    .map(|s| s as f64 * 1000.0)
                    .unwrap_or_else(|| tz_offset_ms(&tz));
                ms + off_ms
            }
            _ => ms,
        }
    } else {
        ms
    };
    let (mut y, mut mo, mut d, h, mi, s, wd) = ymd(ms);
    let iso_date = crate::temporal::IsoDate {
        year: y,
        month: mo as u8,
        day: d as u8,
    };
    // A non-Gregorian calendar renders its own numeric year/month/day via the calendar tables.
    let dcal = match o.borrow().props.get("__dtf_ca").map(|p| p.value()) {
        Some(Value::Str(s)) => s.to_string(),
        _ => "iso8601".to_string(),
    };
    let greg_cal = matches!(dcal.as_str(), "" | "gregory" | "iso8601");
    let mut adar_ii = false;
    let mut leap_month = false;
    if !greg_cal {
        let f = crate::temporal::cal_fields(&dcal, iso_date);
        // The year uses cal_year_num (era-year, e.g. ethioaa amete-alem = +5500); month/day come
        // from cal_fields.
        y = crate::temporal::cal_year_num(&dcal, iso_date);
        mo = f.1 as u32;
        d = f.2 as u32;
        // Lunisolar months display their month NUMBER (leap months flagged), not the ordinal;
        // Hebrew months use the fixed CLDR index (Adar I is 6 in leap years only).
        if dcal == "chinese" || dcal == "dangi" {
            let (num, leap) = crate::temporal::lunisolar_month_num(&dcal, iso_date);
            mo = num as u32;
            leap_month = leap;
        } else if dcal == "hebrew" {
            mo = crate::temporal::hebrew_cldr_month(iso_date) as u32;
            // CLDR slot 7 is ordinal 6 in common years and 7 in leap years.
            adar_ii = mo == 7 && f.1 == 7;
        } else if dcal == "japanese" {
            // The Japanese calendar's year is the era year (Reiwa 32), matching Temporal.
            if let (_, Some(ey)) = crate::temporal::cal_era("japanese", iso_date) {
                y = ey;
            }
        }
    }
    // A Temporal receiver restricts the displayable fields: YearMonth drops day/weekday/time,
    // MonthDay drops year/weekday/time, Date/YearMonth/MonthDay drop time, Time drops date.
    let allow = |slot: &str| -> bool {
        // A Temporal receiver without a time zone (any kind except 0/number and 6/Zoned) never
        // shows a time-zone name.
        if slot == "tzname" && matches!(kind, 1..=5) {
            return false;
        }
        match kind {
            1 => !matches!(slot, "hour" | "minute" | "second" | "dayperiod" | "fracsec"), // Date
            2 => matches!(slot, "hour" | "minute" | "second" | "dayperiod" | "fracsec"),  // Time
            4 => matches!(slot, "year" | "month" | "era"), // YearMonth
            5 => matches!(slot, "month" | "day"),          // MonthDay
            _ => true,
        }
    };
    // Read a component slot (gated by `allow`), falling back to the dateStyle/timeStyle expansion.
    let defaulted = o.borrow().props.contains("__dtf_defaults");
    let get = |k: &str| {
        let field = k.trim_start_matches("__dtf_");
        if !allow(field) {
            return None;
        }
        // A fully-defaulted formatter adapts to the receiver: a PlainTime shows no date fields.
        if defaulted && kind == 2 && matches!(field, "year" | "month" | "day" | "era") {
            return None;
        }
        let read = |key: &str| match o.borrow().props.get(key).map(|p| p.value()) {
            Some(Value::Str(s)) => Some(s.to_string()),
            _ => None,
        };
        read(k).or_else(|| read(&k.replacen("__dtf_", "__dtfx_", 1)))
    };
    let mut parts: Vec<(&'static str, String)> = Vec::new();
    let lit = |parts: &mut Vec<(&'static str, String)>, s: &str| {
        parts.push(("literal", s.to_string()));
    };

    let locale_tag = match o.borrow().props.get("__dtf_locale").map(|p| p.value()) {
        Some(Value::Str(s)) => s.to_string(),
        _ => "en".to_string(),
    };
    // CLDR locale key for name lookups (zh splits by script).
    let cldr_loc = {
        let l = locale_tag.split('-').next().unwrap_or("en");
        let region = region_of(&locale_tag);
        match (l, region) {
            (language, _) if !greg_cal && localized::is_date_language(language) => "en".to_string(),
            ("zh", "TW" | "HK" | "MO") => "zh-Hant".to_string(),
            ("zh", _) => "zh-Hans".to_string(),
            _ => l.to_string(),
        }
    };
    let locale_data = localized::lookup(&locale_tag);
    let locale_time = locale_data.and_then(|data| data.time.as_ref());
    let date_style = get("__dtf_datestyle");
    let style_slot = date_style.as_deref().and_then(localized::style_index);
    // A date-time interval may repeat the complete single-date phrase. Only
    // date-only intervals use the separate month/year morphology.
    let date_only_range = layout == RangeLayout::Range
        && [
            "__dtf_hour",
            "__dtf_minute",
            "__dtf_second",
            "__dtf_dayperiod",
            "__dtf_tzname",
            "__dtf_timestyle",
        ]
        .iter()
        .all(|field| get(field).is_none())
        && !o.borrow().props.contains("__dtf_fracsec");
    let localized_date = locale_data.filter(|_| greg_cal).and_then(|data| {
        localized::date_parts(
            data,
            style_slot,
            &localized::DateFields {
                year: y,
                month: mo,
                day: d,
                weekday: wd,
                iso: dcal == "iso8601",
            },
            &localized::Components {
                weekday: get("__dtf_weekday").as_deref(),
                era: get("__dtf_era").as_deref(),
                year: get("__dtf_year").as_deref(),
                month: get("__dtf_month").as_deref(),
                day: get("__dtf_day").as_deref(),
            },
            date_only_range,
        )
    });
    let legacy = |field| localized_date.is_none().then(|| get(field)).flatten();
    let ja_locale = cldr_loc == "ja";
    let weekday_name = legacy("__dtf_weekday").map(|w| {
        if let Some(name) =
            locale_data.and_then(|data| data.weekday(wd, localized::alpha_width(&w), false))
        {
            return name;
        }
        let names = match (cldr_loc.as_str(), w.as_str()) {
            ("de", "long") => [
                "Sonntag",
                "Montag",
                "Dienstag",
                "Mittwoch",
                "Donnerstag",
                "Freitag",
                "Samstag",
            ],
            ("de", "short") if get("__dtf_day").is_some() => {
                ["So.", "Mo.", "Di.", "Mi.", "Do.", "Fr.", "Sa."]
            }
            ("de", "short") => ["So", "Mo", "Di", "Mi", "Do", "Fr", "Sa"],
            ("de", "narrow") => ["S", "M", "D", "M", "D", "F", "S"],
            ("en", "narrow") => ["S", "M", "T", "W", "T", "F", "S"],
            ("ku", "long") => [
                "yekşem",
                "duşem",
                "sêşem",
                "çarşem",
                "pêncşem",
                "înî",
                "şemî",
            ],
            ("ku", "short") => ["yşm", "dşm", "sşm", "çşm", "pşm", "înî", "şem"],
            ("ku", _) => ["Y", "D", "S", "Ç", "P", "Î", "Ş"],
            ("ckb", "narrow") => ["ی", "د", "س", "چ", "پ", "ھ", "ش"],
            ("ckb", _) => [
                "یەکشەممە",
                "دووشەممە",
                "سێشەممە",
                "چوارشەممە",
                "پێنجشەممە",
                "ھەینی",
                "شەممە",
            ],
            ("ja", "long") => [
                "日曜日",
                "月曜日",
                "火曜日",
                "水曜日",
                "木曜日",
                "金曜日",
                "土曜日",
            ],
            ("ja", _) => ["日", "月", "火", "水", "木", "金", "土"],
            ("fr", "long") => [
                "dimanche", "lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi",
            ],
            ("es", "long") => [
                "domingo",
                "lunes",
                "martes",
                "miércoles",
                "jueves",
                "viernes",
                "sábado",
            ],
            ("it", "long") => [
                "domenica",
                "lunedì",
                "martedì",
                "mercoledì",
                "giovedì",
                "venerdì",
                "sabato",
            ],
            ("pt", "long") => [
                "domingo",
                "segunda-feira",
                "terça-feira",
                "quarta-feira",
                "quinta-feira",
                "sexta-feira",
                "sábado",
            ],
            ("nl", "long") => [
                "zondag",
                "maandag",
                "dinsdag",
                "woensdag",
                "donderdag",
                "vrijdag",
                "zaterdag",
            ],
            ("ru", "long") => [
                "воскресенье",
                "понедельник",
                "вторник",
                "среда",
                "четверг",
                "пятница",
                "суббота",
            ],
            ("ko", "long") => [
                "일요일",
                "월요일",
                "화요일",
                "수요일",
                "목요일",
                "금요일",
                "토요일",
            ],
            ("zh-Hans" | "zh-Hant", "long") => [
                "星期日",
                "星期一",
                "星期二",
                "星期三",
                "星期四",
                "星期五",
                "星期六",
            ],
            (_, "long") => WD_LONG,
            _ => WD_SHORT,
        };
        names[wd as usize]
    });
    // A dateStyle with a CLDR pattern lays out its own fields, weekday included.
    let has_date_fields =
        get("__dtf_day").is_some() && get("__dtf_month").is_some() && get("__dtf_year").is_some();
    // Numeric fields without a dateStyle (the toLocaleDateString default and component options) use
    // the numeric skeleton that matches the fields present.
    let numeric_slot = match (
        get("__dtf_year").as_deref(),
        get("__dtf_month").as_deref(),
        get("__dtf_day").as_deref(),
    ) {
        (Some("numeric"), Some("numeric"), Some("numeric")) => Some(4),
        (None, Some("numeric"), Some("numeric")) => Some(5),
        (Some("numeric"), Some("numeric"), None) => Some(6),
        _ => None,
    };
    // Parts of one DATE_PATTERNS slot, when the calendar is Gregorian and the year is positive.
    // A range shows its short dates in the locale's range layout where that differs from format().
    let pattern_parts = |slot: usize, weekday: Option<&str>| {
        if !(greg_cal && y > 0) {
            return None;
        }
        let pat = if slot == 0 && layout != RangeLayout::Single {
            short_range_pattern(&locale_tag, &cldr_loc, layout)
                .or_else(|| short_range_pattern(&locale_tag, &cldr_loc, RangeLayout::Range))
                .or_else(|| date_pattern(&locale_tag, &cldr_loc, 0))
        } else {
            date_pattern(&locale_tag, &cldr_loc, slot)
        }?;
        date_style_parts(pat, d, mo, y, &cldr_loc, weekday)
    };
    let style_parts = style_slot
        .filter(|_| localized_date.is_none() && has_date_fields)
        .and_then(|slot| pattern_parts(slot, weekday_name));
    // The numeric skeletons drop the era, so an era range keeps format()'s layout (Node: `1/6/1 d.C.`).
    let era_range = layout != RangeLayout::Single && get("__dtf_era").is_some();
    let numeric_parts = if localized_date.is_none() && style_slot.is_none() && !era_range {
        numeric_slot.and_then(|slot| pattern_parts(slot, None))
    } else {
        None
    };
    // In US English a weekday follows a partial date, before the year
    // for a day without a month. Full month-day patterns keep their prefix.
    let partial_weekday = weekday_name.filter(|_| {
        greg_cal
            && localized_date.is_none()
            && cldr_loc == "en"
            && matches!(region_of(&locale_tag), "" | "US")
            && style_slot.is_none()
            && (get("__dtf_day").is_none() || get("__dtf_month").is_none())
    });
    if !ja_locale && style_parts.is_none() && localized_date.is_none() && partial_weekday.is_none()
    {
        if let Some(name) = weekday_name {
            parts.push(("weekday", name.to_string()));
            if ["__dtf_day", "__dtf_month", "__dtf_year"]
                .iter()
                .any(|field| get(field).is_some())
            {
                lit(&mut parts, ", ");
            }
        }
    }
    let cal_key = if greg_cal { "gregory" } else { dcal.as_str() };
    // Named months come from CLDR (localized, per-calendar); missing → numeric.
    let mut month_is_named = false;
    // ICU marks a chinese/dangi leap month with a "bis" suffix in numeric contexts.
    let bis = if leap_month { "bis" } else { "" };
    let month_str = legacy("__dtf_month").map(|m| {
        // Hebrew months always render by name regardless of the requested width (CLDR-15510).
        if dcal == "hebrew" {
            if adar_ii && cldr_loc == "en" {
                month_is_named = true;
                return "Adar II".to_string();
            }
            if let Some(n) = crate::cldr::month_name(&cldr_loc, "hebrew", "long", mo as u8) {
                month_is_named = true;
                return n.to_string();
            }
        }
        match m.as_str() {
            w @ ("long" | "short" | "narrow") => {
                if greg_cal {
                    if let Some(data) = locale_data.filter(|d| d.time.is_some()) {
                        let standalone = get("__dtf_day").is_none() && get("__dtf_year").is_none();
                        month_is_named = true;
                        return data
                            .name_for_month(mo, localized::alpha_width(w), standalone)
                            .to_owned();
                    }
                }
                let local = match (cal_key, cldr_loc.as_str(), w) {
                    ("gregory", "ku", "long") => Some([
                        "rêbendan",
                        "sibat",
                        "adar",
                        "nîsan",
                        "gulan",
                        "hezîran",
                        "tîrmeh",
                        "tebax",
                        "îlon",
                        "cotmeh",
                        "mijdar",
                        "berfanbar",
                    ]),
                    ("gregory", "ku", "short") => Some([
                        "rbn", "sbt", "adr", "nsn", "gln", "hzr", "trm", "tbx", "îln", "cot",
                        "mjd", "brf",
                    ]),
                    ("gregory", "ku", _) => {
                        Some(["R", "S", "A", "N", "G", "H", "T", "T", "Î", "C", "M", "B"])
                    }
                    ("gregory", "ckb", "narrow") => {
                        Some(["ک", "ش", "ئ", "ن", "ئ", "ح", "ت", "ئ", "ئ", "ت", "ت", "ک"])
                    }
                    ("gregory", "ckb", _) => Some([
                        "کانوونی دووەم",
                        "شوبات",
                        "ئازار",
                        "نیسان",
                        "ئایار",
                        "حوزەیران",
                        "تەمووز",
                        "ئاب",
                        "ئەیلوول",
                        "تشرینی یەکەم",
                        "تشرینی دووەم",
                        "کانونی یەکەم",
                    ]),
                    _ => None,
                };
                if let Some(n) = local
                    .map(|months| months[mo as usize - 1])
                    .or_else(|| crate::cldr::month_name(&cldr_loc, cal_key, w, mo as u8))
                {
                    month_is_named = true;
                    n.to_string()
                } else {
                    format!("{mo}{bis}")
                }
            }
            "numeric" if defaulted && cldr_loc == "ku" => format!("{mo:02}"),
            "2-digit" => format!("{mo:02}{bis}"),
            _ => format!("{mo}{bis}"),
        }
    });
    let day_str = legacy("__dtf_day").map(|dd| {
        if dd == "2-digit" || (defaulted && cldr_loc == "ku") {
            format!("{d:02}")
        } else {
            format!("{d}")
        }
    });
    // When an era is shown for the Gregorian calendar, the year is the positive era year.
    let disp_year = if greg_cal && get("__dtf_era").is_some() && y <= 0 {
        1 - y
    } else {
        y
    };
    let year_str = legacy("__dtf_year").map(|yy| {
        if yy == "2-digit" {
            format!("{:02}", (disp_year % 100 + 100) % 100)
        } else {
            format!("{disp_year}")
        }
    });
    // chinese/dangi years render as related Gregorian year + sexagenary cycle name.
    let year_cluster: Option<Vec<(&'static str, String)>> =
        if (dcal == "chinese" || dcal == "dangi") && year_str.is_some() {
            const STEMS: [&str; 10] = ["甲", "乙", "丙", "丁", "戊", "己", "庚", "辛", "壬", "癸"];
            const BRANCHES: [&str; 12] = [
                "子", "丑", "寅", "卯", "辰", "巳", "午", "未", "申", "酉", "戌", "亥",
            ];
            let name = format!(
                "{}{}",
                STEMS[(y - 4).rem_euclid(10) as usize],
                BRANCHES[(y - 4).rem_euclid(12) as usize]
            );
            Some(if cldr_loc.starts_with("zh") {
                vec![
                    ("relatedYear", y.to_string()),
                    ("yearName", name),
                    ("literal", "年".to_string()),
                ]
            } else {
                vec![
                    ("relatedYear", y.to_string()),
                    ("literal", "(".to_string()),
                    ("yearName", name),
                    ("literal", ")".to_string()),
                ]
            })
        } else {
            None
        };
    let named_month = month_is_named;
    let have_date = localized_date.as_ref().is_some_and(|date| {
        date.iter()
            .any(|(ty, _)| *ty != "weekday" && *ty != "literal")
    }) || month_str.is_some()
        || day_str.is_some()
        || year_str.is_some();
    let english_era_year = locale_tag.split('-').next() == Some("en")
        && year_str.is_some()
        && matches!(
            dcal.as_str(),
            "buddhist" | "japanese" | "roc" | "islamic-civil" | "persian"
        );
    let era_width = get("__dtf_era").or_else(|| {
        english_era_year.then(|| {
            if dcal == "japanese" && !named_month && month_str.is_some() {
                "narrow".to_string()
            } else {
                "short".to_string()
            }
        })
    });
    // Resolve the displayed era once; Japanese dates place it before the year.
    let era_display: Option<String> = if have_date && localized_date.is_none() {
        era_width.and_then(|width| {
            let era_cal = if greg_cal { "gregory" } else { dcal.as_str() };
            let code = crate::temporal::cal_era(era_cal, iso_date).0?;
            let jp_name = if dcal == "japanese" {
                match code {
                    "reiwa" => Some("Reiwa"),
                    "heisei" => Some("Heisei"),
                    "showa" => Some("Shōwa"),
                    "taisho" => Some("Taishō"),
                    "meiji" => Some("Meiji"),
                    _ => None,
                }
            } else {
                None
            };
            let jp_idx = if dcal == "japanese" {
                match code {
                    "meiji" => Some("232"),
                    "taisho" => Some("233"),
                    "showa" => Some("234"),
                    "heisei" => Some("235"),
                    "reiwa" => Some("236"),
                    _ => None,
                }
            } else {
                None
            };
            let idx = era_cldr_index(era_cal, code);
            let ekey = if cal_key == "japanese" {
                "gregory"
            } else {
                cal_key
            };
            Some(
                jp_idx
                    .and_then(|i| crate::cldr::era_name(&cldr_loc, "japanese", &width, i))
                    .map(|s| s.to_string())
                    .or_else(|| jp_name.map(|s| s.to_string()))
                    .or_else(|| {
                        crate::cldr::era_name(&cldr_loc, ekey, &width, idx).map(|s| s.to_string())
                    })
                    .unwrap_or_else(|| code.to_uppercase()),
            )
        })
    } else {
        None
    };
    let mut era_emitted = false;

    // Long Gregorian dates in Chinese and Japanese use a numeric month
    // with field suffixes, not the standalone CLDR month name.
    if let Some(pp) = localized_date {
        parts.extend(pp);
    } else if let Some(pp) = &style_parts {
        parts.extend(pp.iter().cloned());
    } else if let Some(weekday) = partial_weekday {
        if let Some(dd) = &day_str {
            parts.push(("day", dd.clone()));
            lit(&mut parts, " ");
            parts.push(("weekday", weekday.to_string()));
            if let Some(yy) = &year_str {
                lit(&mut parts, " ");
                parts.push(("year", yy.clone()));
            }
        } else {
            if let Some(month) = &month_str {
                parts.push(("month", month.clone()));
            }
            if let Some(yy) = &year_str {
                if month_str.is_some() {
                    lit(&mut parts, if named_month { " " } else { "/" });
                }
                parts.push(("year", yy.clone()));
            }
            if have_date {
                lit(&mut parts, " ");
            }
            parts.push(("weekday", weekday.to_string()));
        }
    } else if greg_cal
        && matches!(cldr_loc.as_str(), "zh-Hans" | "zh-Hant" | "ja")
        && get("__dtf_month").as_deref() == Some("long")
        && (year_str.is_some() || day_str.is_some())
    {
        if let Some(yy) = &year_str {
            parts.push(("year", yy.clone()));
            lit(&mut parts, "年");
        }
        parts.push(("month", mo.to_string()));
        lit(&mut parts, "月");
        if let Some(dd) = &day_str {
            parts.push(("day", dd.clone()));
            lit(&mut parts, "日");
        }
    } else if dcal == "japanese"
        && ja_locale
        && matches!(get("__dtf_month").as_deref(), Some("long" | "short"))
        && have_date
    {
        let named_jp_era = matches!(
            crate::temporal::cal_era("japanese", iso_date).0,
            Some("meiji" | "taisho" | "showa" | "heisei" | "reiwa")
        );
        if let Some(name) = &era_display {
            parts.push(("era", name.clone()));
            era_emitted = true;
        }
        if let Some(yy) = &year_str {
            let yy = if y == 1 && era_emitted && named_jp_era {
                "元".to_string()
            } else {
                yy.clone()
            };
            parts.push(("year", yy));
            lit(&mut parts, "年");
        }
        parts.push(("month", mo.to_string()));
        lit(&mut parts, "月");
        if let Some(dd) = &day_str {
            parts.push(("day", dd.clone()));
            lit(&mut parts, "日");
        }
    } else if named_month
        && ((greg_cal && cldr_loc == "de") || (dcal == "hebrew" && cldr_loc == "en"))
    {
        if let Some(dd) = &day_str {
            parts.push(("day", dd.clone()));
            lit(&mut parts, if cldr_loc == "de" { ". " } else { " " });
        }
        if let Some(m) = &month_str {
            parts.push(("month", m.clone()));
        }
        if let Some(yy) = &year_str {
            lit(&mut parts, " ");
            parts.push(("year", yy.clone()));
        }
    } else if named_month {
        if let Some(m) = &month_str {
            parts.push(("month", m.clone()));
        }
        if let Some(dd) = &day_str {
            lit(&mut parts, " ");
            parts.push(("day", dd.clone()));
        }
        if let Some(yy) = &year_str {
            // CLDR puts the comma after the day ("MMMM d, y"); most locales have none in "MMMM y".
            let width = get("__dtf_month").unwrap_or_default();
            let comma =
                day_str.is_some() || comma_after_month(&locale_tag, &cldr_loc, &dcal, &width);
            lit(&mut parts, if comma { ", " } else { " " });
            match &year_cluster {
                Some(c) => parts.extend(c.iter().cloned()),
                None => parts.push(("year", yy.clone())),
            }
        }
    } else if let Some(pp) = &numeric_parts {
        parts.extend(pp.iter().cloned());
    } else if have_date {
        // Numeric year-month-day, month-day and year-month use the numeric columns of DATE_PATTERNS.
        // This table covers a year and day without a month, lone fields, and languages without a row.
        // Field order and separator follow the CLDR short pattern (en: M/D/Y, de: D.M.Y, ja: Y/M/D,
        // ...). Default is M/D/Y with "/".
        let lang = locale_tag.split('-').next().unwrap_or("en").to_string();
        // (order, separator, trailing separator after the year — de/fi style "1.2.1970" has none)
        let (order, sep): (&[u8], &str) = match lang.as_str() {
            "ku" | "de" | "ru" | "fi" | "cs" | "sk" | "uk" | "bg" | "sr" | "lv" | "et" | "ro"
            | "no" | "nb" | "da" | "is" | "mk" | "sq" | "hr" => (b"dmy", "."),
            "ckb" | "fr" | "es" | "it" | "pt" | "el" | "id" | "ms" | "vi" | "he" | "ar" | "th"
            | "ca" | "gl" | "uz" => (b"dmy", "/"),
            "nl" | "sw" => (b"dmy", "-"),
            "pl" | "sl" => (b"dmy", "."),
            "hu" | "lt" | "sv" => (b"ymd", "."),
            "ja" | "zh" | "ko" | "eu" => (b"ymd", "/"),
            _ => (b"mdy", "/"),
        };
        // Hungarian/Swedish/Lithuanian actually use "y. m. d." / "y-m-d"; keep it simple with
        // the dominant separator per language above.
        let (order, sep): (&[u8], &str) = match lang.as_str() {
            "hu" => (b"ymd", ". "),
            "lt" | "sv" => (b"ymd", "-"),
            _ => (order, sep),
        };
        let mut first = true;
        for f in order {
            match f {
                b'm' => {
                    if let Some(m) = &month_str {
                        if !first {
                            lit(&mut parts, sep);
                        }
                        parts.push(("month", m.clone()));
                        first = false;
                    }
                }
                b'd' => {
                    if let Some(dd) = &day_str {
                        if !first {
                            lit(&mut parts, sep);
                        }
                        parts.push(("day", dd.clone()));
                        first = false;
                    }
                }
                _ => {
                    if let Some(yy) = &year_str {
                        if !first {
                            lit(&mut parts, sep);
                        }
                        match &year_cluster {
                            Some(c) => parts.extend(c.iter().cloned()),
                            None => parts.push(("year", yy.clone())),
                        }
                        first = false;
                    }
                }
            }
        }
    }
    if ja_locale && style_parts.is_none() {
        if let Some(name) = weekday_name {
            if have_date {
                if get("__dtf_weekday").as_deref() == Some("long") {
                    parts.push(("weekday", name.to_string()));
                } else {
                    lit(&mut parts, "(");
                    parts.push(("weekday", name.to_string()));
                    lit(&mut parts, ")");
                }
            } else {
                parts.push(("weekday", name.to_string()));
            }
        }
    }
    // The era follows the date (CLDR name for the calendar/locale; the code is the fallback).
    if !era_emitted {
        if let Some(name) = &era_display {
            lit(&mut parts, " ");
            parts.push(("era", name.clone()));
        }
    }

    // A PlainTime (kind 2), or a fully-defaulted formatter over a PlainDateTime (kind 3), shows the
    // natural h:m:s even without explicit time components (the PlainDateTime format defaults to all).
    let dtf_defaulted = o.borrow().props.contains("__dtf_defaults");
    let has_frac = o.borrow().props.contains("__dtf_fracsec");
    let day_period = get("__dtf_dayperiod");
    let time_style = get("__dtf_timestyle");
    let time_style_slot = time_style.as_deref().and_then(localized::style_index);
    let time_defaulted = (kind == 2 || ((kind == 3 || kind == 6) && dtf_defaulted))
        && get("__dtf_hour").is_none()
        && get("__dtf_minute").is_none()
        && get("__dtf_second").is_none()
        && day_period.is_none()
        && !has_frac;
    let have_time = time_defaulted
        || day_period.is_some()
        || has_frac
        || get("__dtf_hour").is_some()
        || get("__dtf_minute").is_some()
        || get("__dtf_second").is_some();
    let english_date = greg_cal && cldr_loc == "en" && have_date;
    let date_join = if english_date
        && (matches!(date_style.as_deref(), Some("long" | "full"))
            || get("__dtf_month").as_deref() == Some("long"))
    {
        " at "
    } else {
        ", "
    };
    let mut style_uses12 = false;
    if have_time {
        if have_date || (locale_time.is_some() && !parts.is_empty()) {
            let join = locale_time.map_or(date_join, |time| {
                style_slot.map_or(if cldr_loc == "am" { " " } else { ", " }, |slot| {
                    time.join[slot]
                })
            });
            lit(&mut parts, join);
        }
        let has_hour = time_defaulted || get("__dtf_hour").is_some();
        // An explicit dayPeriod field replaces the AM/PM marker with a flexible period word; a plain
        // AM/PM marker only appears alongside a 12-hour clock. When the hour cycle wasn't resolved
        // (a default formatter over a PlainTime), use the locale default (en is 12-hour, others 24).
        let cycle = match o.borrow().props.get("__dtf_hourcycle").map(|p| p.value()) {
            Some(Value::Str(s)) => Some(s.to_string()),
            _ => None,
        };
        let use12 = day_period.is_some()
            || match cycle.as_deref() {
                Some("h11") | Some("h12") => true,
                Some(_) => false,
                None => match o.borrow().props.get("__dtf_hour12").map(|p| p.value()) {
                    Some(Value::Bool(b)) => b,
                    _ => cldr_loc == "en",
                },
            };
        style_uses12 = use12;
        // Map the 0..23 hour into the display range of the resolved cycle: h11 [0,11], h12 [1,12],
        // h23 [0,23], h24 [1,24].
        let disp_h = match cycle.as_deref() {
            Some("h11") => h % 12,
            Some("h12") => {
                if h % 12 == 0 {
                    12
                } else {
                    h % 12
                }
            }
            Some("h24") => {
                if h == 0 {
                    24
                } else {
                    h
                }
            }
            Some("h23") => h,
            Some(_) => h,
            None if use12 => {
                if h % 12 == 0 {
                    12
                } else {
                    h % 12
                }
            }
            None => h,
        };
        let ampm = if use12 {
            match &day_period {
                Some(w) => Some(day_period_word(h, w)),
                None if has_hour => Some(
                    locale_time.map_or(if h < 12 { "AM" } else { "PM" }, |time| {
                        time.periods[usize::from(h >= 12)]
                    }),
                ),
                None => None,
            }
        } else {
            None
        };
        let has_clock = time_defaulted
            || get("__dtf_hour").is_some()
            || get("__dtf_minute").is_some()
            || get("__dtf_second").is_some();
        // PlainTime filters the style slot along with date and time-zone
        // metadata. Read the Amharic preset independently for period layout
        // only; clock width keeps the receiver's existing component layout.
        let period_style_slot = if kind == 2 && cldr_loc == "am" {
            match o.borrow().props.get("__dtf_timestyle").map(|p| p.value()) {
                Some(Value::Str(style)) => localized::style_index(&style),
                _ => None,
            }
        } else {
            time_style_slot
        };
        let period_first = locale_time.is_some()
            && cldr_loc == "am"
            && period_style_slot.is_none()
            && (dcal != "iso8601" || kind == 2);
        if period_first {
            if let Some(ap) = ampm {
                parts.push(("dayPeriod", ap.to_string()));
                if has_clock {
                    lit(&mut parts, " ");
                }
            }
        }
        let mut first = true;
        if time_defaulted || get("__dtf_hour").is_some() {
            // A 24-hour cycle (h23/h24) renders 2-digit even for a numeric hour (CLDR "HH"); a
            // 12-hour cycle uses 1-digit unless "2-digit" was explicitly requested.
            let pad = get("__dtf_hour").as_deref() == Some("2-digit")
                || locale_time.map_or(!use12, |time| {
                    time.pad_hour(
                        time_style_slot,
                        use12,
                        &dcal,
                        time_defaulted || get("__dtf_minute").is_some(),
                    )
                });
            parts.push((
                "hour",
                if pad {
                    format!("{disp_h:02}")
                } else {
                    format!("{disp_h}")
                },
            ));
            first = false;
        }
        if time_defaulted || get("__dtf_minute").is_some() {
            if !first {
                lit(&mut parts, ":");
            }
            parts.push(("minute", format!("{mi:02}")));
            first = false;
        }
        let frac_alone = has_frac && !(time_defaulted || get("__dtf_second").is_some());
        if frac_alone {
            if let Some(Value::Num(fd)) = o.borrow().props.get("__dtf_fracsec").map(|p| p.value()) {
                let ms_frac = (ms.rem_euclid(1000.0)) as u32;
                let digits = format!("{ms_frac:03}");
                parts.push(("fractionalSecond", digits[..fd as usize].to_string()));
            }
        }
        if time_defaulted || get("__dtf_second").is_some() {
            if !first {
                lit(&mut parts, ":");
            }
            parts.push(("second", format!("{s:02}")));
            // fractionalSecondDigits appends the leading digits of the millisecond fraction.
            if let Some(Value::Num(fd)) = o.borrow().props.get("__dtf_fracsec").map(|p| p.value()) {
                let ms_frac = (ms.rem_euclid(1000.0)) as u32;
                let digits = format!("{ms_frac:03}");
                // The fractional separator is the numbering system's decimal symbol (arab: U+066B).
                let sep = if matches!(dtf_nu(o).as_str(), "arab" | "arabext") {
                    "\u{066b}"
                } else {
                    "."
                };
                lit(&mut parts, sep);
                parts.push(("fractionalSecond", digits[..fd as usize].to_string()));
            }
        }
        if let Some(ap) = ampm.filter(|_| !period_first) {
            // Separate the day-period marker from the clock only when clock digits were emitted.
            if has_clock {
                lit(
                    &mut parts,
                    locale_time.map_or(" ", |time| {
                        time.period_separator(
                            period_style_slot,
                            has_clock && get("__dtf_minute").is_some(),
                            if time_style_slot.is_some() || kind != 2 {
                                &dcal
                            } else {
                                "gregory"
                            },
                        )
                    }),
                );
            }
            parts.push(("dayPeriod", ap.to_string()));
            if has_clock
                && (time_style_slot.is_some() || kind != 2)
                && locale_time.is_some_and(|time| time.parenthesized_period(&dcal))
            {
                lit(&mut parts, ")");
            }
        }
    }

    // Time-zone name in the requested style.
    if let Some(style) = get("__dtf_tzname") {
        let tz = match o.borrow().props.get("__dtf_tz").map(|p| p.value()) {
            Some(Value::Str(s)) => s.to_string(),
            _ => "UTC".to_string(),
        };
        let loc_style = locale_time
            .zip(time_style_slot)
            .map(|(time, slot)| time.style_pattern(slot, &dcal, style_uses12));
        let parenthesized = loc_style.is_some_and(|pattern| pattern.ends_with(')'));
        let name = localized::utc_name(&locale_tag, &tz, &style).map_or_else(
            || tz_display_name(&tz, &style, epoch_sec, &locale_tag),
            str::to_owned,
        );
        if english_date && !have_time {
            lit(&mut parts, date_join);
        } else if !parts.is_empty() {
            if style_uses12
                && locale_time.is_some_and(|time| time.parenthesized_period(&dcal))
                && parts
                    .last()
                    .is_some_and(|(kind, value)| *kind == "literal" && value == ")")
            {
                // The closing period parenthesis and following separator form one literal.
                if let Some(("literal", value)) = parts.last_mut() {
                    value.push(' ');
                }
            } else {
                lit(
                    &mut parts,
                    if parenthesized {
                        " ("
                    } else if loc_style.is_some_and(|pattern| pattern.contains(", z"))
                        || (dcal == "gregory" && cldr_loc == "sq" && time_style_slot == Some(3))
                    {
                        ", "
                    } else {
                        " "
                    },
                );
            }
        }
        parts.push(("timeZoneName", name));
        if parenthesized {
            lit(&mut parts, ")");
        }
    }

    if parts.is_empty() {
        // Default numeric date.
        parts.push(("month", format!("{mo}")));
        lit(&mut parts, "/");
        parts.push(("day", format!("{d}")));
        lit(&mut parts, "/");
        parts.push(("year", format!("{y}")));
    }
    parts
}

/// Validate and canonicalize a `timeZone` option. Offset forms (`±HH`, `±HH:MM`, `±HHMM`) are
/// checked strictly (ASCII sign, hour 00-23, minute 00-59) and normalized to `±HH:MM`; the UTC
/// aliases collapse to "UTC"; any other IANA-looking name is accepted as-is (we lack a full DB).
fn canonicalize_time_zone(tz: &str) -> Option<String> {
    let first = tz.bytes().next()?;
    if first == b'+' || first == b'-' {
        return canon_utc_offset(tz);
    }
    // A named IANA zone keeps the given identifier (case-normalized), matching Temporal — the
    // resolved timeZone preserves an alias like Asia/Calcutta rather than canonicalizing it.
    crate::tz::registry_name(tz).map(|s| s.to_string())
}

/// The signed millisecond offset of a canonical `±HH:MM[:SS]` UTC-offset zone (0 for anything else).
fn tz_offset_ms(tz: &str) -> f64 {
    let b = tz.as_bytes();
    if b.first().is_none_or(|&c| c != b'+' && c != b'-') {
        return 0.0;
    }
    let sign = if b[0] == b'-' { -1.0 } else { 1.0 };
    let mut parts = tz[1..].split(':');
    let h: f64 = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0.0);
    let m: f64 = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0.0);
    let s: f64 = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0.0);
    sign * (h * 3_600_000.0 + m * 60_000.0 + s * 1000.0)
}

/// Parse a strict minute-precision UTC offset string, returning the `±HH:MM` canonical form.
fn canon_utc_offset(s: &str) -> Option<String> {
    let sign = s.as_bytes()[0];
    let rest = &s[1..];
    if rest.len() < 2 || !rest.as_bytes()[..2].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let h: u32 = rest[..2].parse().ok()?;
    if h > 23 {
        return None;
    }
    let after = &rest[2..];
    let m: u32 = if after.is_empty() {
        0
    } else {
        let digits = after.strip_prefix(':').unwrap_or(after);
        if digits.len() != 2 || !digits.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok()?
    };
    if m > 59 {
        return None;
    }
    // A zero offset canonicalizes to "+00:00" regardless of the written sign.
    let sign_c = if sign == b'-' && (h != 0 || m != 0) {
        '-'
    } else {
        '+'
    };
    Some(format!("{sign_c}{h:02}:{m:02}"))
}

/// The English flexible day-period word for an hour under a `dayPeriod` width (`long`/`short` share
/// forms; only `narrow` noon differs).
fn day_period_word(h: u32, width: &str) -> &'static str {
    if h == 12 {
        if width == "narrow" { "n" } else { "noon" }
    } else if h < 12 {
        "in the morning"
    } else if h < 18 {
        "in the afternoon"
    } else if h < 21 {
        "in the evening"
    } else {
        "at night"
    }
}

/// CLDR 48 localized GMT (OOOO): pad hours and minutes, keeping historical sub-minute offsets.
/// The formatter localizes ASCII digits to the selected numbering system when emitting parts.
fn long_offset_name(locale: &str, offset: i32) -> String {
    let mut subtags = locale.split('-');
    let (prefix, minus, sep) = match (subtags.next(), subtags.next()) {
        (Some("ar"), _) => ("غرينتش", '-', ':'),
        (Some("ckb"), _) => ("گرینیچ ", '-', ':'),
        (Some("en"), Some("Dsrt")) => ("𐐘𐐣𐐓 ", '-', ':'),
        (Some("en"), Some("Shaw")) => ("·𐑜𐑥𐑑", '-', ':'),
        (Some("fr"), _) => ("UTC", '−', ':'),
        (Some("si"), _) => ("ග්‍රිමවේ", '-', '.'),
        (Some("sl"), _) => ("GMT ", '-', '.'),
        (Some("sv"), _) => ("GMT", '−', ':'),
        _ => ("GMT", '-', ':'),
    };
    let sign = if offset < 0 { minus } else { '+' };
    let value = offset.unsigned_abs();
    let (h, m, s) = (value / 3600, value / 60 % 60, value % 60);
    if s == 0 {
        format!("{prefix}{sign}{h:02}{sep}{m:02}")
    } else {
        format!("{prefix}{sign}{h:02}{sep}{m:02}{sep}{s:02}")
    }
}

/// The display name of `tz` under a `timeZoneName` style, for a date at `epoch_sec`.
fn tz_display_name(tz: &str, style: &str, epoch_sec: i64, locale: &str) -> String {
    if style == "longOffset" {
        let offset = if tz.starts_with(['+', '-']) {
            (tz_offset_ms(tz) / 1000.0) as i32
        } else {
            crate::tz::offset_at(tz, epoch_sec).unwrap_or(0)
        };
        return long_offset_name(locale, offset);
    }
    if tz == "UTC" {
        return match style {
            "long" | "longGeneric" => "Coordinated Universal Time",
            _ => "UTC", // short, shortOffset, shortGeneric
        }
        .to_string();
    }
    // An offset zone renders as a GMT offset (a zero offset is plain "GMT"; minutes only when
    // nonzero).
    if tz.starts_with('+') || tz.starts_with('-') {
        let (sign, rest) = (&tz[..1], &tz[1..]);
        let mut it = rest.split(':');
        let h: i64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        let m: i64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        return if h == 0 && m == 0 {
            "GMT".to_string()
        } else if m == 0 {
            format!("GMT{sign}{h}")
        } else {
            format!("GMT{sign}{h}:{m:02}")
        };
    }
    // Zones that share a transition table can have distinct CLDR display names.
    // Keep the requested location for the label and use the table for its offset.
    if style == "long" {
        let name = match tz {
            "Asia/Singapore" | "Singapore" => Some("Singapore Standard Time"),
            "Asia/Kuala_Lumpur" => Some("Malaysia Time"),
            "Asia/Seoul" | "ROK" => Some("Korean Standard Time"),
            "Europe/London" | "GB" | "GB-Eire" | "Europe/Belfast" => {
                if crate::tz::offset_at(tz, epoch_sec) == Some(3600) {
                    Some("British Summer Time")
                } else {
                    Some("Greenwich Mean Time")
                }
            }
            _ => None,
        };
        if let Some(name) = name {
            return name.to_string();
        }
    }
    // Named zones: the short styles render the GMT offset at that date; the long styles use the CLDR
    // standard-time metazone name where known, else the canonical identifier.
    let canon = crate::tz::canonicalize(tz).unwrap_or(tz).to_string();
    match style {
        "short" | "shortOffset" | "shortGeneric" => {
            let off = crate::tz::offset_at(&canon, epoch_sec).unwrap_or(0) as i64;
            if off == 0 {
                return "GMT".to_string();
            }
            let sign = if off < 0 { "-" } else { "+" };
            let a = off.abs();
            let (h, m) = (a / 3600, (a % 3600) / 60);
            if m == 0 {
                format!("GMT{sign}{h}")
            } else {
                format!("GMT{sign}{h}:{m:02}")
            }
        }
        _ => match canon.as_str() {
            "Europe/Vienna" | "Europe/Berlin" | "Europe/Paris" | "Europe/Rome"
            | "Europe/Madrid" | "Europe/Amsterdam" | "Europe/Brussels" | "Europe/Prague"
            | "Europe/Warsaw" | "Europe/Budapest" | "Europe/Stockholm" | "Europe/Oslo"
            | "Europe/Copenhagen" | "Europe/Zurich" => "Central European Standard Time".to_string(),
            "Europe/London" => "Greenwich Mean Time".to_string(),
            "America/New_York" => "Eastern Standard Time".to_string(),
            "America/Chicago" => "Central Standard Time".to_string(),
            "America/Denver" => "Mountain Standard Time".to_string(),
            "America/Los_Angeles" => "Pacific Standard Time".to_string(),
            "Asia/Tokyo" => "Japan Standard Time".to_string(),
            "Asia/Shanghai" => "China Standard Time".to_string(),
            "Asia/Kolkata" => "India Standard Time".to_string(),
            _ => canon,
        },
    }
}

fn resolved_options(i: &mut Interp, this: Value, _a: &[Value]) -> Result<Value, Value> {
    let o = crate::intl::brand_slot_legacy(i, &this, "__dtf", "Intl.DateTimeFormat")?;
    let res = i.new_object();
    let put = |i: &mut Interp, res: &Gc, k: &str, slot: &str| {
        if let Some(v) = o.borrow().props.get(slot).map(|p| p.value()) {
            set_data(res, k, v);
        }
        let _ = i;
    };
    put(i, &res, "locale", "__dtf_locale");
    put(i, &res, "calendar", "__dtf_ca");
    put(i, &res, "numberingSystem", "__dtf_nu");
    put(i, &res, "timeZone", "__dtf_tz");
    // hourCycle/hour12 are resolved internally for every formatter but only surface in
    // resolvedOptions when the resolved pattern actually shows an hour.
    if matches!(
        o.borrow().props.get("__dtf_hourshown").map(|p| p.value()),
        Some(Value::Bool(true))
    ) {
        put(i, &res, "hourCycle", "__dtf_hourcycle");
        put(i, &res, "hour12", "__dtf_hour12");
    }
    put(i, &res, "weekday", "__dtf_weekday");
    put(i, &res, "era", "__dtf_era");
    put(i, &res, "year", "__dtf_year");
    let adjusted_month = match (
        o.borrow().props.get("__dtf_locale").map(|p| p.value()),
        o.borrow().props.get("__dtf_ca").map(|p| p.value()),
    ) {
        (Some(Value::Str(tag)), Some(Value::Str(cal))) if cal.as_str() == "gregory" => {
            let field = |key| match o.borrow().props.get(key).map(|p| p.value()) {
                Some(Value::Str(value)) => Some(value.to_string()),
                _ => None,
            };
            localized::lookup(&tag).is_some_and(|data| {
                localized::month_falls_back_to_numeric(
                    data,
                    &localized::Components {
                        weekday: field("__dtf_weekday").as_deref(),
                        era: field("__dtf_era").as_deref(),
                        year: field("__dtf_year").as_deref(),
                        month: field("__dtf_month").as_deref(),
                        day: field("__dtf_day").as_deref(),
                    },
                )
            })
        }
        _ => false,
    };
    if adjusted_month {
        set_data(&res, "month", Value::str("2-digit"));
    } else {
        put(i, &res, "month", "__dtf_month");
    }
    put(i, &res, "day", "__dtf_day");
    put(i, &res, "dayPeriod", "__dtf_dayperiod");
    put(i, &res, "hour", "__dtf_hour");
    put(i, &res, "minute", "__dtf_minute");
    put(i, &res, "second", "__dtf_second");
    put(i, &res, "fractionalSecondDigits", "__dtf_fracsec");
    put(i, &res, "timeZoneName", "__dtf_tzname");
    put(i, &res, "dateStyle", "__dtf_datestyle");
    put(i, &res, "timeStyle", "__dtf_timestyle");
    Ok(Value::Obj(res))
}
