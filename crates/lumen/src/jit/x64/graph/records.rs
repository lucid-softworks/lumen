//! Persistent record arenas. Only uniquely owned, ordinary records can
//! enter. The owner keeps its identity, shape and prototype. Any access
//! outside the compiled region resolves all fields together to retain aliases.
use super::*;
use crate::{bytecode::literal_factory::Recipe, value::RecordGraph};
use link::{id, Body, Model};

pub(super) const LOG: i32 = REF + 240 * STRIDE;
pub(super) const LIMIT: i32 = (FRESH - LOG) / 8;
const START: usize = ((FRESH - REF) / 4) as usize;
fn index(x: i32) -> usize {
    ((x - FRESH) / 4) as usize
}
fn addr(x: usize) -> i32 {
    FRESH + 4 * x as i32
}
fn fraction(n: i32) -> f64 {
    n as f64 / INT as f64
}
fn field_order(old: i32, k: usize) -> i32 {
    ((old & !255) << 3) | (old & 255) | ((k as i32) << 8) | (1 << k)
}

pub(super) struct Plan {
    token: Rc<()>,
    pub(super) owner: usize,
    pub(super) owner_slot: Option<usize>,
    published: std::cell::Cell<bool>,
    attempts: std::cell::Cell<u8>,
    owner_class: i32,
    roots: Vec<usize>,
    class: i32,
    defaults: Vec<i32>,
    state: Option<(usize, Rc<str>)>,
    factory: Option<usize>,
    recipe: RefCell<Option<(i32, Rc<Recipe>)>>,
}

enum Saved {
    Object(Gc),
    Literal(Rc<Recipe>, i32),
}
struct Heap {
    // A link back to the owner uses FRESH in the arena. The owner
    // already owns the arena, so avoid introducing a physical cycle.
    owner: Pin,
    token: Rc<()>,
    proto: Gc,
    object: Gc,
    array: Gc,
    roots: Vec<usize>,
    collect_at: usize,
    fields: Vec<Rc<str>>,
    stride: usize,
    // Small graphs keep only their used words. Large graphs retain a
    // second arena so a successful transaction can swap buffers.
    full_arena: bool,
    data: Vec<i32>,
    saved: Vec<Saved>,
}

impl Plan {
    pub fn build(m: &mut Model, owner_slot: Option<usize>) -> Option<Self> {
        let owner = m.owner?;
        if m.objects.len() >= 240 || m.fields.iter().any(|key| key.as_ref() == "prototype") {
            return None;
        }
        let b = m.objects[owner].borrow();
        if !b.extensible || b.is_constructor {
            return None;
        }
        let mut roots = vec![];
        for (key, p) in b.props.iter() {
            if !plain(p) {
                return None;
            }
            roots.push(m.fields.iter().position(|k| k == key)?);
        }
        let owner_class = id(m
            .objects
            .iter()
            .position(|o| Rc::ptr_eq(o, b.proto.as_ref().unwrap()))?);
        let cls = m.record_class?;
        let proto = &m.objects[cls];
        let class = id(cls);
        // Imported nodes, constructors and literals all share one layout.
        // Missing fields must not hide inherited setters or non-null data.
        for key in &m.fields {
            if let Some((holder, slot)) = m.path(cls, key) {
                let obj = m.objects[holder].borrow();
                let p = &obj.props.entry_at(slot)?.1;
                if holder != cls
                    || p.accessor()
                    || !p.writable()
                    || !matches!(p.value(), Value::Null)
                {
                    return None;
                }
            }
        }
        m.constructors.retain(|_, c| *c == class);
        let mut state = None;
        let mut factory = None;
        for (j, body) in m.bodies.iter().enumerate() {
            match body {
                Some(Body::State(c)) => {
                    let name = c.jit_ops().iter().find_map(|op| match op {
                        Op::LoadName(k, _) => Some(Rc::from(c.jit_name(*k))),
                        _ => None,
                    })?;
                    if state.replace((j, name)).is_some() {
                        return None;
                    }
                }
                Some(Body::Factory) => {
                    if factory.replace(j).is_some() {
                        return None;
                    }
                }
                _ => {}
            }
        }
        let defaults = m.fields.iter().map(|k| m.resolve(cls, k)).collect();
        // Mutable inherited slots are restricted to writable null defaults.
        for (slot, input) in &mut m.guards[cls].reads {
            let b = proto.borrow();
            let (key, p) = b.props.entry_at(*slot)?;
            if m.fields.contains(key) {
                *input = Input::Identity(p.packed_bits(), true);
            }
        }
        Some(Self {
            token: Rc::new(()),
            owner,
            owner_class,
            roots,
            owner_slot,
            published: Default::default(),
            attempts: Default::default(),
            class,
            defaults,
            state,
            factory,
            recipe: Default::default(),
        })
    }
    fn import(
        &self,
        i: &Interp,
        code: &Code,
        owner: &Object,
        work: &mut Vec<(Gc, usize)>,
    ) -> Option<Heap> {
        let proto = code.guards[((self.class - REF) / STRIDE) as usize]
            .object
            .upgrade()?;
        let stride = 2 + code.fields.len().div_ceil(4) * 4;
        let mut heap = Heap {
            owner: code.guards[self.owner].object.clone(),
            token: self.token.clone(),
            proto,
            object: i.object_proto.clone(),
            array: i.array_proto.clone(),
            roots: self.roots.clone(),
            fields: code.fields.clone(),
            stride,
            full_arena: false,
            data: vec![MISS; stride],
            saved: vec![],
            collect_at: 0,
        };
        heap.data[0] = self.owner_class;
        heap.data[1] = 0;
        // Count incoming edges independently of traversal order. After
        // discovery the worklist holds one additional handle per node.
        // Any other reference could observe the original identity.

        let mut ids: FastMap<usize, usize> = Default::default();
        let mut cursor = 0;
        loop {
            let node;
            let borrow;
            let current = if cursor == 0 {
                owner
            } else {
                node = work[cursor - 1].0.clone();
                borrow = node.try_borrow().ok()?;
                &*borrow
            };
            let at = cursor * stride;
            for (slot, (key, p)) in current.props.iter().enumerate() {
                if !plain(p) {
                    return None;
                }
                let k = heap.fields.iter().position(|n| n == key)?;
                if cursor == 0 && self.roots.get(slot) != Some(&k) {
                    return None;
                }
                heap.data[at + 1] = field_order(heap.data[at + 1], k);
                let value = match p.value() {
                    Value::Obj(o) if Rc::as_ptr(&o) == heap.owner.as_ptr() => FRESH,
                    Value::Obj(o) => {
                        let ptr = Rc::as_ptr(&o) as usize;
                        if let Some(&n) = ids.get(&ptr) {
                            work[n].1 += 1;
                            addr((n + 1) * stride)
                        } else {
                            let b = o.try_borrow().ok()?;
                            if Rc::weak_count(&o) != 0 || !ordinary(i, &o) {
                                return None;
                            }
                            if b.proto.as_ref().is_none_or(|p| !Rc::ptr_eq(p, &heap.proto)) {
                                if Rc::strong_count(&o) != 2 {
                                    return None;
                                }
                                drop(b);
                                heap.saved.push(Saved::Object(o));
                                INT + heap.saved.len() as i32 - 1
                            } else {
                                if !b.extensible
                                    || b.is_constructor
                                    || !matches!(b.call, Callable::None)
                                    || !b.props.record_candidate()
                                {
                                    return None;
                                }
                                drop(b);
                                let next = heap.data.len();
                                if next + stride > index(END) / 2 {
                                    return None;
                                }
                                ids.insert(ptr, work.len());
                                work.push((o, 1));
                                heap.data.resize(next + stride, MISS);
                                heap.data[next] = self.class;
                                heap.data[next + 1] = 0;
                                heap.data[next + 2..next + 2 + self.defaults.len()]
                                    .copy_from_slice(&self.defaults);
                                addr(next)
                            }
                        }
                    }
                    Value::Num(n) if n > 0.0 && n < 1.0 => {
                        let k = (n * INT as f64) as i32;
                        if fraction(k) != n {
                            return None;
                        }
                        FRACTION + k
                    }
                    Value::Str(_) => return None,
                    v => word(&v)?,
                };
                heap.data[at + 2 + k] = value;
            }
            if cursor == work.len() {
                break;
            }
            cursor += 1;
        }
        if work
            .iter()
            .any(|(o, edges)| Rc::strong_count(o) != edges + 1)
        {
            return None;
        }
        heap.reset_limit();
        Some(heap)
    }
    pub fn run(
        &self,
        i: &Interp,
        code: &Code,
        a: &mut Vec<i32>,
        entry: unsafe extern "C" fn(*mut i32) -> i32,
    ) -> Option<Value> {
        let owner = code.guards[self.owner].object.upgrade()?;
        let mut b = owner.try_borrow_mut().ok()?;
        if i.depth + MAX_DEPTH + 24 >= MAX_EVAL_DEPTH {
            return None;
        }
        let mut initial = None;
        let mut imported = vec![];

        let heap = if let Some(h) = b.props.private_graph::<Heap>() {
            if !Rc::ptr_eq(&h.token, &self.token) {
                return None;
            }
            h
        } else {
            // A consumer that materializes the records between batches
            // would pay the whole conversion cost on every call.
            if self.published.get()
                || !b.props.record_candidate()
                || b.props.iter().count() != self.roots.len()
            {
                return None;
            }
            // A retained external reference or unsupported branch may be
            // stable. Avoid walking the graph on every subsequent call.
            let attempts = self.attempts.get();
            self.attempts.set(attempts.wrapping_add(1));
            if attempts > 1 {
                return None;
            }
            initial = Some(self.import(i, code, &b, &mut imported)?);
            initial.as_mut()?
        };
        let state = if let Some((j, key)) = &self.state {
            let f = code.guards[*j].object.upgrade()?;
            let Callable::User(u) = &f.borrow().call else {
                return None;
            };
            let env = u.env.clone();
            let scope = env.borrow();
            let binding = scope.vars.get(key)?;
            if !binding.mutable || !binding.initialized || binding.import_ref.is_some() {
                return None;
            }
            let Value::Num(x) = binding.value else {
                return None;
            };
            a[2] = x as i32;
            if (a[2] as f64).to_bits() != x.to_bits() {
                return None;
            }
            drop(scope);
            Some((env, key))
        } else {
            None
        };
        if heap.live().len() > heap.collect_at || heap.saved.len() > 32768 {
            heap.collect()
        }
        let live = heap.live();
        a[START..START + live.len()].copy_from_slice(live);
        a[0] = addr(live.len());
        a[1] = INT + heap.saved.len() as i32 - 1;
        a[3] = 0;
        // The native entry has no callbacks. The heap and closure retain
        // their previous contents until all exits and recipes are checked.
        let result = unsafe { entry(a.as_mut_ptr()) };
        if code.log && !code.reported.replace(true) {
            if result == MISS {
                eprintln!("[graph] record exit at {}", a[1]);
            } else {
                eprintln!("[graph] record commit candidate with {} recipes", a[3]);
            }
        }
        let value = if result == FRESH {
            Value::Obj(owner.clone())
        } else {
            scalar(result)?
        };
        let added = a[3] as usize;
        if added != 0 {
            let f = code.guards[self.factory?].object.upgrade()?;
            let Callable::User(u) = &f.borrow().call else {
                return None;
            };
            let c = u.func.code.get()?.as_ref()?;
            for op in c.jit_ops() {
                if let Op::LoadNameForCall(k, _) = op {
                    let name = c.jit_name(*k);
                    if i.global_env.borrow().vars.contains_key(name) {
                        return None;
                    }
                    let g = i.global.borrow();
                    let p = g.props.get(name)?;
                    if p.accessor() || !matches!(p.value(),Value::Obj(o) if Rc::ptr_eq(&o,&f)) {
                        return None;
                    }
                }
            }
            let start = ((LOG - REF) / 4) as usize;
            let log = &a[start..start + 2 * added];
            let n = log[1];
            if !log.chunks_exact(2).all(|r| r[1] == n) {
                return None;
            }
            let mut cache = self.recipe.borrow_mut();
            if cache.as_ref().is_none_or(|(last, _)| *last != n) {
                *cache = Some((n, Rc::new(Recipe::build(c, i, n)?)))
            }
            let recipe = &cache.as_ref()?.1;
            heap.saved.extend(
                log.chunks_exact(2)
                    .map(|r| Saved::Literal(recipe.clone(), r[0])),
            );
        }
        if let Some((env, key)) = state {
            env.borrow_mut().vars.get_mut(key).unwrap().value = Value::Num(a[2] as f64)
        }
        heap.commit(a);
        if let Some(initial) = initial {
            let keys = self.roots.iter().map(|&k| code.fields[k].clone()).collect();
            b.props.defer_graph(keys, Box::new(initial));
            self.published.set(true);
            // All old nodes are now unreachable from JS. Keep the import
            // handles alive until every edge is cut so long lists do not
            // drop recursively, and discarded cycles do not pin the owner.
            for (node, _) in &imported {
                node.borrow_mut().props.clear()
            }
        }
        Some(value)
    }
}
fn plain(p: &Property) -> bool {
    !p.accessor() && p.writable() && p.enumerable() && p.configurable()
}

impl Heap {
    fn live(&self) -> &[i32] {
        if self.full_arena {
            &self.data[START..START + index(self.data[0])]
        } else {
            &self.data
        }
    }
    fn commit(&mut self, arena: &mut Vec<i32>) {
        let used = index(arena[0]);
        if self.full_arena {
            // Both buffers started with the same immutable descriptors.
            // The entry guards reload all dynamic inputs before each call.
            std::mem::swap(arena, &mut self.data);
        } else if used >= 32 * 1024 {
            self.data.clone_from(arena);
            self.full_arena = true;
        } else {
            self.data.clear();
            self.data.extend_from_slice(&arena[START..START + used]);
        }
    }
    fn reset_limit(&mut self) {
        // Short queues should not copy a megabyte of dead records before
        // the next collection. Leave room for at least one large batch.
        self.collect_at = (self.live().len() * 2).clamp(4096, index(END) * 3 / 4);
    }
    // Cheney copying collection. Record IDs are relative offsets, so a
    // completed cycle needs no pointer fixups outside the live prefix.
    fn collect(&mut self) {
        let from_space = if self.full_arena {
            &mut self.data[START..]
        } else {
            &mut self.data[..]
        };
        let mut data = Vec::with_capacity(self.collect_at / 2);
        data.extend_from_slice(&from_space[..self.stride]);
        let mut saved = vec![];
        let mut remap = vec![0; self.saved.len()];
        from_space[0] = FRESH;
        let mut at = 0;
        while at < data.len() {
            for k in 2..2 + self.fields.len() {
                let x = data[at + k];
                if x >= FRESH {
                    let from = index(x);
                    if from_space[from] < FRESH {
                        let to = addr(data.len());
                        data.extend_from_slice(&from_space[from..from + self.stride]);
                        from_space[from] = to;
                    }
                    data[at + k] = from_space[from]
                } else if (INT..MISS).contains(&x) {
                    let n = (x - INT) as usize;
                    if remap[n] == 0 {
                        remap[n] = INT + saved.len() as i32;
                        saved.push(match &self.saved[n] {
                            Saved::Object(o) => Saved::Object(o.clone()),
                            Saved::Literal(t, v) => Saved::Literal(t.clone(), *v),
                        })
                    }
                    data[at + k] = remap[n];
                }
            }
            at += self.stride;
        }
        self.saved = saved;
        if self.full_arena && data.len() >= 16 * 1024 {
            self.data[START..START + data.len()].copy_from_slice(&data);
            self.data[0] = addr(data.len());
        } else {
            self.data = data;
            self.full_arena = false;
        }
        self.reset_limit();
    }
}
impl RecordGraph for Heap {
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
    fn visit(&self, edge: &mut dyn FnMut(&Gc)) {
        edge(&self.proto);
        edge(&self.object);
        edge(&self.array);
        for item in &self.saved {
            if let Saved::Object(o) = item {
                edge(o)
            }
        }
    }
    fn roots(&self) -> Vec<Value> {
        let data = self.live();
        let mut nodes = vec![None; data.len() / self.stride];
        let mut saved = vec![None; self.saved.len()];
        let mut pending = vec![];
        let mut get = |x: i32, work: &mut Vec<usize>| {
            if x == FRESH {
                Value::Obj(self.owner.upgrade().expect("live record owner"))
            } else if x >= FRESH {
                let at = index(x);
                let o = nodes[at / self.stride].get_or_insert_with(|| {
                    work.push(at);
                    Object::new(Some(self.proto.clone()))
                });
                Value::Obj(o.clone())
            } else if (FRACTION..FRACTION + INT).contains(&x) {
                Value::Num(fraction(x - FRACTION))
            } else if (INT..MISS).contains(&x) {
                let j = (x - INT) as usize;
                Value::Obj(
                    saved[j]
                        .get_or_insert_with(|| match &self.saved[j] {
                            Saved::Object(o) => o.clone(),
                            Saved::Literal(t, n) => t.make(&self.object, &self.array, fraction(*n)),
                        })
                        .clone(),
                )
            } else {
                scalar(x).unwrap()
            }
        };
        let roots = self
            .roots
            .iter()
            .map(|k| get(data[2 + k], &mut pending))
            .collect();
        while let Some(at) = pending.pop() {
            let o = get(addr(at), &mut pending);
            let Value::Obj(o) = o else { unreachable!() };
            let order = data[at + 1] as u32;
            for shift in (0..(order & 255).count_ones()).rev() {
                let k = ((order >> (8 + shift * 3)) & 7) as usize;
                let v = get(data[at + 2 + k], &mut pending);
                o.borrow_mut()
                    .props
                    .insert(self.fields[k].clone(), Property::plain(v));
            }
        }
        roots
    }
}
