use lumen_runtime::Runtime;

#[test]
fn test_reporters_tap() {
    Runtime::new()
        .eval_module(
            r#"
            import { tap } from "node:test/reporters";
            if (typeof tap !== "function" || require("node:test/reporters").tap !== tap) throw Error("exports");
            let output = "";
            for await (const line of tap([
                {type: "test:pass", data: {name: "a", testNumber: 1}},
                {type: "test:fail", data: {name: "b", testNumber: 2, todo: true}},
                {type: "test:plan", data: {count: 2}}
            ])) output += line;
            if (output !== "TAP version 13\nok 1 - a\nnot ok 2 - b # TODO\n1..2\n") throw Error(output);
            "#,
            "test_reporters_tap.mjs",
        )
        .unwrap();
}
