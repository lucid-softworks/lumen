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

let fractionalFired = false;
const fractionalTimer = setTimeout(() => {
    fractionalFired = true;
}, 20);
const fractionalEvents = watch(fractionalTimer);
clearTimeout(Number(fractionalTimer) + 0.5);
clearInterval(Number(fractionalTimer) + 0.5);
clearTimeout(NaN);
clearTimeout(Infinity);
clearTimeout(-1);
clearTimeout(0);
clearTimeout(Number.MAX_SAFE_INTEGER);
clearTimeout(2 ** 64);
await new Promise(resolve => setTimeout(resolve, 40));
assert.equal(
    fractionalFired,
    true,
    `fractional cancellation left timer active: actual fired=${fractionalFired}, expected=true`,
);
lifecycleChecks.push({
    label: 'fractional cancellation',
    actual: fractionalEvents,
    expected: ['before', 'after', 'destroy'],
});

let cancelledFired = false;
const cancelledTimer = setTimeout(() => {
    cancelledFired = true;
    throw new Error('Timer should have been cancelled');
}, 1000);
const cancelledEvents = watch(cancelledTimer);
clearTimeout(Number(cancelledTimer) + 0.5);
await drainCallbacks();
assert.equal(
    cancelledFired,
    false,
    `fractional cancellation callback: actual fired=${cancelledFired}, expected=false`,
);
assert.deepEqual(
    cancelledEvents,
    [],
    `fractional cancellation destroy: actual=${JSON.stringify(cancelledEvents)}, expected=[]`,
);
clearTimeout(Number(cancelledTimer));
clearInterval(cancelledTimer);
clearTimeout(Number(cancelledTimer));
await drainCallbacks();
assert.equal(
    cancelledFired,
    false,
    `valid cancellation callback: actual fired=${cancelledFired}, expected=false`,
);
lifecycleChecks.push({
    label: 'fractional then valid cancellation',
    actual: cancelledEvents,
    expected: ['destroy'],
});

let handleFired = false;
const handleTimer = setTimeout(() => {
    handleFired = true;
}, 20);
clearTimeout(handleTimer);
await new Promise(resolve => setTimeout(resolve, 40));
assert.equal(
    handleFired,
    false,
    `Timeout handle cancellation: actual fired=${handleFired}, expected=false`,
);

let numericFired = false;
const numericTimer = setTimeout(() => {
    numericFired = true;
}, 20);
clearInterval(Number(numericTimer));
await new Promise(resolve => setTimeout(resolve, 40));
assert.equal(
    numericFired,
    false,
    `numeric clearInterval cancellation: actual fired=${numericFired}, expected=false`,
);

for (const method of ['close', Symbol.dispose]) {
    const fired = [];
    const timer = setTimeout(() => fired.push('cancelled'), 1);
    const other = setTimeout(() => fired.push('other'), 1);
    const events = watch(timer);
    const otherId = Number(other);
    timer[Symbol.toPrimitive] = () => otherId;
    timer[method]();
    timer[method]();
    await drainCallbacks();
    assert.deepEqual(fired, ['other']);
    lifecycleChecks.push({
        label: `Timeout ${String(method)} with overridden conversion`,
        actual: events,
        expected: ['destroy'],
    });
}

// Keep this case last: Node can stall subsequent timers when a Timeout is
// cancelled in its own init hook. Use an immediate to reach the next checkpoint.
let cancelledOnInitId;
const cancelledOnInitEvents = [];
const cancelOnInit = createHook({
    init(id, type, trigger, resource) {
        if (type !== 'Timeout' || cancelledOnInitId !== undefined) return;
        cancelledOnInitId = id;
        watched.set(id, cancelledOnInitEvents);
        clearTimeout(resource);
    },
}).enable();

let firedOnInit = false;
setTimeout(() => {
    firedOnInit = true;
    throw new Error('Timeout cancelled during init should not fire');
}, 1);
cancelOnInit.disable();

assert.notEqual(cancelledOnInitId, undefined, 'Timeout cancelled during init must have an ID');
await new Promise(resolve => setImmediate(resolve));
assert.equal(firedOnInit, false, 'Timeout cancelled during init must not fire');
lifecycleChecks.push({
    label: 'Timeout cancelled during init',
    actual: cancelledOnInitEvents,
    expected: ['destroy'],
});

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
