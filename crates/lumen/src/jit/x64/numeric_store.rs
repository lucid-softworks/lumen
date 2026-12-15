//! Straight-line numeric regions with a side exit at each assignment.
//! Commit every write in source order. A later guard failure resumes at
//! the first bytecode of the failing statement, never an earlier store.
//! No calls, safepoints, final releases or structural changes are allowed.
use super::{
    emit_prop_receiver, numeric_call, numeric_loop, predicates, prop_probe_offsets, Asm, Op,
    PropRecv, Source,
};
use crate::value::{JitLayout, PROP_WRITABLE};

#[derive(Clone, Copy)]
enum Update {
    Root(PropRecv),
    Chain,
}

struct Plan {
    start: usize,
    end: usize,
    update: Option<Update>,
}

fn plan(source: &Source<'_>, pc: usize, continuation: bool) -> Option<Plan> {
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
            (pc + 2, Some(Update::Root(recv)), Some(*name))
        }
        [GetPropLocal(..) | GetPropThis(..), rest @ ..] => {
            let len = rest
                .iter()
                .take(7)
                .take_while(|op| matches!(op, GetProp(..)))
                .count();
            match &rest[len..] {
                [Dup, GetProp(name, _), ..] => (pc + len + 2, Some(Update::Chain), Some(*name)),
                _ => (pc, None, None),
            }
        }
        [LoadLocal(_) | Const(_), ..] => (pc, None, None),
        _ => return None,
    };
    let mut depth = 0;
    let mut arithmetic = 0;
    let mut fields = 0;
    let mut chain = false;
    // A separate bottom operand can be the destination object of
    // a normal assignment. It must be a complete, unconsumed chain.
    let mut receiver_end = None;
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
            Lt | Le | Gt | Ge | EqEq | StrictEq | NotEq | StrictNotEq
                if update.is_none() && depth == 2 && fields > 0 =>
            {
                let JumpIfFalse(target) = *ops.get(i + 1)? else {
                    return None;
                };
                if target as usize <= i + 1 || target as usize >= ops.len() {
                    return None;
                }
                return Some(Plan {
                    start,
                    end: i + 1,
                    update,
                });
            }
            StoreLocal(_)
                if update.is_none()
                    && depth == 1
                    && (fields > 0 || continuation)
                    && arithmetic > 0 =>
            {
                return Some(Plan {
                    start,
                    end: i,
                    update,
                });
            }
            SetPropLocalDrop(..) | SetPropThisDrop(..)
                if update.is_none()
                    && depth == 1
                    && (arithmetic > 0 || fields > 0)
                    && source.site(i).cache != 0 =>
            {
                return Some(Plan {
                    start,
                    end: i,
                    update,
                });
            }
            SetPropDrop(..) if update.is_none() && depth == 2 && source.site(i).cache != 0 => {
                return Some(Plan {
                    start: receiver_end?,
                    end: i,
                    update: None,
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
        if depth == 1 {
            receiver_end = if i == start && matches!(op, GetPropLocal(..) | GetPropThis(..))
                || receiver_end == Some(i) && matches!(op, GetProp(..))
            {
                Some(i + 1)
            } else {
                None
            };
        }
        if depth > 5 {
            return None;
        }
    }
    None
}

// A path identifies a scalar only until a store can change it. Reuse
// requires the same local or this and the exact sequence of property
// names. Longer paths simply decline value numbering.
#[derive(Clone, Copy, Eq, PartialEq)]
struct Path {
    root: Option<u16>,
    names: [u32; 3],
    len: usize,
}

impl Path {
    fn local(slot: u16) -> Self {
        Self {
            root: Some(slot),
            names: [0; 3],
            len: 0,
        }
    }

    fn field(ops: &[Op], i: usize, recv: PropRecv) -> Option<Self> {
        let root = match recv {
            PropRecv::Slot(s) => Some(s),
            PropRecv::This => None,
            _ => return None,
        };
        let mut names = [0; 3];
        names[0] = match ops[i] {
            Op::GetPropLocal(_, n, _) | Op::GetPropThis(n, _) | Op::GetProp(n, _) => n,
            _ => return None,
        };
        let mut len = 1;
        while let Some(Op::GetProp(n, _)) = ops.get(i + len) {
            *names.get_mut(len)? = *n;
            len += 1;
        }
        Some(Self { root, names, len })
    }
}

// XMM6..15 are volatile under the System V ABI. Windows preserves these
// registers, so keep its expression stack but disable cross-statement CSE.
#[derive(Default)]
struct Values {
    regs: [Option<Path>; 8],
    // xmm14..15 hold entries arrays of already checked root objects.
    // This is valid only in a region with no structural mutations and
    // no final releases. Each subsequent field still checks its flags.
    bases: [Option<Base>; 2],
}

#[derive(Clone, Copy)]
struct Base {
    root: Option<u16>,
    shape: u32,
    checked_slot: u32,
}

impl Values {
    fn field(
        &mut self,
        a: &mut Asm,
        layout: &JitLayout,
        st: crate::bytecode::IcState,
        recv: Option<PropRecv>,
        miss: usize,
        rest: &[Op],
    ) {
        let root = match recv {
            Some(PropRecv::Slot(s)) => Some(Some(s)),
            Some(PropRecv::This) => Some(None),
            _ => None,
        };
        if let Some(root) = root {
            if let Some(index) = self.bases.iter().position(|b| {
                b.is_some_and(|b| {
                    b.root == root && b.shape == st.recv_shape && b.checked_slot >= st.slot
                })
            }) {
                let offset = layout.entry_size * st.slot as usize;
                // The previous probe bounded this slot and its offsets.
                a.bytes(&[0x66, 0x4c, 0x0f, 0x7e, 0xf0 | (index as u8) << 3]); // rax=xmm14/15
                super::load_packed(
                    a,
                    (offset + layout.entry_accessor) as i32,
                    (offset + layout.entry_value) as i32,
                    miss,
                );
                return;
            }
        }
        if !super::emit_prop_word(a, layout, st, recv, miss) {
            a.jmp(miss);
            return;
        }
        let Some(root) = root else { return };
        if cfg!(windows)
            || !rest.iter().any(|op| match *op {
                Op::GetPropThis(..) => root.is_none(),
                Op::GetPropLocal(s, ..) => root == Some(s),
                _ => false,
            })
        {
            return;
        }
        if let Some(index) = self
            .bases
            .iter()
            .position(|b| b.is_none_or(|b| b.root == root))
        {
            a.bytes(&[0x66, 0x4c, 0x0f, 0x6e, 0xf0 | (index as u8) << 3]); // xmm14/15=rax
            self.bases[index] = Some(Base {
                root,
                shape: st.recv_shape,
                checked_slot: st.slot,
            });
        }
    }

    fn load(&self, a: &mut Asm, path: Path, dst: u8) -> bool {
        let Some(index) = self.regs.iter().position(|v| *v == Some(path)) else {
            return false;
        };
        let reg = index as u8 + 6;
        if reg >= 8 {
            a.bytes(&[0x41]);
        }
        a.bytes(&[0x0f, 0x28, 0xc0 | (dst << 3) | (reg & 7)]); // movaps
        true
    }

    fn remember(&mut self, a: &mut Asm, path: Path, src: u8, rest: &[Op]) {
        if cfg!(windows) {
            return;
        }
        // Only allocate for values with another possible use. False
        // positives cost a move, never a skipped guard on a different path.
        if !rest.iter().any(|op| match *op {
            Op::LoadLocal(s) => path.len == 0 && path.root == Some(s),
            Op::GetPropLocal(s, n, _) => {
                path.len != 0 && path.root == Some(s) && path.names[0] == n
            }
            Op::GetPropThis(n, _) => path.len != 0 && path.root.is_none() && path.names[0] == n,
            _ => false,
        }) {
            return;
        }
        let Some(index) = self.regs.iter().position(Option::is_none) else {
            return;
        };
        self.regs[index] = Some(path);
        let reg = index as u8 + 6;
        if reg >= 8 {
            a.bytes(&[0x44]);
        }
        a.bytes(&[0x0f, 0x28, 0xc0 | ((reg & 7) << 3) | src]);
    }

    fn invalidate(&mut self, changed: impl Fn(Path) -> bool) {
        for v in &mut self.regs {
            if v.is_some_and(&changed) {
                *v = None;
            }
        }
    }
}

// r10 is the borrowed receiver. Keep the destination in r8 until
// commit. RHS probes preserve it and cannot release object owners.
fn destination(a: &mut Asm, layout: &JitLayout, offsets: [i32; 11], cache: usize, miss: usize) {
    a.bytes(&[0x4d, 0x89, 0xd3]);
    numeric_call::own_entry_tag::<1>(a, layout, offsets, cache, layout.exotic_none_tag, miss);
    a.mem(&[0xf6], 0x80, offsets[8]);
    a.bytes(&[PROP_WRITABLE as u8]);
    a.jcc(0x84, miss);
    // An ordinary overwrite can only discard a numeric old value.
    a.mem(&[0xf2, 0x0f, 0x10], 0x88, offsets[9]);
    a.bytes(&[0x66, 0x0f, 0x2e, 0xc9]);
    a.jcc(0x8a, miss);
    a.bytes(&[0x49, 0x89, 0xc0]);
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &JitLayout,
    pcs: &[usize],
    pc: usize,
) -> Option<usize> {
    use Op::*;
    let first = plan(source, pc, false)?;
    let offsets = prop_probe_offsets(layout)?;
    if layout.entry_writable != layout.entry_accessor {
        return None;
    }
    let ops = source.jit_ops();
    pcs.get(first.end + 1)?;
    let mut region_end = first.end + 1;
    let mut plans = vec![first];
    while region_end - pc < 96 {
        let Some(next) = plan(source, region_end, true) else {
            break;
        };
        if next.end + 1 >= pcs.len() {
            break;
        }
        region_end = next.end + 1;
        plans.push(next);
    }
    let retry = a.label();
    let mut values = Values::default();
    let mut entry = pc;
    for Plan { start, end, update } in plans {
        let miss = if entry == pc { retry } else { pcs[entry] };
        let nested = update.is_none() && start > entry;
        if nested || matches!(update, Some(Update::Chain)) {
            let root = match ops[entry] {
                GetPropLocal(s, ..) => PropRecv::Slot(s),
                GetPropThis(..) => PropRecv::This,
                _ => unreachable!(),
            };
            // A compound target ends before Dup. Keep its borrowed
            // receiver in r10 for the writable old-value read below.
            let limit = if nested { start } else { start - 1 };
            super::field_copy::borrow_chain(a, source, layout, offsets, entry, limit, root, miss);
            predicates::unpack_object(a, miss);
            if nested {
                destination(a, layout, offsets, source.site(end).cache, miss);
            }
        }
        entry = end + 1;
        // xmm0..4 hold the numeric operand stack, xmm5 is scratch. r8
        // retains the writable entry across subsequent read-only probes.
        let mut d = 0u8;
        let mut read = None;
        let mut skip = start;
        let branch = matches!(ops[end], JumpIfFalse(_));
        let body_end = end - usize::from(branch);
        for i in start..body_end {
            if i < skip {
                continue;
            }
            match ops[i] {
                LoadLocal(s) => {
                    let path = Path::local(s);
                    if values.load(a, path, d) {
                        d += 1;
                        continue;
                    }
                    let off = i32::from(s) * 16;
                    a.mem(&[0x41, 0x80], 0xbf, off);
                    a.bytes(&[4]);
                    a.jcc(0x85, miss);
                    a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x87 | d << 3, off + 8);
                    values.remember(a, path, d, &ops[i + 1..region_end]);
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
                        _ if i == start => match update {
                            Some(Update::Root(r)) => Some(r),
                            Some(Update::Chain) => None,
                            None => unreachable!(),
                        },
                        _ => {
                            predicates::unpack_object(a, miss);
                            None
                        }
                    };
                    if let Some(r) = recv {
                        read = Path::field(ops, i, r);
                    }
                    if let Some(path) = read.filter(|_| recv.is_some()) {
                        if !(i == start && update.is_some()) && values.load(a, path, d) {
                            skip = i + path.len;
                            d += 1;
                            continue;
                        }
                    }
                    let site = source.site(i);
                    let writing = i == start && update.is_some();
                    let chained = matches!(ops[i + 1], GetProp(..));
                    if let Some(st) = site.preferred.filter(|s| !writing && s.depth == 0) {
                        values.field(a, layout, st, recv, miss, &ops[i + 1..region_end]);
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
                        if let Some(path) = read.take() {
                            values.remember(a, path, d, &ops[i + 1..region_end]);
                        }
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
        if let JumpIfFalse(target) = ops[end] {
            // Both sides are Numbers. Unordered results take the original
            // comparison, preserving JS NaN and inequality semantics.
            a.bytes(&[0x66, 0x0f, 0x2e, 0xc1]);
            a.jcc(0x8a, miss);
            a.jcc(
                super::numeric_call::false_cc(ops[body_end]),
                pcs[target as usize],
            );
        } else if let StoreLocal(s) = ops[end] {
            let off = i32::from(s) * 16;
            // A reused slot can hold the object just read. Once the RHS
            // is complete no borrowed pointers remain. Only decrement
            // shared Rc owners here. BigInt and final drops go to StoreLocal.
            let ready = a.label();
            a.mem(&[0x41, 0x80], 0xbf, off);
            a.bytes(&[5]);
            a.jcc(0x82, ready);
            a.jcc(0x84, miss);
            a.mem(&[0x4d, 0x8b], 0x87, off + 8);
            a.mem(&[0x49, 0x83], 0xb8, offsets[10]);
            a.bytes(&[1]);
            a.jcc(0x86, miss);
            a.mem(&[0x49, 0xff], 0x88, offsets[10]);
            a.bind(ready);
            a.mem(&[0x41, 0xc6], 0x87, off);
            a.bytes(&[4]);
            a.mem(&[0xf2, 0x41, 0x0f, 0x11], 0x87, off + 8);
            values.invalidate(|p| p.root == Some(s));
            for base in &mut values.bases {
                if base.is_some_and(|b| b.root == Some(s)) {
                    *base = None;
                }
            }
            values.remember(a, Path::local(s), 0, &ops[end + 1..region_end]);
        } else {
            let name = match ops[end] {
                SetPropLocalDrop(_, n, _)
                | SetPropThisDrop(n, _)
                | SetPropDrop(n, _)
                | AppendProp(n, _) => n,
                _ => unreachable!(),
            };
            if update.is_none() && !nested {
                let recv = match ops[end] {
                    SetPropLocalDrop(s, _, _) => PropRecv::Slot(s),
                    _ => PropRecv::This,
                };
                emit_prop_receiver(a, recv, miss);
                destination(a, layout, offsets, source.site(end).cache, miss);
            }
            // All roots may alias. A numeric store can change any path
            // through the same key, regardless of the receiver's identity.
            values.invalidate(|p| p.names[..p.len].contains(&name));
            if matches!(ops[end], AppendProp(..)) {
                a.bytes(&[0xf2, 0x0f, 0x58, 0xc1]);
            }
            // Packed stores require canonical NaN and a non-owning old value.
            a.bytes(&[0x66, 0x0f, 0x2e, 0xc0]);
            a.jcc(0x8a, miss);
            a.mem(&[0xf2, 0x41, 0x0f, 0x11], 0x80, offsets[9]);
        }
    }
    a.jmp(pcs[region_end]);
    a.bind(retry);
    Some(region_end)
}

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    #[test]
    fn warmed_fields_recheck_descriptors_and_new_roots() {
        let mut engine = Engine::new();
        engine.set_tier(Tier::Jit);
        engine.set_tier_threshold(2);
        let src = r#"
            function project(a,b) {
                var x = a.z * b.y + a.y * b.x;
                var y = a.x * b.z + b.x;
                return x + y;
            }
            let a = {x:2, y:3, z:4}, b = {x:7, y:8, z:9}, log = [];
            for(let i=0;i<500;i++)if(project(a,b)!==78)throw i;
            Object.defineProperty(a,'y',{get(){log.push('read');b.x=2;return 3}});
            log.push(project(a,b));
            delete a.x;
            Object.setPrototypeOf(a,{get x(){log.push('proto');throw 9}});
            try{project(a,b)}catch(e){log.push(e)}
            log.push(project({z:1,x:1,y:1},b));
            log.join(',')
        "#;
        match engine.eval(src, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "read,58,read,proto,9,21"),
            Completion::Throw { name, message } => panic!("{name}: {message}"),
        }
    }

    #[test]
    fn numeric_store_shared_slots_and_nested_updates() {
        check(
            r#"
            function step(a, v) {
                'use strict';
                v = v.x + v.y;
                a.pos.inner.x -= v * 2;
                a.pos.inner.y += v;
                return v;
            }
            let p={x:5,y:1}, a={pos:{inner:p}}, log=[];
            for(let i=0;i<300;i++){
                p.x=5;p.y=1;
                if(step(a,p)!==6 || p.x!==-7 || p.y!==7)throw i;
            }
            Object.defineProperty(p,'y',{get(){log.push('get');return 3},
                set(x){log.push(x)}});
            log.push(step(a,{x:1,y:2}),p.x);
            let saved=a.pos;
            Object.defineProperty(a,'pos',{get(){log.push('pos');return saved}});
            log.push(step(a,{x:4,y:5}),p.x);
            Object.freeze(p);
            try{step(a,{x:0,y:0})}catch(e){log.push(e.name)}
            log.join(',')
        "#,
            "get,6,3,-13,pos,pos,get,12,9,-31,pos,TypeError",
        );
    }

    #[test]
    fn numeric_store_nested_target_survives_rhs_reentry() {
        check(
            r#"
            function write(a,b,k) {
                'use strict';
                a.pos.x=b.pos.x*k;
                a.pos.y=b.pos.x+k;
            }
            let p={x:1,y:2},a={pos:p},b={pos:p},log=[];
            for(let i=0;i<300;i++){
                p.x=2;write(a,b,2);
                if(p.x!==4||p.y!==6)throw i;
            }
            b.pos={get x(){log.push("read");a.pos={x:0,y:1};return 5}};
            write(a,b,3);
            log.push(p.x,a.pos.y);
            Object.freeze(a.pos);
            try{write(a,b,3)}catch(e){log.push(e.name)}
            log.join(',')
        "#,
            "read,read,15,1,read,TypeError",
        );
    }

    #[test]
    fn numeric_store_exits_after_prior_commits_and_reloads_aliases() {
        check(
            r#"
            function step(a,b,k) {
                'use strict';
                let t=b.child.x*k;
                a.x+=t*k;
                a.y=b.child.x*k + t;
                t=a.y*b.child.x;
                a.z=t+b.late*k;
                return a.z;
            }
            let a={x:1,y:2,z:3},b={child:a,late:4},log=[];
            for(let i=0;i<500;i++){
                a.x=1;
                if(step(a,b,2)!==68)throw 'alias';
            }
            Object.defineProperty(b,'late',{get(){
                log.push(a.x,a.y);
                a.y=0;
                throw 33;
            }});
            a.x=2;
            try{step(a,b,2)}catch(e){log.push(e)}
            Object.defineProperty(a,'y',{writable:false});
            a.x=3;
            try{step(a,b,2)}catch(e){log.push(e.name,a.x)}
            log.join(',')
        "#,
            "10,24,33,TypeError,15",
        );
    }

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
