use lumen_runtime::Runtime;

#[test]
fn compares_array_buffer_bytes_not_properties() {
    Runtime::new()
        .eval_module(
            r#"
            const buffer = (...bytes) => Uint8Array.from(bytes).buffer;
            const a = buffer(0, 1, 255);
            const same = buffer(0, 1, 255);
            const unequal = buffer(0, 2, 255);
            const empty = buffer();
            const detached = buffer(42);
            detached.transfer();

            function check(left, right, expected, label) {
                for (const strict of [false, true]) {
                    const actual = Bun.deepEquals(left, right, strict);
                    if (actual !== expected) {
                        throw Error(label + " (strict=" + strict + "): got " + actual);
                    }
                }
            }

            check(a, same, true, "same bytes");
            check(a, unequal, false, "different bytes");
            check(a, buffer(0, 1), false, "different lengths");
            check(empty, {}, false, "buffer versus ordinary object");
            check(a, new Uint8Array(same), false, "buffer versus view");
            check(empty, detached, true, "empty and detached have no bytes");
            check(a, detached, false, "nonempty and detached");
            Object.defineProperty(same, "byteLength", { value: 0 });
            check(a, same, true, "own byteLength does not affect the stored bytes");
            check({ first: a, second: a }, { first: same, second: unequal }, false, "repeated buffer");
            const inherited = Object.create(ArrayBuffer.prototype);
            check(empty, inherited, false, "buffer versus unbranded object");
            check(inherited, Object.create(ArrayBuffer.prototype), true, "ordinary inherited objects");
            "#,
            "bun-deep-equals-array-buffer.mjs",
        )
        .unwrap();
}
