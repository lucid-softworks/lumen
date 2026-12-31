//! Lower the whole application to Rust, then let the target Rust compiler
//! produce and link machine code. Never paste JS identifiers into Rust syntax:
//! names and strings are data, and all Rust symbols are compiler-generated.
use crate::ast::*;
use crate::Engine;
use std::collections::HashMap;
use std::fmt::Write;

type Output = Result<String, String>;

impl Engine {
    /// Use direct locals for the simple subset. Full JS activations need lexical
    /// metadata, live module cells and the runtime's coroutine machinery.
    pub fn native_source(
        &mut self,
        key: &str,
        src: &str,
        esm: bool,
    ) -> Result<(String, Option<Vec<u8>>), String> {
        if esm {
            self.interp
                .parse_and_register(key, Some(src.to_owned()))
                .map_err(|e| {
                    let v = crate::interpreter::abrupt_value(e);
                    self.interp
                        .to_string(&v)
                        .map(|s| s.to_string())
                        .unwrap_or_else(|_| "module resolution failed".into())
                })?;
        }
        if let Ok(source) = self.direct_source(key, src, esm) {
            return Ok((source, None));
        }
        let (image, gen) = self.compile_graph(key, src, esm, true, Some(Default::default()))?;
        Ok((gen.unwrap().source(), Some(image)))
    }

    fn direct_source(&mut self, key: &str, src: &str, esm: bool) -> Output {
        let mut compiler = Compiler::default();
        let mut main = String::new();
        if esm {
            // Allocate every scope and hoist declarations before running any
            // initializer. Back edges see live bindings, including TDZ errors.
            let mut graph = Vec::new();
            self.interp.collect_graph(key, &mut graph);
            for (id, name) in graph.iter().enumerate() {
                compiler.modules.insert(name.clone(), id);
                writeln!(main, "let m{id}=Scope::module(c,{name:?});").unwrap();
            }
            let mut run = String::new();
            for builtin in self.interp.builtin_leaves(&graph) {
                compiler.module(self, builtin, &mut main, &mut run)?;
            }
            compiler.module(self, key, &mut main, &mut run)?;
            main.push_str(&run);
        } else {
            let body = crate::parser::parse_script(src, false)
                .map_err(|e| format!("{} (line {})", e.message, e.line))?;
            main.push_str("let s=&Scope::root(c);");
            main.push_str(&compiler.statements(&body, true)?);
        }
        Ok(format!(
            r#"#![allow(unused,unreachable_code)]
use lumen_runtime::{{Runtime, Ctx, Value as V, native::*}};
{}
fn app(c:&mut Ctx)->Js {{ {main} Ok(V::Undefined) }}
fn main() {{
    if let Err(e) = Runtime::new().run_native({key:?},{esm},app) {{
        eprintln!("Uncaught {{e}}");
        std::process::exit(1);
    }}
}}"#,
            compiler.functions
        ))
    }
}

#[derive(Default)]
struct Compiler {
    // None keeps the full environment path for closures and dynamic bindings.
    locals: Option<HashMap<String, Local>>,
    linked: bool,
    functions: String,
    next: usize,
    modules: HashMap<String, usize>,
    visited: std::collections::HashSet<String>,
}

#[derive(Clone, Copy)]
struct Local {
    id: usize,
    mutable: bool,
    ready: bool,
}

// Reuse the direct compiler for strict functions inside linked programs.
// Captures, dynamic parameters, private names and unsupported syntax bail
// out during compilation, before any generated body can run.
pub(crate) fn direct_entry(f: &Function) -> Option<String> {
    if !f.is_strict
        || f.is_async
        || f.is_generator
        || f.is_arrow
        || (f.is_fn_expr && f.name.is_some())
        || f.scan_flags() & SCAN_ARGUMENTS != 0
    {
        return None;
    }
    let mut params = Vec::new();
    for p in &f.params {
        let Pattern::Ident(n) = &p.pattern else {
            return None;
        };
        if p.default.is_some() || p.rest {
            return None;
        }
        params.push(n);
    }
    Compiler::local_body(f, &params, true).ok()
}

impl Compiler {
    fn local(&self, name: &str) -> Result<Option<Local>, String> {
        let slot = self.locals.as_ref().and_then(|m| m.get(name)).copied();
        if slot.is_some_and(|v| !v.ready) {
            return Err("temporal dead zone".into());
        }
        Ok(slot)
    }

    fn reserve_locals(
        &mut self,
        kind: DeclKind,
        decls: &[(Pattern, Option<Expr>)],
    ) -> Result<(), String> {
        let Some(locals) = &mut self.locals else {
            return Ok(());
        };
        if !matches!(kind, DeclKind::Let | DeclKind::Const) {
            return Err("function-scoped declaration".into());
        }
        for (pat, _) in decls {
            let Pattern::Ident(name) = pat else {
                return Err("destructuring".into());
            };
            let id = locals.len();
            if locals
                .insert(
                    name.clone(),
                    Local {
                        id,
                        mutable: kind == DeclKind::Let,
                        ready: false,
                    },
                )
                .is_some()
            {
                return Err("shadowed local".into());
            }
        }
        Ok(())
    }

    fn local_body(f: &Function, params: &[&String], linked: bool) -> Output {
        let mut compiler = Self {
            linked,
            ..Self::default()
        };
        let mut slots = HashMap::new();
        let mut code = String::new();
        for (id, name) in params.iter().enumerate() {
            if slots
                .insert(
                    (*name).clone(),
                    Local {
                        id,
                        mutable: true,
                        ready: true,
                    },
                )
                .is_some()
            {
                return Err("duplicate parameter".into());
            }
            writeln!(
                code,
                "let mut l{id}=args.get({id}).cloned().unwrap_or_default();"
            )
            .unwrap();
        }
        compiler.locals = Some(slots);
        code.push_str(&compiler.statements(&f.body, true)?);
        Ok(code)
    }

    fn module(
        &mut self,
        engine: &Engine,
        key: &str,
        init: &mut String,
        run: &mut String,
    ) -> Result<(), String> {
        if !self.visited.insert(key.to_owned()) {
            return Ok(());
        }
        let rec = &engine.interp.module_recs[key];
        for dep in &rec.dep_keys {
            self.module(engine, dep, init, run)?;
        }
        let mut imports = String::new();
        for stmt in rec.body.iter() {
            if let Stmt::Import(decl) = stmt {
                if decl.attr_type.is_some() {
                    return Err("native import attributes".into());
                }
                let dep = &rec.resolved[decl.source.as_ref()];

                for spec in &decl.specs {
                    let (local, imported) = match spec {
                        ImportSpec::Default(local) => (local, "default"),
                        ImportSpec::Named { local, imported } => (local, imported.as_str()),
                        _ => return Err("native namespace or phased import".into()),
                    };
                    let (origin, name) = engine
                        .interp
                        .native_binding(dep, imported)
                        .ok_or_else(|| format!("cannot resolve export {imported:?} of {dep}"))?;
                    let id = self.modules[origin];
                    write!(imports, "s.import({local:?},&m{id},{name:?});").unwrap();
                }
            }
        }
        let id = self.modules[key];
        let (hoist, body) = self
            .parts(&rec.body, true)
            .map_err(|e| format!("{key}: {e}"))?;
        writeln!(init, "{{let s=&m{id}; {imports} {hoist}}}").unwrap();
        writeln!(run, "{{let s=&m{id}; {body}}}").unwrap();
        Ok(())
    }

    fn function(&mut self, f: &Function) -> Output {
        if self.locals.is_some() {
            return Err("possible captured locals".into());
        }
        if f.is_async || f.is_generator || f.is_method {
            return Err("async, generator or method body".into());
        }
        let named = f.is_fn_expr && f.name.is_some() && !f.is_arrow;
        let mut params = Vec::new();
        for p in &f.params {
            let Pattern::Ident(name) = &p.pattern else {
                return Err("destructured parameter".into());
            };
            if p.default.is_some() || p.rest {
                return Err("default or rest parameter".into());
            }
            params.push(name);
        }
        let name = f.name.as_deref().unwrap_or("");
        let body = match Self::local_body(f, &params, false) {
            Ok(body) => body,
            Err(_) => {
                let mut code = String::new();
                for (id, param) in params.iter().enumerate() {
                    writeln!(
                        code,
                        "s.bind({param:?},args.get({id}).cloned().unwrap_or_default(),true);"
                    )
                    .unwrap();
                }
                code.push_str(
                    &self
                        .statements(&f.body, true)
                        .map_err(|e| format!("in function {name:?}: {e}"))?,
                );
                code
            }
        };
        let numeric = super::numbers::specialize(f, false);
        let id = self.next;
        self.next += 1;
        writeln!(
            self.functions,
            "fn f{id}(c:&mut Ctx,s:&Scope,args:&[V])->Js {{ {numeric} {body} Ok(V::Undefined) }}"
        )
        .unwrap();
        Ok(format!(
            "s.function(c,{name:?},&{params:?},{},{},{named},f{id})",
            f.is_strict, f.is_arrow
        ))
    }

    fn statements(&mut self, body: &[Stmt], root: bool) -> Output {
        let (mut hoist, code) = self.parts(body, root)?;
        hoist.push_str(&code);
        Ok(hoist)
    }

    fn parts(&mut self, body: &[Stmt], root: bool) -> Result<(String, String), String> {
        let mut hoist = String::new();
        let mut code = String::new();
        if self.locals.is_some() {
            for stmt in body {
                if let Stmt::VarDecl { kind, decls } = stmt {
                    self.reserve_locals(*kind, decls)?;
                }
            }
        }
        for stmt in body {
            let item = match stmt {
                Stmt::ExportDecl(inner) | Stmt::ExportDefault(inner) => &**inner,
                _ => stmt,
            };
            match item {
                Stmt::FuncDecl(f) => {
                    if !root {
                        return Err("block function declaration".into());
                    }
                    let name = f.name.as_deref().unwrap_or("*default*");
                    writeln!(hoist, "s.bind({name:?},{},true);", self.function(f)?).unwrap();
                }
                Stmt::VarDecl { kind, decls } => {
                    if *kind == DeclKind::Var && !root {
                        return Err("nested var declaration".into());
                    }
                    self.declarations(*kind, decls, &mut hoist, &mut code)?;
                }
                Stmt::Expr(e) if matches!(stmt, Stmt::ExportDefault(_)) => {
                    hoist.push_str("s.reserve(\"*default*\");");
                    writeln!(code, "s.bind(\"*default*\",{},false);", self.expr(e)?).unwrap();
                }
                _ => code.push_str(&self.stmt(item)?),
            }
        }
        Ok((hoist, code))
    }

    fn declarations(
        &mut self,
        kind: DeclKind,
        decls: &[(Pattern, Option<Expr>)],
        hoist: &mut String,
        code: &mut String,
    ) -> Result<Vec<String>, String> {
        let mut names = Vec::new();
        for (pat, init) in decls {
            let Pattern::Ident(name) = pat else {
                return Err("destructured binding".into());
            };
            let value = self.optional(init.as_ref())?;
            if let Some(locals) = &mut self.locals {
                let slot = locals.get_mut(name).ok_or("unreserved local")?;
                writeln!(code, "let mut l{}={value};", slot.id).unwrap();
                slot.ready = true;
                continue;
            }
            match kind {
                DeclKind::Var => {
                    writeln!(hoist, "s.var({name:?});").unwrap();
                    if init.is_some() {
                        writeln!(code, "{{let v={value};s.set(c,{name:?},v)?;}}").unwrap();
                    }
                }
                DeclKind::Let | DeclKind::Const => {
                    writeln!(hoist, "s.reserve({name:?});").unwrap();
                    writeln!(code, "s.bind({name:?},{value},{});", kind == DeclKind::Let).unwrap();
                    names.push(name.clone());
                }
                _ => return Err("using declaration".into()),
            }
        }
        Ok(names)
    }

    fn stmt(&mut self, stmt: &Stmt) -> Output {
        Ok(match stmt {
            Stmt::Empty
            | Stmt::Import(_)
            | Stmt::ExportNamed { .. }
            | Stmt::ExportAll { exported: None, .. } => String::new(),
            Stmt::Block(body) if self.locals.is_some() => {
                let saved = self.locals.clone();
                let code = self.statements(body, false)?;
                self.locals = saved;
                format!("{{{code}}}")
            }
            Stmt::Block(body) => format!("{{let s=&s.child(); {}}}", self.statements(body, false)?),
            Stmt::Expr(e) => format!("let _={};\n", self.expr(e)?),
            // Leave proper tail calls on the linked trampoline.
            Stmt::Return(Some(
                Expr::Call { .. }
                | Expr::Cond { .. }
                | Expr::Logical { .. }
                | Expr::Paren(_)
                | Expr::Seq(_),
            )) if self.linked => return Err("tail position".into()),
            Stmt::Return(e) => format!("return Ok({});", self.optional(e.as_ref())?),
            Stmt::Throw(e) => format!("return Err({});", self.expr(e)?),
            Stmt::If { test, cons, alt } => format!(
                "if {} {{{}}} else {{{}}}",
                self.test(test)?,
                self.stmt(cons)?,
                alt.as_deref()
                    .map(|s| self.stmt(s))
                    .transpose()?
                    .unwrap_or_default()
            ),
            Stmt::While { test, body } => format!(
                "while {} {{checkpoint(c)?;{}}}",
                self.test(test)?,
                self.stmt(body)?
            ),
            Stmt::For {
                init,
                test,
                update,
                body,
            } => {
                let mut hoist = String::new();
                let saved = self.locals.clone();
                let mut start = String::new();
                let mut names = Vec::new();
                match init.as_deref() {
                    Some(ForInit::VarDecl { kind, decls }) if *kind != DeclKind::Var => {
                        self.reserve_locals(*kind, decls)?;
                        names = self.declarations(*kind, decls, &mut hoist, &mut start)?;
                    }
                    Some(ForInit::Expr(e)) => start = format!("let _={};", self.expr(e)?),
                    None => {}
                    _ => return Err("var in for loop (use let)".into()),
                }
                let test = test
                    .as_deref()
                    .map(|e| self.test(e))
                    .transpose()?
                    .unwrap_or_else(|| "true".into());
                let update = self.optional(update.as_deref())?;
                let body = self.stmt(body)?;
                if self.locals.is_some() {
                    self.locals = saved;
                    return Ok(format!(
                        "{{{start} let mut first=true;loop{{
                      if !first {{let _={update};}} first=false;
                      if !{test} {{break;}} checkpoint(c)?;{body}
                    }} }}"
                    ));
                }
                // Update at the start of subsequent iterations so continue has
                // exactly the same path as falling off the end of the body.
                format!(
                    "{{let mut iter=s.child(); {{let s=&iter;{hoist}{start}}}
                    let mut first=true; loop {{
                        if !first {{iter=iter.iteration(&{names:?});let s=&iter;let _={update};}}
                        first=false;let s=&iter;if !{test} {{break;}} checkpoint(c)?;{body}
                    }} }}"
                )
            }
            Stmt::Break(None) => "break;".into(),
            Stmt::Continue(None) => "continue;".into(),
            _ => {
                return Err(
                    "unsupported statement (try, class, switch, re-export or loop form)".into(),
                )
            }
        })
    }

    fn optional(&mut self, e: Option<&Expr>) -> Output {
        e.map(|e| self.expr(e))
            .unwrap_or_else(|| Ok("V::Undefined".into()))
    }
    fn test(&mut self, e: &Expr) -> Output {
        Ok(format!("{{let v={}; c.to_boolean(&v)}}", self.expr(e)?))
    }
    fn args(&mut self, args: &[ArrayElem]) -> Output {
        let mut out = String::new();
        for a in args {
            let ArrayElem::Item(e) = a else {
                return Err("spread or array hole".into());
            };
            write!(out, "{},", self.expr(e)?).unwrap();
        }
        Ok(out)
    }

    fn reference(&mut self, e: &Expr) -> Result<(String, String, String), String> {
        let (base, key) = match e {
            Expr::Paren(x) => return self.reference(x),
            Expr::Ident(n) => {
                if self.linked && matches!(n.as_str(), "arguments" | "eval") {
                    return Err("dynamic binding".into());
                }
                if let Some(slot) = self.local(n.as_str())? {
                    if !slot.mutable {
                        return Err("write to constant".into());
                    }
                    let id = slot.id;
                    return Ok((
                        String::new(),
                        format!("l{id}.clone()"),
                        format!("{{l{id}=value.clone();value}}"),
                    ));
                }
                return Ok((
                    String::new(),
                    format!("s.get(c,{:?})?", n.as_str()),
                    format!("s.set(c,{:?},value)?", n.as_str()),
                ));
            }
            Expr::Member {
                obj,
                prop,
                optional: false,
                ..
            } => {
                if self.linked && prop.starts_with('#') {
                    return Err("private field".into());
                }
                let base = self.expr(obj)?;
                return Ok((
                    format!("let base={base};let k={prop:?};"),
                    "load_prop(c,&base,k).map_err(thrown)?".into(),
                    "{store_prop(c,&base,k,value.clone()).map_err(thrown)?;value}".into(),
                ));
            }
            Expr::Index {
                obj,
                index,
                optional: false,
                ..
            } => (
                self.expr(obj)?,
                format!("&{{let v={};key(c,v)?}}", self.expr(index)?),
            ),
            _ => return Err("unsupported reference".into()),
        };
        Ok((
            format!("let base={base};let k={key};"),
            "c.member_get(&base,k)?".into(),
            "{c.member_set(&base,k,value.clone())?;value}".into(),
        ))
    }

    fn expr(&mut self, e: &Expr) -> Output {
        Ok(match e {
            Expr::Num(n) => format!("V::Num(f64::from_bits({}))", n.to_bits()),
            Expr::Str(text) => format!("V::str({:?})", text.to_string()),
            Expr::Bool(b) => format!("V::Bool({b})"),
            Expr::Null => "V::Null".into(),
            Expr::Undefined => "V::Undefined".into(),
            Expr::ImportMeta if self.linked => return Err("module metadata".into()),
            Expr::This if self.linked => "this.clone()".into(),
            Expr::ImportMeta => r#"s.get(c,"%importmeta%")?"#.into(),
            Expr::This => "s.get(c,\"this\")?".into(),
            Expr::Ident(n) if matches!(n.as_str(), "eval" | "Function" | "arguments") => {
                return Err(format!("unsupported native binding {}", n.as_str()))
            }
            Expr::Ident(n) => match self.local(n.as_str())? {
                Some(slot) => format!("l{}.clone()", slot.id),
                None => format!("s.get(c,{:?})?", n.as_str()),
            },
            Expr::Paren(e) => self.expr(e)?,
            Expr::ToStr(e) => format!("{{let a={};string(c,a)?}}", self.expr(e)?),
            Expr::Func(f) => self.function(f)?,
            Expr::Array(items) => format!("{{let a=vec![{}];c.make_array(a)}}", self.args(items)?),
            Expr::Object(props) => {
                let mut keys = Vec::new();
                let mut values = String::new();
                for prop in props {
                    let PropDef::KeyValue { key, value } = prop else {
                        return Err("object method or spread".into());
                    };
                    let name = match key {
                        PropKey::Ident(n) => n.as_str(),
                        PropKey::Str(n) => n.as_ref(),
                        _ => return Err("computed or numeric object key".into()),
                    };
                    if name == "__proto__" {
                        return Err("__proto__ initializer".into());
                    }
                    keys.push(name);
                    write!(values, "{},", self.expr(value)?).unwrap();
                }
                format!("{{let v=vec![{values}];object(c,&{keys:?},v)}}")
            }
            Expr::Index {
                obj,
                index,
                optional: false,
                ..
            } => format!(
                "{{let base={};let index={};load_index(c,&base,index)?}}",
                self.expr(obj)?,
                self.expr(index)?
            ),
            Expr::Member { .. } => {
                let (setup, get, _) = self.reference(e)?;
                format!("{{{setup}{get}}}")
            }
            Expr::Binary { op, left, right } => format!(
                "{{let a={};let b={};binary(c,{op:?},a,b)?}}",
                self.expr(left)?,
                self.expr(right)?
            ),
            Expr::Unary { op, arg } => {
                if **op == "delete" {
                    return Err("delete expression".into());
                }
                if let ("typeof", Expr::Ident(n)) = (**op, &**arg) {
                    if self.local(n.as_str())?.is_none() {
                        return Ok(format!("s.typeof_name(c,{:?})?", n.as_str()));
                    }
                }
                format!("{{let a={};unary(c,{op:?},a)?}}", self.expr(arg)?)
            }
            Expr::Logical { op, left, right } => {
                let test = match **op {
                    "&&" => "c.to_boolean(&a)",
                    "||" => "!c.to_boolean(&a)",
                    "??" => "matches!(a,V::Null|V::Undefined)",
                    _ => return Err("logical operator".into()),
                };
                format!(
                    "{{let a={};if {test} {{{}}} else {{a}}}}",
                    self.expr(left)?,
                    self.expr(right)?
                )
            }
            Expr::Cond { test, cons, alt } => format!(
                "if {} {{{}}} else {{{}}}",
                self.test(test)?,
                self.expr(cons)?,
                self.expr(alt)?
            ),
            Expr::Assign { op, target, value } => {
                let (setup, get, set) = self.reference(target)?;
                let rhs = self.expr(value)?;
                let result = match **op {
                    "=" => rhs,
                    "&&=" | "||=" | "??=" => return Err("logical assignment".into()),
                    op => format!(
                        "{{let old={get};let rhs={rhs};binary(c,{:?},old,rhs)?}}",
                        op.trim_end_matches('=')
                    ),
                };
                format!("{{{setup}let value={result};{set}}}")
            }
            Expr::Update { op, arg, prefix } => {
                let (setup, get, set) = self.reference(arg)?;
                let result = if *prefix {
                    set
                } else {
                    format!("let _={set};old")
                };
                format!(
                    "{{{setup}let a={get};let (old,value)=update(c,a,{})?;{result}}}",
                    **op == "++"
                )
            }
            Expr::Call {
                callee,
                args,
                optional: false,
            } => {
                let mut target = &**callee;
                while let Expr::Paren(x) = target {
                    target = x;
                }
                if matches!(target,Expr::Ident(n) if n=="require")
                    && !matches!(&args[..], [ArrayElem::Item(Expr::Str(_))])
                {
                    return Err("computed require".into());
                }
                let call = if matches!(target, Expr::Member { .. } | Expr::Index { .. }) {
                    let (setup, get, _) = self.reference(target)?;
                    format!("{setup}let fun={get};let receiver=base;")
                } else {
                    format!("let fun={};let receiver=V::Undefined;", self.expr(target)?)
                };
                let check = if self.linked {
                    let message =
                        format!("{} is not a function", crate::eval::describe_callee(callee));
                    format!("if !fun.is_callable() {{return Err(c.make_error(\"TypeError\",{message:?}));}}")
                } else {
                    String::new()
                };
                let invoke = if self.linked
                    && matches!(target, Expr::Member { .. } | Expr::Index { .. })
                {
                    "if let Some(v)=inline_method(c,&receiver,&fun,&args) {checkpoint(c)?;v} else {c.invoke(fun,receiver,&args)?}"
                } else {
                    "c.invoke(fun,receiver,&args)?"
                };
                format!("{{{call}let args=[{}];{check}{invoke}}}", self.args(args)?)
            }
            Expr::New { callee, args } => format!(
                "{{let fun={};let args=[{}];c.construct_value(fun,&args)?}}",
                self.expr(callee)?,
                self.args(args)?
            ),
            _ => {
                return Err(
                    "unsupported expression (await, optional chain, dynamic import or literal)"
                        .into(),
                )
            }
        })
    }
}
