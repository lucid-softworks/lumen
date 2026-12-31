import assert from 'node:assert/strict';
import { promiseHooks } from 'node:v8';

async function checkRegistration(api) {
    const events = [];
    const callbacks = {};
    const phases = api === 'createHook'
        ? ['init', 'before', 'after', 'settled']
        : [api.slice(2).toLowerCase()];

    for (const phase of phases) {
        callbacks[phase] = (promise, parent) => {
            assert(promise instanceof Promise);
            events.push({ phase, promise, parent });
        };
    }

    const stop = api === 'createHook'
        ? promiseHooks.createHook(callbacks)
        : promiseHooks[api](callbacks[phases[0]]);
    assert.equal(typeof stop, 'function');

    const parent = Promise.resolve(42);
    const child = parent.then(value => value + 1);

    assert.equal(await child, 43);

    // Leave the promise continuation before checking its matching after event.
    await new Promise(resolve => setImmediate(resolve));

    function phasesFor(promise) {
        return events.filter(event => event.promise === promise).map(event => event.phase);
    }

    const expectedParent = phases.filter(phase => phase === 'init' || phase === 'settled');
    const expectedChild = ['init', 'before', 'settled', 'after']
        .filter(phase => phases.includes(phase));
    assert.deepEqual(phasesFor(parent), expectedParent);
    assert.deepEqual(phasesFor(child), expectedChild);

    if (phases.includes('init')) {
        const parentInit = events.find(event => event.phase === 'init' && event.promise === parent);
        const childInit = events.find(event => event.phase === 'init' && event.promise === child);
        assert.equal(parentInit.parent, undefined);
        assert.equal(childInit.parent, parent);
    }

    let otherCalls = 0;
    const stopOther = promiseHooks.onInit(() => otherCalls++);
    const pending = Promise.resolve().then(() => 7);

    stop();
    stop();

    const count = events.length;
    const otherCount = otherCalls;

    assert.equal(await pending, 7);
    await Promise.resolve().then(() => {});
    await new Promise(resolve => setImmediate(resolve));

    assert.equal(events.length, count);
    assert(otherCalls > otherCount);

    stopOther();

    const disposedOtherCount = otherCalls;

    await Promise.resolve().then(() => {});
    await new Promise(resolve => setImmediate(resolve));

    assert.equal(events.length, count);
    assert.equal(otherCalls, disposedOtherCount);
}
