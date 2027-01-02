//! Recognize a producer, optional selection or ordering, and a scalar
//! consumer. Reject any unaccounted expression or shadowed binding.
use super::{Fold, Operation, Pipeline, Plan, Scalar, Transform};
use crate::ast::{ArrayElem, DeclKind, Expr, ForInit, Function, Pattern, Stmt};

pub(super) fn bare(mut e: &Expr) -> &Expr {
    while let Expr::Paren(inner) = e {
        e = inner
    }
    e
}
pub(super) fn ident(e: &Expr) -> Option<&str> {
    if let Expr::Ident(n) = bare(e) {
        Some(n.as_str())
    } else {
        None
    }
}
fn named(e: &Expr, n: &str) -> bool {
    ident(e) == Some(n)
}
fn integer(e: &Expr) -> Option<i32> {
    let Expr::Num(x) = bare(e) else { return None };
    let n = *x as i32;
    ((n as f64).to_bits() == x.to_bits()).then_some(n)
}
fn scalar(e: &Expr, arg: &str) -> Option<Scalar> {
    if named(e, arg) {
        Some(Scalar::Arg)
    } else {
        Some(Scalar::Constant(integer(e)?))
    }
}
fn binary<'a>(e: &'a Expr, kind: &str) -> Option<(&'a Expr, &'a Expr)> {
    let Expr::Binary { op, left, right } = bare(e) else {
        return None;
    };
    (**op == kind).then_some((left, right))
}
fn member<'a>(e: &'a Expr, name: &str) -> Option<&'a Expr> {
    let Expr::Member {
        obj,
        prop,
        optional: false,
        ..
    } = bare(e)
    else {
        return None;
    };
    (&**prop == name).then_some(obj)
}
fn method<'a>(e: &'a Expr, name: &str) -> Option<(&'a Expr, &'a [ArrayElem])> {
    let Expr::Call {
        callee,
        args,
        optional: false,
    } = bare(e)
    else {
        return None;
    };
    Some((member(callee, name)?, args))
}
fn unary<'a>(e: &'a Expr, name: &str) -> Option<(&'a Expr, &'a Expr)> {
    let (obj, [ArrayElem::Item(arg)]) = method(e, name)? else {
        return None;
    };
    Some((obj, arg))
}
fn param(f: &Function, index: usize) -> Option<&str> {
    let p = f.params.get(index)?;
    let Pattern::Ident(n) = &p.pattern else {
        return None;
    };
    (!p.rest && p.default.is_none() && !f.is_async && !f.is_generator && n != "arguments")
        .then_some(n)
}
fn returned(f: &Function) -> Option<&Expr> {
    let [Stmt::Return(Some(e))] = f.body.as_slice() else {
        return None;
    };
    Some(e)
}
fn arrow(e: &Expr, n: usize) -> Option<&Function> {
    let Expr::Func(f) = bare(e) else { return None };
    (f.is_arrow && f.params.len() == n).then_some(f)
}
fn decl(s: &Stmt) -> Option<(&str, &Expr)> {
    let Stmt::VarDecl {
        kind: DeclKind::Let | DeclKind::Const,
        decls,
    } = s
    else {
        return None;
    };
    let [(Pattern::Ident(n), Some(e))] = decls.as_slice() else {
        return None;
    };
    Some((n, e))
}
fn block(s: &Stmt) -> &[Stmt] {
    if let Stmt::Block(stmts) = s {
        stmts
    } else {
        std::slice::from_ref(s)
    }
}
pub(super) fn indexed(e: &Expr, n: &str, index: &str) -> bool {
    matches!(bare(e),Expr::Index{obj,index:i,optional:false,..} if named(obj,n)&&named(i,index))
}
fn loop_counter<'a>(
    init: &'a ForInit,
    update: &Expr,
    op_name: &str,
) -> Option<(&'a str, &'a Expr)> {
    let ForInit::VarDecl {
        kind: DeclKind::Let,
        decls,
    } = init
    else {
        return None;
    };
    let [(Pattern::Ident(n), Some(start))] = decls.as_slice() else {
        return None;
    };
    let Expr::Update { op, arg, .. } = bare(update) else {
        return None;
    };
    (**op == op_name && named(arg, n)).then_some((n, start))
}
fn transform(e: &Expr, arg: &str, input: impl Fn(&Expr) -> bool) -> Option<Transform> {
    if let Some((x, y)) = binary(e, "^") {
        return input(x).then_some(Transform::Xor(scalar(y, arg)?));
    }
    let (e, remainder) = if let Some((x, d)) = binary(e, "%") {
        (x, Some(integer(d).filter(|&v| v > 0)?))
    } else {
        (e, None)
    };
    let (e, offset, subtract) = if let Some((x, y)) = binary(e, "+") {
        if let Some(n) = scalar(y, arg) {
            (x, n, false)
        } else {
            (y, scalar(x, arg)?, false)
        }
    } else if let Some((x, y)) = binary(e, "-") {
        (x, scalar(y, arg)?, true)
    } else {
        (e, Scalar::Constant(0), false)
    };
    let scale = if input(e) {
        Scalar::Constant(1)
    } else {
        let (x, y) = binary(e, "*")?;
        if input(x) {
            scalar(y, arg)?
        } else if input(y) {
            scalar(x, arg)?
        } else {
            return None;
        }
    };
    Some(Transform::Linear {
        scale,
        offset,
        subtract,
        remainder,
    })
}

fn predicate(e: &Expr, helper: Option<&str>) -> Option<(u32, bool)> {
    let f = arrow(e, 1)?;
    let x = param(f, 0)?;
    let expr = returned(f)?;
    let equal = binary(expr, "===").is_some();
    let (lhs, rhs) = binary(expr, "===").or_else(|| binary(expr, "!=="))?;
    let (input, d) = binary(lhs, "%")?;
    if integer(rhs)? != 0 {
        return None;
    }
    if let Some(name) = helper {
        let Expr::Call {
            callee,
            args,
            optional: false,
        } = bare(input)
        else {
            return None;
        };
        if name == x
            || !named(callee, name)
            || !matches!(&**args,[ArrayElem::Item(v)] if named(v,x))
        {
            return None;
        }
    } else if !named(input, x) {
        return None;
    }
    Some((integer(d).filter(|&v| v >= 2)? as u32, equal))
}

fn comparison(f: &Function) -> Option<bool> {
    if f.params.len() != 2 {
        return None;
    }
    let (a, b) = (param(f, 0)?, param(f, 1)?);
    if a == b {
        return None;
    }
    if let Some((x, y)) = returned(f).and_then(|e| binary(e, "-")) {
        if named(x, a) && named(y, b) {
            return Some(false);
        }
        if named(x, b) && named(y, a) {
            return Some(true);
        }
    }
    let [Stmt::If {
        test,
        cons,
        alt: None,
    }, Stmt::Return(Some(Expr::Cond {
        test: order,
        cons: yes,
        alt: no,
    }))] = f.body.as_slice()
    else {
        return None;
    };
    let [Stmt::Return(Some(z))] = block(cons) else {
        return None;
    };
    let (x, y) = binary(test, "===")?;
    let (l, r) = binary(order, "<")?;
    let sign = |e: &Expr| match bare(e) {
        Expr::Unary { op, arg } if **op == "-" && integer(arg) == Some(1) => Some(-1),
        _ => integer(e).filter(|&n| n == 1),
    };
    (named(x, a)
        && named(y, b)
        && integer(z) == Some(0)
        && named(l, a)
        && named(r, b)
        && sign(yes)? == -sign(no)?)
    .then_some(sign(yes)? == 1)
}

/// A primitive sum can be folded in source order, with no observable
/// parameter binding, index reads or implicit conversions.
pub(super) fn sum_arrow(f: &Function) -> Option<()> {
    if !f.is_arrow || f.params.len() != 2 {
        return None;
    }
    let a = param(f, 0)?;
    let b = param(f, 1)?;
    let (left, right) = binary(returned(f)?, "+")?;
    (a != b && named(left, a) && named(right, b)).then_some(())
}

fn fold(e: &Expr, acc: &str, item: impl Fn(&Expr) -> bool) -> Option<Fold> {
    let (sum, truncate) = if let Some((v, z)) = binary(e, "|") {
        if integer(z)? != 0 {
            return None;
        }
        (v, true)
    } else {
        (e, false)
    };
    let (l, r) = binary(sum, "+")?;
    let other = if item(l) {
        r
    } else if item(r) {
        l
    } else {
        return None;
    };
    if !truncate {
        return named(other, acc).then_some(Fold::Sum);
    }
    let (l, r) = binary(other, "*")?;
    let k = if named(l, acc) {
        integer(r)?
    } else if named(r, acc) {
        integer(l)?
    } else {
        return None;
    };
    (k <= 65536).then_some(Fold::Rolling(k))
}

struct Names<'a>(Vec<&'a str>);
impl<'a> Names<'a> {
    fn add(&mut self, n: &'a str) -> Option<()> {
        if n == "arguments" || self.0.contains(&n) {
            return None;
        }
        self.0.push(n);
        Some(())
    }
}

impl Plan {
    pub(crate) fn build(f: &Function) -> Option<Self> {
        if f.params.len() != 1 || f.body.as_slice().len() > 8 {
            return None;
        }
        let arg = param(f, 0)?;
        let mut names = Names(vec![arg]);
        if let Some(name) = f.name.as_deref() {
            names.add(name)?
        }
        let [mut_body @ .., Stmt::Return(Some(result))] = f.body.as_slice() else {
            return None;
        };
        if let [first, rest @ ..] = mut_body {
            if let Some((dst, expr)) = decl(first) {
                let copy = match bare(expr) {
                    Expr::Array(items) => match items.as_slice() {
                        [ArrayElem::Spread(src)] => Some((src, true)),
                        _ => None,
                    },
                    _ => method(expr, "slice")
                        .and_then(|(src, args)| args.is_empty().then_some((src, false))),
                };
                if let Some((src, spread)) = copy {
                    return virtual_fold(ident(src)?, dst, spread, arg, rest, result, names);
                }
            }
        }
        if let [array, write @ Stmt::ForInOf { body, .. }, init, read @ Stmt::For { .. }] = mut_body
        {
            if matches!(block(body), [Stmt::Expr(Expr::Assign { .. })]) {
                return scatter_sum(array, write, init, read, result, arg, names);
            }
        }
        let mut body = mut_body;
        let mut methods = Vec::new();
        let mut sort_desc = None;
        let mut filter = None;
        let mut reverse = false;
        let mut iterates = false;
        let mut init = Scalar::Constant(0);
        let mut helper = None;
        if let [Stmt::FuncDecl(h), rest @ ..] = body {
            names.add(h.name.as_deref()?)?;
            helper = Some(&**h);
            body = rest;
        }
        let (mut producer, fold) = if let Some((arr, args)) =
            method(result, "reduce").or_else(|| method(result, "reduceRight"))
        {
            reverse = method(result, "reduceRight").is_some();
            methods.push(if reverse { "reduceRight" } else { "reduce" });
            let [ArrayElem::Item(callback), ArrayElem::Item(start)] = args else {
                return None;
            };
            init = scalar(start, arg)?;
            let cb = arrow(callback, 2)?;
            let (a, b) = (param(cb, 0)?, param(cb, 1)?);
            if a == b {
                return None;
            }
            (arr, fold(returned(cb)?, a, |v| named(v, b))?)
        } else if let Some((l, r)) = binary(result, "+") {
            let Expr::Index {
                obj,
                index,
                optional: false,
                ..
            } = bare(l)
            else {
                return None;
            };
            let Expr::Index {
                obj: other,
                index: j,
                optional: false,
                ..
            } = bare(r)
            else {
                return None;
            };
            if !named(other, ident(obj)?) {
                return None;
            }
            (
                &**obj,
                Fold::Pair(integer(index)? as usize, integer(j)? as usize),
            )
        } else {
            let [prefix @ .., decl_acc, loop_stmt] = body else {
                return None;
            };
            let Stmt::VarDecl {
                kind: DeclKind::Let,
                ..
            } = decl_acc
            else {
                return None;
            };
            let (acc, start) = decl(decl_acc)?;
            if !named(result, acc) {
                return None;
            }
            names.add(acc)?;
            init = scalar(start, arg)?;
            body = prefix;
            let (arr, op, back) = loop_fold(loop_stmt, acc, &mut names)?;
            reverse = back;
            iterates = !back;
            if back {
                methods.push("pop")
            }
            (arr, op)
        };
        if let [prefix @ .., Stmt::Expr(e)] = body {
            let (arr, cmp) = unary(e, "sort")?;
            if !named(arr, ident(producer)?) {
                return None;
            }
            body = prefix;
            let cb = if let [rest @ .., Stmt::FuncDecl(h)] = body {
                let name = h.name.as_deref()?;
                names.add(name)?;
                if !named(cmp, name) {
                    return None;
                }
                body = rest;
                &**h
            } else {
                arrow(cmp, 2)?
            };
            sort_desc = Some(comparison(cb)?);
            methods.push("sort");
        }
        let mut pushed = None;
        if let [first, rest @ ..] = body {
            let (dst, e) = decl(first)?;
            names.add(dst)?;
            if !named(producer, dst) {
                return None;
            }
            if matches!(bare(e),Expr::Array(v) if v.is_empty()) {
                let [s] = rest else { return None };
                pushed = Some(push(s, dst, arg, &mut names)?);
            } else if !rest.is_empty() {
                return None;
            }
            producer = e;
        }
        if let Some((arr, cmp)) = unary(producer, "sort") {
            if sort_desc.is_some() {
                return None;
            }
            sort_desc = Some(comparison(arrow(cmp, 2)?)?);
            methods.push("sort");
            producer = arr;
        }
        if matches!(fold, Fold::Pair(..)) && sort_desc.is_none() {
            return None;
        }
        let (source, transform) = if let Some(p) = pushed {
            if helper.is_some() {
                return None;
            }
            methods.push("push");
            p
        } else {
            if let Some((arr, cb)) = unary(producer, "filter") {
                filter = Some(predicate(cb, None)?);
                producer = arr;
            }
            let (mut src, cb) = unary(producer, "map")?;
            methods.push("map");
            let fun = if let Some(h) = helper {
                let name = h.name.as_deref()?;
                if !named(cb, name) || h.params.len() != 1 || filter.is_some() {
                    return None;
                }
                let (arr, test) = unary(src, "filter")?;
                filter = Some(predicate(test, Some(name))?);
                src = arr;
                h
            } else {
                arrow(cb, 1)?
            };
            let x = param(fun, 0)?;
            if x == arg {
                return None;
            }
            (
                ident(src)?,
                transform(returned(fun)?, arg, |e| named(e, x))?,
            )
        };
        if filter.is_some() {
            if sort_desc.is_some() || !matches!(fold, Fold::Sum) {
                return None;
            }
            methods.push("filter");
        }
        // Only XOR guarantees positive zero for both indexed results.
        // A sum starting at an integer or a bitwise fold cannot expose -0.
        if matches!(fold, Fold::Pair(..)) && !matches!(transform, Transform::Xor(_)) {
            return None;
        }
        names.add(source)?;
        Some(Self {
            source: source.into(),
            methods,
            iterates,
            operation: Operation::Pipeline(Pipeline {
                transform,
                filter,
                sort_desc,
                reverse,
                init,
                fold,
            }),
        })
    }
}

fn push<'a>(
    s: &'a Stmt,
    dst: &str,
    arg: &str,
    names: &mut Names<'a>,
) -> Option<(&'a str, Transform)> {
    let value = |body: &'a Stmt| {
        let [Stmt::Expr(call)] = block(body) else {
            return None;
        };
        let (obj, e) = unary(call, "push")?;
        named(obj, dst).then_some(e)
    };
    match s {
        Stmt::ForInOf {
            decl: Some(DeclKind::Const | DeclKind::Let),
            left,
            right,
            of: true,
            is_await: false,
            body,
        } => {
            let Pattern::Ident(x) = &**left else {
                return None;
            };
            names.add(x)?;
            Some((
                ident(right)?,
                transform(value(body)?, arg, |e| named(e, x))?,
            ))
        }
        Stmt::For {
            init: Some(init),
            test: Some(test),
            update: Some(update),
            body,
        } => {
            let (counter, start) = loop_counter(init, update, "++")?;
            names.add(counter)?;
            let (index, limit) = binary(test, "<")?;
            if integer(start)? != 0 || !named(index, counter) {
                return None;
            }
            let src = ident(member(limit, "length")?)?;
            Some((
                src,
                transform(value(body)?, arg, |e| indexed(e, src, counter))?,
            ))
        }
        _ => None,
    }
}

fn loop_fold<'a>(s: &'a Stmt, acc: &str, names: &mut Names<'a>) -> Option<(&'a Expr, Fold, bool)> {
    let (arr, body, mut item, reverse) = match s {
        Stmt::While { test, body } => (member(test, "length")?, block(body), None, true),
        Stmt::For {
            init: Some(init),
            test: Some(test),
            update: Some(update),
            body,
        } => {
            let (counter, start) = loop_counter(init, update, "--")?;
            // A previous loop may have used the same lexical loop counter.
            let (index, limit) = binary(test, ">")?;
            if integer(limit)? != 0 || !named(index, counter) || counter == acc {
                return None;
            }
            let arr = member(start, "length")?;
            if named(arr, counter) {
                return None;
            }
            (arr, block(body), None, true)
        }
        Stmt::ForInOf {
            decl: Some(DeclKind::Const | DeclKind::Let),
            left,
            right,
            of: true,
            is_await: false,
            body,
        } => {
            let Pattern::Ident(x) = &**left else {
                return None;
            };
            names.add(x)?;
            (right, block(body), Some(x.as_str()), false)
        }
        _ => return None,
    };
    let dst = ident(arr)?;
    let pop = |e: &Expr| matches!(method(e,"pop"),Some((obj,[])) if named(obj,dst));
    let [prefix @ .., Stmt::Expr(Expr::Assign { op, target, value })] = body else {
        return None;
    };
    if !named(target, acc) {
        return None;
    }
    if !prefix.is_empty() {
        let [local] = prefix else { return None };
        let (x, call) = decl(local)?;
        if !reverse || !pop(call) {
            return None;
        }
        names.add(x)?;
        item = Some(x);
    }
    let input = |e: &Expr| item.map_or_else(|| pop(e), |n| named(e, n));
    let op = match **op {
        "+=" if input(value) => Fold::Sum,
        "=" => fold(value, acc, input)?,
        _ => return None,
    };
    Some((arr, op, reverse))
}

/// A private array populated by key, then read from zero through at least
/// its length. Both loop variables are lexical and may reuse the same name.
fn scatter_sum<'a>(
    array: &'a Stmt,
    write: &'a Stmt,
    init: &'a Stmt,
    read: &'a Stmt,
    result: &Expr,
    arg: &str,
    mut names: Names<'a>,
) -> Option<Plan> {
    let (dst, literal) = decl(array)?;
    let (acc, initial) = decl(init)?;
    names.add(dst)?;
    names.add(acc)?;
    if !matches!(bare(literal), Expr::Array(v) if v.is_empty())
        || !matches!(
            init,
            Stmt::VarDecl {
                kind: DeclKind::Let,
                ..
            }
        )
        || !named(result, acc)
    {
        return None;
    }
    let Stmt::ForInOf {
        decl: Some(DeclKind::Const | DeclKind::Let),
        left,
        right,
        of: true,
        is_await: false,
        body,
    } = write
    else {
        return None;
    };
    let Pattern::Ident(item) = &**left else {
        return None;
    };
    let source = ident(right)?;
    names.add(source)?;
    names.add(item)?;
    let [Stmt::Expr(Expr::Assign { op, target, value })] = block(body) else {
        return None;
    };
    let Expr::Index {
        obj,
        index,
        optional: false,
        ..
    } = bare(target)
    else {
        return None;
    };
    if **op != "=" || !named(obj, dst) {
        return None;
    }
    let stride = if named(index, item) {
        1
    } else {
        let (key, scale) = binary(index, "*")?;
        if !named(key, item) {
            return None;
        }
        integer(scale).filter(|&x| x > 0)? as usize
    };
    let transform = transform(value, arg, |e| named(e, item))?;

    let Stmt::For {
        init: Some(init),
        test: Some(test),
        update: Some(update),
        body,
    } = read
    else {
        return None;
    };
    let (counter, start) = loop_counter(init, update, "++")?;
    if counter != item {
        names.add(counter)?;
    }
    let (lhs, limit) = binary(test, "<")?;
    let (length, padding) = if let Some((length, extra)) = binary(limit, "+") {
        (length, usize::try_from(integer(extra)?).ok()?)
    } else {
        (limit, 0)
    };
    if integer(start)? != 0 || !named(lhs, counter) || !named(member(length, "length")?, dst) {
        return None;
    }
    let [Stmt::Expr(Expr::Assign { op, target, value })] = block(body) else {
        return None;
    };
    let Expr::Logical {
        op: logical,
        left,
        right,
    } = bare(value)
    else {
        return None;
    };
    if **op != "+="
        || !named(target, acc)
        || **logical != "??"
        || !indexed(left, dst, counter)
        || integer(right)? != 0
    {
        return None;
    }
    Some(Plan {
        source: source.into(),
        methods: Vec::new(),
        iterates: true,
        operation: Operation::Pipeline(Pipeline {
            transform,
            filter: None,
            sort_desc: None,
            reverse: false,
            init: scalar(initial, arg)?,
            fold: Fold::ScatterSum { stride, padding },
        }),
    })
}

/// The copy may only be used as a write target and by a single reduction.
/// Keep the producer independent of the consumer's iteration syntax.
fn virtual_fold<'a>(
    source: &'a str,
    dst: &'a str,
    spread: bool,
    arg: &str,
    body: &'a [Stmt],
    result: &'a Expr,
    mut names: Names<'a>,
) -> Option<Plan> {
    use super::virtual_array::{Context, Item, Number, Op, Reduction, Scalar};
    names.add(source)?;
    names.add(dst)?;
    let mut methods = if spread { vec![] } else { vec!["slice"] };
    let mut iterates = spread;
    let (stores, initial, acc, item, update, compound) = if let Some((
        obj,
        [ArrayElem::Item(cb), ArrayElem::Item(start)],
    )) = method(result, "reduce")
    {
        if !named(obj, dst) {
            return None;
        }
        methods.push("reduce");
        let f = arrow(cb, 2)?;
        let acc = param(f, 0)?;
        let x = param(f, 1)?;
        names.add(acc)?;
        names.add(x)?;
        (body, start, acc, Item::Binding(x), returned(f)?, None)
    } else {
        let [stores @ .., init @ Stmt::VarDecl {
            kind: DeclKind::Let,
            ..
        }, access] = body
        else {
            return None;
        };
        let (acc, start) = decl(init)?;
        names.add(acc)?;
        if !named(result, acc) {
            return None;
        }
        let (item, stmts) = match access {
            Stmt::ForInOf {
                decl: Some(DeclKind::Let | DeclKind::Const),
                left,
                right,
                of: true,
                is_await: false,
                body,
            } => {
                if !named(right, dst) {
                    return None;
                }
                let Pattern::Ident(x) = &**left else {
                    return None;
                };
                names.add(x)?;
                iterates = true;
                (Item::Binding(x), block(body))
            }
            Stmt::For {
                init: Some(init),
                test: Some(test),
                update: Some(update),
                body,
            } => {
                let (index, zero) = loop_counter(init, update, "++")?;
                names.add(index)?;
                let (lhs, rhs) = binary(test, "<")?;
                if integer(zero)? != 0 || !named(lhs, index) || !named(member(rhs, "length")?, dst)
                {
                    return None;
                }
                (Item::Indexed(dst, index), block(body))
            }
            _ => return None,
        };
        let [Stmt::Expr(Expr::Assign { op, target, value })] = stmts else {
            return None;
        };
        if !named(target, acc) {
            return None;
        }
        let compound = if **op == "=" {
            None
        } else {
            Some(Op::parse(op.strip_suffix('=')?)?)
        };
        (stores, start, acc, item, &**value, compound)
    };

    let outer = Context {
        arg,
        bindings: None,
    };
    let init = outer.lower(initial)?.number()?;
    let mut slots = std::collections::BTreeMap::new();
    for stmt in stores {
        let Stmt::Expr(Expr::Assign { op, target, value }) = stmt else {
            return None;
        };
        let Expr::Index {
            obj,
            index,
            optional: false,
            ..
        } = bare(target)
        else {
            return None;
        };
        if **op != "=" || !named(obj, dst) {
            return None;
        }
        // Validate even overwritten initializers before eliminating dead stores.
        slots.insert(usize::try_from(integer(index)?).ok()?, outer.lower(value)?);
    }
    let lower_step = |value: &Scalar| {
        let context = Context {
            arg,
            bindings: Some((acc, &item, value)),
        };
        let rhs = context.lower(update)?.number()?;
        Some(match compound {
            None => rhs,
            Some(op) => Number::Binary(op, Box::new(Number::Acc), Box::new(rhs)),
        })
    };
    let step = lower_step(&Scalar::Numeric(Number::Item))?;
    let replacements = slots
        .into_iter()
        .map(|(k, v)| Some((k, lower_step(&v)?)))
        .collect::<Option<_>>()?;
    Some(Plan {
        source: source.into(),
        methods,
        iterates,
        operation: Operation::Virtual(Reduction {
            init,
            step,
            replacements,
        }),
    })
}

/// Lower one pure search expression. The caller must guard method identity
/// and supply a dense numeric receiver before using the resulting operand.
pub(crate) fn search_operand(e: &Expr) -> Option<(&str, &'static str, &Expr)> {
    let (method, (receiver, arg)) = ["find", "findIndex", "some", "every", "includes", "indexOf"]
        .into_iter()
        .find_map(|name| unary(e, name).map(|call| (name, call)))?;
    let receiver = ident(receiver)?;
    let key = if matches!(method, "includes" | "indexOf") {
        arg
    } else {
        let cb = arrow(arg, 1)?;
        let x = param(cb, 0)?;
        let (a, b) = binary(returned(cb)?, if method == "every" { "!==" } else { "===" })?;
        let other = if named(a, x) {
            b
        } else if named(b, x) {
            a
        } else {
            return None;
        };
        // Resolve only free identifiers or literals outside the callback.
        if named(other, x) || !matches!(bare(other), Expr::Num(_) | Expr::Ident(_)) {
            return None;
        }
        other
    };
    Some((receiver, method, bare(key)))
}
