use std::process::Command;

#[test]
fn node_listener_lifetime_and_queue() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", r#"
            const {MessageChannel, MessagePort, receiveMessageOnPort} = require("node:worker_threads");
            const {port1: a, port2: b} = new MessageChannel();
            if (!(b instanceof MessagePort) || b.hasRef()) throw Error("initial");
            function listener(data) { console.log(data, this === b); }
            b.on("message", listener).on("message", listener).off("message", listener);
            if (b.hasRef()) throw Error("duplicate listener retained");
            function other() { throw Error("removed listener"); }
            b.on("message", listener).on("message", other).off("message", other);
            if (!b.hasRef()) throw Error("listener ref");
            a.postMessage("first");
            setTimeout(() => {
                b.off("message", listener);
                if (b.hasRef()) throw Error("listener unref");
                b.onmessage = () => console.log("unexpected");
                b.onmessage = null;
                a.postMessage("held");
                b.ref(); b.ref();
                if (!b.hasRef()) throw Error("ref");
                setTimeout(() => {
                    console.log(receiveMessageOnPort(b)?.message);
                    b.unref(); b.unref();
                    console.log(b.hasRef());
                    a.close();
                    b.close();
                }, 30).unref();
            }, 30);
        "#])
        .output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"first true\nheld\nfalse\n");
}
