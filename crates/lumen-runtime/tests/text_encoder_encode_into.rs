use lumen_runtime::Runtime;

#[test]
fn encode_into_stops_before_a_character_that_does_not_fit() {
    let source = r#"
        const encoder = new TextEncoder();
        const check = (actual, expected) => {
            actual = JSON.stringify(actual);
            if (actual !== expected) throw Error(`got ${actual}, expected ${expected}`);
        };
        const into = (text, size) => {
            const dest = new Uint8Array(size);
            const { read, written } = encoder.encodeInto(text, dest);
            return [read, written, ...dest];
        };
        check(into("é1", 2), "[1,2,195,169]");
        check(into("é1", 4), "[2,3,195,169,49,0]");
        check(into("é", 1), "[0,0,0]");
        check(into("a€b", 3), "[1,1,97,0,0]");
        check(into("\u{1F600}a", 3), "[0,0,0,0,0]");
        check(into("\u{1F600}a", 4), "[2,4,240,159,152,128]");
        check(into("ab\u{1F600}", 2), "[2,2,97,98]");
        check(into("a\u{1F600}", 1), "[1,1,97]");
        check(into("\uD800x", 3), "[1,3,239,191,189]");
        check(into("\uD800", 2), "[0,0,0,0]");
        check(into("", 0), "[0,0]");
        check(into("abc", 0), "[0,0]");

        // Only the bytes of the view change.
        const whole = new Uint8Array(4).fill(9);
        check(encoder.encodeInto("xyz", whole.subarray(1, 3)), '{"read":2,"written":2}');
        check([...whole], "[9,120,121,9]");

        const code = (...args) => {
            try { encoder.encodeInto(...args); } catch (e) { return e.name + " " + e.code; }
        };
        for (const args of [[5, new Uint8Array(2)], ["a"], ["a", []], ["a", new ArrayBuffer(2)],
                            ["a", new Uint8ClampedArray(2)], ["a", new DataView(new ArrayBuffer(2))]]) {
            check(code(...args), '"TypeError ERR_INVALID_ARG_TYPE"');
        }
    "#;
    Runtime::new()
        .eval_module(source, "encode_into.mjs")
        .unwrap();
}
