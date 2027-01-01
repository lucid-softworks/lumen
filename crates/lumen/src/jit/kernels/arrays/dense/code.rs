use super::*;

#[path = "reduction.rs"]
mod reduction;

// SysV leaf function, rdi = frame, ebp = backedge budget, r11 = scratch.
// Local homes grow downwards, expression temporaries grow upwards.
struct Code<'a> {
    a: Asm,
    fail: usize,
    graph: &'a mut Graph,
    homes: Vec<Option<u8>>,
    ints: Vec<(Id, u8)>,
    floats: Vec<(Id, u8)>,
    limit: u8,
    packed: Option<[Id; 4]>,
    pinned: usize,
    rows: Vec<(Id, Id, u8)>,
}
fn rex(a: &mut Asm, wide: bool, d: u8, s: u8) {
    let r = 0x40 | ((wide as u8) << 3) | (d >> 3) << 2 | (s >> 3);
    if r != 0x40 {
        a.bytes(&[r])
    }
}
fn rr(a: &mut Asm, op: &[u8], d: u8, s: u8) {
    rex(a, false, d, s);
    a.bytes(op);
    a.bytes(&[0xc0 | (d & 7) << 3 | (s & 7)]);
}
fn offset(id: Id) -> i32 {
    (id * std::mem::size_of::<Slot>()) as i32
}
fn mem(a: &mut Asm, op: &[u8], r: u8, disp: i32) {
    rex(a, false, r, 7);
    a.mem(op, 0x87 | (r & 7) << 3, disp)
}
fn scalar(a: &mut Asm, op: u8, d: u8, s: u8) {
    a.bytes(&[0xf2]);
    rr(a, &[0x0f, op], d, s)
}
pub(super) fn literal(e: Expr) -> Option<i32> {
    let Expr::Const(bits) = e else { return None };
    let n = f64::from_bits(bits) as i32;
    ((n as f64).to_bits() == bits).then_some(n)
}

impl Code<'_> {
    fn temp(&self) -> Option<u8> {
        [0, 1, 2, 6, 8, 9, 10, 3].get(self.ints.len()).copied()
    }
    fn int(&mut self, x: Id) -> Option<u8> {
        if let Some(&(_, r)) = self.ints.iter().find(|(id, _)| *id == x) {
            return Some(r);
        }
        let e = self.graph.expressions[x];
        let d = match e {
            Expr::Input(id) => {
                self.graph.plan.guard(id, Kind::Int)?;
                if let Some(r) = self.homes[id] {
                    return Some(r);
                }
                let d = self.temp()?;
                mem(&mut self.a, &[0x8b], d, offset(id));
                d
            }
            Expr::Const(_) => {
                let d = self.temp()?;
                rex(&mut self.a, false, 0, d);
                self.a.bytes(&[0xb8 + (d & 7)]);
                self.a.bytes(&literal(e)?.to_le_bytes());
                d
            }
            Expr::Abs(arg) => {
                let s = self.int(arg)?;
                let d = self.temp()?;
                rr(&mut self.a, &[0x8b], d, s);
                rr(&mut self.a, &[0xf7], 3, d); // neg
                rr(&mut self.a, &[0x0f, 0x48], d, s); // cmovs
                                                      // INT_MIN remains negative. It must fail even in comparisons.
                self.a.jcc(0x80, self.fail);
                d
            }
            Expr::Binary(op, l, r) => {
                let (l, r) =
                    if matches!(op, 0x58 | 0x59) && literal(self.graph.expressions[l]).is_some() {
                        (r, l)
                    } else {
                        (l, r)
                    };
                let left = self.int(l)?;
                let imm = literal(self.graph.expressions[r]);
                if imm == Some(0) && matches!(op, 0x58 | 0x5c) {
                    return Some(left);
                }
                let right = if imm.is_none() {
                    Some(self.int(r)?)
                } else {
                    None
                };
                let d = self.temp()?;
                if let (0x59, Some(k)) = (op, imm) {
                    rr(&mut self.a, &[0x69], d, left);
                    self.a.bytes(&k.to_le_bytes());
                } else {
                    rr(&mut self.a, &[0x8b], d, left);
                    if let Some(k) = imm {
                        rr(
                            &mut self.a,
                            &[0x81],
                            match op {
                                0x58 => 0,
                                0x5c => 5,
                                _ => return None,
                            },
                            d,
                        );
                        self.a.bytes(&k.to_le_bytes());
                    } else {
                        let bytes: &[u8] = match op {
                            0x58 => &[0x03],
                            0x5c => &[0x2b],
                            0x59 => &[0x0f, 0xaf],
                            _ => return None,
                        };
                        rr(&mut self.a, bytes, d, right?);
                    }
                }
                self.a.jcc(0x80, self.fail);
                d
            }
            _ => return None,
        };
        self.ints.push((x, d));
        Some(d)
    }
    fn bounds(&mut self, r: u8, at: i32) {
        mem(&mut self.a, &[0x3b], r, at);
        self.a.jcc(0x83, self.fail);
    }
    fn address(&mut self, base: Id, index: Id, extra: i32) -> Option<(u8, i32)> {
        let (id, row) = match self.graph.expressions[base] {
            Expr::Input(id) => {
                self.graph.plan.guard(id, Kind::Array(false))?;
                (id, None)
            }
            Expr::Read(root, y) => {
                let Expr::Input(id) = self.graph.expressions[root] else {
                    return None;
                };
                self.graph.plan.guard(id, Kind::Rows)?;
                (id, Some(y))
            }
            _ => return None,
        };
        let (idx, delta) = match self.graph.expressions[index] {
            Expr::Binary(0x58, i, k)
                if matches!(literal(self.graph.expressions[k]), Some(0..=0x7fffff)) =>
            {
                (i, literal(self.graph.expressions[k])?)
            }
            _ => (index, 0),
        };
        let r = self.int(idx)?;
        let len = offset(id)
            + if extra == 3 {
                20
            } else if row.is_some() {
                12
            } else {
                8
            };
        self.bounds(r, len);
        if delta != 0 {
            // The base was checked against a bounded snapshot, so this
            // displacement cannot wrap. Never form an unchecked address.
            rr(&mut self.a, &[0x8b], 11, r);
            rr(&mut self.a, &[0x81], 0, 11);
            self.a.bytes(&delta.to_le_bytes());
            self.bounds(11, len);
        }
        if let Some(y) = row {
            if let Some(&(_, _, reg)) = self.rows.iter().find(|&&(a, b, _)| a == id && b == y) {
                rex(&mut self.a, true, 11, reg);
                self.a.bytes(&[0x8b, 0xd8 | (reg & 7)]);
                return Some((r, delta * 8));
            }
            let y = self.int(y)?;
            self.bounds(y, offset(id) + 8);
            self.a.mem(&[0x4c, 0x8b], 0x9f, offset(id));
            self.a
                .bytes(&[0x4d | ((y >> 3) << 1), 0x8b, 0x1c, 0xc3 | (y & 7) << 3]);
        } else {
            self.a.mem(&[0x4c, 0x8b], 0x9f, offset(id));
        }
        Some((r, delta * 8))
    }
    fn access(&mut self, op: u8, d: u8, (idx, disp): (u8, i32)) {
        self.a.bytes(&[
            0xf2,
            0x41 | ((idx >> 3) << 1) | ((d >> 3) << 2),
            0x0f,
            op,
            0x84 | (d & 7) << 3,
            0xc3 | (idx & 7) << 3,
        ]);
        self.a.bytes(&disp.to_le_bytes());
    }
    fn xmm(&self) -> Option<u8> {
        let r = self.floats.len() as u8;
        (r < self.limit).then_some(r)
    }
    fn extract(&mut self, d: u8, lane: usize) {
        // vextractf128 xmmD, ymm15, half
        self.a.bytes(&[
            0xc4,
            0x63 ^ ((d >> 3) << 5),
            0x7d,
            0x19,
            0xf8 | (d & 7),
            (lane / 2) as u8,
        ]);
        if lane % 2 == 1 {
            self.a.bytes(&[0x66]);
            rr(&mut self.a, &[0x0f, 0x15], d, d);
        }
    }
    fn vector(&mut self, v: &pack::Vector, temp: u8, output: bool) -> Option<u8> {
        // ymm12..14 hold subtrees. Commit the root directly to ymm15
        // only after both operands have consumed the previous value.
        let d = if output { 15 } else { temp };
        match v {
            pack::Vector::Home => return Some(15),
            pack::Vector::Broadcast(x) => {
                if let Expr::Read(base, index) = self.graph.expressions[*x] {
                    let (r, disp) = self.address(base, index, 0)?;
                    // vbroadcastsd ymmD, [r11 + r*8 + disp]
                    self.a.bytes(&[
                        0xc4,
                        0x42 ^ ((r >> 3) << 6),
                        0x7d,
                        0x19,
                        0x84 | (d & 7) << 3,
                        0xc3 | (r & 7) << 3,
                    ]);
                    self.a.bytes(&disp.to_le_bytes());
                    return Some(d);
                }
                let r = self.float(*x)?;
                // vbroadcastsd ymmD,xmmR
                self.a.bytes(&[
                    0xc4,
                    0x62 ^ ((r >> 3) << 5),
                    0x7d,
                    0x19,
                    0xc0 | (d & 7) << 3 | (r & 7),
                ]);
            }
            pack::Vector::Load(base, index) => {
                let (r, disp) = self.address(*base, *index, 3)?;
                self.a.bytes(&[
                    0xc4,
                    0x41 ^ ((r >> 3) << 6),
                    0x7d,
                    0x10,
                    0x84 | (d & 7) << 3,
                    0xc3 | (r & 7) << 3,
                ]);
                self.a.bytes(&disp.to_le_bytes());
            }
            pack::Vector::Binary(op, l, r) => {
                let left = self.vector(l, temp, false)?;
                let right = self.vector(r, temp + 1, false)?;
                self.a.bytes(&[
                    0xc4,
                    0x41,
                    0x05 | ((15 - left) << 3),
                    *op,
                    0xc0 | (d & 7) << 3 | (right & 7),
                ]);
            }
        }
        Some(d)
    }
    fn float(&mut self, x: Id) -> Option<u8> {
        if let Some(&(_, r)) = self.floats.iter().find(|(id, _)| *id == x) {
            return Some(r);
        }
        let d = match self.graph.expressions[x] {
            // A checked integer local or bound may also participate in a
            // floating expression. Conversion to binary64 is exact.
            Expr::Input(id) if self.graph.plan.0[id].kind == Kind::Int => {
                let d = self.xmm()?;
                if let Some(r) = self.homes[id] {
                    scalar(&mut self.a, 0x2a, d, r);
                } else {
                    self.a.bytes(&[0xf2]);
                    mem(&mut self.a, &[0x0f, 0x2a], d, offset(id));
                }
                d
            }
            Expr::Input(id) => {
                self.graph.plan.guard(id, Kind::Float)?;
                if let Some(r) = self.homes[id] {
                    return Some(r);
                }
                let d = self.xmm()?;
                if let Some(lane) = self
                    .packed
                    .and_then(|ids| ids.iter().position(|&i| i == id))
                {
                    self.extract(d, lane);
                } else {
                    self.a.bytes(&[0xf2]);
                    mem(&mut self.a, &[0x0f, 0x10], d, offset(id));
                }
                d
            }
            Expr::Const(bits) => {
                let d = self.xmm()?;
                self.a.bytes(&[0x49, 0xbb]);
                self.a.bytes(&bits.to_le_bytes());
                self.a.bytes(&[0x66]);
                rex(&mut self.a, true, d, 11);
                self.a.bytes(&[0x0f, 0x6e, 0xc3 | (d & 7) << 3]);
                d
            }
            Expr::Read(base, index) => {
                let addr = self.address(base, index, 0)?;
                let d = self.xmm()?;
                self.access(0x10, d, addr);
                d
            }
            Expr::Binary(op, l, r) => {
                let left = self.float(l)?;
                let right = self.float(r)?;
                let d = self.xmm()?;
                scalar(&mut self.a, 0x10, d, left);
                scalar(&mut self.a, op, d, right);
                d
            }
            _ => return None,
        };
        self.floats.push((x, d));
        Some(d)
    }
    fn assign(&mut self, id: Id, x: Id) -> Option<()> {
        let dst = self.homes[id]?;
        if self.graph.plan.0[id].kind == Kind::Int {
            // Integer multiply can produce -0. Permit it only in addresses
            // and comparisons where either sign has the same meaning.
            if self.depends(x, |e| matches!(e, Expr::Binary(0x59, ..))) {
                return None;
            }
            let r = self.int(x)?;
            rr(&mut self.a, &[0x8b], dst, r);
            self.clear();
        } else {
            if let Expr::Binary(op, l, r) = self.graph.expressions[x] {
                if self.graph.expressions[l] == Expr::Input(id) {
                    let src = self.float(r)?;
                    scalar(&mut self.a, op, dst, src);
                    return Some(());
                }
            }
            let r = self.float(x)?;
            scalar(&mut self.a, 0x10, dst, r);
        }
        Some(())
    }
    fn depends(&self, x: Id, f: impl Fn(Expr) -> bool + Copy) -> bool {
        let e = self.graph.expressions[x];
        f(e) || match e {
            Expr::Binary(_, l, r) | Expr::Read(l, r) => self.depends(l, f) || self.depends(r, f),
            Expr::Abs(a) => self.depends(a, f),
            _ => false,
        }
    }
    fn clear(&mut self) {
        self.ints.truncate(self.pinned);
        self.floats.clear()
    }
    fn statement(&mut self, n: usize, pack: Option<&pack::Pack>) -> Option<usize> {
        if let Some((_, tree)) = pack
            .as_ref()
            .and_then(|p| p.groups.iter().find(|e| e.0 == n))
        {
            self.floats.clear();
            self.vector(tree, 12, true)?;
            for lane in 0..4 {
                if self.graph.statements[n + lane].mark {
                    self.a.mem(&[0xc6], 0x87, offset(self.packed?[lane]) + 16);
                    self.a.bytes(&[1]);
                }
            }
            self.clear();
            return Some(3);
        }
        let st = &self.graph.statements[n];
        let mark = st.mark;
        match st.action {
            Action::Assign(id, x) => {
                self.assign(id, x)?;
                let mut floats = std::mem::take(&mut self.floats);
                floats.retain(|&(v, _)| !self.depends(v, |e| e == Expr::Input(id)));
                // Keep register numbering dense when invalidating expressions.
                if floats.iter().enumerate().all(|(i, e)| i == e.1 as usize) {
                    self.floats = floats
                }
                if mark {
                    self.a.mem(&[0xc6], 0x87, offset(id) + 16);
                    self.a.bytes(&[1]);
                }
            }
            Action::Write(id, index, x) => {
                let src = self.float(x)?;
                let base = self.graph.intern(Expr::Input(id));
                let addr = self.address(base, index, 0)?;
                self.access(0x11, src, addr);
                self.clear();
            }
            _ => return None,
        }
        Some(0)
    }
    fn compare(&mut self, l: Id, r: Id) -> Option<()> {
        let left = self.int(l)?;
        if literal(self.graph.expressions[r]) == Some(0) {
            rr(&mut self.a, &[0x85], left, left);
        } else if let Expr::Input(id) = self.graph.expressions[r] {
            self.graph.plan.guard(id, Kind::Int)?;
            if let Some(right) = self.homes[id] {
                rr(&mut self.a, &[0x3b], left, right)
            } else {
                mem(&mut self.a, &[0x3b], left, offset(id))
            }
        } else {
            let right = self.int(r)?;
            rr(&mut self.a, &[0x3b], left, right);
        }
        Some(())
    }
    // Emit a fallthrough version when every branch in the body is
    // provably untaken. Keep the ordinary checked loop for the edges.
    // Both versions use the same checked loads, stores and arithmetic.
    fn version(
        &mut self,
        span: invariants::Span,
        head: usize,
        end: usize,
        slow: usize,
        out: usize,
        pack: Option<&pack::Pack>,
    ) -> Option<()> {
        let iv = self.homes[span.counter]?;
        let bound = self.int(span.bound)?;
        rr(&mut self.a, &[0x3b], iv, bound);
        self.a.jcc(0x8d, out);
        let last = self.temp()?;
        rr(&mut self.a, &[0x8b], last, bound);
        rr(&mut self.a, &[0xff], 1, last);
        let old = self.pinned;
        self.ints.push((usize::MAX, last));
        self.pinned = self.ints.len();
        let fail = self.fail;
        self.fail = slow;
        let induction = self.graph.induction(head, end, span.counter);
        for reg in [last, iv] {
            self.homes[span.counter] = Some(reg);
            self.clear();
            for &(cc, l, r) in &span.tests {
                self.compare(l, r)?;
                self.a.jcc(cc, slow);
            }
            // Check every intermediate operation at both endpoints.
            // On the second pass reuse the now-dead last register for
            // the initial value. Each load retains its bounds check.
            if let Some((x, _)) = induction {
                let value = self.int(x)?;
                if reg == iv {
                    rr(&mut self.a, &[0x8b], last, value);
                    self.ints[self.pinned - 1] = (x, last);
                }
            }
        }
        self.fail = fail;
        self.homes[span.counter] = Some(iv);
        self.clear();
        // Debit the exact positive trip count as an unsigned difference.
        rr(&mut self.a, &[0x8b], 11, bound);
        rr(&mut self.a, &[0x2b], 11, iv);
        rr(&mut self.a, &[0x2b], 5, 11);
        self.a.jcc(0x86, fail);
        let repeat = self.a.label();
        self.a.bind(repeat);
        let mut n = head + 1;
        while n < end - 1 {
            if !matches!(self.graph.statements[n].action, Action::Branch(..)) {
                n += self.statement(n, pack)?;
            }
            n += 1;
        }
        if let Some((_, step)) = induction {
            rr(&mut self.a, &[0x81], 0, last);
            self.a.bytes(&step.to_le_bytes());
        }
        rr(&mut self.a, &[0xff], 0, iv);
        rr(&mut self.a, &[0x3b], iv, bound);
        self.a.jcc(0x8c, repeat);
        self.a.jmp(out);
        self.pinned = old;
        self.clear();
        Some(())
    }
    fn preheader(&mut self, inv: invariants::Invariants) -> Option<()> {
        self.clear();
        for x in inv.values {
            let d = self.temp()?;
            let r = self.int(x)?;
            if d != r {
                rr(&mut self.a, &[0x8b], d, r);
            }
            self.clear();
            self.ints.push((x, d));
            self.pinned += 1;
        }
        for (id, y) in inv.rows {
            let d = self.temp()?;
            let r = self.int(y)?;
            self.bounds(r, offset(id) + 8);
            self.a.mem(&[0x4c, 0x8b], 0x9f, offset(id));
            self.a.bytes(&[
                0x49 | ((r >> 3) << 1) | ((d >> 3) << 2),
                0x8b,
                0x04 | (d & 7) << 3,
                0xc3 | (r & 7) << 3,
            ]);
            self.clear();
            self.ints.push((usize::MAX, d));
            self.pinned += 1;
            self.rows.push((id, y, d));
        }
        Some(())
    }
}
pub(super) fn compile(graph: &mut Graph, exit: usize) -> Option<Vec<u8>> {
    let mut a = Asm::new();
    let fail = a.label();
    let done = a.label();
    let pack = pack::Pack::find(graph);
    let packed = pack.as_ref().map(|p| p.ids);
    let mut limit = if packed.is_some() { 12 } else { 16 };
    let mut gp = 12;
    let mut homes = vec![None; graph.plan.0.len()];
    a.bytes(&[
        0x53, 0x55, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, 0xbd,
    ]);
    a.bytes(&100_000_000u32.to_le_bytes());
    for (id, i) in graph.plan.0.iter().enumerate() {
        if !i.output {
            continue;
        }
        if packed.is_some_and(|ids| ids.contains(&id)) {
            continue;
        }
        homes[id] = Some(if i.kind == Kind::Int {
            if gp > 15 {
                return None;
            }
            let r = gp;
            gp += 1;
            mem(&mut a, &[0x8b], r, offset(id));
            r
        } else {
            if limit <= 2 {
                return None;
            }
            limit -= 1;
            a.bytes(&[0xf2]);
            mem(&mut a, &[0x0f, 0x10], limit, offset(id));
            limit
        });
    }
    let mut labels: Vec<_> = graph
        .statements
        .iter()
        .map(|s| (s.pc, a.label(), false))
        .collect();
    labels.push((exit, a.label(), false));
    for s in &graph.statements {
        if let Action::Branch(_, _, _, t) | Action::Jump(t) = s.action {
            labels.iter_mut().find(|e| e.0 == t)?.2 = true;
        }
    }
    let mut c = Code {
        a,
        fail,
        graph,
        homes,
        ints: vec![],
        floats: vec![],
        limit,
        packed,
        pinned: 0,
        rows: vec![],
    };
    let mut until = None;
    let mut skip = 0;
    for (n, &(pc, label, join)) in labels.iter().enumerate() {
        if until == Some(n) {
            c.pinned = 0;
            c.rows.clear();
            c.clear();
            until = None;
        }
        if join && until.is_none() && pc != exit {
            if let Some(inv) = c.graph.invariants(n) {
                until = Some(inv.end + 1);
                let end = inv.end;
                c.preheader(inv)?;
                if let Some(dot) = reduction::Dot::find(&c, n, end, labels[end + 1].0) {
                    c.dot(dot, labels[end + 1].1)?;
                } else if let Some(span) = c.graph.span(n, end, labels[end + 1].0) {
                    c.version(span, n, end, label, labels[end + 1].1, pack.as_ref())?;
                }
            }
        }
        c.a.bind(label);
        if pc == exit {
            break;
        }
        if join {
            c.clear()
        }
        if skip > 0 {
            skip -= 1;
            continue;
        }
        match c.graph.statements[n].action {
            Action::Assign(..) | Action::Write(..) => skip = c.statement(n, pack.as_ref())?,
            Action::Update(id, delta) => {
                rr(&mut c.a, &[0xff], u8::from(delta < 0), c.homes[id]?);
                c.a.jcc(0x80, fail);
                c.clear();
            }
            Action::Branch(cc, l, r, t) => {
                if t <= pc {
                    return None;
                }
                c.compare(l, r)?;
                c.a.jcc(cc, labels.iter().find(|e| e.0 == t)?.1);
            }
            Action::Jump(t) => {
                if t <= pc {
                    c.a.bytes(&[0xff, 0xcd]);
                    c.a.jcc(0x84, fail);
                }
                c.a.jmp(labels.iter().find(|e| e.0 == t)?.1);
                c.clear();
            }
        }
    }
    if let Some(ids) = packed {
        for (lane, id) in ids.into_iter().enumerate() {
            c.extract(0, lane);
            c.a.bytes(&[0xf2]);
            mem(&mut c.a, &[0x0f, 0x11], 0, offset(id));
        }
    }
    for (id, i) in c.graph.plan.0.iter().enumerate() {
        if !i.output {
            continue;
        }
        if packed.is_some_and(|ids| ids.contains(&id)) {
            continue;
        }
        if i.kind == Kind::Int {
            mem(&mut c.a, &[0x89], c.homes[id]?, offset(id))
        } else {
            c.a.bytes(&[0xf2]);
            mem(&mut c.a, &[0x0f, 0x11], c.homes[id]?, offset(id))
        }
    }
    c.a.bytes(&[0xb0, 1]);
    c.a.jmp(done);
    c.a.bind(fail);
    c.a.bytes(&[0x31, 0xc0]);
    c.a.bind(done);
    if packed.is_some() {
        c.a.bytes(&[0xc5, 0xf8, 0x77]);
    }
    c.a.bytes(&[
        0x41, 0x5f, 0x41, 0x5e, 0x41, 0x5d, 0x41, 0x5c, 0x5d, 0x5b, 0xc3,
    ]);
    Some(c.a.finish(&mut [], &mut []))
}
