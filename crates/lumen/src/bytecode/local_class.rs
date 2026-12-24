//! Scalar replacement for a local, non-escaping instance. Reuse the instance
//! binding for its private field and let the normal compiler handle updates,
//! including ToNumeric, BigInt, and prefix vs postfix results.
use crate::ast::*;

pub(crate) fn compile(func: &Function) -> Option<std::rc::Rc<super::Chunk>> {
    if func
        .params
        .iter()
        .any(|p| p.rest || p.default.is_some() || !matches!(p.pattern, Pattern::Ident(_)))
    {
        return None;
    }
    let [Stmt::ClassDecl(class), Stmt::VarDecl {
        kind: DeclKind::Const | DeclKind::Let,
        decls,
    }, rest @ ..] = &func.body[..]
    else {
        return None;
    };
    let [(Pattern::Ident(local), Some(Expr::New { callee, args }))] = &decls[..] else {
        return None;
    };
    let name = class.name.as_deref()?;
    if !args.is_empty()
        || !matches!(&**callee, Expr::Ident(n) if n == name)
        || class.superclass.is_some()
        || !class.decorators.is_empty()
        || class.members.iter().any(|m| {
            m.is_static
                || !m.decorators.is_empty()
                || !matches!(m.kind, MemberKind::Method | MemberKind::Field)
        })
    {
        return None;
    }
    let mut fields = class.members.iter().filter(|m| m.kind == MemberKind::Field);
    let field = fields.next()?;
    let PropKey::Ident(key) = &field.key else {
        return None;
    };
    if !key.starts_with('#') || fields.next().is_some() {
        return None;
    }
    let init = field.value.as_ref()?;
    match init {
        Expr::Num(_) | Expr::BigInt(_) => (),
        Expr::Ident(n)
            if func
                .params
                .iter()
                .any(|p| matches!(&p.pattern, Pattern::Ident(s) if s == n.as_str())) => {}
        _ => return None,
    }
    let mut methods = Vec::new();
    for m in class
        .members
        .iter()
        .filter(|m| m.kind == MemberKind::Method)
    {
        let PropKey::Ident(method) = &m.key else {
            return None;
        };
        let f = m.func.as_ref()?;
        if f.is_async || f.is_generator || !f.params.is_empty() || method.starts_with('#') {
            return None;
        }
        let [Stmt::Return(Some(result))] = &f.body[..] else {
            return None;
        };
        let mut replacement = result.clone();
        let target = match &mut replacement {
            Expr::Update { arg, .. } => &mut **arg,
            other => other,
        };
        if !matches!(target, Expr::Member {obj,prop, optional:false, ..} if matches!(&**obj, Expr::This) && &**prop == key)
        {
            return None;
        }
        *target = Expr::Ident(local.as_str().into());
        methods.push((method, replacement));
    }
    let mut body = rest.to_vec();
    for stmt in &mut body {
        rewrite(stmt, local, name, &methods)?;
    }
    body.insert(
        0,
        Stmt::VarDecl {
            kind: DeclKind::Let,
            decls: vec![(Pattern::Ident(local.clone()), Some(init.clone()))],
        },
    );
    let mut lowered = func.clone();
    lowered.body = body.into();
    lowered.scan.set(0);
    super::compile(&lowered)
}

// Whitelist all uses. In particular neither the class nor its instance may
// appear in a loop header, escape into a closure, or be shadowed in the loop.
fn rewrite(stmt: &mut Stmt, local: &str, class: &str, methods: &[(&String, Expr)]) -> Option<()> {
    match stmt {
        Stmt::Block(stmts) => {
            for s in stmts {
                rewrite(s, local, class, methods)?;
            }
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
            let [(Pattern::Ident(index), Some(Expr::Num(_)))] = &decls[..] else {
                return None;
            };
            if index == local || index == class {
                return None;
            }
            let is_index = |e: &Expr| matches!(e, Expr::Ident(n) if n.as_str() == index);
            if !matches!(&**test,Expr::Binary {left,right,..} if is_index(left) && matches!(&**right,Expr::Num(_)))
                || !matches!(&**update, Expr::Update {arg,..} if is_index(arg))
            {
                return None;
            }
            rewrite(body, local, class, methods)?;
        }
        Stmt::Expr(e) | Stmt::Return(Some(e)) => {
            let Expr::Call {
                callee,
                args,
                optional: false,
            } = e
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
            if !args.is_empty() || !matches!(&**obj,Expr::Ident(n) if n == local) {
                return None;
            }
            *e = methods
                .iter()
                .rev()
                .find(|(name, _)| name.as_str() == &**prop)?
                .1
                .clone();
        }
        _ => return None,
    }
    Some(())
}
