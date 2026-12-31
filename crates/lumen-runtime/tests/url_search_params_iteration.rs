use lumen_runtime::{Completion, Runtime};

#[test]
fn url_search_params_iteration_uses_the_current_query() {
    let mut runtime = Runtime::new();
    let source = r#"
        function check(actual, expected, label) {
            if (JSON.stringify(actual) !== JSON.stringify(expected))
                throw new Error(label + ": got " + JSON.stringify(actual));
        }

        for (const method of ["keys", "values", "entries", Symbol.iterator]) {
            const url = new URL("https://example.com/?keep=1&skip=2&keep=3");
            const params = url.searchParams;
            const it = params[method]();
            const item = (k, v) => method === "keys" ? k : method === "values" ? v : [k, v];
            if (!(it instanceof Iterator) || it[Symbol.iterator]() !== it)
                throw new Error("missing iterator prototype");
            check(it.next().value, item("keep", "1"), "initial step");

            params.set("keep", "one");
            params.delete("skip");
            params.append("next", "two");
            check(it.next().value, item("next", "two"), "set/delete/append");

            url.search = "?a=1&b=2&third=3";
            check(it.next().value, item("third", "3"), "owner replaced query");
            check(it.next().done, true, "end");
            params.append("after", "4");
            check(it.next().value, item("after", "4"), "append after end");

            const second = new URLSearchParams("x=0&y=1&z=2");
            const mapped = second[method]().map((v, i) => {
                if (i === 0) {
                    second.delete("y");
                    second.append("w", "3");
                }
                return v;
            });
            check(mapped.toArray(), [item("x", "0"), item("z", "2"), item("w", "3")], "live helper");
        }

        const url = new URL("https://example.com/?a=1&b=2");
        const params = url.searchParams;
        const seen = [];
        const receiver = {};
        params.forEach(function (value, name, owner) {
            if (this !== receiver || owner !== params) throw new Error("wrong callback context");
            seen.push([name, value]);
            if (name === "a") url.search = "?new=ignored&c=3&d=4";
            if (name === "c") params.delete("d");
        }, receiver);
        check(seen, [["a", "1"], ["c", "3"]], "forEach mutation");
        const entry = params.entries().next().value;
        entry[1] = "edited copy";
        check(params.get("new"), "ignored", "entry must not expose backing list");
    "#;
    if let Completion::Throw { name, message } = runtime.eval(source).expect("test parses") {
        panic!("{name}: {message}");
    }
}
