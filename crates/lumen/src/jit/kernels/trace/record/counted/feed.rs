//! Per-iteration inputs and staged outputs for counted traces. Rows must be
//! disjoint and accessed through a single dense integer-keyed Map. Buffer
//! offsets are disjoint between iterations, and all reads precede stores.
use super::*;
use crate::{builtins::collection_data::CollectionKind, lstr::LStr, value::TaKind};

#[derive(Default)]
pub(in crate::jit::kernels::trace::record) struct Plan {
    pub(in crate::jit::kernels::trace::record) buffer: Option<Rc<str>>,
    pub(in crate::jit::kernels::trace::record) row_slot: Option<usize>,
    pub(in crate::jit::kernels::trace::record) temps: Vec<(usize, usize)>,
    pub(super) counter: usize,
    pub(super) independent: bool,
    map: Option<usize>,
    key: Option<Rc<str>>,
    table: Option<usize>,
    fields: Vec<(Rc<str>, usize)>,
    inputs: Vec<(Rc<str>, usize)>,
    store: Option<(Rc<str>, usize)>,
    stride: Option<usize>,
    loads: Vec<(usize, usize)>,
    stores: Vec<(usize, usize)>,
}

impl Record<'_> {
    pub(in crate::jit::kernels::trace::record) fn map_row(
        &mut self,
        recv: V,
        k: usize,
    ) -> Option<V> {
        let feed = &mut self.body.as_mut()?.feed;
        let map = recv.obj()?;
        if k != feed.counter || feed.map.replace(map).is_some() {
            return None;
        }
        Some(V::Row)
    }
    pub(in crate::jit::kernels::trace::record) fn stream_field(
        &mut self,
        v: V,
        key: &str,
    ) -> Option<V> {
        if matches!(key, "__proto__" | "arguments" | "caller")
            || Interp::is_sym_key(key)
            || Interp::is_private_key(key)
            || crate::value::canonical_index(key).is_some()
        {
            return None;
        }
        let feed = &self.body.as_ref()?.feed;
        if v == V::Row {
            if let Some((_, n)) = feed.store.as_ref().filter(|(k, _)| k.as_ref() == key) {
                return Some(V::Num(*n));
            }
            let map = &self.objects[feed.map?];
            let data = self.i.map_data.get(&(Rc::as_ptr(map) as usize))?;
            let row = data
                .lookup(&Value::Num(self.values[feed.counter]))?
                .as_obj()?
                .try_borrow()
                .ok()?;
            let prop = row.props.get(key)?;
            if prop.accessor() {
                return None;
            }
            if prop.is_string() {
                let feed = &mut self.body.as_mut()?.feed;
                if feed.key.as_ref().is_some_and(|k| k.as_ref() != key) {
                    return None;
                }
                feed.key = Some(Rc::from(key));
                return Some(V::Key);
            }
            prop.value().as_num_opt()?;
        }
        let node = self.push(Node::Input, 0.);
        let feed = &mut self.body.as_mut()?.feed;
        let fields = if v == V::Table {
            &mut feed.fields
        } else {
            &mut feed.inputs
        };
        if fields.len() >= 8 {
            return None;
        }
        fields.push((Rc::from(key), node));
        Some(V::Num(node))
    }
    pub(in crate::jit::kernels::trace::record) fn stream_store(
        &mut self,
        key: &str,
        x: V,
    ) -> Option<()> {
        let feed = &mut self.body.as_mut()?.feed;
        if feed.store.is_some() || !feed.inputs.iter().any(|(k, _)| k.as_ref() == key) {
            return None;
        }
        feed.store = Some((Rc::from(key), x.num()?));
        Some(())
    }
    pub(in crate::jit::kernels::trace::record) fn stream_read(&mut self, v: V, k: V) -> Option<V> {
        if v == V::Buffer {
            return self.buffer_access(k.num()?, None);
        }
        let feed = &mut self.body.as_mut()?.feed;
        if k != V::Key || feed.table.replace(v.obj()?).is_some() {
            return None;
        }
        Some(V::Table)
    }
    pub(in crate::jit::kernels::trace::record) fn buffer_access(
        &mut self,
        index: usize,
        store: Option<usize>,
    ) -> Option<V> {
        let counter = self.body.as_ref()?.feed.counter;
        let (base, offset) = match self.nodes[index] {
            Node::Calc(Math::Add, base, k)
                if self.fixed(k) && self.values[k] == self.values[k] as u8 as f64 =>
            {
                (base, self.values[k] as usize)
            }
            _ => (index, 0),
        };
        let stride = match self.nodes[base] {
            Node::Calc(Math::Mul, j, k)
                if j == counter
                    && (self.fixed(k) || self.captured.values().any(|v| *v == V::Num(k))) =>
            {
                k
            }
            _ if base == counter => self.constant(1.),
            _ => return None,
        };
        let n = if let Some(n) = store {
            n
        } else {
            self.push(Node::Input, 0.)
        };
        let feed = &mut self.body.as_mut()?.feed;
        if feed.stride.replace(stride).is_some_and(|old| old != stride)
            || feed.loads.len() + feed.stores.len() >= 64
        {
            return None;
        }
        if store.is_some() {
            feed.stores.push((offset, n));
        } else if feed.stores.is_empty() {
            feed.loads.push((offset, n));
        } else {
            return None;
        }
        Some(V::Num(n))
    }
}

fn number(b: &Object, key: &str) -> Option<f64> {
    let p = b.props.get(key)?;
    if p.accessor() {
        return None;
    }
    p.value().as_num_opt()
}

struct TableRow {
    key: LStr,
    values: [f64; 8],
    previous: Option<usize>,
}
impl Plan {
    pub(super) fn stores(&self) -> impl Iterator<Item = usize> + Clone + '_ {
        self.stores
            .iter()
            .map(|&(_, k)| k)
            .chain(self.store.iter().map(|(_, k)| *k))
    }
    pub(super) fn roots(&self) -> impl Iterator<Item = usize> + '_ {
        self.stores().chain(self.temps.iter().map(|&(_, k)| k))
    }
    pub(super) fn conflicts(&self, j: usize) -> bool {
        self.table == Some(j)
    }
    pub(super) fn projectable(&self) -> bool {
        self.key.is_some() && self.table.is_some() && self.store.is_some() && self.inputs.len() == 1
    }
    pub(super) fn active(&self) -> bool {
        self.map.is_some() || self.buffer.is_some()
    }
    fn table_row(&self, i: &Interp, objects: &[Gc], key: LStr) -> Option<TableRow> {
        if key.as_str() == "__proto__" || Interp::is_private_key(&key) || Interp::is_sym_key(&key) {
            return None;
        }
        let b = objects[self.table?].try_borrow().ok()?;
        let p = b.props.get(&key)?;
        if p.accessor() {
            return None;
        }
        let Value::Obj(o) = p.value() else {
            return None;
        };
        if !plain(i, &o) || objects.iter().any(|other| Rc::ptr_eq(&o, other)) {
            return None;
        }
        let b = o.try_borrow().ok()?;
        let mut values = [0.; 8];
        for ((name, _), x) in self.fields.iter().zip(&mut values) {
            *x = number(&b, name)?;
        }
        Some(TableRow {
            key,
            values,
            previous: None,
        })
    }

    fn load_record(&self, base: Option<*mut u8>, stride: usize, j: usize, data: &mut [f64]) {
        if let Some(base) = base {
            for &(offset, k) in &self.loads {
                // SAFETY: checked private F32 range, offset < stride.
                data[k] =
                    unsafe { base.cast::<f32>().add(j * stride + offset).read_unaligned() } as f64;
            }
        }
    }

    fn run_columns(
        &self,
        c: &crate::builtins::collection_data::columns::Columns,
        table: &mut [TableRow],
        input: usize,
        store: usize,
        base: Option<*mut u8>,
        stride: usize,
        data: &mut [f64],
        mut batch: Option<&mut emit::batch::Batch>,
        output: &mut Vec<f32>,
        step: &mut impl FnMut(&mut [f64], usize) -> Option<()>,
    ) -> Option<Vec<f64>> {
        let count = c.values.len();
        let mut numbers = Vec::with_capacity(count);
        let mut misses = 0;
        let mut j = 0;
        while j < count {
            // Repeated rows can share work. Switch to packed math once
            // enough misses show the records differ, in either input.
            if misses >= 32 && j + 4 <= count {
                if let Some(batch) = batch.take() {
                    for (dst, &x) in batch.data.iter_mut().zip(data.iter()) {
                        *dst = [x; 4];
                    }
                    while j + 4 <= count {
                        batch.data[input].copy_from_slice(&c.values[j..j + 4]);
                        for (f, (_, k)) in self.fields.iter().enumerate() {
                            batch.data[*k] =
                                std::array::from_fn(|l| table[c.indices[j + l] as usize].values[f]);
                        }
                        if let Some(base) = base {
                            for &(offset, k) in &self.loads {
                                // SAFETY: each complete group is inside the checked range.
                                batch.data[k] = std::array::from_fn(|l| unsafe {
                                    base.cast::<f32>()
                                        .add((j + l) * stride + offset)
                                        .read_unaligned() as f64
                                });
                            }
                        }
                        batch.run();
                        numbers.extend_from_slice(&batch.data[store]);
                        for lane in 0..4 {
                            for &(_, k) in &self.stores {
                                output.push(batch.data[k][lane] as f32);
                            }
                        }
                        j += 4;
                    }
                    continue;
                }
            }
            let item = &mut table[c.indices[j] as usize];
            let value = c.values[j];
            let same = |prev: usize| {
                c.values[prev].to_bits() == value.to_bits()
                    && base.is_none_or(|base| {
                        // SAFETY: the immutable input range covers both records.
                        let bytes = |n: usize| unsafe {
                            std::slice::from_raw_parts(base.add(n * stride * 4), stride * 4)
                        };
                        bytes(j) == bytes(prev)
                    })
            };
            if let Some(prev) = item.previous.filter(|&p| same(p)) {
                numbers.push(numbers[prev]);
                let width = self.stores.len();
                output.extend_from_within(prev * width..(prev + 1) * width);
            } else {
                misses += 1;
                item.previous = Some(j);
                data[input] = value;
                for ((_, k), &x) in self.fields.iter().zip(&item.values) {
                    data[*k] = x;
                }
                self.load_record(base, stride, j, data);
                step(data, j)?;
                numbers.push(data[store]);
                for &(_, k) in &self.stores {
                    output.push(data[k] as f32);
                }
            }
            j += 1;
        }
        Some(numbers)
    }

    // Every potentially failing operation must precede publication.
    pub(super) fn run(
        &self,
        i: &mut Interp,
        scope: &RefCell<Scope>,
        objects: &[Gc],
        slots: &mut [Value],
        data: &mut [f64],
        trips: usize,
        batch: Option<&mut emit::batch::Batch>,
        mut step: impl FnMut(&mut [f64], usize) -> Option<()>,
    ) -> Option<()> {
        let start = data[self.counter] as usize;
        let mut rows = Vec::<(&Gc, f64)>::new();
        let mut table = Vec::<TableRow>::new();
        let mut output = Vec::<f32>::new();
        let mut stride = 0;
        let mut buffer = None;
        if let Some(name) = &self.buffer {
            let Value::Obj(o) = output::resolve(i, scope, name)? else {
                return None;
            };
            let scale = data[self.stride?];
            stride = scale as usize;
            if !(1..=256).contains(&stride)
                || stride as f64 != scale
                || self
                    .loads
                    .iter()
                    .chain(&self.stores)
                    .any(|&(k, _)| k >= stride)
                || trips * stride > 4 * 1024 * 1024
            {
                return None;
            }
            let (ptr, kind) =
                i.typed_loop_range(&o, start * stride, trips * stride, !self.stores.is_empty())?;
            if !matches!(kind, TaKind::F32) {
                return None;
            }
            buffer = Some((o, ptr));
            if !self.stores.is_empty() {
                output.reserve(trips * self.stores.len());
            }
        }
        let map = if let Some(j) = self.map {
            let m = i.map_data.get(&(Rc::as_ptr(&objects[j]) as usize))?;
            if m.kind() != CollectionKind::Map || trips > 65536 {
                return None;
            }
            Some(m)
        } else {
            None
        };
        // Keep the potentially escaping final row in the object model. The
        // prefix is private until the final scalar step also succeeds.
        let mut projected = None;
        let mut numbers = Vec::new();
        let mut first = 0;
        let mut tail = None;
        if let (Some(m), [(name, input)], Some(key), Some((dest, store))) =
            (map, self.inputs.as_slice(), &self.key, &self.store)
        {
            if self.independent && start == 0 && name == dest && self.table.is_some() {
                // Get the tail before borrowing the projected prefix.
                tail = Some(m.dense_value(trips - 1)?.as_obj()?);
                if let Some(c) = m.columns(trips - 1, name, Some(key), true) {
                    for k in &c.keys {
                        table.push(self.table_row(i, objects, k.clone())?);
                    }
                    first = trips - 1;
                    numbers = self.run_columns(
                        &c,
                        &mut table,
                        *input,
                        *store,
                        buffer.as_ref().map(|&(_, p)| p),
                        stride,
                        data,
                        batch,
                        &mut output,
                        &mut step,
                    )?;
                    projected = Some(c);
                    table.clear();
                }
            }
        }
        if map.is_some() {
            rows.reserve(trips - first);
        }
        // Learn the first record's own layout for this invocation. Recheck
        // the shape and each descriptor on every subsequent record.
        let mut shape = 0;
        let mut input_slots = [0; 8];
        let mut key_slot = 0;
        let mut write_slot = None;
        for j in first..trips {
            if j != 0 {
                data[self.counter] = (start + j) as f64;
            }
            if let Some(m) = map {
                let row = match tail {
                    Some(row) if j + 1 == trips => row,
                    _ => m.dense_value(start + j)?.as_obj()?,
                };
                // A sole owner excludes aliases with other rows, captured
                // objects, prototypes, and any lookup table or method.
                if Rc::strong_count(row) != 1 {
                    return None;
                }
                let b = row.try_borrow().ok()?;
                if !b.ic_plain.get()
                    || !matches!(b.exotic, Exotic::None)
                    || !matches!(b.call, Callable::None)
                {
                    return None;
                }
                if j == first {
                    shape = b.props.shape();
                    for ((key, _), slot) in self.inputs.iter().zip(&mut input_slots) {
                        *slot = b.props.slot_of(key)?;
                    }
                    if let Some(key) = &self.key {
                        key_slot = b.props.slot_of(key)?;
                    }
                    if let Some((key, _)) = &self.store {
                        write_slot = Some(b.props.slot_of(key)?);
                    }
                } else if b.props.shape() != shape {
                    return None;
                }
                for ((_, k), slot) in self.inputs.iter().zip(input_slots) {
                    let p = &b.props.entry_at(slot)?.1;
                    let value = f64::from_bits(p.packed_bits());
                    if p.accessor() || value.is_nan() || (write_slot == Some(slot) && !p.writable())
                    {
                        return None;
                    }
                    data[*k] = value;
                }
                if self.key.is_some() {
                    let p = &b.props.entry_at(key_slot)?.1;
                    if p.accessor() || self.table.is_none() {
                        return None;
                    }
                    let item = if let Some(item) = table.iter_mut().find(|v| p.holds_string(&v.key))
                    {
                        item
                    } else {
                        if table.len() >= 16 {
                            return None;
                        }
                        let Value::Str(k) = p.value() else {
                            return None;
                        };
                        table.push(self.table_row(i, objects, k)?);
                        table.last_mut()?
                    };
                    for ((_, k), &x) in self.fields.iter().zip(&item.values) {
                        data[*k] = x;
                    }
                }
                rows.push((row, 0.));
            }
            self.load_record(buffer.as_ref().map(|&(_, p)| p), stride, j, data);
            step(data, j)?;
            if let Some((_, k)) = &self.store {
                rows.last_mut()?.1 = data[*k];
            }
            for &(_, k) in &self.stores {
                output.push(data[k] as f32);
            }
        }
        if let Some((_, base)) = buffer.filter(|_| !self.stores.is_empty()) {
            // SAFETY: same checked range, no calls or buffer mutation
            // between acquisition and commit.
            if self.stores.len() == stride
                && self.stores.iter().enumerate().all(|(i, (k, _))| i == *k)
            {
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        output.as_ptr().cast::<u8>(),
                        base,
                        output.len() * 4,
                    );
                }
            } else {
                for (j, values) in output.chunks_exact(self.stores.len()).enumerate() {
                    for (&(offset, _), x) in self.stores.iter().zip(values) {
                        unsafe {
                            base.cast::<f32>()
                                .add(j * stride + offset)
                                .write_unaligned(*x);
                        }
                    }
                }
            }
        }
        if let Some(mut c) = projected {
            c.commit(numbers);
        }
        if let Some(j) = self.row_slot {
            slots[j] = Value::Obj(rows.last().unwrap().0.clone());
        }
        if let Some(slot) = write_slot {
            for (o, x) in rows {
                o.borrow_mut()
                    .props
                    .entry_at_mut(slot)
                    .unwrap()
                    .1
                    .set_value(Value::Num(x));
            }
        }
        Some(())
    }
}
