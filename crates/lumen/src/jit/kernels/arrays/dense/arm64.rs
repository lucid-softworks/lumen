//! Scalar lowering for the transactional graph. Keep all arithmetic in
//! binary64, converting only at checked indices and integer slot stores.
//! x0 points at the private frame, w1 is the backedge budget. Expressions
//! use volatile d0-d7 and d16-d31, leaving the platform registers intact.
use super::*;
use crate::jit::{C_EQ, C_GE, C_GT, C_HS, C_LS, C_MI, C_NE, C_VS};

struct Compiler<'a> {
    a: Asm,
    g: &'a mut Graph,
    miss: usize,
}
fn offset(id: Id) -> u32 {
    (id * std::mem::size_of::<Slot>()) as u32
}
fn reg(depth: u32) -> Option<u32> {
    match depth {
        0..=7 => Some(depth),
        8..=22 => Some(depth + 9),
        _ => None,
    }
}
impl Compiler<'_> {
    fn exact(&mut self, r: u32, out: u32) {
        self.a.fcvtzs_w_d(out, r);
        self.a.scvtf_d_w(16, out);
        self.a.fcmp(r, 16);
        self.a.b_cond(C_NE, self.miss);
    }
    fn index(&mut self, x: Id, d: u32, len: u32) -> Option<()> {
        let r = self.number(x, d)?;
        self.exact(r, 9);
        self.a.ldr_w_imm(10, 0, len);
        self.a.cmp_reg_w(9, 10);
        self.a.b_cond(C_HS, self.miss);
        Some(())
    }
    fn address(&mut self, base: Id, index: Id, d: u32) -> Option<()> {
        let (id, row) = match self.g.expressions[base] {
            Expr::Input(id) => {
                self.g.plan.guard(id, Kind::Array(false))?;
                (id, None)
            }
            Expr::Read(root, row) => {
                let Expr::Input(id) = self.g.expressions[root] else {
                    return None;
                };
                self.g.plan.guard(id, Kind::Rows)?;
                (id, Some(row))
            }
            _ => return None,
        };
        let off = offset(id);
        // A nested index can itself perform a read. Preserve the checked
        // row index in the expression register until the column is known.
        if let Some(row) = row {
            self.index(row, d, off + 8)?;
            self.a.fmov_d_x(reg(d)?, 9);
            self.index(index, d + 1, off + 12)?;
            self.a.fmov_x_d(11, reg(d)?);
        } else {
            self.index(index, d, off + 8)?;
        }
        self.a.ldr_imm(10, 0, off);
        if row.is_some() {
            self.a.ldr_x_lsl3(10, 10, 11);
        }
        Some(())
    }
    fn number(&mut self, x: Id, d: u32) -> Option<u32> {
        let r = reg(d)?;
        match self.g.expressions[x] {
            Expr::Const(bits) => {
                self.a.mov_imm64(9, bits);
                self.a.fmov_d_x(r, 9);
            }
            Expr::Input(id) if self.g.plan.0[id].kind == Kind::Int => {
                self.a.ldr_w_imm(9, 0, offset(id));
                self.a.scvtf_d_w(r, 9);
            }
            Expr::Input(id) => {
                self.g.plan.guard(id, Kind::Float)?;
                self.a.ldr_d_imm(r, 0, offset(id));
            }
            Expr::Read(base, i) => {
                self.address(base, i, d)?;
                self.a.ldr_d_lsl3(r, 10, 9);
            }
            Expr::Binary(op, x, y) => {
                self.number(x, d)?;
                let rhs = self.number(y, d + 1)?;
                self.a.f_arith(super::super::arithmetic(op), r, r, rhs);
            }
            Expr::Abs(x) => {
                self.number(x, d)?;
                self.a.buf.push(0x1e60c000 | (r << 5) | r); // fabs
            }
            _ => return None,
        }
        Some(r)
    }
}

pub(super) fn compile(g: &mut Graph, exit: usize) -> Option<Vec<u32>> {
    let mut a = Asm::new();
    let miss = a.new_label();
    let mut labels = std::collections::BTreeMap::new();
    for st in &g.statements {
        labels.insert(st.pc, a.new_label());
    }
    labels.insert(exit, a.new_label());
    a.mov_imm64(1, 100_000_000);
    let mut c = Compiler { a, g, miss };
    for n in 0..c.g.statements.len() {
        let st = &c.g.statements[n];
        let (pc, mark, action) = (st.pc, st.mark, st.action);
        c.a.bind(labels[&pc]);
        if matches!(action,Action::Branch(_,_,_,t)|Action::Jump(t) if t<=pc) {
            c.a.subs_imm_w(1, 1, 1);
            c.a.b_cond(C_EQ, miss);
        }
        match action {
            Action::Assign(id, x) => {
                c.number(x, 0)?;
                let off = offset(id);
                match c.g.plan.0[id].kind {
                    Kind::Int => {
                        c.exact(0, 9);
                        c.a.fmov_x_d(10, 0);
                        c.a.fmov_x_d(11, 16);
                        c.a.cmp_reg_x(10, 11); // reject -0
                        c.a.b_cond(C_NE, miss);
                        c.a.str_w_imm(9, 0, off);
                    }
                    Kind::Float => c.a.str_d_imm(0, 0, off),
                    _ => return None,
                }
                if mark {
                    c.a.movz(9, 1, 0);
                    c.a.str_w_imm(9, 0, off + 16);
                }
            }
            Action::Update(id, delta) => {
                let off = offset(id);
                c.a.ldr_w_imm(9, 0, off);
                if delta == 1 {
                    c.a.adds_imm_w(9, 9, 1)
                } else {
                    c.a.subs_imm_w(9, 9, 1)
                }
                c.a.b_cond(C_VS, miss);
                c.a.str_w_imm(9, 0, off);
            }
            Action::Write(id, index, x) => {
                c.number(x, 0)?;
                let base = c.g.intern(Expr::Input(id));
                c.address(base, index, 1)?;
                c.a.str_d_lsl3(0, 10, 9);
            }
            Action::Branch(cc, x, y, t) => {
                c.number(x, 0)?;
                c.number(y, 1)?;
                c.a.fcmp(0, 1);
                c.a.b_cond(C_VS, miss); // inverted comparisons require ordered operands
                let cond = match cc {
                    0x8c => C_MI,
                    0x8d => C_GE,
                    0x8e => C_LS,
                    0x8f => C_GT,
                    _ => return None,
                };
                c.a.b_cond(cond, *labels.get(&t)?);
            }
            Action::Jump(t) => c.a.b(*labels.get(&t)?),
        }
    }
    c.a.bind(labels[&exit]);
    c.a.movz(0, 1, 0);
    c.a.ret();
    c.a.bind(miss);
    c.a.movz(0, 0, 0);
    c.a.ret();
    Some(c.a.finish())
}
