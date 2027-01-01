use super::{eval_ok, test_runtime};
use lumen_host::{Completion, Tier, Value};
use std::process::Command;

fn node_output(source: &str) -> String {
    let output = Command::new("node")
        .args(["-e", source])
        .output()
        .expect("Node.js is required for async context differential tests");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("Node output is UTF-8")
}

fn assert_matches_node(source: &str) {
    let expected = node_output(source);
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let (mut runtime, output, errors) = test_runtime();
        runtime.engine().set_tier(tier);
        runtime.engine().set_tier_threshold(0);
        eval_ok(&mut runtime, source);
        assert_eq!(output.lines().join("\n") + "\n", expected, "{tier:?}");
        assert!(
            errors.lines().iter().all(|line| line.contains("DEP0172")),
            "{tier:?}: {:?}",
            errors.lines()
        );
    }
}

#[test]
fn async_local_storage_matches_node_without_promise_hooks() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let source = format!(
        "const fixturePath = {:?};\n{}",
        path.to_str().unwrap(),
        include_str!("fixtures/async_context.js"),
    );
    assert_matches_node(&source);
}

#[test]
fn async_local_storage_run_does_not_retain_fresh_bindings() {
    let (mut runtime, output, errors) = test_runtime();
    runtime
        .engine()
        .define_global("capture", 0, |ctx, _, _| Ok(ctx.capture_async_context()));
    runtime
        .engine()
        .define_global("exchange", 1, |ctx, _, args| {
            Ok(ctx.exchange_async_context(args.first().cloned().unwrap_or(Value::Undefined)))
        });
    eval_ok(
        &mut runtime,
        r#"
        const { AsyncLocalStorage } = require('node:async_hooks');
        const companion = new AsyncLocalStorage();
        companion.enterWith('keep');
        const initial = capture();
        const initialSize = initial instanceof Map ? initial.size : 0;
        for (let i = 0; i < 100; i++) {
            const fresh = new AsyncLocalStorage();
            fresh.run(i, () => companion.enterWith('keep-' + i));
            const current = capture();
            if (!(current instanceof Map) || current.size !== initialSize) {
                throw new Error('fresh ALS retained in context map: ' + (current && current.size));
            }
            if (current.has(fresh)) throw new Error('fresh ALS key remained bound');
            if (companion.getStore() !== 'keep-' + i) throw new Error('independent store lost');
        }
        try {
            new AsyncLocalStorage().run('throw', () => { throw new Error('fresh'); });
        } catch (error) {
            if (error.message !== 'fresh') throw error;
        }
        const afterThrow = capture();
        if (!(afterThrow instanceof Map) || afterThrow.size !== initialSize) {
            throw new Error('throwing run retained a fresh ALS binding');
        }
        const explicit = new AsyncLocalStorage({ defaultValue: 'def' });
        explicit.enterWith(undefined);
        explicit.run('value', () => {});
        if (explicit.getStore() !== undefined) throw new Error('explicit undefined was not restored');
        if (!capture().has(explicit)) throw new Error('explicit undefined binding was deleted');
        const beforeScope = capture();
        const beforeScopeSize = beforeScope instanceof Map ? beforeScope.size : 0;
        for (let i = 0; i < 100; i++) {
            const fresh = new AsyncLocalStorage();
            const scope = fresh.withScope(i);
            companion.enterWith('scope-' + i);
            scope.dispose();
            const current = capture();
            if (current.has(fresh)) throw new Error('withScope retained a fresh ALS binding');
            if (companion.getStore() !== 'scope-' + i) throw new Error('withScope lost independent store');
        }
        const afterScope = capture();
        if (!(afterScope instanceof Map) || afterScope.size !== beforeScopeSize) {
            throw new Error('withScope grew the active context map: ' + (afterScope && afterScope.size));
        }
        console.log(JSON.stringify({ size: afterScope.size, companion: companion.getStore() }));
        "#,
    );
    assert_eq!(output.lines(), [r#"{"size":2,"companion":"scope-99"}"#]);
    assert!(errors.lines().is_empty(), "{:?}", errors.lines());
}

#[test]
fn async_resources_and_hooks_match_node() {
    assert_matches_node(
        r#"
        const assert = require('node:assert/strict');
        const hooks = require('node:async_hooks');
        const storage = new hooks.AsyncLocalStorage();
        const labels = new Map();
        const events = [];
        const hook = hooks.createHook({
            init(id, type, trigger, resource) {
                if (type === 'Parent' || type === 'Child') {
                    labels.set(id, type);
                    events.push(['init', type, labels.get(trigger) || 'root']);
                }
            },
            before(id) { if (labels.has(id)) events.push(['before', labels.get(id)]); },
            after(id) { if (labels.has(id)) events.push(['after', labels.get(id)]); },
            destroy(id) { if (labels.has(id)) events.push(['destroy', labels.get(id)]); },
        }).enable();
        assert.equal(hook.enable(), hook);
        const parent = storage.run('parent', () => new hooks.AsyncResource('Parent'));
        let child;
        parent.runInAsyncScope(() => {
            assert.equal(hooks.executionAsyncId(), parent.asyncId());
            assert.equal(hooks.triggerAsyncId(), parent.triggerAsyncId());
            assert.equal(hooks.executionAsyncResource(), parent);
            assert.equal(storage.getStore(), 'parent');
            child = new hooks.AsyncResource('Child', { requireManualDestroy: true });
        });
        assert.equal(child.triggerAsyncId(), parent.asyncId());
        assert.throws(() => child.runInAsyncScope(() => { throw new Error('expected'); }));
        assert.equal(storage.getStore(), undefined);
        const receiver = { value: 4 };
        function add(value) { return this.value + value; }
        const bound = child.bind(add, receiver);
        assert.equal(bound.length, 1);
        assert.equal(bound(3), 7);
        assert.equal(bound.asyncResource, child);
        parent.emitDestroy().emitDestroy();
        child.emitDestroy();
        // A timer can expire before Node dispatches the pending destroy hooks.
        setImmediate(() => {
            hook.disable();
            console.log(JSON.stringify(events));
        });
    "#,
    );
}

#[test]
fn async_resource_collisions_and_nested_scopes_match_node() {
    assert_matches_node(include_str!("fixtures/async_resource_scope.js"));
}

#[test]
fn hook_membership_mutations_during_dispatch_match_node() {
    assert_matches_node(include_str!("fixtures/async_hook_membership.js"));
}

#[test]
fn async_hooks_compatibility_matches_node() {
    assert_matches_node(include_str!("fixtures/async_hooks_compat.js"));
}

fn whitebox_runtime() -> (crate::Runtime, super::Captured, super::Captured) {
    let mut runtime = crate::Runtime::new_without_node_glue();
    let out = super::Captured::default();
    let err = super::Captured::default();
    runtime
        .engine()
        .ctx()
        .op_state()
        .put(crate::console::ConsoleOut {
            out: Box::new(out.clone()),
            err: Box::new(err.clone()),
        });
    (runtime, out, err)
}

fn install_whitebox_async_context(runtime: &mut crate::Runtime) {
    eval_ok(
        runtime,
        r#"
        if (typeof require === 'function') {
            throw new Error('white-box runtime still loaded the production async context');
        }
        if (globalThis.__asyncContextOps === undefined) {
            throw new Error('white-box runtime is missing async context ops');
        }
        "#,
    );

    let implementation = include_str!("../../../lumen-node/src/js/async_context.js").replace(
        "    promiseHooks: v8PromiseHooks,\n  };",
        "    promiseHooks: v8PromiseHooks,\n    hookBookkeeping: () => ({ trackedDestroy: trackedDestroy.size, pendingDestroy: pendingDestroy.length }),\n  };",
    );
    assert!(
        implementation.contains("hookBookkeeping"),
        "white-box harness could not attach test-only bookkeeping"
    );
    eval_ok(
        runtime,
        &format!(
            r#"
            const __builtins = {{
                get() {{ return {{ deprecate(fn) {{ return fn; }} }}; }},
                set(_, exports) {{ globalThis.__whiteboxAsyncHooks = exports; }},
            }};
            {implementation}
            globalThis.__whiteboxAsyncContext = __asyncContext;
            "#
        ),
    );
}

fn whitebox_bookkeeping(runtime: &mut crate::Runtime, output: &super::Captured) -> (u64, u64) {
    eval_ok(
        runtime,
        r#"
        {
            const snapshot = __whiteboxAsyncContext.hookBookkeeping();
            console.log(snapshot.trackedDestroy + " " + snapshot.pendingDestroy);
        }
        "#,
    );
    let line = output.lines().into_iter().last().expect("bookkeeping");
    let (tracked, pending) = line.split_once(' ').expect("bookkeeping format");
    (
        tracked.parse().expect("trackedDestroy"),
        pending.parse().expect("pendingDestroy"),
    )
}

fn collect_and_checkpoint(runtime: &mut crate::Runtime) {
    runtime.engine().ctx().collect_garbage_for_host();
    eval_ok(runtime, "0");
}

#[test]
fn promise_hook_bookkeeping_does_not_grow_across_completed_batches() {
    let (mut public_runtime, _, public_errors) = test_runtime();
    eval_ok(
        &mut public_runtime,
        r#"
        const names = Object.getOwnPropertyNames(require('node:async_hooks'));
        if (names.includes('_hookBookkeeping') || names.includes('hookBookkeeping')) {
            throw new Error('async_hooks exposes test bookkeeping');
        }
        "#,
    );
    assert!(
        public_errors.lines().is_empty(),
        "{:?}",
        public_errors.lines()
    );

    let (mut runtime, output, errors) = whitebox_runtime();
    install_whitebox_async_context(&mut runtime);
    eval_ok(
        &mut runtime,
        r#"
        const { createHook } = __whiteboxAsyncHooks;
        globalThis.silentPromiseEvents = 0;
        const promiseIds = new Set();
        createHook({
            before() {},
        }).enable();
        globalThis.silentHook = createHook({
            trackPromises: false,
            init(id, type) { if (type === 'PROMISE') silentPromiseEvents++; },
            before(id) { if (promiseIds.has(id)) silentPromiseEvents++; },
            after(id) { if (promiseIds.has(id)) silentPromiseEvents++; },
            destroy(id) { if (promiseIds.has(id)) silentPromiseEvents++; },
        }).enable();
        globalThis.destroyHook = createHook({
            init(id, type) { if (type === 'PROMISE') promiseIds.add(id); },
            destroy() {},
        }).enable();
        globalThis.runPromiseBatch = async function () {
            const pending = [];
            for (let i = 0; i < 40; i++) {
                pending.push(Promise.resolve(i).then(value => value + 1));
            }
            await Promise.all(pending);
        };
        "#,
    );

    collect_and_checkpoint(&mut runtime);
    let baseline = whitebox_bookkeeping(&mut runtime, &output);

    let mut sizes = Vec::new();
    for _ in 0..5 {
        eval_ok(&mut runtime, "runPromiseBatch()");
        collect_and_checkpoint(&mut runtime);
        sizes.push(whitebox_bookkeeping(&mut runtime, &output));
    }

    eval_ok(
        &mut runtime,
        r#"
        destroyHook.disable();
        silentHook.disable();
        globalThis.held = [];
        for (let i = 0; i < 20; i++) held.push(Promise.resolve(i));
        "#,
    );
    collect_and_checkpoint(&mut runtime);
    let held = whitebox_bookkeeping(&mut runtime, &output);
    eval_ok(&mut runtime, "held = null");
    collect_and_checkpoint(&mut runtime);
    eval_ok(&mut runtime, "console.log('silent', silentPromiseEvents)");
    let released = whitebox_bookkeeping(&mut runtime, &output);
    let silent = output
        .lines()
        .into_iter()
        .find(|line| line.starts_with("silent "))
        .expect("silent promise events");

    assert!(
        sizes.iter().all(|size| *size == baseline),
        "tracked destroy bookkeeping diverged from baseline {baseline:?}: {sizes:?}"
    );
    assert_eq!(
        held, baseline,
        "disabling the last destroy hook still tracked newly created live promises"
    );
    assert!(
        released == baseline && silent == "silent 0",
        "released promises left extra bookkeeping or silent promise events: {released:?} silent={silent} vs {baseline:?}"
    );
    assert!(errors.lines().is_empty(), "{:?}", errors.lines());
}

#[test]
fn tracked_promises_survive_destroy_hook_disable_and_reenable() {
    let (mut runtime, output, errors) = whitebox_runtime();
    install_whitebox_async_context(&mut runtime);
    eval_ok(
        &mut runtime,
        r#"
        const { createHook } = __whiteboxAsyncHooks;
        const ids = new Set();
        globalThis.destroyCount = 0;
        globalThis.destroyHook = createHook({
            init(id, type) { if (type === 'PROMISE') ids.add(id); },
            destroy(id) { if (ids.has(id)) destroyCount++; },
        }).enable();
        globalThis.held = [];
        for (let i = 0; i < 10; i++) held.push(Promise.resolve(i));
        "#,
    );
    eval_ok(&mut runtime, "destroyHook.disable()");
    let disabled = whitebox_bookkeeping(&mut runtime, &output);
    eval_ok(
        &mut runtime,
        r#"
        destroyHook.enable();
        held = null;
        "#,
    );
    collect_and_checkpoint(&mut runtime);
    eval_ok(&mut runtime, "console.log('destroys', destroyCount)");
    let released = whitebox_bookkeeping(&mut runtime, &output);
    let destroys = output
        .lines()
        .into_iter()
        .find(|line| line.starts_with("destroys "))
        .and_then(|line| line.split_whitespace().nth(1).map(str::to_string))
        .and_then(|value| value.parse::<u64>().ok())
        .expect("destroy count");

    assert!(
        disabled.0 >= 10,
        "held promises lost destroy tracking while the hook was disabled: {disabled:?}"
    );
    assert!(
        destroys >= 10 && released.0 < disabled.0,
        "re-enabled destroy hook did not observe previously tracked promises: destroys={destroys} released={released:?}"
    );
    assert!(errors.lines().is_empty(), "{:?}", errors.lines());
}

#[test]
fn promises_collected_while_destroy_hooks_are_disabled_do_not_emit_later() {
    let (mut runtime, output, errors) = whitebox_runtime();
    install_whitebox_async_context(&mut runtime);
    eval_ok(
        &mut runtime,
        r#"
        const { createHook } = __whiteboxAsyncHooks;
        const ids = new Set();
        globalThis.destroyCount = 0;
        globalThis.destroyHook = createHook({
            init(id, type) { if (type === 'PROMISE') ids.add(id); },
            destroy(id) { if (ids.has(id)) destroyCount++; },
        }).enable();
        globalThis.held = [];
        for (let i = 0; i < 10; i++) held.push(Promise.resolve(i));
        destroyHook.disable();
        held = null;
        "#,
    );
    collect_and_checkpoint(&mut runtime);
    eval_ok(&mut runtime, "console.log('collected', destroyCount)");
    let collected = whitebox_bookkeeping(&mut runtime, &output);
    eval_ok(&mut runtime, "destroyHook.enable()");
    collect_and_checkpoint(&mut runtime);
    eval_ok(&mut runtime, "console.log('reenabled', destroyCount)");

    let collected_line = output
        .lines()
        .into_iter()
        .find(|line| line.starts_with("collected "))
        .expect("collected while disabled");
    let reenabled_line = output
        .lines()
        .into_iter()
        .find(|line| line.starts_with("reenabled "))
        .expect("after reenable");
    assert_eq!(
        collected_line, "collected 0",
        "destroy ran while the hook was disabled"
    );
    assert!(
        collected.0 < 10,
        "promises collected while disabled remained in trackedDestroy: {collected:?}"
    );
    assert_eq!(
        reenabled_line, "reenabled 0",
        "re-enabled hook received destroy for promises collected while disabled"
    );
    assert!(errors.lines().is_empty(), "{:?}", errors.lines());
}

#[test]
fn manual_async_resources_do_not_retain_destroy_ids_without_emit_destroy() {
    let (mut runtime, output, errors) = whitebox_runtime();
    install_whitebox_async_context(&mut runtime);
    eval_ok(
        &mut runtime,
        r#"
        const { AsyncResource, createHook } = __whiteboxAsyncHooks;
        globalThis.manualDestroys = 0;
        globalThis.autoDestroys = 0;
        globalThis.destroyHook = createHook({
            destroy(id) {
                if (globalThis.manualIds && manualIds.has(id)) manualDestroys++;
                if (globalThis.autoIds && autoIds.has(id)) autoDestroys++;
            },
        }).enable();
        globalThis.manualIds = new Set();
        globalThis.autoIds = new Set();
        globalThis.runManualBatch = function () {
            for (let i = 0; i < 40; i++) {
                const resource = new AsyncResource('manual', { requireManualDestroy: true });
                manualIds.add(resource.asyncId());
            }
        };
        "#,
    );

    collect_and_checkpoint(&mut runtime);
    let baseline = whitebox_bookkeeping(&mut runtime, &output);

    let mut sizes = Vec::new();
    for _ in 0..5 {
        eval_ok(&mut runtime, "runManualBatch()");
        collect_and_checkpoint(&mut runtime);
        sizes.push(whitebox_bookkeeping(&mut runtime, &output));
    }
    eval_ok(&mut runtime, "console.log('manual-gc', manualDestroys)");

    eval_ok(
        &mut runtime,
        r#"
        const emitted = new AsyncResource('manual-emit', { requireManualDestroy: true });
        manualIds.add(emitted.asyncId());
        emitted.emitDestroy();
        "#,
    );
    collect_and_checkpoint(&mut runtime);
    eval_ok(&mut runtime, "console.log('manual-emit', manualDestroys)");
    let after_emit = whitebox_bookkeeping(&mut runtime, &output);

    eval_ok(
        &mut runtime,
        r#"
        globalThis.autoResource = new AsyncResource('auto');
        autoIds.add(autoResource.asyncId());
        "#,
    );
    eval_ok(&mut runtime, "autoResource = null");
    runtime.engine().ctx().collect_garbage_for_host();
    eval_ok(&mut runtime, "console.log('auto-before-checkpoint', autoDestroys)");
    eval_ok(&mut runtime, "0");
    eval_ok(&mut runtime, "console.log('auto-after-checkpoint', autoDestroys)");
    let after_auto = whitebox_bookkeeping(&mut runtime, &output);

    let manual_gc = output
        .lines()
        .into_iter()
        .find(|line| line.starts_with("manual-gc "))
        .expect("manual gc destroys");
    let manual_emit = output
        .lines()
        .into_iter()
        .find(|line| line.starts_with("manual-emit "))
        .expect("manual emit destroys");
    let auto_before = output
        .lines()
        .into_iter()
        .find(|line| line.starts_with("auto-before-checkpoint "))
        .expect("auto destroy before checkpoint");
    let auto_after = output
        .lines()
        .into_iter()
        .find(|line| line.starts_with("auto-after-checkpoint "))
        .expect("auto destroy after checkpoint");

    assert!(
        sizes.iter().all(|size| *size == baseline),
        "manual resources retained destroy IDs after collection: baseline {baseline:?} batches {sizes:?}"
    );
    assert_eq!(
        manual_gc, "manual-gc 0",
        "discarded manual resources emitted automatic destroy callbacks"
    );
    assert_eq!(
        manual_emit, "manual-emit 1",
        "explicit emitDestroy did not deliver a destroy callback"
    );
    assert_eq!(
        after_emit, baseline,
        "explicit emitDestroy left destroy bookkeeping above baseline: {after_emit:?} vs {baseline:?}"
    );
    assert_eq!(
        auto_before, "auto-before-checkpoint 0",
        "GC ran JavaScript for an automatically managed resource"
    );
    assert_eq!(
        auto_after, "auto-after-checkpoint 1",
        "automatically managed resource was not destroyed after collection"
    );
    assert_eq!(
        after_auto, baseline,
        "automatic destruction left destroy bookkeeping above baseline: {after_auto:?} vs {baseline:?}"
    );
    assert!(errors.lines().is_empty(), "{:?}", errors.lines());
}

#[test]
fn emit_destroy_while_hooks_are_disabled_does_not_fire_after_reenable() {
    assert_matches_node(
        r#"
        const { AsyncResource, createHook } = require('node:async_hooks');
        const seen = [];
        const hook = createHook({
            destroy(id) { seen.push(id); },
        }).enable();
        const manual = new AsyncResource('manual', { requireManualDestroy: true });
        const automatic = new AsyncResource('auto');
        hook.disable();
        manual.emitDestroy();
        automatic.emitDestroy();
        hook.enable();
        setImmediate(() => {
            console.log(JSON.stringify({
                manual: seen.includes(manual.asyncId()),
                automatic: seen.includes(automatic.asyncId()),
            }));
        });
        "#,
    );
}

#[test]
fn mixed_track_promises_hooks_filter_every_promise_lifecycle_event() {
    assert_matches_node(
        r#"
        const { createHook } = require('node:async_hooks');
        const silent = { init: 0, before: 0, after: 0, destroy: 0 };
        const tracking = { init: 0, before: 0, after: 0, resolve: 0 };
        const promiseIds = new Set();
        createHook({
            trackPromises: false,
            init(id, type) { if (type === 'PROMISE') silent.init++; },
            before(id) { if (promiseIds.has(id)) silent.before++; },
            after(id) { if (promiseIds.has(id)) silent.after++; },
            destroy(id) { if (promiseIds.has(id)) silent.destroy++; },
        }).enable();
        createHook({
            init(id, type) { if (type === 'PROMISE') { promiseIds.add(id); tracking.init++; } },
            before(id) { if (promiseIds.has(id)) tracking.before++; },
            after(id) { if (promiseIds.has(id)) tracking.after++; },
            promiseResolve(id) { if (promiseIds.has(id)) tracking.resolve++; },
        }).enable();
        Promise.resolve().then(() => {});
        setImmediate(() => {
            console.log(JSON.stringify({ silent, tracking }));
        });
        "#,
    );
}

#[test]
fn async_resource_hook_store_changes_match_node() {
    assert_matches_node(
        r#"
        const assert = require('node:assert/strict');
        const { AsyncLocalStorage, AsyncResource, createHook, executionAsyncId } =
            require('node:async_hooks');
        const storage = new AsyncLocalStorage();
        const resource = storage.run('resource', () => new AsyncResource('scope'));
        const caller = executionAsyncId();
        const events = [];
        const hook = createHook({
            before(id) {
                if (id !== resource.asyncId()) return;
                assert.equal(executionAsyncId(), id);
                events.push(['before', storage.getStore()]);
                storage.enterWith('before');
            },
            after(id) {
                if (id !== resource.asyncId()) return;
                assert.equal(executionAsyncId(), id);
                events.push(['after', storage.getStore()]);
                storage.enterWith('after');
            },
        }).enable();

        storage.run('caller', () => {
            resource.runInAsyncScope(() => {
                assert.equal(executionAsyncId(), resource.asyncId());
                events.push(['callback', storage.getStore()]);
                storage.enterWith('callback');
            });
            assert.equal(executionAsyncId(), caller);
            events.push(['returned', storage.getStore()]);
        });
        hook.disable();
        assert.equal(storage.getStore(), undefined);
        assert.equal(executionAsyncId(), caller);
        console.log(JSON.stringify(events));
        "#,
    );
}

#[test]
fn failed_resource_lifecycle_operations_restore_state_and_flush_hook_updates() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        for phase in ["before", "after"] {
            let (mut runtime, _, errors) = test_runtime();
            runtime.engine().set_tier(tier);
            runtime.engine().set_tier_threshold(0);
            let source = format!(
                "const failingPhase = {phase:?};\n{}",
                r#"
                const assert = require('node:assert/strict');
                const async = require('node:async_hooks');
                const storage = new async.AsyncLocalStorage();
                const outer = storage.run('outer', () => new async.AsyncResource('outer'));
                const inner = storage.run('inner', () => new async.AsyncResource('inner'));
                const caller = async.executionAsyncId();
                const expected = new Error('lifecycle failure');
                let entered = false;
                let hook;
                const callbacks = {};
                callbacks[failingPhase] = id => {
                    if (id !== inner.asyncId()) return;
                    assert.equal(storage.getStore(), 'outer');
                    assert.equal(async.executionAsyncId(), inner.asyncId());
                    hook.disable();
                    storage.enterWith('failed hook');
                    throw expected;
                };
                hook = async.createHook(callbacks).enable();

                // Async hook errors normally terminate the process. Force reporting to throw
                // so cleanup can be checked without changing production exception semantics.
                const exit = process.exit;
                const write = process.stderr.write;
                process.exit = () => { throw expected; };
                process.stderr.write = () => true;
                try {
                    storage.run('caller', () => {
                        outer.runInAsyncScope(() => {
                            assert.throws(() => inner.runInAsyncScope(() => {
                                entered = true;
                                assert.equal(storage.getStore(), 'inner');
                                assert.equal(async.executionAsyncId(), inner.asyncId());
                            }), error => error === expected);
                            assert.equal(entered, failingPhase === 'after');
                            assert.equal(storage.getStore(), 'outer');
                            assert.equal(async.executionAsyncId(), outer.asyncId());
                            inner.runInAsyncScope(() => {
                                assert.equal(storage.getStore(), 'inner');
                                assert.equal(async.executionAsyncId(), inner.asyncId());
                            });
                            assert.equal(storage.getStore(), 'outer');
                            assert.equal(async.executionAsyncId(), outer.asyncId());
                        });
                        assert.equal(storage.getStore(), 'caller');
                        assert.equal(async.executionAsyncId(), caller);
                    });
                } finally {
                    process.exit = exit;
                    process.stderr.write = write;
                }
                assert.equal(storage.getStore(), undefined);
                assert.equal(async.executionAsyncId(), caller);
                "#,
            );
            eval_ok(&mut runtime, &source);
            assert!(
                errors.lines().is_empty(),
                "{tier:?}, {phase}: {:?}",
                errors.lines()
            );
            assert!(
                !runtime.engine().ctx().promise_hooks_enabled(),
                "deferred hook removal was not flushed: {tier:?}, {phase}"
            );
        }
    }
}

#[test]
fn v8_promise_hooks_match_node_traces() {
    let scenarios = include_str!("../../../lumen/src/tests/fixtures/promise_hooks.js");
    let source = format!(
        r#"
        globalThis.installHooks = callbacks => require('node:v8').promiseHooks.createHook(callbacks);
        {scenarios}
        const names = Object.keys(scenarios);
        function step() {{
            const name = names.shift();
            if (name === undefined) return;
            runScenario(name);
            setImmediate(() => {{ console.log(report(name)); step(); }});
        }}
        step();
    "#
    );
    assert_matches_node(&source);
}

#[test]
fn promise_destruction_is_delivered_after_gc_without_retaining_the_promise() {
    let (mut runtime, output, errors) = test_runtime();
    eval_ok(
        &mut runtime,
        r#"
        const { createHook } = require('node:async_hooks');
        let target;
        let insideGC = false;
        createHook({
            init(id, type) { if (type === 'PROMISE') target = id; },
            destroy(id) { if (id === target) console.log('destroy', insideGC); },
        }).enable();
        var held = Promise.resolve(1);
        held.self = held;
    "#,
    );

    assert!(matches!(
        runtime
            .engine()
            .eval("held = undefined; insideGC = true; 0", false)
            .unwrap(),
        Completion::Value(_)
    ));
    runtime.engine().ctx().collect_garbage_for_host();
    assert!(output.lines().is_empty(), "GC executed JavaScript");
    eval_ok(&mut runtime, "insideGC = false; 0");
    assert_eq!(output.lines(), ["destroy false"]);
    assert!(errors.lines().is_empty());
}

#[test]
fn native_task_callbacks_restore_registration_context_when_the_callback_throws() {
    let (mut runtime, output, errors) = test_runtime();
    runtime
        .engine()
        .define_global("capture", 0, |ctx, _, _| Ok(ctx.capture_async_context()));
    runtime
        .engine()
        .define_global("exchange", 1, |ctx, _, args| {
            Ok(ctx.exchange_async_context(args.first().cloned().unwrap_or(Value::Undefined)))
        });
    // This uses the host API directly, without a JS promise continuation hiding a missing
    // context switch around native dispatch.
    eval_ok(
        &mut runtime,
        "globalThis.done = () => { console.log(capture()); exchange('changed'); throw new Error('expected'); }; 0",
    );
    let global = runtime.engine().global_this();
    let callback = runtime
        .engine()
        .ctx()
        .member_get(&global, "done")
        .ok()
        .unwrap();
    runtime
        .engine()
        .ctx()
        .exchange_async_context(Value::str("registered"));
    runtime
        .spawn_blocking(|| Box::new(()), callback, |_, _| Ok(vec![]))
        .unwrap_or_else(|_| panic!("register task"));
    runtime
        .engine()
        .ctx()
        .exchange_async_context(Value::str("caller"));

    runtime.run_to_completion();

    assert_eq!(output.lines(), ["registered"]);
    assert_eq!(errors.lines(), ["Uncaught Error: expected"]);
    assert!(matches!(runtime.engine().eval("capture()", false).unwrap(),
        Completion::Value(value) if value == "caller"));
}

#[test]
fn network_callbacks_keep_server_and_client_contexts() {
    assert_matches_node(
        r#"
        const assert = require('node:assert/strict');
        const net = require('node:net');
        const { AsyncLocalStorage } = require('node:async_hooks');
        const storage = new AsyncLocalStorage();
        const observations = [];
        function observe(name) { observations.push([name, storage.getStore()]); }
        storage.run('server', () => {
            const server = net.createServer(socket => {
                observe('accept');
                socket.on('data', AsyncLocalStorage.bind(data => {
                    assert.equal(data.toString(), 'request');
                    observe('server-data');
                    socket.end('response');
                }));
            });
            server.listen(0, '127.0.0.1', () => {
                observe('listening');
                storage.run('client', () => {
                    const client = net.connect(server.address().port, '127.0.0.1');
                    client.on('connect', () => { observe('connect'); client.write('request'); });
                    client.on('data', data => {
                        assert.equal(data.toString(), 'response');
                        observe('client-data');
                    });
                    client.on('close', () => {
                        observe('client-close');
                        server.close(AsyncLocalStorage.bind(() => {
                            observe('server-close');
                            console.log(JSON.stringify(observations.sort((a, b) => a[0].localeCompare(b[0]))));
                        }));
                    });
                });
            });
        });
    "#,
    );
}

#[test]
fn promise_hook_errors_use_the_embedder_reporter_synchronously() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let (mut runtime, output, errors) = test_runtime();
        runtime.engine().set_tier(tier);
        runtime.engine().set_tier_threshold(0);
        eval_ok(
            &mut runtime,
            r#"
            const { promiseHooks } = require("node:v8");
            const error = new Error("init");
            globalThis.onerror = (_message, _file, _line, _column, reported) => {
                console.log("reported", reported === error);
                return true;
            };
            const stop = promiseHooks.onInit(() => {
                stop();
                throw error;
            });
            Promise.resolve();
            console.log("returned");
            "#,
        );
        assert_eq!(output.lines(), ["reported true", "returned"], "{tier:?}");
        assert!(errors.lines().is_empty(), "{tier:?}: {:?}", errors.lines());
    }
}

#[test]
fn promise_execution_ids_and_hook_disable_restore_the_parent() {
    assert_matches_node(
        r#"
        const assert = require('node:assert/strict');
        const async = require('node:async_hooks');
        const v8 = require('node:v8');
        const ids = new Map();
        let sequence = 0;
        const events = [];
        const hook = async.createHook({
            init(id, type, trigger, resource) {
                if (type === 'PROMISE') ids.set(resource, { id, trigger, label: ++sequence });
            },
            before(id) { assert.equal(async.executionAsyncId(), id); },
            after(id) { assert.equal(async.executionAsyncId(), id); },
        }).enable();
        const stop = v8.promiseHooks.onBefore(promise => {
            const info = ids.get(promise);
            assert.equal(async.executionAsyncResource(), promise);
            assert.equal(async.executionAsyncId(), info.id);
            assert.equal(async.triggerAsyncId(), info.trigger);
            events.push(info.label);
        });
        const first = Promise.resolve(1);
        const second = first.then(() => {
            assert.equal(ids.get(second).trigger, ids.get(first).id);
            hook.disable();
            stop();
        });
        setTimeout(() => {
            const root = new async.AsyncResource('restored');
            assert.equal(root.triggerAsyncId(), async.executionAsyncId());
            root.emitDestroy();
            console.log(JSON.stringify(events));
        }, 5);
    "#,
    );
}

#[test]
fn disable_enter_with_and_saved_contexts_match_node() {
    assert_matches_node(
        r#"
        const assert = require('node:assert/strict');
        const { AsyncLocalStorage } = require('node:async_hooks');
        const storage = new AsyncLocalStorage();
        const events = [];
        const snapshot = storage.run('saved', () => AsyncLocalStorage.snapshot());
        storage.enterWith('entered');
        queueMicrotask(() => events.push(storage.getStore()));
        storage.disable();
        assert.equal(storage.getStore(), undefined);
        assert.equal(snapshot(() => storage.getStore()), 'saved');
        storage.run('reenabled', () => assert.equal(storage.getStore(), 'reenabled'));
        assert.equal(snapshot(() => storage.getStore()), 'saved');
        setImmediate(() => console.log(JSON.stringify(events)));
    "#,
    );
}

#[test]
fn unhooked_promise_ids_and_nested_async_resources_match_node() {
    assert_matches_node(
        r#"
        const assert = require('node:assert/strict');
        const async = require('node:async_hooks');
        const events = [];
        const resource = new async.AsyncResource('manual');
        Promise.resolve().then(() => {
            events.push([async.executionAsyncId(), async.triggerAsyncId()]);
            resource.runInAsyncScope(() => {
                assert.equal(async.executionAsyncId(), resource.asyncId());
                assert.equal(async.executionAsyncResource(), resource);
            });
            events.push([async.executionAsyncId(), async.triggerAsyncId()]);
            resource.emitDestroy();
        });
        setImmediate(() => console.log(JSON.stringify(events)));
    "#,
    );
}

#[test]
fn message_channels_use_the_receiver_context() {
    assert_matches_node(
        r#"
        const assert = require('node:assert/strict');
        const { AsyncLocalStorage } = require('node:async_hooks');
        const { MessageChannel, BroadcastChannel } = require('node:worker_threads');
        const storage = new AsyncLocalStorage();
        const events = [];
        const channel = storage.run('port', () => new MessageChannel());
        const receiver = storage.run('broadcast', () => new BroadcastChannel('async-context-test'));
        const sender = new BroadcastChannel('async-context-test');
        channel.port2.onmessage = event => {
            events.push([event.data, storage.getStore()]);
            channel.port1.close();
            channel.port2.close();
            storage.run('sender', () => sender.postMessage('broadcast'));
        };
        receiver.onmessage = event => {
            events.push([event.data, storage.getStore()]);
            sender.close();
            receiver.close();
            console.log(JSON.stringify(events));
        };
        storage.run('sender', () => channel.port1.postMessage('port'));
    "#,
    );
}

#[test]
fn domains_isolate_concurrent_callbacks_and_route_async_errors() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let source = format!(
        r#"
        const fixturePath = {:?};
        const assert = require('node:assert/strict');
        const domain = require('node:domain');
        const fs = require('node:fs');
        const results = [];
        let errors = 0;
        for (const name of ['first', 'second']) {{
            const scope = domain.create();
            scope.on('error', error => {{
                assert.equal(error.domain, scope);
                assert.notEqual(process.domain, scope);
                results.push(['error', name, error.message]);
                errors++;
                if (errors === 4) setImmediate(() => {{
                    assert(!domain.active);
                    console.log(JSON.stringify(results.sort((a, b) => JSON.stringify(a).localeCompare(JSON.stringify(b)))));
                }});
            }});
            scope.run(() => {{
                assert.equal(process.domain, scope);
                fs.readFile(fixturePath, error => {{
                    assert.ifError(error);
                    assert.equal(domain.active, scope);
                    results.push(['file', name]);
                    throw new Error(name + '-file');
                }});
                setTimeout(() => {{
                    assert.equal(domain.active, scope);
                    results.push(['timer', name]);
                    throw new Error(name + '-timer');
                }}, 2);
                Promise.resolve().then(() => {{
                    assert.equal(domain.active, scope);
                    results.push(['promise', name]);
                }});
            }});
            assert(!domain.active);
        }}
    "#,
        path.to_str().unwrap()
    );
    assert_matches_node(&source);
}

#[test]
fn domains_bind_emitters_intercept_errors_and_preserve_catchable_throws() {
    assert_matches_node(
        r#"
        const assert = require('node:assert/strict');
        const domain = require('node:domain');
        const EventEmitter = require('node:events');
        const scope = domain.create();
        const other = domain.create();
        const errors = [];
        scope.on('error', error => {
            errors.push([error.message, error.domain === scope, error.domainThrown]);
        });
        let emitter;
        scope.run(() => { emitter = new EventEmitter(); });
        assert.equal(emitter.domain, scope);
        assert.equal(scope.members.length, 0);
        emitter.on('value', function (value) {
            assert.equal(this, emitter);
            assert.equal(domain.active, scope);
            assert.equal(value, 7);
        });
        assert(emitter.emit('value', 7));
        assert.equal(emitter.emit('error', new Error('emitter')), false);
        scope.add(emitter);
        assert.equal(scope.members.length, 0);
        scope.remove(emitter);
        other.add(emitter);
        scope.add(emitter);
        assert.equal(other.members.length, 0);
        assert.equal(scope.members.length, 1);
        function callback(value) {
            assert.equal(domain.active, scope);
            return this.offset + value;
        }
        const bound = scope.bind(callback);
        assert.equal(bound.domain, scope);
        assert.equal(bound.call({ offset: 3 }, 4), 7);
        assert.equal(scope.intercept(callback).call({ offset: 3 }, null, 4), 7);
        scope.intercept(callback)(new Error('intercept'));
        assert.throws(() => scope.run(() => { throw new Error('catchable'); }), /catchable/);
        assert.equal(domain.active, scope);
        scope.exit();
        scope.enter();
        other.enter();
        scope.exit();
        assert(!domain.active);
        assert.equal(domain._stack.length, 0);
        console.log(JSON.stringify(errors));
    "#,
    );
}

#[test]
fn domains_handle_unhandled_rejections_in_the_promise_domain() {
    assert_matches_node(
        r#"
        const assert = require('node:assert/strict');
        const domain = require('node:domain');
        const scope = domain.create();
        scope.on('error', error => {
            assert.equal(error.message, 'rejected');
            assert.equal(error.domain, undefined);
            assert.equal(error.domainThrown, undefined);
            assert.notEqual(process.domain, scope);
            console.log('handled rejection');
        });
        scope.run(() => {
            Promise.resolve().then(() => { throw new Error('rejected'); });
        });
    "#,
    );
}

#[test]
fn stores_do_not_enable_hooks_and_removing_hooks_restores_the_fast_path() {
    let (mut runtime, _, errors) = test_runtime();
    assert!(matches!(
        runtime.engine().ctx().capture_async_context(),
        Value::Undefined
    ));
    eval_ok(
        &mut runtime,
        r#"
        const { AsyncLocalStorage, createHook } = require('node:async_hooks');
        const store = new AsyncLocalStorage();
        store.run('value', () => Promise.resolve().then(() => store.getStore()));
    "#,
    );
    assert!(!runtime.engine().ctx().promise_hooks_enabled());
    eval_ok(
        &mut runtime,
        "globalThis.hook = createHook({ init() {} }).enable(); 0",
    );
    assert!(runtime.engine().ctx().promise_hooks_enabled());
    eval_ok(&mut runtime, "hook.disable(); 0");
    assert!(!runtime.engine().ctx().promise_hooks_enabled());
    assert!(errors.lines().is_empty());
}

#[test]
fn ordinary_resources_are_destroyed_after_collection_without_js_in_gc() {
    for track in ["", "trackPromises: false,"] {
        let (mut runtime, output, errors) = test_runtime();
        eval_ok(
            &mut runtime,
            r#"
        const { AsyncResource, createHook } = require('node:async_hooks');
        let resourceId;
        createHook({
            TRACK
            init(id, type) { if (type === 'Collectible') resourceId = id; },
            destroy(id) { if (id === resourceId) console.log('resource destroyed'); },
        }).enable();
        var resource = new AsyncResource('Collectible');
    "#
            .replace("TRACK", track)
            .as_str(),
        );
        runtime
            .engine()
            .eval("resource = undefined; 0", false)
            .unwrap();
        runtime.engine().ctx().collect_garbage_for_host();
        assert!(output.lines().is_empty());
        eval_ok(&mut runtime, "0");
        assert_eq!(output.lines(), ["resource destroyed"]);
        assert!(errors.lines().is_empty());
    }
}

#[test]
fn hook_validation_and_provider_constants_match_node() {
    assert_matches_node(
        r#"
        const async = require('node:async_hooks');
        const { promiseHooks } = require('node:v8');
        const errors = [];
        const operations = [
            () => async.createHook({ before: null }),
            () => new async.AsyncResource(),
            () => new async.AsyncResource('invalid', { triggerAsyncId: -2 }),
            () => promiseHooks.onInit(),
            () => promiseHooks.onBefore(null),
            () => promiseHooks.onSettled(async () => {}),
        ];
        for (const operation of operations) {
            try { operation(); errors.push('no error'); }
            catch (error) { errors.push(error.code); }
        }
        const events = [];
        const first = promiseHooks.onInit(() => events.push('first'));
        const second = promiseHooks.onInit(() => events.push('second'));
        Promise.resolve(1);
        first();
        first();
        Promise.resolve(2);
        second();
        console.log(JSON.stringify({ errors, events, providers: async.asyncWrapProviders }));
    "#,
    );
}

#[test]
fn tick_queue_preserves_context_through_nested_callbacks() {
    let source = r#"
        const { AsyncLocalStorage } = require('node:async_hooks');
        const storage = new AsyncLocalStorage();
        const seen = [];
        for (const name of ['first', 'second']) {
            storage.run(name, () => process.nextTick(() => {
                seen.push('tick:' + storage.getStore());
                process.nextTick(() => seen.push('nested:' + storage.getStore()));
                Promise.resolve().then(() => seen.push('promise:' + storage.getStore()));
            }));
        }
        Promise.resolve().then(() => seen.push('outside:' + storage.getStore()));
        setImmediate(() => console.log(JSON.stringify(seen.sort())));
    "#;
    let expected = node_output(source);
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        for cli in [false, true] {
            let (mut runtime, output, errors) = test_runtime();
            runtime.engine().set_tier(tier);
            runtime.engine().set_tier_threshold(0);
            if cli {
                runtime.throw_unhandled_rejections();
            }
            eval_ok(&mut runtime, source);
            assert_eq!(
                output.lines().join("\n") + "\n",
                expected,
                "{tier:?}, cli={cli}"
            );
            assert!(errors.lines().is_empty(), "{:?}", errors.lines());
        }
    }
}

#[test]
fn promise_hook_errors_in_onerror_do_not_reenter_reporting() {
    let (mut runtime, output, _) = test_runtime();
    eval_ok(
        &mut runtime,
        r#"
        const { promiseHooks } = require("node:v8");
        let count = 0;
        globalThis.onerror = () => { count++; Promise.resolve(); return true; };
        const stop = promiseHooks.onInit(() => { throw Error("hook"); });
        Promise.resolve(1);
        Promise.resolve(2);
        stop();
        console.log(count);
        "#,
    );
    assert_eq!(output.lines(), ["2"]);
}

#[test]
fn direct_native_module_context_is_scoped_to_entry() {
    let (mut runtime, _, _) = test_runtime();
    runtime
        .run_native("entry.mjs", true, |ctx| {
            assert!(ctx.evaluating_module());
            Ok(Value::Undefined)
        })
        .unwrap();
    assert!(!runtime.engine().ctx().evaluating_module());
    let result = runtime.run_native("throw.mjs", true, |ctx| {
        assert!(ctx.evaluating_module());
        Err(Value::from_string("failure".into()))
    });
    assert!(result.is_err());
    assert!(!runtime.engine().ctx().evaluating_module());
    runtime
        .run_native("entry.cjs", false, |ctx| {
            assert!(!ctx.evaluating_module());
            Ok(Value::Undefined)
        })
        .unwrap();
}
