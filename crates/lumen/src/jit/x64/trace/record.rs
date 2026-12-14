use super::*;
use emit::{Math, Node, Test};
struct Record<'a> {
    i: &'a Interp,
    entry: Option<output::Entry<'a>>,
    captured: FastMap<Rc<str>, V>,
    plan: Plan,
    objects: Vec<Gc>,
    fields: Vec<FastMap<Rc<str>, V>>,
    locals: Vec<(usize, Vec<(Rc<str>, V)>)>,
    nodes: Vec<Node>,
    values: Vec<f64>,
    unique: FastMap<Node, usize>,
    steps: usize,
    log: bool,
}
pub(super) fn compile(i: &Interp, c: &Chunk, this: &Value, args: &[Value]) -> Option<Box<Code>> {
    build(i, c, this, args, None)
}
pub(super) fn build(
    i: &Interp,
    c: &Chunk,
    this: &Value,
    args: &[Value],
    entry: Option<output::Entry<'_>>,
) -> Option<Box<Code>> {
    let log = std::env::var_os("LUMEN_JIT_TRACE_LOG").is_some();
    if log {
        eprintln!("trace {:?}", c.jit_slot_names());
    }
    let mut r = Record {
        i,
        entry,
        captured: Default::default(),
        plan: Plan {
            output: entry.map(|e| e.output),
            stores: vec![],
            reads: vec![],
            pins: vec![],
            inherited: vec![],
            global: None,
            receiver_write: None,
            argc: args.len(),
        },
        objects: vec![i.global.clone()],
        fields: vec![Default::default()],
        locals: vec![],
        nodes: vec![],
        values: vec![],
        unique: Default::default(),
        steps: 0,
        log,
    };
    if r.input(Source::This, this.clone())? != V::Obj(1) {
        return None;
    }
    let args = args
        .iter()
        .enumerate()
        .map(|(j, v)| r.input(Source::Arg(j), v.clone()))
        .collect::<Option<Vec<_>>>()?;
    let result = r.eval(c, V::Obj(1), &args, 0)?;
    if entry.is_some() {
        if result != V::Obj(1)
            || r.plan.stores.is_empty()
            || r.plan.receiver_write.is_some()
            || r.plan.global.is_some()
        {
            return None;
        }
    } else {
        result.scalar(&r.values)?;
    }
    let roots = [
        result.num(),
        r.plan.global.as_ref().map(|(_, n)| *n),
        r.plan.receiver_write.as_ref().and_then(|(_, v)| v.num()),
    ];
    if roots.iter().all(Option::is_none) && r.plan.stores.is_empty() {
        return None;
    }
    let bytes = emit::generate(
        &r.nodes,
        roots
            .into_iter()
            .flatten()
            .chain(r.plan.stores.iter().copied()),
    )?;
    // Retain only literal constants. Each entry supplies its own inputs and
    // recomputes all live intermediate values.
    for (x, node) in r.values.iter_mut().zip(&r.nodes) {
        if !matches!(node, Node::Const(_)) {
            *x = 0.;
        }
    }
    if log {
        eprintln!(
            "trace steps={} nodes={} bytes={}",
            r.steps,
            r.nodes.len(),
            bytes.len()
        )
    }
    let mem = unsafe { sys::alloc_exec(bytes.as_ptr(), bytes.len()) };
    if mem.is_null() {
        return None;
    }
    Some(Box::new(Code {
        plan: r.plan,
        mem,
        len: bytes.len(),
        data: RefCell::new(r.values),
        result,
    }))
}
impl Record<'_> {
    fn push(&mut self, n: Node, x: f64) -> usize {
        let j = self.nodes.len();
        self.nodes.push(n);
        self.values.push(x);
        j
    }
    fn intern(&mut self, n: Node, x: f64) -> usize {
        if let Some(&k) = self.unique.get(&n) {
            return k;
        }
        let k = self.push(n, x);
        self.unique.insert(n, k);
        k
    }
    fn constant(&mut self, x: f64) -> usize {
        self.intern(Node::Const(x.to_bits()), x)
    }
    fn fixed(&self, k: usize) -> bool {
        matches!(self.nodes[k], Node::Const(_))
    }
    fn math(&mut self, op: Math, a: usize, b: usize) -> V {
        let x = op.eval(self.values[a], self.values[b]);
        V::Num(if self.fixed(a) && self.fixed(b) {
            self.constant(x)
        } else {
            self.intern(Node::Calc(op, a, b), x)
        })
    }
    fn check(&mut self, op: Test, a: usize, b: usize) -> bool {
        let x = self.values[a];
        let y = self.values[b];
        let yes = match op {
            Test::Lt => x < y,
            Test::Le => x <= y,
            Test::Eq => x == y,
            Test::Truthy => x != 0. && !x.is_nan(),
        };
        if !self.fixed(a) || !self.fixed(b) {
            self.intern(Node::Guard(op, a, b, yes), 0.);
        }
        yes
    }
    fn truth(&mut self, v: V) -> Option<bool> {
        Some(match v {
            V::U | V::Null => false,
            V::Bool(b) => b,
            V::Num(a) => {
                let z = self.constant(0.);
                self.check(Test::Truthy, a, z)
            }
            V::Str => return None,
            _ => true,
        })
    }
    fn input(&mut self, src: Source, v: Value) -> Option<V> {
        if self.plan.reads.len() > 2048 {
            return None;
        }
        let expect = match v {
            Value::Undefined => V::U,
            Value::Null => V::Null,
            Value::Bool(b) => V::Bool(b),
            Value::Str(_) => V::Str,
            Value::Num(x) => V::Num(self.push(Node::Input, x)),
            Value::Obj(o) => {
                let id = if let Some(k) = self.objects.iter().position(|a| Rc::ptr_eq(a, &o)) {
                    if k == 0 {
                        return None;
                    }
                    k
                } else {
                    if !plain(self.i, &o) || self.objects.len() >= 256 {
                        return None;
                    }
                    self.objects.push(o);
                    self.fields.push(Default::default());
                    self.objects.len() - 1
                };
                V::Obj(id)
            }
            _ => return None,
        };
        self.plan.reads.push(Read { src, expect });
        Some(expect)
    }
    fn field(&mut self, v: V, key: &str) -> Option<V> {
        // The output may have aliases. Indexed reads must see pending
        // stores, so only its unchanged length is readable.
        if v == V::Obj(1) && self.entry.is_some() && key != "length" {
            return None;
        }
        let j = match v {
            V::Local(k) => {
                let (proto, fields) = &self.locals[k];
                if let Some((_, x)) = fields.iter().find(|(n, _)| n.as_ref() == key) {
                    return Some(*x);
                }
                *proto
            }
            V::Obj(j) => j,
            _ => return None,
        };
        if let Some(&x) = self.fields[j].get(key) {
            return Some(x);
        }
        if matches!(key, "arguments" | "caller" | "__proto__")
            || Interp::is_sym_key(key)
            || Interp::is_private_key(key)
        {
            return None;
        }
        let val = lookup(self.i, &self.objects[j], key, false, &self.objects[1])?;
        let name = Rc::from(key);
        let x = self.input(Source::Field(j, Rc::clone(&name)), val)?;
        self.fields[j].insert(name, x);
        Some(x)
    }
    fn put(&mut self, v: V, key: &str, x: V) -> Option<()> {
        if matches!(key, "arguments" | "caller" | "__proto__")
            || Interp::is_sym_key(key)
            || Interp::is_private_key(key)
            || crate::value::canonical_index(key).is_some()
        {
            return None;
        }
        match v {
            V::Obj(1)
                if self
                    .plan
                    .receiver_write
                    .as_ref()
                    .is_none_or(|(k, _)| k.as_ref() == key) =>
            {
                x.scalar(&self.values)?;
                self.plan.receiver_write = Some((Rc::from(key), x));
                self.fields[1].insert(Rc::from(key), x);
            }
            V::Local(k) => {
                let (proto, fields) = &mut self.locals[k];
                if let Some((_, old)) = fields.iter_mut().find(|(n, _)| n.as_ref() == key) {
                    *old = x;
                    return Some(());
                }
                if *proto == 1 {
                    return None;
                }
                if !self
                    .plan
                    .inherited
                    .iter()
                    .any(|(j, n)| j == proto && n.as_ref() == key)
                {
                    if self.plan.inherited.len() >= 512 {
                        return None;
                    }
                    self.plan.inherited.push((*proto, Rc::from(key)));
                }
                fields.push((Rc::from(key), x));
            }
            _ => return None,
        }
        Some(())
    }
    fn pin(&mut self, j: usize) {
        if !self.plan.pins.iter().any(|(k, _)| *k == j) {
            self.plan.pins.push((j, Rc::downgrade(&self.objects[j])));
        }
    }
    fn call(&mut self, f: V, recv: V, args: &[V], new: bool, d: u32) -> Option<V> {
        if d > DEPTH {
            return None;
        }
        let j = f.obj()?;
        self.pin(j);
        let o = self.objects[j].clone();
        let b = o.borrow();
        match &b.call {
            Callable::Native(fun) if !new => {
                let addr = *fun as usize;
                let a = args.first()?.num()?;
                if addr == builtins::nf_math_sqrt as *const () as usize {
                    return Some(self.math(Math::Sqrt, a, a));
                }
                if addr == builtins::nf_math_floor as *const () as usize {
                    return Some(self.math(Math::Floor, a, a));
                }
                let b = args.get(1)?.num()?;
                if addr == builtins::nf_math_pow as *const () as usize {
                    return Some(self.math(Math::Pow, a, b));
                }
                if addr == builtins::nf_math_max as *const () as usize && args.len() == 2 {
                    return Some(self.math(Math::Max, a, b));
                }
                None
            }
            Callable::User(u) if !u.func.is_arrow && !u.func.is_async && !u.func.is_generator => {
                let c = u.func.code.get()?.as_ref()?;
                if new {
                    if !self.i.value_is_constructor(&Value::Obj(o.clone()))
                        || self.locals.len() >= 100000
                    {
                        return None;
                    }
                    let proto = self.field(f, "prototype")?.obj()?;
                    if proto == 1 {
                        return None;
                    }
                    let obj = V::Local(self.locals.len());
                    self.locals.push((proto, vec![]));
                    if let Some((init, _, _)) = c.jit_arguments_apply_forwarder() {
                        let func = self.field(obj, init)?;
                        let apply = self.field(func, "apply")?.obj()?;
                        self.pin(apply);
                        if !matches!(self.objects[apply].borrow().call,Callable::Native(a) if a as usize==builtins::nf_function_apply as *const () as usize)
                        {
                            return None;
                        }
                        self.call(func, obj, args, false, d + 1)?;
                    } else {
                        if !Rc::ptr_eq(&u.env, &self.i.global_env)
                            || self.eval(c, obj, args, d)? != V::U
                        {
                            return None;
                        }
                    }
                    Some(obj)
                } else {
                    if !Rc::ptr_eq(&u.env, &self.i.global_env)
                        || !matches!(recv, V::Obj(_) | V::Local(_))
                    {
                        return None;
                    }
                    self.eval(c, recv, args, d)
                }
            }
            _ => None,
        }
    }
    fn eval(&mut self, c: &Chunk, this: V, args: &[V], d: u32) -> Option<V> {
        let r = self.execute(c, this, args, d);
        if r.is_none() && self.log {
            eprintln!("trace miss {:?} step {}", c.jit_slot_names(), self.steps)
        }
        r
    }
    fn execute(&mut self, c: &Chunk, this: V, args: &[V], d: u32) -> Option<V> {
        use Op::*;
        if !c.jit_no_activation() || !c.jit_var_force_resets().is_empty() || c.jit_frame().1 > 64 {
            return None;
        }
        let mut l = [V::U; 64];
        let entry = self.entry.filter(|_| d == 0);
        let count = if entry.is_some() {
            args.len()
        } else {
            c.jit_frame().0
        };
        for (dst, v) in l.iter_mut().take(count).zip(args) {
            *dst = *v
        }
        let mut s = Vec::with_capacity(12);
        let mut pc = entry.map_or(0, |e| e.head);
        loop {
            let op = *c.jit_ops().get(pc)?;
            self.steps += 1;
            if self.steps > 6000000 || self.nodes.len() > 350000 || s.len() > 64 {
                return None;
            }
            pc += 1;
            match op {
                Const(k) => s.push(match c.graph_const(k) {
                    Value::Null => V::Null,
                    Value::Bool(b) => V::Bool(*b),
                    Value::Num(n) => V::Num(self.constant(*n)),
                    Value::Str(_) => V::Str,
                    _ => return None,
                }),
                Undef => s.push(V::U),
                LoadThis if entry.is_some() => return None,
                // Record the ordinary call with the actual callable. This
                // path has its own identity guards and needs no inline IC.
                InlineGuard(_, miss) => pc = miss as usize,
                LoadThis => s.push(this),
                LoadLocal(j) => s.push(l[j as usize]),
                StoreLocal(j) => l[j as usize] = s.pop()?,
                UpdateLocal(j, UpdKind::IncDiscard | UpdKind::PostInc) => {
                    if matches!(op, UpdateLocal(_, UpdKind::PostInc)) {
                        s.push(l[j as usize])
                    }
                    let one = self.constant(1.);
                    l[j as usize] = self.math(Math::Add, l[j as usize].num()?, one)
                }
                Pop => {
                    s.pop()?;
                }
                Dup => s.push(*s.last()?),
                LoadName(n, _) if entry.is_some() => {
                    let key = c.jit_name(n);
                    if let Some(&v) = self.captured.get(key) {
                        s.push(v)
                    } else {
                        let val = output::captured(self.i, entry?.scope, key)?;
                        let v = self.input(Source::Captured(Rc::from(key)), val)?;
                        self.captured.insert(Rc::from(key), v);
                        s.push(v);
                    }
                }
                SetElemLocalDrop(j) if entry.is_some() && l[j as usize] == V::Obj(1) => {
                    let value = s.pop()?.num()?;
                    let idx = s.pop()?.num()?;
                    if self.plan.stores.len() >= 65536 {
                        return None;
                    }
                    let next = self.constant(self.plan.stores.len() as f64);
                    if !self.check(Test::Eq, idx, next) {
                        return None;
                    }
                    self.plan.stores.push(value)
                }
                LoadName(n, _) => s.push(self.field(V::Obj(0), c.jit_name(n))?),
                StoreNameCached(n, _) => {
                    let key = c.jit_name(n);
                    if key.is_empty()
                        || key == "__proto__"
                        || self
                            .plan
                            .global
                            .as_ref()
                            .is_some_and(|(k, _)| k.as_ref() != key)
                    {
                        return None;
                    }
                    let x = s.pop()?.num()?;
                    self.plan.global = Some((Rc::from(key), x));
                    self.fields[0].insert(Rc::from(key), V::Num(x));
                }
                GetProp(n, _) | GetMethod(n, _) | GetPropThis(n, _) | GetPropLocal(_, n, _) => {
                    let recv = match op {
                        GetPropThis(..) => this,
                        GetPropLocal(j, ..) => l[j as usize],
                        GetMethod(..) => *s.last()?,
                        _ => s.pop()?,
                    };
                    s.push(self.field(recv, c.jit_name(n))?)
                }
                GetElem | GetElemLocal(_) => {
                    let k = s.pop()?.num()?;
                    if !self.fixed(k) {
                        return None;
                    }
                    let idx = self.values[k];
                    if idx != idx as u32 as f64 {
                        return None;
                    }
                    let recv = match op {
                        GetElemLocal(j) => l[j as usize],
                        _ => s.pop()?,
                    };
                    s.push(self.field(recv, &(idx as u32).to_string())?)
                }
                SetPropDrop(n, _) | SetPropLocalDrop(_, n, _) | SetPropThisDrop(n, _) => {
                    let x = s.pop()?;
                    let recv = match op {
                        SetPropThisDrop(..) => this,
                        SetPropLocalDrop(j, ..) => l[j as usize],
                        _ => s.pop()?,
                    };
                    self.put(recv, c.jit_name(n), x)?
                }
                CallWithThis(count, _) | New(count, _) => {
                    let new = matches!(op, New(..));
                    let start = s.len().checked_sub(count as usize)?;
                    if start < 1 + usize::from(!new) {
                        return None;
                    }
                    let f = s[start - 1];
                    let recv = if new { V::U } else { s[start - 2] };
                    let result = self.call(f, recv, &s[start..], new, d + 1)?;
                    s.truncate(start - 1 - usize::from(!new));
                    s.push(result)
                }
                Add | Sub | Mul | Div | Mod | Shr | Lt | Le | Gt | Ge => {
                    let b = s.pop()?.num()?;
                    let a = s.pop()?.num()?;
                    s.push(match op {
                        Lt => V::Bool(self.check(Test::Lt, a, b)),
                        Le => V::Bool(self.check(Test::Le, a, b)),
                        Gt => V::Bool(self.check(Test::Lt, b, a)),
                        Ge => V::Bool(self.check(Test::Le, b, a)),
                        _ => self.math(
                            match op {
                                Add => Math::Add,
                                Sub => Math::Sub,
                                Mul => Math::Mul,
                                Div => Math::Div,
                                Mod => Math::Mod,
                                _ => Math::Shr,
                            },
                            a,
                            b,
                        ),
                    })
                }
                EqEq | StrictEq | NotEq | StrictNotEq => {
                    let b = s.pop()?;
                    let a = s.pop()?;
                    let eq = match (a, b) {
                        (V::Num(a), V::Num(b)) => self.check(Test::Eq, a, b),
                        (V::U, V::Null) | (V::Null, V::U) => matches!(op, EqEq | NotEq),
                        (V::Str, V::Str) => return None,
                        _ if matches!(op, StrictEq | StrictNotEq)
                            || matches!(a, V::U | V::Null)
                            || matches!(b, V::U | V::Null)
                            || matches!(
                                (a, b),
                                (V::Obj(_) | V::Local(_), V::Obj(_) | V::Local(_))
                                    | (V::Bool(_), V::Bool(_))
                            ) =>
                        {
                            a == b
                        }
                        _ => return None,
                    };
                    s.push(V::Bool(eq ^ matches!(op, NotEq | StrictNotEq)))
                }
                Neg => {
                    let a = s.pop()?.num()?;
                    s.push(self.math(Math::Neg, a, a))
                }
                Not => {
                    let v = s.pop()?;
                    s.push(V::Bool(!self.truth(v)?))
                }
                Jump(t) => pc = t as usize,
                JumpIfFalse(t) | JumpIfFalsePeek(t) | JumpIfTruePeek(t) => {
                    let v = if matches!(op, JumpIfFalse(_)) {
                        s.pop()?
                    } else {
                        *s.last()?
                    };
                    if self.truth(v)? == matches!(op, JumpIfTruePeek(_)) {
                        pc = t as usize
                    }
                }
                Return => return s.pop(),
                ReturnUndef => return Some(V::U),
                _ => {
                    if self.log {
                        eprintln!("unsupported {op:?}")
                    }
                    return None;
                }
            }
        }
    }
}
