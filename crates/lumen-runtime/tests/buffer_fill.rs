use lumen_runtime::Runtime;

#[test]
fn buffer_fill_repeats_strings_and_byte_views() {
    Runtime::new()
        .eval_module(
            r#"
            const eq = (actual, expected, label) => {
              const text = actual.toString("latin1");
              if (text !== expected) throw Error(`${label}: ${JSON.stringify(text)}`);
            };
            const dots = (n) => Buffer.alloc(n, ".");
            eq(dots(5).fill("ab"), "ababa", "string");
            eq(dots(5).fill(Buffer.from("xyz")), "xyzxy", "buffer");
            eq(dots(5).fill(new Uint8Array([97, 98])), "ababa", "view");
            eq(dots(5).fill(new Uint16Array([0x6261])), "ababa", "wide view");
            eq(dots(5).fill("a"), "aaaaa", "one byte");
            eq(dots(3).fill(98), "bbb", "number");
            eq(dots(3).fill(""), "\0\0\0", "empty string");
            eq(dots(6).fill("ab", 1, 4), ".aba..", "range");
            eq(dots(4).fill("6162", "hex"), "abab", "encoding as offset");
            eq(dots(4).fill("6162", 1, "hex"), ".aba", "encoding as end");
            // The end only counts once there is an offset.
            eq(dots(3).fill("ab", undefined, -1), "aba", "end without offset");
            eq(Buffer.alloc(4, Buffer.from("ab")), "abab", "alloc");
            eq(Buffer.alloc(4, "6162", "hex"), "abab", "alloc encoding");

            const code = (f) => { try { f(); return "none"; } catch (e) { return e.code; } };
            const codes = [
              () => dots(3).fill("a", -1), () => dots(3).fill("a", 0, 4), () => dots(3).fill("a", "bogus"),
              () => dots(3).fill("zz", "hex"), () => dots(3).fill(new Uint8Array(0)), () => dots(3).fill("a", null),
            ].map(code).join();
            if (codes !== "ERR_OUT_OF_RANGE,ERR_OUT_OF_RANGE,ERR_UNKNOWN_ENCODING,ERR_INVALID_ARG_VALUE,ERR_INVALID_ARG_VALUE,ERR_INVALID_ARG_TYPE") {
              throw Error(codes);
            }
            "#,
            "buffer_fill.mjs",
        )
        .unwrap();
}
