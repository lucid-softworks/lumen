//! Inline indexed traversal through chains of pure size and element
//! getters. Calls with unknown effects reread the collection on return.
use super::*;
use Op::*;

struct Step {
    count: i32,
    at: i32,
    size_fn: i32,
    at_fn: i32,
    field: i32,
}
struct Visit {
    path: Vec<Step>,
    method: Rc<str>,
}
impl Model {
    pub(super) fn method(&self, class: i32, name: &str) -> Option<&Chunk> {
        let target = self.resolve(((class - REF) / STRIDE) as usize, name);
        if !(REF..FRESH).contains(&target) {
            return None;
        }
        match self.bodies.get(((target - REF) / STRIDE) as usize)? {
            Some(Body::Js(c)) => Some(c),
            _ => None,
        }
    }
}

impl Emitter<'_> {
    fn visit_plan(&self, c: &Chunk) -> Option<Visit> {
        let [Const(k), StoreLocal(i), LoadLocal(test), LoadThis, count @ GetMethod(..), CallWithThis(0, _), Lt, JumpIfFalse(19), LoadThis, index @ GetMethod(..), LoadLocal(offset), CallWithThis(1, _), StoreLocal(s), LoadLocal(t), GetMethod(n, _), CallWithThis(0, _), Pop, UpdateLocal(update, UpdKind::IncDiscard), Jump(2), ReturnUndef] =
            c.jit_ops()
        else {
            return None;
        };
        if i != test
            || i != offset
            || i != update
            || s != t
            || s == i
            || word(c.graph_const(*k))? != 0
        {
            return None;
        }
        let method = c.jit_name(*n);
        if self.m.field(method) || method == "length" {
            return None;
        }
        let mut path = vec![];
        let (mut a, mut b) = (c, c);
        let (mut size, mut at) = (*count, *index);
        for _ in 0..4 {
            let (GetMethod(x, _), GetMethod(y, _)) = (size, at) else {
                return None;
            };
            let (x, y) = (a.jit_name(x), b.jit_name(y));
            if self.m.field(x) || self.m.field(y) || x == "length" || y == "length" {
                return None;
            }
            let at_fn=self.candidates(b,Some(at)).into_iter().find(|k|{
                matches!(&self.m.bodies[*k],Some(Body::Js(f)) if f.jit_frame().0==1&&matches!(f.jit_ops(),[GetPropThis(..),LoadLocal(0),GetElem,Return,ReturnUndef]|[GetPropThis(..),GetMethod(..),LoadLocal(0),CallWithThis(1,_),Return,ReturnUndef]))
            })?;
            let size_fn=self.candidates(a,Some(size)).into_iter().find(|k|{
                (1..self.m.objects.len()).any(|j| self.m.resolve(j,x)==id(*k) && self.m.resolve(j,y)==id(at_fn)) && matches!(&self.m.bodies[*k],Some(Body::Js(f)) if matches!(f.jit_ops(),[GetPropThis(..),GetProp(..),Return,ReturnUndef]|[GetPropThis(..),GetMethod(..),CallWithThis(0,_),Return,ReturnUndef]))
            })?;
            let (Some(Body::Js(sg)), Some(Body::Js(ag))) =
                (&self.m.bodies[size_fn], &self.m.bodies[at_fn])
            else {
                return None;
            };
            let (GetPropThis(p, _), GetPropThis(q, _)) = (sg.jit_ops()[0], ag.jit_ops()[0]) else {
                return None;
            };
            let key = sg.jit_name(p);
            if ag.jit_name(q) != key || !self.m.field(key) {
                return None;
            }
            path.push(Step {
                count: self.m.offset(x)?,
                at: self.m.offset(y)?,
                size_fn: id(size_fn),
                at_fn: id(at_fn),
                field: self.m.offset(key)?,
            });
            match (sg.jit_ops()[1], ag.jit_ops()[1]) {
                (GetProp(len, _), LoadLocal(_)) if sg.jit_name(len) == "length" => {
                    return Some(Visit {
                        path,
                        method: Rc::from(method),
                    })
                }
                (next @ GetMethod(..), arg @ GetMethod(..)) => {
                    a = sg;
                    b = ag;
                    size = next;
                    at = arg;
                }
                _ => return None,
            }
        }
        None
    }
    pub(super) fn visitor(&mut self, c: &Chunk, propagate: usize) -> Option<bool> {
        let Some(plan) = self.visit_plan(c) else {
            return Some(false);
        };
        if self.log {
            eprintln!("[graph] visitor {}", plan.method);
        }
        let reload = self.a.label();
        let head = self.a.label();
        let next = self.a.label();
        let exit = self.a.label();
        self.a.bytes(&[0x31, 0xf6]); // esi=index
        self.a.bind(reload);
        self.load(0);
        for step in &plan.path {
            self.writable();
            self.a.bytes(&[0x41, 0x8b, 0x0c, 7]); // ecx=class
            for (off, expected) in [(step.count, step.size_fn), (step.at, step.at_fn)] {
                self.a.bytes(&[0x41, 0x81, 0xbc, 0x0f]);
                self.imm(off);
                self.imm(expected);
                self.fail(0x85)
            }
            self.heap(0x8b, 7, step.field);
        }
        self.array_check();
        if self.layout.is_some() {
            self.offsets(exit)
        }
        self.a
            .bytes(&[0x45, 0x8b, 0x5c, 7, 4, 0x45, 0x8b, 0x54, 7, 12]); // r11d=len, r10d=data
        let mut classes: Vec<_> = self.m.constructors.values().copied().collect();
        classes.sort_unstable();
        classes.dedup();
        self.a.jmp(head);
        self.a.bind(next);
        self.a.bytes(&[0xff, 0xc6]);
        self.a.bind(head);
        if self.layout.is_some() {
            self.a.bytes(&[0x45, 0x89, 0x8f]);
            self.imm(REF + 12);
        }
        self.a.bytes(&[0x44, 0x39, 0xde]);
        self.a.jcc(0x83, exit);
        self.a.bytes(&[0x41, 0x8d, 4, 0xb2]);
        self.heap(0x8b, 7, 0);
        self.cmp(FRESH);
        self.fail(0x8c);
        self.a.bytes(&[0x41, 0x8b, 0x0c, 7]);
        for class in classes {
            let method = self
                .m
                .resolve(((class - REF) / STRIDE) as usize, &plan.method);
            let Some(f) = self.m.method(class, &plan.method) else {
                continue;
            };
            let skip = self.a.label();
            self.a.bytes(&[0x81, 0xf9]);
            self.imm(class);
            self.a.jcc(0x85, skip);
            if matches!(f.jit_ops(), [ReturnUndef]) {
                self.a.jmp(next)
            } else if let Some(copy) =
                Copy::plan(self.m, class, f, &plan).filter(|_| class != self.m.array)
            {
                self.copy_fields(copy, next)
            } else if let Some((test, a, b)) = Formula::branch(self.m, f).filter(|(_, a, b)| {
                class != self.m.array
                    && plan
                        .path
                        .iter()
                        .all(|s| s.field != a.field && s.field != b.field)
            }) {
                let other = self.a.label();
                self.test_field(&test, other);
                self.formula(a);
                self.a.jmp(next);
                self.a.bind(other);
                self.formula(b);
                self.a.jmp(next)
            } else {
                if self.layout.is_some() {
                    self.a.jmp(self.miss);
                    self.a.bind(skip);
                    continue;
                }
                self.store(8);
                self.a.bytes(&[0x89, 0x77, 4]);
                self.user_call(((method - REF) / STRIDE) as usize, 8, 0, propagate)?;
                self.a.bytes(&[0x8b, 0x77, 4, 0xff, 0xc6]);
                self.a.jmp(reload)
            }
            self.a.bind(skip)
        }
        self.a.jmp(self.miss);
        self.a.bind(exit);
        self.a.bytes(&[0xb8]);
        self.imm(UNDEF);
        self.a.bytes(&[0xf8, 0xc3]);
        Some(true)
    }
}

// A conditional property accessor with an integer comparison. The tag
// and both selected references are loaded from the live graph.
#[derive(PartialEq)]
pub(super) struct Test {
    pub(super) field: i32,
    pub(super) compare: i32,
}
pub(super) struct Select {
    pub(super) test: Test,
    pub(super) arms: [i32; 2],
}
struct Copy {
    dst: Select,
    src: Select,
    read: i32,
    write: i32,
}
impl Select {
    pub(super) fn plan(m: &Model, c: &Chunk) -> Option<Self> {
        let [GetPropThis(tag, _), LoadName(n, _), GetProp(p, _), EqEq | StrictEq, JumpIfFalse(7), GetPropThis(a, _), Jump(8), GetPropThis(b, _), Return, ReturnUndef] =
            c.jit_ops()
        else {
            return None;
        };
        let field = |n| {
            let name = c.jit_name(n);
            if !m.field(name) || name == "length" {
                return None;
            }
            m.offset(name)
        };
        let base = *m.globals.get(c.jit_name(*n))?;
        if base == MISS || c.jit_name(*p) == "length" {
            return None;
        }
        let obj = m.arena[base as usize / 4];
        if !(REF..FRESH).contains(&obj) {
            return None;
        }
        let compare = obj - REF + m.offset(c.jit_name(*p))?;
        Some(Self {
            test: Test {
                field: field(*tag)?,
                compare,
            },
            arms: [field(*a)?, field(*b)?],
        })
    }
}
impl Copy {
    fn plan(m: &Model, class: i32, c: &Chunk, v: &Visit) -> Option<Self> {
        let [LoadThis, GetMethod(x, _), CallWithThis(0, _), LoadThis, GetMethod(y, _), CallWithThis(0, _), GetProp(r, _), SetPropDrop(w, _), ReturnUndef] =
            c.jit_ops()
        else {
            return None;
        };
        let select = |n| {
            let key = c.jit_name(n);
            if m.field(key) || key == "length" {
                return None;
            }
            Select::plan(m, m.method(class, key)?)
        };
        let dst = select(*x)?;
        let src = select(*y)?;
        let write = m.offset(c.jit_name(*w))?;
        if dst.test != src.test
            || !m.field(c.jit_name(*r))
            || c.jit_name(*r) == "length"
            || v.path.iter().any(|s| s.field == write)
        {
            return None;
        }
        Some(Self {
            dst,
            src,
            read: m.offset(c.jit_name(*r))?,
            write,
        })
    }
}
impl Emitter<'_> {
    fn copy_fields(&mut self, p: Copy, next: usize) {
        let other = self.a.label();
        let ready = self.a.label();
        self.test_field(&p.dst.test, other);
        for j in 0..2 {
            if j == 1 {
                self.a.bind(other)
            }
            self.a.bytes(&[0x41, 0x8b, 0x94, 7]);
            self.imm(p.src.arms[j]);
            self.heap(0x8b, 7, p.dst.arms[j]);
            if j == 0 {
                self.a.jmp(ready)
            }
        }
        self.a.bind(ready);
        self.copy_value(&p);
        self.a.jmp(next)
    }
    fn copy_value(&mut self, p: &Copy) {
        self.writable();
        self.a.bytes(&[0x81, 0xfa]);
        self.imm(FRESH);
        self.fail(0x8c);
        self.a.bytes(&[0xf6, 0xc2, 4]);
        self.fail(0x85);
        self.a.bytes(&[0x41, 0x8b, 0x8c, 0x17]);
        self.imm(p.read);
        self.a.bytes(&[0x81, 0xf9]);
        self.imm(MISS);
        self.fail(0x84);
        self.heap(0x89, 7, p.write);
        if self.layout.is_some() {
            self.a.bytes(&[0x81, 0xc2]);
            self.imm(p.read);
            self.a.bytes(&[0x05]);
            self.imm(p.write);
            self.a.bytes(&[0x43, 0x89, 0x94, 0xcf]);
            self.imm(PAIRS);
            self.a.bytes(&[0x43, 0x89, 0x84, 0xcf]);
            self.imm(PAIRS + 4);
            self.a.bytes(&[0x41, 0xff, 0xc1]);
        }
    }
}

// Numeric stores with a left-associative arithmetic expression. Keep
// the receiver, destination and accumulator live across operand loads.
pub(super) struct Formula {
    dst: i32,
    field: i32,
    terms: Vec<(i32, i32, Option<Op>)>,
}
impl Formula {
    fn parse(m: &Model, c: &Chunk, ops: &[Op]) -> Option<Self> {
        let offset = |n| {
            let key = c.jit_name(n);
            if !m.field(key) || key == "length" {
                return None;
            }
            m.offset(key)
        };
        let [GetPropThis(d, _), expr @ .., SetPropDrop(k, _)] = ops else {
            return None;
        };
        let mut terms = vec![];
        let mut rest = expr;
        while let [GetPropThis(a, _), GetProp(b, _), tail @ ..] = rest {
            rest = tail;
            let op = if terms.is_empty() {
                None
            } else {
                let [op @ (Add | Sub | Mul | Div), more @ ..] = rest else {
                    return None;
                };
                rest = more;
                Some(*op)
            };
            terms.push((offset(*a)?, offset(*b)?, op))
        }
        if terms.is_empty() || !rest.is_empty() {
            return None;
        }
        Some(Self {
            dst: offset(*d)?,
            field: offset(*k)?,
            terms,
        })
    }
    pub(super) fn branch(m: &Model, c: &Chunk) -> Option<(Test, Self, Self)> {
        let [GetPropThis(n, _), LoadName(g, _), GetProp(p, _), EqEq | StrictEq, JumpIfFalse(t), ..] =
            c.jit_ops()
        else {
            return None;
        };
        let key = c.jit_name(*n);
        if !m.field(key) || key == "length" {
            return None;
        }
        let test = Test {
            field: m.offset(key)?,
            compare: m.global_field(c.jit_name(*g), c.jit_name(*p))?,
        };
        let [a @ .., Jump(end)] = c.jit_ops().get(5..*t as usize)? else {
            return None;
        };
        let [b @ .., ReturnUndef] = c.jit_ops().get(*t as usize..)? else {
            return None;
        };
        if *end as usize + 1 != c.jit_ops().len() {
            return None;
        }
        Some((test, Self::parse(m, c, a)?, Self::parse(m, c, b)?))
    }
}
impl Emitter<'_> {
    pub(super) fn formula(&mut self, f: Formula) {
        // r9d = this, r8d = destination, eax = accumulator
        self.a.bytes(&[0x45, 0x8b, 0x84, 7]);
        self.imm(f.dst);
        self.a.bytes(&[0x41, 0x81, 0xf8]);
        self.imm(FRESH);
        self.fail(0x8c);
        self.a.bytes(&[0x41, 0xf6, 0xc0, 4]);
        self.fail(0x85);
        self.a.bytes(&[0x41, 0x89, 0xc1]);
        for (base, key, op) in f.terms {
            self.a.bytes(&[0x43, 0x8b, 0x8c, 0x0f]);
            self.imm(base);
            self.a.bytes(&[0x81, 0xf9]);
            self.imm(FRESH);
            self.fail(0x8c);
            self.a.bytes(&[0xf6, 0xc1, 4]);
            self.fail(0x85);
            self.a.bytes(&[0x41, 0x8b, 0x8c, 0x0f]);
            self.imm(key);
            self.a.bytes(&[0x81, 0xf9]);
            self.imm(INT);
            self.fail(0x8d);
            if let Some(op) = op {
                self.arithmetic(op)
            } else {
                self.a.bytes(&[0x89, 0xc8])
            }
        }
        self.invalidate(Some(f.field));
        self.a.bytes(&[0x43, 0x89, 0x84, 0x07]);
        self.imm(f.field)
    }
    pub(super) fn test_field(&mut self, test: &Test, other: usize) {
        self.a.bytes(&[0x41, 0x8b, 0x8c, 7]);
        self.imm(test.field);
        self.a.bytes(&[0x81, 0xf9]);
        self.imm(INT);
        self.fail(0x8d);
        self.a.bytes(&[0x45, 0x8b, 0x87]);
        self.imm(REF + test.compare);
        self.a.bytes(&[0x41, 0x81, 0xf8]);
        self.imm(INT);
        self.fail(0x8d);
        self.a.bytes(&[0x44, 0x39, 0xc1]);
        self.a.jcc(0x85, other);
    }
}

// Hoist invariant address calculations in repeated traversals. Scratch
// contains byte offsets only. It never contains the values of the fields.
// A mutation of the array or any field used to compute those offsets
// invalidates the entire stream. The scratch area belongs to one native
// invocation and is disjoint from the largest possible call stack.
const PAIRS: i32 = END + 32768;
const LIMIT: i32 = 4096;
pub(super) struct Layout {
    dependencies: Vec<i32>,
}
impl Emitter<'_> {
    pub(super) fn layout(&self, root: &Chunk) -> Option<Layout> {
        let mut visits = std::iter::once(root)
            .chain(self.m.bodies.iter().filter_map(|b| match b {
                Some(Body::Js(c)) => Some(c.as_ref()),
                _ => None,
            }))
            .filter_map(|c| self.visit_plan(c));
        let plan = visits.next()?;
        if visits.next().is_some() {
            return None;
        }
        let mut dependencies = vec![];
        let mut writes = vec![];
        for &class in self.m.constructors.values() {
            let Some(f) = self.m.method(class, &plan.method) else {
                continue;
            };
            if matches!(f.jit_ops(), [ReturnUndef]) {
                continue;
            }
            if class == self.m.array {
                return None;
            }
            if self.visit_plan(f).is_some() {
                continue;
            }
            let p = Copy::plan(self.m, class, f, &plan)?;
            dependencies.push(p.dst.test.field);
            dependencies.extend(p.dst.arms);
            dependencies.extend(p.src.arms);
            writes.push(p.write);
        }
        if writes.is_empty() || writes.iter().any(|x| dependencies.contains(x)) {
            return None;
        }
        Some(Layout { dependencies })
    }
    pub(super) fn invalidate(&mut self, field: Option<i32>) {
        if self
            .layout
            .as_ref()
            .is_some_and(|l| field.is_none_or(|n| l.dependencies.contains(&n)))
        {
            self.a.bytes(&[0x41, 0xc7, 0x87]);
            self.imm(REF + 8);
            self.imm(0);
        }
    }

    fn offsets(&mut self, exit: usize) {
        let collect = self.a.label();
        let iterate = self.a.label();
        self.a.bytes(&[0x41, 0x39, 0x87]);
        self.imm(REF + 8);
        self.a.jcc(0x85, collect);
        self.a.bytes(&[0x41, 0x8b, 0x8f]);
        self.imm(REF + 12);
        self.a.bytes(&[0x85, 0xc9]);
        self.a.jcc(0x84, exit);
        self.a.bytes(&[0xbe]);
        self.imm(PAIRS);
        self.a.bytes(&[0x31, 0xd2]); // previous destination, initially invalid (zero)
        let tail = self.a.label();
        self.a.bind(iterate);
        self.a.bytes(&[0x83, 0xf9, 4]);
        self.a.jcc(0x82, tail);
        let mut reloads = vec![];
        for lane in 0..4 {
            // When this source aliases the preceding destination, its
            // current value is already in r8d. Each lane still stores.
            let forwarded = self.a.label();
            let reload = self.a.label();
            self.a
                .bytes(&[0x41, 0x8b, 0x44, 0x37, lane * 8, 0x39, 0xd0]);
            self.a.jcc(0x85, reload);
            reloads.push((reload, forwarded));
            self.a.bind(forwarded);
            self.a
                .bytes(&[0x41, 0x8b, 0x54, 0x37, lane * 8 + 4, 0x45, 0x89, 4, 0x17]);
        }
        self.a.bytes(&[0x83, 0xc6, 32, 0x83, 0xe9, 4]);
        self.a.jmp(iterate);
        for (reload, forwarded) in reloads {
            self.a.bind(reload);
            self.a.bytes(&[0x45, 0x8b, 4, 7]);
            self.a.jmp(forwarded);
        }
        self.a.bind(tail);
        self.a.bytes(&[0x85, 0xc9]);
        self.a.jcc(0x84, exit);
        self.a
            .bytes(&[0x41, 0x8b, 4, 0x37, 0x41, 0x8b, 0x54, 0x37, 4]);
        self.a.bytes(&[0x41, 0x8b, 4, 7, 0x41, 0x89, 4, 0x17]);
        self.a.bytes(&[0x83, 0xc6, 8, 0xff, 0xc9]);
        self.a.jmp(tail);
        self.a.bind(collect);
        self.a.bytes(&[0x41, 0x81, 0x7c, 7, 4]);
        self.imm(LIMIT);
        self.fail(0x87);
        self.global(0x89, 8);
        self.a.bytes(&[0x45, 0x31, 0xc9]); // r9d pair count
    }
}
