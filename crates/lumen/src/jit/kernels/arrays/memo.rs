//! Memoize completed, side-effect-free numeric loops over different strides.
//! Every entry still passes prepare, then revalidates every numeric input.
//! Only record results actually computed by the regular affine loop.
use super::*;
use std::{
    cell::RefCell,
    sync::{Arc, Weak},
};

type Row = [u64; 8];
enum Snapshot {
    Fixed(Vec<u64>),
    Scaled(Weak<Vec<f64>>, usize, usize),
}

#[derive(Default)]
struct Cache {
    next: usize,
    streak: usize,
    pending: bool,
    cooldown: usize,
    strips: Vec<Strip>,
}

struct Strip {
    bytes: usize,
    start: usize,
    count: usize,
    initial: Row,
    inputs: Vec<Snapshot>,
    rows: Vec<u64>,
}

pub(super) struct Memo {
    scale: u16,
    outputs: Vec<usize>,
    cache: RefCell<Cache>,
}

impl Memo {
    pub(super) fn plan(g: &Affine, code: &[Inst], peak: u8) -> Option<Self> {
        let scale = g.streams.iter().find_map(|s| s.index.scale)?;
        if g.reverse
            || matches!(g.bound, Bound::Countdown)
            || g.increments != [g.counter]
            || g.streams.len() > 4
            || g.scalars.len() + peak as usize > 8
            || g.streams.iter().any(|s| {
                s.write
                    || s.index.offset.is_some()
                    || s.index.delta != 0
                    || s.index.slot != g.counter
                    || s.index.scale.is_some_and(|x| x != scale)
            })
            || code.iter().any(|op| {
                matches!(op, Inst::Bitwise(..) | Inst::Write(..))
                    || matches!(op,Inst::Load(_,s) if *s==scale)
            })
        {
            return None;
        }
        let outputs: Vec<_> = g
            .scalars
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                code.iter()
                    .any(|op| matches!(op,Inst::Save(_,k) if k==s))
                    .then_some(i)
            })
            .collect();
        if outputs.is_empty() {
            return None;
        }
        Some(Self {
            scale,
            outputs,
            cache: RefCell::default(),
        })
    }

    #[cfg(lumen_x64)]
    pub(super) fn emit_record(&self, a: &mut Asm, g: &Affine) {
        // The caller has already stored the induction variable and all
        // modified numeric locals. SysV rdi=ctx, rsi=pinned plan.
        a.bytes(&[0x4c, 0x89, 0xe7, 0x48, 0xbe]);
        a.bytes(&(g as *const Affine as usize).to_le_bytes());
        a.bytes(&[0x48, 0xb8]);
        a.bytes(&(record as *const () as usize).to_le_bytes());
        a.bytes(&[0xff, 0xd0]);
    }
}

// There are no calls, side exits or VM reentry between probe and record.
#[cfg(lumen_x64)]
unsafe extern "sysv64" fn record(ctx: *const JitCtx, g: *const Affine) {
    finish(ctx, g)
}
pub(super) unsafe fn finish(ctx: *const JitCtx, g: *const Affine) {
    let g = &*g;
    let memo = g.memo.as_ref().unwrap();
    let mut cache = memo.cache.borrow_mut();
    if !std::mem::take(&mut cache.pending) {
        return;
    }
    for &i in &memo.outputs {
        let Value::Num(n) = *(*ctx).slots.add(g.scalars[i] as usize) else {
            unreachable!()
        };
        cache.strips[0].rows.push(n.to_bits());
    }
}

pub(super) unsafe fn probe(
    ctx: &JitCtx,
    g: &Affine,
    memo: &Memo,
    views: *const View,
    count: usize,
) -> bool {
    if !(128..=8192).contains(&count) {
        return false;
    }
    let slots = ctx.slots;
    let number = |s: u16| match *slots.add(s as usize) {
        Value::Num(x) => x,
        _ => unreachable!(),
    };
    let scale = number(memo.scale) as usize;
    if scale == 0 || number(g.counter) != 0.0 {
        return false;
    }
    let mut cache = memo.cache.borrow_mut();
    cache.streak = if cache.next == scale {
        cache.streak + 1
    } else {
        1
    };
    cache.next = scale + 1;
    if cache.cooldown != 0 {
        cache.cooldown -= 1;
        return false;
    }
    if cache.streak < 3 {
        return false;
    }
    let mut initial = [0; 8];
    for (i, &s) in g.scalars.iter().enumerate() {
        if s != memo.scale {
            initial[i] = number(s).to_bits();
        }
    }
    // A scaled stream must be a fully immutable column. Mutable, unit
    // stride inputs are small enough to compare bit for bit on every hit.
    if g.streams
        .iter()
        .enumerate()
        .any(|(i, s)| s.index.scale.is_some() && (*views.add(i))[2].is_null())
    {
        return false;
    }
    // Most calls revisit the first strip. Keep a small bounded working set
    // for loops that alternate inputs. Weak identity prevents allocator ABA
    // without pinning the immutable data after the array dies.
    let hit = cache.strips.iter().position(|strip| {
        strip.count == count
            && strip.initial == initial
            && (strip.start..=strip.start + strip.rows.len() / memo.outputs.len()).contains(&scale)
            && strip.inputs.iter().enumerate().all(|(i, input)| {
                let [base, step, owner] = *views.add(i);
                match input {
                    Snapshot::Scaled(id, addr, w) => {
                        id.as_ptr() == Arc::as_ptr(&*owner.cast::<Arc<Vec<f64>>>())
                            && base as usize == *addr
                            && step as usize / scale == *w
                    }
                    Snapshot::Fixed(old) => {
                        old == std::slice::from_raw_parts(base.cast::<u64>(), count)
                    }
                }
            })
    });
    if let Some(i) = hit {
        cache.strips[..=i].rotate_right(1);
        let strip = &cache.strips[0];
        if scale == strip.start + strip.rows.len() / memo.outputs.len() {
            cache.pending = strip.rows.len() + memo.outputs.len() <= strip.rows.capacity();
            return false;
        }
        #[cfg(test)]
        HITS.set(HITS.get() + 1);
    } else {
        // Bound allocation churn if the inputs change on every call.
        if cache.streak > 3 {
            cache.cooldown = 64;
            cache.streak = 0;
            return false;
        }
        let mut inputs = Vec::with_capacity(g.streams.len());
        for (i, s) in g.streams.iter().enumerate() {
            let [base, step, owner] = *views.add(i);
            inputs.push(if s.index.scale.is_some() {
                Snapshot::Scaled(
                    Arc::downgrade(&*owner.cast::<Arc<Vec<f64>>>()),
                    base as usize,
                    step as usize / scale,
                )
            } else {
                Snapshot::Fixed(std::slice::from_raw_parts(base.cast::<u64>(), count).to_vec())
            });
        }
        let rows = Vec::<u64>::with_capacity(1024 * memo.outputs.len());
        // Limit total snapshot and result payload per loop to 512 KiB.
        let bytes = rows.capacity() * std::mem::size_of::<u64>()
            + count * 8 * g.streams.iter().filter(|s| s.index.scale.is_none()).count();
        let mut retained = bytes;
        let keep = cache
            .strips
            .iter()
            .take(15)
            .take_while(|s| {
                retained += s.bytes;
                retained <= 512 * 1024
            })
            .count();
        cache.strips.truncate(keep);
        cache.strips.insert(
            0,
            Strip {
                bytes,
                start: scale,
                count,
                initial,
                inputs,
                rows,
            },
        );
        cache.pending = true;
        return false;
    }
    let strip = &cache.strips[0];
    let offset = (scale - strip.start) * memo.outputs.len();
    for (&i, &bits) in memo.outputs.iter().zip(&strip.rows[offset..]) {
        slots
            .add(g.scalars[i] as usize)
            .write(Value::Num(f64::from_bits(bits)));
    }
    slots
        .add(g.counter as usize)
        .write(Value::Num(count as f64));
    true
}

#[cfg(test)]
thread_local! { static HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[test]
fn memo_rechecks_mutable_streams_and_scalars() {
    use crate::{bytecode::Tier, Engine};
    let mut e = Engine::new();
    e.set_tier(Tier::Jit);
    e.set_tier_threshold(0);
    HITS.set(0);
    e.eval(
        r#"
        function init(a,n) {
            for(var i=0;i<n;i++) a[i]=i+1;
        }
        function sample(a,b,k,n,t) {
            for(var i=0;i<n;i++) t+=a[i*k]*b[i];
            return t;
        }
        var a=new Array(131073), b=new Array(256);
        init(a,a.length);
        for(var i=0;i<256;i++) b[i]=1;
        if(a[131072]!==131073)throw 1;
        function check(k,n,t) {
            var expected=t;
            for(var i=0;i<n;i++) expected+=b[i]*(i*k+1);
            if(sample(a,b,k,n,t)!==expected)throw k;
        }
        for(var k=1;k<=5;k++) check(k,256,0);
    "#,
        false,
    )
    .unwrap();
    assert_eq!(HITS.get(), 0);
    // Alternate snapshots, then revisit a prior one.
    HITS.set(0);
    e.eval(
        r#"
        b[0]=2;
        for(var k=1;k<=4;k++) check(k,256,0);
        b[0]=1;
        for(var k=1;k<=5;k++) check(k,256,0);
    "#,
        false,
    )
    .unwrap();
    assert_eq!(HITS.get(), 3);
    e.eval(
        r#"
        // Same strides, new initial value and trip count.
        for(var k=1;k<=5;k++) check(k,256,7);
        for(var k=1;k<=5;k++) check(k,219,7);
        b[31]=5;
        for(var k=1;k<=5;k++) check(k,256,0);
        for(var k=6;k<=10;k++) check(k,256,0);
        for(var k=11;k<=15;k++) check(k,256,9);
        for(var k=16;k<=20;k++) check(k,219,9);
        var other=new Array(a.length);
        init(other,other.length);
        a=other;
        check(21,219,9);
        a[0]=3;
        if(sample(a,b,22,219,9)!==9+219+22*219*218/2+4*(31*22+1)+2)throw 23;
        var calls=0;
        Object.defineProperty(a,46,{get(){calls++;throw 42}});
        try { sample(a,b,23,219,9);throw 24 } catch(x) { if(x!==42||calls!==1)throw 25 }
    "#,
        false,
    )
    .unwrap();
}
