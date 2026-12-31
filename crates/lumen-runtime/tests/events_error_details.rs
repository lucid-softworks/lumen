use lumen_runtime::{Completion, Runtime};

#[test]
fn events_describe_unhandled_values_and_invalid_arguments() {
    let source = r##"
        const assert = require("node:assert");
        const EventEmitter = require("node:events");
        const caught = (run) => {
          try { run(); } catch (error) { return error; }
          throw Error("nothing was thrown");
        };

        const throws = { [Symbol.for("nodejs.util.inspect.custom")]() { throw Error("inspect"); }, toString: () => "plain" };
        for (const [value, text] of [["x", "'x'"], [undefined, "undefined"], [{ a: 1 }, "{ a: 1 }"], [throws, "plain"]]) {
          const error = caught(() => new EventEmitter().emit("error", value));
          assert.strictEqual(error.code, "ERR_UNHANDLED_ERROR");
          assert.strictEqual(error.message, `Unhandled error. (${text})`);
          assert.strictEqual(error.context, value);
        }
        const original = new TypeError("kept");
        assert.strictEqual(caught(() => new EventEmitter().emit("error", original)), original);

        for (const [listener, received] of [[undefined, "undefined"], [1, "type number (1)"], [{}, "an instance of Object"],
          ["y".repeat(30), `type string ('${"y".repeat(25)}...')`]]) {
          for (const method of ["on", "once", "off", "prependOnceListener"]) {
            assert.throws(() => new EventEmitter()[method]("a", listener), {
              name: "TypeError", code: "ERR_INVALID_ARG_TYPE",
              message: `The "listener" argument must be of type function. Received ${received}`,
            });
          }
        }

        for (const set of [(n) => new EventEmitter().setMaxListeners(n), (n) => { EventEmitter.defaultMaxListeners = n; }]) {
          assert.throws(() => set("1"), { name: "TypeError", code: "ERR_INVALID_ARG_TYPE" });
          assert.throws(() => set(-1), { name: "RangeError", code: "ERR_OUT_OF_RANGE" });
          assert.throws(() => set(NaN), { name: "RangeError", code: "ERR_OUT_OF_RANGE" });
        }
        assert.strictEqual(EventEmitter.defaultMaxListeners, 10);
        EventEmitter.defaultMaxListeners = 3;
        assert.strictEqual(new EventEmitter().getMaxListeners(), 3);
    "##;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
