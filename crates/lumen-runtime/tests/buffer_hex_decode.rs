use lumen_runtime::{Completion, Runtime};

#[test]
fn buffer_hex_decode_stops_at_the_first_invalid_pair() {
    let result = Runtime::new()
        .eval(
            r#"
            for (const [input, expected] of [
                ["12xx34", "12"], ["ab cdef", "ab"], ["a!bc", ""],
                ["ABC", "ab"], ["deadBEEF", "deadbeef"]
            ]) {
                const actual = Buffer.from(input, "hex").toString("hex");
                if (actual !== expected) throw Error(JSON.stringify([input, actual, expected]));
            }
            const target = Buffer.alloc(3, 0xff);
            if (target.write("12xx34", "hex") !== 1 || target.toString("hex") !== "12ffff")
                throw Error("hex write should stop at the invalid pair");
            if (Buffer.byteLength("12xx34", "hex") !== 3)
                throw Error("hex byteLength must still estimate from the input length");
            "#,
        )
        .unwrap();
    if let Completion::Throw { name, message } = result {
        panic!("{name}: {message}");
    }
}
