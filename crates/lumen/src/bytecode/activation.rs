//! Shared lexical layouts and per-call binding values for compiled closures.
use super::{CapInit, Chunk};
use crate::interpreter::{Binding, BindingLayout, Env, Interp, VarMap};
use crate::value::Value;
use std::rc::Rc;

pub(super) struct ActivationLayout {
    pub(super) bindings: Rc<BindingLayout>,
    init_slots: Vec<usize>,
    name_slots: Vec<Option<usize>>,
    this_slot: Option<usize>,
}

fn init_name(init: &CapInit) -> &Rc<str> {
    match init {
        CapInit::Param(_, name)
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
    pub(super) fn new(inits: &[CapInit], env_this: bool, names: &[Rc<str>]) -> Option<Self> {
        if inits.is_empty() && !env_this {
            return None;
        }
        let bindings = BindingLayout::new(
            inits
                .iter()
                .map(|init| init_name(init).clone())
                .chain(env_this.then(|| Rc::from("this"))),
        );
        Some(Self {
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
            VarMap::from_layout(self.bindings.clone()),
        );
        {
            let mut scope = act.borrow_mut();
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
                    CapInit::Lexical(_, is_const) => {
                        Binding::data(Value::Undefined, !is_const, false)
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
                return out;
            }
            const one = {value: 1}, two = {value: 2};
            for (let n=0; n<24; n++) {
                const f = collect([one, {value:0}, two]);
                if (f[0]() !== one || f[2]() !== two) throw 'wrong capture';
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
