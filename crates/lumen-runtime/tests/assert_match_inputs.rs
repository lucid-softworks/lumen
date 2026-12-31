use lumen_runtime::Runtime;

#[test]
fn assert_match_inputs() {
    let source = r#"
        import assert from "node:assert";
        function thrown(fn) {
            try { fn(); } catch (e) { return e; }
            throw Error("expected failure");
        }
        for (const op of ["match", "doesNotMatch"]) {
            const pattern = op === "match" ? /1/ : /2/;
            const error = thrown(() => assert[op](1, pattern));
            if (error.code !== "ERR_ASSERTION" || error.operator !== op ||
                error.actual !== 1 || error.expected !== pattern) throw Error("wrong assertion details");
            const invalid = thrown(() => assert[op]("x", { test() { return true; } }));
            if (!(invalid instanceof TypeError) || invalid.code !== "ERR_INVALID_ARG_TYPE") throw invalid;
            const message = new Error("custom");
            if (thrown(() => assert[op](1, pattern, message)) !== message) throw Error("lost message");
        }
        const re = /x/;
        re.test = () => false;
        assert.match("x", re);
        assert.doesNotMatch("y", /x/);
    "#;
    Runtime::new()
        .eval_module(source, "assert_match_inputs.mjs")
        .unwrap();
}
