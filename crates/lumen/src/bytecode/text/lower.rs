//! Lower the operand stack to explicit source and destination slots. Stack
//! values can alias locals only until a write. Branch joins require identical
//! mappings and all backedges require an empty stack.
use super::*;
#[derive(Clone, Copy, PartialEq)]
enum Operand {
    Reg(u16),
    Method(Method),
}
impl Operand {
    fn reg(self) -> Option<u16> {
        if let Operand::Reg(r) = self {
            Some(r)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Key {
    Len,
    Index,
    Last,
    Input,
    Other,
}
#[derive(Clone, Copy)]
pub(super) struct Inst {
    pub key: Key,
    pub op: Op,
    pub a: u16,
    pub b: u16,
    pub d: u16,
    pub dest: u16,
    pub method: Option<Method>,
}
pub(super) struct Code {
    pub ops: Vec<Inst>,
    pub slots: usize,
    pub labels: Vec<u32>,
}
pub(super) fn compile(c: &Chunk, methods: &[Option<Method>]) -> Option<Code> {
    let base = c.n_slots + c.consts.len();
    if base + c.ops.len() > u16::MAX as usize {
        return None;
    }
    let mut slots = base.max(1);
    let mut ops = Vec::<Inst>::new();
    let mut stack = vec![];
    let mut entries = vec![None; c.ops.len()];
    let mut labels = vec![0u32; c.ops.len()];
    let mut live = true;
    let mut headers = vec![false; c.ops.len()];
    for (pc, &op) in c.ops.iter().enumerate() {
        if let Op::Jump(t) | Op::JumpIfFalse(t) | Op::JumpIfTruePeek(t) | Op::JumpIfFalsePeek(t) =
            op
        {
            if (t as usize) < pc {
                headers[t as usize] = true;
            }
        }
    }
    let mut can_merge = false;
    for (pc, &op) in c.ops.iter().enumerate() {
        labels[pc] = ops.len() as u32;
        if let Some(incoming) = entries[pc].take() {
            if live && stack != incoming {
                return None;
            }
            stack = incoming;
            live = true;
            can_merge = false;
        }
        if headers[pc] {
            if !live || !stack.is_empty() {
                return None;
            }
            can_merge = false;
        }
        if !live {
            continue;
        }
        let mut inst = Inst {
            key: Key::Other,
            op,
            a: 0,
            b: 0,
            d: 0,
            dest: 0,
            method: None,
        };
        let mut produce = true;
        let prev = can_merge;
        can_merge = false;
        let mut edge = |t: u32, stack: &Vec<Operand>| -> Option<()> {
            let target = t as usize;
            if target <= pc {
                if !stack.is_empty() || target >= pc {
                    return None;
                }
            } else {
                let incoming = entries.get_mut(target)?;
                if incoming.as_ref().is_some_and(|s| s != stack) {
                    return None;
                }
                *incoming = Some(stack.clone());
            }
            Some(())
        };
        macro_rules! pop {
            () => {
                stack.pop()?.reg()?
            };
        }
        match op {
            Op::Const(k) => {
                stack.push(Operand::Reg((c.n_slots + k as usize) as u16));
                continue;
            }
            Op::LoadLocal(s) => {
                stack.push(Operand::Reg(s));
                continue;
            }
            Op::Dup if matches!(c.ops.get(pc + 1), Some(Op::StoreLocal(_))) => {
                stack.push(*stack.last()?);
                continue;
            }
            Op::Pop => {
                stack.pop()?.reg()?;
                continue;
            }
            Op::StoreLocal(s) => {
                inst.a = pop!();
                if stack.contains(&Operand::Reg(s)) {
                    return None;
                }
                if prev && inst.a as usize >= base {
                    let last = ops.last_mut()?;
                    if last.dest == inst.a {
                        last.dest = s;
                        continue;
                    }
                }
                inst.dest = s;
                produce = false;
            }
            Op::UpdateLocal(s, UpdKind::IncDiscard) => {
                if stack.contains(&Operand::Reg(s)) {
                    return None;
                }
                inst.dest = s;
                inst.a = s;
                produce = false;
            }
            Op::GetMethod(..) => {
                stack.push(Operand::Method(methods[pc]?));
                continue;
            }
            Op::CallWithThis(argc @ 1..=2, _) => {
                if argc == 2 {
                    inst.d = pop!();
                }
                inst.b = pop!();
                let Operand::Method(method) = stack.pop()? else {
                    return None;
                };
                if (method == Method::Replace) != (argc == 2) {
                    return None;
                }
                inst.method = Some(method);
                inst.a = pop!();
            }
            Op::MakeRegExp(..) => inst.d = pc as u16,
            Op::Undef | Op::MakeArray(0) | Op::LoadName(..) => {}
            Op::GetPropLocal(s, n, k) => {
                inst.a = s;
                inst.op = Op::GetProp(n, k);
            }
            Op::GetElemLocal(s) => {
                inst.a = s;
                inst.b = pop!();
                inst.op = Op::GetElem;
            }
            Op::GetProp(..) | Op::Typeof | Op::Plus | Op::Neg | Op::Not => inst.a = pop!(),
            Op::GetElem
            | Op::Add
            | Op::Mul
            | Op::Mod
            | Op::Lt
            | Op::Le
            | Op::Ge
            | Op::Gt
            | Op::StrictNotEq
            | Op::StrictEq
            | Op::BitOr => {
                inst.b = pop!();
                inst.a = pop!();
            }
            Op::Jump(t) => {
                edge(t, &stack)?;
                inst.d = pc as u16;
                produce = false;
                live = false;
            }
            Op::JumpIfFalse(t) => {
                inst.a = pop!();
                edge(t, &stack)?;
                produce = false;
            }
            Op::JumpIfTruePeek(t) | Op::JumpIfFalsePeek(t) => {
                inst.a = stack.last()?.reg()?;
                edge(t, &stack)?;
                produce = false;
            }
            Op::Return => {
                inst.a = pop!();
                produce = false;
                live = false;
            }
            Op::ReturnUndef => {
                produce = false;
                live = false;
            }
            _ => {
                inst.op = Op::Throw;
                produce = false;
                live = false;
            }
        }
        if let Op::GetProp(n, _) = inst.op {
            inst.key = match &*c.names[n as usize] {
                "length" => Key::Len,
                "index" => Key::Index,
                "lastIndex" => Key::Last,
                "input" => Key::Input,
                _ => Key::Other,
            };
        }
        if produce {
            let dest = base + stack.len();
            slots = slots.max(dest + 1);
            stack.push(Operand::Reg(dest as u16));
            inst.dest = dest as u16;
            can_merge = true;
        }
        ops.push(inst);
    }
    for inst in &mut ops {
        match &mut inst.op {
            Op::Jump(t) | Op::JumpIfFalse(t) | Op::JumpIfTruePeek(t) | Op::JumpIfFalsePeek(t) => {
                *t = labels[*t as usize]
            }
            _ => {}
        }
    }
    Some(Code { ops, slots, labels })
}
