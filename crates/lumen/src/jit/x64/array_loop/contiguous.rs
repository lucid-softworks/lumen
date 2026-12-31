//! Dispatch once per contiguous floating-point stream. A reduction must
//! preserve addition order. For repeated reads, compare the complete input
//! bitwise, including the initial accumulator, before reusing its result.
use super::{Affine, Bound, Inst, JitCtx, Value, View};
use crate::value::TaKind;
use std::cell::RefCell;

pub(super) enum Kernel {
    Sum(u16, RefCell<Snapshot>),
    Scale(f64),
}

#[derive(Default)]
pub(super) struct Snapshot {
    initial: u64,
    result: f64,
    width: usize,
    bytes: Vec<u8>,
    cooldown: u8,
}

impl Kernel {
    pub(super) fn plan(g: &Affine, code: &[Inst]) -> Option<Self> {
        if g.reverse
            || g.scaled()
            || matches!(g.bound, Bound::Countdown)
            || g.increments != [g.counter]
            || g.streams.len() != 1
            || !g.scratch.is_empty()
            || g.memo.is_some()
        {
            return None;
        }
        match *code {
            [Inst::Load(0, a), Inst::Read(1, 0), Inst::Binary(0, 0x58), Inst::Save(0, b)]
                if a == b && a != g.counter =>
            {
                Some(Self::Sum(a, RefCell::default()))
            }
            [Inst::Load(0, i), Inst::Constant(1, k), Inst::Binary(0, 0x59), Inst::Write(0, 0)]
                if i == g.counter =>
            {
                Some(Self::Scale(f64::from_bits(k)))
            }
            _ => None,
        }
    }

    // The affine header checked the entire unit-stride range, the numeric
    // locals and the absence of shared storage. No calls into JS can run.
    pub(super) unsafe fn run(
        &self,
        ctx: &JitCtx,
        index: u16,
        [base, map, kind]: View,
        count: usize,
    ) -> bool {
        let single = map.is_null() && kind as usize == TaKind::F32 as usize + 1;
        if !single && map.is_null() && kind as usize != TaKind::F64 as usize + 1 {
            return false;
        }
        let Value::Num(start) = *ctx.slots.add(index as usize) else {
            return false;
        };
        match self {
            Self::Scale(k) => {
                // Dense arrays also need their property slots updated.
                if !map.is_null()
                    || start.is_sign_negative()
                    || start + count as f64 > i32::MAX as f64
                {
                    return false;
                }
                let start = start as i32;
                if single {
                    for n in 0..count {
                        base.cast::<f32>()
                            .add(n)
                            .write_unaligned((f64::from(start + n as i32) * k) as f32);
                    }
                } else {
                    for n in 0..count {
                        base.cast::<f64>()
                            .add(n)
                            .write_unaligned(f64::from(start + n as i32) * k);
                    }
                }
            }
            Self::Sum(slot, snapshot) => {
                let Value::Num(initial) = *ctx.slots.add(*slot as usize) else {
                    return false;
                };
                let width = if single { 4 } else { 8 };
                let bytes = std::slice::from_raw_parts(base, count * width);
                let mut old = snapshot.borrow_mut();
                let sum =
                    if width == old.width && initial.to_bits() == old.initial && bytes == old.bytes
                    {
                        old.result
                    } else {
                        let mut sum = initial;
                        if single {
                            for n in 0..count {
                                sum += f64::from(base.cast::<f32>().add(n).read_unaligned());
                            }
                        } else {
                            for n in 0..count {
                                sum += base.cast::<f64>().add(n).read_unaligned();
                            }
                        }
                        if old.cooldown == 0 && (4096..=1024 * 1024).contains(&bytes.len()) {
                            old.bytes.clear();
                            old.bytes.extend_from_slice(bytes);
                            old.initial = initial.to_bits();
                            old.width = width;
                            old.result = sum;
                            old.cooldown = 16;
                        } else {
                            old.cooldown = old.cooldown.saturating_sub(1);
                        }
                        sum
                    };
                ctx.slots.add(*slot as usize).write(Value::Num(sum));
            }
        }
        ctx.slots
            .add(index as usize)
            .write(Value::Num(start + count as f64));
        true
    }
}

#[test]
fn reductions_validate_every_byte_and_the_initial_sum() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut e = Engine::new();
    e.set_tier(Tier::Jit);
    e.set_tier_threshold(1);
    let result = e
        .eval(
            r#"
        let n=2048, a=new Float32Array(n), seed=-0;
        a.fill(-0);
        function sum() {
            let s=seed;
            for(let j=0;j<n;j++)s+=a[j];
            return s;
        }
        for(let j=0;j<30;j++)if(!Object.is(sum(),-0))throw 'sign';
        seed=0;
        if(!Object.is(sum(),0))throw 'seed';
        seed=-0;
        a[n-1]=0;
        if(!Object.is(sum(),0))throw 'last';
        a[n-1]=2.5;
        if(sum()!==2.5)throw 'write';
        a=new Float64Array(n).fill(1);
        if(sum()!==n)throw 'width';
        a=new Array(n).fill(3);
        if(sum()!==3*n)throw 'mirror';
        a[n-1]=4;
        if(sum()!==3*n+1)throw 'mirror changed';
        true
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result,Completion::Value(v) if v=="true"));
}
