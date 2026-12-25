//! Split out of builtins/mod.rs (behavior-preserving move).

use super::*;

pub(crate) fn nf_math_imul(i: &mut Interp, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let x = to_uint32(ab(i.to_number(&arg(args, 0)))?) as i32;
    let y = to_uint32(ab(i.to_number(&arg(args, 1)))?) as i32;
    Ok(Value::Num(x.wrapping_mul(y) as f64))
}

pub(crate) fn nf_math_sqrt(i: &mut Interp, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let x = ab(i.to_number(&arg(args, 0)))?;
    Ok(Value::Num(x.sqrt()))
}

pub(crate) fn nf_math_random(_: &mut Interp, _: Value, _: &[Value]) -> Result<Value, Value> {
    Ok(Value::Num(next_random()))
}

pub(super) fn install_math(it: &mut Interp) {
    let math = it.new_object();
    // The Math constants are { writable:false, enumerable:false, configurable:false }.
    for (name, val) in [
        ("E", std::f64::consts::E),
        ("LN10", std::f64::consts::LN_10),
        ("LN2", std::f64::consts::LN_2),
        ("LOG10E", std::f64::consts::LOG10_E),
        ("LOG2E", std::f64::consts::LOG2_E),
        ("PI", std::f64::consts::PI),
        ("SQRT1_2", std::f64::consts::FRAC_1_SQRT_2),
        ("SQRT2", std::f64::consts::SQRT_2),
    ] {
        math.borrow_mut()
            .props
            .insert(name, Property::data(Value::Num(val), false, false, false));
    }
    // Math[@@toStringTag] = "Math" (non-writable, non-enumerable, configurable).
    if let Some(key) = well_known_key(it, "toStringTag") {
        math.borrow_mut()
            .props
            .insert(key, Property::data(Value::str("Math"), false, false, true));
    }
    macro_rules! unary {
        ($name:expr, $f:expr) => {
            it.def_method(&math, $name, 1, |i, _t, a| {
                let x = match a.first() {
                    Some(Value::Num(x)) => *x,
                    _ => ab(i.to_number(&arg(a, 0)))?,
                };
                Ok(Value::Num($f(x)))
            });
        };
    }
    it.def_method(&math, "abs", 1, nf_math_abs);
    it.def_method(&math, "floor", 1, nf_math_floor);
    it.def_method(&math, "ceil", 1, nf_math_ceil);
    // Math.round ties toward +Inf and keeps a negative sign for [-0.5, 0). Computed from floor(x)
    // (not floor(x + 0.5), which wrongly rounds up e.g. 0.5 - ε/4 and some large odd integers).
    unary!("round", |x: f64| {
        if x.is_nan() || x.is_infinite() || x == 0.0 {
            x
        } else {
            let f = x.floor();
            let r = if x - f >= 0.5 { f + 1.0 } else { f };
            if r == 0.0 && x < 0.0 {
                -0.0
            } else {
                r
            }
        }
    });
    it.def_method(&math, "trunc", 1, nf_math_trunc);
    it.def_method(&math, "sqrt", 1, nf_math_sqrt);
    it.def_method(&math, "cbrt", 1, nf_math_cbrt);
    unary!("sign", |x: f64| if x.is_nan() || x == 0.0 {
        x
    } else {
        x.signum()
    });
    unary!("expm1", f64::exp_m1);
    unary!("log1p", f64::ln_1p);
    it.def_method(&math, "sinh", 1, nf_math_sinh);
    it.def_method(&math, "cosh", 1, nf_math_cosh);
    it.def_method(&math, "tanh", 1, nf_math_tanh);
    it.def_method(&math, "asinh", 1, nf_math_asinh);
    it.def_method(&math, "acosh", 1, nf_math_acosh);
    // fdlibm atanh — the platform libm loses ~400 ulp near |x| = 1; log1p keeps it exact.
    unary!("atanh", |x: f64| {
        let ax = x.abs();
        if ax > 1.0 {
            return f64::NAN;
        }
        let t = if ax < 0.5 {
            let t = ax + ax;
            0.5 * (t + t * ax / (1.0 - ax)).ln_1p()
        } else {
            0.5 * ((ax + ax) / (1.0 - ax)).ln_1p()
        };
        if x < 0.0 {
            -t
        } else if x == 0.0 {
            x
        } else {
            t
        }
    });
    unary!("fround", |x: f64| x as f32 as f64);
    unary!(
        "f16round",
        |x: f64| crate::value::f16_to_f32(crate::value::f64_to_f16(x)) as f64
    );
    unary!("clz32", |x: f64| (to_uint32(x)).leading_zeros() as f64);
    it.def_method(&math, "sumPrecise", 1, |i, _t, a| {
        // Iterate the argument, requiring every element to be a Number; compute the correctly
        // rounded sum. Infinities dominate (mixed signs → NaN), any NaN → NaN, empty → -0.
        let (iter, next) = ab(i.get_iterator(&arg(a, 0)))?;
        let mut finite: Vec<f64> = Vec::new();
        let (mut pos_inf, mut neg_inf, mut nan) = (false, false, false);
        loop {
            let item = match ab(i.iterator_step(&iter, &next))? {
                Some(v) => v,
                None => break,
            };
            match item {
                Value::Num(n) => {
                    if n.is_nan() {
                        nan = true;
                    } else if n.is_infinite() {
                        if n > 0.0 {
                            pos_inf = true;
                        } else {
                            neg_inf = true;
                        }
                    } else {
                        finite.push(n);
                    }
                }
                _ => {
                    i.iterator_close(&iter);
                    return Err(i.make_error("TypeError", "Math.sumPrecise: not a number"));
                }
            }
        }
        let result = if pos_inf && neg_inf || nan {
            f64::NAN
        } else if pos_inf {
            f64::INFINITY
        } else if neg_inf {
            f64::NEG_INFINITY
        } else if finite.is_empty() {
            -0.0
        } else {
            let s = fsum_exact(&finite);
            if s.is_finite() {
                s
            } else {
                // The exact-summation partials transiently overflowed. Retry on values scaled by a
                // power of two (exact, so the correctly-rounded result is unchanged) centred near
                // 2^500, then scale back — a genuine overflow re-materialises as ±Infinity.
                let max_abs = finite.iter().map(|x| x.abs()).fold(0.0_f64, f64::max);
                let scale_exp = max_abs.log2().floor() as i32 - 500;
                let down = 2f64.powi(-scale_exp);
                let up = 2f64.powi(scale_exp);
                let scaled: Vec<f64> = finite.iter().map(|&x| x * down).collect();
                fsum_exact(&scaled) * up
            }
        };
        Ok(Value::Num(result))
    });
    it.def_method(&math, "hypot", 2, |i, _t, a| {
        // Coerce every argument (in order), then: any infinite operand yields +Infinity (even
        // alongside a NaN), otherwise any NaN yields NaN, otherwise the Euclidean norm.
        // Accumulate normalized squares. A power-of-two scale keeps changes of units
        // exact for normal values, including when rescaling the compensation.
        let mut scale = f64::MIN_POSITIVE;
        let mut sum = 0.0_f64;
        let mut error = 0.0;
        let mut any_inf = false;
        let mut any_nan = false;
        for v in a {
            let n = ab(i.to_number(v))?.abs();
            if n.is_infinite() {
                any_inf = true;
            } else if n.is_nan() {
                any_nan = true;
            } else if n != 0.0 {
                if n >= 2.0 * scale {
                    // Clear the fraction bits to get the power of two at or below n.
                    let next_scale = f64::from_bits(n.to_bits() & (0x7ff << 52));
                    let shift = scale / next_scale;
                    sum = sum * shift * shift;
                    error = error * shift * shift;
                    scale = next_scale;
                }
                let ratio = n / scale;
                // Kahan summation carries each addition's rounding error to the next.
                let term = ratio * ratio - error;
                let next = sum + term;
                error = (next - sum) - term;
                sum = next;
            }
        }
        Ok(Value::Num(if any_inf {
            f64::INFINITY
        } else if any_nan {
            f64::NAN
        } else {
            scale * sum.sqrt()
        }))
    });
    it.def_method(&math, "imul", 2, nf_math_imul);
    it.def_method(&math, "random", 0, nf_math_random);
    it.def_method(&math, "log", 1, nf_math_log);
    it.def_method(&math, "log2", 1, nf_math_log2);
    it.def_method(&math, "log10", 1, nf_math_log10);
    it.def_method(&math, "exp", 1, nf_math_exp);
    it.def_method(&math, "sin", 1, nf_math_sin);
    it.def_method(&math, "cos", 1, nf_math_cos);
    it.def_method(&math, "tan", 1, nf_math_tan);
    it.def_method(&math, "atan", 1, nf_math_atan);
    it.def_method(&math, "asin", 1, nf_math_asin);
    it.def_method(&math, "acos", 1, nf_math_acos);
    it.def_method(&math, "pow", 2, nf_math_pow);
    it.def_method(&math, "atan2", 2, nf_math_atan2);
    it.def_method(&math, "max", 2, nf_math_max);
    it.def_method(&math, "min", 2, |i, _t, a| {
        let mut nums = Vec::with_capacity(a.len());
        for v in a {
            nums.push(ab(i.to_number(v))?);
        }
        let mut m = f64::INFINITY;
        for &n in &nums {
            if n.is_nan() {
                return Ok(Value::Num(f64::NAN));
            }
            if n < m || (n == 0.0 && m == 0.0 && n.is_sign_negative() && m.is_sign_positive()) {
                m = n;
            }
        }
        Ok(Value::Num(m))
    });
    set_to_string_tag(it, &math, "Math");
    set_builtin(&it.global, "Math", Value::Obj(math));
}

/// Correctly-rounded sum of finite f64s, via Shewchuk's nonoverlapping-partials algorithm with
/// CPython's final round-half-to-even step (the `math.fsum` algorithm).
fn fsum_exact(values: &[f64]) -> f64 {
    let mut partials: Vec<f64> = Vec::new();
    for &xi in values {
        let mut x = xi;
        let mut i = 0;
        for j in 0..partials.len() {
            let mut y = partials[j];
            if x.abs() < y.abs() {
                std::mem::swap(&mut x, &mut y);
            }
            let hi = x + y;
            let lo = y - (hi - x);
            if lo != 0.0 {
                partials[i] = lo;
                i += 1;
            }
            x = hi;
        }
        partials.truncate(i);
        partials.push(x);
    }
    let n = partials.len();
    if n == 0 {
        return 0.0;
    }
    let mut hi = partials[n - 1];
    let mut lo = 0.0;
    let mut idx = n - 1;
    while idx > 0 {
        idx -= 1;
        let x = hi;
        let y = partials[idx];
        hi = x + y;
        lo = y - (hi - x);
        if lo != 0.0 {
            break;
        }
    }
    // Round half to even: nudge when the residual and the next partial agree in sign.
    if idx > 0 && ((lo < 0.0 && partials[idx - 1] < 0.0) || (lo > 0.0 && partials[idx - 1] > 0.0)) {
        let y = lo * 2.0;
        let x = hi + y;
        if y == x - hi {
            hi = x;
        }
    }
    hi
}

pub(crate) fn nf_math_atan2(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    Ok(Value::Num(
        ab(i.to_number(&arg(a, 0)))?.atan2(ab(i.to_number(&arg(a, 1)))?),
    ))
}

pub(crate) fn nf_math_pow(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let base = ab(i.to_number(&arg(a, 0)))?;
    let exp = ab(i.to_number(&arg(a, 1)))?;
    // Number::exponentiate special cases Rust's powf doesn't share: a NaN exponent is NaN even
    // for base 1, and a base of ±1 with an infinite exponent is NaN.
    let r = if exp.is_nan() || (base.abs() == 1.0 && exp.is_infinite()) {
        f64::NAN
    } else {
        base.powf(exp)
    };
    Ok(Value::Num(r))
}

pub(crate) fn nf_math_max(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    if let [Value::Num(x), Value::Num(y)] = a {
        // Equal zeros must prefer +0 even when the other operand is -0.
        let result = if x.is_nan() || y.is_nan() {
            f64::NAN
        } else if x > y || (*x == 0.0 && *y == 0.0 && x.is_sign_positive()) {
            *x
        } else {
            *y
        };
        return Ok(Value::Num(result));
    }
    let mut m = f64::NEG_INFINITY;
    for v in a {
        // Keep coercing left to right after NaN: a later conversion can throw.
        let n = ab(i.to_number(v))?;
        if n > m || (n == 0.0 && m == 0.0 && n.is_sign_positive() && m.is_sign_negative()) {
            m = n;
        } else if n.is_nan() {
            m = f64::NAN;
        }
    }
    Ok(Value::Num(m))
}

pub(crate) fn nf_math_floor(i: &mut Interp, _t: Value, a: &[Value]) -> Result<Value, Value> {
    Ok(Value::Num(ab(i.to_number(&arg(a, 0)))?.floor()))
}

// Keep the ordinary entry and the JIT's primitive operation in one
// definition. The cache records a scalar tag only for a known native
// function, independent of its property name or current receiver.
macro_rules! scalar_methods {
    ($($vis:vis $entry:ident => $op:ident,)+) => {
        $(
            $vis fn $entry(i: &mut Interp, _this: Value, args: &[Value]) -> Result<Value, Value> {
                let n = match args.first() {
                    Some(Value::Num(n)) => *n,
                    _ => ab(i.to_number(&arg(args, 0)))?,
                };
                Ok(Value::Num(n.$op()))
            }
        )+

        #[cfg(lumen_jit)]
        pub(crate) mod scalar {
            use super::*;

            pub(crate) const BASE: u8 = 32;

            #[allow(non_camel_case_types)]
            #[repr(u8)]
            enum Tag {
                Decimal = BASE,
                Floor,
                $($entry,)+
            }

            pub(crate) const FLOOR: u8 = Tag::Floor as u8;

            pub(crate) fn identify(native: usize) -> Option<u8> {
                if native == globals::nf_parse_int as *const () as usize {
                    return Some(Tag::Decimal as u8);
                }
                if native == nf_math_floor as *const () as usize {
                    return Some(Tag::Floor as u8);
                }
                $(
                    if native == $entry as *const () as usize {
                        return Some(Tag::$entry as u8);
                    }
                )+
                None
            }

            // Only pure unary Math operations can run in a numeric fill.
            // Other scalar tags can have different coercion or exit rules.
            #[cfg(lumen_arm64)]
            type Unary = extern "C" fn(f64) -> f64;
            #[cfg(lumen_x64)]
            type Unary = extern "sysv64" fn(f64) -> f64;
            pub(crate) fn unary_intrinsic(native: usize) -> Option<Unary> {
                $(
                    if native == $entry as *const () as usize {
                        #[cfg(lumen_arm64)]
                        extern "C" fn apply(n:f64)->f64 { n.$op() }
                        #[cfg(lumen_x64)]
                        extern "sysv64" fn apply(n: f64) -> f64 {
                            n.$op()
                        }
                        return Some(apply);
                    }
                )+
                None
            }

            pub(crate) fn evaluate(tag: u8, n: f64) -> Option<f64> {
                match tag {
                    t if t == Tag::Decimal as u8 => globals::decimal_prefix(n),
                    t if t == Tag::Floor as u8 => Some(n.floor()),
                    $(t if t == Tag::$entry as u8 => Some(n.$op()),)+
                    _ => None,
                }
            }
        }
    }
}
scalar_methods! {
    pub(crate) nf_math_abs => abs,
    nf_math_ceil => ceil,
    nf_math_trunc => trunc,
    pub(crate) nf_math_sin => sin,
    pub(crate) nf_math_cos => cos,
    nf_math_tan => tan,
    nf_math_atan => atan,
    nf_math_asin => asin,
    nf_math_acos => acos,
    nf_math_cbrt => cbrt,
    nf_math_exp => exp,
    nf_math_log => ln,
    nf_math_log2 => log2,
    nf_math_log10 => log10,
    nf_math_sinh => sinh,
    nf_math_cosh => cosh,
    nf_math_tanh => tanh,
    nf_math_asinh => asinh,
    nf_math_acosh => acosh,
}
