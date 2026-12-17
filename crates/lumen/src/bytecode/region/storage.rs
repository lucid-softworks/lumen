//! Arena operations for lexical scopes, closures, and indexed storage.
use super::native::*;
use super::*;
use crate::bytecode::CapInit;
#[cfg(lumen_arm64)]
use crate::jit::kernels::integer::Asm;
#[cfg(lumen_x64)]
use crate::jit::x64::Asm;

pub(super) fn reserve(a: &mut Asm, n: usize, fail: usize) {
    // eax is the old frontier. Commit only if the entire allocation fits.
    a.bytes(&[0x44, 0x89, 0xc0, 0x41, 0x81, 0xc0]);
    a.bytes(&(n as u32).to_le_bytes());
    a.bytes(&[0x41, 0x81, 0xf8]);
    a.bytes(&CAP.to_le_bytes());
    a.jcc(0x87, fail)
}
fn field(a: &mut Asm, k: usize) {
    a.bytes(&[0x89, 0x8c, 0xc7]);
    a.bytes(&((k * 8) as i32).to_le_bytes())
}
fn constant(a: &mut Asm, k: usize, v: u32) {
    a.bytes(&[0xc7, 0x84, 0xc7]);
    a.bytes(&((k * 8) as i32).to_le_bytes());
    a.bytes(&v.to_le_bytes())
}
fn from_slot(a: &mut Asm, k: usize) {
    a.mem(&[0x8b], 0x8a, (4 * k) as i32)
}
pub(super) fn activation(a: &mut Asm, c: &Chunk, fail: usize) {
    // Incoming ecx is the lexical parent. The word just below the
    // arguments belongs to the consumed callee and can hold our base.
    if c.cap_inits.is_empty() {
        a.bytes(&[0x89, 0x4a, 0xfc]); // mov [rdx-4], ecx
        return;
    }
    reserve(a, c.cap_inits.len() + 1, fail);
    field(a, 0);
    a.bytes(&[0x89, 0x42, 0xfc]);
    for (slot, cap) in c.cap_inits.iter().enumerate() {
        if let CapInit::Param(j, _) = cap {
            from_slot(a, *j as usize);
            field(a, slot + 1)
        } else {
            constant(a, slot + 1, UNDEF)
        }
    }
}
pub(super) fn binding(a: &mut Asm, depth: usize, slot: usize, src: Option<usize>) {
    a.bytes(&[0x8b, 0x42, 0xfc]);
    for _ in 0..depth {
        a.bytes(&[0x8b, 0x04, 0xc7])
    }
    if let Some(src) = src {
        from_slot(a, src);
        field(a, slot + 1)
    } else {
        a.bytes(&[0x8b, 0x84, 0xc7]);
        a.bytes(&(((slot + 1) * 8) as i32).to_le_bytes())
    }
}
pub(super) fn closure(a: &mut Asm, id: usize, fail: usize) {
    reserve(a, 1, fail);
    constant(a, 0, id as u32);
    a.bytes(&[0x8b, 0x4a, 0xfc, 0x89, 0x4c, 0xc7, 4, 0x0d]);
    a.bytes(&CLOSURE.to_le_bytes());
}
pub(super) fn invoke(
    a: &mut Asm,
    g: &Graph,
    labels: &[usize],
    caller: usize,
    slot: usize,
    argc: usize,
    fail: usize,
) {
    load(a, slot);
    a.bytes(&[0x2d]);
    a.bytes(&CLOSURE.to_le_bytes());
    record(a, fail);
    a.bytes(&[0x8b, 0x4c, 0xc7, 4, 0x8b, 0x04, 0xc7]);
    let done = a.label();
    // Self-recursion, children, and calls back into an enclosing
    // closure are common. Keep those comparisons next to the call.
    let mut targets: Vec<_> = labels.iter().enumerate().collect();
    targets.sort_by_key(|&(id, _)| {
        if id == caller {
            0
        } else if g.parent[id] == Some(caller) {
            1
        } else if g.parent[caller] == Some(id) {
            2
        } else {
            3
        }
    });
    for (id, &label) in targets {
        if g.parent[id].is_none()
            || !g.functions[id]
                .as_ref()
                .is_some_and(|f| f.n_params == argc && f.arguments_slot.is_none())
        {
            continue;
        }
        let next = a.label();
        cmp(a, id as u32);
        a.jcc(0x85, next);
        call(a, label, slot + 1);
        a.jmp(done);
        a.bind(next);
    }
    a.jmp(fail);
    a.bind(done)
}
pub(super) fn literal(a: &mut Asm, start: usize, len: usize, tag: u32, fail: usize) {
    reserve(a, len + 1, fail);
    constant(a, 0, len as u32);
    a.bytes(&[0xc7, 0x44, 0xc7, 4]);
    a.bytes(&(len as u32).to_le_bytes());
    for j in 0..len {
        from_slot(a, start + j);
        field(a, j + 1)
    }
    a.bytes(&[0x0d]);
    a.bytes(&tag.to_le_bytes())
}
pub(super) fn new_array(a: &mut Asm, arg: Option<usize>, fail: usize) {
    if let Some(s) = arg {
        from_slot(a, s);
        a.bytes(&[0x81, 0xe9]);
        a.bytes(&ZERO.to_le_bytes());
        a.bytes(&[0x81, 0xf9]);
        a.bytes(&128u32.to_le_bytes());
        a.jcc(0x87, fail)
    } else {
        a.bytes(&[0x31, 0xc9])
    }
    reserve(a, 129, fail);
    field(a, 0);
    // Only new Array() supports growing with push. The remaining cells
    // are not readable until initialized.
    a.bytes(&[0xc7, 0x44, 0xc7, 4]);
    a.bytes(&128u32.to_le_bytes());
    let top = a.label();
    let end = a.label();
    a.bind(top);
    a.bytes(&[0x85, 0xc9]);
    a.jcc(0x84, end);
    a.bytes(&[0x01, 0xc8]);
    constant(a, 0, HOLE);
    a.bytes(&[0x29, 0xc8, 0xff, 0xc9]);
    a.jmp(top);
    a.bind(end);
    a.bytes(&[0x0d]);
    a.bytes(&ARRAY.to_le_bytes())
}
pub(super) fn array_base(a: &mut Asm, allow_args: bool, fail: usize) {
    if allow_args {
        // Clear only the arguments bit. The subsequent range check
        // still rejects every non-array tag and offset zero.
        a.bytes(&[0x25]);
        a.bytes(&(!(ARGUMENTS ^ ARRAY)).to_le_bytes());
    }
    a.bytes(&[0x2d]);
    a.bytes(&ARRAY.to_le_bytes());
    record(a, fail);
}
fn read_base(a: &mut Asm, checked: bool, fail: usize) {
    if checked {
        // Both arrays and argument packs use the low bits for the offset.
        a.bytes(&[0x25]);
        a.bytes(&(CAP - 1).to_le_bytes());
    } else {
        array_base(a, true, fail);
    }
}
// The index is a known nonnegative integer. Guard the length before
// using a displacement, then reject holes just as in the dynamic path.
pub(super) fn fixed_read(a: &mut Asm, index: u8, checked: bool, fail: usize) {
    read_base(a, checked, fail);
    a.bytes(&[0x83, 0x3c, 0xc7, index]); // cmp [rdi+rax*8], index
    a.jcc(0x86, fail);
    a.bytes(&[0x8b, 0x44, 0xc7, (index + 1) * 8]);
    cmp(a, HOLE);
    a.jcc(0x84, fail)
}
pub(super) fn element(
    a: &mut Asm,
    base: usize,
    index: usize,
    src: Option<usize>,
    checked: bool,
    fail: usize,
) {
    load(a, base);
    if src.is_none() {
        read_base(a, checked, fail);
    } else {
        array_base(a, false, fail);
    }
    from_slot(a, index);
    a.bytes(&[0x81, 0xe9]);
    a.bytes(&ZERO.to_le_bytes());
    a.bytes(&[0x3b, 0x0c, 0xc7]);
    a.jcc(0x83, fail);
    a.bytes(&[0x01, 0xc8]);
    if let Some(s) = src {
        from_slot(a, s);
        field(a, 1);
        a.bytes(&[0x89, 0xc8])
    } else {
        a.bytes(&[0x8b, 0x44, 0xc7, 8]);
        cmp(a, HOLE);
        a.jcc(0x84, fail)
    }
}
pub(super) fn push(a: &mut Asm, base: usize, fail: usize) {
    load(a, base + 1);
    cmp(a, PUSH);
    a.jcc(0x85, fail);
    load(a, base);
    array_base(a, false, fail);
    a.bytes(&[0x8b, 0x0c, 0xc7, 0x3b, 0x4c, 0xc7, 4]);
    a.jcc(0x83, fail);
    a.bytes(&[0xff, 0xc1, 0x89, 0x0c, 0xc7, 0x01, 0xc8]);
    save(a, base);
    a.bytes(&[0x89, 0xc8, 0x0d]);
    a.bytes(&ZERO.to_le_bytes());
    save(a, base + 1);
    load(a, base);
    from_slot(a, base + 2);
    field(a, 0);
    load(a, base + 1);
}
