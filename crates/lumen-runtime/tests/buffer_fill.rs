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

#[test]
fn buffer_fill_ignores_own_properties_that_shadow_a_view() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert";
            const store = Buffer.from("....");
            const shadow = (view, values) => {
              for (const [key, value] of Object.entries(values)) Object.defineProperty(view, key, { value });
              return view;
            };
            const tail = (values) => shadow(Buffer.from(store.buffer, store.byteOffset + 2, 2), values);
            const elsewhere = { buffer: new ArrayBuffer(8), byteOffset: store.byteOffset, byteLength: 4 };

            const v = tail({ byteOffset: store.byteOffset });
            v.fill("ab");
            assert.strictEqual(store.toString(), "..ab");
            tail(elsewhere).fill("cd");
            assert.strictEqual(store.toString(), "..cd");
            tail(elsewhere).fill("e");
            assert.strictEqual(store.toString(), "..ee");
            tail(elsewhere).fill(102, 1);
            assert.strictEqual(store.toString(), "..ef");
            // As in Node, a longer `length` can't reach past the end of the view.
            for (const value of ["ab", "a", 1]) {
              assert.throws(() => tail({ length: 4 }).fill(value), { code: "ERR_BUFFER_OUT_OF_BOUNDS" });
            }
            assert.strictEqual(store.toString(), "..ef");

            // The pattern is read from where its view really is, too.
            const source = new Uint8Array([49, 50, 51, 52]).buffer;
            const zeros = { byteOffset: 0, byteLength: 4, length: 4 };
            assert.strictEqual(Buffer.alloc(4).fill(shadow(new Uint8Array(source, 2, 2), zeros)).toString(), "3434");
            assert.strictEqual(Buffer.alloc(4).fill(shadow(new DataView(source, 1, 2), zeros)).toString(), "2323");
            assert.strictEqual(Buffer.alloc(3, shadow(new Uint8Array(source, 2, 2), zeros)).toString(), "343");
            "#,
            "buffer_fill_shadowed.mjs",
        )
        .unwrap_or_else(|error| panic!("{error:?}"));
}
