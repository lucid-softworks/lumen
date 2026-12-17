//! A pure numeric version can run with unboxed locals after a single entry
//! guard. No getters, calls or free bindings are permitted. Guard failure
//! precedes all execution, so the ordinary version never repeats side effects.
use crate::ast::*;
use std::collections::HashMap;
use std::fmt::Write;

#[derive(Clone, Copy)]
struct Slot {
    id: usize,
    writable: bool,
    max: u64,
}

#[derive(Default)]
struct Numbers {
    vars: HashMap<String, Slot>,
    integer: bool,
    masked: bool,
    loop_seen: bool,
}

// In the integer version every stored variable is in [0, 2^32-1]. Track
// larger intermediates up to 2^53-1, where + and * are still exact. Only
// nonnegative operations are admitted to preserve JS negative zero.
const MAX: u64 = u32::MAX as u64;

pub(crate) fn specialize(f: &Function, linked: bool) -> String {
    if f.is_async
        || f.is_generator
        || f.params
            .iter()
            .any(|p| matches!(&p.pattern,Pattern::Ident(n) if n=="arguments" || n=="eval"))
    {
        return String::new();
    }
    let mut out = String::new();
    for integer in [true, false] {
        let mut pass = Numbers {
            integer,
            ..Default::default()
        };
        if let Some(code) = pass.function(f, linked) {
            if !integer || (pass.masked && pass.loop_seen) {
                out.push_str(&code);
            }
        }
    }
    if linked && !out.is_empty() {
        let mut values = String::new();
        for p in &f.params {
            let Pattern::Ident(name) = &p.pattern else {
                unreachable!()
            };
            write!(values, "read(c,s,{name:?})?,").unwrap();
        }
        return format!("{{let args:&[V]=&[{values}];{out}}}");
    }
    out
}

impl Numbers {
    fn function(&mut self, f: &Function, linked: bool) -> Option<String> {
        let (Stmt::Return(Some(result)), body) = f.body.split_last()? else {
            return None;
        };
        let mut args = String::new();
        let mut bindings = String::new();
        let mut guard = String::from("true");
        for (i, p) in f.params.iter().enumerate() {
            let Pattern::Ident(name) = &p.pattern else {
                return None;
            };
            if p.default.is_some() || p.rest {
                return None;
            }
            self.bind(name, false, i32::MAX as u64)?;
            write!(args, "V::Num(a{i}),").ok()?;
            if self.integer {
                write!(
                    guard,
                    " && a{i}.to_bits()==((*a{i} as u32) as f64).to_bits() && *a{i}<=2147483647.0"
                )
                .ok()?;
                write!(bindings, "let n{i}=*a{i} as u64;").ok()?;
            } else {
                write!(bindings, "let n{i}=*a{i};").ok()?;
            }
        }
        let code = self.list(body)?;
        let (ret, _) = self.expr(result)?;
        let value = format!("V::Num(({ret}) as f64)");
        let result = if linked {
            format!("Err(Abrupt::Return({value}))")
        } else {
            format!("Ok({value})")
        };
        Some(format!(
            "if let [{args}..]=args {{ if {guard} {{ {bindings} {code} return {result}; }} }}\n"
        ))
    }

    fn bind(&mut self, name: &str, writable: bool, max: u64) -> Option<usize> {
        let id = self.vars.len();
        if self
            .vars
            .insert(name.to_owned(), Slot { id, writable, max })
            .is_some()
        {
            return None;
        }
        Some(id)
    }

    fn list(&mut self, body: &[Stmt]) -> Option<String> {
        let mut out = String::new();
        for t in body {
            out.push_str(&self.stmt(t)?);
        }
        Some(out)
    }

    fn stmt(&mut self, t: &Stmt) -> Option<String> {
        match t {
            Stmt::Empty => Some(String::new()),
            Stmt::Block(body) => {
                let saved = self.vars.clone();
                let code = self.list(body)?;
                self.vars = saved;
                Some(format!("{{{code}}}"))
            }
            Stmt::VarDecl { kind, decls } if matches!(kind, DeclKind::Let | DeclKind::Const) => {
                let mut out = String::new();
                for (pat, init) in decls {
                    let Pattern::Ident(name) = pat else {
                        return None;
                    };
                    let (v, max) = self.expr(init.as_ref()?)?;
                    if max > MAX {
                        return None;
                    }
                    let id = self.bind(name, *kind == DeclKind::Let, MAX)?;
                    write!(out, "let mut n{id}={v};").ok()?;
                }
                Some(out)
            }
            Stmt::Expr(Expr::Assign { op, target, value }) => {
                let Expr::Ident(name) = &**target else {
                    return None;
                };
                let slot = *self.vars.get(name.as_str())?;
                if !slot.writable {
                    return None;
                }
                let (rhs, max) = self.expr(value)?;
                let op = match **op {
                    "=" if max <= MAX => "=",
                    x @ ("+=" | "-=" | "*=" | "/=" | "%=") if !self.integer => x,
                    _ => return None,
                };
                Some(format!("n{} {op} {rhs};", slot.id))
            }
            Stmt::For {
                init: Some(init),
                test: Some(test),
                update: Some(update),
                body,
            } => {
                let ForInit::VarDecl {
                    kind: DeclKind::Let,
                    decls,
                } = &**init
                else {
                    return None;
                };
                let [(Pattern::Ident(name), Some(start))] = &decls[..] else {
                    return None;
                };
                let Expr::Binary { op, left, right } = &**test else {
                    return None;
                };
                let Expr::Update { op: inc, arg, .. } = &**update else {
                    return None;
                };
                if **op != "<"
                    || **inc != "++"
                    || !matches!(&**left,Expr::Ident(n) if n.as_str()==name)
                    || !matches!(&**arg,Expr::Ident(n) if n.as_str()==name)
                {
                    return None;
                }
                let (start, hi) = self.expr(start)?;
                if hi > MAX {
                    return None;
                }
                let saved = self.vars.clone();
                let id = self.bind(name, false, MAX)?;
                let (limit, hi) = self.expr(right)?;
                if hi > MAX {
                    return None;
                }
                self.loop_seen = true;
                let inner = self.stmt(body)?;
                self.vars = saved;
                let one = if self.integer { "1u64" } else { "1.0" };
                Some(format!(
                    "{{let mut n{id}={start};let mut ticks=0u32;
                    while n{id} < {limit} {{
                        if ticks & 1023 == 0 {{poll_numeric(c)?;}}
                        ticks=ticks.wrapping_add(1);{inner} n{id}+={one};
                    }} }}"
                ))
            }
            _ => None,
        }
    }

    fn expr(&mut self, x: &Expr) -> Option<(String, u64)> {
        match x {
            Expr::Paren(e) => self.expr(e),
            Expr::Num(n) if !self.integer => Some((format!("f64::from_bits({})", n.to_bits()), 0)),
            Expr::Num(n) if (*n as u32 as f64).to_bits() == n.to_bits() => {
                Some((format!("{}u64", *n as u32), *n as u64))
            }
            Expr::Ident(n) => {
                let slot = self.vars.get(n.as_str())?;
                let max = if self.integer { slot.max } else { 0 };
                Some((format!("n{}", slot.id), max))
            }
            Expr::Binary { op, left, right } => {
                let (a, ma) = self.expr(left)?;
                let (b, mb) = self.expr(right)?;
                if self.integer {
                    let max = match **op {
                        "+" => ma.checked_add(mb)?,
                        "*" => ma.checked_mul(mb)?,
                        "&" if ma.min(mb) <= i32::MAX as u64 => {
                            self.masked = true;
                            ma.min(mb)
                        }
                        _ => return None,
                    };
                    if max > 9_007_199_254_740_991 {
                        return None;
                    }
                    let token = match **op {
                        "+" => "+",
                        "*" => "*",
                        "&" => "&",
                        _ => return None,
                    };
                    Some((format!("({a}{token}{b})"), max))
                } else {
                    let code = match **op {
                        token @ ("+" | "-" | "*" | "/" | "%") => format!("({a}{token}{b})"),
                        token @ ("&" | "|" | "^") => {
                            format!("((int32({a}){token}int32({b})) as f64)")
                        }
                        _ => return None,
                    };
                    Some((code, 0))
                }
            }
            _ => None,
        }
    }
}
