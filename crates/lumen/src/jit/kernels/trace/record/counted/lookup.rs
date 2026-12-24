//! Read-only reductions over own data fields. A missing key, getter, or
//! non-number anywhere in the range leaves even the accumulator untouched.
use super::*;
use crate::builtins::{collection_data::CollectionKind, collection_lookup};
use Op::*;

enum Rows<'a> {
    Map {
        map: u32,
        method: u32,
        field: u32,
        site: u32,
    },
    Table {
        table: u32,
        keys: u32,
        bindings: &'a [Op],
        expr: &'a [Op],
    },
}

pub(super) struct Reduction<'a> {
    rows: Rows<'a>,
    sum: usize,
}

pub(super) fn parse(body: &[Op], index: u16) -> Option<Reduction<'_>> {
    let [body @ .., Add, StoreLocal(dst)] = body else {
        return None;
    };
    if *dst == index {
        return None;
    }
    let rows = match body {
        [LoadLocal(src), LoadName(map, _), GetMethod(method, _), LoadLocal(k), CallWithThis(1, _), GetProp(field, site)]
            if k == &index && src == dst =>
        {
            Rows::Map {
                map: *map,
                method: *method,
                field: *field,
                site: *site,
            }
        }
        _ => {
            let count = body.iter().take_while(|op| matches!(op, Tdz(_))).count();
            if !(1..=8).contains(&count) {
                return None;
            }
            let [LoadName(table, _), LoadName(keys, _), LoadLocal(k), GetElem, GetElem, DestructureGuard, rest @ ..] =
                &body[count..]
            else {
                return None;
            };
            if *k != index || rest.len() < count * 3 + 3 {
                return None;
            }
            let (bindings, tail) = rest.split_at(count * 3);
            let [Pop, LoadLocal(src), expr @ ..] = tail else {
                return None;
            };
            if src != dst {
                return None;
            }
            let mut seen = 0u64;
            for (tdz, group) in body.iter().zip(bindings.as_chunks::<3>().0.iter()) {
                let (Tdz(j), [Dup, GetProp(..), StoreLocal(slot)]) = (tdz, group) else {
                    return None;
                };
                if j != slot || *j >= 64 || *j == index || j == dst || seen & (1 << j) != 0 {
                    return None;
                }
                seen |= 1 << j;
            }
            Rows::Table {
                table: *table,
                keys: *keys,
                bindings,
                expr,
            }
        }
    };
    Some(Reduction {
        rows,
        sum: *dst as usize,
    })
}

fn field_name(c: &Chunk, n: u32) -> Option<&str> {
    let key = c.jit_name(n);
    (!matches!(key, "arguments" | "caller" | "__proto__")
        && !Interp::is_private_key(key)
        && !Interp::is_sym_key(key)
        && crate::value::canonical_index(key).is_none())
    .then_some(key)
}

impl Reduction<'_> {
    pub(super) fn run(
        &self,
        i: &Interp,
        c: &Chunk,
        scope: &RefCell<Scope>,
        slots: &mut [Value],
        count: usize,
    ) -> Option<()> {
        let Value::Num(mut sum) = slots[self.sum] else {
            return None;
        };
        let obj = |n| match output::resolve(i, scope, c.jit_name(n))? {
            Value::Obj(o) if plain(i, &o) => Some(o),
            _ => None,
        };
        match self.rows {
            Rows::Map {
                map,
                method,
                field,
                site,
            } => {
                let map = obj(map)?;
                let f = lookup(i, &map, field_name(c, method)?, false, &map)?;
                let Callable::Native(fun) = f.as_obj()?.borrow().call else {
                    return None;
                };
                if collection_lookup::intrinsic(fun as usize) != collection_lookup::MAP_GET {
                    return None;
                }
                let data = i.map_data.get(&(Rc::as_ptr(&map) as usize))?;
                if data.kind() != CollectionKind::Map {
                    return None;
                }
                let key = field_name(c, field)?;
                if let Some(column) = data.columns(count, key, None, false) {
                    // Keep JS addition order, including rounding at every step.
                    for &x in &column.values {
                        sum += x;
                    }
                    slots[self.sum] = Value::Num(sum);
                    return Some(());
                }
                let ic = c.jit_cache_preferred(site)?;
                if ic.depth != 0 || ic.recv_shape == u32::MAX {
                    return None;
                }
                for n in 0..count {
                    if let Some(next) = data.dense_value(n + 16).and_then(Value::as_obj) {
                        // Bring the receiver header and inline slots into L1
                        // before the dependent loads reach this entry.
                        use std::arch::x86_64::{_mm_prefetch, _MM_HINT_T0};
                        let ptr = next.as_ptr().cast::<i8>();
                        // SAFETY: x64 guarantees SSE. Both hints are inside
                        // the live Object and do not read or change its value.
                        unsafe {
                            _mm_prefetch(ptr, _MM_HINT_T0);
                            _mm_prefetch(
                                ptr.wrapping_add(std::mem::offset_of!(Object, props) + 64),
                                _MM_HINT_T0,
                            );
                        }
                    }
                    let object = data.dense_value(n)?.as_obj()?;
                    // SAFETY: the map owns the receiver throughout this
                    // read-only reduction. No mutation, GC or JS reentry
                    // occurs while the unguarded reference is live.
                    let row = unsafe { object.try_borrow_unguarded() }.ok()?;
                    if !row.ic_plain.get()
                        || row.props.shape() != ic.recv_shape
                        || !matches!(row.exotic, Exotic::None)
                    {
                        return None;
                    }
                    // The monomorphic own-property IC proves the slot name.
                    let (_, prop) = row.props.entry_at(ic.slot as usize)?;
                    let value = f64::from_bits(prop.packed_bits());
                    // All nonnumeric packed tags lie in the NaN space.
                    if prop.accessor() || value.is_nan() {
                        return None;
                    }
                    sum += value;
                }
            }
            Rows::Table {
                table,
                keys,
                bindings,
                expr,
            } => {
                let table = obj(table)?;
                let keys = obj(keys)?;
                let keys = keys.try_borrow().ok()?;
                if !matches!(keys.exotic, Exotic::Array) {
                    return None;
                }
                let mut cache = Vec::with_capacity(8);
                let mut last = 0;
                let complete = keys.props.all_indexed_data(count, |_, prop| {
                    let hit = cache.iter().position(|(key, _, _)| prop.holds_string(key));
                    last = if let Some(k) = hit {
                        k
                    } else {
                        if cache.len() == 8 {
                            return false;
                        }
                        let Value::Str(key) = prop.value() else {
                            return false;
                        };
                        let Some((value, values)) = row(i, c, &table, &key, bindings, expr) else {
                            return false;
                        };
                        cache.push((key, value, values));
                        cache.len() - 1
                    };
                    sum += cache[last].1;
                    true
                });
                if !complete {
                    return None;
                }
                for (group, x) in bindings.as_chunks::<3>().0.iter().zip(cache[last].2) {
                    let StoreLocal(k) = group[2] else {
                        unreachable!()
                    };
                    slots[k as usize] = Value::Num(x);
                }
            }
        }
        slots[self.sum] = Value::Num(sum);
        Some(())
    }
}

fn row(
    i: &Interp,
    c: &Chunk,
    table: &Gc,
    key: &str,
    bindings: &[Op],
    expr: &[Op],
) -> Option<(f64, [f64; 8])> {
    if Interp::is_private_key(key) || Interp::is_sym_key(key) || key == "__proto__" {
        return None;
    }
    let b = table.try_borrow().ok()?;
    let prop = b.props.get(key)?;
    if prop.accessor() {
        return None;
    }
    let Value::Obj(o) = prop.value() else {
        return None;
    };
    if !plain(i, &o) {
        return None;
    }
    let b = o.try_borrow().ok()?;
    let mut values = [0.; 8];
    for (group, x) in bindings.as_chunks::<3>().0.iter().zip(&mut values) {
        let GetProp(n, _) = group[1] else { return None };
        let p = b.props.get(field_name(c, n)?)?;
        if p.accessor() {
            return None;
        }
        *x = p.value().as_num_opt()?;
    }
    let mut stack = Vec::new();
    for op in expr {
        let x = match *op {
            LoadLocal(k) => {
                values[bindings
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .position(|g| matches!(g[2],StoreLocal(j) if j==k))?]
            }
            Const(k) => c.graph_const(k).as_num_opt()?,
            Add | Sub | Mul | Div => {
                let y = stack.pop()?;
                let x = stack.pop()?;
                match op {
                    Add => x + y,
                    Sub => x - y,
                    Mul => x * y,
                    _ => x / y,
                }
            }
            _ => return None,
        };
        stack.push(x);
    }
    (stack.len() == 1).then(|| (stack[0], values))
}
