//! Forward scalar arguments of a fully inlined, single-loop function to
//! the loop's register assignment. Cycles use a spare temporary. All
//! receiver and array paths remain guarded by the enclosing transaction.
use super::*;
#[derive(Clone, Copy)]
enum SourceValue {
    Register(u8),
    Input(usize),
    Constant(i32),
    Reference,
}
#[derive(Clone, Copy)]
struct Arg {
    source: SourceValue,
    transform: Option<(Op, i32)>,
}
pub(super) struct Entry {
    pub(super) code: usize,
    pub(super) patches: usize,
    pub(super) pc: usize,
    pub(super) stack: Vec<Val>,
}
pub(super) fn forward(
    a: &mut Asm,
    s: &Source<'_>,
    p: &Plan,
    entry: &Entry,
    start: usize,
    end: usize,
    destinations: &[(usize, u8)],
    written: &[usize],
    depth: usize,
) -> Option<bool> {
    use Op::*;
    let ops = s.jit_ops();
    let guard = s.site(entry.pc).guard?;
    let InlineGuard(_, fallback) = ops[entry.pc] else {
        return None;
    };
    if entry.stack.len() != depth + guard.argc as usize + 2 || fallback as usize <= end + 2 {
        return None;
    }
    let [LoadLocal(result), Jump(exit)] = ops[end + 1..end + 3] else {
        return None;
    };
    if exit <= fallback || !written.iter().any(|&j| p.locals[j].0 == result) {
        return None;
    }
    // No edge can enter the replaced block or bypass the argument binds.
    if ops.iter().enumerate().any(|(pc,op)|matches!(*op,Jump(t)|JumpIfFalse(t)|JumpIfFalsePeek(t)|JumpIfTruePeek(t) if (entry.pc+1..=start).contains(&(t as usize)) && pc!=end)){return None;}
    let local = |k| p.locals.iter().position(|&(x, _)| x == k);
    let one = if let Some(Const(k)) = ops.get(entry.pc.checked_sub(1)?) {
        s.jit_const_num(*k)==Some(1f64.to_bits()) && !ops.iter().any(|op|matches!(*op,Jump(t)|JumpIfFalse(t)|JumpIfFalsePeek(t)|JumpIfTruePeek(t) if t as usize==entry.pc))
    } else {
        false
    };
    let mut args = vec![None; p.locals.len()];
    let mut stack = vec![];
    for (d, &x) in entry.stack.iter().enumerate().skip(depth) {
        let source = match x {
            Val::Num => SourceValue::Register(reg(d)?),
            Val::Path(id) => SourceValue::Input(id),
            Val::Missing => SourceValue::Reference,
            _ => return None,
        };
        stack.push(Arg {
            source,
            transform: None,
        });
    }
    for &op in &ops[entry.pc + 1..start] {
        match op {
            Pop => {
                stack.pop()?;
            }
            ResetSlots(k, n) => {
                for x in k..k.checked_add(n)? {
                    if !(guard.frame_slots.0..guard.frame_slots.1).contains(&(x as usize)) {
                        return None;
                    }
                    args[local(x)?] = None;
                }
            }
            StoreLocal(k) => {
                let j = local(k)?;
                if !(guard.frame_slots.0..guard.frame_slots.1).contains(&(k as usize))
                    || p.published.contains(&j)
                {
                    return None;
                }
                args[j] = Some(stack.pop()?);
            }
            LoadLocal(k) => stack.push(args[local(k)?]?),
            GetPropLocal(k, ..) => {
                let j = local(k)?;
                args[j]?;
                p.locals[j].1?;
                stack.push(Arg {
                    source: SourceValue::Reference,
                    transform: None,
                });
            }
            Const(k) => stack.push(Arg {
                source: SourceValue::Constant(integer(f64::from_bits(s.jit_const_num(k)?))?),
                transform: None,
            }),
            BitAnd | Shr | Shl => {
                let Arg {
                    source: SourceValue::Constant(n),
                    transform: None,
                } = stack.pop()?
                else {
                    return None;
                };
                let arg = stack.last_mut()?;
                if arg.transform.replace((op, n)).is_some() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    if !stack.is_empty() {
        return None;
    }
    let mut pending = vec![];
    for &(j, r) in destinations {
        let arg = args[j]?;
        match arg.source {
            SourceValue::Input(id) if !p.numbers.contains(&id) => return None,
            SourceValue::Reference => return None,
            _ => {}
        }
        pending.push((r, arg))
    }
    let single = one
        && matches!(pending[0].1,Arg{source:SourceValue::Register(k),transform:None} if Some(k)==reg(entry.stack.len()-1));
    let mut moves = vec![];
    while !pending.is_empty() {
        let Some(at) = pending.iter().enumerate().position(|(i, (r, _))| {
            !pending.iter().enumerate().any(|(j, (_, arg))| {
                i != j && matches!(arg.source,SourceValue::Register(k) if k==*r)
            })
        }) else {
            let scratch = [2, 6, 11, 14].into_iter().find(|r| {
                !destinations.iter().any(|x| x.1 == *r)
                    && !pending
                        .iter()
                        .any(|(_, arg)| matches!(arg.source,SourceValue::Register(k) if k==*r))
            })?;
            let old = pending[0].0;
            moves.push((
                scratch,
                Arg {
                    source: SourceValue::Register(old),
                    transform: None,
                },
            ));
            for (_, arg) in &mut pending {
                if matches!(arg.source,SourceValue::Register(r) if r==old) {
                    arg.source = SourceValue::Register(scratch);
                }
            }
            continue;
        };
        moves.push(pending.swap_remove(at));
    }
    a.code.truncate(entry.code);
    a.patches.truncate(entry.patches);
    for (r, arg) in moves {
        match arg.source {
            SourceValue::Input(id) => mem(a, 0x8b, r, 1 + id),
            SourceValue::Register(k) => {
                if k != r {
                    rm(a, &[0x8b], r, k)
                }
            }
            SourceValue::Constant(n) => {
                if r >= 8 {
                    a.bytes(&[0x41])
                }
                a.bytes(&[0xb8 + (r & 7)]);
                a.bytes(&n.to_le_bytes());
            }
            SourceValue::Reference => unreachable!(),
        }
        if let Some((op, n)) = arg.transform {
            match op {
                BitAnd => {
                    rm(a, &[0x81], 4, r);
                    a.bytes(&n.to_le_bytes());
                }
                Shr | Shl => {
                    rm(a, &[0xc1], if matches!(op, Shr) { 7 } else { 4 }, r);
                    a.bytes(&[(n & 31) as u8]);
                }
                _ => unreachable!(),
            }
        }
    }
    Some(single)
}
