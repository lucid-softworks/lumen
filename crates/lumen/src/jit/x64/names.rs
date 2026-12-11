//! Shared leaf for LoadName and LoadNameForCall. Read the live NameIc on
//! every entry. Validate the scope generation before following a cached
//! binding pointer, and the global shape and descriptor before cloning.
use super::{emit_cloned_prop, prop_probe_offsets, Asm};
use crate::{bytecode::NameIc, jit::JitCtx, value::JitLayout};
use std::mem::offset_of;

pub(super) fn emit(a: &mut Asm, layout: &JitLayout) {
    let [_, exotic, plain, shape, _, entries, len, size, flags, value, strong] =
        prop_probe_offsets(layout).unwrap();
    let generation = layout.scope_gen as i32;
    let slow = a.label();
    let global = a.label();
    let scope = a.label();
    let done = a.label();
    // r8 = cache, r9 = tagged identity, r11 = live scope.
    a.bytes(&[0x4d, 0x8b, 0x08, 0x4d, 0x8b, 0x5c, 0x24, 0x28]);
    a.bytes(&[0x41, 0x8b, 0x93]);
    a.bytes(&generation.to_le_bytes());
    a.bytes(&[0x4d, 0x39, 0xcb]); // cmp r11,r9
    a.jcc(0x84, scope);
    a.bytes(&[0x41, 0xf6, 0xc1, 2]);
    a.jcc(0x84, global);
    // Depth one requires both the activation generation and the exact parent.
    a.bytes(&[0x41, 0x3b, 0x90]);
    a.bytes(&(offset_of!(NameIc, act_gen) as i32).to_le_bytes());
    a.jcc(0x85, slow);
    a.bytes(&[0x4d, 0x8b, 0x9c, 0x24]);
    a.bytes(&(offset_of!(JitCtx, env_parent_raw) as i32).to_le_bytes());
    a.bytes(&[0x4d, 0x85, 0xdb]);
    a.jcc(0x84, slow);
    a.bytes(&[0x49, 0x83, 0xe9, 2, 0x4d, 0x39, 0xcb]);
    a.jcc(0x85, slow);
    a.bytes(&[0x41, 0x8b, 0x93]);
    a.bytes(&generation.to_le_bytes());
    a.bind(scope);
    a.bytes(&[0x41, 0x3b, 0x90]);
    a.bytes(&(offset_of!(NameIc, gen) as i32).to_le_bytes());
    a.jcc(0x85, slow);
    a.bytes(&[0x49, 0x8b, 0x88]); // rcx=binding
    a.bytes(&(offset_of!(NameIc, binding) as i32).to_le_bytes());
    a.bytes(&[0x80, 0xb9]);
    a.bytes(&(layout.binding_init as i32).to_le_bytes());
    a.bytes(&[0]);
    a.jcc(0x84, slow);
    a.bytes(&[0x48, 0x8b, 0x81]);
    a.bytes(&(layout.binding_value as i32).to_le_bytes());
    a.bytes(&[0x48, 0x8b, 0x91]);
    a.bytes(&((layout.binding_value + 8) as i32).to_le_bytes());
    a.bytes(&[0x3c, 5]); // cmp al,BigInt
    a.jcc(0x84, slow);
    let copy = a.label();
    a.jcc(0x82, copy);
    a.inc_strong_rdx(strong);
    a.bind(copy);
    a.store_pair_r13(0);
    a.add_sp(16);
    a.jmp(done);

    a.bind(global);
    a.bytes(&[0x49, 0xff, 0xc3, 0x4d, 0x39, 0xcb]); // env|1
    a.jcc(0x85, slow);
    a.bytes(&[0x41, 0x3b, 0x90]);
    a.bytes(&(offset_of!(NameIc, gen) as i32).to_le_bytes());
    a.jcc(0x85, slow);
    a.bytes(&[0x4d, 0x8b, 0x5c, 0x24, 0x38]); // r11=ctx.global_body
    a.bytes(&[0x4d, 0x85, 0xdb]);
    a.jcc(0x84, slow);
    a.bytes(&[0x41, 0x80, 0xbb]);
    a.bytes(&exotic.to_le_bytes());
    a.bytes(&[layout.exotic_none_tag]);
    a.jcc(0x85, slow);
    a.bytes(&[0x41, 0x80, 0xbb]);
    a.bytes(&plain.to_le_bytes());
    a.bytes(&[0]);
    a.jcc(0x84, slow);
    // The x64 cache stores slot and shape in the low and high halves.
    a.bytes(&[0x41, 0x8b, 0x80]);
    a.bytes(&((offset_of!(NameIc, binding) + 4) as i32).to_le_bytes());
    a.bytes(&[0x41, 0x39, 0x83]);
    a.bytes(&shape.to_le_bytes());
    a.jcc(0x85, slow);
    a.bytes(&[0x45, 0x8b, 0x88]);
    a.bytes(&(offset_of!(NameIc, binding) as i32).to_le_bytes());
    a.bytes(&[0x4d, 0x39, 0x8b]);
    a.bytes(&len.to_le_bytes());
    a.jcc(0x86, slow);
    a.bytes(&[0x49, 0x8b, 0x83]);
    a.bytes(&entries.to_le_bytes());
    a.bytes(&[0x4d, 0x69, 0xc9]);
    a.bytes(&size.to_le_bytes());
    a.bytes(&[0x4c, 0x01, 0xc8]);
    emit_cloned_prop(a, flags, value, strong, slow);
    a.bind(done);
    a.bytes(&[0xb8, 1, 0, 0, 0, 0xc3]);
    a.bind(slow);
    a.bytes(&[0x31, 0xc0, 0xc3]);
}

pub(super) fn load(a: &mut Asm, cache: usize, probe: usize, for_call: bool, done: usize) {
    a.bytes(&[0x49, 0xb8]);
    a.bytes(&(cache as u64).to_le_bytes());
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(probe as u64).to_le_bytes());
    a.bytes(&[0xff, 0xd0, 0x85, 0xc0]);
    if for_call {
        let miss = a.label();
        a.jcc(0x84, miss);
        // A cacheable binding never comes through a with object. Insert the
        // undefined receiver below the owned value only after a successful hit.
        a.load_pair_r13(-16);
        a.store_pair_r13(0);
        a.bytes(&[0x31, 0xc0, 0x31, 0xd2]);
        a.store_pair_r13(-16);
        a.add_sp(16);
        a.jmp(done);
        a.bind(miss);
    } else {
        a.jcc(0x85, done);
    }
}
