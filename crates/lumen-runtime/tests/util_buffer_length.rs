use lumen_runtime::Runtime;

#[test]
fn deep_equality_checks_visible_length_and_buffer_contents() {
    Runtime::new()
        .eval_module(
            r#"
            import { isDeepStrictEqual as equal } from "node:util";
            for (const BufferType of [ArrayBuffer, SharedArrayBuffer]) {
                const a = new BufferType(1);
                const b = new BufferType(1);
                Object.defineProperty(a, "byteLength", { value: 5 });
                if (equal(a, b) || equal(b, a)) throw Error("shadowed byteLength ignored");
                Object.defineProperty(b, "byteLength", { value: 5 });
                if (!equal(a, b)) throw Error("matching lengths and bytes");
                new Uint8Array(b)[0] = 1;
                if (equal(a, b)) throw Error("different contents");
            }
            "#,
            "util_buffer_length.mjs",
        )
        .unwrap();
}
