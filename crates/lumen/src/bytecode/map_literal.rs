//! Straight-line numeric object factories for Array.prototype.map. The plan
//! uses portable bytecode, including when no native compiler is available.
//! Capture numbers once per map and keep arithmetic separate from JS values.
use super::{Chunk, Op, Tier};
use crate::{
    interpreter::{Completion, Env, Interp, MAX_EVAL_DEPTH},
    value::{gc_context, Callable, Gc, Props, Value},
};
use std::rc::Rc;

#[derive(Clone, Copy)]
enum Field {
    Number(usize),
    Child(usize),
}

struct Record {
    template: Props,
    fields: std::ops::Range<usize>,
}

pub(super) struct Plan {
    captures: Vec<(usize, u32)>,
    // Slot zero is the input. Other slots are constants or arithmetic outputs.
    numbers: Vec<f64>,
    arithmetic: Vec<(Op, usize, usize, usize)>,
    records: Vec<Record>,
    fields: Vec<Field>,
}

pub(super) fn lexical_number(env: &Env, name: &str) -> Option<f64> {
    let mut env = env.clone();
    loop {
        let parent = {
            let scope = env.try_borrow().ok()?;
            if scope.under_with {
                return None;
            }
            if let Some(binding) = scope.vars.get(name) {
                if !binding.initialized || binding.import_ref.is_some() {
                    return None;
                }
                return binding.value.as_num_opt();
            }
            scope.parent.clone()?
        };
        env = parent;
    }
}

fn prepare(chunk: &Chunk) -> Option<Plan> {
    let mut captures = Vec::new();
    let [ops @ .., Op::Return, Op::ReturnUndef] = chunk.ops.as_slice() else {
        return None;
    };
    if ops.len() > 64 || !matches!(ops.last(), Some(Op::MakeObject(..))) || chunk.needs_env() {
        return None;
    }
    let mut stack = Vec::with_capacity(ops.len());
    let mut numbers = vec![0.0];
    let mut arithmetic = Vec::new();
    let mut records = Vec::new();
    let mut fields = Vec::new();
    for &op in ops {
        let field = match op {
            Op::LoadLocal(0) => Field::Number(0),
            Op::Const(k) => {
                numbers.push(chunk.consts[k as usize].as_num_opt()?);
                Field::Number(numbers.len() - 1)
            }
            Op::LoadName(n, _) => {
                captures.push((numbers.len(), n));
                numbers.push(0.);
                Field::Number(numbers.len() - 1)
            }
            Op::Add | Op::Sub | Op::Mul => {
                // Reject implicit coercion of a nested object.
                let Field::Number(b) = stack.pop()? else {
                    return None;
                };
                let Field::Number(a) = stack.pop()? else {
                    return None;
                };
                let dest = numbers.len();
                arithmetic.push((op, a, b, dest));
                numbers.push(0.);
                Field::Number(dest)
            }
            Op::MakeObject(_, count, template) => {
                let template = chunk.obj_maps.get(template as usize)?.get()?;
                let start = fields.len();
                fields.extend(stack.drain(stack.len().checked_sub(count as usize)?..));
                records.push(Record {
                    template: template.clone(),
                    fields: start..fields.len(),
                });
                Field::Child(records.len() - 1)
            }
            _ => return None,
        };
        stack.push(field);
    }
    (stack.len() == 1).then_some(Plan {
        captures,
        numbers,
        arithmetic,
        records,
        fields,
    })
}

/// A snapshot of a pure numeric map. Templates contain only undefined
/// placeholders. The realm prototype is the sole GC edge until first use.
#[cfg(lumen_jit)]
#[derive(Clone)]
pub(crate) struct Records {
    pub(crate) proto: Gc,
    len: usize,
    plan: Rc<Plan>,
}

#[cfg(lumen_jit)]
impl Records {
    pub(crate) fn column<'a, 'k>(
        &self,
        data: &'a [f64],
        len: usize,
        path: impl Iterator<Item = &'k str>,
    ) -> Option<&'a [f64]> {
        if self.len != len {
            return None;
        }
        let mut field = Field::Child(self.plan.records.len() - 1);
        for key in path {
            let Field::Child(index) = field else {
                return None;
            };
            let Record { template, fields } = &self.plan.records[index];
            field = *self.plan.fields[fields.clone()].get(template.slot_of(key)?)?;
        }
        let Field::Number(index) = field else {
            return None;
        };
        data.get(index * len..(index + 1) * len)
    }

    pub(crate) fn materialize(&self, data: &[f64]) -> Vec<crate::value::Property> {
        let heap = gc_context();
        let mut objects: Vec<Option<Gc>> = vec![None; self.plan.records.len()];
        (0..self.len)
            .map(|row| {
                for (
                    index,
                    Record {
                        template,
                        fields: range,
                    },
                ) in self.plan.records.iter().enumerate()
                {
                    let props =
                        template.instantiate_plain(self.plan.fields[range.clone()].iter().map(
                            |field| match *field {
                                Field::Number(k) => Value::Num(data[k * self.len + row]),
                                Field::Child(k) => Value::Obj(objects[k].take().unwrap()),
                            },
                        ));
                    objects[index] = Some(heap.plain_object(&self.proto, props));
                }
                crate::value::Property::plain(Value::Obj(
                    objects.last_mut().unwrap().take().unwrap(),
                ))
            })
            .collect()
    }
}

impl Plan {
    // A compiled chunk owns immutable instructions and placeholder shapes.
    // Never retain a callback environment or values from another invocation.
    fn bind<'a>(chunk: &'a Chunk, env: &Env) -> Option<(&'a Rc<Self>, Vec<f64>)> {
        if chunk.map_plan.get().is_none() {
            chunk.map_plan.set(Rc::new(prepare(chunk)?)).ok()?;
        }
        let plan = chunk.map_plan.get()?;
        let mut numbers = plan.numbers.clone();
        for &(slot, name) in &plan.captures {
            numbers[slot] = lexical_number(env, &chunk.names[name as usize])?;
        }
        Some((plan, numbers))
    }

    #[cfg(lumen_jit)]
    /// Evaluate one bytecode operation across the entire input before
    /// advancing. No reassociation or assumption about a future consumer.
    fn columns(self: &Rc<Self>, proto: &Gc, numbers: &[f64], mut data: Vec<f64>) -> Props {
        let len = data.len();
        data.reserve((self.numbers.len() - 1) * len);
        let mut ops = self.arithmetic.iter().copied().peekable();
        for (k, &constant) in numbers.iter().enumerate().skip(1) {
            if !ops.peek().is_some_and(|op| op.3 == k) {
                data.resize(data.len() + len, constant);
                continue;
            }
            let (op, a, b, _) = ops.next().unwrap();
            let base = data.len();
            data.resize(base + len, 0.);
            let (input, output) = data.split_at_mut(base);
            let left = &input[a * len..(a + 1) * len];
            let right = &input[b * len..(b + 1) * len];
            for j in 0..len {
                output[j] = match op {
                    Op::Add => left[j] + right[j],
                    Op::Sub => left[j] - right[j],
                    Op::Mul => left[j] * right[j],
                    _ => unreachable!(),
                };
            }
        }
        let records = Records {
            proto: proto.clone(),
            len,
            plan: self.clone(),
        };
        Props::record_array(len, records, data)
    }
}

/// Caller has checked unary_map_arrow, an ordinary source and a fresh
/// ArrayCreate output. A miss must leave the original callback loop intact.
pub(crate) fn run(
    i: &mut Interp,
    cb: &Value,
    src: &Gc,
    len: usize,
    result: &Value,
) -> Option<Completion> {
    let user = match &cb.as_obj()?.borrow().call {
        Callable::User(user) => user.clone(),
        _ => return None,
    };
    evaluate(i, &user.func, &user.env, src, len, Some(result))
}

/// Elide the temporary function object only after resolving the actual
/// method. A custom species or callback with observable effects still needs
/// regular argument evaluation, call dispatch and the full species protocol.
#[cfg(lumen_jit)]
pub(crate) fn inline_arrow(
    i: &mut Interp,
    method: &Value,
    receiver: &Value,
    callback: &crate::ast::Function,
    env: &Env,
) -> Option<Completion> {
    if !callback.is_arrow
        || !Rc::ptr_eq(method.as_obj()?, i.extra_protos.get("%ArrayMap%")?)
        || !i.unary_arrow_signature(callback)
        || i.depth + 2 >= MAX_EVAL_DEPTH
        || i.execution_control.is_some()
    {
        return None;
    }
    let src = receiver.as_obj()?;
    let len = super::array_destructure::array_length(src)?;
    if !i.ordinary_get_ptr(Rc::as_ptr(src) as usize)
        || !Rc::ptr_eq(src.try_borrow().ok()?.proto.as_ref()?, &i.array_proto)
    {
        return None;
    }
    super::array_fold::default_species(i, src)?;
    evaluate(i, callback, env, src, len, None)
}

fn evaluate(
    i: &mut Interp,
    callback: &crate::ast::Function,
    env: &Env,
    src: &Gc,
    len: usize,
    result: Option<&Value>,
) -> Option<Completion> {
    if i.tier == Tier::Interp
        || !(32..=4096).contains(&len)
        || i.multi_realm()
        || i.depth >= MAX_EVAL_DEPTH
        || i.pending_tail.is_some()
        || super::jit_opstat_enabled()
        || super::jit_callstat_enabled()
    {
        return None;
    }
    let chunk = callback
        .code2
        .get()
        .or_else(|| callback.code.get())?
        .as_ref()?;
    let (plan, mut numbers) = Plan::bind(chunk, env)?;
    // Snapshot only own numeric data, never getters, holes or lazy columns.
    // Drop the array borrow before the first GC poll.
    let mut input = Vec::with_capacity(len * numbers.len());
    {
        let b = src.try_borrow().ok()?;
        if !b.props.eager_storage() {
            return None;
        }
        if let Some(numbers) = b.props.dense_numbers().and_then(|n| n.get(..len)) {
            input.extend_from_slice(numbers);
        } else if !b.props.all_indexed_data(len, |_, p| {
            if let Value::Num(n) = p.value() {
                input.push(n);
                true
            } else {
                false
            }
        }) {
            return None;
        }
    }
    #[cfg(test)]
    HITS.with(|n| n.set(n.get() + 1));
    // Keep the polling path when the batch could cross a collection
    // threshold or when execution is metered.
    #[cfg(lumen_jit)]
    if i.execution_control.is_none()
        && crate::value::live_objects() + (len * plan.records.len()) as i64 <= i.gc_next
        // Inline dispatch also elides the builtin and species getter.
        && i.try_batch_calls(len as u32 + if result.is_none() { 2 } else { 0 })
    {
        if let Err(e) = i.check_interrupt() {
            return Some(Err(e));
        }
        let props = plan.columns(&i.object_proto, &numbers, input);
        let Some(result) = result else {
            return Some(Ok(Value::Obj(crate::value::Object::new_with_parts(
                Some(i.array_proto.clone()),
                props,
                crate::value::Exotic::Array,
            ))));
        };
        result.as_obj().unwrap().borrow_mut().props = props;
        return Some(Ok(result.clone()));
    }
    let result = result?;
    let out = result.as_obj()?;
    // The fresh species result cannot escape during this pure plan. Keep
    // completed rows as external Rc roots across polls, then publish the
    // packed array once, without borrowing its sidecar for each append.
    let mut rows = Vec::with_capacity(len);
    // The stack program consumes each nested object exactly once. Move
    // children into their parents without allocating an operand stack per row.
    let mut objects: Vec<Option<Gc>> = vec![None; plan.records.len()];
    let heap = gc_context();
    for n in input {
        if let Err(e) = i.gc_check_amortized() {
            return Some(Err(e));
        }
        let nums = &mut numbers;
        nums[0] = n;
        for &(op, a, b, dest) in &plan.arithmetic {
            nums[dest] = match op {
                Op::Add => nums[a] + nums[b],
                Op::Sub => nums[a] - nums[b],
                Op::Mul => nums[a] * nums[b],
                _ => unreachable!(),
            };
        }
        for (index, record) in plan.records.iter().enumerate() {
            let fields = &plan.fields[record.fields.clone()];
            let props =
                record
                    .template
                    .instantiate_plain(fields.iter().map(|field| match *field {
                        Field::Number(k) => Value::Num(nums[k]),
                        Field::Child(k) => Value::Obj(objects[k].take().unwrap()),
                    }));
            objects[index] = Some(heap.plain_object(&i.object_proto, props));
        }
        let root = objects.last_mut().unwrap().take().unwrap();
        rows.push(Value::Obj(root));
    }
    out.borrow_mut().props = Props::packed_builtin_array(rows.into_iter());
    Some(Ok(result.clone()))
}
#[cfg(test)]
thread_local! { static HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    #[test]
    fn map_reloads_captures_and_declines_observable_operations() {
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            check(tier);
        }
    }

    fn check(tier: Tier) {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        super::HITS.with(|n| n.set(0));
        let result = engine.eval(r#"
            function check() {
                let bias = 2, reads = 0;
                const rows = Array.from({length:64}, (_,i)=>i);
                const make = x => ({x, nested:{y:x * 2 + bias - 1}});
                const first = rows.map(make);
                bias = 10;
                const second = rows.map(make);
                second[1].nested.y = 0;
                if (first[1].nested.y !== 3 || second[2].nested.y !== 13 ||
                    first[0] === second[0] || first[0].nested === second[0].nested) throw 1;
                Object.defineProperty(rows, 1, {get(){ reads++; bias=20; return 1; }, configurable:true});
                const third = rows.map(make);
                if (reads !== 1 || third[0].nested.y !== 9 || third[1].nested.y !== 21) throw 2;
                delete rows[1];
                if (1 in rows.map(make)) throw 3;
                rows[1] = 1;
                bias = {valueOf(){reads++;return 7;}};
                const fourth = rows.map(make);
                if (reads !== 65 || fourth[2].nested.y !== 10) throw 4;
                return 'ok';
            }
            check()
        "#, false).unwrap();
        match result {
            Completion::Value(s) => assert_eq!(s, "ok"),
            Completion::Throw { name, message } => panic!("{name}: {message}"),
        }
        assert_eq!(
            super::HITS.with(|n| n.get()),
            usize::from(tier != Tier::Interp),
            "{tier:?}"
        );
    }

    #[test]
    fn bytecode_map_moves_siblings_and_preserves_arithmetic_order() {
        let mut engine = Engine::new();
        engine.set_tier(Tier::Bytecode);
        engine.set_tier_threshold(0);
        super::HITS.with(|n| n.set(0));
        let result = engine
            .eval(
                r#"
            const input = Array.from({length:64}, (_, i) => i);
            const make = x => ({left:{a:x+1}, right:{b:{v:1e20+x-1e20}}, z:x*2});
            const a = input.map(make);
            const b = input.map(make);
            a[3].left.a=42;
            b[3].right.parent=b; $262.gc();
            if (b[3].right.parent!==b || b.length!==64 || Object.keys(b).length!==64) throw 5;
            const d=Object.getOwnPropertyDescriptor(b,"length");
            if (!d.writable || d.enumerable || d.configurable) throw 6;
            [b[3].left.a,b[3].right.b.v,b[3].z,a[3].right.b===b[3].right.b].join(',')
        "#,
                false,
            )
            .unwrap();
        assert!(matches!(result, Completion::Value(s) if s == "4,0,6,false"));
        assert_eq!(super::HITS.with(|n| n.get()), 1);
    }
    #[test]
    fn record_batch_survives_collection_between_rows() {
        let mut engine = Engine::new();
        engine.set_tier(Tier::Bytecode);
        engine.set_tier_threshold(0);
        engine
            .eval(
                r#"
            const input = Array.from({length:2048}, (_, i) => i);
            const make = x => ({id:x, nested:{v:x+1}});
            make(0);
        "#,
                false,
            )
            .unwrap();
        let threshold = crate::value::live_objects() + 1024;
        engine.interp.gc_next = threshold;
        super::HITS.with(|n| n.set(0));
        let result = engine
            .eval(
                r#"
            const batch=input.map(make);
            [batch[0].nested.v,batch[512].nested.v,batch[2047].nested.v].join(',')
        "#,
                false,
            )
            .unwrap();
        assert!(matches!(result, Completion::Value(s) if s=="1,513,2048"));
        assert_eq!(super::HITS.with(|n| n.get()), 1);
        assert!(engine.interp.gc_next > threshold);
    }

    #[cfg(lumen_jit)]
    #[test]
    fn deferred_records_survive_gc_and_materialize_once_on_escape() {
        let mut engine = Engine::new();
        engine.set_tier(Tier::Bytecode);
        engine.set_tier_threshold(0);
        let result = engine
            .eval(
                r#"
            let offset = 0.5;
            const source = Array.from({length: 73}, (_, k) => k - 2);
            const point = x => ({x, y: x * x, bounds: {low: x - offset, high: x + offset}});
            point(0);
            globalThis.points = source.map(point);
            source[0] = 123;
            offset = 8;
            points.tag = { owner: points };
            $262.gc();
            let total = 0, parity = 0;
            for (const p of points) total -= p.bounds.low;
            for (const p of points) parity ^= p.x;
            if (total !== -2445.5 || parity !== 70) throw 'wrong projection';
            'ok'
        "#,
                false,
            )
            .unwrap();
        assert!(matches!(result, Completion::Value(s) if s == "ok"));
        let points = engine
            .interp
            .global
            .borrow()
            .props
            .get("points")
            .unwrap()
            .value();
        let array = points.as_obj().unwrap();
        assert!(array.borrow().props.objects_pending());
        let result = engine
            .eval(
                r#"
            const copy = points.slice();
            const first = copy[0];
            if (first !== points[0] || first.bounds.high !== -1.5 ||
                points.tag.owner !== points || first.bounds === points[1].bounds) throw 'identity';
            first.bounds.low = 20;
            let observed = 0;
            for (const p of points) observed -= p.bounds.low;
            if (observed !== -2468) throw 'stale column';
            points[1] = first;
            points.length = 2;
            $262.gc();
            points[0] === points[1] && points[2] === undefined && copy[2].y === 0
        "#,
                false,
            )
            .unwrap();
        assert!(matches!(result, Completion::Value(s) if s == "true"));
        assert!(!array.borrow().props.objects_pending());
    }

    #[cfg(lumen_jit)]
    #[test]
    fn deferred_records_respect_iterator_and_descriptor_changes() {
        let mut engine = Engine::new();
        engine.set_tier(Tier::Jit);
        engine.set_tier_threshold(0);
        let result = engine
            .eval(
                r#"
            const inputs = Array.from({length: 45}, (_,k) => k);
            const make = v => ({mass: v * 2});
            make(0);
            const changed = inputs.map(make);
            let reads = 0;
            Object.defineProperty(changed, 0, {get(){ reads++; return {mass: 41} }});
            let weight = 0;
            for (const row of changed) weight += row.mass;
            if (weight !== 2021 || reads !== 1) throw 'descriptor';
            const custom = inputs.map(make);
            custom[Symbol.iterator] = function*(){ yield {mass: 9}; };
            for (const row of custom) weight *= row.mass;
            weight
        "#,
                false,
            )
            .unwrap();
        assert!(matches!(result, Completion::Value(s) if s == "18189"));
    }

    #[cfg(lumen_jit)]
    #[test]
    fn callback_plan_rechecks_species_method_and_environment() {
        let mut engine = Engine::new();
        engine.set_tier(Tier::Bytecode);
        engine.set_tier_threshold(0);
        let result = engine
            .eval(
                r#"
            const data = Array.from({length: 39}, (_, k) => k);
            let calls = 0;
            const history = [];
            for (let factor = 1; factor <= 6; factor++) {
                if (factor === 3) {
                    data.constructor = {get [Symbol.species]() {
                        calls++;
                        return class extends Array { constructor(n) {
                            super(n);
                            this.custom = true;
                        }};
                    }};
                }
                if (factor === 4) delete data.constructor;
                if (factor === 5) data.map = function(cb) { return [cb(20)]; };
                if (factor === 6) delete data.map;
                history.push(data.map(x => ({area: x * factor})));
            }
            if (calls !== 1 || !history[2].custom || history[3].custom ||
                history[4].length !== 1 || history[4][0].area !== 100) throw 'overrides';
            history.map(a => a[a.length - 1].area).join(',')
        "#,
                false,
            )
            .unwrap();
        assert!(matches!(result, Completion::Value(s) if s == "38,76,114,152,100,228"));
    }
}
