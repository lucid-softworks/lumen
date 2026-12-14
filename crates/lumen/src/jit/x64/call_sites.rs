//! Share the call-cache walk and intrinsic dispatch across compiled functions.
//! The caller supplies its own live cache and bytecode pc. Only layout offsets
//! and engine entry points are embedded in the shared executable allocation.
use super::{
    direct, emit_call_stub, fast_paths, Asm, CallShape, ProbeAddresses, FIELD_PROBES, H_CALL_HIT,
};
use crate::{interpreter::InterpLayout, value::JitLayout};
use std::collections::BTreeMap;

const MAX_ARGS: u16 = 4;
const ORDINARY: usize = (MAX_ARGS as usize + 1) * 2;
// Only one- and two-argument methods have result-discarding intrinsics.
pub(super) const COUNT: usize = if cfg!(target_os = "linux") {
    ORDINARY + 2
} else {
    0
};

pub(super) fn target(probes: Option<ProbeAddresses>, shape: CallShape) -> Option<usize> {
    if COUNT == 0 || shape.argc > MAX_ARGS {
        return None;
    }
    let index = if shape.discard {
        ORDINARY + shape.argc as usize - 1
    } else {
        shape.argc as usize * 2 + usize::from(shape.method)
    };
    Some(probes?[FIELD_PROBES + index])
}

pub(super) fn call(a: &mut Asm, target: usize, cache: usize, pc: usize, unwind: usize) {
    a.bytes(&[0x49, 0xb8]); // movabs r8, cache
    a.bytes(&(cache as u64).to_le_bytes());
    a.bytes(&[0x41, 0xba]); // mov r10d, pc
    a.bytes(&(pc as u32).to_le_bytes());
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(target as u64).to_le_bytes());
    a.bytes(&[0xff, 0xd0]); // call rax
    a.jcc(0x82, unwind);
}

pub(super) fn emit_shared(
    a: &mut Asm,
    layout: &JitLayout,
    interp: &InterpLayout,
    entries: &mut [usize],
) -> Option<()> {
    if entries.is_empty() {
        return Some(());
    }
    i32::try_from(layout.gc_data_off).ok()?;
    let mut calls = BTreeMap::new();
    for index in 0..entries.len() {
        let discard = index >= ORDINARY;
        let (argc, method) = if discard {
            (index - ORDINARY + 1, true)
        } else {
            (index / 2, index % 2 != 0)
        };
        calls.insert(
            CallShape {
                argc: argc as u16,
                method,
                discard,
            },
            a.label(),
        );
    }
    let mut code_unit_stub = None;
    emit_inner(a, layout, interp, calls, &mut code_unit_stub, Some(entries));
    if let Some(stub) = code_unit_stub {
        fast_paths::code_unit_stub(a, stub, layout.rc_strong_off as i32, interp);
    }
    Some(())
}

pub(super) fn emit(
    a: &mut Asm,
    layout: &JitLayout,
    interp: &InterpLayout,
    calls: BTreeMap<CallShape, usize>,
    code_unit_stub: &mut Option<usize>,
) {
    emit_inner(a, layout, interp, calls, code_unit_stub, None)
}

fn emit_inner(
    a: &mut Asm,
    layout: &JitLayout,
    interp: &InterpLayout,
    calls: BTreeMap<CallShape, usize>,
    code_unit_stub: &mut Option<usize>,
    mut entries: Option<&mut [usize]>,
) {
    if calls.is_empty() {
        return;
    }
    let exits = [a.label(), a.label(), a.label(), a.label(), a.label()];
    let mut used = [false; 2];
    for (shape, stub) in calls {
        a.bind(stub);
        if let Some(ref mut entries) = entries {
            let index = if shape.discard {
                ORDINARY + shape.argc as usize - 1
            } else {
                shape.argc as usize * 2 + usize::from(shape.method)
            };
            entries[index] = a.code.len();
        }
        used[usize::from(shape.method)] = true;
        emit_call_stub(a, layout, interp, shape, exits, code_unit_stub);
    }
    let [plain, receiver, checked, done, unwind] = exits;
    if used[0] {
        direct::emit::<false>(a, plain, checked, done, unwind);
    }
    if used[1] {
        direct::emit::<true>(a, receiver, checked, done, unwind);
    }
    a.bind(checked);
    a.helper_spflag_r10(H_CALL_HIT, unwind);
    a.bind(done);
    a.bytes(&[0x48, 0x83, 0xc4, 8, 0xf8, 0xc3]); // add rsp,8; clc; ret
    a.bind(unwind);
    a.bytes(&[0x48, 0x83, 0xc4, 8, 0xf9, 0xc3]); // add rsp,8; stc; ret
}
