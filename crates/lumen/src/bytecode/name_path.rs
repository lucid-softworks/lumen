//! Hash-free lexical resolution through guarded scope paths, including fresh activations.
use super::{Chunk, NameIc};
use crate::interpreter::{Binding, BindingLayout, Env, Interp, Scope};
use crate::value::{Exotic, Gc, Object, Value};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

pub(crate) mod jit;

const MAX_DEPTH: usize = 8;

// Layouts hold only immutable names and slot indices. Keeping the layout
// alive permits a direct identity check without retaining a scope or its values.
enum ScopeGuard {
    Layout(Rc<BindingLayout>),
    Exact {
        scope: Weak<RefCell<Scope>>,
        generation: u32,
    },
}

struct ExactGuard {
    scope: *const RefCell<Scope>,
    generation: u32,
}

struct ExactPath {
    // Fresh activations may precede the stable chain. Keep the common short
    // prefixes inline so a hit never needs a dynamically dispatched guard loop.
    prefix: [Option<Rc<BindingLayout>>; 2],
    // Pin only the allocation whose identity we compare. While that scope
    // is live its parent links keep every other guard alive.
    #[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
    first: Weak<RefCell<Scope>>,
    guards: Box<[ExactGuard]>,
    binding: *const Binding,
}

impl ScopeGuard {
    fn new(env: &Env, scope: &Scope) -> Self {
        match scope.vars.template_layout() {
            Some(layout) => Self::Layout(layout.clone()),
            None => Self::Exact {
                scope: Rc::downgrade(env),
                generation: scope.vars.generation(),
            },
        }
    }

    fn matches(&self, pointer: *const RefCell<Scope>, scope: &Scope) -> bool {
        if scope.with_obj.is_some() {
            return false;
        }
        match self {
            Self::Layout(expected) => scope
                .vars
                .template_layout()
                .is_some_and(|layout| Rc::ptr_eq(layout, expected)),
            Self::Exact {
                scope: expected,
                generation,
            } => pointer == expected.as_ptr() && scope.vars.generation() == *generation,
        }
    }
}

enum Holder {
    /// The final exact-scope guard proves this entry has not moved.
    Binding(*const Binding),
    /// The final layout guard proves the index names the same binding in a fresh activation.
    Slot(usize),
    Global {
        object: Weak<RefCell<Object>>,
        shape: u32,
        slot: usize,
    },
}

struct GuardedPath {
    guards: Vec<ScopeGuard>,
    holder: Holder,
}

pub(super) enum CachedPath {
    // Closures from different invocations can share a layout, never their values.
    Local {
        layout: Rc<BindingLayout>,
        slot: usize,
    },
    Outer(NamePath),
}

pub(super) struct NamePath(PathKind);

// A direct tag avoids decoding nested Option and Vec niches in the JIT probe.
#[repr(u8)]
enum PathKind {
    Exact(ExactPath),
    // A short chain of compiled activations can use a fixed sequence of
    // layout comparisons and a slot in the live holder. No scope is pinned.
    Slots {
        first: Rc<BindingLayout>,
        middle: Option<Rc<BindingLayout>>,
        last: Rc<BindingLayout>,
        slot: usize,
    },
    Guarded(GuardedPath),
}

// Captured function objects and numbers need only a shared handle or a
// scalar copy. Keep the general clone (including BigInt) off those paths.
#[inline(always)]
fn clone_value(value: &Value) -> Value {
    match value {
        Value::Obj(object) => Value::Obj(object.clone()),
        Value::Num(number) => Value::Num(*number),
        other => other.clone(),
    }
}

impl ExactPath {
    #[inline(always)]
    fn read(&self, env: &Env) -> Option<Value> {
        let mut pointer = Rc::as_ptr(env);
        // No callbacks, mutation or collection can occur while validating
        // the chain. Keep the borrow check, but avoid modifying the borrow
        // counter on every scope. The caller owns the entire live chain.
        for layout in &self.prefix {
            let Some(layout) = layout else { break };
            // SAFETY: the caller owns the live chain throughout this non-reentrant walk.
            let scope = unsafe { (*pointer).try_borrow_unguarded() }.ok()?;
            if scope.with_obj.is_some() || !Rc::ptr_eq(scope.vars.template_layout()?, layout) {
                return None;
            }
            pointer = Rc::as_ptr(scope.parent.as_ref()?);
        }
        if pointer != self.guards.first()?.scope {
            return None;
        }
        // Parent links are immutable while a live child owns the chain. Borrowing the cached
        // exact scopes directly avoids rebuilding that chain's raw pointers on every hit; the
        // first weak pin prevents address reuse, and live generations still reject
        // any insertion/removal that could change resolution.
        for guard in &self.guards {
            // SAFETY: matching the first guard proves the original child is live. Every later
            // guard is one of its immutable ancestors, so the child chain keeps that allocation
            // alive. GC clears only unreachable chains and invalidates their generations.
            let scope = unsafe { (*guard.scope).try_borrow_unguarded() }.ok()?;
            if scope.with_obj.is_some() || scope.vars.generation() != guard.generation {
                return None;
            }
        }
        let binding = unsafe { &*self.binding };
        let value = (binding.initialized && binding.import_ref.is_none())
            .then(|| clone_value(&binding.value));
        #[cfg(test)]
        if value.is_some() {
            EXACT_HITS.with(|hits| hits.set(hits.get() + 1));
        }
        value
    }
}

#[cfg(test)]
thread_local! {
    static EXACT_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl GuardedPath {
    fn read(&self, interp: &Interp, env: &Env) -> Option<Value> {
        // The caller's strong env handle owns the entire parent chain. No JS, GC or scope
        // mutation occurs during this walk, so borrowed pointers avoid per-hop Rc churn.
        let mut pointer = Rc::as_ptr(env);
        let (holder, prefix) = self.guards.split_last()?;
        for guard in prefix {
            // SAFETY: the live chain and non-reentrant walk above keep each
            // scope immutable until its parent pointer has been copied.
            let scope = unsafe { (*pointer).try_borrow_unguarded() }.ok()?;
            if !guard.matches(pointer, scope) {
                return None;
            }
            pointer = Rc::as_ptr(scope.parent.as_ref()?);
        }
        // SAFETY: holder reads only clone a binding or a data property.
        // Accessors and other observable operations run after a miss.
        let scope = unsafe { (*pointer).try_borrow_unguarded() }.ok()?;
        if !holder.matches(pointer, scope) {
            return None;
        }
        self.read_holder(interp, pointer, scope)
    }

    fn read_holder(
        &self,
        interp: &Interp,
        scope_pointer: *const RefCell<Scope>,
        scope: &Scope,
    ) -> Option<Value> {
        let binding = match &self.holder {
            Holder::Binding(pointer) => unsafe { &**pointer },
            Holder::Slot(slot) => scope.vars.template_binding(*slot)?,
            Holder::Global {
                object,
                shape,
                slot,
            } => {
                if scope_pointer != Rc::as_ptr(&interp.global_env)
                    || object.as_ptr() != Rc::as_ptr(&interp.global)
                {
                    return None;
                }
                return global_value(interp, &interp.global, *shape, *slot);
            }
        };
        (binding.initialized && binding.import_ref.is_none()).then(|| clone_value(&binding.value))
    }
}

impl NamePath {
    #[inline(always)]
    fn read(&self, interp: &Interp, env: &Env) -> Option<Value> {
        match self {
            Self(PathKind::Exact(path)) => path.read(env),
            Self(PathKind::Slots {
                first,
                middle,
                last,
                slot,
            }) => {
                // SAFETY: these shared views live only for the non-reentrant
                // read. The caller keeps env and its immutable parent chain live.
                fn checked<'a>(env: &'a Env, layout: &Rc<BindingLayout>) -> Option<&'a Scope> {
                    let scope = unsafe { env.try_borrow_unguarded() }.ok()?;
                    (scope.with_obj.is_none() && Rc::ptr_eq(scope.vars.template_layout()?, layout))
                        .then_some(scope)
                }
                let mut current = checked(env, first)?;
                if let Some(layout) = middle {
                    current = checked(current.parent.as_ref()?, layout)?;
                }
                let holder = checked(current.parent.as_ref()?, last)?;
                let binding = holder.vars.template_binding(*slot)?;
                (binding.initialized && binding.import_ref.is_none())
                    .then(|| clone_value(&binding.value))
            }
            Self(PathKind::Guarded(path)) => path.read(interp, env),
        }
    }

    fn build(interp: &Interp, env: &Env, name: &str) -> Option<(Self, Value)> {
        let mut guards = Vec::new();
        let mut current = env.clone();
        for depth in 0..MAX_DEPTH {
            let scope = current.borrow();
            if scope.with_obj.is_some() {
                return None;
            }
            guards.push(ScopeGuard::new(&current, &scope));
            if let Some(binding) = scope.vars.get(name) {
                // Direct bindings already have a native NameIc path. This is the fallback for
                // deeper resolutions, including depth one when the reader has no activation.
                if depth == 0 || !binding.initialized || binding.import_ref.is_some() {
                    return None;
                }
                let holder = match scope.vars.template_layout() {
                    Some(layout) => Holder::Slot(layout.slot(name)?),
                    None => Holder::Binding(binding as *const Binding),
                };
                let value = clone_value(&binding.value);
                if let Holder::Slot(slot) = holder {
                    use ScopeGuard::Layout;
                    let short = match guards.as_slice() {
                        [Layout(first), Layout(last)] => Some((first, None, last)),
                        [Layout(first), Layout(mid), Layout(last)] => {
                            Some((first, Some(mid.clone()), last))
                        }
                        _ => None,
                    };
                    if let Some((first, middle, last)) = short {
                        return Some((
                            Self(PathKind::Slots {
                                first: first.clone(),
                                middle,
                                last: last.clone(),
                                slot,
                            }),
                            value,
                        ));
                    }
                }
                if let Holder::Binding(binding) = holder {
                    let depth = guards
                        .iter()
                        .take_while(|g| matches!(g, ScopeGuard::Layout(_)))
                        .count();
                    if depth <= 2
                        && guards[depth..]
                            .iter()
                            .all(|g| matches!(g, ScopeGuard::Exact { .. }))
                    {
                        let mut prefix = [None, None];
                        for (out, guard) in prefix.iter_mut().zip(guards.drain(..depth)) {
                            let ScopeGuard::Layout(layout) = guard else {
                                unreachable!()
                            };
                            *out = Some(layout);
                        }
                        let ScopeGuard::Exact { scope: first, .. } = guards.first()? else {
                            unreachable!("checked exact guards")
                        };
                        let first = first.clone();
                        let guards = guards
                            .into_iter()
                            .map(|guard| match guard {
                                ScopeGuard::Exact { scope, generation } => ExactGuard {
                                    scope: scope.as_ptr(),
                                    generation,
                                },
                                ScopeGuard::Layout(_) => unreachable!("checked exact guards"),
                            })
                            .collect();
                        return Some((
                            Self(PathKind::Exact(ExactPath {
                                prefix,
                                first,
                                guards,
                                binding,
                            })),
                            value,
                        ));
                    }
                }
                return Some((
                    Self(PathKind::Guarded(GuardedPath { guards, holder })),
                    value,
                ));
            }
            if Rc::ptr_eq(&current, &interp.global_env) {
                if depth == 0 {
                    return None;
                }
                let global = interp.global.borrow();
                let slot = global.props.slot_of(name)?;
                let shape = global.props.shape();
                drop(global);
                let value = global_value(interp, &interp.global, shape, slot)?;
                let holder = Holder::Global {
                    object: Rc::downgrade(&interp.global),
                    shape,
                    slot,
                };
                return Some((
                    Self(PathKind::Guarded(GuardedPath { guards, holder })),
                    value,
                ));
            }
            let parent = scope.parent.clone()?;
            drop(scope);
            current = parent;
        }
        None
    }
}

fn global_value(interp: &Interp, object: &Gc, shape: u32, slot: usize) -> Option<Value> {
    if !interp.ordinary_get_ptr(Rc::as_ptr(object) as usize) {
        return None;
    }
    let object = object.borrow();
    if !matches!(object.exotic, Exotic::None) || object.props.shape() != shape {
        return None;
    }
    let (_, property) = object.props.entry_at(slot)?;
    (!property.accessor()).then(|| property.value())
}

impl Chunk {
    pub(super) fn cache_binding(&self, cache: u32, env: &Env, binding: &Binding, generation: u32) {
        // Keep the exact address pinned for the native probe until the next refill.
        self.name_pins.borrow_mut()[cache as usize] = Some(Rc::downgrade(env));
        self.name_caches[cache as usize].set(NameIc {
            env: Rc::as_ptr(env) as usize,
            binding: binding as *const _ as usize as u64,
            gen: generation,
            act_gen: 0,
        });
    }

    pub(super) fn cache_layout_slot(&self, cache: u32, name: u32, layout: &Rc<BindingLayout>) {
        if let Some(slot) = layout.slot(&self.names[name as usize]) {
            *self.name_paths[cache as usize].borrow_mut() = Some(CachedPath::Local {
                layout: layout.clone(),
                slot,
            });
        }
    }

    #[inline(always)]
    pub(super) fn name_path_hit(&self, interp: &Interp, env: &Env, cache: u32) -> Option<Value> {
        // SAFETY: no path below invokes JS or updates name_paths. Local
        // hits may refresh only the separate shallow cache and its weak pin.
        let site = unsafe { self.name_paths[cache as usize].try_borrow_unguarded() }.ok()?;
        match site.as_ref()? {
            CachedPath::Outer(path) => path.read(interp, env),
            CachedPath::Local { layout, slot } => {
                let scope = env.borrow();
                if scope.with_obj.is_some() || !Rc::ptr_eq(scope.vars.template_layout()?, layout) {
                    return None;
                }
                let binding = scope.vars.template_binding(*slot)?;
                if !binding.initialized || binding.import_ref.is_some() {
                    return None;
                }
                if self.name_caches[cache as usize].get().env != Rc::as_ptr(env) as usize {
                    self.cache_binding(cache, env, binding, scope.vars.generation());
                }
                Some(clone_value(&binding.value))
            }
        }
    }

    pub(super) fn name_path_fill(
        &self,
        interp: &Interp,
        env: &Env,
        name: u32,
        cache: u32,
    ) -> Option<Value> {
        let (path, value) = NamePath::build(interp, env, &self.names[name as usize])?;
        // The child owns its parent through an immutable link. Pin its identity
        // independently of NamePath so a seeded NameIc retains the same proof.
        #[cfg(target_arch = "x86_64")]
        if let PathKind::Exact(exact) = &path.0 {
            // A layout prefix means the first exact guard is an ancestor,
            // not the current activation required by this native probe.
            if let ([None, None], [child, first, second, holder]) = (&exact.prefix, &*exact.guards)
            {
                // A weak pin prevents child address reuse. The live child
                // owns this exact chain, including every intermediate map.
                if exact
                    .guards
                    .iter()
                    .all(|g| u16::try_from(g.generation).is_ok())
                {
                    let index = cache as usize;
                    self.name_pins.borrow_mut()[index] = Some(exact.first.clone());
                    self.name_caches[index].set(NameIc {
                        env: child.scope as usize | NameIc::EXACT_CHAIN,
                        binding: exact.binding as usize as u64,
                        gen: child.generation | (first.generation << 16),
                        act_gen: second.generation | (holder.generation << 16),
                    });
                }
            } else if let ([None, None], [child, parent]) = (&exact.prefix, &*exact.guards) {
                let index = cache as usize;
                self.name_pins.borrow_mut()[index] = Some(exact.first.clone());
                self.name_caches[index].set(super::NameIc {
                    env: child.scope as usize | super::NameIc::EXACT_PARENT,
                    binding: exact.binding as usize as u64,
                    gen: parent.generation,
                    act_gen: child.generation,
                });
            }
        }
        // The same pinned child proves its global parent remains live.
        // Tag bit zero selects global property guards instead of treating
        // the payload as a pointer to a lexical binding.
        #[cfg(target_arch = "x86_64")]
        if let PathKind::Guarded(GuardedPath {
            guards,
            holder: Holder::Global { shape, slot, .. },
        }) = &path.0
        {
            if let [ScopeGuard::Exact {
                scope,
                generation: child,
            }, ScopeGuard::Exact {
                generation: parent, ..
            }] = guards.as_slice()
            {
                let index = cache as usize;
                self.name_pins.borrow_mut()[index] = Some(scope.clone());
                self.name_caches[index].set(NameIc {
                    env: scope.as_ptr() as usize | NameIc::EXACT_PARENT | 1,
                    binding: (u64::from(*shape) << 32) | *slot as u64,
                    gen: *parent,
                    act_gen: *child,
                });
            }
        }
        *self.name_paths[cache as usize].borrow_mut() = Some(CachedPath::Outer(path));
        self.record_name(interp, cache as usize, &value);
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::{NamePath, PathKind};
    use crate::interpreter::{
        new_scope, new_var_scope_with_bindings, Binding, BindingLayout, VarMap,
    };
    use crate::value::Value;
    use crate::Engine;
    use std::rc::Rc;

    #[test]
    fn local_slot_hits_follow_the_current_closure_and_reject_promotion() {
        use crate::value::Callable;
        let mut engine = Engine::new();
        engine.set_tier(crate::bytecode::Tier::Bytecode);
        engine.set_tier_threshold(0);
        engine
            .eval(
                "function make(x){return function(){return x}} var a=make(1), b=make(2); a(); b();",
                false,
            )
            .unwrap();
        let reader = engine
            .interp
            .global
            .borrow()
            .props
            .get("a")
            .unwrap()
            .value();
        let object = reader.as_obj().unwrap().borrow();
        let Callable::User(user) = &object.call else {
            panic!("expected closure")
        };
        let chunk = user.func.code.get().unwrap().as_ref().unwrap();
        let env = &user.env;
        assert!(matches!(
            chunk.name_paths[0].borrow().as_ref(),
            Some(super::CachedPath::Local { .. })
        ));
        assert!(matches!(
            chunk.name_path_hit(&engine.interp, env, 0),
            Some(Value::Num(1.0))
        ));
        assert_eq!(chunk.name_caches[0].get().env, Rc::as_ptr(env) as usize);
        env.borrow_mut().vars.get_mut("x").unwrap().initialized = false;
        assert!(chunk.name_path_hit(&engine.interp, env, 0).is_none());
        env.borrow_mut().vars.get_mut("x").unwrap().initialized = true;
        env.borrow_mut()
            .vars
            .insert("other", Binding::data(Value::Null, true, true));
        assert!(chunk.name_path_hit(&engine.interp, env, 0).is_none());
    }

    #[test]
    fn short_slot_paths_follow_fresh_activations_and_reject_shadowing() {
        let engine = Engine::new();
        let outer = BindingLayout::new([Rc::from("x")]);
        let inner = BindingLayout::new([Rc::from("local")]);
        for depth in 1..=2 {
            let make = |value| {
                let mut env = new_var_scope_with_bindings(
                    Some(engine.interp.global_env.clone()),
                    VarMap::from_layout(outer.clone()),
                );
                *env.borrow_mut().vars.get_mut("x").unwrap() =
                    Binding::data(Value::Num(value), true, true);
                for _ in 0..depth {
                    env =
                        new_var_scope_with_bindings(Some(env), VarMap::from_layout(inner.clone()));
                }
                env
            };
            let (path, _) = NamePath::build(&engine.interp, &make(1.0), "x").unwrap();
            assert!(matches!(path, NamePath(PathKind::Slots { .. })));
            let fresh = make(2.0);
            assert!(matches!(
                path.read(&engine.interp, &fresh),
                Some(Value::Num(2.0))
            ));
            fresh
                .borrow_mut()
                .vars
                .insert("x", Binding::data(Value::Null, true, true));
            assert!(path.read(&engine.interp, &fresh).is_none());
        }
    }

    #[test]
    fn expired_exact_paths_reject_replacement_scopes_without_retaining_ancestors() {
        let engine = Engine::new();
        let holder = new_scope(None);
        let weak = Rc::downgrade(&holder);
        holder
            .borrow_mut()
            .vars
            .insert("x", Binding::data(Value::Num(7.0), true, true));
        let child = new_scope(Some(holder));
        let (path, _) = NamePath::build(&engine.interp, &child, "x").unwrap();
        assert!(matches!(path, NamePath(PathKind::Exact(_))));
        drop(child);
        assert!(weak.upgrade().is_none());
        for _ in 0..128 {
            let replacement = new_scope(Some(new_scope(None)));
            assert!(path.read(&engine.interp, &replacement).is_none());
        }
    }

    #[test]
    fn exact_paths_read_live_bindings_and_reject_chain_changes() {
        let engine = Engine::new();
        let parent = new_scope(Some(engine.interp.global_env.clone()));
        parent
            .borrow_mut()
            .vars
            .insert("x", Binding::data(Value::Num(7.0), true, true));
        let middle = new_scope(Some(parent.clone()));
        let child = new_scope(Some(middle.clone()));
        let (path, value) = NamePath::build(&engine.interp, &child, "x").unwrap();
        assert!(matches!(path, NamePath(PathKind::Exact(_))));
        assert!(matches!(value, Value::Num(7.0)));
        parent.borrow_mut().vars.get_mut("x").unwrap().value = Value::Num(9.0);
        assert!(matches!(
            path.read(&engine.interp, &child),
            Some(Value::Num(9.0))
        ));

        let other = new_scope(Some(middle.clone()));
        assert!(path.read(&engine.interp, &other).is_none());
        parent.borrow_mut().vars.get_mut("x").unwrap().initialized = false;
        assert!(path.read(&engine.interp, &child).is_none());
        parent.borrow_mut().vars.get_mut("x").unwrap().initialized = true;
        parent.borrow_mut().vars.get_mut("x").unwrap().import_ref =
            Some(Box::new((engine.interp.global_env.clone(), "x".into())));
        assert!(path.read(&engine.interp, &child).is_none());
        parent.borrow_mut().vars.get_mut("x").unwrap().import_ref = None;
        middle.borrow_mut().with_obj = Some(Value::Undefined);
        assert!(path.read(&engine.interp, &child).is_none());
        middle.borrow_mut().with_obj = None;
        assert!(matches!(
            path.read(&engine.interp, &child),
            Some(Value::Num(9.0))
        ));
        middle
            .borrow_mut()
            .vars
            .insert("x", Binding::data(Value::Num(11.0), true, true));
        assert!(path.read(&engine.interp, &child).is_none());
    }

    #[test]
    fn paths_follow_live_values_and_reject_shadowing_and_different_ancestors() {
        let engine = Engine::new();
        let parent = new_scope(Some(engine.interp.global_env.clone()));
        parent
            .borrow_mut()
            .vars
            .insert("x", Binding::data(Value::Num(7.0), true, true));
        let layout = BindingLayout::new([Rc::from("local")]);
        let first =
            new_var_scope_with_bindings(Some(parent.clone()), VarMap::from_layout(layout.clone()));
        let (path, value) = NamePath::build(&engine.interp, &first, "x").unwrap();
        assert!(matches!(value, Value::Num(7.0)));
        let second =
            new_var_scope_with_bindings(Some(parent.clone()), VarMap::from_layout(layout.clone()));
        parent.borrow_mut().vars.get_mut("x").unwrap().value = Value::Num(9.0);
        assert!(matches!(
            path.read(&engine.interp, &second),
            Some(Value::Num(9.0))
        ));
        let other = new_scope(Some(engine.interp.global_env.clone()));
        other
            .borrow_mut()
            .vars
            .insert("x", Binding::data(Value::Num(11.0), true, true));
        let third = new_var_scope_with_bindings(Some(other), VarMap::from_layout(layout));
        assert!(path.read(&engine.interp, &third).is_none());
        second
            .borrow_mut()
            .vars
            .insert("x", Binding::data(Value::Num(13.0), true, true));
        assert!(path.read(&engine.interp, &second).is_none());
        parent.borrow_mut().vars.remove("x");
        assert!(path.read(&engine.interp, &first).is_none());
    }

    #[test]
    fn fresh_prefix_revalidates_both_layouts_and_the_exact_suffix() {
        let engine = Engine::new();
        let holder = new_scope(None);
        holder
            .borrow_mut()
            .vars
            .insert("x", Binding::data(Value::Num(1.0), true, true));
        let parent = new_scope(Some(holder.clone()));
        let a = BindingLayout::new([Rc::from("a")]);
        let b = BindingLayout::new([Rc::from("b")]);
        let fresh = |parent: &crate::interpreter::Env| {
            let outer =
                new_var_scope_with_bindings(Some(parent.clone()), VarMap::from_layout(a.clone()));
            new_var_scope_with_bindings(Some(outer), VarMap::from_layout(b.clone()))
        };
        let (path, _) = NamePath::build(&engine.interp, &fresh(&parent), "x").unwrap();
        assert!(matches!(path, NamePath(PathKind::Exact(_))));
        holder.borrow_mut().vars.get_mut("x").unwrap().value = Value::Num(2.0);
        assert!(matches!(
            path.read(&engine.interp, &fresh(&parent)),
            Some(Value::Num(2.0))
        ));
        assert!(path
            .read(&engine.interp, &fresh(&new_scope(Some(holder.clone()))))
            .is_none());
        let child = fresh(&parent);
        child
            .borrow()
            .parent
            .as_ref()
            .unwrap()
            .borrow_mut()
            .vars
            .insert("x", Binding::data(Value::Null, true, true));
        assert!(path.read(&engine.interp, &child).is_none());
        parent
            .borrow_mut()
            .vars
            .insert("x", Binding::data(Value::Null, true, true));
        assert!(path.read(&engine.interp, &fresh(&parent)).is_none());
    }

    #[test]
    fn layout_holders_read_the_current_activation_and_tdz_flag() {
        let engine = Engine::new();
        let layout = BindingLayout::new([Rc::from("x")]);
        let parent = new_var_scope_with_bindings(
            Some(engine.interp.global_env.clone()),
            VarMap::from_layout(layout.clone()),
        );
        let child_layout = BindingLayout::new([Rc::from("local")]);
        let child =
            new_var_scope_with_bindings(Some(parent), VarMap::from_layout(child_layout.clone()));
        let (path, _) = NamePath::build(&engine.interp, &child, "x").unwrap();
        let fresh = new_var_scope_with_bindings(
            Some(engine.interp.global_env.clone()),
            VarMap::from_layout(layout.clone()),
        );
        fresh
            .borrow_mut()
            .vars
            .layout_binding_mut(&layout, 0)
            .unwrap()
            .value = Value::Num(17.0);
        let reader =
            new_var_scope_with_bindings(Some(fresh.clone()), VarMap::from_layout(child_layout));
        assert!(matches!(
            path.read(&engine.interp, &reader),
            Some(Value::Num(17.0))
        ));
        fresh
            .borrow_mut()
            .vars
            .layout_binding_mut(&layout, 0)
            .unwrap()
            .initialized = false;
        assert!(path.read(&engine.interp, &reader).is_none());
        assert!(NamePath::build(&engine.interp, &reader, "x").is_none());
    }

    #[test]
    fn global_paths_reject_accessors_deletion_and_other_realms() {
        let mut engine = Engine::new();
        engine.eval("globalThis.pathValue=3", false).unwrap();
        let env = new_scope(Some(engine.interp.global_env.clone()));
        let (path, _) = NamePath::build(&engine.interp, &env, "pathValue").unwrap();
        engine.eval("globalThis.pathValue=5", false).unwrap();
        assert!(matches!(
            path.read(&engine.interp, &env),
            Some(Value::Num(5.0))
        ));
        let other = Engine::new();
        assert!(path.read(&other.interp, &env).is_none());
        engine.eval("globalThis.getterCalls=0; Object.defineProperty(globalThis,'pathValue',{configurable:true,get(){getterCalls++;return 7}})", false).unwrap();
        assert!(path.read(&engine.interp, &env).is_none());
        assert!(NamePath::build(&engine.interp, &env, "pathValue").is_none());
        assert!(
            matches!(engine.eval("getterCalls", false).unwrap(), crate::Completion::Value(v) if v == "0")
        );
        engine.eval("delete globalThis.pathValue", false).unwrap();
        assert!(path.read(&engine.interp, &env).is_none());
    }
}
