//! Speculative calls to a numeric leaf. The callee accepts the register
//! convention only when it has no observable effects, heap accesses or
//! activation. A miss at any point discards intermediate values. GC polls
//! must also be transactional: test each tick, commit once per expression.
use super::Asm;
use crate::bytecode::{CallIc, CALL_IC_EPOCH, CALL_IC_NUMERIC};
use crate::interpreter::InterpLayout;
use crate::jit::{JitCode, JitCtx};
use std::mem::offset_of;

pub(super) fn resolve(a: &mut Asm, layout: &crate::value::JitLayout, cache: usize, miss: usize) {
    // r10 is the live borrowed callee. The first IC way must still
    // describe that function in this realm and code generation.
    a.bytes(&[0x49, 0x81, 0xc2]);
    a.bytes(&(layout.gc_data_off as i32).to_le_bytes());
    a.bytes(&[0x49, 0xb8]);
    a.bytes(&cache.to_le_bytes());
    a.mem(&[0x4d, 0x3b], 0x90, offset_of!(CallIc, callee) as i32);
    a.jcc(0x85, miss);
    a.mem(&[0x41, 0xf6], 0x80, offset_of!(CallIc, direct) as i32);
    a.bytes(&[CALL_IC_NUMERIC]);
    a.jcc(0x84, miss);
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(&CALL_IC_EPOCH as *const _ as u64).to_le_bytes());
    a.bytes(&[0x8b, 0x00]);
    a.mem(&[0x41, 0x3b], 0x80, offset_of!(CallIc, epoch) as i32);
    a.jcc(0x85, miss);
    a.bytes(&[0x49, 0x8b, 0x84, 0x24]);
    a.bytes(&(offset_of!(JitCtx, genv) as i32).to_le_bytes());
    a.mem(&[0x49, 0x3b], 0x80, offset_of!(CallIc, global_env) as i32);
    a.jcc(0x85, miss);
    a.mem(&[0x49, 0x8b], 0x80, offset_of!(CallIc, code) as i32);
}

pub(super) fn invoke(
    a: &mut Asm,
    layout: &crate::value::JitLayout,
    cache: usize,
    dst: u8,
    cached: bool,
    miss: usize,
) {
    if !cached {
        resolve(a, layout, cache, miss);
        a.bytes(&[0x49, 0x89, 0xc0]); // r8 = JitCode
    }
    if dst != 0 {
        a.bytes(&[0x0f, 0x28, 0xf8]);
    } // preserve lhs in xmm7
    a.bytes(&[0x0f, 0x28, 0xf0 | dst]); // xmm6 = argument
    if cached {
        a.bytes(&[0x48, 0x89, 0xf0]);
    } else {
        a.bytes(&[0x4c, 0x89, 0xc0]);
    }
    a.bytes(&[0xb9]);
    a.bytes(&super::super::numeric_call::REGISTER.to_le_bytes());
    a.bytes(&[0xff, 0x90]);
    a.bytes(&(offset_of!(JitCode, numeric_entry) as i32).to_le_bytes());
    a.bytes(&[0x85, 0xc0]);
    a.jcc(0x84, miss);
    if dst != 0 {
        a.bytes(&[0x0f, 0x28, 0xc8, 0x0f, 0x28, 0xc7]);
    }
}

// All callees in one arithmetic expression are pure numeric leaves.
// Check the whole interval before entry so the first due poll, including
// a wrapped counter, still runs through the regular call machinery.
pub(in super::super) fn poll(a: &mut Asm, interp: &InterpLayout, count: u8, miss: usize) {
    if count == 0 {
        return;
    }
    const MASK: u32 = crate::interpreter::GC_CALL_POLL_MASK;
    const {
        assert!(MASK >= 32 && (MASK + 1).is_power_of_two());
    }
    a.bytes(&[0x4d, 0x8b, 0x5c, 0x24, 0x48]); // interp
    a.mem(&[0x41, 0x81], 0xbb, interp.depth as i32);
    a.bytes(&crate::interpreter::MAX_EVAL_DEPTH.to_le_bytes());
    a.jcc(0x83, miss);
    a.mem(&[0x41, 0x8b], 0x83, interp.gc_tick as i32);
    a.bytes(&[0x25]);
    a.bytes(&MASK.to_le_bytes());
    a.bytes(&[0x3d]);
    a.bytes(&(MASK - u32::from(count)).to_le_bytes());
    a.jcc(0x87, miss);
}

pub(in super::super) fn commit(a: &mut Asm, interp: &InterpLayout, count: u8) {
    if count != 0 {
        a.bytes(&[0x4d, 0x8b, 0x5c, 0x24, 0x48]);
        a.mem(&[0x41, 0x83], 0x83, interp.gc_tick as i32);
        a.bytes(&[count]);
    }
}

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    #[test]
    fn scalar_calls_exit_on_replacement_coercion_and_exceptions() {
        let source = r#"
            var src=new Float64Array([-8, 5, -0, NaN]);
            function mag(x) { if (x<0) return 0-x; return x; }
            function scale(x) { return x*3+1; }
            function bits(x) { return (x>>2) ^ 1; }
            function apply(i,j) {
                var x=mag(src[i]), y=scale(src[j]);
                if (!(scale(x)>=mag(y))) return -1;
                var t=bits(x)+bits(y);
                return t;
            }
            function compare(a,b){if(mag(a)<mag(b))return 1; return 0;}
            function check(v){if(!v)throw Error('unary');}
            for(var i=0;i<5000;++i){
                check(apply(0,1)===8 && apply(1,0)===-1 && apply(0,3)===-1);
                check(compare(i,-i-1)===1);
            }
            var log="";
            var obj = {valueOf(){log+="v";return 2;}};
            check(compare(obj,3)===1 && log==="vv");
            mag=function(x){log+="m";if(x===9)throw 77;return x;};
            try {compare(7,9);}catch(e){check(e===77);}
            check(log==="vvmm");
            mag = new Proxy(scale,{apply(f,r,a){log+="p"; return a[0];}});
            check(compare(1,2)===1 && log==="vvmmpp");
            true
        "#;
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(8);
            match engine.eval(source, false).unwrap() {
                Completion::Value(v) => assert_eq!(v, "true", "{tier:?}"),
                Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
            }
        }
    }
}
