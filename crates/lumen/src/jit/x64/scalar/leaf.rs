//! Copy a bounded numeric control-flow graph on the owner thread. The
//! background compiler receives no dereferenceable heap pointers. At entry,
//! resolve() has checked the current IC epoch, identity, numeric flag and
//! realm. Match the observed callee as well before using the copied graph.
use super::super::{numeric_call::branches, numeric_loop};
use super::{Asm, Op};
use crate::bytecode::{Chunk, CALL_IC_NUMERIC};

#[derive(Clone)]
pub(in super::super) struct Leaf {
    callee: usize,
    ops: Vec<Op>,
    depths: Vec<Option<u8>>,
    constants: Vec<Option<u64>>,
}

impl Leaf {
    pub(in super::super) fn capture(chunk: &Chunk, pc: usize) -> Option<Self> {
        let Op::CallWithThis(1, cache) = chunk.jit_ops()[pc] else {
            return None;
        };
        let (ic, _owner) = chunk.jit_call_target(cache)?;
        if ic.direct & CALL_IC_NUMERIC == 0 || ic.n_params != 1 {
            return None;
        }
        // SAFETY: jit_call_target upgrades the lifetime pin. The function
        // retains both generations of its bytecode while _owner is live.
        let body = unsafe { ic.chunk_raw.as_ref()? };
        if body.jit_ops().len() > 24
            || !body.jit_no_activation()
            || !body.jit_var_force_resets().is_empty()
        {
            return None;
        }
        let depths = branches::depths(body, 1)?;
        if depths.iter().flatten().any(|&d| d > 5) {
            return None;
        }
        let ops = body.jit_ops().to_vec();
        let constants = ops
            .iter()
            .map(|op| {
                if let Op::Const(k) = *op {
                    body.jit_const_num(k)
                } else {
                    None
                }
            })
            .collect();
        Some(Self {
            callee: ic.callee,
            ops,
            depths,
            constants,
        })
    }
    pub(super) fn guard(&self, a: &mut Asm, miss: usize) {
        a.bytes(&[0x48, 0xb9]);
        a.bytes(&self.callee.to_le_bytes());
        a.bytes(&[0x49, 0x39, 0xca]); // r10 is the resolved Rc::as_ptr
        a.jcc(0x85, miss);
    }

    pub(super) fn emit(&self, a: &mut Asm, base: u8, miss: usize) {
        // xmm6 holds the argument. Allocate the child expression stack above
        // the live caller operands, leaving the return value in xmm[base].
        a.bytes(&[0x0f, 0x28, 0xf0 | base]);
        let labels: Vec<_> = self.ops.iter().map(|_| a.label()).collect();
        let done = a.label();
        for (pc, &op) in self.ops.iter().enumerate() {
            a.bind(labels[pc]);
            let Some(depth) = self.depths[pc] else {
                continue;
            };
            let top = base + depth;
            match op {
                Op::LoadLocal(_) => a.bytes(&[0x0f, 0x28, 0xc6 | top << 3]),
                Op::Const(_) => numeric_loop::constant(a, top, self.constants[pc].unwrap()),
                Op::Jump(target) => a.jmp(labels[target as usize]),
                Op::Return => a.jmp(done),
                Op::Add | Op::Sub | Op::Mul | Op::Div => {
                    let opcode = match op {
                        Op::Add => 0x58,
                        Op::Sub => 0x5c,
                        Op::Mul => 0x59,
                        _ => 0x5e,
                    };
                    a.bytes(&[0xf2, 0x0f, opcode, 0xc0 | (top - 2) << 3 | (top - 1)]);
                }
                Op::BitAnd | Op::BitOr | Op::BitXor | Op::Shl | Op::Shr | Op::UShr => {
                    a.checked_bitop(&op, top - 2, top - 1, top - 2, miss)
                }
                _ => {
                    let Op::JumpIfFalse(target) = self.ops[pc + 1] else {
                        unreachable!()
                    };
                    branches::branch(a, op, top, labels[target as usize]);
                }
            }
        }
        a.bind(done);
    }
}
