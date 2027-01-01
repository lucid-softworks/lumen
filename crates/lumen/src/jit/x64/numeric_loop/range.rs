//! Eliminate bounds checks on unit-stride induction variables. The enclosing
//! plan has guarded all descriptors and scalar inputs and excluded calls.
//! Only lower expressions whose sole consumer wants the low integer bits.
//! Keep loads in program order even if the descriptors overlap.
use super::super::{Asm, Op, Plan, Source, UpdKind};
use super::Receiver;
use crate::value::TaKind;

#[cfg(not(windows))]
#[path = "packed.rs"]
mod packed;

enum Value {
    Index,
    Constant(i32),
    Register,
}

enum Instruction {
    Index(u8),
    Immediate(u8, i32),
    Binary(u8, u8),
    Read(u8, u8, TaKind),
    Write(u8, TaKind),
}

fn lower(
    source: &Source<'_>,
    plan: &Plan,
    start: usize,
    end: usize,
    index: u16,
    kinds: &[TaKind],
) -> Option<Vec<Instruction>> {
    use Instruction::*;
    let mut stack = Vec::new();
    let mut code = Vec::new();
    let materialize = |code: &mut Vec<_>, v, reg| match v {
        Value::Index => code.push(Index(reg)),
        Value::Constant(n) => code.push(Immediate(reg, n)),
        Value::Register => {}
    };
    // Peak depth <= 4. r8d..r11d are the expression stack. At most 64
    // summands of magnitude <= 2^32 are exact as Numbers. Low-word
    // projection commutes with +, -, &, | and ^, including signed zero.
    for pc in start..end {
        match source.jit_ops()[pc] {
            Op::LoadName(..) => continue,
            Op::LoadLocal(s) if s == index => stack.push(Value::Index),
            Op::Const(k) => {
                let x = f64::from_bits(source.jit_const_num(k)?);
                if x as i32 as f64 != x {
                    return None;
                }
                stack.push(Value::Constant(x as i32));
            }
            op @ (Op::Add | Op::Sub | Op::BitAnd | Op::BitOr | Op::BitXor) => {
                let right = stack.pop()?;
                let left = stack.pop()?;
                let reg = stack.len() as u8;
                materialize(&mut code, left, reg);
                materialize(&mut code, right, reg + 1);
                let opcode = match op {
                    Op::Add => 1,
                    Op::Sub => 0x29,
                    Op::BitAnd => 0x21,
                    Op::BitOr => 9,
                    _ => 0x31,
                };
                code.push(Binary(reg, opcode));
                stack.push(Value::Register);
            }
            op
            @ (Op::GetElem | Op::GetElemLocal(_) | Op::SetElemDrop | Op::SetElemLocalDrop(_)) => {
                let (_, id) = plan.views.accesses.iter().find(|(at, _)| *at == pc)?;
                let kind = kinds[*id];
                let base = 6 + *id as u8;
                if matches!(op, Op::GetElem | Op::GetElemLocal(_)) {
                    if !matches!(stack.pop()?, Value::Index) {
                        return None;
                    }
                    code.push(Read(stack.len() as u8, base, kind));
                    stack.push(Value::Register);
                } else {
                    let v = stack.pop()?;
                    if !matches!(stack.pop()?, Value::Index)
                        || !stack.is_empty()
                        || kind == TaKind::U8Clamped
                    {
                        return None;
                    }
                    materialize(&mut code, v, 1);
                    code.push(Write(base, kind));
                }
            }
            _ => return None,
        }
    }
    (stack.is_empty() && matches!(code.last(), Some(Write(..)))).then_some(code)
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    plan: &Plan,
    head: usize,
    jump: usize,
    miss: usize,
    exit: usize,
    interrupted: usize,
) {
    use TaKind::*;
    let ops = source.jit_ops();
    let Op::UpdateLocal(index, UpdKind::IncDiscard) = ops[jump - 1] else {
        return;
    };
    if !matches!(ops[head],Op::LoadLocal(s) if s==index) {
        return;
    }
    let Some(test) = (head + 2..jump).find(|&pc| matches!(ops[pc], Op::Lt)) else {
        return;
    };
    // Evaluate the invariant right operand once, in ordinary double precision.
    let mut width = 0;
    for pc in head + 1..test {
        match ops[pc] {
            Op::LoadLocal(s) if s != index => width += 1,
            Op::Const(_) | Op::LoadName(..) => width += 1,
            Op::Add | Op::Sub | Op::Mul | Op::Div if width >= 2 => width -= 1,
            _ => return,
        }
    }
    if width != 1 {
        return;
    }
    // A long-running loop may reach the compiler without view feedback.
    // In that case version by a common element width. Signedness is
    // immaterial only if *every* operand and the destination have that
    // width, since all supported operations commute with truncation.
    let observed = plan
        .views
        .receivers
        .iter()
        .map(|receiver| match *receiver {
            Receiver::Name(pc) => source.site(pc).view,
            Receiver::Local(_) => None,
        })
        .collect::<Option<Vec<_>>>();
    let uniform = observed.is_none();
    let variants = match observed {
        Some(kinds)
            if kinds
                .iter()
                .all(|kind| matches!(kind, I8 | U8 | U8Clamped | I16 | U16 | I32 | U32)) =>
        {
            vec![kinds]
        }
        Some(_) => return,
        None => [I8, I16, I32]
            .map(|k| vec![k; plan.views.receivers.len()])
            .to_vec(),
    };
    let mut bodies = Vec::new();
    for kinds in variants {
        let Some(code) = lower(source, plan, test + 2, jump - 1, index, &kinds) else {
            return;
        };
        bodies.push((kinds, code));
    }
    let mut depth = 0u8;
    for pc in head + 1..test {
        match ops[pc] {
            Op::LoadLocal(s) => a.bytes(&[0x0f, 0x28, 0xc0 | depth << 3 | plan.reg(s)]),
            Op::LoadName(..) => {
                let i = plan.inputs.iter().position(|v| v.pc == pc).unwrap();
                a.bytes(&[0x0f, 0x28, 0xc0 | depth << 3 | plan.input(i)]);
            }
            Op::Const(k) => super::super::constant(a, depth, source.jit_const_num(k).unwrap()),
            op => {
                depth -= 1;
                let opcode = match op {
                    Op::Add => 0x58,
                    Op::Sub => 0x5c,
                    Op::Mul => 0x59,
                    _ => 0x5e,
                };
                a.bytes(&[0xf2, 0x0f, opcode, 0xc0 | (depth - 1) << 3 | depth]);
                continue;
            }
        }
        depth += 1;
    }
    // ecx = limit, eax = current index. Reject sentinel conversions,
    // negative and fractional inputs. A nonempty range overwrites -0.
    for (src, dst) in [(0, 1), (plan.reg(index), 0)] {
        a.bytes(&[
            0xf2,
            0x0f,
            0x2c,
            0xc0 | dst << 3 | src,
            0x85,
            0xc0 | dst << 3 | dst,
        ]);
        a.jcc(0x88, miss);
        a.bytes(&[0xf2, 0x0f, 0x2a, 0xe8 | dst, 0x66, 0x0f, 0x2e, 0xe8 | src]);
        a.jcc(0x85, miss);
    }
    a.bytes(&[0x39, 0xc8]);
    a.jcc(0x83, exit);
    for id in 0..plan.views.receivers.len() as u8 {
        a.bytes(&[0x48, 0x39, 0x48 | (6 + id), 16]);
        a.jcc(0x82, miss);
    }
    for (kinds, code) in bodies {
        let other = a.label();
        for (id, kind) in kinds.iter().enumerate() {
            let base = 6 + id as u8;
            a.bytes(&[0x80, 0x78 | base, 24, *kind as u8]);
            if uniform {
                let ok = a.label();
                a.jcc(0x84, ok);
                let unsigned = match kind {
                    I8 => U8,
                    I16 => U16,
                    I32 => U32,
                    _ => unreachable!(),
                };
                a.bytes(&[0x80, 0x78 | base, 24, unsigned as u8]);
                a.jcc(0x85, other);
                a.bind(ok);
            } else {
                a.jcc(0x85, other);
            }
        }
        body(a, code, kinds.len());
        a.bytes(&[0xf2, 0x0f, 0x2a, 0xc0 | plan.reg(index) << 3]);
        a.bytes(&[0x39, 0xc8]);
        a.jcc(0x82, interrupted);
        a.jmp(exit);
        a.bind(other);
    }
    a.jmp(miss);
}

fn body(a: &mut Asm, code: Vec<Instruction>, count: usize) {
    use TaKind::*;
    for id in 0..count as u8 {
        let base = 6 + id;
        a.bytes(&[0x48, 0x8b, 0x40 | base << 3 | base, 8]);
    }
    let done = a.label();
    #[cfg(not(windows))]
    packed::emit(a, &code, count, done);
    let start = a.label();
    a.bind(start);
    for inst in code {
        use Instruction::*;
        match inst {
            Index(r) => a.bytes(&[0x41, 0x89, 0xc0 | r]),
            Immediate(r, n) => {
                a.bytes(&[0x41, 0xb8 | r]);
                a.bytes(&n.to_le_bytes());
            }
            Binary(r, op) => a.bytes(&[0x45, op, 0xc0 | (r + 1) << 3 | r]),
            Read(r, base, k) => {
                match k {
                    I8 => a.bytes(&[0x44, 0x0f, 0xbe]),
                    U8 | U8Clamped => a.bytes(&[0x44, 0x0f, 0xb6]),
                    I16 => a.bytes(&[0x44, 0x0f, 0xbf]),
                    U16 => a.bytes(&[0x44, 0x0f, 0xb7]),
                    _ => a.bytes(&[0x44, 0x8b]),
                }
                let scale = match k {
                    I8 | U8 | U8Clamped => 0,
                    I16 | U16 => 0x40,
                    _ => 0x80,
                };
                a.bytes(&[4 | r << 3, scale | base]);
            }
            Write(base, k) => match k {
                I8 | U8 => a.bytes(&[0x44, 0x88, 0x0c, base]),
                I16 | U16 => a.bytes(&[0x66, 0x44, 0x89, 0x0c, 0x40 | base]),
                _ => a.bytes(&[0x44, 0x89, 0x0c, 0x80 | base]),
            },
        }
    }
    a.bytes(&[0xff, 0xc0, 0x39, 0xc8]);
    a.jcc(0x82, start);
    a.bind(done);
}

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    #[test]
    fn range_checks_before_effects_and_observes_aliases() {
        let source = r#"
            var src=new Int16Array(48), dest=src.subarray(1), size=94;
            function step(i){
                for(;i<size/2;i++)dest[i]=(src[i]^i)+32768;
                return i;
            }
            function offset(i){
                for(;i+1<size;i++)dest[i]=src[i]-1;
                return i;
            }
            var log=[];
            for(var i=0;i<400;++i) {
                src[0]=i;
                step(0);
                offset(0);
            }
            for(var start of [-1,0,0.5,46,48]){
                for(size of [4,94,95,100,NaN]){
                    src[0]=17;
                    log.push(step(start),src[2],src[46],src[47],offset(start));
                }
            }
            src=new Uint32Array([4294967295,2,3,4]);
            size=8;
            dest=new Uint8ClampedArray(4);
            log.push(step(0),dest.join());
            dest=new Proxy({}, {set(t,k,v){log.push(k,v);if(k==="2")throw 17;return true;}});
            try{step(0);}catch(e){log.push(e);}
            log.join('|')
        "#;
        let run = |tier| {
            let mut e = Engine::new();
            e.set_tier(tier);
            e.set_tier_threshold(8);
            match e.eval(source, false).unwrap() {
                Completion::Value(v) => v,
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        };
        let expected = run(Tier::Interp);
        assert!(expected.ends_with("|17"));
        assert_eq!(run(Tier::Jit), expected);
    }
}
