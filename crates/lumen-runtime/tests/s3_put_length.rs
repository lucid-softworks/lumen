use lumen_runtime::Runtime;

#[test]
fn s3_put_length() {
    Runtime::new()
        .eval_module(
            r#"
            const client = new Bun.S3Client({bucket:"example", accessKeyId:"dummy", secretAccessKey:"dummy"});
            const put = options => new URL(client.presign("test.txt", {
              method:"PUT", date:new Date("2025-01-01T00:00:00Z"), ...options
            })).searchParams;
            const signed = put({contentLength:200});
            if (signed.get("X-Amz-SignedHeaders") !== "content-length;host") throw Error("headers");
            if (signed.toString() !== put({ContentLength:200}).toString()) throw Error("alias");
            if (signed.get("X-Amz-Signature") === put({contentLength:201}).get("X-Amz-Signature")) throw Error("length");
            if (put({contentLength:0}).toString() === put({}).toString()) throw Error("zero");
            for (const length of [-1, 0.5, null, "200", 2 ** 53]) {
              try { put({contentLength:length}); throw Error("accepted invalid length"); }
              catch (e) { if (e.code !== "ERR_S3_INVALID_SIGNATURE") throw e; }
            }
            "#,
            "s3_put_length.mjs",
        )
        .unwrap();
}
