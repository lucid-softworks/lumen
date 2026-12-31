//! Split out of builtins/mod.rs (behavior-preserving move).

use super::*;

pub(super) fn install_globals(it: &mut Interp) {
    // The test262 async harness ($DONE) reports completion via `print`; route it to the console.
    global_fn(it, "print", 1, |i, _t, a| {
        let s = ab(i.to_string(&arg(a, 0)))?;
        i.console.push(s.to_string());
        Ok(Value::Undefined)
    });
    global_fn(it, "parseInt", 2, nf_parse_int);
    global_fn(it, "parseFloat", 1, |i, _t, a| {
        let s = ab(i.to_string(&arg(a, 0)))?;
        Ok(Value::Num(parse_float(&s)))
    });
    // Number.parseInt / Number.parseFloat are the same functions as the globals.
    if let Some(num) = it.global.borrow().props.get("Number").map(|p| p.value()) {
        let pi = it.global.borrow().props.get("parseInt").map(|p| p.value());
        let pf = it
            .global
            .borrow()
            .props
            .get("parseFloat")
            .map(|p| p.value());
        if let (Value::Obj(n), Some(pi), Some(pf)) = (num, pi, pf) {
            n.borrow_mut()
                .props
                .insert("parseInt", Property::builtin(pi));
            n.borrow_mut()
                .props
                .insert("parseFloat", Property::builtin(pf));
        }
    }
    global_fn(it, "isNaN", 1, |i, _t, a| {
        Ok(Value::Bool(ab(i.to_number(&arg(a, 0)))?.is_nan()))
    });
    global_fn(it, "isFinite", 1, |i, _t, a| {
        Ok(Value::Bool(ab(i.to_number(&arg(a, 0)))?.is_finite()))
    });
    // Annex B escape/unescape.
    global_fn(it, "escape", 1, |i, _t, a| {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        let s = ab(i.to_string(&arg(a, 0)))?;
        let mut out = String::with_capacity(s.len());
        for c in crate::jstr::units(&s) {
            let ch = c as u32;
            let keep = c < 128 && {
                let a = ch as u8 as char;
                a.is_ascii_alphanumeric() || "@*_+-./".contains(a)
            };
            if keep {
                out.push(ch as u8 as char);
            } else if ch < 256 {
                out.push('%');
                out.push(HEX[(ch >> 4) as usize] as char);
                out.push(HEX[(ch & 0x0f) as usize] as char);
            } else {
                out.push('%');
                out.push('u');
                out.push(HEX[((ch >> 12) & 0x0f) as usize] as char);
                out.push(HEX[((ch >> 8) & 0x0f) as usize] as char);
                out.push(HEX[((ch >> 4) & 0x0f) as usize] as char);
                out.push(HEX[(ch & 0x0f) as usize] as char);
            }
        }
        Ok(Value::from_string(out))
    });
    global_fn(it, "unescape", 1, |i, _t, a| {
        let s = ab(i.to_string(&arg(a, 0)))?;
        // Work on code units, so characters outside the BMP and lone surrogates pass through.
        let input = crate::jstr::units(&s);
        let hex = |digits: &[u16]| {
            digits.iter().try_fold(0u16, |value, unit| {
                let digit = char::from_u32(u32::from(*unit))?.to_digit(16)?;
                Some(value << 4 | digit as u16)
            })
        };
        let mut units: Vec<u16> = Vec::with_capacity(input.len());
        let mut k = 0;
        while k < input.len() {
            if input[k] == u16::from(b'%') {
                if input.get(k + 1) == Some(&u16::from(b'u')) {
                    if let Some(h) = input.get(k + 2..k + 6).and_then(hex) {
                        units.push(h);
                        k += 6;
                        continue;
                    }
                } else if let Some(h) = input.get(k + 1..k + 3).and_then(hex) {
                    units.push(h);
                    k += 3;
                    continue;
                }
            }
            units.push(input[k]);
            k += 1;
        }
        Ok(Value::from_string(crate::jstr::from_units(&units)))
    });
    global_fn(it, "encodeURIComponent", 1, |i, _t, a| {
        let s = ab(i.to_string(&arg(a, 0)))?;
        uri_encode(&s, "")
            .map(Value::from_string)
            .ok_or_else(|| i.make_error("URIError", "URI malformed"))
    });
    global_fn(it, "encodeURI", 1, |i, _t, a| {
        let s = ab(i.to_string(&arg(a, 0)))?;
        uri_encode(&s, ";,/?:@&=+$#")
            .map(Value::from_string)
            .ok_or_else(|| i.make_error("URIError", "URI malformed"))
    });
    global_fn(it, "decodeURIComponent", 1, |i, _t, a| {
        let s = ab(i.to_string(&arg(a, 0)))?;
        uri_decode(&s, "")
            .map(Value::from_string)
            .ok_or_else(|| i.make_error("URIError", "URI malformed"))
    });
    // decodeURI leaves escapes of the reservedSet (and '#') untouched.
    global_fn(it, "decodeURI", 1, |i, _t, a| {
        let s = ab(i.to_string(&arg(a, 0)))?;
        uri_decode(&s, ";/?:@&=+$,#")
            .map(Value::from_string)
            .ok_or_else(|| i.make_error("URIError", "URI malformed"))
    });

    // Indirect eval: runs in the global scope. (A *direct* `eval(...)` call is intercepted in
    // `eval_call` and run in the caller's scope; both share this same function object.)
    let eval_fn = it.make_native("eval", 1, |i, _this, args| {
        let code = match arg(args, 0) {
            Value::Str(s) => s,
            other => return Ok(other),
        };
        let env = i.global_env.clone();
        ab(i.perform_eval(&code, &env, false))
    });
    set_builtin(&it.global, "eval", Value::Obj(eval_fn.clone()));
    it.eval_fn = Some(eval_fn);
}

pub(super) fn install_console(it: &mut Interp) {
    let console = it.new_object();
    let log: NativeFn = |i, _t, a| {
        let parts: Result<Vec<String>, Value> = a
            .iter()
            .map(|v| ab(i.to_string(v)).map(|s| s.to_string()))
            .collect();
        i.console.push(parts?.join(" "));
        Ok(Value::Undefined)
    };
    for name in ["log", "info", "warn", "error", "debug"] {
        it.def_method(&console, name, 0, log);
    }
    set_builtin(&it.global, "console", Value::Obj(console));
}

fn parse_int(s: &str, mut radix: u32) -> f64 {
    if matches!(radix, 0 | 10) {
        if let Some(n) = crate::eval::short_decimal(s) {
            return n;
        }
    }
    let t = s.trim_matches(is_js_ws);
    let (neg, mut body) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    if radix == 0 {
        if let Some(rest) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
            radix = 16;
            body = rest;
        } else {
            radix = 10;
        }
    } else if radix == 16 {
        if let Some(rest) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
            body = rest;
        }
    }
    if !(2..=36).contains(&radix) {
        return f64::NAN;
    }
    // A decimal prefix with more than 15 digits can exceed the exact
    // integer range. Round once, not at each multiply and add. The prefix
    // is ASCII, so the byte count always ends on a UTF-8 boundary.
    if radix == 10 && body.len() > 15 {
        let end = body.bytes().take_while(u8::is_ascii_digit).count();
        let value = body[..end].parse::<f64>().unwrap_or(f64::NAN);
        return if neg { -value } else { value };
    }
    // The same applies to a radix that is a power of two.
    if radix.is_power_of_two() && body.len() > 10 {
        let end = body
            .bytes()
            .take_while(|b| (*b as char).is_digit(radix))
            .count();
        if end > 0 {
            let value = crate::eval::parse_power_of_two_radix(&body[..end], radix);
            return if neg { -value } else { value };
        }
    }
    let mut acc = 0.0;
    let mut any = false;
    for c in body.chars() {
        match c.to_digit(radix) {
            Some(d) => {
                acc = acc * radix as f64 + d as f64;
                any = true;
            }
            None => break,
        }
    }
    if !any {
        return f64::NAN;
    }
    if neg {
        -acc
    } else {
        acc
    }
}

fn parse_float(s: &str) -> f64 {
    // StrDecimalLiteral: optional sign, then "Infinity" or digits [. digits] [exponent]. Scan the
    // longest prefix that is itself a valid literal (so "1ex" -> 1, not NaN from "1e").
    let t = s.trim_start_matches(is_js_ws);
    let bytes = t.as_bytes();
    let mut pos = 0;
    let neg = match bytes.first() {
        Some(b'-') => {
            pos += 1;
            true
        }
        Some(b'+') => {
            pos += 1;
            false
        }
        _ => false,
    };
    if t[pos..].starts_with("Infinity") {
        return if neg {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    let mut digits = 0;
    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
        pos += 1;
        digits += 1;
    }
    if pos < bytes.len() && bytes[pos] == b'.' {
        pos += 1;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return f64::NAN;
    }
    // An exponent part only counts if at least one digit follows the marker (and optional sign).
    if pos < bytes.len() && matches!(bytes[pos], b'e' | b'E') {
        let mut ep = pos + 1;
        if ep < bytes.len() && matches!(bytes[ep], b'+' | b'-') {
            ep += 1;
        }
        let exp_start = ep;
        while ep < bytes.len() && bytes[ep].is_ascii_digit() {
            ep += 1;
        }
        if ep > exp_start {
            pos = ep;
        }
    }
    t[..pos].parse::<f64>().unwrap_or(f64::NAN)
}

pub(crate) fn decimal_prefix(x: f64) -> Option<f64> {
    // Fixed notation round-trips integral doubles. Negative zero alone
    // stringifies as "0", whereas a negative fraction retains its sign.
    if x == 0.0 {
        Some(0.0)
    } else if (1e-6..1e21).contains(&x.abs()) {
        Some(x.trunc())
    } else {
        None
    }
}

pub(crate) fn nf_parse_int(i: &mut Interp, _this: Value, a: &[Value]) -> Result<Value, Value> {
    if let [Value::Num(x), rest @ ..] = a {
        let decimal = match rest.first() {
            None | Some(Value::Undefined) => true,
            Some(Value::Num(r)) => matches!(to_uint32(*r), 0 | 10),
            _ => false,
        };
        if decimal {
            if let Some(n) = decimal_prefix(*x) {
                return Ok(Value::Num(n));
            }
        }
    }
    // Primitive strings are immutable, including across radix coercion.
    let owned;
    let s = if let Some(Value::Str(s)) = a.first() {
        s.as_str()
    } else {
        owned = ab(i.to_string(&arg(a, 0)))?;
        &owned
    };
    // The radix is ToUint32'd (wrapping), so e.g. 2^32+2 means radix 2 and Infinity means 0.
    let radix = match arg(a, 1) {
        Value::Undefined => 0,
        v => ab(i.to_uint32(&v))?,
    };
    Ok(Value::Num(parse_int(s, radix)))
}
