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
