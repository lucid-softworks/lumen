//! Native byte operations for Node Buffer. JS handles overloads and argument errors.
use lumen_host::{
    engine_to_scalar_string, scalar_to_engine_string, string_from_utf16, string_utf16_units, Ctx,
    Value,
};

fn decode_base64(bytes: impl Iterator<Item = u8>, capacity: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(capacity / 4 * 3);
    let mut bits = 0u32;
    let mut count = 0;
    for byte in bytes {
        let digit = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        bits = (bits << 6) | digit as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    out
}

fn decode_hex(mut bytes: impl Iterator<Item = u8>, capacity: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(capacity / 2);
    let mut digit = || (bytes.next()? as char).to_digit(16);
    while let (Some(hi), Some(lo)) = (digit(), digit()) {
        out.push((hi * 16 + lo) as u8);
    }
    out
}

pub fn op_from_string(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let [Value::Str(source), Value::Str(enc)] = args else {
        return Err(ctx.make_error("TypeError", "expected string and encoding"));
    };
    let bytes = match enc.as_str() {
        "utf8" => engine_to_scalar_string(source).as_bytes().to_vec(),
        "utf16le" => string_utf16_units(source)
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect(),
        "latin1" | "ascii" if source.is_ascii() => source.as_bytes().to_vec(),
        "latin1" | "ascii" => string_utf16_units(source)
            .into_iter()
            .map(|u| u as u8)
            .collect(),
        // A code unit above 0xff is an invalid digit for both permissive decoders.
        "hex" if source.is_ascii() => decode_hex(source.bytes(), source.len()),
        "base64" | "base64url" if source.is_ascii() => decode_base64(source.bytes(), source.len()),
        "hex" | "base64" | "base64url" => {
            let units = string_utf16_units(source);
            let low = units.iter().map(|&u| u8::try_from(u).unwrap_or(0xff));
            if enc.as_str() == "hex" {
                decode_hex(low, units.len())
            } else {
                decode_base64(low, units.len())
            }
        }
        _ => return Ok(Value::Undefined),
    };
    ctx.make_owned_uint8array(bytes)
}

pub fn op_to_string(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let [view, Value::Str(enc)] = args else {
        return Err(ctx.make_error("TypeError", "expected bytes and encoding"));
    };
    let Some(bytes) = ctx.uint8array_bytes(view) else {
        return Err(ctx.make_error("TypeError", "expected Uint8Array"));
    };
    let text = match enc.as_str() {
        "utf8" => scalar_to_engine_string(String::from_utf8_lossy(&bytes).into_owned()),
        "latin1" => bytes.iter().copied().map(char::from).collect(),
        "ascii" => bytes.iter().map(|b| char::from(b & 127)).collect(),
        "utf16le" => {
            let units: Vec<_> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect();
            string_from_utf16(&units)
        }
        _ => return Ok(Value::Undefined),
    };
    Ok(Value::from_string(text))
}

pub fn op_byte_length(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let [Value::Str(source), Value::Str(enc)] = args else {
        return Err(ctx.make_error("TypeError", "expected string and encoding"));
    };
    let text = engine_to_scalar_string(source);
    let units = || {
        if text.is_ascii() {
            text.len()
        } else {
            text.encode_utf16().count()
        }
    };
    let len = match enc.as_str() {
        "latin1" | "ascii" => units(),
        "utf16le" => units() * 2,
        "hex" => units() / 2,
        // Node estimates decoded size without stripping whitespace or invalid digits.
        "base64" | "base64url" => {
            let padding = text
                .bytes()
                .rev()
                .take(2)
                .take_while(|&b| b == b'=')
                .count();
            (units() - padding) * 3 / 4
        }
        _ => text.len(),
    };
    Ok(Value::Num(len as f64))
}

pub fn op_validate(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let [view, Value::Bool(ascii)] = args else {
        return Err(ctx.make_error("TypeError", "expected bytes and validation mode"));
    };
    let Some(bytes) = ctx.uint8array_bytes(view) else {
        return Err(ctx.make_error("TypeError", "expected Uint8Array"));
    };
    Ok(Value::Bool(if *ascii {
        bytes.is_ascii()
    } else {
        std::str::from_utf8(&bytes).is_ok()
    }))
}

pub fn op_compare(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let [a, b, Value::Num(start_a), Value::Num(end_a), Value::Num(start_b), Value::Num(end_b)] =
        args
    else {
        return Err(ctx.make_error("TypeError", "expected two views and ranges"));
    };
    let (Some(a), Some(b)) = (ctx.uint8array_bytes(a), ctx.uint8array_bytes(b)) else {
        return Err(ctx.make_error("TypeError", "expected Uint8Arrays"));
    };
    fn range(bytes: &[u8], start: f64, end: f64) -> &[u8] {
        bytes
            .get(start as usize..(end as usize).min(bytes.len()))
            .unwrap_or_default()
    }
    let order = range(&a, *start_a, *end_a).cmp(range(&b, *start_b, *end_b));
    Ok(Value::Num(order as i8 as f64))
}

pub fn op_search(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let [buf, value, Value::Num(offset), Value::Bool(reverse), Value::Bool(wide), Value::Bool(string_needle)] =
        args
    else {
        return Err(ctx.make_error("TypeError", "expected views and search options"));
    };
    let (Some(buf), Some(value)) = (ctx.uint8array_bytes(buf), ctx.uint8array_bytes(value)) else {
        return Err(ctx.make_error("TypeError", "expected Uint8Arrays"));
    };
    let step = if *wide { 2 } else { 1 };
    let bytes = &buf[..buf.len() / step * step];
    let needle = &value[..value.len() / step * step];
    let mut from = *offset;
    // Node resolves negative offsets before dropping an odd trailing byte for binary needles.
    if from < 0.0 {
        from += if *string_needle {
            bytes.len()
        } else {
            buf.len()
        } as f64;
    }
    if value.is_empty() {
        return Ok(Value::Num(from.clamp(0.0, bytes.len() as f64)));
    }
    if needle.is_empty()
        || value.len() > bytes.len()
        || (*reverse && from < 0.0)
        || (!reverse && from + value.len() as f64 > bytes.len() as f64)
    {
        return Ok(Value::Num(-1.0));
    }
    let mut start = (from as usize).min(bytes.len() - needle.len());
    // Only a forward search for a string skips the character that an odd offset splits.
    if *string_needle && !*reverse {
        start = start.next_multiple_of(step);
    }
    let start = start / step * step;
    let found = if *reverse {
        (0..=start)
            .rev()
            .step_by(step)
            .find(|&i| bytes[i..].starts_with(needle))
    } else {
        (start..=bytes.len() - needle.len())
            .step_by(step)
            .find(|&i| bytes[i..].starts_with(needle))
    };
    Ok(Value::Num(found.map_or(-1.0, |i| i as f64)))
}
