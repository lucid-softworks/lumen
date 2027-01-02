use std::process::Command;

// Expected output is that of Node.js 26.15.1.
#[test]
fn a_worker_message_keeps_repeated_references() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            const { Worker } = require("node:worker_threads");
            const worker = new Worker(`
                const { parentPort } = require("node:worker_threads");
                const tag = (value) => Object.prototype.toString.call(value).slice(8, -1);
                parentPort.once("message", (message) => parentPort.postMessage(
                    Object.entries(message).map(([name, [a, b]]) =>
                        [name, tag(a), tag(b), a === b, (a.buffer ?? a) === (b.buffer ?? b)].join(" ")),
                ));
            `, { eval: true });
            const array = new Uint8Array([1, 2, 3, 4]).subarray(1, 3);
            const view = new DataView(array.buffer, 1, 2);
            const date = new Date(5), regexp = /a/g, object = {};
            const messages = {
                array: [array, array],
                arrayThenBuffer: [array, array.buffer],
                view: [view, view],
                bufferThenView: [array.buffer, view],
                oneBuffer: [new Uint8Array(array.buffer), new Uint16Array(array.buffer)],
                date: [date, date],
                regexp: [regexp, regexp],
                objectAfterAll: [object, object],
            };
            worker.once("message", (lines) => { console.log(lines.join("\n")); worker.terminate(); });
            worker.once("error", (error) => { console.log(String(error)); process.exit(1); });
            setTimeout(() => { console.log("no reply"); process.exit(1); }, 20_000).unref();
            worker.postMessage(messages);
        "#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "array Uint8Array Uint8Array true true",
            "arrayThenBuffer Uint8Array ArrayBuffer false true",
            "view DataView DataView true true",
            "bufferThenView ArrayBuffer DataView false true",
            "oneBuffer Uint8Array Uint16Array false true",
            "date Date Date true true",
            "regexp RegExp RegExp true true",
            "objectAfterAll Object Object true true",
        ]
    );
}
