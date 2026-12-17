//! Unbox polynomial recurrences and optional sums of their quotients. Prove
//! the entire range before running so intermediate JS BigInts remain exact.
use super::Op;

#[derive(Clone, Copy, Default)]
struct Polynomial {
    square: i128,
    linear: i128,
    constant: i128,
}

impl Polynomial {
    fn add(self, rhs: Self) -> Option<Self> {
        Some(Self {
            square: self.square.checked_add(rhs.square)?,
            linear: self.linear.checked_add(rhs.linear)?,
            constant: self.constant.checked_add(rhs.constant)?,
        })
    }

    fn scale(self, k: i128) -> Option<Self> {
        Some(Self {
            square: self.square.checked_mul(k)?,
            linear: self.linear.checked_mul(k)?,
            constant: self.constant.checked_mul(k)?,
        })
    }

    fn mul(self, rhs: Self) -> Option<Self> {
        if rhs.square == 0 && rhs.linear == 0 {
            return self.scale(rhs.constant);
        }
        if self.square == 0 && self.linear == 0 {
            return rhs.scale(self.constant);
        }
        if self.square != 0 || rhs.square != 0 {
            return None;
        }
        Some(Self {
            square: self.linear.checked_mul(rhs.linear)?,
            linear: self
                .linear
                .checked_mul(rhs.constant)?
                .checked_add(self.constant.checked_mul(rhs.linear)?)?,
            constant: self.constant.checked_mul(rhs.constant)?,
        })
    }
}

// For x < 2^63 and 2^s <= d < 2^(s+1), rounding 2^(64+s)/d up
// introduces less than 1/d error in x/d. Truncation is therefore exact.
#[derive(Clone, Copy)]
struct Divisor {
    d: u64,
    reciprocal: u64,
    shift: u32,
}

impl Divisor {
    fn new(d: u64) -> Self {
        let shift = d.ilog2();
        let reciprocal = (1u128 << (64 + shift)).div_ceil(d as u128) as u64;
        Self {
            d,
            reciprocal,
            shift,
        }
    }

    #[inline(always)]
    fn quotient(&self, x: u64) -> u64 {
        let high = if self.reciprocal == 0 {
            x
        } else {
            ((x as u128 * self.reciprocal as u128) >> 64) as u64
        };
        high >> self.shift
    }

    #[inline(always)]
    fn rem(&self, x: u64) -> u64 {
        x - self.quotient(x) * self.d
    }
}

// Apply powers of an affine map by composition. The reduction is exact
// for unsigned inputs, with or without a positive modulus.
#[inline]
fn repeat(
    mut a: u64,
    mut b: u64,
    mut n: u32,
    mut x: u64,
    reduce: impl Fn(u64, u64, u64) -> Option<u64>,
) -> Option<u64> {
    while n != 0 {
        if n & 1 != 0 {
            x = reduce(a, x, b)?;
        }
        n >>= 1;
        if n != 0 {
            b = reduce(a, b, b)?;
            a = reduce(a, a, 0)?;
        }
    }
    Some(x)
}

pub(crate) struct Plan {
    pub(super) head: usize,
    pub(super) acc: u16,
    pub(super) sum: Option<u16>,
    polynomial: Polynomial,
    reduce: Option<Divisor>,
    quotient: Option<Divisor>,
    negate: bool,
}

impl Plan {
    pub(super) fn parse(
        head: usize,
        expr: &[Op],
        acc: u16,
        operand: impl Fn(&Op) -> Option<i128>,
        sum: Option<(u16, i64)>,
    ) -> Option<Self> {
        let (expr, modulus) = match expr {
            [body @ .., divisor, Op::Mod] => (
                body,
                Some(
                    u64::try_from(operand(divisor)?.unsigned_abs())
                        .ok()
                        .filter(|d| *d != 0)?,
                ),
            ),
            _ => (expr, None),
        };
        let mut stack = [Polynomial::default(); 8];
        let mut depth: usize = 0;
        for op in expr {
            let value = match *op {
                Op::LoadLocal(s) if s == acc => Polynomial {
                    linear: 1,
                    ..Polynomial::default()
                },
                Op::Neg => {
                    depth = depth.checked_sub(1)?;
                    stack[depth].scale(-1)?
                }
                Op::Add | Op::Sub | Op::Mul => {
                    depth = depth.checked_sub(2)?;
                    let (a, b) = (stack[depth], stack[depth + 1]);
                    match op {
                        Op::Add => a.add(b)?,
                        Op::Sub => a.add(b.scale(-1)?)?,
                        _ => a.mul(b)?,
                    }
                }
                _ => Polynomial {
                    constant: operand(op)?,
                    ..Polynomial::default()
                },
            };
            *stack.get_mut(depth)? = value;
            depth += 1;
        }
        if depth != 1 {
            return None;
        }
        Some(Self {
            head,
            acc,
            sum: sum.map(|(s, _)| s),
            polynomial: stack[0],
            reduce: modulus.map(Divisor::new),
            quotient: sum.map(|(_, k)| Divisor::new(k.unsigned_abs())),
            negate: sum.is_some_and(|(_, k)| k < 0),
        })
    }

    pub(super) fn evaluate(&self, input: i128, count: u32) -> Option<(i128, i128)> {
        let Polynomial {
            square,
            linear,
            constant,
        } = self.polynomial;
        // Composition modulo d requires nonnegative dividends at every step.
        if square == 0 && linear >= 0 && constant >= 0 && input >= 0 && self.sum.is_none() {
            let a = u64::try_from(linear).ok()?;
            let b = u64::try_from(constant).ok()?;
            let x = u64::try_from(input).ok()?;
            let result = match self.reduce {
                // Squaring coefficients bounded by 31 bits never reaches
                // 2^63, even after adding the constant term.
                Some(d) if (a | b | x | d.d) < (1 << 31) => {
                    repeat(a, b, count, x, |a, b, c| Some(d.rem(a * b + c)))?
                }
                Some(d) => repeat(a, b, count, x, |a, b, c| {
                    Some(((a as u128 * b as u128 + c as u128) % d.d as u128) as u64)
                })?,
                None => repeat(a, b, count, x, |a, b, c| a.checked_mul(b)?.checked_add(c))?,
            };
            return Some((result as i128, 0));
        }
        let reduce = self.reduce?;
        let d = reduce.d;
        if count > 1 << 20 {
            return None;
        }
        let bound = input.unsigned_abs().max((d - 1) as u128);
        let limit = square
            .unsigned_abs()
            .checked_mul(bound)?
            .checked_add(linear.unsigned_abs())?
            .checked_mul(bound)?
            .checked_add(constant.unsigned_abs())?;
        if limit > i64::MAX as u128 || bound > i64::MAX as u128 {
            return None;
        }

        if square >= 0 && linear == 0 && constant >= 0 && self.sum.is_none() {
            let mut x = input.unsigned_abs() as u64;
            if square == 1 {
                for _ in 0..count {
                    x = reduce.rem(x * x + constant as u64);
                }
            } else {
                for _ in 0..count {
                    x = reduce.rem(square as u64 * x * x + constant as u64);
                }
            }
            return Some((x as i128, 0));
        }
        let mut x = input as i64;
        let mut sum = 0i128;
        let divisor = self.quotient;
        // At smaller ranges the reciprocal fits a signed word with one
        // fewer fractional bit. Negative products round down, including exact
        // multiples (the reciprocal is strictly rounded up), so add one back.
        if square == 0 && limit < (1 << 62) && d <= u32::MAX as u64 && !d.is_power_of_two() {
            let shift = reduce.shift - 1;
            let mul = reduce.reciprocal.div_ceil(2) as i64;
            let mut total = 0i64;
            for _ in 0..count {
                let y = linear as i64 * x + constant as i64;
                let high = ((y as i128 * mul as i128) >> 64) as i64;
                let q = (high >> shift) - (y >> 63);
                x = y - q * d as i64;
                if let Some(divisor) = &divisor {
                    let term = divisor.quotient(x.unsigned_abs()) as i64;
                    total += if x < 0 { -term } else { term };
                }
            }
            return Some((x as i128, if self.negate { -total } else { total } as i128));
        }
        for _ in 0..count {
            let y = (square as i64 * x + linear as i64) * x + constant as i64;
            let r = reduce.rem(y.unsigned_abs()) as i64;
            x = if y < 0 { -r } else { r };
            if let Some(q) = &divisor {
                let term = q.quotient(r as u64) as i128;
                sum += if x < 0 { -term } else { term };
            }
        }
        Some((x as i128, if self.negate { -sum } else { sum }))
    }
}

#[test]
fn reciprocal_quotients_at_integer_boundaries() {
    let max = i64::MAX as u64;
    for shift in 0..=63 {
        let power = 1u64 << shift;
        for d in [power.saturating_sub(1).max(1), power, power + 1] {
            let div = Divisor::new(d);
            let multiple = max / d * d;
            for x in [
                0,
                1,
                d - 1,
                d,
                d + 1,
                multiple.saturating_sub(1),
                multiple,
                max,
            ] {
                if x <= max {
                    assert_eq!(div.quotient(x), x / d, "{x} / {d}");
                    assert_eq!(div.rem(x), x % d, "{x} % {d}");
                }
            }
        }
    }
}
