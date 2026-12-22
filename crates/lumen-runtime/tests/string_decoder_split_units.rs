use lumen_runtime::{Completion, Runtime};

#[test]
fn string_decoder_holds_incomplete_utf16_and_base64_units() {
    let source = r#"
        const { StringDecoder } = require('node:string_decoder');
        // Expected values come from Node.js 22.
        const cases = [
            ['utf16le', [[0x41], [0]], ['', 'A', '']],
            ['ucs2', [[0x41, 0, 0x42], [0, 0x43, 0]], ['A', 'BC', '']],
            ['utf-16le', [[0x3d, 0xd8], [0x4d], [0xdc]], ['', '', '\ud83d\udc4d', '']],
            ['utf16le', [[0x41, 0, 0x42]], ['A', '']],
            ['base64', [[97], [98, 99]], ['', 'YWJj', '']],
            ['base64', [[97, 98, 99, 100], []], ['YWJj', '', 'ZA==']],
            ['base64', [[97, 98], [99, 100, 101]], ['', 'YWJj', 'ZGU=']],
            ['base64url', [[251], [255], [254, 251]], ['', '', '-__-', '-w']],
            ['hex', [[1], [2, 3]], ['01', '0203', '']],
        ];
        for (const [encoding, chunks, expected] of cases) {
            const decoder = new StringDecoder(encoding);
            const actual = chunks.map((chunk) => decoder.write(Buffer.from(chunk)));
            actual.push(decoder.end());
            if (JSON.stringify(actual) !== JSON.stringify(expected)) {
                throw Error(`${encoding} ${JSON.stringify(chunks)}: ${JSON.stringify(actual)}`);
            }
        }

        // A surrogate pair stays together when its split falls inside the low surrogate. Node.js
        // returns the lone high surrogate from the first write here.
        const split = new StringDecoder('utf16le');
        const pair = [split.write(Buffer.from([0x41, 0, 0x3d, 0xd8, 0x4d])), split.write(Buffer.from([0xdc]))];
        if (JSON.stringify(pair) !== JSON.stringify(['A', '\ud83d\udc4d'])) throw Error(JSON.stringify(pair));

        // end() takes a last chunk and leaves the decoder ready for new input.
        const decoder = new StringDecoder('base64');
        decoder.write(Buffer.from('a'));
        const results = [decoder.end(Buffer.from('b')), decoder.write(Buffer.from('abc')), decoder.end()];
        if (results.join() !== 'YWI=,YWJj,') throw Error(results.join());
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
