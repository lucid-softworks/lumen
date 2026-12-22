use lumen_runtime::{Runtime, Value};

#[test]
fn node_stream_state_helpers_read_web_streams() {
    let mut runtime = Runtime::new();
    let mut module = runtime
        .eval_module(
            r#"
import { Readable, isDisturbed, isErrored, isReadable } from "node:stream";

// Every expected row is what Node prints for the same stream.
const wrong = [];
const check = (label, stream, disturbed, errored, readable) => {
    const actual = [isDisturbed(stream), isErrored(stream), isReadable(stream)].join();
    if (actual !== [disturbed, errored, readable].join()) wrong.push(`${label}: ${actual}`);
};
const two = () => new ReadableStream({ start(c) { c.enqueue("a"); c.enqueue("b"); c.close(); } });

const read = two();
check("fresh", read, false, false, true);
const reader = read.getReader();
await reader.read();
check("one chunk left", read, true, false, true);
await reader.read();
check("consumed", read, true, false, false);

check("closed and empty", new ReadableStream({ start(c) { c.close(); } }), false, false, false);

const failed = new ReadableStream({ start(c) { c.error(Error("boom")); } });
check("errored", failed, false, true, false);
await failed.getReader().read().catch(() => {});
check("errored and read", failed, true, true, false);

const canceled = new ReadableStream();
check("open", canceled, false, false, true);
await canceled.cancel();
check("canceled", canceled, true, false, false);

const bytes = new ReadableStream({ type: "bytes", start(c) { c.enqueue(new Uint8Array(2)); } });
await bytes.getReader({ mode: "byob" }).read(new Uint8Array(1));
check("BYOB read", bytes, true, false, true);

// An empty view is refused before anything is read.
const detached = new Uint8Array(2);
detached.buffer.transfer();
for (const [name, view] of Object.entries({
    "empty view": new Uint8Array(0),
    "empty view at the end": new Uint8Array(new ArrayBuffer(4), 4),
    "empty DataView": new DataView(new ArrayBuffer(4), 0, 0),
    "detached view": detached,
})) {
    const stream = new ReadableStream({
        type: "bytes",
        start(c) { c.enqueue(new Uint8Array([7])); c.close(); },
    });
    const byob = stream.getReader({ mode: "byob" });
    let error;
    try { await byob.read(view); } catch (e) { error = e; }
    if (!(error instanceof TypeError)) wrong.push(`${name}: ${error}`);
    check(name, stream, false, false, true);
    const { value, done } = await byob.read(new Uint8Array(1));
    if (value[0] !== 7 || done) wrong.push(`${name}: the queued byte is lost`);
    check(`read after ${name}`, stream, true, false, false);
}

// Piping uses the stream even when it stops before the first read.
const closed = new WritableStream();
await closed.close();
const piped = two();
await piped.pipeTo(closed, { preventCancel: true }).catch(() => {});
check("piped to a closed stream", piped, true, false, true);
const taken = new WritableStream();
taken.getWriter();
const refusedPipe = two();
await refusedPipe.pipeTo(taken).catch(() => {});
check("pipe refused by a locked destination", refusedPipe, false, false, true);

const iterated = two();
for await (const _ of iterated) break;
check("left an iteration", iterated, true, false, false);

const response = new Response("hi");
const body = response.body;
check("response body", body, false, false, true);
await response.text();
check("used response body", body, true, false, false);
const late = new Response("hi");
await late.text();
check("response body first looked at after use", late.body, true, false, false);
for (const used of [body, late.body]) {
    try { used.getReader(); wrong.push("a used body can be read again"); } catch (error) {
        if (!(error instanceof TypeError)) throw error;
    }
}

// A body with a reader attached cannot be used, and the failed attempt leaves the reader its data.
const locked = new Response("hi");
const held = locked.body.getReader();
let refused;
try { await locked.text(); } catch (error) { refused = error; }
if (!(refused instanceof TypeError)) wrong.push(`locked body: ${refused}`);
if (locked.bodyUsed) wrong.push("a refused body counts as used");
check("locked response body", locked.body, false, false, true);
const text = new TextDecoder().decode((await held.read()).value);
if (text !== "hi") wrong.push(`the reader got ${text}`);

// The helpers do not depend on the current value of the global.
const streams = { "Web stream": new ReadableStream(), "Node stream": new Readable({ read() {} }) };
const original = globalThis.ReadableStream;
try {
    for (const change of ["deleted", "replaced"]) {
        if (change === "deleted") delete globalThis.ReadableStream;
        else globalThis.ReadableStream = class {};
        for (const [name, stream] of Object.entries(streams)) {
            try { check(`${name}, global ${change}`, stream, false, false, true); } catch (error) {
                wrong.push(`${name}, global ${change}: ${error}`);
            }
        }
    }
} finally {
    globalThis.ReadableStream = original;
}

export default wrong.join("; ");
"#,
            "web-stream-state-helpers.mjs",
        )
        .unwrap();
    let Value::Str(wrong) = module.get("default").unwrap() else {
        panic!("the module exports a string");
    };
    assert_eq!(&*wrong, "");
}
