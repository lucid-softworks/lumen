//! lumen-timers — the timer globals (`setTimeout`, `setInterval`, `clearTimeout`,
//! `clearInterval`, `setImmediate`) as an op crate.
//!
//! The ops only update local state in `OpState`; nothing here sleeps, spawns, or
//! fires. The runtime's event loop drives everything: it asks [`Timers::next_deadline`] how
//! long it may block, and fires [`Timers::take_due`] callbacks each turn. `setImmediate`
//! queues on a separate callback list for the loop's immediate phase, not on the timer heap.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::time::{Duration, Instant};

use lumen_host::{ops, AsyncScope, Ctx, Extension, Value};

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

/// Callbacks from setImmediate, separate from the ordinary host callback queue.
#[derive(Default)]
pub struct Immediates(Vec<(Value, Vec<Value>, AsyncScope)>);

impl Immediates {
    pub fn has_pending(&self) -> bool {
        !self.0.is_empty()
    }

    pub fn take(&mut self) -> Vec<(Value, Vec<Value>, AsyncScope)> {
        std::mem::take(&mut self.0)
    }
}

struct Entry {
    callback: Value,
    args: Vec<Value>,
    scope: AsyncScope,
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
}

impl Timers {
    fn schedule(
        &mut self,
        callback: Value,
        args: Vec<Value>,
        delay: Duration,
        repeat: bool,
        scope: AsyncScope,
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
                scope,
                repeat: repeat.then_some(delay),
                referenced: true,
            },
        );
        self.heap.push(Reverse((Instant::now() + delay, id)));
        id
    }

    fn clear(&mut self, id: u64) {
        if self.entries.remove(&id).is_some() {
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
        self.entries.values().any(|entry| entry.referenced)
    }

    fn set_ref(&mut self, id: u64, referenced: bool) {
        if let Some(entry) = self.entries.get_mut(&id) {
            entry.referenced = referenced;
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

    /// Callbacks due at `now`, earliest first. Intervals restart their period from `now`
    /// so missed periods produce one callback per batch; one-shots are removed.
    pub fn take_due(&mut self, now: Instant) -> Vec<(Value, Vec<Value>, AsyncScope)> {
        let mut due = Vec::new();
        while let Some(Reverse((deadline, id))) = self.heap.peek().copied() {
            if deadline > now {
                break;
            }
            self.heap.pop();
            let Some(entry) = self.entries.get(&id) else {
                continue; // cancelled
            };
            due.push((
                entry.callback.clone(),
                entry.args.clone(),
                entry.scope.clone(),
            ));
            match entry.repeat {
                Some(period) => self.heap.push(Reverse((now + period, id))),
                None => {
                    self.entries.remove(&id);
                }
            }
        }
        self.compact_cancelled();
        due
    }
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
    let scope = AsyncScope::context_only(ctx);
    let timers = ctx.host_mut::<Timers>().expect("timers state installed");
    let id = timers.schedule(callback, extra, delay, repeat, scope);
    Ok(Value::Num(id as f64))
}

fn op_set_timeout(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    schedule_op(ctx, args, false)
}

fn op_set_interval(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    schedule_op(ctx, args, true)
}

fn op_active_resources(ctx: &mut Ctx, _this: Value, _args: &[Value]) -> Result<Value, Value> {
    let mut resources: Vec<_> = ctx
        .host_mut::<Timers>()
        .expect("timers state installed")
        .entries
        .values()
        .filter(|entry| entry.referenced)
        .map(|_| Value::str("Timeout"))
        .collect();
    let immediates = ctx.host_mut::<Immediates>().expect("immediates installed");
    resources.extend(immediates.0.iter().map(|_| Value::str("Immediate")));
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

// Remove cancelled wrappers before the runtime decides whether an unref'd
// timer is kept alive by pending work. Already-dispatched wrappers check JS state.
fn op_cancel_immediate(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    if let Some(target) = args.first().and_then(Value::as_obj) {
        ctx.host_mut::<Immediates>()
            .unwrap()
            .0
            .retain(|(callback, _, _)| {
                !callback
                    .as_obj()
                    .is_some_and(|o| std::rc::Rc::ptr_eq(o, target))
            });
    }
    Ok(Value::Undefined)
}

/// Queue for the next immediate phase.
fn op_set_immediate(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let callback = match args.first() {
        Some(cb) if cb.is_callable() => cb.clone(),
        _ => return Err(ctx.make_error("TypeError", "setImmediate expects a function")),
    };
    let extra: Vec<Value> = args.iter().skip(1).cloned().collect();
    let scope = AsyncScope::context_only(ctx);
    ctx.host_mut::<Immediates>()
        .expect("timers state installed")
        .0
        .push((callback, extra, scope));
    Ok(Value::Undefined)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unref_preserves_deadlines_and_callbacks_without_keeping_the_loop_alive() {
        let mut timers = Timers::default();
        let id = timers.schedule(
            Value::Undefined,
            vec![],
            Duration::ZERO,
            false,
            AsyncScope::default(),
        );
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
        let id = timers.schedule(
            Value::Undefined,
            vec![],
            period,
            true,
            AsyncScope::default(),
        );
        timers.set_ref(id, false);
        let deadline = timers.next_deadline().unwrap();

        for _ in 0..128 {
            let later = timers.schedule(
                Value::Undefined,
                vec![],
                period * 2,
                false,
                AsyncScope::default(),
            );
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
        let id = timers.schedule(
            Value::Undefined,
            vec![],
            Duration::from_secs(1),
            true,
            AsyncScope::default(),
        );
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
    fn overdue_intervals_are_collected_once_before_they_can_be_cancelled() {
        let mut timers = Timers::default();
        let period = Duration::from_millis(1);
        let id = timers.schedule(
            Value::Undefined,
            vec![],
            period,
            true,
            AsyncScope::default(),
        );
        let first = timers.next_deadline().unwrap();
        let late = first + period * 10;

        let due = timers.take_due(late);

        assert_eq!(due.len(), 1);
        assert_eq!(timers.next_deadline(), Some(late + period));
        assert!(timers.take_due(late).is_empty());

        timers.clear(id);

        assert!(timers.take_due(late + period).is_empty());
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
            let id = timers.schedule(
                Value::Undefined,
                vec![],
                requested,
                true,
                AsyncScope::default(),
            );
            assert_eq!(timers.entries[&id].repeat, Some(expected));
            let first = timers.next_deadline().unwrap();
            assert_eq!(timers.take_due(first).len(), 1);
            assert_eq!(timers.next_deadline(), Some(first + expected));
        }
    }
}
