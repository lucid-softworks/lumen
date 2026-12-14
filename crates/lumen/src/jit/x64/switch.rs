//! Fuse runs of strict integer case tests. The original bytecodes remain
//! available for side entries, including resumption in the middle of a test.
use super::{Asm, Op, Source};

struct Range {
    lo: i32,
    hi: i32,
    label: usize,
}

fn dispatch(a: &mut Asm, ranges: &[Range], miss: usize) {
    if ranges.len() > 6 {
        let (left, right) = ranges.split_at(ranges.len() / 2);
        let lower = a.label();
        a.bytes(&[0x3d]); // cmp eax, first key of upper half
        a.bytes(&right[0].lo.to_le_bytes());
        a.jcc(0x8c, lower);
        dispatch(a, right, miss);
        a.bind(lower);
        dispatch(a, left, miss);
        return;
    }
    for r in ranges {
        if r.lo == r.hi {
            a.bytes(&[0x3d]);
            a.bytes(&r.lo.to_le_bytes());
            a.jcc(0x84, r.label);
        } else {
            // Unsigned (key - lo) <= (hi - lo), including ranges across zero.
            a.bytes(&[0x8d, 0x88]); // lea ecx, [rax - lo]
            a.bytes(&r.lo.wrapping_neg().to_le_bytes());
            a.bytes(&[0x81, 0xf9]);
            a.bytes(&r.hi.wrapping_sub(r.lo).to_le_bytes());
            a.jcc(0x86, r.label);
        }
    }
    a.jmp(miss);
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    pcs: &[usize],
    pc: usize,
    slow: usize,
) -> usize {
    let ops = source.jit_ops();
    let Op::LoadLocal(slot) = ops[pc] else {
        return pc;
    };
    let mut end = pc;
    let mut cases = Vec::new();
    while let [Op::LoadLocal(s), Op::Const(k), Op::StrictEq, Op::JumpIfFalse(next), Op::Jump(to), _, ..] =
        &ops[end..]
    {
        if *s != slot || *next as usize != end + 5 {
            break;
        }
        let Some(bits) = source.jit_const_num(*k) else {
            break;
        };
        let n = f64::from_bits(bits);
        if (n as i32) as f64 != n {
            break;
        }
        cases.push((n as i32, pcs[*to as usize]));
        end += 5;
    }
    if cases.len() < 3 {
        return end;
    }

    // Stable ordering retains the first arm for duplicate keys.
    cases.sort_by_key(|c| c.0);
    cases.dedup_by_key(|c| c.0);
    let mut ranges: Vec<Range> = Vec::new();
    for (key, label) in cases {
        if let Some(r) = ranges.last_mut() {
            if r.label == label && r.hi.checked_add(1) == Some(key) {
                r.hi = key;
                continue;
            }
        }
        ranges.push(Range {
            lo: key,
            hi: key,
            label,
        });
    }

    // No case expressions in this run can have effects. A miss resumes at
    // the next test, which may itself be dynamic or of a different type.
    let miss = pcs[end];
    let off = i32::from(slot) * 16;
    a.load_byte_r15(off);
    a.bytes(&[0x3c, 1]); // Empty must still throw on LoadLocal.
    a.jcc(0x84, slow);
    a.bytes(&[0x3c, 4]);
    a.jcc(0x85, miss);
    a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x87, off + 8);
    // Require an exact i32 round trip. Reject unordered and overflow
    // (including the conversion sentinel unless the input was INT_MIN).
    a.bytes(&[
        0xf2, 0x0f, 0x2c, 0xc0, 0xf2, 0x0f, 0x2a, 0xc8, 0x66, 0x0f, 0x2e, 0xc1,
    ]);
    a.jcc(0x8a, miss);
    a.jcc(0x85, miss);
    dispatch(a, &ranges, miss);
    end
}
