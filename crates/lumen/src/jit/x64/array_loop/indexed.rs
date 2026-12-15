//! Checked numeric loops with data-dependent indices and forward branches.
//! Locals are committed in source order. On a failed index guard, restore
//! only the expression stack and resume at the failing bytecode.
use super::{
    natural, Asm, Bound, Exotic, Guards, JitCtx, JitLayout, ManuallyDrop, Op, Rc, Source, UpdKind,
    Value, View,
};

const TEMP: u8 = if cfg!(windows) { 5 } else { 7 };

pub(in crate::jit) struct Data {
    counter: u16,
    limit: Bound,
    inclusive: bool,
    scalars: Vec<u16>,
    arrays: Vec<(u16, bool)>,
    // Own data fields holding typed arrays. Each virtual receiver is
    // consumed by a single numeric store before any possible side exit.
    fields: Vec<(Option<u16>, u32)>,
    names: Vec<u32>,
}

impl Data {
    fn plan(source: &Source<'_>, head: usize, jump: usize) -> Option<Self> {
        let ops = source.jit_ops();
        let [Op::LoadLocal(counter), bound, cmp @ (Op::Lt | Op::Le), Op::JumpIfFalse(exit), body @ .., Op::UpdateLocal(s, UpdKind::IncDiscard)] =
            ops.get(head..jump)?
        else {
            return None;
        };
        if *exit as usize != jump + 1
            || counter != s
            || body.len() > 256
            || !body
                .iter()
                .any(|op| matches!(op, Op::GetElemLocal(_) | Op::SetElemDrop))
        {
            return None;
        }
        let limit = match *bound {
            Op::Const(k) => Bound::Constant(f64::from_bits(source.jit_const_num(k)?)),
            Op::LoadLocal(s) if s != *counter => Bound::Local(s),
            Op::LoadName(_, c) => Bound::Name(c),
            _ => return None,
        };
        let mut data = Data {
            counter: *counter,
            limit,
            inclusive: matches!(cmp, Op::Le),
            scalars: vec![],
            arrays: vec![],
            fields: vec![],
            names: vec![],
        };
        let mut depth = 0u8;
        let mut field = None;
        let mut targets = Vec::new();
        let mut empty = Vec::new();
        for (j, op) in body.iter().enumerate() {
            let pc = head + 4 + j;
            if field.is_some()
                && matches!(
                    op,
                    Op::Jump(_)
                        | Op::JumpIfFalse(_)
                        | Op::GetElemLocal(_)
                        | Op::SetElemLocalDrop(_)
                )
            {
                return None;
            }
            if depth == 0 && field.is_none() {
                empty.push(pc);
            }
            let (take, give) = match *op {
                Op::LoadLocal(s) | Op::StoreLocal(s) | Op::UpdateLocal(s, _) => {
                    if !matches!(op, Op::LoadLocal(_))
                        && (s == *counter || matches!(data.limit,Bound::Local(l) if l==s))
                    {
                        return None;
                    }
                    if !data.scalars.contains(&s) {
                        data.scalars.push(s);
                    }
                    match op {
                        Op::LoadLocal(_) => (0, 1),
                        Op::StoreLocal(_) => (1, 0),
                        Op::UpdateLocal(_, UpdKind::PreInc | UpdKind::PostInc) => (0, 1),
                        Op::UpdateLocal(_, UpdKind::IncDiscard) if depth < TEMP => (0, 0),
                        _ => return None,
                    }
                }
                Op::Const(k) => {
                    source.jit_const_num(k)?;
                    (0, 1)
                }
                Op::LoadName(_, cache) => {
                    data.names.push(cache);
                    (0, 1)
                }
                Op::Add
                | Op::Sub
                | Op::Mul
                | Op::Div
                | Op::BitAnd
                | Op::BitOr
                | Op::BitXor
                | Op::Shl
                | Op::Shr
                | Op::UShr => (2, 1),
                Op::Lt | Op::Le | Op::Gt | Op::Ge
                    if depth == 2 && matches!(ops[pc + 1], Op::JumpIfFalse(_)) =>
                {
                    (2, 1)
                }
                Op::JumpIfFalse(target)
                    if depth == 1 && matches!(ops[pc - 1], Op::Lt | Op::Le | Op::Gt | Op::Ge) =>
                {
                    targets.push((pc, target as usize));
                    (1, 0)
                }
                Op::Jump(target) if depth == 0 => {
                    targets.push((pc, target as usize));
                    (0, 0)
                }
                Op::GetPropThis(k, _) | Op::GetPropLocal(_, k, _)
                    if depth == 0 && field.is_none() =>
                {
                    let slot = if let Op::GetPropLocal(s, ..) = *op {
                        Some(s)
                    } else {
                        None
                    };
                    let key = (slot, k);
                    if !data.fields.contains(&key) {
                        data.fields.push(key);
                    }
                    field = Some(key);
                    (0, 0)
                }
                Op::SetElemDrop if depth == 2 && field.take().is_some() => (2, 0),
                Op::GetElemLocal(s) | Op::SetElemLocalDrop(s) => {
                    let write = matches!(op, Op::SetElemLocalDrop(_));
                    if let Some(entry) = data.arrays.iter_mut().find(|e| e.0 == s) {
                        entry.1 |= write;
                    } else {
                        data.arrays.push((s, write));
                    }
                    if write {
                        (2, 0)
                    } else {
                        (1, 1)
                    }
                }
                _ => return None,
            };
            depth = depth.checked_sub(take)? + give;
            if depth > TEMP {
                return None;
            }
        }
        empty.push(jump - 1);
        if depth != 0
            || field.is_some()
            || data.arrays.len() + data.fields.len() > 12
            || data.names.len() > 12
            || !targets.iter().all(|(pc, t)| t > pc && empty.contains(t))
        {
            return None;
        }
        Some(data)
    }

    // Native stack area holds the three pointers per array, followed by
    // lengths and loop-invariant numeric binding values.
    pub(super) unsafe fn prepare(&self, ctx: &JitCtx, views: *mut View) -> Option<usize> {
        let slots = std::slice::from_raw_parts(ctx.slots, ctx.n_slots);
        let number = |slot: u16| match slots[slot as usize] {
            Value::Num(n) => Some(n),
            _ => None,
        };
        let name = |cache| {
            if ctx.env_raw.is_null() {
                return None;
            }
            let env = ManuallyDrop::new(Rc::from_raw(ctx.env_raw.cast()));
            match (*ctx.chunk).name_ic_hit(&*ctx.interp, &env, cache)? {
                Value::Num(n) => Some(n),
                _ => None,
            }
        };
        let bound = match self.limit {
            Bound::Constant(x) => x,
            Bound::Local(s) => number(s)?,
            Bound::Name(c) => name(c)?,
            _ => return None,
        };
        let count = (natural(bound)? + usize::from(self.inclusive))
            .checked_sub(natural(number(self.counter)?)?)?;
        if count < 2 {
            return None;
        }
        for &s in &self.scalars {
            number(s)?;
        }
        let arrays = self.arrays.len() + self.fields.len();
        let lengths = views.add(arrays).cast::<usize>();
        for (i, &(s, write)) in self.arrays.iter().enumerate() {
            let Value::Obj(obj) = &slots[s as usize] else {
                return None;
            };
            let mut b = obj.try_borrow_mut().ok()?;
            if !b.ic_plain.get() || !matches!(b.exotic, Exotic::Array) {
                return None;
            }
            let Value::Num(len) = b.props.length_property()?.value() else {
                return None;
            };
            let n = natural(len)?;
            views.add(i).write(b.props.jit_numeric_range(0, n, write)?);
            lengths.add(i).write(n);
        }
        for (index, &(slot, name)) in self.fields.iter().enumerate() {
            let base = match slot {
                Some(s) => &slots[s as usize],
                None => &*ctx.this_raw,
            };
            let Value::Obj(owner) = base else { return None };
            let interp = &mut *ctx.interp;
            if !interp.ordinary_get_ptr(Rc::as_ptr(owner) as usize) {
                return None;
            }
            let b = owner.try_borrow().ok()?;
            let key = (*ctx.chunk).jit_name(name);
            if !b.ic_plain.get()
                || !matches!(b.exotic, Exotic::None)
                || crate::value::canonical_index(key).is_some()
            {
                return None;
            }
            let p = b.props.get(key)?;
            if p.accessor() {
                return None;
            }
            let Value::Obj(view) = p.value() else {
                return None;
            };
            let info = interp.typed_arrays.get(&(Rc::as_ptr(&view) as usize))?;
            if interp.shared_buffers.contains_key(&info.buffer) {
                return None;
            }
            let n = interp.ta_len(info)?;
            let (ptr, kind) = interp.typed_loop_range(&view, 0, n, true)?;
            let i = self.arrays.len() + index;
            views.add(i).write([
                ptr,
                std::ptr::null_mut(),
                std::ptr::without_provenance_mut(kind as usize + 1),
            ]);
            lengths.add(i).write(n);
        }
        let names = lengths.add(arrays).cast::<f64>();
        for (i, &c) in self.names.iter().enumerate() {
            names.add(i).write(name(c)?);
        }
        #[cfg(test)]
        TRIPS.set(TRIPS.get() + count);
        Some(count)
    }
}

#[cfg(test)]
thread_local! {static TRIPS:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &JitLayout,
    pcs: &[usize],
    head: usize,
    jump: usize,
    pins: &mut super::Pins,
) -> bool {
    let Some(data) = Data::plan(source, head, jump) else {
        return false;
    };
    let pin = Box::new(Guards::Indexed(data));
    let Guards::Indexed(data) = &*pin else {
        unreachable!()
    };
    let shadow = if cfg!(windows) { 32 } else { 0 };
    let arrays = data.arrays.len() + data.fields.len();
    let size = (shadow + arrays * 32 + data.names.len() * 8).next_multiple_of(16) as u32;
    let miss = a.label();
    let start = head + 4;
    let labels: Vec<_> = (start..jump).map(|_| a.label()).collect();
    let mut exits = Vec::new();
    super::setup(a, &pin, size, miss);
    let ops = source.jit_ops();
    // SysV leaves XMM8..15 free above the expression stack. Cache the
    // most frequently accessed mutable locals there across branches.
    // Initialize all homes before entry and flush even on a side exit.
    let mut homes = Vec::new();
    if !cfg!(windows) {
        let body = &ops[start..jump];
        for &slot in &data.scalars {
            if body
                .iter()
                .any(|op| matches!(*op, Op::StoreLocal(s) | Op::UpdateLocal(s, _) if s==slot))
            {
                let uses = body.iter().filter(|op| {
                    matches!(**op, Op::LoadLocal(s) | Op::StoreLocal(s) | Op::UpdateLocal(s, _) if s == slot)
                }).count();
                homes.push((slot, uses));
            }
        }
        homes.sort_by_key(|&(_, uses)| std::cmp::Reverse(uses));
        homes.truncate(8);
    }
    let home = |s| {
        homes
            .iter()
            .position(|&(slot, _)| slot == s)
            .map(|i| i as u8)
    };
    for (i, &(s, _)) in homes.iter().enumerate() {
        a.bytes(&[0xf2, 0x45, 0x0f, 0x10, 0x87 | (i as u8) << 3]);
        a.bytes(&(i32::from(s) * 16 + 8).to_le_bytes());
    }
    let load = |a: &mut Asm, dst: u8, s| {
        if let Some(src) = home(s) {
            a.bytes(&[0x66, 0x41, 0x0f, 0x28, 0xc0 | dst << 3 | src]);
        } else {
            super::load(a, dst, s);
        }
    };
    let store = |a: &mut Asm, src: u8, s| {
        if let Some(dst) = home(s) {
            a.bytes(&[0x66, 0x44, 0x0f, 0x28, 0xc0 | dst << 3 | src]);
        } else {
            super::store(a, src, s);
        }
    };
    let mut depth = 0u8;
    let mut name = 0;
    let mut field = None;
    for pc in start..jump {
        a.bind(labels[pc - start]);
        let op = ops[pc];
        match op {
            Op::LoadLocal(s) => {
                load(a, depth, s);
                depth += 1;
            }
            Op::StoreLocal(s) => {
                depth -= 1;
                store(a, depth, s);
            }
            Op::LoadName(..) => {
                a.bytes(&[0xf2, 0x0f, 0x10, 0x84 | depth << 3, 0x24]);
                a.bytes(&((shadow + 32 * arrays + 8 * name) as u32).to_le_bytes());
                name += 1;
                depth += 1;
            }
            Op::Const(k) => {
                super::super::numeric_loop::constant(a, depth, source.jit_const_num(k).unwrap());
                depth += 1;
            }
            Op::UpdateLocal(s, kind) => {
                load(a, depth, s);
                super::super::numeric_loop::constant(a, TEMP, 1f64.to_bits());
                let dst = if matches!(kind, UpdKind::PostInc) {
                    TEMP
                } else {
                    depth
                };
                let rhs = if dst == TEMP { depth } else { TEMP };
                a.bytes(&[0xf2, 0x0f, 0x58, 0xc0 | dst << 3 | rhs]);
                store(a, dst, s);
                if !matches!(kind, UpdKind::IncDiscard) {
                    depth += 1;
                }
            }
            Op::Add | Op::Mul | Op::Sub | Op::Div => {
                let code = match op {
                    Op::Add => 0x58,
                    Op::Sub => 0x5c,
                    Op::Mul => 0x59,
                    _ => 0x5e,
                };
                depth -= 1;
                a.bytes(&[0xf2, 0x0f, code, 0xc0 | (depth - 1) << 3 | depth]);
            }
            Op::BitOr | Op::BitAnd | Op::BitXor | Op::Shl | Op::Shr | Op::UShr => {
                depth -= 1;
                super::truncate(a, depth - 1, false);
                if let Op::Const(k) = ops[pc - 1] {
                    let rhs =
                        crate::eval::to_int32(f64::from_bits(source.jit_const_num(k).unwrap()));
                    a.bytes(&[0xb9]);
                    a.bytes(&rhs.to_le_bytes());
                } else {
                    super::truncate(a, depth, true);
                }
                a.bitop_result(&op, depth - 1);
            }
            Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                let Op::JumpIfFalse(t) = ops[pc + 1] else {
                    unreachable!()
                };
                let target = labels[t as usize - start];
                // Reverse the operands for < and <=. JBE/JB then
                // simultaneously handle an unordered input (NaN).
                let rm = if matches!(op, Op::Lt | Op::Le) {
                    0xc8
                } else {
                    0xc1
                };
                a.bytes(&[0x66, 0x0f, 0x2e, rm]);
                a.jcc(
                    if matches!(op, Op::Lt | Op::Gt) {
                        0x86
                    } else {
                        0x82
                    },
                    target,
                );
                depth = 0;
            }
            Op::JumpIfFalse(_) => {}
            Op::Jump(t) => a.jmp(labels[t as usize - start]),
            Op::GetPropThis(k, _) | Op::GetPropLocal(_, k, _) => {
                let slot = if let Op::GetPropLocal(s, ..) = op {
                    Some(s)
                } else {
                    None
                };
                field = Some(
                    data.arrays.len() + data.fields.iter().position(|f| *f == (slot, k)).unwrap(),
                );
            }
            Op::GetElemLocal(_) | Op::SetElemLocalDrop(_) | Op::SetElemDrop => {
                let plain = match op {
                    Op::GetElemLocal(s) | Op::SetElemLocalDrop(s) => Some(s),
                    _ => None,
                };
                let write = !matches!(op, Op::GetElemLocal(_));
                let exit = a.label();
                let i = if let Some(s) = plain {
                    exits.push((exit, pc, depth));
                    data.arrays.iter().position(|e| e.0 == s).unwrap()
                } else {
                    field.take().unwrap()
                };
                let index = depth - if write { 2 } else { 1 };
                a.bytes(&[0xf2, 0x4c, 0x0f, 0x2c, 0xc8 | index]); // cvttsd2si r9, index
                a.bytes(&[0x4c, 0x3b, 0x8c, 0x24]);
                a.bytes(&((shadow + 24 * arrays + 8 * i) as u32).to_le_bytes());
                a.jcc(0x83, exit); // Includes negatives, NaN and overflow.

                // Break the false dependency on the previous conversion's upper bits.
                a.bytes(&[0x0f, 0x57, 0xc0 | TEMP << 3 | TEMP]);
                a.bytes(&[0xf2, 0x49, 0x0f, 0x2a, 0xc1 | TEMP << 3]);
                a.bytes(&[0x66, 0x0f, 0x2e, 0xc0 | TEMP << 3 | index]);
                a.jcc(0x85, exit);
                if plain.is_none() {
                    // For a writable integer-indexed exotic and a Number
                    // RHS, invalid numeric keys have no observable effect.
                    super::write_typed(a, depth - 1, shadow, i, exit);
                    a.bind(exit);
                    depth -= 2;
                } else if write {
                    super::canonicalize(a, depth - 1);
                    super::write(a, layout, shadow, i);
                    depth -= 2;
                } else {
                    a.bytes(&[0x48, 0x8b, 0x84, 0x24]);
                    a.bytes(&super::view(shadow, i, 0));
                    a.bytes(&[0xf2, 0x42, 0x0f, 0x10, 0x04 | index << 3, 0xc8]);
                }
            }
            _ => unreachable!(),
        }
    }
    a.bytes(&[0x49, 0xff, 0xc8]); // dec r8
    a.jcc(0x85, labels[0]);
    let release = |a: &mut Asm| {
        for (i, &(s, _)) in homes.iter().enumerate() {
            a.bytes(&[0xf2, 0x45, 0x0f, 0x11, 0x87 | (i as u8) << 3]);
            a.bytes(&(i32::from(s) * 16 + 8).to_le_bytes());
        }
        a.bytes(&[0x48, 0x81, 0xc4]);
        a.bytes(&size.to_le_bytes());
    };
    release(a);
    a.jmp(pcs[jump + 1]);
    for (exit, pc, depth) in exits {
        a.bind(exit);
        release(a);
        for reg in 0..depth {
            a.bytes(&[
                0x41,
                0xc6,
                0x45,
                0,
                4,
                0xf2,
                0x41,
                0x0f,
                0x11,
                0x45 | reg << 3,
                8,
            ]);
            a.add_sp(16);
        }
        a.jmp(pcs[pc]);
    }
    a.bind(miss);
    // Entry guards failed before the XMM homes were initialized.
    a.bytes(&[0x48, 0x81, 0xc4]);
    a.bytes(&size.to_le_bytes());
    pins.push(pin);
    true
}

#[test]
fn enters_indexed_loop_with_a_branch() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    TRIPS.set(0);
    let result = engine
        .eval(
            r#"
        function gather(a,map,out,n) {
            var x=0;
            for(var i=0;i<n;i++){
                x=a[map[i]];
                if(x>20) x=x-1;
                out[i]=x*2;
            }
            return out[0];
        }
        var a=[],indices=[],out=[];
        for(var j=0;j<64;j++){a.push(j); indices.push(63-j); out.push(0);}
        gather(a,indices,out,64);
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result, Completion::Value(_)));
    assert!(TRIPS.get() >= 60);
}

#[test]
fn indexed_locals_survive_failed_entry_and_mid_loop_exit() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    let result = engine
        .eval(
            r#"
        function gather(a,m,n,x) {
            var sum=0;
            for(var i=0;i<n;i++){
                x++;
                if (x>2) sum+=x;
                sum+=a[m[i]]|0;
            }
            return [x,sum,i].join('/');
        }
        var a=[],m=[];
        for(var j=0;j<20;j++){a.push(j);m.push(j);}
        m[9]=45;
        gather(a,m,20,0)+' '+gather(a,m,20,'0');
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result,Completion::Value(ref v) if v=="20/388/20 20/388/20"));
}

#[test]
fn cold_indexed_temporaries_warm_and_reenter_after_side_exit() {
    use crate::{bytecode::Tier, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    TRIPS.set(0);
    engine
        .eval(
            r#"
        function filter(a, out, n, stride) {
            for (var i=0; i<n; ++i) {
                var k=i*stride, v=a[k]+a[k+1];
                if (v>50) v=50;
                out[i]=v/2;
            }
        }
        var a=[], out=[];
        for (var j=0; j<96; ++j) { a.push(j); out.push(-1); }
        filter(a, out, 32, 3);
        if (out[0]!==0.5 || out[8]!==24.5 || out[31]!==25 || out[32]!==-1) throw 1;
    "#,
            false,
        )
        .unwrap();
    // The first iteration initializes k and v. Both are dead at the backedge,
    // but their numeric tags must survive for the checked loop to take over.
    assert_eq!(TRIPS.get(), 31);
    TRIPS.set(0);
    engine
        .eval(
            r#"
        // A fractional index exits after the first store. Resume at
        // the read, preserving earlier writes even with aliased input.
        var seen=0;
        Object.defineProperty(a, "2.5", {get:function(){
            ++seen;
            if(a[0]!==0.5) throw 2;
            return 9;
        }});
        a["3.5"]=5;
        filter(a, a, 12, 2.5);
        if(seen!==1 || a[1]!==7 || a[2]!==5.5 || a[10]!==25) throw 3;
    "#,
            false,
        )
        .unwrap();
    assert!(TRIPS.get() > 0);
    TRIPS.set(0);
    engine
        .eval(
            r#"
        var marker={}, conversions=0;
        a=[]; for (var j=0; j<96; ++j) a.push(j);
        a[6]={valueOf:function(){++conversions; throw marker}};
        try { filter(a, out, 30, 2); throw 4 } catch(e) { if(e!==marker) throw e }
        if(conversions!==1 || out[2]!==4.5 || out[3]!==9.5) throw 5;
    "#,
            false,
        )
        .unwrap();
    assert_eq!(TRIPS.get(), 0);
}

#[test]
fn field_views_guard_owners_and_preserve_sequential_writes() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    TRIPS.set(0);
    let r = engine
        .eval(
            r#"
        function scatter(other,n) {
            for (let i=0;i<n;i++) {
                this.words[(i*11)&255]=i*511;
                other.bytes[(i*2)+1]=i;
                this.words[i/2+128]=i;
            }
        }
        let buffer=new ArrayBuffer(512);
        let a={scatter,words:new Uint16Array(buffer)},b={bytes:new Uint8Array(buffer)};
        a.scatter(b,512);
        let ref=new ArrayBuffer(512), expected=new Uint16Array(ref), raw=new Uint8Array(ref);
        for(let i=0;i<512;i++){
            expected[(i*11)&255]=i*511;
            raw[i*2+1]=i;
            expected[i/2+128]=i;
        }
        if(expected.join()!==a.words.join())throw 'order';
        let reads=0;
        Object.defineProperty(a,'words',{get(){reads++;return expected;}});
        a.scatter(b,32);
        if(reads!==64)throw 'getter';
        'passed'
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(r,Completion::Value(s) if s=="passed"));
    assert!(TRIPS.get() >= 512, "only {} iterations", TRIPS.get());
}
