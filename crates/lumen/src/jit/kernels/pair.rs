//! Fold a pair of modular affine updates over an ordinary integer array.
//! Compose the updates into a map of the two initial locals. Reuse that map
//! only after proving both iterator protocols and comparing every input again.
use super::{Asm, Op, Source};
use crate::bytecode::array_destructure::PairReader;
#[cfg(lumen_x64)]
use crate::jit::x64::array_loop::{Guards, Pins};
use crate::{jit::JitCtx, value::Value};
use std::cell::RefCell;

type Map = [[u64; 3]; 2]; // coefficients of the initial locals and a bias
type Row = [u64; 4]; // coefficients of both locals, the element and a bias

pub(in crate::jit) struct Plan {
    locals: [u16; 3],
    rows: [Row; 2],
    modulus: u64,
    cache: RefCell<(Vec<f64>, Map)>,
}

impl Plan {
    fn parse(src: &Source<'_>, pc: usize) -> Option<(Self, usize)> {
        let ops = src.jit_ops();
        let [Op::GetIter, Op::StoreLocal(n), Op::StoreLocal(it), Op::IterStepL(i, j), Op::JumpIfFalse(exit), Op::StoreLocal(x), Op::PushHandler(handler), ..] =
            ops.get(pc..)?
        else {
            return None;
        };
        let end = *exit as usize;
        let [body @ .., Op::AssignPair(a, b), Op::PopHandler, Op::Jump(back), Op::IterAbortL(close), Op::Pop] =
            ops.get(pc + 7..=end)?
        else {
            return None;
        };
        if n != j
            || it != i
            || close != it
            || *back as usize != pc + 3
            || *handler as usize != end - 1
            || a == b
            || x == a
            || x == b
            || body.len() > 64
        {
            return None;
        }
        let locals = [*a, *b, *x];
        let mut stack: Vec<(Row, bool)> = vec![];
        let mut modulus = None;
        for &op in body {
            let mut row = [0; 4];
            match op {
                Op::LoadLocal(s) => row[locals.iter().position(|&v| v == s)?] = 1,
                Op::Const(k) => {
                    let f = f64::from_bits(src.jit_const_num(k)?);
                    if f.to_bits() != (f as u16 as f64).to_bits() {
                        return None;
                    }
                    row[3] = f as u64;
                }
                Op::Add | Op::Mul | Op::Mod => {
                    let (r, false) = stack.pop()? else {
                        return None;
                    };
                    let (l, false) = stack.pop()? else {
                        return None;
                    };
                    match op {
                        Op::Add => row = std::array::from_fn(|k| l[k] + r[k]),
                        Op::Mul if r[..3] == [0; 3] => row = l.map(|v| v * r[3]),
                        Op::Mod if r[..3] == [0; 3] && r[3] > 0 => {
                            if modulus.replace(r[3]).is_some_and(|m| m != r[3]) {
                                return None;
                            }
                            stack.push((l, true));
                            continue;
                        }
                        _ => return None,
                    }
                }
                _ => return None,
            }
            // At most four terms, each <= 65535 * i32::MAX. Nonnegative
            // arithmetic is exact in binary64 and % agrees with ring reduction.
            if row.iter().any(|&v| v > 65535) {
                return None;
            }
            stack.push((row, false));
        }
        let [left, right] = stack.as_slice() else {
            return None;
        };
        for &(r, reduced) in &stack {
            if !reduced && r != [1, 0, 0, 0] && r != [0, 1, 0, 0] {
                return None;
            }
        }
        Some((
            Self {
                locals,
                rows: [left.0, right.0],
                modulus: modulus?,
                cache: Default::default(),
            },
            end + 1,
        ))
    }

    fn apply(&self, slots: &mut [Value], data: &[f64]) -> Option<()> {
        let m = self.modulus;
        let [a, b, x] = self.locals.map(usize::from);
        let input = |s: usize| {
            let Value::Num(v) = slots[s] else { return None };
            let n = v as u64;
            (n < m && v.to_bits() == (n as f64).to_bits()).then_some(n)
        };
        let (u, v) = (input(a)?, input(b)?);
        let last = *data.last()?;
        if data.len() > 16384 {
            return None;
        }
        let mut cache = self.cache.try_borrow_mut().ok()?;
        let (previous, map) = &mut *cache;
        if previous != data {
            let mut acc = [[1, 0, 0], [0, 1, 0]];
            for &item in data {
                if item < 0.0 {
                    return None;
                }
                acc = self.rows.map(|[p, q, r, c]| {
                    std::array::from_fn(|k| {
                        let bias = if k == 2 { r * item as u64 + c } else { 0 };
                        (p * acc[0][k] + q * acc[1][k] + bias) % m
                    })
                });
            }
            previous.clear();
            previous.extend_from_slice(data);
            *map = acc;
        }
        let [l, r] = map.map(|[p, q, c]| Value::Num(((p * u + q * v + c) % m) as f64));
        slots[x] = Value::Num(last);
        slots[a] = l;
        slots[b] = r;
        Some(())
    }
}

kernel! {
unsafe fn enter(ctx: &JitCtx, plan: &Plan, sp: *mut Value) -> bool {
    if ctx.slots_packed || ctx.opstat_enabled {
        return false;
    }
    let input = sp.sub(1);
    let hit = (|| {
        let Value::Obj(o) = &*input else { return None };
        let array = o.try_borrow().ok()?;
        let data = PairReader::new(&*ctx.interp)?.integers(&array)?;
        plan.apply(std::slice::from_raw_parts_mut(ctx.slots, ctx.n_slots), data)
    })();
    if hit.is_some() {
        input.drop_in_place();
        #[cfg(test)]
        HITS.with(|n| n.set(n.get() + 1));
    }
    hit.is_some()
}
}

#[cfg(lumen_arm64)]
#[allow(clippy::vec_box)] // generated code embeds each plan address
pub(in crate::jit) type Pins = Vec<Box<Plan>>;

#[cfg(lumen_arm64)]
pub(in crate::jit) fn emit(
    a: &mut Asm,
    src: &Source<'_>,
    pcs: &[usize],
    pc: usize,
    pins: &mut Pins,
) {
    let Some((plan, exit)) = Plan::parse(src, pc) else {
        return;
    };
    let pin = Box::new(plan);
    let miss = a.new_label();
    a.mov(0, 19);
    a.mov_imm64(1, &*pin as *const Plan as u64);
    a.mov(2, 20);
    a.mov_imm64(16, enter as *const () as u64);
    a.blr(16);
    a.uxtb(0, 0);
    a.cbz(0, false, miss);
    a.sub_imm(20, 20, 16);
    a.b(pcs[exit]);
    a.bind(miss);
    pins.push(pin);
}

#[cfg(lumen_x64)]
pub(in crate::jit) fn emit(
    a: &mut Asm,
    src: &Source<'_>,
    pcs: &[usize],
    pc: usize,
    pins: &mut Pins,
) {
    let Some((plan, exit)) = Plan::parse(src, pc) else {
        return;
    };
    let pin = Box::new(Guards::Pair(plan));
    let Guards::Pair(p) = &*pin else {
        unreachable!()
    };
    let miss = a.label();
    a.bytes(&[0x4c, 0x89, 0xe7, 0x48, 0xbe]); // rdi=ctx, rsi=plan
    a.bytes(&(p as *const Plan as usize).to_le_bytes());
    a.bytes(&[0x4c, 0x89, 0xea, 0x48, 0xb8]); // rdx=sp
    a.bytes(&(enter as *const () as usize).to_le_bytes());
    a.bytes(&[0xff, 0xd0, 0x84, 0xc0]);
    a.jcc(0x84, miss);
    a.add_sp(-16);
    a.jmp(pcs[exit]);
    a.bind(miss);
    pins.push(pin);
}

#[cfg(test)]
thread_local! {static HITS: std::cell::Cell<usize> = const {std::cell::Cell::new(0)};}

#[test]
fn modular_pair_rechecks_elements_and_both_iterators() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    HITS.with(|n| n.set(0));
    let result = engine
        .eval(
            r#"
        function fold(xs,a,b) {
            for (const v of xs) [a,b]=[(a*3+v+1)%113,(a+b*2+v)%113];
            return 1000*a+b;
        }
        function check(xs,a,b) {
            const actual=fold(xs,a,b);
            for (let j=0;j<xs.length;j++) {
                let old=a;
                a=(a*3+xs[j]+1)%113;
                b=(old+b*2+xs[j])%113;
            }
            if(actual!==1000*a+b) throw Error("bad fold");
        }
        const xs=Array.from({length:71},(_,i)=>i);
        for(let k=1;k<32;k++) check(xs,k,11);
        xs[60]=123;
        check(xs,9,11);
        check(xs,-1,8);
        xs[60]=-50;
        check(xs,9,11);
        xs[60]=123;
        let closes=0;
        const proto=Object.getPrototypeOf([].values());
        proto.return=function(){closes++;return {}};
        check(xs,9,11);
        delete proto.return;
        xs[Symbol.iterator]=function(){return [3,4].values()};
        if(fold(xs,8,9)!==fold([3,4],8,9)) throw Error("own iterator");
        delete xs[Symbol.iterator];
        Object.defineProperty(xs,4,{get(){return 42}});
        check(xs,7,8);
        closes
    "#,
            false,
        )
        .unwrap();
    match result {
        Completion::Value(v) => assert_eq!(v, "71"),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
    if std::env::var_os("LUMEN_NO_ARRAY_DESTRUCTURE").is_none() {
        assert!(HITS.with(|n| n.get()) > 1);
    }
}
