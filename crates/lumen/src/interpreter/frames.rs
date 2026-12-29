//! Physical frames and source-location metadata for calls spliced into optimized code.
use super::{Env, Interp};
use crate::value::{Gc, Property, Value};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

/// One entry of the legacy `fn.caller`/`fn.arguments` reflection stack (see `call_user`). The
/// arguments object materializes lazily: a body that never names `arguments` skips building it,
/// and `lazy` keeps what a later reflective read needs to conjure it on demand.
/// `repr(C)`: the asm call sequence (arc 3b) pushes frames from machine code — fn_ptr@0,
/// coro@8, strict@12, extra@16, inline@24, size 32 (asserted in jit.rs).
#[repr(C)]
pub struct FnFrame {
    /// `Rc::as_ptr` of the callee. No strong handle is kept: every frame is pushed while its
    /// caller holds the callee alive (the callee `Value` sits on the caller's operand stack or in
    /// the dispatch chain for the whole call — for frames owned by a parked coroutine, the
    /// worker's frozen stack; a torn-down coroutine's worker parks forever rather than unwinding,
    /// which this invariant depends on), so the rare reflective reads reconstruct one via
    /// [`FnFrame::callee`] instead of paying a refcount round-trip on every call.
    pub fn_ptr: usize,
    /// Owning coroutine body (`Interp::cur_coro`; 0 = the main driver): a worker-thread panic
    /// evicts the dead body's frames by this tag (see `ThreadCoro::resume`).
    pub coro: u32,
    pub strict: bool,
    /// The rare per-frame state (a live `arguments` object, or what a reflective `fn.arguments`
    /// read needs to conjure one). Boxed so the common frame stays compact — frames are pushed
    /// and popped on EVERY call, and the pop's copy-out and drop-check of a fat frame was a
    /// measurable slice of the call path.
    pub extra: Option<Box<FrameExtra>>,
    /// Immutable inline call chain at the most recent observable operation.
    pub(crate) inline: *const InlineFrame,
}

/// See [`FnFrame::extra`].
pub struct FrameExtra {
    pub args_obj: Value,
    pub lazy: Option<(Rc<crate::ast::Function>, Rc<[Value]>, Env)>,
    inline_callees: Vec<(u16, Weak<RefCell<crate::value::Object>>)>,
}

impl Default for FrameExtra {
    fn default() -> FrameExtra {
        FrameExtra {
            args_obj: Value::Null,
            lazy: None,
            inline_callees: Vec::new(),
        }
    }
}

impl FnFrame {
    /// Snapshot only callee identity; the hidden local owns the function throughout
    /// the inline. Weak snapshots neither prolong reachability nor change frame ABI.
    #[inline]
    pub(crate) fn record_inline(
        &mut self,
        state: *const InlineFrame,
        local: impl FnMut(u16) -> Value,
    ) {
        self.inline = state;
        // The executing activation owns the immutable metadata chain.
        if let Some(inline) = unsafe { state.as_ref() }.filter(|inline| inline.dynamic) {
            self.record_dynamic_callees(inline, local);
        }
    }

    // Keep the snapshot walk and its allocation paths out of the prologue of
    // every JIT helper. Static chains only need the pointer update above.
    #[inline(never)]
    fn record_dynamic_callees(&mut self, head: &InlineFrame, mut local: impl FnMut(u16) -> Value) {
        let mut current = Some(head);
        while let Some(inline) = current {
            if let Some(slot) = inline.callee_slot {
                let Value::Obj(callee) = local(slot) else {
                    panic!("active inline callee has no owning local");
                };
                let extra = self.extra.get_or_insert_with(Default::default);
                match extra
                    .inline_callees
                    .iter_mut()
                    .find(|(key, _)| *key == slot)
                {
                    Some((_, pin)) if pin.as_ptr() == Rc::as_ptr(&callee) => {}
                    Some((_, pin)) => *pin = Rc::downgrade(&callee),
                    None => extra.inline_callees.push((slot, Rc::downgrade(&callee))),
                }
            }
            current = inline.parent.as_deref();
        }
    }

    fn inline_callee<'a>(
        &'a self,
        inline: &'a InlineFrame,
    ) -> Option<&'a Weak<RefCell<crate::value::Object>>> {
        match inline.callee_slot {
            None => Some(&inline.callee),
            Some(slot) => self
                .extra
                .as_ref()?
                .inline_callees
                .iter()
                .find(|(key, _)| *key == slot)
                .map(|(_, callee)| callee),
        }
    }
    /// A strong handle to the callee, reconstructed from `fn_ptr` (see its aliveness invariant).
    pub fn callee(&self) -> Gc {
        let p = self.fn_ptr as *const RefCell<crate::value::Object>;
        unsafe {
            Rc::increment_strong_count(p);
            Rc::from_raw(p)
        }
    }
}

/// Shared immutable state owned by the compiled chunk. Weak targets are GC-pinned at install;
/// active locations become explicit roots during collection, inactive targets remain collectable.
pub(crate) struct InlineFrame {
    pub parent: Option<Rc<InlineFrame>>,
    pub callee: Weak<RefCell<crate::value::Object>>,
    pub strict: bool,
    pub callee_slot: Option<u16>,
    pub dynamic: bool,
    /// Caller local slot indices holding this inlined sloppy ordinary function's passed arguments
    /// (`0..argc`). Empty for strict/non-activation functions.
    pub arg_slots: Box<[u16]>,
}

/// Live argument and slot view for an active compiled physical frame on the Rust call stack.
/// Stack-allocated and linked into `Interp::compiled_frames` so hot calls pay no heap allocation
/// or argument cloning on entry.
pub(crate) struct CompiledFrame {
    pub frame_index: usize,
    pub chunk: *const crate::bytecode::Chunk,
    pub slots: *const Value,
    /// Pointer to `JitCtx::slots_packed` when the frame owns a `JitCtx` that may pack slots
    /// on ARM64, or null when `slots` is guaranteed unpacked.
    pub slots_packed: std::cell::Cell<*const bool>,
    pub n_slots: usize,
    pub env: *const RefCell<super::Scope>,
    /// Intact raw caller-passed arguments when available (e.g. `bytecode::run`, `jit::run`,
    /// or a snapshot for non-simple sloppy parameters / forwarding constructors).
    pub raw_args: Option<(*const Value, usize)>,
    /// Actual argument count passed to this activation.
    pub argc: usize,
    /// Surplus arguments (`n_params..argc`) when `raw_args` is `None`.
    pub surplus: (*const Value, usize),
    pub prev: *const CompiledFrame,
}

impl CompiledFrame {
    /// Read local slot `slot`, unpacking ARM64 NaN-boxed words when `slots_packed` is set.
    pub(crate) unsafe fn read_slot(&self, slot: usize) -> Value {
        debug_assert!(slot < self.n_slots);
        let packed_ptr = self.slots_packed.get();
        let packed = !packed_ptr.is_null() && unsafe { *packed_ptr };
        if packed {
            unsafe { &*self.slots.cast::<crate::value::PackedValue>().add(slot) }.unpack()
        } else {
            unsafe { &*self.slots.add(slot) }.clone()
        }
    }

    /// Snapshot this compiled activation's live argument values for a reflective `fn.arguments` read.
    unsafe fn extract_arguments(&self) -> Vec<Value> {
        let chunk = unsafe { &*self.chunk };
        if !chunk.simple_params() {
            if let Some((ptr, len)) = self.raw_args {
                return unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
            }
        }
        let argc = self.argc;
        let mut out = Vec::with_capacity(argc);
        if self.slots.is_null() {
            if let Some((ptr, len)) = self.raw_args {
                return unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
            }
            return out;
        }
        let seed = chunk.n_params().min(argc);
        for k in 0..seed {
            if let Some(name) = chunk.captured_param_name(k) {
                if !self.env.is_null() {
                    let val = unsafe { &*self.env }
                        .borrow()
                        .vars
                        .get(name)
                        .map(|b| b.value.clone())
                        .unwrap_or(Value::Undefined);
                    out.push(val);
                    continue;
                }
            }
            out.push(unsafe { self.read_slot(k) });
        }
        if argc > seed {
            if let Some((ptr, len)) = self.raw_args {
                let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
                out.extend_from_slice(&slice[seed..argc.min(len)]);
            } else if !self.surplus.0.is_null() {
                let slice = unsafe { std::slice::from_raw_parts(self.surplus.0, self.surplus.1) };
                out.extend_from_slice(slice);
            }
        }
        out
    }
}

/// RAII unlink guard for [`CompiledFrame`] on [`Interp::compiled_frames`].
pub(crate) struct CompiledFrameGuard {
    interp: *mut Interp,
    prev: *const CompiledFrame,
    active: bool,
}

impl CompiledFrameGuard {
    #[inline(always)]
    pub(crate) fn inactive() -> Self {
        Self {
            interp: std::ptr::null_mut(),
            prev: std::ptr::null(),
            active: false,
        }
    }

    #[inline(always)]
    pub(crate) unsafe fn push(interp: *mut Interp, node: &mut CompiledFrame) -> Self {
        let prev = unsafe { (*interp).compiled_frames };
        node.prev = prev;
        unsafe { (*interp).compiled_frames = node as *const CompiledFrame };
        Self {
            interp,
            prev,
            active: true,
        }
    }
}

impl Drop for CompiledFrameGuard {
    #[inline(always)]
    fn drop(&mut self) {
        if self.active {
            unsafe {
                (*self.interp).compiled_frames = self.prev;
            }
        }
    }
}

pub(crate) struct ReflectedFrame {
    pub fn_ptr: usize,
    pub strict: bool,
    pub physical: usize,
    pub inline: Option<*const InlineFrame>,
}

impl ReflectedFrame {
    pub fn callee(&self) -> Gc {
        let pointer = self.fn_ptr as *const RefCell<crate::value::Object>;
        unsafe {
            Rc::increment_strong_count(pointer);
            Rc::from_raw(pointer)
        }
    }
}

impl Interp {
    pub(crate) fn find_compiled_frame(&self, frame_index: usize) -> Option<*const CompiledFrame> {
        let mut cur = self.compiled_frames;
        while !cur.is_null() {
            let node = unsafe { &*cur };
            if node.frame_index == frame_index {
                return Some(cur);
            }
            cur = node.prev;
        }
        None
    }

    pub(crate) fn reflected_frames(&self) -> Vec<ReflectedFrame> {
        let mut frames = Vec::new();
        for (index, frame) in self.fn_frames.iter().enumerate() {
            frames.push(ReflectedFrame {
                fn_ptr: frame.fn_ptr,
                strict: frame.strict,
                physical: index,
                inline: None,
            });
            let start = frames.len();
            // The physical callee/run owns its immutable Chunk until this frame is popped.
            let mut state = unsafe { frame.inline.as_ref() };
            while let Some(inline) = state {
                if let Some(callee) = frame
                    .inline_callee(inline)
                    .filter(|callee| callee.strong_count() != 0)
                {
                    frames.push(ReflectedFrame {
                        fn_ptr: callee.as_ptr() as usize,
                        strict: inline.strict,
                        physical: index,
                        inline: Some(inline as *const InlineFrame),
                    });
                }
                state = inline.parent.as_deref();
            }
            frames[start..].reverse();
        }
        frames
    }

    /// The descriptor of `object`'s own property `key`. A function's `arguments` and `caller` are
    /// permanent read-only data properties, whose reported value must never change. Report null
    /// even during a call, when [[Get]] returns the live value (see `activation_property`).
    pub(crate) fn own_property(&self, object: &Gc, key: &str) -> Option<Property> {
        let object = object.borrow();
        let property = object.props.get(key)?;
        if property.accessor() && object.has_activation_property(key) {
            return Some(Property::data(Value::Null, false, false, false));
        }
        Some(property.clone())
    }

    /// The value of a sloppy function's own `arguments` or `caller`: the youngest activation's
    /// arguments object or calling function. It is null when the function is inactive or its
    /// caller is strict. Eval runs inline, so eval frames are naturally skipped.
    pub(crate) fn activation_property(&mut self, function: &Gc, key: &str) -> Option<Value> {
        if !function.borrow().has_activation_property(key) {
            return None;
        }
        let identity = Rc::as_ptr(function) as usize;
        let frames = self.reflected_frames();
        let Some(top) = frames.iter().rposition(|frame| frame.fn_ptr == identity) else {
            return Some(Value::Null);
        };
        if key == "caller" {
            return Some(match frames[..top].last() {
                Some(frame) if !frame.strict => Value::Obj(frame.callee()),
                _ => Value::Null,
            });
        }
        let func = match &function.borrow().call {
            crate::value::Callable::User(user) => user.func.clone(),
            _ => return Some(Value::Null),
        };
        let index = frames[top].physical;
        if let Some(inline_ptr) = frames[top].inline {
            let Some(cf_ptr) = self.find_compiled_frame(index) else {
                return Some(Value::Null);
            };
            let values: Vec<Value> = unsafe {
                let inline = &*inline_ptr;
                let cf = &*cf_ptr;
                inline
                    .arg_slots
                    .iter()
                    .map(|&slot| cf.read_slot(slot as usize))
                    .collect()
            };
            let object = self.make_reflection_arguments_object(&func, &values, function);
            return Some(Value::Obj(object));
        }
        // Interpreted activation: snapshot live parameter bindings (for simple parameter lists)
        // or the original passed arguments (for non-simple lists), matching V8/Node and the
        // compiled tiers.
        let lazy = self.fn_frames[index]
            .extra
            .as_deref()
            .and_then(|extra| extra.lazy.clone());
        if let Some((lazy_func, args, scope)) = lazy {
            let simple_params = lazy_func.params.iter().all(|p| {
                !p.rest && p.default.is_none() && matches!(p.pattern, crate::ast::Pattern::Ident(_))
            });
            let values: Vec<Value> = if simple_params {
                let mut names: Vec<Option<&str>> = lazy_func
                    .params
                    .iter()
                    .map(|p| match &p.pattern {
                        crate::ast::Pattern::Ident(n) => Some(n.as_str()),
                        _ => None,
                    })
                    .collect();
                let mut seen: Vec<&str> = Vec::new();
                for slot in names.iter_mut().rev() {
                    if let Some(n) = *slot {
                        if seen.contains(&n) {
                            *slot = None;
                        } else {
                            seen.push(n);
                        }
                    }
                }
                let scope_ref = scope.borrow();
                args.iter()
                    .enumerate()
                    .map(|(idx, orig)| {
                        names
                            .get(idx)
                            .and_then(|n| *n)
                            .and_then(|name| scope_ref.vars.get(name))
                            .map(|b| b.value.clone())
                            .unwrap_or_else(|| orig.clone())
                    })
                    .collect()
            } else {
                args.to_vec()
            };
            let object = self.make_reflection_arguments_object(&lazy_func, &values, function);
            return Some(Value::Obj(object));
        }
        if let Some(cf_ptr) = self.find_compiled_frame(index) {
            let values = unsafe { (&*cf_ptr).extract_arguments() };
            let object = self.make_reflection_arguments_object(&func, &values, function);
            return Some(Value::Obj(object));
        }
        Some(match self.fn_frames[index].extra.as_deref() {
            Some(extra) => extra.args_obj.clone(),
            None => Value::Null,
        })
    }

    /// Snapshot names for the host, starting at the caller of the innermost matching
    /// activation. Do not expose live functions or invoke user-defined name getters.
    pub fn stack_frame_names_above(&self, cutoff: &Value, limit: usize) -> Vec<Value> {
        let Value::Obj(function) = cutoff else {
            return Vec::new();
        };
        let frames = self.reflected_frames();
        let identity = Rc::as_ptr(function) as usize;
        let Some(end) = frames.iter().rposition(|frame| frame.fn_ptr == identity) else {
            return Vec::new();
        };
        frames[..end]
            .iter()
            .rev()
            .take(limit)
            .map(|frame| {
                let callee = frame.callee();
                let name = callee.borrow().props.get("name").map(|p| p.value());
                match name {
                    Some(Value::Str(name)) if !name.is_empty() => Value::Str(name),
                    _ => Value::Null,
                }
            })
            .collect()
    }

    pub(crate) fn inline_gc_roots(&self) -> Vec<Gc> {
        let mut roots = Vec::new();
        for frame in &self.fn_frames {
            let mut state = unsafe { frame.inline.as_ref() };
            while let Some(inline) = state {
                if let Some(callee) = frame.inline_callee(inline).and_then(Weak::upgrade) {
                    roots.push(callee);
                }
                state = inline.parent.as_deref();
            }
        }
        roots
    }
}

#[cfg(test)]
mod tests {
    use crate::{bytecode::Tier, Completion, Engine};

    #[test]
    fn fresh_activation_closure_reflects_the_actual_cached_call_target() {
        let source = r#"
            function inspect() { eval(''); return inspect.caller; }
            function factory() {
                return function() {
                    let captured = 1;
                    function inner() { return captured; }
                    if (inner() !== 1) throw 'capture';
                    return inspect();
                };
            }
            function invoke(f) { return f(); }
            const first = factory();
            for (let i = 0; i < 500; i++) {
                if (invoke(first) !== first) throw 'warm caller';
            }
            for (let i = 0; i < 10; i++) {
                const next = factory();
                if (invoke(next) !== next) throw 'fresh caller';
            }
            'passed'
        "#;
        for tier in [Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            match engine.eval(source, false).unwrap() {
                Completion::Value(value) => assert_eq!(value, "passed"),
                Completion::Throw { name, message } => panic!("{name}: {message}"),
            }
            assert!(engine.interp.fn_frames.is_empty());
            assert!(engine.interp.compiled_frames.is_null());
        }
    }
}
