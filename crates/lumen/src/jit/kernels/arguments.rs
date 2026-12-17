//! Delay creating an unmapped arguments exotic when its only possible
//! escapes are method arguments. The callee is checked after JS has
//! evaluated the receiver, method and first argument, on every use.
use super::{Asm, Op};
use crate::{
    interpreter::{Env, Interp, MAX_ARRAY_OP_LEN},
    jit::{JitCtx, H_INTRINSIC},
    value::{Callable, Value},
};

pub(crate) const FORWARD: u8 = 18;

pub(crate) struct Pending {
    pub(crate) args: Vec<Value>,
    scope: Env,
    iterator: Option<Value>,
}

impl Pending {
    pub(crate) fn new(i: &Interp, args: &[Value], scope: &Env) -> Box<Self> {
        Box::new(Self {
            args: args.to_vec(),
            scope: scope.clone(),
            iterator: i.arguments_iterator(),
        })
    }
}

pub(crate) fn analyze(ops: &[Op], slot: u16) -> Option<u16> {
    use Op::*;
    let mut used = false;
    for (pc, op) in ops.iter().enumerate() {
        match *op {
            LoadLocal(s) if s == slot => {
                if !matches!(ops.get(pc + 1), Some(CallWithThis(2, _))) || pc + 2 >= ops.len() {
                    return None;
                }
                used = true;
            }
            // Only operations that cannot inspect, capture or overwrite
            // the slot. Other argument uses keep ordinary allocation.
            LoadThis
            | LoadCallee
            | LoadName(..)
            | LoadNameForCall(..)
            | LoadCap(..)
            | GetProp(..)
            | GetPropThis(..)
            | GetMethod(..)
            | GetMethodElem
            | GetElem
            | Undef
            | Const(_)
            | Pop
            | Dup
            | StrictEq
            | StrictNotEq
            | Not
            | CallWithThis(..)
            | Call(..)
            | Jump(_)
            | JumpIfFalse(_)
            | JumpIfFalsePeek(_)
            | JumpIfTruePeek(_)
            | JumpIfNotNullishPeek(_)
            | Return
            | ReturnUndef
            | Throw => {}
            _ => return None,
        }
    }
    used.then_some(slot)
}

// Stack is [target, method, thisArg]. On the first escape create one
// ordinary arguments exotic with the iterator value from function entry.
// All later calls then see that same object, including any JS mutations.
kernel! {
unsafe fn guard(ctx: *mut JitCtx, sp: *mut Value) -> u32 {
    let ctx = unsafe { &mut *ctx };
    let Some(list) = ctx.arguments.as_ref() else {
        return 0;
    };
    let i = unsafe { &mut *ctx.interp };
    if !i.multi_realm() && list.args.len() <= MAX_ARRAY_OP_LEN {
        if let Value::Obj(method) = unsafe { &*sp.sub(2) } {
            if matches!(method.borrow().call, Callable::Native(n)
                if n as usize == crate::builtins::nf_function_apply as *const () as usize)
            {
                #[cfg(test)]
                FORWARDED.set(FORWARDED.get() + 1);
                return 1;
            }
        }
    }
    let slot = unsafe { &*ctx.chunk }.virtual_arguments().unwrap();
    let list = ctx.arguments.take().unwrap();
    let object = i.materialize_arguments(&list.args, &list.scope, list.iterator);
    unsafe { ctx.slots.add(slot as usize).write(Value::Obj(object)) };
    0
}
}

#[cfg(lumen_arm64)]
pub(in crate::jit) fn emit(a: &mut Asm, pcs: &[usize], pc: usize, unwind: usize) {
    let normal = a.new_label();
    a.mov(0, 19);
    a.mov(1, 20);
    a.mov_imm64(16, guard as *const () as u64);
    a.blr(16);
    a.cbz(0, false, normal);
    a.str_imm(31, 20, 0);
    a.add_imm(20, 20, 16);
    a.mov(0, 19);
    a.mov_imm64(1, (pc as u64 + 1) | (u64::from(FORWARD) << 16) | (2 << 24));
    a.mov(2, 20);
    a.ldr_imm(16, 21, (H_INTRINSIC * 8) as u32);
    a.blr(16);
    a.mov(20, 0);
    a.cbnz(1, false, unwind);
    a.b(pcs[pc + 2]);
    a.bind(normal);
}

#[cfg(lumen_x64)]
pub(in crate::jit) fn emit(a: &mut Asm, pcs: &[usize], pc: usize, unwind: usize) {
    let normal = a.label();
    a.bytes(&[0x4c, 0x89, 0xe7, 0x4c, 0x89, 0xee, 0x48, 0xb8]); // rdi = ctx, rsi = sp
    a.bytes(&(guard as *const () as usize).to_le_bytes());
    a.bytes(&[0xff, 0xd0, 0x85, 0xc0]);
    a.jcc(0x84, normal);
    // Use the normal intrinsic call boundary, including depth, GC,
    // construction state, inline location, operand cleanup and throws.
    a.bytes(&[0x41, 0xc6, 0x45, 0, 0]); // Undefined placeholder in the list slot
    a.add_sp(16);
    a.helper_spflag(
        H_INTRINSIC,
        (pc as u32 + 1) | (u32::from(FORWARD) << 16) | (2 << 24),
        unwind,
    );
    a.jmp(pcs[pc + 2]);
    a.bind(normal);
}

#[cfg(test)]
thread_local! {
    static FORWARDED: std::cell::Cell<u32> = const {std::cell::Cell::new(0)};
}

#[cfg(test)]
#[test]
fn materialize_once_on_escape() {
    use crate::{bytecode::Tier, Completion, Engine};
    FORWARDED.set(0);
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    let code = r#"
        var first, last, saved, original=Array.prototype.values, log=[];
        function pass(){ first.apply(this, arguments); return last.apply(this, arguments); }
        function multiply(x,y){return x*y}
        function escape(recv,list) {
            log.push(list===saved,list.callee===pass,list[Symbol.iterator]===original);
            return list[0];
        }
        first=multiply; last=multiply;
        for (let i=0;i<200;i++) if(pass(i,3)!==3*i)throw 'forward';
        first=function(){Array.prototype.values=null; last.apply=escape};
        log.push(pass(9,2));
        Array.prototype.values=original;
        first.apply=function(recv,list){saved=list; list[0]=4};
        log.push(pass(1,2));
        delete last.apply;
        log.push(pass(1,2));
        function strict(){'use strict';return last.apply(this,arguments)}
        last.apply=function(recv,list){try{list.callee}catch(e){return e.name}};
        log.push(strict(5));
        delete last.apply;
        last=function(){throw 42};
        try{strict(6)}catch(e){log.push(e)}
        log.join(',')
    "#;
    match engine.eval(code, false).unwrap() {
        Completion::Value(v) => assert_eq!(v, "false,true,true,9,true,true,true,4,8,TypeError,42"),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
    assert!(FORWARDED.get() >= 200);
}
