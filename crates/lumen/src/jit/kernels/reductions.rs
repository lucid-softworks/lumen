//! Call a checked reduction with no raw VM references escaping the call.
use super::{Asm, Source};
use crate::{bytecode::reductions, jit::JitCtx};
use std::{mem::ManuallyDrop, rc::Rc};

pub(in crate::jit) fn emit(a: &mut Asm, src: &Source<'_>, head: usize, jump: usize) {
    let Some((index, mask, phase)) = src
        .jit_ops()
        .get(head..jump)
        .and_then(reductions::candidate)
    else {
        return;
    };
    #[cfg(lumen_x64)]
    let skip = {
        let skip = a.label();
        a.mem(&[0x41, 0x80], 0xbf, i32::from(index) * 16);
        a.bytes(&[4]);
        a.jcc(0x85, skip);
        a.mem(&[0xf2, 0x41, 0x0f, 0x2c], 0x87, i32::from(index) * 16 + 8);
        if phase == 0 {
            a.bytes(&[0xa8, mask]);
        } else {
            a.bytes(&[0x24, mask, 0x3c, phase]);
        }
        a.jcc(0x85, skip);
        skip
    };
    #[cfg(lumen_arm64)]
    let _ = (index, mask, phase); // the common Rust entry samples the counter
    super::call_loop(a, run as *const () as usize, head as u64, jump as u32);
    #[cfg(lumen_x64)]
    a.bind(skip);
}

kernel! {
unsafe fn run(ctx:&JitCtx,head:u32,jump:u32) {
    if ctx.slots_packed || ctx.opstat_enabled || ctx.callstat_enabled {return;}
    // The executing activation owns the environment and wide slots.
    let env=(!ctx.env_raw.is_null()).then(||ManuallyDrop::new(Rc::from_raw(ctx.env_raw.cast())));
    let slots=std::slice::from_raw_parts_mut(ctx.slots,ctx.n_slots);
    reductions::advance(&*ctx.interp,&*ctx.chunk,env.as_deref(),slots,head as usize,jump as usize);
}
}
