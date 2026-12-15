//! Numeric call entries for acyclic control flow. The caller checks every
//! argument tag. At each reachable instruction, track the exact stack
//! types and the locals held in registers. Incompatible joins decline.
//! Until the shared commit, all arguments remain owned by the caller.
use super::{Asm, Op};
use crate::bytecode::Chunk;

#[derive(Clone, Copy, PartialEq, Default)]
struct State {
    depth: u8,
    undefined: u8,
    locals: u8,
}

impl State {
    fn push(&mut self, undefined: bool) -> Option<u8> {
        let reg = self.depth;
        if reg >= 6 {
            return None;
        }
        self.depth += 1;
        if undefined {
            self.undefined |= 1 << reg;
        }
        Some(reg)
    }
    fn pop(&mut self) -> Option<(u8, bool)> {
        self.depth = self.depth.checked_sub(1)?;
        let mask = 1 << self.depth;
        let undefined = self.undefined & mask != 0;
        self.undefined &= !mask;
        Some((self.depth, undefined))
    }
    fn number(&mut self) -> Option<u8> {
        let (reg, undefined) = self.pop()?;
        (!undefined).then_some(reg)
    }
}

enum Step {
    Argument(u8, u16),
    Field(u8, Option<u16>, usize),
    Move(u8, u8),
    Constant(u8, u64),
    Binary(u8, u8),
    Branch(u8, u8, usize),
    Jump(usize),
    Return,
}
pub(super) struct Plan {
    steps: Vec<(usize, Step)>,
    pub(super) reads_this: bool,
    pub(super) objects: u8,
}

pub(super) fn analyze(chunk: &Chunk, argc: usize) -> Option<Plan> {
    use Op::*;
    let ops = chunk.jit_ops();
    if ops.len() > 96 || !ops.iter().any(|op| matches!(op, JumpIfFalse(_))) {
        return None;
    }
    let mut states = vec![None; ops.len()];
    states[0] = Some(State::default());
    let mut steps = Vec::new();
    let mut reads_this = false;
    let mut objects = 0;
    let mut numbers = 0;
    let mut peak = 0;
    let mut scratch = 0;
    for (pc, &op) in ops.iter().enumerate() {
        let Some(mut state) = states[pc] else {
            continue;
        };
        let mut next = pc + 1;
        let mut join = |target: usize, s: State| -> Option<()> {
            let slot = states.get_mut(target)?;
            if target <= pc || slot.is_some_and(|known| known != s) {
                return None;
            }
            *slot = Some(s);
            Some(())
        };
        match op {
            LoadLocal(s) => {
                let dst = state.push(false)?;
                let value = if s < 6 && state.locals & (1 << s) != 0 {
                    Step::Move(dst, 5 - s as u8)
                } else if usize::from(s) < argc {
                    numbers |= 1 << s;
                    Step::Argument(dst, s)
                } else {
                    return None;
                };
                steps.push((pc, value));
            }
            GetPropLocal(s, _, cache) if usize::from(s) < argc && state.locals & (1 << s) == 0 => {
                objects |= 1 << s;
                steps.push((
                    pc,
                    Step::Field(state.push(false)?, Some(s), chunk.jit_cache_ptr(cache)),
                ));
            }
            GetPropThis(_, cache) => {
                reads_this = true;
                steps.push((
                    pc,
                    Step::Field(state.push(false)?, None, chunk.jit_cache_ptr(cache)),
                ));
            }
            StoreLocal(s) if s < 6 => {
                let src = state.number()?;
                scratch = scratch.max(s as u8 + 1);
                state.locals |= 1 << s;
                steps.push((pc, Step::Move(5 - s as u8, src)));
            }
            Const(k) => steps.push((
                pc,
                Step::Constant(state.push(false)?, chunk.jit_const_num(k)?),
            )),
            Undef => {
                state.push(true)?;
            }
            Add | Sub | Mul | Div => {
                state.number()?;
                let lhs = state.number()?;
                let opcode = match op {
                    Add => 0x58,
                    Sub => 0x5c,
                    Mul => 0x59,
                    _ => 0x5e,
                };
                steps.push((pc, Step::Binary(lhs, opcode)));
                state.push(false)?;
            }
            Lt | Le | Gt | Ge | EqEq | NotEq | StrictEq | StrictNotEq => {
                let JumpIfFalse(target) = *ops.get(next)? else {
                    return None;
                };
                next += 1;
                let target = target as usize;
                let (_, rhs_undef) = state.pop()?;
                let (lhs, lhs_undef) = state.pop()?;
                if lhs_undef || rhs_undef {
                    // The other operand can only be a Number or undefined.
                    let yes = match op {
                        EqEq | StrictEq => lhs_undef == rhs_undef,
                        NotEq | StrictNotEq => lhs_undef != rhs_undef,
                        _ => false,
                    };
                    if !yes {
                        steps.push((pc, Step::Jump(target)));
                        next = target;
                    }
                } else {
                    let false_cc = super::false_cc(op);
                    join(target, state)?;
                    steps.push((pc, Step::Branch(lhs, false_cc, target)));
                }
            }
            Jump(target) => {
                next = target as usize;
                steps.push((pc, Step::Jump(next)));
            }
            Return if state.depth == 1 && state.undefined == 0 => {
                steps.push((pc, Step::Return));
                continue;
            }
            _ => return None,
        }
        peak = peak.max(state.depth);
        if peak + scratch > 6 {
            return None;
        }
        join(next, state)?;
    }
    (numbers & objects == 0).then_some(Plan {
        steps,
        reads_this,
        objects,
    })
}

impl Plan {
    pub(super) fn emit(
        &self,
        a: &mut Asm,
        argc: usize,
        layout: &crate::value::JitLayout,
        offsets: [i32; 11],
        miss: usize,
    ) {
        #[cfg(test)]
        COMPILED.set(COMPILED.get() + 1);
        let done = a.label();
        let mut labels = vec![done; self.steps.last().unwrap().0 + 1];
        // A folded instruction (e.g. undefined) can be a branch target.
        // It shares the next emitted instruction's machine address.
        for (pc, _) in &self.steps {
            labels[*pc] = a.label();
        }
        let mut next = done;
        for label in labels.iter_mut().rev() {
            if *label == done {
                *label = next
            } else {
                next = *label
            }
        }
        for &(pc, ref step) in &self.steps {
            a.bind(labels[pc]);
            match *step {
                Step::Argument(dst, s) => a.mem(
                    &[0xf2, 0x41, 0x0f, 0x10],
                    0x85 | dst << 3,
                    16 * (i32::from(s) - argc as i32) + 8,
                ),
                Step::Field(dst, slot, cache) => {
                    let index = slot.map(i32::from).unwrap_or(-2);
                    super::field(
                        a,
                        layout,
                        offsets,
                        cache,
                        Some(16 * (index - argc as i32)),
                        dst,
                        miss,
                    );
                }
                Step::Move(dst, src) => a.bytes(&[0x0f, 0x28, 0xc0 | dst << 3 | src]),
                Step::Constant(dst, bits) => super::super::numeric_loop::constant(a, dst, bits),
                Step::Binary(lhs, op) => a.bytes(&[0xf2, 0x0f, op, 0xc0 | lhs << 3 | (lhs + 1)]),
                Step::Branch(lhs, cc, target) => {
                    a.bytes(&[0x66, 0x0f, 0x2e, 0xc0 | lhs << 3 | (lhs + 1)]);
                    a.jcc(0x8a, miss); // unordered operands use ordinary JS comparison
                    a.jcc(cc, labels[target]);
                }
                Step::Jump(target) => a.jmp(labels[target]),
                Step::Return => a.jmp(done),
            }
        }
        a.bind(done);
    }
}

#[cfg(test)]
thread_local! {
    static COMPILED: std::cell::Cell<u32> = const {std::cell::Cell::new(0)};
}

#[cfg(test)]
#[test]
fn forward_edges_keep_exact_stack_types_and_original_inputs() {
    use crate::{bytecode::Tier, Completion, Engine};
    COMPILED.set(0);
    for tier in [Tier::Interp, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let src = r#"
            function choose(x,y,z){
                if(x===undefined)x=5;
                return x<y ? y+x : (x===z ? z : y);
            }
            function revise(x,y){
                x=x+y;
                if(x>0)return x*2;
                return x-3;
            }
            let log=[];
            for(let i=0;i<500;i++){
                if(choose(1,2,3)!==3 || choose(8,2,8)!==8 || choose(4,2,3)!==2) throw i;
                if(revise(2,3)!==10 || revise(-1,1)!==-3)throw i;
            }
            log.push(choose(undefined,6,7), choose(NaN,1,2), Object.is(choose(0,0,-0),-0));
            log.push(revise("1",2),revise({valueOf(){log.push("read"); return 2}},3));
            try{choose(1,{valueOf(){throw 17}},0)}catch(e){log.push(e)}
            log.join(',')
        "#;
        match engine.eval(src, false).unwrap() {
            Completion::Value(s) => assert_eq!(s, "11,1,true,read,24,10,17"),
            Completion::Throw { name, message } => panic!("{name}: {message}"),
        }
    }
    assert!(COMPILED.get() >= 2);
}

#[cfg(test)]
#[test]
fn conditional_fields_do_not_speculate_getters_or_receiver_coercions() {
    use crate::{bytecode::Tier, Completion, Engine};
    let code = r#"
        function take(a,n){ if(a.x<n)return this.y+a.x;return a.z }
        const holder={take:take, y:2}, a={x:1,z:3}, log=[];
        for(let i=0;i<500;i++) {
            if(holder.take(a,2)!==3 || holder.take(a,0)!==3) throw 'hot';
        }
        Object.defineProperty(a,'z',{get(){log.push('z');throw 47}});
        log.push(holder.take(a,4));
        Object.defineProperty(holder,'y',{get(){log.push('y');a.x=6;return 3}});
        log.push(holder.take(a,4));
        try{holder.take(a,4)}catch(e){log.push(e)}
        log.push(holder.take(new Proxy({x:1},{get(o,k){log.push(k);return o[k]}}),4));
        log.join(',')
    "#;
    for tier in [Tier::Interp, Tier::Jit] {
        let mut e = Engine::new();
        e.set_tier(tier);
        e.set_tier_threshold(0);
        match e.eval(code, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "3,y,9,z,47,x,y,x,4"),
            Completion::Throw { name, message } => panic!("{name}: {message}"),
        }
    }
}
