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

use lumen_host::{ops, Ctx, Extension, Value};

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
                "scheduleImmediate" (1) => op_schedule_immediate,
                "setImmediateRef" (2) => op_set_immediate_ref,
                "cancelImmediate" (1) => op_cancel_immediate,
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

/// A phase takes only the IDs. Callbacks stay addressable until their turn,
/// so an earlier callback can still cancel a later one in the same batch.
#[derive(Default)]
pub struct Immediates {
    next_id: u64,
    pending: VecDeque<u64>,
    active: VecDeque<u64>,
    entries: HashMap<u64, Immediate>,
    referenced: usize,
}

struct Immediate {
    callback: Value,
    args: Vec<Value>,
    referenced: bool,
}

impl Immediates {
    fn schedule(&mut self, callback: Value, args: Vec<Value>) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.entries.insert(
            id,
            Immediate {
                callback,
                args,
                referenced: true,
            },
        );
        self.pending.push_back(id);
        self.referenced += 1;
        id
    }

    fn set_ref(&mut self, id: u64, referenced: bool) {
        if let Some(entry) = self.entries.get_mut(&id) {
            update_ref(&mut self.referenced, &mut entry.referenced, referenced);
        }
    }

    pub fn has_pending(&self) -> bool {
        self.referenced != 0
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Nested immediates go into the next phase. An interrupted runtime can
    /// resume the active queue without losing the remaining callback IDs.
    pub fn begin_phase(&mut self) {
        if self.active.is_empty() {
            std::mem::swap(&mut self.active, &mut self.pending);
        }
    }

    pub fn pop_active(&mut self) -> Option<(Value, Vec<Value>)> {
        while let Some(id) = self.active.pop_front() {
            if let Some(callback) = self.claim(id) {
                return Some(callback);
            }
        }
        None
    }

    fn claim(&mut self, id: u64) -> Option<(Value, Vec<Value>)> {
        let entry = self.entries.remove(&id)?;
        self.referenced -= usize::from(entry.referenced);
        Some((entry.callback, entry.args))
    }

    fn cancel(&mut self, id: u64) {
        if self.claim(id).is_none() {
            return;
        }
        // Bound stale IDs even if a script repeatedly schedules and cancels
        // without yielding. The active batch is already bounded by its snapshot.
        if self.entries.is_empty() {
            self.pending.clear();
            self.active.clear();
        } else if self.pending.len() > self.entries.len() * 2 + 32 {
            self.pending.retain(|id| self.entries.contains_key(id));
        }
    }

    pub fn take(&mut self) -> Vec<(Value, Vec<Value>)> {
        let mut batch = Vec::with_capacity(self.entries.len());
        while !self.is_empty() {
            self.begin_phase();
            batch.extend(std::iter::from_fn(|| self.pop_active()));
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
    referenced: bool,
}

/// The timer heap. Cancellation is lazy: `clear*` removes the entry; stale heap nodes are
/// skipped when they surface, with occasional compaction to reclaim stale nodes.
#[derive(Default)]
pub struct Timers {
    next_id: u64,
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
        self.entries.insert(
            id,
            Entry {
                callback,
                args,
                repeat: repeat.then_some(delay),
                referenced: true,
            },
        );
        self.referenced += 1;
        self.heap.push(Reverse((Instant::now() + delay, id)));
        id
    }

    fn clear(&mut self, id: u64) {
        if let Some(entry) = self.entries.remove(&id) {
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
        if let Some(entry) = self.entries.get_mut(&id) {
            update_ref(&mut self.referenced, &mut entry.referenced, referenced);
        }
    }

    /// When the loop may sleep until. Pops cancelled heap nodes so a cleared timer can't
    /// produce a busy-wakeup loop.
    pub fn next_deadline(&mut self) -> Option<Instant> {
        while let Some(Reverse((deadline, id))) = self.heap.peek().copied() {
            if self.entries.contains_key(&id) {
                return Some(deadline);
            }
            self.heap.pop();
        }
        None
    }

    /// Freeze both time and insertion order, including on coarse clocks where
    /// a zero-delay timer created by a callback can have the same timestamp.
    pub fn begin_phase(&self) -> Option<TimerPhase> {
        let Reverse((deadline, _)) = *self.heap.peek()?;
        let now = Instant::now();
        (deadline <= now).then_some(TimerPhase {
            now,
            last_id: self.next_id,
        })
    }

    /// Claim one due timer just before calling JS. Earlier callbacks can still
    /// clear later timers, and one-shot arguments move out without a clone.
    pub fn pop_due(&mut self, phase: &TimerPhase) -> Option<(Value, Vec<Value>)> {
        while let Some(Reverse((deadline, id))) = self.heap.peek().copied() {
            if deadline > phase.now || id > phase.last_id {
                break;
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
                return Some((entry.callback.clone(), entry.args.clone()));
            }
            let entry = slot.remove();
            self.referenced -= usize::from(entry.referenced);
            self.compact_cancelled();
            return Some((entry.callback, entry.args));
        }
        None
    }

    pub fn take_due(&mut self, now: Instant) -> Vec<(Value, Vec<Value>)> {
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

/// WHATWG timer-initialization steps, abridged: coerce the delay (NaN/negative -> 0), stash
/// callback + extra args, return the id as a Number.
fn schedule_op(ctx: &mut Ctx, args: &[Value], repeat: bool) -> Result<Value, Value> {
    let callback = match args.first() {
        Some(cb) if cb.is_callable() => cb.clone(),
        _ => {
            let kind = if repeat { "setInterval" } else { "setTimeout" };
            return Err(ctx.make_error("TypeError", format!("{kind} expects a function")));
        }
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
    let extra: Vec<Value> = args.iter().skip(2).cloned().collect();
    let timers = ctx.host_mut::<Timers>().expect("timers state installed");
    let id = timers.schedule(callback, extra, delay, repeat);
    Ok(Value::Num(id as f64))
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

/// Shared by `clearTimeout`/`clearInterval` (per spec either clears either kind). Unknown or
/// non-numeric ids are ignored.
fn op_clear_timer(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    if let Some(v) = args.first() {
        let id = ctx.coerce_number(v)?;
        if id.is_finite() && id >= 0.0 {
            let timers = ctx.host_mut::<Timers>().expect("timers state installed");
            timers.clear(id as u64);
        }
    }
    Ok(Value::Undefined)
}

fn op_cancel_immediate(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    if let Some(id) = args.first().and_then(Value::as_num_opt) {
        ctx.host_mut::<Immediates>().unwrap().cancel(id as u64);
    }
    Ok(Value::Undefined)
}

fn op_set_immediate_ref(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    if let Some(id) = args.first().and_then(Value::as_num_opt) {
        let referenced = matches!(args.get(1), Some(Value::Bool(true)));
        ctx.host_mut::<Immediates>()
            .unwrap()
            .set_ref(id as u64, referenced);
    }
    Ok(Value::Undefined)
}

// Preserve the raw global's return value for embedders.
fn op_set_immediate(ctx: &mut Ctx, this: Value, args: &[Value]) -> Result<Value, Value> {
    op_schedule_immediate(ctx, this, args)?;
    Ok(Value::Undefined)
}

fn op_schedule_immediate(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let callback = match args.first() {
        Some(cb) if cb.is_callable() => cb.clone(),
        _ => return Err(ctx.make_error("TypeError", "setImmediate expects a function")),
    };
    let id = ctx
        .host_mut::<Immediates>()
        .expect("immediates installed")
        .schedule(callback, args[1..].to_vec());
    Ok(Value::Num(id as f64))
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
        timers.clear(id);
        assert!(!timers.has_pending());
    }

    #[test]
    fn cancellation_bounds_stale_immediate_ids_and_never_reuses_handles() {
        let mut queue = Immediates::default();
        let keep = queue.schedule(Value::Undefined, vec![]);
        queue.set_ref(keep, false);
        for _ in 0..512 {
            let id = queue.schedule(Value::Undefined, vec![]);
            queue.cancel(id);
            queue.cancel(id);
            queue.set_ref(id, true);
        }
        assert!(queue.pending.len() <= 34);
        assert!(!queue.has_pending());
        assert_eq!(queue.take().len(), 1);
        assert!(queue.is_empty());
    }
}
