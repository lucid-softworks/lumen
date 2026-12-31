use lumen_runtime::Runtime;

#[test]
fn util_style_text() {
    Runtime::new()
        .eval_module(
            r#"
            import {styleText, inspect} from "node:util";
            delete process.env.FORCE_COLOR;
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

#[test]
fn style_text_respects_stream_color_support_and_force_color() {
    Runtime::new()
        .eval_module(
            r#"
            import {styleText} from "node:util";
            import assert from "node:assert/strict";
            delete process.env.FORCE_COLOR;
            const red = "\x1b[31mx\x1b[39m";
            const tty = {isTTY:true, getColorDepth:() => 4};
            delete process.env.NO_COLOR;
            delete process.env.NODE_DISABLE_COLORS;
            process.env.TERM = "xterm";
            assert.equal(styleText("red", "x"), "x");
            assert.equal(styleText("red", "x", {stream:{}}), "x");
            assert.equal(styleText("red", "x", {stream:tty}), red);
            assert.equal(styleText("red", "x", {stream:{isTTY:true, getColorDepth:() => 1}}), "x");
            process.stdout.isTTY = true;
            assert.equal(styleText("red", "x"), red);
            process.env.NO_COLOR = "1";
            assert.equal(styleText("red", "x"), "x");
            assert.equal(styleText("red", "x", {stream:process.stderr}), "x");
            assert.throws(() => styleText("invalid", "x"), {code:"ERR_INVALID_ARG_VALUE"});
            process.env.FORCE_COLOR = "0";
            assert.equal(styleText("red", "x", {stream:tty}), "x");
            assert.equal(styleText("red", "x", {validateStream:false}), red);
            for (const force of ["", "true", "1", "2", "3"]) {
                process.env.FORCE_COLOR = force;
                assert.equal(styleText("red", "x", {stream:{isTTY:false}}), red);
            }
            "#,
            "util_style_text_streams.mjs",
        )
        .unwrap();
}
