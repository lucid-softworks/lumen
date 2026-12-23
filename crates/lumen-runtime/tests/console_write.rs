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
