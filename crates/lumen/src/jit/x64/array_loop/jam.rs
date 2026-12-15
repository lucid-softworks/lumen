//! Guarded unroll-and-jam for rectangular counted loops. Run several
//! independent scalar recurrences in parallel, using a skewed schedule
//! to allow dependencies on earlier rows. No arithmetic is reassociated.
use super::{
    natural, Asm, Bound, Exotic, Guards, Inst, JitCtx, JitLayout, ManuallyDrop, Op, Pins, Plan, Rc,
    Source, UpdKind, Value, View,
};

const LANES: usize = 4;
const SKEW: usize = 2;
const MAX_LOCALS: usize = 16;
// One base per stream, plus a shared index and row stride.
const BASES: [u8; 5] = [7, 6, 1, 3, 14]; // rdi, rsi, rcx, rbx, r14
const MAX_STREAMS: usize = BASES.len();
type Row = [f64; LANES];

// Straight-line computation between the outer and inner loop headers.
// Inputs are evaluated once for the group, with separate values for
// each outer iteration. Array reads here must precede all inner writes.
enum Init {
    Input(Bound),
    Local(usize),
    Set(usize),
    Inc(usize),
    Binary(Op),
    Read(u16),
}

pub(in crate::jit) struct Nest {
    outer: u16,
    limit: Bound,
    inclusive: bool,
    locals: Vec<u16>,
    init: Vec<Init>,
    inner: Plan,
    carried: Vec<u16>,
}

impl Nest {
    pub(super) fn plan(src: &Source<'_>, head: usize, jump: usize) -> Option<Self> {
        let ops = src.jit_ops();
        let [Op::LoadLocal(outer), limit, cmp @ (Op::Lt | Op::Le), Op::JumpIfFalse(exit), .., Op::Jump(back), Op::UpdateLocal(step, UpdKind::IncDiscard)] =
            ops.get(head..jump)?
        else {
            return None;
        };
        let back = *back as usize;
        if outer != step
            || *exit as usize != jump + 1
            || back <= head + 4
            || back > jump - 2
            || back - head > 68
        {
            return None;
        }
        let inner = Plan::build(src, back, jump - 2)?;
        let g = &inner.guards;
        if g.reverse
            || g.streams
                .iter()
                .any(|st| st.index.scale.is_some() || st.index.offset.is_some())
            || matches!(
                g.bound,
                Bound::Field(..) | Bound::Length(_) | Bound::Countdown
            )
            || g.streams.len() > MAX_STREAMS
            || inner.code.len() > 40
            || inner.code.iter().any(|i| matches!(i, Inst::Bitwise(..)))
        {
            return None;
        }
        let mut locals = vec![*outer];
        let prefix = &ops[head + 4..back];
        for op in prefix {
            if let Op::StoreLocal(s) = *op {
                if s == *outer || locals.contains(&s) {
                    return None;
                }
                locals.push(s);
            }
        }
        if locals.len() > MAX_LOCALS || g.increments.iter().any(|s| !locals[1..].contains(s)) {
            return None;
        }
        let mut carried = vec![];
        for &s in &g.scalars {
            if s == *outer {
                return None;
            }
            if inner
                .code
                .iter()
                .any(|i| matches!(*i,Inst::Save(_,t) if t==s))
                && !locals.contains(&s)
            {
                return None;
            }
            if locals.contains(&s) {
                carried.push(s);
            }
        }
        // Only pay for the transformation when there is a recurrence.
        if carried.len() > 2
            || !carried.iter().any(|s| {
                !g.scratch.contains(s)
                    && inner
                        .code
                        .iter()
                        .any(|i| matches!(*i,Inst::Save(_,t) if t==*s))
            })
        {
            return None;
        }
        let input = |op: &Op| match *op {
            Op::Const(k) => Some(Bound::Constant(f64::from_bits(src.jit_const_num(k)?))),
            Op::LoadLocal(s) if !locals.contains(&s) => Some(Bound::Local(s)),
            Op::LoadName(_, c) => Some(Bound::Name(c)),
            _ => None,
        };
        let limit = input(limit)?;
        if matches!(g.bound,Bound::Local(s) if locals.contains(&s)) {
            return None;
        }
        let mut init = vec![];
        let mut depth = 0usize;
        let mut defined = 1;
        let mut reads = 0;
        for op in prefix {
            let inst = match *op {
                Op::StoreLocal(_) => {
                    depth = depth.checked_sub(1)?;
                    defined += 1;
                    Init::Set(defined - 1)
                }
                Op::UpdateLocal(s, UpdKind::IncDiscard) if s != *outer => {
                    Init::Inc(locals[..defined].iter().position(|&t| t == s)?)
                }
                Op::Add | Op::Sub | Op::Mul | Op::Div if depth >= 2 => {
                    depth -= 1;
                    Init::Binary(*op)
                }
                Op::GetElemLocal(s) if depth > 0 && !locals.contains(&s) => {
                    reads += 1;
                    Init::Read(s)
                }
                Op::LoadLocal(s) if locals.contains(&s) => {
                    depth += 1;
                    Init::Local(locals[..defined].iter().position(|&t| t == s)?)
                }
                _ => {
                    depth += 1;
                    Init::Input(input(op)?)
                }
            };
            if depth > 8 || reads > MAX_STREAMS {
                return None;
            }
            init.push(inst);
        }
        if depth != 0
            || g.streams.iter().any(|st| match st.array {
                super::Base::Local(s) => locals.contains(&s),
                _ => true,
            })
        {
            return None;
        }
        Some(Self {
            outer: *outer,
            limit,
            inclusive: matches!(cmp, Op::Le),
            locals,
            init,
            inner,
            carried,
        })
    }

    pub(super) unsafe fn prepare(&self, ctx: &JitCtx, views: *mut View) -> Option<usize> {
        let slots = std::slice::from_raw_parts(ctx.slots, ctx.n_slots);
        let num = |s: u16| match slots[s as usize] {
            Value::Num(n) => Some(n),
            _ => None,
        };
        let input = |b: &Bound| match *b {
            Bound::Local(s) => num(s),
            Bound::Constant(n) => Some(n),
            Bound::Name(c) if !ctx.env_raw.is_null() => {
                let env = ManuallyDrop::new(Rc::from_raw(ctx.env_raw.cast()));
                let Value::Num(n) = (*ctx.chunk).name_ic_hit(&*ctx.interp, &env, c)? else {
                    return None;
                };
                Some(n)
            }
            _ => None,
        };
        let start = natural(num(self.outer)?)?;
        if start + LANES > natural(input(&self.limit)?)? + usize::from(self.inclusive) {
            return None;
        }
        let g = &self.inner.guards;
        let end = natural(input(&g.bound)?)? + usize::from(g.inclusive);
        for &s in &self.locals[1..] {
            if !matches!(slots[s as usize], Value::Undefined | Value::Num(_)) {
                return None;
            }
        }
        for &s in &g.scalars {
            if !self.carried.contains(&s) {
                num(s)?;
            }
        }
        let mut vals = [[0.; LANES]; MAX_LOCALS];
        vals[0] = std::array::from_fn(|r| (start + r) as f64);
        let mut stack = [[0.; LANES]; 8];
        let mut depth = 0;
        let mut seeds = [[0usize; LANES]; MAX_STREAMS];
        let mut reads = 0;
        let view = |s: u16, end, write| {
            let Value::Obj(o) = &slots[s as usize] else {
                return None;
            };
            let mut obj = o.try_borrow_mut().ok()?;
            if !obj.ic_plain.get() || !matches!(obj.exotic, Exotic::Array) {
                return None;
            }
            obj.props.jit_numeric_range(0, end, write)
        };
        for inst in &self.init {
            match *inst {
                Init::Input(ref b) => {
                    stack[depth] = [input(b)?; LANES];
                    depth += 1
                }
                Init::Local(i) => {
                    stack[depth] = vals[i];
                    depth += 1
                }
                Init::Set(i) => {
                    depth -= 1;
                    vals[i] = stack[depth]
                }
                Init::Inc(i) => {
                    for v in &mut vals[i] {
                        *v += 1.;
                    }
                }
                Init::Binary(op) => {
                    depth -= 1;
                    let rhs = stack[depth];
                    for (l, r) in stack[depth - 1].iter_mut().zip(rhs) {
                        *l = match op {
                            Op::Add => *l + r,
                            Op::Sub => *l - r,
                            Op::Mul => *l * r,
                            _ => *l / r,
                        };
                    }
                }
                Init::Read(s) => {
                    let row = &mut stack[depth - 1];
                    let mut idx = [0; LANES];
                    for r in 0..LANES {
                        idx[r] = natural(row[r])?;
                    }
                    let ptr = view(s, *idx.iter().max()? + 1, false)?[0].cast::<f64>();
                    for r in 0..LANES {
                        row[r] = *ptr.add(idx[r]);
                        seeds[reads][r] = ptr.add(idx[r]) as usize;
                    }
                    reads += 1;
                }
            }
        }
        let local = |s: u16| self.locals.iter().position(|&t| s == t).unwrap();
        let counters = vals[local(g.counter)];
        let count = end.checked_sub(natural(counters[0])?)?;
        if count < 32 || counters.iter().any(|&n| n != counters[0]) {
            return None;
        }
        for &s in &g.increments {
            for n in vals[local(s)] {
                natural(n)?;
            }
        }
        let mut ranges = [[0usize; LANES]; MAX_STREAMS];
        let mut stride = 0;
        for (i, st) in g.streams.iter().enumerate() {
            let mut offsets = [0; LANES];
            for (r, n) in vals[local(st.index.slot)].iter().enumerate() {
                offsets[r] = natural(*n + f64::from(st.index.delta))?;
            }
            let [data, indices, entries] = view(
                match st.array {
                    super::Base::Local(s) => s,
                    _ => return None,
                },
                *offsets.iter().max()? + count,
                st.write,
            )?;
            // A common row stride permits sharing one index register
            // across all loads and stores, including aliased streams.
            if i == 0 {
                stride = offsets[1].wrapping_sub(offsets[0]);
            }
            for (r, k) in offsets.into_iter().enumerate() {
                if r > 0 && k.wrapping_sub(offsets[r - 1]) != stride {
                    return None;
                }
                ranges[i][r] = data.add(k * 8) as usize;
            }
            views.add(i).write([
                data.add(offsets[0] * 8),
                indices.add(offsets[0] * 4),
                entries,
            ]);
        }
        views
            .add(g.streams.len())
            .cast::<usize>()
            .write(stride.wrapping_sub(SKEW));
        // At time column + SKEW*row, lanes execute in increasing row
        // order. Reject any overlap where a later row could get ahead
        // of an earlier conflicting access. Actual addresses cover aliases.
        for (i, st) in g.streams.iter().enumerate() {
            if !st.write {
                continue;
            }
            for r in 0..LANES {
                let p = ranges[i][r];
                for seed in &seeds[..reads] {
                    for &q in &seed[r + 1..] {
                        if q.wrapping_sub(p) < count * 8 {
                            return None;
                        }
                    }
                }
            }
            // With equal strides only the row distance matters. Check
            // both directions since the write can be in either row.
            for other in &ranges[..g.streams.len()] {
                for d in 1..LANES {
                    for delta in [
                        other[d].wrapping_sub(ranges[i][0]),
                        ranges[i][d].wrapping_sub(other[0]),
                    ] {
                        if delta < count * 8 && delta > d * SKEW * 8 {
                            return None;
                        }
                    }
                }
            }
        }
        let seeds = views
            .add(g.streams.len())
            .cast::<usize>()
            .add(1)
            .cast::<Row>();
        for (i, &s) in self.carried.iter().enumerate() {
            seeds.add(i).write(vals[local(s)]);
        }
        // No exit or user code after this point. Commit final induction
        // values now; generated code writes back the last lane's scalars.
        for (i, &s) in self.locals.iter().enumerate() {
            let v = if i == 0 {
                (start + LANES) as f64
            } else if g.increments.contains(&s) {
                vals[i][LANES - 1] + count as f64
            } else {
                vals[i][LANES - 1]
            };
            ctx.slots.add(s as usize).write(Value::Num(v));
        }
        #[cfg(test)]
        GROUPS.set(GROUPS.get() + 1);
        Some(count)
    }

    pub(super) fn emit(self, a: &mut Asm, layout: &JitLayout, head: usize, pins: &mut Pins) {
        let pin = Box::new(Guards::Jam(self));
        let Guards::Jam(nest) = &*pin else {
            unreachable!()
        };
        let plan = &nest.inner;
        let g = &plan.guards;
        let base = g.streams.len() * std::mem::size_of::<View>() + 8;
        let size =
            (base + nest.carried.len() * std::mem::size_of::<Row>()).next_multiple_of(16) as u32;
        let miss = a.label();
        super::setup(a, &pin, size, miss);
        let invariants: Vec<_> = g
            .scalars
            .iter()
            .filter(|s| !nest.carried.contains(s))
            .take((8 - plan.peak) as usize)
            .copied()
            .collect();
        for (i, &s) in invariants.iter().enumerate() {
            super::load(a, plan.peak + i as u8, s);
        }
        for i in 0..nest.carried.len() * LANES {
            a.bytes(&[0xf2, 0x44, 0x0f, 0x10, 0x84 | (i as u8) << 3, 0x24]);
            a.bytes(&((base + i * 8) as u32).to_le_bytes());
        }
        // Save the callee-saved registers we borrow, after setup
        // succeeded. No calls, exits or safepoints until restoration.
        a.bytes(&[0x53, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56]);
        let pointer = |a: &mut Asm, reg: u8, i, word| {
            a.bytes(&[0x48 | ((reg >> 3) << 2), 0x8b, 0x84 | (reg & 7) << 3, 0x24]);
            a.bytes(&super::view(32, i, word));
        };
        pointer(a, 11, g.streams.len(), 0);
        for (i, &reg) in BASES[..g.streams.len()].iter().enumerate() {
            pointer(a, reg, i, 0);
        }
        let output = g.streams.iter().position(|s| s.write);
        if let Some(i) = output {
            pointer(a, 12, i, 1);
            pointer(a, 13, i, 2);
        }
        a.bytes(&[0x45, 0x31, 0xd2]); // r10 = time
        let repeat = a.label();
        a.bind(repeat);
        a.bytes(&[0x4d, 0x89, 0xd1]); // r9 = index
        for r in 0..LANES {
            let skip = a.label();
            if r != 0 {
                a.bytes(&[0x4d, 0x01, 0xd9]);
            } // add skew-adjusted stride
            a.bytes(&[
                0x49,
                0x8d,
                0x42,
                (-(r as i8) * SKEW as i8) as u8,
                0x4c,
                0x39,
                0xc0,
            ]);
            a.jcc(0x83, skip);
            let home = |s| {
                nest.carried
                    .iter()
                    .position(|&slot| s == slot)
                    .map(|i| (i * LANES + r) as u8)
            };
            for inst in &plan.code {
                match *inst {
                    Inst::Load(dst, s) => {
                        if let Some(src) = home(s) {
                            a.bytes(&[0x66, 0x41, 0x0f, 0x28, 0xc0 | dst << 3 | src]);
                        } else if let Some(i) = invariants.iter().position(|&v| v == s) {
                            a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | dst << 3 | (plan.peak + i as u8)]);
                        } else {
                            super::load(a, dst, s);
                        }
                    }
                    Inst::Save(src, s) => {
                        a.bytes(&[0x66, 0x44, 0x0f, 0x28, 0xc0 | home(s).unwrap() << 3 | src])
                    }
                    Inst::Read(dst, i) => {
                        let reg = BASES[i];
                        a.bytes(&[
                            0xf2,
                            0x42 | (reg >> 3),
                            0x0f,
                            0x10,
                            0x04 | dst << 3,
                            0xc8 | (reg & 7),
                        ]);
                    }
                    Inst::Write(src, i) => {
                        super::canonicalize(a, src);
                        if Some(i) == output {
                            let reg = BASES[i];
                            a.bytes(&[0x4a | (reg >> 3), 0x89, 0x14, 0xc8 | (reg & 7)]); // mirror[index]
                            a.bytes(&[0x43, 0x8b, 0x04, 0x8c]); // eax = slots[index]
                            a.bytes(&[0x48, 0x69, 0xc0]);
                            a.bytes(&(layout.entry_size as u32).to_le_bytes());
                            a.bytes(&[0x49, 0x89, 0x94, 0x05]); // [r13 + rax + entry_value]
                            a.bytes(&(layout.entry_value as u32).to_le_bytes());
                        } else {
                            super::write(a, layout, 32, i);
                        }
                    }
                    Inst::Constant(dst, bits) => super::super::numeric_loop::constant(a, dst, bits),
                    Inst::Binary(dst, op) => {
                        a.bytes(&[0xf2, 0x0f, op, 0xc0 | dst << 3 | (dst + 1)])
                    }
                    Inst::Bitwise(..) => unreachable!(),
                }
            }
            a.bind(skip);
        }
        a.bytes(&[
            0x49,
            0xff,
            0xc2,
            0x49,
            0x8d,
            0x42,
            (-(((LANES - 1) * SKEW) as i8)) as u8,
            0x4c,
            0x39,
            0xc0,
        ]); // compare next time minus skew with count
        a.jcc(0x8c, repeat);
        a.bytes(&[0x41, 0x5e, 0x41, 0x5d, 0x41, 0x5c, 0x5b]);
        for (i, &s) in nest.carried.iter().enumerate() {
            let src = ((i + 1) * LANES - 1) as u8;
            a.bytes(&[0xf2, 0x45, 0x0f, 0x11, 0x87 | src << 3]);
            a.bytes(&(i32::from(s) * 16 + 8).to_le_bytes());
        }
        a.bytes(&[0x48, 0x81, 0xc4]);
        a.bytes(&size.to_le_bytes());
        a.jmp(head);
        a.bind(miss);
        a.bytes(&[0x48, 0x81, 0xc4]);
        a.bytes(&size.to_le_bytes());
        pins.push(pin);
    }
}

#[cfg(test)]
thread_local! {static GROUPS:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};}

#[test]
fn interleaves_row_filters_and_rejects_overlapping_writes() {
    use crate::{bytecode::Tier, Completion, Engine};
    let run = |tier, args: &str| {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let program = format!(
            r#"
            function filter(x,y,rows,n,stride,alpha) {{
                for (var r=0;r<rows;r++) {{
                    var k=r*stride;
                    var v=x[k];
                    for(var i=0;i<n;i++) {{
                        v=v*alpha+x[k];
                        y[k]=v;
                        ++k;
                    }}
                }}
                return [i,k,r,v,y.join(',')].join('/');
            }}
            var a=[],b=[];
            for(var j=0;j<512;j++){{a.push(j%11);b.push(0);}}
            filter({args});
        "#
        );
        let Completion::Value(v) = engine.eval(&program, false).unwrap() else {
            panic!()
        };
        v
    };
    for (args, groups) in [
        ("a,b,9,45,52,.25", 2), // remainder executes normally
        ("a,a,8,45,52,.25", 2), // alias, disjoint rows
        ("a,b,8,45,10,.25", 0), // write/write conflict
        ("a,a,8,45,1,.25", 0),  // earlier write changes a later seed
    ] {
        GROUPS.set(0);
        assert_eq!(run(Tier::Jit, args), run(Tier::Interp, args));
        assert_eq!(GROUPS.get(), groups, "{args}");
    }
}

#[test]
fn multiple_recurrences_and_streams_match_interpreter() {
    use crate::{bytecode::Tier, Completion, Engine};
    let run = |tier| {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let Completion::Value(v) = engine
            .eval(
                r#"
            function stats(x,y,z,n) {
                for (var r=1;r<=8;r++) {
                    var offset=r*n;
                    var total=0, energy=1;
                    for (var c=1;c<=n;c++) {
                        total+=x[offset];
                        energy+=x[offset]*x[offset];
                        y[offset]=total;
                        z[offset]=energy/total;
                        ++offset;
                    }
                }
                return [r,c,offset,total,energy,y.join(','),z.join(',')].join('/');
            }
            var a=[],b=[],d=[];
            for(var j=0;j<400;j++){a.push(j%11);b.push(0);d.push(0);}
            stats(a,b,d,40);
        "#,
                false,
            )
            .unwrap()
        else {
            panic!()
        };
        v
    };
    GROUPS.set(0);
    assert_eq!(run(Tier::Jit), run(Tier::Interp));
    assert_eq!(GROUPS.get(), 2);
}
