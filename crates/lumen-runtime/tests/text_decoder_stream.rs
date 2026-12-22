use lumen_runtime::{Completion, Runtime};

fn run(source: &str) {
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}

const HELPERS: &str = r#"
    const same = (actual, expected) => {
        actual = JSON.stringify(actual); expected = JSON.stringify(expected);
        if (actual !== expected) throw Error(`${actual} !== ${expected}`);
    };
    const u8 = (...bytes) => Uint8Array.from(bytes);
    const stream = { stream: true };
"#;

#[test]
fn streaming_decode_joins_split_sequences() {
    run(&format!(
        "{HELPERS}{}",
        r#"
        const text = "a\u00e9\u20ac\u{1f44d}z";
        const bytes = new TextEncoder().encode(text);
        for (let size = 1; size <= bytes.length; size++) {
            const d = new TextDecoder();
            let out = "";
            for (let i = 0; i < bytes.length; i += size) out += d.decode(bytes.subarray(i, i + size), stream);
            same(out + d.decode(), text);
        }

        // The held bytes are a copy, so reusing the read buffer is safe.
        const d = new TextDecoder();
        const chunk = u8(0xe2, 0x82);
        same(d.decode(chunk, stream), "");
        chunk.fill(0x41);
        same(d.decode(u8(0xac), stream), "\u20ac");

        // Bytes that cannot start a valid sequence are replaced at once.
        same(d.decode(u8(0xe0, 0x80), stream), "\ufffd\ufffd");
        same(d.decode(u8(0xe2), stream), "");
        same(d.decode(u8(0x41), stream), "\ufffdA");

        // A final call flushes the tail and resets the decoder.
        same(d.decode(u8(0xf0, 0x9f), stream), "");
        same(d.decode(), "\ufffd");
        same(d.decode(u8(0x41)), "A");
        "#
    ));
}

#[test]
fn streaming_decode_strips_only_the_initial_bom() {
    run(&format!(
        "{HELPERS}{}",
        r#"
        let d = new TextDecoder();
        same([d.decode(u8(0xef), stream), d.decode(u8(0xbb, 0xbf, 97), stream)], ["", "a"]);
        same(d.decode(u8(0xef, 0xbb, 0xbf, 98), stream), "\ufeffb");
        same(d.decode(), "");
        same(d.decode(u8(0xef, 0xbb, 0xbf, 99)), "c");

        d = new TextDecoder();
        same(d.decode(u8(0xe2, 0x82), stream), "");
        same(d.decode(u8(0xac, 0xef, 0xbb, 0xbf), stream), "\u20ac\ufeff");

        d = new TextDecoder("utf-8", { ignoreBOM: true });
        same(d.decode(u8(0xef, 0xbb, 0xbf), stream), "\ufeff");
        "#
    ));
}

#[test]
fn fatal_streaming_decode_waits_for_the_final_call() {
    run(&format!(
        "{HELPERS}{}",
        r#"
        const rejects = (decode) => {
            let error;
            try { decode(); } catch (e) { error = e; }
            same(error instanceof TypeError, true);
        };
        let d = new TextDecoder("utf-8", { fatal: true });
        same(d.decode(u8(0xe2, 0x82), stream) + d.decode(u8(0xac), stream), "\u20ac");
        same(d.decode(u8(0xe2), stream), "");
        rejects(() => d.decode());
        same(d.decode(u8(0x41)), "A");

        // A rejected chunk leaves neither held bytes nor a started stream behind.
        rejects(() => d.decode(u8(0xff, 0xe2), stream));
        same(d.decode(), "");
        d = new TextDecoder("utf-8", { fatal: true });
        rejects(() => d.decode(u8(0xff), stream));
        same(d.decode(u8(0xef, 0xbb, 0xbf, 97)), "a");

        // Output from before the rejected chunk still counts as the start of the stream.
        same(d.decode(u8(97), stream), "a");
        rejects(() => d.decode(u8(0xff), stream));
        same(d.decode(u8(0xef, 0xbb, 0xbf, 98)), "\ufeffb");
        "#
    ));
}

#[test]
fn string_decoder_joins_split_utf8() {
    run(&format!(
        "{HELPERS}{}",
        r#"
        const { StringDecoder } = require("node:string_decoder");
        const d = new StringDecoder("utf8");
        same([d.write(Buffer.from([0xe2, 0x82])), d.write(Buffer.from([0xac]))], ["", "\u20ac"]);
        same([d.write(Buffer.from([0xe2])), d.end()], ["", "\ufffd"]);
        "#
    ));
}
