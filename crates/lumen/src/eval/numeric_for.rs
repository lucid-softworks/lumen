//! Scalar replacement for script-level numeric loops. No call, property
//! lookup, implicit conversion or allocation can occur inside a committed
//! plan. Every referenced name must still resolve to an own data property
//! on the ordinary global after the initializer has executed.
use super::*;

#[derive(Clone, Copy)]
enum Op {
    Copy,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    UShr,
}

impl Op {
    fn parse(op: &str) -> Option<Self> {
        Some(match op {
            "+" => Self::Add,
            "-" => Self::Sub,
            "*" => Self::Mul,
            "/" => Self::Div,
            "%" => Self::Mod,
            "&" => Self::And,
            "|" => Self::Or,
            "^" => Self::Xor,
            "<<" => Self::Shl,
            ">>" => Self::Shr,
            ">>>" => Self::UShr,
            _ => return None,
        })
    }

    fn apply(self, a: f64, b: f64) -> f64 {
        match self {
            Self::Copy => b,
            Self::Add => a + b,
            Self::Sub => a - b,
            Self::Mul => a * b,
            Self::Div => a / b,
            Self::Mod => js_mod(a, b),
            Self::And => (to_int32(a) & to_int32(b)) as f64,
            Self::Or => (to_int32(a) | to_int32(b)) as f64,
            Self::Xor => (to_int32(a) ^ to_int32(b)) as f64,
            Self::Shl => to_int32(a).wrapping_shl(to_int32(b) as u32) as f64,
            Self::Shr => to_int32(a).wrapping_shr(to_int32(b) as u32) as f64,
            Self::UShr => (to_int32(a) as u32).wrapping_shr(to_int32(b) as u32) as f64,
        }
    }
}

#[derive(Default)]
struct Plan<'a> {
    names: Vec<(&'a str, usize)>,
    values: Vec<f64>,
    code: Vec<(usize, Op, usize, usize)>,
}

impl<'a> Plan<'a> {
    fn slot(&mut self, value: f64) -> usize {
        let slot = self.values.len();
        self.values.push(value);
        slot
    }

    fn input(&mut self, expr: &'a Expr) -> Option<usize> {
        match expr {
            Expr::Num(n) => Some(self.slot(*n)),
            Expr::Ident(name) => {
                if let Some((_, slot)) = self.names.iter().find(|(n, _)| *n == &**name) {
                    return Some(*slot);
                }
                let slot = self.slot(0.0);
                self.names.push((name, slot));
                Some(slot)
            }
            _ => None,
        }
    }

    fn expr(&mut self, e: &'a Expr, depth: u8) -> Option<usize> {
        let depth = depth.checked_sub(1)?;
        match e {
            Expr::Paren(inner) => self.expr(inner, depth),
            Expr::Binary { op, left, right } => {
                let op = Op::parse(op)?;
                let lhs = self.expr(left, depth)?;
                let rhs = self.expr(right, depth)?;
                let slot = self.slot(0.0);
                self.code.push((slot, op, lhs, rhs));
                Some(slot)
            }
            _ => self.input(e),
        }
    }

    fn assign(&mut self, e: &'a Expr) -> Option<usize> {
        let Expr::Assign { op, target, value } = e else {
            return None;
        };
        if !matches!(&**target, Expr::Ident(_)) {
            return None;
        }
        let dest = self.input(target)?;
        let start = self.code.len();
        let rhs = self.expr(value, 32)?;
        if **op == "=" && self.code.len() > start {
            // The root temporary has no other consumers.
            self.code.last_mut()?.0 = dest;
        } else {
            let op = if **op == "=" {
                Op::Copy
            } else {
                Op::parse(op.strip_suffix('=')?)?
            };
            self.code.push((dest, op, dest, rhs));
        }
        Some(dest)
    }
}

pub(super) fn run(
    i: &mut Interp,
    env: &Env,
    test: &Expr,
    update: &Expr,
    body: &Stmt,
) -> Option<Completion> {
    if i.tier != crate::bytecode::Tier::Jit
        || !env
            .borrow()
            .parent
            .as_ref()
            .is_some_and(|p| Rc::ptr_eq(p, &i.global_env))
        || env.borrow().under_with
        || i.multi_realm()
        || !i.ordinary_get_ptr(Rc::as_ptr(&i.global) as usize)
    {
        return None;
    }
    let Expr::Binary { op, left, right } = test else {
        return None;
    };
    let mut p = Plan::default();
    let (a, b) = match **op {
        "<" | "<=" => (p.input(left)?, p.input(right)?),
        ">" | ">=" => (p.input(right)?, p.input(left)?),
        _ => return None,
    };
    let inclusive = matches!(**op, "<=" | ">=");
    let mut result = None;
    let statements = match body {
        Stmt::Block(stmts) => stmts.as_slice(),
        _ => std::slice::from_ref(body),
    };
    for stmt in statements {
        let Stmt::Expr(e) = stmt else { return None };
        result = Some(p.assign(e)?);
    }
    let result = result?;
    let Expr::Update { op, arg, .. } = update else {
        return None;
    };
    if !matches!(&**arg, Expr::Ident(_)) {
        return None;
    }
    let counter = p.input(arg)?;
    let delta = match **op {
        "++" => 1.0,
        "--" => -1.0,
        _ => return None,
    };
    // A numeric-only region cannot grow the JS heap. Poll once before
    // taking any borrows. All further declines leave the first test live.
    if let Err(e) = i.gc_check() {
        return Some(Err(e));
    }
    let mut global = i.global.borrow_mut();
    if !matches!(global.exotic, Exotic::None) {
        return None;
    }
    for &(name, slot) in &p.names {
        if env.borrow().vars.get(name).is_some() || i.global_env.borrow().vars.get(name).is_some() {
            return None;
        }
        let prop = global.props.get(name)?;
        if prop.accessor() || !prop.writable() {
            return None;
        }
        let Value::Num(n) = prop.value() else {
            return None;
        };
        p.values[slot] = n;
    }
    let v = &mut p.values;
    let mut completion = Value::Undefined;
    while v[a] < v[b] || (inclusive && v[a] == v[b]) {
        for &(out, op, x, y) in &p.code {
            v[out] = op.apply(v[x], v[y]);
        }
        completion = Value::Num(v[result]);
        v[counter] += delta;
    }
    if !matches!(completion, Value::Undefined) {
        for (name, slot) in p.names {
            if counter == slot || p.code.iter().any(|step| step.0 == slot) {
                global
                    .props
                    .get_mut(name)
                    .expect("guarded data property")
                    .set_value(Value::Num(v[slot]));
            }
        }
    }
    Some(Ok(completion))
}
