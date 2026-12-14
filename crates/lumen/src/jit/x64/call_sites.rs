//! Share the call-cache walk and intrinsic dispatch across compiled functions.
//! The caller supplies its own live cache and bytecode pc. Only layout offsets
//! and engine entry points are embedded in the shared executable allocation.
use super::{
    direct, emit_call_probe, fast_paths, numeric_call, Asm, ProbeAddresses, FIELD_PROBES, H_CALL,
    H_CALL_HIT,
};
use crate::{interpreter::InterpLayout, value::JitLayout};

const MAX_ARGS: u16 = 4;
const ORDINARY: usize = (MAX_ARGS as usize + 1) * 2;
// Only one- and two-argument methods have result-discarding intrinsics.
pub(super) const COUNT: usize = if cfg!(target_os = "linux") {
    ORDINARY + 2
} else {
    0
};

pub(super) fn target(
    probes: Option<ProbeAddresses>,
    argc: u16,
    method: bool,
    discard: bool,
    pc: usize,
    cache: usize,
) -> Option<usize> {
    if COUNT == 0 || argc > MAX_ARGS || pc > u16::MAX as usize || cache == 0 {
        return None;
    }
    let index = if method && discard && matches!(argc, 1 | 2) {
        ORDINARY + argc as usize - 1
    } else {
        argc as usize * 2 + usize::from(method)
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
    a.bytes(&[0xff, 0xd0, 0x85, 0xc0]); // call rax; test eax,eax
    a.jcc(0x85, unwind);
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
    let mut direct_stub = None;
    let mut code_unit_stub = None;
    let done = a.label();
    let unwind = a.label();
    for (index, entry) in entries.iter_mut().enumerate() {
        let discard = index >= ORDINARY;
        let (argc, method) = if discard {
            (index - ORDINARY + 1, true)
        } else {
            (index / 2, index % 2 != 0)
        };
        *entry = a.code.len();
        // Preserve the pc independently of the selected cache way. This also
        // restores the usual native stack alignment before any helper call.
        a.bytes(&[0x41, 0x52]); // push r10
        body(
            a,
            layout,
            interp,
            None,
            argc as u16,
            method,
            discard,
            &mut direct_stub,
            &mut code_unit_stub,
            done,
            unwind,
        );
        a.jmp(done);
    }
    a.bind(unwind);
    a.bytes(&[0xb8, 1, 0, 0, 0, 0x41, 0x5a, 0xc3]); // return 1
    a.bind(done);
    a.bytes(&[0x31, 0xc0, 0x41, 0x5a, 0xc3]); // return 0
    if let Some(stub) = direct_stub {
        direct::emit(a, stub);
    }
    if let Some(stub) = code_unit_stub {
        fast_paths::code_unit_stub(a, stub, layout.rc_strong_off as i32, interp);
    }
    Some(())
}

// A missing site means the caller supplied r8 and pushed a u16-range pc.
// Keep the same dispatch order for shared and embedded calls.
pub(super) fn body(
    a: &mut Asm,
    layout: &JitLayout,
    interp: &InterpLayout,
    site: Option<(usize, usize)>,
    argc: u16,
    method: bool,
    discard: bool,
    direct_stub: &mut Option<usize>,
    code_unit_stub: &mut Option<usize>,
    done: usize,
    unwind: usize,
) {
    let slow = a.label();
    if emit_call_probe(a, layout, site, argc, slow) {
        if argc <= 4 {
            numeric_call::dispatch(a, argc, method, done);
        }
        let ordinary = a.label();
        if method || argc == 1 {
            a.mem(
                &[0x41, 0x80],
                0xb8,
                std::mem::offset_of!(crate::bytecode::CallIc, intrinsic) as i32,
            );
            a.bytes(&[0]);
            a.jcc(0x84, ordinary);
        }
        let strong = layout.rc_strong_off as i32;
        if argc == 1 {
            fast_paths::sqrt(a, strong, method, done);
        }
        if method {
            if argc == 1
                && interp.valid
                && i32::try_from(interp.depth).is_ok()
                && i32::try_from(interp.gc_tick).is_ok()
            {
                let stub = *code_unit_stub.get_or_insert_with(|| a.label());
                fast_paths::code_unit(a, stub, done);
            }
            fast_paths::builtin(a, site.map(|(pc, _)| pc), argc, discard, done, unwind);
        }
        a.bind(ordinary);
        let stub = *direct_stub.get_or_insert_with(|| a.label());
        direct::dispatch(a, stub, argc, method, done, unwind);
        a.helper_spflag_r10(H_CALL_HIT, unwind);
        a.jmp(done);
    }
    a.bind(slow);
    if let Some((pc, _)) = site {
        a.helper_spflag(H_CALL, pc as u32, unwind);
    } else {
        a.bytes(&[0x44, 0x8b, 0x14, 0x24]); // r10d = saved pc
        a.helper_spflag_r10(H_CALL, unwind);
    }
}
