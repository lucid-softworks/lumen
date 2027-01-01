//! Partially evaluate short-circuit numeric predicates for byte-sized inputs.
//! An entry is usable only if that input reaches a boolean return without
//! touching any other binding or executing an observable operation.
use super::{Asm, Op, Source};

const RETRY: u8 = 2;

fn evaluate(
    chunk: &Source<'_>,
    start: usize,
    slot: u16,
    input: f64,
    exit: Option<usize>,
) -> Option<bool> {
    let ops = chunk.jit_ops();
    let mut pc = start;
    let mut result = None;
    // Inline bodies share one forward exit. Only follow forward edges
    // inside that interval, so a table entry can never elide a loop poll.
    while pc < exit.unwrap_or(ops.len()) {
        match ops.get(pc..)? {
            [Op::LoadLocal(s), Op::Const(k), op, ..] if *s == slot && result.is_none() => {
                let rhs = f64::from_bits(chunk.jit_const_num(*k)?);
                result = Some(match op {
                    Op::Lt => input < rhs,
                    Op::Le => input <= rhs,
                    Op::Gt => input > rhs,
                    Op::Ge => input >= rhs,
                    Op::EqEq | Op::StrictEq => input == rhs,
                    Op::NotEq | Op::StrictNotEq => input != rhs,
                    _ => return None,
                });
                pc += 3;
            }
            [branch @ (Op::JumpIfTruePeek(target) | Op::JumpIfFalsePeek(target)), Op::Pop, ..]
                if *target as usize > pc =>
            {
                if result? == matches!(branch, Op::JumpIfTruePeek(_)) {
                    pc = *target as usize;
                } else {
                    result = None;
                    pc += 2;
                }
            }
            [Op::JumpIfFalse(target), ..] if *target as usize > pc => {
                if !result.take()? {
                    pc = *target as usize;
                } else {
                    pc += 1;
                }
            }
            [Op::Const(k), ..] if result.is_none() => {
                result = Some(match chunk.constant(*k)?.0 {
                    3 => false,
                    259 => true,
                    _ => return None,
                });
                pc += 1;
            }
            [Op::Return, ..] if exit.is_none() => return result,
            [Op::Jump(target), ..] if Some(*target as usize) == exit => return result,
            _ => return None,
        }
    }
    None
}

pub(super) fn table(chunk: &Source<'_>) -> Option<[u8; 256]> {
    let ops = chunk.jit_ops();
    if ops.len() > 96
        || !matches!(
            ops,
            [
                Op::LoadLocal(0),
                Op::Const(_),
                _,
                Op::JumpIfTruePeek(_) | Op::JumpIfFalsePeek(_) | Op::JumpIfFalse(_),
                ..
            ]
        )
    {
        return None;
    }
    let values =
        std::array::from_fn(|i| evaluate(chunk, 0, 0, i as f64, None).map_or(RETRY, u8::from));
    values.iter().any(|&v| v != RETRY).then_some(values)
}

// The shared numeric entry checked every argument tag. Keep ecx (method
// bit) intact. No object arguments need r9, so it holds the boolean until
// the shared poll and ownership checks have succeeded.
pub(super) fn lookup(a: &mut Asm, arg: i32, table: usize, miss: usize) {
    a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x85, arg + 8); // xmm0 = argument
    byte_lookup(a, table, miss);
}

fn byte_lookup(a: &mut Asm, table: usize, miss: usize) {
    a.bytes(&[0xf2, 0x0f, 0x2c, 0xc0]); // cvttsd2si eax,xmm0
    a.bytes(&[0x3d, 255, 0, 0, 0]);
    a.jcc(0x87, miss); // also rejects NaN, overflow and negative integers
    a.bytes(&[0x66, 0x0f, 0x57, 0xc9]); // break cvtsi2sd dependency on prior xmm1
    a.bytes(&[0xf2, 0x0f, 0x2a, 0xc8, 0x66, 0x0f, 0x2e, 0xc8]);
    a.jcc(0x85, miss); // non-integral; -0 equals +0
    a.bytes(&[0x48, 0x8d, 0x15]); // lea rdx,[rip+table]
    a.rel32(table);
    a.bytes(&[0x44, 0x0f, 0xb6, 0x0c, 0x02]); // movzx r9d,byte [rdx+rax]
    a.bytes(&[0x41, 0x80, 0xf9, RETRY]);
    a.jcc(0x84, miss);
}

// Inlining turns returns into jumps past the fallback call. Recognize a
// chain with several tests on the same slot and compile the pure paths
// to one lookup.
fn inline_table(source: &Source<'_>, pc: usize) -> Option<(u16, usize, [u8; 256])> {
    use Op::*;
    let ops = source.jit_ops();
    let [LoadLocal(slot), Const(_), _, JumpIfFalse(next), ..] = ops.get(pc..)? else {
        return None;
    };
    let n = *next as usize;
    if !(pc + 6..=pc + 8).contains(&n) {
        return None;
    }
    let Jump(exit) = *ops.get(n - 1)? else {
        return None;
    };
    let end = exit as usize;
    if !(pc + 16..=pc + 96).contains(&end)
        || end >= ops.len()
        || !matches!(ops.get(n..),Some([LoadLocal(s),Const(_),_,JumpIfFalse(_),..]) if s==slot)
        || !matches!(ops[end - 1], CallWithThis(..) | Call(..))
    {
        return None;
    }
    let values: [u8; 256] = std::array::from_fn(|i| {
        evaluate(source, pc, *slot, i as f64, Some(end)).map_or(RETRY, u8::from)
    });
    if !values.contains(&0) || !values.contains(&1) {
        return None;
    }
    Some((*slot, end, values))
}

// A name call may be reduced directly to a test on the caller's slot.
// Only drop the stores to private inline parameters when the body cannot
// observe them from JS. Each RETRY still executes the entire original call.
pub(in crate::jit::x64) fn named(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &crate::value::JitLayout,
    pcs: &[usize],
    pc: usize,
    probe: usize,
) -> Option<usize> {
    use Op::*;
    let ops = source.jit_ops();
    let [LoadNameForCall(..), LoadLocal(input), tail @ ..] = ops.get(pc..)? else {
        return None;
    };
    let (extra, at) = match tail {
        [InlineGuard(..), ..] => (None, pc + 2),
        [LoadLocal(s), InlineGuard(..), ..] if !source.site(pc + 2).forward_args => {
            (Some(*s), pc + 3)
        }
        [Const(k), InlineGuard(..), ..] if source.constant(*k).is_some() => (None, pc + 3),
        _ => return None,
    };
    let argc = at - pc - 1;
    let guard = source.site(at).guard?;
    if !layout.valid
        || guard.check_this
        || usize::from(guard.argc) != argc
        || source.site(pc + 1).forward_args
    {
        return None;
    }
    let InlineGuard(_, retry) = ops[at] else {
        return None;
    };
    let (start, limit) = guard.frame_slots;
    let stores = ops.get(at + 1..=at + argc)?;
    if !stores
        .iter()
        .all(|op| matches!(op,StoreLocal(s) if (start..limit).contains(&usize::from(*s))))
        || !matches!(ops.get(at + argc..), Some([StoreLocal(_), Pop, Pop, ..]))
    {
        return None;
    }
    let (slot, end, values) = inline_table(source, at + argc + 3)?;
    if !matches!(ops[at + argc], StoreLocal(s) if s == slot)
        || end != retry as usize + 1
        || !matches!(ops[end - 1], CallWithThis(n, _) if n == guard.argc)
    {
        return None;
    }
    let cache = source.site(pc).cache;
    if cache == 0 {
        return None;
    }
    let miss = a.label();
    // BorrowObject checks the live binding or global descriptor. Compare
    // the RcBox base to the weakly pinned target before skipping the guard.
    a.bytes(&[0x49, 0xb8]);
    a.bytes(&cache.to_le_bytes());
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&probe.to_le_bytes());
    a.bytes(&[0xff, 0xd0, 0x48, 0xba]);
    a.bytes(
        &guard
            .expected
            .wrapping_sub(layout.gc_data_off)
            .to_le_bytes(),
    );
    a.bytes(&[0x48, 0x39, 0xd0]);
    a.jcc(0x85, miss);
    if guard.env != 0 {
        a.bytes(&[0x48, 0xb8]);
        a.bytes(&guard.env.to_le_bytes());
        a.bytes(&[0x49, 0x39, 0x84, 0x24]);
        a.bytes(&(std::mem::offset_of!(crate::jit::JitCtx, env_raw) as i32).to_le_bytes());
        a.jcc(0x85, miss);
    }
    if let Some(s) = extra {
        // The second argument is unused on a hit, but its load can throw.
        a.load_byte_r15(16 * i32::from(s));
        a.bytes(&[0x3c, 1]);
        a.jcc(0x84, miss);
    }
    emit_inline(a, source, pcs, (*input, end, values), miss);
    Some(end)
}

pub(in crate::jit::x64) fn inline(
    a: &mut Asm,
    source: &Source<'_>,
    pcs: &[usize],
    pc: usize,
) -> Option<usize> {
    let plan = inline_table(source, pc)?;
    let miss = a.label();
    emit_inline(a, source, pcs, plan, miss);
    Some(plan.1)
}

fn emit_inline(
    a: &mut Asm,
    source: &Source<'_>,
    pcs: &[usize],
    (slot, end, values): (u16, usize, [u8; 256]),
    miss: usize,
) {
    let data = a.label();
    let off = i32::from(slot) * 16;
    a.mem(&[0x41, 0x80], 0xbf, off);
    a.bytes(&[4]);
    a.jcc(0x85, miss);
    a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x87, off + 8); // xmm0 = slots[slot].number
    byte_lookup(a, data, miss);
    if let Op::JumpIfFalse(target) = source.jit_ops()[end] {
        a.bytes(&[0x45, 0x84, 0xc9]);
        a.jcc(0x84, pcs[target as usize]);
        a.jmp(pcs[end + 1]);
    } else {
        // Materialize the boolean on the operand stack at the inline exit.
        a.bytes(&[0x41, 0xc6, 0x45, 0, 3, 0x45, 0x88, 0x4d, 1]);
        a.add_sp(16);
        a.jmp(pcs[end]);
    }
    a.bind(data);
    a.bytes(&values);
    a.bind(miss);
}

#[test]
fn named_predicate_rechecks_identity_arguments_and_slow_exits() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(8);
    let result = engine
        .eval(
            r#"
        var slow = 0, changed = 0;
        function accepts(n, fallback) {
            if (n < 10) return n === 0;
            if (n < 20) return false;
            if (n < 40) return true;
            if (n < 128) return n === 71;
            return mark(fallback);
        }
        function mark(fallback) { slow++;
            return fallback;
        }
        function test(n, flag) {
            var count = 0;
            for (var i = 0; i < 1; i++) {
                if (accepts(n, flag)) count++;
            }
            return count;
        }
        function tdz(n, skip) {
            if (skip) return accepts(n, flag);
            let flag = true;
            return accepts(n, flag);
        }
        for (let i=0; i<5000; i++) {
            test(i & 127, false);
            tdz(i & 127, false);
        }
        var result = [test(-0, false), test(0.5, true), test(20.5, false),
                      test(255, true), test(256, false), test(NaN, true), slow];
        var reads = 0;
        result.push(test({valueOf(){reads++;return 71;}},false), reads);
        try { tdz(0,true); } catch (e) { result.push(e.name); }
        var old = accepts;
        accepts = function(n, f) { changed++; return f; };
        result.push(test(0,false), test(127,true), changed);
        accepts = old;
        result.push(test(0,false), test(127,true));
        result.join(",")
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result, Completion::Value(ref v)
        if v == "1,0,1,1,0,1,3,0,4,ReferenceError,0,1,2,1,0"));
}
