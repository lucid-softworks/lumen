//! Within a call-free expression run keep the last few proven view descriptors
//! in volatile XMM registers. A feedback kind only selects an encoding. The
//! first access must prove the binding, current storage and kind. Every access
//! checks bounds and touches live bytes, including overlapping views.
use super::{owner, Asm};
use crate::value::{JitLayout, TaKind};

pub(super) enum Key {
    Number,
    // The key is an exact integer of at most 53 magnitude bits.
    Integral,
    // The preceding bitwise operation left its result sign- or zero-extended.
    Accumulator,
    Saved,
}

#[derive(Clone, Default)]
pub(super) struct Views(Vec<(u32, TaKind)>, usize);
impl Views {
    pub(super) fn entries(&self) -> &[(u32, TaKind)] {
        &self.0
    }
    pub(super) fn kind(&self, name: u32) -> Option<TaKind> {
        self.0
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, kind)| *kind)
    }
    pub(super) fn limit(&mut self, limit: usize) {
        self.1 = 8 - limit;
    }
    pub(super) fn ready(&self, name: u32, kind: TaKind, store: bool) -> bool {
        !matches!(kind, TaKind::F16 | TaKind::I64 | TaKind::U64)
            && !(store && kind == TaKind::U8Clamped)
            && self.0.contains(&(name, kind))
    }
    pub(super) fn guard(
        &mut self,
        a: &mut Asm,
        layout: &JitLayout,
        name: u32,
        binding: usize,
        kind: TaKind,
        borrow: usize,
        miss: usize,
    ) {
        owner(a, binding, borrow, miss);
        a.bytes(&[0x31, 0xc0]);
        super::super::typed::probe(a, layout, miss, None);
        a.bytes(&[0x83, 0xf9, kind as u8]);
        a.jcc(0x85, miss);
        if !cfg!(windows) && self.0.len() + self.1 < 8 {
            a.bytes(&[0x66, 0x4d, 0x0f, 0x6e, 0xc0 | (self.0.len() as u8) << 3]);
            self.0.push((name, kind));
        }
    }
    pub(super) fn access(
        &mut self,
        a: &mut Asm,
        layout: &JitLayout,
        name: u32,
        binding: usize,
        kind: TaKind,
        borrow: usize,
        miss: usize,
        index: u8,
        store: bool,
        key: Key,
    ) -> bool {
        use TaKind::*;
        if matches!(kind, F16 | I64 | U64) || (store && kind == U8Clamped) {
            return false;
        }
        if let Some(i) = self.0.iter().position(|entry| *entry == (name, kind)) {
            a.bytes(&[0x66, 0x4d, 0x0f, 0x7e, 0xc0 | (i as u8) << 3]); // r8 = xmm8+i
        } else {
            self.guard(a, layout, name, binding, kind, borrow, miss);
        }
        match key {
            Key::Number | Key::Integral => a.bytes(&[0xf2, 0x48, 0x0f, 0x2c, 0xc0 | index]),
            Key::Accumulator => {}
            Key::Saved => a.bytes(&[0x48, 0x89, 0xf8]), // rax=rdi
        }
        a.bytes(&[0x49, 0x3b, 0x40, 16]); // unsigned comparison rejects invalid conversion
        a.jcc(0x83, miss);
        if matches!(key, Key::Number) {
            a.bytes(&[
                0xf2,
                0x48,
                0x0f,
                0x2a,
                0xe8,
                0x66,
                0x0f,
                0x2e,
                0xc5 | index << 3,
            ]);
            a.jcc(0x85, miss);
        }
        a.bytes(&[0x49, 0x8b, 0x50, 8]); // rdx = first byte
        if store {
            // xmm1 remains the JS assignment value.
            match kind {
                F64 => a.bytes(&[0xf2, 0x0f, 0x11, 0x0c, 0xc2]),
                F32 => a.bytes(&[0xf2, 0x0f, 0x5a, 0xd1, 0xf3, 0x0f, 0x11, 0x14, 0x82]),
                _ => {
                    a.bytes(&[0xf2, 0x48, 0x0f, 0x2c, 0xc9, 0x48, 0x83, 0xf9, 1]);
                    a.jcc(0x80, miss);
                    match kind {
                        I8 | U8 => a.bytes(&[0x88, 0x0c, 2]),
                        I16 | U16 => a.bytes(&[0x66, 0x89, 0x0c, 0x42]),
                        I32 | U32 => a.bytes(&[0x89, 0x0c, 0x82]),
                        _ => unreachable!(),
                    }
                }
            }
        } else {
            let dst = index << 3;
            match kind {
                F64 => a.bytes(&[0xf2, 0x0f, 0x10, 4 | dst, 0xc2]),
                F32 => a.bytes(&[0xf3, 0x0f, 0x5a, 4 | dst, 0x82]),
                _ => {
                    match kind {
                        I8 => a.bytes(&[0x0f, 0xbe, 0x0c, 2]),
                        U8 | U8Clamped => a.bytes(&[0x0f, 0xb6, 0x0c, 2]),
                        I16 => a.bytes(&[0x0f, 0xbf, 0x0c, 0x42]),
                        U16 => a.bytes(&[0x0f, 0xb7, 0x0c, 0x42]),
                        I32 | U32 => a.bytes(&[0x8b, 0x0c, 0x82]),
                        _ => unreachable!(),
                    }
                    a.bytes(&[0xf2]);
                    if kind == U32 {
                        a.bytes(&[0x48]);
                    }
                    a.bytes(&[0x0f, 0x2a, 0xc1 | dst]);
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    #[test]
    fn numeric_feedback_checks_live_view_kind_and_replays_only_failed_expression() {
        let source = r#"
            var source = new Int32Array(64), alias = new Uint8Array(source.buffer);
            function step(i, j, x) {
                source[i >> 1] = x;
                var r = alias[j] + source[i >> 1];
                if (r !== x) alias[j] = r;
                return source[i >> 1];
            }
            function check(x) { if (!x) throw Error("view guard"); }
            for (var i=0;i<400;++i) check(step(4,8,i) === (i & ~255) + (2*i & 255));
            source = new Float32Array(10);
            check(step(0,1,1.25) === 1.25);
            check(step(0,1,2**70) === 2**70);
            check(Number.isNaN(step(0,0,NaN)));
            check(step(40,0,1) === undefined);
            var seen = "";
            source = new Proxy({}, {
                get(o,k) { seen+="g"+k; return 3; },
                set(o,k,x) { seen+="s"+k; return true; }
            });
            check(step(4,0,7) === 3 && seen === "s2g2g2");
            var prior = source;
            var key = {valueOf(){seen+="k"; source = new Int32Array([9]); return 0;}};
            check(step(key,1,0)===9 && seen==="s2g2g2ks0kk");
            true
        "#;
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(8);
            match engine.eval(source, false).unwrap() {
                Completion::Value(v) => assert_eq!(v, "true", "{tier:?}"),
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        }
    }
}
