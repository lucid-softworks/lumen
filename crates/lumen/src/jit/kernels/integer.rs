//! ARM64 lowering of the integer templates. The planners emit
//! short, fixed register-transfer sequences with separate symbolic branches.
//! Consume only this internal vocabulary. Unknown operations or an incomplete
//! operand reject the entire kernel before allocating executable memory.
//!
//! Template registers 0..11 are volatile x0..11. The four persistent arena
//! registers are x19..22. x12..17 are private temporaries. Calls return the
//! graph's miss bit in x12, independent of intervening arithmetic flags.
use crate::jit::asm::Asm as Arm;
use crate::jit::{C_EQ, C_NE, C_VS};

pub(super) enum Event {
    Bind(usize),
    Branch(u8, usize),
    Call { label: usize, returns_miss: bool },
    Helper(usize),
}
pub(crate) struct Asm {
    pub(super) code: Vec<u8>,
    pub(super) patches: Vec<(usize, Event)>,
    labels: usize,
}
impl Asm {
    pub(crate) fn new() -> Self {
        Self {
            code: vec![],
            patches: vec![],
            labels: 0,
        }
    }
    pub(crate) fn label(&mut self) -> usize {
        self.labels += 1;
        self.labels - 1
    }
    fn event(&mut self, event: Event) {
        self.patches.push((self.code.len(), event));
    }
    pub(crate) fn bind(&mut self, l: usize) {
        self.event(Event::Bind(l))
    }
    pub(crate) fn jmp(&mut self, l: usize) {
        self.event(Event::Branch(0, l))
    }
    pub(crate) fn jcc(&mut self, cc: u8, l: usize) {
        self.event(Event::Branch(cc, l))
    }
    pub(crate) fn rel32(&mut self, l: usize) {
        assert_eq!(self.code.pop(), Some(0xe8));
        self.event(Event::Call {
            label: l,
            returns_miss: true,
        })
    }
    /// Region calls unwind directly on failure. They leave w12 unspecified,
    /// so a subsequent unsigned branch must use the comparison flags.
    pub(crate) fn region_call(&mut self, label: usize) {
        self.event(Event::Call {
            label,
            returns_miss: false,
        })
    }
    pub(crate) fn helper(&mut self, f: usize) {
        self.event(Event::Helper(f))
    }
    pub(crate) fn bytes(&mut self, b: &[u8]) {
        self.code.extend_from_slice(b)
    }
    pub(crate) fn mem(&mut self, op: &[u8], rm: u8, offset: i32) {
        self.bytes(op);
        self.bytes(&[rm]);
        self.bytes(&offset.to_le_bytes())
    }
    pub(crate) fn finish(self) -> Option<Vec<u8>> {
        let mut a = Arm::new();
        let labels: Vec<_> = (0..self.labels).map(|_| a.new_label()).collect();
        let mut bound = vec![false; self.labels];
        let mut used = vec![false; self.labels];
        a.mov(7, 0);
        a.mov(6, 1);
        a.mov(1, 3);
        let mut start = 0;
        let mut check_miss = false;
        let mut product = false;
        for (end, ev) in self
            .patches
            .into_iter()
            .chain([(self.code.len(), Event::Bind(self.labels))])
        {
            let mut input = &self.code[start..end];
            while !input.is_empty() {
                let before = input;
                if lower(&mut a, &mut input, &mut product).is_none() {
                    if cfg!(test) && std::env::var_os("LUMEN_JIT_DUMP").is_some() {
                        eprintln!(
                            "unsupported integer template {:02x?}",
                            &before[..before.len().min(12)]
                        );
                    }
                    return None;
                }
            }
            start = end;
            match ev {
                Event::Bind(l) if l == self.labels => break,
                Event::Bind(l) => {
                    a.bind(labels[l]);
                    bound[l] = true;
                }
                Event::Call {
                    label: l,
                    returns_miss,
                } => {
                    a.stp_pre(30, 31, -16);
                    a.bl_label(labels[l]);
                    used[l] = true;
                    a.ldp_post(30, 31, 16);
                    check_miss = returns_miss;
                }
                Event::Helper(f) => {
                    a.stp_pre(7, 30, -16);
                    a.mov(4, 8);
                    a.mov(3, 1);
                    a.mov(1, 21);
                    a.mov(0, 22);
                    a.mov_imm64(16, f as u64);
                    a.blr(16);
                    a.mov(2, 1);
                    a.ldp_post(7, 30, 16);
                    a.cmp_imm_w(2, 0);
                }
                Event::Branch(cc, l) => {
                    used[l] = true;
                    let target = labels[l];
                    match cc {
                        0 => a.b(target),
                        0x82 | 0x83 if check_miss => {
                            if cc == 0x82 {
                                a.cbnz(12, false, target)
                            } else {
                                a.cbz(12, false, target)
                            }
                        }
                        0x80 if product => a.b_cond(C_NE, target),
                        _ => a.b_cond(condition(cc)?, target),
                    }
                    check_miss = false;
                    product = false;
                }
            }
        }
        if used.iter().zip(bound).any(|(u, b)| *u && !b) || a.here() > 4 * 1024 * 1024 {
            return None;
        }
        Some(a.finish().into_iter().flat_map(u32::to_le_bytes).collect())
    }
}
fn condition(cc: u8) -> Option<u32> {
    // Unsigned comparisons use ARM's no-borrow carry convention.
    Some(match cc & 15 {
        0 => C_VS,
        1 => 7,
        2 => 3,
        3 => 2,
        4 => C_EQ,
        5 => C_NE,
        6 => 9,
        7 => 8,
        8 => 4,
        9 => 5,
        12 => 11,
        13 => 10,
        14 => 13,
        15 => 12,
        _ => return None,
    })
}
fn byte(input: &mut &[u8]) -> Option<u8> {
    Some(*input.split_off_first()?)
}
fn imm(input: &mut &[u8]) -> Option<u64> {
    Some(i32::from_le_bytes(input.split_off(..4)?.try_into().ok()?) as u64)
}
fn reg(i: u8) -> u32 {
    u32::from(if i >= 12 { i + 7 } else { i })
}
fn rr(a: &mut Arm, op: u32, d: u32, l: u32, r: u32) {
    a.buf.push(op | (r << 16) | (l << 5) | d)
}
fn address(a: &mut Arm, input: &mut &[u8], rex: u8, rm: u8) -> Option<()> {
    let mode = rm >> 6;
    let mut base = rm & 7;
    let mut idx = None;
    if base == 4 {
        let sib = byte(input)?;
        base = sib & 7;
        let i = ((sib >> 3) & 7) | ((rex & 2) << 2);
        if i != 4 {
            idx = Some((reg(i), u32::from(sib >> 6)));
        }
    }
    if mode == 0 && base == 5 {
        return None;
    }
    let b = reg(base | ((rex & 1) << 3));
    let disp = match mode {
        0 => 0,
        1 => byte(input)? as i8 as u64,
        2 => imm(input)?,
        _ => return None,
    };
    if let Some((i, shift)) = idx {
        a.add_shifted(14, b, i, shift)
    } else {
        a.mov(14, b)
    }
    if disp != 0 {
        if disp < 4096 {
            a.add_imm(14, 14, disp as u32)
        } else {
            a.mov_imm64(15, disp);
            a.add_shifted(14, 14, 15, 0)
        }
    }
    Some(())
}
fn lower(a: &mut Arm, input: &mut &[u8], product: &mut bool) -> Option<()> {
    // Broadcast the missing-property sentinel for four-slot initialization.
    if let Some(rest) = input.strip_prefix(&[0x66, 0x0f, 0x6e, 0xc0, 0x66, 0x0f, 0x70, 0xc0, 0]) {
        *input = rest;
        a.buf.push(0x4e040c00); // dup v0.4s,w0
        return Some(());
    }
    if let Some(rest) = input.strip_prefix(&[0x49, 0x89, 0xe3]) {
        *input = rest;
        a.add_imm(11, 31, 0);
        return Some(());
    }
    if let Some(rest) = input.strip_prefix(&[0x4c, 0x89, 0xdc]) {
        *input = rest;
        a.add_imm(31, 11, 0);
        return Some(());
    }
    if let Some(rest) = input.strip_prefix(&[0xf3, 0xab]) {
        *input = rest;
        let repeat = a.new_label();
        let done = a.new_label();
        a.cbz(1, false, done);
        a.bind(repeat);
        a.str_w_imm(0, 7, 0);
        a.add_imm(7, 7, 4);
        a.subs_imm_w(1, 1, 1);
        a.b_cond(C_NE, repeat);
        a.bind(done);
        return Some(());
    }
    if let Some(rest) = input.strip_prefix(&[0xf3, 0xa5]) {
        *input = rest;
        let repeat = a.new_label();
        let done = a.new_label();
        a.cbz(1, false, done);
        a.bind(repeat);
        a.ldr_w_imm(15, 6, 0);
        a.str_w_imm(15, 7, 0);
        a.add_imm(6, 6, 4);
        a.add_imm(7, 7, 4);
        a.subs_imm_w(1, 1, 1);
        a.b_cond(C_NE, repeat);
        a.bind(done);
        return Some(());
    }
    if let Some(rest) = input.strip_prefix(&[0xf3, 0x41, 0x0f, 0x7f]) {
        *input = rest;
        let rm = byte(input)?;
        if rm & 56 != 0 {
            return None;
        }
        address(a, input, 1, rm)?;
        a.buf.push(0x3d8001c0); // str q0,[x14]
        return Some(());
    }
    if let Some(rest) = input.strip_prefix(&[0x99, 0xf7, 0xf9]) {
        *input = rest;
        rr(a, 0x1ac00c00, 15, 0, 1); // sdiv
        a.buf.push(0x1b0181e2); // msub w2,w15,w1,w0
        a.mov_w(0, 15);
        return Some(());
    }
    // The UTF-16 matcher checks the cursor against the length before a
    // unit load. Never widen these reads across the end of the subject.
    if let [0x66, op @ (0x81 | 0x83), 0x3c, 0x57, rest @ ..] = *input {
        *input = rest;
        let value = if *op == 0x81 {
            u16::from_le_bytes(input.split_off(..2)?.try_into().ok()?)
        } else {
            byte(input)? as i8 as u16
        };
        a.add_shifted(14, 7, 2, 1);
        a.ldrh_imm(15, 14, 0);
        a.movz(16, value.into(), 0);
        a.cmp_reg_w(15, 16);
        return Some(());
    }
    if let Some(rest) = input.strip_prefix(&[0x0f, 0xb7]) {
        *input = rest;
        let rm = byte(input)?;
        if rm & 56 != 0 {
            return None;
        }
        address(a, input, 0, rm)?;
        a.ldrh_imm(0, 14, 0);
        return Some(());
    }
    if let Some(rest) = input.strip_prefix(&[0x41, 0x0f, 0xa3, 0x03]) {
        *input = rest;
        // Test one bit in the 65,536-bit class table. A set bit must
        // satisfy the template's unsigned-below condition.
        a.lsr_imm_w(14, 0, 5);
        a.add_shifted(14, 11, 14, 2);
        a.ldr_w_imm(15, 14, 0);
        rr(a, 0x1ac02400, 15, 15, 0);
        a.buf.push(0x120001ef); // and w15,w15,#1
        a.cmp_reg_w(31, 15);
        return Some(());
    }
    if matches!(input.first(), Some(0x66 | 0xf2)) {
        let prefix = byte(input)?;
        let rex = if matches!(input.first(), Some(0x40..=0x4f)) {
            byte(input)?
        } else {
            0
        };
        if byte(input)? != 0x0f || rex & 12 != 0 {
            return None;
        }
        let op = byte(input)?;
        let rm = byte(input)?;
        let d = u32::from((rm >> 3) & 7);
        let m = reg((rm & 7) | ((rex & 1) << 3));
        match (prefix, op) {
            (0xf2, 0x10) if rm < 0xc0 => {
                address(a, input, rex, rm)?;
                a.ldr_d_imm(d, 14, 0);
            }
            _ if rm < 0xc0 => return None,
            (0x66, 0x6e) => {
                a.mov_w(16, m);
                a.fmov_d_x(d, 16);
            }
            (0x66, 0x7e) => {
                a.fmov_x_d(m, d);
                a.mov_w(m, m);
            }
            (0x66, 0x50) if m < 8 => {
                a.fmov_x_d(d, m);
                a.lsr_imm(d, d, 63);
            }
            (0xf2, 0x2a) => a.scvtf_d_w(d, m),
            (0xf2, 0x58 | 0x59) if m < 8 => a.f_arith(if op == 0x58 { 0 } else { 2 }, d, d, m),
            (0xf2, 0x2c) if m < 8 => {
                // Reproduce the template's negative sentinel for invalid conversions.
                let invalid = a.new_label();
                let done = a.new_label();
                a.fcvtzs_x_d(16, m);
                a.sxtw(17, 16);
                a.cmp_reg_x(16, 17);
                a.b_cond(C_NE, invalid);
                a.fcmp(m, m);
                a.b_cond(C_VS, invalid);
                a.mov_w(d, 16);
                a.b(done);
                a.bind(invalid);
                a.mov_imm64(d, 0x80000000);
                a.bind(done);
            }
            _ => return None,
        }
        return Some(());
    }
    let mut op = byte(input)?;
    let rex = if (0x40..=0x4f).contains(&op) {
        let r = op;
        op = byte(input)?;
        r
    } else {
        0
    };
    let wide = rex & 8 != 0;
    let sf = if wide { 1 << 31 } else { 0 };
    let ext = (rex & 1) << 3;
    let dst = reg((op & 7) | ext);
    match op {
        0x50..=0x57 => {
            a.stp_pre(dst, 30, -16);
            return Some(());
        }
        0x58..=0x5f => {
            a.ldp_post(dst, 30, 16);
            return Some(());
        }
        0xf8 | 0xf9 => {
            a.movz(12, (op & 1).into(), 0);
            return Some(());
        }
        0x98 if wide => {
            a.sxtw(0, 0);
            return Some(());
        }
        0xc3 => {
            a.ret();
            return Some(());
        }
        0xb8..=0xbf => {
            let n = if wide {
                u64::from_le_bytes(input.split_off(..8)?.try_into().ok()?)
            } else {
                imm(input)? as u32 as u64
            };
            a.mov_imm64(dst, n);
            return Some(());
        }
        _ => {}
    }
    let two = op == 0x0f;
    if two {
        op = byte(input)?;
    }
    let acc = !two && matches!(op, 5 | 0xd | 0x25 | 0x2d | 0x35 | 0x3d | 0xa8 | 0xa9);
    let rm = if acc { 0xc0 } else { byte(input)? };
    let field = (rm >> 3) & 7;
    let r = reg(field | ((rex & 4) << 1));
    let memory = rm < 0xc0;
    let m = if memory {
        address(a, input, rex, rm)?;
        15
    } else {
        reg((rm & 7) | ext)
    };
    if !two && op == 0x8d {
        if !memory {
            return None;
        }
        if wide {
            a.mov(r, 14)
        } else {
            a.mov_w(r, 14)
        }
        return Some(());
    }
    let small = if two {
        op == 0xb6
    } else {
        matches!(op, 0x80 | 0xf6 | 0xa8 | 0x20 | 0x84)
    };
    if memory && (two || !matches!(op, 0x89 | 0xc7)) {
        if small {
            a.ldrb_imm(m, 14, 0)
        } else if wide && op != 0x63 {
            a.ldr_imm(m, 14, 0)
        } else {
            a.ldr_w_imm(m, 14, 0)
        }
    }
    let mut d = m;
    let mut src = r;
    let mut l = m;
    let mut store = memory;
    if two {
        match op {
            0x90..=0x9f if !memory => {
                // These predicates are consumed with movzx or a byte test.
                a.buf.push(0x1a9f07e0 | ((condition(op)? ^ 1) << 12) | m);
            }
            0x40..=0x4f => rr(a, sf | 0x1a800000 | (condition(op)? << 12), r, m, r),
            0xb6 => a.uxtb(r, m),
            0xaf => {
                // Compare the full signed product to the sign extension
                // of its low half. The next overflow branch tests NE.
                if wide {
                    rr(a, 0x9b407c00, 16, r, m);
                    rr(a, 0x9b007c00, r, r, m);
                    a.buf.push(0x937ffc00 | (r << 5) | 17); // asr #63
                    a.cmp_reg_x(16, 17);
                } else {
                    rr(a, 0x9b207c00, 16, r, m);
                    a.mov_w(r, 16);
                    a.sxtw(17, r);
                    a.cmp_reg_x(16, 17);
                }
                *product = true;
            }
            _ => return None,
        }
        return Some(());
    }
    if matches!(op, 0x8b | 0x03 | 0x0b | 0x23 | 0x2b | 0x33 | 0x3b) {
        d = r;
        l = r;
        src = m;
        store = false;
        op -= 2;
    }
    if acc || matches!(op, 0x80 | 0x81 | 0x83 | 0xf6 | 0xc7) {
        let value = match op {
            0x83 => byte(input)? as i8 as u64,
            0x80 | 0xf6 | 0xa8 => byte(input)? as u64,
            _ => imm(input)?,
        };
        a.mov_imm64(13, if wide { value } else { value as u32 as u64 });
        src = 13;
        op = match op {
            0xf6 | 0xa8 | 0xa9 => 0x85,
            0xc7 => 0x89,
            0x80 | 0x81 | 0x83 => 1 + field * 8,
            _ => op - 4,
        };
    }
    if !matches!(op, 0x89 | 0x88 | 0x63) {
        *product = false;
    }
    if small && memory && !matches!(op, 0x39 | 0x84 | 0x85) {
        // Byte stores are not part of the template vocabulary.
        return None;
    }
    if small && op == 0x39 && !memory {
        a.uxtb(16, l);
        l = 16;
    }
    match op {
        0x30 if !memory && d == src => a.buf.push(0x12185c00 | (d << 5) | d), // and wd,wd,#0xffffff00
        0x88 if !memory => a.buf.push(0x33001c00 | (src << 5) | d),           // bfxil wd,ws,#0,#8
        0x63 if wide => {
            a.sxtw(r, m);
            store = false;
        }
        0x89 => {
            if wide {
                a.mov(d, src)
            } else {
                a.mov_w(d, src)
            }
        }
        0x01 => rr(a, sf | 0x2b000000, d, l, src),
        0x29 => rr(a, sf | 0x6b000000, d, l, src),
        0x19 => rr(a, sf | 0x5a000000, d, l, src),
        0x39 => {
            rr(a, sf | 0x6b000000, 31, l, src);
            store = false;
        }
        0x84 | 0x85 => {
            if small {
                rr(a, 0x0a000000, 16, l, src);
                a.buf.push(0x72001e1f); // tst w16,#255
            } else {
                rr(a, sf | 0x6a000000, 31, l, src)
            }
            store = false;
        }
        0x09 | 0x20 | 0x21 | 0x31 => {
            let ins = match op {
                0x09 => 0x2a000000,
                0x31 => 0x4a000000,
                _ => 0x0a000000,
            };
            rr(a, sf | ins, d, l, src);
            rr(a, sf | 0x6a000000, 31, d, d);
        }
        0xff if field <= 1 => {
            if wide {
                a.buf
                    .push((if field == 0 { 0xb1000400 } else { 0xf1000400 }) | (l << 5) | d);
            } else if field == 0 {
                a.adds_imm_w(d, l, 1)
            } else {
                a.subs_imm_w(d, l, 1)
            }
        }
        0xf7 if field == 2 => rr(a, sf | 0x2a200000, d, 31, l),
        0xf7 if field == 3 => rr(a, sf | 0x6b000000, d, 31, l),
        0xd1 | 0xc1 | 0xd3 => {
            let shift = if op == 0xd3 {
                1
            } else {
                let bits = if op == 0xd1 { 1 } else { byte(input)? };
                a.movz(13, bits.into(), 0);
                13
            };
            let ins = match field {
                4 => 0x1ac02000,
                5 => 0x1ac02400,
                7 => 0x1ac02800,
                _ => return None,
            };
            rr(a, sf | ins, d, l, shift);
            rr(a, sf | 0x6a000000, 31, d, d);
        }
        _ => return None,
    }
    if store {
        if wide {
            a.str_imm(d, 14, 0)
        } else {
            a.str_w_imm(d, 14, 0)
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::Asm;

    #[test]
    fn rejects_unknown_truncated_and_unbound_templates() {
        for bytes in [
            &[0x0f, 0x0b][..],
            &[0x48, 0xb8, 1, 2],
            &[0x8b, 0x84],
            &[0x66, 0x81, 0x3c, 0x57, 1],
        ] {
            let mut a = Asm::new();
            a.bytes(bytes);
            assert!(a.finish().is_none());
        }
        let mut a = Asm::new();
        let missing = a.label();
        a.jmp(missing);
        assert!(a.finish().is_none());
    }
}
