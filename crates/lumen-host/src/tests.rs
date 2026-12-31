use super::*;

/// The Phase-1 acceptance test: an external crate registers a native global and JS calls it.
fn host_add(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let a = ctx.coerce_number(args.first().unwrap_or(&Value::Undefined))?;
    let b = ctx.coerce_number(args.get(1).unwrap_or(&Value::Undefined))?;
    Ok(Value::Num(a + b))
}

fn eval_str(engine: &mut Engine, src: &str) -> String {
    match engine.eval(src, false).expect("parse") {
        Completion::Value(v) => v,
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }
}

#[test]
fn native_global_callable_from_js() {
    let mut engine = Engine::new();
    engine.define_global("hostAdd", 2, host_add);
    assert_eq!(eval_str(&mut engine, "hostAdd(2, 40)"), "42");
    // Coercion path (user valueOf) works, and a native fn is a real function object.
    assert_eq!(
        eval_str(&mut engine, "hostAdd({ valueOf: () => 1 }, '2.5')"),
        "3.5"
    );
    assert_eq!(eval_str(&mut engine, "typeof hostAdd"), "function");
    assert_eq!(eval_str(&mut engine, "hostAdd.length"), "2");
}

#[test]
fn extension_installs_state_globals_and_namespaces() {
    struct Counter(u32);
    fn bump(ctx: &mut Ctx, _this: Value, _args: &[Value]) -> Result<Value, Value> {
        let c = ctx.host_mut::<Counter>().expect("state_init ran");
        c.0 += 1;
        Ok(Value::Num(c.0 as f64))
    }
    static EXT: Extension = Extension {
        name: "counter",
        globals: ops!["bump" (0) => bump],
        namespaces: &[("counterNs", ops!["bumpToo" (0) => bump])],
        state_init: Some(|state| state.put(Counter(0))),
        js_init: None,
        js_init_snapshot: None,
    };
    let mut engine = Engine::new();
    install(&mut engine, std::slice::from_ref(&EXT));
    assert_eq!(eval_str(&mut engine, "bump(); bump()"), "2");
    assert_eq!(eval_str(&mut engine, "counterNs.bumpToo()"), "3");
}

#[test]
fn native_fn_survives_the_bytecode_tier() {
    // The embed hooks must work on every execution tier (a native call from JIT/bytecode
    // frames goes through the same Callable::Native dispatch, but verify, don't assume).
    let mut engine = Engine::new();
    engine.set_tier(lumen::bytecode::Tier::Bytecode);
    engine.set_tier_threshold(0);
    engine.define_global("hostAdd", 2, host_add);
    assert_eq!(
        eval_str(
            &mut engine,
            "function f() { let s = 0; for (let i = 0; i < 1000; i++) s = hostAdd(s, 1); return s } f(); f()"
        ),
        "1000"
    );
}

#[test]
fn call_function_reenters_the_engine() {
    let mut engine = Engine::new();
    match engine
        .eval("globalThis.cb = (x) => x * 2; 0", false)
        .unwrap()
    {
        Completion::Value(_) => {}
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
    let g = global_this(&mut engine);
    let cb = engine
        .ctx()
        .get_member(&g, "cb")
        .map_err(|_| ())
        .expect("cb defined");
    let out = engine
        .call_function(&cb, Value::Undefined, &[Value::Num(21.0)])
        .map_err(|_| "js threw")
        .expect("call ok");
    assert!(matches!(out, Value::Num(n) if n == 42.0));
}

fn global_this(engine: &mut Engine) -> Value {
    engine.global_this()
}

#[test]
fn microtask_hooks_drive_promises() {
    let mut engine = Engine::new();
    // Queue a reaction without draining: eval() drains at the end, so queue one from a
    // native call instead... simplest honest check: after eval, nothing pending; then a
    // manually enqueued callback via call_function leaves the queue drainable by hand.
    engine
        .eval(
            "globalThis.done = 0; Promise.resolve(1).then(v => done = v)",
            false,
        )
        .unwrap();
    // Engine::eval already ran the checkpoint: the reaction fired.
    assert_eq!(eval_str(&mut engine, "done"), "1");
    assert!(!engine.has_pending_jobs());
    // Now queue a job by calling a promise-creating function through call_function (which
    // does NOT run a microtask checkpoint) and drain it step by step.
    engine
        .eval(
            "globalThis.queue = () => { Promise.resolve(2).then(v => done = v) }",
            false,
        )
        .unwrap();
    let queue = {
        let g = global_this(&mut engine);
        engine
            .ctx()
            .get_member(&g, "queue")
            .map_err(|_| ())
            .unwrap()
    };
    engine
        .call_function(&queue, Value::Undefined, &[])
        .map_err(|_| "js threw")
        .unwrap();
    assert!(engine.has_pending_jobs());
    assert!(engine.run_one_job());
    engine.run_microtasks();
    assert!(!engine.has_pending_jobs());
    assert_eq!(eval_str(&mut engine, "done"), "2");
}

#[test]
fn resource_table_roundtrip() {
    let mut table = ResourceTable::default();
    let rid = table.add(String::from("a file handle"));
    assert!(table.has(rid));
    assert_eq!(*table.get::<String>(rid).unwrap(), "a file handle");
    assert!(table.get::<u32>(rid).is_none(), "downcast is type-checked");
    assert!(table.close(rid).is_some());
    assert!(!table.has(rid));
    assert!(table.is_empty());
}

#[test]
fn threadpool_completions_arrive() {
    let (tx, rx) = std::sync::mpsc::channel();
    let pool = ThreadPool::new(4, tx);
    for id in 0..16u64 {
        pool.spawn_blocking(id, move || {
            Box::new(id * 2) as Box<dyn std::any::Any + Send>
        });
    }
    let mut seen = std::collections::HashMap::new();
    for _ in 0..16 {
        let done = rx.recv().expect("completion");
        seen.insert(done.task, *done.result.downcast::<u64>().unwrap());
    }
    assert_eq!(seen.len(), 16);
    assert!((0..16).all(|id| seen[&id] == id * 2));
    drop(pool); // joins workers; must not deadlock
}

#[test]
fn threadpool_drains_and_closes_with_a_retained_handle() {
    let (tx, rx) = std::sync::mpsc::channel();
    let (closed_tx, closed_rx) = std::sync::mpsc::channel();
    let pool = ThreadPool::new(1, tx);
    let handle = pool.handle();
    for id in 0..4u64 {
        handle.spawn_blocking(id, move || Box::new(id));
    }

    let dropper = std::thread::spawn(move || {
        drop(pool);
        closed_tx.send(()).unwrap();
    });
    let closed = closed_rx.recv_timeout(std::time::Duration::from_secs(5));
    // Release the retained handle and join even if shutdown did not signal.
    drop(handle);
    dropper.join().unwrap();
    assert!(
        closed.is_ok(),
        "a retained handle must not keep the pool open"
    );

    let results: Vec<_> = rx
        .try_iter()
        .map(|entry| (entry.task, *entry.result.downcast::<u64>().unwrap()))
        .collect();
    assert_eq!(results, [(0, 0), (1, 1), (2, 2), (3, 3)]);
}

#[test]
fn threadpool_keeps_accepted_work_when_producers_race_shutdown() {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::{mpsc, Arc, Barrier};
    use std::time::{Duration, Instant};

    fn submit(handle: &SpawnHandle, id: u64) -> bool {
        match catch_unwind(AssertUnwindSafe(|| {
            handle.spawn_blocking(id, move || Box::new(id));
        })) {
            Ok(()) => true,
            Err(error) => {
                let message = error
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| error.downcast_ref::<&str>().copied());
                assert!(message.is_some_and(|msg| msg.contains("worker threads gone")));
                false
            }
        }
    }

    let (tx, rx) = mpsc::channel();
    let (closed_tx, closed_rx) = mpsc::channel();
    let pool = ThreadPool::new(4, tx);
    let handle = pool.handle();
    assert!(submit(&handle, 0));
    let gate = Arc::new(Barrier::new(5));
    let (accepted_tx, accepted_rx) = mpsc::channel();
    let writers: Vec<_> = (0..4u64)
        .map(|producer| {
            let gate = Arc::clone(&gate);
            let handle = handle.clone();
            let accepted_tx = accepted_tx.clone();
            std::thread::spawn(move || {
                gate.wait();
                let mut accepted = Vec::new();
                for offset in 0..8 {
                    let id = 1 + producer * 8 + offset;
                    if !submit(&handle, id) {
                        break;
                    }
                    accepted.push(id);
                }
                drop(handle);
                let _ = accepted_tx.send(accepted);
            })
        })
        .collect();
    let dropper = std::thread::spawn(move || {
        gate.wait();
        drop(pool);
        closed_tx.send(()).unwrap();
    });

    drop(accepted_tx);
    let deadline = Instant::now() + Duration::from_secs(5);
    let remaining = || deadline.saturating_duration_since(Instant::now());
    let mut accepted = vec![0u64];
    for _ in 0..writers.len() {
        accepted.extend(
            accepted_rx
                .recv_timeout(remaining())
                .expect("producer stopped"),
        );
    }
    for writer in writers {
        writer.join().unwrap();
    }
    closed_rx
        .recv_timeout(remaining())
        .expect("pool closed with a retained handle");
    assert!(
        !submit(&handle, 999),
        "a closed pool must reject submissions"
    );
    drop(handle);
    dropper.join().unwrap();

    let mut completed: Vec<_> = rx
        .try_iter()
        .map(|entry| (entry.task, *entry.result.downcast::<u64>().unwrap()))
        .collect();
    let mut expected: Vec<_> = accepted.into_iter().map(|id| (id, id)).collect();
    expected.sort_unstable();
    completed.sort_unstable();
    assert_eq!(completed, expected);
}

#[test]
fn static_glue_runs_once_and_keeps_nested_functions_alive_across_turns() {
    const GLUE: &str = r#"
        globalThis.boots++;
        (function () {
            let count = 40;
            globalThis.next = function next() { return ++count; };
            Promise.resolve().then(() => next());
        })();
    "#;
    static SNAPSHOT: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let bytes = SNAPSHOT.get_or_init(|| lumen::compile_snapshot(GLUE).unwrap());
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        eval_str(&mut engine, "globalThis.boots = 0");
        install(
            &mut engine,
            &[Extension {
                js_init: Some(GLUE),
                js_init_snapshot: Some(bytes),
                ..Extension::new("static")
            }],
        );
        assert_eq!(eval_str(&mut engine, "[boots, next()].join(',')"), "1,42");
        assert_eq!(
            eval_str(&mut engine, "next.toString()"),
            "function next() { return ++count; }"
        );
    }
}

#[test]
fn invalid_deferred_body_falls_back_before_any_glue_runs() {
    const GLUE: &str = "globalThis.boots++; function later() { return 'saved'; }";
    static DAMAGED: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let bytes = DAMAGED.get_or_init(|| {
        let mut bytes = lumen::compile_snapshot(GLUE).unwrap();
        // The first occurrence is the encoded literal, before the source table.
        let offset = bytes.windows(5).position(|s| s == b"saved").unwrap();
        bytes[offset] = 0xff;
        bytes
    });
    let mut engine = Engine::new();
    eval_str(&mut engine, "globalThis.boots = 0");
    assert!(engine.eval_static_snapshot(bytes, false).is_err());
    install(
        &mut engine,
        &[Extension {
            js_init: Some(GLUE),
            js_init_snapshot: Some(bytes),
            ..Extension::new("damaged")
        }],
    );
    assert_eq!(eval_str(&mut engine, "boots + later()"), "1saved");
}

#[test]
fn function_templates_keep_names_and_prototypes_local_to_each_function() {
    for _ in 0..2 {
        let mut engine = Engine::new();
        let result = eval_str(
            &mut engine,
            r#"
            function first(a, b) {}
            Object.defineProperty(first, "length", { value: 99 });
            first.prototype.marker = 1;
            function second(a, b = 1) {}
            const arrow = x => x;
            function* gen() {}
            [second.name, second.length, second.prototype.constructor === second,
             "marker" in second.prototype, arrow.name, arrow.length,
             "prototype" in arrow, gen.prototype.hasOwnProperty("constructor")].join(",");
            "#,
        );
        assert_eq!(result, "second,1,true,false,arrow,1,false,false");
    }
}

#[test]
fn task_liveness_counts_each_reference_once() {
    let mut tasks = TaskRegistry::default();
    let first = tasks.insert(
        Value::Undefined,
        None,
        |_, _| unreachable!(),
        AsyncScope::default(),
    );
    let last = tasks.insert(
        Value::Undefined,
        None,
        |_, _| unreachable!(),
        AsyncScope::default(),
    );
    tasks.set_unref(first);
    tasks.set_unref(first);
    assert!(tasks.has_ref_pending());
    tasks.take(last);
    assert!(!tasks.has_ref_pending());
    tasks.set_ref(last);
    assert!(!tasks.has_ref_pending());
    tasks.set_ref(first);
    tasks.set_ref(first);
    assert!(tasks.has_ref_pending());
    tasks.take(first);
    assert!(!tasks.has_ref_pending());
}
