//! A shared call stub per caller. The inline probe has proved identity, epoch
//! and realm. Rust moves the frame owners, then generated code calls the
//! cached machine entry directly. No IC borrow survives the call.
use super::Asm;
use crate::{
    bytecode::{jit_direct_finish, CallIc, Chunk},
    interpreter::{FnFrame, GC_CALL_POLL_MASK, MAX_EVAL_DEPTH},
    jit::JitCtx,
    value::Value,
};
use std::{
    mem::{offset_of, replace, size_of, take},
    ptr,
};

#[repr(C)]
struct Saved {
    // Filled by the stub, also available on a declined entry.
    packed: u32,
    kind: u32,
    base: *mut Value,
    slots: *mut Value,
    env: *const u8,
    parent: *const u8,
    chunk: *const Chunk,
    this: Value,
    count: usize,
    floor: usize,
    code: *const u8,
    offsets: *const u32,
    callee: *mut Value,
}

unsafe extern "C" fn enter(
    ctx: *mut JitCtx,
    ic: *const CallIc,
    sp: *mut Value,
    out: *mut Saved,
) -> *const u8 {
    let packed = ptr::addr_of!((*out).packed).read();
    let kind = ptr::addr_of!((*out).kind).read();
    let argc = (kind >> 1) as usize;
    let method = kind & 1 != 0;
    let ctx = &mut *ctx;
    let ic = &*ic;
    let args = sp.sub(argc);
    let callee = args.sub(1);
    if ic.direct & 9 != 9
        || (ic.direct & 4 == 0 && !(*ic.chunk_raw).inline_attempted.get())
        || argc > ic.n_params as usize
        || (ic.direct & 2 != 0 && ctx.global_body.is_null())
        || (ic.uses_this && !ic.strict && (!method || !matches!(*callee.sub(1), Value::Obj(_))))
        || ctx.opstat_enabled
        || ctx.callstat_enabled
        || ctx.error.is_some()
        || !matches!(ctx.ret, Value::Undefined)
    {
        return ptr::null();
    }
    let i = &mut *ctx.interp;
    let tick = i.gc_tick.wrapping_add(1);
    if i.depth >= MAX_EVAL_DEPTH
        || tick & GC_CALL_POLL_MASK == 0
        || i.constructing
        || !matches!(i.new_target, Value::Undefined)
        || i.frame_pool.0.is_empty()
        || i.fn_frames.len() == i.fn_frames.capacity()
    {
        return ptr::null();
    }
    (*ctx.chunk).record_jit_inline_location(ctx, (packed & 0xffff) as usize);
    let i = &mut *ctx.interp;
    let slots = i.frame_pool.0.pop().unwrap().as_ptr();
    i.depth += 1;
    i.gc_tick = tick;
    i.fn_frames.push(FnFrame {
        fn_ptr: ic.callee,
        coro: i.cur_coro,
        strict: ic.strict,
        extra: None,
        inline: ptr::null(),
    });
    let count = ic.n_slots as usize;
    ptr::copy_nonoverlapping(args, slots, argc);
    for k in argc..count {
        slots.add(k).cast::<u8>().write(0);
    }
    let this = if method {
        callee.sub(1).read()
    } else {
        Value::Undefined
    };
    out.write(Saved {
        packed,
        kind,
        callee,
        base: replace(&mut ctx.stack_base, slots.add(count)),
        slots: replace(&mut ctx.slots, slots),
        env: replace(&mut ctx.env_raw, ic.env.cast()),
        parent: replace(&mut ctx.env_parent_raw, ptr::null()),
        chunk: replace(&mut ctx.chunk, ic.chunk_raw),
        this: replace(&mut ctx.this_val, this),
        count: replace(&mut ctx.n_slots, count),
        floor: replace(&mut ctx.handler_floor, ctx.handlers.len()),
        code: replace(&mut ctx.code_base, ic.code_mem),
        offsets: replace(&mut ctx.pc_offsets, ic.pc_offs_ptr),
    });
    ic.code_mem
}

// Every epilogue sets final_sp. The caller's live top stays in r13.
// Use the low bit of the aligned result pointer for an escaping exception.
unsafe extern "C" fn leave(ctx: *mut JitCtx, saved: *mut Saved, ok: u32) -> usize {
    let s = saved.read();
    let threw = jit_direct_finish(ctx, ok ^ 1, ptr::null_mut());
    let ctx = &mut *ctx;
    ctx.handlers.truncate(ctx.handler_floor);
    ctx.stack_base = s.base;
    ctx.slots = s.slots;
    ctx.env_raw = s.env;
    ctx.env_parent_raw = s.parent;
    ctx.chunk = s.chunk;
    ctx.this_val = s.this;
    ctx.n_slots = s.count;
    ctx.handler_floor = s.floor;
    ctx.code_base = s.code;
    ctx.pc_offsets = s.offsets;
    ptr::drop_in_place(s.callee);
    let result = s.callee.sub((s.kind & 1) as usize);
    if threw != 0 {
        return result as usize | 1;
    }
    result.write(take(&mut ctx.ret));
    result.add(1) as usize
}

pub(super) fn dispatch(
    a: &mut Asm,
    stub: usize,
    argc: u16,
    method: bool,
    done: usize,
    unwind: usize,
) {
    let miss = a.label();
    a.bytes(&[0x41, 0xf6, 0x80]);
    a.bytes(&(offset_of!(CallIc, direct) as i32).to_le_bytes());
    a.bytes(&[8]);
    a.jcc(0x84, miss);
    a.bytes(&[0xb9]);
    a.bytes(&(u32::from(argc) * 2 + u32::from(method)).to_le_bytes());
    a.bytes(&[0xe8]);
    a.rel32(stub);
    a.bytes(&[0x48, 0x85, 0xc0]);
    a.jcc(0x84, miss);
    a.bytes(&[0x49, 0x89, 0xc5, 0x49, 0x83, 0xe5, 0xfe, 0xa8, 1]);
    a.jcc(0x85, unwind);
    a.jmp(done);
    a.bind(miss);
}

pub(super) fn emit(a: &mut Asm, stub: usize) {
    a.bind(stub);
    let off = if cfg!(windows) { 32u8 } else { 0 };
    let size = (size_of::<Saved>().next_multiple_of(16) as u32 + 8 + off as u32).to_le_bytes();
    a.bytes(&[0x48, 0x81, 0xec]);
    a.bytes(&size);
    a.bytes(&[0x44, 0x89, 0x54, 0x24, off, 0x89, 0x4c, 0x24, off + 4]); // packed, kind
    #[cfg(not(windows))]
    a.bytes(&[
        0x4c, 0x89, 0xe7, 0x4c, 0x89, 0xc6, 0x4c, 0x89, 0xea, 0x48, 0x89, 0xe1,
    ]); // ctx, IC, sp, saved
    #[cfg(windows)]
    a.bytes(&[
        0x4c, 0x89, 0xe1, 0x4c, 0x89, 0xc2, 0x4d, 0x89, 0xe8, 0x4c, 0x8d, 0x4c, 0x24, off,
    ]);
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(enter as *const () as usize).to_le_bytes());
    a.bytes(&[0xff, 0xd0, 0x44, 0x8b, 0x54, 0x24, off, 0x48, 0x85, 0xc0]);
    let end = a.label();
    a.jcc(0x84, end);
    #[cfg(not(windows))]
    a.bytes(&[
        0x4c, 0x89, 0xe7, 0xff, 0xd0, 0x4c, 0x89, 0xe7, 0x48, 0x89, 0xe6, 0x89, 0xc2,
    ]); // entry(ctx), then ctx, saved, ok
    #[cfg(windows)]
    a.bytes(&[
        0x4c, 0x89, 0xe1, 0xff, 0xd0, 0x4c, 0x89, 0xe1, 0x48, 0x8d, 0x54, 0x24, off, 0x41, 0x89,
        0xc0,
    ]);
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(leave as *const () as usize).to_le_bytes());
    a.bytes(&[0xff, 0xd0]);
    a.bind(end);
    a.bytes(&[0x48, 0x81, 0xc4]);
    a.bytes(&size);
    a.bytes(&[0xc3]);
}
