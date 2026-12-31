use lumen_runtime::Runtime;

#[test]
fn s3_token_source() {
    Runtime::new()
        .eval_module(
            r#"
            process.env = { AWS_SESSION_TOKEN:"ambient", AWS_ACCESS_KEY_ID:"env", AWS_SECRET_ACCESS_KEY:"dummy" };
            const received = [];
            const server = Bun.serve({port:0, hostname:"127.0.0.1", fetch(req) {
              received.push(req.headers.get("x-amz-security-token"));
              return new Response("");
            }});
            try {
              const pair = {accessKeyId:"explicit", secretAccessKey:"dummy"};
              for (const [options, token] of [[pair,null], [{...pair,sessionToken:"explicit-token"},"explicit-token"], [{}, "ambient"]]) {
                const client = new Bun.S3Client({bucket:"example", endpoint:server.url.href, ...options});
                const query = new URL(client.presign("test")).searchParams;
                if (query.get("X-Amz-Security-Token") !== token) throw Error("wrong presign token");
                await client.write("test","data");
                if (received.pop() !== token) throw Error("wrong upload token");
              }
            } finally { server.stop(true); }
            "#,
            "s3_token_source.mjs",
        )
        .unwrap();
}
