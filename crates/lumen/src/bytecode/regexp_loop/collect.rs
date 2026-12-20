//! Global exec loops that append a projection of each match. The final failed
//! search overwrites the local with null, so intermediate arrays never escape.
//! Stage the values before publishing any mutation. Unsupported reads, empty
//! matches and resource limits all resume at the original loop header.
use super::*;
use crate::regex::{Captures, ReText};

pub(crate) struct Loop<'a> {
    pub(crate) end: usize,
    regexp: u16,
    subject: &'a [Op],
    result: u16,
    output: u16,
    push: u32,
    expression: &'a [Op],
    null: Option<u32>,
}

pub(crate) fn parse(ops: &[Op], pc: usize) -> Option<Loop<'_>> {
    let [Op::LoadLocal(regexp), Op::GetMethod(..), rest @ ..] = ops.get(pc..)? else {
        return None;
    };
    let width = match rest {
        [Op::LoadName(..) | Op::LoadLocal(_), Op::LoadLocal(_), Op::GetElem, ..] => 3,
        [Op::LoadLocal(_) | Op::LoadName(..) | Op::Const(_), ..] => 1,
        _ => return None,
    };
    let [Op::CallWithThis(1, _), Op::Dup, Op::StoreLocal(result), condition @ ..] = &rest[width..]
    else {
        return None;
    };
    let (null, tail) = match condition {
        [Op::Const(k), Op::StrictNotEq, tail @ ..] => (Some(*k), tail),
        _ => (None, condition),
    };
    let [Op::JumpIfFalse(end), Op::LoadLocal(output), Op::GetMethod(push, _), body @ ..] = tail
    else {
        return None;
    };
    let end = *end as usize;
    let [expression @ .., Op::CallWithThis(1, _), Op::Pop, Op::Jump(back)] =
        ops.get(ops.len() - body.len()..end)?
    else {
        return None;
    };
    if *back as usize != pc || result == regexp || result == output || expression.is_empty() {
        return None;
    }
    Some(Loop {
        end,
        regexp: *regexp,
        subject: &rest[..width],
        result: *result,
        output: *output,
        push: *push,
        expression,
        null,
    })
}

enum Part {
    Text(LStr),
    Number(f64),
    Index,
    Capture(usize),
}

impl Loop<'_> {
    // Accept a single field or a left-associated chain of primitive additions.
    // The first addition must concatenate. Never reinterpret numeric addition.
    fn parts(&self, chunk: &Chunk, slots: &[Value], re: &Regex, input: &LStr) -> Option<Vec<Part>> {
        let mut parts = Vec::new();
        let mut rest = self.expression;
        while let Some((op, tail)) = rest.split_first() {
            rest = tail;
            let part = match *op {
                Op::Const(k) if matches!(rest.first(), Some(Op::GetElemLocal(s)) if *s == self.result) =>
                {
                    rest = &rest[1..];
                    let Value::Num(n) = chunk.consts[k as usize] else {
                        return None;
                    };
                    if n as usize as f64 != n || n as usize > re.ngroups {
                        return None;
                    }
                    Part::Capture(n as usize)
                }
                Op::GetPropLocal(s, name, _) if s == self.result => {
                    match &*chunk.names[name as usize] {
                        "index" => Part::Index,
                        "input" => Part::Text(input.clone()),
                        "length" => Part::Number((re.ngroups + 1) as f64),
                        _ => return None,
                    }
                }
                _ => {
                    let value = match op {
                        Op::Const(k) => &chunk.consts[*k as usize],
                        Op::LoadLocal(s) if *s != self.result => &slots[*s as usize],
                        _ => return None,
                    };
                    match value {
                        Value::Str(s) => Part::Text(s.clone()),
                        Value::Num(n) => Part::Number(*n),
                        _ => return None,
                    }
                }
            };
            if !parts.is_empty() {
                let [Op::Add, tail @ ..] = rest else {
                    return None;
                };
                rest = tail;
                if parts.len() == 1
                    && !matches!(parts[0], Part::Text(_) | Part::Capture(_))
                    && !matches!(part, Part::Text(_) | Part::Capture(_))
                {
                    return None;
                }
            }
            parts.push(part);
        }
        Some(parts)
    }

    pub(crate) fn run(
        &self,
        i: &mut Interp,
        chunk: &Chunk,
        env: &Env,
        pc: usize,
        slots: &mut [Value],
    ) -> Option<()> {
        let Op::GetMethod(exec, _) = chunk.ops[pc + 1] else {
            return None;
        };
        if i.multi_realm()
            || i.depth >= crate::interpreter::MAX_EVAL_DEPTH
            || &*chunk.names[exec as usize] != "exec"
            || &*chunk.names[self.push as usize] != "push"
            || self
                .null
                .is_some_and(|k| !matches!(chunk.consts[k as usize], Value::Null))
            || !builtins::regexp_literal_exec_is_canonical(i)
        {
            return None;
        }
        let Value::Obj(obj) = &slots[self.regexp as usize] else {
            return None;
        };
        let re = builtins::inherited_exec_program(i, obj)?;
        if !re.global
            || !matches!(obj.borrow().props.get("lastIndex")?.value(), Value::Num(n) if n == 0.)
        {
            return None;
        }
        let Value::Obj(out) = &slots[self.output as usize] else {
            return None;
        };
        if !i.ordinary_get_ptr(Rc::as_ptr(out) as usize) || !i.array_append_unshadowed(out) {
            return None;
        }
        {
            let b = out.borrow();
            if !b.extensible || !matches!(b.exotic, Exotic::Array) || b.props.contains("push") {
                return None;
            }
            let proto = i.array_proto.borrow();
            let push = proto.props.get("push")?;
            if push.accessor()
                || !matches!(push.value(), Value::Obj(f) if matches!(
                    f.borrow().call, Callable::Native(n) if n as usize == builtins::nf_array_push as *const () as usize
                ))
            {
                return None;
            }
        }
        let source = match self.subject[0] {
            Op::LoadLocal(s) if s != self.result => slots[s as usize].clone(),
            Op::Const(k) => chunk.consts[k as usize].clone(),
            Op::LoadName(n, c) => chunk
                .name_ic_hit(i, env, c)
                .or_else(|| chunk.name_ic_fill(i, env, n, c))?,
            _ => return None,
        };
        let input = match (source, self.subject) {
            (Value::Str(s), [_]) => s,
            (Value::Obj(a), [_, Op::LoadLocal(j), _])
                if *j != self.result
                    && !Rc::ptr_eq(out, &a)
                    && i.ordinary_get_ptr(Rc::as_ptr(&a) as usize)
                    && matches!(a.borrow().exotic, Exotic::Array) =>
            {
                let Value::Num(k) = slots[*j as usize] else {
                    return None;
                };
                if k as u32 as f64 != k || k >= u32::MAX as f64 {
                    return None;
                }
                Subject::Array(a).get(k as usize)?
            }
            _ => return None,
        };
        let parts = self.parts(chunk, slots, &re, &input)?;
        let text = i.re_text(re.unicode, &input);
        let mut last = 0;
        let mut previous = None;
        let mut staged = Vec::new();
        let mut buffer = String::new();
        let mut budget = 1usize << 20;
        while let Some((caps, _)) = i.regexp_captures.exec(&re, &text, last, false).ok()? {
            let (start, end) = caps[0]?;
            if start == end || staged.len() >= 4096 {
                return None;
            }
            let value = project(&parts, &input, &text, &caps, &mut buffer)?;
            if let Value::Str(s) = &value {
                budget = budget.checked_sub(s.len())?;
            }
            staged.push(value);
            previous = Some(caps);
            last = end;
        }
        // No JS ran since validation. The terminal miss resets lastIndex,
        // including a possible -0. Only the last success changes legacy statics.
        if !staged.is_empty() {
            out.borrow_mut().props.extend_packed_array(staged)?;
        }
        obj.borrow_mut()
            .props
            .get_mut("lastIndex")
            .unwrap()
            .set_value(Value::Num(0.));
        if let Some(caps) = previous {
            builtins::update_regexp_legacy_statics(i, &re, &caps, &text, &input);
        }
        slots[self.result as usize] = Value::Null;
        Some(())
    }
}

fn project(
    parts: &[Part],
    input: &LStr,
    text: &ReText,
    caps: &Captures,
    buffer: &mut String,
) -> Option<Value> {
    let index = text.unit_index(caps[0]?.0) as f64;
    if let [part] = parts {
        return Some(match part {
            Part::Text(s) => Value::Str(s.clone()),
            Part::Number(n) => Value::Num(*n),
            Part::Index => Value::Num(index),
            Part::Capture(k) => caps[*k].map_or(Value::Undefined, |(a, b)| {
                Value::Str(text.capture_string(a, b))
            }),
        });
    }
    buffer.clear();
    for part in parts {
        let mut digits = [0; 11];
        let wide;
        let piece: &str = match part {
            Part::Text(s) => s,
            Part::Number(n) => crate::jstr::integer_digits(*n, &mut digits)?,
            Part::Index => crate::jstr::integer_digits(index, &mut digits)?,
            Part::Capture(k) => {
                let (a, b) = caps[*k]?;
                if input.ascii_hint() {
                    &input[a..b]
                } else {
                    wide = text.capture_string(a, b);
                    &wide
                }
            }
        };
        if buffer.len() + piece.len() > 1 << 20 || crate::jstr::needs_join_fixup(buffer, piece) {
            return None;
        }
        buffer.push_str(piece);
    }
    Some(Value::str(buffer.as_str()))
}
