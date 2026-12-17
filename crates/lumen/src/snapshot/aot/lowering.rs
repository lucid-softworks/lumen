//! Compile children before their parents. Direct edges become Rust calls.
//! Runtime protocols (destructuring, iterators, exceptions, etc.) re-enter
//! the same functions via the linked tables. No source identifier is Rust code.
use super::*;
use std::fmt::Write;

#[derive(Default)]
pub(crate) struct Generator {
    functions: String,
    bodies: usize,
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
        self.emit(&f.body, &prelude)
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
            Expr::Member{obj,prop,optional:false} if !matches!(&**obj,Expr::Super) && !prop.starts_with('#')=>{
                format!("let Expr::Member{{obj,..}}=x else{{unreachable!()}};let base={}(c,obj,s)?;linked_get(c,base,{prop:?})",self.expression(obj))
            }
            Expr::Call{callee,optional:false,..} if matches!(&**callee,Expr::Member{obj,prop,optional:false} if !matches!(&**obj,Expr::Super) && !prop.starts_with('#'))=>{
                let Expr::Member{obj,prop,..}=&**callee else{unreachable!()};
                format!("let Expr::Call{{callee,..}}=x else{{unreachable!()}};let Expr::Member{{obj,..}}=&**callee else{{unreachable!()}};let base={}(c,obj,s)?;linked_method(c,x,s,base,{prop:?})",self.expression(obj))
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

    #[cfg(feature = "embed")]
    pub(crate) fn source(self) -> String {
        let mut out=String::from("#![allow(unused,unreachable_code)]\nuse lumen_runtime::{Runtime,Ctx,Value as V,native::linked::*};\n");
        out.push_str(&self.functions);
        out.push_str("static CODE:Code=Code {bodies:&[");
        for id in 0..self.bodies {
            write!(out, "body{id},").unwrap();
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
