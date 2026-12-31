//! Skip runs of unsuccessful strict comparisons in counted array searches.
//! Resume at the original header, so the matching iteration, any observable
//! read and the loop exit are always handled by the normal generated code.
use super::{Asm, Op, Source, UpdKind};
use crate::{
    jit::JitCtx,
    value::{Exotic, Value},
};

const NONE: u16 = u16::MAX;

#[derive(Clone, Copy)]
struct Search {
    array: u16,
    index: u16,
    needle: u16,
    condition: u16,
    copies: [u16; 2],
}

impl Search {
    fn recognize(source: &Source<'_>, head: usize) -> Option<Self> {
        let ops = source.jit_ops();
        let mut at = head;
        // A loop-invariant boolean may select the indexed arm of a loop.
        let condition = match ops.get(at..)? {
            [Op::LoadLocal(flag), Op::JumpIfFalse(_), ..] => {
                if *flag == NONE {
                    return None;
                }
                at += 2;
                *flag
            }
            _ => NONE,
        };
        let [Op::LoadLocal(index), Op::GetPropLocal(array, ..), cmp, Op::JumpIfFalse(branch), ..] =
            ops.get(at..)?
        else {
            return None;
        };
        if !source.site(at + 1).length {
            return None;
        }
        at = match cmp {
            Op::Lt => at + 4,
            Op::Ge => *branch as usize,
            _ => return None,
        };
        let tdz = if let Some(Op::Tdz(s)) = ops.get(at) {
            at += 1;
            Some(*s)
        } else {
            None
        };
        let post = match *ops.get(at)? {
            Op::LoadLocal(s) if s == *index => false,
            Op::UpdateLocal(s, UpdKind::PostInc) if s == *index => true,
            _ => return None,
        };
        if !matches!(ops.get(at + 1), Some(Op::GetElemLocal(s)) if s == array) {
            return None;
        }
        at += 2;
        let mut copies = [NONE; 2];
        // Follow a single forward join after a local assignment. Only the
        // proven path is skipped; no code from a sibling branch is executed.
        let needle = if let Some(Op::StoreLocal(first)) = ops.get(at) {
            if *first == NONE {
                return None;
            }
            copies[0] = *first;
            at += 1;
            if let Some(Op::Jump(join)) = ops.get(at) {
                if *join as usize <= at {
                    return None;
                }
                at = *join as usize;
            }
            let mut last = *first;
            if let [Op::LoadLocal(from), Op::StoreLocal(to), ..] = ops.get(at..)? {
                if from != first || *to == NONE {
                    return None;
                }
                copies[1] = *to;
                last = *to;
                at += 2;
            }
            let [Op::LoadLocal(lhs), Op::LoadLocal(rhs), ..] = ops.get(at..)? else {
                return None;
            };
            at += 2;
            if *lhs == last {
                *rhs
            } else if *rhs == last {
                *lhs
            } else {
                return None;
            }
        } else {
            let Op::LoadLocal(key) = ops.get(at)? else {
                return None;
            };
            at += 1;
            *key
        };
        if tdz.is_some_and(|s| s != copies[0]) {
            return None;
        }
        let [Op::StrictEq, Op::JumpIfFalse(next), ..] = ops.get(at..)? else {
            return None;
        };
        at = *next as usize;
        if !post {
            if !matches!(ops.get(at), Some(Op::UpdateLocal(s, UpdKind::IncDiscard)) if s == index) {
                return None;
            }
            at += 1;
        }
        if !matches!(ops.get(at), Some(Op::Jump(to)) if *to as usize == head) {
            return None;
        }
        if [*index, *array, needle].contains(&NONE) {
            return None;
        }
        let slots = [*index, *array, needle, condition, copies[0], copies[1]];
        for (k, s) in slots.iter().enumerate() {
            if *s != NONE && slots[..k].contains(s) {
                return None;
            }
        }
        Some(Self {
            array: *array,
            index: *index,
            needle,
            condition,
            copies,
        })
    }
}

pub(in crate::jit) fn emit(a: &mut Asm, source: &Source<'_>, head: usize) -> bool {
    let Some(plan) = Search::recognize(source, head) else {
        return false;
    };
    let args = plan.array as u64
        | (plan.index as u64) << 16
        | (plan.needle as u64) << 32
        | (plan.condition as u64) << 48;
    let copies = plan.copies[0] as u32 | (plan.copies[1] as u32) << 16;
    super::call_loop(a, skip as *const () as usize, args, copies);
    true
}

// Slot indices are taken from the compiled bytecode. All writes are to
// distinct locals, after the last borrow of their previous contents.
kernel! {
unsafe fn skip(ctx: &JitCtx, args: u64, copies: u32) {
    if ctx.slots_packed {
        return;
    }
    let slot = |s: u16| &*ctx.slots.add(s as usize);
    let flag = (args >> 48) as u16;
    if flag != NONE && !matches!(slot(flag), Value::Bool(true)) {
        return;
    }
    let index = (args >> 16) as u16;
    let needle = slot((args >> 32) as u16);
    let (Value::Obj(obj), Value::Num(n)) = (slot(args as u16), slot(index)) else {
        return;
    };
    let mut i = *n as u32;
    if i as f64 != *n || matches!(needle, Value::Empty) {
        return;
    }
    let Ok(array) = obj.try_borrow() else { return };
    if !array.ic_plain.get() || !matches!(array.exotic, Exotic::Array) {
        return;
    }
    let Some(length) = array.props.length_property() else {
        return;
    };
    if length.accessor() {
        return;
    }
    let Value::Num(end) = length.value() else {
        return;
    };
    // Only the final skipped element can be observed in a local. Keep
    // all previous elements borrowed, including strings with long payloads.
    // Controlled backedges revisit the header poll. Stop after a bounded
    // number of cheap comparisons, leaving one ordinary iteration before
    // that backedge. Avoid unbounded string/BigInt comparisons here.
    let mut limit = end as u32;
    if let Some(control) = &(&*ctx.interp).execution_control {
        if !matches!(needle, Value::Num(_)) || control.expired() {
            return;
        }
        limit = limit.min(i.saturating_add(1024));
    }
    let mut last = None;
    while i < limit {
        let Some(p) = array.props.get_index(i) else {
            break;
        };
        if p.accessor() {
            break;
        }
        let matched = match needle {
            // Non-number property tags are NaNs and cannot compare equal.
            Value::Num(value) => f64::from_bits(p.packed_bits()) == *value,
            Value::Str(text) => p.string_equals(text),
            _ => (&*ctx.interp).strict_equals(needle, &p.value()),
        };
        if matched {
            break;
        }
        last = Some(p);
        i += 1;
    }
    #[cfg(test)]
    SKIPPED.with(|count| count.set(count.get() + i as usize - *n as usize));
    if let Some(last) = last {
        *ctx.slots.add(index as usize) = Value::Num(i as f64);
        for s in [copies as u16, (copies >> 16) as u16] {
            if s != NONE {
                *ctx.slots.add(s as usize) = last.value();
            }
        }
    }
}
}

#[cfg(test)]
thread_local! {
    static SKIPPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[test]
fn array_search_resumes_with_live_locals_and_observable_reads() {
    use crate::{bytecode::Tier, Completion, Engine};
    SKIPPED.with(|count| count.set(0));
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    let source = r#"
        function index(ary,value) {
            for(let i=0;i<ary.length;++i) if(ary[i]===value) return i;
            return -1;
        }
        function lookup(ary,value) {
            var i=0, current;
            while(i<ary.length) {
                current=ary[i++];
                if(value===current) return [i,current];
            }
            return [i,current];
        }
        function choose(ary,value,enabled) {
            var i=0, item, saved;
            for(;;) {
                if(enabled) {
                    if(i>=ary.length) break;
                    item=ary[i++];
                } else {item=ary.pop(); if(!item)break;}
                saved=item;
                if(saved===value) return [i,item,saved];
            }
            return [i,item,saved];
        }
        function run() {
            let ary=['a','b','c','d'];
            for(let i=0;i<300;i++) {
                if(index(ary,'d')!==3 || lookup(ary,'d')[0]!==4 || choose(ary,'d',true)[0]!==4) throw 'warm';
            }
            if(choose([1,2,3],2,false).join()!=='0,2,2') throw 'arm';
            if(choose(ary,'x',true).join()!=='4,d,d' || lookup(ary,'x').join()!=='4,d') throw 'last';
            let obj={}, sym=Symbol('s'), values=[NaN, -0, 4n, obj, sym, null, undefined, '4'];
            if(index(values,NaN)!==-1 || index(values,0)!==1 || index(values,4)!==-1)throw 'numeric';
            for(let i=2;i<values.length;i++) if(index(values,values[i])!==i)throw 'equality';
            let hole=['a','b',,'c'];
            Object.setPrototypeOf(hole,{2:'hit'});
            if(index(hole,'hit')!==2) throw 'prototype';
            let calls=0;
            Object.defineProperty(ary,2,{get(){calls++;ary.length=3;return 'z';}});
            if(lookup(ary,'d').join()!=='3,z' || calls!==1)throw 'accessor';
            let seen=[];
            let proxy=new Proxy(['a','b'],{get(t,k){seen.push(k);return t[k];}});
            if(index(proxy,'b')!==1 || seen.join()!=='length,0,length,1')throw 'trap';
        }
        run();
        'passed'
    "#;
    match engine.eval(source, false).unwrap() {
        Completion::Value(v) => assert_eq!(v, "passed"),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
    let skipped = SKIPPED.with(|count| count.get());
    assert!(skipped > 1800, "only {skipped} iterations skipped");
}

#[test]
fn controlled_array_search_respects_poll_boundaries() {
    use crate::{bytecode::Tier, execution::ExecutionControl, Completion, Engine};
    use std::time::{Duration, Instant};
    for controlled in [false, true] {
        let mut engine = Engine::new();
        let control = ExecutionControl::default();
        if controlled {
            engine.interp.set_execution_control(control.clone());
        }
        let _guard = control.enter(Duration::from_secs(30));
        engine.set_tier(Tier::Jit);
        engine.set_tier_threshold(0);
        let setup = engine
            .eval(
                r#"
            function findValue(a, x) {
                for(let i=0; i<a.length; ++i) if(a[i]===x) return i;
                return -1;
            }
            const a = new Array(8192).fill(0);
            function probe() {
                for(let j=0; j<16; j++) if(findValue(a,1)!==-1) throw 'miss';
                return 42;
            }
            probe()
        "#,
                false,
            )
            .unwrap();
        assert!(matches!(setup, Completion::Value(ref v) if v=="42"));
        SKIPPED.set(0);
        let mut times = [Duration::ZERO; 5];
        for time in &mut times {
            let start = Instant::now();
            let result = engine.eval("probe()", false).unwrap();
            *time = start.elapsed();
            assert!(matches!(result, Completion::Value(ref v) if v=="42"));
        }
        times.sort();
        eprintln!(
            "{} controlled={controlled} 131072 comparisons median {:?}, skipped {}",
            std::env::consts::ARCH,
            times[2],
            SKIPPED.get()
        );
        assert!(SKIPPED.get() > 600_000);
        if controlled {
            // At least seven ordinary iterations per 8192-element search.
            assert!(SKIPPED.get() <= 5 * 16 * (8192 - 7));
        }
        for index in [0, 1023, 1024, 1025, 8191] {
            let code = format!("a[{index}]=1; var found=findValue(a,1); a[{index}]=0; found");
            assert!(
                matches!(engine.eval(&code, false).unwrap(), Completion::Value(v) if v == index.to_string())
            );
        }
    }
}
