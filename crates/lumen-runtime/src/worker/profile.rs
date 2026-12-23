//! Only owned samples cross the thread boundary. The parent starts and stops
//! sessions directly, including when the worker is busy running synchronous JS.
use super::{registry, AtomicBool, Ctx, Mutex, Ordering, Value};
use std::time::Instant;

#[derive(Default)]
pub(super) struct Profiles {
    active: AtomicBool,
    sessions: Mutex<Vec<Session>>,
}

struct Session {
    id: u64,
    start: Instant,
    heap: bool,
    interval: u64,
    depth: usize,
    last: Option<u64>,
    samples: Vec<(u64, Vec<String>)>,
}

impl Profiles {
    pub(super) fn sample(&self, ctx: &Ctx) {
        if !self.active.load(Ordering::Acquire) {
            return;
        }
        let mut sessions = self.sessions.lock().unwrap();
        for session in sessions.iter_mut() {
            let current = if session.heap {
                ctx.allocated_object_bytes()
            } else {
                session.start.elapsed().as_micros() as u64
            };
            let last = session
                .last
                .get_or_insert(if session.heap { current } else { 0 });
            let delta = current.wrapping_sub(*last);
            if delta >= session.interval {
                *last = current;
                session
                    .samples
                    .push((delta, ctx.sample_stack(session.depth)));
            }
        }
    }
}

pub(super) fn start(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let [Value::Num(id), Value::Bool(heap), Value::Num(interval), Value::Num(depth)] = args else {
        return Err(ctx.make_error("TypeError", "invalid worker profile parameters"));
    };
    let Some(worker) = registry(ctx).workers.get(&(*id as u64)) else {
        return Ok(Value::Undefined);
    };
    if worker.stop.load(Ordering::Acquire) {
        return Ok(Value::Undefined);
    }
    let profiles = &worker.profiles;
    let mut sessions = profiles.sessions.lock().unwrap();
    if *heap && sessions.iter().any(|s| s.heap) {
        return Ok(Value::Null);
    }
    let id = sessions.last().map_or(1, |s| s.id + 1);
    sessions.push(Session {
        id,
        heap: *heap,
        interval: (*interval as u64).max(1),
        depth: (*depth as usize).min(256),
        start: Instant::now(),
        last: None,
        samples: Vec::new(),
    });
    profiles.active.store(true, Ordering::Release);
    Ok(Value::Num(id as f64))
}

pub(super) fn stop(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let [Value::Num(id), Value::Num(token)] = args else {
        return Err(ctx.make_error("TypeError", "invalid worker profile handle"));
    };
    let session = {
        let Some(worker) = registry(ctx).workers.get(&(*id as u64)) else {
            return Ok(Value::Undefined);
        };
        let profiles = &worker.profiles;
        let mut sessions = profiles.sessions.lock().unwrap();
        let Some(index) = sessions.iter().position(|s| s.id == *token as u64) else {
            return Ok(Value::Undefined);
        };
        let session = sessions.remove(index);
        profiles
            .active
            .store(!sessions.is_empty(), Ordering::Release);
        session
    };
    let elapsed = session.start.elapsed().as_micros() as f64;
    let rows = session
        .samples
        .into_iter()
        .map(|(delta, names)| {
            let stack = ctx.make_array(names.into_iter().rev().map(Value::from_string).collect());
            ctx.make_array(vec![Value::Num(delta as f64), stack])
        })
        .collect();
    Ok(ctx.make_array(vec![Value::Num(elapsed), ctx.make_array(rows)]))
}
