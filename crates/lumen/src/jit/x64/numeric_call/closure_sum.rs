//! Numeric entries for closed reductions. Workers receive only scalar
//! immediates and opaque addresses owned by the pinned chunk.
use super::{Asm, Source};
use crate::{bytecode::closure_sum::Plan, jit::JitCtx, value::Value};
use std::rc::Rc;

// The ordinary numeric ABI proved the callee identity, epoch and realm.
// Reject the register and predicate conventions before touching operands.
unsafe extern "sysv64" fn reduce(
    raw: *mut JitCtx,
    top: *mut Value,
    encoding: u32,
    scale: i64,
    bias: i64,
    calls: u32,
) -> *mut Value {
    let miss = std::ptr::null_mut();
    if !matches!(encoding, 2 | 3) {
        return miss;
    }
    let ctx = &*raw;
    let callee = top.sub(2);
    let result = callee.sub((encoding & 1) as usize);
    if ctx.opstat_enabled || ctx.callstat_enabled
        || (encoding == 3 && !matches!(*result, Value::Undefined))
        // The return address is in the callee's own code allocation.
        || !matches!(&*callee, Value::Obj(f) if Rc::strong_count(f) > 1)
    {
        return miss;
    }
    let plan = Plan { scale, bias, calls };
    let Some(value) = plan.run(&mut *ctx.interp, std::slice::from_ref(&*top.sub(1))) else {
        return miss;
    };
    // The argument was numeric and the optional receiver undefined.
    std::ptr::drop_in_place(callee);
    result.write(value);
    result.add(1)
}

// The identity-checked callee keeps both its environment and the immutable
// plan in its Chunk alive. No call-out can invalidate the IC during entry.
unsafe extern "sysv64" fn run_loop(
    raw: *mut JitCtx,
    top: *mut Value,
    encoding: u32,
    plan: *const crate::bytecode::closure_loop::Plan,
    ic: *const crate::bytecode::CallIc,
) -> *mut Value {
    let miss = std::ptr::null_mut();
    if !matches!(encoding, 2 | 3) {
        return miss;
    }
    let ctx = &*raw;
    let callee = top.sub(2);
    let result = callee.sub((encoding & 1) as usize);
    if ctx.opstat_enabled
        || ctx.callstat_enabled
        || (encoding == 3 && !matches!(*result, Value::Undefined))
        || !matches!(&*callee,Value::Obj(f) if Rc::strong_count(f)>1)
    {
        return miss;
    }
    let Value::Num(n) = *top.sub(1) else {
        return miss;
    };
    let x = n as i32;
    let i = &mut *ctx.interp;
    if (x as f64).to_bits() != n.to_bits()
        || i.depth + 1 >= crate::interpreter::MAX_EVAL_DEPTH
        || i.constructing
        || i.multi_realm()
    {
        return miss;
    }
    let Some(n) = (*plan).run(i, &*ic, x) else {
        return miss;
    };
    std::ptr::drop_in_place(callee);
    result.write(Value::Num(n));
    result.add(1)
}

pub(super) fn emit(a: &mut Asm, source: &Source<'_>) -> Option<usize> {
    let kernel = match source {
        Source::Live(chunk) => chunk.closure_loop().map(|p| p as *const _ as usize),
        Source::Owned(snapshot) => snapshot.closure_loop,
    };
    let plan = match source {
        Source::Live(chunk) => Plan::build(chunk),
        Source::Owned(snapshot) => snapshot.closure_sum,
    };
    if kernel.is_none() && plan.is_none() {
        return None;
    }
    let start = a.code.len();
    let miss = a.label();
    // Register-only callers keep additional live registers across a miss.
    a.bytes(&[0x31, 0xc0, 0x85, 0xc9]); // xor eax,eax; test ecx,ecx
    a.jcc(0x88, miss); // negative encoding

    // Preserve the IC and helper argument across SysV dispatch. The third
    // push aligns the stack and saves the encoding for a declined call.
    a.bytes(&[0x41, 0x50, 0x41, 0x52, 0x51]);
    a.bytes(&[0x4c, 0x89, 0xe7, 0x4c, 0x89, 0xee, 0x89, 0xca]); // rdi=ctx, rsi=sp, edx=encoding
    a.bytes(&[0x48, 0xb9]);
    if let Some(kernel) = kernel {
        a.bytes(&kernel.to_le_bytes());
        a.bytes(&[0x48, 0xb8]);
        a.bytes(&(run_loop as *const () as usize).to_le_bytes());
    } else {
        let plan = plan.unwrap();
        a.bytes(&plan.scale.to_le_bytes());
        a.bytes(&[0x49, 0xb8]);
        a.bytes(&plan.bias.to_le_bytes());
        a.bytes(&[0x41, 0xb9]);
        a.bytes(&plan.calls.to_le_bytes());
        a.bytes(&[0x48, 0xb8]);
        a.bytes(&(reduce as *const () as usize).to_le_bytes());
    }
    a.bytes(&[0xff, 0xd0, 0x59, 0x41, 0x5a, 0x41, 0x58]);
    a.bytes(&[0x48, 0x85, 0xc0]);
    a.jcc(0x84, miss);
    a.bytes(&[0x49, 0x89, 0xc5]); // commit r13=sp
    a.bytes(&[0xb8, 1, 0, 0, 0]);
    a.bind(miss);
    a.bytes(&[0xc3]);
    Some(start)
}
