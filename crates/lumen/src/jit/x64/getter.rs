//! Lower inlined property accessors as a chain of borrowed reads. The
//! bytecode inliner creates private, fresh slots for the arguments and
//! receiver. They need no homes when the entire body is a checked read
//! followed by its return jump. No side effects precede the last guard.
use super::{background::Guard, Asm, Op, PropRecv, Source};
use crate::{bytecode::IcState, value::JitLayout};

struct Step {
    method: IcState,
    target: Guard,
    field: IcState,
}

enum ResultKind {
    Field,
    Length,
    Element(u16),
    Selected {
        binding: usize,
        key: IcState,
        field: IcState,
    },
}

struct Plan {
    receiver: PropRecv,
    chain: Vec<Step>,
    result: ResultKind,
    exit: usize,
}

fn plan(source: &Source<'_>, pc: usize) -> Option<Plan> {
    let ops = source.jit_ops();
    let receiver = match ops[pc] {
        Op::LoadThis => PropRecv::This,
        Op::LoadLocal(s) => PropRecv::Slot(s),
        _ => return None,
    };
    let mut chain = Vec::new();
    let mut at = pc + 1;
    let mut returns = Vec::new();
    let mut argument = None;
    let mut parameter = None;
    let result = loop {
        if chain.len() >= 4 || !matches!(ops.get(at), Some(Op::GetMethod(..))) {
            return None;
        }
        let method = source.site(at).preferred?;
        at += 1;
        let arg = if let Some(Op::LoadLocal(s)) = ops.get(at) {
            at += 1;
            Some(*s)
        } else {
            None
        };
        if chain.is_empty() {
            argument = arg;
        } else if arg != parameter {
            return None;
        }
        let Op::InlineGuard(_, miss) = *ops.get(at)? else {
            return None;
        };
        let target = source.site(at).guard?;
        if target.argc != u16::from(arg.is_some())
            || !matches!(ops.get(miss as usize),Some(Op::CallWithThis(n,_)) if *n==target.argc)
        {
            return None;
        }
        returns.push(miss as usize + 1);
        at += 1;
        if arg.is_some() {
            let Op::StoreLocal(s) = *ops.get(at)? else {
                return None;
            };
            parameter = Some(s);
            at += 1;
        }
        let [Op::Pop, Op::StoreLocal(this), Op::GetPropLocal(s, _, _), ..] = ops.get(at..)? else {
            return None;
        };
        if this != s {
            return None;
        }
        let field = source.site(at + 2).preferred.filter(|st| st.depth == 0)?;
        chain.push(Step {
            method,
            target,
            field,
        });
        at += 3;
        match ops.get(at..)? {
            [Op::GetMethod(..), ..] => continue,
            [Op::LoadLocal(s), Op::GetElem, ..] if Some(*s) == parameter => {
                at += 2;
                break ResultKind::Element(argument?);
            }
            [Op::GetProp(..), ..] if argument.is_none() && source.site(at).length => {
                at += 1;
                break ResultKind::Length;
            }
            // return this.tag == Enum.Member ? this.a : this.b
            // Only specialize the equal arm. The other arm may never
            // have executed, so its cache need not be populated.
            [Op::LoadName(..), Op::GetProp(..), Op::EqEq | Op::StrictEq, Op::JumpIfFalse(other), Op::GetPropLocal(owner, ..), Op::Jump(join), Op::GetPropLocal(..), ..]
                if argument.is_none()
                    && owner == this
                    && *other as usize == at + 6
                    && *join as usize == at + 7 =>
            {
                let binding = source.site(at).cache;
                let key = source.site(at + 1).preferred?;
                let field = source.site(at + 4).preferred?;
                at += 7;
                break ResultKind::Selected {
                    binding,
                    key,
                    field,
                };
            }
            [Op::Jump(_), ..] if argument.is_none() => break ResultKind::Field,
            _ => return None,
        }
    };
    for exit in returns.into_iter().rev() {
        if !matches!(ops.get(at),Some(Op::Jump(t)) if *t as usize == exit && exit>at) {
            return None;
        }
        at = exit;
    }
    (at < ops.len()).then_some(Plan {
        receiver,
        chain,
        result,
        exit: at,
    })
}

pub(super) fn emit(
    a: &mut Asm,
    source: &Source<'_>,
    layout: &JitLayout,
    pcs: &[usize],
    pc: usize,
    element_stub: &mut Option<usize>,
    object_probe: Option<usize>,
) {
    let Some(plan) = plan(source, pc) else {
        return;
    };
    if super::prop_probe_offsets(layout).is_none() {
        return;
    }
    let miss = a.label();
    super::emit_prop_receiver(a, plan.receiver, miss);
    for (i, step) in plan.chain.iter().enumerate() {
        if i != 0 {
            super::predicates::unpack_object(a, miss);
        }
        a.bytes(&[0x4d, 0x89, 0xd0]); // r8 = receiver
        if !super::emit_prop_word(a, layout, step.method, None, miss)
            || !super::predicates::target(a, layout, step.target, true, miss)
        {
            a.bind(miss);
            return;
        }
        a.bytes(&[0x4d, 0x89, 0xc2]);
        if !super::emit_prop_word(a, layout, step.field, None, miss) {
            a.bind(miss);
            return;
        }
    }
    match plan.result {
        ResultKind::Field => super::clone_packed(a, layout.rc_strong_off as i32, miss),
        ResultKind::Selected {
            binding,
            key,
            field,
        } => {
            let Some(probe) = object_probe.filter(|_| binding != 0) else {
                a.bind(miss);
                return;
            };
            // Save the packed discriminator and its receiver across the
            // borrowed binding probe. Neither is a new reference.
            a.bytes(&[0x66, 0x48, 0x0f, 0x6e, 0xca]); // xmm1 = rdx
            a.bytes(&[0x66, 0x49, 0x0f, 0x6e, 0xd0]); // xmm2 = r8
            a.bytes(&[0x49, 0xb8]);
            a.bytes(&binding.to_le_bytes());
            a.bytes(&[0x48, 0xb8]);
            a.bytes(&probe.to_le_bytes());
            a.bytes(&[0xff, 0xd0, 0x48, 0x85, 0xc0]);
            a.jcc(0x84, miss);
            a.bytes(&[0x49, 0x89, 0xc2]); // r10 = rax
            if !super::emit_prop_word(a, layout, key, None, miss) {
                a.bind(miss);
                return;
            }
            // All packed non-numbers compare unordered, as does NaN.
            a.bytes(&[0x66, 0x48, 0x0f, 0x6e, 0xc2, 0x66, 0x0f, 0x2e, 0xc1]);
            a.jcc(0x8a, miss);
            a.jcc(0x85, miss);
            a.bytes(&[0x66, 0x49, 0x0f, 0x7e, 0xd2]); // r10 = xmm2
            if !super::emit_prop_word(a, layout, field, None, miss) {
                a.bind(miss);
                return;
            }
            super::clone_packed(a, layout.rc_strong_off as i32, miss);
        }
        ResultKind::Length => {
            super::predicates::unpack_object(a, miss);
            super::fast_paths::length_word(a, layout, miss);
            a.bytes(&[0xb8, 4, 0, 0, 0]);
            a.store_pair_r13(0);
            a.add_sp(16);
        }
        ResultKind::Element(s) => {
            super::predicates::unpack_object(a, miss);
            let off = 16 * i32::from(s);
            a.load_byte_r15(off);
            a.bytes(&[0x3c, 4]);
            a.jcc(0x85, miss);
            a.mem(&[0xf2, 0x41, 0x0f, 0x10], 0x87, off + 8);
            let stub = *element_stub.get_or_insert_with(|| a.label());
            a.bytes(&[0xe8]);
            a.rel32(stub);
            a.bytes(&[0x85, 0xc0]);
            a.jcc(0x84, miss);
        }
    }
    a.jmp(pcs[plan.exit]);
    a.bind(miss);
}

#[test]
fn selected_field_observes_live_bindings_and_retries_before_side_effects() {
    use crate::{bytecode::Tier, Completion, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(8);
    let result = engine
        .eval(
            r#"
        var mode = {on: 1};
        function Pair() { this.tag = 1; this.a = 2; this.b = 3; }
        Pair.prototype.read = function() {
            return this.tag == mode.on ? this.a : this.b;
        };
        function read(pair) { return pair.read(); }
        function warm(p) {
            var sum = 0;
            for (var i = 0; i < 1000; i++) sum += read(p);
            return sum;
        }
        var p = new Pair(), results = [warm(p)];
        mode = {on: 0};
        results.push(read(p));
        p.tag = -0;
        results.push(read(p));
        p.tag = "0";
        results.push(read(p));
        p.tag = mode.on = NaN;
        results.push(read(p));
        var calls = 0;
        p.tag = 1;
        Object.defineProperty(mode, "on", {get: function() { calls++; return 1; }});
        Object.defineProperty(p, "a", {get: function() { calls++; return 4; }});
        results.push(read(p), calls);
        Pair.prototype.read = function() { return 5; };
        results.push(read(p));
        results.join("/")
    "#,
            false,
        )
        .unwrap();
    assert!(matches!(result, Completion::Value(ref v) if v == "2000/3/2/2/3/4/2/5"));
}
