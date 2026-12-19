//! Shared probes for reads, writes and numeric updates through a live NameIc. Validate
//! scope generations before following a binding pointer and check the global
//! shape and descriptor before cloning a value or returning a writable address.
use super::{emit_cloned_prop, prop_probe_offsets, Asm};
use crate::{bytecode::NameIc, jit::JitCtx, value::JitLayout};
use std::mem::offset_of;

pub(super) enum Probe {
    Load,
    Update,
    Store,
    BorrowObject,
}

pub(super) fn emit(a: &mut Asm, layout: &JitLayout, probe: Probe) {
    let [_, exotic, plain, shape, _, entries, len, size, flags, value, strong] =
        prop_probe_offsets(layout).unwrap();
    let generation = layout.scope_gen as i32;
    let slow = a.label();
    let global = a.label();
    let scope = a.label();
    let chain = a.label();
    let binding = a.label();
    let done = a.label();
    // r8 = cache, r9 = tagged identity, r11 = live scope.
    a.bytes(&[0x4d, 0x8b, 0x08, 0x4d, 0x8b, 0x5c, 0x24, 0x28]);
    a.bytes(&[0x41, 0x8b, 0x93]);
    a.bytes(&generation.to_le_bytes());
    a.bytes(&[0x4d, 0x39, 0xcb]); // cmp r11,r9
    a.jcc(0x84, scope);
    a.bytes(&[0x41, 0xf6, 0xc1, 2]);
    a.jcc(0x84, global);
    a.bytes(&[0x41, 0xf6, 0xc1, NameIc::EXACT_PARENT as u8]);
    a.jcc(0x85, chain);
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
    a.bind(binding);
    a.bytes(&[0x49, 0x8b, 0x88]); // rcx=binding
    a.bytes(&(offset_of!(NameIc, binding) as i32).to_le_bytes());
    a.bytes(&[0x80, 0xb9]);
    a.bytes(&(layout.binding_init as i32).to_le_bytes());
    a.bytes(&[0]);
    a.jcc(0x84, slow);
    if matches!(probe, Probe::BorrowObject) {
        // Return the live Rc pointer without acquiring a stack owner. The
        // caller cannot re-enter JS while using it. Preserve xmm1 and xmm2.
        a.mem(&[0x80], 0xb9, layout.binding_value as i32);
        a.bytes(&[8]);
        a.jcc(0x85, slow);
        a.mem(&[0x48, 0x8b], 0x81, (layout.binding_value + 8) as i32);
        a.bytes(&[0xc3]);
    } else if matches!(probe, Probe::Update | Probe::Store) {
        // IC fills exclude imports. Recheck mutability and the live tag.
        a.bytes(&[0x80, 0xb9]);
        a.bytes(&(layout.binding_mutable as i32).to_le_bytes());
        a.bytes(&[0]);
        a.jcc(0x84, slow);
        if matches!(probe, Probe::Store) {
            // Unlike a packed global property, a lexical binding holds a
            // full Value. Transfer the operand owner after checking the
            // previous value can be released without calling a destructor.
            move_to_binding(a, layout.binding_value as i32, strong, slow);
            a.bytes(&[0xb8, 1, 0, 0, 0, 0xc3]);
        } else {
            a.bytes(&[0x80, 0xb9]);
            a.bytes(&(layout.binding_value as i32).to_le_bytes());
            a.bytes(&[4]);
            a.jcc(0x85, slow);
            a.bytes(&[0x48, 0x8d, 0x81]);
            a.bytes(&((layout.binding_value + 8) as i32).to_le_bytes());
            a.bytes(&[0xc3]); // return the numeric payload address
        }
    } else {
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
    }
    a.bind(chain);
    // Both parent bits select an exact four-scope chain. A live pinned
    // child owns all three links. Compare full generations before using
    // the cached binding, so even a generation above u16::MAX misses.
    a.bytes(&[
        0x49,
        0x83,
        0xe9,
        NameIc::EXACT_CHAIN as u8,
        0x4d,
        0x39,
        0xcb,
    ]);
    a.jcc(0x85, slow);
    let header = layout.parent_gen - layout.scope_gen;
    for hop in 0..4 {
        if hop == 1 {
            a.mem(&[0x49, 0x8b], 0x83, layout.scope_parent as i32);
        } else if hop > 1 {
            a.mem(&[0x48, 0x8b], 0x80, (header + layout.scope_parent) as i32);
        }
        if hop != 0 {
            a.mem(&[0x8b], 0x90, layout.parent_gen as i32); // edx = live generation
        }
        a.mem(
            &[0x41, 0x0f, 0xb7],
            0x88,
            offset_of!(NameIc, gen) as i32 + hop * 2,
        );
        a.bytes(&[0x39, 0xca]); // cmp edx,ecx
        a.jcc(0x85, slow);
    }
    a.jmp(binding);
    a.bind(global);
    let global_gen = a.label();
    {
        // An exact child identity also proves its immutable parent is live.
        // Generation changes in either map invalidate the binding pointer.
        let ordinary = a.label();
        a.bytes(&[0x41, 0xf6, 0xc1, NameIc::EXACT_PARENT as u8]);
        a.jcc(0x84, ordinary);
        a.bytes(&[0x49, 0x83, 0xe1, 0xf8]); // strip parent and global tags
        a.bytes(&[0x4d, 0x39, 0xcb]);
        a.jcc(0x85, slow);
        a.mem(&[0x41, 0x3b], 0x90, offset_of!(NameIc, act_gen) as i32);
        a.jcc(0x85, slow);
        a.mem(&[0x49, 0x8b], 0x83, layout.scope_parent as i32);
        a.mem(&[0x8b], 0x90, layout.parent_gen as i32);
        a.bytes(&[0x41, 0xf6, 0x00, 1]); // test byte [r8],global
        a.jcc(0x84, scope);
        // The stored Rc points to its header. Compare the parent's
        // RefCell address with the active realm's global environment.
        a.mem(
            &[0x48, 0x8d],
            0x88,
            (layout.parent_gen - layout.scope_gen) as i32,
        );
        a.bytes(&[0x49, 0x3b, 0x4c, 0x24, offset_of!(JitCtx, genv) as u8]);
        a.jcc(0x85, slow);
        a.jmp(global_gen);
        a.bind(ordinary);
    }
    a.bytes(&[0x49, 0xff, 0xc3, 0x4d, 0x39, 0xcb]); // env|1
    a.jcc(0x85, slow);
    a.bind(global_gen);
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
    a.entries(layout, entries, 3, 0);
    a.bytes(&[0x4d, 0x69, 0xc9]);
    a.bytes(&size.to_le_bytes());
    a.bytes(&[0x4c, 0x01, 0xc8]);
    if matches!(probe, Probe::BorrowObject) {
        super::load_packed(a, flags, value, slow);
        super::predicates::unpack_object(a, slow);
        a.bytes(&[0x4c, 0x89, 0xd0, 0xc3]); // rax = r10
    } else if matches!(probe, Probe::Update | Probe::Store) {
        use crate::value::{PROP_ACCESSOR, PROP_WRITABLE};
        a.bytes(&[0x0f, 0xb6, 0x90]);
        a.bytes(&flags.to_le_bytes());
        a.bytes(&[
            0x83,
            0xe2,
            (PROP_ACCESSOR | PROP_WRITABLE) as u8,
            0x83,
            0xfa,
            PROP_WRITABLE as u8,
        ]);
        a.jcc(0x85, slow);
        a.bytes(&[0x48, 0x05]);
        a.bytes(&value.to_le_bytes());
        a.bytes(&[0xf2, 0x0f, 0x10, 0x00, 0x66, 0x0f, 0x2e, 0xc0]);
        a.jcc(0x8a, slow); // packed tags and NaNs
        if matches!(probe, Probe::Store) {
            a.cmp_byte_r13(-16, 4);
            a.jcc(0x85, slow);
            a.bytes(&[0xf2, 0x41, 0x0f, 0x10, 0x45, 0xf8, 0x66, 0x0f, 0x2e, 0xc0]);
            a.jcc(0x8a, slow);
            a.bytes(&[0xf2, 0x0f, 0x11, 0x00]);
            a.add_sp(-16);
        }
        a.bytes(&[0xc3]);
    } else {
        emit_cloned_prop(a, flags, value, strong, slow);
        a.bind(done);
        a.bytes(&[0xb8, 1, 0, 0, 0, 0xc3]);
    }
    a.bind(slow);
    a.bytes(&[0x31, 0xc0, 0xc3]);
}

/// Read a field directly from a live object binding. The binding keeps the
/// receiver alive until the last guarded read. There are no safepoints,
/// getters or writes between probes. A miss replays the original LoadName.
pub(super) fn read_field(
    a: &mut Asm,
    source: &super::Source<'_>,
    layout: &JitLayout,
    pcs: &[usize],
    pc: usize,
    probe: usize,
) {
    let ops = source.jit_ops();
    if pc + 2 >= ops.len() || !matches!(ops[pc + 1], super::Op::GetProp(..)) {
        return;
    }
    let field = source.site(pc + 1);
    if field.own_pair.is_none() && !field.preferred.is_some_and(|s| s.depth <= 3) {
        return;
    }
    let miss = a.label();
    a.bytes(&[0x49, 0xb8]);
    a.bytes(&source.site(pc).cache.to_le_bytes());
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&probe.to_le_bytes());
    a.bytes(&[0xff, 0xd0, 0x48, 0x85, 0xc0]);
    a.jcc(0x84, miss);
    a.bytes(&[0x49, 0x89, 0xc2]); // r10 = borrowed receiver
    if super::emit_site_word(a, layout, field, None, miss)
        && !super::predicates::consume_field(a, source, layout, pcs, pc + 1, miss)
    {
        super::clone_packed(a, layout.rc_strong_off as i32);
        a.jmp(pcs[pc + 2]);
    }
    a.bind(miss);
}

pub(super) fn load(a: &mut Asm, cache: usize, probe: usize, for_call: bool, done: usize) {
    a.bytes(&[0x49, 0xb8]);
    a.bytes(&(cache as u64).to_le_bytes());
    // An empty NameIc cannot hit the shallow or global probe. Deep lexical
    // sites can keep env == 0 even when their separate path is already hot.
    let outer = a.label();
    a.bytes(&[0x49, 0x83, 0x38, 0]); // cmp qword ptr [r8],0
    a.jcc(0x84, outer);
    // Reserve the receiver before the probe so it writes the owned
    // callee directly to its final slot. A failed probe leaves sp intact.
    if for_call {
        a.bytes(&[0x41, 0xc6, 0x45, 0x00, 0]); // Undefined
        a.add_sp(16);
    }
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(probe as u64).to_le_bytes());
    a.bytes(&[0xff, 0xd0, 0x85, 0xc0]);
    a.jcc(0x85, done);
    if for_call {
        a.add_sp(-16);
    }
    a.bind(outer);
}

// Stores commit inside the shared probe. Updates return a checked numeric
// payload address. No calls may intervene before writing that address.
pub(super) fn write(
    a: &mut Asm,
    cache: usize,
    probe: usize,
    op: super::Op,
    slow: usize,
    done: usize,
) {
    use super::{Op, UpdKind::*};
    a.bytes(&[0x49, 0xb8]);
    a.bytes(&cache.to_le_bytes());
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&probe.to_le_bytes());
    a.bytes(&[0xff, 0xd0, 0x48, 0x85, 0xc0]);
    a.jcc(0x84, slow);
    if let Op::UpdateNameCached(_, _, kind) = op {
        a.bytes(&[0xf2, 0x0f, 0x10, 0x00, 0x66, 0x0f, 0x2e, 0xc0]);
        a.jcc(0x8a, slow);
        a.bytes(&[0x66, 0x0f, 0x28, 0xd0]); // xmm2 = previous value
        a.bytes(&[0xb9, 1, 0, 0, 0, 0xf2, 0x0f, 0x2a, 0xc9]);
        let opcode = if matches!(kind, PreInc | PostInc | IncDiscard) {
            0x58
        } else {
            0x5c
        };
        a.bytes(&[0xf2, 0x0f, opcode, 0xc1, 0xf2, 0x0f, 0x11, 0x00]);
        if !matches!(kind, IncDiscard | DecDiscard) {
            let src = if matches!(kind, PostInc | PostDec) {
                2
            } else {
                0
            };
            a.bytes(&[
                0x49,
                0xc7,
                0x45,
                0,
                4,
                0,
                0,
                0,
                0xf2,
                0x41,
                0x0f,
                0x11,
                0x45 | src << 3,
                8,
            ]);
            a.add_sp(16);
        }
    } else {
        // Store probes consume the operand themselves.
        debug_assert!(matches!(op, Op::StoreNameCached(..)));
    }
    a.jmp(done);
}

/// The frame owns the activation and validates its layout on entry. Structural
/// edits permanently bump its generation, invalidating the saved binding base.
pub(super) fn capture(a: &mut Asm, layout: &JitLayout, offset: i32, op: super::Op, slow: usize) {
    use super::Op;
    let value = offset + layout.binding_value as i32;
    let init = offset + layout.binding_init as i32;
    let strong = layout.rc_strong_off as i32;
    // rax = RefCell<Scope>. Do not bypass an outstanding Rust borrow.
    a.bytes(&[0x49, 0x8b, 0x44, 0x24, 0x28]);
    a.bytes(&[0x48, 0x83, 0x38, 0]);
    a.jcc(0x85, slow);
    a.mem(&[0x83], 0xb8, layout.scope_gen as i32);
    a.bytes(&[0]);
    a.jcc(0x85, slow);
    // rcx = captured_base, null when entry could not prove the layout.
    a.bytes(&[0x49, 0x8b, 0x8c, 0x24]);
    a.bytes(&(offset_of!(JitCtx, captured_base) as i32).to_le_bytes());
    a.bytes(&[0x48, 0x85, 0xc9]);
    a.jcc(0x84, slow);
    if !matches!(op, Op::StoreCapInit(_)) {
        a.mem(&[0x80], 0xb9, init);
        a.bytes(&[0]);
        a.jcc(0x84, slow);
    }
    if matches!(op, Op::LoadCap(_)) {
        let commit = a.label();
        a.mem(&[0x48, 0x8b], 0x81, value);
        a.mem(&[0x48, 0x8b], 0x91, value + 8);
        a.bytes(&[0x3c, 5]); // BigInt needs the checked clone/drop path.
        a.jcc(0x84, slow);
        a.jcc(0x82, commit);
        a.inc_strong_rdx(strong);
        a.bind(commit);
        a.store_pair_r13(0);
        a.add_sp(16);
    } else {
        move_to_binding(a, value, strong, slow);
        if matches!(op, Op::StoreCapInit(_)) {
            a.mem(&[0xc6], 0x81, init);
            a.bytes(&[1]);
        }
    }
}

// rcx points to a checked binding. On a miss neither owner has changed.
fn move_to_binding(a: &mut Asm, value: i32, strong: i32, slow: usize) {
    let commit = a.label();
    a.mem(&[0x48, 0x8b], 0x81, value);
    a.mem(&[0x48, 0x8b], 0x91, value + 8);
    a.bytes(&[0x3c, 5]); // BigInt needs the checked clone/drop path.
    a.jcc(0x84, slow);
    a.jcc(0x82, commit);
    // All guards precede the transfer. A last owner needs a real destructor.
    a.guard_dec_strong_rdx(strong, slow);
    a.bind(commit);
    a.load_pair_r13(-16);
    a.mem(&[0x48, 0x89], 0x81, value);
    a.mem(&[0x48, 0x89], 0x91, value + 8);
    a.add_sp(-16);
}
