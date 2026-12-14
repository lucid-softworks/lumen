//! Vectorize additive feedback through a power-of-two quotient.
//! For B=2^shift split the independent polynomial P into H*B+L.
//! Lane i receives H[i-1] plus the excess E[i-1] of its predecessor.
//! First compute Q=L+previous(H), E=Q/B, then R=Q%B+previous(E).
//! When R<B in every lane, induction proves the exact sequential result
//! R and outgoing state H+E. Otherwise discard the transaction.
use super::*;

// Three-register EVEX, 512-bit vectors, no masking or broadcast.
fn op(a: &mut Asm, map: u8, opcode: u8, d: u8, x: u8, y: u8) {
    a.bytes(&[
        0x62,
        (0xf0 | map) ^ ((d & 8) << 4) ^ ((y & 8) << 2),
        0xfd ^ (x << 3),
        0x48,
        opcode,
        0xc0 | ((d & 7) << 3) | (y & 7),
    ]);
}
fn shift(a: &mut Asm, d: u8, n: u8) {
    a.bytes(&[0x62, 0xf1, 0xfd ^ (d << 3), 0x48, 0x73, 0xd0, n]);
}
fn broadcast(a: &mut Asm, d: u8, r: u8) {
    a.bytes(&[
        0x62,
        0xf2 ^ ((d & 8) << 4) ^ ((r & 8) << 2),
        0xfd,
        0x48,
        0x7c,
        0xc0 | ((d & 7) << 3) | (r & 7),
    ]);
}
pub(super) fn emit(
    a: &mut Asm,
    m: &Model,
    stable: &[bool],
    index: impl Fn(usize) -> u8,
    fail: usize,
    finish: usize,
    narrow: bool,
) -> Option<()> {
    if !std::is_x86_feature_detected!("bmi2")
        || !std::is_x86_feature_detected!("avx512f")
        || !std::is_x86_feature_detected!("avx512dq")
    {
        return None;
    }
    let [group] = m.groups.as_slice() else {
        return None;
    };
    let mut low = None;
    let mut high = None;
    for (dst, part) in &group.outputs {
        match (dst, part) {
            (Atom::Local(_), Part::High(n)) if high.is_none() => {
                high = Some((m.atoms.iter().position(|x| x == dst)?, *n))
            }
            (Atom::Element(k), Part::Low(mask)) if low.is_none() => low = Some((index(*k), *mask)),
            _ => return None,
        }
    }
    let (carry, n) = high?;
    let (dst, mask) = low?;
    if n < 16 || mask as u32 != (1u32 << n) - 1 || group.base.0.get(&vec![carry]) != Some(&1) {
        return None;
    }
    let max = m.bounds[carry];
    let excess_shift = (32 - max.leading_zeros()).checked_sub(n as u32)? as u8;
    let mut sources = vec![];
    let mut regs = [0u8; 6];
    for (j, &bound) in m.bounds.iter().enumerate() {
        if let Atom::Element(k) = m.atoms[j] {
            if bound != max {
                return None;
            }
            let r = 3 + sources.len() as u8;
            regs[j] = r;
            sources.push((r, index(k)));
        }
    }
    if !sources.iter().any(|&(_, r)| r == dst) || sources.len() > 2 {
        return None;
    }
    let mut invariant = vec![];
    let mut terms = vec![];
    for (vars, &c) in &group.base.0 {
        if vars.as_slice() == [carry] {
            continue;
        }
        if c != 1 || vars.contains(&carry) {
            return None;
        }
        for &v in vars {
            if stable.get(v).copied().unwrap_or(true) && regs[v] == 0 {
                let r = 11 + invariant.len() as u8;
                regs[v] = r;
                invariant.push((r, 8 + v as u8));
            }
        }
        terms.push(vars);
    }
    if invariant.len() > 5 || terms.is_empty() {
        return None;
    }
    terms.sort_by_key(|v| std::cmp::Reverse(v.len()));
    let scalar = a.label();
    let start = a.label();
    let carry = 8 + carry as u8;
    a.bytes(&[0x41, 0x81, 0xff, 0xff, 0, 0, 0]);
    a.jcc(0x87, scalar);
    a.bytes(&[0x41, 0x83, 0xff, 5]);
    a.jcc(0x8c, scalar);
    // A write ahead of a source by less than one vector may feed a
    // later lane. Equal, backward or sufficiently separated streams work.
    for &(_, r) in &sources {
        if r == dst {
            continue;
        }
        rm(a, &[0x8b], 2, dst);
        rm(a, &[0x2b], 2, r);
        a.bytes(&[0xff, 0xca, 0x83, 0xfa, 7]);
        a.jcc(0x82, scalar);
    }
    for (d, r) in invariant {
        broadcast(a, d, r);
    }
    broadcast(a, 6, carry);
    a.bytes(&[0xba]);
    a.bytes(&mask.to_le_bytes());
    broadcast(a, 7, 2);
    a.bytes(&[0xba]);
    a.bytes(&max.to_le_bytes());
    broadcast(a, 10, 2);
    op(a, 1, 0xef, 8, 8, 8);
    op(a, 1, 0xef, 9, 9, 9);
    a.bind(start);
    a.bytes(&[
        0xba, 0xff, 0xff, 0xff, 0xff, 0xc4, 0xe2, 0x00, 0xf5, 0xd2, 0xc5, 0xf8, 0x92, 0xda,
    ]);
    for &(d, r) in &sources {
        a.bytes(&[0x62, 0xf2, 0x7d, 0xcb, 0x35, 4 | (d << 3), 0x87 | (r << 3)]);
    }
    if sources.len() == 2 {
        op(a, 3, 0x25, 8, 3, 4);
        a.bytes(&[0xfe]); // vpternlogq: OR the two inputs into the range check
    } else {
        op(a, 1, 0xeb, 8, 8, 3);
    }
    for (j, vars) in terms.iter().enumerate() {
        let mut x = regs[vars[0]];
        for &var in &vars[1..] {
            let d = if j == 0 { 0 } else { 2 };
            if narrow && vars.len() == 2 {
                op(a, 1, 0xf4, d, x, regs[var]);
            } else {
                op(a, 2, 0x40, d, x, regs[var]);
            }
            x = d;
        }
        if j != 0 {
            op(a, 1, 0xd4, 0, 0, x);
        } else if x != 0 {
            op(a, 1, 0xeb, 0, x, x);
        }
    }
    shift(a, 1, n);
    op(a, 3, 3, 2, 1, 6);
    a.bytes(&[7]);
    op(a, 1, 0xdb, 0, 0, 7);
    op(a, 1, 0xd4, 0, 0, 2);
    shift(a, 2, n);
    op(a, 1, 0xd4, 6, 1, 2);
    op(a, 3, 3, 1, 2, 9);
    a.bytes(&[7]);
    op(a, 1, 0xdb, 0, 0, 7);
    op(a, 1, 0xd4, 0, 0, 1);
    // Align the low output's first invalid bit with that of the
    // feedback. Both projections can now share the input range check.
    // n >= 16 leaves at most 48 bits in H, 33 in R and 15 in the shift.
    a.bytes(&[0x62, 0xf1, 0xed, 0x48, 0x73, 0xf0, excess_shift]);
    op(a, 3, 0x25, 8, 2, 6);
    a.bytes(&[0xfe]);
    let miss = a.label();
    a.bytes(&[0x62, 0xf2, 0x7e, 0x4b, 0x35, 4, 0x87 | (dst << 3)]);
    for &(_, r) in &sources {
        rm(a, &[0x83], 0, r);
        a.bytes(&[8]);
    }
    a.bytes(&[0x41, 0x83, 0xef, 8]);
    a.jcc(0x8f, start);
    a.bytes(&[
        0x62, 0xd3, 0xbd, 0x48, 0x1e, 0xd2, 6, 0xc5, 0xf8, 0x98, 0xd2,
    ]);
    a.jcc(0x85, miss);
    a.bytes(&[0x41, 0x8d, 0x57, 0xff]);
    broadcast(a, 1, 2);
    op(a, 2, 0x36, 2, 1, 6);
    a.bytes(&[0xc4, 0xc1, 0x79, 0x7e, 0xd0 | (carry & 7), 0xc5, 0xf8, 0x77]);
    a.jmp(finish);
    a.bind(miss);
    a.bytes(&[0xc5, 0xf8, 0x77]);
    a.jmp(fail);
    a.bind(scalar);
    Some(())
}
