// With a socket, the timeout is applied to it.
{
    const { res, socket } = assigned();
    let fired = 0;
    assert.strictEqual(res.setTimeout(50, () => fired++), res);
    res.setTimeout(0);
    assert.deepStrictEqual(socket.timeouts, [50, 0]);
    res.emit("timeout");
    res.emit("timeout");
    assert.strictEqual(fired, 2);
}

// Without one, it is applied when the socket arrives. OutgoingMessage behaves the same.
for (const res of [response(), new http.OutgoingMessage()]) {
    const socket = fakeSocket();
    assert.strictEqual(res.setTimeout(70), res);
    assert.deepStrictEqual(socket.timeouts, []);
    res.emit("socket", socket);
    res.emit("socket", socket);
    assert.deepStrictEqual(socket.timeouts, [70]);
}

// A real socket starts its inactivity timer.
{
    let accepted;
    const server = net.createServer(socket => { accepted = socket; });
    await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
    const client = net.connect(server.address().port, "127.0.0.1");
    while (!accepted) await new Promise(resolve => setTimeout(resolve, 5));
    const { res } = assigned(accepted);
    res.setTimeout(20);
    await new Promise((resolve, reject) => {
        const guard = setTimeout(() => reject(new Error("socket did not time out")), 2000);
        accepted.once("timeout", () => { clearTimeout(guard); resolve(); });
    });
    accepted.destroy();
    client.destroy();
    server.close();
}
