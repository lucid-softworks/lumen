use std::process::Command;

#[test]
fn parent_port_is_a_message_port_only_in_the_worker() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", r#"
            const {Worker, MessageChannel, MessagePort, parentPort} = require("node:worker_threads");
            const {port1, port2} = new MessageChannel();
            console.log(parentPort instanceof MessagePort, port1 instanceof MessagePort);
            port1.close();
            port2.close();
            const worker = new Worker(`
                const wt = require("node:worker_threads");
                const {parentPort, MessagePort} = wt;
                class SubPort extends MessagePort {}
                wt.parentPort = {};
                parentPort.postMessage([parentPort instanceof MessagePort, parentPort instanceof SubPort,
                    wt.parentPort instanceof MessagePort, typeof parentPort.start, typeof parentPort.close]);
                parentPort.close();
            `, {eval:true});
            worker.on("message", value => console.log(value.join(",")));
        "#])
        .output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        b"false true\ntrue,false,false,function,function\n"
    );
}
