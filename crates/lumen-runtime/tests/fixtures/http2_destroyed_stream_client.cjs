const assert = require("node:assert/strict");
const http2 = require("node:http2");
const port = Number(process.argv.at(-1));
const client = http2.connect("http://127.0.0.1:" + port);
const timeout = setTimeout(() => { client.destroy(); throw Error("HTTP/2 destroy client timed out"); }, 5000);
client.on("error", error => { throw error; });

function request(path) {
  return new Promise(resolve => {
    const fields = {":path": path};
    if (path === "/trailer") fields[":method"] = "POST";
    if (path === "/after-trailer") fields["x-hpack-trailer"] = "repeatable-value-for-dynamic-table";
    const stream = client.request(fields, path === "/trailer" ? {waitForTrailers: true} : {});
    if (path === "/trailer") stream.on("wantTrailers", () => {
      stream.sendTrailers({"x-hpack-trailer": "repeatable-value-for-dynamic-table"});
      trailerSent = true;
    });
    let headers, data = "", error;
    stream.setEncoding("utf8");
    stream.on("response", h => { headers = h; });
    stream.on("data", chunk => { data += chunk; });
    stream.on("error", err => { error = err; });
    stream.on("close", () => {
      if (path === "/live") {
        assert.strictEqual(error, undefined);
        assert.strictEqual(headers[":status"], 201);
        assert.strictEqual(headers["x-live"], "yes");
        assert.strictEqual(data, "alive");
      } else if (path === "/after-trailer") {
        assert.strictEqual(headers[":status"], 200);
        assert.strictEqual(data, "hpack");
        assert.strictEqual(error, undefined);
      } else if (path === "/finished" || path === "/compat-finish") {
        assert.strictEqual(headers[":status"], 200);
        assert.strictEqual(data, "done");
        assert.strictEqual(stream.rstCode, 0);
        assert.strictEqual(error, undefined);
      } else if (path === "/compat-ending") {
        assert.strictEqual(headers[":status"], 200);
        assert.strictEqual(data, "done");
        assert.strictEqual(stream.rstCode, 0);
        assert.strictEqual(error, undefined);
      } else if (path === "/ending") {
        assert.strictEqual(data, "");
        assert.strictEqual(stream.rstCode, 0);
        assert.strictEqual(error, undefined);
      } else if (path === "/raw-callback" || path === "/compat-callback") {
        assert.strictEqual(headers[":status"], 200);
        assert.strictEqual(data, "before");
        assert.strictEqual(stream.rstCode, 0);
        assert.strictEqual(error, undefined);
      } else if (path === "/pending-end") {
        assert.strictEqual(headers[":status"], 200);
        assert.strictEqual(data, "pending");
        assert.strictEqual(stream.rstCode, 0);
        assert.strictEqual(error, undefined);
      } else if (["/active-end", "/active-write", "/active-raw-end", "/active-two", "/active-raw-two",
          "/wrapped-active"].includes(path)) {
        assert.strictEqual(headers[":status"], 200);
        assert.strictEqual(data, "a");
        assert.strictEqual(stream.rstCode, 0);
        assert.strictEqual(error, undefined);
      } else if (["/wrapped-destroy", "/wrapped-abort", "/wrapped-only"].includes(path)) {
        assert.strictEqual(headers[":status"], 200);
        assert.strictEqual(data, "");
        assert.strictEqual(stream.rstCode, 0);
        assert.strictEqual(error, undefined);
      } else {
        assert.strictEqual(headers, undefined);
        assert.strictEqual(data, "");
        const code = path === "/abort" || path === "/abort-custom" ? 8
          : ["/error", "/late-end-error", "/manual-abort", "/raw-ended-error", "/raw-not-ended-error"].includes(path) ? 2 : 0;
        assert.strictEqual(stream.rstCode, code);
        assert.strictEqual(error?.code, code === 2 ? "ERR_HTTP2_STREAM_ERROR" : undefined);
      }
      resolve();
    });
    if (path === "/trailer") stream.end("body");
    else stream.end();
  });
}
// Raw HTTP/2 control: HEADERS, trailer, then next stream are coalesced in one
// socket write. The trailer makes an incremental HPACK table entry, and the
// next request uses index 62 (first dynamic entry). This proves that skipping
// the late stream cannot skip HPACK decoding or poison the live connection.
function rawTrailerSequence() {
  const net = require("node:net");
  const text = value => {
    const bytes = Buffer.from(value);
    assert.ok(bytes.length < 127);
    return Buffer.concat([Buffer.from([bytes.length]), bytes]);
  };
  const frame = (type, flags, id, payload = Buffer.alloc(0)) => {
    const head = Buffer.alloc(9);
    head.writeUIntBE(payload.length, 0, 3);
    head[3] = type;
    head[4] = flags;
    head.writeUInt32BE(id, 5);
    return Buffer.concat([head, payload]);
  };
  const requestHeaders = (method, path) => Buffer.concat([
    Buffer.from([method, 0x86, 0x04]), text(path), Buffer.from([0x01]), text("127.0.0.1:" + port),
  ]);
  return new Promise((resolve, reject) => {
    const socket = net.connect(port, "127.0.0.1");
    let pending = Buffer.alloc(0), complete = false, receivedHead = false, receivedReset = false, body = "";
    const done = error => {
      if (complete) return;
      complete = true;
      socket.destroy();
      if (error) reject(error);
      else resolve();
    };
    socket.on("error", done);
    socket.on("close", () => {
      if (!complete) done(Error("raw HTTP/2 closed before response"));
    });
    socket.on("connect", () => {
      const initial = Buffer.concat([requestHeaders(0x83, "/trailer"),
        Buffer.from([0]), text("x-raw-wire"), text("yes")]);
      const trailer = Buffer.concat([Buffer.from([0x40]), text("x-hpack-trailer"), text("repeatable-value-for-dynamic-table")]);
      const next = Buffer.concat([requestHeaders(0x82, "/after-trailer"), Buffer.from([0xbe])]);
      socket.write(Buffer.concat([
        Buffer.from("PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"),
        frame(4, 0, 0),
        frame(1, 4, 1, initial),
        frame(0, 0, 1, Buffer.from("body")),
        frame(1, 1, 1, trailer.subarray(0, 8)),
        frame(9, 4, 1, trailer.subarray(8)),
        frame(1, 5, 3, next),
      ]));
    });
    socket.on("data", bytes => {
      pending = Buffer.concat([pending, bytes]);
      while (pending.length >= 9) {
        const len = pending.readUIntBE(0, 3);
        if (pending.length < 9 + len) return;
        const type = pending[3], flags = pending[4], id = pending.readUInt32BE(5);
        const payload = pending.subarray(9, 9 + len);
        pending = pending.subarray(9 + len);
        if (type === 4 && !(flags & 1)) socket.write(frame(4, 1, 0));
        if (id === 1) {
          assert.strictEqual(type, 3);
          assert.strictEqual(payload.readUInt32BE(0), 0);
          assert.strictEqual(receivedReset, false);
          receivedReset = true;
        }
        if (id === 3) {
          if (type === 1) receivedHead = true;
          if (type === 0) body += payload.toString();
          if ((type === 0 || type === 1) && (flags & 1)) {
            assert.strictEqual(receivedReset, true);
            assert.strictEqual(receivedHead, true);
            assert.strictEqual(body, "hpack");
            done();
          }
        }
      }
    });
  });
}
let trailerSent = false;
(async () => {
  for (const path of ["/plain", "/error", "/queued", "/raw-callback", "/compat-callback", "/pending-end",
    "/late-end", "/late-end-error", "/abort", "/abort-custom", "/manual-abort", "/closed-error", "/ending", "/finished",
    "/compat-finish", "/compat-ending", "/raw-ended-error", "/raw-not-ended-error",
    "/active-end", "/active-write", "/active-raw-end", "/active-two", "/active-raw-two",
    "/wrapped-destroy", "/wrapped-abort", "/wrapped-only", "/wrapped-active",
    "/trailer", "/after-trailer", "/live"]) await request(path);
  assert.strictEqual(trailerSent, true);
  await rawTrailerSequence();
  clearTimeout(timeout);
  console.log("http2 destroyed streams: 30 + raw trailer sequence");
  client.close();
})();
