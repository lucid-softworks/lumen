//! Unit-stride Float64Array maps with constant neighbour offsets. Number
//! loads once per iteration, preserve operand order and vectorize only when
//! the two accessed byte ranges cannot overlap (including subarray views).
use super::super::{
    numeric_loop::{arithmetic, constant, frame_number},
    UpdKind,
};
use super::{Asm, Graph, Id, Node, Op, Source};
use crate::value::TaKind;

pub(in crate::jit::x64) struct Stencil {
    pub input: u16,
    pub output: u16,
    index: u16,
    bound: u16,
    adjust: Option<(u8, u64)>,
    min: i32,
    max: i32,
    graph: Graph,
    regs: Vec<Option<u8>>,
    result: Id,
}

impl Stencil {
    pub fn parse(source: &Source<'_>, head: usize, jump: usize) -> Option<Self> {
        use Op::*;
        let ops = &source.jit_ops()[head..jump];
        let [LoadLocal(index), LoadLocal(bound), rest @ .., SetElemLocalDrop(output), UpdateLocal(i, UpdKind::IncDiscard)] =
            ops
        else {
            return None;
        };
        if index != i || index == bound || [index, bound].contains(&output) {
            return None;
        }
        let (adjust, rest) = match rest {
            [Const(k), op @ (Add | Sub), tail @ ..] => {
                (Some((arithmetic(*op)?, source.jit_const_num(*k)?)), tail)
            }
            _ => (None, rest),
        };
        let [Lt, JumpIfFalse(end), LoadLocal(dst), body @ ..] = rest else {
            return None;
        };
        if *end as usize != jump + 1 || dst != index {
            return None;
        }
        let mut body = body;
        let mut input = None;
        let (mut min, mut max) = (0, 0);
        let mut graph = Graph::default();
        let mut stack = Vec::new();
        // Allocate invariant literals before any varying node and keep them
        // live through the latch, so they cannot share a register with a load.
        let mut roots = Vec::new();
        for (pc, op) in body.iter().enumerate() {
            if let Const(k) = *op {
                if !matches!(body.get(pc + 1..), Some([Add | Sub, GetElemLocal(_), ..])) {
                    roots.push(graph.intern(Node::Constant(source.jit_const_num(k)?)));
                }
            }
        }
        while let Some((&op, rest)) = body.split_first() {
            body = rest;
            let node = match op {
                LoadLocal(s) if s == *index => {
                    let offset = if let [Const(k), sign @ (Add | Sub), tail @ ..] = body {
                        let n = f64::from_bits(source.jit_const_num(*k)?);
                        if n.abs() > 65535. || n as i32 as f64 != n {
                            return None;
                        }
                        body = tail;
                        if matches!(sign, Sub) {
                            -(n as i32)
                        } else {
                            n as i32
                        }
                    } else {
                        0
                    };
                    let [GetElemLocal(slot), tail @ ..] = body else {
                        return None;
                    };
                    if [index, bound].contains(&slot) || *input.get_or_insert(*slot) != *slot {
                        return None;
                    }
                    body = tail;
                    min = min.min(offset);
                    max = max.max(offset);
                    Node::Element(offset)
                }
                Const(k) => Node::Constant(source.jit_const_num(k)?),
                _ => {
                    let rhs = stack.pop()?;
                    Node::Binary(arithmetic(op)?, stack.pop()?, rhs)
                }
            };
            stack.push(graph.intern(node));
        }
        let [result] = stack[..] else { return None };
        if min == 0 && max == 0 && !ops.iter().any(|op| matches!(op, Mul | Div)) {
            return None;
        }
        roots.push(result);
        let regs = graph.allocate_many::<8>(&roots)?;
        Some(Self {
            input: input?,
            output: *output,
            index: *index,
            bound: *bound,
            adjust,
            min,
            max,
            graph,
            regs,
            result,
        })
    }

    pub fn emit(&self, a: &mut Asm, miss: usize, poll: usize, exit: usize) {
        // Guard before any effects. The typed-view probes leave descriptors
        // in rsi/rdi. Use signed 32-bit exact conversions for both limits.
        if self.input == self.output {
            a.bytes(&[0x48, 0x89, 0xf7]);
        }
        for base in [6, 7] {
            a.bytes(&[0x80, 0x78 | base, 24, TaKind::F64 as u8]);
            a.jcc(0x85, miss);
        }
        for (slot, dst) in [(self.bound, 1), (self.index, 0)] {
            a.load_byte_r15(i32::from(slot) * 16);
            a.bytes(&[0x83, 0xf8, 4]);
            a.jcc(0x85, miss);
            frame_number(a, 0x10, 0, slot);
            if dst == 1 {
                if let Some((op, bits)) = self.adjust {
                    constant(a, 1, bits);
                    a.bytes(&[0xf2, 0x0f, op, 0xc1]);
                }
            }
            a.bytes(&[
                0xf2,
                0x0f,
                0x2c,
                0xc0 | dst << 3,
                0x85,
                0xc0 | dst << 3 | dst,
            ]);
            a.jcc(0x88, miss);
            a.bytes(&[0xf2, 0x0f, 0x2a, 0xc8 | dst, 0x66, 0x0f, 0x2e, 0xc1]);
            a.jcc(0x85, miss);
        }
        a.bytes(&[0x39, 0xc8]); // i >= end
        a.jcc(0x83, exit);
        a.bytes(&[0x3d]);
        a.bytes(&(-self.min).to_le_bytes());
        a.jcc(0x82, miss);
        a.bytes(&[0x48, 0x8d, 0x91]); // rdx = end + max offset
        a.bytes(&self.max.to_le_bytes());
        a.bytes(&[0x48, 0x39, 0x56, 16]);
        a.jcc(0x82, miss);
        a.bytes(&[0x48, 0x39, 0x4f, 16]);
        a.jcc(0x82, miss);
        a.bytes(&[0x48, 0x8b, 0x76, 8, 0x48, 0x8b, 0x7f, 8]);
        a.bytes(&[0x41, 0x89, 0xc0]); // preserve eax across literal setup
        for (id, node) in self.graph.nodes.iter().enumerate() {
            if let Node::Constant(bits) = *node {
                let r = self.regs[id].unwrap();
                constant(a, r, bits);
                a.bytes(&[0x66, 0x0f, 0x14, 0xc0 | r << 3 | r]); // broadcast
            }
        }
        a.bytes(&[0x44, 0x89, 0xc0, 0x4d, 0x8b, 0x9c, 0x24]);
        a.bytes(&(crate::jit::JIT_CTX_INTERRUPT_OFF as u32).to_le_bytes());
        let scalar = a.label();
        let packed = a.label();
        let done = a.label();
        let interrupted = a.label();
        // Either input_end <= output or output_end <= input. Treat all
        // overlap conservatively and preserve loop-carried dependencies.
        a.bytes(&[0x48, 0x8d, 0x14, 0xd6, 0x48, 0x39, 0xfa]);
        a.jcc(0x86, packed);
        a.bytes(&[0x48, 0x8d, 0x14, 0xcf, 0x48, 0x39, 0xf2]);
        a.jcc(0x87, scalar);
        a.bind(packed);
        a.bytes(&[0x8d, 0x50, 1, 0x39, 0xca]);
        a.jcc(0x83, scalar);
        self.body(a, 0x66);
        a.bytes(&[0x83, 0xc0, 2, 0x41, 0x80, 0x3b, 0]);
        a.jcc(0x85, interrupted);
        a.jmp(packed);
        a.bind(scalar);
        a.bytes(&[0x39, 0xc8]);
        a.jcc(0x83, done);
        self.body(a, 0xf2);
        a.bytes(&[0xff, 0xc0, 0x41, 0x80, 0x3b, 0]);
        a.jcc(0x84, scalar);
        a.bind(interrupted);
        for target in [poll, exit] {
            if target == exit {
                a.bind(done);
            }
            a.bytes(&[0xf2, 0x0f, 0x2a, 0xc0]);
            frame_number(a, 0x11, 0, self.index);
            a.jmp(target);
        }
    }

    fn body(&self, a: &mut Asm, prefix: u8) {
        let reg = |id: Id| self.regs[id].unwrap();
        for (id, node) in self.graph.nodes.iter().enumerate() {
            let dst = reg(id);
            match *node {
                Node::Constant(_) => {}
                Node::Element(offset) => {
                    a.bytes(&[prefix, 0x0f, 0x10, 0x84 | dst << 3, 0xc6]);
                    a.bytes(&(offset * 8).to_le_bytes());
                }
                Node::Binary(op, l, r) => {
                    if dst != reg(l) {
                        a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | dst << 3 | reg(l)]);
                    }
                    a.bytes(&[prefix, 0x0f, op, 0xc0 | dst << 3 | reg(r)]);
                }
                _ => unreachable!(),
            }
        }
        a.bytes(&[prefix, 0x0f, 0x11, 4 | reg(self.result) << 3, 0xc7]);
    }
}
