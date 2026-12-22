use lumen_runtime::Runtime;

#[test]
fn fs_read_binding() {
    Runtime::new()
        .eval_module(
            r#"
            import fs from "node:fs";
            const binding = process.binding("fs");
            if (binding !== process.binding("fs") || !process.binding("uv").getErrorMap().size) throw Error("binding");
            const original = binding.readFileUtf8;
            binding.readFileUtf8 = (name, flags) => name === "virtual" && flags === 0 ? "hello" : "unexpected";
            if (fs.readFileSync("virtual", "utf8") !== "hello") throw Error("read");
            binding.readFileUtf8 = original;
            let seen = false;
            binding.open = (path, flags, mode, req) => {
              seen = req instanceof binding.FSReqCallback && typeof req.context.read === "function";
              req.oncomplete(Error("intercepted"));
            };
            fs.readFile("virtual", err => { if (err.message !== "intercepted") throw err; });
            if (!seen) throw Error("open");
            "#,
            "fs_read_binding.mjs",
        )
        .unwrap();
}
