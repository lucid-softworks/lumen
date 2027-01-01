//! Scalar replacement for private numeric arrays consumed by a fold.
//! The compiler proves the intermediate arrays never escape. At each call
//! recheck the source, intrinsic methods and iterator before reading its mirror.
use super::{array_destructure::PairReader, Interp, Value};
use crate::{interpreter::Scope, value::Gc};
use std::{cell::RefCell, rc::Rc};

mod parse;
#[cfg(test)]
mod tests;

const METHODS: &[(&str, &str)] = &[
    ("map", "%ArrayMap%"),
    ("filter", "%ArrayFilter%"),
    ("reduce", "%ArrayReduce%"),
    ("reduceRight", "%ArrayReduceRight%"),
    ("sort", "%ArraySort%"),
    ("push", "%ArrayPush%"),
    ("slice", "%ArraySlice%"),
    ("pop", "%ArrayPop%"),
];

pub(crate) fn remember(i: &mut Interp, proto: &Gc) {
    if let Some(ctor) = own(proto, "constructor") {
        if let Some(key) = crate::builtins::well_known_key(i, "species") {
            if let Some(getter) = ctor
                .borrow()
                .props
                .get(&key)
                .and_then(|p| p.getter())
                .and_then(Value::as_obj)
            {
                i.extra_protos.insert("%ArraySpecies%", getter.clone());
            }
        }
        i.extra_protos.insert("%ArrayConstructor%", ctor);
    }
    for &(name, key) in METHODS {
        if let Some(Value::Obj(f)) = proto.borrow().props.get(name).map(|p| p.value()) {
            i.extra_protos.insert(key, f);
        }
    }
}

pub(super) fn own(o: &Gc, key: &str) -> Option<Gc> {
    let b = o.try_borrow().ok()?;
    let p = b.props.get(key)?;
    if p.accessor() {
        return None;
    }
    p.value().as_obj().cloned()
}

/// Dense arrays returned to JS (including Promise.all results) cannot use
/// the private-array pipeline. Validate own numeric data without invoking any
/// getters, so a miss can restart the ordinary reduce from the beginning.
pub(crate) fn dense_sum(i: &mut Interp, array: &Gc, len: usize, args: &[Value]) -> Option<f64> {
    use crate::value::{Callable, Exotic};
    if !(8..=4096).contains(&len)
        || i.tier == super::Tier::Interp
        || i.multi_realm()
        || super::jit_opstat_enabled()
        || super::jit_callstat_enabled()
    {
        return None;
    }
    let mut sum = args.get(1)?.as_num_opt()?;
    let callback = args.first()?.as_obj()?.try_borrow().ok()?;
    let Callable::User(user) = &callback.call else {
        return None;
    };
    parse::sum_arrow(&user.func)?;
    let b = array.try_borrow().ok()?;
    if !matches!(b.exotic, Exotic::Array)
        || !b.ic_plain.get()
        || !b.props.eager_storage()
        || !i.ordinary_get_ptr(Rc::as_ptr(array) as usize)
    {
        return None;
    }
    // Keep the left fold, including IEEE rounding and signed zero.
    if !b.props.all_indexed_data(len, |_, p| {
        let Value::Num(n) = p.value() else {
            return false;
        };
        sum += n;
        true
    }) {
        return None;
    }
    i.try_batch_calls(len as u32).then_some(sum)
}

pub(super) fn default_species(i: &Interp, o: &Gc) -> Option<()> {
    if o.borrow().props.contains("constructor") {
        return None;
    }
    default_array_species(i)
}

/// A virtual array literal has no own constructor. Check the realm's
/// original constructor and getter objects without invoking either.
pub(super) fn default_array_species(i: &Interp) -> Option<()> {
    let ctor = own(&i.array_proto, "constructor")?;
    if !Rc::ptr_eq(&ctor, i.extra_protos.get("%ArrayConstructor%")?)
        || !Rc::ptr_eq(&ctor, &own(&i.global, "Array")?)
    {
        return None;
    }
    let b = ctor.try_borrow().ok()?;
    let key = crate::builtins::well_known_key(i, "species")?;
    let g = b.props.get(&key)?.getter()?.as_obj()?;
    Rc::ptr_eq(g, i.extra_protos.get("%ArraySpecies%")?).then_some(())
}

#[derive(Clone, Copy)]
enum Scalar {
    Arg,
    Constant(i32),
}
impl Scalar {
    fn get(self, arg: i32) -> i32 {
        match self {
            Self::Arg => arg,
            Self::Constant(n) => n,
        }
    }
}

#[derive(Clone, Copy)]
enum Transform {
    Linear {
        scale: Scalar,
        offset: Scalar,
        subtract: bool,
        remainder: Option<i32>,
    },
    Xor(Scalar),
}

enum Fold {
    Sum,
    Rolling(i32),
    Pair(usize, usize),
    ScatterSum { stride: usize, padding: usize },
}

pub(crate) struct Plan {
    source: String,
    methods: Vec<&'static str>,
    iterates: bool,
    operation: Operation,
}

enum Operation {
    Pipeline(Pipeline),
    Slice(Vec<(usize, Addend)>),
}

enum Addend {
    Constant(f64),
    Argument,
    Offset(f64),
}

struct Pipeline {
    transform: Transform,
    filter: Option<(u32, bool)>,
    sort_desc: Option<bool>,
    reverse: bool,
    init: Scalar,
    fold: Fold,
}

impl Plan {
    pub(crate) fn run(&self, i: &mut Interp, env: &RefCell<Scope>, arg: f64) -> Option<f64> {
        let a = arg as i32;
        if (a as f64).to_bits() != arg.to_bits()
            || i.constructing
            || i.multi_realm()
            || i.depth + 4 >= crate::interpreter::MAX_EVAL_DEPTH
            || super::jit_opstat_enabled()
            || super::jit_callstat_enabled()
        {
            return None;
        }
        let scope = env.try_borrow().ok()?;
        let binding = scope.vars.get(&self.source)?;
        if scope.under_with || !binding.initialized || binding.import_ref.is_some() {
            return None;
        }
        let src = binding.value.as_obj()?;
        if !i.ordinary_get_ptr(Rc::as_ptr(src) as usize)
            || !i.ordinary_get_ptr(Rc::as_ptr(&i.array_proto) as usize)
            || !i.array_prototypes_unshadowed()
        {
            return None;
        }
        let b = src.try_borrow().ok()?;
        let data = if self.methods.contains(&"push") || self.iterates {
            PairReader::new(i)?.integers(&b)?
        } else {
            super::array_destructure::dense_integers(&b, &i.array_proto)?
        };
        if data.len() > crate::interpreter::MAX_ARRAY_OP_LEN {
            return None;
        }
        if self.methods.contains(&"map") || self.methods.contains(&"slice") {
            default_species(i, src)?;
        }
        for &name in &self.methods {
            let key = METHODS.iter().find(|m| m.0 == name)?.1;
            if b.props.contains(name)
                || !Rc::ptr_eq(&own(&i.array_proto, name)?, i.extra_protos.get(key)?)
            {
                return None;
            }
        }
        let (result, cost) = match &self.operation {
            Operation::Pipeline(p) => (p.run(data, a)?, if p.sort_desc.is_some() { 64 } else { 5 }),
            Operation::Slice(writes) => (slice_sum(data, writes, arg)?, 1),
        };
        // Include callback, iterator, species and comparison calls. A possible
        // collection always returns to ordinary dispatch before any JS effects.
        let n = u32::try_from(data.len()).ok()?;
        let calls = n.checked_mul(cost)?.checked_add(10)?;
        if !i.try_batch_calls(calls) {
            return None;
        }
        #[cfg(test)]
        tests::HITS.set(tests::HITS.get() + 1);
        Some(result)
    }
}

/// Each overwrite replaces an existing own element of the private copy.
/// Sum untouched spans in order so fractional offsets retain JS rounding.
fn slice_sum(data: &[f64], writes: &[(usize, Addend)], arg: f64) -> Option<f64> {
    let mut start = 0;
    let mut sum = 0.0;
    for &(index, ref value) in writes {
        sum = data.get(start..index)?.iter().fold(sum, |s, x| s + x);
        sum += match value {
            Addend::Argument => arg,
            Addend::Constant(x) => *x,
            Addend::Offset(x) => arg + x,
        };
        start = index + 1;
    }
    Some(data.get(start..)?.iter().fold(sum, |s, x| s + x))
}

impl Pipeline {
    fn run(&self, data: &[f64], a: i32) -> Option<f64> {
        match self.transform {
            Transform::Xor(rhs) => self.consume(data, a, |x| (x ^ rhs.get(a)) as i64),
            Transform::Linear {
                scale,
                offset,
                subtract,
                remainder,
            } => {
                let k = i64::from(scale.get(a));
                // The input mirror proves exact i32s. This bound keeps products,
                // offsets and an optional rolling multiply-add exact in binary64.
                if k.abs() > 65536 {
                    return None;
                }
                let bias = i64::from(offset.get(a)) * if subtract { -1 } else { 1 };
                let map = |x: i32| k * i64::from(x) + bias;
                if let Some(d) = remainder {
                    self.consume(data, a, |x| map(x) % i64::from(d))
                } else {
                    self.consume(data, a, map)
                }
            }
        }
    }

    fn consume(&self, data: &[f64], arg: i32, map: impl Fn(i32) -> i64) -> Option<f64> {
        let seq = data.iter().map(|&x| map(x as i32));
        let init = self.init.get(arg);
        if let Fold::ScatterSum { stride, padding } = self.fold {
            // Positive stride preserves index order. Compress out the intervening
            // holes (each contributes +0), keeping the last write to each key.
            // Bound both the original scan and the scratch space before allocating.
            let max_key = crate::interpreter::MAX_ARRAY_OP_LEN.checked_sub(padding + 1)? / stride;
            let mut len = 0;
            for &x in data {
                let key = usize::try_from(x as i32).ok()?;
                if key > max_key {
                    return None;
                }
                len = len.max(key + 1);
            }
            let mut slots = vec![0i64; len];
            for &x in data {
                slots[x as usize] = map(x as i32);
            }
            return Some(slots.into_iter().fold(init as f64, |sum, x| sum + x as f64));
        }
        if let Some(desc) = self.sort_desc {
            let mut sorted: Vec<_> = seq.collect();
            // All keys are exact integers. Equal keys are indistinguishable
            // to the supported numeric consumers, including signed zero.
            sorted.sort_unstable();
            if desc {
                sorted.reverse()
            }
            if let Fold::Pair(x, y) = self.fold {
                return Some(*sorted.get(x)? as f64 + *sorted.get(y)? as f64);
            }
            return Some(self.reduce(sorted.into_iter(), init));
        }
        if let Some((d, equal)) = self.filter {
            // For unsigned 32-bit magnitudes, multiplying by ceil(2^64/d)
            // wraps below that reciprocal exactly for multiples of d.
            let reciprocal = u64::MAX / u64::from(d) + 1;
            let mut sum = i64::from(init);
            let mut wide = false;
            for x in seq {
                let mag = x.unsigned_abs();
                wide |= mag > u32::MAX as u64;
                let divisible = mag.wrapping_mul(reciprocal) < reciprocal;
                sum = sum.wrapping_add(if divisible == equal { x } else { 0 });
            }
            // Reordering a reverse sum is safe only if every partial sum is exact.
            return (!wide && data.len() <= 1 << 20).then_some(sum as f64);
        }
        Some(self.reduce(seq, init))
    }

    fn reduce(&self, seq: impl DoubleEndedIterator<Item = i64>, init: i32) -> f64 {
        let step = |acc: i32, x: i64, k: i32| acc.wrapping_mul(k).wrapping_add(x as i32);
        match self.fold {
            Fold::Sum if self.reverse => seq.rfold(init as f64, |a, x| a + x as f64),
            Fold::Sum => seq.fold(init as f64, |a, x| a + x as f64),
            Fold::Rolling(k) if self.reverse => seq.rfold(init, |a, x| step(a, x, k)) as f64,
            Fold::Rolling(k) => seq.fold(init, |a, x| step(a, x, k)) as f64,
            Fold::Pair(..) | Fold::ScatterSum { .. } => unreachable!(),
        }
    }
}
