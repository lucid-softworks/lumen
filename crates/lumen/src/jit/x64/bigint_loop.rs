//! Collapse counted loops over nonnegative BigInts by composing affine maps.
//! Evaluate invariant operands once at entry. On any miss the original header
//! sees untouched slots, and backedges bypass the probe.
use super::{Asm, Op, Source, UpdKind};
use crate::{bigint::JsBigInt, jit::JitCtx, value::Value};

pub(super) fn emit(a: &mut Asm, source: &Source<'_>, head: usize, jump: usize) -> bool {
    let ops = source.jit_ops();
    let [Op::LoadLocal(i), Op::Const(_) | Op::LoadLocal(_), Op::Lt | Op::Le, Op::JumpIfFalse(exit), expr @ .., Op::StoreLocal(acc), Op::UpdateLocal(j, UpdKind::IncDiscard)] =
        &ops[head..jump]
    else {
        return false;
    };
    if i != j
        || i == acc
        || *exit as usize != jump + 1
        || !expr
            .iter()
            .any(|op| matches!(op, Op::Const(k) if source.constant(*k).is_none()))
        || !expr.iter().all(|op| {
            matches!(
                op,
                Op::LoadLocal(_) | Op::Const(_) | Op::Add | Op::Mul | Op::Mod
            )
        })
    {
        return false;
    }
    a.bytes(&[0x4c, 0x89, 0xe7, 0xbe]); // rdi = context, esi = header
    a.bytes(&(head as u32).to_le_bytes());
    a.bytes(&[0xba]); // edx = backedge
    a.bytes(&(jump as u32).to_le_bytes());
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(run as *const () as usize).to_le_bytes());
    a.bytes(&[0xff, 0xd0]);
    true
}

#[derive(Clone, Copy, Default)]
struct Affine {
    scale: u64,
    offset: u64,
}

impl Affine {
    // Apply powers of the map directly to the input. Products of two u64s
    // plus one u64 always fit u128. Without a modulus, decline wider results.
    fn repeat(mut self, mut n: u32, mut x: u64, modulus: Option<u64>) -> Option<u64> {
        let reduce = |a: u64, b: u64, c: u64| {
            let v = a as u128 * b as u128 + c as u128;
            match modulus {
                Some(d) => Some((v % d as u128) as u64),
                None => u64::try_from(v).ok(),
            }
        };
        while n != 0 {
            if n & 1 != 0 {
                x = reduce(self.scale, x, self.offset)?;
            }
            n >>= 1;
            if n != 0 {
                self.offset = reduce(self.scale, self.offset, self.offset)?;
                self.scale = reduce(self.scale, self.scale, 0)?;
            }
        }
        Some(x)
    }
}

fn limb(v: &Value) -> Option<u64> {
    let Value::BigInt(n) = v else { return None };
    u64::try_from(n.to_i128()?).ok()
}

fn index(v: &Value) -> Option<u32> {
    let Value::Num(n) = *v else { return None };
    let i = n as u32;
    (i as f64 == n).then_some(i)
}

unsafe extern "C" fn run(ctx: &JitCtx, head: u32, jump: u32) {
    if ctx.slots_packed || ctx.opstat_enabled {
        return;
    }
    let chunk = &*ctx.chunk;
    let ops = &chunk.jit_ops()[head as usize..jump as usize];
    let [Op::LoadLocal(i), bound, cmp, _, expr @ .., Op::StoreLocal(acc), _] = ops else {
        return;
    };
    let slot = |s: u16| &*ctx.slots.add(s as usize);
    let operand = |op: &Op| match *op {
        Op::Const(k) => Some(chunk.graph_const(k)),
        Op::LoadLocal(s) if s != *i && s != *acc => Some(slot(s)),
        _ => None,
    };
    let Some(start) = index(slot(*i)) else { return };
    let Some(end) = operand(bound)
        .and_then(index)
        .and_then(|b| b.checked_add(matches!(cmp, Op::Le) as u32))
    else {
        return;
    };
    if start >= end {
        return;
    }
    let Some(input) = limb(slot(*acc)) else {
        return;
    };
    let Some(result) = evaluate(expr, *acc, |op| limb(operand(op)?), end - start, input) else {
        return;
    };
    #[cfg(test)]
    HITS.set(HITS.get() + 1);
    // No coercions, calls or observable writes between these two slot updates.
    *ctx.slots.add(*acc as usize) = Value::BigInt(JsBigInt::from_u64(result));
    *ctx.slots.add(*i as usize) = Value::Num(end as f64);
}

fn evaluate(
    expr: &[Op],
    acc: u16,
    operand: impl Fn(&Op) -> Option<u64>,
    count: u32,
    input: u64,
) -> Option<u64> {
    // For nonnegative operands JS remainder agrees with modular reduction.
    // Only a final, invariant, nonzero divisor can be carried across iterations.
    let (expr, modulus) = match expr {
        [body @ .., divisor, Op::Mod] => (body, Some(operand(divisor).filter(|d| *d != 0)?)),
        _ => (expr, None),
    };
    let mut stack = [Affine::default(); 8];
    let mut depth: usize = 0;
    for op in expr {
        let value = match *op {
            Op::LoadLocal(s) if s == acc => Affine {
                scale: 1,
                offset: 0,
            },
            Op::Add | Op::Mul => {
                depth = depth.checked_sub(2)?;
                let (a, b) = (stack[depth], stack[depth + 1]);
                if matches!(op, Op::Add) {
                    Affine {
                        scale: a.scale.checked_add(b.scale)?,
                        offset: a.offset.checked_add(b.offset)?,
                    }
                } else {
                    let (a, b) = if a.scale == 0 { (b, a) } else { (a, b) };
                    if b.scale != 0 {
                        return None;
                    }
                    Affine {
                        scale: a.scale.checked_mul(b.offset)?,
                        offset: a.offset.checked_mul(b.offset)?,
                    }
                }
            }
            _ => Affine {
                scale: 0,
                offset: operand(op)?,
            },
        };
        *stack.get_mut(depth)? = value;
        depth += 1;
    }
    if depth != 1 {
        return None;
    }
    stack[0].repeat(count, input, modulus)
}

#[cfg(test)]
thread_local! { static HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[test]
fn counted_bigint_updates_and_guard_misses() {
    use crate::{bytecode::Tier, Completion, Engine};
    let source = r#"
        function step(x, factor, divisor, start, limit) {
            let i = start;
            for (; i <= limit; i++) x = (3n + factor * (x + x)) % divisor;
            return x + ':' + i;
        }
        function grow(x, n) {
            for(let i=0; i<n; i++) x = (x + 4n) * 2n;
            return x;
        }
        function square(x) {
            for(let i=0; i<3; i++) x = x * x + 1n;
            return x;
        }
        let out = [];
        for (let n of [0,1,2,5,18,103]) {
            out.push(step(17n, 9n, 101n, 1, n), grow(2n,n));
        }
        out.push(step(18446744073709551615n, 5n, 18446744073709551557n, 0, 15));
        out.push(step(-5n, 7n, 11n, 0, 8), step(1n<<95n, 2n, 9n, 0, 5));
        out.push(step(3n, 9n, -11n, 1.5, 4), square(2n));
        let effects = 0;
        let factor = {valueOf() { effects++; return 4n; }};
        out.push(step(5n, factor, 7n, 0, 3), effects);
        try { step(1n, 3n, 0n, 1, 3); } catch(e) { out.push(e.name); }
        try { step(1n, 3, 9n, 1, 3); } catch(e) { out.push(e.name); }
        out.join('|')
    "#;
    let mut expected = None;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        HITS.set(0);
        let Completion::Value(value) = engine.eval(source, false).unwrap() else {
            panic!("unexpected throw in {tier:?}");
        };
        assert_eq!(&value, expected.get_or_insert(value.clone()), "{tier:?}");
        if matches!(tier, Tier::Jit) {
            assert!(HITS.get() > 0);
        }
    }
}
