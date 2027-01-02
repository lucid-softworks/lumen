//! Native ops backing the `WebAssembly.*` JS API (see `js/wasm.js`). All wasm entities live in a
//! single [`Store`] per realm; the JS handles (Instance/Memory/Table/Global) carry integer
//! *store addresses*, so entities can be imported and shared across instances (cross-module
//! linking). Imported JS functions are called back through [`CtxHost`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use lumen_host::{Ctx, SharedBufferHandle, Value};

use crate::wasm;
use crate::wasm::exec::{Host, Imports, Store, TableSlot, Val};
use crate::wasm::parse::{Module, ValType};

#[derive(Default)]
struct WasmStore {
    next_module: u32,
    modules: HashMap<u32, Rc<Module>>,
    store: Store,
    next_host: usize,
    next_ref: usize,
    refs_since_gc: usize,
    active: usize,
}

// Native addresses are meaningful only in the realm that allocated them. Keep JS
// imports in a separate GC-traced root so a retired worker can be collected.
fn realm_store(ctx: &mut Ctx) -> Rc<RefCell<WasmStore>> {
    let global = ctx.global_this();
    ctx.realm_resource_for_host(&global).unwrap_or_else(|| {
        let store = Rc::new(RefCell::new(WasmStore::default()));
        ctx.set_realm_resource_for_host(&global, store.clone());
        store
    })
}

fn realm_registry(ctx: &mut Ctx, key: &'static str) -> Value {
    let global = ctx.global_this();
    ctx.realm_value_for_host(&global, key).unwrap_or_else(|| {
        let registry = ctx.new_object_with_proto(&Value::Null);
        ctx.set_realm_value_for_host(&global, key, registry.clone());
        registry
    })
}

// Only the active side owns the allocation. A private null-prototype registry
// roots published buffers across GC without retaining JS values in WasmStore.
const BUFFERS: &str = "lumen.web.wasm.buffers";

fn enter_wasm(ctx: &mut Ctx, store: &mut Store) {
    let buffers = realm_registry(ctx, BUFFERS);
    for (addr, memory) in store.memories.iter_mut().enumerate() {
        if memory.is_shared() {
            continue;
        }
        if let Ok(buffer) = ctx.member_get_index(&buffers, addr) {
            if let Some(bytes) = ctx.take_host_buffer(&buffer) {
                memory.bytes = bytes;
            }
        }
    }
}

fn enter_js(ctx: &mut Ctx, store: &mut Store) {
    let buffers = realm_registry(ctx, BUFFERS);
    for (addr, memory) in store.memories.iter_mut().enumerate() {
        let Ok(old @ Value::Obj(_)) = ctx.member_get_index(&buffers, addr) else {
            continue;
        };
        let grown = std::mem::take(&mut memory.grown);
        if let Some(id) = memory.shared_id() {
            if grown {
                let buffer =
                    ctx.make_shared_buffer(SharedBufferHandle::new(id, memory.byte_len(), false));
                let _ = ctx.member_set(&buffers, &addr.to_string(), buffer);
            }
            continue;
        }
        let buffer = ctx.publish_host_buffer(&old, std::mem::take(&mut memory.bytes), grown);
        if grown {
            let _ = ctx.member_set(&buffers, &addr.to_string(), buffer);
        }
    }
}

// ---- value conversion -------------------------------------------------------------------------

// References can outlive the table slot they were read from. Allocate stable
// handles and retain the JS values in a traced, realm-private object. Rebuild
// that root only between calls, when no interpreter frame can hold a handle.
fn collect_refs(ctx: &mut Ctx) {
    let state = realm_store(ctx);
    let mut ws = state.borrow_mut();
    if ws.active != 0 || ws.refs_since_gc < 256 {
        return;
    }
    ws.refs_since_gc = 0;
    let old = realm_registry(ctx, TABLE_VALUES);
    let new = ctx.new_object_with_proto(&Value::Null);
    let globals = ws.store.globals.iter().filter_map(|g| match g.val {
        Val::External(id) => Some(id),
        _ => None,
    });
    for id in ws
        .store
        .tables
        .iter()
        .flat_map(|t| t.external_roots())
        .chain(globals)
    {
        if let Ok(value) = ctx.member_get_index(&old, id) {
            let _ = ctx.member_set(&new, &id.to_string(), value);
        }
    }
    ctx.set_realm_value_for_host(&ctx.global_this(), TABLE_VALUES, new);
}

fn root_ref(ctx: &mut Ctx, value: &Value) -> usize {
    let state = realm_store(ctx);
    let mut ws = state.borrow_mut();
    let id = ws.next_ref;
    ws.next_ref += 1;
    ws.refs_since_gc += 1;
    let values = realm_registry(ctx, TABLE_VALUES);
    let _ = ctx.member_set(&values, &id.to_string(), value.clone());
    id
}

fn val_to_js(ctx: &mut Ctx, v: Val) -> Value {
    match v {
        Val::I32(x) => Value::Num(x as f64),
        Val::I64(x) => Value::bigint_from_i64(x),
        Val::F32(x) => Value::Num(x as f64),
        Val::F64(x) => Value::Num(x),
        Val::Ref(_) => Value::Null,
        Val::External(id) => {
            let values = realm_registry(ctx, TABLE_VALUES);
            ctx.member_get_index(&values, id)
                .unwrap_or(Value::Undefined)
        }
    }
}

fn js_to_val(ctx: &mut Ctx, v: &Value, ty: ValType) -> Val {
    match ty {
        ValType::I32 => Val::I32(ctx.coerce_number(v).unwrap_or(0.0) as i64 as i32),
        ValType::I64 => Val::I64(
            v.bigint_as_i64()
                .unwrap_or_else(|| ctx.coerce_number(v).unwrap_or(0.0) as i64),
        ),
        ValType::F32 => Val::F32(ctx.coerce_number(v).unwrap_or(0.0) as f32),
        ValType::F64 => Val::F64(ctx.coerce_number(v).unwrap_or(0.0)),
        ValType::ExternRef if !matches!(v, Value::Null) => Val::External(root_ref(ctx, v)),
        ValType::FuncRef | ValType::ExternRef => Val::Ref(None),
    }
}

fn valtype_of(s: &str) -> ValType {
    match s {
        "i64" => ValType::I64,
        "f32" => ValType::F32,
        "f64" => ValType::F64,
        _ => ValType::I32,
    }
}

fn num(a: &[Value], i: usize) -> f64 {
    a.get(i).and_then(Value::as_num_opt).unwrap_or(0.0)
}

// ---- host bridge ------------------------------------------------------------------------------

struct CtxHost<'a> {
    ctx: &'a mut Ctx,
    host_funcs: Value,
    error: Option<Value>,
}

impl CtxHost<'_> {
    fn invoke_import(
        &mut self,
        id: usize,
        args: &[Val],
        results: &[ValType],
    ) -> Result<Vec<Val>, String> {
        let callback = self
            .ctx
            .member_get_index(&self.host_funcs, id)
            .map_err(|_| "wasm: bad import id")?;
        let js_args: Vec<Value> = args.iter().map(|v| val_to_js(self.ctx, *v)).collect();
        let ret = match self.ctx.invoke(callback, Value::Undefined, &js_args) {
            Ok(v) => v,
            Err(e) => {
                self.error = Some(e);
                return Err("wasm: imported function threw".into());
            }
        };
        match results.len() {
            0 => Ok(vec![]),
            1 => Ok(vec![js_to_val(self.ctx, &ret, results[0])]),
            _ => {
                let mut out = Vec::with_capacity(results.len());
                for (i, &ty) in results.iter().enumerate() {
                    let el = self
                        .ctx
                        .get_member(&ret, &i.to_string())
                        .unwrap_or(Value::Undefined);
                    out.push(js_to_val(self.ctx, &el, ty));
                }
                Ok(out)
            }
        }
    }
}

impl Host for CtxHost<'_> {
    fn call_host(
        &mut self,
        store: &mut Store,
        id: usize,
        args: &[Val],
        results: &[ValType],
    ) -> Result<Vec<Val>, String> {
        // JS imports can inspect tables or call back into this same instance.
        // Return the live store to the realm for the duration of the callback.
        let state = realm_store(self.ctx);
        enter_js(self.ctx, store);
        std::mem::swap(store, &mut state.borrow_mut().store);
        let result = self.invoke_import(id, args, results);
        std::mem::swap(store, &mut state.borrow_mut().store);
        enter_wasm(self.ctx, store);
        result
    }

    fn is_interrupted(&self) -> bool {
        self.ctx.is_interrupted()
    }
}

/// Release the realm borrow before invoking JS imports.
fn run_func(ctx: &mut Ctx, func_addr: usize, args: Vec<Val>) -> Result<Vec<Val>, Value> {
    let state = realm_store(ctx);
    let mut store = std::mem::take(&mut state.borrow_mut().store);
    let host_funcs = realm_registry(ctx, "lumen.web.wasm.callbacks");
    enter_wasm(ctx, &mut store);
    let (result, host_err) = {
        let mut host = CtxHost {
            ctx: &mut *ctx,
            host_funcs,
            error: None,
        };
        let r = store.invoke(func_addr, args, &mut host, 0);
        (r, host.error)
    };
    enter_js(ctx, &mut store);
    state.borrow_mut().store = store;
    result.map_err(|msg| {
        host_err.unwrap_or_else(|| ctx.make_error("Error", format!("RuntimeError: {msg}")))
    })
}

// ---- ops --------------------------------------------------------------------------------------

fn arg_bytes(ctx: &mut Ctx, args: &[Value]) -> Result<Vec<u8>, Value> {
    ctx.typed_array_bytes(args.first().unwrap_or(&Value::Undefined))
        .ok_or_else(|| ctx.make_error("TypeError", "WebAssembly: expected a BufferSource"))
}

pub(crate) fn op_validate(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let bytes = arg_bytes(ctx, a)?;
    Ok(Value::Bool(wasm::validate(&bytes)))
}

pub(crate) fn op_compile(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let bytes = arg_bytes(ctx, a)?;
    match wasm::decode(&bytes) {
        Ok(module) => {
            let state = realm_store(ctx);
            let mut ws = state.borrow_mut();
            let id = ws.next_module;
            ws.next_module += 1;
            ws.modules.insert(id, module);
            Ok(Value::Num(id as f64))
        }
        Err(e) => Err(ctx.make_error("Error", format!("CompileError: {e}"))),
    }
}

fn module_of(ctx: &mut Ctx, id: u32) -> Result<Rc<Module>, Value> {
    realm_store(ctx)
        .borrow()
        .modules
        .get(&id)
        .cloned()
        .ok_or_else(|| ctx.make_error("Error", "wasm: unknown module"))
}

pub(crate) fn op_module_exports(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let module = module_of(ctx, num(a, 0) as u32)?;
    let items: Vec<Value> = wasm::export_descriptors(&module)
        .into_iter()
        .map(|(name, kind)| {
            let o = Value::Obj(ctx.new_object());
            let _ = ctx.set_member(&o, "name", Value::from_string(name));
            let _ = ctx.set_member(&o, "kind", Value::str(kind));
            o
        })
        .collect();
    Ok(ctx.make_array(items))
}

pub(crate) fn op_module_imports(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let module = module_of(ctx, num(a, 0) as u32)?;
    let items: Vec<Value> = wasm::import_descriptors(&module)
        .into_iter()
        .map(|(m, name, kind)| {
            let o = Value::Obj(ctx.new_object());
            let _ = ctx.set_member(&o, "module", Value::from_string(m));
            let _ = ctx.set_member(&o, "name", Value::from_string(name));
            let _ = ctx.set_member(&o, "kind", Value::str(kind));
            o
        })
        .collect();
    Ok(ctx.make_array(items))
}

// Standalone entity allocation (for `new WebAssembly.Memory/Table/Global`).
pub(crate) fn op_alloc_memory(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let min = unsigned(ctx, a.first().unwrap_or(&Value::Num(0.0)))?;
    let max = match a.get(1) {
        None | Some(Value::Undefined) => None,
        Some(v) => Some(unsigned(ctx, v)? as u32),
    };
    let shared = matches!(a.get(2), Some(Value::Bool(true)));
    if shared && max.is_none() {
        return Err(ctx.make_error(
            "TypeError",
            "WebAssembly.Memory(): shared memory requires maximum",
        ));
    }
    if min > 65536 || max.is_some_and(|m| m > 65536 || min > m as usize) {
        return Err(ctx.make_error(
            "RangeError",
            "WebAssembly.Memory(): invalid memory size limits",
        ));
    }
    let state = realm_store(ctx);
    let mut ws = state.borrow_mut();
    Ok(Value::Num(ws.store.alloc_memory(min, max, shared) as f64))
}
pub(crate) fn op_alloc_table(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let desc = a.first().unwrap_or(&Value::Undefined);
    let bound = ctx.member_get(desc, "__addr")?;
    if !matches!(bound, Value::Undefined) {
        return Ok(bound);
    }
    let element = ctx.member_get(desc, "element")?;
    let external = ctx.coerce_string(&element)?.to_string() == "externref";
    let initial = ctx.member_get(desc, "initial")?;
    let min = unsigned(ctx, &initial)?;
    let maximum = ctx.member_get(desc, "maximum")?;
    let max = if matches!(maximum, Value::Undefined) {
        None
    } else {
        Some(unsigned(ctx, &maximum)? as u32)
    };
    let addr = realm_store(ctx)
        .borrow_mut()
        .store
        .alloc_table(0, max, external);
    grow(
        ctx,
        addr,
        external,
        min,
        a.get(1).unwrap_or(&Value::Undefined),
    )?;
    Ok(Value::Num(addr as f64))
}
pub(crate) fn op_alloc_global(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let ty = valtype_of(&ctx.coerce_string(a.get(2).unwrap_or(&Value::Undefined))?);
    let val = js_to_val(ctx, a.first().unwrap_or(&Value::Undefined), ty);
    let mutable = matches!(a.get(1), Some(Value::Bool(true)));
    let state = realm_store(ctx);
    let mut ws = state.borrow_mut();
    Ok(Value::Num(ws.store.alloc_global(val, mutable) as f64))
}

/// `(moduleId, resolvedImports) -> { inst, exports: [{name, kind, addr}] }`. `resolvedImports` is a
/// flat array in module-import order: `{fn}` | `{memAddr}` | `{tableAddr}` | `{globalAddr}`.
pub(crate) fn op_instantiate(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let module = module_of(ctx, num(a, 0) as u32)?;
    let resolved = a.get(1).cloned().unwrap_or(Value::Undefined);

    // Read the JS import descriptors first (borrows ctx only).
    enum Parsed {
        Func(Value, wasm::parse::FuncType),
        Mem(usize),
        Table(usize),
        Global(usize),
    }
    let mut parsed = Vec::new();
    for (i, imp) in module.imports.iter().enumerate() {
        let entry = ctx
            .get_member(&resolved, &i.to_string())
            .unwrap_or(Value::Undefined);
        match &imp.kind {
            wasm::ImportKind::Func(tyidx) => {
                let f = ctx.get_member(&entry, "fn").unwrap_or(Value::Undefined);
                if !f.is_callable() {
                    return Err(ctx.make_error(
                        "Error",
                        format!(
                            "LinkError: import {}.{} is not a function",
                            imp.module, imp.name
                        ),
                    ));
                }
                parsed.push(Parsed::Func(f, module.types[*tyidx as usize].clone()));
            }
            wasm::ImportKind::Memory(_) => {
                parsed.push(Parsed::Mem(
                    ctx.get_member(&entry, "memAddr")
                        .ok()
                        .and_then(|v| v.as_num_opt())
                        .unwrap_or(0.0) as usize,
                ));
            }
            wasm::ImportKind::Table(_) => {
                parsed.push(Parsed::Table(
                    ctx.get_member(&entry, "tableAddr")
                        .ok()
                        .and_then(|v| v.as_num_opt())
                        .unwrap_or(0.0) as usize,
                ));
            }
            wasm::ImportKind::Global(_) => {
                parsed.push(Parsed::Global(
                    ctx.get_member(&entry, "globalAddr")
                        .ok()
                        .and_then(|v| v.as_num_opt())
                        .unwrap_or(0.0) as usize,
                ));
            }
        }
    }

    // Build Imports + register host callbacks, then link.
    let host_funcs = realm_registry(ctx, "lumen.web.wasm.callbacks");
    let inst_result = {
        let state = realm_store(ctx);
        let mut ws = state.borrow_mut();
        let mut imports = Imports::default();
        for p in parsed {
            match p {
                Parsed::Func(f, ty) => {
                    let id = ws.next_host;
                    ws.next_host += 1;
                    ctx.member_set(&host_funcs, &id.to_string(), f)?;
                    imports.funcs.push((id, ty));
                }
                Parsed::Mem(addr) => imports.mem_addr = Some(addr),
                Parsed::Table(addr) => imports.table_addr = Some(addr),
                Parsed::Global(addr) => imports.global_addrs.push(addr),
            }
        }
        // Data segments may write into an already published imported memory.
        enter_wasm(ctx, &mut ws.store);
        let result = ws.store.instantiate(Rc::clone(&module), imports);
        enter_js(ctx, &mut ws.store);
        result
    };
    let inst_idx = inst_result.map_err(|e| ctx.make_error("Error", format!("LinkError: {e}")))?;

    // Run the start function, if any.
    if let Some(start) = module.start {
        let start_addr = {
            let state = realm_store(ctx);
            let ws = state.borrow();
            ws.store.instances[inst_idx].func_addrs[start as usize]
        };
        let state = realm_store(ctx);
        state.borrow_mut().active += 1;
        let result = run_func(ctx, start_addr, Vec::new());
        state.borrow_mut().active -= 1;
        result?;
    }

    // Export metadata: name, kind, and store address.
    let names: Vec<(String, wasm::ExportKind, usize)> = {
        let state = realm_store(ctx);
        let ws = state.borrow();
        module
            .exports
            .iter()
            .filter_map(|e| {
                ws.store
                    .export_addr(inst_idx, &e.name)
                    .map(|(k, addr)| (e.name.clone(), k, addr))
            })
            .collect()
    };
    let exports: Vec<Value> = names
        .into_iter()
        .map(|(name, kind, addr)| {
            let kind = match kind {
                wasm::ExportKind::Func => "function",
                wasm::ExportKind::Memory => "memory",
                wasm::ExportKind::Global => "global",
                wasm::ExportKind::Table => "table",
            };
            let o = Value::Obj(ctx.new_object());
            let _ = ctx.set_member(&o, "name", Value::from_string(name));
            let _ = ctx.set_member(&o, "kind", Value::str(kind));
            let _ = ctx.set_member(&o, "addr", Value::Num(addr as f64));
            o
        })
        .collect();
    let exports = ctx.make_array(exports);

    let result = Value::Obj(ctx.new_object());
    let _ = ctx.set_member(&result, "inst", Value::Num(inst_idx as f64));
    let _ = ctx.set_member(&result, "exports", exports);
    Ok(result)
}

/// `(funcAddr, argsArray) -> resultsArray`.
pub(crate) fn op_call(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    collect_refs(ctx);
    let state = realm_store(ctx);
    state.borrow_mut().active += 1;
    let result = call_export(ctx, a);
    state.borrow_mut().active -= 1;
    result
}

fn call_export(ctx: &mut Ctx, a: &[Value]) -> Result<Value, Value> {
    let func_addr = num(a, 0) as usize;
    let args_arr = a.get(1).cloned().unwrap_or(Value::Undefined);

    let params = {
        let state = realm_store(ctx);
        let ws = state.borrow();
        match ws.store.funcs.get(func_addr) {
            Some(f) => f.ty().params.clone(),
            None => return Err(ctx.make_error("Error", "wasm: bad function address")),
        }
    };
    let mut args = Vec::with_capacity(params.len());
    for (i, &ty) in params.iter().enumerate() {
        let v = ctx
            .get_member(&args_arr, &i.to_string())
            .unwrap_or(Value::Undefined);
        args.push(js_to_val(ctx, &v, ty));
    }

    let results = run_func(ctx, func_addr, args)?;
    let js: Vec<Value> = results.into_iter().map(|v| val_to_js(ctx, v)).collect();
    Ok(ctx.make_array(js))
}

// ---- memory / table / global accessors (by store address) -------------------------------------

pub(crate) fn op_mem_buffer(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let addr = num(a, 0) as usize;
    let buffers = realm_registry(ctx, BUFFERS);
    let old = ctx.member_get_index(&buffers, addr)?;
    let state = realm_store(ctx);
    let mut ws = state.borrow_mut();
    let memory = ws
        .store
        .memories
        .get_mut(addr)
        .ok_or_else(|| ctx.make_error("Error", "wasm: bad memory address"))?;
    if let Some(id) = memory.shared_id() {
        let byte_len = memory.byte_len();
        memory.grown = false;
        if !matches!(old, Value::Undefined)
            && ctx
                .shared_buffer_handle(&old)
                .is_some_and(|h| h.id() == id && h.max_byte_length() == byte_len)
        {
            return Ok(old);
        }
        let buffer = ctx.make_shared_buffer(SharedBufferHandle::new(id, byte_len, false));
        ctx.member_set(&buffers, &addr.to_string(), buffer.clone())?;
        return Ok(buffer);
    }
    if !matches!(old, Value::Undefined) {
        return Ok(old);
    }
    memory.grown = false;
    let buffer = ctx.publish_host_buffer(&old, std::mem::take(&mut memory.bytes), false);
    ctx.member_set(&buffers, &addr.to_string(), buffer.clone())?;
    Ok(buffer)
}

pub(crate) fn op_mem_grow(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let addr = num(a, 0) as usize;
    let delta = num(a, 1) as i32;
    let state = realm_store(ctx);
    let mut ws = state.borrow_mut();
    if addr >= ws.store.memories.len() {
        return Err(ctx.make_error("Error", "wasm: bad memory address"));
    }
    enter_wasm(ctx, &mut ws.store);
    let previous = ws.store.mem_grow(addr, delta);
    enter_js(ctx, &mut ws.store);
    Ok(Value::Num(previous as f64))
}

const TABLE_VALUES: &str = "lumen.web.wasm.table.values";
const WRAP_FUNCTION: &str = "lumen.web.wasm.table.wrap";

pub(crate) fn bind_table(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let [Value::Obj(proto), wrap] = args else {
        return Err(ctx.make_error("TypeError", "invalid table bindings"));
    };
    ctx.set_realm_value_for_host(&ctx.global_this(), WRAP_FUNCTION, wrap.clone());
    ctx.def_method(proto, "get", 1, table_get);
    ctx.def_method(proto, "set", 2, table_set);
    ctx.def_method(proto, "grow", 1, table_grow);
    Ok(Value::Undefined)
}

fn unsigned(ctx: &mut Ctx, value: &Value) -> Result<usize, Value> {
    let n = ctx.coerce_number(value)?.trunc();
    if !(0.0..=u32::MAX as f64).contains(&n) {
        return Err(ctx.make_error("TypeError", "invalid table index or size"));
    }
    Ok(n as usize)
}

fn table_target(ctx: &mut Ctx, this: &Value) -> Result<(usize, bool), Value> {
    let addr = ctx
        .member_get(this, "_addr")?
        .as_num_opt()
        .map(|n| n as usize);
    let state = realm_store(ctx);
    let ws = state.borrow();
    addr.and_then(|i| ws.store.tables.get(i).map(|t| (i, t.external)))
        .ok_or_else(|| ctx.make_error("TypeError", "invalid table receiver"))
}

fn function_slot(ctx: &mut Ctx, value: &Value) -> Result<TableSlot, Value> {
    if matches!(value, Value::Null | Value::Undefined) {
        return Ok(TableSlot::Null);
    }
    if !value.is_callable() {
        return Err(ctx.make_error("TypeError", "expected a wasm function or null"));
    }
    let addr = ctx.member_get(value, "_funcAddr")?.as_num_opt();
    addr.map(|n| TableSlot::Function(n as usize))
        .ok_or_else(|| ctx.make_error("TypeError", "expected a wasm function or null"))
}

fn table_get(ctx: &mut Ctx, this: Value, a: &[Value]) -> Result<Value, Value> {
    let (addr, _) = table_target(ctx, &this)?;
    let i = unsigned(ctx, a.first().unwrap_or(&Value::Undefined))?;
    let slot = realm_store(ctx).borrow().store.tables[addr]
        .get(i)
        .ok_or_else(|| ctx.make_error("RangeError", "table index out of bounds"))?;
    let f = match slot {
        TableSlot::Null => return Ok(Value::Null),
        TableSlot::External(id) => return Ok(val_to_js(ctx, Val::External(id))),
        TableSlot::Function(f) => f,
    };
    let wrap = ctx
        .realm_value_for_host(&ctx.global_this(), WRAP_FUNCTION)
        .unwrap();
    ctx.invoke(wrap, Value::Undefined, &[Value::Num(f as f64)])
}

fn table_set(ctx: &mut Ctx, this: Value, a: &[Value]) -> Result<Value, Value> {
    let (addr, external) = table_target(ctx, &this)?;
    let i = unsigned(ctx, a.first().unwrap_or(&Value::Undefined))?;
    let value = a.get(1).unwrap_or(&Value::Undefined);
    let slot = if external {
        collect_refs(ctx);
        if matches!(value, Value::Null) {
            TableSlot::Null
        } else {
            TableSlot::External(root_ref(ctx, value))
        }
    } else {
        function_slot(ctx, value)?
    };
    realm_store(ctx).borrow_mut().store.tables[addr]
        .set(i, slot)
        .map_err(|msg| ctx.make_error("RangeError", msg))?;
    Ok(Value::Undefined)
}

fn table_grow(ctx: &mut Ctx, this: Value, a: &[Value]) -> Result<Value, Value> {
    let (addr, external) = table_target(ctx, &this)?;
    let delta = unsigned(ctx, a.first().unwrap_or(&Value::Undefined))?;
    grow(
        ctx,
        addr,
        external,
        delta,
        a.get(1).unwrap_or(&Value::Undefined),
    )
}

fn grow(
    ctx: &mut Ctx,
    addr: usize,
    external: bool,
    delta: usize,
    value: &Value,
) -> Result<Value, Value> {
    let state = realm_store(ctx);
    let fill = if external {
        collect_refs(ctx);
        if matches!(value, Value::Null) {
            TableSlot::Null
        } else {
            TableSlot::External(root_ref(ctx, value))
        }
    } else {
        function_slot(ctx, value)?
    };
    let old = state.borrow_mut().store.tables[addr]
        .grow(delta, fill)
        .ok_or_else(|| ctx.make_error("RangeError", "table maximum exceeded"))?;
    Ok(Value::Num(old as f64))
}

pub(crate) fn op_table_size(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let addr = num(a, 0) as usize;
    let state = realm_store(ctx);
    let ws = state.borrow();
    Ok(Value::Num(
        ws.store.tables.get(addr).map(|t| t.len).unwrap_or(0) as f64,
    ))
}

pub(crate) fn op_global_get(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let addr = num(a, 0) as usize;
    let v = realm_store(ctx)
        .borrow()
        .store
        .globals
        .get(addr)
        .map(|g| g.val)
        .ok_or_else(|| ctx.make_error("Error", "wasm: bad global address"))?;
    Ok(val_to_js(ctx, v))
}

pub(crate) fn op_global_set(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let addr = num(a, 0) as usize;
    let raw = a.get(1).cloned().unwrap_or(Value::Undefined);
    // Coerce to the global's existing value type.
    let ty = {
        let state = realm_store(ctx);
        let ws = state.borrow();
        match ws.store.globals.get(addr) {
            Some(g) => match g.val {
                Val::I64(_) => ValType::I64,
                Val::F32(_) => ValType::F32,
                Val::F64(_) => ValType::F64,
                _ => ValType::I32,
            },
            None => return Err(ctx.make_error("Error", "wasm: bad global address")),
        }
    };
    let val = js_to_val(ctx, &raw, ty);
    let state = realm_store(ctx);
    let mut ws = state.borrow_mut();
    if let Some(g) = ws.store.globals.get_mut(addr) {
        if !g.mutable {
            return Err(ctx.make_error("TypeError", "cannot set an immutable global"));
        }
        g.val = val;
    }
    Ok(Value::Undefined)
}
