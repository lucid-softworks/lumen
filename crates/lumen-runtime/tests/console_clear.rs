use lumen_runtime::Runtime;

#[test]
fn console_clear() {
    Runtime::new()
        .eval_module(
            r#"
            import { Console } from "node:console";
            let text = "";
            const out = { write(s) { text += s; }, isTTY: false };
            const logger = new Console(out);
            process.env.TERM = "xterm";
            logger.clear();
            if (text) throw Error("redirected output");
            out.isTTY = true;
            logger.clear();
            if (text !== "\x1b[1;1H\x1b[0J") throw Error("terminal output");
            process.env.TERM = "dumb";
            text = "";
            logger.clear();
            if (text) throw Error("dumb terminal");
            "#,
            "console_clear.mjs",
        )
        .unwrap();
}
