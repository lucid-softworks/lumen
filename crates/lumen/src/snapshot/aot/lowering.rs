//! Compile children before their parents. Direct edges become Rust calls.
//! Runtime protocols (destructuring, iterators, exceptions, etc.) re-enter
//! the same functions via the linked tables. No source identifier is Rust code.
use super::*;
use std::fmt::Write;

#[derive(Default)]
pub(crate) struct Generator {
    functions: String,
    bodies: usize,
    #[cfg(feature = "embed")]
    direct: Vec<usize>,
    #[cfg(feature = "embed")]
    methods: Vec<(usize, String)>,
    #[cfg(feature = "embed")]
    prepared: Vec<(usize, Vec<String>, String)>,
    statements: Vec<String>,
    expressions: Vec<String>,
    stmt_ids: FastMap<*const Stmt, usize>,
    expr_ids: FastMap<*const Expr, usize>,
}

impl Generator {
    fn statement(&self, t: &Stmt) -> &str {
        &self.statements[self.stmt_ids[&std::ptr::from_ref(t)]]
    }

    fn expression(&self, x: &Expr) -> &str {
        &self.expressions[self.expr_ids[&std::ptr::from_ref(x)]]
    }

    fn list(&self, body: &[Stmt]) -> String {
        let mut code = String::new();
        for (i, t) in body.iter().enumerate() {
            writeln!(code, "{}(c,&b[{i}],s)?;", self.statement(t)).unwrap();
        }
        code.push_str("Ok(V::Undefined)");
        code
    }

    pub(crate) fn add_function(&mut self, f: &Function) -> usize {
        #[cfg(feature = "embed")]
        let prelude = crate::native::numbers::specialize(f, true);
        #[cfg(not(feature = "embed"))]
        let prelude = String::new();
        let id = self.emit(&f.body, &prelude);
        #[cfg(feature = "embed")]
        if let Some(body) = crate::native::numbers::inline_method(f) {
            self.methods.push((id, body));
            if let Some((fields, body)) = crate::native::numbers::prepared_method(f) {
                self.prepared.push((id, fields, body));
            }
        }
        #[cfg(feature = "embed")]
        if prelude.is_empty() {
            if let Some(body) = crate::native::compile::direct_entry(f) {
                let indexed = crate::native::numbers::indexed_loop(f).unwrap_or_default();
                self.direct.push(id);
                writeln!(
                    self.functions,
                    r#"
                    fn direct{id}(c:&mut Ctx,env:&Env,this:&V,args:&[V])->Flow {{
                        use lumen_runtime::native::*;
                        {indexed}
                        let s=Scope::enclosing(env);
                        (|| -> Js {{ {body} Ok(V::Undefined) }})().map_err(Abrupt::Throw)
                    }}"#
                )
                .unwrap();
            }
        }
        id
    }

    pub(crate) fn add(&mut self, body: &[Stmt]) -> usize {
        self.emit(body, "")
    }

    fn emit(&mut self, body: &[Stmt], prelude: &str) -> usize {
        let id = self.bodies;
        self.bodies += 1;
        let code = self.list(body);
        writeln!(
            self.functions,
            "fn body{id}(c:&mut Ctx,s:&Env,b:&[Stmt])->Flow {{ {prelude} {code} }}"
        )
        .unwrap();
        id
    }

    pub(crate) fn stmt(&mut self, t: &Stmt) {
        let id = self.statements.len();
        let code = match t {
            Stmt::ForInOf { .. } => field_loop(t).unwrap_or_default(),
            Stmt::Expr(x) => format!(
                "let Stmt::Expr(x)=t else{{unreachable!()}}; {}(c,x,s)",
                self.expression(x)
            ),
            Stmt::Block(body) => format!(
                "let Stmt::Block(b)=t else{{unreachable!()}}; block(c,s,b,|c,s,b|{{ {} }})",
                self.list(body)
            ),
            Stmt::ExportDecl(inner) => format!(
                "let Stmt::ExportDecl(inner)=t else{{unreachable!()}}; {}(c,inner,s)",
                self.statement(inner)
            ),
            Stmt::Throw(x) => format!(
                "let Stmt::Throw(x)=t else{{unreachable!()}}; Err(Abrupt::Throw({}(c,x,s)?))",
                self.expression(x)
            ),
            Stmt::Return(None) => "Err(Abrupt::Return(V::Undefined))".into(),
            // The other return forms use the proper-tail-call trampoline.
            Stmt::Return(Some(x))
                if !matches!(
                    x,
                    Expr::Call { .. }
                        | Expr::TaggedTemplate { .. }
                        | Expr::Cond { .. }
                        | Expr::Logical { .. }
                        | Expr::Seq(_)
                        | Expr::Paren(_)
                ) =>
            {
                format!(
                    "let Stmt::Return(Some(x))=t else{{unreachable!()}};let v={}(c,x,s)?;ret(c,v)",
                    self.expression(x)
                )
            }
            Stmt::If { test, cons, alt } => {
                let other = alt
                    .as_deref()
                    .map(|a| format!("{}(c,alt.as_deref().unwrap(),s)", self.statement(a)))
                    .unwrap_or_else(|| "Ok(V::Undefined)".into());
                format!("let Stmt::If{{test,cons,alt}}=t else{{unreachable!()}};let v={}(c,test,s)?;if c.to_boolean(&v){{{}(c,cons,s)}}else{{{other}}}",self.expression(test),self.statement(cons))
            }
            Stmt::While { test, body } | Stmt::DoWhile { test, body } => {
                let (kind, first) = if matches!(t, Stmt::While { .. }) {
                    ("While", false)
                } else {
                    ("DoWhile", true)
                };
                format!(
                    r#"let Stmt::{kind}{{test,body}}=t else{{unreachable!()}};
                    let mut first={first};
                    loop {{
                        poll(c)?;
                        if !first {{let v={}(c,test,s)?;if !c.to_boolean(&v){{break;}}}}
                        first=false;
                        match {}(c,body,s) {{
                            Ok(_) | Err(Abrupt::Continue(None,_))=>continue,
                            Err(Abrupt::Break(None,_))=>break,
                            Err(e)=>return Err(e),
                        }}
                    }}
                    Ok(V::Undefined)"#,
                    self.expression(test),
                    self.statement(body)
                )
            }
            // Named semantic operations are statically selected by the same
            // exhaustive definition used for ordinary JS in eval.rs.
            _ => String::new(),
        };
        let symbol = if code.is_empty() {
            format!("Ctx::{}", t.native_symbol())
        } else {
            writeln!(
                self.functions,
                "fn s{id}(c:&mut Ctx,t:&Stmt,s:&Env)->Flow {{ {code} }}"
            )
            .unwrap();
            format!("s{id}")
        };
        self.stmt_ids.insert(std::ptr::from_ref(t), id);
        self.statements.push(symbol);
    }

    pub(crate) fn expr(&mut self, x: &Expr) {
        let id = self.expressions.len();
        let code=match x {
            Expr::Member{obj,prop,optional:false,..} if !matches!(&**obj,Expr::Super) && !prop.starts_with('#')=>{
                format!("let Expr::Member{{obj,..}}=x else{{unreachable!()}};let base={}(c,obj,s)?;linked_get(c,base,{prop:?})",self.expression(obj))
            }
            Expr::Call{callee,optional:false,..} if matches!(&**callee,Expr::Member{obj,prop,optional:false,..} if !matches!(&**obj,Expr::Super) && !prop.starts_with('#'))=>{
                let Expr::Member{obj,prop,..}=&**callee else{unreachable!()};
                format!("let Expr::Call{{callee,..}}=x else{{unreachable!()}};let Expr::Member{{obj,..}}=&**callee else{{unreachable!()}};let base={}(c,obj,s)?;linked_method(c,x,s,base,{prop:?},inline_method)",self.expression(obj))
            }
            Expr::Num(n)=>format!("Ok(V::Num(f64::from_bits({})))",n.to_bits()),
            Expr::Bool(b)=>format!("Ok(V::Bool({b}))"),
            Expr::Ident(n)=>format!("read(c,s,{:?})",n.as_str()),
            Expr::Paren(inner)=>format!("let Expr::Paren(inner)=x else{{unreachable!()}};{}(c,inner,s)",self.expression(inner)),
            Expr::Await(inner)=>format!("let Expr::Await(inner)=x else{{unreachable!()}};let v={}(c,inner,s)?;wait(c,v)",self.expression(inner)),
            Expr::Yield{delegate,arg}=>{
                let v=arg.as_deref().map(|a|format!("{}(c,arg.as_deref().unwrap(),s)?",self.expression(a))).unwrap_or_else(||"V::Undefined".into());
                format!("let Expr::Yield{{arg,..}}=x else{{unreachable!()}};let v={v};suspend(c,v,{delegate})")
            }
            Expr::Binary{op,left,right}=>format!("let Expr::Binary{{left,right,..}}=x else{{unreachable!()}};let a={}(c,left,s)?;let b={}(c,right,s)?;binary(c,{op:?},a,b)",self.expression(left),self.expression(right)),
            Expr::Logical{op,left,right}=>{
                let take=match **op{"&&"=>"c.to_boolean(&a)","||"=>"!c.to_boolean(&a)","??"=>"matches!(a,V::Undefined|V::Null)",_=>unreachable!()};
                format!("let Expr::Logical{{left,right,..}}=x else{{unreachable!()}};let a={}(c,left,s)?;if {take}{{{}(c,right,s)}}else{{Ok(a)}}",self.expression(left),self.expression(right))
            }
            Expr::Cond{test,cons,alt}=>format!("let Expr::Cond{{test,cons,alt}}=x else{{unreachable!()}};let v={}(c,test,s)?;if c.to_boolean(&v){{{}(c,cons,s)}}else{{{}(c,alt,s)}}",self.expression(test),self.expression(cons),self.expression(alt)),
            Expr::Seq(items)=>{
                let mut out="let Expr::Seq(items)=x else{unreachable!()};let mut v=V::Undefined;".to_owned();
                for (i,item) in items.iter().enumerate(){write!(out,"v={}(c,&items[{i}],s)?;",self.expression(item)).unwrap();}
                out.push_str("Ok(v)");
                out
            }
            _=>String::new(),
        };
        let symbol = if code.is_empty() {
            format!("Ctx::{}", x.native_symbol())
        } else {
            writeln!(
                self.functions,
                "fn e{id}(c:&mut Ctx,x:&Expr,s:&Env)->Flow {{ {code} }}"
            )
            .unwrap();
            format!("e{id}")
        };
        self.expr_ids.insert(std::ptr::from_ref(x), id);
        self.expressions.push(symbol);
    }

    // A cache lives on the stack of one non-reentrant numeric invocation.
    // Store only doubles and table indices, never unrooted object pointers.
    #[cfg(feature = "embed")]
    fn emit_indexed(&self, out: &mut String) {
        out.push_str(
            r#"
        #[derive(Clone,Copy)]
        struct Prepared { index:u32, id:usize, fields:[f64;4] }
        #[inline]
        fn indexed_call(c:&mut Ctx,array:&V,index:f64,name:&'static str,
            cache:&mut [Option<Prepared>;4],args:&[f64])->Option<f64>{
            let i=index as u32;
            if i==u32::MAX || i as f64!=index {return None;}
            let slot=&mut cache[(i&3) as usize];
            let entry=match *slot {
                Some(hit) if hit.index==i=>hit,
                _=>{
                    let (id,receiver)=indexed_target(c,array,i,name,&CODE)?;
                    let mut fields=[0.0;4];
                    match id {
        "#,
        );
        for (id, names, _) in &self.prepared {
            write!(out, "{id}=>{{").unwrap();
            for (i, name) in names.iter().enumerate() {
                write!(out, "fields[{i}]=inline_number(c,&receiver,{name:?})?;").unwrap();
            }
            out.push_str("},");
        }
        out.push_str(
            r#"_=>return None,}
                    let entry=Prepared{index:i,id,fields};
                    *slot=Some(entry);
                    entry
                }
            };
            let fields=entry.fields;
            match entry.id {
        "#,
        );
        for (id, _, body) in &self.prepared {
            writeln!(out, "{id}=>{{ {body} }},").unwrap();
        }
        out.push_str("_=>{} } None}\n");
    }

    #[cfg(feature = "embed")]
    pub(crate) fn source(self) -> String {
        let mut out=String::from("#![allow(unused,unreachable_code)]\nuse lumen_runtime::{Runtime,Ctx,Value as V,native::linked::*};\n");
        out.push_str(&self.functions);
        // Small dispatchers inline into each caller. Avoid duplicating a large
        // program's method table at every call site.
        if self.methods.len() <= 8 {
            out.push_str("#[inline(always)]\n");
        }
        out.push_str("fn inline_method(c:&mut Ctx,receiver:&V,fun:&V,args:&[V])->Option<V>{");
        if !self.methods.is_empty() {
            out.push_str("match inline_target(c,receiver,fun,&CODE)? {");
            for (id, body) in &self.methods {
                writeln!(out, "{id}=>{{ {body} }},").unwrap();
            }
            out.push_str("_=>{} }");
        }
        out.push_str("None}\n");
        self.emit_indexed(&mut out);
        out.push_str("static CODE:Code=Code {bodies:&[");
        for id in 0..self.bodies {
            if self.direct.binary_search(&id).is_ok() {
                write!(out, "(body{id},Some(direct{id})),").unwrap();
            } else {
                write!(out, "(body{id},None),").unwrap();
            }
        }
        for (name, symbols) in [
            ("statements", self.statements),
            ("expressions", self.expressions),
        ] {
            write!(out, "],{name}:&[").unwrap();
            for symbol in symbols {
                write!(out, "{symbol},").unwrap();
            }
        }
        out.push_str(
            r#"]};
fn main(){
    if let Err(e)=Runtime::new().run_linked(include_bytes!("app.bin"),&CODE) {
        eprintln!("Uncaught {e}");
        std::process::exit(1);
    }
}"#,
        );
        out
    }
}
// Only a single call with a pure argument can skip the per-iteration scope.
// Reject shadowing, including the lexical head's TDZ on the source read.
fn field_loop(t: &Stmt) -> Option<String> {
    let Stmt::ForInOf {
        decl: Some(DeclKind::Let | DeclKind::Const),
        left,
        right: Expr::Ident(source),
        of: true,
        is_await: false,
        body,
    } = t
    else {
        return None;
    };
    let Pattern::Ident(item) = &**left else {
        return None;
    };
    let body = match &**body {
        Stmt::Block(b) if b.len() == 1 => &b[0],
        b => b,
    };
    let Stmt::Expr(Expr::Call {
        callee,
        args,
        optional: false,
    }) = body
    else {
        return None;
    };
    let Expr::Member {
        obj,
        prop,
        optional: false,
        ..
    } = &**callee
    else {
        return None;
    };
    let Expr::Ident(receiver) = &**obj else {
        return None;
    };
    if source.as_str() == item || receiver.as_str() == item || prop.starts_with('#') {
        return None;
    }
    let [ArrayElem::Item(arg)] = &args[..] else {
        return None;
    };
    let (scalar, expr) = match arg {
        Expr::Ident(n) if n.as_str() == item => ("None".to_owned(), "x".to_owned()),
        Expr::Binary { op, left, right } if matches!(**op, "+" | "-" | "*" | "/") => {
            let (Expr::Ident(a), Expr::Ident(b)) = (&**left, &**right) else {
                return None;
            };
            if a.as_str() != item || b.as_str() == item {
                return None;
            }
            (format!("Some({b:?})"), format!("x{}k", **op))
        }
        _ => return None,
    };
    Some(format!("poll(c)?; if let Some(v)=field_loop(c,s,{source:?},{receiver:?},{prop:?},{scalar},|x,k|{expr}) {{return Ok(v);}} Ctx::{}(c,t,s)", t.native_symbol()))
}
