//! Validate every external dependency before the loop touches local state.
//! A failed guard resumes at the original loop header with no effects to undo.
use super::super::{numeric_call, prop_probe_offsets};
use super::{Asm, Body, Op, Plan, Source};
use crate::value::{Callable, Exotic, Value};

// The active frame owns both the scope and the chunk. Resolve only a
// live data binding (no user code) and compare against the weak-pinned target.
unsafe extern "C" fn matches_callee(ctx: *const crate::jit::JitCtx, load: u32, guard: u32) -> bool {
    use std::{mem::ManuallyDrop, rc::Rc};
    let ctx = &*ctx;
    if ctx.env_raw.is_null() {
        return false;
    }
    let chunk = &*ctx.chunk;
    let ops = chunk.jit_ops();
    let env = ManuallyDrop::new(Rc::from_raw(ctx.env_raw.cast()));
    let interp = &*ctx.interp;
    match (ops[load as usize], ops[guard as usize]) {
        (Op::LoadNameForCall(_, cache), Op::InlineGuard(t, _)) => {
            let target = chunk.jit_inline_target(t);
            (target.expected_env == 0 || target.expected_env == ctx.env_raw as usize)
                && matches!(chunk.name_ic_hit(interp, &env, cache),
                    Some(Value::Obj(o)) if Rc::as_ptr(&o) as usize == target.expected)
        }
        (Op::LoadLocal(slot), Op::InlineGuard(t, _)) => {
            let target = chunk.jit_inline_target(t);
            if target.expected_env != 0 && target.expected_env != ctx.env_raw as usize {
                return false;
            }
            let Op::GetMethod(key, _) = ops[load as usize + 1] else {
                return false;
            };
            let Value::Obj(o) = &*ctx.slots.add(slot as usize) else {
                return false;
            };
            let Ok(obj) = o.try_borrow() else {
                return false;
            };
            if !obj.ic_plain.get()
                || !matches!(obj.exotic, Exotic::None)
                || !interp.ordinary_get_ptr(Rc::as_ptr(o) as usize)
            {
                return false;
            }
            let Some(p) = obj.props.get(chunk.jit_name(key)) else {
                return false;
            };
            !p.accessor()
                && matches!(p.value(),Value::Obj(f) if Rc::as_ptr(&f) as usize == target.expected)
        }
        (Op::LoadName(_, cache), Op::CallWithThis(1, _)) => {
            let Some(Value::Obj(receiver)) = chunk.name_ic_hit(interp, &env, cache) else {
                return false;
            };
            let Ok(obj) = receiver.try_borrow() else {
                return false;
            };
            if !obj.ic_plain.get()
                || !matches!(obj.exotic, Exotic::None)
                || interp.multi_realm()
                || !interp.ordinary_get_ptr(Rc::as_ptr(&receiver) as usize)
            {
                return false;
            }
            let Some(prop) = obj.props.get("sqrt") else {
                return false;
            };
            if prop.accessor() {
                return false;
            }
            let Value::Obj(f) = prop.value() else {
                return false;
            };
            let Ok(function) = f.try_borrow() else {
                return false;
            };
            if !interp.ordinary_get_ptr(Rc::as_ptr(&f) as usize) {
                return false;
            }
            matches!(function.call, Callable::Native(nf) if nf as usize == crate::builtins::nf_math_sqrt as *const () as usize)
        }
        _ => false,
    }
}

pub(super) fn emit(
    a: &mut Asm,
    chunk: &Source<'_>,
    layout: &crate::value::JitLayout,
    plan: &Plan,
    miss: usize,
    name_probe: Option<usize>,
) -> bool {
    if let Some(call) = &plan.call {
        let offsets = prop_probe_offsets(layout);
        if matches!(call.body, Body::Method(..)) && offsets.is_none() {
            return false;
        }
        #[cfg(not(windows))]
        a.bytes(&[0x4c, 0x89, 0xe7, 0xbe]); // rdi=ctx, esi=load
        #[cfg(windows)]
        a.bytes(&[0x48, 0x83, 0xec, 32, 0x4c, 0x89, 0xe1, 0xba]);
        a.bytes(&(call.load as u32).to_le_bytes());
        #[cfg(not(windows))]
        a.bytes(&[0xba]);
        #[cfg(windows)]
        a.bytes(&[0x41, 0xb8]);
        a.bytes(&(call.guard as u32).to_le_bytes());
        a.bytes(&[0x48, 0xb8]);
        a.bytes(&(matches_callee as *const () as usize).to_le_bytes());
        a.bytes(&[0xff, 0xd0]);
        #[cfg(windows)]
        a.bytes(&[0x48, 0x83, 0xc4, 32]);
        a.bytes(&[0x84, 0xc0]);
        a.jcc(0x84, miss);
        if let Body::Method(expr, _) = &call.body {
            expr.prepare_method(a, layout, offsets.unwrap(), miss, plan.input(0));
        }
    }
    if !plan.inputs.is_empty() {
        let Some(offsets) = prop_probe_offsets(layout) else {
            return false;
        };
        if name_probe.is_none() && plan.inputs.iter().any(|i| i.receiver.is_none()) {
            return false;
        }
        for (index, input) in plan.inputs.iter().enumerate() {
            let dst = plan.input(index);
            let Some(slot) = input.receiver else {
                // The internal write probe returns a live numeric address and
                // uses only xmm0 as floating scratch. Immutable reads fall back.
                a.bytes(&[0x49, 0xb8]);
                a.bytes(&chunk.site(input.pc).cache.to_le_bytes());
                a.bytes(&[0x48, 0xb8]);
                a.bytes(&name_probe.unwrap().to_le_bytes());
                a.bytes(&[0xff, 0xd0, 0x48, 0x85, 0xc0]);
                a.jcc(0x84, miss);
                a.bytes(&[0xf2, 0x0f, 0x10, dst << 3]);
                if plan.write {
                    a.bytes(&[0x49, 0x89, 0xc0]); // r8 = numeric address
                }
                continue;
            };
            let off = i32::from(slot) * 16;
            a.load_byte_r15(off);
            a.bytes(&[0x83, 0xf8, 8]);
            a.jcc(0x85, miss);
            a.bytes(&[0x4d, 0x8b, 0x9f]); // r11=object
            a.bytes(&(off + 8).to_le_bytes());
            // The root slot keeps the entire chain alive. Every intermediate
            // link must be a plain own data property containing an object.
            for pc in input.pc..input.end {
                numeric_call::own_entry(a, layout, offsets, chunk.site(pc).cache, None, miss);
                a.bytes(&[0x4c, 0x8b, 0x98]);
                a.bytes(&offsets[9].to_le_bytes());
                a.bytes(&[0x4c, 0x89, 0xda, 0x48, 0xc1, 0xea, 48, 0x81, 0xfa]);
                a.bytes(&((crate::value::PACK_OBJ >> 48) as u32).to_le_bytes());
                a.jcc(0x85, miss);
                a.bytes(&[0x49, 0xc1, 0xe3, 16, 0x49, 0xc1, 0xeb, 16]);
            }
            if input.indexed {
                numeric_call::object_field(
                    a,
                    layout,
                    offsets,
                    chunk.site(input.end).cache,
                    None,
                    dst,
                    miss,
                );
                continue;
            }
            let loaded = a.label();
            if !plan.write && chunk.site(input.end).length {
                let plain = a.label();
                a.mem(&[0x41, 0x80], 0xbb, offsets[0] + offsets[2]);
                a.bytes(&[0]);
                a.jcc(0x85, plain);
                a.bytes(&[0x4d, 0x89, 0xda]); // r10 = RcBox
                a.mem(&[0x4d, 0x8d], 0x9a, offsets[0]);
                super::super::typed::length(a, layout, miss);
                a.bytes(&[0x66, 0x0f, 0x28, 0xc0 | dst << 3]);
                a.jmp(loaded);
                a.bind(plain);
            }
            numeric_call::field(
                a,
                layout,
                offsets,
                chunk.site(input.end).cache,
                None,
                dst,
                miss,
            );
            a.bind(loaded);
            if plan.write {
                a.bytes(&[0xf6, 0x80]);
                a.bytes(&offsets[8].to_le_bytes());
                a.bytes(&[crate::value::PROP_WRITABLE as u8]);
                a.jcc(0x84, miss);
                a.bytes(&[0x4c, 0x8d, 0x80]); // lea r8,[rax+value]
                a.bytes(&offsets[9].to_le_bytes());
            }
        }
    }
    true
}
