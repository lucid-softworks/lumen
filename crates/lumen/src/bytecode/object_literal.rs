//! Data-object literals: shared templates for static keys, own-property writes for dynamic keys.
use super::{Bail, CResult, Compiler, Op};
use crate::ast::{Expr, MemberKind, PropDef, PropKey};
use std::rc::Rc;

impl Compiler {
    pub(super) fn object_literal(&mut self, props: &[PropDef]) -> CResult {
        if props.iter().any(|prop| {
            if let PropDef::Method { key, func } = prop {
                return static_key(key).is_none() || func.scan_flags() & crate::ast::SCAN_HOME != 0;
            }
            matches!(
                prop,
                PropDef::Spread(_) | PropDef::Getter { .. } | PropDef::Setter { .. }
            ) || matches!(prop,
            PropDef::KeyValue { key: PropKey::Computed(expr), .. }
                if !matches!(unparen(expr), Expr::Str(_)))
        }) {
            return self.dynamic_object_literal(props);
        }
        let mut keys = Vec::with_capacity(props.len());
        let count = u16::try_from(props.len()).map_err(|_| Bail)?;
        for prop in props {
            let key = match prop {
                PropDef::KeyValue { key, .. } | PropDef::Method { key, .. } => key,
                _ => return Err(Bail),
            };
            let name = static_key(key).ok_or(Bail)?;
            if name.starts_with('#')
                || (name == "__proto__" && !matches!(key, PropKey::Computed(_)))
            {
                return Err(Bail);
            }
            // Computed constant strings perform no coercion or user code. Their value and
            // anonymous-function naming are exactly the same as a direct string key.
            match prop {
                PropDef::KeyValue { value, .. } => self.named_expr(value, &name)?,
                // Without super or direct eval a concise method only needs
                // its enclosing environment. Keep its method flags intact.
                PropDef::Method { func, .. } => self.emit_closure(func, Some(&name)),
                _ => unreachable!(),
            }
            keys.push(name);
        }
        // Values may add their own names, so append the contiguous key range afterwards.
        let start = self.names.len() as u32;
        self.names
            .extend(keys.iter().map(|key| Rc::from(key.as_str())));
        let template = self.object_template(&keys);
        self.emit(Op::MakeObject(start, count, template));
        Ok(())
    }

    fn dynamic_object_literal(&mut self, props: &[PropDef]) -> CResult {
        self.emit(Op::MakeObject(0, 0, u32::MAX));
        for prop in props {
            if let PropDef::Spread(source) = prop {
                self.expr(source)?;
                self.emit(Op::SpreadLiteral);
                continue;
            }
            let key = match prop {
                PropDef::KeyValue { key, .. }
                | PropDef::Method { key, .. }
                | PropDef::Getter { key, .. }
                | PropDef::Setter { key, .. } => key,
                _ => return Err(Bail),
            };
            // Keep the literal itself below each temporary property Reference. Key coercion
            // happens before value evaluation; the definition must bypass prototype setters.
            self.emit(Op::Dup);
            if let Some(name) = static_key(key) {
                if name.starts_with('#')
                    || (name == "__proto__" && !matches!(key, PropKey::Computed(_)))
                {
                    return Err(Bail);
                }
                let key = self.const_idx(crate::value::Value::from_string(name));
                self.emit(Op::Const(key));
            } else if let PropKey::Computed(expr) = key {
                self.expr(expr)?;
            } else {
                return Err(Bail);
            }
            self.emit(Op::ToPropKey);
            let (func, kind) = match prop {
                PropDef::KeyValue { value, .. } => {
                    self.expr(value)?;
                    self.emit(Op::DefineLiteralData(crate::eval::is_anonymous_fn(value)));
                    continue;
                }
                PropDef::Method { func, .. } => (func, MemberKind::Method),
                PropDef::Getter { func, .. } => (func, MemberKind::Get),
                PropDef::Setter { func, .. } => (func, MemberKind::Set),
                _ => return Err(Bail),
            };
            let index = self.funcs.len() as u32;
            self.funcs.push(func.clone());
            self.emit(Op::DefineLiteralMethod(index, kind));
        }
        Ok(())
    }

    fn object_template(&mut self, keys: &[String]) -> u32 {
        // Duplicate keys need insertion semantics instead of one template slot per property.
        let mut sorted: Vec<_> = keys.iter().collect();
        sorted.sort();
        if !keys.is_empty() && sorted.windows(2).all(|pair| pair[0] != pair[1]) {
            self.obj_maps += 1;
            self.obj_maps - 1
        } else {
            u32::MAX
        }
    }
}

fn unparen(mut expr: &Expr) -> &Expr {
    while let Expr::Paren(inner) = expr {
        expr = inner;
    }
    expr
}

fn static_key(key: &PropKey) -> Option<String> {
    match key {
        PropKey::Ident(key) => Some(key.clone()),
        PropKey::Str(key) => Some(key.to_string()),
        PropKey::Computed(expr) => match unparen(expr) {
            Expr::Str(key) => Some(key.to_string()),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::Stmt;
    use crate::bytecode::{compile, Op};

    #[test]
    fn spread_literal_preserves_order_symbols_and_abrupt_completion() {
        let source = r#"
            function copy(x, y) { return {a: 0, ...x, ...y, b: 4}; }
            const key = Symbol();
            let reads = 0;
            const src = {get a() { reads++; delete this.b; return 2 }, b: 3, [key]: 5};
            Object.defineProperty(src, "hidden", {value: 9});
            for (let i = 0; i < 50; ++i) {
                const out = copy(src, null);
                if (out.a !== 2 || out.b !== 4 || out[key] !== 5 || "hidden" in out ||
                    Object.keys(out).join() !== "a,b" || reads !== i + 1) throw "copy";
            }
            try {
                copy({get a(){ throw 42 }}, src);
                throw "missed";
            } catch (e) { if (e !== 42 || reads !== 50) throw "order"; }
            "passed"
        "#;
        let stmts =
            crate::parser::parse_script(source, false).unwrap_or_else(|e| panic!("{}", e.message));
        let Stmt::FuncDecl(f) = &stmts[0] else {
            panic!("function expected")
        };
        assert!(compile(f)
            .expect("spread should compile")
            .jit_ops()
            .iter()
            .any(|op| matches!(op, Op::SpreadLiteral)));
        for tier in [
            super::super::Tier::Interp,
            super::super::Tier::Bytecode,
            super::super::Tier::Jit,
        ] {
            let mut engine = crate::Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            let result = engine
                .eval(source, false)
                .unwrap_or_else(|e| panic!("{}", e.message));
            assert!(matches!(result, crate::Completion::Value(v) if v == "passed"));
        }
    }

    #[test]
    fn methods_compile_and_proto_setters_keep_outer_compilation() {
        for literal in [
            "{get value(){return x.value}}",
            "{set value(v){x.value=v}}",
            "{method(){return x.value}}",
            "{__proto__:x}",
        ] {
            for (body, expected) in [
                (
                    format!("return ({literal});"),
                    !literal.contains("__proto__"),
                ),
                (format!("return () => ({literal});"), true),
                (format!("return function(){{return ({literal})}};"), true),
            ] {
                let source = format!("function outer(x){{{body}}}");
                let stmts = crate::parser::parse_script(&source, false)
                    .unwrap_or_else(|e| panic!("{}", e.message));
                let Stmt::FuncDecl(f) = &stmts[0] else {
                    panic!("function expected")
                };
                assert_eq!(compile(f).is_some(), expected, "{source}");
            }
        }
    }

    #[test]
    fn literal_closures_preserve_captured_values_and_accessors() {
        for tier in [
            super::super::Tier::Interp,
            super::super::Tier::Bytecode,
            super::super::Tier::Jit,
        ] {
            let mut engine = crate::Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            let result = engine
                .eval(
                    r#"
                function outer(x) {
                    return () => ({...x, get doubled(){return x.value*2},
                        set changed(v){x.value=v}, method(){return x.value}});
                }
                const source={value:3}; const closure=outer(source);
                const first=closure(); first.changed=7;
                const second=closure();
                if(first.value!==3 || first.doubled!==14 || first.method()!==7 ||
                   second.value!==7 || second===first) throw 'capture';
                function make(key) { return { [key](){return super.n + this.m}, get val(){return this.m}, set val(v){this.m=v} }; }
                const sym=Symbol("sum"), obj=make(sym);
                Object.setPrototypeOf(obj,{n:2}); obj.val=3;
                if(obj.val!==3 || obj[sym]()!==5 || obj[sym].name!=="[sum]") throw "method";
                Object.setPrototypeOf(obj,{n:5});
                if(obj[sym]()!==8) throw "home";
                'passed'
            "#,
                    false,
                )
                .unwrap_or_else(|e| panic!("{}", e.message));
            assert!(matches!(result, crate::Completion::Value(v) if v == "passed"));
        }
    }

    #[test]
    fn computed_constant_keys_use_the_object_template_path() {
        let stmts = crate::parser::parse_script(
            "function f(v) { return {['x']:v, [('y')]:v, ['__proto__']:v}; }",
            false,
        )
        .unwrap_or_else(|e| panic!("{}", e.message));
        let Stmt::FuncDecl(f) = &stmts[0] else {
            panic!("function expected")
        };
        let chunk = compile(f).expect("static keys should compile");
        assert!(chunk
            .jit_ops()
            .iter()
            .any(|op| matches!(op, Op::MakeObject(_,3,site) if *site != u32::MAX)));
    }
}
