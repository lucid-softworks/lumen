//! Partially evaluate short-circuit numeric predicates for byte-sized inputs.
//! An entry is usable only if that input reaches a boolean return without
//! touching any other binding or executing an observable operation.
use super::{Asm, Op};
use crate::bytecode::Chunk;

const RETRY: u8 = 2;

fn evaluate(chunk: &Chunk, input: f64) -> Option<bool> {
    let ops = chunk.jit_ops();
    let mut pc = 0;
    let mut result = None;
    loop {
        match ops.get(pc..)? {
            [Op::LoadLocal(0), Op::Const(k), op, ..] if result.is_none() => {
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
            [Op::Const(k), Op::Return, ..] if result.is_none() && chunk.jit_const_copyable(*k) => {
                return match chunk.jit_const_bits(*k).0 {
                    3 => Some(false),
                    259 => Some(true),
                    _ => None,
                }
            }
            [Op::Return, ..] => return result,
            _ => return None,
        }
    }
}

pub(super) fn table(chunk: &Chunk) -> Option<[u8; 256]> {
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
    let values = std::array::from_fn(|i| evaluate(chunk, i as f64).map_or(RETRY, u8::from));
    values.iter().any(|&v| v != RETRY).then_some(values)
}

// The shared numeric entry checked every argument tag. Keep ecx (method
// bit) intact. No object arguments need r9, so it holds the boolean until
// the shared poll and ownership checks have succeeded.
pub(super) fn lookup(a: &mut Asm, arg: i32, table: usize, miss: usize) {
    a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x85, arg + 8); // xmm0 = argument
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
