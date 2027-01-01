use lumen_runtime::Runtime;

#[test]
fn uv_errname() {
    Runtime::new()
        .eval_module(
            r#"
            import util from "node:util";
            const uv = process.binding("uv");
            const { errname } = uv;
            const enoent = process.platform === "win32" ? -4058 : -2;
            const keys = Object.keys, set = Map.prototype.set;
            try {
                Object.keys = Map.prototype.set = () => { throw Error("late lookup"); };
                if (errname(enoent) !== "ENOENT") throw Error("missing ENOENT");
            } finally {
                Object.keys = keys;
                Map.prototype.set = set;
            }
            const copy = util.getSystemErrorMap();
            copy.delete(enoent);
            if (util.getSystemErrorMessage(enoent) !== "no such file or directory") throw Error("lost entry");
            for (const n of [-13, -9, -123456]) {
                if (errname(n) !== util.getSystemErrorName(n)) throw Error("errno " + n);
            }
            if (uv.getErrorMap().get(enoent)[0] !== "ENOENT") throw Error("error map");
            "#,
            "uv_errname.mjs",
        )
        .unwrap();
}
