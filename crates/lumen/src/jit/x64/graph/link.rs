//! Link property names across ordinary objects. Each dependency is checked
//! at entry; missing paths lead to native side exits, never guessed values.
use super::*;
use crate::builtins;

#[derive(Clone)]
pub(super) enum Body {
    Js(Rc<Chunk>),
    State(Rc<Chunk>),
    String,
    Factory,
    Array,
    Push,
    Pop,
    Call,
}
pub(super) struct Model {
    pub persistent: bool,
    pub owner: Option<usize>,
    pub lexical: Vec<usize>,
    pub record_class: Option<usize>,
    pub literal_class: Option<i32>,
    pub objects: Vec<Gc>,
    pub guards: Vec<Guard>,
    pub globals: FastMap<Rc<str>, i32>,
    pub fields: Vec<Rc<str>>,
    pub output: Option<Rc<str>>,
    pub arena: Vec<i32>,
    pub props: Vec<Rc<str>>,
    pub bodies: Vec<Option<Body>>,
    pub constructors: FastMap<i32, i32>,
    pub array: i32,
    pub size: i32,
}

pub(super) fn eligible(c: &Chunk) -> bool {
    c.jit_no_activation()
        && c.jit_var_force_resets().is_empty()
        && c.jit_frame().0 <= c.jit_frame().1
        && c.jit_frame().1 <= 64
        && c.jit_ops().len() <= 512
}
fn body(i: &Interp, o: &Gc, persistent: bool) -> Option<Body> {
    match &o.borrow().call {
        Callable::User(u)
            if Rc::ptr_eq(&u.env, &i.global_env)
                && !u.func.is_arrow
                && !u.func.is_async
                && !u.func.is_generator =>
        {
            let c = u.func.code.get()?.as_ref()?;
            if persistent && crate::bytecode::literal_factory::candidate(c.jit_ops()) {
                return Some(Body::Factory);
            }
            eligible(c).then(|| Body::Js(c.clone()))
        }
        Callable::User(u)
            if persistent
                && !u.func.is_arrow
                && !u.func.is_async
                && !u.func.is_generator
                && !u.env.borrow().under_with =>
        {
            let c = u.func.code.get()?.as_ref()?;
            if !eligible(c) {
                return None;
            }
            if !c.uses_this()
                && c.jit_frame() == (0, 0)
                && c.jit_ops()
                    .iter()
                    .any(|op| matches!(op, Op::StoreNameCached(..)))
            {
                Some(Body::State(c.clone()))
            } else {
                Some(Body::Js(c.clone()))
            }
        }
        Callable::Native(f) => {
            let addr = *f as usize;
            if persistent {
                return (addr == builtins::nf_string_ctor as *const () as usize)
                    .then_some(Body::String);
            }
            if addr == builtins::nf_array_ctor as *const () as usize {
                Some(Body::Array)
            } else if addr == builtins::nf_array_push as *const () as usize {
                Some(Body::Push)
            } else if addr == builtins::nf_array_pop as *const () as usize {
                Some(Body::Pop)
            } else if addr == builtins::nf_function_call as *const () as usize {
                Some(Body::Call)
            } else {
                None
            }
        }
        _ => None,
    }
}
fn key(n: &str) -> bool {
    !matches!(n, "arguments" | "caller" | "__proto__")
        && !Interp::is_sym_key(n)
        && !Interp::is_private_key(n)
        && crate::value::canonical_index(n).is_none()
}
pub(super) fn id(index: usize) -> i32 {
    REF + STRIDE * index as i32
}

impl Model {
    fn field_name(&mut self, name: &str) -> Option<()> {
        if !key(name) || name == "prototype" {
            return None;
        }
        if !self.field(name) {
            self.fields.push(Rc::from(name))
        }
        if !self.props.iter().any(|k| &**k == name) {
            self.props.push(Rc::from(name))
        }
        (self.fields.len() <= 8).then_some(())
    }
    fn scan(&mut self, c: &Chunk) -> Option<()> {
        for &op in c.jit_ops() {
            let (index, write) = match op {
                Op::MakeObject(first, count, _) if self.persistent => {
                    for k in first..first + u32::from(count) {
                        self.field_name(c.jit_name(k))?
                    }
                    continue;
                }
                Op::StoreNameCached(n, _) => {
                    let name = c.jit_name(n);
                    if !key(name) || self.output.as_ref().is_some_and(|x| x.as_ref() != name) {
                        return None;
                    }
                    self.output = Some(Rc::from(name));
                    self.globals.insert(Rc::from(name), MISS);
                    continue;
                }
                Op::LoadName(n, _) | Op::LoadNameForCall(n, _) => {
                    let name = c.jit_name(n);
                    if !key(name) {
                        return None;
                    }
                    self.globals.insert(Rc::from(name), MISS);
                    continue;
                }
                Op::GetProp(n, _)
                | Op::GetPropLocal(_, n, _)
                | Op::GetMethod(n, _)
                | Op::GetPropThis(n, _) => (n, false),
                Op::SetProp(n, _)
                | Op::SetPropDrop(n, _)
                | Op::SetPropLocalDrop(_, n, _)
                | Op::SetPropThisDrop(n, _)
                | Op::UpdateProp(n, _, _) => (n, true),
                _ => continue,
            };
            let name = c.jit_name(index);
            if !key(name) {
                return None;
            }
            if write && !self.fields.iter().any(|k| k.as_ref() == name) {
                self.fields.push(Rc::from(name))
            }
            if !self.props.iter().any(|k| k.as_ref() == name) {
                self.props.push(Rc::from(name))
            }
        }
        Some(())
    }
    fn index(&self, o: &Gc) -> Option<usize> {
        self.objects.iter().position(|other| Rc::ptr_eq(other, o))
    }
    fn add(&mut self, i: &Interp, o: Gc) -> Option<()> {
        if self.index(&o).is_some() {
            return Some(());
        }
        if self.objects.len() >= 240 || !ordinary(i, &o) {
            return None;
        }
        let b = o.borrow();
        self.guards.push(Guard {
            object: Rc::downgrade(&o),
            parent: b.proto.as_ref().map(Rc::downgrade),
            shape: b.props.shape(),
            reads: vec![],
        });
        let parent = b.proto.clone();
        drop(b);
        let target = body(i, &o, self.persistent);
        if matches!(target, Some(Body::Js(_)))
            && matches!(&o.borrow().call,Callable::User(u) if !Rc::ptr_eq(&u.env,&i.global_env))
        {
            self.lexical.push(self.objects.len());
        }
        self.bodies.push(target.clone());
        self.objects.push(o);
        if let Some(Body::Js(c)) = target {
            self.scan(&c)?
        }
        if let Some(p) = parent {
            if Rc::ptr_eq(&p, &i.global) {
                return None;
            }
            self.add(i, p)?
        }
        Some(())
    }
    pub fn offset(&self, name: &str) -> Option<i32> {
        let k = self.props.iter().position(|key| key.as_ref() == name)?;
        Some(HEADER + k as i32 * 4)
    }
    pub fn global_field(&self, global: &str, key: &str) -> Option<i32> {
        let off = *self.globals.get(global)?;
        if off == MISS || key == "length" {
            return None;
        }
        let obj = self.arena[off as usize / 4];
        if !(REF..FRESH).contains(&obj) {
            return None;
        }
        Some(obj - REF + self.offset(key)?)
    }
    pub fn field(&self, name: &str) -> bool {
        self.fields.iter().any(|key| key.as_ref() == name)
    }
    pub fn resolve(&self, obj: usize, name: &str) -> i32 {
        self.offset(name)
            .map(|off| self.arena[(obj * STRIDE as usize + off as usize) / 4])
            .unwrap_or(MISS)
    }
    pub(super) fn path(&self, mut n: usize, name: &str) -> Option<(usize, usize)> {
        for _ in 0..self.objects.len() {
            let b = self.objects[n].borrow();
            if Some(n) == self.owner {
                return None;
            }
            if let Some(slot) = b.props.slot_of(name) {
                return Some((n, slot));
            }
            if n == 0 {
                return None;
            }
            n = self.index(b.proto.as_ref()?)?;
        }
        None
    }
    fn read(&mut self, n: usize, k: usize, dest: usize) -> Option<i32> {
        let b = self.objects[n].borrow();
        let p = &b.props.entry_at(k)?.1;
        if p.accessor() {
            return Some(MISS);
        }
        let (input, x) = match p.value() {
            Value::Obj(o) => {
                let Some(num) = self.index(&o).filter(|x| *x != 0) else {
                    return Some(MISS);
                };
                if Some(num) == self.owner && n != 0 {
                    return None;
                }
                (
                    Input::Identity(p.packed_bits(), p.writable()),
                    if Some(num) == self.owner {
                        FRESH
                    } else {
                        id(num)
                    },
                )
            }
            v => {
                let Some(n) = word(&v) else { return Some(MISS) };
                if self.persistent && matches!(n, TEXT | EMPTY) {
                    return Some(MISS);
                }
                (Input::Number(vec![dest]), n)
            }
        };
        let reads = &mut self.guards[n].reads;
        if let Some((_, old)) = reads.iter_mut().find(|(slot, _)| *slot == k) {
            if let Input::Number(offsets) = old {
                offsets.push(dest)
            }
        } else {
            reads.push((k, input))
        }
        self.arena[dest] = x;
        Some(x)
    }
    pub fn build(i: &Interp, c: &Chunk, persistent: bool, local: Option<&Gc>) -> Option<Self> {
        let mut m = Self {
            persistent,
            owner: None,
            lexical: vec![],
            record_class: None,
            literal_class: None,
            objects: vec![],
            guards: vec![],
            globals: Default::default(),
            fields: vec![],
            output: None,
            arena: vec![],
            props: vec![Rc::from("prototype")],
            bodies: vec![],
            constructors: Default::default(),
            array: 0,
            size: 0,
        };
        m.scan(c)?;
        m.add(i, i.global.clone())?;
        if persistent {
            let owner = if let Some(o) = local {
                o.clone()
            } else {
                let global = i.global.borrow();
                c.jit_ops().windows(2).find_map(|ops| {
                    let [Op::LoadName(n, _), Op::GetMethod(..)] = ops else {
                        return None;
                    };
                    let p = global.props.get(c.jit_name(*n))?;
                    if p.accessor() {
                        return None;
                    }
                    let Value::Obj(o) = p.value() else {
                        return None;
                    };
                    let b = o.try_borrow().ok()?;
                    (matches!(b.call, Callable::None)
                        && b.props.record_candidate()
                        && b.props
                            .iter()
                            .any(|(_, p)| !p.accessor() && matches!(p.value(), Value::Obj(_))))
                    .then(|| o.clone())
                })?
            };
            if Rc::ptr_eq(&owner, &i.global) || !ordinary(i, &owner) {
                return None;
            }
            let b = owner.try_borrow().ok()?;
            if !matches!(b.call, Callable::None) || !b.props.record_candidate() || b.proto.is_none()
            {
                return None;
            }
            let mut sample = None;
            for (k, p) in b.props.iter() {
                if p.accessor() {
                    return None;
                }
                m.field_name(k)?;
                if sample.is_none() {
                    if let Value::Obj(o) = p.value() {
                        sample = Some(o)
                    }
                }
            }
            let node = sample?;
            if !ordinary(i, &node) {
                return None;
            }
            let data = node.try_borrow().ok()?;
            if !data.props.record_candidate() || !matches!(data.call, Callable::None) {
                return None;
            }
            for (key, _) in data.props.iter() {
                m.field_name(key)?
            }
            let proto = data.proto.clone()?;
            m.add(i, owner.clone())?;
            m.owner = Some(m.index(&owner)?);
            m.add(i, proto.clone())?;
            m.record_class = Some(m.index(&proto)?);
            if Rc::ptr_eq(&proto, &i.object_proto) {
                m.literal_class = Some(id(m.record_class?))
            }
        }
        m.add(i, i.array_proto.clone())?;
        m.array = id(m.index(&i.array_proto)?);
        // Discover global functions and prototype methods independently of
        // branch outcomes. Never execute the program during compilation.
        loop {
            let start = (m.objects.len(), m.props.len(), m.globals.len());
            if m.props.len() > 120 || m.globals.len() > 120 || m.fields.len() > 48 {
                return None;
            }
            let mut pending = vec![];
            for (j, o) in m.objects.iter().enumerate() {
                if Some(j) == m.owner {
                    continue;
                }
                let b = o.borrow();
                for (name, p) in b.props.iter() {
                    let used = if j == 0 {
                        m.globals.contains_key(name) && m.output.as_ref() != Some(name)
                    } else {
                        m.props.contains(name)
                            && (name.as_ref() != "prototype"
                                || (persistent && matches!(m.bodies[j], Some(Body::Js(_))))
                                || i.global.borrow().props.iter().any(|(k, g)| {
                                    m.globals.contains_key(k)
                                        && matches!(g.value(),Value::Obj(v) if Rc::ptr_eq(o,&v))
                                }))
                    };
                    if used && !p.accessor() {
                        if let Value::Obj(v) = p.value() {
                            if ordinary(i, &v) && m.index(&v).is_none() {
                                pending.push(v)
                            }
                        }
                    }
                }
            }
            for o in pending {
                m.add(i, o)?
            }
            if start == (m.objects.len(), m.props.len(), m.globals.len()) {
                break;
            }
        }
        // The header stores a class reference. Mutable fields have one
        // offset throughout this region. Methods live on class descriptors.
        if persistent
            && (m.output.is_some()
                || m.fields.len() > 8
                || m.fields.is_empty()
                || m.fields.iter().any(|n| n.as_ref() == "prototype"))
        {
            return None;
        }
        if persistent
            && m.objects.iter().any(|o| {
                o.borrow()
                    .proto
                    .as_ref()
                    .is_some_and(|p| Rc::ptr_eq(p, &m.objects[m.owner.unwrap()]))
            })
        {
            return None;
        }
        m.props.retain(|p| !m.fields.contains(p));
        m.props.splice(0..0, m.fields.iter().cloned());
        m.size = HEADER + ((m.fields.len() as i32 * 4 + 15) & !15);
        m.arena = vec![0; ((END - REF) as usize + FRAME) / 4];
        m.arena[..(FRESH - REF) as usize / 4].fill(MISS);
        let names: Vec<_> = m.globals.keys().cloned().collect();
        for (j, name) in names.into_iter().enumerate() {
            let off = 16 + j as i32 * 4;
            if m.output.as_ref() == Some(&name) {
                continue;
            }
            if let Some((n, k)) = m.path(0, &name) {
                if m.read(n, k, off as usize / 4)? != MISS {
                    m.globals.insert(name, off);
                }
            }
        }
        for j in 1..m.objects.len() {
            if Some(j) == m.owner {
                continue;
            }
            m.arena[j * STRIDE as usize / 4] = id(j);
            for k in 0..m.props.len() {
                let name = &m.props[k];
                if let Some((holder, slot)) = m.path(j, name) {
                    let dest = (j * STRIDE as usize + HEADER as usize) / 4 + k;
                    m.read(holder, slot, dest)?;
                }
            }
        }
        // Resolve inherited fields only after all prototype descriptors are filled.
        for j in 1..m.objects.len() {
            let proto = m.resolve(j, "prototype");
            if !(REF..FRESH).contains(&proto) {
                continue;
            }
            let p = ((proto - REF) / STRIDE) as usize;
            match &m.bodies[j] {
                Some(Body::Array) if proto == m.array => {}
                Some(Body::Js(_))
                    if i.value_is_constructor(&Value::Obj(m.objects[j].clone()))
                        && proto != m.array =>
                {
                    // A writable inherited method can share a name with a
                    // private field. Never materialize such slots on output.
                    if m.fields.iter().any(|key| {
                        let Some((holder, slot)) = m.path(p, key) else {
                            return false;
                        };
                        let value = m.resolve(p, key);
                        if persistent {
                            return holder != p
                                || value != NULL
                                || !m.objects[holder]
                                    .borrow()
                                    .props
                                    .entry_at(slot)
                                    .unwrap()
                                    .1
                                    .writable();
                        }
                        m.output.is_some()
                            || !(REF..FRESH).contains(&value)
                            || !m.objects[holder]
                                .borrow()
                                .props
                                .entry_at(slot)
                                .unwrap()
                                .1
                                .writable()
                    }) {
                        continue;
                    }
                }
                _ => continue,
            }
            m.constructors.insert(id(j), proto);
        }
        Some(m)
    }
}
