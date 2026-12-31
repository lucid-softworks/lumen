// A server's own response accepts every method and completes. Callbacks must still run.
const server = http.createServer(async (req, res) => {
    res.setTimeout(1000);
    for (let i = 0; i < 12; i++) res.setTimeout(1000);
    assert.strictEqual(res.listenerCount("socket"), 0);
    await new Promise(resolve => res.writeContinue(resolve));
    await new Promise(resolve => res.writeProcessing(resolve));
    await new Promise(resolve => res.writeEarlyHints({ link: "</a>" }, resolve));
    res.addTrailers({ "X-Sum": "abc" });
    res.end("ok");
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
try {
    const [res, body] = await new Promise((resolve, reject) => {
        http.get({ host: "127.0.0.1", port: server.address().port, headers: { Connection: "close" } }, res => {
            let body = "";
            res.setEncoding("utf8");
            res.on("data", chunk => { body += chunk; });
            res.on("end", () => resolve([res, body]));
        }).on("error", reject);
    });
    assert.strictEqual(res.statusCode, 200);
    assert.strictEqual(res.headers.link, undefined);
    assert.strictEqual(body, "ok");
    assert.strictEqual(server.listening, true);
} finally { server.close(); }
