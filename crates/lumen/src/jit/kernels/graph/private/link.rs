use super::*;

enum Source {
    Binding(Weak<RefCell<Scope>>),
    Property(Pin),
}
enum Expected {
    Object(Pin),
    Immediate(i64),
}
pub(super) struct Dependency {
    source: Source,
    name: Rc<str>,
    expected: Expected,
    writable: bool,
}

fn property(i: &Interp, mut o: Gc, name: &str) -> Option<(Value, bool)> {
    for _ in 0..8 {
        if !ordinary(i, &o)
            && !(Rc::ptr_eq(&o, &i.string_proto) && i.ordinary_get_ptr(Rc::as_ptr(&o) as usize))
        {
            return None;
        }
        let parent = {
            let b = o.try_borrow().ok()?;
            if let Some(p) = b.props.get(name) {
                if p.accessor() {
                    return None;
                }
                return Some((p.value(), p.writable()));
            }
            b.proto.clone()
        };
        match parent {
            Some(p) => o = p,
            None => return Some((Value::Undefined, true)),
        }
    }
    None
}
impl Source {
    fn read(&self, i: &Interp, name: &str) -> Option<(Value, bool)> {
        match self {
            Self::Property(p) => property(i, p.upgrade()?, name),
            Self::Binding(e) => {
                let mut env = e.upgrade()?;
                loop {
                    let parent = {
                        let b = env.try_borrow().ok()?;
                        if b.under_with {
                            return None;
                        }
                        if let Some(binding) = b.vars.get(name) {
                            if !binding.initialized || binding.import_ref.is_some() {
                                return None;
                            }
                            return Some((binding.value.clone(), false));
                        }
                        if Rc::ptr_eq(&env, &i.global_env) {
                            let global = i.global.try_borrow().ok()?;
                            let p = global.props.get(name)?;
                            if p.accessor() || !i.ordinary_get_ptr(Rc::as_ptr(&i.global) as usize) {
                                return None;
                            }
                            return Some((p.value(), false));
                        }
                        b.parent.clone()?
                    };
                    env = parent
                }
            }
        }
    }
}
impl Dependency {
    pub fn valid(&self, i: &Interp) -> bool {
        let Some((v, w)) = self.source.read(i, &self.name) else {
            return false;
        };
        if w != self.writable {
            return false;
        }
        match (&self.expected, v) {
            (Expected::Object(p), Value::Obj(o)) => p.as_ptr() == Rc::as_ptr(&o) && ordinary(i, &o),
            (Expected::Immediate(k), v) => immediate(&v) == Some(*k),
            _ => false,
        }
    }
}
#[derive(Clone)]
pub(super) enum Body {
    Js(Rc<Chunk>),
    Push,
    CodeUnit,
    String,
}
pub(super) struct FunctionInfo {
    pub body: Body,
    obj: Option<Gc>,
    env: Env,
    pub parent: Option<usize>,
    pub caps: Vec<(Rc<str>, Option<u16>)>,
    pub nested: FastMap<u32, usize>,
    pub bindings: FastMap<Rc<str>, i64>,
    pub constructor: Option<usize>,
    pub props: FastMap<Rc<str>, i64>,
}
impl FunctionInfo {
    fn new(body: Body, obj: Option<Gc>, env: Env, parent: Option<usize>) -> Self {
        Self {
            body,
            obj,
            env,
            parent,
            caps: vec![],
            nested: Default::default(),
            bindings: Default::default(),
            constructor: None,
            props: Default::default(),
        }
    }
    pub fn cap(&self, key: &str) -> Option<usize> {
        self.caps.iter().position(|(k, _)| k.as_ref() == key)
    }
}
pub(super) struct Class {
    proto: Gc,
    pub props: FastMap<Rc<str>, i64>,
}
pub(super) struct Model {
    pub funcs: Vec<FunctionInfo>,
    pub fields: Vec<Rc<str>>,
    keys: Vec<Rc<str>>,
    pub classes: Vec<Class>,
    pub deps: Vec<Dependency>,
    pub data: Vec<u64>,
    pub methods: Vec<(i64, Rc<str>, i64)>,
}
fn key(s: &str) -> bool {
    !matches!(s, "arguments" | "caller" | "__proto__" | "prototype")
        && !Interp::is_sym_key(s)
        && !Interp::is_private_key(s)
        && crate::value::canonical_index(s).is_none()
}
fn compile(f: &Function) -> Option<Rc<Chunk>> {
    if f.is_generator || f.is_async || f.is_arrow {
        return None;
    }
    match f.code.get() {
        Some(code) => code.clone(),
        None => crate::bytecode::compile(f),
    }
}
impl Model {
    pub fn field(&self, name: &str) -> Option<i32> {
        self.fields
            .iter()
            .position(|k| k.as_ref() == name)
            .map(|x| 8 + 8 * x as i32)
    }
    fn dep(&mut self, i: &Interp, source: Source, name: &str) -> Option<(Value, bool)> {
        let (v, w) = source.read(i, name)?;
        let expected = match &v {
            Value::Obj(o) if ordinary(i, o) => Expected::Object(Rc::downgrade(o)),
            _ => Expected::Immediate(immediate(&v)?),
        };
        self.deps.push(Dependency {
            source,
            name: Rc::from(name),
            expected,
            writable: w,
        });
        Some((v, w))
    }
    fn value(&mut self, i: &Interp, v: Value) -> Option<i64> {
        let Value::Obj(o) = v else {
            return immediate(&v);
        };
        if let Some(j) = self
            .funcs
            .iter()
            .position(|f| f.obj.as_ref().is_some_and(|x| Rc::ptr_eq(&o, x)))
        {
            return Some(function(j));
        }
        if self.funcs.len() >= 64 || !ordinary(i, &o) {
            return None;
        }
        let (body, env) = match &o.borrow().call {
            Callable::User(u) if !u.env.borrow().under_with => {
                (Body::Js(compile(&u.func)?), u.env.clone())
            }
            Callable::Native(f) => {
                let addr = *f as usize;
                let b = if addr == builtins::nf_array_push as *const () as usize {
                    Body::Push
                } else if addr == builtins::nf_char_code_at as *const () as usize {
                    Body::CodeUnit
                } else if addr == builtins::nf_string_ctor as *const () as usize {
                    Body::String
                } else {
                    return None;
                };
                (b, i.global_env.clone())
            }
            _ => return None,
        };
        let j = self.funcs.len();
        self.funcs.push(FunctionInfo::new(body, Some(o), env, None));
        Some(function(j))
    }
    fn scan(&mut self, i: &Interp, j: usize) -> Option<()> {
        let Body::Js(c) = self.funcs[j].body.clone() else {
            return Some(());
        };
        let (caps, inner) = c.private_inputs()?;
        let parent = self.funcs[j].parent;
        let env = self.funcs[j].env.clone();
        if c.jit_frame().1 > 96
            || c.jit_ops().len() > 640
            || caps.len() > 32
            || parent.is_some() && (c.uses_this() || !caps.is_empty())
        {
            return None;
        }
        for init in caps {
            let (name, arg) = match init {
                CapInit::Param(k, n) => (n, Some(*k)),
                CapInit::Var(n) => (n, None),
                _ => return None,
            };
            if self.funcs[j].cap(name).is_some() {
                return None;
            }
            self.funcs[j].caps.push((name.clone(), arg))
        }
        for &op in c.jit_ops() {
            let (n, count, write) = match op {
                Op::MakeClosure(idx, _) => {
                    if parent.is_some() || self.funcs.len() >= 64 {
                        return None;
                    }
                    let f = inner.get(idx as usize)?;
                    if f.is_fn_expr && f.name.is_some() {
                        return None;
                    }
                    let id = self.funcs.len();
                    self.funcs.push(FunctionInfo::new(
                        Body::Js(compile(f)?),
                        None,
                        env.clone(),
                        Some(j),
                    ));
                    self.funcs[j].nested.insert(idx, id);
                    continue;
                }
                Op::LoadName(n, _) | Op::LoadNameForCall(n, _) => {
                    let name = c.jit_name(n);
                    if self.funcs[j].cap(name).is_some()
                        || parent.is_some_and(|p| self.funcs[p].cap(name).is_some())
                        || self.funcs[j].bindings.contains_key(name)
                    {
                        continue;
                    }
                    let v = self
                        .dep(i, Source::Binding(Rc::downgrade(&env)), name)
                        .and_then(|(v, _)| self.value(i, v))
                        .unwrap_or(MISS);
                    self.funcs[j].bindings.insert(Rc::from(name), v);
                    continue;
                }
                Op::GetProp(n, _)
                | Op::GetMethod(n, _)
                | Op::GetPropThis(n, _)
                | Op::GetPropLocal(_, n, _) => (n, 1, false),
                Op::AppendProp(n, _)
                | Op::SetProp(n, _)
                | Op::SetPropDrop(n, _)
                | Op::SetPropLocalDrop(_, n, _)
                | Op::SetPropThisDrop(n, _) => (n, 1, true),
                Op::MakeObject(n, len, _) => (n, u32::from(len), true),
                _ => continue,
            };
            for k in n..n + count {
                let name = c.jit_name(k);
                if !key(name) || (write && name == "length") {
                    return None;
                }
                if !self.keys.iter().any(|x| x.as_ref() == name) {
                    self.keys.push(Rc::from(name))
                }
                if write && self.field(name).is_none() {
                    self.fields.push(Rc::from(name))
                }
            }
        }
        if let Some(o) = self.funcs[j].obj.clone() {
            if i.value_is_constructor(&Value::Obj(o.clone())) {
                if let Some((Value::Obj(p), _)) =
                    self.dep(i, Source::Property(Rc::downgrade(&o)), "prototype")
                {
                    if ordinary(i, &p) {
                        let k = self.classes.len();
                        self.classes.push(Class {
                            proto: p,
                            props: Default::default(),
                        });
                        self.funcs[j].constructor = Some(k);
                    }
                }
            }
        }
        Some(())
    }
    pub fn build(i: &Interp, c: &Rc<Chunk>, env: &Env) -> Option<Self> {
        let mut m = Self {
            funcs: vec![FunctionInfo::new(
                Body::Js(c.clone()),
                None,
                env.clone(),
                None,
            )],
            classes: vec![Class {
                proto: i.object_proto.clone(),
                props: Default::default(),
            }],
            keys: vec![],
            fields: vec![],
            deps: vec![],
            methods: vec![],
            data: vec![0; 3],
        };
        let mut scanned = 0;
        let mut intrinsics = 0;
        while scanned < m.funcs.len() {
            while scanned < m.funcs.len() {
                m.scan(i, scanned)?;
                scanned += 1;
            }
            if m.fields.len() > 24 || m.keys.len() > 48 {
                return None;
            }
            let keys = m.keys.clone();
            for name in &keys[intrinsics..] {
                if &**name == "length" {
                    continue;
                }
                for (tag, proto) in [(ARRAY, &i.array_proto), (STRING, &i.string_proto)] {
                    if let Some((v, _)) = m.dep(i, Source::Property(Rc::downgrade(proto)), name) {
                        if let Some(x) = m.value(i, v).filter(|x| *x >= FUNCTION) {
                            m.methods.push((tag, name.clone(), x))
                        }
                    }
                }
            }
            intrinsics = keys.len();
            for k in 0..m.classes.len() {
                let p = Rc::downgrade(&m.classes[k].proto);
                for name in &keys {
                    if m.classes[k].props.contains_key(name) {
                        continue;
                    }
                    let v = if let Some((v, w)) = m.dep(i, Source::Property(p.clone()), name) {
                        if !w && m.field(name).is_some() {
                            return None;
                        }
                        m.value(i, v).unwrap_or(MISS)
                    } else {
                        MISS
                    };
                    m.classes[k].props.insert(name.clone(), v);
                }
            }
            for j in 0..m.funcs.len() {
                let Some(o) = m.funcs[j].obj.clone() else {
                    continue;
                };
                for name in &keys {
                    if m.funcs[j].props.contains_key(name) || o.borrow().props.get(name).is_none() {
                        continue;
                    }
                    let x = m
                        .dep(i, Source::Property(Rc::downgrade(&o)), name)
                        .and_then(|(v, _)| m.value(i, v))
                        .unwrap_or(MISS);
                    m.funcs[j].props.insert(name.clone(), x);
                }
            }
        }
        for cl in &m.classes {
            if m.fields.iter().any(|name| {
                cl.props[name] == MISS
                    || !property(i, cl.proto.clone(), name).is_some_and(|(_, w)| w)
            }) {
                return None;
            }
        }
        Some(m)
    }
}
