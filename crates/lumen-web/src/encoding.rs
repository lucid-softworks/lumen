use lumen_host::{Ctx, Value};

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(crate) fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = u32::from_be_bytes([0, b[0], b[1], b[2]]);
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

pub fn encode_into(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let [Value::Str(src), dest, ..] = args else {
        return Err(ctx.make_error("TypeError", "expected a string and Uint8Array"));
    };
    ctx.write_utf8_prefix(dest, src.as_str())
}

pub fn btoa(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let Some(Value::Str(input)) = args.first() else {
        return Err(ctx.make_error("TypeError", "expected a string"));
    };
    let input = input.as_str();
    if input.is_ascii() {
        return Ok(Value::from_string(base64(input.as_bytes())));
    }
    let mut bytes = Vec::with_capacity(input.len());
    for c in input.chars() {
        let Ok(byte) = u8::try_from(c) else {
            return Ok(Value::Null);
        };
        bytes.push(byte);
    }
    Ok(Value::from_string(base64(&bytes)))
}

/// Forgiving Base64 for the web. Unlike Buffer, reject URL digits, interior
/// padding and non-alphabet characters. JS supplies the two DOMException messages.
pub fn atob(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let Some(Value::Str(input)) = args.first() else {
        return Err(ctx.make_error("TypeError", "expected a string"));
    };
    let mut output = String::with_capacity(input.as_str().len());
    let mut bits = 0u16;
    let mut pending = 0;
    let mut padding = 0;
    for byte in input.as_str().bytes() {
        let digit = match byte {
            b' ' | b'\t' | b'\n' | b'\r' | 12 => continue,
            b'=' if padding < 2 => {
                padding += 1;
                continue;
            }
            _ if padding != 0 => return Ok(Value::Null),
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Ok(Value::Null),
        };
        bits = (bits << 6) | u16::from(digit);
        pending += 6;
        if pending >= 8 {
            pending -= 8;
            output.push(char::from((bits >> pending) as u8));
        }
    }
    // Two or three digits in the final quartet leave four or two unused bits.
    if padding != 0 && pending != padding * 2 {
        return Ok(Value::Null);
    }
    if pending == 6 {
        return Ok(Value::Undefined);
    }
    Ok(Value::from_string(output))
}
