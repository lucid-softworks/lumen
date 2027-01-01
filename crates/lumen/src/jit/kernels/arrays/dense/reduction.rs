//! Unit-stride dot products in single-entry inner loops. Prove the full
//! ranges before the first load. Pair independent products but accumulate
//! each lane separately, in source order, without contraction.
use super::*;

#[derive(Clone, Copy)]
struct Stream {
    base: Id,
    index: Id,
    len: i32,
}
pub(super) struct Dot {
    counter: Id,
    bound: Id,
    sum: Id,
    mark: bool,
    streams: [Stream; 2],
}

impl Dot {
    pub(super) fn find(c: &Code<'_>, head: usize, end: usize, exit: usize) -> Option<Self> {
        let g = &c.graph;
        let [test, add, update, _] = &g.statements[head..=end] else {
            return None;
        };
        let Action::Branch(0x8d, iv, bound, to) = test.action else {
            return None;
        };
        let Action::Update(counter, 1) = update.action else {
            return None;
        };
        let Action::Assign(sum, value) = add.action else {
            return None;
        };
        let e = &g.expressions;
        if to != exit
            || e[iv] != Expr::Input(counter)
            || !matches!(e[bound],Expr::Input(id) if id!=counter && id!=sum)
            || g.plan.0[sum].kind != Kind::Float
            || c.packed.is_some()
            || c.limit < 2
            || c.pinned > 2
        {
            return None;
        }
        let Expr::Binary(0x58, acc, product) = e[value] else {
            return None;
        };
        let Expr::Binary(0x59, l, r) = e[product] else {
            return None;
        };
        if e[acc] != Expr::Input(sum) {
            return None;
        }
        let stream = |x: Id| {
            let Expr::Read(base, index) = e[x] else {
                return None;
            };
            // Either j or invariant+j. The preheader evaluated the
            // invariant (including signed overflow checks). Rows must
            // likewise have been pinned outside this inner loop.
            if index != iv
                && !matches!(e[index],Expr::Binary(0x58,k,j) if j==iv && c.ints.iter().any(|&(v,_)|v==k))
            {
                return None;
            }
            let len = match e[base] {
                Expr::Input(id) => offset(id) + 8,
                Expr::Read(root, y) => {
                    let Expr::Input(id) = e[root] else {
                        return None;
                    };
                    if !c.rows.iter().any(|&(a, b, _)| a == id && b == y) {
                        return None;
                    }
                    offset(id) + 12
                }
                _ => return None,
            };
            Some(Stream { base, index, len })
        };
        Some(Self {
            counter,
            bound,
            sum,
            mark: add.mark,
            streams: [stream(l)?, stream(r)?],
        })
    }
}

impl Code<'_> {
    fn stream_start(&mut self, stream: Stream, count: u8) -> Option<u8> {
        let (idx, disp) = self.address(stream.base, stream.index, 0)?;
        debug_assert_eq!(disp, 0);
        // address checked idx < len and left the base in r11. Compare
        // count <= len - idx to avoid overflowing the exclusive end.
        let ptr = self.temp()?;
        mem(&mut self.a, &[0x8b], ptr, stream.len);
        rr(&mut self.a, &[0x2b], ptr, idx);
        rr(&mut self.a, &[0x3b], ptr, count);
        self.a.jcc(0x82, self.fail);
        self.a.bytes(&[
            0x49 | ((ptr >> 3) << 2) | ((idx >> 3) << 1),
            0x8d,
            4 | (ptr & 7) << 3,
            0xc3 | (idx & 7) << 3,
        ]);
        self.ints.push((usize::MAX, ptr));
        Some(ptr)
    }

    pub(super) fn dot(&mut self, dot: Dot, out: usize) -> Option<()> {
        let iv = self.homes[dot.counter]?;
        let dst = self.homes[dot.sum]?;
        let bound = self.int(dot.bound)?;
        rr(&mut self.a, &[0x3b], iv, bound);
        self.a.jcc(0x8d, out);
        let count = self.temp()?;
        rr(&mut self.a, &[0x8b], count, bound);
        rr(&mut self.a, &[0x2b], count, iv);
        rr(&mut self.a, &[0x2b], 5, count);
        self.a.jcc(0x86, self.fail);
        self.ints.push((usize::MAX, count));
        let [left, right] = dot.streams;
        let p = self.stream_start(left, count)?;
        let q = if left.base == right.base && left.index == right.index {
            p
        } else {
            self.stream_start(right, count)?
        };
        rr(&mut self.a, &[0x8b], iv, bound);
        if dot.mark {
            self.a.mem(&[0xc6], 0x87, offset(dot.sum) + 16);
            self.a.bytes(&[1]);
        }
        let pair = self.a.label();
        let tail = self.a.label();
        let load = |a: &mut Asm, prefix: u8, dst: u8, ptr: u8| {
            // movupd / movsd xmm, [ptr + r11*8]
            a.bytes(&[
                prefix,
                0x42 | (ptr >> 3),
                0x0f,
                0x10,
                4 | dst << 3,
                0xd8 | (ptr & 7),
            ]);
        };
        self.a.bytes(&[0x45, 0x31, 0xdb]); // r11d = 0
        rr(&mut self.a, &[0x83], 7, count);
        self.a.bytes(&[2]);
        self.a.jcc(0x82, tail);
        self.a.bind(pair);
        load(&mut self.a, 0x66, 0, p);
        if p != q {
            load(&mut self.a, 0x66, 1, q);
        }
        self.a.bytes(&[0x66, 0x0f, 0x59, 0xc0 | u8::from(p != q)]);
        scalar(&mut self.a, 0x58, dst, 0);
        self.a.bytes(&[0x66, 0x0f, 0x15, 0xc0]); // unpckhpd
        scalar(&mut self.a, 0x58, dst, 0);
        self.a.bytes(&[0x41, 0x83, 0xc3, 2]);
        rr(&mut self.a, &[0x83], 5, count);
        self.a.bytes(&[2]);
        self.a.jcc(0x84, out);
        rr(&mut self.a, &[0x83], 7, count);
        self.a.bytes(&[2]);
        self.a.jcc(0x83, pair);
        self.a.bind(tail);
        load(&mut self.a, 0xf2, 0, p);
        if p != q {
            load(&mut self.a, 0xf2, 1, q);
        }
        scalar(&mut self.a, 0x59, 0, u8::from(p != q));
        scalar(&mut self.a, 0x58, dst, 0);
        self.a.jmp(out);
        self.clear();
        Some(())
    }
}
