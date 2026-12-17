//! Guard nested Math expressions before evaluating any operand with effects.
use super::{Op, Source};
use crate::builtins::scalar::FLOOR;
use crate::bytecode::INTRINSIC_MATH_RANDOM as RANDOM;
#[cfg(lumen_arm64)]
use crate::bytecode::INTRINSIC_MATH_SQRT as SQRT;
pub(in crate::jit) enum Step {
    Local(i32),
    Number(u64),
    Binary(u8),
    Call { start: usize, at: usize, id: u8 },
}

// Track nested argument boundaries separately from the number stack.
// Reject control flow, captured bindings and any possible user code.
pub(in crate::jit) fn parse(source: &Source<'_>, start: usize) -> Option<(Vec<Step>, usize)> {
    let mut steps = Vec::new();
    let mut open = Vec::new();
    let mut depth = 0usize;
    let mut at = start;
    let ops = source.jit_ops();
    while at - start < 32 {
        match *ops.get(at)? {
            Op::LoadName(..) if matches!(ops.get(at + 1), Some(Op::GetMethod(..))) => {
                #[cfg(lumen_arm64)]
                let id = match ops[at + 1] {
                    Op::GetMethod(k, _) => match source.jit_name(k) {
                        "floor" => FLOOR,
                        "random" => RANDOM,
                        "sqrt" => SQRT,
                        _ => return None,
                    },
                    _ => return None,
                };
                #[cfg(lumen_x64)]
                let id = source.site(at + 1).math?;
                #[cfg(lumen_x64)]
                if id == FLOOR && !std::is_x86_feature_detected!("sse4.1") {
                    return None;
                }
                open.push((at, depth, id));
                at += 1;
            }
            Op::Const(k) => {
                steps.push(Step::Number(source.jit_const_num(k)?));
                depth += 1;
            }
            Op::LoadLocal(n) => {
                steps.push(Step::Local(i32::from(n) * 16));
                depth += 1;
            }
            op @ (Op::Add | Op::Sub | Op::Mul | Op::Div) => {
                if depth < open.last()?.1 + 2 {
                    return None;
                }
                steps.push(Step::Binary(match op {
                    Op::Add => 0x58,
                    Op::Sub => 0x5c,
                    Op::Mul => 0x59,
                    _ => 0x5e,
                }));
                depth -= 1;
            }
            Op::CallWithThis(n, _) => {
                let (start, base, id) = open.pop()?;
                if n != u16::from(id != RANDOM) || depth != base + usize::from(n) {
                    return None;
                }
                #[cfg(lumen_x64)]
                if source.site(at).cache == 0 {
                    return None;
                }
                steps.push(Step::Call { start, at, id });
                depth = base + 1;
                if open.is_empty() {
                    return Some((steps, at + 1));
                }
            }
            _ => return None,
        }
        at += 1;
    }
    None
}

#[cfg(lumen_arm64)]
unsafe extern "C" fn guard(raw: *mut crate::jit::JitCtx, pc: usize, count: u32) -> u32 {
    use crate::value::{Callable, Exotic, Value};
    use std::{mem::ManuallyDrop, rc::Rc};
    let ctx = &*raw;
    let i = &mut *ctx.interp;
    if ctx.slots_packed
        || ctx.env_raw.is_null()
        || ctx.opstat_enabled
        || ctx.callstat_enabled
        || i.multi_realm()
        || i.constructing
    {
        return 0;
    }
    let c = &*ctx.chunk;
    let [Op::LoadName(_, cache), Op::GetMethod(k, _)] = c.jit_ops()[pc..pc + 2] else {
        return 0;
    };
    let env = ManuallyDrop::new(Rc::from_raw(ctx.env_raw.cast()));
    let Some(Value::Obj(receiver)) = c.name_ic_hit(i, &env, cache) else {
        return 0;
    };
    let Ok(b) = receiver.try_borrow() else {
        return 0;
    };
    if !b.ic_plain.get()
        || !matches!(b.exotic, Exotic::None)
        || !i.ordinary_get_ptr(Rc::as_ptr(&receiver) as usize)
    {
        return 0;
    }
    let key = c.jit_name(k);
    let Some(prop) = b.props.get(key) else {
        return 0;
    };
    if prop.accessor() {
        return 0;
    }
    let Value::Obj(f) = prop.value() else {
        return 0;
    };
    let Ok(function) = f.try_borrow() else {
        return 0;
    };
    let Callable::Native(native) = function.call else {
        return 0;
    };
    let expected: crate::value::NativeFn = match key {
        "sqrt" => crate::builtins::nf_math_sqrt,
        "random" => crate::builtins::nf_math_random,
        "floor" => crate::builtins::nf_math_floor,
        _ => return 0,
    };
    // Only the final guard charges the calls. Any earlier miss has no effects.
    u32::from(std::ptr::fn_addr_eq(native, expected) && (count == 0 || i.try_batch_calls(count)))
}

#[cfg(lumen_arm64)]
pub(in crate::jit) fn emit(
    a: &mut super::Asm,
    source: &Source<'_>,
    pc: usize,
    pcs: &[usize],
) -> Option<usize> {
    let (steps, end) = parse(source, pc)?;
    let exit = *pcs.get(end)?;
    if steps
        .iter()
        .any(|step| matches!(step,Step::Local(off) if *off>=4096))
    {
        return None;
    }
    let miss = a.new_label();
    let mut calls = 0;
    for step in &steps {
        match *step {
            Step::Local(off) => {
                a.ldrb_imm(9, 22, off as u32);
                a.cmp_imm_w(9, 4);
                a.b_cond(crate::jit::C_NE, miss);
            }
            Step::Call { start, at, .. } => {
                calls += 1;
                a.mov(0, 19);
                a.mov_imm64(1, start as u64);
                a.movz(2, if at + 1 == end { calls } else { 0 }, 0);
                a.mov_imm64(16, guard as *const () as u64);
                a.blr(16);
                a.cbz(0, false, miss);
            }
            _ => {}
        }
    }
    // The bytecode's unused operand slots hold lower values across PRNG calls.
    let mut sp = 0;
    for step in steps {
        if matches!(
            step,
            Step::Number(_) | Step::Local(_) | Step::Call { id: RANDOM, .. }
        ) {
            if sp > 0 {
                a.str_d_imm(0, 20, sp - 8);
            }
            sp += 8;
        }
        match step {
            Step::Number(bits) => {
                a.mov_imm64(9, bits);
                a.fmov_d_x(0, 9);
            }
            Step::Local(off) => a.ldr_d_imm(0, 22, off as u32 + 8),
            Step::Binary(op) => {
                sp -= 8;
                a.ldr_d_imm(1, 20, sp - 8);
                a.f_arith(super::arrays::arithmetic(op), 0, 1, 0);
            }
            Step::Call { id: RANDOM, .. } => {
                a.mov_imm64(16, crate::builtins::next_random as *const () as u64);
                a.blr(16);
            }
            Step::Call { id: FLOOR, .. } => a.buf.push(0x1e654000), // frintm d0,d0
            Step::Call { id: SQRT, .. } => a.fsqrt(0, 0),
            _ => unreachable!(),
        }
    }
    debug_assert_eq!(sp, 8);
    a.movz(9, 4, 0);
    a.str_imm(9, 20, 0);
    a.str_d_imm(0, 20, 8);
    a.add_imm(20, 20, 16);
    a.b(exit);
    a.bind(miss);
    Some(end)
}

#[test]
fn nested_math_rechecks_identity_and_preserves_effect_order() {
    let mut engine = crate::Engine::new();
    engine.set_tier(crate::bytecode::Tier::Jit);
    engine.set_tier_threshold(0);
    let result = engine
        .eval(
            r#"
        function calc(x){return Math.floor(2 + Math.sqrt(x) * 1.5)}
        for(let j=0;j<20;j++)if(calc(8)!==6)throw 'arithmetic';
        let calls=0;
        Math.sqrt=function(x){calls++;return x+1};
        if(calc(3)!==8 || calls!==1)throw 'method';
        Object.defineProperty(Math,'floor',{get(){calls++;return x=>x+2}});
        if(calc(3)!==10 || calls!==3)throw 'getter';
        'passed'
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result,crate::Completion::Value(v) if v=="passed"));
}
