//! SSE2 integer maps. The scalar planner proves a single unit-stride store
//! after all reads. With equal element widths, the low bits of +, -, &, |
//! and ^ are independent in each lane. Only disjoint or identical ranges
//! can run in parallel. Shifted aliases keep the original scalar ordering.
use super::super::super::{constant, xmm};
use super::{Asm, Instruction, TaKind};

fn broadcast(a: &mut Asm, reg: u8, value: u32, width: usize) {
    let repeated = match width {
        1 => (value & 255) * 0x01010101,
        2 => (value & 65535) * 0x10001,
        _ => value,
    };
    constant(a, reg, u64::from(repeated));
    xmm(a, 0x66, 0x70, reg, reg);
    a.bytes(&[0]);
}

pub(super) fn emit(a: &mut Asm, code: &[Instruction], count: usize, done: usize) {
    use Instruction::*;
    let Some(Write(_, k)) = code.last() else {
        return;
    };
    let width = k.elsize();
    if code
        .iter()
        .any(|op| matches!(op,Read(_,_,kind) if kind.elsize()!=width))
    {
        return;
    }
    let mut constants = Vec::new();
    for op in code {
        if let Immediate(_, n) = *op {
            if !constants.contains(&n) {
                constants.push(n);
            }
        }
    }
    if constants.len() > 8 {
        return;
    }
    let scale = match k {
        TaKind::U8 | TaKind::I8 => 0,
        TaKind::I16 | TaKind::U16 => 0x40,
        _ => 0x80,
    };
    let lanes = (16 / width) as u8;
    let add = match width {
        1 => 0xfc,
        2 => 0xfd,
        _ => 0xfe,
    };
    let scalar = a.label();
    let setup = a.label();
    let next = a.label();
    let tail = a.label();
    if count == 2 {
        a.bytes(&[0x48, 0x39, 0xfe]); // same start
        a.jcc(0x84, setup);
        a.bytes(&[0x48, 0x8d, 0x14, scale | 0x0e, 0x48, 0x39, 0xfa]);
        a.jcc(0x86, setup);
        a.bytes(&[0x48, 0x8d, 0x14, scale | 0x0f, 0x48, 0x39, 0xf2]);
        a.jcc(0x87, scalar);
    }
    a.bind(setup);
    // r8d is scratch before the scalar tail. XMM6 and XMM7 stay live
    // across this region. XMM0..3 are the planner's expression stack.
    a.bytes(&[0x41, 0x89, 0xc0]);
    for (i, &n) in constants.iter().enumerate() {
        broadcast(a, 8 + i as u8, n as u32, width);
    }
    let index = code.iter().any(|op| matches!(op, Index(_)));
    if index {
        let half = |base: usize| {
            (0..8 / width).fold(0u64, |acc, i| {
                acc | (((base + i) as u64) << (8 * width * i))
            })
        };
        constant(a, 4, half(0));
        constant(a, 5, half(8 / width));
        xmm(a, 0x66, 0x6c, 4, 5); // consecutive lane offsets
        a.bytes(&[0x66, 0x41, 0x0f, 0x6e, 0xe8]); // movd xmm5,r8d
        if width == 1 {
            xmm(a, 0x66, 0x60, 5, 5);
        }
        if width <= 2 {
            xmm(a, 0x66, 0x61, 5, 5);
        }
        xmm(a, 0x66, 0x70, 5, 5);
        a.bytes(&[0]);
        xmm(a, 0x66, add, 4, 5);
        broadcast(a, 5, lanes.into(), width);
    }
    a.bytes(&[0x44, 0x89, 0xc0]);
    a.bind(next);
    a.bytes(&[0x8d, 0x50, lanes - 1, 0x39, 0xca]);
    a.jcc(0x83, tail);
    for inst in code {
        match *inst {
            Index(dst) => xmm(a, 0x66, 0x6f, dst, 4),
            Immediate(dst, v) => xmm(
                a,
                0x66,
                0x6f,
                dst,
                8 + constants.iter().position(|&n| n == v).unwrap() as u8,
            ),
            Binary(dst, op) => {
                let packed = match op {
                    1 => add,
                    0x29 => add - 4,
                    0x21 => 0xdb,
                    9 => 0xeb,
                    0x31 => 0xef,
                    _ => unreachable!(),
                };
                xmm(a, 0x66, packed, dst, dst + 1);
            }
            Read(dst, base, _) => a.bytes(&[0xf3, 0x0f, 0x6f, 4 | dst << 3, scale | base]),
            Write(base, _) => a.bytes(&[0xf3, 0x0f, 0x7f, 0x0c, scale | base]),
        }
    }
    if index {
        xmm(a, 0x66, add, 4, 5);
    }
    a.bytes(&[0x83, 0xc0, lanes, 0x49, 0x8b, 0x94, 0x24]);
    a.bytes(&(crate::jit::JIT_CTX_INTERRUPT_OFF as u32).to_le_bytes());
    a.bytes(&[0x80, 0x3a, 0]);
    a.jcc(0x84, next);
    a.jmp(done);
    a.bind(tail);
    a.bytes(&[0x39, 0xc8]);
    a.jcc(0x83, done);
    a.bind(scalar);
}
