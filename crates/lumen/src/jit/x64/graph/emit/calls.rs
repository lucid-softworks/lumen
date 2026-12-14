use super::*;

impl Emitter<'_> {
    pub(super) fn candidates(&self, c: &Chunk, op: Option<Op>) -> Vec<usize> {
        let mut out = Vec::new();
        let mut add = |x: i32| {
            if (REF..FRESH).contains(&x) {
                let j = ((x - REF) / STRIDE) as usize;
                if self.m.bodies.get(j).is_some_and(Option::is_some) && !out.contains(&j) {
                    out.push(j)
                }
            }
        };
        match op {
            Some(Op::LoadName(n, _) | Op::LoadNameForCall(n, _)) => {
                let off = self.m.globals[c.jit_name(n)];
                if off != MISS {
                    add(self.m.arena[off as usize / 4])
                }
            }
            Some(
                Op::GetMethod(n, _)
                | Op::GetProp(n, _)
                | Op::GetPropThis(n, _)
                | Op::GetPropLocal(_, n, _),
            ) => {
                for j in 1..self.m.objects.len() {
                    add(self.m.resolve(j, c.jit_name(n)))
                }
            }
            _ => {}
        }
        out
    }
    pub(super) fn dispatch(
        &mut self,
        c: &Chunk,
        src: Option<Op>,
        parent: Option<Op>,
        target: i32,
        argc: usize,
        method: bool,
        new: bool,
        propagate: usize,
    ) -> Option<()> {
        let done = self.a.label();
        self.load(target);
        let candidates = if new && self.m.persistent {
            self.m
                .constructors
                .keys()
                .map(|k| ((k - REF) / STRIDE) as usize)
                .collect()
        } else {
            self.candidates(c, src)
        };
        for j in candidates {
            let next = self.a.label();
            self.cmp(id(j));
            self.a.jcc(0x85, next);
            if new {
                if let Some(&class) = self.m.constructors.get(&id(j)) {
                    let array = class == self.m.array;
                    if array && argc == 1 {
                        self.sized_array(class, target + 4);
                    } else if array && argc != 0 {
                        self.a.jmp(self.miss)
                    } else {
                        self.allocate(class, array);
                        if !array {
                            self.store(target);
                            self.user_call(j, target, argc, propagate)?;
                            if self.m.persistent {
                                // Explicit object returns override the new
                                // receiver, including deferred literals.
                                self.a.bytes(&[0x8d, 0x90]);
                                self.imm(-INT);
                                self.a.bytes(&[0x81, 0xfa]);
                                self.imm(MISS - INT);
                                self.a.jcc(0x82, done);
                            }
                            self.cmp(REF);
                            self.a.jcc(0x8d, done);
                            self.load(target);
                        }
                    }
                } else {
                    self.a.jmp(self.miss)
                }
            } else {
                match &self.m.bodies[j] {
                    Some(Body::State(f)) if argc == 0 => self.state(f)?,
                    Some(Body::Factory) if argc == 2 => self.factory(target),
                    Some(Body::String) if argc == 1 => self.stringify(target),
                    Some(Body::Js(f)) => {
                        if method {
                            self.load(target - 4);
                            self.store(target)
                        } else {
                            self.literal(target, UNDEF)
                        }
                        if f.uses_this() {
                            self.load(target);
                            self.cmp(REF);
                            self.fail(0x8c)
                        }
                        self.user_call(j, target, argc, propagate)?;
                    }
                    Some(Body::Call) if method && argc >= 1 => {
                        self.load(target + 4);
                        self.cmp(REF);
                        self.fail(0x8c);
                        self.load(target - 4);
                        for k in self.candidates(c, parent) {
                            if !matches!(self.m.bodies[k], Some(Body::Js(_))) {
                                continue;
                            }
                            let skip = self.a.label();
                            self.cmp(id(k));
                            self.a.jcc(0x85, skip);
                            self.user_call(k, target + 4, argc - 1, propagate)?;
                            self.a.jmp(done);
                            self.a.bind(skip)
                        }
                        self.a.jmp(self.miss);
                    }
                    Some(Body::Push) if method && argc == 1 => {
                        self.load(target - 4);
                        self.push(target + 4)
                    }
                    Some(Body::Pop) if method && argc == 0 => {
                        self.load(target - 4);
                        self.pop()
                    }
                    _ => self.a.jmp(self.miss),
                }
            }
            self.a.jmp(done);
            self.a.bind(next)
        }
        self.a.jmp(self.miss);
        self.a.bind(done);
        Some(())
    }

    // Compare two scalar properties on external descriptors. These
    // immutable identities still read fresh values at each entry.
    fn comparator(&mut self, c: &Chunk, target: i32, select: bool) -> bool {
        use Op::*;
        let [GetPropLocal(0, x, _), GetPropLocal(1, y, _), op @ (Lt | Gt), Return, ReturnUndef] =
            c.jit_ops()
        else {
            return false;
        };
        if c.jit_frame().0 != 2 {
            return false;
        }
        let (x, y) = (c.jit_name(*x), c.jit_name(*y));
        if x == "length" || y == "length" {
            return false;
        }
        self.load(target + 4);
        self.load_c(target + 8);
        for r in [0, 1] {
            self.a.bytes(&[0x8d, 0x90 | r]);
            self.imm(-REF);
            self.a.bytes(&[0x81, 0xfa]);
            self.imm(FRESH - REF);
            self.fail(0x83);
        }
        self.a.bytes(&[0x41, 0x8b, 0x94, 7]);
        self.imm(self.m.offset(x).unwrap());
        self.a.bytes(&[0x45, 0x8b, 0x84, 0x0f]);
        self.imm(self.m.offset(y).unwrap());
        self.a.bytes(&[0x81, 0xfa]);
        self.imm(INT);
        self.fail(0x8d);
        self.a.bytes(&[0x41, 0x81, 0xf8]);
        self.imm(INT);
        self.fail(0x8d);
        self.a.bytes(&[0x44, 0x39, 0xc2]);
        if select {
            self.a
                .bytes(&[0x0f, if matches!(op, Lt) { 0x4d } else { 0x4e }, 0xc1])
        } else {
            self.boolean(if matches!(op, Lt) { 0x9c } else { 0x9f })
        }
        true
    }
    pub(super) fn user_call(
        &mut self,
        j: usize,
        target: i32,
        argc: usize,
        propagate: usize,
    ) -> Option<()> {
        let Body::Js(f) = self.m.bodies[j].as_ref()? else {
            return None;
        };
        if !self.m.persistent && argc == 2 && f.jit_frame().0 == 2 {
            if self.comparator(f, target, false) {
                return Some(());
            }
            use Op::*;
            if let [LoadThis, m @ GetMethod(k, _), LoadLocal(0), LoadLocal(1), CallWithThis(2, _), JumpIfFalse(8), LoadLocal(0), Jump(9), LoadLocal(1), Return, ReturnUndef] =
                f.jit_ops()
            {
                let name = f.jit_name(*k);
                if !self.m.field(name) && name != "length" {
                    if let [index] = self.candidates(f, Some(*m)).as_slice() {
                        if let Some(Body::Js(c)) = &self.m.bodies[*index] {
                            self.load(target);
                            self.get(name)?;
                            self.cmp(id(*index));
                            self.fail(0x85);
                            if self.comparator(c, target, true) {
                                return Some(());
                            }
                        }
                    }
                }
            }
        }
        for s in argc..f.jit_frame().0 {
            self.literal(target + local(s as u16), UNDEF)
        }
        // A nested call may clobber r10/r11 or replace the backing field.
        self.induction = None;
        self.a.bytes(&[0x41, 0xff, 0xcc]);
        self.fail(0x84);
        self.a.mem(&[0x48, 0x8d], 0xbf, target);
        self.a.bytes(&[0xe8]);
        self.a.rel32(self.labels[j]);
        self.a.mem(&[0x48, 0x8d], 0xbf, -target);
        self.a.bytes(&[0x41, 0xff, 0xc4]);
        self.a.jcc(0x82, propagate);
        Some(())
    }

    // Private arrays only expose indexed reads, writes, length, push and
    // pop. With indexed prototypes excluded at entry, holes read as undefined.
    fn sized_array(&mut self, class: i32, length: i32) {
        const CAP: i32 = 16;
        self.load(length);
        self.cmp(CAP);
        self.fail(0x87); // unsigned, also excludes negative numbers and tags
        self.allocate(class, true);
        // Reserve the rest of the inline buffer after the first two slots.
        self.a.bytes(&[0x41, 0x83, 0xc6, ((CAP - 2) * 4) as u8]);
        self.a.bytes(&[0x41, 0x81, 0xfe]);
        self.imm(END);
        self.fail(0x87);
        self.load_c(length);
        self.heap(0x89, 7, 4);
        self.a.bytes(&[0x41, 0xc7, 0x44, 7, 8]);
        self.imm(CAP);
        for j in 0..CAP {
            self.a.bytes(&[0x41, 0xc7, 0x44, 7, (16 + 4 * j) as u8]);
            self.imm(UNDEF);
        }
    }

    pub(super) fn allocate(&mut self, class: i32, array: bool) {
        let size = if array { 32 } else { self.m.size };
        self.a.bytes(&[0x44, 0x89, 0xf0, 0x41, 0x81, 0xc6]);
        self.imm(size);
        self.a.bytes(&[0x41, 0x81, 0xfe]);
        self.imm(END);
        self.fail(0x87);
        if array {
            self.a.bytes(&[0x83, 0xc0, 4]);
        }
        self.a.bytes(&[0x41, 0xc7, 4, 7]);
        self.imm(class);
        if array {
            self.a.bytes(&[0x41, 0xc7, 0x44, 7, 4]);
            self.imm(0);
            self.a.bytes(&[0x41, 0xc7, 0x44, 7, 8]);
            self.imm(2);
            self.a.bytes(&[0x8d, 0x48, 16]);
            self.heap(0x89, 7, 12);
        } else {
            if self.m.persistent {
                self.a.bytes(&[0x41, 0xc7, 0x44, 7, 4]);
                self.imm(0);
            }
            for off in (HEADER..size).step_by(16) {
                self.a.bytes(&[0xf3, 0x41, 0x0f, 0x7f]);
                if off < 128 {
                    self.a.bytes(&[0x44, 7, off as u8])
                } else {
                    self.a.bytes(&[0x84, 7]);
                    self.imm(off)
                }
            }
            // Reads see the inherited value until the first own store.
            let proto = ((class - REF) / STRIDE) as usize;
            for key in &self.m.fields {
                let value = self.m.resolve(proto, key);
                if value != MISS {
                    self.a.bytes(&[0x41, 0xc7, 0x84, 7]);
                    self.imm(self.m.offset(key).unwrap());
                    self.imm(value);
                }
            }
        }
    }

    pub(super) fn push(&mut self, arg: i32) {
        self.invalidate(None);
        self.array_check();
        self.a
            .bytes(&[0x41, 0x8b, 0x4c, 7, 4, 0x41, 0x3b, 0x4c, 7, 8]);
        let room = self.a.label();
        self.a.jcc(0x82, room);
        // Double the buffer within the arena. Old elements remain valid
        // until the copy completes, and no pointers escape into JS.
        self.a
            .bytes(&[0x44, 0x89, 0xf2, 0x44, 0x8d, 0x34, 0xca, 0x41, 0x81, 0xfe]);
        self.imm(END);
        self.fail(0x87);
        self.a.bytes(&[
            0x41, 0xd1, 0x64, 7, 8, 0x41, 0x8b, 0x74, 7, 12, 0x41, 0x89, 0x54, 7, 12,
        ]);
        self.a.bytes(&[
            0x57, 0x49, 0x8d, 0x3c, 0x17, 0x49, 0x8d, 0x34, 0x37, 0xf3, 0xa5, 0x5f,
        ]);
        self.a.bytes(&[0x41, 0x8b, 0x4c, 7, 4]);
        self.a.bind(room);
        self.a.bytes(&[0x41, 0xff, 0x44, 7, 4]);
        self.heap(0x8b, 7, 12);
        self.a.bytes(&[0x8d, 4, 0x88, 0x8d, 0x51, 1]);
        self.load_c(arg);
        self.heap(0x89, 7, 0);
        self.a.bytes(&[0x89, 0xd0]);
    }
    pub(super) fn pop(&mut self) {
        self.invalidate(None);
        self.array_check();
        self.a.bytes(&[0x41, 0x8b, 0x4c, 7, 4, 0x85, 0xc9]);
        self.fail(0x84);
        self.a.bytes(&[0x41, 0xff, 0x4c, 7, 4]);
        self.heap(0x8b, 7, 12);
        self.a.bytes(&[0x8d, 0x44, 0x88, 0xfc]);
        self.heap(0x8b, 7, 0)
    }
}
