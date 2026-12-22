use lumen_runtime::Runtime;

#[test]
fn search_params_bodies_use_the_parameter_list() {
    Runtime::new()
        .eval_module(
            r#"
            class Custom extends URLSearchParams {
                toString() { return "wrong=1"; }
            }
            const own = new URLSearchParams("a=1&b=x y");
            own.toString = () => "wrong=1";
            for (const params of [own, new Custom("a=1&b=x y")]) {
                const request = new Request("http://localhost/", { method: "POST", body: params });
                for (const body of [request, new Response(params)]) {
                    const type = body.headers.get("content-type");
                    if (type !== "application/x-www-form-urlencoded;charset=UTF-8") throw Error(type);
                    const text = await body.text();
                    if (text !== "a=1&b=x+y") throw Error(text);
                }
            }
            "#,
            "search_params_body.mjs",
        )
        .unwrap();
}
