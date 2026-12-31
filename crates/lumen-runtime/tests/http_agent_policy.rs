use lumen_runtime::Runtime;

#[test]
fn http_agent_policy() {
    Runtime::new()
        .eval_module(
            r#"
            import http from "node:http";
            import https from "node:https";
            class ProxyAgent extends http.Agent {}
            const modified = new http.Agent();
            modified.createConnection = () => { throw Error("unexpected connection"); };
            for (const api of [http, https]) {
              for (const agent of [new ProxyAgent(), modified, {addRequest() {}}]) {
                try { api.get("http://127.0.0.1:1/", {agent}); throw Error("accepted agent"); }
                catch (err) { if (err.code !== "ERR_HTTP_AGENT_UNSUPPORTED") throw err; }
              }
              for (const agent of [false, new api.Agent(), api.globalAgent]) {
                api.request({host:"localhost", agent});
              }
            }
            "#,
            "http_agent_policy.mjs",
        )
        .unwrap();
}
