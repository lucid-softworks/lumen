//! Unroll small variadic builders when every branch and index depends
//! only on constants and the call site's arity. Arguments remain unknown
//! throughout compilation. Emit fresh record allocations at the call site.
use super::{native::*, *};
use crate::bytecode::UpdKind;
#[cfg(lumen_arm64)]
use crate::jit::kernels::integer::Asm;
#[cfg(lumen_x64)]
use crate::jit::x64::Asm;

#[derive(Clone, Copy)]
enum Source {
    Immediate(u32),
    Argument(usize),
    Fresh(usize),
    Arguments,
}
use Source::*;
impl Source {
    fn int(self) -> Option<i32> {
        let Immediate(v @ 0x70000000..=0x90000000) = self else {
            return None;
        };
        Some(v.wrapping_sub(ZERO) as i32)
    }
    fn emit(self, a: &mut Asm, start: usize) {
        match self {
            Immediate(v) => imm(a, v),
            Argument(j) => load(a, start + j),
            Fresh(j) => a.bytes(&[0x41, 0x8d, 0x40, j as u8]),
            Arguments => unreachable!(),
        }
    }
}

pub(super) struct Plan {
    allocations: Vec<[Source; 2]>,
    result: Source,
}

impl Plan {
    pub(super) fn build(g: &Graph, c: &Chunk, n: usize) -> Option<Self> {
        if c.n_params != 0 || c.makes_env() || n > 12 {
            return None;
        }
        let mut locals = vec![Immediate(UNDEF); c.n_slots];
        *locals.get_mut(c.arguments_slot? as usize)? = Arguments;
        let mut stack = vec![];
        let mut allocations = vec![];
        let mut pc = 0;
        for _ in 0..256 {
            let op = *c.ops.get(pc)?;
            pc += 1;
            let out = match op {
                Op::LoadLocal(s) => locals[s as usize],
                Op::StoreLocal(s) => {
                    locals[s as usize] = stack.pop()?;
                    continue;
                }
                Op::LoadName(name, _) => {
                    let id = g.index(&c.names[name as usize])?;
                    if id != g.constructor? {
                        return None;
                    }
                    Immediate(FUNCTION + id as u32)
                }
                Op::Const(k) => Immediate(match &c.consts[k as usize] {
                    Value::Null => 0,
                    Value::Bool(b) => FALSE + u32::from(*b),
                    Value::Num(v) if (*v as i16 as f64).to_bits() == v.to_bits() => {
                        ZERO.wrapping_add(*v as i32 as u32)
                    }
                    _ => return None,
                }),
                Op::GetPropLocal(s, key, _)
                    if matches!(locals[s as usize], Arguments)
                        && &*c.names[key as usize] == "length" =>
                {
                    Immediate(ZERO + n as u32)
                }
                Op::GetElemLocal(s) if matches!(locals[s as usize], Arguments) => {
                    let idx = stack.pop()?.int()? as usize;
                    if idx >= n {
                        return None;
                    }
                    Argument(idx)
                }
                Op::UpdateLocal(s, kind @ (UpdKind::IncDiscard | UpdKind::DecDiscard)) => {
                    let value = locals[s as usize].int()?
                        + if matches!(kind, UpdKind::IncDiscard) {
                            1
                        } else {
                            -1
                        };
                    if value.abs() > 1 << 28 {
                        return None;
                    }
                    locals[s as usize] = Immediate(ZERO.wrapping_add(value as u32));
                    continue;
                }
                Op::Add | Op::Sub | Op::Ge | Op::Lt => {
                    let b = stack.pop()?.int()?;
                    let a = stack.pop()?.int()?;
                    match op {
                        Op::Ge => Immediate(FALSE + u32::from(a >= b)),
                        Op::Lt => Immediate(FALSE + u32::from(a < b)),
                        _ => {
                            let v = if matches!(op, Op::Add) { a + b } else { a - b };
                            if v.abs() > 1 << 28 {
                                return None;
                            }
                            Immediate(ZERO.wrapping_add(v as u32))
                        }
                    }
                }
                Op::Jump(t) => {
                    pc = t as usize;
                    continue;
                }
                Op::JumpIfFalse(t) => {
                    match stack.pop()? {
                        Immediate(FALSE) => pc = t as usize,
                        Immediate(TRUE) => {}
                        _ => return None,
                    }
                    continue;
                }
                Op::New(2, _) => {
                    let b = stack.pop()?;
                    let a = stack.pop()?;
                    let Immediate(id) = stack.pop()? else {
                        return None;
                    };
                    if id != FUNCTION + g.constructor? as u32
                        || matches!(a, Arguments)
                        || matches!(b, Arguments)
                        || allocations.len() >= 16
                    {
                        return None;
                    }
                    allocations.push([a, b]);
                    Fresh(allocations.len() - 1)
                }
                Op::Return => {
                    let result = stack.pop()?;
                    if matches!(result, Arguments) || allocations.is_empty() {
                        return None;
                    }
                    return Some(Self {
                        allocations,
                        result,
                    });
                }
                _ => return None,
            };
            stack.push(out)
        }
        None
    }
    pub(super) fn emit(&self, a: &mut Asm, start: usize, fail: usize) {
        let count = self.allocations.len() as u32;
        a.bytes(&[0x41, 0x81, 0xf8]);
        a.bytes(&(CAP - count).to_le_bytes());
        a.jcc(0x87, fail);
        for (j, pair) in self.allocations.iter().enumerate() {
            for (k, x) in pair.iter().enumerate() {
                x.emit(a, start);
                a.bytes(&[0x42, 0x89, 0x44, 0xc7, (j * 8 + k * 4) as u8]);
            }
        }
        self.result.emit(a, start);
        a.bytes(&[0x41, 0x83, 0xc0, count as u8])
    }
}
