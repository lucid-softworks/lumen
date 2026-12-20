//! Compiled for-in with identifier heads and shared oracle enumeration.
use super::{Bail, CResult, Compiler, Home, LoopCtx, Op};
use crate::ast::{DeclKind, Expr, Stmt};
use crate::interpreter::{Abrupt, Interp};
use crate::value::Value;

impl Compiler {
    pub(super) fn for_in_statement(
        &mut self,
        kind: Option<DeclKind>,
        name: &str,
        right: &Expr,
        body: &Stmt,
    ) -> CResult {
        // Captured loop bindings require a fresh environment each iteration.
        if matches!(kind, Some(DeclKind::Let | DeclKind::Const))
            && self.env_names.contains_key(name)
            && !self.homed_lexicals.contains(name)
        {
            return Err(Bail);
        }
        let labels = std::mem::take(&mut self.pending_labels);
        self.scopes.push(Vec::new());
        let result = self.for_in_scope(kind, name, right, body, labels);
        self.scopes.pop();
        result
    }

    fn for_in_scope(
        &mut self,
        kind: Option<DeclKind>,
        name: &str,
        right: &Expr,
        body: &Stmt,
        labels: Vec<String>,
    ) -> CResult {
        let lexical = matches!(kind, Some(DeclKind::Let | DeclKind::Const));
        let binding = if lexical {
            let slot = self.fresh_slot(name);
            self.scope_bind(name, slot, kind == Some(DeclKind::Const));
            self.tdz_slots.insert(slot);
            self.emit(Op::Tdz(slot)); // Head binding shadows outer names while RHS evaluates.
            Some(Home::Slot(slot, false))
        } else {
            // A var head assigns its already-hoisted binding; a bare name resolves through
            // the enclosing scopes. Neither introduces a loop-local shadow of that binding.
            match self.home(name) {
                Some(Home::Slot(_, true) | Home::Env(true)) => return Err(Bail),
                home => home,
            }
        };
        self.expr(right)?;
        let base = self.fresh_slot("%for-in-base%");
        let keys = self.fresh_slot("%for-in-keys%");
        let cursor = self.fresh_slot("%for-in-cursor%");
        self.emit(Op::Dup);
        self.emit(Op::StoreLocal(base));
        self.emit(Op::ForInKeys);
        self.emit(Op::StoreLocal(keys));
        let zero = self.const_idx(Value::Num(0.0));
        self.emit(Op::Const(zero));
        self.emit(Op::StoreLocal(cursor));
        let head = self.ops.len();
        self.emit(Op::ForInStepL(base, keys, cursor));
        let exit = self.emit(Op::JumpIfFalse(0));
        match binding {
            Some(Home::Slot(slot, _)) => {
                if !lexical && self.tdz_slots.contains(&slot) {
                    // Assignment must reject an uninitialized existing lexical binding.
                    self.emit(Op::LoadLocal(slot));
                    self.emit(Op::Pop);
                }
                self.emit(Op::StoreLocal(slot));
            }
            Some(Home::Env(_)) => {
                let name = self.name_idx(name);
                self.emit(Op::StoreCap(name));
            }
            None => {
                let name = self.name_idx(name);
                self.emit_store_name(name);
            }
        }
        self.loops.push(LoopCtx {
            labels,
            entry_try_depth: self.try_depth,
            ..LoopCtx::default()
        });
        let result = self.stmt(body);
        let ctx = self.loops.pop().unwrap();
        result?;
        for at in ctx.continues {
            self.ops[at] = Op::Jump(head as u32);
        }
        self.emit(Op::Jump(head as u32));
        self.patch(exit);
        self.emit(Op::Pop); // Exhaustion's undefined placeholder.
        for at in ctx.breaks {
            self.patch(at);
        }
        Ok(())
    }
}

/// The snapshot is an internal array, never exposed to JS. Read its own storage directly so
/// array-prototype changes cannot alter enumeration. Release the borrow before proxy callbacks.
pub(super) fn step(
    i: &mut Interp,
    slots: &mut [Value],
    base: u16,
    keys: u16,
    cursor: u16,
) -> Result<Option<Value>, Abrupt> {
    let base = slots[base as usize].clone();
    let keys = slots[keys as usize]
        .as_obj()
        .expect("private key snapshot")
        .clone();
    let Value::Num(mut index) = slots[cursor as usize] else {
        unreachable!("private cursor")
    };
    loop {
        let position = index as usize;
        let key = keys
            .borrow()
            .props
            .get_index(index as u32)
            .map(|p| p.value());
        let Some(key) = key else { return Ok(None) };
        index += 1.0;
        slots[cursor as usize] = Value::Num(index);
        let Value::Str(name) = &key else {
            unreachable!("enumeration key is a string")
        };
        if let Value::Obj(obj) = &base {
            // Most snapshots still have the own key. A deletion may expose
            // an inherited property or a proxy, so misses need [[HasProperty]].
            let own = {
                let b = obj.borrow();
                b.ic_plain.get()
                    && matches!(b.exotic, crate::value::Exotic::None)
                    && b.props.contains_enumerated(name, position)
            };
            if !own && !i.js_has_property(&base, name)? {
                continue;
            }
        }
        return Ok(Some(key));
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::Stmt;
    use crate::bytecode::{compile, Op};

    #[test]
    fn var_and_existing_identifier_heads_compile() {
        for source in [
            "function f(obj) { let s=''; for(var k in obj) s+=k; return s+k; }",
            "function f(obj) { let k='', s=''; for(k in obj) s+=k; return s+k; }",
            "function f(obj) { for(globalKey in obj) {} return globalKey; }",
            "function f(obj) { let k=''; const get=()=>k; for(k in obj) {} return get(); }",
        ] {
            let body = crate::parser::parse_script(source, false)
                .unwrap_or_else(|e| panic!("{}", e.message));
            let Stmt::FuncDecl(f) = &body[0] else {
                panic!("function expected")
            };
            let chunk = compile(f).unwrap_or_else(|| panic!("should compile: {source}"));
            assert!(chunk
                .jit_ops()
                .iter()
                .any(|op| matches!(op, Op::ForInStepL(..))));
        }
    }

    #[test]
    fn lexical_enumeration_compiles_without_iterator_protocol() {
        let body = crate::parser::parse_script(
            "function f(obj) { let s=''; for(const k in obj) s+=k; return s; }",
            false,
        )
        .unwrap_or_else(|e| panic!("{}", e.message));
        let Stmt::FuncDecl(f) = &body[0] else {
            panic!("function expected")
        };
        let chunk = compile(f).expect("for-in should compile");
        assert!(chunk
            .jit_ops()
            .iter()
            .any(|op| matches!(op, Op::ForInStepL(..))));
        let cfg = crate::jit_ir::Cfg::build(&chunk).unwrap();
        let header = cfg.blocks()[cfg.loops()[0].header.0 as usize].start;
        assert!(matches!(
            crate::jit_ir::RegionIr::build_loop(&chunk, &cfg, header),
            Err(crate::jit_ir::IrError::UnmodeledLocalEffect { .. })
        ));
    }

    #[test]
    fn deleted_key_rechecks_inherited_proxy_before_yielding() {
        use crate::{bytecode::Tier, Completion, Engine};
        for tier in [Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            let result = engine
                .eval(
                    r#"
                let log='';
                const parent=new Proxy({b:2},{has(t,k){
                    log+=k; $262.gc(); return k in t;
                }});
                function scan(o) {
                    let keys='';
                    for (const k in o) {
                        keys+=k;
                        if (k==='a') {
                            delete o.b; delete o.c;
                            Object.setPrototypeOf(o,parent);
                        }
                    }
                    return keys;
                }
                const o={a:1,b:1,c:1,get d(){throw 'unexpected read'}};
                scan(o)+'/'+log
            "#,
                    false,
                )
                .unwrap();
            assert!(
                matches!(result,Completion::Value(v) if v=="abd/bc"),
                "{tier:?}"
            );
        }
    }
}
