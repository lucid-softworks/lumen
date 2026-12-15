//! A second lowering for streams dominated by shifts and masks. Keep
//! nonnegative int32 values in GPRs, guarding every input and operation
//! which could leave that domain. A failed iteration resumes in the
//! double kernel, at the same index, before any store from this iteration.
use super::{Affine, Asm, Inst, JitLayout, Op};

// eax/ecx/edx are the expression stack. r8 and r9 belong to the outer
// loop. r13 and r14 are scratch for element loads and exactness guards.
const HOMES: [u8; 6] = [10, 11, 3, 6, 7, 12];

fn mov(a: &mut Asm, dst: u8, src: u8) {
    a.bytes(&[
        0x40 | (src >> 3) << 2 | (dst >> 3),
        0x89,
        0xc0 | (src & 7) << 3 | (dst & 7),
    ]);
}

fn double(a: &mut Asm, src: u8) {
    a.bytes(&[0xf2, 0x40 | (src >> 3), 0x0f, 0x2a, 0xc0 | (src & 7)]);
}

// xmm0 holds a number. Check a bit-identical round trip so that -0,
// fractions, NaN and out-of-range inputs all take the double path.
fn exact(a: &mut Asm, dst: u8, miss: usize) {
    a.bytes(&[0x66, 0x49, 0x0f, 0x7e, 0xc6]); // movq r14,xmm0
    a.bytes(&[
        0xf2,
        0x40 | (dst >> 3) << 2,
        0x0f,
        0x2c,
        0xc0 | (dst & 7) << 3,
    ]);
    a.bytes(&[0x4d, 0x85, 0xf6]); // sign bit of original double
    a.jcc(0x88, miss);
    double(a, dst);
    a.bytes(&[0x66, 0x49, 0x0f, 0x7e, 0xc5, 0x4d, 0x39, 0xee]);
    a.jcc(0x85, miss);
}

fn restore(a: &mut Asm) {
    a.bytes(&[0x41, 0x5e, 0x41, 0x5d, 0x41, 0x5c, 0x5f, 0x5e, 0x5b]);
}

pub(super) fn emit(
    a: &mut Asm,
    g: &Affine,
    code: &[Inst],
    peak: u8,
    shadow: usize,
    layout: &JitLayout,
    finished: usize,
    dense_only: bool,
) {
    if peak > 3
        || g.scalars.len() > HOMES.len()
        || !code.iter().any(|i| matches!(i, Inst::Bitwise(..)))
    {
        return;
    }
    // Never bail out past an observable write. Only the final instruction
    // may modify an array, including when views alias each other.
    for (pos, inst) in code.iter().enumerate() {
        match *inst {
            Inst::Binary(_, 0x58 | 0x59) => {}
            Inst::Bitwise(_, _, Some(_)) => {}
            Inst::Binary(..) | Inst::Bitwise(..) => return,
            Inst::Write(..) if pos + 1 != code.len() => return,
            Inst::Constant(_, bits) => {
                let n = f64::from_bits(bits) as i32;
                if n < 0 || (n as f64).to_bits() != bits {
                    return;
                }
            }
            _ => {}
        }
    }
    let saved = |s| {
        code.iter()
            .any(|inst| matches!(*inst,Inst::Save(_,slot) if slot==s))
    };
    let carried: Vec<_> = g
        .scalars
        .iter()
        .copied()
        .filter(|s| saved(*s) && !g.scratch.contains(s))
        .collect();
    if carried.len() > 4 {
        return;
    }
    let home = |s| HOMES[g.scalars.iter().position(|&x| x == s).unwrap()];
    let miss = a.label();
    let resume = a.label();
    let repeat = a.label();
    // The integer kernel assumes ordinary mirrored storage. Other
    // streams enter the general kernel with an untouched register file.
    let general = a.label();
    if !dense_only {
        for i in 0..g.streams.len() {
            a.bytes(&[0x48, 0x83, 0xbc, 0x24]);
            a.bytes(&super::view(shadow, i, 1));
            a.bytes(&[0]);
            a.jcc(0x84, general);
        }
    }
    // Preserve both ABIs' nonvolatile registers. No calls until restored.
    a.bytes(&[0x53, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56]);
    let views = shadow + 6 * 8;
    for &s in &g.scalars {
        if !g.scratch.contains(&s) {
            super::load(a, 0, s);
            exact(a, home(s), miss);
        }
    }
    a.bind(repeat);
    for (i, &s) in carried.iter().enumerate() {
        // Checkpoint only values read before their first assignment.
        let reg = home(s);
        a.bytes(&[
            0x66,
            0x40 | (reg >> 3),
            0x0f,
            0x6e,
            0xc0 | ((i as u8 + 2) << 3) | (reg & 7),
        ]);
    }
    // The final-write rule guarantees a repeated stream read cannot
    // be invalidated, even through an aliased view. Keep one converted
    // integer in xmm1 across masks, shifts and stores to local registers.
    let mut saved_read = None;
    for (pos, inst) in code.iter().enumerate() {
        match *inst {
            Inst::Load(dst, s) => mov(a, dst, home(s)),
            Inst::Save(src, s) => mov(a, home(s), src),
            Inst::Constant(dst, bits) => {
                a.bytes(&[0xb8 + dst]);
                a.bytes(&(f64::from_bits(bits) as i32).to_le_bytes());
            }
            Inst::Binary(dst, op) => {
                let rm = 0xc0 | dst << 3 | (dst + 1);
                if op == 0x58 {
                    a.bytes(&[0x03, rm]);
                } else {
                    a.bytes(&[0x0f, 0xaf, rm]);
                }
                // Two nonnegative i32 inputs cannot produce negative zero.
                a.jcc(0x80, resume);
            }
            Inst::Bitwise(dst, op, Some(n)) => {
                let mut check_sign = n < 0;
                match op {
                    Op::BitAnd | Op::BitOr | Op::BitXor => {
                        let sub = match op {
                            Op::BitAnd => 4,
                            Op::BitOr => 1,
                            _ => 6,
                        };
                        a.bytes(&[0x81, 0xc0 | sub << 3 | dst]);
                        a.bytes(&n.to_le_bytes());
                    }
                    Op::Shl | Op::Shr | Op::UShr => {
                        check_sign = matches!(op, Op::Shl);
                        a.bytes(&[
                            0xc1,
                            if check_sign { 0xe0 } else { 0xe8 } | dst,
                            (n & 31) as u8,
                        ]);
                    }
                    _ => unreachable!(),
                }
                if check_sign {
                    a.bytes(&[0x85, 0xc0 | dst << 3 | dst]);
                    a.jcc(0x88, resume);
                }
            }
            Inst::Read(dst, i) => {
                if saved_read == Some(i) {
                    a.bytes(&[0x66, 0x0f, 0x7e, 0xc8 | dst]);
                    continue;
                }
                a.bytes(&[0x4c, 0x8b, 0xac, 0x24]);
                a.bytes(&super::view(views, i, 0));
                // When every read of this view goes straight to a mask
                // or shift, JavaScript needs only ToInt32. Truncation
                // can discard fractions and the sign of zero. Negative
                // results and the hardware overflow/NaN sentinel still
                // bail to the double loop before any mutation.
                let truncating = code.iter().enumerate().all(|(pc, inst)| match *inst {
                    Inst::Read(reg, j) if j == i => {
                        matches!(code.get(pc+1),Some(Inst::Bitwise(lhs,_,Some(_))) if *lhs==reg)
                    }
                    _ => true,
                });
                if truncating {
                    a.bytes(&[0xf2, 0x43, 0x0f, 0x2c, 0x44 | dst << 3, 0xcd, 0]);
                    a.bytes(&[0x85, 0xc0 | dst << 3 | dst]);
                    a.jcc(0x88, resume);
                } else {
                    a.bytes(&[0xf2, 0x43, 0x0f, 0x10, 0x44, 0xcd, 0]);
                    exact(a, dst, resume);
                }
                if code[pos + 1..]
                    .iter()
                    .any(|op| matches!(*op,Inst::Read(_,j) if j==i))
                {
                    a.bytes(&[0x66, 0x0f, 0x6e, 0xc8 | dst]);
                    saved_read = Some(i);
                }
            }
            Inst::Write(src, i) => {
                double(a, src);
                a.bytes(&[0x66, 0x48, 0x0f, 0x7e, 0xc2]);
                super::write(a, layout, views, i);
            }
            Inst::Bitwise(..) => unreachable!(),
        }
    }
    a.bytes(&[0x49, 0xff, 0xc1, 0x4d, 0x39, 0xc1]);
    a.jcc(0x82, repeat);
    for &s in &g.scalars {
        if saved(s) {
            double(a, home(s));
            super::store(a, 0, s);
        }
    }
    restore(a);
    a.jmp(finished);
    a.bind(resume);
    for (i, &s) in carried.iter().enumerate() {
        a.bytes(&[0x66, 0x0f, 0x7e, 0xc0 | ((i as u8 + 2) << 3)]); // eax = checkpoint
        double(a, 0);
        super::store(a, 0, s);
    }
    a.bind(miss);
    restore(a);
    a.bind(general);
}
