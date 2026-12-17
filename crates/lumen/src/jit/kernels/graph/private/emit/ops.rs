use super::*;
impl Emitter<'_> {
    pub(super) fn get(&mut self, src: i32, name: &str, method: bool) {
        if name == "length" {
            let len = self.a.label();
            self.tag(src, ARRAY);
            self.a.jcc(0x84, len);
            self.tag(src, STRING);
            self.fail(0x85);
            self.a.bind(len);
            self.addr(src);
            self.heap(false, 0);
            return;
        }
        let done = self.a.label();
        let mut other = false;
        for k in 0..self.m.methods.len() {
            let (tag, ref key, x) = self.m.methods[k];
            if key.as_ref() != name {
                continue;
            }
            let next = self.a.label();
            self.tag(src, tag);
            self.a.jcc(0x85, next);
            self.mov(x);
            self.a.jmp(done);
            self.a.bind(next);
            other = true;
        }
        for j in 0..self.m.funcs.len() {
            if let Some(&x) = self.m.funcs[j].props.get(name).filter(|&&x| x != MISS) {
                let next = self.a.label();
                self.tag(src, function(j));
                self.a.jcc(0x85, next);
                self.mov(x);
                self.a.jmp(done);
                self.a.bind(next);
                other = true;
            }
        }
        self.tag(src, OBJECT);
        self.fail(0x85);
        self.addr(src);
        if let Some(off) = self.m.field(name) {
            self.heap(false, off)
        } else {
            self.heap(false, 0);
            for j in 0..self.m.classes.len() {
                let x = self.m.classes[j].props[name];
                if x == MISS || ((method || other) && x == UNDEF) {
                    continue;
                }
                let next = self.a.label();
                self.a.bytes(&[0x3d]);
                self.imm(j as i32);
                self.a.jcc(0x85, next);
                self.mov(x);
                self.a.jmp(done);
                self.a.bind(next)
            }
            self.a.jmp(self.miss)
        }
        self.a.bind(done)
    }
    pub(super) fn record(&mut self, class: usize, init: &[(i32, i32)]) {
        let n = self.m.fields.len();
        self.bump(8 * (n as i32 + 1));
        self.a.bytes(&[0x41, 0xb9]);
        self.imm(class as i32);
        self.a.bytes(&[0x4d, 0x89, 0x0c, 0x07]);
        let mut last = None;
        for k in 0..n {
            let off = 8 + 8 * k as i32;
            if let Some(&(_, slot)) = init.iter().rev().find(|(o, _)| *o == off) {
                self.load_c(slot);
                last = None
            } else {
                let v = self.m.classes[class].props[&self.m.fields[k]];
                if last != Some(v) {
                    self.a.bytes(&[0x48, 0xb9]);
                    self.a.bytes(&v.to_le_bytes());
                    last = Some(v)
                }
            }
            self.heap(true, off)
        }
        self.tagged(OBJECT)
    }
    pub(super) fn array(&mut self, base: i32, n: usize, items: Option<&[Value]>) -> Option<()> {
        if n > 128 {
            return None;
        }
        // A distinct header keeps identity and aliases. Capacity zero on
        // nonempty arrays marks immutable literal storage until first write.
        let shared = if let Some(values) = items {
            let words: Vec<_> = values
                .iter()
                .map(|v| self.constant(v).map(|x| x as u64))
                .collect::<Option<_>>()?;
            let ptr = self.m.data.len() * 8;
            self.m.data.extend(words);
            Some(ptr)
        } else {
            None
        };
        self.bump(if shared.is_some() {
            24
        } else {
            24 + 8 * n as i32
        });
        self.a.bytes(&[0xb9]);
        self.imm(n as i32);
        self.heap(true, 0);
        if let Some(ptr) = shared {
            self.a.bytes(&[0x31, 0xc9]);
            self.heap(true, 8);
            self.a.bytes(&[0xb9]);
            self.imm(ptr as i32);
            self.heap(true, 16);
        } else {
            self.heap(true, 8);
            self.a.bytes(&[0x8d, 0x48, 24]);
            self.heap(true, 16);
            for k in 0..n {
                self.load_c(base + 8 * k as i32);
                self.heap(true, 24 + 8 * k as i32)
            }
        }
        self.tagged(ARRAY);
        self.store(base);
        Some(())
    }
    pub(super) fn element(&mut self, src: i32, index: i32) {
        self.tag(src, ARRAY);
        self.fail(0x85);
        self.addr(src);
        self.load_c(index);
        self.a.bytes(&[0x49, 0x3b, 0x0c, 0x07]);
        self.fail(0x83);
        self.heap(false, 16);
        self.a.bytes(&[0x4c, 0x01, 0xf8, 0x48, 0x8b, 0x04, 0xc8])
    }
    #[cfg(lumen_arm64)]
    pub(super) fn helper(&mut self, f: usize) {
        self.a.helper(f);
        self.fail(0x84);
        self.a.bytes(&[0x41, 0x89, 0xd6]);
    }
    #[cfg(lumen_x64)]
    pub(super) fn helper(&mut self, f: usize) {
        // SysV: rdx, rcx and (for writes) r8 contain the inputs.
        self.a.bytes(&[
            0x55, 0x48, 0x89, 0xe5, 0x57, 0x48, 0x83, 0xe4, 0xf0, 0x4c, 0x89, 0xff, 0x44, 0x89,
            0xf6,
        ]);
        self.mov(f as i64);
        self.a
            .bytes(&[0xff, 0xd0, 0x48, 0x8b, 0x7d, 0xf8, 0xc9, 0x85, 0xd2]);
        self.fail(0x84);
        self.a.bytes(&[0x41, 0x89, 0xd6])
    }
    pub(super) fn put(&mut self, src: i32, index: Option<i32>, value: i32) {
        self.a.mem(&[0x48, 0x8b], 0x97, src);
        if let Some(k) = index {
            self.load_c(k)
        } else {
            self.a.bytes(&[0x48, 0xb9]);
            self.a.bytes(&MISS.to_le_bytes())
        }
        self.a.mem(&[0x4c, 0x8b], 0x87, value);
        self.helper(text::put as *const () as usize)
    }
    pub(super) fn boolean(&mut self, cc: u8) {
        self.a.bytes(&[0x0f, cc, 0xc0, 0x0f, 0xb6, 0xc0]);
        self.tagged(FALSE)
    }
    pub(super) fn truth(&mut self, src: i32) {
        let plain = self.a.label();
        let done = self.a.label();
        self.load(src);
        self.tag(src, STRING);
        self.a.jcc(0x85, plain);
        self.addr(src);
        self.heap(false, 0);
        self.a.jmp(done);
        self.a.bind(plain);
        self.a.bytes(&[0x48, 0xb9]);
        self.a.bytes(&UNDEF.to_le_bytes());
        self.a.bytes(&[
            0x48, 0x89, 0xc2, 0x48, 0x29, 0xca, 0x48, 0x83, 0xfa, 3, 0x48, 0x19, 0xc9, 0x48, 0xf7,
            0xd1, 0x48, 0x21, 0xc8,
        ]);
        self.a.bind(done);
        self.a.bytes(&[0x48, 0x85, 0xc0])
    }
    fn number(&mut self, reg: u8, slow: usize) {
        self.a.bytes(&[0x48, 0xba]);
        self.a.bytes(&LIMIT.to_le_bytes());
        self.a
            .bytes(&[0x48, 0x01, 0xc2 | (reg << 3), 0x48, 0xc1, 0xea, 54]);
        self.a.jcc(0x85, slow)
    }
    pub(super) fn negate(&mut self, x: i32) {
        self.load(x);
        self.number(0, self.miss);
        self.a.bytes(&[0x48, 0xf7, 0xd8]);
        self.fail(0x84); // -0
        self.number(0, self.miss);
        self.store(x)
    }
    pub(super) fn update(&mut self, x: i32, k: UpdKind, out: i32) {
        use UpdKind::*;
        self.load(x);
        self.number(0, self.miss);
        if matches!(k, PostInc | PostDec) {
            self.store(out)
        }
        self.a.bytes(&[
            0x48,
            0xff,
            if matches!(k, PreInc | PostInc | IncDiscard) {
                0xc0
            } else {
                0xc8
            },
        ]);
        self.number(0, self.miss);
        self.store(x);
        if matches!(k, PreInc | PreDec) {
            self.store(out)
        }
    }
    // Only bypass the following branch for a forward edge. Other predecessors
    // still enter its normal truthiness test with a materialized operand.
    pub(super) fn compare_branch(&mut self, op: Op, sp: i32, no: usize, yes: usize) {
        use Op::*;
        self.load(sp - 16);
        self.load_c(sp - 8);
        self.number(0, self.miss);
        self.number(1, self.miss);
        self.a.bytes(&[0x48, 0x39, 0xc8]);
        self.a.jcc(
            match op {
                Lt => 0x8d,
                Gt => 0x8e,
                Le => 0x8f,
                Ge => 0x8c,
                EqEq => 0x85,
                _ => 0x84,
            },
            no,
        );
        self.a.jmp(yes)
    }
    pub(super) fn binary(&mut self, op: Op, sp: i32) {
        use Op::*;
        let l = sp - 16;
        let r = sp - 8;
        self.load(l);
        self.load_c(r);
        if matches!(op, StrictEq | StrictNotEq) {
            // Strings compare by contents, and distinct closures can
            // share a code label and capture block.
            for s in [l, r] {
                self.tag(s, STRING);
                self.fail(0x8d)
            }
        } else if matches!(op, Add) {
            let concat = self.a.label();
            let done = self.a.label();
            self.number(0, concat);
            self.number(1, concat);
            self.a.bytes(&[0x48, 0x01, 0xc8]);
            self.number(0, self.miss);
            self.a.jmp(done);
            self.a.bind(concat);
            // A one-entry cache per Add site is valid only in this invocation.
            // String contents are immutable and offsets are never recycled.
            let cache = (8 * self.m.data.len()) as i32;
            self.m.data.extend([MISS as u64, 0, 0]);
            let cold = self.a.label();
            self.a.bytes(&[0x49, 0x3b, 0x87]);
            self.imm(cache);
            self.a.jcc(0x85, cold);
            self.a.bytes(&[0x49, 0x3b, 0x8f]);
            self.imm(cache + 8);
            self.a.jcc(0x85, cold);
            self.a.bytes(&[0x49, 0x8b, 0x87]);
            self.imm(cache + 16);
            self.a.jmp(done);
            self.a.bind(cold);
            self.a.bytes(&[0x49, 0x89, 0x87]);
            self.imm(cache);
            self.a.bytes(&[0x49, 0x89, 0x8f]);
            self.imm(cache + 8);
            self.a.bytes(&[0x48, 0x89, 0xc2]);
            self.helper(text::join as *const () as usize);
            self.a.bytes(&[0x49, 0x89, 0x87]);
            self.imm(cache + 16);
            self.a.bind(done);
            self.store(l);
            return;
        } else {
            self.number(0, self.miss);
            self.number(1, self.miss)
        }
        match op {
            Sub => {
                self.a.bytes(&[0x48, 0x29, 0xc8]);
                self.number(0, self.miss)
            }
            Mul => {
                self.a.bytes(&[0x48, 0x0f, 0xaf, 0xc1]);
                self.fail(0x80);
                let ok = self.a.label();
                self.a.bytes(&[0x48, 0x85, 0xc0]);
                self.a.jcc(0x85, ok);
                self.a.mem(&[0x48, 0x0b], 0x8f, l);
                self.fail(0x88); // negative zero
                self.a.bind(ok);
                self.number(0, self.miss)
            }
            BitAnd | BitOr | BitXor | Shl | Shr | UShr => {
                self.a.bytes(match op {
                    BitAnd => &[0x21, 0xc8],
                    BitOr => &[0x09, 0xc8],
                    BitXor => &[0x31, 0xc8],
                    Shl => &[0xd3, 0xe0],
                    Shr => &[0xd3, 0xf8],
                    _ => &[0xd3, 0xe8],
                });
                if !matches!(op, UShr) {
                    self.a.bytes(&[0x48, 0x98])
                }
            }
            _ => {
                self.a.bytes(&[0x48, 0x39, 0xc8]);
                self.boolean(match op {
                    Lt => 0x9c,
                    Gt => 0x9f,
                    Le => 0x9e,
                    Ge => 0x9d,
                    EqEq | StrictEq => 0x94,
                    _ => 0x95,
                })
            }
        }
        self.store(l)
    }
}
