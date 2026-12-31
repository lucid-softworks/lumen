use lumen_runtime::{Completion, Runtime};

#[test]
fn headers_accept_iterables_of_pairs() {
    let source = r#"
        function check(condition, label) {
            if (!condition) throw new Error(label);
        }
        function rejects(init) {
            try { new Headers(init); } catch (error) { return error instanceof TypeError; }
            return false;
        }

        const map = new Map([["X-Task", "queued"]]);
        check(new Headers(map).get("x-task") === "queued", "Map header missing");
        check(new Request("https://example.test", { headers: map }).headers.get("x-task") === "queued", "Request headers");
        check(new Response(null, { headers: map }).headers.get("x-task") === "queued", "Response headers");

        let iterations = 0;
        const init = {
            ignored: "not a header",
            get [Symbol.iterator]() {
                iterations++;
                return function* () {
                    yield new Set(["x-task", "one"]);
                    yield ["X-Task", "two"];
                };
            },
        };
        const headers = new Headers(init);
        check(iterations === 1, "iterator getter read more than once");
        check(headers.get("x-task") === "one, two" && !headers.has("ignored"), "iterable pairs");
        check(new Headers(headers).get("x-task") === "one, two", "Headers copy");

        let entryReads = 0;
        Object.defineProperty(headers, "entries", {
            get() {
                entryReads++;
                return function* () { yield ["X-Override", "entry"]; };
            },
        });
        const copy = new Headers(headers);
        check(entryReads === 1, "entries getter read more than once");
        check(copy.get("x-override") === "entry" && !copy.has("x-task"), "custom entries copy");
        check(new Headers({ "X-Task": "record" }).get("x-task") === "record", "record fallback");
        for (const invalid of [null, "xy", ["xy"], [["x"]], [["x", "y", "z"]], [{0: "x", 1: "y", length: 2}]]) {
            check(rejects(invalid), "expected TypeError: " + JSON.stringify(invalid));
        }
    "#;
    let mut runtime = Runtime::new();
    if let Completion::Throw { name, message } = runtime.eval(source).expect("source parses") {
        panic!("{name}: {message}");
    }
}

#[test]
fn headers_iterators_follow_the_current_sorted_list() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert";
            const h = new Headers({ a: "1", b: "2", c: "3" });
            const entries = h.entries();
            assert.strictEqual(Object.prototype.toString.call(entries), "[object Headers Iterator]");
            assert.deepStrictEqual(h.keys().map(k => k.toUpperCase()).toArray(), ["A", "B", "C"]);
            assert.deepStrictEqual(entries.next().value, ["a", "1"]);
            h.delete("b");
            assert.deepStrictEqual(entries.next().value, ["c", "3"]);
            h.append("d", "4");
            assert.deepStrictEqual(entries.next().value, ["d", "4"]);
            assert.strictEqual(entries.next().done, true);
            h.append("e", "5");
            assert.deepStrictEqual(entries.next().value, ["e", "5"]);

            const keys = h.keys(), values = h.values();
            assert.strictEqual(keys.next().value, "a");
            assert.strictEqual(values.next().value, "1");
            h.delete("d");
            h.set("b", "new");
            h.set("c", "updated");
            assert.deepStrictEqual([...keys], ["b", "c", "e"]);
            assert.deepStrictEqual([...values], ["new", "updated", "5"]);
            const seen = [];
            h.forEach((value, name) => {
                seen.push(name);
                if (name === "a") h.delete("a");
                if (name === "c") h.append("z", "last");
            });
            assert.deepStrictEqual(seen, ["a", "c", "e", "z"]);
            "#,
            "headers_iteration.mjs",
        )
        .unwrap();
}

#[test]
fn native_normalization_keeps_coercion_order_and_rejects_invalid_fields() {
    let source = r#"
        const h = new Headers();
        const log = [];
        const key = {toString() { log.push('name'); return 'X-Case'; }};
        const val = {toString() { log.push('value'); return ' \r\n\t a\t b \n'; }};
        h.set(key, val);
        h.append(key, val);
        if (log.join() !== 'name,value,name,value' || h.get('x-CASE') !== 'a\t b, a\t b') {
            throw new Error('conversion order or normalization');
        }
        for (let i = 0; i < 128; i++) {
            const c = String.fromCharCode(i);
            const valid = /^[A-Za-z0-9!#$%&'*+.^_|~-]$/.test(c) || i === 96;
            try {
                h.has(c);
                if (!valid) throw new Error('accepted '+i);
            } catch (e) { if (valid || !(e instanceof TypeError)) throw e; }
        }
        for (const x of ['a\0secret','a\rsecret','a\nsecret']) {
            try { h.set('x',x); throw new Error('accepted bad value'); }
            catch (e) { if (!(e instanceof TypeError) || e.message.includes('secret')) throw e; }
        }
        h.set('X', '\t\ud800α\u00a0 ');
        if (h.get('x') !== '\ud800α\u00a0') throw new Error('UTF-16 or whitespace');
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
