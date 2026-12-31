use lumen_runtime::Runtime;

#[test]
fn node_test_skip() {
    Runtime::new()
        .eval_module(
            r#"
            import { test } from "node:test";
            const ran = [];
            await test("disabled", {skip: true}, () => ran.push("disabled"));
            await test("reason", {skip: "unavailable"}, () => ran.push("reason"));
            await test("enabled", {skip: false}, () => ran.push("enabled"));
            await test("ordinary", () => ran.push("ordinary"));
            if (ran.join() !== "enabled,ordinary") throw Error(ran.join());
            "#,
            "node_test_skip.mjs",
        )
        .unwrap();
}
