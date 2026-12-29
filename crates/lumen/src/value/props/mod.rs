//! Named property maps and their shared dense side storage.
use crate::value::{Property, Value};
use shapes::SHAPE_EMPTY;
use std::rc::Rc;
pub(in crate::value) use storage::DenseStorage;
mod access;
mod array_builder;
mod elements;
#[cfg(any(target_arch = "x86_64", lumen_arm64))]
mod entries;
#[cfg(lumen_arm64)]
use entries::ArmEntries as Entries;
#[cfg(target_arch = "x86_64")]
use entries::Entries;
#[cfg(any(target_arch = "x86_64", lumen_arm64))]
pub(crate) use entries::{Literal, LiteralObject, RecordGraph};
#[cfg(not(any(target_arch = "x86_64", lumen_arm64)))]
type Entries = Vec<(Rc<str>, Property)>;
mod iterator_result;
mod mirror;
mod mutation;
mod shapes;
mod storage;
pub(crate) use shapes::{bump_proto_epoch, fn_key, index_key, proto_epoch, proto_epoch_ptr};
pub(in crate::value) use storage::DenseBuffers;
#[derive(Clone)]
#[cfg_attr(target_arch = "x86_64", repr(C))]
pub struct Props {
    /// Object shape (hidden class): the id encoding this map's ordered key sequence (see
    /// [`shapes::ShapeTable`]). Two `Props` share an id exactly when they added the same keys in the same
    /// order, so an inline cache that recorded (shape, slot) from one object can trust that slot
    /// on any other object of the same shape — without a key compare. Bumped to a child on
    /// new-key insert, to a fresh unique on a structural removal. Only consulted for non-exotic
    /// objects (arrays keep the key-compare path — same shape can mean different element counts).
    pub(in crate::value) shape: u32,
    /// This object serves (or once served) as some object's prototype: structural/descriptor changes
    /// bump the global [`proto_epoch`], invalidating every property-*creation* inline cache
    /// (their fill-time chain walks proved "no hop shadows this name" — see
    /// [`crate::bytecode::IC_CREATE`]). Set by the creation-IC fill walk itself, one-way.
    pub(in crate::value) proto_flag: std::cell::Cell<bool>,
    /// Raw-f64 read mirror of the dense elements. While `mirror_flags & MIRROR_OK`:
    /// `mirror.len() == elems.len()`, and for every `n`: `mirror[n]` is [`MIRROR_HOLE`] exactly
    /// when `elems[n]` names no element, else the element is a plain writable data property
    /// whose value is `Num(mirror[n])`. Element reads become one indexed load (no entry chase,
    /// no tag check), and `MIRROR_ALL_I32` lets the JIT's int loops skip the exactness guard
    /// entirely. Entries stay authoritative: fast writers dual-store through
    /// [`Props::set_index_value`]; any foreign `&mut` escape (`get_mut` /
    /// `entry_at_mut` on an index key) invalidates the mirror instead of tracking it.
    /// [`MIRROR_OK`] | [`MIRROR_ALL_I32`] | [`MIRROR_NO_HOLES`].
    pub(in crate::value) mirror_flags: u8,
    /// Some canonical-index key lives ONLY in the string-keyed map (inserted too far past the
    /// dense frontier — see `note_inserted`): `elems` coverage is no longer proof of element
    /// absence, so the dense append/pop fast paths stand down. One-way (sparse arrays are rare
    /// and stay sparse).
    pub(in crate::value) has_far: std::cell::Cell<bool>,
    /// This `Props` belongs to an `Exotic::Array` object: canonical-index key inserts skip the
    /// shape transition. Array shapes encode the *named*-key sequence only (matching
    /// `push_dense`, which never transitioned) — the get-IC only ever uses an array's shape to
    /// prove a named key's ABSENCE or with a per-hit key re-check, never for bare slot trust,
    /// so elements must not churn it: a stable shape is what lets `arr.push(..)`/`arr.length`
    /// sites cache at all.
    pub(in crate::value) elem_mode: std::cell::Cell<bool>,
    pub(in crate::value) entries: Entries,
    /// One nullable cold-sidecar pointer shared by the optional hash index, packed elements,
    /// dense slot map and numeric mirror. Ordinary small named-property objects allocate none of
    /// it. Within the sidecar, `elems[n]` is the `entries` slot of canonical-index key `n`, or
    /// `NO_SLOT`; see `note_inserted` and `get_index`.
    pub(in crate::value) elems: DenseStorage,
    /// Live hole count in `mirror` (descending array fills pad with holes and then fill them:
    /// `MIRROR_NO_HOLES` comes back when this returns to zero).
    pub(in crate::value) mirror_holes: u32,
    /// The `entries` slot of the `"prototype"` key, or `NO_SLOT` — same memo discipline as
    /// `len_slot`. Every `new` reads the constructor's `.prototype`; function objects are
    /// ordinary maps, so this skips the scan on the construct hot path.
    pub(in crate::value) proto_slot: std::cell::Cell<u32>,
    /// The `entries` slot of the `"length"` key, or `NO_SLOT`. Array `length` can't live in the
    /// inline caches (element entries occupy slots without transitioning the shape, so a shape
    /// match doesn't pin the slot) — this memo makes the every-time re-derive a direct slot read
    /// instead of a hashed key lookup. Maintained by `insert`; any slot-shifting removal resets
    /// it (`remove` re-memoizes on the next lookup via `length_slot`).
    pub(in crate::value) len_slot: std::cell::Cell<u32>,
}

/// See [`Props::mirror`]. Bit values are chosen so the masks the JIT tests (`OK|NO_HOLES` and
/// `OK|NO_HOLES|ALL_I32`) are contiguous — encodable ARM64 logical immediates.
pub(crate) const MIRROR_OK: u8 = 1;
pub(crate) const MIRROR_NO_HOLES: u8 = 2;
/// Every non-hole mirror value is an exact i32 (bit-identical through an i32 round trip, which
/// also excludes -0.0).
pub(crate) const MIRROR_ALL_I32: u8 = 4;
/// The mirror's hole sentinel: a quiet-NaN payload no arithmetic produces. A user CAN craft
/// this exact bit pattern (typed-array punning), so the write paths refuse to mirror it — it is
/// never stored as data, which is what makes reading it back as "absent" sound.
pub(crate) const MIRROR_HOLE: u64 = 0x7FF8_DEAD_0000_0001;

/// Exact-i32 (and not -0.0): the value survives an i32 round trip bit-identically.
#[inline]
pub(crate) fn f64_exact_i32(f: f64) -> bool {
    (f as i32 as f64).to_bits() == f.to_bits()
}

/// `elems` hole marker (also caps how many entries dense slots can address).
pub(super) const NO_SLOT: u32 = u32::MAX;

impl std::fmt::Debug for Props {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Props")
            .field("entries", &self.entries.len())
            .field("shape", &self.shape)
            .finish()
    }
}

impl Default for Props {
    fn default() -> Self {
        Self::new()
    }
}

impl Props {
    /// The collector temporarily owns the registry. Even diagnostic
    /// logging must not force allocations while traversing the graph.
    pub(crate) fn diagnostic_keys(&self) -> Vec<&str> {
        #[cfg(any(target_arch = "x86_64", lumen_arm64))]
        if let Some(keys) = self.pending_keys() {
            return keys;
        }
        self.iter().take(4).map(|(k, _)| &**k).collect()
    }

    // Bound constructor specialization independently of the hash index cutoff.
    pub(crate) const PLAIN_FIELD_LIMIT: usize = 8;
    pub(crate) const EMPTY_SHAPE: u32 = SHAPE_EMPTY;

    /// Speculative reads must not materialize deferred objects or closures.
    pub(crate) fn eager_storage(&self) -> bool {
        #[cfg(any(target_arch = "x86_64", lumen_arm64))]
        if !self.has_eager_entries() {
            return false;
        }
        self.elems.column.is_none()
    }

    /// Existing objects can share the fresh-object append path only if
    /// no structural notifications or secondary index updates are due.
    #[cfg(lumen_jit)]
    pub(crate) fn can_append_plain_run(&self, count: usize) -> bool {
        !self.proto_flag.get()
            && self.elems.0.is_none()
            && self.entries.len() + count <= shapes::INDEX_THRESHOLD
    }

    pub(crate) fn has_drop_children(&self) -> bool {
        if self.elems.0.is_some() {
            return true;
        }
        // Small eager records often contain only primitives. Dropping those
        // fields directly cannot recurse into another JS object. Check the
        // actual accessor storage, including partially converted descriptors.
        // Never materialize deferred entries just to discard them.
        if self.entries.len() <= 2 && self.eager_storage() {
            return self.entries.iter().any(|(_, p)| {
                p.packed.tag() == super::PACK_OBJ || p.meta & !super::PROP_FLAG_MASK != 0
            });
        }
        #[cfg(any(target_arch = "x86_64", lumen_arm64))]
        let has_entries = self.entries.has_drop_children();
        #[cfg(not(any(target_arch = "x86_64", lumen_arm64)))]
        let has_entries = !self.entries.is_empty();
        has_entries
    }

    /// Only materialized ordinary prototypes need a constructor backlink.
    /// Share the descriptor layout, never the owning function or the prototype.
    pub(crate) fn constructor_prototype(owner: crate::value::Gc) -> Props {
        thread_local! {
            static TEMPLATE: Props = {
                let mut map = Props::new();
                map.insert(fn_key(3), Property::builtin(Value::Undefined));
                map
            };
        }
        let mut props = TEMPLATE.with(Clone::clone);
        props.entries[0].1.set_value(Value::Obj(owner));
        props
    }

    pub(crate) fn new() -> Props {
        Self::with_capacity(0)
    }

    pub(crate) fn with_capacity(capacity: usize) -> Props {
        Self::with_entries(Entries::with_capacity(capacity))
    }

    pub(super) fn with_entries(entries: Entries) -> Props {
        debug_assert!(entries.is_empty());
        Props {
            entries,
            shape: SHAPE_EMPTY,
            elems: DenseStorage::default(),
            mirror_flags: MIRROR_OK | MIRROR_ALL_I32 | MIRROR_NO_HOLES,
            mirror_holes: 0,
            proto_flag: std::cell::Cell::new(false),
            has_far: std::cell::Cell::new(false),
            elem_mode: std::cell::Cell::new(false),
            proto_slot: std::cell::Cell::new(NO_SLOT),
            len_slot: std::cell::Cell::new(NO_SLOT),
        }
    }

    /// A fresh spread target can share the source shape when every key is
    /// an ordinary enumerable string and there are no observable reads.
    pub(crate) fn spread_into_empty(&self, target: &mut Props) -> bool {
        if !target.entries.is_empty()
            || target.proto_flag.get()
            || target.elems.0.is_some()
            || self.elems.0.is_some()
            || self.entries.iter().any(|(key, prop)| {
                prop.accessor()
                    || !prop.enumerable()
                    || !prop.configurable()
                    || !prop.writable()
                    || crate::interpreter::Interp::is_private_key(key)
                    || crate::interpreter::Interp::is_sym_key(key)
                    || crate::value::canonical_index(key).is_some()
            })
        {
            return false;
        }
        *target = self.instantiate_plain(self.entries.iter().map(|(_, p)| p.value()));
        true
    }

    /// Instantiate a compiler-proved plain-data object template with its final values.
    ///
    /// Cloning the whole template would clone every placeholder [`crate::value::PackedValue`] and then drop it
    /// again as the caller overwrote each slot. Object-heavy parsers do this millions of times.
    /// The key/shape and lookup sidecars are the reusable part; plain property descriptors are
    /// cheaper and safer to construct directly around the moved values.
    pub(crate) fn instantiate_plain<I>(&self, values: I) -> Props
    where
        I: ExactSizeIterator<Item = Value>,
    {
        #[cfg(target_arch = "x86_64")]
        let entries = self.entries.from_template(values);
        #[cfg(not(target_arch = "x86_64"))]
        let entries = {
            assert_eq!(values.len(), self.entries.len(), "object-template arity");
            self.entries
                .iter()
                .zip(values)
                .map(|((key, _), value)| (key.clone(), Property::plain(value)))
                .collect()
        };
        Props {
            entries,
            proto_flag: std::cell::Cell::new(false),
            shape: self.shape,
            elems: self.elems.clone(),
            mirror_flags: self.mirror_flags,
            mirror_holes: self.mirror_holes,
            has_far: std::cell::Cell::new(self.has_far.get()),
            elem_mode: std::cell::Cell::new(self.elem_mode.get()),
            proto_slot: std::cell::Cell::new(self.proto_slot.get()),
            len_slot: std::cell::Cell::new(self.len_slot.get()),
        }
    }

    /// Grow tiny property maps exactly: `Vec`'s default first allocation has room for four
    /// 40-byte entries, while one- and two-property objects dominate real heaps. Past two entries
    /// resume geometric growth so larger maps retain amortized insertion.
    #[inline]
    pub(super) fn reserve_entry(&mut self) {
        if self.entries.len() == self.entries.capacity() {
            let additional = if self.entries.len() < 2 {
                1
            } else {
                self.entries.len()
            };
            self.entries.reserve_exact(additional);
        }
    }

    /// Mark this object as a live prototype (see `proto_flag`).
    #[inline]
    pub(crate) fn mark_proto(&self) {
        self.proto_flag.set(true);
    }

    /// Descriptor changes can invalidate a creation proof without changing the object's shape.
    /// Every prototype inspected by such a proof is marked; unrelated objects cannot affect it.
    #[inline]
    pub(crate) fn note_descriptor_change(&self) {
        self.note_structural();
    }

    /// Bump the creation-IC epoch if this object is a marked prototype (called by every
    /// structural mutation).
    #[inline]
    pub(super) fn note_structural(&self) {
        if self.proto_flag.get() {
            bump_proto_epoch();
        }
    }

    /// This map's shape id — the inline cache's structural validation token (see the `shape` field).
    #[inline]
    pub(crate) fn shape(&self) -> u32 {
        self.shape
    }

    /// Final named-property count of a small ordinary instance. The construct JIT records this
    /// after a successful call so forwarding constructors whose own bytecode has no direct
    /// `this.x` stores can reserve the right capacity on later allocations.
    pub(crate) fn observed_instance_capacity(&self) -> usize {
        if self.elems.0.is_none() && self.entries.len() <= 16 {
            self.entries.len()
        } else {
            0
        }
    }
}

#[test]
fn small_records_defer_only_potentially_recursive_drops() {
    use crate::value::Object;

    let mut props = Props::new();
    props.insert_data("id", Value::Num(1.0));
    props.insert_data("label", Value::from_string("leaf".into()));
    assert!(!props.has_drop_children());

    let child = Object::new(None);
    let weak = Rc::downgrade(&child);
    props.insert_data("label", Value::Obj(child.clone()));
    assert!(props.has_drop_children());
    props.insert(
        "label",
        Property::accessor_prop(Some(Value::Obj(child)), None, true, true),
    );
    assert!(props.has_drop_children());
    drop(props);
    assert!(weak.upgrade().is_none());
}

#[test]
fn deep_records_still_drop_iteratively() {
    use crate::value::Object;

    let mut root = Object::new(None);
    let leaf = Rc::downgrade(&root);
    for _ in 0..20_000 {
        let parent = Object::new(None);
        parent
            .borrow_mut()
            .props
            .insert_data("child", Value::Obj(root));
        root = parent;
    }
    drop(root);
    assert!(leaf.upgrade().is_none());
}
