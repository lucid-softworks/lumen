//! Loop-invariant loads and scalar replacement for counted reductions.
//! The source and reducer have no observable effects in this region.
//! A failed guard anywhere abandons the entire private invocation.
use super::*;

#[derive(Clone, Copy)]
enum Input {
    Accumulator,
    Element,
    Constant(i32),
}
#[derive(Clone, Copy)]
enum Source {
    Local(u16),
    Field(u16, i32),
}
struct Plan {
    index: u16,
    acc: u16,
    source: Source,
    text: bool,
    exit: usize,
    first: Input,
    steps: Vec<(Op, Input)>,
}
impl Plan {
    fn parse(m: &Model, j: usize, c: &Chunk, pc: usize) -> Option<Self> {
        use Op::*;
        let ops = c.jit_ops();
        let [LoadLocal(index), rest @ ..] = &ops[pc..] else {
            return None;
        };
        // The bytecode compiler can fold a local receiver into the property load.
        let (source, len, rest) = match rest {
            [GetPropLocal(s, len, _), Lt, tail @ ..] => (Source::Local(*s), len, tail),
            [LoadLocal(s), GetProp(len, _), Lt, tail @ ..] => (Source::Local(*s), len, tail),
            [GetPropLocal(s, k, _), GetProp(len, _), Lt, tail @ ..] => {
                (Source::Field(*s, m.field(c.jit_name(*k))?), len, tail)
            }
            _ => return None,
        };
        if c.jit_name(*len) != "length" {
            return None;
        }
        let [JumpIfFalse(exit), tail @ ..] = rest else {
            return None;
        };
        let body = ops.get(ops.len() - tail.len()..*exit as usize)?;
        let [LoadNameForCall(name, _), LoadLocal(acc), read @ .., CallWithThis(2, _), StoreLocal(dst), UpdateLocal(inc, UpdKind::IncDiscard), Jump(head)] =
            body
        else {
            return None;
        };
        if *head as usize != pc || inc != index || acc != dst || acc == index {
            return None;
        }
        let same = |op: Op| match (source, op) {
            (Source::Local(a), LoadLocal(b)) => a == b,
            (Source::Field(a, off), GetPropLocal(b, k, _)) => {
                a == b && m.field(c.jit_name(k)) == Some(off)
            }
            _ => false,
        };
        let text = match read {
            [LoadLocal(ix), GetElemLocal(s)] if ix == index && same(LoadLocal(*s)) => false,
            [obj, LoadLocal(ix), GetElem] if ix == index && same(*obj) => false,
            [obj, GetMethod(key, _), LoadLocal(ix), CallWithThis(1, _)]
                if ix == index && same(*obj) =>
            {
                if !m.methods.iter().any(|(t, k, v)| {
                    *t == STRING
                        && k.as_ref() == c.jit_name(*key)
                        && matches!(
                            m.funcs[((v - FUNCTION) >> 32) as usize].body,
                            Body::CodeUnit
                        )
                }) {
                    return None;
                }
                true
            }
            _ => return None,
        };
        let value = *m.funcs[j].bindings.get(c.jit_name(*name))?;
        if value < FUNCTION {
            return None;
        }
        let Body::Js(f) = &m.funcs[((value - FUNCTION) >> 32) as usize].body else {
            return None;
        };
        if f.jit_frame().0 != 2 || f.uses_this() {
            return None;
        }
        let [start, expr @ .., Return, ReturnUndef] = f.jit_ops() else {
            return None;
        };
        let input = |op: Op| {
            Some(match op {
                LoadLocal(0) => Input::Accumulator,
                LoadLocal(1) => Input::Element,
                Const(k) => Input::Constant(i32::try_from(immediate(f.graph_const(k))?).ok()?),
                _ => return None,
            })
        };
        // Bound every intermediate before using machine arithmetic modulo
        // 2^32. Only a bitwise operation may discard significant high bits.
        let signed = 1i64 << 31;
        let bound = |x| match x {
            Input::Constant(n) => i64::from(n).abs(),
            Input::Element if text => 127,
            _ => signed,
        };
        let first = input(*start)?;
        let mut magnitude = bound(first);
        let mut steps = vec![];
        for pair in expr.chunks(2) {
            let &[right, op] = pair else { return None };
            let rhs = input(right)?;
            let b = bound(rhs);
            magnitude = match op {
                Add | Sub => magnitude + b,
                Mul => magnitude.checked_mul(b)?,
                BitOr | BitXor | BitAnd | Shl | Shr => signed,
                UShr => u32::MAX as i64,
                _ => return None,
            };
            if magnitude >= LIMIT {
                return None;
            }
            steps.push((op, rhs))
        }
        // Final signed conversion also erases any intermediate minus zero.
        if !matches!(steps.last()?.0, BitOr | BitXor | BitAnd | Shl | Shr) {
            return None;
        }
        Some(Self {
            index: *index,
            acc: *acc,
            source,
            text,
            exit: *exit as usize,
            first,
            steps,
        })
    }
}

impl Emitter<'_> {
    pub(super) fn reduce(&mut self, j: usize, c: &Chunk, pc: usize, sp: i32, pcs: &[usize]) {
        let Some(p) = Plan::parse(self.m, j, c, pc) else {
            return;
        };
        if self.log {
            eprintln!("[private] reduction {j}:{pc}")
        }
        let src = match p.source {
            Source::Local(s) => local(s),
            Source::Field(s, off) => {
                self.tag(local(s), OBJECT);
                self.fail(0x85);
                self.addr(local(s));
                self.heap(false, off);
                self.store(sp);
                sp
            }
        };
        self.tag(src, if p.text { STRING } else { ARRAY });
        self.fail(0x85);
        self.addr(src);
        self.a.bytes(&[0x4c, 0x01, 0xf8, 0x44, 0x8b, 0x18]); // header, r11d=len
        if p.text {
            self.a.bytes(&[0x4c, 0x8d, 0x48, 8])
        } else {
            self.a.bytes(&[0x4c, 0x8b, 0x48, 16, 0x4d, 0x01, 0xf9])
        }
        self.a.mem(&[0x4c, 0x8b], 0x97, local(p.index)); // r10 = index
        self.a.bytes(&[0x4d, 0x39, 0xda]);
        self.fail(0x87);
        self.a.bytes(&[0x45, 0x29, 0xdd]);
        self.fail(0x8e);
        self.a.mem(&[0x4c, 0x63], 0x87, local(p.acc)); // r8 = accumulator
        self.a.mem(&[0x4c, 0x39], 0x87, local(p.acc));
        self.fail(0x85);
        let head = self.a.label();
        self.a.bytes(&[0x45, 0x39, 0xda]);
        self.a.jcc(0x84, pcs[p.exit]);
        self.a.bind(head);
        if p.text {
            self.a.bytes(&[0x43, 0x0f, 0xb6, 0x14, 0x11]); // edx = byte
        } else {
            self.a
                .bytes(&[0x4b, 0x63, 0x14, 0xd1, 0x4b, 0x39, 0x14, 0xd1]);
            self.fail(0x85)
        }
        self.input(p.first, false);
        for (op, rhs) in p.steps {
            use Op::*;
            self.input(rhs, true);
            self.a.bytes(match op {
                Add => &[0x01, 0xc8],
                Sub => &[0x29, 0xc8],
                Mul => &[0x0f, 0xaf, 0xc1],
                BitAnd => &[0x21, 0xc8],
                BitOr => &[0x09, 0xc8],
                BitXor => &[0x31, 0xc8],
                Shl => &[0xd3, 0xe0],
                Shr => &[0xd3, 0xf8],
                UShr => &[0xd3, 0xe8],
                _ => unreachable!(),
            })
        }
        self.a
            .bytes(&[0x41, 0x89, 0xc0, 0x41, 0xff, 0xc2, 0x45, 0x39, 0xda]);
        self.a.jcc(0x82, head);
        self.a.bytes(&[0x48, 0x98]);
        self.store(local(p.acc));
        self.a.mem(&[0x4c, 0x89], 0x97, local(p.index));
        self.a.jmp(pcs[p.exit]);
    }
    fn input(&mut self, v: Input, rhs: bool) {
        let dst = u8::from(rhs);
        match v {
            Input::Constant(k) => {
                self.a.bytes(&[0xb8 + dst]);
                self.imm(k)
            }
            Input::Element => self.a.bytes(&[0x89, 0xd0 + dst]),
            Input::Accumulator => self.a.bytes(&[0x44, 0x89, 0xc0 + dst]),
        }
    }
}
