use lumen_runtime::{Completion, Runtime};

// Expected values and error codes come from Node.js 26.15.1.
fn check(source: &str) {
    let helpers = r#"
        const same = (actual, expected, label) => {
            if (actual !== expected) throw Error(`${label}: ${actual}, expected ${expected}`);
        };
        const throws = (action, code, name = 'TypeError') => {
            let error;
            try { action(); } catch (e) { error = e; }
            if (error?.code !== code || error.name !== name) {
                throw Error(`${action}: ${error?.name} ${error?.code} ${error?.message}`);
            }
        };
    "#;
    if let Completion::Throw { name, message } =
        Runtime::new().eval(&format!("{helpers}{source}")).unwrap()
    {
        panic!("{name}: {message}");
    }
}

#[test]
fn buffer_from_reads_its_json_form_and_rejects_other_values() {
    check(
        r#"
        const original = Buffer.from([1, 2, 255]);
        same(Buffer.from(original.toJSON()).toString('hex'), '0102ff', 'toJSON');
        same(Buffer.from(JSON.parse(JSON.stringify(original))).equals(original), true, 'JSON round trip');
        same(Buffer.from({ type: 'Buffer', data: [] }).length, 0, 'empty data');
        same(Buffer.from({ length: 2, 0: 7, 1: 8 }).toString('hex'), '0708', 'array-like');
        for (const value of [5, true, null, undefined, {}, () => 1, Symbol('s'), { type: 'Buffer', data: 'ab' }]) {
            let error;
            try { Buffer.from(value); } catch (e) { error = e; }
            same(error?.code, 'ERR_INVALID_ARG_TYPE', typeof value);
        }
        same(Buffer.from({ length: '2' }).length + Buffer.from({ length: -1 }).length, 0, 'unusable length');
        same(Buffer.from(new String('abc')).toString(), 'abc', 'String object');
        same(Buffer.from({ [Symbol.toPrimitive]: () => 'hi' }).toString(), 'hi', 'toPrimitive');
        same(Buffer.from({ length: 1, 0: 7, valueOf: 0 }).toString('hex'), '07', 'valueOf is not a function');
        same(Buffer.concat(['a', 'b'].map(Buffer.from)).toString(), 'ab', 'map passes an index');
        throws(() => Buffer.from('ab', 'nope'), 'ERR_UNKNOWN_ENCODING');
        const shared = new SharedArrayBuffer(3);
        const view = Buffer.from(shared, 1);
        view[0] = 7;
        same(view.length, 2, 'SharedArrayBuffer from an offset');
        same(new Uint8Array(shared)[1], 7, 'a write reaches the shared memory');
        "#,
    );
}

#[test]
fn buffer_allocations_reject_an_invalid_size() {
    check(
        r#"
        same('SlowBuffer' in require('node:buffer'), false, 'SlowBuffer');
        for (const allocate of [Buffer.alloc, Buffer.allocUnsafe, Buffer.allocUnsafeSlow]) {
            same(allocate.call(Buffer, 3).length, 3, 'valid size');
            for (const size of [-1, NaN, Infinity]) {
                throws(() => allocate.call(Buffer, size), 'ERR_OUT_OF_RANGE', 'RangeError');
            }
            for (const size of ['3', undefined, null]) {
                throws(() => allocate.call(Buffer, size), 'ERR_INVALID_ARG_TYPE');
            }
        }
        "#,
    );
}

#[test]
fn buffer_comparisons_check_their_arguments_and_ranges() {
    check(
        r#"
        const abc = Buffer.from('abc');
        const abd = Buffer.from('abd');
        same(abc.equals(new Uint8Array([97, 98, 99])), true, 'equals a Uint8Array');
        same(abc.equals(abd), false, 'equals');
        same(abc.compare(abd), -1, 'whole buffers');
        same(abc.compare(abd, 0, 2, 0, 2), 0, 'equal ranges');
        same(abd.compare(abc, 2, 3, 2), 1, 'last byte');
        same(abc.compare(abd, 1, 2), -1, 'source range left out');
        same(abc.compare(abd, 0, 0, 1, 1), 0, 'two empty ranges');
        same(abc.compare(abd, 0, 1, 1, 1), -1, 'empty source');
        same(abc.compare(abd, 1, 1, 0, 1), 1, 'empty target');
        same(Buffer.compare(new Uint8Array([1]), Buffer.from([2])), -1, 'static compare');
        for (const value of ['abc', [97, 98, 99], undefined]) {
            throws(() => abc.equals(value), 'ERR_INVALID_ARG_TYPE');
            throws(() => abc.compare(value), 'ERR_INVALID_ARG_TYPE');
            throws(() => Buffer.compare(abc, value), 'ERR_INVALID_ARG_TYPE');
        }
        throws(() => abc.compare(abd, 0, 4), 'ERR_OUT_OF_RANGE', 'RangeError');
        throws(() => abc.compare(abd, -1), 'ERR_OUT_OF_RANGE', 'RangeError');
        throws(() => abc.compare(abd, 0.5), 'ERR_OUT_OF_RANGE', 'RangeError');
        throws(() => abc.compare(abd, '0'), 'ERR_INVALID_ARG_TYPE');
        "#,
    );
}

#[test]
fn buffer_compares_the_bytes_of_a_view_whose_properties_were_replaced() {
    check(
        r#"
        const one = Buffer.from([1]);
        const two = Buffer.from([2]);
        const replaced = { subarray: undefined, buffer: new ArrayBuffer(1), constructor: 5, length: 0 };
        for (const [key, value] of Object.entries(replaced)) {
            const view = Object.defineProperty(new Uint8Array([2]), key, { value });
            same(one.compare(view), -1, `compare, ${key}`);
            same(Buffer.compare(view, one), 1, `static compare, ${key}`);
            same(two.equals(view), true, `equals, ${key}`);
            if (key !== 'length') same(one.compare(view, 0, 1), -1, `ranged compare, ${key}`);
        }
        const short = Object.defineProperty(Buffer.from('abc'), 'length', { value: 0 });
        same(short.toString('latin1', 1, 3), 'bc', 'toString, length');
        const bare = Object.setPrototypeOf(new Uint8Array([2]), null);
        same(one.compare(bare), -1, 'compare, null prototype');
        same(one.compare(bare, undefined, 1), -1, 'ranged compare, null prototype');
        same(Buffer.compare(bare, one), 1, 'static compare, null prototype');
        same(two.equals(bare), true, 'equals, null prototype');
        "#,
    );
}

#[test]
fn buffer_to_string_clamps_its_range_and_rejects_unknown_encodings() {
    check(
        r#"
        const abc = Buffer.from('abc');
        const cases = [
            [[-1, 2], 'ab'], [[1], 'bc'], [[1.9, 2.9], 'b'], [[0, 99], 'abc'],
            [[0, -1], ''], [[2, 1], ''], [[3], ''], [[NaN, 2], 'ab'],
        ];
        for (const [range, expected] of cases) same(abc.toString('utf8', ...range), expected, `toString ${range}`);
        same(Buffer.from('é', 'utf-16le').toString('UTF-16LE'), 'é', 'utf-16le');
        same(abc.toString('nope', 3), '', 'nothing to decode');
        for (const encoding of ['nope', 'utf-7', '', null]) {
            throws(() => abc.toString(encoding), 'ERR_UNKNOWN_ENCODING');
        }
        let message;
        try { abc.toString('NoPe'); } catch (error) { message = error.message; }
        same(message, 'Unknown encoding: NoPe', 'message');
        "#,
    );
}

#[test]
fn buffer_copy_bytes_from_counts_elements_and_copies() {
    check(
        r#"
        const view = new Uint16Array([1, 2, 3]);
        same(Buffer.copyBytesFrom(view, 1, 1).toString('hex'), '0200', 'one element');
        same(Buffer.copyBytesFrom(view).toString('hex'), '010002000300', 'whole view');
        same(Buffer.copyBytesFrom(view, 2, 9).toString('hex'), '0300', 'length past the end');
        same(Buffer.copyBytesFrom(view, 3).length, 0, 'offset at the end');
        same(Buffer.copyBytesFrom(view.subarray(1), 1).toString('hex'), '0300', 'offset of a subarray');
        same(Buffer.copyBytesFrom(new Uint8Array(0), -1).length, 0, 'empty view');
        const bare = new Uint16Array([257, 514, 771]);
        Object.setPrototypeOf(bare, null);
        same(Buffer.copyBytesFrom(bare, 1, 1).toString('hex'), '0202', 'null prototype');
        class OneByte extends Uint16Array {
            get BYTES_PER_ELEMENT() { return 1; }
        }
        same(Buffer.copyBytesFrom(new OneByte([257, 514, 771]), 1, 1).toString('hex'), '0202', 'subclass getter');
        const copy = Buffer.copyBytesFrom(view);
        view[0] = 9;
        same(copy[0], 1, 'independent copy');
        for (const value of ['ab', [1], new DataView(new ArrayBuffer(2)), undefined]) {
            throws(() => Buffer.copyBytesFrom(value), 'ERR_INVALID_ARG_TYPE');
        }
        throws(() => Buffer.copyBytesFrom(view, -1), 'ERR_OUT_OF_RANGE', 'RangeError');
        throws(() => Buffer.copyBytesFrom(view, 0, 0.5), 'ERR_OUT_OF_RANGE', 'RangeError');
        throws(() => Buffer.copyBytesFrom(view, '1'), 'ERR_INVALID_ARG_TYPE');
        "#,
    );
}

#[test]
fn buffer_transcode_replaces_characters_the_target_cannot_hold() {
    check(
        r#"
        const { transcode } = require('node:buffer');
        const cases = [
            ['€', 'latin1', '3f'], ['€', 'ascii', '3f'], ['aé', 'latin1', '61e9'], ['aé', 'ascii', '613f'],
            ['a😀b', 'latin1', '613f62'], ['é', 'utf16le', 'e900'],
        ];
        for (const [text, encoding, hex] of cases) {
            same(transcode(Buffer.from(text), 'utf8', encoding).toString('hex'), hex, `${text} to ${encoding}`);
        }
        const bom = Buffer.from('efbbbf61', 'hex');
        for (const [encoding, hex] of [['latin1', '61'], ['ascii', '61'], ['utf8', 'efbbbf61'], ['utf16le', 'fffe6100']]) {
            same(transcode(bom, 'utf8', encoding).toString('hex'), hex, `BOM to ${encoding}`);
        }
        same(transcode(Buffer.from('fffe6100', 'hex'), 'utf16le', 'latin1').toString('hex'), '61', 'BOM from utf16le');
        const invisible = Buffer.from('a\u200db\u00adc');
        same(transcode(invisible, 'utf8', 'latin1').toString('hex'), '6162ad63', 'invisible characters to latin1');
        same(transcode(invisible, 'utf8', 'ascii').toString('hex'), '616263', 'invisible characters to ascii');
        "#,
    );
}

#[test]
fn buffer_codecs_and_lengths_follow_js_code_units() {
    check(
        r#"
        const text = 'é😀\ud800';
        same(Buffer.byteLength(text), 9, 'UTF-8 replacement');
        same(Buffer.byteLength(text, 'unknown'), 9, 'unknown encoding defaults to UTF-8');
        same(Buffer.byteLength(text, 'binary'), 4, 'one byte per unit');
        same(Buffer.byteLength(text, 'ucs-2'), 8, 'two bytes per unit');
        same(Buffer.byteLength('Y Q==', 'base64url'), 2, 'estimate includes whitespace');
        same(Buffer.byteLength(new DataView(new ArrayBuffer(8), 2, 3)), 3, 'view length');
        throws(() => Buffer.byteLength({ length: 1 }), 'ERR_INVALID_ARG_TYPE');
        same(Buffer.from(text, 'ascii').toString('hex'), 'e93d0000', 'low bytes');
        same(Buffer.from(text, 'utf16le').toString('ucs2'), text, 'preserve lone surrogate');
        same(Buffer.from([65, 0, 66]).toString('utf16le'), 'A', 'odd trailing byte');
        same(Buffer.from('41ŁB42', 'hex').toString(), 'A', 'hex stops at other characters');
        same(Buffer.from('QŁUI=', 'base64').toString(), 'AB', 'base64 skips other characters');
        const view = Buffer.from([0, 251, 255, 0]).subarray(1, 3);
        same(view.toString('base64'), '+/8=', 'standard padding');
        same(view.toString('base64url'), '-_8', 'URL alphabet');
        same(view.toString('ascii'), '{\x7f', 'ASCII mask');
        same(view.toString('binary'), 'ûÿ', 'Latin-1');
        "#,
    );
}

#[test]
fn buffer_validation_and_search_respect_view_boundaries() {
    check(
        r#"
        const { isAscii, isUtf8 } = require('node:buffer');
        const bytes = Buffer.from([255, 255, 65, 0, 65, 0, 66, 255]);
        const view = bytes.subarray(2, 7);
        same(isAscii(view), true, 'ASCII subarray');
        same(isUtf8(view), true, 'UTF-8 subarray');
        same(isUtf8(bytes.buffer), false, 'whole backing store');
        same(isUtf8(new Uint16Array([0x8080])), false, 'raw bytes');
        throws(() => isAscii(new DataView(bytes.buffer)), 'ERR_INVALID_ARG_TYPE');
        for (const hex of ['c080', 'eda080', 'f4908080', 'e282']) {
            same(isUtf8(Buffer.from(hex, 'hex')), false, hex);
        }
        same(isUtf8(Buffer.from('😀')), true, 'four byte scalar');
        same(view.indexOf('A', 1, 'ucs2'), 2, 'an odd offset skips the split character');
        same(view.indexOf(Buffer.from('A', 'ucs2'), 1, 'ucs2'), 0, 'round offset down for bytes');
        same(view.lastIndexOf('A', 3, 'ucs2'), 2, 'round offset down backwards');
        same(view.indexOf('A', 3, 'ucs2'), -1, 'not enough bytes');
        same(view.lastIndexOf('A', -2, 'ucs2'), 2, 'negative offset');
        same(view.indexOf('', Infinity, 'ucs2'), 4, 'empty needle');
        same(view.indexOf(Buffer.from([65]), 0, 'ucs2'), -1, 'incomplete needle');
        same(view.subarray(0, 2).lastIndexOf(view.subarray(0, 3), 0, 'ucs2'), -1, 'oversized odd needle');
        same(view.lastIndexOf(bytes.subarray(2, 4)), 2, 'overlapping views');
        same(view.compare(bytes, 2, 6, 0, 4), 0, 'relative ranges');
        throws(() => view.indexOf({}), 'ERR_INVALID_ARG_TYPE');
        "#,
    );
}
