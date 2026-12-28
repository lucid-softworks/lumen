//! Native ops backing the `WebAssembly.*` JS API (see `js/wasm.js`). All wasm entities live in a
//! single [`Store`] per realm; the JS handles (Instance/Memory/Table/Global) carry integer
//! *store addresses*, so entities can be imported and shared across instances (cross-module
//! linking). Imported JS functions are called back through [`CtxHost`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use lumen_host::{Ctx, Value};

use crate::wasm;
use crate::wasm::exec::{Host, Imports, Store, Val};
use crate::wasm::parse::{Module, ValType};

#[derive(Default)]
struct WasmStore {
    next_module: u32,
    modules: HashMap<u32, Rc<Module>>,
    store: Store,
    next_host: usize,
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
        let buffer = ctx.publish_host_buffer(&old, std::mem::take(&mut memory.bytes), grown);
        if grown {
            let _ = ctx.member_set(&buffers, &addr.to_string(), buffer);
        }
    }
}

// ---- value conversion -------------------------------------------------------------------------

fn val_to_js(v: Val) -> Value {
    match v {
        Val::I32(x) => Value::Num(x as f64),
        Val::I64(x) => Value::bigint_from_i64(x),
        Val::F32(x) => Value::Num(x as f64),
        Val::F64(x) => Value::Num(x),
        Val::Ref(_) => Value::Null,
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
        let js_args: Vec<Value> = args.iter().map(|v| val_to_js(*v)).collect();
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
    let min = num(a, 0) as usize;
    let max = a.get(1).and_then(Value::as_num_opt).map(|n| n as u32);
    let state = realm_store(ctx);
    let mut ws = state.borrow_mut();
    Ok(Value::Num(ws.store.alloc_memory(min, max) as f64))
}
pub(crate) fn op_alloc_table(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let min = num(a, 0) as usize;
    let max = a.get(1).and_then(Value::as_num_opt).map(|n| n as u32);
    let state = realm_store(ctx);
    let mut ws = state.borrow_mut();
    Ok(Value::Num(ws.store.alloc_table(min, max) as f64))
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
        run_func(ctx, start_addr, Vec::new())?;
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
    let js: Vec<Value> = results.into_iter().map(val_to_js).collect();
    Ok(ctx.make_array(js))
}

// ---- memory / table / global accessors (by store address) -------------------------------------

pub(crate) fn op_mem_buffer(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let addr = num(a, 0) as usize;
    let buffers = realm_registry(ctx, BUFFERS);
    let old = ctx.member_get_index(&buffers, addr)?;
    if !matches!(old, Value::Undefined) {
        return Ok(old);
    }
    let state = realm_store(ctx);
    let mut ws = state.borrow_mut();
    let memory = ws
        .store
        .memories
        .get_mut(addr)
        .ok_or_else(|| ctx.make_error("Error", "wasm: bad memory address"))?;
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

pub(crate) fn op_table_get(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let addr = num(a, 0) as usize;
    let i = num(a, 1) as usize;
    let state = realm_store(ctx);
    let ws = state.borrow();
    let slot = ws
        .store
        .tables
        .get(addr)
        .and_then(|t| t.elems.get(i))
        .copied();
    match slot {
        Some(Some(faddr)) => Ok(Value::Num(faddr as f64)),
        Some(None) => Ok(Value::Num(-1.0)),
        None => Err(ctx.make_error("RangeError", "table index out of bounds")),
    }
}

pub(crate) fn op_table_set(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let addr = num(a, 0) as usize;
    let i = num(a, 1) as usize;
    let faddr = a.get(2).and_then(Value::as_num_opt);
    let state = realm_store(ctx);
    let mut ws = state.borrow_mut();
    match ws
        .store
        .tables
        .get_mut(addr)
        .and_then(|t| t.elems.get_mut(i))
    {
        Some(slot) => {
            *slot = faddr.filter(|n| *n >= 0.0).map(|n| n as usize);
            Ok(Value::Undefined)
        }
        None => Err(ctx.make_error("RangeError", "table index out of bounds")),
    }
}

pub(crate) fn op_table_size(ctx: &mut Ctx, _t: Value, a: &[Value]) -> Result<Value, Value> {
    let addr = num(a, 0) as usize;
    let state = realm_store(ctx);
    let ws = state.borrow();
    Ok(Value::Num(
        ws.store
            .tables
            .get(addr)
            .map(|t| t.elems.len())
            .unwrap_or(0) as f64,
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
    Ok(val_to_js(v))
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
