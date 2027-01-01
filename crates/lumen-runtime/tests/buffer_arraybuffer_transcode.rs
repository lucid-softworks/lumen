use lumen_runtime::Runtime;

#[test]
fn buffer_from_array_buffer_and_ascii_transcode_match_node() {
    let source = r#"
        import { Buffer, transcode } from "node:buffer";

        const assert = (cond, msg) => {
            if (!cond) throw Error(msg);
        };

        const checkOutOfBounds = (label, fn) => {
            let caught = null;
            try {
                fn();
            } catch (err) {
                caught = err;
            }
            assert(caught instanceof RangeError, `${label}: expected RangeError`);
            assert(caught.code === "ERR_BUFFER_OUT_OF_BOUNDS", `${label}: got code ${caught.code}`);
        };

        checkOutOfBounds("offset", () => Buffer.from(new ArrayBuffer(3), 9));
        checkOutOfBounds("length", () => Buffer.from(new ArrayBuffer(3), 0, 9));
        checkOutOfBounds("fractional offset", () => Buffer.from(new ArrayBuffer(3), 3.5));
        checkOutOfBounds("fractional length", () => Buffer.from(new ArrayBuffer(3), 0, 3.5));

        assert(Buffer.from(new ArrayBuffer(3), 0, -1).length === 0, "negative length -> empty Buffer");

        let negOffsetErr = null;
        try {
            Buffer.from(new ArrayBuffer(3), -1);
        } catch (err) {
            negOffsetErr = err;
        }
        assert(negOffsetErr instanceof RangeError, "negative offset: expected RangeError");
        assert(negOffsetErr.code === undefined, `negative offset: unexpected code ${negOffsetErr.code}`);

        let bigIntErr = null;
        try {
            Buffer.from(new ArrayBuffer(3), 0, 1n);
        } catch (err) {
            bigIntErr = err;
        }
        assert(bigIntErr instanceof TypeError, "BigInt length: expected TypeError");

        const nullProto = Object.setPrototypeOf(new ArrayBuffer(3), null);
        assert(Buffer.from(nullProto).length === 3, "null-proto ArrayBuffer length");

        const resizable = new ArrayBuffer(2, { maxByteLength: 8 });
        const grown = Buffer.from(resizable, { valueOf() { resizable.resize(6); return 3; } }, 1);
        grown[0] = 77;
        assert(grown.length === 1 && grown.byteOffset === 3, "grown buffer bounds");
        assert(new Uint8Array(resizable)[3] === 77, "grown buffer aliases its backing store");
        checkOutOfBounds("shrinking offset", () =>
            Buffer.from(resizable, { valueOf() { resizable.resize(2); return 3; } }, 1));

        const sliced = Buffer.from(new ArrayBuffer(4), 1, 2);
        assert(sliced.length === 2 && sliced.byteOffset === 1, "valid offset/length slice");

        const src = Buffer.from([0x7f, 0xe9, 0x80, 0xff]);
        assert(transcode(src, "ascii", "latin1").toString("hex") === "7f3f3f3f", "ascii->latin1");
        assert(transcode(src, "ascii", "ascii").toString("hex") === "7f3f3f3f", "ascii->ascii");
        assert(
            transcode(src, "ascii", "utf8").toString("hex") === "7fefbfbdefbfbdefbfbd",
            "ascii->utf8",
        );
        assert(
            transcode(src, "ascii", "utf16le").toString("hex") === "7f00e9008000ff00",
            "ascii->utf16le",
        );
    "#;
    Runtime::new()
        .eval_module(source, "buffer_arraybuffer_transcode.mjs")
        .unwrap();
}
