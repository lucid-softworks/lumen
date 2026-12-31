use lumen_runtime::Runtime;

#[test]
fn util_function_arguments() {
    let source = r#"
        import util from "node:util";
        let calls = 0;
        const wrapped = util.callbackify(() => {
            calls++;
            return Promise.resolve(1);
        });
        for (const invoke of [
            () => wrapped(), () => wrapped(null), () => wrapped(1, "bad"),
            () => util.callbackify(42), () => util.promisify(null),
            () => util.inherits(null, Object), () => util.inherits(function Child() {}, undefined),
            () => util.inherits(function Child() {}, () => {}),
        ]) {
            let error;
            try { invoke(); } catch (e) { error = e; }
            if (!(error instanceof TypeError) || error.code !== "ERR_INVALID_ARG_TYPE") throw Error("expected a coded TypeError");
        }
        if (calls !== 0) throw Error("invalid callback started the operation");
    "#;
    Runtime::new()
        .eval_module(source, "util_function_arguments.mjs")
        .unwrap();
}
