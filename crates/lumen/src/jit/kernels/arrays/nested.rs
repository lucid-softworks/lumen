//! Compile nested integer loops into one transactional region. Only data
//! properties, cached numeric names and guarded inline calls are allowed.
//! Native code operates on private words. An overflow, uninitialized read,
//! invalid index or exhausted budget discards the entire region.
#[cfg(lumen_x64)]
use super::Asm;
use super::{Asm as Template, Guards, JitCtx, Op, Pins, Source, UpdKind, Value};
#[cfg(lumen_arm64)]
use crate::jit::kernels::integer::Asm;
#[path = "nested/forward.rs"]
mod forward;
#[path = "nested/polynomial.rs"]
mod polynomial;
#[path = "nested/promotion.rs"]
mod promotion;
#[path = "nested/runtime.rs"]
mod runtime;
use promotion::Promotion;
pub(crate) use runtime::direct;
use runtime::{integer, run};

// Frame words, in order: fuel, inputs, array bases and lengths, tagged
// local pairs, then up to ARRAYS dense buffers. Wider accesses side exit.
const LIMIT: usize = 256;
const ARRAYS: usize = 8;
const WIDTH: usize = 512;
const BASE: usize = LIMIT * 2;
const TEXT: usize = BASE + ARRAYS * WIDTH;
const FLOATS: usize = TEXT + WIDTH + 2;
const WORDS: usize = FLOATS + LIMIT * 2;
#[derive(Debug, Clone, Copy, PartialEq)]
enum Input {
    Local(u16),
    This,
    Field(usize, u32),
    Name(u32, u32),
    Characters(usize, usize),
}
#[derive(Debug, Clone, Copy, PartialEq)]
enum Val {
    Path(usize),
    Num,
    Double,
    Bool,
    Null,
    Missing,
    Literal(bool),
    Prefix,
    Character,
    Appended,
}
#[derive(Default)]
pub(in crate::jit) struct Plan {
    pub(in crate::jit) entry: Option<usize>,
    dynamic: bool,
    nonnull: Vec<usize>,
    read: Vec<usize>,
    inputs: Vec<Input>,
    misses: std::sync::atomic::AtomicU8,
    access: std::sync::OnceLock<runtime::Access>,
    numbers: Vec<usize>,
    published: Vec<usize>,
    maximum: Vec<usize>,
    floor: Vec<usize>,
    floats: Vec<usize>,
    alternate: Option<usize>,
    creates: Vec<usize>,
    fields: Vec<(usize, u32, usize)>,
    build: bool,
    text: Option<u16>,
    methods: Vec<(Option<usize>, usize, usize, usize)>,
    arrays: Vec<(usize, bool)>,
    locals: Vec<(u16, Option<usize>)>,
}
impl Plan {
    fn input(&mut self, x: Input) -> usize {
        self.inputs
            .iter()
            .position(|v| *v == x || matches!((*v,x),(Input::Name(a,_),Input::Name(b,_)) if a==b))
            .unwrap_or_else(|| {
                self.inputs.push(x);
                self.inputs.len() - 1
            })
    }
    fn output(&mut self, base: usize, key: u32) -> usize {
        let id = self.input(Input::Field(base, key));
        if !self.fields.contains(&(base, key, id)) {
            self.fields.push((base, key, id));
        }
        if !self.numbers.contains(&id) {
            self.numbers.push(id);
        }
        id
    }
    fn array(&mut self, id: usize, write: bool) -> Option<usize> {
        if !write && !self.read.contains(&id) {
            self.read.push(id);
        }
        if let Some(k) = self.arrays.iter().position(|x| x.0 == id) {
            self.arrays[k].1 |= write;
            return Some(k);
        }
        let k = self.arrays.len();
        if k == ARRAYS {
            return None;
        }
        self.arrays.push((id, write));
        Some(k)
    }
}
// Stack depth determines the register at every control-flow join. rdi
// points at the private frame, r11 is reserved for address calculations.
const REGS: [u8; 13] = [0, 1, 2, 6, 8, 9, 10, 3, 5, 12, 13, 14, 15];
fn reg(d: usize) -> Option<u8> {
    REGS.get(d).copied()
}
fn rm(a: &mut Asm, op: &[u8], dst: u8, src: u8) {
    let rex = 0x40 | ((dst >> 3) << 2) | (src >> 3);
    if rex != 0x40 {
        a.bytes(&[rex])
    }
    a.bytes(op);
    a.bytes(&[0xc0 | ((dst & 7) << 3) | (src & 7)])
}
fn mem(a: &mut Asm, op: u8, r: u8, word: usize) {
    if r >= 8 {
        a.bytes(&[0x44])
    }
    a.mem(&[op], 0x87 | ((r & 7) << 3), (word * 4) as i32);
}
fn tag(a: &mut Asm, word: usize, value: u8) {
    a.mem(&[0xc7], 0x87, (word * 4) as i32);
    a.bytes(&u32::from(value).to_le_bytes());
}
fn number(a: &mut Asm, p: &mut Plan, stack: &mut [Val], d: usize) -> Option<u8> {
    let r = reg(d)?;
    match stack[d] {
        Val::Num => {}
        Val::Double
        | Val::Prefix
        | Val::Character
        | Val::Appended
        | Val::Bool
        | Val::Null
        | Val::Missing
        | Val::Literal(_) => return None,
        Val::Path(id) => {
            if !p.numbers.contains(&id) {
                p.numbers.push(id)
            }
            mem(a, 0x8b, r, 1 + id);
            stack[d] = Val::Num;
        }
    }
    Some(r)
}
fn path(x: Val) -> Option<usize> {
    if let Val::Path(k) = x {
        Some(k)
    } else {
        None
    }
}

// Private locals with an assignment on every incoming path don't need
// a tag. Intersect definite assignments at joins, including back edges.
// Resets kill the whole inlined frame. The lowering separately requires
// one representation and a single object path per local.
fn definite(ops: &[Op], head: usize, p: &Plan, exits: &[bool]) -> Vec<bool> {
    use Op::*;
    let mut incoming = vec![None; ops.len()];
    let mut pending = vec![0];
    incoming[0] = Some(0u128);
    let mut needed = 0u128;
    let bit = |k| {
        p.locals
            .iter()
            .position(|x| x.0 == k)
            .map_or(0, |j| 1u128 << j)
    };
    while let Some(pc) = pending.pop() {
        if exits[pc] {
            continue;
        }
        let mut live = incoming[pc].unwrap();
        match ops[pc] {
            ResetSlots(k, n) => {
                for slot in k..k + n {
                    live &= !bit(slot)
                }
            }
            StoreLocal(k) => live |= bit(k),
            LoadLocal(k)
            | UpdateLocal(k, _)
            | GetElemLocal(k)
            | GetPropLocal(k, ..)
            | SetElemLocal(k)
            | SetElemLocalDrop(k)
            | SetPropLocalDrop(k, ..)
            | ToPropKeyLocal(k) => needed |= bit(k) & !live,
            _ => {}
        }
        let mut visit = |to: usize| {
            if let Some(dst) = incoming.get_mut(to) {
                let next = dst.unwrap_or(u128::MAX) & live;
                if *dst != Some(next) {
                    *dst = Some(next);
                    pending.push(to)
                }
            }
        };
        if let Jump(t) | JumpIfFalse(t) | JumpIfFalsePeek(t) = ops[pc] {
            if let Some(to) = (t as usize).checked_sub(head) {
                visit(to)
            }
        }
        if !matches!(ops[pc], Jump(_)) {
            visit(pc + 1)
        }
    }
    (0..p.locals.len())
        .map(|j| !p.published.contains(&j) && needed & (1 << j) == 0)
        .collect()
}
fn compile(
    s: &Source<'_>,
    head: usize,
    jump: usize,
    promotions: Option<&[Promotion]>,
) -> Option<(Plan, Vec<u8>)> {
    use Op::*;
    let ops = s.jit_ops().get(head..=jump)?;
    let prefix = head == 0 && !matches!(ops.last(), Some(Jump(0)));
    if ops.len() > 1024 {
        return None;
    }
    // Mark straight-line arithmetic arguments of unary calls. The runtime
    // must prove the builtin identity before evaluating a floating expression.
    let mut floating = vec![false; ops.len()];
    for (pc, op) in ops.iter().enumerate() {
        if !matches!(op, CallWithThis(1, _)) {
            continue;
        }
        let mut start = pc;
        while start > 0
            && matches!(
                ops[start - 1],
                LoadLocal(_) | Const(_) | Mul | Add | Sub | GetElemLocal(_)
            )
        {
            start -= 1;
        }
        if start > 0
            && matches!(ops[start - 1], GetMethod(..))
            && ops[start..pc].iter().any(|op| matches!(op, Mul))
        {
            floating[start..=pc].fill(true);
        }
    }
    let dynamic = !prefix
        && ops.iter().any(|op| matches!(op, SetElemDrop))
        && ops.iter().any(|op| matches!(op, InlineGuard(..)));
    let build = !dynamic
        && !floating.contains(&true)
        && !prefix
        && ops.iter().any(|op| matches!(op, CallWithThis(1, _)))
        && ops.iter().any(|op| matches!(op, GetMethod(..)));
    let writes = ops
        .iter()
        .any(|op| matches!(op, SetElemLocalDrop(_) | SetElemLocal(_)));
    // In read-only array loops try an ASCII string accumulator. Require
    // one assignment site, and verify both operands when lowering Add.
    let text = if build && !writes {
        let mut candidates = ops.windows(2).filter_map(|pair| match pair {
            [Add, StoreLocal(k)]
                if ops
                    .iter()
                    .filter(|o| matches!(o,StoreLocal(x) if x==k))
                    .count()
                    == 1 =>
            {
                Some(*k)
            }
            _ => None,
        });
        let k = candidates.next()?;
        if candidates.next().is_some()
            || ops.iter().any(|op| {
                matches!(*op,UpdateLocal(x,_) if x==k)
                    || matches!(*op,ResetSlots(start,n) if k>=start&&k-start<n)
            })
        {
            return None;
        }
        Some(k)
    } else {
        None
    };
    if floating.contains(&true) && !ops.iter().any(|op| matches!(op, InlineGuard(..))) {
        return None;
    }
    if !build
        && !ops
            .iter()
            .any(|x| matches!(x,Jump(t) if *t as usize>head && (*t as usize)<jump))
        || !writes && text.is_none()
    {
        return None;
    }
    let mut a = Asm::new();
    let mut p = Plan {
        dynamic,
        build,
        text,
        ..Plan::default()
    };
    let mut writes_field = vec![];
    for op in ops {
        if let UpdateProp(key, ..) | SetProp(key, ..) | SetPropLocalDrop(_, key, ..) = *op {
            writes_field.push(key);
        }
    }
    for op in ops {
        let mut local = |k| {
            if !p.locals.iter().any(|&(x, _)| x == k) {
                p.locals.push((k, None))
            }
        };
        match *op {
            StoreLocal(k) | UpdateLocal(k, _) => local(k),
            ResetSlots(k, n) => {
                if n > 64 {
                    return None;
                }
                for j in k..k.checked_add(n)? {
                    local(j)
                }
            }
            _ => {}
        }
    }
    if p.locals.len() > LIMIT / 2 {
        return None;
    }
    // A complete guarded expansion cannot expose its private slots
    // to the caller. Keep those values in the native frame only.
    p.published = (0..p.locals.len())
        .filter(|&j| {
            let slot = p.locals[j].0 as usize;
            !ops.iter().enumerate().any(|(pc, op)| {
                matches!(*op,InlineGuard(_,fallback) if (fallback as usize)<=jump)
                    && s.site(head + pc)
                        .guard
                        .is_some_and(|g| (g.frame_slots.0..g.frame_slots.1).contains(&slot))
            })
        })
        .collect();
    let fail = a.label();
    let alternate = a.label();
    a.bytes(&[0x53, 0x55, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57]);
    let labels: Vec<_> = (0..=ops.len()).map(|_| a.label()).collect();
    let mut states = vec![None; labels.len()];
    let mut live = true;
    let mut stack = Vec::new();
    let mut numeric = vec![false; p.locals.len()];
    let mut defined = vec![false; p.locals.len()];
    // The first pass validates stack shapes and discovers input paths.
    // The second can allocate loop-local registers above the stack peak.
    let mut entry = None;
    let mut bypass = None;
    let mut comparison = None;
    let mut tags = vec![0u8; p.locals.len()];
    let mut targets = vec![false; ops.len() + 1];
    for op in ops {
        if let Jump(t) | JumpIfFalse(t) | JumpIfFalsePeek(t) = *op {
            if let Some(i) = (t as usize)
                .checked_sub(head)
                .and_then(|n| targets.get_mut(n))
            {
                *i = true;
            }
        }
    }
    // Move an unconditional side exit up to the start of its straight-line
    // argument list. Reads on any successful path still require guards,
    // even when their values are discarded (getters may have effects).
    let mut exits = vec![false; ops.len()];
    if prefix || dynamic || floating.contains(&true) {
        for (pc, op) in ops.iter().enumerate() {
            if !matches!(op, CallWithThis(..))
                || floating[pc]
                || prefix
                    && matches!(op, CallWithThis(2, _))
                    && matches!(ops.get(pc + 1), Some(SetPropLocalDrop(..)))
            {
                continue;
            }
            let mut at = pc;
            while at > 0
                && !targets[at]
                && matches!(
                    ops[at - 1],
                    LoadLocal(_)
                        | LoadThis
                        | LoadName(..)
                        | LoadNameForCall(..)
                        | GetMethod(..)
                        | GetProp(..)
                        | GetPropThis(..)
                        | GetPropLocal(..)
                        | Const(_)
                )
            {
                at -= 1;
            }
            exits[at] = true;
        }
    }
    let static_slots = if !build
        && !ops
            .iter()
            .any(|op| matches!(op,Const(k) if s.jit_const_num(*k).is_none()))
    {
        definite(ops, head, &p, &exits)
    } else {
        vec![false; p.locals.len()]
    };
    for (pc, &op) in ops.iter().enumerate() {
        if targets[pc] && !promotions.unwrap_or_default().iter().any(|x| x.start == pc) {
            tags.fill(0)
        }
        // A single-entry countdown fill covers the entire prefix. No read
        // can observe the reversed store order or any temporary holes.
        if prefix && live && stack.is_empty() && !ops.iter().enumerate().any(|(from, op)| {
            from != pc + 7
                && matches!(*op,Jump(t)|JumpIfFalse(t)|JumpIfFalsePeek(t) if t as usize==head+pc)
        }) {
            if let Some(
                [UpdateLocal(k, UpdKind::PreDec), Const(zero), Ge, JumpIfFalse(end), LoadLocal(x), Const(value), SetElemLocalDrop(dst), Jump(start)],
            ) = ops.get(pc..pc + 8)
            {
                if x == k
                    && *start as usize == head + pc
                    && *end as usize == head + pc + 8
                    && s.jit_const_num(*zero) == Some(0)
                    && !targets[pc + 1..pc + 8].contains(&true)
                {
                    let counter = p.locals.iter().position(|v| v.0 == *k)?;
                    let target = p.locals.iter().position(|v| v.0 == *dst)?;
                    let word = integer(f64::from_bits(s.jit_const_num(*value)?))?;
                    let slot = p.array(p.locals[target].1?, true)?;
                    for (j, t) in [(counter, 1), (target, 2)] {
                        if !static_slots[j] {
                            a.mem(&[0x83], 0xbf, ((LIMIT + 2 * j + 1) * 4) as i32);
                            a.bytes(&[t]);
                            a.jcc(0x85, fail);
                        }
                    }
                    mem(&mut a, 0x8b, 1, LIMIT + 2 * counter);
                    let known = a.label();
                    mem(&mut a, 0x3b, 1, LIMIT - ARRAYS + slot);
                    a.jcc(0x86, known);
                    mem(&mut a, 0x3b, 1, LIMIT - 3 * ARRAYS + slot);
                    a.jcc(0x87, fail);
                    mem(&mut a, 0x89, 1, LIMIT - ARRAYS + slot);
                    a.bind(known);
                    mem(&mut a, 0x29, 1, 0);
                    a.jcc(0x88, fail);
                    mem(&mut a, 0x8b, 2, LIMIT - 2 * ARRAYS + slot);
                    a.bytes(&[0xb8]);
                    a.bytes(&word.to_le_bytes());
                    a.bytes(&[
                        0x48, 0x89, 0xfe, 0x48, 0x8d, 0x3c, 0x97, 0xf3, 0xab, 0x48, 0x89, 0xf7,
                    ]);
                    a.mem(&[0xc7], 0x87, ((LIMIT + 2 * counter) * 4) as i32);
                    a.bytes(&(-1i32).to_le_bytes());
                    a.jmp(labels[pc + 8]);
                }
            }
        }
        let active = promotions
            .unwrap_or_default()
            .iter()
            .find(|x| x.start <= pc && pc <= x.end);
        if let Some(info) = active.filter(|x| x.start == pc) {
            for &j in &info.checked {
                if static_slots[j] || tags[j] == if p.locals[j].1.is_some() { 2 } else { 1 } {
                    continue;
                }
                a.mem(&[0x83], 0xbf, ((LIMIT + 2 * j + 1) * 4) as i32);
                a.bytes(&[if p.locals[j].1.is_some() { 2 } else { 1 }]);
                a.jcc(0x85, fail);
            }
            if let Some(streams) = &info.streams {
                let result = if stack.len() <= 2 {
                    polynomial::emit(
                        &mut a,
                        s,
                        head + pc,
                        head + info.end,
                        &p,
                        streams,
                        fail,
                        entry.as_ref(),
                        stack.len(),
                    )
                } else {
                    None
                };
                match result {
                    None => streams.enter(&mut a, fail),
                    Some((false, _)) => {}
                    Some((true, dead)) => {
                        // Keep analyzing the original body to reconstruct the
                        // exit stack, but discard its unreachable instructions.
                        bypass = Some((a.code.len(), a.patches.len(), dead));
                    }
                }
            }
            for &(j, r) in &info.homes {
                mem(&mut a, 0x8b, r, LIMIT + 2 * j)
            }
        }
        a.bind(labels[pc]);
        if let Some(info) = promotions
            .unwrap_or_default()
            .iter()
            .find(|x| x.end + 1 == pc)
        {
            for &(j, r) in &info.homes {
                mem(&mut a, 0x89, r, LIMIT + 2 * j)
            }
            if let Some(streams) = &info.streams {
                if let Some((len, patches, dead)) = bypass.take() {
                    a.code.truncate(len);
                    a.patches.truncate(patches);
                    a.bind(labels[pc]);
                    if !dead {
                        streams.leave(&mut a)
                    }
                } else {
                    streams.leave(&mut a)
                }
            }
        }
        let home = |j| active.and_then(|x| x.home(j));
        if let Some(incoming) = &states[pc] {
            if live && &stack != incoming {
                return None;
            }
            stack = Vec::clone(incoming);
            live = true;
        }
        if !live {
            continue;
        }
        states[pc] = Some(stack.clone());
        if exits[pc] {
            a.jmp(fail);
            live = false;
            continue;
        }
        let d = stack.len();
        let load = |a: &mut Asm, p: &mut Plan, k: u16, numeric: &mut [bool]| -> Option<Val> {
            if let Some(j) = p.locals.iter().position(|x| x.0 == k) {
                let id = p.locals[j].1;
                if !static_slots[j]
                    && active.is_none()
                    && tags[j] != if id.is_some() { 2 } else { 1 }
                {
                    a.mem(&[0x83], 0xbf, ((LIMIT + 2 * j + 1) * 4) as i32);
                    a.bytes(&[if id.is_some() { 2 } else { 1 }]);
                    a.jcc(0x85, fail);
                }
                if let Some(id) = id {
                    return Some(Val::Path(id));
                }
                numeric[j] = true;
                if let Some(r) = home(j) {
                    rm(a, &[0x8b], reg(d)?, r)
                } else {
                    mem(a, 0x8b, reg(d)?, LIMIT + 2 * j);
                }
                Some(Val::Num)
            } else {
                Some(Val::Path(p.input(Input::Local(k))))
            }
        };
        let array = |a: &mut Asm,
                     p: &mut Plan,
                     k: u16,
                     numeric: &mut [bool],
                     write: bool|
         -> Option<usize> {
            let id = path(load(a, p, k, numeric)?)?;
            p.array(id, write)
        };
        match op {
            LoadLocal(k) if text == Some(k) => stack.push(Val::Prefix),
            LoadLocal(k) if build && matches!(ops.get(pc + 1), Some(JumpIfFalse(_))) => {
                let j = p.locals.iter().position(|x| x.0 == k)?;
                let r = reg(d)?;
                mem(&mut a, 0x8b, r, LIMIT + 2 * j + 1);
                rm(&mut a, &[0x83], 5, r);
                a.bytes(&[4]);
                rm(&mut a, &[0x83], 7, r);
                a.bytes(&[1]);
                a.jcc(0x87, fail);
                stack.push(Val::Bool);
            }
            LoadLocal(k) => {
                let value = load(&mut a, &mut p, k, &mut numeric)?;
                if let Some(j) = p.locals.iter().position(|v| v.0 == k) {
                    tags[j] = if value == Val::Num { 1 } else { 2 };
                }
                stack.push(value)
            }
            LoadThis => stack.push(Val::Path(p.input(Input::This))),
            LoadName(key, n) => stack.push(Val::Path(p.input(Input::Name(key, n)))),
            LoadNameForCall(key, n) => {
                stack.push(Val::Missing);
                stack.push(Val::Path(p.input(Input::Name(key, n))));
            }
            Const(k) => {
                match s.constant(k) {
                    Some((2, _)) => {
                        stack.push(Val::Null);
                        continue;
                    }
                    Some((v, _)) if v & 255 == 3 => {
                        stack.push(Val::Literal(v != 3));
                        continue;
                    }
                    None => {
                        a.jmp(fail);
                        live = false;
                        continue;
                    }
                    _ => {}
                }
                let n = integer(f64::from_bits(s.jit_const_num(k)?))?;
                let r = reg(d)?;
                if r >= 8 {
                    a.bytes(&[0x41])
                }
                a.bytes(&[0xb8 + (r & 7)]);
                a.bytes(&n.to_le_bytes());
                stack.push(Val::Num)
            }
            GetPropThis(key, _) | GetPropLocal(_, key, _) | GetProp(key, _) | GetMethod(key, _) => {
                let base = match op {
                    GetPropThis(..) => p.input(Input::This),
                    GetPropLocal(k, ..) => path(load(&mut a, &mut p, k, &mut numeric)?)?,
                    GetMethod(..) => path(*stack.last()?)?,
                    _ => path(stack.pop()?)?,
                };
                if dynamic && s.site(head + pc).length {
                    let j = p.array(base, false)?;
                    mem(&mut a, 0x8b, reg(stack.len())?, LIMIT - ARRAYS + j);
                    stack.push(Val::Num);
                    continue;
                }
                let id = p.input(Input::Field(base, key));
                if writes_field.contains(&key) {
                    if !p.numbers.contains(&id) {
                        p.numbers.push(id);
                    }
                    mem(&mut a, 0x8b, reg(stack.len())?, 1 + id);
                    stack.push(Val::Num);
                } else {
                    stack.push(Val::Path(id))
                }
            }
            UpdateProp(key, _, kind @ (UpdKind::PostInc | UpdKind::DecDiscard)) => {
                let receiver = path(stack.pop()?)?;
                let id = p.output(receiver, key);
                let inc = matches!(kind, UpdKind::PostInc);
                if inc {
                    mem(&mut a, 0x8b, reg(stack.len())?, 1 + id);
                    stack.push(Val::Num);
                }
                a.mem(
                    &[0xff],
                    if inc { 0x87 } else { 0x8f },
                    ((id + 1) * 4) as i32,
                );
                a.jcc(0x80, fail);
            }
            SetProp(key, _) | SetPropLocalDrop(_, key, _) if prefix || dynamic => {
                let receiver = if let SetPropLocalDrop(k, ..) = op {
                    path(load(&mut a, &mut p, k, &mut numeric)?)?
                } else {
                    path(*stack.get(d.checked_sub(2)?)?)?
                };
                // Missing own properties are safe only if the first use is
                // a store and no forward edge can bypass that store.
                let new = p.inputs.len();
                let id = p.output(receiver, key);
                if prefix && id == new && !ops[..pc].iter().any(|op|
                    matches!(*op,Jump(t)|JumpIfFalse(t)|JumpIfFalsePeek(t) if t as usize > head+pc)) {
                    p.creates.push(id);
                }
                let r = number(&mut a, &mut p, &mut stack, d.checked_sub(1)?)?;
                mem(&mut a, 0x89, r, 1 + id);
                stack.pop();
                if matches!(op, SetProp(..)) {
                    *stack.last_mut()? = Val::Num;
                    rm(&mut a, &[0x8b], reg(d - 2)?, r)
                }
            }
            Undef if prefix || dynamic => stack.push(Val::Missing),
            CallWithThis(1, _) if floating[pc] => {
                let base = d.checked_sub(3)?;
                p.floor.push(path(stack[base + 1])?);
                let src = d - 1;
                if stack[src] != Val::Double || src >= 7 {
                    return None;
                }
                let r = reg(base)?;
                // Reject all negative doubles (including -0), NaNs and
                // values for which truncation overflows signed i32.
                a.bytes(&[0x66, 0x0f, 0x50, 0xc0 | (src as u8)]);
                // movmskpd overwrites eax. Only enter with no live prefix.
                if base != 0 {
                    return None;
                }
                a.bytes(&[0xa8, 1]);
                a.jcc(0x85, fail);
                a.bytes(&[0xf2, 0x0f, 0x2c, 0xc0 | r << 3 | src as u8]);
                rm(&mut a, &[0x85], r, r);
                a.jcc(0x88, fail);
                stack.truncate(base);
                stack.push(Val::Num);
            }
            CallWithThis(2, _)
                if prefix && matches!(ops.get(pc + 1), Some(SetPropLocalDrop(..))) =>
            {
                let base = d.checked_sub(4)?;
                let method = path(stack[base + 1])?;
                p.maximum.push(method);
                let x = number(&mut a, &mut p, &mut stack, d - 2)?;
                let y = number(&mut a, &mut p, &mut stack, d - 1)?;
                rm(&mut a, &[0x3b], x, y);
                rm(&mut a, &[0x0f, 0x4c], x, y);
                rm(&mut a, &[0x8b], reg(base)?, x);
                stack.truncate(base);
                stack.push(Val::Num);
            }
            CallWithThis(..) if prefix || dynamic || floating.contains(&true) => {
                // An unresolved call is a side exit, even on a cold branch.
                a.jmp(fail);
                live = false;
            }
            CallWithThis(1, _) | GetElem => {
                let call = matches!(op, CallWithThis(..));
                let base = d.checked_sub(if call { 3 } else { 2 })?;
                let mut id = path(stack[base])?;
                if call {
                    let method = path(stack[base + 1])?;
                    id = p.input(Input::Characters(id, method));
                }
                let j = p.array(id, false)?;
                let index = number(&mut a, &mut p, &mut stack, d - 1)?;
                let dst = reg(base)?;
                mem(&mut a, 0x3b, index, LIMIT - ARRAYS + j);
                a.jcc(0x83, fail);
                mem(&mut a, 0x8b, 11, LIMIT - 2 * ARRAYS + j);
                rm(&mut a, &[3], 11, index);
                a.bytes(&[
                    0x42 | ((dst >> 3) << 2),
                    0x8b,
                    0x04 | ((dst & 7) << 3),
                    0x9f,
                ]);
                // Sparse read-only tables reserve INT_MIN for unavailable entries.
                rm(&mut a, &[0x81], 7, dst);
                a.bytes(&i32::MIN.to_le_bytes());
                a.jcc(0x84, fail);
                stack.truncate(base);
                stack.push(if call && text.is_some() {
                    Val::Character
                } else {
                    Val::Num
                })
            }
            Neg => {
                let x = number(&mut a, &mut p, &mut stack, d.checked_sub(1)?)?;
                rm(&mut a, &[0xf7], 3, x);
                a.jcc(0x80, fail);
                a.jcc(0x84, fail);
            }
            InlineGuard(..) => {
                {
                    entry = Some(forward::Entry {
                        code: a.code.len(),
                        patches: a.patches.len(),
                        pc: head + pc,
                        stack: stack.clone(),
                    });
                }
                let g = s.site(head + pc).guard?;

                let at = d.checked_sub(g.argc as usize + 2)?;
                p.methods.push((
                    if stack[at] == Val::Missing && !g.check_this {
                        None
                    } else {
                        Some(path(stack[at])?)
                    },
                    path(stack[at + 1])?,
                    g.expected,
                    g.env,
                ));
            }
            Pop => {
                stack.pop()?;
            }
            Dup => {
                let x = *stack.last()?;
                if matches!(x, Val::Prefix | Val::Appended | Val::Double) {
                    return None;
                }
                if !matches!(x, Val::Path(_)) {
                    rm(&mut a, &[0x8b], reg(d)?, reg(d - 1)?)
                }
                stack.push(x);
            }
            ResetSlots(k, n) => {
                for slot in k..k.checked_add(n)? {
                    let j = p.locals.iter().position(|x| x.0 == slot)?;
                    if !static_slots[j] {
                        tag(&mut a, LIMIT + 2 * j + 1, 3);
                    }
                    tags[j] = 3;
                }
            }
            StoreLocal(k) if text == Some(k) => {
                if stack.pop()? != Val::Appended {
                    return None;
                }
            }
            StoreLocal(k) => {
                let j = p.locals.iter().position(|x| x.0 == k)?;
                if let Some(&Val::Literal(v)) = stack.last() {
                    tag(&mut a, LIMIT + 2 * j + 1, 4 + u8::from(v));
                    tags[j] = 4;
                    stack.pop();
                    continue;
                }
                let receiver = ops
                    .windows(2)
                    .any(|w| matches!(w,[LoadLocal(x),GetMethod(..)] if *x==k));
                if !p.published.contains(&j) && !receiver && !ops.iter().any(|op|matches!(*op,LoadLocal(x)|UpdateLocal(x,_)|GetElemLocal(x)|SetElemLocalDrop(x)|SetElemLocal(x)|GetPropLocal(x,..)|SetPropLocalDrop(x,..)|ToPropKeyLocal(x) if x==k)){stack.pop()?;continue;}
                // An inline parameter may just pass an array on to another
                // call. Keep a private, single-assignment alias of a stable
                // input as a path. Its consumer will require an array,
                // a guarded field, or a checked integer. Mutable fields
                // must still be sampled at the original assignment.
                let forwarded = prefix
                    && !p.published.contains(&j)
                    && matches!(stack.last(), Some(Val::Path(id)) if matches!(p.inputs[*id], Input::Local(_) | Input::This))
                    && !ops.iter().enumerate().any(|(i, op)| {
                        i != pc && matches!(*op, StoreLocal(x) | UpdateLocal(x, _) if x == k)
                    });
                let reference = receiver
                    || forwarded
                    || ops.iter().any(|op| {
                        matches!(*op, GetElemLocal(x) | SetElemLocalDrop(x)
                            | SetElemLocal(x) | GetPropLocal(x, ..) if x == k)
                    });
                if reference {
                    let id = path(stack.pop()?)?;
                    if numeric[j] || defined[j] && p.locals[j].1 != Some(id) {
                        return None;
                    }
                    p.locals[j].1 = Some(id);
                    if !static_slots[j] && tags[j] != 2 {
                        tag(&mut a, LIMIT + 2 * j + 1, 2);
                    }
                    tags[j] = 2;
                } else {
                    let r = number(&mut a, &mut p, &mut stack, d.checked_sub(1)?)?;
                    numeric[j] = true;
                    stack.pop();
                    if let Some(h) = home(j) {
                        rm(&mut a, &[0x8b], h, r)
                    } else {
                        mem(&mut a, 0x89, r, LIMIT + 2 * j)
                    }
                    if !static_slots[j]
                        && tags[j] != 1
                        && active.is_none_or(|x| x.scratch.contains(&j))
                    {
                        tag(&mut a, LIMIT + 2 * j + 1, 1);
                    }
                }
                if !reference {
                    tags[j] = 1;
                }
                defined[j] = true;
            }
            UpdateLocal(k, kind) => {
                if load(&mut a, &mut p, k, &mut numeric)? != Val::Num {
                    return None;
                }
                let j = p.locals.iter().position(|x| x.0 == k)?;
                let inc = matches!(
                    kind,
                    UpdKind::PreInc | UpdKind::PostInc | UpdKind::IncDiscard
                );
                if let Some(h) = home(j) {
                    rm(&mut a, &[0xff], u8::from(!inc), h)
                } else {
                    a.mem(
                        &[0xff],
                        if inc { 0x87 } else { 0x8f },
                        ((LIMIT + 2 * j) * 4) as i32,
                    );
                }
                a.jcc(0x80, fail);
                if matches!(kind, UpdKind::PreInc | UpdKind::PreDec) {
                    if let Some(h) = home(j) {
                        rm(&mut a, &[0x8b], reg(d)?, h)
                    } else {
                        mem(&mut a, 0x8b, reg(d)?, LIMIT + 2 * j)
                    }
                }
                if !matches!(kind, UpdKind::IncDiscard | UpdKind::DecDiscard) {
                    stack.push(Val::Num)
                }
            }
            Add if stack.ends_with(&[Val::Prefix, Val::Character]) => {
                if !matches!(ops.get(pc+1),Some(StoreLocal(k)) if Some(*k)==text) || targets[pc + 1]
                {
                    return None;
                }
                let r = reg(d - 1)?;
                mem(&mut a, 0x8b, 11, TEXT);
                rm(&mut a, &[0x81], 7, 11);
                a.bytes(&(WIDTH as u32).to_le_bytes());
                a.jcc(0x83, fail);
                a.bytes(&[0x42 | ((r >> 3) << 2), 0x89, 0x84 | ((r & 7) << 3), 0x9f]);
                a.bytes(&(((TEXT + 1) * 4) as i32).to_le_bytes());
                a.mem(&[0xff], 0x87, (TEXT * 4) as i32);
                stack.truncate(d - 2);
                stack.push(Val::Appended)
            }
            Mul | Add
                if floating[pc]
                    && (matches!(op, Mul) || stack.ends_with(&[Val::Double, Val::Double])) =>
            {
                let dst = d.checked_sub(2)?;
                if d > 7 {
                    return None;
                }
                for j in dst..d {
                    match stack[j] {
                        Val::Double => {}
                        Val::Path(id) if matches!(p.inputs[id], Input::Local(_)) => {
                            if !p.floats.contains(&id) {
                                p.floats.push(id);
                            }
                            a.mem(
                                &[0xf2, 0x0f, 0x10],
                                0x87 | ((j as u8) << 3),
                                ((FLOATS + 2 * id) * 4) as i32,
                            );
                        }
                        _ => {
                            let r = number(&mut a, &mut p, &mut stack, j)?;
                            a.bytes(&[0xf2]);
                            rm(&mut a, &[0x0f, 0x2a], j as u8, r);
                        }
                    }
                }
                a.bytes(&[
                    0xf2,
                    0x0f,
                    if matches!(op, Mul) { 0x59 } else { 0x58 },
                    0xc0 | ((dst as u8) << 3) | (dst as u8 + 1),
                ]);
                stack.truncate(dst);
                stack.push(Val::Double);
            }
            Add | Sub | Mul | BitAnd | BitOr | BitXor | Lt | Le | Ge | Gt | EqEq | NotEq | Shr
            | Shl => {
                if dynamic && matches!(op, EqEq | NotEq) && stack.last() == Some(&Val::Null) {
                    if let Some(k) = path(stack[d.checked_sub(2)?]) {
                        p.nonnull.push(k);
                        stack[d - 2] = Val::Num;
                    }
                }
                let x = number(&mut a, &mut p, &mut stack, d.checked_sub(2)?)?;
                if stack[d - 1] == Val::Null && matches!(op, EqEq | NotEq) {
                    stack.pop();
                    *stack.last_mut()? = Val::Bool;
                    if x >= 8 {
                        a.bytes(&[0x41])
                    }
                    a.bytes(&[0xb8 + (x & 7)]);
                    a.bytes(&u32::from(matches!(op, NotEq)).to_le_bytes());
                    continue;
                }
                let y = number(&mut a, &mut p, &mut stack, d - 1)?;
                stack.pop();
                match op {
                    Add | Sub | BitAnd | BitOr | BitXor => {
                        rm(
                            &mut a,
                            &[match op {
                                Add => 3,
                                Sub => 0x2b,
                                BitAnd => 0x23,
                                BitOr => 0x0b,
                                _ => 0x33,
                            }],
                            x,
                            y,
                        );
                        if matches!(op, Add | Sub) {
                            a.jcc(0x80, fail)
                        }
                    }
                    Mul => {
                        // A square cannot produce negative zero. No incoming
                        // branch may bypass either load of the guarded local.
                        let square = pc >= 2
                            && !targets[pc]
                            && !targets[pc - 1]
                            && matches!(ops[pc-2..pc], [LoadLocal(a), LoadLocal(b)] if a == b);
                        if !square {
                            rm(&mut a, &[0x8b], 11, x);
                            rm(&mut a, &[0x0b], 11, y);
                            a.jcc(0x88, fail);
                        }
                        rm(&mut a, &[0x0f, 0xaf], x, y);
                        a.jcc(0x80, fail)
                    }
                    Shr | Shl => {
                        // Only a literal with no incoming edge may be folded.
                        let Const(k) = *ops.get(pc.checked_sub(1)?)? else {
                            rm(&mut a, &[0x8b], 11, 1);
                            rm(&mut a, &[0x8b], 1, y);
                            rm(
                                &mut a,
                                &[0xd3],
                                if matches!(op, Shl) { 4 } else { 7 },
                                if x == 1 { 11 } else { x },
                            );
                            rm(&mut a, &[0x8b], 1, 11);
                            continue;
                        };
                        if ops
                            .iter()
                            .any(|o| matches!(o,Jump(t)|JumpIfFalse(t)|JumpIfFalsePeek(t) if *t as usize==head+pc))
                        {
                            return None;
                        }
                        if x >= 8 {
                            a.bytes(&[0x41])
                        }
                        a.bytes(&[
                            0xc1,
                            if matches!(op, Shl) { 0xe0 } else { 0xf8 } | (x & 7),
                            (integer(f64::from_bits(s.jit_const_num(k)?))? & 31) as u8,
                        ]);
                    }
                    _ => {
                        rm(&mut a, &[0x3b], x, y);
                        let cc = match op {
                            Lt => 0x9c,
                            Le => 0x9e,
                            Ge => 0x9d,
                            Gt => 0x9f,
                            EqEq => 0x94,
                            _ => 0x95,
                        };
                        if matches!(ops.get(pc + 1), Some(JumpIfFalse(_))) && !targets[pc + 1] {
                            // Convert SETcc to the inverse Jcc, using the same flags.
                            comparison = Some(cc ^ 0x11);
                        } else {
                            a.bytes(&[0x40 | (x >> 3), 0x0f, cc, 0xc0 | (x & 7)]);
                        }
                        *stack.last_mut()? = Val::Bool;
                    }
                }
            }
            ToPropKeyLocal(_) => {
                number(&mut a, &mut p, &mut stack, d.checked_sub(1)?)?;
            }
            SetElemDrop if dynamic => {
                let base = d.checked_sub(3)?;
                let j = p.array(path(stack[base])?, true)?;
                let r = number(&mut a, &mut p, &mut stack, base + 1)?;
                let v = number(&mut a, &mut p, &mut stack, base + 2)?;
                rm(&mut a, &[0x81], 7, v);
                a.bytes(&i32::MIN.to_le_bytes());
                a.jcc(0x84, fail);
                mem(&mut a, 0x3b, r, LIMIT - ARRAYS + j);
                a.jcc(0x83, fail);
                mem(&mut a, 0x8b, 11, LIMIT - 2 * ARRAYS + j);
                rm(&mut a, &[3], 11, r);
                a.bytes(&[0x42 | ((v >> 3) << 2), 0x89, 4 | ((v & 7) << 3), 0x9f]);
                stack.truncate(base);
            }
            GetElemLocal(_)
            | SetElemLocalDrop(_)
            | SetElemLocal(_)
            | UpdateElem(UpdKind::IncDiscard) => {
                let read = matches!(op, GetElemLocal(_));
                let idx = d.checked_sub(if read { 1 } else { 2 })?;
                let j = match op {
                    GetElemLocal(k) | SetElemLocalDrop(k) | SetElemLocal(k) => {
                        array(&mut a, &mut p, k, &mut numeric, !read)?
                    }
                    _ => p.array(path(stack[idx])?, true)?,
                };
                let update = matches!(op, UpdateElem(_));
                if update && !p.read.contains(&p.arrays[j].0) {
                    p.read.push(p.arrays[j].0);
                }
                let r = number(&mut a, &mut p, &mut stack, idx + usize::from(update))?;
                if active.is_some_and(|info| info.reloads.iter().any(|&(_, to)| to == pc)) {
                    a.bytes(&[0x66, 0x40 | (r >> 3), 0x0f, 0x7e, 0xc0 | (r & 7)]);
                    continue;
                }
                let affine = active.is_some_and(|x| x.streams.is_some());
                if !affine {
                    mem(&mut a, 0x3b, r, LIMIT - ARRAYS + j);
                    if (build || dynamic || prefix) && !read && !update {
                        let known = a.label();
                        a.jcc(0x82, known);
                        a.jcc(0x87, fail);
                        // Append only to an authorized empty-array buffer.
                        mem(&mut a, 0x3b, r, LIMIT - 3 * ARRAYS + j);
                        a.jcc(0x83, fail);
                        a.mem(&[0xff], 0x87, ((LIMIT - ARRAYS + j) * 4) as i32);
                        a.bind(known);
                    } else {
                        a.jcc(0x83, fail);
                    }
                }
                let v = if read || update {
                    r
                } else {
                    number(&mut a, &mut p, &mut stack, idx + 1)?
                };
                if (dynamic || build) && !read && !update && !p.read.contains(&p.arrays[j].0) {
                    rm(&mut a, &[0x81], 7, v);
                    a.bytes(&i32::MIN.to_le_bytes());
                    a.jcc(0x84, fail);
                }
                let address = if affine {
                    r
                } else {
                    mem(&mut a, 0x8b, 11, LIMIT - 2 * ARRAYS + j);
                    rm(&mut a, &[3], 11, r);
                    11
                };
                let rex = 0x40 | ((address >> 3) << 1) | if update { 0 } else { (v >> 3) << 2 };
                a.bytes(&[rex]);
                a.bytes(&[
                    if update {
                        0xff
                    } else if read {
                        0x8b
                    } else {
                        0x89
                    },
                    0x04 | if update { 0 } else { (v & 7) << 3 },
                    0x87 | ((address & 7) << 3),
                ]);

                if build && read {
                    rm(&mut a, &[0x81], 7, v);
                    a.bytes(&i32::MIN.to_le_bytes());
                    a.jcc(0x84, fail);
                }
                if active.is_some_and(|info| info.reloads.iter().any(|&(from, _)| from == pc)) {
                    a.bytes(&[0x66, 0x40 | (r >> 3), 0x0f, 0x6e, 0xc0 | (r & 7)]);
                }
                if update {
                    a.jcc(0x80, fail)
                }
                stack.truncate(idx);
                if matches!(op, SetElemLocal(_)) {
                    rm(&mut a, &[0x8b], r, v)
                }
                if read || matches!(op, SetElemLocal(_)) {
                    stack.push(Val::Num)
                }
            }
            JumpIfFalsePeek(t) if prefix || build => {
                let to = (t as usize).checked_sub(head)?;
                if to <= pc || stack.last() != Some(&Val::Bool) {
                    return None;
                }
                let r = reg(d.checked_sub(1)?)?;
                a.bytes(&[0x40 | ((r >> 3) * 5), 0x84, 0xc0 | ((r & 7) * 9)]);
                a.jcc(0x84, *labels.get(to)?);
                let state = states.get_mut(to)?;
                if state.as_ref().is_some_and(|v| v != &stack) {
                    return None;
                }
                *state = Some(stack.clone());
            }
            Jump(t) | JumpIfFalse(t) => {
                let to = (t as usize).checked_sub(head)?;
                if matches!(op, JumpIfFalse(_)) {
                    if to <= pc || stack.pop()? != Val::Bool {
                        return None;
                    }
                    if prefix && pc + 1 == ops.len() && to > ops.len() && stack.is_empty() {
                        p.alternate = Some(t as usize);
                        a.jcc(comparison.take()?, alternate);
                        continue;
                    }
                    if let Some(cc) = comparison.take() {
                        a.jcc(cc, *labels.get(to)?);
                    } else {
                        let r = reg(d - 1)?;
                        a.bytes(&[0x40 | ((r >> 3) * 5), 0x84, 0xc0 | ((r & 7) * 9)]);
                        a.jcc(0x84, *labels.get(to)?);
                    }
                } else {
                    if floating.contains(&true)
                        && matches!(ops.get(to), Some(StoreLocal(_)))
                        && matches!(stack.last(), Some(Val::Path(_)))
                    {
                        number(&mut a, &mut p, &mut stack, d.checked_sub(1)?)?;
                    }
                    if to <= pc {
                        a.bytes(&[0xff, 0x0f]);
                        a.jcc(0x88, fail)
                    }
                    a.jmp(*labels.get(to)?);
                    live = false;
                }
                let state = states.get_mut(to)?;
                if state.as_ref().is_some_and(|v| v != &stack) || to <= pc && state.is_none() {
                    return None;
                }
                *state = Some(stack.clone());
            }
            _ => return None,
        }
    }
    if (live && !stack.is_empty())
        || states.last()?.as_ref().is_some_and(|v| !v.is_empty())
        || !live && states.last()?.is_none()
        || p.inputs.len() + 1 + 3 * ARRAYS > LIMIT
        || p.arrays.is_empty()
    {
        return None;
    }
    if promotions.is_none()
        && !build
        && !ops
            .iter()
            .any(|op| matches!(op, Const(k) if s.jit_const_num(*k).is_none()))
    {
        let regions = Promotion::find(s, ops, head, &states, &p);
        if !regions.is_empty() {
            return compile(s, head, jump, Some(&regions));
        }
    }
    a.bind(labels[ops.len()]);
    a.bytes(&[
        0xb8, 1, 0, 0, 0, 0x41, 0x5f, 0x41, 0x5e, 0x41, 0x5d, 0x41, 0x5c, 0x5d, 0x5b, 0xc3,
    ]);
    a.bind(alternate);
    a.bytes(&[
        0xb8, 2, 0, 0, 0, 0x41, 0x5f, 0x41, 0x5e, 0x41, 0x5d, 0x41, 0x5c, 0x5d, 0x5b, 0xc3,
    ]);
    a.bind(fail);
    a.bytes(&[
        0x31, 0xc0, 0x41, 0x5f, 0x41, 0x5e, 0x41, 0x5d, 0x41, 0x5c, 0x5d, 0x5b, 0xc3,
    ]);

    #[cfg(lumen_x64)]
    return Some((p, a.finish(&mut [], &mut [])));
    #[cfg(lumen_arm64)]
    Some((p, a.finish()?))
}
pub(in crate::jit) fn prefix(a: &mut Template, s: &Source<'_>, pcs: &[usize], pins: &mut Pins) {
    let ops = s.jit_ops();
    if ops.len() > 1536 || !ops.iter().any(|op| matches!(op, Op::InlineGuard(..))) {
        return;
    }
    // Try the longest prefix containing nested loops. A miss falls
    // through to the function, including its independent loop kernels.
    let mut candidates = vec![];
    for (end, op) in ops.iter().enumerate() {
        if let Op::Jump(t) = *op {
            let start = t as usize;
            if start>0 && start<end && ops[start..end].iter().enumerate().any(|(i,op)|matches!(op,Op::Jump(k) if (*k as usize)>start && (*k as usize)<start+i)){
                candidates.push(end);
            }
        }
    }
    if candidates.len() >= 2
        && matches!(ops.last(), Some(Op::ReturnUndef))
        && ops
            .iter()
            .filter(|op| matches!(op, Op::InlineGuard(..)))
            .count()
            > 1
        && emit(a, s, pcs, 0, ops.len() - 2, pins)
    {
        return;
    }
    if let Some(&last) = candidates.last() {
        if let Some(end) = (last + 1..ops.len())
            .rev()
            .find(|&pc| matches!(ops[pc],Op::JumpIfFalse(k) if k as usize>pc+1))
        {
            if emit(a, s, pcs, 0, end, pins) {
                return;
            }
        }
    }
    for end in candidates.into_iter().rev().take(3) {
        if end + 1 < ops.len() && emit(a, s, pcs, 0, end, pins) {
            break;
        }
    }
}
#[cfg(lumen_arm64)]
pub(super) fn emit(
    a: &mut Template,
    s: &Source<'_>,
    pcs: &[usize],
    head: usize,
    end: usize,
    pins: &mut Pins,
) -> bool {
    let Some((plan, bytes)) = compile(s, head, end, None) else {
        return false;
    };
    let alt = plan.alternate.map(|pc| pcs[pc]);
    let mut pin = Box::new(Guards::Nested(plan));
    let words = bytes
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect();
    let body = super::enter(
        a,
        &*pin as *const Guards as u64,
        run as *const () as u64,
        pcs[end + 1],
        alt,
        words,
    );
    if head == 0 && alt.is_none() && matches!(s.jit_ops().get(end + 1), Some(Op::ReturnUndef)) {
        if let Guards::Nested(p) = &mut *pin {
            if p.published.is_empty() && p.text.is_none() {
                // Resolve this label after branch relaxation in the enclosing image.
                p.entry = Some(body);
            }
        }
    }
    pins.push(pin);
    true
}
#[cfg(lumen_x64)]
pub(super) fn emit(
    a: &mut Asm,
    s: &Source<'_>,
    pcs: &[usize],
    head: usize,
    jump: usize,
    pins: &mut Pins,
) -> bool {
    let Some((p, bytes)) = compile(s, head, jump, None) else {
        return false;
    };
    let alt = p.alternate;
    let mut pin = Box::new(Guards::Nested(p));

    a.bytes(&[0x4c, 0x89, 0xe7, 0x48, 0xbe]);
    a.bytes(&(&*pin as *const Guards as usize).to_le_bytes());
    // lea rdx,[rip+17] past movabs, call and a fixed-width jump over the kernel.
    a.bytes(&[0x48, 0x8d, 0x15]);
    a.bytes(&17i32.to_le_bytes());
    a.bytes(&[0x48, 0xb8]);
    a.bytes(&(run as *const () as usize).to_le_bytes());
    a.bytes(&[0xff, 0xd0, 0xe9]);
    a.bytes(&(bytes.len() as i32).to_le_bytes());
    if head == 0 && alt.is_none() && matches!(s.jit_ops().get(jump + 1), Some(Op::ReturnUndef)) {
        if let Guards::Nested(p) = &mut *pin {
            if p.published.is_empty() && p.text.is_none() {
                p.entry = Some(a.code.len());
            }
        }
    }
    a.bytes(&bytes);
    if let Some(to) = alt {
        a.bytes(&[0x3c, 2]);
        a.jcc(0x84, pcs[to]);
    }
    a.bytes(&[0x84, 0xc0]);
    a.jcc(0x85, pcs[jump + 1]);
    pins.push(pin);
    true
}

#[cfg(test)]
thread_local! {static HITS:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};}

#[test]
fn nested_arrays() {
    use crate::{bytecode::Tier, Engine};
    let mut e = Engine::new();
    e.set_tier(Tier::Jit);
    e.set_tier_threshold(0);
    e.eval(
        r#"
 function mix(a,b,n,m){
     var i=0,j,x;
     while(i<n){
         j=0;
         while(j<m){
             x=(a[j]&255)+i;
             b[j]=x;
             ++j;
         }
         ++i;
     }
     return x;
 }
 var a=[1,2,3,4], b=[0,0,0,0];
 "#,
        false,
    )
    .unwrap();
    HITS.set(0);
    e.eval(
        r#"
 if(mix(a,b,4,4)!==7||b.join()!=="4,5,6,7")throw 1;
 if(mix(a,a,4,4)!==10||a.join()!=="7,8,9,10")throw 2;
 if(mix(a,b,0,4)!==undefined)throw 3;
 "#,
        false,
    )
    .unwrap();
    assert!(HITS.get() >= 2);
    HITS.set(0);
    e.eval(
        r#"
 // Late failure must leave the original input untouched on restart.
 if(mix(a,a,2,5)!==1||a.join()!=="8,9,10,11,1")throw 4;
 let reads=0;
 Object.defineProperty(a,1,{get:function(){++reads;return 9}});
 if(mix(a,b,2,4)!==12||reads!==2)throw 5;
 "#,
        false,
    )
    .unwrap();
    assert_eq!(HITS.get(), 0);
}

#[test]
fn countdown_streams_preserve_offsets_and_restart() {
    use crate::{bytecode::Tier, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    engine
        .eval(
            r#"
    function addPairs(a,b,n,m){
        var i=0,j=1,k=0,x,y;
        while (k<m) {
            var left=n;
            while (--left>=0) {
                x=a[i]&255;
                y=a[i++]>>8;
                b[j++]=x+y;
            }
            ++k;
        }
        return [i,j,k,left,x,y,b.join()].join('/');
    }
    var a=[257,514,771,1028], b=[0,0,0,0,0];
    "#,
            false,
        )
        .unwrap();
    HITS.set(0);
    engine
        .eval(
            r#"
      if(addPairs(a,b,2,2)!=="4/5/2/-1/4/4/0,2,4,6,8") throw 1;
      if(addPairs(b,b,2,2)!=="4/5/2/-1/0/0/0,0,0,0,0") throw 2;
    "#,
            false,
        )
        .unwrap();
    assert!(HITS.get() >= 2);
    HITS.set(0);
    engine
        .eval(
            r#"
      if(addPairs(a,a,2,2)!=="4/5/2/-1/2/0/257,2,2,2,2") throw 3;
    "#,
            false,
        )
        .unwrap();
    assert_eq!(HITS.get(), 0);
}

#[test]
fn character_table_and_deopt() {
    use crate::{bytecode::Tier, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    engine
        .eval(
            r#"
    function fold(s,b,map,n) {
        var v=0,i=0;
        while(i<n){
            var x=map[s.charCodeAt(i)];
            v=((v<<3)^x)&65535;
            b[this.used++]=v;
            ++i;
        }
        return [this.used,v,b.join()].join(';');
    }
    var map=[], r={used:0,fold:fold};
    for(var j=32;j<127;++j)map[j]=j+1;
 "#,
            false,
        )
        .unwrap();
    HITS.set(0);
    engine
        .eval(
            r#"
    if(r.fold('abc',[],map,3)!=='3;7164;98,883,7164')throw 1;
 "#,
            false,
        )
        .unwrap();
    assert!(HITS.get() > 0);
    HITS.set(0);
    engine
        .eval(
            r#"
    r.used=0;
    if(r.fold('a\u0001',[],map,2)!=='2;784;98,784')throw 2;
    r.used=0;
    if(r.fold('aé',[],map,2)!=='2;784;98,784')throw 3;
    var calls=0, old=String.prototype.charCodeAt;
    String.prototype.charCodeAt=function(i){++calls;return old.call(this,i)+1};
    r.used=0;
    if(r.fold('abc',[],map,3)!=='3;7045;99,892,7045'||calls!==3)throw 4;
 "#,
            false,
        )
        .unwrap();
    assert_eq!(HITS.get(), 0);
}

#[test]
fn text_accumulator_preserves_prefix_and_method_identity() {
    use crate::{bytecode::Tier, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    engine
        .eval(
            r#"
        function label(chars, indices,n) {
            var result='prefix:',i=0;
            if (n<0) return '';
            while(i<n){
                result+=chars.charAt(indices[i]);
                ++i;
            }
            return result;
        }
    "#,
            false,
        )
        .unwrap();
    HITS.set(0);
    engine
        .eval("if(label('abcd',[3,0,2],3)!=='prefix:dac')throw 1", false)
        .unwrap();
    assert!(HITS.get() > 0);
    HITS.set(0);
    engine
        .eval(
            r#"
        if(label('aé',[0,1],2)!=='prefix:aé')throw 2;
        if(label('ab',[0,9,1],3)!=='prefix:ab')throw 3;
        var calls=0;
        String.prototype.charAt=function(){calls++;return 'Q'};
        if(label('ab',[0,1],2)!=='prefix:QQ'||calls!==2)throw 4;
    "#,
            false,
        )
        .unwrap();
    assert_eq!(HITS.get(), 0);
}

#[test]
fn split_components_and_scratch_live_out() {
    use crate::{bytecode::Tier, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    engine
        .eval(
            r#"
        function adjust(a,b,n,m){
            var i=0,j=0,k=0,t=0,x,y,v;
            while(k<m){
                t=n;
                while(--t>=0){
                    v=a[i++];
                    x=(v>>5)<<5;
                    y=v&31;
                    b[j++]=(x+y)*3+(x+y)*5;
                }
                k++;
            }
            return [x,y,v,t,i,j,b.join()].join('/');
        }
    "#,
            false,
        )
        .unwrap();
    HITS.set(0);
    engine
        .eval(
            r#"
        var a=[12,45,67,101,5,95];
        if(adjust(a,a,3,2)!=='64/31/95/-1/6/6/96,360,536,808,40,760')throw 1;
    "#,
            false,
        )
        .unwrap();
    assert!(HITS.get() > 0);
    engine
        .eval(
            r#"
        var b=[1,2,3,2147483647,5,6];
        if(adjust(b,b,3,2)!=='0/6/6/-1/6/6/8,16,24,17179869176,40,48')throw 2;
    "#,
            false,
        )
        .unwrap();
}

#[test]
fn reverse_character_writes_preserve_holes_and_prototype_setters() {
    use crate::{bytecode::Tier, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    engine
        .eval(
            r#"
        function write(a,s,n) {
            var i=s.length-1;
            while(i>=0 && n>0) a[--n]=s.charCodeAt(i--);
        }
        var a=[];
    "#,
            false,
        )
        .unwrap();
    HITS.set(0);
    engine
        .eval(
            r#"
        write(a,"ABC",6);
        if(a.length!==6 || 0 in a || 2 in a || a.join()!==",,,65,66,67") throw 1;
        a[0]=1; a[2]=3; a[1]=2;
        if(a.join()!=="1,2,3,65,66,67") throw 2;
    "#,
            false,
        )
        .unwrap();
    assert!(HITS.get() > 0);
    engine
        .eval(
            r#"
        var seen=0,b=[];
        Object.defineProperty(Array.prototype,"4",{set:function(v){seen=v}, configurable:true});
        write(b,"ABC",6);
        delete Array.prototype[4];
        if(seen!==66 || 4 in b || b[3]!==65 || b[5]!==67) throw 3;
    "#,
            false,
        )
        .unwrap();
}

#[test]
fn integer_feedback_matches_sequential_arithmetic() {
    use crate::{bytecode::Tier, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(1);
    engine
        .eval(
            r#"
        function blend(src,dst,n,gain,j,carry){
            var i=0,v;
            while(--n>=0) {
                v=(src[i]&255)*gain + (((src[i++]>>8)*gain)<<8) + dst[j]+carry;
                carry=v>>16;
                dst[j++]=v&65535;
            }
            return carry;
        }
        function rows(src,dst,n,gain,j) {
            var k=0,c=0;
            while(k<2){c=blend(src,dst,n,gain,j,c); ++k}
            return c;
        }
        function check(n,j,alias){
            var a=[],b=[],x=[],y=[],c=0;
            for(var k=0;k<90;++k){
                a[k]=x[k]=(k*987+27)&65535;
                b[k]=y[k]=k*21;
            }
            if(alias){b=a;y=x}
            for(var r=0;r<2;++r) for(var t=0;t<n;++t){
                var v=x[t]*87+y[t+j]+c;
                y[t+j]=v&65535;
                c=v>>16;
            }
            if(rows(a,b,n,87,j)!==c || b.join()!==y.join()) throw n;
        }
        for(var n=0;n<80;++n){check(n,n%9,false);check(n,n%9,true)}
    "#,
            false,
        )
        .unwrap();
}

#[test]
fn pipeline_initializes_fields_and_extends_output() {
    use crate::{bytecode::Tier, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(1);
    engine
        .eval(
            r#"
        function BufferRef(a) { this.buf=a }
        function Encoder() {}
        Encoder.prototype.start=function(x,r,n) {
            var b=r.buf, i=n;
            r.count=n;
            while(--i>=0) b[i]=0;
            var src=x.buf;
            for(i=0;i<n;i++){
                var k=0;
                while(k<=i){ b[k]=b[k]+src[i]; ++k }
            }
            r.sum=b[0];
        };
        Encoder.prototype.finish=function(x,r,n) {
            var a=x.buf, b=r.buf;
            for(var i=0;i<n;i++){
                var k=0;
                while(k<=i){ b[i]=b[i]+a[k]; ++k }
            }
            b[n]=r.sum;
        };
        Encoder.prototype.encode=function(x,r,n) {
            this.start(x,r,n);
            this.finish(x,r,n);
        };
        var enc=new Encoder(), input=new BufferRef([2,3,5,7]), out=new BufferRef([]);
        for(var t=0;t<300;++t) enc.encode(input,out,3);
        enc.encode(input,out,4);
        if(out.buf.join()!=="19,20,22,24,17") throw 1;
        out=new BufferRef([]);
        enc.encode(input,out,3);
        if(out.buf.join()!=="12,13,15,10" || Object.keys(out).join()!=="buf,count,sum") throw 2;
        var seen=0;
        Object.defineProperty(BufferRef.prototype,"count",{set:function(v){seen+=v}});
        enc.encode(input,new BufferRef([]),4);
        if(seen!==4) throw 3;
    "#,
            false,
        )
        .unwrap();
}

#[test]
fn forwarded_inputs_and_signed_squares_restart_atomically() {
    use crate::{bytecode::Tier, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(1);
    engine
        .eval(
            r#"
        function Stats() {}
        Stats.prototype.energy = function(a, b, start, n) {
            var sum=0, prev=0, bias=start >> 1;
            for (var j=0; j<n; ++j) {
                var k=start+j, v=a[k], delta=v-prev;
                var square=delta*delta; b[k]=square+bias;
                var component=b[k]-bias;
                sum+=component;
                prev=v;
            }
            return sum;
        };
        Stats.prototype.rows = function(a,b,t,n) {
            for (var i=0; i<n; ++i) t[i]=this.energy(a,b,i*n,n);
        };
        Stats.prototype.offset = function(b,t,n) {
            for (var i=0; i<n; ++i)
                for (var j=0; j<n; ++j) b[i*n+j]+=t[i];
        };
        Stats.prototype.run = function(a,b,t,n) {
            this.rows(a,b,t,n);
            this.offset(b,t,n);
        };
        var s=new Stats(), a=new Array(4).fill(3), b=new Array(4).fill(0),
            t=new Array(2).fill(0);
        a[1]=1; a[3]=-2;
        s.run(a,b,t,2);
    "#,
            false,
        )
        .unwrap();
    // Keep the first call for method feedback, then compile the expanded
    // pipeline synchronously so the hit check cannot race the JIT worker.
    engine.set_tier_threshold(0);
    engine
        .eval(
            r#"
        function warm(){for(var i=0;i<299;++i) s.run(a,b,t,2)} warm();
    "#,
            false,
        )
        .unwrap();
    HITS.set(0);
    engine
        .eval(
            r#"
        s.run(a,b,t,2);
        if(b.join()!=="22,17,44,60" || t.join()!=="13,34") throw 1;
    "#,
            false,
        )
        .unwrap();
    assert!(HITS.get() > 0);
    engine
        .eval(
            r#"
        // Overflow in the final square must not replay earlier aliased stores.
        a[3]=70000;
        s.run(a,a,t,2);
        if(a[0]!==22 || a[1]!==17 || t[1]!==9+69997*69997) throw 2;
        var effects=0, marker={};
        a[1]={valueOf:function(){ ++effects; return 1.5 }};
        Object.defineProperty(a,3,{get:function(){++effects;throw marker}});
        try { s.run(a,b,t,2); throw 3 } catch(e) { if(e!==marker) throw e }
        if(effects!==2 || b[0]!==484 || b[1]!==420.25) throw 4;
        s.energy=function(a,b,i,n){b[i]=n;return 7};
        s.run(a,b,t,2);
        if(t.join()!=="7,7" || b[0]!==9 || b[2]!==9 || effects!==2) throw 5;
    "#,
            false,
        )
        .unwrap();
}

#[test]
fn already_compiled_stages_still_fuse_and_recheck_methods() {
    use crate::{bytecode::Tier, Engine};
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    engine.set_tier_threshold(0);
    engine
        .eval(
            r#"
        function Block() { this.mask = 255; this.shift = 2; }
        Block.prototype.unpack = function(a,b,n) {
            for (var j=0; j<n; ++j) for (var i=0; i<n; ++i)
                b[j*n+i] = ((a[j*n+i] >> this.shift) & this.mask) + (a[j*n+i] & 3);
        };
        Block.prototype.mix = function(a,b,n) {
            for (var j=0; j<n; ++j) for (var i=0; i<n; ++i)
                a[j*n+i] = ((b[j*n+i] << this.shift) ^ a[j*n+i]) & this.mask;
        };
        Block.prototype.run = function(a,b,n) {
            this.unpack(a,b,n);
            this.mix(a,b,n);
        };
        var block=new Block(), a=new Array(9).fill(0), b=new Array(9).fill(0);
        for (var i=0; i<100; ++i) {
            block.unpack(a,b,3);
            block.mix(a,b,3);
        }
        function repeat(){ for (var i=0; i<400; ++i) block.run(a,b,3); }
        repeat();
    "#,
            false,
        )
        .unwrap();
    #[cfg(lumen_arm64)]
    {
        DIRECT_HITS.set(0);
        engine.eval("repeat()", false).unwrap();
        assert!(DIRECT_HITS.get() > 0, "kernel hits {}", HITS.get());
    }
    HITS.set(0);
    engine
        .eval(
            "a[1]=7; block.run(a,b,3); if(a[1]!==23 || b[1]!==4) throw 1",
            false,
        )
        .unwrap();
    // One combined region, instead of two independent loop entries.
    assert_eq!(HITS.get(), 1);
    engine
        .eval(
            r#"
        var calls=0, token={}, fresh=[];
        block.run(a,fresh,3);
        if (fresh.length!==9 || fresh[1]!==8 || a[1]!==55) throw 5;
        var proto=Object.create(Array.prototype);
        Object.defineProperty(proto,1,{set:function(v){++calls; throw token;}});
        var guarded=Object.setPrototypeOf([],proto);
        try { block.run(a,guarded,3); throw 6 } catch(e) { if(e!==token) throw e; }
        if (calls!==1 || guarded.length!==1 || a[1]!==55) throw 7;
        a[1]=23; calls=0;
        Object.defineProperty(block,"mix",{get:function(){
            ++calls;
            if (b[1]!==8) throw 2;
            throw token;
        }});
        try { block.run(a,b,3); throw 3 } catch(e) { if(e!==token) throw e; }
        if (calls!==1 || a[1]!==23) throw 4;
    "#,
            false,
        )
        .unwrap();
}

#[cfg(all(test, lumen_arm64))]
thread_local! {static DIRECT_HITS:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};}
