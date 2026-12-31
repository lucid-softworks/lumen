#[cfg(lumen_x64)]
pub(super) mod batch;
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(super) enum Math {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Neg,
    Sqrt,
    Sin,
    Cos,
    Atan2,
    Floor,
    Pow,
    Max,
    Shr,
}
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(super) enum Test {
    Lt,
    Le,
    Eq,
    Truthy,
}
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(super) enum Node {
    Const(u64),
    Input,
    Calc(Math, usize, usize),
    Guard(Test, usize, usize, bool),
    #[cfg(lumen_x64)]
    Select(usize, usize, usize, usize),
}
extern "C" fn pow(x: f64, y: f64) -> f64 {
    if y.is_nan() || (x.abs() == 1. && y.is_infinite()) {
        f64::NAN
    } else {
        x.powf(y)
    }
}
extern "C" fn max(x: f64, y: f64) -> f64 {
    if x.is_nan() || y.is_nan() {
        f64::NAN
    } else if x > y || (x == y && x.is_sign_positive()) {
        x
    } else {
        y
    }
}
extern "C" fn rem(x: f64, y: f64) -> f64 {
    x % y
}
extern "C" fn shr(x: f64, y: f64) -> f64 {
    (crate::eval::to_int32(x) >> (crate::eval::to_int32(y) & 31)) as f64
}
extern "C" fn sin(x: f64, _: f64) -> f64 {
    x.sin()
}
extern "C" fn cos(x: f64, _: f64) -> f64 {
    x.cos()
}
extern "C" fn atan2(x: f64, y: f64) -> f64 {
    x.atan2(y)
}
extern "C" fn floor(x: f64, _: f64) -> f64 {
    x.floor()
}
impl Math {
    fn helper(self) -> extern "C" fn(f64, f64) -> f64 {
        match self {
            Self::Sin => sin,
            Self::Cos => cos,
            Self::Atan2 => atan2,
            Self::Pow => pow,
            Self::Max => max,
            Self::Mod => rem,
            Self::Shr => shr,
            Self::Floor => floor,
            _ => unreachable!(),
        }
    }
    pub(super) fn eval(self, x: f64, y: f64) -> f64 {
        match self {
            Self::Add => x + y,
            Self::Sub => x - y,
            Self::Mul => x * y,
            Self::Div => x / y,
            Self::Neg => -x,
            Self::Sqrt => x.sqrt(),
            _ => self.helper()(x, y),
        }
    }
}
pub(super) fn live_nodes(nodes: &[Node], roots: impl Iterator<Item = usize>) -> Vec<bool> {
    let mut live = vec![false; nodes.len()];
    for out in roots {
        live[out] = true;
    }
    for (j, n) in nodes.iter().enumerate().rev() {
        match *n {
            Node::Calc(_, a, b) if live[j] => {
                live[a] = true;
                live[b] = true
            }
            #[cfg(lumen_x64)]
            Node::Select(a, b, x, y) if live[j] => {
                for k in [a, b, x, y] {
                    live[k] = true;
                }
            }
            Node::Guard(_, a, b, _) => {
                live[a] = true;
                live[b] = true;
                live[j] = true
            }
            _ => {}
        }
    }
    live
}
pub(super) fn generate(nodes: &[Node], roots: impl Iterator<Item = usize>) -> Option<Vec<u8>> {
    let live = live_nodes(nodes, roots);
    #[cfg(lumen_arm64)]
    return arm64::generate(nodes, &live);
    #[cfg(lumen_x64)]
    {
        // SysV: preserve rbx and align the stack for scalar helper calls.
        let mut code = vec![0x53, 0x48, 0x89, 0xfb];
        let mut exits = vec![];
        let mem = |code: &mut Vec<u8>, bytes: &[u8], slot: usize| {
            code.extend(bytes);
            code.extend(((slot * 8) as i32).to_le_bytes());
        };
        for (j, n) in nodes.iter().enumerate() {
            if !live[j] {
                continue;
            }
            match *n {
                Node::Const(_) | Node::Input => continue,
                Node::Calc(op, a, b) => {
                    mem(&mut code, &[0xf2, 0x0f, 0x10, 0x83], a);
                    match op {
                        Math::Add | Math::Sub | Math::Mul | Math::Div => {
                            let ins = match op {
                                Math::Add => 0x58,
                                Math::Sub => 0x5c,
                                Math::Mul => 0x59,
                                _ => 0x5e,
                            };
                            mem(&mut code, &[0xf2, 0x0f, ins, 0x83], b)
                        }
                        Math::Sqrt => code.extend([0xf2, 0x0f, 0x51, 0xc0]),
                        Math::Neg => code.extend([
                            0x66, 0x0f, 0x76, 0xc9, 0x66, 0x0f, 0x73, 0xf1, 63, 0x66, 0x0f, 0x57,
                            0xc1,
                        ]),
                        _ => {
                            mem(&mut code, &[0xf2, 0x0f, 0x10, 0x8b], b);
                            code.extend([0x48, 0xb8]);
                            code.extend((op.helper() as usize).to_le_bytes());
                            #[cfg(windows)]
                            code.extend([0x48, 0x83, 0xec, 32]);
                            code.extend([0xff, 0xd0]);
                            #[cfg(windows)]
                            code.extend([0x48, 0x83, 0xc4, 32]);
                        }
                    }
                    mem(&mut code, &[0xf2, 0x0f, 0x11, 0x83], j);
                }
                Node::Select(a, b, x, y) => {
                    // b > a rejects unordered, just like JS numeric a < b.
                    mem(&mut code, &[0xf2, 0x0f, 0x10, 0x83], b);
                    mem(&mut code, &[0x66, 0x0f, 0x2e, 0x83], a);
                    mem(&mut code, &[0x48, 0x8b, 0x83], y);
                    mem(&mut code, &[0x48, 0x0f, 0x47, 0x83], x);
                    mem(&mut code, &[0x48, 0x89, 0x83], j);
                }
                Node::Guard(op, a, b, yes) => {
                    // Compare b with a. Above and above-or-equal both reject unordered.
                    mem(&mut code, &[0xf2, 0x0f, 0x10, 0x83], b);
                    mem(&mut code, &[0x66, 0x0f, 0x2e, 0x83], a);
                    let mut exit = |cc: u8| {
                        code.extend([0x0f, cc]);
                        exits.push(code.len());
                        code.extend([0; 4]);
                    };
                    match op {
                        Test::Lt => exit(if yes { 0x86 } else { 0x87 }),
                        Test::Le => exit(if yes { 0x82 } else { 0x83 }),
                        Test::Truthy => exit(if yes { 0x84 } else { 0x85 }),
                        Test::Eq if yes => {
                            exit(0x8a);
                            exit(0x85)
                        }
                        Test::Eq => {
                            code.extend([0x7a, 6, 0x0f, 0x84]);
                            exits.push(code.len());
                            code.extend([0; 4]);
                        }
                    }
                }
            }
        }
        code.extend([0xb8, 1, 0, 0, 0, 0x5b, 0xc3]);
        let end = code.len();
        for pos in exits {
            code[pos..pos + 4].copy_from_slice(&((end - pos - 4) as i32).to_le_bytes())
        }
        code.extend([0x31, 0xc0, 0x5b, 0xc3]);
        (code.len() <= 8 * 1024 * 1024).then_some(code)
    }
}

#[cfg(lumen_arm64)]
#[path = "arm64.rs"]
mod arm64;
