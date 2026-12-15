//! Compute a numeric assignment without materializing intermediate stack
//! values. No helper calls or mutations before commit. On guard failure the
//! ordinary templates start from the same operands and the same heap.
use super::{
    emit_prop_receiver, numeric_call, numeric_loop, predicates, prop_probe_offsets, Asm, Op,
    PropRecv, Source,
};
use crate::value::{JitLayout, PROP_WRITABLE};

struct Plan {
    start: usize,
    end: usize,
    update: Option<PropRecv>,
}

fn plan(source: &Source<'_>, pc: usize) -> Option<Plan> {
    use Op::*;
    let ops = source.jit_ops();
    // For compound assignments the original receiver and its duplicate
    // are borrowed until the final write to that same named property.
    let (start, update, key) = match ops.get(pc..)? {
        [load @ (LoadLocal(_) | LoadThis), Dup, GetProp(name, _), ..] => {
            let recv = match load {
                LoadLocal(s) => PropRecv::Slot(*s),
                _ => PropRecv::This,
            };
            (pc + 2, Some(recv), Some(*name))
        }
        [LoadLocal(_) | GetPropLocal(..) | GetPropThis(..) | Const(_), ..] => (pc, None, None),
        _ => return None,
    };
    let mut depth = 0;
    let mut arithmetic = 0;
    let mut fields = 0;
    let mut chain = false;
    for (i, op) in ops.iter().enumerate().skip(start).take(32) {
        match *op {
            LoadLocal(_) => depth += 1,
            Const(k) if source.jit_const_num(k).is_some() => depth += 1,
            GetPropLocal(..) | GetPropThis(..) => {
                fields += 1;
                depth += 1;
            }
            GetProp(..) if chain || (i == start && update.is_some()) => {
                if i == start {
                    depth += 1;
                }
                fields += 1;
            }
            Neg if depth > 0 => arithmetic += 1,
            Add | Sub | Mul | Div if depth >= 2 => {
                arithmetic += 1;
                depth -= 1;
            }
            StoreLocal(_) if update.is_none() && depth == 1 && fields > 0 && arithmetic > 0 => {
                return Some(Plan {
                    start,
                    end: i,
                    update,
                });
            }
            SetPropDrop(n, _) | AppendProp(n, _)
                if key == Some(n)
                    && depth == 1 + usize::from(matches!(op, AppendProp(..)))
                    && source.site(i).cache != 0 =>
            {
                return Some(Plan {
                    start,
                    end: i,
                    update,
                });
            }
            _ => return None,
        }
        // An update must read the old value as a number, never as an
        // intermediate object whose owner would need releasing on commit.
        chain = !(i == start && update.is_some())
            && matches!(op, GetPropLocal(..) | GetPropThis(..) | GetProp(..));
        if depth > 5 {
            return None;
        }
    }
    None
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &JitLayout,
    pcs: &[usize],
    pc: usize,
) -> Option<usize> {
    use Op::*;
    let Plan { start, end, update } = plan(source, pc)?;
    let offsets = prop_probe_offsets(layout)?;
    if layout.entry_writable != layout.entry_accessor {
        return None;
    }
    let ops = source.jit_ops();
    let exit = *pcs.get(end + 1)?;
    let miss = a.label();
    // xmm0..4 hold the numeric operand stack, xmm5 is scratch. r8
    // retains the writable entry across subsequent read-only probes.
    let mut d = 0u8;
    for i in start..end {
        match ops[i] {
            LoadLocal(s) => {
                let off = i32::from(s) * 16;
                a.mem(&[0x41, 0x80], 0xbf, off);
                a.bytes(&[4]);
                a.jcc(0x85, miss);
                a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x87 | d << 3, off + 8);
                d += 1;
            }
            Const(k) => {
                numeric_loop::constant(a, d, source.jit_const_num(k).unwrap());
                d += 1;
            }
            GetPropLocal(..) | GetPropThis(..) | GetProp(..) => {
                let recv = match ops[i] {
                    GetPropLocal(s, ..) => Some(PropRecv::Slot(s)),
                    GetPropThis(..) => Some(PropRecv::This),
                    _ if i == start => update,
                    _ => {
                        predicates::unpack_object(a, miss);
                        None
                    }
                };
                let site = source.site(i);
                let writing = i == start && update.is_some();
                let chained = matches!(ops[i + 1], GetProp(..));
                if let Some(st) = site.preferred.filter(|s| !writing && s.depth == 0) {
                    if !super::emit_prop_word(a, layout, st, recv, miss) {
                        a.jmp(miss);
                    }
                    if !chained {
                        a.bytes(&[0x66, 0x48, 0x0f, 0x6e, 0xc2 | d << 3]); // xmm[d]=rdx
                    }
                } else {
                    if let Some(recv) = recv {
                        emit_prop_receiver(a, recv, miss);
                    }
                    a.bytes(&[0x4d, 0x89, 0xd3]);

                    // Probe only the first live way. All other shapes can
                    // still hit the full cache in the ordinary templates.
                    numeric_call::own_entry_tag::<1>(
                        a,
                        layout,
                        offsets,
                        site.cache,
                        layout.exotic_none_tag,
                        miss,
                    );
                    if writing {
                        a.mem(&[0xf6], 0x80, offsets[8]);
                        a.bytes(&[PROP_WRITABLE as u8]);
                        a.jcc(0x84, miss);
                        a.bytes(&[0x49, 0x89, 0xc0]); // r8=entry
                    }
                    if chained {
                        a.mem(&[0x48, 0x8b], 0x90, offsets[9]);
                    } else {
                        a.mem(&[0xf2, 0x0f, 0x10], 0x80 | d << 3, offsets[9]);
                    }
                }
                if !chained {
                    a.bytes(&[0x66, 0x0f, 0x2e, 0xc0 | d << 3 | d]);
                    a.jcc(0x8a, miss); // packed non-number or NaN
                    d += 1;
                }
            }
            Neg => {
                numeric_loop::constant(a, 5, 1 << 63);
                a.bytes(&[0x66, 0x0f, 0x57, 0xc5 | (d - 1) << 3]);
            }
            op @ (Add | Sub | Mul | Div) => {
                let opcode = match op {
                    Add => 0x58,
                    Sub => 0x5c,
                    Mul => 0x59,
                    _ => 0x5e,
                };
                d -= 1;
                a.bytes(&[0xf2, 0x0f, opcode, 0xc0 | (d - 1) << 3 | d]);
            }
            _ => unreachable!(),
        }
    }
    if let StoreLocal(s) = ops[end] {
        let off = i32::from(s) * 16;
        // Avoid releasing an owner. The normal StoreLocal handles it.
        a.mem(&[0x41, 0x80], 0xbf, off);
        a.bytes(&[5]);
        a.jcc(0x83, miss);
        a.mem(&[0x41, 0xc6], 0x87, off);
        a.bytes(&[4]);
        a.mem(&[0xf2, 0x41, 0x0f, 0x11], 0x87, off + 8);
    } else {
        if matches!(ops[end], AppendProp(..)) {
            a.bytes(&[0xf2, 0x0f, 0x58, 0xc1]);
        }
        // Packed stores require canonical NaN and a non-owning old value.
        a.bytes(&[0x66, 0x0f, 0x2e, 0xc0]);
        a.jcc(0x8a, miss);
        a.mem(&[0xf2, 0x41, 0x0f, 0x11], 0x80, offsets[9]);
    }
    a.jmp(exit);
    a.bind(miss);
    Some(end + 1)
}

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    fn check(source: &str, expected: &str) {
        for tier in [Tier::Interp, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            match engine.eval(source, false).unwrap() {
                Completion::Value(v) => assert_eq!(v, expected),
                Completion::Throw { name, message } => panic!("{name}: {message}"),
            }
        }
    }

    #[test]
    fn numeric_store_rechecks_late_guards_before_commit() {
        check(r#"
            function update(a, b, scale) {
                'use strict';
                var delta = b.p.x * -scale + b.bias;
                a.x += delta * scale;
                a.y -= a.x * b.p.x;
                return [delta, a.x, a.y].join(',');
            }
            let a = {x:1, y:2}, b = {p:a, bias:4}, log=[];
            for (let i=0; i<500; ++i) {
                a.x=1; a.y=2;
                if (update(a,b,2)!=='2,5,-23') throw 'alias';
            }
            b.p = {x:3};
            Object.defineProperty(a,'x',{writable:false});
            try { update(a,b,1); } catch(e) { log.push(e.name); }
            Object.defineProperty(a,'x',{
                get(){log.push('get'); return 10;},
                set(v){log.push('set'+v);}
            });
            log.push(update(a,b,1));
            b.p.x={valueOf(){log.push('coerce'); return 3;}};
            log.push(update(a,b,1));
            Object.defineProperty(b.p,'x',{get(){log.push('throw'); throw 42;}});
            try { update(a,b,1); } catch(e) { log.push(e); }
            log.push(update({y:30,x:'x'}, {p:{x:5},bias:3}, 2));
            log.join(';')
        "#, "TypeError;get;set11;get;get;1,10,-53;coerce;get;set11;get;coerce;get;1,10,-83;throw;42;-7,x-14,NaN");
    }

    #[test]
    fn numeric_store_restarts_when_rhs_replaces_the_destination() {
        check(
            r#"
            function add(dst, rhs) { dst.x += rhs.n * 2; }
            let dst={x:0}, rhs={n:1}, log=[];
            for (let i=0; i<500; ++i) add(dst,rhs);
            Object.defineProperty(rhs,"n",{get(){
                log.push("rhs");
                delete dst.x;
                for (let i=0; i<20; ++i) dst["p"+i]=i;
                Object.defineProperty(dst,"x",{
                    set(v){ log.push(v); },
                    get(){ throw "second read"; }
                });
                return 7;
            }});
            add(dst,rhs);
            log.join("/")
        "#,
            "rhs/1014",
        );
    }

    #[test]
    fn numeric_store_handles_changed_owners_prototypes_and_nan() {
        check(
            r#"
            function divide(n, d) { this.value /= n.value * d; }
            function scalar(a, old) { old = a.next.value * -2; return old; }
            let a={value:16, next:{value:1}}, b={value:2}, log=[];
            for (let i=0; i<500; ++i) {
                a.value=16; divide.call(a,b,2);
                if (a.value!==4 || scalar(a,i)!==-2) throw 'numeric';
            }
            a.value=0; divide.call(a,b,0);
            log.push(Number.isNaN(a.value));
            a.next.value=0;
            log.push(Object.is(scalar(a,{}),-0));
            a.value=8;
            b=new Proxy(b,{get(o,k){log.push(k); a.value=20; return o[k];}});
            divide.call(a,b,1);
            log.push(a.value);
            delete a.value;
            Object.setPrototypeOf(a,{value:16});
            divide.call(a,{value:4},2);
            log.push(a.value, Object.hasOwn(a,'value'));
            log.join('/')
        "#,
            "true/true/value/4/2/true",
        );
    }
}
