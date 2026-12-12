//! Discarded regexp calls in counted loops. Validate the entire loop before
//! running any matcher. No JS is invoked between validation and commit.
use super::{Chunk, Env, Interp, Op, UpdKind, Value};
use crate::{
    builtins,
    lstr::LStr,
    regex::Regex,
    value::{Exotic, Gc},
};
use std::rc::Rc;

#[derive(Clone, Copy)]
struct Call {
    regex: usize,
    subject: usize,
    method: u32,
    replacement: Option<u32>,
    exec: bool,
    next: usize,
}

fn parse(ops: &[Op], pc: usize, index: u16) -> Option<Call> {
    let subject_len = |at: usize| match ops.get(at..)? {
        [Op::Const(_), ..] => Some(1),
        [Op::LoadName(..), Op::LoadLocal(s), Op::GetElem, ..] if *s == index => Some(3),
        [Op::LoadName(..), ..] => Some(1),
        _ => None,
    };
    let exec = matches!(ops.get(pc + 1), Some(Op::GetMethod(..)))
        && !matches!(
            ops.get(pc + 2..),
            Some(
                [Op::MakeRegExp(..), ..]
                    | [Op::LoadName(..), Op::Const(_), Op::CallWithThis(2, _), ..]
            )
        )
        && matches!(ops.get(pc), Some(Op::LoadName(..) | Op::MakeRegExp(..)));
    let subject = if exec { pc + 2 } else { pc };
    let end = subject + subject_len(subject)?;
    let method_pc = if exec { pc + 1 } else { end };
    let Op::GetMethod(method, _) = *ops.get(method_pc)? else {
        return None;
    };
    let regex = if exec { pc } else { end + 1 };
    if !matches!(ops.get(regex), Some(Op::LoadName(..) | Op::MakeRegExp(..))) {
        return None;
    }
    let args_end = if exec { end } else { regex + 1 };
    let (replacement, next) = match ops.get(args_end..)? {
        [Op::CallWithThis(1, _), Op::Pop, ..] => (None, args_end + 2),
        [Op::Const(k), Op::CallWithThis(2, _), Op::Pop, ..] if !exec => (Some(*k), args_end + 3),
        _ => return None,
    };
    Some(Call {
        regex,
        subject,
        method,
        replacement,
        exec,
        next,
    })
}

fn parse_loop(ops: &[Op], pc: usize, mut record: impl FnMut(Call)) -> Option<usize> {
    let [Op::LoadLocal(index), Op::Const(_), Op::Lt, Op::JumpIfFalse(exit), ..] = ops.get(pc..)?
    else {
        return None;
    };
    let exit = *exit as usize;
    let [Op::UpdateLocal(s, UpdKind::IncDiscard), Op::Jump(back)] =
        ops.get(exit.checked_sub(2)?..exit)?
    else {
        return None;
    };
    if *s != *index || *back as usize != pc || exit <= pc + 6 {
        return None;
    }
    let mut pos = pc + 4;
    while pos < exit - 2 {
        let call = parse(ops, pos, *index)?;
        pos = call.next;
        record(call);
    }
    (pos == exit - 2).then_some(exit)
}

// Consecutive loops can share validation and a single backwards
// search for the last successful match if the only intervening effect
// is resetting the same uncaptured local from a constant.
const MAX_LOOPS: usize = 32;

fn next(ops: &[Op], end: usize, index: u16) -> Option<u32> {
    match ops.get(end..)? {
        [Op::Const(k), Op::StoreLocal(dst), Op::LoadLocal(src), ..]
            if *dst == index && *src == index =>
        {
            Some(*k)
        }
        _ => None,
    }
}

// A counted loop can also call a sequence of closed, zero-argument
// functions. Only consider these if each live body is itself fully
// covered by the checked region below.
fn call_end(ops: &[Op], pc: usize) -> Option<usize> {
    let [Op::LoadLocal(index), Op::Const(_), Op::Lt, Op::JumpIfFalse(exit), Op::LoadNameForCall(..), ..] =
        ops.get(pc..)?
    else {
        return None;
    };
    let exit = *exit as usize;
    let [Op::UpdateLocal(s, UpdKind::IncDiscard), Op::Jump(back)] =
        ops.get(exit.checked_sub(2)?..exit)?
    else {
        return None;
    };
    if s != index || *back as usize != pc {
        return None;
    }
    let body = ops.get(pc + 4..exit - 2)?;
    (body.len() <= 3 * MAX_LOOPS
        && body.chunks(3).all(|ops| {
            matches!(
                ops,
                [Op::LoadNameForCall(..), Op::CallWithThis(0, _), Op::Pop]
            )
        }))
    .then_some(exit)
}

pub(crate) fn exit(ops: &[Op], pc: usize) -> Option<usize> {
    let Op::LoadLocal(index) = *ops.get(pc)? else {
        return None;
    };
    if let Some(end) = call_end(ops, pc) {
        return Some(end);
    }
    let mut end = parse_loop(ops, pc, |_| {})?;
    for _ in 1..MAX_LOOPS {
        if next(ops, end, index).is_none() {
            break;
        }
        let Some(exit) = parse_loop(ops, end + 2, |_| {}) else {
            break;
        };
        end = exit;
    }
    Some(end)
}

pub(super) struct Loop {
    head: usize,
    exit: usize,
    calls: Option<Vec<Action>>,
}

fn plan(chunk: &Chunk) -> Vec<Loop> {
    let ops = &chunk.ops;
    // Store each decoded loop once even if execution enters in the
    // middle of a sequence. No live binding or object is cached here.
    let mut result = Vec::new();
    for head in 0..ops.len() {
        let mut calls = Vec::new();
        if let Some(exit) = parse_loop(ops, head, |call| calls.push(call)) {
            let calls = calls.into_iter().map(|call| decode(chunk, call)).collect();
            result.push(Loop { head, exit, calls });
        }
    }
    result
}

enum Subject {
    Constant(LStr),
    Array(Gc),
}

impl Subject {
    fn at(&self, index: usize) -> LStr {
        match self {
            Self::Constant(s) => s.clone(),
            Self::Array(a) => {
                let Value::Str(s) = a.borrow().props.get_index(index as u32).unwrap().value()
                else {
                    unreachable!("checked string element")
                };
                s
            }
        }
    }
}

struct Search {
    re: Rc<Regex>,
    subject: Subject,
    // A named, stateful search observes or resets its object's lastIndex.
    state: Option<Gc>,
    all: bool,
    split: bool,
}

struct Action {
    regex: usize,
    subject: usize,
    kind: u8,
    check: fn(&Interp) -> bool,
}

fn decode(chunk: &Chunk, call: Call) -> Option<Action> {
    // With two plain bindings, both re.exec(str) and str.match(re)
    // have the same instruction layout. Resolve their roles by method.
    let mut call = call;
    let name = &*chunk.names[call.method as usize];
    if call.exec && name != "exec" {
        if !matches!(chunk.ops[call.regex], Op::LoadName(..))
            || !matches!(chunk.ops[call.subject], Op::LoadName(..))
            || call.next != call.subject + 3
        {
            return None;
        }
        std::mem::swap(&mut call.regex, &mut call.subject);
        call.exec = false;
    }
    let (bit, check): (u8, fn(&Interp) -> bool) = match (name, call.exec, call.replacement) {
        ("exec", true, None) => (1, builtins::regexp_literal_exec_is_canonical),
        ("split", false, None) => (8, builtins::regexp_literal_split_is_canonical),
        ("match", false, None) => (2, builtins::regexp_literal_match_is_canonical),
        ("replace", false, Some(k)) if matches!(chunk.consts[k as usize], Value::Str(_)) => {
            (4, builtins::regexp_literal_replace_is_canonical)
        }
        _ => return None,
    };
    if let Op::Const(k) = chunk.ops[call.subject] {
        if !matches!(chunk.consts[k as usize], Value::Str(_)) {
            return None;
        }
    }
    Some(Action {
        regex: call.regex,
        subject: call.subject,
        kind: bit,
        check,
    })
}

type Pattern = (Rc<Regex>, Option<Gc>);
struct Batch {
    checked: u8,
    // Bindings are stable only until control returns to JavaScript.
    // Use the compiler's interned name to avoid repeated lookups.
    named: Vec<Option<Pattern>>,
}

fn prepare(
    chunk: &Chunk,
    i: &Interp,
    env: &Env,
    call: &Action,
    start: usize,
    limit: usize,
    batch: &mut Batch,
) -> Option<Search> {
    let load = |name, cache| {
        chunk
            .name_ic_hit(i, env, cache)
            .or_else(|| chunk.name_ic_fill(i, env, name, cache))
    };
    let bit = call.kind;
    // No user code can run between these checks and the last operation.
    if batch.checked & bit == 0 {
        if !(call.check)(i) {
            return None;
        }
        batch.checked |= bit;
    }
    let (re, state) = match chunk.ops[call.regex] {
        // Let normal evaluation compile a literal first. Invalid patterns must
        // throw at their original position, after any preceding effects.
        Op::MakeRegExp(..) => (chunk.regexp_literals[call.regex].get()?.clone(), None),
        Op::LoadName(n, c) => {
            if let Some(Some(pair)) = batch.named.get(n as usize) {
                pair.clone()
            } else {
                let Value::Obj(obj) = load(n, c)? else {
                    return None;
                };
                let re = i.regexps.get(&(Rc::as_ptr(&obj) as usize))?.clone();
                let proto = i.extra_protos.get("RegExp")?;
                let b = obj.borrow();
                if !matches!(b.exotic, Exotic::None)
                    || !b.ic_plain.get()
                    || !b.proto.as_ref().is_some_and(|p| Rc::ptr_eq(p, proto))
                    || b.props.entry_at(1).is_some()
                {
                    return None;
                }
                let last = b.props.get("lastIndex")?;
                if last.accessor()
                    || !last.writable()
                    || !matches!(last.value(), Value::Num(n) if n.is_finite() && n >= 0.0 && n.fract() == 0.0)
                {
                    return None;
                }
                drop(b);
                let state = (re.global || re.sticky).then_some(obj);
                if let Some(dst) = batch.named.get_mut(n as usize) {
                    *dst = Some((re.clone(), state.clone()));
                }
                (re, state)
            }
        }
        _ => return None,
    };
    let subject = match chunk.ops[call.subject] {
        Op::Const(k) => {
            let Value::Str(s) = &chunk.consts[k as usize] else {
                return None;
            };
            Subject::Constant(s.clone())
        }
        Op::LoadName(n, c)
            if !matches!(
                chunk.ops.get(call.subject + 1..),
                Some([Op::LoadLocal(_), Op::GetElem, ..])
            ) =>
        {
            let Value::Str(s) = load(n, c)? else {
                return None;
            };
            Subject::Constant(s)
        }
        Op::LoadName(n, c) => {
            let Value::Obj(obj) = load(n, c)? else {
                return None;
            };
            let a = obj.borrow();
            if !matches!(a.exotic, Exotic::Array) || !a.ic_plain.get() {
                return None;
            }
            if !a.props.has_string_range(start, limit) {
                return None;
            }
            drop(a);
            Subject::Array(obj)
        }
        _ => return None,
    };
    let split = bit == 8;
    if split && re.sticky {
        return None;
    }
    Some(Search {
        split,
        all: matches!(bit, 2 | 4) && re.global,
        re,
        subject,
        state: if split { None } else { state },
    })
}

struct Range {
    first: usize,
    start: usize,
    limit: usize,
}

fn bound(chunk: &Chunk, k: u32) -> Option<usize> {
    let Value::Num(num) = chunk.consts[k as usize] else {
        return None;
    };
    (num >= 0.0 && num <= crate::interpreter::MAX_ARRAY_OP_LEN as f64 && num.fract() == 0.0)
        .then_some(num as usize)
}

#[derive(Default)]
struct Sequence {
    searches: Vec<Search>,
    ranges: Vec<Range>,
}

pub(super) fn run(
    chunk: &Chunk,
    i: &mut Interp,
    env: &Env,
    pc: usize,
    index: u16,
    start: usize,
    limit: usize,
) -> Option<f64> {
    if i.constructing || i.depth > crate::interpreter::MAX_EVAL_DEPTH - 4 || start == limit {
        return None;
    }

    let mut seq = Sequence::default();
    if let Some(end) = call_end(&chunk.ops, pc) {
        if i.depth > crate::interpreter::MAX_EVAL_DEPTH - 6 {
            return None;
        }
        for ops in chunk.ops[pc + 4..end - 2].chunks(3) {
            let [Op::LoadNameForCall(_, cache), Op::CallWithThis(0, site), _] = *ops else {
                return None;
            };
            let Value::Obj(obj) = chunk.name_ic_hit(i, env, cache)? else {
                return None;
            };
            // The ordinary call IC proves the same realm and normal
            // argument binding. Read the body and closure through the
            // live callee instead of following saved raw pointers.
            let body = obj.borrow();
            let crate::value::Callable::User(user) = &body.call else {
                return None;
            };
            let child = user.func.code.get()?.as_ref()?;
            let epoch = super::CALL_IC_EPOCH.load(std::sync::atomic::Ordering::Relaxed);
            if !chunk.call_caches[site as usize].entries.iter().any(|e| {
                let ic = e.get();
                ic.callee == Rc::as_ptr(&obj) as usize
                    && ic.global_env == Rc::as_ptr(&i.global_env) as usize
                    && ic.epoch == epoch
                    && ic.direct & 1 != 0
                    && ic.chunk_raw == Rc::as_ptr(child)
            }) || child.n_params != 0
                || !child.jit_no_activation()
            {
                return None;
            }
            let [Op::Const(init), Op::StoreLocal(dst), Op::LoadLocal(idx), Op::Const(n), ..] =
                child.ops[..]
            else {
                return None;
            };
            let (lo, hi) = (bound(child, init)?, bound(child, n)?);
            if dst != idx || lo >= hi {
                return None;
            }
            let (exit, _) = seq.collect(child, i, &user.env, 2, idx, lo..hi)?;
            if !matches!(child.ops[exit..], [Op::ReturnUndef]) {
                return None;
            }
        }
        // The sole loop-carried inputs are lastIndex values. Once a pass
        // leaves each one unchanged, repeating that pass makes exactly the
        // same matches and writes the same legacy statics (or none).
        let states: Vec<_> = seq
            .searches
            .iter()
            .filter_map(|s| s.state.as_ref())
            .collect();
        let read = |o: &&Gc| {
            let Value::Num(n) = o.borrow().props.get("lastIndex").unwrap().value() else {
                unreachable!()
            };
            n.to_bits()
        };
        let mut before = Vec::with_capacity(states.len());
        for _ in start..limit {
            before.clear();
            before.extend(states.iter().map(read));
            seq.execute(i);
            if states.iter().map(read).eq(before.iter().copied()) {
                break;
            }
        }
        Some(limit as f64)
    } else {
        let (_, final_index) = seq.collect(chunk, i, env, pc, index, start..limit)?;
        seq.execute(i);
        Some(final_index)
    }
}

impl Sequence {
    fn collect(
        &mut self,
        chunk: &Chunk,
        i: &Interp,
        env: &Env,
        pc: usize,
        index: u16,
        range: std::ops::Range<usize>,
    ) -> Option<(usize, f64)> {
        let (mut start, mut limit) = (range.start, range.end);
        let loops = chunk.regexp_loops.get_or_init(|| plan(chunk));
        let first = loops.binary_search_by_key(&pc, |l| l.head).ok()?;
        let mut batch = Batch {
            checked: 0,
            named: vec![None; chunk.names.len().min(1024)],
        };
        let searches = &mut self.searches;
        let ranges = &mut self.ranges;
        let mut prev = 0;
        for l in loops[first..].iter().take(MAX_LOOPS) {
            if prev != 0 {
                if l.head != prev + 2 {
                    break;
                }
                let Some(k) = next(&chunk.ops, prev, index) else {
                    break;
                };
                let Op::Const(n) = chunk.ops[l.head + 1] else {
                    return None;
                };
                start = bound(chunk, k)?;
                limit = bound(chunk, n)?;
                if start >= limit {
                    return None;
                }
            }
            prev = l.exit;
            ranges.push(Range {
                first: searches.len(),
                start,
                limit,
            });
            let calls = l.calls.as_ref()?;
            searches.reserve(calls.len());
            for call in calls {
                searches.push(prepare(chunk, i, env, call, start, limit, &mut batch)?);
            }
        }
        Some((prev, limit as f64))
    }

    fn execute(&self, i: &mut Interp) {
        let (ranges, searches) = (&self.ranges, &self.searches);
        // A stateful search observes all earlier resets, even when several
        // bindings alias the same object. Keep those operations in order.
        let mut last_success = None;
        let mut effects = Vec::new();
        for (n, r) in ranges.iter().enumerate() {
            let end = ranges.get(n + 1).map_or(searches.len(), |r| r.first);
            effects.clear();
            let mut stateful = false;
            for (pos, s) in searches.iter().enumerate().take(end).skip(r.first) {
                if let Some(obj) = &s.state {
                    stateful |= !s.all;
                    effects.push((pos, s, obj));
                }
            }
            if effects.is_empty() {
                continue;
            }
            for k in r.start..if stateful { r.limit } else { r.start + 1 } {
                for &(pos, search, obj) in &effects {
                    if search.all {
                        obj.borrow_mut()
                            .props
                            .get_mut("lastIndex")
                            .unwrap()
                            .set_value(Value::Num(0.0));
                    } else if builtins::regexp_exec_discard_direct(
                        i,
                        obj,
                        &search.re,
                        &search.subject.at(k),
                    ) {
                        last_success = Some((k, pos));
                    }
                }
            }
        }
        // Only the last success is observable across the entire sequence.
        let mut end = searches.len();
        for r in ranges.iter().rev() {
            let limit = r.limit;
            for k in (r.start..limit).rev() {
                for pos in (r.first..end).rev() {
                    let search = &searches[pos];
                    if Some((k, pos)) == last_success {
                        return;
                    }
                    if search.state.is_some() && !search.all {
                        continue;
                    }
                    if k + 1 < limit && !matches!(search.subject, Subject::Array(_)) {
                        continue;
                    }
                    let subject = search.subject.at(k);
                    let re = &search.re;
                    if search.split {
                        if builtins::split_discard(i, re, &subject) {
                            return;
                        }
                        continue;
                    }
                    // Most unsuccessful literal tests need no prepared subject.
                    let first = re.find_ascii_start(&subject);
                    if first == Some(None) {
                        continue;
                    }
                    let text = i.re_text(re.unicode, &subject);
                    let mut from = 0;
                    let Some(mut span) = first.unwrap_or_else(|| re.find_text_shared(&text, from))
                    else {
                        continue;
                    };
                    if search.all {
                        loop {
                            let next = span.1 + usize::from(span.0 == span.1);
                            if next > text.len() {
                                break;
                            }
                            let Some(m) = re.find_text_shared(&text, next) else {
                                break;
                            };
                            from = next;
                            span = m;
                        }
                    }
                    builtins::update_regexp_legacy_statics_lazy(i, re, span, from, &text, &subject);
                    return;
                }
            }
            end = r.first;
        }
    }
}
