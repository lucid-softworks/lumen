//! ARM64 array kernel entry. Keep plans pinned for the lifetime of the
//! containing image. The code immediately following the stub is a separate
//! function called by the runtime only after validating every input.
use super::{Asm, Op, Source, UpdKind};
use crate::{
    jit::JitCtx,
    value::{Exotic, Value},
};
use std::{mem::ManuallyDrop, rc::Rc};
mod dense;
mod fill;
pub(in crate::jit) mod nested;
mod rect;

#[allow(clippy::vec_box)]
pub(in crate::jit) type Pins = Vec<Box<Guards>>;
pub(in crate::jit) enum Guards {
    Affine(Affine),
    Nested(nested::Plan),
    Dense(dense::Plan),
    Fill(fill::Fill),
    Rect(rect::Rect),
}

pub(in crate::jit) fn emit(
    a: &mut Asm,
    s: &Source<'_>,
    pcs: &[usize],
    head: usize,
    end: usize,
    pins: &mut Pins,
) -> bool {
    end + 1 < pcs.len()
        && (rect::emit(a, s, pcs, head, end, pins)
            || nested::emit(a, s, pcs, head, end, pins)
            || dense::emit(a, s, pcs, head, end, pins)
            || fill::emit(a, s, pcs, head, end, pins)
            || scaled::emit(a, s, pcs, head, end, pins))
}
mod memo;
mod scaled;
include!("affine.rs");
pub(super) fn arithmetic(op: u8) -> u32 {
    match op {
        0x58 => 0,
        0x5c => 1,
        0x59 => 2,
        0x5e => 3,
        _ => unreachable!(),
    }
}
fn enter(
    a: &mut Asm,
    plan: u64,
    entry: u64,
    exit: usize,
    alt: Option<usize>,
    words: Vec<u32>,
) -> usize {
    a.mov(0, 19);
    a.mov_imm64(1, plan);
    a.mov_imm64(16, entry);
    a.buf.push(0x10000062); // adr x2, .+12
    a.blr(16);
    let resume = a.new_label();
    a.b(resume);
    let body = a.new_label();
    a.bind(body);
    a.buf.extend(words);
    a.bind(resume);
    a.uxtb(0, 0);
    if let Some(to) = alt {
        a.cmp_imm_w(0, 2);
        a.b_cond(crate::jit::C_EQ, to);
    }
    a.cbnz(0, false, exit);
    body
}

#[cfg(test)]
thread_local! {static TRIPS: std::cell::Cell<usize> = const {std::cell::Cell::new(0)};}
