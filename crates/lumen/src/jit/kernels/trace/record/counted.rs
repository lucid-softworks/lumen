//! Single-backedge numeric loops. Record one iteration, including method
//! calls, then feed its outputs back into the private numeric inputs. A
//! failed guard at any iteration discards the entire speculative result.
use super::*;
pub(in crate::jit::kernels::trace::record) mod feed;
mod lookup;

// If both arms are pure numeric expressions they can be evaluated
// speculatively. Calls here additionally require a known numeric intrinsic.
pub(super) fn conditional(ops: &[Op], pc: usize) -> Option<(usize, usize)> {
    use Op::*;
    let JumpIfFalse(other) = *ops.get(pc)? else {
        return None;
    };
    let other = other as usize;
    if other <= pc + 2 {
        return None;
    }
    let Jump(end) = *ops.get(other - 1)? else {
        return None;
    };
    let end = end as usize;
    if other >= end || end - pc > 48 {
        return None;
    }
    ops.get(pc + 1..other - 1)?
        .iter()
        .chain(ops.get(other..end)?)
        .all(|o| {
            matches!(
                o,
                Const(_)
                    | LoadName(..)
                    | LoadLocal(_)
                    | GetPropLocal(..)
                    | GetProp(..)
                    | GetPropThis(..)
                    | GetMethod(..)
                    | CallWithThis(..)
                    | Add
                    | Sub
                    | Mul
                    | Div
                    | Neg
            )
        })
        .then_some((other, end))
}

#[derive(Default)]
pub(crate) struct Cache {
    paths: Vec<Loop>,
    failures: u8,
}

struct Loop {
    head: usize,
    batch: Option<emit::batch::Batch>,
    code: Code,
    // Parallel copies from iteration outputs to the next iteration's inputs.
    copies: Vec<(usize, usize)>,
    fields: Vec<(usize, Rc<str>, usize)>,
    feed: feed::Plan,
    locals: Vec<(usize, usize)>,
    last: Option<(Vec<u64>, Vec<f64>)>,
    last_only: bool,
}

pub(crate) fn candidate(ops: &[Op], head: usize, jump: usize) -> Option<usize> {
    use Op::*;
    let [LoadLocal(index), LoadName(..), Lt, JumpIfFalse(exit), body @ .., UpdateLocal(k, UpdKind::IncDiscard), Jump(t)] =
        ops.get(head..=jump)?
    else {
        return None;
    };
    if index != k
        || *t as usize != head
        || *exit as usize != jump + 1
        || jump + 1 >= ops.len()
        || body.len() > 256
    {
        return None;
    }
    if lookup::parse(body, *index).is_some() {
        return Some(jump + 1);
    }
    if !body.iter().any(|op| {
        matches!(
            op,
            CallWithThis(..) | SetPropDrop(..) | SetPropLocalDrop(..)
        )
    }) || body.iter().any(|op| match op {
        UpdateLocal(..) => true,
        StoreLocal(j) | Tdz(j) => j == index,
        _ => false,
    }) {
        return None;
    }
    Some(jump + 1)
}

// SAFETY: reached only by fallthrough at a bytecode boundary with the
// current x64 frame. Interruptible code never emits this call.
kernel! {
    pub(crate) unsafe fn enter(
        ctx: *mut crate::jit::JitCtx,
        head: u32,
        sp: *mut Value,
    ) -> u32 {
        let ctx = &mut *ctx;
        if ctx.stack_base != sp
            || ctx.handlers.len() != ctx.handler_floor
            || ctx.env_raw.is_null()
            || ctx.slots_packed
            || ctx.n_slots > 64
        {
            return 0;
        }
        let c = &*ctx.chunk;
        let i = &mut *ctx.interp;
        if !allowed(i) || !c.jit_no_activation() || i.constructing {
            return 0;
        }
        let scope = &*ctx.env_raw.cast::<RefCell<Scope>>();
        let slots = std::slice::from_raw_parts_mut(ctx.slots, ctx.n_slots);
        u32::from(run(i, c, scope, slots, head as usize).is_some())
    }
}

fn run(
    i: &mut Interp,
    c: &Chunk,
    scope: &RefCell<Scope>,
    slots: &mut [Value],
    head: usize,
) -> Option<()> {
    let [Op::LoadLocal(j), Op::LoadName(n, _), _, Op::JumpIfFalse(exit), ..] =
        c.jit_ops().get(head..)?
    else {
        return None;
    };
    let index = *j as usize;
    let Value::Num(start) = slots[index] else {
        return None;
    };
    let Value::Num(end) = output::resolve(i, scope, c.jit_name(*n))? else {
        return None;
    };
    if start != start as u32 as f64
        || end != end as u32 as f64
        || !(32.0..=1_000_000.).contains(&(end - start))
    {
        return None;
    }
    if start == 0.0 {
        if let Some(reduction) = lookup::parse(&c.jit_ops()[head + 4..*exit as usize - 2], *j) {
            reduction.run(i, c, scope, slots, end as usize)?;
            slots[index] = Value::Num(end);
            return Some(());
        }
    }
    let mut cache = c.output_traces.try_borrow_mut().ok()?;
    let cache = &mut cache.counted;
    let trips = (end - start) as usize;
    for path in &mut cache.paths {
        if path.head == head && path.execute(i, scope, slots, trips).is_some() {
            slots[index] = Value::Num(end);
            return Some(());
        }
    }
    if cache.paths.len() >= 4
        || cache.failures >= 4
        || std::env::var_os("LUMEN_JIT_NO_TRACE").is_some()
    {
        return None;
    }
    cache.failures += 1;
    let mut path = build(i, c, scope, slots, head, *exit as usize - 2)?;
    path.execute(i, scope, slots, trips)?;
    slots[index] = Value::Num(end);
    cache.paths.push(path);
    cache.failures = 0;
    Some(())
}

fn build(
    i: &Interp,
    c: &Chunk,
    scope: &RefCell<Scope>,
    slots: &[Value],
    head: usize,
    end: usize,
) -> Option<Loop> {
    let log = std::env::var_os("LUMEN_JIT_TRACE_LOG").is_some();
    let mut r = recorder(i, None, slots.len(), log);
    let Op::LoadLocal(index) = c.jit_ops()[head] else {
        return None;
    };
    let mut temps = 0u64;
    let ops = &c.jit_ops()[head + 4..end];
    for op in ops.iter().take_while(|o| matches!(o, Op::Tdz(_))) {
        let Op::Tdz(k) = *op else { return None };
        temps |= 1 << k;
    }
    if ops
        .iter()
        .skip_while(|o| matches!(o, Op::Tdz(_)))
        .any(|o| matches!(o, Op::Tdz(_)))
    {
        return None;
    }
    let args = slots
        .iter()
        .enumerate()
        .map(|(k, x)| {
            if temps & (1 << k) != 0 {
                Some(V::U)
            } else {
                r.input(Source::Arg(k), x.clone())
            }
        })
        .collect::<Option<Vec<_>>>()?;
    let counter = args[index as usize].num()?;
    let mut feed = feed::Plan::default();
    feed.counter = counter;
    r.body = Some(Body {
        scope,
        start: head + 4,
        end,
        writes: vec![],
        locals: vec![],
        function: None,
        feed,
        temps,
    });
    r.eval(c, V::U, &args, 0)?;
    let mut body = r.body.take()?;
    let mut copies = vec![];
    for (k, src) in &body.locals {
        copies.push((args[*k].num()?, *src));
    }
    for (j, key, dst) in &mut body.writes {
        let src = r.fields[*j].get(key)?.num()?;
        copies.push((*dst, src));
        *dst = src;
    }
    if (copies.is_empty() && !body.feed.active()) || copies.len() > 32 {
        return None;
    }
    let mut roots = copies
        .iter()
        .map(|&(_, src)| src)
        .chain(body.feed.roots())
        .collect::<Vec<_>>();
    // Pure stores independent of their previous values need only their last
    // iteration. A speculative branch must still be checked every time.
    let live = emit::live_nodes(&r.nodes, roots.iter().copied());
    copies.retain(|&(dst, _)| live[dst]);
    let last_only = !body.feed.active()
        && copies.is_empty()
        && !r.nodes.iter().any(|n| matches!(n, Node::Guard(..)));
    if body.feed.active() {
        // Temporaries are published only on the final iteration. If no
        // iteration consumes previous outputs and the counter is used only
        // for addressing, equal input records can share computed stores.
        let stores = emit::live_nodes(&r.nodes, body.feed.stores());
        body.feed.independent = copies.is_empty() && !stores[counter] && r.nodes.len() >= 32;
    } else if live[counter] && !last_only {
        let one = r.constant(1.);
        let next = r.math(Math::Add, counter, one).num()?;
        copies.push((counter, next));
        roots.push(next);
    }
    let batch = if body.feed.independent && body.feed.projectable() {
        emit::batch::Batch::generate(&r.nodes, body.feed.stores())
    } else {
        None
    };
    let bytes = emit::generate(&r.nodes, roots.into_iter())?;
    let mem = unsafe { sys::alloc_exec(bytes.as_ptr(), bytes.len()) };
    if mem.is_null() {
        return None;
    }
    if log {
        eprintln!(
            "counted trace {:?} nodes={} batch={}",
            c.jit_slot_names(),
            r.nodes.len(),
            batch.is_some()
        );
    }
    let locals = body.locals;
    Some(Loop {
        head,
        batch,
        code: Code {
            plan: r.plan,
            data: RefCell::new(r.values),
            mem,
            len: bytes.len(),
            result: V::U,
        },
        copies,
        fields: body.writes,
        feed: body.feed,
        locals,
        last: None,
        last_only,
    })
}

impl Loop {
    fn execute(
        &mut self,
        i: &mut Interp,
        scope: &RefCell<Scope>,
        slots: &mut [Value],
        trips: usize,
    ) -> Option<()> {
        let p = &self.code.plan;
        let data = self.code.data.get_mut();
        let objects = p.reload(i, &Value::Undefined, slots, Some(scope), data)?;
        // Numeric inputs must be own properties. Otherwise a write to a
        // different receiver could also change an inherited input. Methods
        // may be inherited because we never replace nonnumeric properties.
        for read in &p.reads {
            if let (Source::Field(j, key), V::Num(_)) = (&read.src, read.expect) {
                objects[*j].try_borrow().ok()?.props.get(key)?;
            }
        }
        for (j, key, _) in &self.fields {
            let b = objects.get(*j)?.try_borrow_mut().ok()?;
            if !matches!(b.exotic, Exotic::None) || !matches!(b.call, Callable::None) {
                return None;
            }
            let prop = b.props.get(key)?;
            if prop.accessor() || !prop.writable() {
                return None;
            }
            if self.feed.conflicts(*j) {
                return None;
            }
        }
        // SAFETY: the mapping operates solely on its private f64 buffer.
        let f: TraceEntry = unsafe { std::mem::transmute(self.code.mem) };
        let copies = &self.copies;
        let step = |data: &mut [f64], iteration: usize| {
            if iteration != 0 && !copies.is_empty() {
                let mut values = [0.; 33];
                for (&(_, src), v) in copies.iter().zip(&mut values) {
                    *v = data[src];
                }
                for (&(dst, _), v) in copies.iter().zip(&values) {
                    data[dst] = *v;
                }
            }
            if unsafe { f(data.as_mut_ptr()) } == 0 {
                return None;
            }
            Some(())
        };
        if self.feed.active() {
            self.feed.run(
                i,
                scope,
                &objects,
                slots,
                data,
                trips,
                self.batch.as_mut(),
                step,
            )?;
        } else if self.last_only {
            data[self.feed.counter] += (trips - 1) as f64;
            step(data, 0)?;
        } else {
            // All identities, descriptors, aliases and nonnumeric inputs have
            // already been rechecked. Include signed zeros in the numeric key.
            let inputs = std::iter::once(trips as u64)
                .chain(
                    p.reads
                        .iter()
                        .filter_map(|r| r.expect.num().map(|k| data[k].to_bits())),
                )
                .collect::<Vec<_>>();
            let outputs = || {
                self.fields
                    .iter()
                    .map(|v| v.2)
                    .chain(self.locals.iter().chain(&self.feed.temps).map(|v| v.1))
            };
            if let Some((_, saved)) = self.last.as_ref().filter(|(key, _)| key == &inputs) {
                for (k, &x) in outputs().zip(saved) {
                    data[k] = x;
                }
            } else {
                for j in 0..trips {
                    step(data, j)?;
                }
                self.last = Some((inputs, outputs().map(|k| data[k]).collect()));
            }
        }
        for (j, key, k) in &self.fields {
            objects[*j]
                .borrow_mut()
                .props
                .get_mut(key)
                .unwrap()
                .set_value(Value::Num(data[*k]));
        }
        for &(j, k) in &self.feed.temps {
            slots[j] = Value::Num(data[k]);
        }
        for &(j, k) in &self.locals {
            slots[j] = Value::Num(data[k]);
        }
        Some(())
    }
}

#[cfg(test)]
impl Cache {
    pub(in crate::jit::kernels::trace) fn has_paths(&self) -> bool {
        !self.paths.is_empty()
    }
}
