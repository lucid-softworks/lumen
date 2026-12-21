//! Lazily started helpers for independent, owned filesystem work. Callers
//! keep working on the other half of a batch and always join before return.
use std::{
    collections::VecDeque,
    sync::{mpsc, Arc, Condvar, Mutex},
    thread,
};

type Task = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct State {
    queues: Vec<VecDeque<Task>>,
    urgent: VecDeque<Task>,
    next: usize,
    stop: bool,
}
impl State {
    fn take(&mut self, worker: usize) -> Option<Task> {
        self.urgent
            .pop_front()
            .or_else(|| self.queues[worker].pop_back())
            .or_else(|| self.queues.iter_mut().find_map(VecDeque::pop_front))
    }
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    ready: Condvar,
}

pub(super) struct Pool {
    limit: usize,
    shared: Arc<Shared>,
    threads: Mutex<Vec<thread::JoinHandle<()>>>,
}

impl Pool {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            shared: Default::default(),
            threads: Default::default(),
        }
    }

    // At most one outstanding task per caller. The disk gate bounds
    // submissions. Helpers never synchronously submit child tasks.
    pub fn submit<T: Send + 'static>(
        &self,
        urgent: bool,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> mpsc::Receiver<T> {
        let (tx, rx) = mpsc::sync_channel(1);
        let task: Task = Box::new(move || {
            let _ = tx.send(work());
        });
        let mut state = self.shared.state.lock().unwrap();
        let id = state.queues.len();
        if id < self.limit {
            let shared = self.shared.clone();
            if let Ok(handle) = thread::Builder::new()
                .name("pm-file".into())
                .spawn(move || loop {
                    let mut s = shared.state.lock().unwrap();
                    let task = loop {
                        if let Some(work) = s.take(id) {
                            break work;
                        }
                        if s.stop {
                            return;
                        }
                        s = shared.ready.wait(s).unwrap();
                    };
                    drop(s);
                    task();
                })
            {
                state.queues.push(VecDeque::new());
                self.threads.lock().unwrap().push(handle);
            }
        }
        if state.queues.is_empty() {
            drop(state);
            task();
        } else {
            let i = state.next % state.queues.len();
            state.next = state.next.wrapping_add(1);
            if urgent {
                state.urgent.push_back(task);
            } else {
                state.queues[i].push_back(task);
            }
            self.shared.ready.notify_one();
        }
        rx
    }
}
impl Drop for Pool {
    fn drop(&mut self) {
        self.shared.state.lock().unwrap().stop = true;
        self.shared.ready.notify_all();
        for t in self.threads.get_mut().unwrap().drain(..) {
            let _ = t.join();
        }
    }
}

#[test]
fn helpers_drain_and_inline() {
    for limit in [0, 2] {
        let pool = Pool::new(limit);
        let tasks: Vec<_> = (0..40)
            .map(|n| pool.submit(n % 3 == 0, move || n * n))
            .collect();
        drop(pool);
        for (n, t) in tasks.into_iter().enumerate() {
            assert_eq!(t.recv().unwrap(), n * n);
        }
    }
}
