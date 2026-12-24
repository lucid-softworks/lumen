// Shared affine analysis and checked numeric stream preparation.
enum Bound {
    Countdown,
    Constant(f64),
    Local(u16),
    Name(u32),
    Product(u32, u32),
    Length(u16),
    Field(Option<u16>, u32),
}

#[derive(Clone, Copy, PartialEq)]
struct Index {
    slot: u16,
    delta: i32,
    offset: Option<(u16, bool)>,
    scale: Option<u16>,
}

#[derive(Clone, Copy, PartialEq)]
enum Base {
    Local(u16),
    Name(u32),
    Field(Option<u16>, u32),
}

struct Stream {
    array: Base,
    index: Index,
    write: bool,
    read: bool,
}

pub(in crate::jit) struct Affine {
    bound: Bound,
    reverse: bool,
    inclusive: bool,
    counter: u16,
    increments: Vec<u16>,
    scalars: Vec<u16>,
    scratch: Vec<u16>,
    streams: Vec<Stream>,
    memo: Option<Box<memo::Memo>>,
    #[cfg(lumen_x64)]
    contiguous: Option<Box<contiguous::Kernel>>,
}

impl Affine {
    // Scaled reads use the view metadata for a physical step and
    // immutable backing identity. Keep every stream in that loop dense.
    fn scaled(&self) -> bool {
        self.streams.iter().any(|s| s.index.scale.is_some())
    }

    // Each increment advances its slot once per complete body. The
    // countdown counter is handled separately and always steps by one.
    fn stride(&self, slot: u16) -> usize {
        self.increments
            .iter()
            .filter(|&&s| s == slot)
            .count()
            .max(1)
    }

    // Packed input validation scans the range once. After a miss,
    // retrying every suffix could make a single late hole quadratic.
    // Named bounds can still warm their binding on the first iteration.
    #[cfg(lumen_x64)]
    pub(super) fn probe_once(&self) -> bool {
        !matches!(self.bound, Bound::Name(_))
    }

    // The same induction variable plus offset denotes the same range.
    // Share the address and request the strongest permission needed by
    // any use. This alone never reorders a load relative to a store.
    fn stream(&mut self, array: Base, index: Index, write: bool) -> usize {
        if let Some(i) = self
            .streams
            .iter()
            .position(|s| s.array == array && s.index == index)
        {
            self.streams[i].write |= write;
            self.streams[i].read |= !write;
            return i;
        }
        self.streams.push(Stream {
            array,
            index,
            write,
            read: !write,
        });
        self.streams.len() - 1
    }
}

enum Inst {
    Load(u8, u16),
    Constant(u8, u64),
    Binary(u8, u8),
    Bitwise(u8, Op, Option<i32>),
    Read(u8, usize),
    Write(u8, usize),
    Save(u8, u16),
}

#[derive(Clone, Copy)]
enum Operand {
    Array(Base),
    Index(Index),
    Num(u8),
}

struct Plan {
    guards: Affine,
    code: Vec<Inst>,
    peak: u8,
}

impl Plan {
    fn build(source: &Source<'_>, head: usize, jump: usize) -> Option<Self> {
        Self::build_with_stride(source, head, jump, false)
    }

    // Outer loop transforms currently require unit-stride streams.
    fn build_with_stride(
        source: &Source<'_>,
        head: usize,
        jump: usize,
        strided: bool,
    ) -> Option<Self> {
        let ops = source.jit_ops();
        let (init, bound, product, cmp, exit, body) = match ops.get(head..jump)? {
            [init, bound @ Op::LoadName(_, a), Op::LoadName(_, b), Op::Mul, cmp, Op::JumpIfFalse(exit), body @ ..]
                if strided =>
            {
                (init, bound, Some((*a, *b)), cmp, exit, body)
            }
            [init, bound, cmp, Op::JumpIfFalse(exit), body @ ..] => {
                (init, bound, None, cmp, exit, body)
            }
            _ => return None,
        };
        if *exit as usize != jump + 1 || body.len() > 96 {
            return None;
        }
        // Recover invariant slot receivers from stack operations, e.g.
        // lexical locals which still need TDZ checks in generic code.
        // The entry guard checks the actual slot for an object. A store
        // to that slot anywhere in the body disqualifies the rewrite.
        let normalized;
        let body = if body
            .iter()
            .any(|o| matches!(o, Op::SetElemDrop | Op::SetElem | Op::GetElem))
        {
            #[cfg(lumen_arm64)]
            let chunk = source.0;
            #[cfg(lumen_x64)]
            let Source::Live(chunk) = source
            else {
                return None;
            };
            let mut stack: Vec<usize> = Vec::new();
            let mut edits: Vec<_> = body.iter().copied().map(Some).collect();
            for (pc, op) in body.iter().enumerate() {
                let (pop, push) = chunk.jit_stack_effect(jump - body.len() + pc)?;
                let base = stack.len().checked_sub(pop)?;
                if matches!(op, Op::GetElem | Op::SetElem | Op::SetElemDrop) {
                    let root = *stack.get(base)?;
                    // A field receiver stays on the operand stack. The
                    // affine parser and entry guards validate its owner.
                    if (matches!(op, Op::GetElem)
                        && matches!(body[root], Op::GetPropThis(..) | Op::GetPropLocal(..)))
                        || (strided && matches!(body[root], Op::LoadName(..)))
                    {
                        stack.truncate(base);
                        stack.extend(std::iter::repeat_n(pc, push));
                        continue;
                    }
                    let Op::LoadLocal(slot) = body[root] else {
                        return None;
                    };
                    if body.iter().any(
                        |o| matches!(o, Op::StoreLocal(s) | Op::UpdateLocal(s,_) if *s == slot),
                    ) {
                        return None;
                    }
                    edits[root] = None;
                    edits[pc] = Some(match op {
                        Op::GetElem => Op::GetElemLocal(slot),
                        Op::SetElem => Op::SetElemLocal(slot),
                        _ => Op::SetElemLocalDrop(slot),
                    });
                }
                stack.truncate(base);
                stack.extend(std::iter::repeat_n(pc, push));
            }
            normalized = edits.into_iter().flatten().collect::<Vec<_>>();
            normalized.as_slice()
        } else {
            body
        };
        if !body.iter().any(|op| {
            matches!(
                op,
                Op::GetElem
                    | Op::GetElemLocal(_)
                    | Op::SetElemLocalDrop(_)
                    | Op::SetElemLocal(_)
                    | Op::SetElemDrop
                    | Op::SetElem
            )
        }) {
            return None;
        }
        let (counter, bound) = match (init, bound, cmp) {
            (Op::UpdateLocal(s, UpdKind::PreDec), Op::Const(k), Op::Ge)
                if f64::from_bits(source.jit_const_num(*k)?) == 0.0 =>
            {
                (s, Bound::Countdown)
            }
            (Op::LoadLocal(s), _, Op::Lt | Op::Le) => (
                s,
                match *bound {
                    Op::LoadLocal(s) => Bound::Local(s),
                    Op::Const(k) => Bound::Constant(f64::from_bits(source.jit_const_num(k)?)),
                    Op::LoadName(_, c) => match product {
                        Some((a, b)) => Bound::Product(a, b),
                        None => Bound::Name(c),
                    },
                    Op::GetPropLocal(s, ..) if source.site(head + 1).length => Bound::Length(s),
                    Op::GetPropLocal(s, key, _) => Bound::Field(Some(s), key),
                    Op::GetPropThis(key, _) => Bound::Field(None, key),
                    _ => return None,
                },
            ),
            _ => return None,
        };
        let mut increments = Vec::new();
        for op in body {
            if let Op::UpdateLocal(s, UpdKind::IncDiscard | UpdKind::PreInc | UpdKind::PostInc) = op
            {
                if increments.contains(s) && (!strided || matches!(bound, Bound::Countdown)) {
                    return None;
                }
                increments.push(*s);
            }
        }
        if increments.contains(counter) == matches!(bound, Bound::Countdown) {
            return None;
        }
        let mut guards = Affine {
            bound,
            reverse: false,
            inclusive: matches!(cmp, Op::Le),
            counter: *counter,
            increments,
            scalars: vec![],
            scratch: vec![],
            streams: vec![],
            memo: None,
            #[cfg(lumen_x64)]
            contiguous: None,
        };
        let mut advanced = Vec::new();
        let mut code = Vec::new();
        let mut stack = Vec::new();
        let mut depth = 0;
        let mut peak = 0;
        let mut assigned = Vec::new();
        // Preserve the dedicated fresh-array fill kernel for local bounds.
        // Nested loads and chained assignments need symbolic indices even
        // above another index, e.g. dst[i] = src[i + 1] or a[i] = b[i] = v.
        let counter_value = strided
            && !matches!(guards.bound, Bound::Local(_))
            && guards.increments == [*counter]
            && !body.iter().any(|op| {
                matches!(
                    op,
                    Op::GetElem | Op::GetElemLocal(_) | Op::SetElem | Op::SetElemLocal(_)
                )
            });
        for op in body {
            match *op {
                Op::LoadLocal(s) if s == *counter && matches!(guards.bound, Bound::Countdown) => {
                    if !guards.increments.is_empty() {
                        return None;
                    }
                    guards.reverse = true;
                    stack.push(Operand::Index(Index {
                        slot: s,
                        delta: 0,
                        offset: None,
                        scale: None,
                    }));
                }
                // A second use of the counter above an index can supply the
                // numeric RHS of a store. Keep its exact value (including -0)
                // in a scalar register and advance it once per iteration.
                Op::LoadLocal(s)
                    if guards.increments.contains(&s)
                        && !(counter_value
                            && matches!(stack.last(), Some(Operand::Index(_)))
                            && !advanced.contains(&s)) =>
                {
                    stack.push(Operand::Index(Index {
                        slot: s,
                        offset: None,
                        scale: None,
                        delta: advanced.iter().filter(|&&v| v == s).count() as i32,
                    }));
                }
                Op::UpdateLocal(
                    s,
                    kind @ (UpdKind::IncDiscard | UpdKind::PreInc | UpdKind::PostInc),
                ) => {
                    advanced.push(s);
                    if !matches!(kind, UpdKind::IncDiscard) {
                        stack.push(Operand::Index(Index {
                            slot: s,
                            offset: None,
                            scale: None,
                            delta: advanced.iter().filter(|&&v| v == s).count() as i32
                                - i32::from(matches!(kind, UpdKind::PostInc)),
                        }));
                    }
                }
                Op::ToPropKeyLocal(_) if matches!(stack.last(), Some(Operand::Index(_))) => {}
                Op::Dup if matches!(stack.last(), Some(Operand::Index(_))) => {
                    stack.push(*stack.last()?)
                }
                Op::LoadLocal(s) => {
                    if !guards.scalars.contains(&s) {
                        guards.scalars.push(s);
                    }
                    code.push(Inst::Load(depth, s));
                    stack.push(Operand::Num(depth));
                    depth += 1;
                }
                Op::Const(k) => {
                    code.push(Inst::Constant(depth, source.jit_const_num(k)?));
                    stack.push(Operand::Num(depth));
                    depth += 1;
                }
                Op::BitAnd | Op::BitOr | Op::BitXor | Op::Shl | Op::Shr | Op::UShr => {
                    let Operand::Num(rhs) = stack.pop()? else {
                        return None;
                    };
                    let Operand::Num(lhs) = *stack.last()? else {
                        return None;
                    };
                    let immediate = match code.last() {
                        Some(&Inst::Constant(r, bits)) if r == rhs => {
                            code.pop();
                            Some(crate::eval::to_int32(f64::from_bits(bits)))
                        }
                        _ => None,
                    };
                    code.push(Inst::Bitwise(lhs, *op, immediate));
                    depth -= 1;
                }
                Op::Mul
                    if matches!(stack.last(), Some(Operand::Index(_)))
                        || matches!(stack.iter().rev().nth(1), Some(Operand::Index(_))) =>
                {
                    let (index, reg) = match (stack.pop()?, stack.pop()?) {
                        (Operand::Index(i), Operand::Num(r))
                        | (Operand::Num(r), Operand::Index(i)) => (i, r),
                        _ => return None,
                    };
                    let Inst::Load(r, scale) = code.pop()? else {
                        return None;
                    };
                    if r != reg
                        || index.scale.is_some()
                        || index.offset.is_some()
                        || index.delta != 0
                    {
                        return None;
                    }
                    stack.push(Operand::Index(Index {
                        scale: Some(scale),
                        ..index
                    }));
                    depth -= 1;
                }
                Op::Add | Op::Sub | Op::Mul | Op::Div => {
                    let Operand::Num(rhs) = stack.pop()? else {
                        return None;
                    };
                    let opcode = match op {
                        Op::Add => 0x58,
                        Op::Sub => 0x5c,
                        Op::Mul => 0x59,
                        _ => 0x5e,
                    };
                    match stack.last_mut()? {
                        Operand::Num(lhs) => code.push(Inst::Binary(*lhs, opcode)),
                        Operand::Index(index) if matches!(op, Op::Add | Op::Sub) => {
                            if let Some(&Inst::Load(reg, s)) = code.last() {
                                if reg != rhs || index.offset.is_some() {
                                    return None;
                                }
                                index.offset = Some((s, matches!(op, Op::Sub)));
                                code.pop();
                                depth -= 1;
                                continue;
                            }
                            let Inst::Constant(reg, bits) = code.pop()? else {
                                return None;
                            };
                            let n = f64::from_bits(bits);
                            if reg != rhs || (n as i16) as f64 != n {
                                return None;
                            }
                            index.delta += if matches!(op, Op::Add) {
                                n as i32
                            } else {
                                -(n as i32)
                            };
                        }
                        _ => return None,
                    }
                    depth -= 1;
                }
                Op::LoadName(_, cache) if strided => stack.push(Operand::Array(Base::Name(cache))),
                Op::GetPropThis(key, _) => stack.push(Operand::Array(Base::Field(None, key))),
                Op::GetPropLocal(s, key, _) => {
                    stack.push(Operand::Array(Base::Field(Some(s), key)))
                }
                Op::GetElem | Op::GetElemLocal(_) => {
                    let Operand::Index(index) = stack.pop()? else {
                        return None;
                    };
                    let array = if let Op::GetElemLocal(s) = *op {
                        Base::Local(s)
                    } else {
                        let Operand::Array(base) = stack.pop()? else {
                            return None;
                        };
                        base
                    };
                    code.push(Inst::Read(depth, guards.stream(array, index, false)));
                    stack.push(Operand::Num(depth));
                    depth += 1;
                }
                Op::SetElemLocal(_) | Op::SetElemLocalDrop(_) | Op::SetElem | Op::SetElemDrop => {
                    let Operand::Num(src) = stack.pop()? else {
                        return None;
                    };
                    let Operand::Index(index) = stack.pop()? else {
                        return None;
                    };
                    let array = match *op {
                        Op::SetElemLocal(s) | Op::SetElemLocalDrop(s) => Base::Local(s),
                        _ => {
                            let Operand::Array(base @ Base::Name(_)) = stack.pop()? else {
                                return None;
                            };
                            base
                        }
                    };
                    code.push(Inst::Write(src, guards.stream(array, index, true)));
                    if matches!(op, Op::SetElemLocal(_) | Op::SetElem) {
                        stack.push(Operand::Num(src));
                    } else {
                        depth -= 1;
                    }
                }
                Op::StoreLocal(s) => {
                    let Operand::Num(src) = stack.pop()? else {
                        return None;
                    };
                    if guards.increments.contains(&s) {
                        return None;
                    }
                    if !guards.scalars.contains(&s) {
                        guards.scalars.push(s);
                        guards.scratch.push(s);
                    }
                    assigned.push(s);
                    code.push(Inst::Save(src, s));
                    depth -= 1;
                }
                _ => return None,
            }
            peak = peak.max(depth);
        }
        if guards.streams.iter().any(|s| {
            s.index.offset.is_some_and(|(k, _)| assigned.contains(&k))
                || s.index
                    .scale
                    .is_some_and(|k| assigned.contains(&k) || s.write)
        }) {
            return None;
        }
        if let Bound::Local(s) | Bound::Field(Some(s), _) = guards.bound {
            if assigned.contains(&s) || guards.increments.contains(&s) {
                return None;
            }
        }
        if guards.scalars.contains(counter)
            && (matches!(guards.bound, Bound::Countdown)
                || guards.scalars.len() + peak as usize > 8
                || code.iter().any(|op| matches!(op, Inst::Bitwise(..)))
                || guards.streams.iter().any(|s| {
                    s.index.offset.is_some_and(|(k, _)| k == *counter)
                        || s.index.scale == Some(*counter)
                }))
        {
            return None;
        }
        // Prefer loop-carried and scratch locals to read-only inputs. A
        // spill of an input only costs a load, a spilled update costs both.
        guards.scalars.sort_by_key(|s| !assigned.contains(s));
        if !stack.is_empty() || peak > 6 || guards.streams.len() > 16 {
            return None;
        }
        {
            guards.memo = memo::Memo::plan(&guards, &code, peak).map(Box::new);
        }
        Some(Self { guards, code, peak })
    }
}

type View = [*mut u8; 3];

fn natural(n: f64) -> Option<usize> {
    let v = n as u32;
    (n == f64::from(v)).then_some(v as usize)
}

// The frame owns all receivers. No user code, allocation of JS objects,
// collection or fallback is possible between successful preparation and exit.
#[cfg(lumen_x64)]
unsafe extern "sysv64" fn prepare(
    ctx: *const JitCtx,
    guards: *const Guards,
    views: *mut View,
) -> usize {
    let ctx = &*ctx;
    let g = match &*guards {
        Guards::Affine(g) => g,
        Guards::Indexed(data) => return data.prepare(ctx, views).unwrap_or(0),
        Guards::Jam(data) => return data.prepare(ctx, views).unwrap_or(0),
        Guards::Nested(_)
        | Guards::Fill(_)
        | Guards::Dense(_)
        | Guards::Pair(_)
        | Guards::Rect(_) => return 0,
    };
    let count = prepare_affine(ctx, g, views);
    if let Some(kernel) = &g.contiguous {
        if count > 0 && kernel.run(ctx, g.counter, *views, count) {
            return usize::MAX;
        }
    }
    count
}

unsafe fn prepare_affine(ctx: &JitCtx, g: &Affine, views: *mut View) -> usize {
    let slots = std::slice::from_raw_parts(ctx.slots, ctx.n_slots);
    let number = |s: u16| match slots[s as usize] {
        Value::Num(n) => Some(n),
        _ => None,
    };
    let field = |slot: Option<u16>, key| {
        let Value::Obj(o) = (if let Some(k) = slot {
            &slots[k as usize]
        } else {
            &*ctx.this_raw
        }) else {
            return None;
        };
        let key = (*ctx.chunk).jit_name(key);
        let b = o.try_borrow().ok()?;
        if !b.ic_plain.get()
            || !matches!(b.exotic, Exotic::None)
            || !(*ctx.interp).ordinary_get_ptr(Rc::as_ptr(o) as usize)
            || crate::value::canonical_index(key).is_some()
        {
            return None;
        }
        let p = b.props.get(key)?;
        if p.accessor() {
            return None;
        }
        Some(p.value())
    };
    let run = || -> Option<usize> {
        let name = |cache| {
            if ctx.env_raw.is_null() {
                return None;
            }
            let env = ManuallyDrop::new(Rc::from_raw(ctx.env_raw.cast()));
            (*ctx.chunk).name_ic_hit(&*ctx.interp, &env, cache)
        };
        let numeric_name = |cache| match name(cache)? {
            Value::Num(n) => Some(n),
            _ => None,
        };
        let limit = match g.bound {
            Bound::Countdown => number(g.counter)?,
            Bound::Constant(n) => n,
            Bound::Local(s) => number(s)?,
            Bound::Name(cache) => numeric_name(cache)?,
            Bound::Product(a, b) => numeric_name(a)? * numeric_name(b)?,
            Bound::Field(slot, key) => {
                let Value::Num(n) = field(slot, key)? else {
                    return None;
                };
                n
            }
            Bound::Length(s) => {
                let Value::Obj(o) = &slots[s as usize] else {
                    return None;
                };
                let obj = o.try_borrow().ok()?;
                if obj.ic_plain.get() && matches!(obj.exotic, Exotic::Array) {
                    let p = obj.props.length_property()?;
                    if p.accessor() {
                        return None;
                    }
                    let Value::Num(n) = p.value() else {
                        return None;
                    };
                    n
                } else {
                    if obj.props.contains("length") {
                        return None;
                    }
                    drop(obj);
                    let interp = &mut *ctx.interp;
                    let info = *interp.typed_arrays.get(&(Rc::as_ptr(o) as usize))?;
                    interp.intrinsic_view_length(o, &info)? as f64
                }
            }
        };
        let count = if matches!(g.bound, Bound::Countdown) {
            natural(limit)?
        } else {
            (natural(limit)? + usize::from(g.inclusive))
                .checked_sub(natural(number(g.counter)?)?)?
                .div_ceil(g.stride(g.counter))
        };
        if count == 0 {
            return None;
        }
        for &s in &g.increments {
            natural(number(s)?)?;
        }
        for &s in &g.scalars {
            if !matches!(slots[s as usize], Value::Num(_))
                && !(matches!(slots[s as usize], Value::Undefined) && g.scratch.contains(&s))
            {
                return None;
            }
        }
        let scaled = g.scaled();
        #[cfg(lumen_x64)]
        let mut output = None;
        for (i, stream) in g.streams.iter().enumerate() {
            let owner;
            let o = match stream.array {
                Base::Local(s) => {
                    let Value::Obj(o) = &slots[s as usize] else {
                        return None;
                    };
                    o
                }
                Base::Name(cache) => {
                    let Value::Obj(o) = name(cache)? else {
                        return None;
                    };
                    owner = o;
                    &owner
                }
                Base::Field(slot, key) => {
                    let Value::Obj(o) = field(slot, key)? else {
                        return None;
                    };
                    owner = o;
                    &owner
                }
            };
            let mut start = if g.reverse {
                0.0
            } else {
                natural(number(stream.index.slot)?)? as f64
            };
            let scale = match stream.index.scale {
                Some(s) => natural(number(s)?)?,
                None => 1,
            };
            start *= scale as f64;
            if let Some((k, sub)) = stream.index.offset {
                let offset = number(k)?;
                if offset != f64::from(offset as i32) {
                    return None;
                }
                start += if sub { -offset } else { offset };
            }
            let start = natural(start + f64::from(stream.index.delta))?;
            // Validate through the very last element even if the last
            // body overshoots the loop bound. Stride and count are
            // bounded by the bytecode limit and a uint32 respectively.
            let stride = g.stride(stream.index.slot);
            let span = (count - 1) * stride + 1;
            let mut obj = o.try_borrow_mut().ok()?;
            if scaled {
                if !obj.ic_plain.get() || !matches!(obj.exotic, Exotic::Array) {
                    return None;
                }
                let end = start
                    .checked_add((span - 1).checked_mul(scale)?)?
                    .checked_add(1)?;
                let view = if stream.write {
                    obj.props.jit_numeric_range(start, end, true)?
                } else {
                    let (mut view, width) =
                        obj.props
                            .affine_read(start, end, stream.index.scale.is_some())?;
                    if stream.index.scale.is_some() {
                        view[1] = scale.checked_mul(width)? as *mut u8;
                    }
                    view
                };
                views.add(i).write(view);
                continue;
            }
            #[cfg(lumen_arm64)]
            return None;
            #[cfg(lumen_x64)]
            {
                if !obj.ic_plain.get() || !matches!(obj.exotic, Exotic::Array) {
                    let (data, kind) =
                        (*ctx.interp).typed_loop_range(o, start, span, stream.write)?;
                    views.add(i).write([
                        data,
                        std::ptr::null_mut(),
                        std::ptr::without_provenance_mut(kind as usize + 1),
                    ]);
                } else if let Some(view) =
                    obj.props
                        .jit_numeric_range(start, start + span, stream.write)
                {
                    views.add(i).write(view);
                } else if !stream.write && g.probe_once() {
                    let data = obj.props.jit_packed_input(start, start + span)?;
                    views.add(i).write([
                        data.cast_mut().cast(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    ]);
                } else {
                    // Delay publication until every other stream and scalar has
                    // been checked. An aliased read must see the original holes.
                    let interp = &*ctx.interp;
                    if output.is_some()
                        || !stream.write
                        || stream.read
                        || stride != 1
                        || start != 0
                        || g.reverse
                        || !obj.extensible
                        || !matches!(&obj.proto,Some(p) if Rc::ptr_eq(p,&interp.array_proto))
                        || !interp.array_prototypes_unshadowed()
                    {
                        return None;
                    }
                    let aliases =
                        |s: u16| matches!(&slots[s as usize],Value::Obj(v) if Rc::ptr_eq(v,o));
                    if matches!(g.bound,Bound::Length(s) if aliases(s))
                        || g.streams.iter().enumerate().any(|(j, s)| {
                            j != i
                                && match s.array {
                                    Base::Local(slot) => aliases(slot),
                                    // A field can alias the output through another owner.
                                    Base::Field(..) | Base::Name(_) => true,
                                }
                        })
                    {
                        return None;
                    }
                    output = Some((i, o.clone()));
                }
            }
        }
        #[cfg(lumen_x64)]
        if let Some((i, o)) = output {
            let data = o
                .try_borrow_mut()
                .ok()?
                .props
                .jit_new_numeric_output(count)?;
            views
                .add(i)
                .write([data.cast(), std::ptr::null_mut(), std::ptr::null_mut()]);
        }
        #[cfg(test)]
        TRIPS.set(TRIPS.get() + count);
        Some(count)
    };
    let Some(count) = run() else { return 0 };
    // These slots are overwritten before their first read. Only touch
    // them after every guard succeeded, including the trip-count check.
    for &s in &g.scratch {
        ctx.slots.add(s as usize).write(Value::Num(0.0));
    }
    if let Some(memo) = &g.memo {
        if memo::probe(ctx, g, memo, views, count) {
            return usize::MAX;
        }
    }
    count
}
