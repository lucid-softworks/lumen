//! Fuse production and consumption of an array of unary closures. The
//! destination remains observable: publish a snapshot of every capture,
//! materializing distinct functions on ordinary element access.
use super::*;
use crate::{
    interpreter::{Binding, BindingLayout, Env, VarMap},
    value::{Callable, Object, Property},
};

#[derive(Clone)]
pub(crate) struct Factory {
    pub(crate) parent: Env,
    pub(crate) proto: Gc,
    layout: Rc<BindingLayout>,
    arrow: Rc<Function>,
}
impl Factory {
    pub(crate) fn make(&self, n: f64) -> Property {
        let mut vars = VarMap::from_layout(self.layout.clone());
        *vars.layout_binding_mut(&self.layout, 0).unwrap() =
            Binding::data(Value::Num(n), true, true);
        let env = crate::interpreter::new_var_scope_with_bindings(Some(self.parent.clone()), vars);
        // The factory guard checked that the same anonymous arrow has
        // already been instantiated, with no inferred name or prototype.
        let props = self.arrow.fn_maps.get().unwrap().0.clone();
        let obj = Object::new_with_parts(Some(self.proto.clone()), props, Exotic::None);
        obj.borrow_mut().call = Callable::user(self.arrow.clone(), env);
        Property::plain(Value::Obj(obj))
    }
}

pub(super) struct Fill {
    dest: Rc<str>,
    callee: Rc<str>,
    width: usize,
    combine: Option<Binary>,
}

fn integer(c: &Chunk, k: u32) -> Option<i32> {
    let Value::Num(x) = c.consts[k as usize] else {
        return None;
    };
    word(x)
}

impl Fill {
    pub(super) fn parse(
        c: &Chunk,
        init: &[Op],
        body: &[Op],
        index: u16,
        sum: u16,
        count: i32,
    ) -> Option<(Self, Rc<str>, Scalar)> {
        if c.needs_env() {
            return None;
        }
        let jump = init.iter().position(|op| matches!(op, Op::Jump(_)))?;
        let Op::Jump(head) = init[jump] else {
            return None;
        };
        let (before, producer) = init[..jump].split_at_checked(head as usize)?;
        let [Op::LoadLocal(j), Op::Const(size), Op::Lt, Op::JumpIfFalse(exit), Op::LoadName(dest, _), Op::LoadLocal(d), Op::LoadNameForCall(f, _), Op::LoadName(input, _), Op::LoadLocal(s), Op::GetElem, transform @ .., Op::CallWithThis(1, _), Op::SetElemDrop, Op::UpdateLocal(inc, UpdKind::IncDiscard)] =
            producer
        else {
            return None;
        };
        if j != d || j != s || j != inc || *exit as usize != jump + 1 {
            return None;
        }
        // Propagate only local constant assignments on either side of
        // the producer. In particular the read argument must still be live.
        let mut slots = vec![None; c.n_slots];
        fn initialize(c: &Chunk, mut ops: &[Op], slots: &mut [Option<i32>]) -> Option<()> {
            while !ops.is_empty() {
                match ops {
                    [Op::Tdz(s), rest @ ..] => {
                        slots[*s as usize] = None;
                        ops = rest;
                    }
                    [Op::Const(k), Op::StoreLocal(s), rest @ ..] => {
                        slots[*s as usize] = Some(integer(c, *k)?);
                        ops = rest;
                    }
                    _ => return None,
                }
            }
            Some(())
        }
        initialize(c, before, &mut slots)?;
        if slots[*j as usize] != Some(0)
            || *j == 0
            || before
                .iter()
                .any(|op| matches!(op, Op::StoreLocal(0) | Op::Tdz(0)))
        {
            return None;
        }
        let width = usize::try_from(integer(c, *size)?).ok()?;
        if width == 0 || width > 1024 {
            return None;
        }
        slots[*j as usize] = Some(width as i32);
        initialize(c, &init[jump + 1..], &mut slots)?;
        if slots[index as usize] != Some(0) {
            return None;
        }
        let initial = Scalar::Const(slots[sum as usize]?);
        let combine = match transform {
            [] => None,
            [Op::LoadLocal(0), Op::Add] => Some(Binary::Add),
            [Op::LoadLocal(0), Op::Sub] => Some(Binary::Sub),
            [Op::LoadLocal(0), Op::BitXor] => Some(Binary::Xor),
            _ => return None,
        };
        let [Op::LoadLocal(r), Op::LoadName(table, _), Op::LoadLocal(n), key @ .., Op::GetMethodElem, Op::LoadLocal(arg), Op::CallWithThis(1, _)] =
            body
        else {
            return None;
        };
        if *r != sum || table != dest || *n != index || *arg != index {
            return None;
        }
        match key {
            [] if count <= width as i32 => {}
            [Op::Const(k), Op::Mod] if integer(c, *k)? == width as i32 => {}
            [Op::Const(k), Op::BitAnd]
                if width.is_power_of_two() && integer(c, *k)? == width as i32 - 1 => {}
            _ => return None,
        };
        Some((
            Self {
                dest: c.names[*dest as usize].clone(),
                callee: c.names[*f as usize].clone(),
                width,
                combine,
            },
            c.names[*input as usize].clone(),
            initial,
        ))
    }

    // Resolve the live factory and prove its complete effect, including
    // parameter initialization and the returned arrow's lexical binding.
    fn factory(&self, i: &Interp, scope: &Scope) -> Option<(Factory, Binary, i32)> {
        let callee = binding(scope, &self.callee)?;
        let b = callee.try_borrow().ok()?;
        if !b.ic_plain.get() || i.class_info.contains_key(&(Rc::as_ptr(callee) as usize)) {
            return None;
        }
        let Callable::User(user) = &b.call else {
            return None;
        };
        if user.func.is_async || user.func.is_generator || user.env.try_borrow().ok()?.under_with {
            return None;
        }
        let c = user.func.code.get()?.as_ref()?;
        let [Op::MakeClosure(k, u32::MAX), Op::Return, Op::ReturnUndef] = c.ops.as_slice() else {
            return None;
        };
        let [CapInit::Param(0, captured)] = c.cap_inits.as_slice() else {
            return None;
        };
        if c.n_params != 1 || c.rest_slot.is_some() || c.env_this || c.arguments_slot.is_some() {
            return None;
        }
        let func = &c.funcs[*k as usize];
        let (Some(param), Stmt::Return(Some(Expr::Binary { op, left, right }))) = arrow(func)?
        else {
            return None;
        };
        if param == &**captured || !matches!(&**left, Expr::Ident(n) if n.as_str() == &**captured) {
            return None;
        }
        let mut rhs = &**right;
        if let Expr::Paren(e) = rhs {
            rhs = e
        }
        let offset = match rhs {
            Expr::Ident(n) if n.as_str() == param => 0,
            Expr::Binary { op, left, right }
                if **op == "+" && matches!(&**left, Expr::Ident(n) if n.as_str() == param) =>
            {
                let Expr::Num(v) = **right else { return None };
                word(v)?
            }
            _ => return None,
        };
        let op = Binary::parse(op)?;
        if !matches!(op, Binary::Add | Binary::Sub | Binary::Mul) || !(-512..=512).contains(&offset)
        {
            return None;
        }
        func.fn_maps.get()?;
        let layout = c.activation_layout.as_ref()?.bindings.clone();
        Some((
            Factory {
                parent: user.env.clone(),
                proto: i.function_proto.clone(),
                layout,
                arrow: func.clone(),
            },
            op,
            offset,
        ))
    }

    pub(super) fn run(
        &self,
        i: &mut Interp,
        scope: &Scope,
        data: &[f64],
        x: i32,
        count: usize,
        initial: i32,
    ) -> Option<f64> {
        let input = data.get(..self.width)?;
        let (factory, op, offset) = self.factory(i, scope)?;
        let target = binding(scope, &self.dest)?;
        // An aliased input or any outstanding borrow makes this fail.
        let mut output = target.try_borrow_mut().ok()?;
        if !matches!(output.exotic, Exotic::Array)
            || !output.ic_plain.get()
            || !output.props.can_replace_arrows(self.width)
        {
            return None;
        }
        // |capture| <= 2^32, |argument + offset| <= 1536, count <= 1024.
        // Products, sums, and the initial i32 together fit below 2^53.
        if !i.try_batch_calls((1 + self.width + count) as u32) {
            return None;
        }
        let captures = output.props.replace_arrows(self.width, factory);
        for (dst, &v) in captures.iter_mut().zip(input) {
            *dst = self.combine.map_or(v, |op| op.apply(v as i32, x) as f64);
        }
        // Group calls to each closure by residue class. Each argument
        // sequence is an arithmetic progression with stride width.
        let mut total = i64::from(initial);
        let q = count / self.width;
        let rem = count % self.width;
        for (j, &v) in captures.iter().enumerate() {
            let n = (q + usize::from(j < rem)) as i64;
            let args = n * (j as i64 + i64::from(offset)) + self.width as i64 * n * (n - 1) / 2;
            total += match op {
                Binary::Mul => v as i64 * args,
                Binary::Add => n * v as i64 + args,
                _ => n * v as i64 - args,
            };
        }
        Some(total as f64)
    }
}
