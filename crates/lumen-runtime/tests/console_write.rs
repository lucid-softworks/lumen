use lumen_runtime::Runtime;

#[test]
fn global_console_uses_current_stream_methods() {
    Runtime::new().eval_module(r#"
        const {log} = console;
        const lines = [];
        for (const key of ["stdout", "stderr"]) {
            const stream = process[key];
            const original = stream.write;
            stream.write = function(chunk) {
                if (this !== stream) throw Error("receiver");
                lines.push([key,chunk]);
                return true;
            };
            try {
                if (key === "stdout") { log("hello"); console.info("n=%d", 42); }
                else { console.warn("warning"); console.error("error"); }
            } finally { stream.write = original; }
        }
        const expected = [["stdout","hello\n"],["stdout","n=42\n"],["stderr","warning\n"],["stderr","error\n"]];
        if (JSON.stringify(lines) !== JSON.stringify(expected)) throw Error(JSON.stringify(lines));
    "#, "console_write.mjs").unwrap();
}

#[test]
fn replaced_globals_do_not_bypass_an_installed_writer() {
    Runtime::new()
        .eval_module(
            r#"
            const out = process.stdout;
            let line;
            out.write = chunk => { line = chunk; return true; };
            globalThis.process = {};
            globalThis.String = () => { throw Error("replaced String"); };
            console.log("exit", 1, true, null, undefined);
            if (line !== "exit 1 true null undefined\n") throw Error("missing output");
            "#,
            "console_replaced_globals.mjs",
        )
        .unwrap();
}
