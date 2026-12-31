use lumen_runtime::Runtime;

#[test]
fn util_skip_prototype() {
    Runtime::new()
        .eval_module(
            r#"
            import {isDeepStrictEqual as eq} from "node:util";
            const a = {x: 1}, b = Object.assign(Object.create(null), a);
            if (eq(a,b) || eq(a,b,false) || !eq(a,b,true)) throw Error("prototype");
            if (!eq([new Map([[a,new Set([a])]])], [new Map([[b,new Set([b])]])], true))
                throw Error("nested comparison");
            if (eq(a, {x:"1"}, true) || eq([], {}, true)) throw Error("lost strictness");
            for (const bad of [1, null, {skipPrototype:false}]) {
                try { eq(a,a,bad); }
                catch (e) { if (e instanceof TypeError && e.code === "ERR_INVALID_ARG_TYPE") continue; }
                throw Error("invalid option");
            }
            "#,
            "util_skip_prototype.mjs",
        )
        .unwrap();
}
