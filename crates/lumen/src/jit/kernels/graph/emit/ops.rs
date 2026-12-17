use super::*;
impl Emitter<'_> {
    pub(super) fn get(&mut self, name: &str) -> Option<()> {
        if name == "length" && !self.m.persistent {
            self.array_check();
            self.heap(0x8b, 7, 4);
        } else {
            self.cmp(REF);
            self.fail(0x8c);
            if !self.m.field(name) {
                self.heap(0x8b, 7, 0)
            } else {
                self.a.bytes(&[0xa8, 4]);
                self.fail(0x85);
            }
            self.heap(0x8b, 7, self.m.offset(name)?);
            self.cmp(MISS);
            self.fail(0x84)
        }
        Some(())
    }
    pub(super) fn writable(&mut self) {
        self.cmp(FRESH);
        self.fail(0x8c);
        self.a.bytes(&[0xa8, 4]);
        self.fail(0x85)
    }
    pub(super) fn array_check(&mut self) {
        self.cmp(FRESH);
        self.fail(0x8c);
        self.a.bytes(&[0xa8, 4]);
        self.fail(0x84)
    }
    pub(super) fn element(&mut self, sp: i32, write: bool, receiver: Option<u16>) {
        let index = if write { sp - 8 } else { sp - 4 };
        let base = receiver.map(local).unwrap_or(index - 4);
        self.load(base);
        self.array_check();
        self.load_c(index);
        self.a.bytes(&[0x41, 0x3b, 0x4c, 7, 4]);
        self.fail(0x83);
        self.heap(0x8b, 7, 12);
        self.a.bytes(&[0x8d, 4, 0x88]); // eax = data + 4*index
        if write {
            self.invalidate(None);
            self.load_c(sp - 4);
            self.heap(0x89, 7, 0)
        } else {
            self.heap(0x8b, 7, 0);
            self.store(if receiver.is_some() { index } else { base })
        }
    }
    // All singleton tags other than true and nonempty strings are falsy.
    pub(super) fn truth(&mut self) {
        self.a.bytes(&[0x8d, 0x88]);
        self.imm(-FALSE);
        self.a.bytes(&[
            0x83, 0xf9, 3, 0x0f, 0x97, 0xc2, 0x85, 0xc0, 0x0f, 0x95, 0xc1, 0x20, 0xca,
        ]);
    }
    pub(super) fn boolean(&mut self, cc: u8) {
        self.a.bytes(&[0x0f, cc ^ 1, 0xc0, 0x0f, 0xb6, 0xc0, 0x05]);
        self.imm(TRUE);
    }
    pub(super) fn number(&mut self, reg: u8) {
        self.a.bytes(&[0x8d, 0x90 | reg]);
        self.imm(INT);
        self.a.bytes(&[0x81, 0xfa]);
        self.imm(INT * 2);
        self.fail(0x83);
    }
    pub(super) fn update(&mut self, k: UpdKind, out: i32) {
        use UpdKind::*;
        if matches!(k, PostInc | PostDec) {
            self.store(out)
        }
        self.a.bytes(&[
            0xff,
            if matches!(k, PreInc | PostInc | IncDiscard) {
                0xc0
            } else {
                0xc8
            },
        ]);
        self.number(0);
        if matches!(k, PreInc | PreDec) {
            self.store(out)
        }
    }
    pub(super) fn arithmetic(&mut self, op: Op) {
        use Op::*;
        match op {
            Add | Sub => {
                self.a
                    .bytes(&[if matches!(op, Add) { 1 } else { 0x29 }, 0xc8]);
                self.number(0)
            }
            Mul => {
                self.a.bytes(&[0x89, 0xc2, 0x31, 0xca, 0x0f, 0xaf, 0xc1]);
                self.fail(0x80);
                let nonzero = self.a.label();
                self.a.bytes(&[0x85, 0xc0]);
                self.a.jcc(0x85, nonzero);
                self.a.bytes(&[0x85, 0xd2]);
                self.fail(0x88);
                self.a.bind(nonzero);
                self.number(0)
            }
            Div => {
                // Positive divisors avoid negative zero and division traps.
                self.a.bytes(&[0x85, 0xc9]);
                self.fail(0x8e);
                self.a.bytes(&[0x99, 0xf7, 0xf9, 0x85, 0xd2]);
                self.fail(0x85)
            }
            _ => unreachable!(),
        }
    }
    pub(super) fn binary(&mut self, op: Op, sp: i32) {
        use Op::*;
        self.load(sp - 8);
        self.load_c(sp - 4);
        let done = self.a.label();
        if self.m.persistent
            && matches!(
                op,
                EqEq | NotEq | StrictEq | StrictNotEq | Lt | Gt | Le | Ge
            )
        {
            self.fraction_compare(op, done)
        }
        if matches!(op, EqEq | NotEq | StrictEq | StrictNotEq) {
            // Text values are markers for dead strings, never identities.
            for reg in [0, 1] {
                self.a.bytes(&[0x8d, 0x90 | reg]);
                self.imm(-TEXT);
                self.a.bytes(&[0x85, 0xd2]);
                self.fail(0x84);
                self.a.bytes(&[0x81, 0xfa]);
                self.imm(EMPTY - TEXT);
                self.fail(0x84)
            }
            if matches!(op, EqEq | NotEq) {
                let plain = self.a.label();
                let nullish = self.a.label();
                self.a.bytes(&[0x8d, 0x90]);
                self.imm(-UNDEF);
                self.a.bytes(&[0x83, 0xfa, 1]);
                self.a.jcc(0x86, nullish);
                self.a.bytes(&[0x8d, 0x91]);
                self.imm(-UNDEF);
                self.a.bytes(&[0x83, 0xfa, 1]);
                self.a.jcc(0x86, plain);
                // Both numbers, both objects, or identical primitive tags.
                self.a.bytes(&[0x39, 0xc8]);
                self.a.jcc(0x84, plain);
                let numbers = self.a.label();
                self.cmp(INT);
                self.a.jcc(0x8c, numbers);
                self.cmp(REF);
                self.fail(0x8c);
                self.a.bytes(&[0x81, 0xf9]);
                self.imm(REF);
                self.fail(0x8c);
                self.a.jmp(plain);
                self.a.bind(numbers);
                self.number(1);
                self.a.jmp(plain);
                self.a.bind(nullish);
                self.a.bytes(&[0x8d, 0x91]);
                self.imm(-UNDEF);
                self.a.bytes(&[0x83, 0xfa, 1]);
                self.boolean(if matches!(op, EqEq) { 0x96 } else { 0x97 });
                self.a.jmp(done);
                self.a.bind(plain);
            }
            self.a.bytes(&[0x39, 0xc8]);
            self.boolean(if matches!(op, EqEq | StrictEq) {
                0x94
            } else {
                0x95
            })
        } else {
            self.number(1);
            if matches!(op, Add) {
                let numeric = self.a.label();
                let text = self.a.label();
                self.cmp(TEXT);
                self.a.jcc(0x84, text);
                self.cmp(EMPTY);
                self.a.jcc(0x85, numeric);
                self.a.bind(text);
                self.a.bytes(&[0xb8]);
                self.imm(TEXT);
                self.a.jmp(done);
                self.a.bind(numeric);
            }
            self.number(0);
            match op {
                Add | Sub | Mul | Div => self.arithmetic(op),
                // Signed 29-bit operands are closed under these operations.
                BitAnd => self.a.bytes(&[0x21, 0xc8]),
                BitOr => self.a.bytes(&[0x09, 0xc8]),
                BitXor => self.a.bytes(&[0x31, 0xc8]),
                Shr => self.a.bytes(&[0xd3, 0xf8]),
                Lt | Le | Gt | Ge => {
                    self.a.bytes(&[0x39, 0xc8]);
                    self.boolean(match op {
                        Lt => 0x9c,
                        Le => 0x9e,
                        Gt => 0x9f,
                        _ => 0x9d,
                    })
                }
                _ => unreachable!(),
            }
        }
        self.a.bind(done);
        self.store(sp - 8)
    }
}
