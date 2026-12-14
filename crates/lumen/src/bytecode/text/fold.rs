//! Strength-reduce integer affine recurrences over UTF-16 units. Derive
//! coefficients from the arithmetic expression and prove all intermediate
//! values are exact doubles before using wrapping integer arithmetic.
use super::*;
#[derive(Clone, Copy)]
pub(super) struct Fold {
    input: u16,
    index: u16,
    acc: u16,
    terms: [i32; 3],
    end: usize,
}
impl Fold {
    pub(super) fn execute(self, text: &[u16], slots: &mut [V]) -> Option<usize> {
        let s = slots[self.input as usize].string()?;
        let start = slots[self.index as usize].int()? as usize;
        let [a, b, c] = self.terms;
        let mut result = slots[self.acc as usize].int()?;
        // Evaluate independent residues in parallel and combine them in order.
        let mut chunks = text[s.range()].get(start..)?.chunks_exact(8);
        let stride = a.wrapping_pow(8);
        let mut lanes = [0i32; 8];
        lanes[7] = result;
        for group in chunks.by_ref() {
            for k in 0..8 {
                lanes[k] = lanes[k]
                    .wrapping_mul(stride)
                    .wrapping_add((group[k] as i32).wrapping_mul(b))
                    .wrapping_add(c);
            }
        }
        result = lanes
            .iter()
            .fold(0i32, |x, y| x.wrapping_mul(a).wrapping_add(*y));
        for &unit in chunks.remainder() {
            result = result
                .wrapping_mul(a)
                .wrapping_add((unit as i32).wrapping_mul(b))
                .wrapping_add(c);
        }
        slots[self.acc as usize] = V::integer(result);
        slots[self.index as usize] = V::integer(s.len() as i32);
        Some(self.end)
    }
}
pub(super) fn compile(c: &Chunk, head: usize, back: usize) -> Option<Fold> {
    let [Op::LoadLocal(index), Op::GetPropLocal(input, name, _), Op::Lt, Op::JumpIfFalse(end), body @ .., Op::BitOr, Op::StoreLocal(acc), Op::UpdateLocal(step, UpdKind::IncDiscard)] =
        &c.ops[head..back]
    else {
        return None;
    };
    if index != step
        || index == acc
        || input == acc
        || input == index
        || &*c.names[*name as usize] != "length"
        || *end as usize != back + 1
    {
        return None;
    }
    let mut stack = Vec::<[i32; 3]>::new();
    let mut rest = body;
    while let Some((op, tail)) = rest.split_first() {
        rest = tail;
        let terms = match *op {
            Op::Const(k) => {
                let Value::Num(n) = c.consts[k as usize] else {
                    return None;
                };
                if n as i32 as f64 != n {
                    return None;
                }
                [0, 0, n as i32]
            }
            Op::LoadLocal(s) if s == *acc => [1, 0, 0],
            Op::LoadLocal(s) if s == *input => {
                let [Op::GetMethod(m, _), Op::LoadLocal(k), Op::CallWithThis(1, _), tail @ ..] =
                    rest
                else {
                    return None;
                };
                if k != index || &*c.names[*m as usize] != "charCodeAt" {
                    return None;
                }
                rest = tail;
                [0, 1, 0]
            }
            Op::Add | Op::Sub | Op::Mul => {
                let y = stack.pop()?;
                let x = stack.pop()?;
                let mut z = [0; 3];
                for k in 0..3 {
                    z[k] = match op {
                        Op::Add => x[k].checked_add(y[k])?,
                        Op::Sub => x[k].checked_sub(y[k])?,
                        _ if y[..2] == [0, 0] => x[k].checked_mul(y[2])?,
                        _ if x[..2] == [0, 0] => y[k].checked_mul(x[2])?,
                        _ => return None,
                    };
                }
                z
            }
            _ => return None,
        };
        let [x, y, z] = terms.map(|v| (v as i64).abs());
        if x * (1 << 31) + y * 65535 + z >= (1 << 53) {
            return None;
        }
        stack.push(terms);
    }
    let [terms, [0, 0, 0]] = stack.as_slice() else {
        return None;
    };
    Some(Fold {
        input: *input,
        index: *index,
        acc: *acc,
        terms: *terms,
        end: *end as usize,
    })
}
