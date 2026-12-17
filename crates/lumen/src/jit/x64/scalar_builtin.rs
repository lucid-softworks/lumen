//! One-argument numeric built-ins after the call cache has validated
//! identity, realm and epoch. No observable conversion can run here.
use super::Asm;
use crate::{
    builtins::scalar,
    bytecode::CallIc,
    interpreter::{GC_CALL_POLL_MASK, MAX_EVAL_DEPTH},
    jit::JitCtx,
    value::Value,
};

unsafe extern "sysv64" fn invoke<const METHOD: bool>(
    ctx: *mut JitCtx,
    tag: u8,
    sp: *mut Value,
) -> u32 {
    let ctx = unsafe { &mut *ctx };
    let i = unsafe { &mut *ctx.interp };
    let tick = i.gc_tick.wrapping_add(1);
    if ctx.opstat_enabled
        || ctx.callstat_enabled
        || i.depth >= MAX_EVAL_DEPTH
        || tick & GC_CALL_POLL_MASK == 0
        || i.pending_tail.is_some()
    {
        return 0;
    }
    let Value::Num(x) = (unsafe { &*sp.sub(1) }) else {
        return 0;
    };
    let Some(value) = scalar::evaluate(tag, *x) else {
        return 0;
    };
    // A scalar operation does not inspect this, new.target or the call
    // frame. Only the GC tick and ownership transfer survive the call.
    i.gc_tick = tick;
    unsafe {
        std::ptr::drop_in_place(sp.sub(2));
        if METHOD {
            std::ptr::drop_in_place(sp.sub(3));
        }
        sp.sub(if METHOD { 3 } else { 2 }).write(Value::Num(value));
    }
    1
}

pub(super) fn emit(a: &mut Asm, method: bool, checked: usize, done: usize) {
    let next = a.label();
    a.mem(
        &[0x41, 0x0f, 0xb6],
        0xb0,
        std::mem::offset_of!(CallIc, intrinsic) as i32,
    );
    a.bytes(&[0x83, 0xfe, scalar::BASE]);
    a.jcc(0x82, next);
    // The aligned dispatch stub has a spare word for the checked
    // helper's packed cache way and PC. No direct entry follows here.
    a.bytes(&[
        0x4c, 0x89, 0x14, 0x24, 0x4c, 0x89, 0xe7, 0x4c, 0x89, 0xea, 0x48, 0xb8,
    ]);
    let handler = if method {
        invoke::<true>
    } else {
        invoke::<false>
    };
    a.bytes(&(handler as *const () as usize).to_le_bytes());
    a.bytes(&[0xff, 0xd0, 0x4c, 0x8b, 0x14, 0x24, 0x85, 0xc0]);
    a.jcc(0x84, checked);
    a.add_sp(if method { -32 } else { -16 });
    a.jmp(done);
    a.bind(next);
}

#[cfg(test)]
#[test]
fn numeric_calls_recheck_identity_and_coercion() {
    use crate::{bytecode::Tier, Completion, Engine};
    for tier in [Tier::Interp, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let code = r#"
            function call(holder, n) { return holder.f(n); }
            function plain(f,n) { return f(n); }
            let h={f:parseInt}, log=[];
            for(let j=0;j<500;j++){
                if(call(h,j+0.4)!==j || plain(Math.abs,-j)!==j)throw j;
            }
            log.push(call(h,1e-7),Object.is(call(h,-0),0), Object.is(call(h,-0.3),-0));
            h.f=Math.sin;
            log.push(Object.is(call(h,-0),-0));
            log.push(call(h,{valueOf(){log.push('value');h.f=Math.cos;return 0}}));
            log.push(call(h,0));
            h.f=function(n){return this===h ? n+9 : 0};
            log.push(call(h,1));
            h.f=Math.abs;
            try{call(h,Symbol())}catch(e){log.push(e.name)}
            try{plain(parseInt,{toString(){throw 42}})}catch(e){log.push(e)}
            log.join(',')
        "#;
        match engine.eval(code, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "1,true,true,true,value,0,1,10,TypeError,42"),
            Completion::Throw { name, message } => panic!("{name}: {message}"),
        }
    }
}
