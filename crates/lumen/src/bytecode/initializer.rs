//! Share field initialization between ordinary constructors and methods
//! reached through an arguments forwarder. A plan describes the entire
//! function body. The interpreter separately proves that each store creates
//! an own data property on the fresh receiver.
use super::{Chunk, IcState, Interp, Op, Rc, Value};
use crate::value::{Gc, Property};
use std::cell::Cell;

pub(crate) struct InitializerPlan {
    fields: Vec<Field>,
    // Follow only the false edges of trailing conditionals. Forwarders
    // require an unconditional plan because their arguments differ.
    guards: Box<[TailGuard]>,
    positional: bool,
    shape: Cell<Option<CreationShape>>,
}

#[derive(Clone, Copy)]
struct CreationShape {
    epoch: u32,
    proto: usize,
    shape: u32,
}

struct TailGuard {
    slot: u16,
    cache: u32,
    name: u32,
    child: Option<(u32, u32)>,
    comparison: Option<(u32, bool)>,
}

struct Field {
    name: Rc<str>,
    cache: u32,
    source: Source,
}

enum Source {
    Constant(Value),
    Parameter {
        slot: u16,
        fallback: Option<Value>,
        last_use: bool,
    },
}

impl InitializerPlan {
    pub(crate) fn len(&self) -> usize {
        self.fields.len()
    }

    #[inline]
    pub(crate) fn cached_shape(&self, epoch: u32, proto: usize) -> Option<u32> {
        let cached = self.shape.get()?;
        (cached.epoch == epoch && cached.proto == proto).then_some(cached.shape)
    }

    pub(crate) fn cache_shape(&self, epoch: u32, proto: usize, shape: u32) {
        self.shape.set(Some(CreationShape {
            epoch,
            proto,
            shape,
        }));
    }

    /// # Safety
    /// The caller relinquishes `argc` initialized values at `args`. The
    /// receiver must be fresh and the creation chain validated for its
    /// current prototype and epoch. No JS can run between validation and
    /// these stores.
    pub(crate) unsafe fn initialize(
        &self,
        interp: &Interp,
        this: &Gc,
        args: *mut Value,
        argc: usize,
        shape: u32,
    ) {
        let args = unsafe { std::slice::from_raw_parts_mut(args, argc) };
        let mut object = this.borrow_mut();
        if self.positional && argc == self.fields.len() {
            // Each argument is consumed exactly once in order. The caller
            // relinquishes the entire range, so no placeholders or drop pass
            // are needed. Missing and surplus arguments take the general path.
            let mut append = |field: &Field, arg: &mut Value| {
                let mut value = unsafe { std::ptr::read(arg) };
                if let Source::Parameter {
                    fallback: Some(default),
                    ..
                } = &field.source
                {
                    if !interp.to_boolean(&value) {
                        value = default.clone();
                    }
                }
                object
                    .props
                    .append_proven_plain(field.name.clone(), Property::plain(value));
            };
            // Unroll the inline storage cases so the compiler can keep
            // the field offsets and the argument positions constant.
            match (self.fields.as_slice(), args) {
                ([field], [arg]) => append(field, arg),
                ([a, b], [x, y]) => {
                    append(a, x);
                    append(b, y);
                }
                (fields, args) => {
                    for (field, arg) in fields.iter().zip(args) {
                        append(field, arg);
                    }
                }
            }
            object.props.finish_proven_plain_shape(shape);
            return;
        }
        for field in &self.fields {
            let value = match &field.source {
                Source::Constant(value) => value.clone(),
                Source::Parameter {
                    slot,
                    fallback,
                    last_use,
                } => match args.get_mut(*slot as usize) {
                    None => fallback.clone().unwrap_or_default(),
                    Some(arg) => {
                        if let Some(v) = fallback.as_ref().filter(|_| !interp.to_boolean(arg)) {
                            v.clone()
                        } else if *last_use {
                            std::mem::take(arg)
                        } else {
                            arg.clone()
                        }
                    }
                },
            };
            object
                .props
                .append_proven_plain(field.name.clone(), Property::plain(value));
        }
        object.props.finish_proven_plain_shape(shape);
        drop(object);
        // Consumed parameters contain undefined. Release unused arguments
        // and those replaced by defaults exactly once.
        unsafe { std::ptr::drop_in_place(args) };
    }
}

impl Chunk {
    pub(crate) fn jit_initializer_plan(&self) -> Option<&InitializerPlan> {
        self.initializer_plan
            .get_or_init(|| self.parse_initializer_plan())
            .as_ref()
            .filter(|plan| plan.guards.is_empty())
    }

    pub(crate) fn direct_initializer(
        &self,
        interp: &Interp,
        args: &[Value],
    ) -> Option<&InitializerPlan> {
        let plan = self
            .initializer_plan
            .get_or_init(|| self.parse_initializer_plan())
            .as_ref()?;
        let mut guards = plan.guards.as_ref();
        while let Some((guard, rest)) = guards.split_first() {
            let obj = args.get(guard.slot as usize)?.as_obj()?;
            let base = obj.try_borrow().ok()?;
            let value = self.guard_field(&base, guard.name, guard.cache)?;
            if guard.child.is_some() {
                // Consecutive tests on the same plain field can share its
                // read. No JS or writes occur between successful checks.
                let value = value.value();
                let nested = value.as_obj()?.try_borrow().ok()?;
                while let Some((test, tail)) = guards.split_first() {
                    let Some((name, cache)) = test.child else {
                        break;
                    };
                    if guard.slot != test.slot || guard.name != test.name {
                        break;
                    }
                    let field = self.guard_field(&nested, name, cache)?;
                    self.require_false(interp, test, field)?;
                    guards = tail;
                }
            } else {
                self.require_false(interp, guard, value)?;
                guards = rest;
            }
        }
        Some(plan)
    }

    #[inline]
    fn require_false(&self, interp: &Interp, guard: &TailGuard, prop: &Property) -> Option<()> {
        use crate::value::{PACK_BOOL, PACK_NULL, PACK_UNDEFINED};
        let taken = match guard.comparison {
            Some((k, equal)) => {
                interp.strict_equals(&prop.value(), &self.consts[k as usize]) == equal
            }
            None => match prop.packed_bits() {
                PACK_BOOL | PACK_NULL | PACK_UNDEFINED | 0 => false,
                n if n == PACK_BOOL | 1 => true,
                _ => interp.to_boolean(&prop.value()),
            },
        };
        (!taken).then_some(())
    }

    // Only ordinary own data can be read ahead of the stores. A matching
    // ordinary shape pins the name, just as on the property IC fast path.
    // If other keys changed, prove the complete live key instead.
    #[inline]
    fn guard_field<'a>(
        &self,
        obj: &'a crate::value::Object,
        name: u32,
        cache: u32,
    ) -> Option<&'a Property> {
        let state = self.caches[cache as usize].get();
        if state.depth != 0
            || !obj.ic_plain.get()
            || !matches!(obj.exotic, crate::value::Exotic::None)
        {
            return None;
        }
        let (key, prop) = obj.props.entry_at(state.slot as usize)?;
        if prop.accessor()
            || (obj.props.shape() != state.recv_shape && key != &self.names[name as usize])
        {
            return None;
        }
        Some(prop)
    }

    pub(crate) fn initializer_caches<'a>(
        &'a self,
        plan: &'a InitializerPlan,
    ) -> impl Iterator<Item = &'a Cell<IcState>> {
        plan.fields
            .iter()
            .map(|field| &self.caches[field.cache as usize])
    }

    fn parse_initializer_plan(&self) -> Option<InitializerPlan> {
        if self.needs_env() || self.n_params > 128 {
            return None;
        }
        let mut pc = 0;
        let mut defaults = [None; 128];
        // Optional `if (!x) x = constant` prefixes. The updated locals
        // cannot be observed outside the following field assignments.
        while let Some(
            [Op::LoadLocal(test), Op::Not, Op::JumpIfFalse(done), Op::Const(default), Op::StoreLocal(store)],
        ) = self.ops.get(pc..pc + 5)
        {
            if test != store
                || *test as usize >= self.n_params
                || *done as usize != pc + 5
                || defaults[*test as usize].replace(*default).is_some()
            {
                return None;
            }
            pc += 5;
        }

        let mut fields = Vec::new();
        let mut guards = Vec::new();
        while !matches!(&self.ops[pc..], [Op::ReturnUndef]) {
            // Each false edge must lead to another checked condition or
            // the final return. Nothing after the prefix may be executed
            // unconditionally, even if a later test is also false.
            if let [Op::GetPropLocal(slot, name, cache), rest @ ..] = &self.ops[pc..] {
                if *slot as usize >= self.n_params || defaults[*slot as usize].is_some() {
                    return None;
                }
                let (child, rest) = match rest {
                    [Op::GetProp(n, c), tail @ ..] => (Some((*n, *c)), tail),
                    _ => (None, rest),
                };
                let (end, comparison) = match rest {
                    [Op::JumpIfFalse(end), ..] => (*end, None),
                    [Op::Const(k), op @ (Op::StrictEq | Op::StrictNotEq), Op::JumpIfFalse(end), ..] => {
                        (*end, Some((*k, matches!(op, Op::StrictEq))))
                    }
                    _ => return None,
                };
                if end as usize <= pc || end as usize >= self.ops.len() {
                    return None;
                }
                guards.push(TailGuard {
                    child,
                    slot: *slot,
                    name: *name,
                    cache: *cache,
                    comparison,
                });
                pc = end as usize;
                continue;
            }
            if !guards.is_empty() {
                return None;
            }
            // Above the small-map limit stores must also build a key index.
            if fields.len() == crate::value::Props::PLAIN_FIELD_LIMIT {
                return None;
            }
            let parameter = |slot: u16, fallback: Option<u32>| {
                (usize::from(slot) < self.n_params).then(|| Source::Parameter {
                    slot,
                    fallback: fallback.map(|k| self.consts[k as usize].clone()),
                    last_use: false,
                })
            };
            let (source, width) = match &self.ops[pc..] {
                // `x ? x : constant`. Decline if a prior assignment changed x.
                [Op::LoadLocal(x), Op::JumpIfFalse(other), Op::LoadLocal(y), Op::Jump(end), Op::Const(k), ..]
                    if x == y
                        && *other as usize == pc + 4
                        && *end as usize == pc + 5
                        && defaults.get(*x as usize)?.is_none() =>
                {
                    (parameter(*x, Some(*k))?, 5)
                }
                [Op::LoadLocal(x), ..] => (parameter(*x, *defaults.get(*x as usize)?)?, 1),
                [Op::Const(k), ..] => (Source::Constant(self.consts[*k as usize].clone()), 1),
                [Op::Undef, ..] => (Source::Constant(Value::Undefined), 1),
                _ => return None,
            };
            let Op::SetPropThisDrop(name, cache) = *self.ops.get(pc + width)? else {
                return None;
            };
            fields.push(Field {
                source,
                name: self.names[name as usize].clone(),
                cache,
            });
            pc += width + 1;
        }
        if fields.is_empty() {
            return None;
        }
        // Parameter uses may repeat or appear out of order. Only the last
        // reference to each argument can transfer its owner into a field.
        let mut used = 0u128;
        for field in fields.iter_mut().rev() {
            if let Source::Parameter { slot, last_use, .. } = &mut field.source {
                let bit = 1u128 << *slot;
                *last_use = used & bit == 0;
                used |= bit;
            }
        }
        let positional = fields.iter().enumerate().all(|(index, field)| {
            matches!(field.source, Source::Parameter { slot, last_use: true, .. } if slot as usize == index)
        });
        Some(InitializerPlan {
            positional,
            guards: guards.into_boxed_slice(),
            fields,
            shape: Cell::new(None),
        })
    }
}

#[test]
fn plans_require_a_complete_body_and_preserve_argument_ownership() {
    use crate::ast::Stmt;
    fn compile(source: &str) -> Rc<Chunk> {
        let body =
            crate::parser::parse_script(source, false).unwrap_or_else(|e| panic!("{}", e.message));
        let [Stmt::FuncDecl(f)] = body.as_slice() else {
            panic!("expected one constructor");
        };
        super::compile(f).expect("expected compilable constructor")
    }

    let guarded = compile("function Item(o,x){this.a=x;this.b=0;if(o.flag!==null)this.c=o.flag;}");
    assert!(guarded.jit_initializer_plan().is_none());
    assert_eq!(guarded.parse_initializer_plan().unwrap().guards.len(), 1);
    let chain = compile(
        "function Item(o,x){this.a=x;if(o.extra.trace)this.b=x;if(o.extra.label!==null)this.c=x;}",
    );
    assert!(chain.jit_initializer_plan().is_none());
    assert_eq!(chain.parse_initializer_plan().unwrap().guards.len(), 2);
    for source in [
        "function Item(o,x){this.a=x;if(o.extra.trace)this.b=x;this.c=x;}",
        "function Item(o,x){this.a=x;if(o.extra.trace)this.b=x;else this.c=x;}",
        "function Item(o,x){this.a=x;if(o.a)this.b=x;if(o.b)this.c=x;return o;}",
        "function Item(o,x){this.a=x;if(o.a)this.b=x;if(o.b())this.c=x;}",
    ] {
        assert!(
            compile(source).parse_initializer_plan().is_none(),
            "{source}"
        );
    }
    let chunk = compile("function Item(x){this.a=x;this.b=null;this.c=x?x:1;}");
    let plan = chunk.jit_initializer_plan().unwrap();
    assert!(matches!(
        plan.fields.as_slice(),
        [
            Field {
                source: Source::Parameter {
                    last_use: false,
                    ..
                },
                ..
            },
            Field {
                source: Source::Constant(Value::Null),
                ..
            },
            Field {
                source: Source::Parameter {
                    last_use: true,
                    fallback: Some(_),
                    ..
                },
                ..
            }
        ]
    ));
    for source in [
        "function Item(x){this.a=x;this.b=x+1;}",
        "function Item(x){this.a=x;return x;}",
        "function Item(x,y){this.a=x?y:0;}",
        "function Item(x){this.a=x;this.b=x();}",
        "function Item(x){this.a=x;this.b={};}",
    ] {
        assert!(compile(source).jit_initializer_plan().is_none(), "{source}");
    }
}
