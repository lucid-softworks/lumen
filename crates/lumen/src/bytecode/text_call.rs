//! A monomorphic result cache for deterministic text processing. Record the path taken
//! by the ordinary VM once. Only values from guarded reads, primitive computations and
//! private allocations can reach the result. Unknown instructions abandon recording,
//! never execution. No JS object is returned or kept alive as an input by the cache.
use super::*;
use crate::builtins;
use crate::interpreter::RegexpLastMatch;
use crate::value::{Callable, Exotic, Gc, Object};
use std::cell::{Cell, RefCell};
use std::rc::Weak;

type Pin = Weak<RefCell<Object>>;

pub(super) struct Cache {
    enabled: Cell<bool>,
    entry: RefCell<Option<Box<Entry>>>,
}

impl Cache {
    pub(super) fn new(ops: &[Op]) -> Self {
        Self {
            enabled: Cell::new(
                ops.iter().any(|op| matches!(op, Op::MakeRegExp(..)))
                    && !ops
                        .iter()
                        .any(|op| matches!(op, Op::PushHandler(..) | Op::Await)),
            ),
            entry: Default::default(),
        }
    }
}

enum Snapshot {
    Object(Pin),
    Scalar(Value),
}

fn scalar(v: &Value) -> bool {
    matches!(
        v,
        Value::Num(_) | Value::Str(_) | Value::Bool(_) | Value::Null | Value::Undefined
    )
}

impl Snapshot {
    fn new(v: &Value) -> Option<Self> {
        match v {
            Value::Obj(o) => Some(Self::Object(Rc::downgrade(o))),
            _ if scalar(v) => Some(Self::Scalar(v.clone())),
            _ => None,
        }
    }

    fn bytes(&self) -> usize {
        match self {
            Self::Scalar(Value::Str(s)) => s.len(),
            _ => 0,
        }
    }

    fn matches(&self, v: &Value) -> bool {
        match (self, v) {
            (Self::Object(pin), Value::Obj(o)) => pin.as_ptr() == Rc::as_ptr(o),
            (Self::Scalar(Value::Num(a)), Value::Num(b)) => a.to_bits() == b.to_bits(),
            (Self::Scalar(Value::Str(a)), Value::Str(b)) => {
                crate::lstr::LStr::ptr_eq(a, b) || a == b
            }
            (Self::Scalar(Value::Bool(a)), Value::Bool(b)) => a == b,
            (Self::Scalar(Value::Null), Value::Null)
            | (Self::Scalar(Value::Undefined), Value::Undefined) => true,
            _ => false,
        }
    }
}

enum Key {
    Name(u32),
    Index(u32),
}

fn own(i: &Interp, chunk: &Chunk, o: &Gc, key: &Key) -> Option<Value> {
    if !i.ordinary_get_ptr(Rc::as_ptr(o) as usize) {
        return None;
    }
    let b = o.try_borrow().ok()?;
    if !Rc::ptr_eq(o, &i.string_proto) && !matches!(b.exotic, Exotic::None | Exotic::Array) {
        return None;
    }
    let p = match key {
        Key::Name(n) => b.props.get(&chunk.names[*n as usize]),
        Key::Index(n) => b.props.get_index(*n),
    }?;
    (!p.accessor()).then(|| p.value())
}

#[derive(Default)]
struct Entry {
    args: Vec<Snapshot>,
    names: Vec<(u32, u32, Snapshot)>,
    reads: Vec<(Pin, Key, Snapshot)>,
    split: bool,
    replace: bool,
    result: Value,
    last: Option<RegexpLastMatch<()>>,
    realm: Pin,
    hits: u32,
}

impl Entry {
    // Limit retained payload independently of the number of guards.
    fn fits(&self) -> bool {
        let input = self
            .args
            .iter()
            .chain(self.names.iter().map(|v| &v.2))
            .chain(self.reads.iter().map(|v| &v.2))
            .map(Snapshot::bytes)
            .sum::<usize>();
        let output = match &self.result {
            Value::Str(s) => s.len(),
            _ => 0,
        };
        let last = self.last.as_ref().map_or(0, |m| {
            m.input.len() + m.caps.len() * std::mem::size_of::<Option<(usize, usize)>>()
        });
        input + output + last <= 1024 * 1024
    }

    fn check(&self, i: &Interp, c: &Chunk, env: &Env, args: &[Value]) -> Option<()> {
        if self.realm.as_ptr() != Rc::as_ptr(&i.global) {
            return None;
        }
        if self.args.len() != args.len() || !self.args.iter().zip(args).all(|(a, b)| a.matches(b)) {
            return None;
        }
        for (n, site, v) in &self.names {
            let current = c
                .name_ic_hit(i, env, *site)
                .or_else(|| c.name_ic_fill(i, env, *n, *site))?;
            if !v.matches(&current) {
                return None;
            }
        }
        for (pin, key, v) in &self.reads {
            if !v.matches(&own(i, c, &pin.upgrade()?, key)?) {
                return None;
            }
        }
        if self.split {
            builtins::literal_split_dependencies(i)?;
        }
        if self.replace && !builtins::regexp_literal_replace_is_canonical(i) {
            return None;
        }
        Some(())
    }
}

#[derive(Default)]
pub(super) struct Trace {
    pub(super) valid: bool,
    entry: Entry,
    // Retain allocations during recording so an address cannot be recycled.
    private: FastMap<usize, Gc>,
    fresh: bool,
    methods: FastSet<(u32, usize)>,
    loads: FastSet<u32>,
}

impl Trace {
    fn local(&self, o: &Gc) -> bool {
        self.private.contains_key(&(Rc::as_ptr(o) as usize))
    }
    fn read(&mut self, i: &Interp, c: &Chunk, base: &Value, key: Key) -> Option<()> {
        if let (Value::Str(_), Key::Name(n)) = (base, &key) {
            return (&*c.names[*n as usize] == "length").then_some(());
        }
        let Value::Obj(o) = base else { return None };
        let value = own(i, c, o, &key)?;
        if self.local(o) {
            return scalar(&value).then_some(());
        }
        self.entry
            .reads
            .push((Rc::downgrade(o), key, Snapshot::new(&value)?));
        Some(())
    }

    fn method(&mut self, i: &Interp, c: &Chunk, base: &Value, n: u32, site: u32) -> Option<()> {
        // A site can see multiple receiver types on one execution. Guard each prototype.
        let proto = match base {
            Value::Str(_) => &i.string_proto,
            Value::Obj(o) if self.local(o) => {
                let b = o.borrow();
                if b.props.contains(&c.names[n as usize]) {
                    return None;
                }
                if matches!(b.exotic, Exotic::Array) {
                    &i.array_proto
                } else {
                    i.extra_protos.get("RegExp")?
                }
            }
            _ => return None,
        };
        let key = Key::Name(n);
        let value = own(i, c, proto, &key)?;
        let Value::Obj(f) = &value else { return None };
        if !matches!(f.borrow().call, Callable::Native(_)) {
            return None;
        }
        if self.methods.insert((site, Rc::as_ptr(proto) as usize)) {
            self.entry
                .reads
                .push((Rc::downgrade(proto), key, Snapshot::new(&value)?));
        }
        Some(())
    }

    // Only the builtins below may produce new objects. Exec and split produce
    // packed arrays of primitive elements. Array construction and push enforce
    // the same invariant, so join never coerces an object or reads a hole.
    fn call(&mut self, i: &Interp, stack: &[Value], argc: usize) -> Option<()> {
        let at = stack.len() - argc;
        let Value::Obj(f) = &stack[at - 1] else {
            return None;
        };
        let Callable::Native(native) = f.borrow().call else {
            return None;
        };
        let target = native as usize;
        let regex = |o: &Gc| self.local(o) && i.regexps.contains_key(&(Rc::as_ptr(o) as usize));
        match (&stack[at - 2], &stack[at..]) {
            (Value::Obj(o), [Value::Str(_)])
                if target == builtins::regexp_exec as *const () as usize && regex(o) =>
            {
                self.fresh = true
            }
            (Value::Str(_), [Value::Obj(o)])
                if target == builtins::nf_string_split as *const () as usize && regex(o) =>
            {
                if builtins::direct_split_program(i, o)?.sticky {
                    return None;
                }
                self.entry.split = true;
                self.fresh = true;
            }
            (Value::Str(_), [Value::Obj(o), Value::Str(_)])
                if target == builtins::nf_string_replace as *const () as usize && regex(o) =>
            {
                if !self.entry.replace && !builtins::regexp_literal_replace_is_canonical(i) {
                    return None;
                }
                self.entry.replace = true;
            }
            (Value::Str(_), [Value::Num(_)])
                if target == builtins::nf_char_code_at as *const () as usize => {}
            (Value::Obj(o), args)
                if self.local(o)
                    && matches!(o.borrow().exotic, Exotic::Array)
                    && args.iter().all(scalar)
                    && (target == builtins::nf_array_push as *const () as usize
                        || target == builtins::nf_array_join as *const () as usize) => {}
            _ => return None,
        }
        Some(())
    }

    pub(super) fn observe(
        &mut self,
        i: &Interp,
        c: &Chunk,
        env: &Env,
        slots: &[Value],
        stack: &[Value],
        op: Op,
    ) -> Option<()> {
        if self.fresh {
            if let Value::Obj(o) = stack.last()? {
                self.private.insert(Rc::as_ptr(o) as usize, o.clone());
            }
            self.fresh = false;
        }
        if self.private.len() > 4096 || self.entry.reads.len() > 4096 {
            return None;
        }
        let index = || match stack.last()? {
            Value::Num(n) if (*n as u32) as f64 == *n && *n < u32::MAX as f64 => {
                Some(Key::Index(*n as u32))
            }
            _ => None,
        };
        match op {
            Op::Const(k) if scalar(&c.consts[k as usize]) => {}
            Op::Undef
            | Op::Dup
            | Op::Pop
            | Op::LoadLocal(_)
            | Op::StoreLocal(_)
            | Op::Tdz(_)
            | Op::StrictEq
            | Op::StrictNotEq
            | Op::Not
            | Op::Jump(_)
            | Op::JumpIfFalse(_)
            | Op::JumpIfFalsePeek(_)
            | Op::JumpIfTruePeek(_)
            | Op::JumpIfNotNullishPeek(_)
            | Op::Return
            | Op::ReturnUndef => {}
            Op::UpdateLocal(s, _) if scalar(&slots[s as usize]) => {}
            Op::LoadName(n, site) => {
                if self.loads.insert(site) {
                    let value = c
                        .name_ic_hit(i, env, site)
                        .or_else(|| c.name_ic_fill(i, env, n, site))?;
                    self.entry.names.push((n, site, Snapshot::new(&value)?));
                }
            }
            Op::GetProp(n, _) => self.read(i, c, stack.last()?, Key::Name(n))?,
            Op::GetPropLocal(s, n, _) => self.read(i, c, &slots[s as usize], Key::Name(n))?,
            Op::GetElem => self.read(i, c, &stack[stack.len() - 2], index()?)?,
            Op::GetElemLocal(s) => self.read(i, c, &slots[s as usize], index()?)?,
            Op::GetMethod(n, site) => self.method(i, c, stack.last()?, n, site)?,
            Op::CallWithThis(argc, _) => self.call(i, stack, argc as usize)?,
            Op::MakeArray(n) if stack[stack.len() - n as usize..].iter().all(scalar) => {
                self.fresh = true
            }
            Op::MakeConstArray(_) | Op::MakeRegExp(..) => self.fresh = true,
            Op::Add
            | Op::Sub
            | Op::Mul
            | Op::Div
            | Op::Mod
            | Op::BitOr
            | Op::BitAnd
            | Op::BitXor
            | Op::Shl
            | Op::Shr
            | Op::UShr
            | Op::Lt
            | Op::Le
            | Op::Gt
            | Op::Ge
                if stack[stack.len() - 2..].iter().all(scalar) => {}
            Op::Neg | Op::Plus | Op::BitNot | Op::Typeof | Op::ToStr if scalar(stack.last()?) => {}
            _ => return None,
        }
        Some(())
    }
}

impl Chunk {
    pub(crate) fn try_text_call(
        &self,
        i: &mut Interp,
        env: &Env,
        args: &[Value],
    ) -> Option<Result<Value, Abrupt>> {
        let cache = &self.text_calls;
        if !cache.enabled.get()
            || self.needs_env()
            || self.uses_this
            || i.multi_realm()
            || i.constructing
            || i.depth + 16 >= crate::interpreter::MAX_EVAL_DEPTH
            || !i.array_prototypes_unshadowed()
        {
            return None;
        }
        let args = &args[..args.len().min(self.n_params)];
        // Repeated misses indicate a stream, not a stable query. Hand such sites
        // back to normal JIT compilation rather than continually recording.
        if let Some(mut entry) = cache.entry.take() {
            if entry.check(i, self, env, args).is_some() {
                entry.hits = entry.hits.saturating_add(1);
                if let Some(last) = &entry.last {
                    let ctor = i.extra_protos.get("%RegExpCtor%")?.clone();
                    i.regexp_last = Some(last.with_ctor(ctor));
                    i.regexp_generation = i.regexp_generation.wrapping_add(1);
                }
                let result = entry.result.clone();
                cache.entry.replace(Some(entry));
                return Some(Ok(result));
            }
            if entry.hits == 0 {
                return None;
            }
        }
        cache.enabled.set(false);
        let mut trace = Trace {
            valid: true,
            ..Default::default()
        };
        trace.entry.args = args.iter().map(Snapshot::new).collect::<Option<_>>()?;
        // No activation, rest parameter, arguments object, handler or this binding.
        let mut slots = args.to_vec();
        slots.resize(self.n_slots, Value::Undefined);
        for &s in &self.var_force_resets {
            slots[s as usize] = Value::Undefined;
        }
        let before = i.regexp_generation;

        let result = super::run_vm::<true>(
            i,
            self,
            env,
            &mut slots,
            &mut Vec::new(),
            &mut 0,
            &Value::Undefined,
            &mut Vec::new(),
            Some(&mut trace),
        );

        let result = result.map(|step| match step {
            VmStep::Done(v) => v,
            _ => unreachable!(),
        });
        if let Ok(v) = &result {
            if trace.valid && scalar(v) && self.jit.get().is_none() {
                if before != i.regexp_generation {
                    trace.entry.last = i.regexp_last.as_ref().map(|m| m.with_ctor(()));
                }
                trace.entry.realm = Rc::downgrade(&i.global);
                trace.entry.result = v.clone();
                if trace.entry.fits() {
                    cache.entry.replace(Some(Box::new(trace.entry)));
                    cache.enabled.set(true);
                }
            }
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Completion, Engine};

    fn eval(engine: &mut Engine, src: &str) -> String {
        match engine.eval(src, false).unwrap() {
            Completion::Value(v) => v,
            Completion::Throw { name, message } => panic!("{name}: {message}"),
        }
    }

    fn warm(src: &str) -> Engine {
        let mut engine = Engine::new();
        engine.set_tier(Tier::Jit);
        engine.set_tier_threshold(0);
        eval(&mut engine, src);
        let f = engine
            .interp
            .global
            .borrow()
            .props
            .get("query")
            .unwrap()
            .value();
        let f = f.as_obj().unwrap().borrow();
        let Callable::User(u) = &f.call else { panic!() };
        let chunk = u.func.code.get().unwrap().as_ref().unwrap();
        assert!(chunk
            .text_calls
            .entry
            .borrow()
            .as_ref()
            .is_some_and(|e| e.hits > 0));
        engine
    }

    #[test]
    fn guarded_reads_and_match_state() {
        let mut engine = warm(
            r#"
            var rows=[{body:"🥭x7"}];
            function query() {
                var re=/x(\d)/g, m=re.exec(rows[0].body);
                return m ? m[1]+"/"+m.index+"/"+re.lastIndex : "none";
            }
            query(); /other(.)/.exec("other!"); query();
        "#,
        );
        assert_eq!(
            eval(
                &mut engine,
                r#"[query(),RegExp.$1,RegExp.leftContext,RegExp.input].join("|")"#
            ),
            "7/2/4|7|🥭|🥭x7"
        );
        assert_eq!(eval(&mut engine, r#"rows[0].body="x8"; query()"#), "8/0/2");
        assert_eq!(
            eval(
                &mut engine,
                r#"query(); rows=[{body:"bad"}]; query(); /other(.)/.exec("other!"); query()+RegExp.$1"#
            ),
            "none!"
        );
        assert_eq!(
            eval(
                &mut engine,
                r#"
            var gets=0;
            Object.defineProperty(rows[0],"body",{get(){ gets++; throw "stop"; }});
            try { query(); } catch(e) { e+gets }
        "#
            ),
            "stop1"
        );
    }

    #[test]
    fn method_and_prototype_invalidation() {
        let src = r#"
            function query(s) {
                var fields=s.split(/,/);
                var out=[];
                out.push(fields[0].replace(/(a)/g,"$1!"));
                return out.join("|");
            }
            query("a,b"); query("a,b");
        "#;
        for change in [
            "RegExp.prototype.exec=function(){ throw 'changed'; }",
            "Object.defineProperty(RegExp,Symbol.species,{get(){throw 'changed'}})",
            "Object.defineProperty(RegExp.prototype,'global',{get(){throw 'changed'}})",
            "String.prototype.replace=function(){ throw 'changed' }",
            "Array.prototype.join=function(){ throw 'changed' }",
            "Object.defineProperty(Array.prototype,'0',{set(v){throw 'changed'}})",
        ] {
            let mut engine = warm(src);
            assert_eq!(
                eval(
                    &mut engine,
                    &format!(r#"{change}; try {{query("a,b")}} catch(e) {{e}}"#)
                ),
                "changed",
                "{change}"
            );
        }
    }

    #[test]
    fn changing_paths_and_escaping_values() {
        let mut engine = warm(
            r#"
            function query(s, mode) {
                var m=/(.)/u.exec(s);
                if(mode) return m;
                return m[0];
            }
            query("a",false); query("a",false);
        "#,
        );
        assert_eq!(
            eval(
                &mut engine,
                r#"
            var a=query("a",true); a[0]="bad";
            var b=query("a",true);
            [a===b,b[0],query("😀",false)].join("|")
        "#
            ),
            "false|a|😀"
        );
        assert_eq!(
            eval(
                &mut engine,
                r#"
            var hits=0, shared=/(.)/g;
            function step(s) {
                var x=/z/.exec(s);
                return shared.exec(s)[1];
            }
            function effect(s) {
                return s.replace(/./,function(){hits++;return hits+""});
            }
            step("xy")+step("xy")+shared.lastIndex+effect("a")+effect("a")
        "#
            ),
            "xy212"
        );
    }

    #[test]
    fn numeric_guards_distinguish_negative_zero() {
        let mut engine = warm(
            r#"
            function query(n) { var m=/x/.exec("x"); return 1/n; }
            query(0); query(0);
        "#,
        );
        assert_eq!(eval(&mut engine, "query(-0)"), "-Infinity");
    }
}
