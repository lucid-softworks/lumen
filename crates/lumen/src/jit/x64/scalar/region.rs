//! Backedge-only continuation for control flow between numeric expressions.
//! External branches still enter the ordinary body. Internal edges preserve
//! only the preheader's guarded views and one numeric entry point. Unsupported
//! operations, user calls, polling and misses permanently leave this entry
//! until another ordinary backedge. Each statement commits in program order.
use super::{calls, owner, views::Views, Asm, Op, Source};
use crate::{interpreter::InterpLayout, value::JitLayout};

pub(in super::super) struct Region {
    pub(super) views: Views,
    pub(super) callee: Option<u32>,
    pub(super) inline: Option<super::leaf::Leaf>,
    head: usize,
    labels: Vec<Option<usize>>,
}

impl Region {
    pub(super) fn target(&self, pc: usize, pcs: &[usize]) -> usize {
        self.labels
            .get(pc.wrapping_sub(self.head))
            .copied()
            .flatten()
            .unwrap_or(pcs[pc])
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
    if cfg!(windows) || jump <= head || jump - head > 1024 || !interp.valid {
        return false;
    }
    let ops = source.jit_ops();
    // Require repeated accesses and at least one internal branch. The
    // straight-line loop compiler handles smaller load/store transactions.
    let mut views = Vec::new();
    let mut count = 0;
    let mut branches = 0;
    let mut callee = None;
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
            Op::LoadNameForCall(name, _) if callee.is_none() => {
                // A single argument with no embedded calls lets us identify
                // its call site without inferring anything about its result.
                if let Some([Op::LoadLocal(_) | Op::Const(_), Op::CallWithThis(1, _)]) =
                    ops.get(pc + 1..pc + 3)
                {
                    let cache = source.site(pc + 2).cache;
                    if cache != 0 {
                        callee = Some((name, source.site(pc).cache, cache, pc + 2));
                    }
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
        callee: None,
        inline: None,
        head,
        labels: leaders[head..=jump]
            .iter()
            .map(|&leader| leader.then(|| a.label()))
            .collect(),
    };
    for (name, binding, kind) in views {
        region
            .views
            .guard(a, layout, name, binding, kind, borrow, pcs[head]);
    }
    if let Some((name, binding, cache, site)) = callee {
        owner(a, binding, borrow, pcs[head]);
        calls::resolve(a, layout, cache, pcs[head]);
        a.bytes(&[0x48, 0x89, 0xc6]); // rsi = JitCode, preserved by the register convention
        if let Some(leaf) = source.leaf(site) {
            leaf.guard(a, pcs[head]);
            region.inline = Some(leaf);
        }
        region.callee = Some(name);
    }

    let mut pc = head;
    let mut live = true;
    while pc <= jump {
        if let Some(label) = region.labels[pc - head] {
            a.bind(label);
            live = true;
        }
        if !live {
            pc += 1;
            continue;
        }
        match ops[pc] {
            Op::Jump(target) => {
                a.jmp(region.target(target as usize, pcs));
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
                a.jmp(pcs[pc]);
                live = false;
            }
        }
        pc += 1;
    }
    true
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
}
