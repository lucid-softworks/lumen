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
