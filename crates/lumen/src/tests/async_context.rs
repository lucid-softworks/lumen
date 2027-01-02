//! Async context propagation through promise jobs, driven only through the embedding methods
//! `capture_async_context` and `exchange_async_context`.

use crate::bytecode::Tier;
use crate::interpreter::{abrupt_value, Interp};
use crate::value::Value;
use crate::{Completion, Engine};
use std::rc::Rc;

const TIERS: [Tier; 3] = [Tier::Interp, Tier::Bytecode, Tier::Jit];

fn async_context(i: &mut Interp, _this: Value, _args: &[Value]) -> Result<Value, Value> {
    Ok(i.capture_async_context())
}

/// Switches the context without restoring it, the way a misbehaving job might.
fn set_async_context(i: &mut Interp, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let context = args.first().cloned().unwrap_or(Value::Undefined);
    Ok(i.exchange_async_context(context))
}

/// Calls `callback` with `context` current, restoring the previous context even if it throws.
fn run_in_context(i: &mut Interp, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let context = args.first().cloned().unwrap_or(Value::Undefined);
    let callback = args.get(1).cloned().unwrap_or(Value::Undefined);
    let previous = i.exchange_async_context(context);
    let result = i.call(callback, Value::Undefined, &[]);
    i.exchange_async_context(previous);
    result.map_err(abrupt_value)
}

fn engine_for(tier: Tier) -> Engine {
    let mut engine = Engine::new();
    engine.set_tier(tier);
    engine.set_tier_threshold(0);
    let global = engine.interp.global.clone();
    engine
        .interp
        .def_method(&global, "asyncContext", 0, async_context);
    engine
        .interp
        .def_method(&global, "setAsyncContext", 1, set_async_context);
    engine
        .interp
        .def_method(&global, "runInContext", 2, run_in_context);
    engine
}

fn eval(engine: &mut Engine, src: &str) -> String {
    match engine.eval(src, false).expect("parse") {
        Completion::Value(value) => value,
        Completion::Throw { name, message } => panic!("threw {name}: {message}"),
    }
}

/// Run `script` (which drains its jobs) on every tier, then evaluate `report`.
fn assert_on_every_tier(script: &str, report: &str, expected: &str) {
    for tier in TIERS {
        let mut engine = engine_for(tier);
        eval(&mut engine, script);
        assert_eq!(eval(&mut engine, report), expected, "{tier:?}");
    }
}

const LOG_IN_ORDER: &str = "log.join(' ') + ' | ' + String(asyncContext())";
const LOG_SORTED: &str = "log.sort().join(' ') + ' | ' + String(asyncContext())";

#[test]
fn no_context_is_undefined() {
    assert_on_every_tier(
        "var log = []; Promise.resolve().then(() => log.push(String(asyncContext())));",
        LOG_IN_ORDER,
        "undefined | undefined",
    );
}

#[test]
fn await_resumes_in_the_awaiting_context() {
    let script = r#"
        var log = [];
        async function task(tag) {
            log.push(tag + ':' + asyncContext());
            await null;
            log.push(tag + ':' + asyncContext());
            await Promise.resolve(1);
            log.push(tag + ':' + asyncContext());
            await new Promise(resolve => resolve(2));
            log.push(tag + ':' + asyncContext());
        }
        runInContext('A', () => task('a'));
        log.push('sync:' + asyncContext());
    "#;
    assert_on_every_tier(
        script,
        LOG_IN_ORDER,
        "a:A sync:undefined a:A a:A a:A | undefined",
    );
}

#[test]
fn concurrent_contexts_stay_separate() {
    let script = r#"
        var log = [];
        async function worker(tag, count) {
            for (let i = 0; i < count; i++) {
                await null;
                log.push(tag + '=' + asyncContext());
            }
        }
        runInContext('A', () => worker('a', 3));
        runInContext('B', () => worker('b', 3));
        worker('c', 2);
    "#;
    assert_on_every_tier(
        script,
        LOG_IN_ORDER,
        "a=A b=B c=undefined a=A b=B c=undefined a=A b=B | undefined",
    );
}

#[test]
fn nested_contexts_restore_the_enclosing_one() {
    let script = r#"
        var log = [];
        runInContext('outer', () => {
            Promise.resolve().then(() => log.push('outer-then:' + asyncContext()));
            runInContext('inner', async () => {
                await null;
                log.push('inner-await:' + asyncContext());
                runInContext('innermost', () => {
                    Promise.resolve().then(() => log.push('innermost-then:' + asyncContext()));
                });
                log.push('after-innermost:' + asyncContext());
            });
            log.push('back-in-outer:' + asyncContext());
        });
    "#;
    assert_on_every_tier(
        script,
        LOG_IN_ORDER,
        "back-in-outer:outer outer-then:outer inner-await:inner after-innermost:inner \
         innermost-then:innermost | undefined",
    );
}

#[test]
fn reactions_use_the_registration_context_not_the_settling_one() {
    let script = r#"
        var log = [];
        var resolveLater, rejectLater;
        runInContext('register', () => {
            new Promise(resolve => { resolveLater = resolve; })
                .then(v => log.push('fulfilled:' + v + ':' + asyncContext()));
            new Promise((_, reject) => { rejectLater = reject; })
                .catch(e => log.push('rejected:' + e + ':' + asyncContext()));
        });
        runInContext('settle', () => {
            resolveLater(1);
            rejectLater('x');
        });
        var settled = Promise.resolve(2);
        runInContext('late', () => settled.then(v => log.push('settled:' + v + ':' + asyncContext())));
    "#;
    assert_on_every_tier(
        script,
        LOG_IN_ORDER,
        "fulfilled:1:register rejected:x:register settled:2:late | undefined",
    );
}

#[test]
fn rejection_paths_keep_their_context() {
    let script = r#"
        var log = [];
        async function fails() {
            await null;
            throw new Error('boom');
        }
        async function catches() {
            try {
                await fails();
            } catch (e) {
                log.push('caught-' + e.message + ':' + asyncContext());
            }
            try {
                await Promise.reject('r');
            } catch (e) {
                log.push('caught-' + e + ':' + asyncContext());
            }
        }
        runInContext('A', catches);
        runInContext('B', () => fails().then(null, () => log.push('handler:' + asyncContext())));
        runInContext('C', () => Promise.resolve()
            .then(() => { throw 'thrown'; })
            .catch(e => log.push('chained-' + e + ':' + asyncContext())));
        runInContext('D', () => Promise.reject('rejected')
            .finally(() => log.push('finally:' + asyncContext()))
            .catch(() => log.push('after-finally:' + asyncContext())));
    "#;
    assert_on_every_tier(
        script,
        LOG_SORTED,
        "after-finally:D caught-boom:A caught-r:A chained-thrown:C finally:D handler:B | undefined",
    );
}

#[test]
fn thenable_jobs_capture_the_resolving_context() {
    let script = r#"
        var log = [];
        function thenable(tag) {
            return {
                then(resolve) {
                    log.push(tag + '-then:' + asyncContext());
                    resolve(tag);
                },
            };
        }
        runInContext('A', async () => {
            const value = await thenable('await');
            log.push(value + '-resumed:' + asyncContext());
        });
        runInContext('B', () => {
            new Promise(resolve => resolve(thenable('resolve')))
                .then(v => log.push(v + '-reaction:' + asyncContext()));
        });
        runInContext('C', () => Promise.resolve()
            .then(() => thenable('returned'))
            .then(v => log.push(v + '-reaction:' + asyncContext())));
        var pending, settle;
        runInContext('D', () => { pending = new Promise(resolve => { settle = resolve; }); });
        runInContext('E', () => settle(thenable('late')));
        runInContext('F', () => pending.then(v => log.push(v + '-reaction:' + asyncContext())));
    "#;
    assert_on_every_tier(
        script,
        LOG_SORTED,
        "await-resumed:A await-then:A late-reaction:F late-then:E resolve-reaction:B \
         resolve-then:B returned-reaction:C returned-then:C | undefined",
    );
}

#[test]
fn async_generator_steps_run_in_the_requesting_context() {
    let script = r#"
        var log = [];
        async function* steps() {
            log.push('start:' + asyncContext());
            await null;
            log.push('after-await:' + asyncContext());
            yield 1;
            log.push('resumed:' + asyncContext());
            await null;
            log.push('second-await:' + asyncContext());
            yield 2;
        }
        var it = steps();
        // The second request queues behind the first step, but still runs in its own context.
        runInContext('first', () => it.next()
            .then(r => log.push('first-result-' + r.value + ':' + asyncContext())));
        runInContext('second', () => it.next()
            .then(r => log.push('second-result-' + r.value + ':' + asyncContext())));
        runInContext('loop', async () => {
            async function* values() {
                yield 'x';
                await null;
                yield 'y';
            }
            for await (const value of values()) {
                log.push('for-await-' + value + ':' + asyncContext());
            }
        });
    "#;
    assert_on_every_tier(
        script,
        LOG_SORTED,
        "after-await:first first-result-1:first for-await-x:loop for-await-y:loop \
         resumed:second second-await:second second-result-2:second start:first | undefined",
    );
}

#[test]
fn jobs_cannot_leak_context_into_later_jobs_or_the_caller() {
    let script = r#"
        var log = [];
        runInContext('A', () => {
            Promise.resolve()
                .then(() => {
                    setAsyncContext('leaked');
                    throw new Error('x');
                })
                .catch(() => log.push('catch:' + asyncContext()));
            Promise.resolve().then(() => log.push('sibling:' + asyncContext()));
        });
        Promise.resolve().then(() => log.push('root:' + asyncContext()));
        // The checkpoint after this script runs with 'script' current, and must leave it there.
        setAsyncContext('script');
    "#;
    assert_on_every_tier(
        script,
        LOG_IN_ORDER,
        "sibling:A root:undefined catch:A | script",
    );
}

#[test]
fn optimized_promise_paths_keep_the_registration_context() {
    let script = r#"
        var log = [];
        runInContext('chain', () => {
            let p = Promise.resolve(0);
            for (const step of [1, 2, 3, 4, 5, 6, 7, 8]) p = p.then(x => x + step);
            p.then(v => log.push('chain-' + v + ':' + asyncContext()));
            let q = Promise.resolve(0);
            for (let i = 0; i < 16; i++) q = q.then(x => x + 1);
            q.then(v => log.push('links-' + v + ':' + asyncContext()));
        });
        runInContext('all', () => {
            Promise.all([1, 2, 3, 4, 5, 6, 7, 8].map(async x => x * 2))
                .then(v => log.push('mapped-' + v.length + ':' + asyncContext()));
            Promise.all([Promise.resolve(1), Promise.resolve(2)])
                .then(v => log.push('fulfilled-' + v.join('+') + ':' + asyncContext()));
        });
    "#;
    assert_on_every_tier(
        script,
        LOG_SORTED,
        "chain-36:chain fulfilled-1+2:all links-16:chain mapped-8:all | undefined",
    );
}

#[test]
fn inlined_awaits_keep_the_context() {
    // After `await null` the resumed job is alone in the queue, so the VM may run `sum` inline
    // instead of suspending on its promise.
    let script = r#"
        var log = [];
        async function sum(n) {
            let s = 0;
            for (let i = 0; i < n; i++) s += i;
            return s;
        }
        runInContext('inline', async () => {
            await null;
            const s = await sum(10);
            log.push('inline-' + s + ':' + asyncContext());
            await null;
            log.push('after-' + s + ':' + asyncContext());
        });
    "#;
    assert_on_every_tier(
        script,
        LOG_IN_ORDER,
        "inline-45:inline after-45:inline | undefined",
    );
}

#[test]
fn host_microtasks_capture_the_scheduling_context() {
    for tier in TIERS {
        let mut engine = engine_for(tier);
        eval(
            &mut engine,
            "var log = []; function record() { log.push(String(asyncContext())); }",
        );
        let global = Value::Obj(engine.interp.global.clone());
        let record = engine
            .interp
            .get_member(&global, "record")
            .ok()
            .expect("record is defined");

        let previous = engine.interp.exchange_async_context(Value::str("host"));
        engine
            .interp
            .enqueue_microtask_for_host(record.clone(), Value::Undefined);
        engine.interp.exchange_async_context(previous);
        engine
            .interp
            .enqueue_microtask_for_host(record, Value::Undefined);
        engine.interp.drain_microtasks_for_host();

        assert_eq!(
            eval(&mut engine, LOG_IN_ORDER),
            "host undefined | undefined",
            "{tier:?}"
        );
    }
}

#[test]
fn pending_reaction_contexts_are_collected_with_their_promise() {
    for tier in TIERS {
        let mut engine = engine_for(tier);
        // The context owns the promise, and the promise's reaction owns the context.
        eval(
            &mut engine,
            r#"
            var holder = {};
            runInContext(holder, () => {
                holder.pending = new Promise(() => {});
                holder.pending.then(() => {});
            });
            "#,
        );
        let global = Value::Obj(engine.interp.global.clone());
        let holder = engine
            .interp
            .get_member(&global, "holder")
            .ok()
            .expect("holder is defined");
        let weak = Rc::downgrade(holder.as_obj().unwrap());
        drop(holder);
        eval(&mut engine, "holder = undefined;");

        engine.interp.gc_collect();

        assert!(
            weak.upgrade().is_none(),
            "{tier:?}: context cycle survived collection"
        );
    }
}

#[test]
fn contexts_held_only_by_reactions_survive_collection() {
    for tier in TIERS {
        let mut engine = engine_for(tier);
        eval(
            &mut engine,
            r#"
            var log = [];
            var settle;
            runInContext({ tag: 'kept' }, () => {
                new Promise(resolve => { settle = resolve; })
                    .then(() => log.push(asyncContext().tag));
            });
            "#,
        );

        engine.interp.gc_collect();
        eval(&mut engine, "settle();");

        assert_eq!(
            eval(&mut engine, LOG_IN_ORDER),
            "kept | undefined",
            "{tier:?}"
        );
    }
}

#[test]
fn stepped_promise_all_resolves_in_the_registration_context() {
    // A host stepping one job at a time makes the fused `Promise.all(array.map(async ...))`
    // requeue its remaining work. The final step looks up `then` on the result array, which
    // runs this getter.
    let script = r#"
        var log = [];
        runInContext('collect', () => {
            Promise.all([1, 2, 3, 4, 5, 6, 7, 8].map(async x => x + 1))
                .then(values => log.push('all-' + values.length + ':' + asyncContext()));
        });
        Object.defineProperty(Array.prototype, 'then', {
            get() {
                log.push('then-lookup:' + asyncContext());
                return undefined;
            },
            configurable: true,
        });
    "#;
    for tier in TIERS {
        let mut engine = engine_for(tier);
        let program = crate::parser::parse_script(script, false)
            .unwrap_or_else(|error| panic!("{}", error.message));
        assert!(engine.interp.run_program(&program).is_ok(), "{tier:?}");

        while let Some(job) = engine.interp.microtasks.pop_front() {
            engine.interp.run_job(job, false);
        }

        assert_eq!(
            eval(
                &mut engine,
                &format!("delete Array.prototype.then; {LOG_IN_ORDER}")
            ),
            "then-lookup:collect all-8:collect | undefined",
            "{tier:?}"
        );
    }
}

#[test]
fn jobs_starting_without_context_cannot_leak_one() {
    assert_on_every_tier(
        r#"
        var seen = [];
        Promise.resolve().then(() => {
            setAsyncContext('entered');
        });
        Promise.resolve().then(() => {
            seen.push(String(asyncContext()));
            setAsyncContext('throwing');
            throw 'expected';
        }).catch(() => seen.push(String(asyncContext())));
        Promise.resolve().then(() => seen.push(String(asyncContext())));
        "#,
        "seen.join(',') + ' | ' + String(asyncContext())",
        "undefined,undefined,undefined | undefined",
    );
}

#[test]
fn await_resumes_in_the_suspended_functions_realm() {
    assert_on_every_tier(
        r#"
        var child = $262.createRealm().global;
        var log = [];
        child.log = log;
        child.eval(`
            const original = globalThis;
            (async () => {
                await 0;
                log.push(globalThis === original);
                try {
                    await Promise.reject(42);
                } catch (e) {
                    log.push(e === 42 && globalThis === original);
                }
            })();
        `);
        "#,
        "log.join(' ') + ' ' + (globalThis !== child)",
        "true true true",
    );
}
