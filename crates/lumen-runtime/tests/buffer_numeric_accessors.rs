use lumen_runtime::{Completion, Runtime};

// Expected values and errors come from Node.js 26.15.1.
fn check(source: &str) {
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}

#[test]
fn buffer_reads_and_writes_every_number_type() {
    check(
        r#"
        const cases = [
            ['Int8', -2, 'fe'],
            ['UInt8', 254, 'fe'],
            ['Int16', -2, 'fffe'],
            ['UInt16', 0x1234, '1234'],
            ['Int32', -2, 'fffffffe'],
            ['UInt32', 0xfedcba98, 'fedcba98'],
            ['BigInt64', -2n, 'fffffffffffffffe'],
            ['BigUInt64', 0xfedcba9876543210n, 'fedcba9876543210'],
            ['Float', 1.5, '3fc00000'],
            ['Double', -0.1, 'bfb999999999999a'],
            ['Int', -2, 'fffffe', 3],
            ['UInt', 0xfedcba987654, 'fedcba987654', 6],
        ];
        for (const [type, value, hex, byteLength] of cases) {
            const size = hex.length / 2;
            for (const order of size === 1 ? [''] : ['BE', 'LE']) {
                const bytes = hex.match(/../g);
                const expected = '00' + (order === 'LE' ? bytes.reverse() : bytes).join('') + '00';
                for (const name of new Set([type, type.replace('UInt', 'Uint')])) {
                    const buf = Buffer.alloc(size + 2);
                    const extra = byteLength === undefined ? [] : [byteLength];
                    const end = buf['write' + name + order](value, 1, ...extra);
                    if (end !== size + 1 || buf.toString('hex') !== expected) {
                        throw Error(`write${name}${order}: ${end} ${buf.toString('hex')}`);
                    }
                    const read = buf['read' + name + order](1, ...extra);
                    if (read !== value) throw Error(`read${name}${order}: ${read}`);
                }
            }
        }
        "#,
    );
}

#[test]
fn buffer_accessors_reject_invalid_arguments_without_writing() {
    check(
        r#"
        const buf = Buffer.from([1, 2, 3]);
        const cases = [
            [() => buf.readUInt16LE(2), 'ERR_OUT_OF_RANGE', 'The value of "offset" is out of range. It must be >= 0 and <= 1. Received 2'],
            [() => buf.readInt8(0.5), 'ERR_OUT_OF_RANGE', 'The value of "offset" is out of range. It must be an integer. Received 0.5'],
            [() => buf.readUInt8('1'), 'ERR_INVALID_ARG_TYPE', 'The "offset" argument must be of type number. Received type string (\'1\')'],
            [() => buf.readUInt32BE(), 'ERR_BUFFER_OUT_OF_BOUNDS', 'Attempt to access memory outside buffer bounds'],
            [() => buf.readIntBE(0, 7), 'ERR_OUT_OF_RANGE', 'The value of "byteLength" is out of range. It must be >= 1 and <= 6. Received 7'],
            [() => buf.writeUInt8(256), 'ERR_OUT_OF_RANGE', 'The value of "value" is out of range. It must be >= 0 and <= 255. Received 256'],
            [() => buf.writeInt16BE(-32769), 'ERR_OUT_OF_RANGE', 'The value of "value" is out of range. It must be >= -32768 and <= 32767. Received -32769'],
            [() => buf.writeUInt16LE(1, 2), 'ERR_OUT_OF_RANGE', 'The value of "offset" is out of range. It must be >= 0 and <= 1. Received 2'],
            [() => buf.writeIntLE(2 ** 47, 0, 6), 'ERR_OUT_OF_RANGE', 'The value of "value" is out of range. It must be >= -(2 ** 47) and < 2 ** 47. Received 140_737_488_355_328'],
            [() => buf.writeBigInt64LE(2n ** 63n), 'ERR_OUT_OF_RANGE', 'The value of "value" is out of range. It must be >= -(2n ** 63n) and < 2n ** 63n. Received 9_223_372_036_854_775_808n'],
            [() => buf.writeDoubleLE(1), 'ERR_BUFFER_OUT_OF_BOUNDS', 'Attempt to access memory outside buffer bounds'],
        ];
        for (const [action, code, message] of cases) {
            let error;
            try { action(); } catch (e) { error = e; }
            if (error?.code !== code || error.message !== message) throw Error(`${action}: ${error?.code} ${error?.message}`);
        }
        if (buf.toString('hex') !== '010203') throw Error(buf.toString('hex'));
        "#,
    );
}

#[test]
fn buffer_bigint_writes_check_the_offset_before_the_value_type() {
    check(
        r#"
        const buf = Buffer.alloc(8, 7);
        const before = buf.toString('hex');
        const cases = [
            [() => buf.writeBigUInt64LE(1, 1), RangeError, 'ERR_OUT_OF_RANGE', 'The value of "offset" is out of range. It must be >= 0 and <= 0. Received 1'],
            [() => buf.writeBigInt64BE(1, 1), RangeError, 'ERR_OUT_OF_RANGE', 'The value of "offset" is out of range. It must be >= 0 and <= 0. Received 1'],
            // A Number at a valid offset still fails, because it cannot be mixed with a BigInt.
            [() => buf.writeBigUInt64LE(1, 0), TypeError, undefined],
            [() => buf.writeBigInt64BE(1, 0), TypeError, undefined],
        ];
        for (const [action, type, code, message] of cases) {
            let error;
            try { action(); } catch (e) { error = e; }
            if (!(error instanceof type) || error.code !== code || (message && error.message !== message)) {
                throw Error(`${action}: ${error?.name} ${error?.code} ${error?.message}`);
            }
            if (buf.toString('hex') !== before) throw Error(`${action} wrote ${buf.toString('hex')}`);
        }
        "#,
    );
}

#[test]
fn buffer_copies_ranges_and_swaps_byte_order() {
    check(
        r#"
        const source = Buffer.from('abcdef');
        const copy = (target, ...range) => `${source.copy(target, ...range)} ${Buffer.from(target.buffer).toString('latin1')}`;
        const cases = [
            [copy(new Uint8Array(4)), '4 abcd'],
            [copy(new Uint8Array(4), 1, 4), '2 \0ef\0'],
            [copy(new Uint8Array(4), 0, 2, 3), '1 c\0\0\0'],
            [copy(new Uint8Array(4), 4), '0 \0\0\0\0'],
            [copy(new Uint8Array(4), 0, 3, 2), '0 \0\0\0\0'],
            [copy(new Uint16Array(2), 1), '3 \0abc'],
        ];
        // Overlapping ranges in one backing store must not read bytes already overwritten.
        const forward = Buffer.from('abcdef');
        forward.copy(forward, 2, 0, 4);
        const backward = Buffer.from('abcdef');
        backward.copy(backward, 0, 2);
        cases.push([forward.toString(), 'ababcd'], [backward.toString(), 'cdefef']);

        for (const [bits, expected] of [[16, 'badcfehg'], [32, 'dcbahgfe'], [64, 'hgfedcba']]) {
            const buf = Buffer.from('abcdefgh');
            if (buf[`swap${bits}`]() !== buf) throw Error(`swap${bits} result`);
            cases.push([buf.toString(), expected]);
        }
        for (const [actual, expected] of cases) {
            if (actual !== expected) throw Error(`${JSON.stringify(actual)} instead of ${JSON.stringify(expected)}`);
        }

        const invalid = [
            [() => source.copy([]), 'ERR_INVALID_ARG_TYPE'],
            [() => source.copy(new Uint8Array(1), -1), 'ERR_OUT_OF_RANGE'],
            [() => source.copy(new Uint8Array(1), 0, 7), 'ERR_OUT_OF_RANGE'],
            [() => source.copy(new Uint8Array(1), 0, 0, -1), 'ERR_OUT_OF_RANGE'],
            [() => Buffer.alloc(3).swap16(), 'ERR_INVALID_BUFFER_SIZE'],
        ];
        for (const [action, code] of invalid) {
            let error;
            try { action(); } catch (e) { error = e; }
            if (error?.code !== code) throw Error(`${action}: ${error?.code} ${error?.message}`);
        }
        "#,
    );
}
