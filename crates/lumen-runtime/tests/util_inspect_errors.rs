use lumen_runtime::{Completion, Runtime};

#[test]
fn util_inspect_shows_what_is_attached_to_an_error() {
    let source = r##"
        const assert = require("node:assert");
        const { inspect } = require("node:util");
        const make = (properties, message = "m") => {
          const error = Object.assign(new Error(message), properties);
          error.stack = `Error: ${message}\n    at f`;
          return error;
        };
        const withCause = (cause) => Object.defineProperty(make({}), "cause", { value: cause, configurable: true });
        const circular = make({});
        circular.self = circular;
        const cases = [
          [make({}), "Error: m\n    at f"],
          [make({ code: "E", errno: -2 }), "Error: m\n    at f {\n  code: 'E',\n  errno: -2\n}"],
          [make({ name: "Other" }), "Error: m\n    at f {\n  name: 'Other'\n}"],
          [withCause("why"), "Error: m\n    at f {\n  [cause]: 'why'\n}"],
          [withCause(make({ code: 1 }, "n")),
            "Error: m\n    at f {\n  [cause]: Error: n\n      at f {\n    code: 1\n  }\n}"],
          [{ e: make({}) }, "{\n  e: Error: m\n      at f\n}"],
          [circular, /self: \[Circular \*1\]/],
        ];
        for (const [value, expected] of cases) {
          if (typeof expected === "string") assert.strictEqual(inspect(value), expected);
          else assert.match(inspect(value), expected);
        }
        assert.strictEqual(inspect([make({ code: 1 })], { depth: 0 }), "[ [Error] ]");
        assert.match(inspect(new AggregateError([make({ code: 1 })], "all")), /\[errors\]: \[\n/);
        assert.match(inspect(new Error("m", { cause: "why" })), /\[cause\]: 'why'/);

        // A getter is described, not called.
        let calls = 0;
        const lazy = Object.defineProperty(make({}), "lazy", { enumerable: true, get() { calls++; } });
        assert.match(inspect(lazy), /lazy: \[Getter\]/);
        assert.strictEqual(calls, 0);
    "##;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
