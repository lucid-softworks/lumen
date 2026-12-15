//! A speculative i32 representation for branchy, integer-heavy loops.
//! Keep a private shadow frame below rsp. ebx identifies the exact slots
//! whose shadow is live. The ordinary frame is untouched until a side exit.
//! Only pure register calls can execute here. Every allocation, poll,
//! unsupported operation and exception first resumes the original body.
use super::super::{bitwise, calls, end};
use super::{Asm, Op, Region, Source};
use crate::{
    interpreter::InterpLayout,
    value::{JitLayout, TaKind},
};

const REG: [u8; 3] = [0, 2, 7]; // eax, edx, edi. ecx is scratch.

enum Action {
    Load(u16),
    Literal(i32),
    Binary(Op, bool),
    Immediate(Op, i32, bool),
    Read(usize, TaKind),
    Write(usize, TaKind),
    Store(u16),
    Call,
    Compare(Op, bool, usize),
    Jump(usize),
    Exit,
}
struct Group {
    start: usize,
    actions: Vec<Action>,
    calls: u8,
}
fn i32_const(x: f64) -> Option<i32> {
    let n = x as i32;
    (x.to_bits() == (n as f64).to_bits()).then_some(n)
}

fn expression(source: &Source<'_>, start: usize, last: usize, region: &Region) -> Option<Group> {
    use Action::*;
    let ops = source.jit_ops();
    let mut names = Vec::new();
    let mut actions = Vec::new();
    let mut depth = 0usize;
    let mut calls = 0;
    let mut pc = start;
    while pc <= last {
        let op = ops[pc];
        match op {
            Op::LoadLocal(s) if s < 32 => {
                actions.push(Load(s));
                depth += 1;
            }
            Op::LoadName(n, _) | Op::LoadNameForCall(n, _) => names.push(n),
            Op::Const(k) => {
                let mut x = f64::from_bits(source.jit_const_num(k)?);
                if matches!(ops[pc + 1], Op::Neg) {
                    pc += 1;
                    x = -x;
                }
                let next = ops[pc + 1];
                if bitwise(next) || matches!(next, Op::Add | Op::Sub) {
                    let val = if bitwise(next) {
                        crate::eval::to_int32(x)
                    } else {
                        i32_const(x)?
                    };
                    pc += 1;
                    actions.push(Immediate(next, val, truncated(ops, pc, last)));
                } else {
                    actions.push(Literal(i32_const(x)?));
                    depth += 1;
                }
            }
            Op::Add
            | Op::Sub
            | Op::BitAnd
            | Op::BitOr
            | Op::BitXor
            | Op::Shl
            | Op::Shr
            | Op::UShr => {
                depth = depth.checked_sub(1)?;
                actions.push(Binary(op, truncated(ops, pc, last)));
            }
            Op::GetElem | Op::SetElemDrop => {
                let name = names.pop()?;
                let (idx, &(_, kind)) = region
                    .views
                    .entries()
                    .iter()
                    .enumerate()
                    .find(|(_, v)| v.0 == name)?;
                if !matches!(
                    kind,
                    TaKind::U8 | TaKind::I8 | TaKind::U16 | TaKind::I16 | TaKind::I32 | TaKind::U32
                ) {
                    return None;
                }
                actions.push(if matches!(op, Op::GetElem) {
                    Read(idx, kind)
                } else {
                    Write(idx, kind)
                });
            }
            Op::StoreLocal(slot) if slot < 32 => actions.push(Store(slot)),
            Op::CallWithThis(1, _) if region.callee == names.pop() && depth == calls + 1 => {
                actions.push(Call);
                calls += 1;
            }
            Op::Lt
            | Op::Gt
            | Op::Le
            | Op::Ge
            | Op::EqEq
            | Op::StrictEq
            | Op::NotEq
            | Op::StrictNotEq => {
                let Op::JumpIfFalse(t) = ops[last] else {
                    return None;
                };
                actions.push(Compare(op, matches!(ops[pc + 1], Op::Not), t as usize));
                break;
            }
            _ => return None,
        }
        if depth > REG.len() {
            return None;
        }
        pc += 1;
    }
    if calls != 0 {
        // A call returns a double. Its only consumer here is a comparison.
        if !matches!(
            &actions[..],
            [
                Load(_) | Literal(_),
                Call,
                Load(_) | Literal(_),
                Call,
                Compare(..)
            ]
        ) {
            return None;
        }
    }
    Some(Group {
        start,
        actions,
        calls: calls as u8,
    })
}

// Both inputs are signed words. Their sum or difference is exact in
// binary64. We can use the low word if the next consumer truncates it.
fn truncated(ops: &[Op], pc: usize, last: usize) -> bool {
    pc + 2 < last && matches!(ops[pc + 1], Op::Const(_)) && bitwise(ops[pc + 2])
}

fn plan(
    source: &Source<'_>,
    head: usize,
    jump: usize,
    leaders: &[bool],
    region: &Region,
) -> Option<Vec<Group>> {
    let ops = source.jit_ops();
    let mut groups = Vec::new();
    let mut pc = head;
    let mut live = true;
    let mut reachable = vec![false; jump - head + 1];
    let mut back = false;
    let mut arithmetic = 0;
    while pc <= jump {
        live |= reachable[pc - head];
        if !live {
            pc += 1;
            continue;
        }
        let mut next = pc + 1;
        let mut group = Group {
            start: pc,
            actions: vec![],
            calls: 0,
        };
        match ops[pc] {
            Op::Jump(t) => {
                group.actions.push(Action::Jump(t as usize));
                live = false;
            }
            Op::Const(k)
                if pc < jump
                    && !leaders[next]
                    && matches!(ops[next], Op::JumpIfFalse(_))
                    && source.constant(k) == Some((3 | (1 << 8), 0)) =>
            {
                next += 1
            }
            _ => {
                let parsed = end(source, pc, true, true).and_then(|last| {
                    if last >= jump
                        || leaders[pc + 1..=last].iter().any(|&v| v)
                        || !matches!(
                            ops[last],
                            Op::StoreLocal(_) | Op::SetElemDrop | Op::JumpIfFalse(_)
                        )
                    {
                        return None;
                    }
                    let g = expression(source, pc, last, region)?;
                    next = last + 1;
                    Some(g)
                });
                if let Some(g) = parsed {
                    group = g;
                } else {
                    group.actions.push(Action::Exit);
                    live = false;
                }
            }
        }
        for action in &mut group.actions {
            match action {
                Action::Jump(t) | Action::Compare(_, _, t) => {
                    if *t > jump && matches!(ops.get(*t),Some(Op::Jump(to)) if *to as usize==head) {
                        *t = head;
                    }
                    if *t == head {
                        back = true;
                    } else if *t > pc && *t <= jump {
                        reachable[*t - head] = true;
                    } else if *t >= head && *t <= pc {
                        return None;
                    }
                }
                Action::Binary(op, _) | Action::Immediate(op, _, _) if bitwise(*op) => {
                    arithmetic += 1
                }
                _ => {}
            }
        }
        groups.push(group);
        pc = next;
    }
    (back && arithmetic >= 4).then_some(groups)
}

fn arithmetic(a: &mut Asm, op: Op, reg: u8, rhs: u8, imm: Option<i32>, wrap: bool, miss: usize) {
    let code = match op {
        Op::Add => 0,
        Op::Sub => 5,
        Op::BitOr => 1,
        Op::BitAnd => 4,
        Op::BitXor => 6,
        Op::Shl | Op::Shr | Op::UShr => {
            let kind = match op {
                Op::Shl => 4,
                Op::Shr => 7,
                _ => 5,
            };
            let rm = 0xc0 | kind << 3 | reg;
            if let Some(n) = imm {
                if n & 31 != 0 {
                    a.bytes(&[0xc1, rm, n as u8 & 31]);
                }
            } else {
                a.bytes(&[0x89, 0xc1 | rhs << 3, 0xd3, rm]);
            }
            if matches!(op, Op::UShr) && !wrap && imm.is_none_or(|n| n & 31 == 0) {
                a.bytes(&[0x85, 0xc0 | reg << 3 | reg]);
                a.jcc(0x88, miss);
            }
            return;
        }
        _ => unreachable!(),
    };
    if let Some(n) = imm {
        if (n == 0 && matches!(op, Op::BitOr | Op::BitXor | Op::Add | Op::Sub))
            || (n == -1 && matches!(op, Op::BitAnd))
        {
            return;
        }
        let rm = 0xc0 | code << 3 | reg;
        if i8::try_from(n).is_ok() {
            a.bytes(&[0x83, rm, n as u8]);
        } else {
            a.bytes(&[0x81, rm]);
            a.bytes(&n.to_le_bytes());
        }
    } else {
        a.bytes(&[code << 3 | 1, 0xc0 | rhs << 3 | reg]);
    }
    if !wrap && matches!(op, Op::Add | Op::Sub) {
        a.jcc(0x80, miss);
    }
}

fn element(a: &mut Asm, idx: usize, kind: TaKind, reg: u8, write: bool, hot: bool, miss: usize) {
    use TaKind::*;
    // Every expression register has been defined by a 32-bit write.
    // The preheader bounds lengths by i32::MAX so even negative indices
    // fail the unsigned check.
    if hot {
        a.bytes(&[0x44, 0x39, 0xe8 | reg]); // cmp index,r13d
        a.jcc(0x83, miss);
    } else {
        a.bytes(&[0x66, 0x4c, 0x0f, 0x7e, 0xc1 | (idx as u8) << 3]);
        a.bytes(&[0x3b, 0x41 | reg << 3, 16]);
        a.jcc(0x83, miss);
        a.bytes(&[0x48, 0x8b, 0x49, 8]);
    }
    let scale = match kind {
        I8 | U8 => 0,
        I16 | U16 => 1,
        _ => 2,
    };
    let sib = scale << 6 | reg << 3 | if hot { 6 } else { 1 };
    if write && scale == 1 {
        a.bytes(&[0x66]);
    }
    if hot {
        a.bytes(&[0x41]);
    } // r14 base
    if write {
        match kind {
            I8 | U8 => a.bytes(&[0x88, 0x14, sib]),
            _ => a.bytes(&[0x89, 0x14, sib]),
        }
    } else {
        match kind {
            I8 => a.bytes(&[0x0f, 0xbe]),
            U8 => a.bytes(&[0x0f, 0xb6]),
            I16 => a.bytes(&[0x0f, 0xbf]),
            U16 => a.bytes(&[0x0f, 0xb7]),
            _ => a.bytes(&[0x8b]),
        }
        a.bytes(&[4 | reg << 3, sib]);
        if kind == U32 {
            a.bytes(&[0x85, 0xc0 | reg << 3 | reg]);
            a.jcc(0x88, miss);
        }
    }
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    pcs: &[usize],
    head: usize,
    jump: usize,
    layout: &JitLayout,
    leaders: &[bool],
    interp: &InterpLayout,
    region: &Region,
    facts: &[u64],
) {
    if interp.depth > i32::MAX as usize || interp.gc_tick > i32::MAX as usize {
        return;
    }
    let Some(groups) = plan(source, head, jump, leaders, region) else {
        return;
    };
    let mut frequency = [0usize; 32];
    let mut accesses = [0usize; 8];
    for g in &groups {
        for op in &g.actions {
            if let Action::Load(s) | Action::Store(s) = *op {
                frequency[s as usize] += 1;
            } else if let Action::Read(i, _) | Action::Write(i, _) = *op {
                accesses[i] += 1;
            }
        }
    }
    // The checked integer leaves reserve r8d, r9d and r10d. Do not rely
    // on their contents across an out-of-line call.
    let mut slots: Vec<_> = (0..32).filter(|&s| frequency[s] >= 4).collect();
    slots.sort_unstable_by_key(|&s| std::cmp::Reverse(frequency[s]));
    let external = region.inline.is_none() && groups.iter().any(|g| g.calls != 0);
    slots.truncate(if external { 0 } else { 3 });
    let hot = (0..accesses.len())
        .filter(|&i| !external && accesses[i] >= 4)
        .max_by_key(|&i| accesses[i]);
    let home = |s: usize| slots.iter().position(|&v| v == s).map(|r| r as u8);
    let store = |a: &mut Asm, s: usize| {
        if let Some(r) = home(s) {
            a.bytes(&[0x41, 0x89, 0xc0 | r]);
        } else {
            a.bytes(&[0x89, 0x44, 0x24, (s * 4) as u8]);
        }
    };
    let mut inputs = 0u32;
    let mut written = 0u32;
    for g in &groups {
        for action in &g.actions {
            match *action {
                Action::Load(s) if written & (1 << s) == 0 => inputs |= 1 << s,
                Action::Store(s) => written |= 1 << s,
                _ => {}
            }
        }
    }
    let fallback = a.label();
    for i in 0..region.views.entries().len() {
        a.bytes(&[0x66, 0x4c, 0x0f, 0x7e, 0xc1 | (i as u8) << 3]);
        a.bytes(&[0x48, 0x81, 0x79, 16]);
        a.bytes(&i32::MAX.to_le_bytes());
        a.jcc(0x87, fallback);
    }
    // Preserve stack alignment for the internal leaf convention.
    // Keep the most frequently used descriptor's length and data in
    // r13d/r14. Take over these registers only in a call-free body. The
    // entry may still reject before the first iteration, so both epilogues
    // restore the original operand stack register and helper table.
    if let Some(i) = hot {
        a.bytes(&[0x41, 0x55, 0x41, 0x56]);
        a.bytes(&[0x66, 0x4c, 0x0f, 0x7e, 0xc1 | (i as u8) << 3]);
        a.bytes(&[0x4c, 0x8b, 0x69, 16, 0x4c, 0x8b, 0x71, 8]);
    }
    a.bytes(&[0x53, 0x48, 0x81, 0xec]);
    a.bytes(&136u32.to_le_bytes());
    a.bytes(&[0xbb]);
    a.bytes(&inputs.to_le_bytes());
    let reject = a.label();
    for s in 0..32 {
        let off = s * 16;
        if inputs & (1 << s) != 0 {
            a.mem(&[0x41, 0x80], 0xbf, off);
            a.bytes(&[4]);
            a.jcc(0x85, reject);
            a.mem(&[0xf2, 0x41, 0x0f, 0x2c], 0x87, off + 8);
            a.bytes(&[0xf2, 0x0f, 0x2a, 0xc0, 0x66, 0x48, 0x0f, 0x7e, 0xc1]);
            a.mem(&[0x49, 0x39], 0x8f, off + 8);
            a.jcc(0x85, reject); // also rejects -0
            store(a, s as usize);
        } else if written & (1 << s) != 0 {
            a.mem(&[0x41, 0x80], 0xbf, off);
            a.bytes(&[5]);
            a.jcc(0x83, reject);
        }
    }
    let labels: Vec<_> = (head..=jump).map(|_| a.label()).collect();
    let mut exits = Vec::new();
    const ANY: (i32, i32) = (i32::MIN, i32::MAX);
    let mut ranges = [ANY; 32];
    let mut prev = None;
    for g in groups {
        let pc = g.start;
        a.bind(labels[pc - head]);
        if leaders[pc] {
            ranges.fill(ANY);
            prev = None;
        }
        let prior = prev.take();
        let forward = if g.calls != 0 {
            region.inline.as_ref().is_some_and(|leaf| {
                g.actions.iter().all(|op| match *op {
                    Action::Load(s) => leaf.forwards(ranges[s as usize]),
                    Action::Literal(n) => leaf.forwards((n, n)),
                    _ => true,
                })
            })
        } else {
            false
        };
        if let [expr @ .., Action::Store(s)] = &g.actions[..] {
            prev = Some(*s);
            ranges[*s as usize] = match expr.last().unwrap() {
                Action::Read(_, k) => match k {
                    TaKind::U8 => (0, u8::MAX as i32),
                    TaKind::U16 => (0, u16::MAX as i32),
                    TaKind::U32 => (0, i32::MAX),
                    TaKind::I8 => (-128, 127),
                    TaKind::I16 => (-32768, 32767),
                    _ => ANY,
                },
                Action::Immediate(Op::BitAnd, n, _) if *n >= 0 => (0, *n),
                Action::Immediate(Op::UShr, _, _) => (0, i32::MAX),
                Action::Load(slot) => ranges[*slot as usize],
                Action::Literal(n) => (*n, *n),
                _ => ANY,
            };
        }
        let miss = a.label();
        exits.push((miss, pcs[pc]));
        let proven = inputs | facts[pc - head] as u32;
        calls::poll(a, interp, g.calls, miss);
        let mut depth = 0usize;
        for action in g.actions {
            use Action::*;
            match action {
                Load(s) => {
                    if proven & (1 << s) == 0 {
                        a.bytes(&[0x0f, 0xba, 0xe3, s as u8]);
                        a.jcc(0x83, miss);
                    }
                    if depth != 0 || prior != Some(s) || g.calls != 0 {
                        if let Some(r) = home(s as usize) {
                            a.bytes(&[0x44, 0x89, 0xc0 | r << 3 | REG[depth]]);
                        } else {
                            a.bytes(&[0x8b, 0x44 | REG[depth] << 3, 0x24, (s * 4) as u8]);
                        }
                    }
                    depth += 1;
                }
                Literal(n) => {
                    a.bytes(&[0xb8 | REG[depth]]);
                    a.bytes(&n.to_le_bytes());
                    depth += 1;
                }
                Binary(op, wrap) => {
                    depth -= 1;
                    arithmetic(a, op, REG[depth - 1], REG[depth], None, wrap, miss);
                }
                Immediate(op, n, wrap) => arithmetic(a, op, REG[depth - 1], 0, Some(n), wrap, miss),
                Read(i, k) => element(a, i, k, REG[depth - 1], false, hot == Some(i), miss),
                Write(i, k) => element(a, i, k, 0, true, hot == Some(i), miss),
                Store(s) => {
                    store(a, s as usize);
                    if proven & (1 << s) == 0 {
                        a.bytes(&[0x0f, 0xba, 0xeb, s as u8]);
                    }
                }
                Call if forward => {}
                Call => {
                    let d = depth as u8 - 1;
                    a.bytes(&[0xf2, 0x0f, 0x2a, 0xc0 | d << 3 | REG[d as usize]]);
                    if let Some(leaf) = region.inline.as_ref() {
                        leaf.emit(a, d, miss);
                    } else {
                        calls::invoke(a, layout, 0, d, true, miss);
                    }
                }
                Jump(t) | Compare(_, _, t) => {
                    let target = if t >= head && t <= jump {
                        labels[t - head]
                    } else {
                        let label = a.label();
                        exits.push((label, pcs[t]));
                        label
                    };
                    if let Compare(op, neg, _) = action {
                        calls::commit(a, interp, g.calls);
                        if g.calls != 0 && !forward {
                            let to = if neg { a.label() } else { target };
                            super::super::super::numeric_call::branches::branch(a, op, 2, to);
                            if neg {
                                a.jmp(target);
                                a.bind(to);
                            }
                        } else {
                            a.bytes(&[0x39, 0xd0]); // cmp eax, edx
                            let cc = match op {
                                Op::Lt => 0x8d,
                                Op::Le => 0x8f,
                                Op::Gt => 0x8e,
                                Op::Ge => 0x8c,
                                Op::EqEq | Op::StrictEq => 0x85,
                                _ => 0x84,
                            };
                            a.jcc(cc ^ u8::from(neg), target);
                        }
                    } else {
                        a.jmp(target);
                    }
                }
                Exit => a.jmp(miss),
            }
        }
    }
    let spill = a.label();
    for (label, dest) in exits {
        a.bind(label);
        a.bytes(&[0x4c, 0x8d, 0x1d]);
        a.rel32(dest);
        a.jmp(spill);
    }
    a.bind(spill);
    for (r, &s) in slots.iter().enumerate() {
        if written & (1 << s) != 0 {
            a.bytes(&[0x44, 0x89, 0x44 | (r as u8) << 3, 0x24, (s * 4) as u8]);
        }
    }
    a.bytes(&[0x81, 0xe3]);
    a.bytes(&written.to_le_bytes());
    let done = a.label();
    a.jcc(0x84, done);
    let repeat = a.label();
    a.bind(repeat);
    a.bytes(&[0x0f, 0xbc, 0xcb]); // bsf ecx, ebx
    a.bytes(&[0xf2, 0x0f, 0x2a, 0x04, 0x8c]); // cvtsi2sd xmm0,[rsp+rcx*4]
    a.bytes(&[0xc1, 0xe1, 4]); // value offset
    a.bytes(&[0x49, 0xc7, 0x04, 0x0f, 4, 0, 0, 0]);
    a.bytes(&[0xf2, 0x41, 0x0f, 0x11, 0x44, 0x0f, 8]);
    a.bytes(&[0x8d, 0x43, 0xff, 0x21, 0xc3]); // ebx &= ebx-1
    a.jcc(0x85, repeat);
    a.bind(done);
    a.bytes(&[0x48, 0x81, 0xc4]);
    a.bytes(&136u32.to_le_bytes());
    a.bytes(&[0x5b]);
    if hot.is_some() {
        a.bytes(&[0x41, 0x5e, 0x41, 0x5d]);
    }
    a.bytes(&[0x41, 0xff, 0xe3]); // jmp r11
    a.bind(reject);
    a.bytes(&[0x48, 0x81, 0xc4]);
    a.bytes(&136u32.to_le_bytes());
    a.bytes(&[0x5b]);
    if hot.is_some() {
        a.bytes(&[0x41, 0x5e, 0x41, 0x5d]);
    }
    a.bind(fallback);
}

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    #[test]
    fn integer_loop_preserves_partial_writes_and_original_live_ins() {
        let source = r#"
            var a=new Int32Array(96), b=new Uint16Array(96), c=new Uint8Array(b.buffer);
            function reflect(x){ if(x<0) return 0-x; return x; }
            function run(n,x,y,k,offset) {
                var i=0,r=0,h=1,w=0,tmp;
                while (true) {
                    r=(r+a[i])|0;
                    var v=(x+y)|0;
                    w=x+y;
                    if (i<k) tmp=v;
                    if (i>k) w=w+tmp;
                    if (reflect(r)<reflect(v)) {
                        a[i]=r^y;
                        h=(h+y)|0;
                    } else {
                        b[i]=(v+r)|0;
                        h=(h-r)|0;
                    }
                    y=(y+h)|0;
                    c[(i<<1)+1]=h^v;
                    r=(r+b[i+offset])|0;
                    i=(i+1)|0;
                    if(i>=n) break;
                }
                return [r,v,w,h,tmp,y,i,a[2],b[0],c[3],Object.is(x,-0)].join(',');
            }
            for(var j=0;j<600;++j) run(50,j-40,j&31,15,0);
            var out=[];
            for(var x of [1, 0, -0, 2147483647, -2147483648, 1.25, Infinity, NaN, "5"]) {
                out.push(run(40,x,5,8,66),run(15,x,-3,-1,0));
            }
            var count=0;
            out.push(run(10,1,4,7,{valueOf(){++count;return 0;}}),count);
            var old=a;
            reflect=function(x){if(++count===16)a=new Int16Array(16);return x;};
            out.push(run(16,10,9,13,0),old[3],count);
            out.join('|')
        "#;
        let run = |tier| {
            let mut e = Engine::new();
            e.set_tier(tier);
            e.set_tier_threshold(8);
            match e.eval(source, false).unwrap() {
                Completion::Value(v) => v,
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        };
        let expected = run(Tier::Interp);
        assert!(expected.ends_with("|42"));
        assert_eq!(run(Tier::Jit), expected);
    }

    #[test]
    fn call_ranges_depend_on_current_view_and_function() {
        let source = r#"
            var src=new Uint16Array([0,65535,42,9,7,4,20,6]), dst=new Uint32Array(8);
            function nonnegative(x){ if(x>=0) return x; return 0-x; }
            function apply(n){
                var i=0,h=9;
                while(true){
                    var a=src[i],b=src[i^1];
                    if(nonnegative(a)<nonnegative(b)) h=(h+a)|0;
                    else h=(h-b)|0;
                    dst[i]=h^i;
                    i=(i+1)|0;
                    if(i>=n)break;
                }
                return h;
            }
            for(var j=0;j<500;++j)apply(8);
            function check(v){if(!v)throw Error("range");}
            check(apply(8)===9);
            var orig=src;
            src=new Int16Array(src.buffer);
            check(apply(8)===9 && dst[0]===9);
            src=orig;
            var log=[];
            nonnegative=new Proxy(nonnegative,{apply(f,self,args){
                log.push(args[0]); if(log.length===5)throw 11;
                return -args[0];
            }});
            try {apply(8);throw Error("missing throw");}catch(e){check(e===11);}
            check(log.join()==="0,65535,65535,0,42" && dst[0]===(9-65535>>>0));
            true
        "#;
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(8);
            match engine.eval(source, false).unwrap() {
                Completion::Value(v) => assert_eq!(v, "true", "{tier:?}"),
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        }
    }

    #[test]
    fn repeated_integer_access_handles_wide_offsets_and_late_exit() {
        let source = r#"
            var view=new Int16Array(48), log=[];
            function probe(i) {
                var j=i>>>0;
                var x=view[j];
                var y=view[j+1];
                var z=view[j-2];
                var w=view[j-2147483648];
                return [x,y,z,w].join(',');
            }
            function mutate(n, seed) {
                var i=1,h=seed;
                while (true) {
                    var x=view[i-1], y=view[i+1];
                    var z=(x^y)+h;
                    view[i]=z;
                    h=(view[i]+x)|0;
                    if(h<0)h=h^y;
                    view[i+1]=h^i;
                    i=(i+1)|0;
                    if(i>=n)break;
                }
                return [i,h,z,view[46],view[47]].join(',');
            }
            for(var j=0;j<400;++j){mutate(46,j);probe(j&31);}
            for(var seed of [0,1.5,2147483647,-2147483648,-0,NaN]) log.push(mutate(50,seed));
            for(var i of [-1,0,1,46,47,2147483648,4294967295])log.push(probe(i));
            view=new Uint8Array(16);
            log.push(mutate(20,15),probe(0));
            log.join('|')
        "#;
        let run = |tier| {
            let mut e = Engine::new();
            e.set_tier(tier);
            e.set_tier_threshold(8);
            match e.eval(source, false).unwrap() {
                Completion::Value(v) => v,
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        };
        assert_eq!(run(Tier::Jit), run(Tier::Interp));
    }
}
