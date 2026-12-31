//! lumen-timers — the timer globals (`setTimeout`, `setInterval`, `clearTimeout`,
//! `clearInterval`, `setImmediate`) as an op crate.
//!
//! The ops only update local state in `OpState`; nothing here sleeps, spawns, or
//! fires. The runtime's event loop drives everything: it asks [`Timers::next_deadline`] how
//! long it may block, and claims due callbacks one at a time with [`Timers::pop_due`]. `setImmediate`
//! queues on a separate callback list for the loop's immediate phase, not on the timer heap.

use std::cmp::Reverse;
use std::collections::{hash_map, BinaryHeap, HashMap, VecDeque};
use std::time::{Duration, Instant};

use lumen_host::{ops, AsyncScope, Ctx, Extension, HostHandle, Value};

/// The extension a runtime installs: the timer globals and the two callback stores.
pub fn extension() -> Extension {
    Extension {
        name: "timers",
        globals: ops![
            "setTimeout" (2) => op_set_timeout,
            "setInterval" (2) => op_set_interval,
            "clearTimeout" (1) => op_clear_timer,
            "clearInterval" (1) => op_clear_timer,
            "setImmediate" (1) => op_set_immediate,
        ],
        namespaces: &[(
            "__timers",
            ops![
                "setRef" (2) => op_set_ref,
                "installHandles" (2) => op_install_handles,
                "setHooks" (2) => op_set_hooks,
                "timerId" (1) => op_timer_id,
                "setImmediateRef" (2) => op_set_immediate_ref,
                "immediateHasRef" (1) => op_immediate_has_ref,
                "clearImmediate" (1) => op_cancel_immediate,
                "activeResources" (0) => op_active_resources,
            ],
        )],
        state_init: Some(|state| {
            state.put(Timers::default());
            state.put(Immediates::default());
        }),
        js_init: None,
        js_init_snapshot: None,
    }
}

/// Keep ready work in delivery order. IDs increase monotonically, so a
/// cancellation normally indexes the slot directly. After compaction or
/// interleaved delayed timers we can still binary-search the remaining IDs.
struct ReadyQueue<D> {
    slots: VecDeque<(u64, Option<(D, Callback)>)>,
    live: usize,
}

impl<D> Default for ReadyQueue<D> {
    fn default() -> Self {
        Self {
            slots: VecDeque::new(),
            live: 0,
        }
    }
}

// Keep the common case inline. When arguments are supplied, store the
// function last so dispatch can pop it without shifting any arguments.
enum Callback {
    Bare {
        function: Value,
        referenced: bool,
        scope: AsyncScope,
    },
    WithArgs {
        values: Box<[Value]>,
        referenced: bool,
        scope: AsyncScope,
    },
}

impl Callback {
    fn new(function: Value, mut args: Vec<Value>) -> Self {
        if args.is_empty() {
            Self::Bare {
                function,
                referenced: true,
                scope: AsyncScope::default(),
            }
        } else {
            args.push(function);
            Self::WithArgs {
                values: args.into_boxed_slice(),
                referenced: true,
                scope: AsyncScope::default(),
            }
        }
    }

    fn set_scope(&mut self, captured: AsyncScope) {
        match self {
            Self::Bare { scope, .. } | Self::WithArgs { scope, .. } => *scope = captured,
        }
    }

    fn reference(&mut self) -> &mut bool {
        match self {
            Self::Bare { referenced, .. } | Self::WithArgs { referenced, .. } => referenced,
        }
    }

    fn claim(self, count: &mut usize) -> (Value, Vec<Value>, AsyncScope) {
        match self {
            Self::Bare {
                function,
                referenced,
                scope,
            } => {
                *count -= usize::from(referenced);
                (function, Vec::new(), scope)
            }
            Self::WithArgs {
                values,
                referenced,
                scope,
            } => {
                *count -= usize::from(referenced);
                let mut args = values.into_vec();
                (args.pop().unwrap(), args, scope)
            }
        }
    }
}

impl<D> ReadyQueue<D> {
    fn push(&mut self, id: u64, data: D, callback: Value, args: Vec<Value>) {
        self.slots
            .push_back((id, Some((data, Callback::new(callback, args)))));
        self.live += 1;
    }

    fn slot(&mut self, id: u64) -> Option<&mut Option<(D, Callback)>> {
        let first = self.slots.front()?.0;
        let offset = id.checked_sub(first)? as usize;
        let index = if self.slots.get(offset).is_some_and(|slot| slot.0 == id) {
            offset
        } else if id <= self.slots.back()?.0 {
            self.slots.binary_search_by_key(&id, |slot| slot.0).ok()?
        } else {
            return None;
        };
        Some(&mut self.slots[index].1)
    }

    // As in Bun's immediate queue, recycle ordinary batches but give
    // unusually large buffers back after the last callback.
    fn reset(&mut self) {
        if self.slots.capacity() > 128 * 1024 {
            self.slots = VecDeque::new();
        } else {
            self.slots.clear();
        }
    }

    #[inline]
    fn cancel(&mut self, id: u64) -> Option<bool> {
        let referenced = *self.slot(id)?.take()?.1.reference();
        self.live -= 1;
        if self.live == 0 {
            self.reset();
        } else if self.slots.len() > self.live * 2 + 32 {
            self.slots.retain(|slot| slot.1.is_some());
        }
        Some(referenced)
    }

    fn pop(&mut self) -> Option<(D, Callback)> {
        while let Some((_, slot)) = self.slots.pop_front() {
            if let Some(entry) = slot {
                self.live -= 1;
                if self.live == 0 {
                    self.reset();
                }
                return Some(entry);
            }
        }
        None
    }
}

/// Callbacks stay addressable until their turn, so an earlier callback
/// can still cancel a later one in the same batch.
#[derive(Default)]
pub struct Immediates {
    proto: Option<Value>,
    bind: Option<Value>,
    next_id: u64,
    init: Option<Value>,
    pending: ReadyQueue<Option<HostHandle>>,
    active: ReadyQueue<Option<HostHandle>>,
    referenced: usize,
}

impl Immediates {
    fn schedule(&mut self, callback: Value, args: Vec<Value>, receiver: Option<HostHandle>) -> u64 {
        self.next_id += 1;
        self.pending.push(self.next_id, receiver, callback, args);
        self.referenced += 1;
        self.next_id
    }

    fn entry(&mut self, id: u64) -> Option<&mut Callback> {
        self.pending
            .slot(id)
            .or_else(|| self.active.slot(id))?
            .as_mut()
            .map(|(_, entry)| entry)
    }

    fn set_ref(&mut self, id: u64, referenced: bool) {
        let slot = self.pending.slot(id).or_else(|| self.active.slot(id));
        if let Some(Some((_, entry))) = slot {
            update_ref(&mut self.referenced, entry.reference(), referenced);
        }
    }

    pub fn has_pending(&self) -> bool {
        self.referenced != 0
    }

    pub fn is_empty(&self) -> bool {
        self.pending.live == 0 && self.active.live == 0
    }

    pub fn begin_phase(&mut self) {
        if self.active.live == 0 {
            std::mem::swap(&mut self.active, &mut self.pending);
        }
    }

    pub fn pop_active(&mut self) -> Option<(Value, Value, Vec<Value>, AsyncScope)> {
        // Remove the reference before invoking JS, but keep the exact handle as this.
        let (receiver, entry) = self.active.pop()?;
        let (callback, args, scope) = entry.claim(&mut self.referenced);
        Some((
            callback,
            receiver.map_or(Value::Undefined, HostHandle::into_value),
            args,
            scope,
        ))
    }

    fn cancel(&mut self, id: u64) {
        if let Some(referenced) = self.pending.cancel(id).or_else(|| self.active.cancel(id)) {
            self.referenced -= usize::from(referenced);
        }
    }

    pub fn take(&mut self) -> Vec<(Value, Vec<Value>, AsyncScope)> {
        let mut batch = Vec::with_capacity(self.active.live + self.pending.live);
        while !self.is_empty() {
            self.begin_phase();
            batch.extend(std::iter::from_fn(|| {
                self.pop_active()
                    .map(|(cb, _, args, scope)| (cb, args, scope))
            }));
        }
        batch
    }
}

fn update_ref(count: &mut usize, current: &mut bool, referenced: bool) {
    if *current != referenced {
        if referenced {
            *count += 1;
        } else {
            *count -= 1;
        }
        *current = referenced;
    }
}

struct Entry {
    callback: Value,
    args: Vec<Value>,
    /// `Some(period)` for `setInterval`: reschedule after each firing.
    repeat: Option<Duration>,
    scope: AsyncScope,
    referenced: bool,
}

/// The timer heap. Cancellation is lazy: `clear*` removes the entry; stale heap nodes are
/// skipped when they surface, with occasional compaction to reclaim stale nodes.
#[derive(Default)]
pub struct Timers {
    proto: Option<Value>,
    bind: Option<Value>,
    init: Option<Value>,
    next_id: u64,
    ready: ReadyQueue<Instant>,
    heap: BinaryHeap<Reverse<(Instant, u64)>>,
    entries: HashMap<u64, Entry>,
    referenced: usize,
}

impl Timers {
    fn schedule(
        &mut self,
        callback: Value,
        args: Vec<Value>,
        delay: Duration,
        repeat: bool,
    ) -> u64 {
        // Repeating timers must advance their next deadline after each firing.
        let delay = if repeat {
            delay.max(Duration::from_millis(1))
        } else {
            delay
        };
        self.next_id += 1;
        let id = self.next_id;
        self.referenced += 1;
        if delay.is_zero() {
            self.ready.push(id, Instant::now(), callback, args);
            return id;
        }
        self.entries.insert(
            id,
            Entry {
                callback,
                args,
                repeat: repeat.then_some(delay),
                referenced: true,
                scope: AsyncScope::default(),
            },
        );
        self.heap.push(Reverse((Instant::now() + delay, id)));
        id
    }

    fn clear(&mut self, id: u64) {
        if let Some(referenced) = self.ready.cancel(id) {
            self.referenced -= usize::from(referenced);
        } else if let Some(entry) = self.entries.remove(&id) {
            self.referenced -= usize::from(entry.referenced);
            self.compact_cancelled();
        }
    }

    fn compact_cancelled(&mut self) {
        if self.entries.is_empty() {
            self.heap = BinaryHeap::new();
            return;
        }

        // Keep small removals cheap; rebuild only when stale nodes accumulate.
        let retain_limit = self.entries.len().saturating_mul(2).saturating_add(32);
        if self.heap.len() > retain_limit {
            let entries = &self.entries;
            self.heap
                .retain(|Reverse((_, id))| entries.contains_key(id));
            self.heap.shrink_to_fit();
        }
    }

    /// Unreferenced timers may still fire while other work keeps the loop alive, but must not
    /// keep it alive themselves. Cancelling and unreferencing are deliberately distinct.
    pub fn has_pending(&self) -> bool {
        self.referenced != 0
    }

    fn set_ref(&mut self, id: u64, referenced: bool) {
        if let Some(Some((_, entry))) = self.ready.slot(id) {
            update_ref(&mut self.referenced, entry.reference(), referenced);
        } else if let Some(entry) = self.entries.get_mut(&id) {
            update_ref(&mut self.referenced, &mut entry.referenced, referenced);
        }
    }

    /// Merge the monotonic zero-delay FIFO and the deadline heap in (time, ID)
    /// order. Discard tombstones before choosing either queue.
    fn next(&mut self) -> Option<(Instant, u64, bool)> {
        while self
            .ready
            .slots
            .front()
            .is_some_and(|slot| slot.1.is_none())
        {
            self.ready.slots.pop_front();
        }
        let ready = self
            .ready
            .slots
            .front()
            .and_then(|(id, slot)| slot.as_ref().map(|(at, _)| (*at, *id)));
        while let Some(&Reverse((at, id))) = self.heap.peek() {
            if let Some((time, first)) = ready {
                if (time, first) < (at, id) {
                    return Some((time, first, true));
                }
            }
            if self.entries.contains_key(&id) {
                return Some((at, id, false));
            }
            self.heap.pop();
        }
        ready.map(|(at, id)| (at, id, true))
    }

    pub fn next_deadline(&mut self) -> Option<Instant> {
        self.next().map(|(at, _, _)| at)
    }

    /// Freeze both time and insertion order, including on coarse clocks where
    /// a zero-delay timer created by a callback can have the same timestamp.
    pub fn begin_phase(&mut self) -> Option<TimerPhase> {
        let deadline = self.next_deadline()?;
        let now = Instant::now();
        (deadline <= now).then_some(TimerPhase {
            now,
            last_id: self.next_id,
        })
    }

    /// Claim one due timer just before calling JS. Earlier callbacks can still
    /// clear later timers, and one-shot arguments move out without a clone.
    pub fn pop_due(&mut self, phase: &TimerPhase) -> Option<(Value, Vec<Value>, AsyncScope)> {
        while let Some((deadline, id, ready)) = self.next() {
            if deadline > phase.now || id > phase.last_id {
                break;
            }
            if ready {
                let (_, entry) = self.ready.pop()?;
                return Some(entry.claim(&mut self.referenced));
            }
            self.heap.pop();
            let hash_map::Entry::Occupied(slot) = self.entries.entry(id) else {
                continue;
            };
            let entry = slot.get();
            if let Some(period) = entry.repeat {
                // Keep the cadence on time, but coalesce missed ticks after a
                // stall instead of replaying them all before yielding to I/O.
                let next = deadline + period;
                let next = if next > phase.now {
                    next
                } else {
                    phase.now + period
                };
                self.heap.push(Reverse((next, id)));
                return Some((
                    entry.callback.clone(),
                    entry.args.clone(),
                    entry.scope.clone(),
                ));
            }
            let entry = slot.remove();
            self.referenced -= usize::from(entry.referenced);
            self.compact_cancelled();
            return Some((entry.callback, entry.args, entry.scope));
        }
        None
    }

    pub fn take_due(&mut self, now: Instant) -> Vec<(Value, Vec<Value>, AsyncScope)> {
        let phase = TimerPhase {
            now,
            last_id: self.next_id,
        };
        std::iter::from_fn(|| self.pop_due(&phase)).collect()
    }
}

pub struct TimerPhase {
    now: Instant,
    last_id: u64,
}

// These brands keep clearImmediate and clearTimeout independent even if
// handles share a numeric ID or their JS prototypes are changed.
const TIMEOUT: u8 = 1;
const IMMEDIATE: u8 = 2;

fn op_install_handles(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    ctx.host_mut::<Timers>().unwrap().proto = args.first().cloned();
    ctx.host_mut::<Immediates>().unwrap().proto = args.get(1).cloned();
    Ok(Value::Undefined)
}

// Enter JS at registration only while domains, async context or init hooks
// need it. Never retain a borrow of the queues across a reentrant JS call.
fn op_set_hooks(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let bind = args.first().filter(|v| v.is_callable()).cloned();
    let timers = ctx.host_mut::<Timers>().unwrap();
    timers.bind = bind.clone();
    timers.init = args.get(1).filter(|v| v.is_callable()).cloned();
    let init = timers.init.clone();
    let immediates = ctx.host_mut::<Immediates>().unwrap();
    immediates.bind = bind;
    immediates.init = init;
    Ok(Value::Undefined)
}

fn op_timer_id(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    Ok(args
        .first()
        .and_then(|v| ctx.host_handle_id(v, TIMEOUT))
        .map_or(Value::Undefined, |id| Value::Num(id as f64)))
}

fn schedule_op(ctx: &mut Ctx, args: &[Value], repeat: bool) -> Result<Value, Value> {
    let callback = match args.first() {
        Some(cb) if cb.is_callable() => cb.clone(),
        _ => {
            let kind = if repeat { "setInterval" } else { "setTimeout" };
            return Err(ctx.make_error("TypeError", format!("{kind} expects a function")));
        }
    };
    let callback = match ctx.host_mut::<Timers>().unwrap().bind.clone() {
        Some(bind) => ctx.invoke(bind, Value::Undefined, &[callback])?,
        None => callback,
    };
    let ms = match args.get(1) {
        Some(v) => ctx.coerce_number(v)?,
        None => 0.0,
    };
    let delay = Duration::from_millis(if ms.is_finite() && ms > 0.0 {
        ms as u64
    } else {
        0
    });
    let mut extra = Vec::new();
    if args.len() > 2 {
        extra.reserve_exact(args.len() - 1);
        extra.extend_from_slice(&args[2..]);
    }
    let scope = AsyncScope::context_only(ctx);
    let timers = ctx.host_mut::<Timers>().expect("timers state installed");
    let id = timers.schedule(callback.clone(), extra, delay, repeat);
    if let Some(Some((_, entry))) = timers.ready.slot(id) {
        entry.set_scope(scope);
    } else if let Some(entry) = timers.entries.get_mut(&id) {
        entry.scope = scope;
    }
    let Some(proto) = timers.proto.clone() else {
        return Ok(Value::Num(id as f64));
    };
    let init = timers.init.clone();
    let handle = HostHandle::new(&proto, TIMEOUT, id).into_value();
    if let Some(init) = init {
        ctx.invoke(
            init,
            Value::Undefined,
            &[
                handle.clone(),
                callback,
                Value::Bool(repeat),
                Value::str("Timeout"),
            ],
        )?;
    }
    Ok(handle)
}

fn op_set_timeout(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    schedule_op(ctx, args, false)
}

fn op_set_interval(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    schedule_op(ctx, args, true)
}

fn op_active_resources(ctx: &mut Ctx, _this: Value, _args: &[Value]) -> Result<Value, Value> {
    let timers = ctx
        .host_mut::<Timers>()
        .expect("timers installed")
        .referenced;
    let immediates = ctx
        .host_mut::<Immediates>()
        .expect("immediates installed")
        .referenced;
    let mut resources = Vec::with_capacity(timers + immediates);
    resources.resize_with(timers, || Value::str("Timeout"));
    resources.resize_with(timers + immediates, || Value::str("Immediate"));
    Ok(ctx.make_array(resources))
}

fn op_set_ref(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    if let Some(id) = args.first().and_then(Value::as_num_opt) {
        if id.is_finite() && id >= 0.0 {
            let referenced = matches!(args.get(1), Some(Value::Bool(true)));
            ctx.host_mut::<Timers>()
                .expect("timers state installed")
                .set_ref(id as u64, referenced);
        }
    }
    Ok(Value::Undefined)
}

/// Convert a JavaScript number to a timer ID only when it is an exact integer that
/// round-trips through `u64`. Fractional values must not truncate onto a live timer,
/// and values `>= 2^64` must not saturate onto `u64::MAX`.
fn numeric_timer_id(id: f64) -> Option<u64> {
    if !(id.is_finite() && id >= 0.0 && id.fract() == 0.0 && id < u64::MAX as f64) {
        return None;
    }
    let converted = id as u64;
    (converted as f64 == id).then_some(converted)
}

/// Shared by `clearTimeout`/`clearInterval` (per spec either clears either kind). Unknown or
/// non-numeric ids are ignored.
fn op_clear_timer(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    if let Some(v) = args.first() {
        let id = ctx.coerce_number(v)?;
        if let Some(id) = numeric_timer_id(id) {
            let timers = ctx.host_mut::<Timers>().expect("timers state installed");
            timers.clear(id);
        }
    }
    Ok(Value::Undefined)
}

fn op_cancel_immediate(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    if let Some(id) = args.first().and_then(|v| ctx.host_handle_id(v, IMMEDIATE)) {
        ctx.host_mut::<Immediates>().unwrap().cancel(id);
    }
    Ok(Value::Undefined)
}

fn op_immediate_has_ref(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let id = args.first().and_then(|v| ctx.host_handle_id(v, IMMEDIATE));
    let queue = ctx.host_mut::<Immediates>().unwrap();
    Ok(Value::Bool(
        id.and_then(|id| queue.entry(id))
            .is_some_and(|entry| *entry.reference()),
    ))
}

fn op_set_immediate_ref(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    if let Some(id) = args.first().and_then(|v| ctx.host_handle_id(v, IMMEDIATE)) {
        let referenced = matches!(args.get(1), Some(Value::Bool(true)));
        ctx.host_mut::<Immediates>()
            .unwrap()
            .set_ref(id, referenced);
    }
    Ok(Value::Undefined)
}

fn op_set_immediate(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let callback = match args.first() {
        Some(cb) if cb.is_callable() => cb.clone(),
        _ => return Err(ctx.make_error("TypeError", "setImmediate expects a function")),
    };
    let scope = AsyncScope::context_only(ctx);
    let queue = ctx.host_mut::<Immediates>().expect("immediates installed");
    let (queue, callback) = if let Some(bind) = queue.bind.clone() {
        let bound = ctx.invoke(bind, Value::Undefined, &[callback])?;
        (ctx.host_mut::<Immediates>().unwrap(), bound)
    } else {
        (queue, callback)
    };
    let mut extra = Vec::new();
    if args.len() > 1 {
        extra.reserve_exact(args.len());
        extra.extend_from_slice(&args[1..]);
    }
    let receiver = queue
        .proto
        .as_ref()
        .map(|proto| HostHandle::new(proto, IMMEDIATE, queue.next_id + 1));
    let handle = receiver
        .as_ref()
        .map_or(Value::Undefined, HostHandle::value);
    let init = queue.init.clone();
    let id = queue.schedule(callback.clone(), extra, receiver);
    queue.entry(id).unwrap().set_scope(scope);
    if let Some(init) = init {
        ctx.invoke(
            init,
            Value::Undefined,
            &[
                handle.clone(),
                callback,
                Value::Bool(false),
                Value::str("Immediate"),
            ],
        )?;
    }
    Ok(handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unref_preserves_deadlines_and_callbacks_without_keeping_the_loop_alive() {
        let mut timers = Timers::default();
        let id = timers.schedule(Value::Undefined, vec![], Duration::ZERO, false);
        assert!(timers.has_pending());
        timers.set_ref(id, false);
        assert!(!timers.has_pending());
        assert!(timers.next_deadline().is_some());
        assert_eq!(timers.take_due(Instant::now()).len(), 1);
        assert!(timers.next_deadline().is_none());
    }

    #[test]
    fn cancelled_timers_dont_accumulate_behind_a_live_interval() {
        let mut timers = Timers::default();
        let period = Duration::from_secs(60);
        let id = timers.schedule(Value::Undefined, vec![], period, true);
        timers.set_ref(id, false);
        let deadline = timers.next_deadline().unwrap();

        for _ in 0..128 {
            let later = timers.schedule(Value::Undefined, vec![], period * 2, false);
            timers.clear(later);
        }

        assert_eq!(timers.entries.len(), 1);
        assert!(timers.heap.len() <= 34);
        assert!(!timers.has_pending());
        assert_eq!(timers.next_deadline(), Some(deadline));
        assert_eq!(timers.take_due(deadline).len(), 1);
        assert_eq!(timers.next_deadline(), Some(deadline + period));

        timers.clear(id);
        assert!(timers.heap.is_empty());
    }

    #[test]
    fn ref_and_cancel_are_independent_and_intervals_preserve_reference_state() {
        let mut timers = Timers::default();
        let id = timers.schedule(Value::Undefined, vec![], Duration::from_secs(1), true);
        timers.set_ref(id, false);
        let deadline = timers.next_deadline().unwrap();
        assert_eq!(timers.take_due(deadline).len(), 1);
        assert!(!timers.has_pending());
        assert!(timers.next_deadline().unwrap() > deadline);
        timers.set_ref(id, true);
        assert!(timers.has_pending());
        timers.clear(id);
        timers.set_ref(id, true);
        assert!(!timers.has_pending());
        assert!(timers.next_deadline().is_none());
    }

    #[test]
    fn repeating_timers_keep_a_positive_period() {
        for (requested, expected) in [
            (Duration::ZERO, Duration::from_millis(1)),
            (Duration::from_micros(500), Duration::from_millis(1)),
            (Duration::from_millis(4), Duration::from_millis(4)),
        ] {
            let mut timers = Timers::default();
            let id = timers.schedule(Value::Undefined, vec![], requested, true);
            assert_eq!(timers.entries[&id].repeat, Some(expected));
            let first = timers.next_deadline().unwrap();
            assert_eq!(timers.take_due(first).len(), 1);
            assert_eq!(timers.next_deadline(), Some(first + expected));
        }
    }

    #[test]
    fn stalled_interval_yields_after_one_tick() {
        let mut timers = Timers::default();
        let period = Duration::from_millis(1);
        let id = timers.schedule(Value::Undefined, vec![], period, true);
        let late = timers.next_deadline().unwrap() + Duration::from_secs(30);
        assert_eq!(timers.take_due(late).len(), 1);
        assert_eq!(timers.next_deadline(), Some(late + period));
        assert!(timers.take_due(late).is_empty());
        timers.clear(id);
        assert!(timers.take_due(late + period).is_empty());
        assert!(timers.next_deadline().is_none());
        assert!(!timers.has_pending());
    }

    #[test]
    fn cancellation_bounds_stale_immediate_ids_and_never_reuses_handles() {
        let mut queue = Immediates::default();
        let keep = queue.schedule(Value::Undefined, vec![], None);
        queue.set_ref(keep, false);
        for _ in 0..512 {
            let id = queue.schedule(Value::Undefined, vec![], None);
            queue.cancel(id);
            queue.cancel(id);
            queue.set_ref(id, true);
        }
        assert!(queue.pending.slots.len() <= 34);
        assert!(!queue.has_pending());
        assert_eq!(queue.take().len(), 1);
        assert!(queue.is_empty());
    }

    #[test]
    fn fifo_compaction_preserves_sparse_timer_ids_and_ref_counts() {
        let mut timers = Timers::default();
        let first = timers.schedule(Value::Num(1.0), vec![], Duration::ZERO, false);
        let delayed = timers.schedule(Value::Num(2.0), vec![], Duration::from_secs(60), false);
        for _ in 0..200 {
            let id = timers.schedule(Value::Undefined, vec![], Duration::ZERO, false);
            timers.clear(id);
        }
        let last = timers.schedule(Value::Num(3.0), vec![], Duration::ZERO, false);
        for id in [first, delayed, last] {
            timers.set_ref(id, false);
        }
        assert!(!timers.has_pending());
        timers.set_ref(last, true);
        timers.clear(first);
        let due = timers.take_due(Instant::now());
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].0.as_num_opt(), Some(3.0));
        assert!(!timers.has_pending());
        assert!(timers.next_deadline().is_some());
    }

    #[test]
    fn numeric_timer_id_rejects_fractions_and_saturating_bounds() {
        assert_eq!(numeric_timer_id(1.0), Some(1));
        assert_eq!(numeric_timer_id(0.0), Some(0));
        assert_eq!(numeric_timer_id(1.5), None);
        assert_eq!(numeric_timer_id(-1.0), None);
        assert_eq!(numeric_timer_id(f64::NAN), None);
        assert_eq!(numeric_timer_id(f64::INFINITY), None);
        assert_eq!(numeric_timer_id(u64::MAX as f64), None);
        assert_eq!(numeric_timer_id(2f64.powi(64)), None);
    }

    #[test]
    fn ready_queue_merges_by_deadline_and_id_and_respects_phase_boundary() {
        let mut timers = Timers::default();
        let first = timers.schedule(Value::Num(1.0), vec![], Duration::ZERO, false);
        let second = timers.schedule(Value::Num(2.0), vec![], Duration::from_secs(1), false);
        timers.schedule(Value::Num(3.0), vec![], Duration::ZERO, false);
        // Model a coarse clock without a sleep.
        let now = Instant::now();
        timers.heap.clear();
        timers.heap.push(Reverse((now, second)));
        for (_, entry) in &mut timers.ready.slots {
            entry.as_mut().unwrap().0 = now;
        }
        let phase = TimerPhase {
            now,
            last_id: first + 2,
        };
        timers.schedule(Value::Num(4.0), vec![], Duration::ZERO, false);
        timers.ready.slots.back_mut().unwrap().1.as_mut().unwrap().0 = now;
        for expected in [1.0, 2.0, 3.0] {
            assert_eq!(
                timers.pop_due(&phase).unwrap().0.as_num_opt(),
                Some(expected)
            );
        }
        assert!(timers.pop_due(&phase).is_none());
        assert_eq!(timers.take_due(now).len(), 1);
    }
}
