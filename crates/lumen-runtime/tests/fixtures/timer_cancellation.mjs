import assert from 'node:assert/strict';
import domain from 'node:domain';
import { AsyncLocalStorage, createHook, executionAsyncId } from 'node:async_hooks';

const storage = new AsyncLocalStorage();
const ids = new WeakMap();
const watched = new Map();
const hook = createHook({
    init(id, type, trigger, resource) {
        if (type === 'Timeout') ids.set(resource, id);
    },
    before(id) { watched.get(id)?.push('before'); },
    after(id) { watched.get(id)?.push('after'); },
    destroy(id) { watched.get(id)?.push('destroy'); },
}).enable();

function watch(timer) {
    assert.notEqual(ids.get(timer), undefined);
    const events = [];
    watched.set(ids.get(timer), events);
    return events;
}

function stallTimerDispatch() {
    // Make several interval periods overdue before the event loop can collect callbacks.
    const until = Date.now() + 10;
    while (Date.now() < until) {}
}

async function checkpoint() {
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
            assert.equal(this, timer);
            assert.equal(storage.getStore(), 'interval');
            assert.equal(executionAsyncId(), ids.get(timer));
            clearInterval(timer);
            if (throwing) throw expected;
        }, 1);
        events = watch(timer);
    }));

    stallTimerDispatch();
    await checkpoint();
    clearInterval(timer);
    await checkpoint();

    assert.equal(calls, 1);
    assert.deepEqual(errors, throwing ? [expected] : []);
    assert.deepEqual(events, ['before', 'callback', 'after', 'destroy']);
    assert.equal(storage.getStore(), undefined);
    assert(!process.domain);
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
await checkpoint();

assert.equal(cancelledCalls, 0);
assert.deepEqual(intervalEvents, ['destroy']);
assert.deepEqual(timeoutEvents, ['destroy']);
hook.disable();
