//! Speculative execution of text loops. No JavaScript object is mutated:
//! regexps, match arrays and output buffers are private to one invocation.
//! Any unsupported operation abandons the scratch space and restarts at entry.
use super::*;
use crate::builtins;
use crate::lstr::LStr;
use crate::regex::{
    units::{Program, Slots, UNSET},
    Regex,
};
use crate::value::{Callable, Exotic, Gc, NativeFn};

mod fold;
mod lower;
#[cfg(test)]
mod tests;
const LIMIT: usize = 1 << 22;

#[derive(Clone, Copy, PartialEq, Debug)]
struct Span(u16, u16, u16);
impl Span {
    // Two 24-bit offsets keep every register in one machine word.
    fn new(a: u32, b: u32) -> Self {
        debug_assert!(a <= b && b <= LIMIT as u32);
        Self(a as u16, b as u16, ((a >> 16) | ((b >> 16) << 8)) as u16)
    }
    fn start(self) -> u32 {
        self.0 as u32 | ((self.2 as u32 & 255) << 16)
    }
    fn end(self) -> u32 {
        self.1 as u32 | ((self.2 as u32 >> 8) << 16)
    }
    fn range(self) -> std::ops::Range<usize> {
        self.start() as usize..self.end() as usize
    }
    fn len(self) -> u32 {
        self.end() - self.start()
    }
    fn sub(self, a: u32, b: u32) -> Self {
        Self::new(self.start() + a, self.start() + b)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Method {
    Exec,
    Split,
    Replace,
    Push,
    Join,
    Code,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum V {
    Undef,
    Null,
    Bool(bool),
    Int(i32),
    Str(Span),
    Array(u32),
    External(u32),
    Re(u32),
    Hit(u32),
}
const _: () = assert!(std::mem::size_of::<V>() == 8);
impl V {
    fn int(self) -> Option<i32> {
        if let V::Int(x) = self {
            Some(x)
        } else {
            None
        }
    }
    fn string(self) -> Option<Span> {
        if let V::Str(x) = self {
            Some(x)
        } else {
            None
        }
    }
    fn truth(self) -> bool {
        !matches!(self, V::Undef | V::Null | V::Bool(false) | V::Int(0))
            && !matches!(self,V::Str(s) if s.len()==0)
    }
}

struct Pattern {
    re: Rc<Regex>,
    code: Program,
}
pub(super) struct Plan {
    code: lower::Code,
    scratch: std::cell::RefCell<Frame>,
    patterns: Vec<Pattern>,
    sites: Vec<u32>,
    methods: Vec<Option<Method>>,
    guards: Vec<Method>,
    folds: Vec<Option<fold::Fold>>,
}
fn native(proto: &Gc, name: &str, expected: NativeFn) -> bool {
    proto.borrow().props.get(name).filter(|p|!p.accessor()).is_some_and(|p|
        matches!(p.value(),Value::Obj(f) if matches!(f.borrow().call,Callable::Native(n) if n as usize==expected as usize)))
}
impl Method {
    fn valid(self, i: &Interp) -> bool {
        match self {
            Self::Exec => builtins::regexp_literal_exec_is_canonical(i),
            Self::Split => {
                native(&i.string_proto, "split", builtins::nf_string_split)
                    && builtins::literal_split_dependencies(i).is_some()
            }
            Self::Replace => builtins::regexp_literal_replace_is_canonical(i),
            Self::Push => native(&i.array_proto, "push", builtins::nf_array_push),
            Self::Join => native(&i.array_proto, "join", builtins::nf_array_join),
            Self::Code => native(&i.string_proto, "charCodeAt", builtins::nf_char_code_at),
        }
    }
}
impl Plan {
    fn compile(c: &Chunk) -> Option<Self> {
        if c.n_params > c.n_slots
            || c.needs_env()
            || c.uses_this
            || c.ops.len() > 2048
            || !c.ops.iter().any(|op| matches!(op, Op::MakeRegExp(..)))
        {
            return None;
        }
        let mut p = Self {
            code: lower::Code {
                ops: vec![],
                slots: 0,
                labels: vec![],
            },
            scratch: Default::default(),
            patterns: vec![],
            sites: vec![0; c.ops.len()],
            methods: vec![None; c.ops.len()],
            guards: vec![],
            folds: vec![None; c.ops.len()],
        };
        for (pc, &op) in c.ops.iter().enumerate() {
            match op {
                Op::MakeRegExp(b, f) => {
                    if p.patterns.len() >= 16 {
                        return None;
                    }
                    let re = Rc::new(Regex::new(&c.names[b as usize], &c.names[f as usize]).ok()?);
                    let code = Program::compile(&re)?;
                    p.sites[pc] = p.patterns.len() as u32;
                    p.patterns.push(Pattern { re, code });
                }
                Op::GetMethod(n, _) => {
                    let m = match &*c.names[n as usize] {
                        "exec" => Method::Exec,
                        "split" => Method::Split,
                        "replace" => Method::Replace,
                        "push" => Method::Push,
                        "join" => Method::Join,
                        "charCodeAt" => Method::Code,
                        _ => return None,
                    };
                    p.methods[pc] = Some(m);
                    if !p.guards.contains(&m) {
                        p.guards.push(m);
                    }
                }
                Op::Jump(t) if (t as usize) < pc => p.folds[pc] = fold::compile(c, t as usize, pc),
                _ => {}
            }
        }
        p.code = lower::compile(c, &p.methods)?;
        Some(p)
    }
}

struct Cursor {
    pattern: u32,
    last: u32,
}
struct Hit {
    input: Span,
    caps: Slots,
    groups: u32,
}
#[derive(Default)]
struct Frame {
    items: usize,
    text: Vec<u16>,
    inputs: Vec<(LStr, Span)>,
    objects: Vec<Gc>,
    cursors: Vec<Cursor>,
    hits: Vec<Hit>,
    arrays: Vec<Vec<V>>,
    last: Option<(u32, Span, u32, u32, u32)>,
}
impl Frame {
    fn import(&mut self, i: &mut Interp, v: Value) -> Option<V> {
        Some(match v {
            Value::Undefined => V::Undef,
            Value::Null => V::Null,
            Value::Bool(b) => V::Bool(b),
            Value::Num(n) if (n as i32 as f64).to_bits() == n.to_bits() => V::Int(n as i32),
            Value::Str(s) => {
                if self.inputs.len() >= 65536 {
                    return None;
                }
                if let Some((_, span)) = self
                    .inputs
                    .iter()
                    .rev()
                    .take(4)
                    .find(|(key, _)| LStr::ptr_eq(key, &s))
                {
                    return Some(V::Str(*span));
                }
                let start = self.text.len();
                if start + s.len() > LIMIT {
                    return None;
                }
                if s.ascii_hint() {
                    self.text.extend(s.as_bytes().iter().map(|&b| b as u16));
                } else if s.len() > 256 {
                    self.text.extend_from_slice(&i.units_full(&s));
                } else {
                    self.text.reserve(s.len());
                    for ch in s.chars() {
                        if (ch as u32) < 65536 {
                            self.text.push(ch as u16);
                        } else if let Some(unit) = crate::jstr::smuggled(ch) {
                            self.text.push(unit);
                        } else {
                            self.text.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
                        }
                    }
                }
                let span = Span::new(start as u32, self.text.len() as u32);
                self.inputs.push((s, span));
                V::Str(span)
            }
            Value::Obj(o) => {
                if self.objects.len() >= 65536 || i.htmldda.iter().any(|x| Rc::ptr_eq(x, &o)) {
                    return None;
                }
                self.objects.push(o);
                V::External(self.objects.len() as u32 - 1)
            }
            _ => return None,
        })
    }

    fn external(&mut self, i: &mut Interp, idx: u32, key: Option<&str>, index: u32) -> Option<V> {
        let v = {
            let o = &self.objects[idx as usize];
            let b = o.try_borrow().ok()?;
            let ptr = Rc::as_ptr(o) as usize;
            if !matches!(b.call, Callable::None)
                || !matches!(b.exotic, Exotic::None | Exotic::Array)
                || !i.ordinary_get_ptr(ptr)
                || (!i.mapped_arguments.is_empty() && i.mapped_arguments.contains_key(&ptr))
            {
                return None;
            }
            let p = if let Some(k) = key {
                b.props.get(k)
            } else {
                b.props.get_index(index)
            }?;
            if p.accessor() {
                return None;
            }
            p.value()
        };
        self.import(i, v)
    }
    fn prop(&mut self, i: &mut Interp, v: V, name: &str, key: lower::Key) -> Option<V> {
        use lower::Key;
        let n = match (v, key) {
            (V::Str(s), Key::Len) => s.len(),
            (V::Array(a), Key::Len) => self.arrays[a as usize].len() as u32,
            (V::Re(r), Key::Last) => self.cursors[r as usize].last,
            (V::Hit(h), Key::Index) => self.hits[h as usize].caps[0],
            (V::Hit(h), Key::Len) => self.hits[h as usize].groups + 1,
            (V::Hit(h), Key::Input) => return Some(V::Str(self.hits[h as usize].input)),
            (V::External(o), _) => return self.external(i, o, Some(name), 0),
            _ => return None,
        };
        Some(V::Int(n as i32))
    }
    fn elem(&mut self, i: &mut Interp, v: V, k: i32) -> Option<V> {
        let index = u32::try_from(k).ok()?;
        match v {
            V::Array(a) => self.arrays[a as usize].get(index as usize).copied(),
            V::External(o) => self.external(i, o, None, index),
            V::Hit(h) => {
                let hit = &self.hits[h as usize];
                if index > hit.groups {
                    return None;
                }
                let n = index as usize * 2;
                Some(if hit.caps[n] == UNSET {
                    V::Undef
                } else {
                    V::Str(hit.input.sub(hit.caps[n], hit.caps[n + 1]))
                })
            }
            _ => None,
        }
    }

    fn exec(&mut self, p: &Plan, r: u32, s: Span) -> Option<V> {
        let cursor = &mut self.cursors[r as usize];
        let pat = &p.patterns[cursor.pattern as usize];
        let start = cursor.last;
        let mut caps = [UNSET; 16];
        let found = pat
            .code
            .find(&pat.re, &self.text[s.range()], start as usize, &mut caps)?;
        if pat.re.global || pat.re.sticky {
            cursor.last = if found { caps[1] } else { 0 };
        }
        if !found {
            return Some(V::Null);
        }
        self.last = Some((cursor.pattern, s, caps[0], caps[1], start));
        if self.hits.len() >= 65536 {
            return None;
        }
        self.hits.push(Hit {
            input: s,
            caps,
            groups: pat.re.ngroups as u32,
        });
        Some(V::Hit(self.hits.len() as u32 - 1))
    }

    fn split(&mut self, p: &Plan, r: u32, s: Span) -> Option<V> {
        let pattern = self.cursors[r as usize].pattern;
        let pat = &p.patterns[pattern as usize];
        if pat.re.sticky || pat.re.ngroups != 0 || s.len() == 0 {
            return None;
        }
        let mut items = Vec::new();
        let mut at = 0;
        let mut caps = [UNSET; 16];
        while at < s.len()
            && pat
                .code
                .find(&pat.re, &self.text[s.range()], at as usize, &mut caps)?
        {
            if caps[0] == caps[1] || items.len() >= 65536 {
                return None;
            }
            items.push(V::Str(s.sub(at, caps[0])));
            self.last = Some((pattern, s, caps[0], caps[1], at));
            at = caps[1];
        }
        items.push(V::Str(s.sub(at, s.len())));
        self.items += items.len();
        if self.items > 1 << 20 || self.arrays.len() >= 4096 {
            return None;
        }
        self.arrays.push(items);
        Some(V::Array(self.arrays.len() as u32 - 1))
    }

    fn replace(&mut self, p: &Plan, r: u32, s: Span, rep: Span) -> Option<V> {
        let cursor = &mut self.cursors[r as usize];
        let pattern = cursor.pattern;
        let pat = &p.patterns[pattern as usize];
        if pat.re.sticky {
            return None;
        }
        // Accept a literal prefix and optional whole-match substitution.
        let (prefix, whole) = match self.text[rep.range()].iter().position(|&c| c == 36) {
            None => (rep, false),
            Some(n) if self.text[rep.range()][n..] == [36, 38] => (rep.sub(0, n as u32), true),
            _ => return None,
        };
        let mut at = 0;
        let mut caps = [UNSET; 16];
        let start = self.text.len() as u32;
        while pat
            .code
            .find(&pat.re, &self.text[s.range()], at as usize, &mut caps)?
        {
            if caps[0] == caps[1] || self.text.len() + rep.len() as usize + s.len() as usize > LIMIT
            {
                return None;
            }
            self.last = Some((pattern, s, caps[0], caps[1], at));
            self.text.extend_from_within(s.sub(at, caps[0]).range());
            Self::copy(&mut self.text, prefix);
            if whole {
                self.text
                    .extend_from_within(s.sub(caps[0], caps[1]).range());
            }
            if self.text.len() + s.len() as usize > LIMIT {
                return None;
            }
            at = caps[1];
            if !pat.re.global {
                break;
            }
        }
        cursor.last = 0;
        if at == 0 {
            return Some(V::Str(s));
        }
        self.text.extend_from_within(s.sub(at, s.len()).range());
        Some(V::Str(Span::new(start, self.text.len() as u32)))
    }

    #[inline(always)]
    fn copy(text: &mut Vec<u16>, s: Span) {
        match s.len() {
            0 => {}
            1 => text.push(text[s.start() as usize]),
            _ => text.extend_from_within(s.range()),
        }
    }
    #[inline(always)]
    fn append(text: &mut Vec<u16>, v: V) -> Option<()> {
        match v {
            V::Str(s) => Self::copy(text, s),
            V::Int(mut n) if n >= 0 => {
                let mut buf = [0; 10];
                let mut k = 10;
                loop {
                    k -= 1;
                    buf[k] = (n % 10) as u16 + 48;
                    n /= 10;
                    if n == 0 {
                        break;
                    }
                }
                text.extend_from_slice(&buf[k..]);
            }
            _ => return None,
        }
        (text.len() <= LIMIT).then_some(())
    }
    fn add(&mut self, a: V, b: V) -> Option<V> {
        if let (V::Int(x), V::Int(y)) = (a, b) {
            return Some(V::Int(x.checked_add(y)?));
        }
        let mut start = self.text.len() as u32;
        if let V::Str(s) = a {
            if s.end() == start {
                start = s.start();
            } else {
                self.text.extend_from_within(s.range());
            }
        } else if matches!(b, V::Str(_)) {
            Self::append(&mut self.text, a)?;
        } else {
            return None;
        }
        Self::append(&mut self.text, b)?;
        Some(V::Str(Span::new(start, self.text.len() as u32)))
    }
    #[inline(always)]
    fn call(&mut self, p: &Plan, recv: V, m: Method, arg: V, other: V) -> Option<V> {
        match (m, recv, arg) {
            (Method::Exec, V::Re(r), V::Str(s)) => self.exec(p, r, s),
            (Method::Split, V::Str(s), V::Re(r)) => self.split(p, r, s),
            (Method::Replace, V::Str(s), V::Re(r)) => self.replace(p, r, s, other.string()?),
            (Method::Code, V::Str(s), V::Int(k)) => {
                Some(V::Int(*self.text[s.range()].get(k as usize)? as i32))
            }
            (Method::Push, V::Array(a), v) => {
                self.items += 1;
                if self.items > 1 << 20 {
                    return None;
                }
                let array = &mut self.arrays[a as usize];
                array.push(v);
                Some(V::Int(array.len() as i32))
            }
            (Method::Join, V::Array(a), V::Str(sep)) => {
                let start = self.text.len() as u32;
                for (k, &v) in self.arrays[a as usize].iter().enumerate() {
                    if k != 0 {
                        Self::append(&mut self.text, V::Str(sep))?;
                    }
                    Self::append(&mut self.text, v)?;
                }
                Some(V::Str(Span::new(start, self.text.len() as u32)))
            }
            _ => None,
        }
    }
}

impl Chunk {
    pub(crate) fn try_text(&self, i: &mut Interp, env: &Env, args: &[Value]) -> Option<Value> {
        let plan = self
            .text_plan
            .get_or_init(|| Plan::compile(self).map(Box::new))
            .as_ref()?;
        if i.constructing
            || i.multi_realm()
            || i.depth + 16 >= crate::interpreter::MAX_EVAL_DEPTH
            || !i.array_prototypes_unshadowed()
            || !plan.guards.iter().all(|m| m.valid(i))
        {
            return None;
        }
        let mut f = plan.scratch.try_borrow_mut().ok()?;
        let result = self.run_text(i, env, args, plan, &mut f);
        f.items = 0;
        f.text.clear();
        f.inputs.clear();
        f.objects.clear();
        f.cursors.clear();
        f.hits.clear();
        f.arrays.clear();
        f.last = None;
        if f.objects.capacity() > 4096
            || f.inputs.capacity() > 4096
            || f.text.capacity() > 262144
            || f.hits.capacity() > 4096
            || f.cursors.capacity() > 4096
        {
            *f = Frame::default();
        }
        result
    }

    fn run_text(
        &self,
        i: &mut Interp,
        env: &Env,
        args: &[Value],
        plan: &Plan,
        f: &mut Frame,
    ) -> Option<Value> {
        let mut slots = vec![V::Undef; plan.code.slots];
        for (slot, v) in slots[..self.n_params].iter_mut().zip(args) {
            *slot = f.import(i, v.clone())?;
        }
        for &s in &self.var_force_resets {
            slots[s as usize] = V::Undef;
        }
        for (slot, v) in slots[self.n_slots..].iter_mut().zip(&self.consts) {
            *slot = f.import(i, v.clone())?;
        }
        let result = f.run(i, self, plan, env, &mut slots)?;
        let val = match result {
            V::Undef => Value::Undefined,
            V::Null => Value::Null,
            V::Bool(b) => Value::Bool(b),
            V::Int(n) => Value::Num(n as f64),
            V::Str(s) => Value::from_string(crate::jstr::from_units(&f.text[s.range()])),
            _ => return None,
        };
        if let Some((pattern, s, a, b, start)) = f.last {
            let pat = &plan.patterns[pattern as usize];
            let input = f
                .inputs
                .iter()
                .find(|(_, span)| *span == s)
                .map(|(s, _)| s.clone())
                .unwrap_or_else(|| LStr::from(crate::jstr::from_units(&f.text[s.range()])));
            builtins::publish_legacy_match(
                i,
                &pat.re,
                (a as usize, b as usize),
                start as usize,
                None,
                &input,
            );
        }
        Some(val)
    }
}

impl Frame {
    fn run(
        &mut self,
        i: &mut Interp,
        c: &Chunk,
        p: &Plan,
        env: &Env,
        slots: &mut [V],
    ) -> Option<V> {
        let mut pc = 0;
        for _ in 0..1_000_000 {
            let inst = p.code.ops.get(pc)?;
            pc += 1;
            let get = |r: u16| slots[r as usize];
            let a = || get(inst.a);
            let b = || get(inst.b);
            let v = match inst.op {
                Op::Undef => V::Undef,
                Op::StoreLocal(_) => a(),
                Op::UpdateLocal(_, UpdKind::IncDiscard) => V::Int(a().int()?.checked_add(1)?),
                Op::LoadName(n, k) => self.import(
                    i,
                    c.name_ic_hit(i, env, k)
                        .or_else(|| c.name_ic_fill(i, env, n, k))?,
                )?,
                Op::MakeRegExp(..) => {
                    if self.cursors.len() >= 65536 {
                        return None;
                    }
                    self.cursors.push(Cursor {
                        pattern: p.sites[inst.d as usize],
                        last: 0,
                    });
                    V::Re(self.cursors.len() as u32 - 1)
                }
                Op::MakeArray(0) => {
                    if self.arrays.len() >= 4096 {
                        return None;
                    }
                    self.arrays.push(vec![]);
                    V::Array(self.arrays.len() as u32 - 1)
                }
                Op::GetProp(n, _) => self.prop(i, a(), &c.names[n as usize], inst.key)?,
                Op::GetElem => self.elem(i, a(), b().int()?)?,
                Op::CallWithThis(..) => self.call(p, a(), inst.method?, b(), get(inst.d))?,
                Op::Jump(t) => {
                    pc = t as usize;
                    if let Some(fold) = p.folds[inst.d as usize] {
                        pc = p.code.labels[fold.execute(&self.text, slots)?] as usize;
                    }
                    continue;
                }
                Op::JumpIfFalse(t) | Op::JumpIfFalsePeek(t) => {
                    if !a().truth() {
                        pc = t as usize;
                    }
                    continue;
                }
                Op::JumpIfTruePeek(t) => {
                    if a().truth() {
                        pc = t as usize;
                    }
                    continue;
                }
                Op::Typeof => {
                    if !matches!(a(), V::Str(_)) {
                        return None;
                    }
                    self.import(i, Value::from_string("string".into()))?
                }
                Op::Not => V::Bool(!a().truth()),
                Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                    let b = b().int()?;
                    let a = a().int()?;
                    V::Bool(match inst.op {
                        Op::Lt => a < b,
                        Op::Le => a <= b,
                        Op::Gt => a > b,
                        _ => a >= b,
                    })
                }
                Op::StrictNotEq | Op::StrictEq => {
                    if matches!((a(), b()), (V::External(_), V::External(_))) {
                        return None;
                    }
                    let equal = match (a(), b()) {
                        (V::Str(a), V::Str(b)) => self.text[a.range()] == self.text[b.range()],
                        _ => a() == b(),
                    };
                    V::Bool(equal == matches!(inst.op, Op::StrictEq))
                }
                Op::Neg => {
                    let x = a().int()?;
                    if x == 0 {
                        return None;
                    }
                    V::Int(x.checked_neg()?)
                }
                Op::Plus => match a() {
                    V::Int(n) => V::Int(n),
                    V::Str(s) => {
                        let mut x = 0i32;
                        for &ch in &self.text[s.range()] {
                            let d = ch.wrapping_sub(48);
                            if d > 9 {
                                return None;
                            }
                            x = x.checked_mul(10)?.checked_add(d as i32)?;
                        }
                        V::Int(x)
                    }
                    _ => return None,
                },
                Op::Add => self.add(a(), b())?,
                Op::Mod => {
                    let b = b().int()?;
                    let a = a().int()?;
                    if a < 0 {
                        return None;
                    }
                    V::Int(a.checked_rem(b)?)
                }
                Op::Mul => {
                    let b = b().int()?;
                    let a = a().int()?;
                    if (a == 0 && b < 0) || (b == 0 && a < 0) {
                        return None;
                    }
                    V::Int(a.checked_mul(b)?)
                }
                Op::BitOr => V::Int(a().int()? | b().int()?),
                Op::Return => return Some(a()),
                Op::ReturnUndef => return Some(V::Undef),
                _ => return None,
            };
            slots[inst.dest as usize] = v;
        }
        None
    }
}
