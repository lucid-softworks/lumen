//! Numeric loop optimizations. For script-level counter loops no call, property
//! lookup, implicit conversion or allocation can occur inside a committed
//! plan. Resolve inputs after the initializer and guard every intrinsic call.
#[cfg(lumen_jit)]
mod search;
use super::*;

#[cfg(lumen_jit)]
mod vector;

#[cfg(lumen_jit)]
fn binding(env: &Env, name: &str, write: bool) -> Option<(Env, Value)> {
    let mut scope = env.clone();
    loop {
        let parent = {
            let b = scope.try_borrow().ok()?;
            if let Some(slot) = b.vars.get(name) {
                if !slot.initialized || slot.import_ref.is_some() || (write && !slot.mutable) {
                    return None;
                }
                return Some((scope.clone(), slot.value.clone()));
            }
            b.parent.clone()?
        };
        scope = parent;
    }
}

#[derive(Clone, Copy)]
enum Op {
    #[cfg(lumen_jit)]
    Search(&'static str),
    Copy,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    UShr,
}

impl Op {
    fn parse(op: &str) -> Option<Self> {
        Some(match op {
            "+" => Self::Add,
            "-" => Self::Sub,
            "*" => Self::Mul,
            "/" => Self::Div,
            "%" => Self::Mod,
            "&" => Self::And,
            "|" => Self::Or,
            "^" => Self::Xor,
            "<<" => Self::Shl,
            ">>" => Self::Shr,
            ">>>" => Self::UShr,
            _ => return None,
        })
    }

    #[inline(always)]
    fn apply(self, a: f64, b: f64) -> f64 {
        match self {
            #[cfg(lumen_jit)]
            Self::Search(_) => unreachable!("search requires a guarded receiver"),
            Self::Copy => b,
            Self::Add => a + b,
            Self::Sub => a - b,
            Self::Mul => a * b,
            Self::Div => a / b,
            Self::Mod => js_mod(a, b),
            Self::And => (to_int32(a) & to_int32(b)) as f64,
            Self::Or => (to_int32(a) | to_int32(b)) as f64,
            Self::Xor => (to_int32(a) ^ to_int32(b)) as f64,
            Self::Shl => to_int32(a).wrapping_shl(to_int32(b) as u32) as f64,
            Self::Shr => to_int32(a).wrapping_shr(to_int32(b) as u32) as f64,
            Self::UShr => (to_int32(a) as u32).wrapping_shr(to_int32(b) as u32) as f64,
        }
    }
}

/// A single compound assignment from a lexical for-of binding or its fields.
/// Nothing can capture the iteration scope when all reads are ordinary data
/// and both operands are numbers. Keep the normal iterator and GC safe points.
pub(super) struct Fold<'a> {
    target: &'a str,
    op: Op,
    fields: Vec<Field<'a>>,
}

struct Field<'a> {
    name: &'a str,
    cached: Option<(usize, Rc<str>)>,
}

impl Field<'_> {
    /// Objects from a shared literal template reuse the exact same key.
    /// Validate it even on a hit, since the next row can have a different
    /// layout. Only the position is cached, never a value or descriptor.
    #[inline]
    fn read<'p>(&mut self, props: &'p Props) -> Option<&'p Property> {
        if let Some((slot, expected)) = &self.cached {
            if let Some((key, prop)) = props.entry_at(*slot) {
                if Rc::ptr_eq(key, expected) {
                    return (!prop.accessor()).then_some(prop);
                }
            }
        }
        let slot = props.slot_of(self.name)?;
        let (key, prop) = props.entry_at(slot)?;
        if prop.accessor() {
            return None;
        }
        self.cached = Some((slot, key.clone()));
        Some(prop)
    }

    /// Fields are stored leaf first. Hold the containing property borrow
    /// through each child read so no intermediate Rc needs to be cloned.
    fn number(fields: &mut [Self], p: &Property) -> Option<f64> {
        #[inline]
        fn numeric(p: &Property) -> Option<f64> {
            let bits = p.packed_bits();
            let n = f64::from_bits(bits);
            // Other NaN patterns encode non-number values.
            (!n.is_nan() || bits == PACK_CANON_NAN).then_some(n)
        }
        let Some((field, rest)) = fields.split_last_mut() else {
            return numeric(p);
        };
        p.with_object(|obj| {
            let b = obj.borrow();
            if !b.ic_plain.get() || !matches!(b.exotic, Exotic::None) || !b.props.eager_storage() {
                return None;
            }
            let child = field.read(&b.props)?;
            if rest.is_empty() {
                numeric(child)
            } else {
                Self::number(rest, child)
            }
        })?
    }
}

impl<'a> Fold<'a> {
    pub(super) fn parse(left: &Pattern, body: &'a Stmt) -> Option<Self> {
        let Pattern::Ident(item) = left else {
            return None;
        };
        let body = match body {
            Stmt::Block(stmts) if stmts.len() == 1 => &stmts[0],
            _ => body,
        };
        let Stmt::Expr(Expr::Assign { op, target, value }) = body else {
            return None;
        };
        let Expr::Ident(target) = &**target else {
            return None;
        };
        if target == item {
            return None;
        }
        let op = Op::parse(op.strip_suffix('=')?)?;
        let mut fields = Vec::new();
        let mut base = &**value;
        while let Expr::Member {
            obj,
            prop,
            optional: false,
            ..
        } = base
        {
            if prop.starts_with('#') {
                return None;
            }
            fields.push(Field {
                name: prop,
                cached: None,
            });
            base = obj;
        }
        if !matches!(base, Expr::Ident(name) if name == item) {
            return None;
        }
        Some(Self { target, op, fields })
    }

    /// Only for an unstarted intrinsic array iterator, immediately after the
    /// loop's GC poll. No JS allocation or call can occur during the scan.
    /// On a miss even the first iteration is still safe to execute normally.
    pub(super) fn dense(&mut self, i: &Interp, env: &Env, array: &Gc) -> Option<Value> {
        // Bound nested shared borrows independently of source expression depth.
        if i.short_circuit || self.fields.len() > 16 || !array.borrow().props.eager_storage() {
            return None;
        }
        let len = crate::bytecode::array_destructure::array_length(array)?;
        if len == 0 {
            return Some(Value::Undefined);
        }
        let scope = i.plain_binding_scope(self.target, env)?;
        let mut scope = scope.borrow_mut();
        let slot = scope.vars.get_mut(self.target)?;
        let Value::Num(mut acc) = slot.value else {
            return None;
        };
        let complete = array.borrow().props.all_indexed_data(len, |_, element| {
            let Some(n) = Field::number(&mut self.fields, element) else {
                return false;
            };
            acc = self.op.apply(acc, n);
            true
        });
        if !complete {
            return None;
        }
        slot.value = Value::Num(acc);
        Some(Value::Num(acc))
    }

    pub(super) fn step(&self, i: &Interp, env: &Env, item: &Value) -> Option<Value> {
        // Iterator steps and previous slow iterations can run arbitrary JS.
        // Resolve the accumulator afresh and commit only after every guard.
        if i.short_circuit {
            return None;
        }
        let scope = i.plain_binding_scope(self.target, env)?;
        let mut scope = scope.borrow_mut();
        let slot = scope.vars.get_mut(self.target)?;
        let Value::Num(lhs) = slot.value else {
            return None;
        };
        let mut rhs = item.clone();
        for field in self.fields.iter().rev() {
            rhs = Interp::plain_data_read(rhs.as_obj()?, field.name, 3)?;
        }
        let Value::Num(rhs) = rhs else { return None };
        let result = self.op.apply(lhs, rhs);
        slot.value = Value::Num(result);
        Some(Value::Num(result))
    }
}

#[derive(Default)]
struct Plan<'a> {
    #[cfg(lumen_jit)]
    arrays: Vec<&'a str>,
    names: Vec<(&'a str, usize)>,
    values: Vec<f64>,
    code: Vec<(usize, Op, usize, usize)>,
}

impl<'a> Plan<'a> {
    fn slot(&mut self, value: f64) -> usize {
        let slot = self.values.len();
        self.values.push(value);
        slot
    }

    fn input(&mut self, expr: &'a Expr) -> Option<usize> {
        match expr {
            Expr::Num(n) => Some(self.slot(*n)),
            Expr::Ident(name) => {
                if let Some((_, slot)) = self.names.iter().find(|(n, _)| *n == &**name) {
                    return Some(*slot);
                }
                let slot = self.slot(0.0);
                self.names.push((name, slot));
                Some(slot)
            }
            _ => None,
        }
    }

    fn expr(&mut self, e: &'a Expr, depth: u8) -> Option<usize> {
        let depth = depth.checked_sub(1)?;
        match e {
            Expr::Paren(inner) => self.expr(inner, depth),
            Expr::Binary { op, left, right } => {
                let op = Op::parse(op)?;
                let lhs = self.expr(left, depth)?;
                let rhs = self.expr(right, depth)?;
                let slot = self.slot(0.0);
                self.code.push((slot, op, lhs, rhs));
                Some(slot)
            }
            #[cfg(lumen_jit)]
            Expr::Call { .. } => {
                let (name, method, key) = crate::bytecode::array_fold::search_operand(e)?;
                let key = self.input(key)?;
                let array = self
                    .arrays
                    .iter()
                    .position(|&s| s == name)
                    .unwrap_or_else(|| {
                        self.arrays.push(name);
                        self.arrays.len() - 1
                    });
                let out = self.slot(0.);
                self.code.push((out, Op::Search(method), key, array));
                Some(out)
            }
            _ => self.input(e),
        }
    }

    fn assign(&mut self, e: &'a Expr) -> Option<usize> {
        let Expr::Assign { op, target, value } = e else {
            return None;
        };
        if !matches!(&**target, Expr::Ident(_)) {
            return None;
        }
        let dest = self.input(target)?;
        let start = self.code.len();
        let rhs = self.expr(value, 32)?;
        if **op == "=" && self.code.len() > start {
            // Booleans and a missing find result are numbers only after
            // arithmetic coercion. Never store them directly in a numeric slot.
            #[cfg(lumen_jit)]
            if matches!(
                self.code.last()?.1,
                Op::Search("find" | "some" | "every" | "includes")
            ) {
                return None;
            }
            // The root temporary has no other consumers.
            self.code.last_mut()?.0 = dest;
        } else {
            let op = if **op == "=" {
                Op::Copy
            } else {
                Op::parse(op.strip_suffix('=')?)?
            };
            self.code.push((dest, op, dest, rhs));
        }
        Some(dest)
    }
}

pub(super) fn run(
    i: &mut Interp,
    env: &Env,
    test: &Expr,
    update: &Expr,
    body: &Stmt,
) -> Option<Completion> {
    if i.tier != crate::bytecode::Tier::Jit
        || env.borrow().under_with
        || i.multi_realm()
        || !i.ordinary_get_ptr(Rc::as_ptr(&i.global) as usize)
    {
        return None;
    }
    #[cfg(lumen_jit)]
    if let Some(result) = vector::run(i, env, test, update, body) {
        return Some(result);
    }
    let Expr::Binary { op, left, right } = test else {
        return None;
    };
    let mut p = Plan::default();
    let (a, b) = match **op {
        "<" | "<=" => (p.input(left)?, p.input(right)?),
        ">" | ">=" => (p.input(right)?, p.input(left)?),
        _ => return None,
    };
    let inclusive = matches!(**op, "<=" | ">=");
    let mut result = None;
    let statements = match body {
        Stmt::Block(stmts) => stmts.as_slice(),
        _ => std::slice::from_ref(body),
    };
    for stmt in statements {
        let Stmt::Expr(e) = stmt else { return None };
        result = Some(p.assign(e)?);
    }
    let result = result?;
    #[cfg(lumen_jit)]
    if !p.arrays.is_empty() {
        return search::run(i, env, p, (a, b, inclusive), result, update);
    }
    if !env
        .borrow()
        .parent
        .as_ref()
        .is_some_and(|p| Rc::ptr_eq(p, &i.global_env))
    {
        return None;
    }
    let Expr::Update { op, arg, .. } = update else {
        return None;
    };
    if !matches!(&**arg, Expr::Ident(_)) {
        return None;
    }
    let counter = p.input(arg)?;
    let delta = match **op {
        "++" => 1.0,
        "--" => -1.0,
        _ => return None,
    };
    // A numeric-only region cannot grow the JS heap. Poll once before
    // taking any borrows. All further declines leave the first test live.
    if let Err(e) = i.gc_check() {
        return Some(Err(e));
    }
    let mut global = i.global.borrow_mut();
    if !matches!(global.exotic, Exotic::None) {
        return None;
    }
    for &(name, slot) in &p.names {
        if env.borrow().vars.get(name).is_some() || i.global_env.borrow().vars.get(name).is_some() {
            return None;
        }
        let prop = global.props.get(name)?;
        if prop.accessor() || !prop.writable() {
            return None;
        }
        let Value::Num(n) = prop.value() else {
            return None;
        };
        p.values[slot] = n;
    }
    let v = &mut p.values;
    let mut completion = Value::Undefined;
    while v[a] < v[b] || (inclusive && v[a] == v[b]) {
        for &(out, op, x, y) in &p.code {
            v[out] = op.apply(v[x], v[y]);
        }
        completion = Value::Num(v[result]);
        v[counter] += delta;
    }
    if !matches!(completion, Value::Undefined) {
        for (name, slot) in p.names {
            if counter == slot || p.code.iter().any(|step| step.0 == slot) {
                global
                    .props
                    .get_mut(name)
                    .expect("guarded data property")
                    .set_value(Value::Num(v[slot]));
            }
        }
    }
    Some(Ok(completion))
}

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    #[test]
    fn borrowed_fields_handle_cycles_tags_and_observable_misses() {
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            let result = engine
                .eval(
                    r#"
                const obj = {x:2}; obj.self=obj;
                const rows = [obj, obj, {self:{x:3}}];
                let n=0;
                for (const r of rows) n += r.self.x;
                if (n!==7) throw 'cycle';
                let calls=0, seen;
                const proto = {get x(){calls++; seen=n; $262.gc(); return 4;}};
                rows[1]={self:Object.create(proto)};
                rows[2].self=new Proxy({x:5},{get(t,k){calls++;return t[k]}});
                n=0;
                for (const r of rows) n += r.self.x;
                if (n!==11 || calls!==2 || seen!==2) throw 'observability';
                n=0;
                for (const r of [{x:1},{x:'2'},{x:null},{x:false}]) n += r.x;
                if(n!=='12nullfalse') throw 'coercion';
                n=1;
                for (const r of [{x:-0}]) n *= r.x;
                if(!Object.is(n,-0)) throw 'negative zero';
                n=0;
                for (const r of [{x:NaN},{x:1}]) n += r.x;
                if(!Number.isNaN(n)) throw 'NaN';
                'ok'
            "#,
                    false,
                )
                .unwrap();
            assert!(
                matches!(result, Completion::Value(ref s) if s=="ok"),
                "{tier:?}"
            );
        }
    }
}
