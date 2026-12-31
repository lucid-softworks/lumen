use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

use lumen_runtime::{Completion, ConsoleOut, Runtime};

#[derive(Clone, Default)]
struct Captured(Rc<RefCell<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn frames_and_hpack_round_trip_and_reject_invalid_input() {
    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });
    let source = r#"
        const codec = globalThis.__lumenHttp2Codec;
        const frame = codec.encodeFrame(1, 5, 0x1020304, Buffer.from("hello"));
        const decoder = new codec.FrameDecoder();
        console.log("partial", decoder.push(frame.subarray(0, 7)).length);
        const decoded = decoder.push(frame.subarray(7))[0];
        console.log("frame", decoded.type, decoded.flags, decoded.streamId,
                    decoded.payload.toString());

        const integer = codec.encodeInteger(1337, 5);
        console.log("integer", integer.toString("hex"),
                    codec.decodeInteger(integer, 0, 5).join(","));

        const encoder = new codec.Hpack();
        const headers = encoder.encode({
          ":method": "GET", ":path": "/", "content-type": "text/plain", "x-test": "yes"
        });
        const values = new codec.Hpack().decode(headers);
        console.log("headers", values[":method"], values[":path"],
                    values["content-type"], values["x-test"]);

        const huffman = globalThis.__lumenHpackHuffman;
        const encodedText = huffman.encode(Buffer.from("www.example.com"));
        console.log("huffman", encodedText.toString("hex"), huffman.decode(encodedText).toString());
        const everyByte = Buffer.alloc(256);
        for (let i = 0; i < everyByte.length; i++) everyByte[i] = i;
        console.log("huffman-bytes", huffman.decode(huffman.encode(everyByte)).equals(everyByte));

        try { new codec.FrameDecoder(4).push(frame); }
        catch (error) { console.log("frame-error", error.code); }
        try { huffman.decode(Buffer.from([0xff])); }
        catch (error) { console.log("hpack-error", error.code); }
    "#;
    match runtime.eval(source).expect("source parses") {
        Completion::Value(_) => {}
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }
    let lines: Vec<_> = String::from_utf8(out.0.borrow().clone())
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(
        lines,
        [
            "partial 0",
            "frame 1 5 16909060 hello",
            "integer 1f9a0a 1337,3",
            "headers GET / text/plain yes",
            "huffman f1e3c2e5f23a6ba0ab90f4ff www.example.com",
            "huffman-bytes true",
            "frame-error ERR_HTTP2_FRAME_SIZE_ERROR",
            "hpack-error ERR_HTTP2_COMPRESSION_ERROR",
        ]
    );
}

#[test]
fn huffman_decoder_recovers_after_invalid_first_input() {
    let mut runtime = Runtime::new();
    let source = r#"
        const huffman = globalThis.__lumenHpackHuffman;
        // EOS, excessive padding, and zero padding must all be rejected.
        // Lazy initialization must also survive user changes to the global Math object.
        const originalFloor = Math.floor, originalPow = Math.pow;
        Math.floor = Math.pow = () => { throw new Error("modified Math called"); };
        try {
          for (const hex of ["ffffffff", "ff", "00"]) {
            let rejected = false;
            try { huffman.decode(Buffer.from(hex, "hex")); }
            catch (error) { rejected = error.code === "ERR_HTTP2_COMPRESSION_ERROR"; }
            if (!rejected) throw new Error("accepted invalid Huffman input " + hex);
          }
        } finally {
          Math.floor = originalFloor;
          Math.pow = originalPow;
        }
        // RFC 7541 C.4 examples, repeated after failures and an empty string.
        for (let repeat = 0; repeat < 2; repeat++) {
          for (const [hex, expected] of [
            ["", ""],
            ["f1e3c2e5f23a6ba0ab90f4ff", "www.example.com"],
            ["a8eb10649cbf", "no-cache"],
            ["25a849e95ba97d7f", "custom-key"],
            ["25a849e95bb8e8b4bf", "custom-value"]
          ]) {
            if (huffman.decode(Buffer.from(hex, "hex")).toString() !== expected) {
              throw new Error("incorrect Huffman decode " + hex);
            }
          }
        }
    "#;
    if let Completion::Throw { name, message } = runtime.eval(source).expect("source parses") {
        panic!("uncaught {name}: {message}");
    }
}

#[test]
fn hpack_encodes_array_fields_separately_and_enforces_single_value_headers() {
    let mut runtime = Runtime::new();
    let source = r#"
        const assert = require("node:assert/strict");
        const codec = globalThis.__lumenHttp2Codec;

        const dated = "a=1; Expires=Wed, 21 Oct 2026 07:28:00 GMT";
        const block = new codec.Hpack().encode({
          "Set-Cookie": dated,
          "set-cookie": ["b=2; Path=/; HttpOnly"],
          "cookie": ["c1=1", "c2=2"],
          "x-multi": ["one", "two"],
          "x-empty": [],
          "x-undef": undefined,
          "content-length": ["2"],
          "constructor": "safe",
          ":status": 200,
        });
        const raw = [];
        const decoded = new codec.Hpack().decode(block, raw);
        assert.strictEqual(Object.getPrototypeOf(decoded), null);
        assert.strictEqual(raw[0], ":status");
        assert.strictEqual(raw[1], "200");
        assert.deepStrictEqual(decoded["set-cookie"], [dated, "b=2; Path=/; HttpOnly"]);
        assert.strictEqual(decoded["cookie"], "c1=1; c2=2");
        assert.strictEqual(decoded["x-multi"], "one, two");
        assert.strictEqual(decoded["content-length"], "2");
        assert.strictEqual(decoded["constructor"], "safe");
        assert.strictEqual("x-empty" in decoded, false);
        assert.strictEqual("x-undef" in decoded, false);
        assert.deepStrictEqual(raw, [
          ":status", "200",
          "set-cookie", dated,
          "set-cookie", "b=2; Path=/; HttpOnly",
          "cookie", "c1=1",
          "cookie", "c2=2",
          "x-multi", "one",
          "x-multi", "two",
          "content-length", "2",
          "constructor", "safe",
        ]);

        const singleCookie = new codec.Hpack().decode(
          new codec.Hpack().encode({ ":status": 200, "set-cookie": "only=1" }),
        );
        assert.deepStrictEqual(singleCookie["set-cookie"], ["only=1"]);

        for (const invalid of [
          { ":status": [200, 201] },
          { ":path": ["/a", "/b"] },
          { ":status": 200, "content-length": ["1", "2"] },
          { ":status": 200, "Location": "/a", "location": "/b" },
        ]) {
          assert.throws(
            () => new codec.Hpack().encode(invalid),
            error => error instanceof TypeError && error.code === "ERR_HTTP2_HEADER_SINGLE_VALUE",
          );
        }
    "#;
    if let Completion::Throw { name, message } = runtime.eval(source).expect("source parses") {
        panic!("uncaught {name}: {message}");
    }
}
