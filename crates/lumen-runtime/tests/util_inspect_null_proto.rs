use lumen_runtime::{Completion, Runtime};

#[test]
fn util_inspect_preserves_null_prototype_map_set_and_arraybuffer() {
    let source = r#"
        const { inspect } = require('node:util');

        const m = new Map([[1, 2]]);
        Object.setPrototypeOf(m, null);
        const mOut = inspect(m);
        if (!mOut.includes('Map(1)') || !mOut.includes('null prototype') || !mOut.includes('1 => 2')) {
            throw Error(`unexpected null-proto Map inspect: ${mOut}`);
        }

        const s = new Set([1]);
        Object.setPrototypeOf(s, null);
        const sOut = inspect(s);
        if (!sOut.includes('Set(1)') || !sOut.includes('null prototype') || !sOut.includes('{ 1 }')) {
            throw Error(`unexpected null-proto Set inspect: ${sOut}`);
        }

        const ab = new ArrayBuffer(3);
        Object.setPrototypeOf(ab, null);
        const abOut = inspect(ab);
        if (!abOut.includes('ArrayBuffer') || !abOut.includes('null prototype') || !abOut.includes('00 00 00')) {
            throw Error(`unexpected null-proto ArrayBuffer inspect: ${abOut}`);
        }

        const liveZero = new ArrayBuffer(0);
        const liveZeroOut = inspect(liveZero);
        if (liveZeroOut.includes('detached') || !liveZeroOut.includes('<>') || !liveZeroOut.includes('byteLength: 0')) {
            throw Error(`unexpected live zero-length ArrayBuffer inspect: ${liveZeroOut}`);
        }

        const detached = new ArrayBuffer(3);
        detached.transfer();
        if (!inspect(detached).includes('detached')) {
            throw Error(`missing detached marker: ${inspect(detached)}`);
        }

        const detachedNull = new ArrayBuffer(3);
        ArrayBuffer.prototype.transfer.call(Object.setPrototypeOf(detachedNull, null));
        const detachedNullOut = inspect(detachedNull);
        if (!detachedNullOut.includes('detached') || !detachedNullOut.includes('null prototype')) {
            throw Error(`unexpected detached null-proto ArrayBuffer inspect: ${detachedNullOut}`);
        }

        const lookalike = { __abMaxByteLength: 0, value: 42 };
        if (!inspect(lookalike).includes('value: 42')) {
            throw Error(`ordinary property lost: ${inspect(lookalike)}`);
        }

        const record = { value: 42 };
        Object.defineProperty(record, '__abMaxByteLength', { value: 0, writable: true });
        if (!inspect(record).includes('value: 42')) {
            throw Error(`ordinary descriptor-spoofed property lost: ${inspect(record)}`);
        }
        for (const prop of ['byteLength', 'detached', 'maxByteLength', 'resizable', 'immutable']) {
            const getter = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, prop).get;
            let threw = false;
            try { getter.call(record); } catch (e) { threw = e instanceof TypeError; }
            if (!threw) {
                throw Error(`ArrayBuffer.prototype.${prop} accepted descriptor-spoofed object`);
            }
        }

        const viewBuf = new Uint8Array([0x0a, 0x0b]).buffer;
        const viewBufOut = inspect(viewBuf);
        if (!viewBufOut.includes('0a 0b') || viewBufOut.includes('detached')) {
            throw Error(`unexpected view.buffer inspect: ${viewBufOut}`);
        }

        const frozen = Object.freeze(new ArrayBuffer(3));
        const frozenOut = inspect(frozen);
        if (!frozenOut.includes('ArrayBuffer') || !frozenOut.includes('00 00 00') || frozenOut.includes('detached')) {
            throw Error(`unexpected frozen ArrayBuffer inspect: ${frozenOut}`);
        }

        // Normal Map and Set keep their standard formatting.
        if (inspect(new Map([[1, 2]])) !== 'Map(1) { 1 => 2 }') {
            throw Error(`normal Map inspect changed: ${inspect(new Map([[1, 2]]))}`);
        }
        if (inspect(new Set([1])) !== 'Set(1) { 1 }') {
            throw Error(`normal Set inspect changed: ${inspect(new Set([1]))}`);
        }
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}

#[test]
fn inspect_keeps_null_prototype_marker_at_the_depth_limit() {
    let source = r#"
        const assert = require('node:assert');
        const { inspect } = require('node:util');
        const marker = '[Object: null prototype]';
        const empty = Object.create(null);
        const filled = Object.assign(Object.create(null), { x: 1 });
        for (const depth of [-2, -1, 0, 1, null]) {
            assert.strictEqual(inspect(empty, { depth }), marker + ' {}');
            assert.strictEqual(inspect(filled, { depth }), depth < 0 ? marker : marker + ' { x: 1 }');
        }
        assert.strictEqual(inspect({ child: empty }, { depth: 0 }), '{ child: ' + marker + ' {} }');
        assert.strictEqual(inspect({ child: filled }, { depth: 0 }), '{ child: ' + marker + ' }');
        assert.strictEqual(inspect({ child: filled }, { depth: 1 }), '{ child: ' + marker + ' { x: 1 } }');

        const hidden = Object.defineProperty(Object.create(null), 'secret', {
            get() { throw Error('getter ran'); }
        });
        assert.strictEqual(inspect(hidden, { depth: -1 }), marker + ' {}');
        assert.strictEqual(inspect(hidden, { depth: -1, showHidden: true }), marker);
        const symbols = Object.assign(Object.create(null), { [Symbol('s')]: 1 });
        assert.strictEqual(inspect(symbols, { depth: -1 }), marker);
        const spoofed = Object.assign(Object.create(null), { constructor: 1 });
        assert.strictEqual(inspect(spoofed, { depth: 0 }), marker + ' { constructor: 1 }');

        const ordinary = { x: 1 };
        const custom = Object.assign(Object.create({ inherited: true }), ordinary);
        for (const value of [ordinary, custom]) {
            assert.strictEqual(inspect(value, { depth: -1 }), '[Object]');
            assert.strictEqual(inspect(value, { depth: 0 }), '{ x: 1 }');
        }
        assert.strictEqual(inspect(new (class Box { x = 1 })(), { depth: 0 }), 'Box { x: 1 }');
        assert.strictEqual(inspect([1], { depth: -1 }), '[Array]');
        const proxy = new Proxy(empty, { getPrototypeOf() { throw Error('trap ran'); } });
        assert.ok(inspect(proxy, { depth: -1 }).includes(marker + ' {}'));
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
