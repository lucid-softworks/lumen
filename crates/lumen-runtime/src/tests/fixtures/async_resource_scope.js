const assert = require('node:assert/strict');
const { AsyncLocalStorage, AsyncResource, createHook, executionAsyncId, executionAsyncResource } =
    require('node:async_hooks');
const storage = new AsyncLocalStorage();
const resources = new Map();
const events = [];
const hook = createHook({
    init(id, type) {
        if (type === 'outer' || type === 'inner') resources.set(id, type);
    },
    before(id) { observe('before', id); },
    after(id) { observe('after', id); },
}).enable();

function observe(phase, id) {
    const name = resources.get(id);
    if (name === undefined) return;
    assert.equal(executionAsyncId(), id);
    const callerStore = name === 'outer' ? 'caller' : 'outer';
    assert.equal(storage.getStore(), callerStore);
    events.push([phase, name, storage.getStore()]);
}

function checkScope(resource, store) {
    assert.equal(storage.getStore(), store);
    assert.equal(executionAsyncId(), resource.asyncId());
}

for (const collision of ['_before', '_after', 'both']) {
    class Resource extends AsyncResource {
        _before() { throw new Error('before collision'); }
        _after() { throw new Error('after collision'); }
    }
    if (collision === '_before') delete Resource.prototype._after;
    if (collision === '_after') delete Resource.prototype._before;

    const outer = storage.run('outer', () => new Resource('outer'));
    const inner = storage.run('inner', () => new Resource('inner'));
    const caller = executionAsyncId();

    storage.run('caller', () => {
        for (const throwing of [false, true]) {
            const expected = new Error('callback');
            function callback(argument) {
                checkScope(outer, 'outer');
                assert.equal(this.value, 3);
                assert.equal(argument, 4);
                const nested = inner.runInAsyncScope(() => {
                    checkScope(inner, 'inner');
                    return 7;
                });
                assert.equal(nested, 7);
                checkScope(outer, 'outer');
                assert.throws(() => inner.runInAsyncScope(() => {
                    checkScope(inner, 'inner');
                    throw expected;
                }), error => error === expected);
                checkScope(outer, 'outer');
                if (throwing) throw expected;
                return 7;
            }

            if (throwing) {
                assert.throws(
                    () => outer.runInAsyncScope(callback, { value: 3 }, 4),
                    error => error === expected,
                );
            } else {
                assert.equal(outer.runInAsyncScope(callback, { value: 3 }, 4), 7);
            }
            assert.equal(storage.getStore(), 'caller');
            assert.equal(executionAsyncId(), caller);
        }
    });
    assert.equal(storage.getStore(), undefined);
    assert.equal(executionAsyncId(), caller);
}
hook.disable();

const callSite = { receiver: 'call site' };
const receiverCases = [
    { args: [], expected: callSite },
    { args: [undefined], expected: callSite },
    ...[null, false, 0, '', { receiver: 'fixed' }].map(value => ({
        args: [value],
        expected: value,
    })),
];

for (const useStatic of [false, true]) {
    for (const { args, expected } of receiverCases) {
        let resource;
        let shouldThrow = false;
        const failure = new Error('bound callback');

        function callback(value) {
            'use strict';
            if (useStatic) resource ??= executionAsyncResource();
            assert.equal(this, expected, 'bound callback receiver');
            assert.equal(value, 7, 'bound callback argument');
            checkScope(resource, 'bound');
            storage.run('nested bound', () => {
                assert.equal(storage.getStore(), 'nested bound');
                assert.equal(executionAsyncId(), resource.asyncId());
            });
            checkScope(resource, 'bound');
            if (shouldThrow) throw failure;
            return this;
        }

        const bound = storage.run('bound', () => {
            if (useStatic) return AsyncResource.bind(callback, 'BoundTest', ...args);
            resource = new AsyncResource('BoundTest');
            return resource.bind(callback, ...args);
        });
        assert.equal(bound.length, 1, 'bound callback arity');

        storage.run('caller', () => {
            const caller = executionAsyncId();
            assert.equal(bound.call(callSite, 7), expected, 'bound callback result');
            assert.equal(storage.getStore(), 'caller');
            assert.equal(executionAsyncId(), caller);
            shouldThrow = true;
            assert.throws(() => bound.call(callSite, 7), error => error === failure);
            assert.equal(storage.getStore(), 'caller', 'throwing bound callback caller store');
            assert.equal(executionAsyncId(), caller, 'throwing bound callback caller ID');
        });
        assert.equal(storage.getStore(), undefined);
        resource.emitDestroy();
    }
}

function receiver() {
    'use strict';
    return this;
}
assert.equal(AsyncResource.bind(receiver).call(callSite), callSite);
assert.equal(AsyncResource.bind(receiver, undefined, undefined).call(123), 123);

console.log(JSON.stringify(events));
