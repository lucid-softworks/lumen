use lumen_runtime::Runtime;

#[test]
fn zlib_dictionary() {
    Runtime::new().eval_module(r#"
        const z = require("node:zlib");
        const wrapped = Buffer.from("!hello world hello world?");
        const dictionary = wrapped.subarray(1, wrapped.length - 1);
        const input = Buffer.from("hello world");
        const packed = z.deflateRawSync(input, {dictionary});
        if (packed.toString("hex") !== "43620200") throw Error("unexpected compressed bytes");
        const fixture = Buffer.from("43620200", "hex");
        if (z.inflateRawSync(fixture, {dictionary}).toString() !== "hello world") throw Error("decode");
        let failed = false;
        try { z.inflateRawSync(fixture); } catch { failed = true; }
        if (!failed) throw Error("history leaked");
        const large = Buffer.concat([Buffer.alloc(40000), dictionary]);
        const data = "hello world".repeat(5000);
        const bytes = z.deflateRawSync(data, {dictionary: large});
        if (z.inflateRawSync(bytes, {dictionary: large}).toString() !== data) throw Error("window");
        const result = await new Promise((resolve, reject) =>
            z.inflateRaw(fixture, {dictionary}, (e, b) => e ? reject(e) : resolve(b)));
        if (result.toString() !== "hello world") throw Error("callback");
        const stream = z.createInflateRaw({dictionary});
        const output = await new Promise((resolve, reject) => {
            stream.on("error", reject);
            stream.on("data", resolve);
            stream.end(fixture);
        });
        if (output.toString() !== "hello world") throw Error("stream");
    "#, "zlib_dictionary.mjs").unwrap();
}
