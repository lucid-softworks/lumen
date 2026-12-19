//! Forward-only numeric control flow. All live edges carry only numbers,
//! assigned to xmm0..5 by stack depth. No slot writes or observable effects
//! are allowed, so a failed conversion can enter the normal callee at pc 0.
use super::{Asm, Op};
use crate::bytecode::Chunk;

pub(in super::super) fn depths(chunk: &Chunk, argc: usize) -> Option<Vec<Option<u8>>> {
    let ops = chunk.jit_ops();
    // Keep functions with local writes on flow::analyze, including
    // parameter defaults that a number-only path could otherwise skip.
    if ops.len() > 64
        || !ops.iter().any(|op| matches!(op, Op::JumpIfFalse(_)))
        || ops.iter().any(|op| matches!(op, Op::StoreLocal(_)))
    {
        return None;
    }
    let mut depths = vec![None; ops.len()];
    depths[0] = Some(0);
    for (pc, &op) in ops.iter().enumerate() {
        let Some(depth) = depths[pc] else { continue };
        let mut edge = |to: usize, n: u8| {
            let entry = depths.get_mut(to)?;
            if to <= pc || n > 6 || entry.is_some_and(|old| old != n) {
                return None;
            }
            *entry = Some(n);
            Some(())
        };
        match op {
            Op::LoadLocal(slot) if (slot as usize) < argc => edge(pc + 1, depth + 1)?,
            Op::Const(k) if chunk.jit_const_num(k).is_some() => edge(pc + 1, depth + 1)?,
            Op::Neg if depth != 0 => edge(pc + 1, depth)?,
            Op::Undef if depth != 0 => edge(undefined_successor(ops, pc)?, depth - 1)?,
            Op::Add
            | Op::Sub
            | Op::Mul
            | Op::Div
            | Op::BitAnd
            | Op::BitOr
            | Op::BitXor
            | Op::Shl
            | Op::Shr
            | Op::UShr
                if depth >= 2 =>
            {
                edge(pc + 1, depth - 1)?
            }
            Op::Lt
            | Op::Le
            | Op::Gt
            | Op::Ge
            | Op::EqEq
            | Op::StrictEq
            | Op::NotEq
            | Op::StrictNotEq
                if depth >= 2 =>
            {
                let Op::JumpIfFalse(target) = *ops.get(pc + 1)? else {
                    return None;
                };
                edge(pc + 2, depth - 2)?;
                edge(target as usize, depth - 2)?;
            }
            Op::Jump(target) => edge(target as usize, depth)?,
            Op::Return if depth == 1 => {}
            // Includes any other edge entering a fused JumpIfFalse.
            _ => return None,
        }
    }
    Some(depths)
}

// All live stack entries are numbers. Even NaN is distinct from
// undefined, so exactly one edge of this three-op sequence is reachable.
pub(in super::super) fn undefined_successor(ops: &[Op], pc: usize) -> Option<usize> {
    match ops.get(pc + 1..)? {
        [Op::StrictEq | Op::EqEq, Op::JumpIfFalse(to), ..] => Some(*to as usize),
        [Op::StrictNotEq | Op::NotEq, Op::JumpIfFalse(_), ..] => Some(pc + 3),
        _ => None,
    }
}

// Only rax is scratch here. The register form may have a live caller
// value in xmm7 and a six-deep expression can occupy every other scratch.
pub(in super::super) fn negate(a: &mut Asm, reg: u8) {
    a.bytes(&[0x66, 0x48, 0x0f, 0x7e, 0xc0 | reg << 3]); // movq rax,xmm
    a.bytes(&[0x48, 0x0f, 0xba, 0xf8, 63]); // btc rax,63
    a.bytes(&[0x66, 0x48, 0x0f, 0x6e, 0xc0 | reg << 3]);
}

pub(in super::super) fn branch(a: &mut Asm, op: Op, depth: u8, target: usize) {
    // Orient ordered comparisons as > or >= so unordered always takes
    // the false edge. Equality needs a separate parity check for NaN.
    let (left, right) = if matches!(op, Op::Lt | Op::Le) {
        (depth - 1, depth - 2)
    } else {
        (depth - 2, depth - 1)
    };
    a.bytes(&[0x66, 0x0f, 0x2e, 0xc0 | (left << 3) | right]);
    match op {
        Op::Lt | Op::Gt => a.jcc(0x86, target),
        Op::Le | Op::Ge => a.jcc(0x82, target),
        Op::EqEq | Op::StrictEq => {
            a.jcc(0x8a, target);
            a.jcc(0x85, target);
        }
        Op::NotEq | Op::StrictNotEq => {
            let unordered = a.label();
            a.jcc(0x8a, unordered);
            a.jcc(0x84, target);
            a.bind(unordered);
        }
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    #[test]
    fn branch_results_and_guard_exits_match_interpreter() {
        let source = r#"
            function compare(x,y) { return x === y ? 0 : x === void 0 ? -1 : y === void 0 ? 1 : x < y ? -1 : 1; }
            function negate(x) { if (x !== void 0) return -x; return 5; }
            function distance(x,y) { if (x > y) return x-y; return y-x; }
            function scale(x,y) { return 2 * (x <= y ? x + y : x - y); }
            function pick(a,b) { if (a === b) return a; if (a < b) return b; return a; }
            function diff(a,b) { return a != b ? 1 : 0; }
            function mask(x,y) { if (x >= y) return x >>> y; return y & x; }
            function evaluate(x,y) {
                return [distance(x,y),compare(x,y),Object.is(negate(x),-0),negate(y), scale(x,y), pick(x,y), diff(x,y), mask(x,y),
                        Object.is(pick(x,y),-0)].join(',');
            }
            for (var i=0; i<200; ++i) evaluate(i-75, 100-i);
            var result = [], inputs = [-0, 0, 3, -5, 3.5, NaN, Infinity, 2**50, undefined];
            for (var x of inputs) for (var y of inputs) result.push(evaluate(x,y));
            var calls = 0;
            result.push(evaluate({valueOf(){ ++calls; return 4; }}, 2), calls);
            try { evaluate({valueOf(){ throw 37; }}, 4); } catch (e) { result.push(e); }
            distance = function(x,y) { return "replacement"; };
            result.push(evaluate(3,2));
            result.join('|')
        "#;
        let run = |tier| {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            match engine.eval(source, false).unwrap() {
                Completion::Value(v) => v,
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        };
        let expected = run(Tier::Interp);
        assert!(expected.contains("|37|replacement,"));
        assert_eq!(run(Tier::Jit), expected);
    }
}
