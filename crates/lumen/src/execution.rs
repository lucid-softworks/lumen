//! Cooperative, sticky host cancellation. Native code polls at entry and loop headers.
//! Discard the engine after cancellation so author catch/finally blocks cannot resume
//! a stopped page.
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
pub struct ExecutionControl(Arc<State>);

#[derive(Default)]
struct State {
    cancelled: AtomicBool,
    #[cfg(test)]
    native_polls: AtomicU64,
    next_id: AtomicU64,
    deadlines: Mutex<Vec<(u64, Instant)>>,
}

impl ExecutionControl {
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Relaxed)
    }
    /// Start one bounded host operation. The earliest live guard wins, even when guards
    /// overlap across host threads and are dropped out of order.
    pub fn enter(&self, budget: Duration) -> ExecutionGuard {
        let id = self.0.next_id.fetch_add(1, Ordering::Relaxed);
        self.0
            .deadlines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((id, Instant::now() + budget));
        ExecutionGuard {
            control: self.clone(),
            id,
        }
    }
    pub(crate) fn expired(&self) -> bool {
        if self.is_cancelled() {
            return true;
        }
        let expired = self
            .0
            .deadlines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|(_, d)| Instant::now() >= *d);
        if expired {
            self.cancel();
        }
        expired
    }
}

pub struct ExecutionGuard {
    control: ExecutionControl,
    id: u64,
}
impl Drop for ExecutionGuard {
    fn drop(&mut self) {
        self.control
            .0
            .deadlines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(id, _)| *id != self.id);
    }
}

impl crate::interpreter::Interp {
    /// Install before evaluating author code. Compiled chunks cache their polling policy.
    pub fn set_execution_control(&mut self, control: ExecutionControl) {
        assert!(
            self.execution_control.is_some() || self.jit_layout.get().is_none(),
            "install execution control before compiling native code"
        );
        self.execution_control = Some(control);
        // A blocking Atomics.wait on this shared interpreter would bypass all safe points.
        self.can_block = false;
    }
    pub fn execution_cancelled(&self) -> bool {
        self.execution_control
            .as_ref()
            .is_some_and(ExecutionControl::is_cancelled)
    }
    #[inline]
    pub(crate) fn poll_execution(&mut self) -> Result<(), crate::interpreter::Abrupt> {
        // The interpreter's logical depth limit assumes a large host stack.
        // Dedicated workers have smaller downward-growing stacks. Also check
        // actual stack usage on paths such as proxy forwarding with no JS call.
        if self.worker_stack_floor != 0 {
            let marker = 0u8;
            let here = (&raw const marker) as usize;
            if self.worker_stack_floor == usize::MAX {
                // Win64 ARM runners use the default 1 MiB executable stack.
                let budget = if cfg!(all(windows, target_arch = "aarch64")) {
                    512 * 1024
                } else {
                    3 * 1024 * 1024
                };
                self.worker_stack_floor = here.saturating_sub(budget);
            } else if here < self.worker_stack_floor {
                return Err(self.throw("RangeError", "Maximum call stack size exceeded"));
            }
        }
        #[cfg(feature = "embed")]
        if let Some(sample) = &self.sample_hook {
            self.sample_tick = self.sample_tick.wrapping_add(1);
            if self.sample_tick & 63 == 0 {
                sample(self);
            }
        }
        if let Some(control) = &self.execution_control {
            self.execution_tick = self.execution_tick.wrapping_add(1);
            if control.is_cancelled() || (self.execution_tick & 1023 == 0 && control.expired()) {
                // A sticky host condition, not a JS exception authors can recover from. Every
                // catch/finally entry and VM instruction checks it before executing user code.
                return Err(crate::interpreter::Abrupt::Terminate);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
impl ExecutionControl {
    pub(crate) fn record_native_poll(&self) {
        self.0.native_polls.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(all(
    test,
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "windows", target_os = "macos")
))]
mod tests {
    use super::*;
    use crate::{Completion, Engine};
    #[test]
    fn nested_deadline_interrupts_sparse_reads_and_stays_cancelled() {
        let control = ExecutionControl::default();
        let mut engine = Engine::new();
        engine.interp.set_execution_control(control.clone());
        let outer = control.enter(Duration::from_secs(60));
        let inner = control.enter(Duration::ZERO);
        drop(outer);
        // Plain property misses can stay in native code for the entire search.
        let result = engine
            .eval("Array.prototype.includes.call({length: 100000}, 1)", false)
            .unwrap();
        assert!(matches!(result, Completion::Throw { .. }));
        drop(inner);
        assert!(control.is_cancelled());
        assert!(matches!(
            engine.eval("1 + 1", false).unwrap(),
            Completion::Throw { .. }
        ));
    }

    #[cfg(lumen_x64)]
    #[test]
    fn controlled_numeric_batches_revisit_header_with_live_locals() {
        let control = ExecutionControl::default();
        let mut engine = Engine::new();
        engine.interp.set_execution_control(control.clone());
        engine.set_tier(crate::bytecode::Tier::Jit);
        engine.set_tier_threshold(0);
        let _guard = control.enter(Duration::from_secs(60));
        let result = engine
            .eval(
                r#"
                function sum(n) {
                    var s = 0;
                    for (var i = 0; i < n; i++) s += i;
                    return s;
                }
                sum(8192)
                "#,
                false,
            )
            .unwrap();
        assert!(matches!(result, Completion::Value(s) if s == "33550336"));
        let polls = control.0.native_polls.load(Ordering::Relaxed);
        // Bounds catch both missing polls and accidentally disabling fusion.
        assert!((128..256).contains(&polls), "got {polls} polls");
        let result = engine
            .eval(
                r#"
                function bits(n) {
                    var s = 0;
                    for (var i = 0; i < n; i++) s ^= i;
                    return s;
                }
                if (bits(63) !== 63 || bits(64) !== 0 || bits(65) !== 64 ||
                    bits(8193) !== 8192 || sum(65.5) !== 2145) throw "batch";
                // Coercion must resume ordinary code when a local fails its guard.
                sum("67")
                "#,
                false,
            )
            .unwrap();
        assert!(matches!(result, Completion::Value(s) if s == "2211"));
        control.0.native_polls.store(0, Ordering::Relaxed);
        let result = engine
            .eval(
                r#"
                function affine(x, n) {
                    for (var i = 0; i < n; i++) x = (x + 3) | 0;
                    return x;
                }
                affine(7, 100000)
                "#,
                false,
            )
            .unwrap();
        assert!(matches!(result, Completion::Value(s) if s == "300007"));
        assert!((1..10).contains(&control.0.native_polls.load(Ordering::Relaxed)));
    }

    /// Run with --release --ignored --nocapture on each native backend.
    #[test]
    #[ignore = "throughput measurement"]
    fn controlled_search_throughput() {
        for controlled in [false, true] {
            let mut engine = Engine::new();
            let control = ExecutionControl::default();
            if controlled {
                engine.interp.set_execution_control(control.clone());
            }
            engine.set_tier_threshold(0);
            let _guard = control.enter(Duration::from_secs(60));
            let setup = r#"
                function search(a, x) {
                    for (let i = 0; i < a.length; ++i) if (a[i] === x) return i;
                    return -1;
                }
                const data = new Array(8192).fill(0);
                function batch() {
                    let sum = 0;
                    for (let j = 0; j < 512; ++j) sum += search(data, 1);
                    if (sum !== -512) throw Error("search mismatch");
                }
                batch();
            "#;
            assert!(matches!(engine.eval(setup, false), Ok(Completion::Value(_))));
            let mut samples = [Duration::ZERO; 7];
            for elapsed in &mut samples {
                let start = Instant::now();
                let result = engine.eval("batch()", false);
                *elapsed = start.elapsed();
                assert!(matches!(result, Ok(Completion::Value(_))));
            }
            samples.sort();
            eprintln!(
                "{} controlled={controlled} median={:?} polls={}",
                std::env::consts::ARCH,
                samples[3],
                control.0.native_polls.load(Ordering::Relaxed)
            );
        }
    }

    #[test]
    fn native_interrupt_deadline_and_external_cancel() {
        for source in [
            // Adding one at 2^53 rounds back to the same value. Polling must
            // remain bounded even when the induction variable never changes.
            "function stuck(i,n) { var s=0; for (; i<n; i++) s+=i; return s; }
             stuck(9007199254740992, Infinity)",
            "function spin(n) { try { for (var i=0; i<n; i++) {} }
              catch(e) { return 1; } } spin(Infinity)",
            "function search(a,x) {
               try {
                 for (;;) {
                   for (let i=0; i<a.length; ++i) if(a[i]===x) return i;
                 }
               } catch(e) { return 1; }
             } search(new Array(8192).fill(0), 1)",
        ] {
            for external in [false, true] {
                let control = ExecutionControl::default();
                let worker = control.clone();
                let (send, receive) = std::sync::mpsc::channel();
                std::thread::Builder::new()
                    .stack_size(16 << 20)
                    .spawn(move || {
                        let mut engine = Engine::new();
                        engine.interp.set_execution_control(worker.clone());
                        engine.set_tier_threshold(0);
                        let _guard =
                            worker.enter(Duration::from_millis(if external { 5000 } else { 100 }));
                        // With no calls in the body, only a native backedge can poll repeatedly.
                        let result = engine.eval(source, false).unwrap();
                        send.send(matches!(result, Completion::Throw { .. }))
                            .unwrap();
                    })
                    .unwrap();
                let mut started = Instant::now();
                if external {
                    let start = Instant::now();
                    while control.0.native_polls.load(Ordering::Relaxed) < 100 {
                        assert!(
                            start.elapsed() < Duration::from_secs(2),
                            "no native loop polls"
                        );
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    started = Instant::now();
                    control.cancel();
                }
                assert!(receive.recv_timeout(Duration::from_secs(3)).unwrap());
                eprintln!(
                    "{} external={external} elapsed {:?}",
                    std::env::consts::ARCH,
                    started.elapsed()
                );
                assert!(control.is_cancelled());
                assert!(control.0.native_polls.load(Ordering::Relaxed) >= 100);
            }
        }
    }
}
