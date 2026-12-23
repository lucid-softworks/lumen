//! A bounded symbolic interpreter for the forward paths of a reduction.
//! Obj indexes guarded live inputs. Local indexes virtual allocations that
//! never escape. Row represents the current element. Only the accumulator
//! and primitive stores may escape, and neither is written during recording.
//! Any unsupported instruction or coercion abandons the whole attempt.
use super::*;
use crate::bytecode::CapInit;
#[derive(Clone, Debug)]
enum V {
    U,
    Null,
    NaN,
    Bool(bool),
    Num(Number),
    Str(String),
    Text(Vec<Part>),
    Compare(Number, Number, bool),
    Obj(usize),
    Local(usize),
    Row,
}
use V::*;
#[derive(Clone)]
struct Context {
    owner: usize,
    captures: Vec<(Rc<str>, V)>,
}
enum Kind {
    Plain,
    Array,
    Arguments,
    Function(Rc<Function>, Context),
}
struct Virtual {
    kind: Kind,
    fields: Vec<(Rc<str>, V)>,
    items: Vec<V>,
}
struct Builder<'a, 'b> {
    frame: &'a Frame<'b>,
    plan: &'a mut Plan,
    values: &'a mut Vec<Value>,
    index: i32,
    row: Option<Gc>,
    locals: Vec<Virtual>,
    arm: Arm,
    steps: usize,
    temps: Vec<i32>,
    stored: bool,
}
pub(super) fn build(
    f: &Frame,
    c: &Chunk,
    pc: usize,
    index: i32,
    plan: &mut Plan,
    values: &mut Vec<Value>,
) -> Option<Arm> {
    let mut b = Builder {
        frame: f,
        plan,
        values,
        index,
        row: None,
        locals: vec![],
        arm: Arm::default(),
        steps: 0,
        temps: vec![],
        stored: false,
    };
    let end = candidate(&c.ops, pc)?;
    b.eval(c, None, U, &[], pc + 4, end - 2, 0)?;
    if !b.stored || b.arm.writes.len() != b.plan.stores.len() || b.arm.fields.is_empty() {
        return None;
    }
    for (_, key) in &b.plan.stores {
        if b.plan
            .inputs
            .iter()
            .any(|input| matches!(&input.source,Source::Field(_,k) if k==key))
            || b.plan.unchanged.iter().any(|(_, k, _)| k == key)
            || b.plan.creates.iter().any(|(_, k)| k == key)
            || b.arm
                .fields
                .iter()
                .chain(b.plan.arms.iter().flat_map(|a| &a.fields))
                .any(|field| field.key == *key)
        {
            return None;
        }
    }

    Some(b.arm)
}
fn scalar(v: &Value) -> Option<V> {
    Some(match v {
        Value::Undefined => U,
        Value::Null => Null,
        Value::Bool(b) => Bool(*b),
        Value::Num(n) if (*n as i32 as f64).to_bits() == n.to_bits() => {
            Num(Number::Constant(*n as i32))
        }
        Value::Str(s) if s.len() <= 4096 && s.is_ascii() => Str(s.to_string()),
        _ => return None,
    })
}
fn literal(v: &V) -> Option<Value> {
    Some(match v {
        U => Value::Undefined,
        Null => Value::Null,
        Bool(b) => Value::Bool(*b),
        Num(Number::Constant(k)) => Value::Num(*k as f64),
        Str(s) => Value::str(s),
        _ => return None,
    })
}
impl Builder<'_, '_> {
    fn input(&mut self, src: Source) -> Option<V> {
        let j = if let Some(j) = self.plan.inputs.iter().position(|x| x.source == src) {
            j
        } else {
            if self.values.len() >= 256 {
                return None;
            }

            let v = self
                .frame
                .read(&src, self.values, self.plan.acc.as_deref().unwrap_or(""))?;
            let expect = Expected::new(self.frame.i, &v)?;
            let j = self.values.len();
            self.values.push(v);
            self.plan.inputs.push(Input {
                source: src,
                expect,
            });
            j
        };
        match &self.values[j] {
            Value::Obj(_) => Some(Obj(j)),
            v => scalar(v),
        }
    }
    fn local(&mut self, kind: Kind, fields: Vec<(Rc<str>, V)>, items: Vec<V>) -> V {
        self.locals.push(Virtual {
            kind,
            fields,
            items,
        });
        Local(self.locals.len() - 1)
    }
    fn array(&mut self, id: usize) -> Option<()> {
        if !matches!(self.plan.inputs[id].expect, Expected::Array) {
            return None;
        }
        if *self.plan.array.get_or_insert(id) != id {
            return None;
        }
        if self.row.is_none() {
            let a = object(self.values, id)?.borrow();
            let p = a.props.get_index(self.index as u32)?;
            if p.accessor() {
                return None;
            }
            let row = p.value().as_obj()?.clone();
            if !plain(self.frame.i, &row) || !row.borrow().props.eager_storage() {
                return None;
            }
            self.row = Some(row);
        }
        Some(())
    }
    fn get(&mut self, v: V, key: Rc<str>) -> Option<V> {
        match v {
            Obj(j) if self.plan.array == Some(j) && &*key == "length" => Some(Num(Number::Length)),
            Obj(j) => self.input(Source::Field(j, key)),
            Row => {
                let row = self.row.as_ref()?.borrow();
                let slot = row.props.slot_of(&key)?;
                let p = &row.props.entry_at(slot)?.1;
                if p.accessor() || key.as_bytes().first().is_some_and(u8::is_ascii_digit) {
                    return None;
                }
                let boolean = match p.value() {
                    Value::Bool(b) => Some(b),
                    Value::Str(_) => None,
                    _ => return None,
                };
                let id = if let Some(j) = self.arm.fields.iter().position(|f| f.key == key) {
                    j
                } else {
                    if self.arm.fields.len() >= 8 {
                        return None;
                    }
                    self.arm.fields.push(Field {
                        key: row.props.entry_at(slot)?.0.clone(),
                        slot,
                        boolean,
                        reject: None,
                        checked: Vec::new(),
                    });
                    self.arm.fields.len() - 1
                };
                Some(
                    boolean
                        .map(Bool)
                        .unwrap_or_else(|| Text(vec![Part::Field(id)])),
                )
            }
            Local(j) => {
                let l = &self.locals[j];
                if let Some((_, v)) = l.fields.iter().find(|(k, _)| k == &key) {
                    return Some(v.clone());
                }
                if matches!(l.kind, Kind::Array | Kind::Arguments) {
                    if &*key == "length" {
                        return Some(Num(Number::Constant(l.items.len() as i32)));
                    }
                    if let Some(k) = crate::value::canonical_index(&key) {
                        return l.items.get(k as usize).cloned();
                    }
                }
                let proto = match l.kind {
                    Kind::Array => Source::ArrayProto,
                    Kind::Plain => Source::ObjectProto,
                    _ => return None,
                };
                let Obj(id) = self.input(proto)? else {
                    return None;
                };
                let inherited = self.input(Source::Field(id, key))?;
                Some(inherited)
            }
            Num(_) => {
                let Obj(id) = self.input(Source::NumberProto)? else {
                    return None;
                };
                self.input(Source::Field(id, key))
            }
            _ => None,
        }
    }
    fn set(&mut self, v: V, key: Rc<str>, val: V) -> Option<()> {
        if key.as_bytes().first().is_some_and(u8::is_ascii_digit)
            || matches!(
                &*key,
                "__proto__"
                    | "length"
                    | "name"
                    | "prototype"
                    | "caller"
                    | "arguments"
                    | "constructor"
                    | "lastIndex"
                    | "exec"
                    | "test"
            )
            || key.starts_with('\0')
        {
            return None;
        }
        match v {
            Local(j) => {
                let proto = match self.locals[j].kind {
                    Kind::Array => Source::ArrayProto,
                    Kind::Function(..) => Source::FunctionProto,
                    Kind::Plain => Source::ObjectProto,
                    _ => return None,
                };
                let Obj(p) = self.input(proto)? else {
                    return None;
                };
                if !self.plan.creates.contains(&(p, key.clone())) {
                    self.plan.creates.push((p, key.clone()));
                }
                let fields = &mut self.locals[j].fields;
                if fields.iter().any(|(k, _)| k == &key) {
                    return None;
                }
                fields.push((key, val));
            }
            Obj(j) => {
                let o = object(self.values, j)?.borrow();
                if !o.props.eager_storage() {
                    return None;
                }
                if let Some(p) = o.props.get(&key) {
                    let value = literal(&val)?;
                    if p.accessor() || !p.writable() || !same(&p.value(), &value) {
                        return None;
                    }
                    self.plan.unchanged.push((j, key, value));
                } else {
                    let index = self.arm.writes.len();
                    if self.plan.arms.is_empty() {
                        if self.plan.stores.iter().any(|(_, k)| k == &key) {
                            return None;
                        }
                        self.plan.stores.push((j, key.clone()));
                    }
                    if self.plan.stores.get(index) != Some(&(j, key)) {
                        return None;
                    }
                    self.arm.writes.push(match val {
                        Bool(b) => Store::Bool(b),
                        Num(n) => Store::Number(n),
                        Compare(x, y, inv) => Store::Equal(x, y, inv),
                        _ => return None,
                    });
                }
            }
            _ => return None,
        }
        Some(())
    }
    fn number(&self, x: Number) -> i32 {
        x.get(self.index, self.frame.limit as i32, &self.temps)
    }
    fn math(&mut self, a: Number, b: Number, rem: bool) -> Option<V> {
        let x = self.number(a);
        let y = self.number(b);
        let z = if rem {
            if x < 0 || y <= 0 {
                return None;
            }
            x % y
        } else {
            x.checked_sub(y)?
        };
        if matches!((a, b), (Number::Constant(_), Number::Constant(_))) {
            return Some(Num(Number::Constant(z)));
        }
        if self.temps.len() >= 16 {
            return None;
        }
        self.temps.push(z);
        self.arm.calc.push((a, b, rem));
        Some(Num(Number::Temp(self.temps.len() - 1)))
    }
    fn truth(&mut self, v: &V) -> Option<bool> {
        Some(match v {
            NaN | U | Null => false,
            Bool(b) => *b,
            Str(s) => !s.is_empty(),
            Obj(_) | Local(_) | Row => true,
            Num(n) => {
                let b = self.number(*n) != 0;
                if !matches!(n, Number::Constant(_)) {
                    self.arm.tests.push((*n, b))
                }
                b
            }
            _ => return None,
        })
    }
    fn ty(&self, v: &V) -> Option<&'static str> {
        Some(match v {
            U => "undefined",
            Null | Row => "object",
            Bool(_) | Compare(..) => "boolean",
            NaN | Num(_) => "number",
            Str(_) | Text(_) => "string",
            Obj(j) => self.values[*j].type_of(),
            Local(j) => {
                if matches!(self.locals[*j].kind, Kind::Function(..)) {
                    "function"
                } else {
                    "object"
                }
            }
        })
    }
    fn eq(&self, a: V, b: V, strict: bool, inv: bool) -> Option<V> {
        let eq = match (&a, &b) {
            (U, U) | (Null, Null) => true,
            (U, Null) | (Null, U) => !strict,
            (U | Null, _) | (_, U | Null) => false,
            (Str(x), Str(y)) => x == y,
            (Bool(x), Bool(y)) => x == y,
            (Num(Number::Constant(x)), Num(Number::Constant(y))) => x == y,
            (Num(x), Num(y)) => return Some(Compare(*x, *y, inv)),
            _ if strict && self.ty(&a)? != self.ty(&b)? => false,
            _ => return None,
        };
        Some(Bool(eq ^ inv))
    }
    fn add(&mut self, a: V, b: V) -> Option<V> {
        if matches!((&a, &b), (U, Num(_)) | (Num(_), U)) {
            return Some(NaN);
        }
        if !matches!(a, Str(_) | Text(_)) && !matches!(b, Str(_) | Text(_)) {
            return None;
        }
        if let (Str(x), Str(y)) = (&a, &b) {
            return (x.len() + y.len() <= 4096).then(|| Str(format!("{x}{y}")));
        }
        if let (Num(Number::Constant(n)), Str(y)) = (&a, &b) {
            return Some(Str(format!("{n}{y}")));
        }
        let mut out = vec![];
        for x in [a, b] {
            match x {
                Str(s) if s.is_empty() => {}
                Str(s) => out.push(Part::Literal(s)),
                Text(parts) => out.extend(parts),
                Num(n) => out.push(Part::Integer(n)),
                _ => return None,
            }
        }
        if out.len() > 128 {
            return None;
        }
        Some(Text(out))
    }
    fn native(&mut self, id: usize, this: V, args: &[V], depth: usize) -> Option<V> {
        let target = object(self.values, id)?;
        let is = |key| {
            self.frame
                .i
                .extra_protos
                .get(key)
                .is_some_and(|f| Rc::ptr_eq(target, f))
        };
        if is("%FunctionCall%") {
            let (receiver, rest) = args.split_first()?;
            return self.call(this, receiver.clone(), rest, depth + 1);
        }
        if is("%ArrayIsArray%") {
            return Some(Bool(match args.first()? {
                Obj(j) => matches!(self.plan.inputs[*j].expect, Expected::Array),
                Local(j) => matches!(self.locals[*j].kind, Kind::Array),
                _ => false,
            }));
        }
        if is("%ArrayConcat%") {
            let Local(j) = this else { return None };
            let l = &self.locals[j];
            if !matches!(l.kind, Kind::Array) || !l.fields.is_empty() {
                return None;
            }
            let mut items = l.items.clone();
            self.plan.array_protocol = true;
            for arg in args {
                if let Local(k) = *arg {
                    let other = &self.locals[k];
                    if !matches!(other.kind, Kind::Array)
                        || !other.fields.is_empty()
                        || items.len() + other.items.len() > 64
                    {
                        return None;
                    }
                    items.extend_from_slice(&other.items);
                    continue;
                }
                let Obj(id) = *arg else { return None };
                if !matches!(self.plan.inputs[id].expect, Expected::Array) {
                    return None;
                }
                if !self.plan.concat.contains(&id) {
                    self.plan.concat.push(id);
                }
            }
            if args.is_empty() {
                return None;
            }
            return Some(self.local(Kind::Array, vec![], items));
        }
        if is("%RegExpTest%") {
            let Obj(j) = this else { return None };
            let re = builtins::inherited_exec_program(self.frame.i, object(self.values, j)?)?;
            if re.global || re.sticky {
                return None;
            }
            // Every successful match consumes a possible initial byte.
            // Any such byte sends the entire loop back to normal JS.
            let table = re.ascii_start_table()?;
            if !self.plan.regex.iter().any(|(id, _)| *id == j) {
                self.plan.regex.push((j, Rc::downgrade(&re)))
            }
            let Text(parts) = args.first()? else {
                return None;
            };
            for part in parts {
                match part {
                    Part::Field(k) => {
                        let mask = self.arm.fields[*k]
                            .reject
                            .get_or_insert_with(|| Box::new([false; 256]));
                        for (m, b) in mask.iter_mut().zip(table) {
                            *m |= *b;
                        }
                    }
                    Part::Integer(_) if !b"-0123456789".iter().any(|x| table[*x as usize]) => {}
                    Part::Literal(s) if !s.bytes().any(|x| table[x as usize]) => {}
                    _ => return None,
                }
            }
            return Some(Bool(false));
        }
        None
    }
    fn call(&mut self, target: V, this: V, args: &[V], depth: usize) -> Option<V> {
        if depth > 24 {
            return None;
        }
        let (func, mut context) = match target {
            Obj(j) => {
                let o = object(self.values, j)?.borrow();
                match &o.call {
                    Callable::Native(_) => {
                        drop(o);
                        return self.native(j, this, args, depth);
                    }
                    Callable::User(u) => (
                        u.func.clone(),
                        Context {
                            owner: j,
                            captures: vec![],
                        },
                    ),
                    _ => return None,
                }
            }
            Local(j) => {
                let Kind::Function(f, ctx) = &self.locals[j].kind else {
                    return None;
                };
                (f.clone(), ctx.clone())
            }
            _ => return None,
        };
        if func.is_arrow || func.is_async || func.is_generator || func.is_method {
            return None;
        }
        let c = match func.code.get() {
            Some(code) => code.clone()?,
            None => crate::bytecode::compile(&func)?,
        };
        if c.rest_slot.is_some() || c.env_this || c.n_slots > 128 || c.ops.len() > 512 {
            return None;
        }
        if !func.is_strict && c.uses_this() && !matches!(this, Obj(_) | Row | Local(_)) {
            return None;
        }
        for cap in &c.cap_inits {
            let CapInit::Param(k, key) = cap else {
                return None;
            };
            context
                .captures
                .push((key.clone(), args.get(*k as usize).cloned().unwrap_or(U)));
        }
        if depth == 1 {
            // Only the direct callback may update the captured prefix.
            let [.., Op::Add, Op::StoreNameCached(name, _), Op::ReturnUndef] = c.ops.as_slice()
            else {
                return None;
            };
            let Obj(j) = target else { return None };
            if *self.plan.callback.get_or_insert(j) != j {
                return None;
            }
            let name = c.names[*name as usize].clone();
            if self.plan.acc.get_or_insert(name.clone()) != &name {
                return None;
            }
        }
        self.eval(&c, Some(context), this, args, 0, c.ops.len(), depth)
    }
    fn eval(
        &mut self,
        c: &Chunk,
        ctx: Option<Context>,
        this: V,
        args: &[V],
        mut pc: usize,
        end: usize,
        depth: usize,
    ) -> Option<V> {
        use Op::*;
        let mut locals = vec![U; c.n_slots];
        for (dst, v) in locals.iter_mut().take(c.n_params).zip(args) {
            *dst = v.clone()
        }
        if let Some(k) = c.arguments_slot {
            if depth == 0 {
                return None;
            }
            locals[k as usize] = self.local(Kind::Arguments, vec![], args.to_vec());
        }
        let name = |n: u32| c.names[n as usize].clone();
        let mut stack: Vec<V> = vec![];
        while pc < end {
            self.steps += 1;
            if self.steps.is_multiple_of(64) {
                poll(self.frame.i)?;
            }
            if self.steps > 3000 {
                return None;
            }
            let op = c.ops[pc];

            pc += 1;
            let v = match op {
                Const(k) => scalar(&c.consts[k as usize])?,
                Undef => U,
                LoadThis if depth > 0 => this.clone(),
                LoadLocal(k) if depth == 0 => {
                    if k == self.frame.counter {
                        Num(Number::Index)
                    } else {
                        self.input(Source::Slot(k))?
                    }
                }
                LoadLocal(k) => locals[k as usize].clone(),
                StoreLocal(k) if depth > 0 => {
                    locals[k as usize] = stack.pop()?;
                    continue;
                }
                LoadCap(n) if depth == 0 => self.input(Source::Capture(name(n)))?,
                LoadCap(n) | LoadName(n, _) | LoadNameForCall(n, _) => {
                    let context = ctx.as_ref()?;
                    let key = name(n);
                    if matches!(op, LoadNameForCall(..)) {
                        stack.push(U)
                    }
                    if let Some((_, v)) = context.captures.iter().rev().find(|(k, _)| k == &key) {
                        v.clone()
                    } else if depth == 1 && Some(&key) == self.plan.acc.as_ref() {
                        Text(vec![Part::Prefix])
                    } else if depth == 1 && self.frame.env.borrow().vars.contains_key(&key) {
                        self.input(Source::Capture(key))?
                    } else {
                        self.input(Source::Name(context.owner, key))?
                    }
                }
                StoreNameCached(n, _)
                    if depth == 1
                        && self.plan.acc.as_ref() == Some(&name(n))
                        && !self.stored
                        && pc + 1 == end =>
                {
                    let Text(mut parts) = stack.pop()? else {
                        return None;
                    };
                    if !matches!(parts.first(), Some(Part::Prefix)) {
                        return None;
                    }
                    parts.remove(0);
                    for part in parts {
                        if let (Some(Part::Literal(prev)), Part::Literal(s)) =
                            (self.arm.output.last_mut(), &part)
                        {
                            prev.push_str(s)
                        } else {
                            self.arm.output.push(part)
                        }
                    }
                    self.stored = true;
                    continue;
                }
                Dup => stack.last()?.clone(),
                Pop => {
                    stack.pop()?;
                    continue;
                }
                MakeClosure(k, u32::MAX) => {
                    let f = c.funcs[k as usize].clone();
                    if f.is_arrow || f.is_generator || f.is_async || f.is_method {
                        return None;
                    }
                    self.local(Kind::Function(f, ctx.clone()?), vec![], vec![])
                }
                MakeArray(k) => {
                    let items = stack.split_off(stack.len().checked_sub(k as usize)?);
                    self.local(Kind::Array, vec![], items)
                }
                MakeObject(start, count, template) if count == 0 || template != u32::MAX => {
                    let items = stack.split_off(stack.len().checked_sub(count as usize)?);
                    let fields = items
                        .into_iter()
                        .enumerate()
                        .map(|(j, v)| (name(start + j as u32), v))
                        .collect();
                    self.local(Kind::Plain, fields, vec![])
                }
                GetPropLocal(k, n, _) if depth > 0 => {
                    self.get(locals[k as usize].clone(), name(n))?
                }
                GetPropThis(n, _) if depth > 0 => self.get(this.clone(), name(n))?,
                GetProp(n, _) | GetMethod(n, _) => {
                    let obj = stack.pop()?;
                    if matches!(op, GetMethod(..)) {
                        stack.push(obj.clone())
                    }
                    self.get(obj, name(n))?
                }
                GetElem | GetElemLocal(_) => {
                    let key = stack.pop()?;
                    let obj = if let GetElemLocal(k) = op {
                        if depth == 0 {
                            return None;
                        }
                        locals[k as usize].clone()
                    } else {
                        stack.pop()?
                    };
                    match key {
                        Num(Number::Index) => {
                            let Obj(j) = obj else { return None };
                            self.array(j)?;
                            Row
                        }
                        Num(Number::Constant(n)) => self.get(obj, Rc::from(n.to_string()))?,
                        Str(s) => self.get(obj, Rc::from(s))?,
                        _ => return None,
                    }
                }
                SetProp(n, _) | SetPropDrop(n, _) | SetPropLocalDrop(_, n, _) if depth > 0 => {
                    let v = stack.pop()?;
                    let obj = if let SetPropLocalDrop(k, ..) = op {
                        locals[k as usize].clone()
                    } else {
                        stack.pop()?
                    };
                    self.set(obj, name(n), v.clone())?;
                    if !matches!(op, SetProp(..)) {
                        continue;
                    }
                    v
                }
                Call(k, _) | CallWithThis(k, _) => {
                    let args = stack.split_off(stack.len().checked_sub(k as usize)?);
                    let target = stack.pop()?;
                    let receiver = if matches!(op, CallWithThis(..)) {
                        stack.pop()?
                    } else {
                        U
                    };
                    self.call(target, receiver, &args, depth + 1)?
                }
                GenBin(k) if &*name(k) == "in" => {
                    let (Obj(id), Num(Number::Index)) = (stack.pop()?, stack.pop()?) else {
                        return None;
                    };
                    self.array(id)?;
                    Bool(true)
                }
                Typeof => Str(self.ty(&stack.pop()?)?.into()),
                Add => {
                    let b = stack.pop()?;
                    self.add(stack.pop()?, b)?
                }
                Sub | Mod | Le => {
                    let (Num(b), Num(a)) = (stack.pop()?, stack.pop()?) else {
                        return None;
                    };
                    if matches!(op, Le) {
                        let (Number::Constant(x), Number::Constant(y)) = (a, b) else {
                            return None;
                        };
                        Bool(x <= y)
                    } else {
                        self.math(a, b, matches!(op, Mod))?
                    }
                }
                StrictEq | StrictNotEq | EqEq | NotEq => {
                    let b = stack.pop()?;
                    self.eq(
                        stack.pop()?,
                        b,
                        matches!(op, StrictEq | StrictNotEq),
                        matches!(op, StrictNotEq | NotEq),
                    )?
                }
                Not => match stack.pop()? {
                    Compare(a, b, inv) => Compare(a, b, !inv),
                    v => Bool(!self.truth(&v)?),
                },
                Jump(t) | JumpIfFalse(t) | JumpIfTruePeek(t) | JumpIfFalsePeek(t) => {
                    let take = match op {
                        Jump(_) => true,
                        JumpIfFalse(_) => !self.truth(&stack.pop()?)?,
                        _ => self.truth(stack.last()?)? == matches!(op, JumpIfTruePeek(_)),
                    };
                    if take {
                        if (t as usize) < pc || t as usize > end {
                            return None;
                        }
                        pc = t as usize
                    }
                    continue;
                }
                Return if depth > 0 => return stack.pop(),
                ReturnUndef if depth > 0 => return Some(U),
                _ => return None,
            };
            stack.push(v)
        }
        (depth == 0 && stack.is_empty()).then_some(U)
    }
}
