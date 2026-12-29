import assert from "node:assert/strict";
import http from "node:http";
import { Writable } from "node:stream";
const response = (req = {}) => new http.ServerResponse({ method: "GET", httpVersionMajor: 1, httpVersionMinor: 1, headers: {}, ...req });
const sink = (delay = 0) => {
  const s = new Writable({ write(c, _, cb) { const d = () => { s.text += c; cb(); }; delay ? setTimeout(d, delay) : d(); } });
  return Object.assign(s, { text: "" });
};
const assigned = (req, delay = 0) => {
  const res = response(req), socket = sink(delay), events = [];
  for (const ev of ["finish", "close"]) res.on(ev, () => events.push(ev));
  res.assignSocket(socket); return { res, socket, events };
};
const settle = (ms = 20) => new Promise((r) => setTimeout(r, ms)), wire = (s) => s.text.replace(/Date: [^\r]*\r\n/, "Date: *\r\n");
const head = (st, ...f) => `HTTP/1.1 ${st}\r\n${f.map((x) => x + "\r\n").join("")}\r\n`, chunks = (...p) => p.map((x) => `${x.length.toString(16)}\r\n${x}\r\n`).join("") + "0\r\n\r\n";
const DATE = "Date: *", KEEP = "Connection: keep-alive", CHUNKED = "Transfer-Encoding: chunked";
const STREAMED = head("200 OK", DATE, KEEP, CHUNKED), lenHead = (n) => head("200 OK", DATE, KEEP, `Content-Length: ${n}`);
