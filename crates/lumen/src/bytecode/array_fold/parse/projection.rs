//! Resolve a for-of field read against a private map result. Every field,
//! including discarded siblings, must be free of observable evaluations.
use super::super::Terms;
use super::*;
use crate::ast::{PropDef, PropKey};

struct Inputs<'a> {
    item: &'a str,
    arg: &'a str,
    index: Option<&'a str>,
}

impl Inputs<'_> {
    fn add(&self, expr: &Expr, terms: &mut Terms, budget: &mut usize) -> Option<()> {
        if *budget == 0 {
            return None;
        }
        *budget -= 1;
        if let Some((left, right)) = binary(expr, "+") {
            self.add(left, terms, budget)?;
            self.add(right, terms, budget)?;
        } else if named(expr, self.item) {
            terms.input += 1;
        } else if named(expr, self.arg) {
            terms.arg += 1;
        } else if self.index.is_some_and(|n| named(expr, n)) {
            terms.index += 1;
        } else {
            terms.constant += i64::from(integer(expr)?);
        }
        Some(())
    }

    fn project(&self, expr: &Expr, path: &[&str]) -> Option<Terms> {
        let Some((field, rest)) = path.split_last() else {
            let mut terms = Terms::default();
            // A binary tree with at most 31 nodes has at most 16 leaves.
            self.add(expr, &mut terms, &mut 31)?;
            return Some(terms);
        };
        let Expr::Object(props) = bare(expr) else {
            return None;
        };
        let mut selected = None;
        for prop in props {
            let PropDef::KeyValue { key, value } = prop else {
                return None;
            };
            let name = match key {
                PropKey::Ident(n) => n.as_str(),
                PropKey::Str(n) => &**n,
                _ => return None,
            };
            if name == "__proto__" {
                return None;
            }
            if name == *field {
                if selected.is_some() {
                    return None;
                }
                selected = Some(self.project(value, rest)?);
            } else {
                self.add(value, &mut Terms::default(), &mut 31)?;
            }
        }
        selected
    }
}

pub(super) fn build<'a>(
    body: &'a [Stmt],
    result: &Expr,
    arg: &'a str,
    mut names: Names<'a>,
) -> Option<Plan> {
    let [init @ Stmt::VarDecl {
        kind: DeclKind::Let,
        ..
    }, rest @ ..] = body
    else {
        return None;
    };
    let (acc, start) = decl(init)?;
    if !named(result, acc) {
        return None;
    }
    names.add(acc)?;
    let (body, index, rounds) = if let [Stmt::For {
        init: Some(init),
        test: Some(test),
        update: Some(update),
        body,
    }] = rest
    {
        let (counter, first) = loop_counter(init, update, "++")?;
        let (lhs, limit) = binary(test, "<")?;
        if integer(first)? != 0 || !named(lhs, counter) {
            return None;
        }
        names.add(counter)?;
        (
            block(body),
            Some(counter),
            integer(limit).filter(|n| (1..=65536).contains(n))? as u32,
        )
    } else {
        (rest, None, 1)
    };
    let [producer, Stmt::ForInOf {
        decl: Some(DeclKind::Const | DeclKind::Let),
        left,
        right,
        of: true,
        is_await: false,
        body,
    }] = body
    else {
        return None;
    };
    let (array, call) = decl(producer)?;
    let (src, cb) = unary(call, "map")?;
    let source = ident(src)?;
    let arrow = arrow(cb, 1)?;
    let item = param(arrow, 0)?;
    let Pattern::Ident(row) = &**left else {
        return None;
    };
    for name in [array, source, item, row] {
        names.add(name)?;
    }
    let [Stmt::Expr(Expr::Assign { op, target, value })] = block(body) else {
        return None;
    };
    if !named(right, array) || !named(target, acc) || **op != "+=" {
        return None;
    }
    let mut path = Vec::new();
    let mut read = bare(value);
    while let Expr::Member {
        obj,
        prop,
        optional: false,
        ..
    } = read
    {
        if path.len() == 16 {
            return None;
        }
        path.push(prop.as_ref());
        read = bare(obj);
    }
    if !named(read, row) {
        return None;
    }
    let terms = Inputs { item, arg, index }.project(returned(arrow)?, &path)?;
    Some(Plan {
        source: source.into(),
        methods: vec!["map"],
        transform: Transform::Projection { rounds, terms },
        filter: None,
        sort_desc: None,
        reverse: false,
        iterates: true,
        init: scalar(start, arg)?,
        fold: Fold::Sum,
    })
}
