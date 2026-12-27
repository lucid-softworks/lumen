import assert from "node:assert/strict";
import http from "node:http";
import { Writable } from "node:stream";

const response = (request = {}) =>
  new http.ServerResponse({ method: "GET", httpVersionMajor: 1, httpVersionMinor: 1, headers: {}, ...request });
function sink() {
  const socket = new Writable({
    write(chunk, encoding, callback) { socket.text += chunk; callback(); },
  });
  socket.text = "";
  return socket;
}
function assigned(request) {
  const res = response(request), socket = sink(), events = [];
  res.on("finish", () => events.push("finish"));
  res.on("close", () => events.push("close"));
  res.assignSocket(socket);
  return { res, socket, events };
}
const settle = () => new Promise((resolve) => setTimeout(resolve, 20));
// The bytes on the socket with the clock removed.
const wire = (socket) => socket.text.replace(/Date: [^\r]*\r\n/, "Date: *\r\n");
const head = (status, ...fields) => `HTTP/1.1 ${status}\r\n${fields.map((f) => f + "\r\n").join("")}\r\n`;
const DATE = "Date: *", KEEP = "Connection: keep-alive", CHUNKED = "Transfer-Encoding: chunked";
