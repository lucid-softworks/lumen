//! Heap edges for cycle collection, without materializing non-object property values.
use super::{Callable, Gc, Property, Value, PACK_EMPTY, PACK_OBJ};

/// Only shared borrows are held. The collector updates Cells, so self-edges
/// and cycles can be visited without cloning an owner for every edge.
#[inline]
pub(crate) fn visit(object: &Gc, mut edge: impl FnMut(&Gc)) {
    let object = object.borrow();
    if let Some(proto) = &object.proto {
        edge(proto);
    }
    if let super::Exotic::Proxy(slots) = &object.exotic {
        edge(&slots.target);
        if let Some(handler) = &slots.handler {
            edge(handler);
        }
    }
    if let Some(slots) = object.helper_slots() {
        slots.visit_values(|property| property.visit_edges(&mut edge));
    }
    if let Some(Value::Obj(target)) = object.array_iterator().map(|state| &state.target) {
        edge(target);
    }
    match &object.exotic {
        super::Exotic::DataView(buffer) => edge(buffer),
        super::Exotic::BuiltinSlots(slots) => {
            slots.visit_values(|property| property.visit_edges(&mut edge));
        }
        _ => {}
    }
    if let super::Exotic::Promise(state) = &object.exotic {
        visit_value(&state.value, &mut edge);
        for reaction in &state.reactions {
            visit_reaction(reaction, &mut edge);
        }
    }
    // Unobserved literal templates contain no JS edges other than
    // their realm prototypes. Do not allocate children during tracing.
    #[cfg(any(target_arch = "x86_64", lumen_arm64))]
    if object.props.visit_pending(&mut edge) {
        debug_assert!(matches!(object.call, Callable::None | Callable::User(_)));
        return;
    }
    // Never instantiate lazy objects while walking the GC snapshot.
    // The scope edge is accounted for by Interp::visit_scope_edges.
    #[cfg(lumen_jit)]
    {
        if let Some(factory) = object.props.arrow_factory() {
            edge(&factory.proto);
        }
        if let Some(records) = object.props.record_factory() {
            edge(&records.proto);
        }
        if object.props.objects_pending() {
            for (_, property) in object.props.iter() {
                property.visit_edges(&mut edge);
            }
            return;
        }
    }
    object
        .props
        .visit_values(|property| property.visit_edges(&mut edge));
    if let Callable::Bound(bound) = &object.call {
        edge(&bound.target);
        if let Value::Obj(object) = &bound.this {
            edge(object);
        }
        for argument in &bound.args {
            if let Value::Obj(object) = argument {
                edge(object);
            }
        }
    }
}

fn visit_value(value: &Value, edge: &mut dyn FnMut(&Gc)) {
    if let Value::Obj(object) = value {
        edge(object);
    }
}

/// A pending reaction belongs to its promise, including the async context it captured.
fn visit_reaction(reaction: &crate::interpreter::Reaction, edge: &mut dyn FnMut(&Gc)) {
    use crate::interpreter::Reaction;
    match reaction {
        Reaction::Then { on_f, on_r, result } => {
            visit_value(on_f, edge);
            visit_value(on_r, edge);
            visit_value(result, edge);
        }
        Reaction::Arithmetic(_, promise) | Reaction::Await(promise) => visit_value(promise, edge),
        Reaction::TrackedAwait { promise, throwaway } => {
            visit_value(promise, edge);
            visit_value(throwaway, edge);
        }
        Reaction::All { state, .. } => edge(state),
        Reaction::InContext(inner) => {
            let (reaction, context) = &**inner;
            visit_reaction(reaction, edge);
            visit_value(context, edge);
        }
    }
}

impl super::Props {
    /// Bounded, non-materializing scan of named properties. Each visited
    /// edge is owned by exactly one property, just as in the full GC walk.
    pub(crate) fn visit_local_objects(&self, mut edge: impl FnMut(&Gc)) {
        #[cfg(any(target_arch = "x86_64", lumen_arm64))]
        if !self.has_eager_entries() {
            return;
        }
        for (_, property) in self.iter().take(16) {
            property.visit_edges(&mut edge);
        }
    }
}

impl Property {
    pub(super) fn is_empty(&self) -> bool {
        self.packed.tag() == PACK_EMPTY
    }

    /// Borrow the object payload only for the callback. The property
    /// remains its owner and the callback cannot return the borrowed handle.
    #[inline(always)]
    pub(crate) fn with_object<R>(&self, visit: impl FnOnce(&Gc) -> R) -> Option<R> {
        if self.packed.tag() == PACK_OBJ {
            // read_word reconstructs the handle owned by the property. Never
            // release that owner or let the borrowed handle escape the visit.
            let owner = std::mem::ManuallyDrop::new(unsafe { self.packed.read_word::<Gc>() });
            Some(visit(&owner))
        } else {
            None
        }
    }

    #[inline(always)]
    fn visit_edges(&self, edge: &mut impl FnMut(&Gc)) {
        self.with_object(&mut *edge);
        if let Some(Value::Obj(object)) = self.getter() {
            edge(object);
        }
        if let Some(Value::Obj(object)) = self.setter() {
            edge(object);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Object;
    use std::rc::Rc;

    #[test]
    fn scalar_payloads_have_no_edges_and_only_empty_is_a_hole() {
        let values = [
            Value::Undefined,
            Value::Empty,
            Value::Null,
            Value::Bool(true),
            Value::Num(f64::NAN),
            Value::Num(f64::NEG_INFINITY),
            Value::BigInt(42i64.into()),
            Value::Str("text".into()),
            Value::Sym(Rc::new(crate::value::SymbolData {
                id: 123,
                description: None,
            })),
        ];
        for value in values {
            let empty = matches!(value, Value::Empty);
            let property = Property::plain(value);
            let mut refs = Vec::new();
            property.visit_edges(&mut |o| refs.push(o.clone()));
            assert!(refs.is_empty());
            assert_eq!(property.is_empty(), empty);
        }
    }

    #[test]
    fn counts_accessor_storage_even_without_accessor_flag() {
        let target = Object::new(None);
        let mut property = Property::plain(Value::Obj(target.clone()));
        property.set_getter(Some(Value::Obj(target.clone())));
        property.set_setter(Some(Value::Obj(target.clone())));
        assert!(!property.accessor());
        let before = Rc::strong_count(&target);
        let mut refs = Vec::new();
        property.visit_edges(&mut |o| refs.push(o.clone()));
        assert_eq!(refs.len(), 3);
        assert!(refs.iter().all(|edge| Rc::ptr_eq(edge, &target)));
        assert_eq!(Rc::strong_count(&target), before + 3);
        refs.clear();
        assert_eq!(Rc::strong_count(&target), before);
    }

    #[test]
    fn visits_packed_and_named_edges_once_per_reference() {
        use crate::value::{Exotic, Props};

        let element = Object::new(None);
        let named = Object::new(None);
        for len in [3, Props::INLINE_CAPACITY + 1] {
            let mut props = Props::packed_builtin_array((0..len).map(|i| {
                if i == 0 || i == len - 1 {
                    Value::Obj(element.clone())
                } else {
                    Value::Empty
                }
            }));
            props.insert("extra", Property::plain(Value::Obj(named.clone())));
            let array = Object::new_with_parts(None, props, Exotic::Array);
            let mut refs = Vec::new();
            visit(&array, |o| refs.push(o.clone()));
            assert_eq!(refs.len(), 3);
            assert_eq!(refs.iter().filter(|o| Rc::ptr_eq(o, &element)).count(), 2);
            assert_eq!(refs.iter().filter(|o| Rc::ptr_eq(o, &named)).count(), 1);
        }
    }

    #[test]
    fn preserves_duplicate_edges_and_releases_source_borrow() {
        let object = Object::new(None);
        let target = Object::new(None);
        {
            let mut source = object.borrow_mut();
            source.proto = Some(target.clone());
            source.props.insert(
                "self",
                Property::data(Value::Obj(object.clone()), true, true, true),
            );
            source.props.insert(
                "data",
                Property::data(Value::Obj(target.clone()), true, true, true),
            );
            source.props.insert(
                "accessor",
                Property::accessor_prop(
                    Some(Value::Obj(target.clone())),
                    Some(Value::Obj(target.clone())),
                    true,
                    true,
                ),
            );
            source.props.insert(
                "text",
                Property::data(Value::Str("ignored".into()), true, true, true),
            );
            source.props.insert(
                "number",
                Property::data(Value::Num(f64::NAN), true, true, true),
            );
        }
        let before = Rc::strong_count(&target);
        let mut refs = Vec::new();
        visit(&object, |o| refs.push(o.clone()));
        assert_eq!(refs.len(), 5);
        assert_eq!(
            refs.iter()
                .filter(|value| Rc::ptr_eq(value, &target))
                .count(),
            4
        );
        assert_eq!(Rc::strong_count(&target), before + 4);
        for value in &refs {
            drop(value.borrow_mut());
        }
        refs.clear();
        assert_eq!(Rc::strong_count(&target), before);
        object.borrow_mut().props.remove("self");
    }
}
