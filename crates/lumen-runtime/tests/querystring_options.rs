use lumen_runtime::Runtime;

#[test]
fn querystring_honors_default_separators_and_options() {
    let source = r#"
        import qs from "node:querystring";
        const check = (actual, expected) => {
            actual = JSON.stringify(actual);
            if (actual !== expected) throw Error(`got ${actual}, expected ${expected}`);
        };

        const values = ["x", "y"];
        values[Symbol.iterator] = null;
        check(qs.stringify({ a: values }), '"a=x&a=y"');

        const items = ["first", "second"];
        check(qs.stringify({ a: items }, "&", "=", {
            encodeURIComponent(s) {
                if (s === "first") items.pop();
                return s;
            },
        }), '"a=first&a="');

        // An empty separator means the default one.
        check(qs.parse("a=1&b=2", null, null), '{"a":"1","b":"2"}');
        check(qs.parse("a=1&b=2", "", ""), '{"a":"1","b":"2"}');
        check(qs.stringify({ a: [1, 2], b: "x y" }, null, null), '"a=1&a=2&b=x%20y"');
        check(qs.stringify({ a: 1, b: 2 }, "", ""), '"a=1&b=2"');

        check(qs.parse("a=1&b=2&c=3", null, null, { maxKeys: 2 }), '{"a":"1","b":"2"}');
        check(qs.parse("a=1&&b=2", null, null, { maxKeys: 2 }), '{"a":"1"}');
        const many = Array.from({ length: 1500 }, (_, i) => "k" + i).join("&");
        const count = (options) => Object.keys(qs.parse(many, null, null, options)).length;
        check([undefined, "5", 0, -1, NaN, 1.5].map((maxKeys) => count({ maxKeys })), "[1000,1000,1500,1500,1500,1500]");

        const seen = [];
        const decodeURIComponent = (text) => { seen.push(text); return `<${text}>`; };
        check(qs.parse("a%20b=c&d=%41+e&f=", null, null, { decodeURIComponent }),
              '{"<a%20b>":"<c>","<d>":"<%41%20e>","<f>":""}');
        check(seen, '["a%20b","c","d","%41%20e","f"]');
        const failing = () => { throw Error("bad"); };
        check(qs.parse("a+b=c%41", null, null, { decodeURIComponent: failing }), '{"a b":"cA"}');

        const encodeURIComponent = (text) => `<${text}>`;
        check(qs.stringify({ "a b": "c d", n: 5 }, ";", ":", { encodeURIComponent }), '"<a b>:<c d>;<n>:<5>"');

        // Without an option, the replaceable functions of the module are used.
        const { escape, unescape } = qs;
        qs.escape = (text) => "E" + text;
        qs.unescape = (text) => "U" + text;
        check(qs.stringify({ a: "b" }), '"Ea=Eb"');
        check(qs.parse("a=1"), '{"Ua":"U1"}');
        Object.assign(qs, { escape, unescape });
        check(qs.parse("a+b=%41"), '{"a b":"A"}');
    "#;
    Runtime::new()
        .eval_module(source, "querystring_options.mjs")
        .unwrap();
}

#[test]
fn querystring_reads_value_before_encoding_key() {
    let source = r#"
        import qs from "node:querystring";
        const check = (actual, expected) => {
            actual = JSON.stringify(actual);
            if (actual !== expected) throw Error(`got ${actual}, expected ${expected}`);
        };

        const events = [];
        const obj = { get a() { events.push("get"); return "old"; } };
        check(qs.stringify(obj, "&", "=", {
            encodeURIComponent(text) {
                events.push("encode:" + text);
                if (text === "a") Object.defineProperty(obj, "a", { value: "new" });
                return text;
            },
        }), '"a=old"');
        check(events, '["get","encode:a","encode:old"]');

        events.length = 0;
        const getterError = Error("getter");
        const encoderError = Error("encoder");
        let caught;
        try {
            qs.stringify({ get a() { throw getterError; } }, "&", "=", {
                encodeURIComponent() { events.push("encode"); throw encoderError; },
            });
        } catch (error) { caught = error; }
        check(caught === getterError, "true");
        check(events, "[]");

        caught = undefined;
        try {
            qs.stringify({ get a() { events.push("get"); return "old"; } }, "&", "=", {
                encodeURIComponent() { throw encoderError; },
            });
        } catch (error) { caught = error; }
        check(caught === encoderError, "true");
        check(events, '["get"]');

        const array = ["old"];
        const holder = { a: array };
        check(qs.stringify(holder, "&", "=", {
            encodeURIComponent(text) {
                if (text === "a") {
                    holder.a = ["replacement"];
                    array.push("added");
                }
                return text;
            },
        }), '"a=old&a=added"');
    "#;
    Runtime::new()
        .eval_module(source, "querystring_callback_order.mjs")
        .unwrap();
}
