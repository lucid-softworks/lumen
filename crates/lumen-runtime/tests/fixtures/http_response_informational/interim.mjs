for (const name of ["writeContinue", "writeProcessing", "writeEarlyHints"]) {
    assert.strictEqual(typeof response()[name], "function", name);
}

// writeContinue() and writeProcessing() write their head each time and call back later.
for (const [name, head] of [["writeContinue", CONTINUE], ["writeProcessing", PROCESSING]]) {
    const { res, socket } = assigned();
    let called = 0;
    assert.strictEqual(res[name](() => called++), undefined);
    assert.strictEqual(called, 0);
    res[name]();
    await tick();
    assert.deepStrictEqual(socket.writes, [head, head], name);
    assert.strictEqual(called, 1);
    assert.strictEqual(res.headersSent, false);
}

for (const [hints, fields] of [
    [{ link: "</a.css>; rel=preload; as=style" }, "Link: </a.css>; rel=preload; as=style\r\n"],
    [{ "x-id": "7", link: ["</a>; rel=preload", "</b>"] }, "Link: </a>; rel=preload, </b>\r\nx-id: 7\r\n"],
    [{ link: "</a>", "x-many": ["1", "2"] }, "Link: </a>\r\nx-many: 1,2\r\n"],
    [{ link: '</a>; rel="preload"' }, 'Link: </a>; rel="preload"\r\n'],
]) {
    const { res, socket } = assigned();
    let called = false;
    res.writeEarlyHints(hints, () => { called = true; });
    await tick();
    assert.deepStrictEqual(socket.writes, ["HTTP/1.1 103 Early Hints\r\n" + fields + "\r\n"]);
    assert.ok(called);
}

// Each value is converted once, so the text written is the text that was checked.
{
    const link = stateful("</first>", "</second>");
    const plain = stateful();
    const item = stateful();
    const { res, socket } = assigned();
    res.writeEarlyHints({ link: [link], "x-one": plain, "x-many": [item] });
    await tick();
    assert.deepStrictEqual(socket.writes,
        ["HTTP/1.1 103 Early Hints\r\nLink: </first>\r\nx-one: first\r\nx-many: first\r\n\r\n"]);
    assert.deepStrictEqual([link, plain, item].map(value => value.conversions), [1, 1, 1]);
}

// Without a link there is nothing to send, and the callback is not called.
for (const hints of [{}, { link: null }, { link: [] }, { "x-id": "1" }]) {
    const { res, socket } = assigned();
    res.writeEarlyHints(hints, () => assert.fail("called without a link"));
    await tick();
    assert.deepStrictEqual(socket.writes, []);
}

for (const [hints, code] of [
    [undefined, "ERR_INVALID_ARG_TYPE"],
    [null, "ERR_INVALID_ARG_TYPE"],
    [[], "ERR_INVALID_ARG_TYPE"],
    ["</a>", "ERR_INVALID_ARG_TYPE"],
    [{ link: 5 }, "ERR_INVALID_ARG_VALUE"],
    [{ link: "a.css" }, "ERR_INVALID_ARG_VALUE"],
    [{ link: ["</a>", "b"] }, "ERR_INVALID_ARG_VALUE"],
    [{ link: [, "</a>"] }, "ERR_INVALID_ARG_VALUE"],
    [{ link: '</a>; rel="preload' }, "ERR_INVALID_ARG_VALUE"],
    [{ link: "</a>\r\nx: y" }, "ERR_INVALID_ARG_VALUE"],
    [{ link: "</\u0100>" }, "ERR_INVALID_CHAR"],
    [{ link: "</a>", "bad name": "1" }, "ERR_INVALID_HTTP_TOKEN"],
    [{ link: "</a>", "x-a": undefined }, "ERR_HTTP_INVALID_HEADER_VALUE"],
    [{ link: "</a>", "x-a": "1\r\nx: y" }, "ERR_INVALID_CHAR"],
]) {
    const { res, socket } = assigned();
    assert.throws(() => res.writeEarlyHints(hints), { code });
    await tick();
    assert.deepStrictEqual(socket.writes, []);
}

// No informational response may follow the final headers.
{
    const { res, socket } = assigned();
    res.writeHead(200);
    for (const call of [
        () => res.writeContinue(),
        () => res.writeProcessing(),
        () => res.writeEarlyHints({ link: "</a>" }),
        () => res.writeEarlyHints({ link: "</a>", "bad name": "1" }),
    ]) assert.throws(call, { code: "ERR_HTTP_HEADERS_SENT" });
    res.writeEarlyHints({});
    await tick();
    assert.deepStrictEqual(socket.writes, []);
}

// Nothing is written to a socket the response does not own, or one that cannot be written.
for (const prepare of [
    (res, socket) => { res.socket = socket; },
    (res, socket) => { assign(res, socket); socket.destroy(); },
    (res, socket) => { assign(res, socket); socket.end(); },
]) {
    const res = response(), socket = fakeSocket();
    prepare(res, socket);
    res.writeContinue();
    await tick();
    assert.deepStrictEqual(socket.writes, []);
}

// Calls made before there is a socket are written, in order, once one is assigned.
{
    const res = response(), socket = fakeSocket();
    const called = [];
    res.writeContinue(() => called.push("continue"));
    res.writeProcessing(() => called.push("processing"));
    assign(res, socket);
    await tick();
    assert.deepStrictEqual(socket.writes, [CONTINUE, PROCESSING]);
    assert.deepStrictEqual(called, ["continue", "processing"]);
}

// The bytes reach a real connection, with header values as latin1.
{
    const server = net.createServer(socket => {
        const res = response();
        assign(res, socket);
        res.writeContinue();
        res.writeEarlyHints({ link: "</a>", "x-n": "caf\u00e9" }, () => socket.end());
    });
    await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
    const chunks = [];
    const client = net.connect(server.address().port, "127.0.0.1");
    client.on("data", chunk => chunks.push(chunk));
    await new Promise((resolve, reject) => client.on("end", resolve).on("error", reject));
    client.end();
    server.close();
    assert.strictEqual(Buffer.concat(chunks).toString("latin1"),
        CONTINUE + "HTTP/1.1 103 Early Hints\r\nLink: </a>\r\nx-n: caf\u00e9\r\n\r\n");
}
