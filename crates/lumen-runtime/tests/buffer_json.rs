use lumen_runtime::Runtime;

#[test]
fn buffer_from_accepts_buffer_json_and_copies_its_bytes() {
    Runtime::new()
        .eval_module(
            r#"
            import { Buffer } from "node:buffer";
            for (const bytes of [[], [0, 1, 128, 255]]) {
                const json = JSON.parse(JSON.stringify(Buffer.from(bytes)));
                const copy = Buffer.from(json);
                json.data[0] = 42;
                if (!Buffer.isBuffer(copy) || copy.join() !== bytes.join()) throw Error("round trip");
            }
            if (Buffer.from({type:"Buffer", data:[-1, 257]}).join() !== "255,1") throw Error("bytes");
            for (const invalid of [{type:"Buffer", data:"abc"}, {type:"Other", data:[]}]) {
                try { Buffer.from(invalid); } catch (e) { if (e instanceof TypeError && e.code === "ERR_INVALID_ARG_TYPE") continue; }
                throw Error("accepted invalid JSON");
            }
            "#,
            "buffer_json.mjs",
        )
        .unwrap();
}
