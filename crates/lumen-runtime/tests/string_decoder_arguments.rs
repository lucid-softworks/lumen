//! `StringDecoder` rejects unknown encodings and passes string chunks through, as Node does.

use lumen_runtime::{Completion, Runtime};

#[test]
fn string_decoder_checks_the_encoding_and_the_chunk() {
    let source = r#"
        const assert = require('node:assert');
        const { StringDecoder } = require('node:string_decoder');
        for (const [encoding, name] of [
            [undefined, 'utf8'], [null, 'utf8'], ['', 'utf8'], ['UTF-8', 'utf8'],
            ['ucs2', 'utf16le'], ['UCS-2', 'utf16le'], ['utf-16le', 'utf16le'],
            ['binary', 'latin1'], ['ascii', 'ascii'], ['hex', 'hex'], ['base64url', 'base64url'],
        ]) {
            assert.strictEqual(new StringDecoder(encoding).encoding, name);
        }
        for (const encoding of ['nope', 'utf-7', 'U-TF8', 'constructor', 0, false]) {
            assert.throws(() => new StringDecoder(encoding), {
                name: 'TypeError', code: 'ERR_UNKNOWN_ENCODING', message: `Unknown encoding: ${encoding}`,
            });
        }

        for (const encoding of ['utf8', 'utf16le', 'hex', 'base64']) {
            const decoder = new StringDecoder(encoding);
            assert.strictEqual(decoder.write('é'), 'é');
            assert.strictEqual(decoder.end('text'), 'text');
            for (const chunk of [null, 1, [1], new ArrayBuffer(1)]) {
                assert.throws(() => decoder.write(chunk), { name: 'TypeError', code: 'ERR_INVALID_ARG_TYPE' });
                assert.throws(() => decoder.end(chunk), { name: 'TypeError', code: 'ERR_INVALID_ARG_TYPE' });
            }
            assert.throws(() => decoder.write(), { code: 'ERR_INVALID_ARG_TYPE' });
        }
        // A string doesn't disturb the bytes that wait for the rest of a character.
        const split = new StringDecoder('utf8');
        assert.strictEqual(split.write(Buffer.from([0xc3])) + split.write('-') + split.write(Buffer.from([0xa9])), '-é');

        // A view is read as bytes, whatever its element type.
        const bytes = Buffer.from([0, 0x61, 0x62, 0x63, 0x64, 0]);
        for (const encoding of ['utf8', 'latin1', 'hex']) {
            for (const view of [new DataView(bytes.buffer, bytes.byteOffset + 1, 4), new Uint16Array(Uint8Array.of(0x61, 0x62, 0x63, 0x64).buffer)]) {
                assert.strictEqual(new StringDecoder(encoding).write(view), encoding === 'hex' ? '61626364' : 'abcd');
            }
        }
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
