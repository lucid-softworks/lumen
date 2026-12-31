//! Four independent iterations of a guard-free numeric trace. Each YMM
//! register holds one SSA value, lane i corresponding to record i. Keep the
//! scalar trace for tails, externally visible temporaries and CPUs without AVX.
use super::{live_nodes, Math, Node};
use crate::jit::kernels::sys;

type Lanes = [f64; 4];

pub(in crate::jit::kernels::trace) struct Batch {
    mem: *mut u8,
    len: usize,
    pub(in crate::jit::kernels::trace) data: Box<[Lanes]>,
}

impl Drop for Batch {
    fn drop(&mut self) {
        unsafe { sys::free_exec(self.mem, self.len) }
    }
}

unsafe extern "sysv64" fn sin_cos(src: *const Lanes, sin: *mut Lanes, cos: *mut Lanes) {
    // SAFETY: all three distinct slots belong to the private trace frame.
    unsafe {
        for j in 0..4 {
            ((*sin)[j], (*cos)[j]) = (*src)[j].sin_cos();
        }
    }
}

fn mem(code: &mut Vec<u8>, op: &[u8], slot: usize, lane: usize) {
    code.extend(op);
    code.extend(((slot * 32 + lane * 8) as i32).to_le_bytes());
}

fn call(code: &mut Vec<u8>, f: usize) {
    code.extend([0x48, 0xb8]);
    code.extend(f.to_le_bytes());
    code.extend([0xff, 0xd0]);
}

fn scalar(code: &mut Vec<u8>, node: Node, lane: usize) {
    let Node::Calc(op, a, b) = node else {
        unreachable!()
    };
    mem(code, &[0xf2, 0x0f, 0x10, 0x83], a, lane);
    mem(code, &[0xf2, 0x0f, 0x10, 0x8b], b, lane);
    call(code, op.helper() as usize);
}

fn is_helper(node: Node) -> bool {
    matches!(
        node,
        Node::Calc(
            Math::Sin
                | Math::Cos
                | Math::Atan2
                | Math::Floor
                | Math::Mod
                | Math::Pow
                | Math::Max
                | Math::Shr,
            _,
            _
        )
    )
}

impl Batch {
    pub(in crate::jit::kernels::trace) fn generate(
        nodes: &[Node],
        roots: impl Iterator<Item = usize> + Clone,
    ) -> Option<Self> {
        if !is_x86_feature_detected!("avx")
            || cfg!(windows)
            || nodes.iter().any(|n| matches!(n, Node::Guard(..)))
        {
            return None;
        }
        let live = live_nodes(nodes, roots.clone());
        let mut uses = vec![0; nodes.len()];
        for k in roots {
            uses[k] += 1;
        }
        for (j, &n) in nodes.iter().enumerate() {
            if !live[j] {
                continue;
            }
            match n {
                Node::Calc(_, a, b) => {
                    uses[a] += 1;
                    uses[b] += 1;
                }
                Node::Select(a, b, x, y) => {
                    for k in [a, b, x, y] {
                        uses[k] += 1;
                    }
                }
                _ => {}
            }
        }
        // A single-use pair of calls can be sunk into the select so only
        // the taken call runs. Both operands must already be available.
        let mut skip = vec![false; nodes.len()];
        let mut branch = vec![false; nodes.len()];
        for (j, &n) in nodes.iter().enumerate() {
            if let Node::Select(_, _, x, y) = n {
                if live[j]
                    && uses[x] == 1
                    && uses[y] == 1
                    && is_helper(nodes[x])
                    && is_helper(nodes[y])
                {
                    branch[j] = true;
                    skip[x] = true;
                    skip[y] = true;
                }
            }
        }
        let mut code = vec![0x53, 0x48, 0x89, 0xfb]; // push rbx; mov rbx,rdi
        for (j, &node) in nodes.iter().enumerate() {
            if !live[j] || skip[j] {
                continue;
            }
            let load = |c: &mut Vec<u8>, k| mem(c, &[0xc5, 0xfd, 0x10, 0x83], k, 0);
            match node {
                Node::Input | Node::Const(_) => continue,
                Node::Guard(..) => return None,
                Node::Calc(Math::Neg, a, _) => {
                    load(&mut code, a);
                    mem(&mut code, &[0xc5, 0xfd, 0x57, 0x83], nodes.len(), 0);
                }
                Node::Calc(Math::Sqrt, a, _) => mem(&mut code, &[0xc5, 0xfd, 0x51, 0x83], a, 0),
                Node::Calc(op @ (Math::Add | Math::Mul | Math::Sub | Math::Div), a, b) => {
                    let ins = match op {
                        Math::Add => 0x58,
                        Math::Mul => 0x59,
                        Math::Sub => 0x5c,
                        _ => 0x5e,
                    };
                    load(&mut code, a);
                    mem(&mut code, &[0xc5, 0xfd, ins, 0x83], b, 0);
                }
                Node::Select(a, b, x, y) if !branch[j] => {
                    load(&mut code, a);
                    mem(&mut code, &[0xc5, 0xfd, 0xc2, 0x8b], b, 0);
                    code.push(1); // vcmpltpd ymm1,ymm0,[b]
                    load(&mut code, y);
                    mem(&mut code, &[0xc4, 0xe3, 0x7d, 0x4b, 0x83], x, 0);
                    code.push(0x10); // vblendvpd ymm0,ymm0,[x],ymm1
                }
                Node::Select(a, b, x, y) => {
                    code.extend([0xc5, 0xf8, 0x77]); // vzeroupper before scalar helpers
                    for lane in 0..4 {
                        mem(&mut code, &[0xf2, 0x0f, 0x10, 0x83], b, lane);
                        mem(&mut code, &[0x66, 0x0f, 0x2e, 0x83], a, lane);
                        code.extend([0x76, 0]); // jbe (unordered also selects y)
                        let no = code.len();
                        scalar(&mut code, nodes[x], lane);
                        code.extend([0xeb, 0]);
                        let end = code.len();
                        code[no - 1] = (end - no).try_into().ok()?;
                        scalar(&mut code, nodes[y], lane);
                        code[end - 1] = (code.len() - end).try_into().ok()?;
                        mem(&mut code, &[0xf2, 0x0f, 0x11, 0x83], j, lane);
                    }
                    continue;
                }
                Node::Calc(op, a, _) => {
                    code.extend([0xc5, 0xf8, 0x77]);
                    let other = match op {
                        Math::Sin => Some(Math::Cos),
                        Math::Cos => Some(Math::Sin),
                        _ => None,
                    };
                    if let Some(k) = other.and_then(|other| {
                        (j + 1..nodes.len())
                            .find(|&k| live[k] && !skip[k] && nodes[k] == Node::Calc(other, a, a))
                    }) {
                        let (sin, cos) = if op == Math::Sin { (j, k) } else { (k, j) };
                        mem(&mut code, &[0x48, 0x8d, 0xbb], a, 0);
                        mem(&mut code, &[0x48, 0x8d, 0xb3], sin, 0);
                        mem(&mut code, &[0x48, 0x8d, 0x93], cos, 0);
                        call(&mut code, sin_cos as *const () as usize);
                        skip[k] = true;
                    } else {
                        for lane in 0..4 {
                            scalar(&mut code, node, lane);
                            mem(&mut code, &[0xf2, 0x0f, 0x11, 0x83], j, lane);
                        }
                    }
                    continue;
                }
            }
            mem(&mut code, &[0xc5, 0xfd, 0x11, 0x83], j, 0);
        }
        code.extend([0xc5, 0xf8, 0x77, 0x5b, 0xc3]);
        let mem = unsafe { sys::alloc_exec(code.as_ptr(), code.len()) };
        if mem.is_null() {
            return None;
        }
        let mut data = vec![[0.; 4]; nodes.len()];
        data.push([-0.; 4]); // sign bits for unary minus
        Some(Self {
            mem,
            len: code.len(),
            data: data.into_boxed_slice(),
        })
    }

    pub(in crate::jit::kernels::trace) fn run(&mut self) {
        // SAFETY: only constant displacements into the fixed-size private
        // frame above are emitted. The entry preserves SysV callee saves.
        unsafe {
            let f: unsafe extern "sysv64" fn(*mut Lanes) = std::mem::transmute(self.mem);
            f(self.data.as_mut_ptr());
        }
    }
}
