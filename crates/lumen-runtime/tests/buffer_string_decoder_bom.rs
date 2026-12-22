use lumen_runtime::{Completion, Runtime};

#[test]
fn buffer_to_string_and_string_decoder_preserve_leading_bom() {
    let source = r#"
        const { StringDecoder } = require('node:string_decoder');
        const b = Buffer.from([0xef, 0xbb, 0xbf, 97]);

        const bufStr = b.toString();
        if (bufStr.length !== 2 || bufStr.charCodeAt(0) !== 0xfeff || bufStr[1] !== 'a') {
            throw Error(`Buffer.toString dropped BOM: len=${bufStr.length}`);
        }

        const dec = new StringDecoder('utf8');
        const decStr = dec.write(b);
        if (decStr.length !== 2 || decStr.charCodeAt(0) !== 0xfeff || decStr[1] !== 'a') {
            throw Error(`StringDecoder.write dropped BOM: len=${decStr.length}`);
        }

        // Split BOM across streaming chunks must also be preserved.
        const dec2 = new StringDecoder('utf-8');
        const part1 = dec2.write(Buffer.from([0xef, 0xbb]));
        const part2 = dec2.write(Buffer.from([0xbf, 98]));
        const combined = part1 + part2 + dec2.end();
        if (combined.length !== 2 || combined.charCodeAt(0) !== 0xfeff || combined[1] !== 'b') {
            throw Error(`StringDecoder split BOM mismatch: len=${combined.length}`);
        }
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
