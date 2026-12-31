//! Extra templates for persistent, fixed-layout record arenas.
use super::super::records::{LIMIT, LOG};
use super::*;

impl Emitter<'_> {
    // Header byte 4 holds the own-field mask. The next three bytes
    // hold eight three-bit indices, most recent in the low bits.
    pub(super) fn record_write(&mut self, off: i32) {
        let k = (off - HEADER) / 4;
        let known = self.a.label();
        // No static object pointers or transient strings may escape.
        self.a.bytes(&[0x8d, 0x91]);
        self.imm(-MISS);
        self.a.bytes(&[0x81, 0xfa]);
        self.imm(FRACTION - MISS);
        self.fail(0x82);
        self.a.bytes(&[0x8d, 0x91]);
        self.imm(-REF);
        self.a.bytes(&[0x81, 0xfa]);
        self.imm(FRESH - REF);
        self.fail(0x82);
        self.a.bytes(&[0x41, 0xf6, 0x44, 7, 4, 1 << k]);
        self.a.jcc(0x85, known);
        self.cmp(FRESH);
        self.fail(0x84); // owner's shape must be stable
        self.a.bytes(&[
            0x41, 0x8b, 0x54, 7, 4, 0x41, 0x89, 0xd1, 0x30, 0xd2, 0xc1, 0xe2, 3, 0x44, 0x88, 0xca,
            0x81, 0xca,
        ]);
        self.imm((k << 8) | (1 << k));
        self.a.bytes(&[0x41, 0x89, 0x54, 7, 4]);
        self.a.bind(known)
    }
    pub(super) fn fraction_compare(&mut self, op: Op, done: usize) {
        use Op::*;
        let regular = self.a.label();
        for r in [0, 1] {
            self.a.bytes(&[0x8d, 0x90 | r]);
            self.imm(-FRACTION);
            self.a.bytes(&[0x81, 0xfa]);
            self.imm(INT);
            self.a.jcc(0x83, regular);
        }
        self.a.bytes(&[0x39, 0xc8]);
        self.boolean(match op {
            EqEq | StrictEq => 0x94,
            NotEq | StrictNotEq => 0x95,
            Lt => 0x9c,
            Le => 0x9e,
            Gt => 0x9f,
            _ => 0x9d,
        });
        self.a.jmp(done);
        self.a.bind(regular);
        // A postponed string conversion can't participate in equality.
        for r in [0, 1] {
            self.a.bytes(&[0x8d, 0x90 | r]);
            self.imm(-TEXT);
            self.a.bytes(&[0x81, 0xfa]);
            self.imm(INT);
            self.fail(0x82);
        }
    }
    pub(super) fn stringify(&mut self, t: i32) {
        self.load(t + 4);
        self.a.bytes(&[0x2d]);
        self.imm(FRACTION);
        self.cmp(INT);
        self.fail(0x83);
        self.a.bytes(&[5]);
        self.imm(TEXT)
    }
    // Save pure calls in program order. The runtime proves the recipe
    // before committing the arena and gives each invocation a fresh ID.
    pub(super) fn factory(&mut self, t: i32) {
        self.load(t + 8);
        self.a.bytes(&[0x2d]);
        self.imm(TEXT);
        self.cmp(INT);
        self.fail(0x83);
        self.a.bytes(&[0x89, 0xc1]);
        self.global(0x8b, 12);
        self.cmp(LIMIT);
        self.fail(0x83);
        self.a.bytes(&[0x41, 0x89, 0x8c, 0xc7]);
        self.imm(LOG);
        self.load_c(t + 4);
        self.number(1);
        self.a.bytes(&[0x41, 0x89, 0x8c, 0xc7]);
        self.imm(LOG + 4);
        self.a.bytes(&[0xff, 0xc0]);
        self.global(0x89, 12);
        self.a.bytes(&[0x41, 0x03, 0x87]);
        self.imm(REF + 4)
    }
    // Straight-line integer closures. Additions may wrap only when
    // consumed by ToInt32. Require a signed value at each binding store.
    pub(super) fn state(&mut self, c: &Chunk) -> Option<()> {
        use Op::*;
        let mut stack = vec![];
        let mut name = None;
        let ops = c.jit_ops();
        let [body @ .., Const(div), Div, Return, ReturnUndef] = ops else {
            return None;
        };
        let Value::Num(d) = c.graph_const(*div) else {
            return None;
        };
        let divisor = *d as i32;
        if !(1..=INT).contains(&divisor) || (divisor & (divisor - 1)) != 0 || divisor as f64 != *d {
            return None;
        }
        for op in body {
            let depth = stack.len() as i32;
            if depth >= 32 {
                return None;
            }
            let slot = LOG - 256 - REF + depth * 4;
            match *op {
                LoadName(n, _) | StoreNameCached(n, _) => {
                    if name.replace(n).is_some_and(|old| old != n) {
                        return None;
                    }
                    if matches!(op, LoadName(..)) {
                        self.global(0x8b, 8);
                        stack.push(31)
                    } else {
                        if stack.pop()? != 31 {
                            return None;
                        }
                        self.global(0x8b, slot - 4);
                        self.global(0x89, 8);
                        continue;
                    }
                }
                Const(k) => {
                    let Value::Num(n) = c.graph_const(k) else {
                        return None;
                    };
                    if *n < i32::MIN as f64
                        || *n > u32::MAX as f64
                        || ((*n as i64) as f64).to_bits() != n.to_bits()
                    {
                        return None;
                    }
                    self.a.bytes(&[0xb8]);
                    self.imm(*n as i64 as i32);
                    stack.push(if *n <= i32::MAX as f64 { 31 } else { 32 })
                }
                Add | Sub | BitAnd | BitOr | BitXor | Shl | Shr | UShr => {
                    let bits = stack.pop()?.max(stack.pop()?);
                    self.global(0x8b, slot - 4);
                    self.a.bytes(&[0x89, 0xc1]);
                    self.global(0x8b, slot - 8);
                    self.a.bytes(match op {
                        Add => &[1, 0xc8],
                        Sub => &[0x29, 0xc8],
                        BitAnd => &[0x21, 0xc8],
                        BitOr => &[9, 0xc8],
                        BitXor => &[0x31, 0xc8],
                        Shl => &[0xd3, 0xe0],
                        Shr => &[0xd3, 0xf8],
                        _ => &[0xd3, 0xe8],
                    });
                    let width = match op {
                        Add | Sub => bits + 1,
                        UShr => 32,
                        _ => 31,
                    };
                    if width > 52 {
                        return None;
                    }
                    stack.push(width)
                }
                _ => return None,
            }
            self.global(0x89, LOG - 256 - REF + 4 * (stack.len() as i32 - 1))
        }
        if stack != [31] {
            return None;
        }
        self.global(0x8b, LOG - 256 - REF);
        self.cmp(divisor);
        self.fail(0x83);
        self.a.bytes(&[0x85, 0xc0]);
        self.fail(0x84);
        self.a
            .bytes(&[0xc1, 0xe0, (INT / divisor).trailing_zeros() as u8, 5]);
        self.imm(FRACTION);
        Some(())
    }
}
