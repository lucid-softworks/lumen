//! How `util.format` and the console render their arguments. The global console's own routing is
//! covered next to its captured sinks in `src/tests.rs`.

use lumen_runtime::Runtime;

fn run(source: &str) {
    let source = format!(
        r#"
        import assert from "node:assert";
        import util from "node:util";
        const lines = [];
        const sink = {{ write: (text) => {{ lines.push(text.replace(/\n$/, "")); return true; }} }};
        const logger = new console.Console(sink, sink);
        const logged = (...args) => {{
            lines.length = 0;
            logger.log(...args);
            assert.strictEqual(util.format(...args), lines[0]);
            return lines[0];
        }};
        {source}
        "#
    );
    let mut runtime = Runtime::new();
    runtime
        .eval_module(&source, "console-log-format.mjs")
        .unwrap_or_else(|error| panic!("{error:?}"));
}

#[test]
fn placeholders_are_substituted() {
    run(r#"
        assert.strictEqual(logged("value=%s count=%d", "ok", 3), "value=ok count=3");
        assert.strictEqual(logged("%cred %cgreen", "color:red", "color:green"), "red green");
        assert.strictEqual(logged("%s %s", "a"), "a %s");
        assert.strictEqual(logged("100%", 1), "100% 1");
        assert.strictEqual(logged("%%", 1), "% 1");
        assert.strictEqual(logged("%s", 1, "b", { c: 1 }), "1 b { c: 1 }");
        assert.strictEqual(logged("%d %i %f", Symbol("s"), Symbol("s"), Symbol("s")), "NaN NaN NaN");
        assert.strictEqual(logged("%s %d", -0, -0), "-0 -0");
        assert.strictEqual(logged("%s %d %i", 1n, 2n, 3n), "1n 2n 3n");
    "#);
}

#[test]
fn string_placeholder_prefers_a_custom_to_string() {
    run(r#"
        class Named { toString() { return "named"; } }
        class Child extends Named {}
        class Plain { x = 1; }
        assert.strictEqual(logged("%s %s", new Named(), new Child()), "named named");
        assert.strictEqual(logged("%s", { toString: () => "own" }), "own");
        assert.strictEqual(logged("%s", new Plain()), "Plain { x: 1 }");
        assert.strictEqual(logged("%s", { a: 1 }), "{ a: 1 }");
    "#);
}

#[test]
fn values_are_joined_and_inspected() {
    run(r#"
        assert.strictEqual(logged("", { a: 1 }), " { a: 1 }");
        assert.strictEqual(logged({ a: "it's" }, "b"), `{ a: "it's" } b`);
        assert.strictEqual(logged(["a\nb", -0]), "[ 'a\\nb', -0 ]");
        assert.strictEqual(logged(new Uint8Array([1, 2])), "Uint8Array(2) [ 1, 2 ]");
        assert.strictEqual(logged({ [Symbol("k")]: 1 }), "{ [Symbol(k)]: 1 }");
        assert.ok(logged(Array(120).fill(0)).endsWith("0, ... 20 more items ]"));
        assert.strictEqual(logged([1, , 3, , ,]), "[ 1, <1 empty item>, 3, <2 empty items> ]");
        assert.strictEqual(logged(Object.assign([, 2], { 1.5: "x" })), "[ <1 empty item>, 2, '1.5': 'x' ]");
    "#);
}

#[test]
fn printing_an_object_does_not_run_its_getters() {
    run(r#"
        const value = {
            get a() { throw new Error("getter ran"); },
            set b(v) {},
            get c() { throw new Error("getter ran"); },
            set c(v) {},
        };
        assert.strictEqual(logged(value), "{ a: [Getter], b: [Setter], c: [Getter/Setter] }");

        const ran = () => { throw new Error("getter ran"); };
        const withGetter = (object, key, more) => Object.defineProperty(object, key, { enumerable: true, get: ran, ...more });
        assert.strictEqual(logged({ get constructor() { return ran(); } }), "{ constructor: [Getter] }");
        assert.strictEqual(logged(Object.create({ get constructor() { return ran(); } })), "{}");
        assert.strictEqual(logged(withGetter(new Uint8Array(1), "constructor", { enumerable: false })), "Uint8Array(1) [ 0 ]");
        assert.strictEqual(logged(withGetter([], 0)), "[ [Getter] ]");
        assert.strictEqual(logged(withGetter([1, 2], 1, { set() {} })), "[ 1, [Getter/Setter] ]");
        assert.ok(logged(withGetter(Array(150).fill(0), 1)).startsWith("[ 0, [Getter], 0, "));
        assert.ok(logged(withGetter(new Error("message"), "stack")).includes("Error: message"));

        class Loud extends Date { getTime() { return ran(); } toISOString() { return ran(); } }
        assert.ok(logged(new Loud(0)).includes("1970-01-01T00:00:00.000Z"));
        assert.strictEqual(logged(Object.create(Date.prototype), Object.create(RegExp.prototype)), "Date {} RegExp {}");
    "#);
}
