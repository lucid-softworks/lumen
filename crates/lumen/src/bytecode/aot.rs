//! Portable subset of the VM instruction set for arithmetic leaves. The image
//! contains no Rust layouts, addresses, caches or speculative type assumptions.
use super::{finish_chunk, Chunk, Compiler, Function, Op, Pattern, Rc, Stmt, Tier, Value};

const MAX_ARGS: usize = 16;
const MAX_OPS: usize = 128;

fn eligible(f: &Function) -> bool {
    !f.is_async
        && !f.is_generator
        && f.params.len() <= MAX_ARGS
        && f.params
            .iter()
            .all(|p| !p.rest && p.default.is_none() && matches!(p.pattern, Pattern::Ident(_)))
        && matches!(&f.body[..], [Stmt::Return(Some(_))])
}

pub(crate) fn compile(f: &Function, portable: bool) -> Option<Vec<u8>> {
    if !eligible(f) {
        return None;
    }
    let chunk = super::compile(f)?;
    let [ops @ .., Op::Return, Op::ReturnUndef] = &chunk.ops[..] else {
        return None;
    };
    if ops.len() > MAX_OPS || chunk.n_slots != f.params.len() {
        return None;
    }
    let mut bytes = vec![ops.len() as u8];
    for &op in ops {
        match op {
            Op::LoadLocal(slot) => bytes.extend([0, u8::try_from(slot).ok()?]),
            Op::Const(k) => {
                let Value::Num(n) = chunk.consts[k as usize] else {
                    return None;
                };
                bytes.push(1);
                bytes.extend(n.to_le_bytes());
            }
            Op::Add => bytes.push(2),
            Op::Sub => bytes.push(3),
            Op::Mul => bytes.push(4),
            Op::Div => bytes.push(5),
            _ => return None,
        }
    }
    if portable {
        return Some(bytes);
    }
    #[cfg(lumen_jit)]
    templates(ops, &chunk.consts, |instruction| {
        bytes.extend(instruction);
        true
    })?;
    Some(bytes)
}

pub(crate) fn load(f: &Function, mut image: &[u8], tier: Tier) -> Result<Rc<Chunk>, String> {
    fn take<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N], String> {
        let (head, tail) = bytes
            .split_first_chunk()
            .ok_or("truncated AOT instruction")?;
        *bytes = tail;
        Ok(*head)
    }
    let [count] = take(&mut image)?;
    if !eligible(f) || count as usize > MAX_OPS {
        return Err("invalid AOT function".into());
    }
    let mut c = Compiler {
        n_params: f.params.len(),
        ..Compiler::default()
    };
    for p in &f.params {
        let Pattern::Ident(name) = &p.pattern else {
            unreachable!()
        };
        c.fresh_slot(name);
    }
    let mut depth = 0;
    for _ in 0..count {
        let [tag] = take(&mut image)?;
        let op = match tag {
            0 => {
                let [slot] = take(&mut image)?;
                if slot as usize >= c.n_params {
                    return Err("invalid AOT slot".into());
                }
                depth += 1;
                Op::LoadLocal(slot.into())
            }
            1 => {
                depth += 1;
                Op::Const(c.const_idx(Value::Num(f64::from_le_bytes(take(&mut image)?))))
            }
            2..=5 if depth >= 2 => {
                depth -= 1;
                [Op::Add, Op::Sub, Op::Mul, Op::Div][tag as usize - 2]
            }
            _ => return Err("invalid AOT opcode or stack".into()),
        };
        c.ops.push(op);
    }
    if depth != 1 {
        return Err("invalid AOT result".into());
    }
    #[cfg(lumen_jit)]
    let native = if image.is_empty() {
        None
    } else {
        // Never install arbitrary bytes, even from an executable trailer.
        // Match every instruction and immediate against the checked VM ops.
        let mut rest = image;
        let valid = templates(&c.ops, &c.consts, |insn| {
            let Some(next) = rest.strip_prefix(insn) else {
                return false;
            };
            rest = next;
            true
        });
        if valid.is_none() || !rest.is_empty() {
            return Err("invalid AOT machine code".into());
        }
        (tier == Tier::Jit)
            .then(|| Native::install(image, c.n_params))
            .flatten()
    };
    #[cfg(not(lumen_jit))]
    let _ = tier;
    c.ops.extend([Op::Return, Op::ReturnUndef]);
    let chunk = finish_chunk(c, 0, f);
    #[cfg(lumen_jit)]
    let chunk = Chunk {
        aot_native: native,
        ..chunk
    };
    Ok(Rc::new(chunk))
}

// The expression stack lives entirely in volatile FP registers. No calls,
// spills, branches, heap pointers or process-specific relocations.
#[cfg(lumen_jit)]
fn templates(ops: &[Op], constants: &[Value], mut emit: impl FnMut(&[u8]) -> bool) -> Option<()> {
    let mut depth = 0u8;
    for &op in ops {
        let dst = depth;
        let ok = match op {
            Op::LoadLocal(slot) if depth < 8 => {
                depth += 1;
                #[cfg(lumen_x64)]
                {
                    emit(&[0xf2, 0x0f, 0x10, 0x47 | dst << 3, slot as u8 * 8])
                } // movsd xmm, [rdi+disp8]
                #[cfg(lumen_arm64)]
                {
                    emit(&(0xfd400000u32 | (slot as u32) << 10 | dst as u32).to_le_bytes())
                }
            }
            Op::Const(k) if depth < 8 => {
                let Value::Num(n) = constants[k as usize] else {
                    return None;
                };
                depth += 1;
                #[cfg(lumen_x64)]
                {
                    emit(&[0x48, 0xb8])
                        && emit(&n.to_le_bytes())
                        && emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0 | dst << 3])
                }
                #[cfg(lumen_arm64)]
                {
                    for shift in 0..4 {
                        let base = if shift == 0 {
                            0xd2800009u32
                        } else {
                            0xf2800009
                        };
                        let imm = (n.to_bits() >> (16 * shift)) as u32 & 0xffff;
                        if !emit(&(base | shift << 21 | imm << 5).to_le_bytes()) {
                            return None;
                        }
                    }
                    emit(&(0x9e670120u32 | dst as u32).to_le_bytes())
                }
            }
            Op::Add | Op::Sub | Op::Mul | Op::Div if depth >= 2 => {
                depth -= 1;
                #[cfg(lumen_x64)]
                {
                    let opcode = match op {
                        Op::Add => 0x58,
                        Op::Sub => 0x5c,
                        Op::Mul => 0x59,
                        _ => 0x5e,
                    };
                    emit(&[0xf2, 0x0f, opcode, 0xc0 | (depth - 1) << 3 | depth])
                }
                #[cfg(lumen_arm64)]
                {
                    let opcode = match op {
                        Op::Add => 0x1e602800u32,
                        Op::Sub => 0x1e603800,
                        Op::Mul => 0x1e600800,
                        _ => 0x1e601800,
                    };
                    let d = depth as u32;
                    emit(&(opcode | d << 16 | (d - 1) << 5 | (d - 1)).to_le_bytes())
                }
            }
            _ => return None,
        };
        if !ok {
            return None;
        }
    }
    #[cfg(lumen_x64)]
    let ret = [0xc3];
    #[cfg(lumen_arm64)]
    let ret = 0xd65f03c0u32.to_le_bytes();
    (depth == 1 && emit(&ret)).then_some(())
}

#[cfg(lumen_jit)]
pub(crate) struct Native {
    ptr: *mut u8,
    len: usize,
    argc: usize,
}

#[cfg(lumen_jit)]
impl Native {
    fn install(bytes: &[u8], argc: usize) -> Option<Self> {
        // SAFETY: alloc_exec copies the live slice before publishing RX memory.
        let ptr = unsafe { crate::jit::sys::alloc_exec(bytes.as_ptr(), bytes.len()) };
        (!ptr.is_null()).then_some(Self {
            ptr,
            len: bytes.len(),
            argc,
        })
    }

    pub(crate) fn run(&self, args: &[Value]) -> Option<Value> {
        let mut input = [0.0; MAX_ARGS];
        for (slot, arg) in input.iter_mut().zip(args.get(..self.argc)?) {
            let Value::Num(n) = arg else { return None };
            *slot = *n;
        }
        #[cfg(lumen_x64)]
        type Entry = unsafe extern "sysv64" fn(*const f64) -> f64;
        #[cfg(lumen_arm64)]
        type Entry = unsafe extern "C" fn(*const f64) -> f64;
        // SAFETY: validated templates only read bounded input slots through
        // rdi/x0 and return in xmm0/d0. The mapping lives through this call.
        let n = unsafe { std::mem::transmute::<*mut u8, Entry>(self.ptr)(input.as_ptr()) };
        Some(Value::Num(n))
    }
}

#[cfg(lumen_jit)]
impl Drop for Native {
    fn drop(&mut self) {
        // SAFETY: this object uniquely owns the mapping returned by alloc_exec.
        unsafe { crate::jit::sys::free_exec(self.ptr, self.len) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validated_leaf_and_fallback() {
        let body = crate::parser::parse_script("function calc(a,b){ return (a+3)*b/2-1; }", false)
            .unwrap_or_else(|e| panic!("{}", e.message));
        let Stmt::FuncDecl(f) = &body[0] else {
            panic!()
        };
        let image = compile(f, false).expect("arithmetic compiled ahead of time");
        let vm = load(f, &image, Tier::Bytecode).unwrap();
        assert!(matches!(vm.ops.last(), Some(Op::ReturnUndef)));
        #[cfg(lumen_jit)]
        {
            assert!(vm.aot_native.is_none());
            let chunk = load(f, &image, Tier::Jit).unwrap();
            let native = chunk.aot_native.as_ref().unwrap();
            assert!(matches!(
                native.run(&[Value::Num(4.0), Value::Num(6.0)]),
                Some(Value::Num(20.0))
            ));
            assert!(native.run(&[Value::Undefined, Value::Num(6.0)]).is_none());
            assert!(native.run(&[]).is_none());
            let mut bad = image.clone();
            *bad.last_mut().unwrap() ^= 1;
            assert!(load(f, &bad, Tier::Jit).is_err());
        }
        let portable = compile(f, true).unwrap();
        assert!(load(f, &portable, Tier::Bytecode).is_ok());
        for n in 0..image.len() {
            if n == portable.len() {
                continue;
            }
            assert!(load(f, &image[..n], Tier::Jit).is_err());
        }
    }
}
