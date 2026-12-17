//! Trace slots are numbers in a private working copy. Only a successful
//! return lets the recorder publish results to the original objects.
use super::{Math, Node, Test};
use crate::jit::{asm::Asm, C_EQ, C_LS, C_MI, C_NE, C_VS};

pub(super) fn generate(nodes: &[Node], live: &[bool]) -> Option<Vec<u8>> {
    let mut a = Asm::new();
    let miss = a.new_label();
    let done = a.new_label();
    a.stp_pre(19, 30, -16);
    a.mov(19, 0);
    let load = |a: &mut Asm, r, slot: usize| {
        a.mov_imm64(9, slot as u64);
        a.ldr_d_lsl3(r, 19, 9);
    };
    for (j, node) in nodes.iter().enumerate() {
        if !live[j] {
            continue;
        }
        match *node {
            Node::Const(_) | Node::Input => continue,
            Node::Calc(op, x, y) => {
                load(&mut a, 0, x);
                match op {
                    Math::Sqrt => a.fsqrt(0, 0),
                    Math::Neg => a.fneg(0, 0),
                    _ => {
                        load(&mut a, 1, y);
                        match op {
                            Math::Add => a.f_arith(0, 0, 0, 1),
                            Math::Sub => a.f_arith(1, 0, 0, 1),
                            Math::Mul => a.f_arith(2, 0, 0, 1),
                            Math::Div => a.f_arith(3, 0, 0, 1),
                            _ => {
                                a.mov_imm64(16, op.helper() as usize as u64);
                                a.blr(16);
                            }
                        }
                    }
                }
                a.mov_imm64(9, j as u64);
                a.str_d_lsl3(0, 19, 9);
            }
            Node::Guard(op, x, y, yes) => {
                load(&mut a, 0, x);
                load(&mut a, 1, y);
                a.fcmp(0, 1);
                // FCMP sets V for unordered. NaN is false for every test,
                // including truthiness (whose second operand is zero).
                let cond = match op {
                    Test::Lt => C_MI,
                    Test::Le => C_LS,
                    Test::Eq => C_EQ,
                    Test::Truthy => {
                        if yes {
                            a.b_cond(C_VS, miss);
                        } else {
                            let ok = a.new_label();
                            a.b_cond(C_VS, ok);
                            a.b_cond(C_NE, miss);
                            a.bind(ok);
                            continue;
                        }
                        C_NE
                    }
                };
                a.b_cond(cond ^ u32::from(yes), miss);
            }
        }
        if a.here() > 2 * 1024 * 1024 {
            return None;
        }
    }
    a.movz(0, 1, 0);
    a.b(done);
    a.bind(miss);
    a.movz(0, 0, 0);
    a.bind(done);
    a.ldp_post(19, 30, 16);
    a.ret();
    Some(a.finish().into_iter().flat_map(u32::to_le_bytes).collect())
}
