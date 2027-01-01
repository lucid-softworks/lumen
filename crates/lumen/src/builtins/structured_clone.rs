//! In-realm structured clone. Keep graph depth off the native stack. Each
//! step creates a shell and schedules its children in observable read order.
use super::*;
use collection_data::{CollectionData, CollectionKind};

enum Work {
    Properties(Value, Gc, std::vec::IntoIter<Value>),
    Collection(usize, Value, usize),
    MapValue(Value, Value, Value),
    Cause(Value, Value),
}

struct Cloner<'a> {
    i: &'a mut Interp,
    excluded: usize,
    exception: Value,
    copy_error: Value,
    // Keep sources alive even if a getter deletes the last JS reference.
    // Otherwise the allocator could reuse their addresses during this call.
    seen: crate::fasthash::FastMap<usize, (Gc, Value)>,
    work: Vec<Work>,
}

impl Interp {
    /// Clone a graph using the web realm's private WeakSet of excluded
    /// objects, DOMException constructor and error reconstruction hook.
    pub fn structured_clone(
        &mut self,
        value: Value,
        excluded: &Value,
        exception: Value,
        copy_error: Value,
        transfers: &Value,
    ) -> Result<Value, Value> {
        let excluded = coll_ptr_kind(self, excluded, Some("WeakSet"))?;
        let mut graph = Cloner {
            i: self,
            excluded,
            exception,
            copy_error,
            seen: Default::default(),
            work: Vec::new(),
        };
        let buffers = graph.transfer_list(transfers)?;
        let result = graph.copy(value)?;
        while let Some(step) = graph.work.pop() {
            graph.visit(step)?;
        }
        // Getters may detach a later entry. Commit only after every entry
        // passes a second check, with no intervening JS or allocation.
        if buffers
            .iter()
            .any(|ptr| !graph.i.array_buffers.contains_key(ptr))
        {
            return graph.reject("Invalid transferable");
        }
        for ptr in buffers {
            graph.i.array_buffers.remove(&ptr);
        }
        Ok(result)
    }
}

impl Cloner<'_> {
    fn transfer_list(&mut self, transfers: &Value) -> Result<Vec<usize>, Value> {
        if matches!(transfers, Value::Undefined) {
            return Ok(Vec::new());
        }
        let set = coll_ptr_kind(self.i, transfers, Some("Set"))?;
        let buffers = self.i.map_data[&set]
            .iter()
            .map(|(value, _)| {
                let ptr = map_ptr(value)?;
                (self.i.is_array_buffer(value)
                    && self.i.array_buffers.contains_key(&ptr)
                    && !self.i.array_buffers.is_host_owned(ptr)
                    && !self.i.immutable_buffers.contains(&ptr))
                .then_some(ptr)
            })
            .collect::<Option<Vec<_>>>();
        match buffers {
            Some(buffers) => Ok(buffers),
            None => self.reject("Invalid transferable"),
        }
    }

    fn reject<T>(&mut self, message: &'static str) -> Result<T, Value> {
        Err(self.i.construct_value(
            self.exception.clone(),
            &[Value::str(message), Value::str("DataCloneError")],
        )?)
    }

    fn visit(&mut self, step: Work) -> Result<(), Value> {
        match step {
            Work::Properties(source, target, mut keys) => {
                // Snapshot names, but recheck ownership and read each value
                // only after all preceding getters and descendants have run.
                for key in keys.by_ref() {
                    let Value::Str(name) = key else { continue };
                    let Some(prop) = own_property_record(self.i, source.as_obj().unwrap(), &name)?
                    else {
                        continue;
                    };
                    let value = if prop.accessor() {
                        self.i.member_get(&source, &name)?
                    } else {
                        prop.value()
                    };
                    if keys.len() != 0 {
                        self.work
                            .push(Work::Properties(source, target.clone(), keys));
                    }
                    let child = self.copy(value)?;
                    // Fresh targets need own data properties even for __proto__
                    // or indices shadowed by inherited setters.
                    set_data(&target, &name, child);
                    break;
                }
            }
            Work::Collection(ptr, target, mut cursor) => {
                let data = &self.i.map_data[&ptr];
                if let Some((key, value)) = data.next(&mut cursor).cloned() {
                    let map = data.kind() == CollectionKind::Map;
                    self.work
                        .push(Work::Collection(ptr, target.clone(), cursor));
                    if map {
                        let next = self.work.len();
                        let key = self.copy(key)?;
                        self.work.insert(next, Work::MapValue(target, key, value));
                    } else {
                        let key = self.copy(key)?;
                        collection_insert::set_add_owned(self.i, &target, key)?;
                    }
                }
            }
            Work::MapValue(target, key, value) => {
                let value = self.copy(value)?;
                collection_insert::map_set_owned(self.i, &target, key, value)?;
            }
            Work::Cause(target, cause) => {
                let desc = PartialDesc {
                    value: Some(self.copy(cause)?),
                    writable: Some(true),
                    configurable: Some(true),
                    enumerable: Some(false),
                    ..Default::default()
                };
                if !ab(define_property_input(
                    self.i,
                    &target,
                    "cause",
                    DescriptorInput::Internal(&desc),
                ))? {
                    return Err(self.i.make_error("TypeError", "Cannot define error cause"));
                }
            }
        }
        Ok(())
    }

    fn copy(&mut self, value: Value) -> Result<Value, Value> {
        let Value::Obj(source) = &value else {
            return if matches!(value, Value::Sym(_)) {
                self.reject("value could not be cloned")
            } else {
                Ok(value)
            };
        };
        let ptr = Rc::as_ptr(source) as usize;
        if let Some((_, copy)) = self.seen.get(&ptr) {
            return Ok(copy.clone());
        }
        if value.is_callable()
            || self.i.is_proxy_value(&value)
            || self.i.map_data[&self.excluded].contains(&value)
        {
            return self.reject("Platform object cannot be cloned");
        }
        let copy = self.shell(&value, source, ptr)?;
        self.seen.insert(ptr, (source.clone(), copy.clone()));
        Ok(copy)
    }

    fn shell(&mut self, value: &Value, source: &Gc, ptr: usize) -> Result<Value, Value> {
        let i = &mut *self.i;
        if let Some(data) = i.map_data.get(&ptr) {
            if data.is_weak() {
                return self.reject("Platform object cannot be cloned");
            }
            let kind = data.kind();
            let obj = Object::new(i.extra_protos.get(kind.name()).cloned());
            i.gc_pin(&obj);
            i.map_data
                .insert(Rc::as_ptr(&obj) as usize, CollectionData::new(kind));
            let target = Value::Obj(obj);
            self.work.push(Work::Collection(ptr, target.clone(), 0));
            return Ok(target);
        }
        if let Some(re) = i.regexps.get(&ptr).cloned() {
            return ab(i.make_regexp_compiled(re));
        }
        if let Some(mut info) = ta_info(i, source) {
            if i.ta_len(&info).is_none() {
                return self.reject("Invalid typed array");
            }
            let buffer = view_buffer(i, ptr);
            let buffer = self.copy(buffer)?;
            info.buffer = map_ptr(&buffer).unwrap();
            let proto = self.i.extra_protos.get(info.kind.name()).cloned();
            return Ok(typedarray::new_view(
                self.i,
                proto,
                info,
                buffer.as_obj().unwrap().clone(),
                None,
            ));
        }
        if let Some(primitive) = i.boxed_primitive(value) {
            if matches!(primitive, Value::Sym(_)) {
                return self.reject("value could not be cloned");
            }
            return Ok(box_primitive(i, primitive));
        }
        // Drop the object borrow before running any JS (including constructors).
        let obj = source.borrow();
        match &obj.exotic {
            Exotic::Promise(_) => {
                drop(obj);
                self.reject("a Promise cannot be cloned")
            }
            Exotic::Date(ms) => {
                let date = Object::new(i.extra_protos.get("Date").cloned());
                date.borrow_mut().exotic = Exotic::Date(*ms);
                Ok(Value::Obj(date))
            }
            Exotic::ArrayBuffer { .. } => {
                let Some(bytes) = i.array_buffers.get(&ptr) else {
                    drop(obj);
                    return self.reject("Detached ArrayBuffer");
                };
                let (target, _) = typedarray::make_array_buffer_with_bytes(i, bytes.to_vec());
                target.as_obj().unwrap().borrow_mut().exotic = obj.exotic.clone();
                Ok(target)
            }
            Exotic::SharedArrayBuffer { .. } => {
                drop(obj);
                let Some(handle) = i.shared_buffer_handle(value) else {
                    return self.reject("Invalid SharedArrayBuffer");
                };
                Ok(i.make_shared_buffer(handle))
            }
            Exotic::DataView(buffer) => {
                let buffer = Value::Obj(buffer.clone());
                drop(obj);
                let (bp, offset, len, track) = i.data_views[&ptr];
                if dataview::dv_view_len(i, bp, offset, len, track).is_none() {
                    return self.reject("Invalid DataView");
                }
                let buffer = self.copy(buffer)?;
                let view = Object::new(self.i.extra_protos.get("DataView").cloned());
                self.i.gc_pin(&view);
                self.i.data_views.insert(
                    Rc::as_ptr(&view) as usize,
                    (map_ptr(&buffer).unwrap(), offset, len, track),
                );
                view.borrow_mut().exotic = Exotic::DataView(buffer.as_obj().unwrap().clone());
                Ok(Value::Obj(view))
            }
            Exotic::Error(_) => {
                drop(obj);
                let target = i.invoke(
                    self.copy_error.clone(),
                    Value::Undefined,
                    std::slice::from_ref(value),
                )?;
                if let Some(cause) =
                    own_property_record(i, source, "cause")?.filter(|p| !p.accessor())
                {
                    self.work.push(Work::Cause(target.clone(), cause.value()));
                }
                Ok(target)
            }
            _ => {
                let array = matches!(obj.exotic, Exotic::Array);
                drop(obj);
                let target = if array {
                    let len = i.member_get(value, "length")?.as_num_opt().unwrap() as usize;
                    make_sparse_array(i, len)?
                } else {
                    Value::Obj(i.new_object())
                };
                let keys = i.enumerable_own_keys(value)?;
                if !keys.is_empty() {
                    self.work.push(Work::Properties(
                        value.clone(),
                        target.as_obj().unwrap().clone(),
                        keys.into_iter(),
                    ));
                }
                Ok(target)
            }
        }
    }
}
