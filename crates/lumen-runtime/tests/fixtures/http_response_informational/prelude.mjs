import http from "node:http";
import assert from "node:assert";
import net from "node:net";
import { Writable } from "node:stream";

const CONTINUE = "HTTP/1.1 100 Continue\r\n\r\n";
const PROCESSING = "HTTP/1.1 102 Processing\r\n\r\n";

function fakeSocket() {
    const socket = new Writable({
        write(chunk, encoding, cb) { this.writes.push(chunk.toString("latin1")); cb(); },
    });
    socket.writes = [];
    socket.timeouts = [];
    socket.setTimeout = ms => { socket.timeouts.push(ms); };
    return socket;
}

function response() {
    return new http.ServerResponse({ method: "GET", httpVersionMajor: 1, httpVersionMinor: 1 });
}

// assignSocket() where it exists; otherwise the same steps by hand.
function assign(res, socket) {
    if (res.assignSocket) return res.assignSocket(socket);
    socket._httpMessage = res;
    res.socket = socket;
    res.emit("socket", socket);
}

function assigned(socket = fakeSocket()) {
    const res = response();
    assign(res, socket);
    return { res, socket };
}

// A value whose text changes after its first conversion, and which counts them.
function stateful(first = "first", second = "second") {
    const value = { conversions: 0, toString() { return ++value.conversions === 1 ? first : second; } };
    return value;
}

const tick = () => new Promise(resolve => setImmediate(resolve));
