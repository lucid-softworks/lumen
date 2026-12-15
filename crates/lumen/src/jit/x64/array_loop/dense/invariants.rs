//! Find invariant index computations in a single-entry loop. These are
//! speculative: a failed guard at the preheader of a zero-trip loop is
//! harmless because the entire transaction can be discarded.
use super::*;
#[derive(Default)]
pub(super) struct Invariants {
    pub end: usize,
    pub values: Vec<Id>,
    pub rows: Vec<(Id, Id)>,
}
impl Graph {
    pub(super) fn invariants(&self, n: usize) -> Option<Invariants> {
        let head = self.statements[n].pc;
        let end = self
            .statements
            .iter()
            .rposition(|s| matches!(s.action,Action::Jump(t) if t==head))?;
        if end <= n {
            return None;
        }
        let mut changed = 0u64;
        for (k, st) in self.statements.iter().enumerate() {
            let inside = (n..=end).contains(&k);
            match st.action {
                Action::Assign(id, _) | Action::Update(id, _) if inside => changed |= 1 << id,
                Action::Jump(t) | Action::Branch(_, _, _, t) => {
                    if inside && k < end && t <= st.pc {
                        return None;
                    }
                    if !inside && (head..=self.statements[end].pc).contains(&t) {
                        return None;
                    }
                }
                _ => {}
            }
        }
        let mut inv = Invariants {
            end,
            ..Default::default()
        };
        let mut varies = vec![];
        for e in &self.expressions {
            varies.push(match *e {
                Expr::Input(id) => changed & (1 << id) != 0,
                Expr::Const(_) => false,
                Expr::Abs(x) => varies[x],
                Expr::Binary(_, l, r) => varies[l] || varies[r],
                _ => true,
            });
        }
        for st in &self.statements[n..end] {
            if let Action::Assign(_, x) | Action::Write(_, _, x) = st.action {
                self.reads(x, &varies, &mut inv);
            }
        }
        Some(inv)
    }
    fn reads(&self, x: Id, varies: &[bool], inv: &mut Invariants) {
        match self.expressions[x] {
            Expr::Binary(_, l, r) => {
                self.reads(l, varies, inv);
                self.reads(r, varies, inv)
            }
            Expr::Read(base, index) => {
                if let Expr::Read(root, y) = self.expressions[base] {
                    if let Expr::Input(id) = self.expressions[root] {
                        if !varies[y] && !inv.rows.contains(&(id, y)) {
                            inv.rows.push((id, y))
                        }
                    }
                }
                self.index(index, varies, inv);
            }
            _ => {}
        }
    }
    fn index(&self, x: Id, varies: &[bool], inv: &mut Invariants) {
        if !varies[x] {
            if matches!(self.expressions[x], Expr::Binary(..) | Expr::Abs(_))
                && !inv.values.contains(&x)
            {
                inv.values.push(x)
            }
        } else if let Expr::Binary(_, l, r) = self.expressions[x] {
            self.index(l, varies, inv);
            self.index(r, varies, inv);
        }
    }
}

// A unit-stride induction variable can reach at most bound - 1. When all
// intermediate expressions are affine, checking both endpoints suffices
// for signed overflow and for ordered branches on the entire interval.
pub(super) struct Span {
    pub counter: Id,
    pub bound: Id,
    pub tests: Vec<(u8, Id, Id)>,
}
impl Graph {
    pub(super) fn span(&self, head: usize, end: usize, exit: usize) -> Option<Span> {
        if end < head + 3 {
            return None;
        }
        let Action::Branch(0x8d, l, bound, to) = self.statements[head].action else {
            return None;
        };
        let Action::Update(counter, 1) = self.statements[end - 1].action else {
            return None;
        };
        if to != exit
            || self.expressions[l] != Expr::Input(counter)
            || !matches!(self.expressions[bound],Expr::Input(id) if id!=counter)
        {
            return None;
        }
        let mut tests = vec![];
        for st in &self.statements[head + 1..end - 1] {
            match st.action {
                Action::Assign(id, _) if self.plan.0[id].kind == Kind::Float => {}
                Action::Write(..) => {}
                Action::Branch(cc, x, y, _) => {
                    self.affine(x, counter)?;
                    self.affine(y, counter)?;
                    tests.push((cc, x, y));
                }
                _ => return None,
            }
        }
        (!tests.is_empty()).then_some(Span {
            counter,
            bound,
            tests,
        })
    }
    // Return whether the expression depends on the induction variable.
    // Products are linear only if at least one operand is invariant.
    fn affine(&self, x: Id, counter: Id) -> Option<bool> {
        match self.expressions[x] {
            Expr::Input(id) => Some(id == counter),
            Expr::Const(_) => Some(false),
            Expr::Binary(op, l, r) => {
                let left = self.affine(l, counter)?;
                let right = self.affine(r, counter)?;
                if op == 0x5e || (op == 0x59 && left && right) {
                    return None;
                }
                Some(left || right)
            }
            _ => None,
        }
    }
}

// Prefer a scaled induction expression used by an indexed load. Replacing
// one add alone would cost another add on the backedge.
impl Graph {
    pub(super) fn induction(&self, head: usize, end: usize, counter: Id) -> Option<(Id, i32)> {
        self.statements[head + 1..end - 1]
            .iter()
            .find_map(|s| match s.action {
                Action::Assign(_, x) | Action::Write(_, _, x) => self.scaled_index(x, counter),
                _ => None,
            })
    }
    fn scaled_index(&self, x: Id, counter: Id) -> Option<(Id, i32)> {
        match self.expressions[x] {
            Expr::Binary(_, l, r) => self
                .scaled_index(l, counter)
                .or_else(|| self.scaled_index(r, counter)),
            Expr::Read(_, mut index) => {
                while let Expr::Binary(0x58, l, r) = self.expressions[index] {
                    if code::literal(self.expressions[r]).is_none() {
                        break;
                    }
                    index = l;
                }
                if !matches!(self.expressions[index], Expr::Binary(0x59, ..)) {
                    return None;
                }
                let step = self.stride(index, counter)?;
                (step != 0).then_some((index, step))
            }
            _ => None,
        }
    }
    fn stride(&self, x: Id, counter: Id) -> Option<i32> {
        match self.expressions[x] {
            Expr::Input(id) => Some(i32::from(id == counter)),
            Expr::Const(_) => Some(0),
            Expr::Binary(op, l, r) => {
                let a = self.stride(l, counter)?;
                let b = self.stride(r, counter)?;
                match op {
                    0x58 => a.checked_add(b),
                    0x5c => a.checked_sub(b),
                    0x59 if a == 0 && b == 0 => Some(0),
                    0x59 if a == 0 => b.checked_mul(code::literal(self.expressions[l])?),
                    0x59 if b == 0 => a.checked_mul(code::literal(self.expressions[r])?),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}
