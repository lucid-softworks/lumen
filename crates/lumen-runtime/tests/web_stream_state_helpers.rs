use lumen_runtime::{Runtime, Value};

#[test]
fn node_stream_state_helpers_read_web_streams() {
    let mut runtime = Runtime::new();
    let mut module = runtime
        .eval_module(
            r#"
import { isDisturbed, isErrored, isReadable } from "node:stream";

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

const iterated = two();
for await (const _ of iterated) break;
check("left an iteration", iterated, true, false, false);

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
