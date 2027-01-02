use lumen_runtime::{Completion, Runtime};

#[test]
fn util_inspect_honors_sorted_getters_and_max_string_length() {
    let source = r##"
        const assert = require("node:assert");
        const { inspect, formatWithOptions } = require("node:util");
        const check = (cases) => {
          for (const [value, options, expected] of cases) assert.strictEqual(inspect(value, options), expected);
        };

        const reverse = (a, b) => (a < b ? 1 : -1);
        const withExtras = Object.assign([3, 1], { z: 1, k: 2 });
        const error = Object.assign(new Error("m"), { z: 1, a: 2 });
        error.stack = "Error: m\n    at f";
        check([
          [{ b: 1, a: { d: 1, c: 2 } }, { sorted: true }, "{ a: { c: 2, d: 1 }, b: 1 }"],
          [{ b: 1, a: 2 }, { sorted: reverse }, "{ b: 1, a: 2 }"],
          [{ a: 2, b: 1 }, { sorted: reverse }, "{ b: 1, a: 2 }"],
          [{ b: 1, a: 2 }, { sorted: false }, "{ b: 1, a: 2 }"],
          // Array items keep their order. Only the extra properties move.
          [withExtras, { sorted: true }, "[ 3, 1, k: 2, z: 1 ]"],
          [new Set(["b", "a"]), { sorted: true }, "Set(2) { 'a', 'b' }"],
          [new Map([["b", 1], ["a", 2]]), { sorted: true }, "Map(2) { 'a' => 2, 'b' => 1 }"],
          [error, { sorted: true }, "Error: m\n    at f {\n  a: 2,\n  z: 1\n}"],
        ]);

        const readOnly = { get a() { return 5; } };
        const readWrite = { get a() { return "x"; }, set a(value) {} };
        check([
          [readOnly, { getters: true }, "{ a: [Getter: 5] }"],
          [readWrite, { getters: true }, "{ a: [Getter/Setter: 'x'] }"],
          [readOnly, { getters: "get" }, "{ a: [Getter: 5] }"],
          [readWrite, { getters: "get" }, "{ a: [Getter/Setter] }"],
          [readOnly, { getters: "set" }, "{ a: [Getter] }"],
          [readWrite, { getters: "set" }, "{ a: [Getter/Setter: 'x'] }"],
          [readOnly, {}, "{ a: [Getter] }"],
          [{ set a(value) {} }, { getters: true }, "{ a: [Setter] }"],
          [{ get a() { return null; } }, { getters: true }, "{ a: [Getter: null] }"],
          [{ get a() { return { b: 1 }; } }, { getters: true }, "{ a: [Getter] { b: 1 } }"],
          [{ get a() { return function f() {}; } }, { getters: true }, "{ a: [Getter] [Function: f] }"],
          [{ b: 2, get a() { return this.b; } }, { getters: true }, "{ b: 2, a: [Getter: 2] }"],
          [{ get a() { throw null; } }, { getters: true }, "{ a: [Getter: <Inspection threw (null)>] }"],
          [{ get a() { throw error; } }, { getters: true, sorted: true },
            "{\n  a: [Getter: <Inspection threw (Error: m\n      at f {\n    a: 2,\n    z: 1\n  })>]\n}"],
        ]);

        check([
          ["hello", { maxStringLength: 3 }, "'hel'... 2 more characters"],
          ["hello", { maxStringLength: 4 }, "'hell'... 1 more character"],
          ["hello", { maxStringLength: 5 }, "'hello'"],
          ["hello", { maxStringLength: 0 }, "''... 5 more characters"],
          ["x".repeat(10001), { maxStringLength: null }, `'${"x".repeat(10001)}'`],
          ["x".repeat(10001), {}, `'${"x".repeat(10000)}'... 1 more character`],
          // A property name is never cut.
          [{ hello: "hello" }, { maxStringLength: 2 }, "{ hello: 'he'... 3 more characters }"],
          [Object("hello"), { maxStringLength: 2 }, "[String: 'he'... 3 more characters]"],
        ]);
        assert.strictEqual(formatWithOptions({ maxStringLength: 2 }, "hello", ["hello"]), "hello [ 'he'... 3 more characters ]");
    "##;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
