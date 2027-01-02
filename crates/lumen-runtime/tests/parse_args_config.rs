use lumen_runtime::Runtime;

// The same script passes in Node.js 26.15.1.
#[test]
fn parse_args_config() {
    Runtime::new()
        .eval_module(
            r#"
            import { parseArgs } from "node:util";
            import assert from "node:assert/strict";
            const rejects = (config, message, code = "ERR_INVALID_ARG_TYPE") =>
                assert.throws(() => parseArgs({ args: [], ...config }), { name: "TypeError", code, message });

            rejects({ args: "x" }, `The "args" argument must be an instance of Array. Received type string ('x')`);
            rejects({ options: [] }, 'The "options" argument must be of type object. Received an instance of Array');
            for (const name of ["strict", "allowPositionals", "tokens", "allowNegative"]) {
                rejects({ [name]: 1 }, `The "${name}" argument must be of type boolean. Received type number (1)`);
            }

            const option = (fields, message, code) => rejects({ options: { a: fields } }, message, code);
            option(5, 'The "options.a" property must be of type object. Received type number (5)');
            option({ type: "strin" }, `The "options.a.type" property must be ('string|boolean'). Received type string ('strin')`);
            option({ type: "string", short: "ab" }, "The property 'options.a.short' must be a single character. Received 'ab'", "ERR_INVALID_ARG_VALUE");
            option({ type: "string", short: undefined }, 'The "options.a.short" property must be of type string. Received undefined');
            option({ type: "string", multiple: 1 }, 'The "options.a.multiple" property must be of type boolean. Received type number (1)');
            option({ type: "boolean", default: "x" }, `The "options.a.default" property must be of type boolean. Received type string ('x')`);
            option({ type: "string", default: ["x"] }, 'The "options.a.default" property must be of type string. Received an instance of Array');
            option({ type: "string", multiple: true, default: "x" }, `The "options.a.default" property must be an instance of Array. Received type string ('x')`);
            option({ type: "string", multiple: true, default: ["x", 1] }, 'The "options.a.default[1]" property must be of type string. Received type number (1)');

            const { values } = parseArgs({
                args: ["-v", "--name", "n"],
                options: {
                    verbose: { type: "boolean", short: "v" },
                    name: { type: "string" },
                    level: { type: "string", default: "1" },
                    tag: { type: "string", multiple: true, default: ["x"] },
                    unset: { type: "string", default: undefined },
                },
            });
            assert.deepEqual({ ...values }, { verbose: true, name: "n", level: "1", tag: ["x"] });
            "#,
            "parse_args_config.mjs",
        )
        .unwrap();
}
