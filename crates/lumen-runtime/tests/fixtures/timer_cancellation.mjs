import assert from 'node:assert/strict';
import domain from 'node:domain';
import { AsyncLocalStorage, createHook, executionAsyncId } from 'node:async_hooks';

const storage = new AsyncLocalStorage();
const ids = new WeakMap();
const watched = new Map();
const lifecycleChecks = [];
const hook = createHook({
    init(id, type, trigger, resource) {
        if (type === 'Timeout') ids.set(resource, id);
    },
    before(id) { watched.get(id)?.push('before'); },
    after(id) { watched.get(id)?.push('after'); },
    destroy(id) { watched.get(id)?.push('destroy'); },
}).enable();

function watch(timer) {
    assert.notEqual(
        ids.get(timer),
        undefined,
        `timer ${Number(timer)} init ID: actual=${ids.get(timer)}, expected=a defined ID`,
    );
    const events = [];
    watched.set(ids.get(timer), events);
    return events;
}

function stallTimerDispatch() {
    // Make several interval periods overdue before the event loop can collect callbacks.
    const until = Date.now() + 10;
    while (Date.now() < until) {}
}

async function drainCallbacks() {
    await new Promise(resolve => setTimeout(resolve, 1));
    await new Promise(resolve => setImmediate(resolve));
}

for (const throwing of [false, true]) {
    const scope = domain.create();
    const expected = new Error('interval');
    const errors = [];
    scope.on('error', error => errors.push(error));
    let calls = 0;
    let timer;
    let events;
    scope.run(() => storage.run('interval', () => {
        timer = setInterval(function () {
            calls++;
            events.push('callback');
            assert.equal(
                this,
                timer,
                `interval throwing=${throwing} receiver: actual matches timer=${this === timer}, ` +
                    `actual ID=${Number(this)}, expected ID=${Number(timer)}`,
            );
            assert.equal(
                storage.getStore(),
                'interval',
                `interval throwing=${throwing} store: ` +
                    `actual=${storage.getStore()}, expected=interval`,
            );
            assert.equal(
                executionAsyncId(),
                ids.get(timer),
                `interval throwing=${throwing} execution ID: ` +
                    `actual=${executionAsyncId()}, expected=${ids.get(timer)}`,
            );
            clearInterval(timer);
            if (throwing) throw expected;
        }, 1);
        events = watch(timer);
    }));

    stallTimerDispatch();
    await drainCallbacks();
    clearInterval(timer);
    await drainCallbacks();

    const expectedErrors = throwing ? [expected] : [];
    const expectedEvents = ['before', 'callback', 'after', 'destroy'];
    const errorMessages = errors.map(error => error.message);
    assert.equal(
        calls,
        1,
        `interval throwing=${throwing} callback count: actual=${calls}, expected=1; ` +
            `errors=${JSON.stringify(errorMessages)}`,
    );
    assert.deepEqual(
        errors,
        expectedErrors,
        `interval throwing=${throwing} errors: actual=${JSON.stringify(errorMessages)}, ` +
            `expected=${JSON.stringify(expectedErrors.map(error => error.message))}`,
    );
    lifecycleChecks.push({
        label: `interval throwing=${throwing}`,
        actual: events,
        expected: expectedEvents,
    });
    assert.equal(
        storage.getStore(),
        undefined,
        `interval throwing=${throwing} caller store: ` +
            `actual=${storage.getStore()}, expected=undefined`,
    );
    assert(
        !process.domain,
        `interval throwing=${throwing} caller domain: ` +
            `actual=${process.domain}, expected=no active domain`,
    );
}

let cancelledCalls = 0;
let interval;
let timeout;
setTimeout(() => {
    clearTimeout(Number(interval));
    clearInterval(timeout);
}, 1);
interval = setInterval(() => cancelledCalls++, 1);
timeout = setTimeout(() => cancelledCalls++, 1);
const intervalEvents = watch(interval);
const timeoutEvents = watch(timeout);

stallTimerDispatch();
await drainCallbacks();

assert.equal(
    cancelledCalls,
    0,
    `cancelled callback count: actual=${cancelledCalls}, expected=0`,
);
lifecycleChecks.push(
    { label: 'cancelled interval', actual: intervalEvents, expected: ['destroy'] },
    { label: 'cancelled timeout', actual: timeoutEvents, expected: ['destroy'] },
);

// The embedder calls this after a subsequent runtime checkpoint. Node calls it at idle.
// A fixed number of timer callbacks does not guarantee deferred destruction has run.
globalThis.verifyTimerLifecycle = () => {
    for (const { label, actual, expected } of lifecycleChecks) {
        assert.deepEqual(
            actual,
            expected,
            `${label} lifecycle: actual=${JSON.stringify(actual)}, ` +
                `expected=${JSON.stringify(expected)}`,
        );
    }
    hook.disable();
};
process.once('beforeExit', globalThis.verifyTimerLifecycle);
