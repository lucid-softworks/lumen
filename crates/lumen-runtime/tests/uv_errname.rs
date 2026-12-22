use lumen_runtime::Runtime;

#[test]
fn uv_errname() {
    Runtime::new()
        .eval_module(
            r#"
            import util from "node:util";
            const uv = process.binding("uv");
            const { errname } = uv;
            if (errname(-2) !== "ENOENT") throw Error("missing ENOENT");
            for (const n of [-13, -9, -123456]) {
                if (errname(n) !== util.getSystemErrorName(n)) throw Error("errno " + n);
            }
            if (uv.getErrorMap().get(-2)[0] !== "ENOENT") throw Error("error map");
            "#,
            "uv_errname.mjs",
        )
        .unwrap();
}
