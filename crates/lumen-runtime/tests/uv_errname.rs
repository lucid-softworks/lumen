use lumen_runtime::Runtime;

#[test]
fn uv_errname() {
    Runtime::new()
        .eval_module(
            r#"
            import util from "node:util";
            const uv = process.binding("uv");
            const { errname } = uv;
            const keys = Object.keys, set = Map.prototype.set;
            try {
                Object.keys = Map.prototype.set = () => { throw Error("late lookup"); };
                if (errname(-2) !== "ENOENT") throw Error("missing ENOENT");
            } finally {
                Object.keys = keys;
                Map.prototype.set = set;
            }
            const copy = util.getSystemErrorMap();
            copy.delete(-2);
            if (util.getSystemErrorMessage(-2) !== "no such file or directory") throw Error("lost entry");
            for (const n of [-13, -9, -123456]) {
                if (errname(n) !== util.getSystemErrorName(n)) throw Error("errno " + n);
            }
            if (uv.getErrorMap().get(-2)[0] !== "ENOENT") throw Error("error map");
            "#,
            "uv_errname.mjs",
        )
        .unwrap();
}
