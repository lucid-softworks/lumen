import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import tls from "node:tls";
import { inherits } from "node:util";

function LegacyServer(options, listener) {
  tls.Server.call(this, options, listener);
  this.ready = true;
}
inherits(LegacyServer, tls.Server);

// A shallow copy of a server carries no ticket key buffer.
const keyed = new LegacyServer({});
keyed.setTicketKeys(Buffer.alloc(48, 1));
const copy = Object.assign({}, keyed);
for (const key of Reflect.ownKeys(copy)) {
  assert.ok(!Buffer.isBuffer(copy[key]), `the copy exposes ${String(key)}`);
}

// The certificate comes from the openssl command. Skip the check without it.
function certificate() {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "legacy-tls-"));
  const key = path.join(directory, "key.pem");
  const cert = path.join(directory, "cert.pem");
  try {
    execFileSync("openssl", [
      "req", "-x509", "-newkey", "rsa:2048", "-sha256", "-days", "1", "-nodes",
      "-keyout", key, "-out", cert, "-subj", "/CN=localhost",
    ], { stdio: "pipe" });
    return { key: fs.readFileSync(key), cert: fs.readFileSync(cert) };
  } catch (error) {
    if (error.code === "ENOENT") return null;
    throw error;
  } finally {
    fs.rmSync(directory, { recursive: true });
  }
}

const options = certificate();
if (options) {
  const server = new LegacyServer(options, (socket) => {
    socket.on("data", (data) => socket.end(`echo ${data}`));
  });
  assert.ok(server.ready && server instanceof tls.Server);
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const socket = tls.connect({
    port: server.address().port, host: "127.0.0.1",
    servername: "localhost", rejectUnauthorized: false,
  });
  let reply = "";
  socket.on("data", (data) => { reply += data; });
  socket.write("hello");
  await once(socket, "close");
  assert.equal(reply, "echo hello");
  server.close();
  await once(server, "close");
}
