//! Shared lexical layouts and per-call binding values for compiled closures.
use super::{CapInit, Chunk};
use crate::ast::Function;
use crate::interpreter::{Binding, BindingLayout, Env, Interp, VarMap};
use crate::value::Value;
use std::rc::Rc;

pub(super) struct ActivationLayout {
    pub(super) bindings: Rc<BindingLayout>,
    init_slots: Vec<usize>,
    deferred: Option<Rc<[Option<Rc<Function>>]>>,
    name_slots: Vec<Option<usize>>,
    this_slot: Option<usize>,
}

fn init_name(init: &CapInit) -> &Rc<str> {
    match init {
        CapInit::Param(_, name)
        | CapInit::PatternParam(name)
        | CapInit::Var(name)
        | CapInit::Fn(_, name)
        | CapInit::Lexical(name, _) => name,
    }
}

impl ActivationLayout {
    fn base(&self, env: &Env) -> *mut Binding {
        let mut scope = env.borrow_mut();
        if scope.vars.generation() != 0 {
            return std::ptr::null_mut();
        }
        scope
            .vars
            .layout_base(&self.bindings)
            .unwrap_or(std::ptr::null_mut())
    }
    pub(super) fn new(
        inits: &[CapInit],
        env_this: bool,
        names: &[Rc<str>],
        funcs: &[Rc<Function>],
    ) -> Option<Self> {
        if inits.is_empty() && !env_this {
            return None;
        }
        let bindings = BindingLayout::new(
            inits
                .iter()
                .map(|init| init_name(init).clone())
                .chain(env_this.then(|| Rc::from("this"))),
        );
        // Keep small scopes on the contiguous native layout. A collision
        // requires ordered hoisting only for the affected binding.
        let deferred = if cfg!(target_arch = "x86_64") && inits.len() >= 8 {
            let mut entries = vec![None; bindings.len()];
            let mut seen = vec![false; bindings.len()];
            for init in inits {
                let slot = bindings.slot(init_name(init)).unwrap();
                if std::mem::replace(&mut seen[slot], true) {
                    entries[slot] = None;
                } else if let CapInit::Fn(index, _) = init {
                    let f = &funcs[*index as usize];
                    if !(f.is_async || f.is_generator || f.is_arrow || f.is_method) {
                        entries[slot] = Some(f.clone());
                    }
                }
            }
            (entries.iter().flatten().count() >= 8).then(|| Rc::from(entries))
        } else {
            None
        };
        Some(Self {
            deferred,
            init_slots: inits
                .iter()
                .map(|init| bindings.slot(init_name(init)).unwrap())
                .collect(),
            name_slots: names.iter().map(|name| bindings.slot(name)).collect(),
            this_slot: env_this.then(|| bindings.slot("this").unwrap()),
            bindings,
        })
    }

    pub(super) fn binding_mut<'a>(
        &self,
        vars: &'a mut VarMap,
        name: usize,
    ) -> Option<&'a mut Binding> {
        vars.layout_binding_mut(&self.bindings, self.name_slots[name]?)
    }

    pub(super) fn make_env(
        &self,
        chunk: &Chunk,
        interp: &Interp,
        parent: &Env,
        this: &Value,
        args: &[Value],
    ) -> Env {
        let act = crate::interpreter::new_var_scope_with_bindings(
            Some(parent.clone()),
            if self.deferred.is_some() {
                VarMap::default()
            } else {
                VarMap::from_layout(self.bindings.clone())
            },
        );
        {
            let mut scope = act.borrow_mut();
            if let Some(functions) = &self.deferred {
                scope.vars =
                    VarMap::deferred(self.bindings.clone(), functions.clone(), &act, interp);
            }
            for (init, &slot) in chunk.cap_inits.iter().zip(&self.init_slots) {
                let binding = match init {
                    CapInit::Param(k, _) => Binding::data(
                        args.get(*k as usize).cloned().unwrap_or(Value::Undefined),
                        true,
                        true,
                    ),
                    // Layout slots start as initialized mutable undefined bindings. A same-name
                    // var must not overwrite an earlier parameter, matching declaration hoisting.
                    CapInit::Var(_) | CapInit::Fn(..) => continue,
                    CapInit::PatternParam(_) => Binding::data(Value::Undefined, true, false),
                    CapInit::Lexical(_, is_const) => {
                        Binding::lexical(Value::Undefined, !is_const, false)
                    }
                };
                *scope.vars.layout_binding_mut(&self.bindings, slot).unwrap() = binding;
            }
            if let Some(slot) = self.this_slot {
                *scope.vars.layout_binding_mut(&self.bindings, slot).unwrap() =
                    Binding::data(this.clone(), false, true);
            }
        }
        // Hoisted closures capture the completed activation and overwrite parameter/var
        // collisions in declaration order, without retaining a per-call list of names.
        for (init, &slot) in chunk.cap_inits.iter().zip(&self.init_slots) {
            if let CapInit::Fn(index, _) = init {
                if self
                    .deferred
                    .as_ref()
                    .is_some_and(|functions| functions[slot].is_some())
                {
                    continue;
                }
                let value = interp.make_function(chunk.funcs[*index as usize].clone(), act.clone());
                *act.borrow_mut()
                    .vars
                    .layout_binding_mut(&self.bindings, slot)
                    .unwrap() = Binding::data(value, true, true);
            }
        }
        act
    }
}

impl Chunk {
    /// Each closure gets the same immutable value from this iteration. Objects
    /// retain identity, and const writes in the nested function still throw.
    pub(super) fn make_loop_closure(
        &self,
        i: &Interp,
        env: &Env,
        slots: &[Value],
        func: u32,
        name: u32,
        slot: u16,
    ) -> Value {
        let local = crate::interpreter::new_scope(Some(env.clone()));
        local.borrow_mut().vars.insert(
            self.slot_names[slot as usize].clone(),
            Binding::data(slots[slot as usize].clone(), false, true),
        );
        i.make_named_function(
            self.funcs[func as usize].clone(),
            local,
            self.consts.get(name as usize),
        )
    }

    pub(crate) fn jit_capture_base(&self, env: &Env) -> *mut Binding {
        self.activation_layout
            .as_ref()
            .map_or(std::ptr::null_mut(), |layout| layout.base(env))
    }

    pub(crate) fn jit_capture_offset(&self, name: u32) -> Option<usize> {
        self.activation_layout.as_ref()?.name_slots[name as usize]?
            .checked_mul(std::mem::size_of::<Binding>())
    }
}

#[cfg(test)]
mod tests {
    use crate::bytecode::Tier;
    use crate::interpreter::Binding;
    use crate::value::{set_builtin, Callable, Value};
    use crate::{Completion, Engine};

    #[test]
    fn optional_local_call_skips_arguments_and_remaining_chain() {
        let source = r#"
            function call(fn) { return fn?.(++count).value; }
            function captured(fn) {
                const keep = () => fn;
                return fn?.(...[keep()]).value;
            }
            function early() { return fn?.(++count); let fn; }
            let count = 0;
            function strict(x) { "use strict"; return {value: this === undefined && x}; }
            for (let i = 1; i <= 40; ++i) {
                if (call(null) !== undefined || call(undefined) !== undefined) throw "nullish";
                if (call(strict) !== i || captured(strict) !== strict) throw "receiver";
                try { early(); throw "tdz"; } catch (e) {
                    if (!(e instanceof ReferenceError) || count !== i) throw e;
                }
            }
            "passed"
        "#;
        check_activations(source, &[true, true, true]);
    }

    #[test]
    fn object_defaults_and_assignments_preserve_scope_and_order() {
        let source = r#"
            function make({x = settings.x} = {}, {y = settings.y} = {}) {
                return () => x + y;
            }
            function read(obj) {
                let x, y;
                const result = ({a: x, b: y} = obj);
                return result === obj && x === 3 && y === 4;
            }
            function early(obj) { ({a: x} = obj); let x; }
            function later({x = settings.x} = {}, settings) { return x; }
            function shadow({x = settings.x} = {}) { var settings = {}; return x; }
            function immutable(obj) { const x = 1; ({a: x} = obj); }
            function dynamic(obj) {
                const lookup = () => injected;
                if (lookup() !== 1) throw "outer";
                eval("var injected = 2");
                if (lookup() !== 2) throw "eval";
                with (obj) {
                    if (injected !== 3 || read() !== 3) throw "with";
                    obj[Symbol.unscopables] = {injected: true};
                    if (injected !== 2) throw "unscopables";
                }
            }
            let injected = 1, log = "", seed = 1;
            const settings = {
                get x() { log += "x"; return seed; },
                get y() { log += "y"; return 10; }
            };
            const obj = {
                get a() { log += "a"; return 3; },
                get b() { log += "b"; return 4; }
            };
            for (let i = 1; i <= 40; ++i) {
                dynamic({injected: 3, read() { return this.injected; }});
                log = "";
                seed = i;
                const first = make();
                seed++;
                const second = make({x: 0}, undefined);
                if (first() !== i + 10 || second() !== 10 || log !== "xyy") throw "defaults";
                if (!read(obj) || log !== "xyyab") throw "assignment";
                try { early(obj); throw "early"; } catch (e) {
                    if (!(e instanceof ReferenceError) || log !== "xyyaba") throw e;
                }
                try { later({}, settings); throw "later"; } catch (e) {
                    if (!(e instanceof ReferenceError)) throw e;
                }
                if (shadow() !== seed) throw "shadow";
                try { immutable(obj); throw "const"; } catch (e) {
                    if (!(e instanceof TypeError)) throw e;
                }
                try { read(null); throw "null"; } catch (e) {
                    if (!(e instanceof TypeError)) throw e;
                }
            }
            "passed"
        "#;
        check_activations(source, &[true, true, true, false, false, false, false]);
    }

    #[test]
    fn object_parameters_keep_positional_arguments_and_outer_defaults() {
        let source = r#"
            function mixed(first, {x, y: alias = fallback}, last, { z = 5 }) {
                return () => [first, x, alias, last, z].join();
            }
            function maker(value) {
                return function read({field = value}) { return field; };
            }
            function shadowed({x = fallback}) { var fallback = 1; return x; }
            function later({x = next}, next) { return x; }
            function shadowMaker(outer) {
                return function inner({a = outer}) { var outer = 55; return a; };
            }
            let fallback = 10, events = "";
            const a = {get x(){ events += "x"; return 2; },
                       get y(){ events += "y"; return undefined; }};
            const b = {get z(){ events += "z"; return 0; }};
            for (let i=0; i<50; i++) {
                events = "";
                fallback = i;
                const result = mixed(1, a, 4, b);
                if (events !== "xyz" || result() !== "1,2," + i + ",4,0") throw "order";
                if (mixed(1,{x:2,y:null},4,{})() !== "1,2,,4,5") throw "default";
                if (maker(i)({}) !== i || shadowMaker(i)({}) !== i || shadowed({}) !== i) throw "scope";
                let tdz = false;
                try { later({}, 7); } catch(e) { tdz = e instanceof ReferenceError; }
                if (!tdz) throw "tdz";
            }
            events = "";
            try { mixed(1, null, 4, b); throw "null"; }
            catch(e) { if (!(e instanceof TypeError) || events !== "") throw e; }
            "passed"
        "#;
        check_activations(source, &[true, true, false, false, true]);
    }

    fn check_activations(source: &str, expected: &[bool]) {
        let stmts =
            crate::parser::parse_script(source, false).unwrap_or_else(|e| panic!("{}", e.message));
        for (stmt, accepted) in stmts[..expected.len()].iter().zip(expected.iter().copied()) {
            let crate::ast::Stmt::FuncDecl(f) = stmt else {
                panic!()
            };
            assert_eq!(
                crate::bytecode::compile(f).is_some(),
                accepted,
                "{:?}",
                f.name
            );
        }
        let snapshot = crate::compile_snapshot(source).unwrap();
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            for cached in [false, true] {
                let mut engine = Engine::new();
                engine.set_tier(tier);
                engine.set_tier_threshold(0);
                let result = if cached {
                    engine.eval_snapshot(&snapshot, false)
                } else {
                    engine.eval(source, false)
                }
                .unwrap_or_else(|e| panic!("{}", e.message));
                match result {
                    Completion::Value(v) => assert_eq!(v, "passed"),
                    Completion::Throw { name, message } => panic!("{tier:?} {name} {message}"),
                }
            }
        }
    }

    #[test]
    fn hoisted_siblings_keep_identity_across_collection_and_reassignment() {
        let source = r#"
            function make(seed,overridden) {
                return [() => [A,b,c,d,e,f,g,h], () => b = () => 99, () => overridden(), () => gen];
                function overridden() { return seed + 2; }
                function* gen() { yield seed; }
                function A(x) { this.value = x + seed; }
                function b(n) { return n ? c(n-1) : seed; }
                function c(n) { return n ? b(n-1) : seed+1; }
                function d() {} function e() {} function f() {}
                function g() {} function h() {}
            }
            var left = make(4,0), right = make(7,0);
        "#;
        let stmts =
            crate::parser::parse_script(source, false).unwrap_or_else(|e| panic!("{}", e.message));
        let crate::ast::Stmt::FuncDecl(func) = &stmts[0] else {
            panic!()
        };
        let chunk = crate::bytecode::compile(func).expect("factory should compile");
        if cfg!(target_arch = "x86_64") {
            let mut engine = Engine::new();
            let layout = chunk.activation_layout.as_ref().unwrap();
            let env = layout.make_env(
                &chunk,
                &engine.interp,
                &engine.interp.global_env,
                &Value::Undefined,
                &[],
            );
            let count = || env.borrow().vars.resident_values().count();
            let initial = count();
            assert_eq!(initial + 8, env.borrow().vars.keys().count());
            engine.interp.gc_collect();
            assert_eq!(initial, count());
            env.borrow().vars.get("b").unwrap();
            env.borrow().vars.get("b").unwrap();
            assert_eq!(initial + 1, count());
            env.borrow_mut()
                .vars
                .insert("extra", Binding::data(Value::Undefined, true, true));
            assert_eq!(initial + 9, count());
        }
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            engine
                .eval(source, false)
                .unwrap_or_else(|e| panic!("{}", e.message));
            engine.interp.gc_collect();
            let result = engine
                .eval(
                    r#"
                if(left[2]()!==6 || right[3]()().next().value!==7) throw "hoist";
                right[1]();
                const a=left[0](), r=right[0](), A=a[0];
                if (A.name !== "A" || A.length !== 1 || A.prototype.constructor !== A ||
                    (new A(2)).value !== 6 || a[1](3)!==5 || r[1]()!==99) throw "function";
                for(let i=0;i<8;i++) {
                    if(a[i]!==left[0]()[i] || a[i]===r[i]) throw "identity";
                }
                left[1]();
                if(a[2](1)!==99 || a[1]===left[0]()[1]) throw "assignment";
                'passed'
            "#,
                    false,
                )
                .unwrap_or_else(|e| panic!("{}", e.message));
            assert!(matches!(result,Completion::Value(v) if v=="passed"));
        }
    }

    #[test]
    fn object_parameter_reads_in_order_and_captures_each_call() {
        let source = r#"
            const make = ({a: x, b}) => () => x++ + b;
            let order = "";
            const obj = { get a() { order += "a"; return 10; },
                          get b() { order += "b"; return 5; } };
            const one = make(obj), two = make(obj);
            let caught = false;
            try { make(null); } catch(e) { caught = e instanceof TypeError; }
            [order, one(), two(), one(), caught].join()
        "#;
        let body =
            crate::parser::parse_script(source, false).unwrap_or_else(|e| panic!("{}", e.message));
        let crate::ast::Stmt::VarDecl { decls, .. } = &body[0] else {
            panic!()
        };
        let Some(crate::ast::Expr::Func(f)) = &decls[0].1 else {
            panic!()
        };
        assert!(crate::bytecode::compile(f).is_some());
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            assert!(matches!(engine.eval(source, false).unwrap(),
                Completion::Value(v) if v == "abab,15,15,16,true"));
        }
    }

    #[test]
    fn captured_block_constants_keep_their_initialization_and_identity() {
        let source = r#"
            function make(value, early) {
                if (value) {
                    const read = () => saved;
                    if (early) return read;
                    const saved = value;
                    { let saved = 0; saved++; if (saved !== 1) throw 'shadow'; }
                    return [read, () => { saved = -1; }];
                }
                return null;
            }
            function choose(value) {
                switch (value) {
                    case 0: return () => result;
                    default: const result = value; return () => result;
                }
            }
            function unpack(obj) {
                if (obj) {
                    const {value: saved} = obj;
                    return () => saved;
                }
            }
            for (let i = 1; i <= 120; i++) {
                if (unpack({value: i})() !== i) throw 'object';
                const a = make(i, false), b = make(i + 1, false);
                if (make(0, false) !== null || b[0]() !== i+1 || choose(i)() !== i) throw 'value';
                try { a[1](); throw 'write'; } catch (e) { if (!(e instanceof TypeError)) throw e; }
                if (a[0]() !== i) throw 'changed';
                for (const read of [make(i, true), choose(0)]) {
                    try { read(); throw 'tdz'; } catch (e) { if (!(e instanceof ReferenceError)) throw e; }
                }
            }
            'passed'
        "#;
        let stmts =
            crate::parser::parse_script(source, false).unwrap_or_else(|e| panic!("{}", e.message));
        for stmt in &stmts[..3] {
            let crate::ast::Stmt::FuncDecl(func) = stmt else {
                panic!("expected function")
            };
            let chunk = crate::bytecode::compile(func).expect("block capture should compile");
            assert!(chunk
                .cap_inits
                .iter()
                .any(|init| matches!(init, super::CapInit::Lexical(_, true))));
        }
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            let result = engine
                .eval(source, false)
                .unwrap_or_else(|e| panic!("{}", e.message));
            assert!(matches!(result, Completion::Value(v) if v == "passed"));
        }
    }

    #[test]
    fn block_constants_requiring_distinct_bindings_stay_out_of_the_activation() {
        let source = r#"
            function repeated(xs) {
                const out = [];
                for (const x of xs) { const y = x; out.push(() => y); }
                return out;
            }
            function sibling(flag) {
                if (flag) { const x = 1; return () => x; }
                else { const x = 2; return () => x; }
            }
            function outer(flag) {
                if (flag) { const x = 1; return () => x; }
                return x;
            }
        "#;
        let stmts =
            crate::parser::parse_script(source, false).unwrap_or_else(|e| panic!("{}", e.message));
        for stmt in &stmts {
            let crate::ast::Stmt::FuncDecl(func) = stmt else {
                panic!("expected function")
            };
            assert!(crate::bytecode::compile(func).is_none(), "{:?}", func.name);
        }
    }

    #[test]
    fn constant_loop_heads_are_captured_per_iteration() {
        use crate::ast::Stmt;
        use crate::bytecode::{compile, Op};
        let source = r#"
            function collect(items) {
                const out = [];
                for (const item of items) {
                    const value = item.value;
                    if (value) out.push(() => item, () => { item = null; });
                }
                for (const item of items) out.push(() => item.value);
                return out;
            }
            const one = {value: 1}, two = {value: 2};
            for (let n=0; n<24; n++) {
                const f = collect([one, {value:0}, two]);
                if (f[0]() !== one || f[2]() !== two) throw 'wrong capture';
                if (f[4]() !== 1 || f[5]() !== 0 || f[6]() !== 2) throw 'sibling capture';
                try { f[1](); throw 'mutable'; } catch(e) { if (!(e instanceof TypeError)) throw e; }
                if (f[0]() !== one) throw 'changed';
            }
            'passed'
        "#;
        let stmts =
            crate::parser::parse_script(source, false).unwrap_or_else(|e| panic!("{}", e.message));
        let Stmt::FuncDecl(func) = &stmts[0] else {
            panic!()
        };
        let chunk = compile(func).expect("const capture should compile");
        assert!(chunk
            .jit_ops()
            .iter()
            .any(|op| matches!(op, Op::MakeLoopClosure(..))));
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            let result = engine
                .eval(source, false)
                .unwrap_or_else(|e| panic!("{}", e.message));
            assert!(matches!(result,Completion::Value(v) if v=="passed"));
        }
    }

    #[test]
    fn captured_loop_and_labelled_exits_reach_bytecode() {
        use crate::ast::Stmt;
        use crate::bytecode::{compile, Op};
        let script = crate::parser::parse_script(
            "function run() { const read = () => i; outer: { for (var i = 1; i < 4; i++) {
                 stop: if (read() === 2) break outer;
                 break;
             } } return read(); }
             function retain(i) { for (var i; false;) {} return () => i; }",
            false,
        )
        .unwrap_or_else(|e| panic!("{}", e.message));
        let [Stmt::FuncDecl(run), Stmt::FuncDecl(retain)] = script.as_slice() else {
            panic!("expected two functions");
        };
        let chunk = compile(run).expect("captured loop counter should compile");
        assert!(chunk
            .jit_ops()
            .iter()
            .any(|op| matches!(op, Op::StoreCap(_))));
        compile(retain).expect("captured parameter shared with loop head");
    }

    #[test]
    fn captured_access_survives_structural_change_during_a_native_callback() {
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            let mutate = engine
                .interp
                .make_native("mutate", 1, |_interp, _this, args| {
                    let object = args[0].as_obj().unwrap().borrow();
                    let Callable::User(user) = &object.call else {
                        panic!("closure")
                    };
                    let env = user.env.clone();
                    drop(object);
                    let mut scope = env.borrow_mut();
                    scope
                        .vars
                        .insert("injected", Binding::data(Value::Num(1.0), true, true));
                    for index in 0..20 {
                        scope.vars.insert(
                            format!("extra{index}"),
                            Binding::data(Value::Undefined, true, true),
                        );
                    }
                    Ok(Value::Undefined)
                });
            set_builtin(&engine.interp.global, "mutate", Value::Obj(mutate));
            let result = engine.eval(
                "function f() { let x={n:7}; const read=()=>x; mutate(read); x={n:9}; return x===read() && x.n===9; }\n\
                 function drive() { for(let i=0;i<500;i++) if(!f()) throw 'stale capture'; } drive(); 'passed'",
                false,
            ).unwrap();
            assert!(
                matches!(result, Completion::Value(ref v) if v == "passed"),
                "{tier:?}: unexpected completion"
            );
        }
    }
}
