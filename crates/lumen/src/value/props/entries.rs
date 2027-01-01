//! Keep small named maps in the owning object. The length precedes a
//! tagged storage union so inline entries survive arbitrary moves. Native
//! readers check the tag before following the vector or borrowing the
//! inline slice. Only the first `len` inline slots are initialized.
use super::{Property, Props, Rc};
use crate::bytecode::literal_factory::Strings;
use crate::value::{Exotic, Gc, Object, Value};
use std::cell::OnceCell;
use std::ops::{Deref, DerefMut};
#[cfg(target_arch = "x86_64")]
use std::{mem::MaybeUninit, ptr, slice};

type Entry = (Rc<str>, Property);
#[cfg(target_arch = "x86_64")]
const N: usize = 2;

#[cfg(target_arch = "x86_64")]
#[repr(C, u8)]
enum Storage {
    Inline([MaybeUninit<Entry>; N]),
    Heap(Vec<Entry>),
    Pending(Pending),
    Function(FunctionEntries),
    Graph(Box<DeferredGraph>),
    Suffix(std::vec::IntoIter<Entry>),
}

#[cfg(target_arch = "x86_64")]
#[repr(C)]
pub(in crate::value) struct Entries {
    len: usize,
    storage: Storage,
}

#[cfg(target_arch = "x86_64")]
const _: () = {
    assert!(std::mem::offset_of!(Entries, len) == 0);
    assert!(std::mem::offset_of!(Entries, storage) == 8);
    assert!(std::mem::align_of::<Vec<Entry>>() == 8);
    assert!(std::mem::align_of::<Entry>() == 8);
};

// Only primitive leaves and literal recipes can be shared. Each edge
// creates a new JS object on observation, including identical siblings.
#[derive(Clone)]
pub(crate) enum Literal {
    Primitive(Value),
    Text(usize),
    Array(Rc<Props>),
    // A JSON array can itself contain objects. Only share its recipe.
    List(Rc<[Literal]>),
    Object(Rc<LiteralObject>),
}

pub(crate) struct LiteralObject {
    pub shape: u32,
    pub fields: Vec<(Rc<str>, Literal)>,
    pub nodes: usize,
    pub observed: Rc<std::cell::Cell<usize>>,
    pub depth: u32,
}

pub(crate) trait RecordGraph: std::any::Any {
    fn visit(&self, edge: &mut dyn FnMut(&Gc));
    fn roots(&self) -> Vec<Value>;
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any;
}
struct DeferredGraph {
    keys: Vec<Rc<str>>,
    graph: std::cell::RefCell<Option<Box<dyn RecordGraph>>>,
    ready: OnceCell<Vec<Entry>>,
}
impl DeferredGraph {
    fn materialize(&self) -> &[Entry] {
        self.ready.get_or_init(|| {
            // Release the compact snapshot as soon as the real objects
            // take ownership of the live edges.
            let graph = self.graph.take().expect("unresolved graph");
            let values = graph.roots();
            assert_eq!(self.keys.len(), values.len());
            self.keys
                .iter()
                .cloned()
                .zip(values.into_iter().map(Property::plain))
                .collect()
        })
    }
}

struct Pending {
    template: Rc<LiteralObject>,
    object_proto: Gc,
    array_proto: Gc,
    ready: OnceCell<Vec<Entry>>,
    strings: Rc<Strings>,
}

// An unobserved ordinary function owns no prototype cycle. The weak
// backlink becomes a real constructor property on first observation.
#[cfg(target_arch = "x86_64")]
struct FunctionEntries {
    owner: std::rc::Weak<std::cell::RefCell<Object>>,
    function: Rc<crate::ast::Function>,
    object_proto: Gc,
    fields: FunctionFields,
    ready: OnceCell<Box<[Entry]>>,
}

// Keep the common undecorated closure allocation-free. Once a creation
// cache appends fields, keep the standard descriptors in the same
// vector, leaving the prototype placeholder untouched until observation.
#[cfg(target_arch = "x86_64")]
enum FunctionFields {
    Initial(Option<Value>),
    Extended(Vec<Entry>),
}

#[cfg(target_arch = "x86_64")]
impl FunctionEntries {
    fn len(&self) -> usize {
        match &self.fields {
            FunctionFields::Initial(_) => self.template().len(),
            FunctionFields::Extended(fields) => fields.len(),
        }
    }

    /// The initial entries, always ending with `prototype`.
    fn template(&self) -> &[Entry] {
        &self.function.fn_maps.get().unwrap().entries
    }

    fn fields(&self, capacity: usize) -> Vec<Entry> {
        match &self.fields {
            FunctionFields::Initial(name) => {
                let mut fields = Vec::with_capacity(capacity);
                fields.extend_from_slice(self.template());
                if let Some(name) = name {
                    fields[1].1.set_value(name.clone());
                }
                fields
            }
            FunctionFields::Extended(fields) => fields.clone(),
        }
    }

    fn materialize(&self) -> &[Entry] {
        self.ready.get_or_init(|| {
            let mut entries = self.fields(self.len());
            let props = Props::constructor_prototype(self.owner.upgrade().unwrap());
            let prototype =
                Object::new_with_parts(Some(self.object_proto.clone()), props, Exotic::None);
            entries[self.template().len() - 1]
                .1
                .set_value(Value::Obj(prototype));
            entries.into_boxed_slice()
        })
    }
}

impl Literal {
    pub(crate) fn instantiate_value(
        &self,
        object: &Gc,
        array: &Gc,
        strings: &Rc<Strings>,
    ) -> Value {
        match self {
            Self::Primitive(v) => v.clone(),
            Self::Text(n) => Value::Str(strings.get(*n)),
            Self::Array(t) => Value::Obj(Object::new_with_parts(
                Some(array.clone()),
                t.instantiate_array_literal(),
                Exotic::Array,
            )),
            Self::List(items) => Value::Obj(Object::new_with_parts(
                Some(array.clone()),
                Props::packed_builtin_array(
                    items
                        .iter()
                        .map(|t| t.instantiate_value(object, array, strings)),
                ),
                Exotic::Array,
            )),
            Self::Object(t) => Value::Obj(t.instantiate(object, array, strings)),
        }
    }
}

impl LiteralObject {
    pub(crate) fn instantiate(
        self: &Rc<Self>,
        object_proto: &Gc,
        array_proto: &Gc,
        strings: &Rc<Strings>,
    ) -> Gc {
        // Native entry probes always test len before accessing storage.
        // Publish zero until we have a normal writable Vec. Shared Rust
        // reads use a stable OnceCell, preserving repeated child identity.
        let mut props = Props::new();
        props.shape = self.shape;
        let pending = Pending {
            template: self.clone(),
            object_proto: object_proto.clone(),
            array_proto: array_proto.clone(),
            ready: OnceCell::new(),
            strings: strings.clone(),
        };
        #[cfg(target_arch = "x86_64")]
        {
            props.entries.storage = Storage::Pending(pending);
        }
        #[cfg(lumen_arm64)]
        {
            props.entries.deferred = Some(Box::new(Deferred::Literal(pending)));
        }
        Object::new_with_parts(Some(object_proto.clone()), props, Exotic::None)
    }
}
impl Pending {
    fn materialize(&self) -> &[Entry] {
        self.ready.get_or_init(|| {
            let count = &self.template.observed;
            count.set(count.get().saturating_add(1));
            self.template
                .fields
                .iter()
                .map(|(key, literal)| {
                    let value = literal.instantiate_value(
                        &self.object_proto,
                        &self.array_proto,
                        &self.strings,
                    );
                    (key.clone(), Property::plain(value))
                })
                .collect()
        })
    }
}

#[cfg(target_arch = "x86_64")]
impl Props {
    #[cfg(lumen_x64)]
    pub(crate) fn readable_function_fields(&self) -> bool {
        matches!(&self.entries.storage, Storage::Function(f) if f.ready.get().is_some())
    }
    pub(in crate::value) fn has_eager_entries(&self) -> bool {
        matches!(self.entries.storage, Storage::Inline(_) | Storage::Heap(_))
    }

    #[cfg(lumen_jit)]
    pub(crate) fn defer_graph(&mut self, keys: Vec<Rc<str>>, graph: Box<dyn RecordGraph>) {
        self.entries = Entries {
            len: 0,
            storage: Storage::Graph(Box::new(DeferredGraph {
                keys,
                graph: std::cell::RefCell::new(Some(graph)),
                ready: Default::default(),
            })),
        };
    }
    #[cfg(lumen_jit)]
    pub(crate) fn private_graph<T: 'static>(&mut self) -> Option<&mut T> {
        let Storage::Graph(g) = &mut self.entries.storage else {
            return None;
        };
        g.graph.get_mut().as_mut()?.as_any_mut().downcast_mut()
    }
    #[cfg(lumen_jit)]
    pub(crate) fn record_candidate(&self) -> bool {
        !self.proto_flag.get()
            && self.elems.packed_ref().is_none()
            && !matches!(self.entries.storage, Storage::Graph(_))
    }
    pub(crate) fn defer_function_properties(
        owner: &Gc,
        function: Rc<crate::ast::Function>,
        object_proto: Gc,
        name: Option<Value>,
    ) {
        let mut object = owner.borrow_mut();
        let props = &mut object.props;
        props.shape = function.fn_maps.get().unwrap().shape;
        props.entries.storage = Storage::Function(FunctionEntries {
            owner: Rc::downgrade(owner),
            function,
            object_proto,
            fields: FunctionFields::Initial(name),
            ready: OnceCell::new(),
        });
    }

    pub(super) fn pending_keys(&self) -> Option<Vec<&str>> {
        if let Storage::Graph(g) = &self.entries.storage {
            return Some(g.keys.iter().map(|k| &**k).collect());
        }
        if let Storage::Function(f) = &self.entries.storage {
            return Some(match &f.fields {
                FunctionFields::Initial(_) => f.template().iter().map(|(k, _)| &**k).collect(),
                FunctionFields::Extended(fields) => {
                    fields.iter().take(4).map(|(k, _)| &**k).collect()
                }
            });
        }
        let Storage::Pending(p) = &self.entries.storage else {
            return None;
        };
        Some(
            p.template
                .fields
                .iter()
                .take(4)
                .map(|(k, _)| &**k)
                .collect(),
        )
    }

    pub(in crate::value) fn visit_pending(&self, edge: &mut impl FnMut(&Gc)) -> bool {
        if let Storage::Graph(g) = &self.entries.storage {
            if let Some(graph) = g.graph.borrow().as_ref() {
                graph.visit(edge);
                return true;
            }
            return false;
        }
        if let Storage::Function(f) = &self.entries.storage {
            edge(&f.object_proto);
            return f.ready.get().is_none();
        }
        if let Storage::Pending(p) = &self.entries.storage {
            edge(&p.object_proto);
            edge(&p.array_proto);
            return p.ready.get().is_none();
        }
        false
    }
}

#[cfg(target_arch = "x86_64")]
impl Entries {
    /// The template fixes the final length. Choose storage once, instead
    /// of checking the storage tag and growth path on every field.
    #[inline]
    pub(super) fn from_template(&self, values: impl ExactSizeIterator<Item = Value>) -> Self {
        let len = self.len();
        assert_eq!(len, values.len(), "object-template arity");
        let mut fields = self
            .iter()
            .zip(values)
            .map(|((key, _), value)| (key.clone(), Property::plain(value)));
        let storage = match len {
            0 => Storage::Inline([const { MaybeUninit::uninit() }; N]),
            1 => Storage::Inline([
                MaybeUninit::new(fields.next().unwrap()),
                MaybeUninit::uninit(),
            ]),
            2 => {
                let first = fields.next().unwrap();
                let second = fields.next().unwrap();
                Storage::Inline([MaybeUninit::new(first), MaybeUninit::new(second)])
            }
            _ => Storage::Heap(fields.collect()),
        };
        Self { len, storage }
    }

    pub(super) fn with_capacity(n: usize) -> Self {
        let storage = if n <= N {
            Storage::Inline([const { MaybeUninit::uninit() }; N])
        } else {
            Storage::Heap(Vec::with_capacity(n))
        };
        Self { len: 0, storage }
    }

    #[inline]
    pub(super) fn len(&self) -> usize {
        if self.len == 0 {
            if let Storage::Suffix(v) = &self.storage {
                return v.len();
            }
            if let Storage::Graph(g) = &self.storage {
                return g.keys.len();
            }
            if let Storage::Function(f) = &self.storage {
                return f.len();
            }
            if let Storage::Pending(p) = &self.storage {
                return p.template.fields.len();
            }
        }
        self.len
    }

    // Keep the live suffix contiguous and drop each removed key/value immediately.
    // Like pending literals, publish zero physical length to native slot probes.
    pub(super) fn remove_front(&mut self) -> bool {
        if let Storage::Heap(v) = &mut self.storage {
            self.storage = Storage::Suffix(std::mem::take(v).into_iter());
            self.len = 0;
        }
        if let Storage::Suffix(v) = &mut self.storage {
            return v.next().is_some();
        }
        false
    }

    pub(super) fn has_drop_children(&self) -> bool {
        match &self.storage {
            Storage::Inline(_) => self.len > 0,
            Storage::Heap(v) => !v.is_empty(),
            Storage::Suffix(v) => v.len() != 0,
            Storage::Pending(_) | Storage::Graph(_) => true,
            Storage::Function(f) => f.ready.get().is_some(),
        }
    }

    #[cold]
    fn resolve(&mut self) {
        if let Storage::Suffix(v) = &mut self.storage {
            self.len = v.len();
            self.storage = Storage::Heap(v.collect());
            return;
        }
        if let Storage::Graph(g) = &mut self.storage {
            g.materialize();
            let v = g.ready.take().unwrap();
            self.len = v.len();
            self.storage = Storage::Heap(v);
        } else if let Storage::Function(f) = &mut self.storage {
            f.materialize();
            let v = f.ready.take().unwrap().into_vec();
            self.len = v.len();
            self.storage = Storage::Heap(v);
        } else if let Storage::Pending(p) = &mut self.storage {
            p.materialize();
            let v = p.ready.take().unwrap();
            self.len = v.len();
            self.storage = Storage::Heap(v);
        }
    }

    #[inline]
    pub(super) fn capacity(&self) -> usize {
        match &self.storage {
            Storage::Inline(_) => N,
            Storage::Heap(v) => v.capacity(),
            Storage::Suffix(v) => v.len(),
            Storage::Pending(p) => p.template.fields.len(),
            Storage::Function(f) => f.len(),
            Storage::Graph(g) => g.keys.len(),
        }
    }

    // Constructors usually fill a pre-sized map. Keep the common
    // append to a single storage dispatch and one bounds check.
    #[inline(always)]
    pub(super) fn push(&mut self, item: Entry) {
        match &mut self.storage {
            Storage::Inline(a) if self.len < N => {
                a[self.len].write(item);
            }
            Storage::Heap(v) => v.push(item),
            _ => return self.grow_and_push(item),
        }
        self.len += 1;
    }

    #[cold]
    fn grow_and_push(&mut self, item: Entry) {
        // Only primitive data can stay deferred: the GC and iterative drop
        // walks may skip an unobserved function's properties.
        if let Storage::Function(f) = &mut self.storage {
            if f.ready.get().is_none() && !item.1.accessor() && item.1.with_object(|_| ()).is_none()
            {
                if let FunctionFields::Initial(_) = f.fields {
                    f.fields = FunctionFields::Extended(f.fields(f.len() + 3));
                }
                if let FunctionFields::Extended(fields) = &mut f.fields {
                    fields.push(item);
                    return;
                }
            }
        }
        if matches!(
            self.storage,
            Storage::Pending(_) | Storage::Function(_) | Storage::Graph(_) | Storage::Suffix(_)
        ) {
            self.resolve();
        } else {
            self.spill(2 * N);
        }
        let Storage::Heap(v) = &mut self.storage else {
            unreachable!()
        };
        v.push(item);
        self.len += 1;
    }

    pub(super) fn pop(&mut self) -> Option<Entry> {
        if matches!(
            self.storage,
            Storage::Pending(_) | Storage::Function(_) | Storage::Graph(_) | Storage::Suffix(_)
        ) {
            self.resolve();
        }
        if self.len == 0 {
            return None;
        }
        self.len -= 1;
        match &mut self.storage {
            Storage::Inline(a) => Some(unsafe { a[self.len].assume_init_read() }),
            Storage::Heap(v) => v.pop(),
            Storage::Pending(_) | Storage::Function(_) | Storage::Graph(_) | Storage::Suffix(_) => {
                unreachable!()
            }
        }
    }

    pub(super) fn reserve_exact(&mut self, extra: usize) {
        if matches!(
            self.storage,
            Storage::Pending(_) | Storage::Function(_) | Storage::Graph(_) | Storage::Suffix(_)
        ) {
            self.resolve();
        }
        if let Storage::Heap(v) = &mut self.storage {
            v.reserve_exact(extra);
            return;
        }
        let capacity = self
            .len
            .checked_add(extra)
            .expect("entry capacity overflow");
        if capacity > N {
            self.spill(capacity);
        }
    }

    #[cold]
    fn spill(&mut self, capacity: usize) {
        let mut v = Vec::with_capacity(capacity);
        // No operation after the move can panic. MaybeUninit does
        // not drop the transferred entries on replacing Storage.
        unsafe {
            ptr::copy_nonoverlapping(self.as_ptr(), v.as_mut_ptr(), self.len);
            v.set_len(self.len);
        }
        self.storage = Storage::Heap(v);
    }

    pub(super) fn clear(&mut self) {
        if matches!(
            self.storage,
            Storage::Pending(_) | Storage::Function(_) | Storage::Graph(_) | Storage::Suffix(_)
        ) {
            *self = Self::with_capacity(0);
            return;
        }
        while let Some(item) = self.pop() {
            drop(item);
        }
    }

    pub(super) fn remove(&mut self, index: usize) -> Entry {
        if matches!(
            self.storage,
            Storage::Pending(_) | Storage::Function(_) | Storage::Graph(_) | Storage::Suffix(_)
        ) {
            self.resolve();
        }
        assert!(index < self.len);
        let removed = match &mut self.storage {
            Storage::Heap(v) => v.remove(index),
            Storage::Pending(_) | Storage::Function(_) | Storage::Graph(_) | Storage::Suffix(_) => {
                unreachable!()
            }
            Storage::Inline(a) => {
                let old = unsafe { a[index].assume_init_read() };
                a[index..self.len].rotate_left(1);
                old
            }
        };
        self.len -= 1;
        removed
    }

    pub(super) fn retain(&mut self, mut keep: impl FnMut(&Entry) -> bool) {
        if matches!(
            self.storage,
            Storage::Pending(_) | Storage::Function(_) | Storage::Graph(_) | Storage::Suffix(_)
        ) {
            self.resolve();
        }
        if let Storage::Heap(v) = &mut self.storage {
            // Publish a conservative length even during unwinding.
            self.len = 0;
            v.retain(keep);
            self.len = v.len();
        } else {
            let mut i = 0;
            while i < self.len {
                if keep(&self[i]) {
                    i += 1;
                } else {
                    self.remove(i);
                }
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
impl Clone for Entries {
    fn clone(&self) -> Self {
        let mut copy = Self::with_capacity(self.len());
        for item in self.iter() {
            copy.push(item.clone());
        }
        copy
    }
}

#[cfg(target_arch = "x86_64")]
impl Deref for Entries {
    type Target = [Entry];
    #[inline]
    fn deref(&self) -> &Self::Target {
        match &self.storage {
            Storage::Inline(a) => unsafe { slice::from_raw_parts(a.as_ptr().cast(), self.len) },
            Storage::Heap(v) => v,
            Storage::Suffix(v) => v.as_slice(),
            Storage::Pending(p) => p.materialize(),
            Storage::Function(f) => f.materialize(),
            Storage::Graph(g) => g.materialize(),
        }
    }
}
#[cfg(target_arch = "x86_64")]
impl DerefMut for Entries {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        if matches!(
            self.storage,
            Storage::Pending(_) | Storage::Function(_) | Storage::Graph(_) | Storage::Suffix(_)
        ) {
            self.resolve();
        }
        match &mut self.storage {
            Storage::Inline(a) => unsafe {
                slice::from_raw_parts_mut(a.as_mut_ptr().cast(), self.len)
            },
            Storage::Heap(v) => v,
            Storage::Pending(_) | Storage::Function(_) | Storage::Graph(_) | Storage::Suffix(_) => {
                unreachable!()
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
impl Drop for Entries {
    fn drop(&mut self) {
        if let Storage::Inline(a) = &mut self.storage {
            unsafe {
                ptr::drop_in_place(ptr::slice_from_raw_parts_mut(
                    a.as_mut_ptr().cast::<Entry>(),
                    self.len,
                ));
            }
        }
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::*;
    use crate::value::Value;

    #[test]
    fn cached_primitive_appends_keep_function_prototype_deferred() {
        let mut engine = crate::Engine::new();
        engine
            .eval(
                "function make(x) { return function() { return x; }; } var f = make(1);",
                false,
            )
            .unwrap();
        let env = engine.interp.global_env.clone();
        let Ok(Value::Obj(f)) = engine.interp.get_var("f", &env) else {
            panic!("missing closure");
        };
        let mut object = f.borrow_mut();
        let props = &mut object.props;
        for key in ["first", "second"] {
            let (key, shape) = super::super::shapes::named_transition(props.shape, key);
            props.append_new(key, Property::plain(Value::Num(42.0)), shape);
        }
        assert_eq!(props.entries.len(), 7);
        assert!(matches!(&props.entries.storage, Storage::Function(f) if f.ready.get().is_none()));
        assert!(matches!(
            props.get("second").unwrap().value(),
            Value::Num(42.0)
        ));
        assert!(matches!(
            props.get("prototype").unwrap().value(),
            Value::Obj(_)
        ));
    }

    #[test]
    fn moves_clones_spills_and_removals_balance_ownership() {
        let name: Rc<str> = Rc::from("key");
        let item = || (name.clone(), Property::plain(Value::Num(1.0)));
        let mut map = Entries::with_capacity(0);
        map.push(item());
        map.push(item());
        assert!(matches!(map.storage, Storage::Inline(_)));
        let mut copy = map.clone();
        assert_eq!(Rc::strong_count(&name), 5);
        map.remove(0);
        map.push(item());
        map.push(item());
        assert!(matches!(map.storage, Storage::Heap(_)));
        map.pop();
        assert_eq!(map.len(), 2);
        copy.retain(|_| false);
        assert_eq!(Rc::strong_count(&name), 3);
        copy.push(item());
        map.clear();
        assert_eq!(Rc::strong_count(&name), 2);
        drop(copy);
        assert_eq!(Rc::strong_count(&name), 1);
    }

    #[test]
    fn storage_displacements_match_machine_code() {
        for n in [0, N, N + 1, 32] {
            let map = Entries::with_capacity(n);
            let tag = std::ptr::addr_of!(map.storage).cast::<u8>();
            let payload = match &map.storage {
                Storage::Inline(a) => std::ptr::from_ref(a).cast::<u8>(),
                Storage::Heap(v) => std::ptr::from_ref(v).cast::<u8>(),
                Storage::Pending(_)
                | Storage::Function(_)
                | Storage::Graph(_)
                | Storage::Suffix(_) => unreachable!(),
            };
            assert_eq!(tag.wrapping_add(8), payload);
            assert_eq!(unsafe { *tag }, u8::from(n > N));
        }
    }
}

// ARM64 templates probe the Vec fields directly. Keep the authoritative
// Vec first and empty (including capacity) until a deferred map is resolved.
// This forces both native reads and appends through the checked path.
#[cfg(lumen_arm64)]
#[repr(C)]
pub(in crate::value) struct ArmEntries {
    items: Vec<Entry>,
    deferred: Option<Box<Deferred>>,
}
#[cfg(lumen_arm64)]
enum Deferred {
    Literal(Pending),
    Graph(DeferredGraph),
}
#[cfg(lumen_arm64)]
impl ArmEntries {
    pub(super) fn with_capacity(n: usize) -> Self {
        Self {
            items: Vec::with_capacity(n),
            deferred: None,
        }
    }
    pub(super) fn len(&self) -> usize {
        match self.deferred.as_deref() {
            None => self.items.len(),
            Some(Deferred::Literal(p)) => p.template.fields.len(),
            Some(Deferred::Graph(g)) => g.keys.len(),
        }
    }
    pub(super) fn has_drop_children(&self) -> bool {
        !self.items.is_empty() || self.deferred.is_some()
    }
    pub(super) fn clear(&mut self) {
        self.deferred = None;
        self.items.clear();
    }
}
#[cfg(lumen_arm64)]
impl Clone for ArmEntries {
    fn clone(&self) -> Self {
        self.iter().cloned().collect()
    }
}
#[cfg(lumen_arm64)]
impl FromIterator<Entry> for ArmEntries {
    fn from_iter<I: IntoIterator<Item = Entry>>(it: I) -> Self {
        Self {
            items: it.into_iter().collect(),
            deferred: None,
        }
    }
}
#[cfg(lumen_arm64)]
impl Deref for ArmEntries {
    type Target = Vec<Entry>;
    fn deref(&self) -> &Self::Target {
        match self.deferred.as_deref() {
            None => &self.items,
            Some(Deferred::Literal(p)) => {
                p.materialize();
                p.ready.get().unwrap()
            }
            Some(Deferred::Graph(g)) => {
                g.materialize();
                g.ready.get().unwrap()
            }
        }
    }
}
#[cfg(lumen_arm64)]
impl DerefMut for ArmEntries {
    fn deref_mut(&mut self) -> &mut Self::Target {
        if let Some(d) = self.deferred.take() {
            self.items = match *d {
                Deferred::Literal(p) => {
                    p.materialize();
                    p.ready.into_inner().unwrap()
                }
                Deferred::Graph(g) => {
                    g.materialize();
                    g.ready.into_inner().unwrap()
                }
            };
        }
        &mut self.items
    }
}
#[cfg(lumen_arm64)]
impl Props {
    pub(in crate::value) fn has_eager_entries(&self) -> bool {
        self.entries.deferred.is_none()
    }
    pub(crate) fn record_candidate(&self) -> bool {
        !self.proto_flag.get()
            && self.elems.packed_ref().is_none()
            && !matches!(self.entries.deferred.as_deref(), Some(Deferred::Graph(_)))
    }
    pub(crate) fn defer_graph(&mut self, keys: Vec<Rc<str>>, graph: Box<dyn RecordGraph>) {
        self.entries = ArmEntries {
            items: Vec::new(),
            deferred: Some(Box::new(Deferred::Graph(DeferredGraph {
                keys,
                graph: std::cell::RefCell::new(Some(graph)),
                ready: Default::default(),
            }))),
        };
    }
    pub(crate) fn private_graph<T: 'static>(&mut self) -> Option<&mut T> {
        let Deferred::Graph(g) = self.entries.deferred.as_deref_mut()? else {
            return None;
        };
        g.graph.get_mut().as_mut()?.as_any_mut().downcast_mut()
    }
    pub(super) fn pending_keys(&self) -> Option<Vec<&str>> {
        Some(match self.entries.deferred.as_deref()? {
            Deferred::Graph(g) => g.keys.iter().map(|k| &**k).collect(),
            Deferred::Literal(p) => p
                .template
                .fields
                .iter()
                .take(4)
                .map(|(k, _)| &**k)
                .collect(),
        })
    }
    pub(in crate::value) fn visit_pending(&self, edge: &mut impl FnMut(&Gc)) -> bool {
        match self.entries.deferred.as_deref() {
            Some(Deferred::Graph(g)) => {
                if let Some(graph) = g.graph.borrow().as_ref() {
                    graph.visit(edge);
                    return true;
                }
            }
            Some(Deferred::Literal(p)) => {
                edge(&p.object_proto);
                edge(&p.array_proto);
                return p.ready.get().is_none();
            }
            _ => {}
        }
        false
    }
}
