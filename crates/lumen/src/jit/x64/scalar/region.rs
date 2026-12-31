//! Backedge-only continuation for control flow between numeric expressions.
//! External branches enter the ordinary body. The integer version restores
//! all dirty slots on a miss before handing control back to the baseline.
//! Guarded views and a pure callee survive internal edges only. A poll,
//! observable call or unsupported operation exits at the current statement.
#[path = "integers.rs"]
mod integers;
#[cfg(not(windows))]
#[path = "sweeps.rs"]
mod sweeps;
use super::{calls, owner, views::Views, Asm, Op, Source};
use crate::{interpreter::InterpLayout, value::JitLayout};

pub(in super::super) struct Region {
    pub(super) views: Views,
    pub(super) numbers: Vec<u16>,
    pub(super) callee: Option<u32>,
    pub(super) inline: Option<super::leaf::Leaf>,
    promoted: Vec<u16>,
    exits: std::cell::RefCell<Vec<(usize, usize)>>,
    head: usize,
    labels: Vec<Option<usize>>,
}

impl Region {
    // XMM8 and up hold views from the bottom and frequently accessed
    // locals from the top. No external edge may bypass materialization.
    pub(super) fn register(&self, slot: u16) -> Option<u8> {
        self.promoted
            .iter()
            .position(|&s| s == slot)
            .map(|n| 7 - n as u8)
    }
    pub(super) fn exit(&self, a: &mut Asm, dest: usize) -> usize {
        if self.promoted.is_empty() {
            return dest;
        }
        let label = a.label();
        self.exits.borrow_mut().push((label, dest));
        label
    }
    pub(super) fn target(&self, a: &mut Asm, pc: usize, pcs: &[usize]) -> usize {
        self.labels
            .get(pc.wrapping_sub(self.head))
            .copied()
            .flatten()
            .unwrap_or_else(|| self.exit(a, pcs[pc]))
    }
}

pub(in super::super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    pcs: &[usize],
    head: usize,
    jump: usize,
    layout: &JitLayout,
    leaders: &[bool],
    interp: &InterpLayout,
    borrow: usize,
    reads: &mut Option<(usize, usize)>,
    stores: &mut Option<(usize, usize, usize, usize)>,
) -> bool {
    if jump <= head || jump - head > 1024 || !interp.valid {
        return false;
    }
    let ops = source.jit_ops();
    // Require repeated accesses and at least one internal branch. The
    // straight-line loop compiler handles smaller load/store transactions.
    let mut views = Vec::new();
    let mut count = 0;
    let mut branches = 0;
    let mut callee = None;
    let mut inline = None;
    let mut uses = Vec::<(u16, usize, bool)>::new();
    for pc in head..jump {
        match ops[pc] {
            Op::LoadName(name, _) => {
                let site = source.site(pc);
                if let Some(kind) = site.view {
                    count += 1;
                    if views.len() < 8 && !views.iter().any(|&(n, _, _)| n == name) {
                        views.push((name, site.cache, kind));
                    }
                }
            }
            Op::LoadNameForCall(name, _) if inline.is_none() => {
                // A single argument with no embedded calls lets us identify
                // its call site without inferring anything about its result.
                if let Some([Op::LoadLocal(_) | Op::Const(_), Op::CallWithThis(1, _)]) =
                    ops.get(pc + 1..pc + 3)
                {
                    let cache = source.site(pc + 2).cache;
                    if cache != 0 {
                        // The first syntactic call can be cold. Prefer a site
                        // with a pinned numeric body. The preheader still
                        // checks the current binding and the exact IC way.
                        let leaf = source.leaf(pc + 2);
                        if callee.is_none() || leaf.is_some() {
                            callee = Some((name, source.site(pc).cache, cache));
                            inline = leaf;
                        }
                    }
                }
            }
            Op::LoadLocal(slot) | Op::StoreLocal(slot) => {
                if let Some((_, count, _)) = uses.iter_mut().find(|(s, _, _)| *s == slot) {
                    *count += 1;
                } else if uses.len() < 32 {
                    uses.push((slot, 1, matches!(ops[pc], Op::LoadLocal(_))));
                }
            }
            Op::JumpIfFalse(_) => branches += 1,
            _ => {}
        }
    }
    if count < 4 || branches < 2 || views.is_empty() {
        return false;
    }
    let mut region = Region {
        views: Views::default(),
        numbers: Vec::new(),
        promoted: Vec::new(),
        exits: Default::default(),
        callee: None,
        inline: None,
        head,
        labels: leaders[head..=jump]
            .iter()
            .map(|&leader| leader.then(|| a.label()))
            .collect(),
    };
    // Every path through the continuation either stores a number or exits
    // before writing the slot. Check frequently used tags once per entry.
    uses.sort_unstable_by_key(|(_, count, _)| std::cmp::Reverse(*count));
    for (slot, count, read_first) in uses {
        if read_first && count >= 3 {
            a.mem(&[0x41, 0x80], 0xbf, i32::from(slot) * 16);
            a.bytes(&[4]);
            a.jcc(0x85, pcs[head]);
            region.numbers.push(slot);
            if count >= 5 && region.promoted.len() + views.len() < 8 {
                let reg = 7 - region.promoted.len() as u8;
                a.mem(
                    &[0xf2, 0x45, 0x0f, 0x10],
                    0x87 | reg << 3,
                    i32::from(slot) * 16 + 8,
                );
                region.promoted.push(slot);
            }
        }
    }
    for (name, binding, kind) in views {
        region
            .views
            .guard(a, layout, name, binding, kind, borrow, pcs[head]);
    }
    if let Some((name, binding, cache)) = callee {
        owner(a, binding, borrow, pcs[head]);
        calls::resolve(a, layout, cache, pcs[head]);
        a.bytes(&[0x48, 0x89, 0xc6]); // rsi = JitCode, preserved by the register convention
        if let Some(leaf) = inline {
            leaf.guard(a, pcs[head]);
            region.inline = Some(leaf);
        }
        region.callee = Some(name);
    }

    region.views.limit(8 - region.promoted.len());
    #[cfg(not(windows))]
    if sweeps::emit(a, source, pcs, head, jump, interp, &region).is_some() {
        return true;
    }
    let entry = region.numbers.clone();
    let facts = numeric_facts(&ops[head..=jump], head);
    integers::emit(
        a, source, pcs, head, jump, layout, leaders, interp, &region, &facts,
    );
    let mut pc = head;
    let mut live = true;
    while pc <= jump {
        if let Some(label) = region.labels[pc - head] {
            a.bind(label);
            region.numbers.clone_from(&entry);
            let mut mask = facts[pc - head];
            while mask != 0 {
                region.numbers.push(mask.trailing_zeros() as u16);
                mask &= mask - 1;
            }
            live = true;
        }
        if !live {
            pc += 1;
            continue;
        }
        match ops[pc] {
            Op::Jump(target) => {
                if target as usize <= pc {
                    let to_exit = region.exit(a, pcs[pc]);
                    a.bytes(&[0x49, 0x8b, 0x84, 0x24]);
                    a.bytes(&(crate::jit::JIT_CTX_INTERRUPT_OFF as u32).to_le_bytes());
                    a.bytes(&[0x80, 0x38, 0x00]);
                    a.jcc(0x85, to_exit);
                }
                let to = region.target(a, target as usize, pcs);
                a.jmp(to);
                live = false;
            }
            Op::Const(k)
                if pc < jump
                    && !leaders[pc + 1]
                    && matches!(ops[pc + 1], Op::JumpIfFalse(_))
                    && source.constant(k) == Some((3 | (1 << 8), 0)) =>
            {
                // A true literal's only consumer is this conditional.
                pc += 1;
            }
            _ => {
                if let Some(next) = super::emit(
                    a,
                    source,
                    pcs,
                    pc,
                    layout,
                    leaders,
                    interp,
                    borrow,
                    reads,
                    stores,
                    Some(&region),
                ) {
                    pc = next;
                    continue;
                }
                let exit = region.exit(a, pcs[pc]);
                a.jmp(exit);
                live = false;
            }
        }
        pc += 1;
    }
    if !region.promoted.is_empty() {
        let spill = a.label();
        for (label, dest) in region.exits.into_inner() {
            a.bind(label);
            a.bytes(&[0x4c, 0x8d, 0x1d]); // lea r11, [rip + dest]
            a.rel32(dest);
            a.jmp(spill);
        }
        a.bind(spill);
        for (i, slot) in region.promoted.into_iter().enumerate() {
            let reg = 7 - i as u8;
            a.mem(
                &[0xf2, 0x45, 0x0f, 0x11],
                0x87 | reg << 3,
                i32::from(slot) * 16 + 8,
            );
        }
        a.bytes(&[0x41, 0xff, 0xe3]); // jmp r11
    }
    true
}

// A successful load guards the type and every accepted store writes a
// Number. An unsupported opcode leaves the continuation. Intersect these
// proofs at forward joins. Reset at backedge targets to avoid assuming any
// facts from a previous iteration. Slots outside the bitmap keep their guards.
fn numeric_facts(ops: &[Op], head: usize) -> Vec<u64> {
    let mut incoming = vec![u64::MAX; ops.len()];
    incoming[0] = 0;
    for (i, op) in ops.iter().enumerate() {
        if let Op::Jump(t) | Op::JumpIfFalse(t) = *op {
            let to = (t as usize).wrapping_sub(head);
            if to <= i {
                incoming[to] = 0;
            }
        }
    }
    let mut live = 0;
    for (i, &op) in ops.iter().enumerate() {
        live &= incoming[i];
        incoming[i] = live;
        match op {
            Op::LoadLocal(s) | Op::StoreLocal(s) if s < 64 => live |= 1 << s,
            Op::Jump(t) | Op::JumpIfFalse(t) => {
                let to = (t as usize).wrapping_sub(head);
                if to > i && to < ops.len() {
                    incoming[to] &= live;
                }
                if matches!(op, Op::Jump(_)) {
                    live = u64::MAX;
                }
            }
            _ => {}
        }
    }
    incoming
}

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};
    #[test]
    fn conditional_loop_exits_preserve_effects() {
        let source = r#"
            var a=new Int32Array(128), b=new Float64Array(128), c=new Uint16Array(128);
            function adjust(v) { if (v<0) return 0-v; return v+2; }
            function accumulate(n,x) {
                var i=0, seed=x;
                while(true) {
                    var z=a[i]+x;
                    if (adjust(z) < adjust(b[i])) {
                        b[i]=z;
                        c[i]=a[i]+seed;
                    } else {
                        a[i]=b[i]+seed;
                    }
                    seed=(c[i]+seed)|0;
                    i=(i+1)|0;
                    if(i>=n) break;
                }
                return seed;
            }
            var hash=0;
            for(var k=0;k<700;++k) hash=(hash*9+accumulate(120,k-350))|0;
            var result = [hash,accumulate(130,1)];
            var log="",old=a;
            adjust=function(v){log+="c";if(log.length===5)a=new Float32Array(32);return v;};
            result.push(accumulate(6,210),log);
            c=new Proxy({},{get(o,k){log+="g"+k;return 1;},set(o,k,v){log+="s"+k;return true;}});
            result.push(accumulate(5,7),log);
            result.join("|")
        "#;
        let run = |tier| {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(8);
            match engine.eval(source, false).unwrap() {
                Completion::Value(v) => v,
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        };
        let expected = run(Tier::Interp);
        assert!(expected.contains("g0ccg1"));
        assert_eq!(run(Tier::Jit), expected);
    }

    #[test]
    fn spill_live_numbers_before_resuming_at_a_failed_access() {
        let source = r#"
            var p=new Int32Array(64), q=new Float64Array(64), r=new Uint8Array(64);
            function choose(x) { if (x < 2) return 1-x; return x*2; }
            function step(n,offset,w) {
                var a=2,b=13,c=7,d=w,e=-23,h=22,g=-2,i=0;
                while (true) {
                    a=(a+p[i])|0;
                    b=(b+a)|0;
                    c=(c+b)|0;
                    d=(d+c)|0;
                    e=(e+d)|0;
                    g=(g+h)|0;
                    p[i]=(g+e+b)|0;
                    if (choose(c)<choose(g)) {
                        h=(h+b)|0;
                        a=(a-h)|0;
                        q[i]=d+g;
                    } else {
                        b=(b-c)|0;
                        e=(e-b)|0;
                        q[i]=b-a;
                    }
                    r[i]=(h+e)|0;
                    d=(d+r[i]+q[i+offset])|0;
                    i=(i+1)|0;
                    if (i>=n) break;
                }
                return [a,b,c,d,e,h,g,i].join(',');
            }
            for (var k=0;k<600;++k) step(50,0,k);
            var log="", result=[step(50,28,33),step(64,0,91)];
            var key={valueOf(){log+="k";return 0;}};
            result.push(step(5,key,99),log);
            result.join('|')
        "#;
        let run = |tier| {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(8);
            match engine.eval(source, false).unwrap() {
                Completion::Value(v) => v,
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        };
        let expected = run(Tier::Interp);
        assert!(expected.ends_with("|kkkkk"));
        assert_eq!(run(Tier::Jit), expected);
    }

    #[test]
    fn join_requires_a_number_on_every_incoming_edge() {
        use super::{numeric_facts, Op::*};
        let facts = numeric_facts(
            &[
                LoadLocal(3),
                JumpIfFalse(15),
                StoreLocal(4),
                StoreLocal(5),
                Jump(16),
                StoreLocal(5),
                LoadLocal(4),
                Jump(10),
            ],
            10,
        );
        assert_eq!(facts[6], (1 << 3) | (1 << 5));
        assert_eq!(facts[0], 0);
        let nested = numeric_facts(
            &[
                LoadLocal(1),
                LoadLocal(2),
                LoadLocal(3),
                JumpIfFalse(11),
                Jump(10),
            ],
            10,
        );
        assert_eq!(nested[1], 0);
        assert_eq!(nested[3], (1 << 2) | (1 << 3));
    }

    #[test]
    fn cold_call_preceding_guarded_leaf_preserves_effects() {
        let source = r#"
            var src=new Uint16Array(64), dst=new Int32Array(64), effects=[];
            function first(x){effects.push(x);return -x;}
            function second(x){if(x>=0)return x;return 0-x;}
            function walk(n,m) {
                var i=1,acc=0;
                while(true) {
                    var x=src[i],y=src[i-1];
                    if(i===m){
                        if(first(x)<first(y))acc=(acc+52)|0;
                    }
                    if(second(x)>second(y))acc=(acc+x)|0;
                    else acc=(acc-y)|0;
                    dst[i]=acc^x;
                    src[i]=x+y;
                    i=(i+1)|0;
                    if(i>=n)break;
                }
                return acc;
            }
            for(var i=0;i<src.length;i++)src[i]=i*60113;
            for(var i=0;i<500;++i)walk(62,100);
            walk(63,7);
            var orig=second;
            second=function(x){effects.push(x);if(effects.length===12)throw 55;return 0-x;};
            try{walk(48,128);}catch(e){effects.push(e);}
            second=orig;
            first=new Proxy(second,{apply(f,r,args){
                effects.push(args[0]);src=new Int16Array(src.buffer);return f(args[0]);
            }});
            [walk(63,7),dst.join(),src.join(),effects.join()].join('|')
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
        assert!(expected.contains(",55,"));
        assert_eq!(run(Tier::Jit), expected);
    }
}
