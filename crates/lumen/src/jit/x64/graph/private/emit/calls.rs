use super::*;
impl Emitter<'_> {
    pub(super) fn call(
        &mut self,
        j: usize,
        c: &Chunk,
        src: Option<Op>,
        sp: i32,
        n: usize,
        method: bool,
        new: bool,
    ) -> Option<()> {
        let target = sp - 8 * (n as i32 + 1);
        let out = target - 8 * i32::from(method);
        let done = self.a.label();
        let known = match src {
            Some(Op::LoadName(k, _) | Op::LoadNameForCall(k, _)) => {
                self.m.funcs[j].bindings.get(c.jit_name(k)).copied()
            }
            _ => None,
        };
        let key = match src {
            Some(Op::GetMethod(k, _) | Op::GetProp(k, _)) => Some(c.jit_name(k)),
            _ => None,
        };
        for id in 1..self.m.funcs.len() {
            let token = function(id);
            if known.is_some_and(|v| v != token) {
                continue;
            }
            if let Some(key) = key {
                if self.m.field(key).is_none()
                    && !self
                        .m
                        .classes
                        .iter()
                        .any(|cl| cl.props.get(key) == Some(&token))
                    && !self
                        .m
                        .methods
                        .iter()
                        .any(|(_, k, v)| k.as_ref() == key && *v == token)
                    && !self
                        .m
                        .funcs
                        .iter()
                        .any(|f| f.props.get(key) == Some(&token))
                {
                    continue;
                }
            }
            let f = &self.m.funcs[id];
            let ctor = f.constructor;
            if new && ctor.is_none() {
                continue;
            }
            let body = f.body.clone();
            if let Body::Js(ref b) = body {
                if b.jit_frame().0 != n || (b.uses_this() && !method && !new) {
                    continue;
                }
            } else if n != 1 || (!method && !matches!(body, Body::String)) {
                continue;
            }
            let next = self.a.label();
            self.tag(target, token);
            self.a.jcc(0x85, next);
            match body {
                Body::Js(b) => {
                    if new {
                        self.record(ctor?, &[]);
                        self.store(target)
                    } else if b.uses_this() {
                        self.tag(out, OBJECT);
                        self.fail(0x85);
                        self.load(out);
                        self.store(target)
                    }
                    self.a.bytes(&[0x48, 0x81, 0xc7]);
                    self.imm(target);
                    self.a.bytes(&[0xe8]);
                    self.a.rel32(self.labels[id]);
                    self.a.mem(&[0x48, 0x8d], 0xbf, -target);
                    self.fail(0x82);
                    if new {
                        self.a.bytes(&[0x48, 0xb9]);
                        self.a.bytes(&UNDEF.to_le_bytes());
                        self.a.bytes(&[0x48, 0x39, 0xc8]);
                        self.fail(0x85);
                        self.load(target)
                    }
                }
                Body::Push => self.put(out, None, sp - 8),
                Body::CodeUnit => {
                    self.tag(out, STRING);
                    self.fail(0x85);
                    self.addr(out);
                    self.load_c(sp - 8);
                    self.a.bytes(&[0x49, 0x3b, 0x0c, 0x07]);
                    self.fail(0x83);
                    self.a.bytes(&[0x4c, 0x01, 0xf8, 0x0f, 0xb6, 0x44, 0x08, 8])
                }
                Body::String => {
                    self.a.mem(&[0x48, 0x8b], 0x97, sp - 8);
                    self.a.bytes(&[0x48, 0xb9]);
                    self.a.bytes(&(STRING + 8).to_le_bytes());
                    self.helper(text::join as *const () as usize)
                }
            }
            self.store(out);
            self.a.jmp(done);
            self.a.bind(next)
        }
        self.a.jmp(self.miss);
        self.a.bind(done);
        Some(())
    }
}
