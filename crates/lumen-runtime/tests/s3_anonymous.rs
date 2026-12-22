use lumen_runtime::Runtime;

#[test]
fn s3_anonymous() {
    Runtime::new()
        .eval_module(
            r#"
            const requests = [];
            const server = Bun.serve({ hostname:"127.0.0.1", port:0, fetch(request) {
              const url = new URL(request.url);
              requests.push(request.method);
              for (const name of ["authorization", "x-amz-security-token", "x-amz-date", "x-amz-content-sha256"]) {
                if (request.headers.has(name)) return new Response(null, { status:403 });
              }
              if (url.searchParams.get("list-type") === "2" && url.searchParams.get("prefix") === "a b")
                return new Response("<ListBucketResult><Name>public</Name></ListBucketResult>");
              return new Response(request.method === "HEAD" ? null : "data");
            }});
            try {
              const client = new Bun.S3Client({anonymous:true, bucket:"public", endpoint:server.url.href,
                accessKeyId:"ignored", secretAccessKey:"ignored", sessionToken:"ignored"});
              if ((await client.list({prefix:"a b"})).name !== "public") throw Error("list");
              if (!await client.exists("key")) throw Error("head");
              if (await client.file("key").text() !== "data") throw Error("get");
              for (const op of [() => client.write("key","value"), () => client.delete("key"), () => client.presign("key")]) {
                try { await op(); throw Error("accepted operation"); }
                catch (err) { if (err.code !== "ERR_S3_MISSING_CREDENTIALS") throw err; }
              }
              if (requests.join() !== "GET,HEAD,GET") throw Error("unexpected requests");
            } finally { server.stop(); }
            "#,
            "s3_anonymous.mjs",
        )
        .unwrap();
}
