//! Guarded RegExp loops. Resolve and validate the entire body
//! before committing any effects. No property access in the committed loop can run JS.
pub(crate) mod collect;
use super::{Chunk, Env, Interp, Op, UpdKind, Value};
use crate::builtins;
use crate::lstr::LStr;
use crate::regex::Regex;
use crate::value::{Callable, Exotic, Gc};
use std::rc::Rc;

pub(crate) fn exit(ops: &[Op], pc: usize) -> Option<usize> {
    if let Some(plan) = collect::parse(ops, pc) {
        return Some(plan.end);
    }
    let [Op::LoadLocal(index), Op::Const(_) | Op::LoadLocal(_), Op::Lt, Op::JumpIfFalse(end), ..] =
        ops.get(pc..)?
    else {
        return None;
    };
    let end = *end as usize;
    let [body @ .., Op::UpdateLocal(counter, UpdKind::IncDiscard), Op::Jump(back)] =
        ops.get(pc + 4..end)?
    else {
        return None;
    };
    if counter != index || *back as usize != pc || body.is_empty() {
        return None;
    }
    let mut rest = body;
    while !rest.is_empty() {
        let (_, tail) = call(rest, *index)?;
        rest = tail;
    }
    Some(end)
}

// Calls have one subject (constant, captured string or indexed captured array)
// and one regexp (literal or captured). Replacement text must be constant.
fn call(ops: &[Op], index: u16) -> Option<(&[Op], &[Op])> {
    let width = match ops {
        [Op::LoadName(..), Op::LoadLocal(j), Op::GetElem, ..] if *j == index => 3,
        [Op::LoadName(..) | Op::Const(_) | Op::MakeRegExp(..), ..] => 1,
        _ => return None,
    };
    let [Op::GetMethod(..), args @ ..] = &ops[width..] else {
        return None;
    };
    let len = match args {
        [Op::LoadName(..), Op::LoadLocal(j), Op::GetElem, Op::CallWithThis(1, _), Op::Pop, ..]
            if *j == index =>
        {
            5
        }
        [Op::LoadName(..) | Op::Const(_) | Op::MakeRegExp(..), Op::CallWithThis(1, _), Op::Pop, ..] => {
            3
        }
        [Op::LoadName(..) | Op::MakeRegExp(..), Op::Const(_), Op::CallWithThis(2, _), Op::Pop, ..] => {
            4
        }
        _ => return None,
    };
    Some(ops.split_at(width + 1 + len))
}

enum Subject {
    Fixed(LStr),
    Array(Gc),
}

impl Subject {
    fn matches_inputs<'a>(
        &self,
        count: usize,
        mut input: impl FnMut(usize) -> Option<&'a LStr>,
    ) -> bool {
        match self {
            Self::Fixed(s) => (0..count).all(|k| input(k).is_some_and(|v| LStr::ptr_eq(s, v))),
            Self::Array(a) => a
                .borrow()
                .props
                .all_indexed_data(count, |k, p| input(k).is_some_and(|v| p.holds_string(v))),
        }
    }

    fn get(&self, index: usize) -> Option<LStr> {
        match self {
            Self::Fixed(s) => Some(s.clone()),
            Self::Array(a) => {
                let array = a.borrow();
                let p = array.props.get_index(index as u32)?;
                if p.accessor() {
                    return None;
                }
                let Value::Str(s) = p.value() else {
                    return None;
                };
                Some(s)
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Method {
    Exec,
    Replace,
    Match,
    Split,
}

impl Method {
    fn canonical(self, i: &Interp) -> bool {
        match self {
            Self::Exec => builtins::regexp_literal_exec_is_canonical(i),
            Self::Replace => builtins::regexp_literal_replace_is_canonical(i),
            Self::Match => builtins::regexp_literal_match_is_canonical(i),
            Self::Split => {
                let proto = i.string_proto.borrow();
                let Some(p) = proto.props.get("split").filter(|p| !p.accessor()) else {
                    return false;
                };
                matches!(p.value(), Value::Obj(f) if matches!(f.borrow().call,
                    Callable::Native(n) if n as usize == builtins::nf_string_split as *const () as usize))
            }
        }
    }
}

enum Effect {
    Search(bool),
    Split,
    Stateful(Gc),
    GlobalReplace(Gc),
}

struct Call {
    subject: Subject,
    re: Rc<Regex>,
    effect: Effect,
}

// A loop site selects storage only. The immutable string, compiled program and
// search mode are the actual key, checked for every call even after a rebind.
// Holding the string and a weak program reference prevents address reuse.
struct Entry {
    input: LStr,
    program: std::rc::Weak<Regex>,
    global: bool,
    span: Option<((usize, usize), usize)>,
}

// The entry table pins each program and immutable string. Group the
// handles by call so repeated scans need only one program/mode check
// per column and sequential reads of the live array and cached inputs.
struct ArrayGuard {
    width: usize,
    inputs: Vec<LStr>,
    last: Option<usize>,
}

#[derive(Default)]
struct Site {
    entries: Vec<Option<Entry>>,
    array: Option<ArrayGuard>,
}

#[derive(Default)]
pub(crate) struct SpanCache {
    sites: crate::fasthash::FastMap<(usize, usize), Site>,
    slots: usize,
}

impl SpanCache {
    fn entries(&mut self, key: (usize, usize), count: usize) -> &mut [Option<Entry>] {
        const LIMIT: usize = 32768;
        if count > LIMIT {
            return &mut [];
        }
        let old = self.sites.get(&key).map_or(0, |s| s.entries.len());
        if self.slots + count.saturating_sub(old) > LIMIT {
            self.sites.clear();
            self.slots = 0;
        }
        let site = self.sites.entry(key).or_default();
        // This is the only mutable entry access. The summary depends on
        // every entry and must be dropped before any row can change.
        site.array = None;
        let entries = &mut site.entries;
        if entries.len() < count {
            self.slots += count - entries.len();
            entries.resize_with(count, || None);
        }
        entries
    }
}

// No JS can observe intermediate legacy statics. Publish the most recent
// successful search before switching to a builtin that maintains its own.
#[derive(Default)]
struct Pending<'a>(Option<(&'a Rc<Regex>, &'a LStr, (usize, usize), usize)>);

impl Pending<'_> {
    fn publish(&mut self, i: &mut Interp) {
        if let Some((re, input, whole, start)) = self.0.take() {
            let text = i.re_text(re.unicode, input);
            builtins::update_regexp_legacy_statics_lazy(i, re, whole, start, &text, input);
        }
    }
}

impl Call {
    // A sequence of independent searches may only publish its final
    // successful match after every descriptor, input and program is
    // verified. Stateful searches and splits keep the ordered path.
    fn cached_batch(
        calls: &[Self],
        i: &mut Interp,
        key: (usize, usize),
        count: usize,
    ) -> Option<()> {
        let width = calls.len();
        let total = count.checked_mul(width)?;
        let site = i.regexp_spans.sites.get_mut(&key)?;
        let entries = site.entries.get(..total)?;
        let guard = site
            .array
            .as_ref()
            .filter(|g| g.width == width && g.inputs.len() == total);
        let mut last = None;
        for (col, call) in calls.iter().enumerate() {
            let global = match call.effect {
                Effect::Search(global) => global,
                Effect::GlobalReplace(_) => true,
                Effect::Stateful(_) | Effect::Split => return None,
            };
            let program = Rc::as_ptr(&call.re);
            if let Some(g) = guard {
                // All rows were checked for an identical program and mode
                // when constructing this column. Entries are immutable
                // until SpanCache::entries invalidates the guard.
                let first = entries[col].as_ref()?;
                if first.program.as_ptr() != program || first.global != global {
                    return None;
                }
                let inputs = &g.inputs[col * count..(col + 1) * count];
                if !call.subject.matches_inputs(count, |k| inputs.get(k)) {
                    return None;
                }
                last = g.last;
            } else if !call.subject.matches_inputs(count, |k| {
                let row = k * width + col;
                let hit = entries[row].as_ref()?;
                if hit.program.as_ptr() != program || hit.global != global {
                    return None;
                }
                // Validate by column, but publish the last success in JS execution order.
                if hit.span.is_some() && last.is_none_or(|previous| row > previous) {
                    last = Some(row);
                }
                Some(&hit.input)
            }) {
                return None;
            }
        }
        if guard.is_none() && total >= 16 {
            let mut inputs = Vec::with_capacity(total);
            for col in 0..width {
                for entry in entries[col..].iter().step_by(width) {
                    inputs.push(entry.as_ref()?.input.clone());
                }
            }
            site.array = Some(ArrayGuard {
                width,
                inputs,
                last,
            });
        }
        let last = last.and_then(|k| {
            let entry = entries[k].as_ref()?;
            let (whole, start) = entry.span?;
            Some((&calls[k % width].re, entry.input.clone(), whole, start))
        });
        // The program guards established ordinary writable lastIndex
        // slots. No JS or stateful reads can observe intermediate resets.
        for call in calls {
            if let Effect::GlobalReplace(obj) = &call.effect {
                obj.borrow_mut()
                    .props
                    .get_mut("lastIndex")
                    .expect("guarded lastIndex")
                    .set_value(Value::Num(0.));
            }
        }
        if let Some((re, input, whole, start)) = last {
            Pending(Some((re, &input, whole, start))).publish(i);
        }
        Some(())
    }

    fn apply<'a>(
        &'a self,
        i: &mut Interp,
        k: usize,
        entry: Option<&'a mut Option<Entry>>,
        pending: &mut Pending<'a>,
    ) -> Option<()> {
        let s = self.subject.get(k).expect("validated string");
        let global = match &self.effect {
            Effect::Search(global) => *global,
            Effect::GlobalReplace(obj) => {
                obj.borrow_mut()
                    .props
                    .get_mut("lastIndex")
                    .unwrap()
                    .set_value(Value::Num(0.));
                true
            }
            Effect::Split => {
                pending.publish(i);
                return builtins::discard_split_matches(i, &self.re, &s).ok();
            }
            Effect::Stateful(obj) => {
                pending.publish(i);
                builtins::regexp_exec_discard_direct(i, obj, &self.re, &s).ok()?;
                return Some(());
            }
        };
        let Some(slot) = entry.filter(|_| s.len() <= 4096) else {
            pending.publish(i);
            return builtins::regexp_discard_matches(i, &self.re, &s, global).ok();
        };
        if !slot.as_ref().is_some_and(|e| {
            LStr::ptr_eq(&e.input, &s)
                && e.program.as_ptr() == Rc::as_ptr(&self.re)
                && e.global == global
        }) {
            let span = if self.re.rejects_start(&s) {
                None
            } else {
                let text = i.re_text(self.re.unicode, &s);
                builtins::last_match_span(&self.re, &text, global).ok()?
            };
            *slot = Some(Entry {
                input: s.clone(),
                program: Rc::downgrade(&self.re),
                global,
                span,
            });
        }
        let hit = slot.as_ref().unwrap();
        if let Some((whole, start)) = hit.span {
            pending.0 = Some((&self.re, &hit.input, whole, start));
        }
        Some(())
    }
}

pub(super) fn run(
    i: &mut Interp,
    chunk: &Chunk,
    env: &Env,
    pc: usize,
    slot: &mut Value,
    limit: f64,
) -> Option<()> {
    let [Op::LoadLocal(index), _, Op::Lt, Op::JumpIfFalse(end), ..] = &chunk.ops[pc..] else {
        return None;
    };
    let Value::Num(start) = &*slot else {
        return None;
    };
    // Only preflight at entry. A late getter must not cause a quadratic rescan on every backedge.
    if i.multi_realm()
        || i.depth >= crate::interpreter::MAX_EVAL_DEPTH
        || *start != 0.
        || limit.fract() != 0.
        || *start >= limit
        || limit > crate::interpreter::MAX_ARRAY_OP_LEN as f64
    {
        return None;
    }
    let range = *start as usize..limit as usize;
    let mut calls = Vec::new();
    let key = (chunk as *const Chunk as usize, pc);

    let mut rest = &chunk.ops[pc + 4..*end as usize - 2];
    let mut guards = [false; 4];
    while !rest.is_empty() {
        let (ops, tail) = call(rest, *index)?;
        let base = *end as usize - 2 - rest.len();
        rest = tail;
        let method = if matches!(ops[1], Op::GetMethod(..)) {
            1
        } else {
            3
        };
        let Op::GetMethod(name, _) = ops[method] else {
            return None;
        };
        let name = &*chunk.names[name as usize];
        let argc = match ops[ops.len() - 2] {
            Op::CallWithThis(n, _) => n,
            _ => return None,
        };
        let kind = match (name, argc) {
            ("exec", 1) if method == 1 => Method::Exec,
            ("replace", 2) => {
                let Op::Const(c) = ops[ops.len() - 3] else {
                    return None;
                };
                if !matches!(chunk.consts[c as usize], Value::Str(_)) {
                    return None;
                }
                Method::Replace
            }
            ("match", 1) => Method::Match,
            ("split", 1) => Method::Split,
            _ => return None,
        };
        if !guards[kind as usize] {
            if !kind.canonical(i) {
                return None;
            }
            guards[kind as usize] = true;
        }
        let (rp, subject) = if kind == Method::Exec {
            (0, &ops[2..ops.len() - 2])
        } else if ops.len() == method + 3 + argc as usize {
            (method + 1, &ops[..method])
        } else {
            return None;
        };
        let load = |name, cache| {
            chunk
                .name_ic_hit(i, env, cache)
                .or_else(|| chunk.name_ic_fill(i, env, name, cache))
        };
        let subject = match subject {
            [Op::Const(c)] => {
                let Value::Str(s) = &chunk.consts[*c as usize] else {
                    return None;
                };
                Subject::Fixed(s.clone())
            }
            [Op::LoadName(n, c)] => {
                let Value::Str(s) = load(*n, *c)? else {
                    return None;
                };
                Subject::Fixed(s)
            }
            [Op::LoadName(n, c), Op::LoadLocal(_), Op::GetElem] => {
                let Value::Obj(a) = load(*n, *c)? else {
                    return None;
                };
                if !i.ordinary_get_ptr(Rc::as_ptr(&a) as usize)
                    || !matches!(a.borrow().exotic, Exotic::Array)
                {
                    return None;
                }
                Subject::Array(a)
            }
            _ => return None,
        };
        let (re, effect) = match ops[rp] {
            Op::MakeRegExp(..) if kind != Method::Split && !i.constructing => {
                // Never speculate compilation errors ahead of earlier calls.
                let re = chunk.regexp_literals[base + rp].get()?.clone();
                let global = kind != Method::Exec && re.global;
                (re, Effect::Search(global))
            }
            Op::LoadName(n, c) => {
                let Value::Obj(obj) = load(n, c)? else {
                    return None;
                };
                match kind {
                    Method::Exec => {
                        let re = builtins::inherited_exec_program(i, &obj)?;
                        if re.global || re.sticky {
                            (re, Effect::Stateful(obj))
                        } else {
                            (re, Effect::Search(false))
                        }
                    }
                    Method::Replace => {
                        let re = builtins::direct_replace_program(i, &obj)?;
                        if re.sticky {
                            return None;
                        }
                        if re.global {
                            (re, Effect::GlobalReplace(obj))
                        } else {
                            (re, Effect::Search(false))
                        }
                    }
                    Method::Split => {
                        let re = builtins::direct_split_program(i, &obj)?;
                        if re.sticky {
                            return None;
                        }
                        (re, Effect::Split)
                    }
                    Method::Match => return None,
                }
            }
            _ => return None,
        };
        calls.push(Call {
            subject,
            re,
            effect,
        });
    }
    if !calls.is_empty() && Call::cached_batch(&calls, i, key, range.len()).is_some() {
        *slot = Value::Num(limit);
        return Some(());
    }
    for call in &calls {
        if let Subject::Array(a) = &call.subject {
            if !a
                .borrow()
                .props
                .all_indexed_data(range.len(), |_, p| p.is_string())
            {
                return None;
            }
        }
    }
    // Every search runs in source order, even for aliases of the same RegExp.
    // A failed speculative batch replays through ordinary JS. Save observable
    // state before any call, including aliased lastIndex properties.
    let saved_last = i.regexp_last.clone();
    let cursors: Vec<_> = calls
        .iter()
        .filter_map(|call| match &call.effect {
            Effect::Stateful(obj) | Effect::GlobalReplace(obj) => Some((
                obj,
                obj.borrow().props.get("lastIndex").unwrap().value().clone(),
            )),
            _ => None,
        })
        .collect();
    let mut cache = std::mem::take(&mut i.regexp_spans);
    let mut entries = cache
        .entries(key, range.len().saturating_mul(calls.len()))
        .iter_mut();
    let mut pending = Pending::default();
    for k in range {
        for c in &calls {
            if c.apply(i, k, entries.next(), &mut pending).is_none() {
                for (obj, value) in cursors {
                    obj.borrow_mut()
                        .props
                        .get_mut("lastIndex")
                        .unwrap()
                        .set_value(value);
                }
                i.regexp_last = saved_last;
                i.regexp_spans = cache;
                return None;
            }
        }
    }
    pending.publish(i);
    i.regexp_spans = cache;
    *slot = Value::Num(limit);
    Some(())
}
