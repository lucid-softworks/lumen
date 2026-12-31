//! A shared call stub per caller. The inline probe has proved identity, epoch
//! and realm. Move the frame owners and call the cached machine entry
//! from one native frame. No IC borrow survives the call.
use super::Asm;
use crate::{
    bytecode::{drop_frame_slots, finish_frame, CallIc, Chunk},
    interpreter::{FnFrame, GC_CALL_POLL_MASK, MAX_EVAL_DEPTH},
    jit::JitCtx,
    value::Value,
};
use std::{
    mem::{offset_of, replace},
    ptr,
};

struct Saved {
    base: *mut Value,
    slots: *mut Value,
    env: *const u8,
    parent: *const u8,
    chunk: *const Chunk,
    this: *const Value,
    count: usize,
    floor: usize,
}

// The low bit of a nonzero result distinguishes an escaping exception.
unsafe extern "C" fn invoke<const METHOD: bool>(
    raw: *mut JitCtx,
    ic: *const CallIc,
    sp: *mut Value,
    argc: usize,
    caller_frame: *const crate::interpreter::InlineFrame,
) -> usize {
    let method = METHOD;
    let ctx = &mut *raw;
    let ic = &*ic;
    let args = sp.sub(argc);
    let callee = args.sub(1);
    if ic.direct & 9 != 9
        || (ic.direct & 4 == 0 && !(*ic.chunk_raw).inline_attempted.get())
        || (ic.direct & 2 != 0 && ctx.global_body.is_null())
        || (ic.uses_this && !ic.strict && (!method || !matches!(*callee.sub(1), Value::Obj(_))))
        || (argc > ic.n_params as usize && (*ic.chunk_raw).has_activation_properties())
        || ctx.opstat_enabled
        || ctx.callstat_enabled
        || ctx.error.is_some()
        || !matches!(ctx.ret, Value::Undefined)
    {
        return 0;
    }
    let i = &mut *ctx.interp;
    // The call operands live at the top of this allocation. The callee
    // may overwrite its arguments and unused space above them, but must
    // leave the receiver, callee and all lower caller operands untouched.
    let count = ic.n_slots as usize;
    let available = (ctx.stack_limit as usize - args as usize) / size_of::<Value>();
    debug_assert_eq!(ic.max_stack as usize, (*ic.code).max_stack);
    let borrowed = count + ic.max_stack as usize <= available;
    let tick = i.gc_tick.wrapping_add(1);
    if i.depth >= MAX_EVAL_DEPTH
        || tick & GC_CALL_POLL_MASK == 0
        || i.constructing
        || !matches!(i.new_target, Value::Undefined)
        || (!borrowed && i.frame_pool.0.is_empty())
        || i.fn_frames.len() == i.fn_frames.capacity()
    {
        return 0;
    }
    // Site::read leaves dynamic inline chains on the checked helper.
    if let Some(caller) = i.fn_frames.last_mut() {
        caller.inline = caller_frame;
    }
    // Before the one-shot inline pass an entry must allow a graph to
    // appear later. Most such callees never acquire one. Avoid making
    // another native call just to discover the graph cell is still empty.
    if ic.direct & crate::bytecode::CALL_IC_ARRAY_LOOP != 0
        || (ic.direct & crate::bytecode::CALL_IC_GRAPH_PROBE != 0
            && (*ic.chunk_raw).graph_code.get().is_some())
        || (method
            && ic.uses_this
            && ic.env == std::rc::Rc::as_ptr(&i.global_env)
            && matches!((*ic.chunk_raw).numeric_trace.get(), Some(Some(_))))
    {
        // Entries filled before inline recompilation (bit 2 clear) may
        // acquire a graph without changing the call cache epoch.
        if let Some(result) = specialized(i, ic, callee, args, argc, method, tick) {
            return result;
        }
    }
    let seed = argc.min(ic.n_params as usize);
    if borrowed {
        enter::<METHOD, true>(raw, ic, args, argc, seed, count, tick)
    } else {
        pooled::<METHOD>(raw, ic, args, argc, seed, count, tick)
    }
}

// Keep the pool ownership and frame-limit changes out of the common
// borrowed-stack prologue. The invocation guards cover both paths.
#[inline(never)]
unsafe fn pooled<const METHOD: bool>(
    raw: *mut JitCtx,
    ic: &CallIc,
    args: *mut Value,
    argc: usize,
    seed: usize,
    count: usize,
    tick: u32,
) -> usize {
    enter::<METHOD, false>(raw, ic, args, argc, seed, count, tick)
}

// Specialize the common borrowed-stack path so it carries no buffer
// ownership, argument copies or stack-limit restoration across the call.
#[inline(always)]
unsafe fn enter<const METHOD: bool, const BORROWED: bool>(
    raw: *mut JitCtx,
    ic: &CallIc,
    args: *mut Value,
    argc: usize,
    seed: usize,
    count: usize,
    tick: u32,
) -> usize {
    let ctx = &mut *raw;
    let i = &mut *ctx.interp;
    let method = METHOD;
    let borrowed = BORROWED;
    let callee = args.sub(1);
    let old_limit = ctx.stack_limit;
    let slots = if borrowed {
        args
    } else {
        let base = i.frame_pool.0.pop().unwrap().as_ptr();
        ctx.stack_limit = base.add(crate::jit::FRAME_BUF);
        ptr::copy_nonoverlapping(args, base, seed);
        base
    };
    i.depth += 1;
    i.gc_tick = tick;
    let frame_index = i.fn_frames.len();
    i.fn_frames.push(FnFrame {
        fn_ptr: ic.callee,
        coro: i.cur_coro,
        strict: ic.strict,
        extra: None,
        inline: ptr::null(),
    });
    for k in seed..argc {
        ptr::drop_in_place(args.add(k));
    }
    for k in seed..count {
        slots.add(k).cast::<u8>().write(0);
    }
    // A method's receiver stays rooted below the callee and arguments.
    // No nested frame can overwrite it before finish consumes that owner.
    let receiver = if method {
        callee.sub(1)
    } else {
        ptr::null_mut()
    };
    const UNDEFINED: &Value = &Value::Undefined;
    let this = if method {
        receiver.cast_const()
    } else {
        UNDEFINED
    };
    let s = Saved {
        base: replace(&mut ctx.stack_base, slots.add(count)),
        slots: replace(&mut ctx.slots, slots),
        env: replace(&mut ctx.env_raw, ic.env.cast()),
        parent: replace(&mut ctx.env_parent_raw, ptr::null()),
        chunk: replace(&mut ctx.chunk, ic.chunk_raw),
        this: replace(&mut ctx.this_raw, this),
        count: replace(&mut ctx.n_slots, count),
        floor: replace(&mut ctx.handler_floor, ctx.handlers.len()),
    };
    let entry: crate::jit::Entry = std::mem::transmute(ic.code_mem);
    // Only functions with observable activation state need this stack
    // record. In the common case skip touching the callee chunk entirely.
    debug_assert_eq!(ic.compiled_frame, (*ic.chunk_raw).needs_compiled_frame());
    let ok = if ic.compiled_frame {
        let mut cf_node = crate::interpreter::CompiledFrame {
            frame_index,
            chunk: ic.chunk_raw,
            slots,
            slots_packed: std::cell::Cell::new(ptr::null()),
            n_slots: count,
            raw_args: None,
            argc,
            surplus: (ptr::null(), 0),
            prev: ptr::null(),
        };
        let _guard = crate::interpreter::CompiledFrameGuard::push(i as *mut _, &mut cf_node);
        entry(raw)
    } else {
        entry(raw)
    };
    (*raw).this_raw = s.this;
    // Release the receiver before a pending tail call can re-enter JS.
    if method && !matches!(*receiver, Value::Undefined) {
        drop_frame_slots(receiver, 1, &*(*raw).interp);
    }
    let ctx = &mut *raw;
    let i = &mut *ctx.interp;
    let threw = if borrowed && ok == 1 && ctx.final_sp == ctx.stack_base && i.pending_tail.is_none()
    {
        // Common return: no operand cleanup, buffer recycling or trampoline.
        drop_frame_slots(slots, count, i);
        i.fn_frames.pop();
        i.depth -= 1;
        false
    } else {
        finish_frame(raw, ok != 1, !borrowed)
    };
    let ctx = &mut *raw;
    if !borrowed {
        ctx.stack_limit = old_limit;
    }
    ctx.handlers.truncate(ctx.handler_floor);
    ctx.stack_base = s.base;
    ctx.slots = s.slots;
    ctx.env_raw = s.env;
    ctx.env_parent_raw = s.parent;
    ctx.chunk = s.chunk;
    ctx.n_slots = s.count;
    ctx.handler_floor = s.floor;
    // The identity probe proved an object, and the callee never owned
    // this slot. Release the Rc directly, including a possible last owner.
    let Value::Obj(function) = &mut *callee else {
        unreachable!()
    };
    drop(ptr::read(function));
    let result = callee.sub(usize::from(method));
    if threw {
        return result as usize | 1;
    }
    // Move the return value straight into the vacated caller slot. The
    // operand stack is disjoint from JitCtx and neither operation can unwind.
    let ret = &raw mut ctx.ret;
    ptr::copy_nonoverlapping(ret, result, 1);
    ret.write(Value::Undefined);
    result.add(1) as usize
}

#[inline(never)]
unsafe fn specialized(
    i: &mut crate::interpreter::Interp,
    ic: &CallIc,
    callee: *mut Value,
    args: *mut Value,
    argc: usize,
    method: bool,
    tick: u32,
) -> Option<usize> {
    let global = ic.env == std::rc::Rc::as_ptr(&i.global_env);
    let chunk = &*ic.chunk_raw;
    let result = callee.sub(usize::from(method));
    let receiver = if method { &*result } else { &Value::Undefined };
    let inputs = std::slice::from_raw_parts(args, argc);
    let mut value = None;
    if global && method {
        if let Some(Some(trace)) = chunk.numeric_trace.get() {
            value = trace.run(i, receiver, inputs);
        }
    }
    if value.is_none() && ic.direct & crate::bytecode::CALL_IC_GRAPH_PROBE != 0 {
        if let Some(code) = chunk
            .graph_code
            .get()
            .filter(|code| code.local_only || global)
        {
            value = code.run_call(i, receiver, inputs);
        }
    }
    if value.is_none()
        && method
        && ic.direct & crate::bytecode::CALL_IC_ARRAY_LOOP != 0
        && super::array_loop::nested::direct(
            i,
            ic,
            receiver,
            std::slice::from_raw_parts_mut(args, argc.min(ic.n_params as usize)),
        )
    {
        value = Some(Value::Undefined);
    }
    let value = value?;
    i.gc_tick = tick;
    for k in 0..argc {
        ptr::drop_in_place(args.add(k));
    }
    ptr::drop_in_place(callee);
    if method {
        ptr::drop_in_place(result);
    }
    result.write(value);
    Some(result.add(1) as usize)
}

pub(super) fn dispatch(a: &mut Asm, stub: usize, argc: u16) {
    let miss = a.label();
    a.bytes(&[0x41, 0xf6, 0x80]);
    a.bytes(&(offset_of!(CallIc, direct) as i32).to_le_bytes());
    a.bytes(&[8]);
    a.jcc(0x84, miss);
    a.bytes(&[0xb9]);
    a.bytes(&u32::from(argc).to_le_bytes());
    a.jmp(stub);
    a.bind(miss);
}

pub(super) fn emit<const METHOD: bool>(
    a: &mut Asm,
    stub: usize,
    checked: usize,
    done: usize,
    unwind: usize,
) {
    a.bind(stub);
    // Exchange the saved static frame for the checked helper argument.
    a.bytes(&[0x48, 0x8b, 0x04, 0x24, 0x4c, 0x89, 0x14, 0x24]);
    #[cfg(not(windows))]
    a.bytes(&[
        0x4c, 0x89, 0xe7, 0x4c, 0x89, 0xc6, 0x4c, 0x89, 0xea, 0x49, 0x89, 0xc0,
    ]);
    #[cfg(windows)]
    a.bytes(&[
        0x48, 0x83, 0xec, 48, 0x48, 0x89, 0x44, 0x24, 32, 0x49, 0x89, 0xc9, 0x4c, 0x89, 0xc2, 0x4d,
        0x89, 0xe8, 0x4c, 0x89, 0xe1,
    ]);
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(invoke::<METHOD> as *const () as usize).to_le_bytes());
    a.bytes(&[0xff, 0xd0]);
    #[cfg(windows)]
    a.bytes(&[0x48, 0x83, 0xc4, 48]);
    a.bytes(&[0x48, 0x85, 0xc0]);
    let committed = a.label();
    a.jcc(0x85, committed);
    a.bytes(&[0x4c, 0x8b, 0x14, 0x24]); // restore r10 only on decline
    a.jmp(checked);
    a.bind(committed);
    a.bytes(&[0x49, 0x89, 0xc5, 0x49, 0x83, 0xe5, 0xfe, 0xa8, 1]);
    a.jcc(0x85, unwind);
    a.jmp(done);
}
