// Node exposes the rendered block only as _trailer.
for (const make of [response, () => new http.OutgoingMessage()]) {
    for (const [trailers, block] of [
        [{ "X-Sum": "abc", "X-N": 5 }, "X-Sum: abc\r\nX-N: 5\r\n"],
        [[["X-A", "1"], ["X-A", "2"]], "X-A: 1\r\nX-A: 2\r\n"],
        [{ "X-Many": ["1", "2"] }, "X-Many: 1\r\nX-Many: 2\r\n"],
        [{ "X-One": ["1"], "X-None": [] }, "X-One: 1\r\nX-None: \r\n"],
        [{}, ""],
    ]) {
        const message = make();
        assert.strictEqual(message.addTrailers(trailers), undefined);
        assert.strictEqual(message._trailer, block);
    }

    const message = make();
    message.addTrailers({ "X-A": "1" });
    message.addTrailers({ "X-B": "2" });
    assert.strictEqual(message._trailer, "X-B: 2\r\n");

    // Each line is converted once, so the text stored is the text that was checked.
    const values = [stateful(), stateful(), stateful(), stateful()];
    const [plain, single, repeated, paired] = values;
    message.addTrailers({ "X-Plain": plain, "X-One": [single], "X-Many": [repeated, "2"] });
    assert.strictEqual(message._trailer, "X-Plain: first\r\nX-One: first\r\nX-Many: first\r\nX-Many: 2\r\n");
    message.addTrailers([["X-Pair", paired]]);
    assert.strictEqual(message._trailer, "X-Pair: first\r\n");
    assert.deepStrictEqual(values.map(value => value.conversions), [1, 1, 1, 1]);

    for (const [trailers, code] of [
        [{ "bad name": "1" }, "ERR_INVALID_HTTP_TOKEN"],
        [{ "": "1" }, "ERR_INVALID_HTTP_TOKEN"],
        [[[5, "1"]], "ERR_INVALID_HTTP_TOKEN"],
        [{ "X-A": "1\r\nx: y" }, "ERR_INVALID_CHAR"],
        [{ "X-A": ["1", "\n"] }, "ERR_INVALID_CHAR"],
        [{ "X-A": ["\n"] }, "ERR_INVALID_CHAR"],
    ]) assert.throws(() => make().addTrailers(trailers), { code });

    for (const trailers of [undefined, null]) {
        assert.throws(() => make().addTrailers(trailers), TypeError);
    }
}
