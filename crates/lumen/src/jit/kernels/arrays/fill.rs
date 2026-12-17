//! Straight-line maps from a counted induction variable to new array elements.
//! The entry stub resolves invariant inputs and proves all writes are plain
//! creations. The generated function sees only private doubles and pure math
//! entry points. A miss resumes at the original loop header without writes.
use super::*;
use crate::value::{Callable, Gc};

#[derive(Clone, Copy)]
enum Input {
    Local(u16),
    Name(u32),
    This,
    Field(usize, u32),
}
enum Expr {
    Index,
    Value(usize),
    Method(usize),
}
enum Step {
    Counter(u8),
    Number(u8, usize),
    Constant(u8, u64),
    Binary(u8, u8),
    Unary(usize),
    Store(usize),
}
pub(in crate::jit) struct Fill {
    counter: u16,
    limit: u16,
    inputs: Vec<Input>,
    outputs: Vec<usize>,
    steps: Vec<Step>,
}

impl Fill {
    fn plan(src: &Source<'_>, head: usize, jump: usize) -> Option<Self> {
        let [Op::LoadLocal(counter), Op::LoadLocal(limit), Op::Lt, Op::JumpIfFalse(exit), body @ .., Op::UpdateLocal(s, UpdKind::IncDiscard)] =
            src.jit_ops().get(head..jump)?
        else {
            return None;
        };
        if counter != s
            || counter == limit
            || *exit as usize != jump + 1
            || body.len() > 96
            || !body
                .iter()
                .any(|op| matches!(op, Op::SetElemDrop | Op::SetElemLocalDrop(_)))
        {
            return None;
        }
        let mut inputs = vec![];
        let mut outputs = vec![];
        let mut steps = vec![];
        let mut stack = vec![];
        let mut depth = 0u8;
        for (pc, &op) in body.iter().enumerate() {
            if depth == 0
                && (!stack.iter().any(|v| matches!(v, Expr::Index))
                    || matches!(op, Op::GetMethod(..))
                    || matches!(body.get(pc + 1), Some(Op::GetMethod(..))))
            {
                let input = match op {
                    Op::LoadLocal(k) if k == *counter => {
                        stack.push(Expr::Index);
                        continue;
                    }
                    Op::LoadLocal(k) => Input::Local(k),
                    Op::LoadName(_, c) => Input::Name(c),
                    Op::GetPropThis(key, _) => {
                        inputs.push(Input::This);
                        Input::Field(inputs.len() - 1, key)
                    }
                    Op::GetPropLocal(k, key, _) => {
                        inputs.push(Input::Local(k));
                        Input::Field(inputs.len() - 1, key)
                    }
                    Op::GetMethod(key, _) => {
                        let Expr::Value(i) = stack.pop()? else {
                            return None;
                        };
                        inputs.push(Input::Field(i, key));
                        stack.push(Expr::Method(inputs.len() - 1));
                        continue;
                    }
                    _ => return None,
                };
                stack.push(Expr::Value(inputs.len()));
                inputs.push(input);
                continue;
            }
            match op {
                Op::LoadLocal(k) if k == *counter => {
                    steps.push(Step::Counter(depth));
                    depth += 1;
                }
                Op::LoadLocal(k) => {
                    steps.push(Step::Number(depth, inputs.len()));
                    inputs.push(Input::Local(k));
                    depth += 1;
                }
                Op::LoadName(_, c) => {
                    steps.push(Step::Number(depth, inputs.len()));
                    inputs.push(Input::Name(c));
                    depth += 1;
                }
                Op::GetProp(key, _) => {
                    let Step::Number(r, i) = steps.pop()? else {
                        return None;
                    };
                    inputs.push(Input::Field(i, key));
                    steps.push(Step::Number(r, inputs.len() - 1));
                }
                Op::Const(k) => {
                    steps.push(Step::Constant(depth, src.jit_const_num(k)?));
                    depth += 1;
                }
                Op::Add | Op::Sub | Op::Mul | Op::Div if depth >= 2 => {
                    depth -= 1;
                    steps.push(Step::Binary(
                        depth - 1,
                        match op {
                            Op::Add => 0x58,
                            Op::Sub => 0x5c,
                            Op::Mul => 0x59,
                            _ => 0x5e,
                        },
                    ));
                }
                Op::CallWithThis(1, _) if depth == 1 => {
                    let Expr::Method(i) = stack.pop()? else {
                        return None;
                    };
                    steps.push(Step::Unary(i));
                }
                Op::SetElemDrop | Op::SetElemLocalDrop(_) if depth == 1 => {
                    if !matches!(stack.pop()?, Expr::Index) {
                        return None;
                    }
                    let i = if let Op::SetElemLocalDrop(k) = op {
                        inputs.push(Input::Local(k));
                        inputs.len() - 1
                    } else {
                        let Expr::Value(i) = stack.pop()? else {
                            return None;
                        };
                        i
                    };
                    steps.push(Step::Store(outputs.len()));
                    outputs.push(i);
                    depth = 0;
                }
                _ => return None,
            }
            if depth > 6 {
                return None;
            }
        }
        if depth != 0 || !stack.is_empty() || outputs.is_empty() {
            return None;
        }
        Some(Self {
            counter: *counter,
            limit: *limit,
            inputs,
            outputs,
            steps,
        })
    }
}

#[cfg(lumen_arm64)]
type Kernel = unsafe extern "C" fn(*const usize, usize, usize);
#[cfg(lumen_x64)]
type Kernel = unsafe extern "sysv64" fn(*const usize, usize, usize);
#[cfg(lumen_arm64)]
unsafe extern "C" fn enter(ctx: *mut JitCtx, plan: *const Fill, kernel: Kernel) -> u32 {
    u32::from(run(&*ctx, &*plan, kernel).is_some())
}
#[cfg(lumen_x64)]
unsafe extern "sysv64" fn enter(ctx: *mut JitCtx, plan: *const Fill, kernel: Kernel) -> u32 {
    u32::from(run(&*ctx, &*plan, kernel).is_some())
}

unsafe fn run(ctx: &JitCtx, p: &Fill, kernel: Kernel) -> Option<()> {
    let slots = std::slice::from_raw_parts(ctx.slots, ctx.n_slots);
    let number = |k: u16| match slots[k as usize] {
        Value::Num(x) if !x.is_sign_negative() => natural(x),
        _ => None,
    };
    let start = number(p.counter)?;
    let len = number(p.limit)?;
    if len.checked_sub(start)? < 32
        || start > 4096
        || len.checked_mul(p.outputs.len())? > crate::interpreter::MAX_ARRAY_OP_LEN
    {
        return None;
    }
    let interp = &*ctx.interp;
    let chunk = &*ctx.chunk;
    let mut values: Vec<Value> = Vec::with_capacity(p.inputs.len());
    for &input in &p.inputs {
        values.push(match input {
            Input::Local(s) => slots[s as usize].clone(),
            Input::This => (*ctx.this_raw).clone(),
            Input::Name(c) => {
                if ctx.env_raw.is_null() {
                    return None;
                }
                let env = ManuallyDrop::new(Rc::from_raw(ctx.env_raw.cast()));
                chunk.name_ic_hit(interp, &env, c)?
            }
            Input::Field(i, key) => {
                let Value::Obj(obj) = &values[i] else {
                    return None;
                };
                let b = obj.try_borrow().ok()?;
                let key = chunk.jit_name(key);
                if !b.ic_plain.get()
                    || !matches!(b.exotic, Exotic::None)
                    || !interp.ordinary_get_ptr(Rc::as_ptr(obj) as usize)
                    || crate::value::canonical_index(key).is_some()
                {
                    return None;
                }
                let prop = b.props.get(key)?;
                if prop.accessor() {
                    return None;
                }
                prop.value()
            }
        });
    }
    let mut args = vec![0usize; p.inputs.len()];
    for step in &p.steps {
        match *step {
            Step::Number(_, i) => {
                let Value::Num(x) = values[i] else {
                    return None;
                };
                args[i] = x.to_bits() as usize;
            }
            Step::Unary(i) => {
                let Value::Obj(f) = &values[i] else {
                    return None;
                };
                let Callable::Native(fun) = f.try_borrow().ok()?.call else {
                    return None;
                };
                args[i] = crate::builtins::scalar::unary_intrinsic(fun as usize)? as usize;
            }
            _ => {}
        }
    }
    let mut outputs: Vec<(&Gc, Vec<f64>)> = vec![];
    for &i in &p.outputs {
        let Value::Obj(obj) = &values[i] else {
            return None;
        };
        if outputs.iter().any(|(o, _)| Rc::ptr_eq(o, obj)) || !interp.array_append_unshadowed(obj) {
            return None;
        }
        let b = obj.try_borrow_mut().ok()?;
        if !b.ic_plain.get() || !matches!(b.exotic, Exotic::Array) || !b.extensible {
            return None;
        }
        let data = b.props.fill_prefix(start, len)?;
        outputs.push((obj, data));
    }
    let width = outputs.len();
    let mut data = Vec::with_capacity(len * width);
    for row in 0..start {
        for (_, prefix) in &outputs {
            data.push(prefix[row]);
        }
    }
    args.push(data.as_mut_ptr() as usize);
    // The kernel writes one complete row per iteration. Its only calls
    // are non-throwing unary numeric functions. No JS state changes until
    // all rows have been initialized.
    split(start, len, |lo, hi| kernel(args.as_ptr(), lo, hi));
    data.set_len(len * width);
    let data = std::sync::Arc::new(data);
    for (offset, (obj, _)) in outputs.into_iter().enumerate() {
        obj.borrow_mut()
            .props
            .publish_fill(data.clone(), offset, width);
    }
    ctx.slots
        .add(p.counter as usize)
        .write(Value::Num(len as f64));
    #[cfg(test)]
    TRIPS.set(TRIPS.get() + len - start);
    Some(())
}

/// Split only large collections of independent rows. A worker creation
/// failure leaves its interval with the caller. No worker sees the VM.
fn split(start: usize, end: usize, f: impl Fn(usize, usize) + Sync) {
    let workers = ((end - start) / 32768).clamp(1, 6);
    if workers == 1 {
        f(start, end);
        return;
    }
    // Claim ranges on demand. A descheduled worker can hold up only
    // one chunk, and the caller also drains the queue on spawn failure.
    use std::sync::atomic::{AtomicUsize, Ordering};
    let next = AtomicUsize::new(start);
    let run = || loop {
        let lo = next.fetch_add(8192, Ordering::Relaxed);
        if lo >= end {
            break;
        }
        f(lo, (lo + 8192).min(end));
    };
    std::thread::scope(|scope| {
        for _ in 1..workers {
            if std::thread::Builder::new()
                .stack_size(128 * 1024)
                .spawn_scoped(scope, &run)
                .is_err()
            {
                break;
            }
        }
        run();
    });
}

#[cfg(lumen_arm64)]
pub(super) fn emit(
    a: &mut Asm,
    s: &Source<'_>,
    pcs: &[usize],
    head: usize,
    end: usize,
    pins: &mut Pins,
) -> bool {
    let Some(plan) = Fill::plan(s, head, end) else {
        return false;
    };
    let pin = Box::new(Guards::Fill(plan));
    let Guards::Fill(p) = &*pin else {
        unreachable!()
    };
    let mut k = Asm::new();
    k.stp_pre(19, 30, -16);
    k.stp_pre(20, 21, -16);
    k.stp_pre(22, 23, -16);
    k.mov(19, 0); // input table
    k.mov(20, 1); // counter
    k.mov(21, 2); // end
    k.ldr_imm(22, 19, 8 * p.inputs.len() as u32);
    // The worker starts at a possibly nonzero row.
    k.mov_imm64(23, p.outputs.len() as u64);
    k.buf.push(0x9b177e89); // mul x9, x20, x23
    k.add_shifted(22, 22, 9, 3);
    let repeat = k.new_label();
    k.bind(repeat);
    for step in &p.steps {
        match *step {
            Step::Number(r, i) => k.ldr_d_imm(r.into(), 19, 8 * i as u32),
            Step::Constant(r, bits) => {
                k.mov_imm64(9, bits);
                k.fmov_d_x(r.into(), 9);
            }
            Step::Counter(r) => k.scvtf_d_x(r.into(), 20),
            Step::Binary(r, op) => {
                k.f_arith(super::arithmetic(op), r.into(), r.into(), u32::from(r) + 1)
            }
            Step::Unary(i) => {
                k.ldr_imm(16, 19, 8 * i as u32);
                k.blr(16);
            }
            Step::Store(i) => k.str_d_imm(0, 22, 8 * i as u32),
        }
    }
    k.add_imm(22, 22, 8 * p.outputs.len() as u32);
    k.add_imm(20, 20, 1);
    k.cmp_reg_x(20, 21);
    k.b_cond(crate::jit::C_LO, repeat);
    k.ldp_post(22, 23, 16);
    k.ldp_post(20, 21, 16);
    k.ldp_post(19, 30, 16);
    k.ret();
    super::enter(
        a,
        p as *const Fill as u64,
        enter as *const () as u64,
        pcs[end + 1],
        None,
        k.finish(),
    );
    pins.push(pin);
    true
}

#[cfg(lumen_x64)]
pub(super) fn emit(
    a: &mut Asm,
    src: &Source<'_>,
    pcs: &[usize],
    head: usize,
    jump: usize,
    pins: &mut Pins,
) -> bool {
    let Some(plan) = Fill::plan(src, head, jump) else {
        return false;
    };
    let pin = Box::new(Guards::Fill(plan));
    let Guards::Fill(p) = &*pin else {
        unreachable!()
    };
    let miss = a.label();
    let kernel = a.label();
    a.bytes(&[0x4c, 0x89, 0xe7, 0x48, 0xbe]); // rdi=ctx, rsi=plan
    a.bytes(&(p as *const Fill as usize).to_le_bytes());
    a.bytes(&[0x48, 0x8d, 0x15]);
    a.rel32(kernel); // rdx=kernel
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(enter as *const () as usize).to_le_bytes());
    a.bytes(&[0xff, 0xd0, 0x85, 0xc0]);
    a.jcc(0x84, miss);
    a.jmp(pcs[jump + 1]);
    a.bind(kernel);
    // SysV: preserve table, induction variable and limit across math calls.
    a.bytes(&[
        0x53, 0x41, 0x54, 0x41, 0x55, 0x48, 0x89, 0xfb, 0x49, 0x89, 0xf4, 0x49, 0x89, 0xd5,
    ]);
    let repeat = a.label();
    a.bind(repeat);
    for step in &p.steps {
        match *step {
            Step::Number(r, i) => a.mem(&[0xf2, 0x0f, 0x10], 0x83 | r << 3, (8 * i) as i32),
            Step::Constant(r, x) => super::super::numeric_loop::constant(a, r, x),
            Step::Counter(r) => a.bytes(&[0xf2, 0x49, 0x0f, 0x2a, 0xc4 | r << 3]),
            Step::Binary(r, op) => a.bytes(&[0xf2, 0x0f, op, 0xc0 | r << 3 | (r + 1)]),
            Step::Unary(i) => a.mem(&[0xff], 0x93, (8 * i) as i32),
            Step::Store(i) => {
                a.mem(&[0x48, 0x8b], 0x83, (8 * p.inputs.len()) as i32);
                a.bytes(&[0x49, 0x6b, 0xd4, p.outputs.len() as u8]); // rdx = row * width
                a.bytes(&[0xf2, 0x0f, 0x11, 0x84, 0xd0]); // [rax+rdx*8+column*8]=xmm0
                a.bytes(&((8 * i) as i32).to_le_bytes());
            }
        }
    }
    a.bytes(&[0x49, 0xff, 0xc4, 0x4d, 0x39, 0xec]);
    a.jcc(0x82, repeat);
    a.bytes(&[0x41, 0x5d, 0x41, 0x5c, 0x5b, 0xc3]);
    a.bind(miss);
    pins.push(pin);
    true
}

#[test]
fn checked_fill_and_packed_mutations() {
    use crate::{bytecode::Tier, Engine};
    let mut e = Engine::new();
    e.set_tier(Tier::Jit);
    e.set_tier_threshold(0);
    e.eval(
        r#"
        function fill(o,n,m){
            for(var j=0;j<n;j++) o.x[j]=m.abs(j-4);
        }
        function sum(o,n){
            var t=0;
            for(var j=0;j<n;j++) t+=o.x[j];
            return t;
        }
        var o={x:new Array(128)};
    "#,
        false,
    )
    .unwrap();
    TRIPS.set(0);
    e.eval("fill(o,128,Math);", false).unwrap();
    assert_eq!(TRIPS.get(), 128);
    e.eval(
        r#"
        if(sum(o,128)!==7636 || Object.keys(o.x).length!==128)throw 1;
        o.x[0]=0;
        if(sum(o,128)!==7632)throw 2;
        var count=0;
        o.x=new Array(128);
        fill(o,128,{abs(x){count++;return x}});
        if(count!==128 || o.x[0]!==-4)throw 3;
        var x=new Array(128);
        count=0;
        fill({get x(){count++;return x}},128,Math);
        if(count!==128)throw 4;
        o.x=new Array(128);
        Object.defineProperty(o.x,"30",{set(){throw 42}});
        try{fill(o,128,Math);throw 5}catch(x){if(x!==42 || o.x[29]!==25 || 31 in o.x)throw 6}
        o.x=new Array(128);
        var proto=Object.create(Array.prototype);
        Object.defineProperty(proto,"31",{set(){count++}});
        Object.setPrototypeOf(o.x,proto);
        fill(o,128,Math);
        if(count!==129 || Object.hasOwn(o.x,31))throw 7;
    "#,
        false,
    )
    .unwrap();
}

#[test]
fn multi_output_storage_detaches_and_rejects_aliases() {
    use crate::{bytecode::Tier, Engine};
    let mut e = Engine::new();
    e.set_tier(Tier::Jit);
    e.set_tier_threshold(0);
    e.eval(
        r#"
        function build(a,b,n,start) {
            for(var j=start;j<n;j++){
                a[j]=j*0.5;
                b[j]=j+3;
            }
        }
        function read(a,k,n) {
            var s=0;
            for(var i=0;i<n;i++) s+=a[k*i];
            return s;
        }
        var a=new Array(100),b=new Array(100);
        a[0]=6;b[0]=7;
    "#,
        false,
    )
    .unwrap();
    TRIPS.set(0);
    e.eval("build(a,b,100,1);", false).unwrap();
    assert_eq!(TRIPS.get(), 99);
    e.eval(
        r#"
        if(read(a,2,50)!==1231 || read(b,3,2)!==13)throw 1;
        if(a===b || a.length!==100 || a[1]!==.5)throw 2;
        var desc=Object.getOwnPropertyDescriptor(b,"10");
        if(!desc.writable || !desc.enumerable || !desc.configurable || desc.value!==13)throw 3;
        Object.defineProperty(a,"2",{get(){return -9}});
        if(read(a,2,2)!==-3 || read(b,2,2)!==12)throw 4;
        b.pop();b.push(123);b.length=10;
        if(b[99]!==undefined || a[99]!==49.5)throw 5;
        var both=new Array(80);
        build(both,both,80,0);
        if(both[42]!==45)throw 6;
        a=new Array(80);b=new Array(80);
        build(a,b,80,-0);
        if(!Object.is(a[0],-0))throw 7;
        a=new Array(80);b=new Array(80);
        Object.preventExtensions(b);
        build(a,b,80,0);
        if(a[15]!==7.5 || 15 in b)throw 8;
    "#,
        false,
    )
    .unwrap();
}
