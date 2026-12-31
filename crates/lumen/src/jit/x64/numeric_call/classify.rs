//! Partially evaluate short-circuit numeric predicates for byte-sized inputs.
//! An entry is usable only if that input reaches a boolean return without
//! touching any other binding or executing an observable operation.
use super::{Asm, Op, Source};

const RETRY: u8 = 2;

fn evaluate(
    chunk: &Source<'_>,
    start: usize,
    slot: u16,
    input: f64,
    exit: Option<usize>,
) -> Option<bool> {
    let ops = chunk.jit_ops();
    let mut pc = start;
    let mut result = None;
    // Inline bodies share one forward exit. Only follow forward edges
    // inside that interval, so a table entry can never elide a loop poll.
    while pc < exit.unwrap_or(ops.len()) {
        match ops.get(pc..)? {
            [Op::LoadLocal(s), Op::Const(k), op, ..] if *s == slot && result.is_none() => {
                let rhs = f64::from_bits(chunk.jit_const_num(*k)?);
                result = Some(match op {
                    Op::Lt => input < rhs,
                    Op::Le => input <= rhs,
                    Op::Gt => input > rhs,
                    Op::Ge => input >= rhs,
                    Op::EqEq | Op::StrictEq => input == rhs,
                    Op::NotEq | Op::StrictNotEq => input != rhs,
                    _ => return None,
                });
                pc += 3;
            }
            [branch @ (Op::JumpIfTruePeek(target) | Op::JumpIfFalsePeek(target)), Op::Pop, ..]
                if *target as usize > pc =>
            {
                if result? == matches!(branch, Op::JumpIfTruePeek(_)) {
                    pc = *target as usize;
                } else {
                    result = None;
                    pc += 2;
                }
            }
            [Op::JumpIfFalse(target), ..] if *target as usize > pc => {
                if !result.take()? {
                    pc = *target as usize;
                } else {
                    pc += 1;
                }
            }
            [Op::Const(k), ..] if result.is_none() => {
                result = Some(match chunk.constant(*k)?.0 {
                    3 => false,
                    259 => true,
                    _ => return None,
                });
                pc += 1;
            }
            [Op::Return, ..] if exit.is_none() => return result,
            [Op::Jump(target), ..] if Some(*target as usize) == exit => return result,
            _ => return None,
        }
    }
    None
}

pub(super) fn table(chunk: &Source<'_>) -> Option<[u8; 256]> {
    let ops = chunk.jit_ops();
    if ops.len() > 96
        || !matches!(
            ops,
            [
                Op::LoadLocal(0),
                Op::Const(_),
                _,
                Op::JumpIfTruePeek(_) | Op::JumpIfFalsePeek(_) | Op::JumpIfFalse(_),
                ..
            ]
        )
    {
        return None;
    }
    let values =
        std::array::from_fn(|i| evaluate(chunk, 0, 0, i as f64, None).map_or(RETRY, u8::from));
    values.iter().any(|&v| v != RETRY).then_some(values)
}

// The shared numeric entry checked every argument tag. Keep ecx (method
// bit) intact. No object arguments need r9, so it holds the boolean until
// the shared poll and ownership checks have succeeded.
pub(super) fn lookup(a: &mut Asm, arg: i32, table: usize, miss: usize) {
    a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x85, arg + 8); // xmm0 = argument
    byte_lookup(a, table, miss);
}

fn byte_lookup(a: &mut Asm, table: usize, miss: usize) {
    a.bytes(&[0xf2, 0x0f, 0x2c, 0xc0]); // cvttsd2si eax,xmm0
    a.bytes(&[0x3d, 255, 0, 0, 0]);
    a.jcc(0x87, miss); // also rejects NaN, overflow and negative integers
    a.bytes(&[0xf2, 0x0f, 0x2a, 0xc8, 0x66, 0x0f, 0x2e, 0xc8]);
    a.jcc(0x85, miss); // non-integral; -0 equals +0
    a.bytes(&[0x48, 0x8d, 0x15]); // lea rdx,[rip+table]
    a.rel32(table);
    a.bytes(&[0x44, 0x0f, 0xb6, 0x0c, 0x02]); // movzx r9d,byte [rdx+rax]
    a.bytes(&[0x41, 0x80, 0xf9, RETRY]);
    a.jcc(0x84, miss);
}

// Inlining turns returns into jumps past the fallback call. Recognize a
// chain with several tests on the same slot and compile the pure paths
// to one lookup. The argument stores and call guard still run normally.
pub(in crate::jit::x64) fn inline(
    a: &mut Asm,
    source: &Source<'_>,
    pcs: &[usize],
    pc: usize,
) -> Option<usize> {
    use Op::*;
    let ops = source.jit_ops();
    let [LoadLocal(slot), Const(_), _, JumpIfFalse(next), ..] = ops.get(pc..)? else {
        return None;
    };
    let n = *next as usize;
    if !(pc + 6..=pc + 8).contains(&n) {
        return None;
    }
    let Jump(exit) = *ops.get(n - 1)? else {
        return None;
    };
    let end = exit as usize;
    if !(pc + 16..=pc + 96).contains(&end)
        || end >= ops.len()
        || !matches!(ops.get(n..),Some([LoadLocal(s),Const(_),_,JumpIfFalse(_),..]) if s==slot)
        || !matches!(ops[end - 1], CallWithThis(..) | Call(..))
    {
        return None;
    }
    let values: [u8; 256] = std::array::from_fn(|i| {
        evaluate(source, pc, *slot, i as f64, Some(end)).map_or(RETRY, u8::from)
    });
    if !values.contains(&0) || !values.contains(&1) {
        return None;
    }
    let miss = a.label();
    let data = a.label();
    let off = i32::from(*slot) * 16;
    a.mem(&[0x41, 0x80], 0xbf, off);
    a.bytes(&[4]);
    a.jcc(0x85, miss);
    a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x87, off + 8); // xmm0 = slots[slot].number
    byte_lookup(a, data, miss);
    // Materialize the boolean on the operand stack at the inline exit.
    a.bytes(&[0x41, 0xc6, 0x45, 0, 3, 0x45, 0x88, 0x4d, 1]);
    a.add_sp(16);
    a.jmp(pcs[end]);
    a.bind(data);
    a.bytes(&values);
    a.bind(miss);
    Some(end)
}
