use lumen_runtime::Runtime;

#[test]
fn util_style_text() {
    Runtime::new()
        .eval_module(
            r#"
            import {styleText, inspect} from "node:util";
            const opts = {validateStream:false, stream:{isTTY:false}};
            const inner = styleText("blue","b",opts);
            const text = styleText(["red","green"],"a"+inner+"a",opts);
            if (!text.includes("\x1b[39m\x1b[32ma")) throw Error("foreground " + text);
            if (styleText("red","x",{stream:{isTTY:false}}) !== "x") throw Error("stream");
            for (const format of ["red", ["red"]]) {
                try { styleText(format,"x",{validateStream:0}); }
                catch (e) { if (e instanceof TypeError && e.code === "ERR_INVALID_ARG_TYPE") continue; }
                throw Error("validateStream");
            }
            inspect.colors.red = [91,39];
            if (styleText("red","x",opts) !== "\x1b[91mx\x1b[39m") throw Error("custom colors");
            "#,
            "util_style_text.mjs",
        )
        .unwrap();
}
