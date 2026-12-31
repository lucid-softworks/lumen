use std::process::Command;

#[test]
fn profiles_sample_live_worker_and_stop_independently() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli")).args(["-e", r#"
        const {Worker} = require("node:worker_threads");
        const worker = new Worker(`
            const {parentPort} = require("node:worker_threads");
            parentPort.on("message", function workload() {
                const items = [];
                for (let i=0;i<10000;i++) items.push({i});
                parentPort.postMessage(items.length);
            });
        `, {eval:true});
        worker.on("online", async () => {
            try {
                const cpu = await worker.startCpuProfile({sampleInterval:1});
                const heap = await worker.startHeapProfile({sampleInterval:1024, stackDepth:8});
                try { await worker.startHeapProfile(); throw Error("duplicate heap"); }
                catch (e) { if (e.code !== "ERR_HEAP_PROFILE_HAVE_BEEN_STARTED") throw e; }
                const done = new Promise(resolve => worker.once("message", resolve));
                worker.postMessage(1);
                if (await done !== 10000) throw Error("workload");
                const text = await cpu.stop();
                if (await cpu.stop() !== text) throw Error("repeat stop");
                const c = JSON.parse(text), h = JSON.parse(await heap.stop());
                if (!c.samples.length || c.samples.length !== c.timeDeltas.length ||
                    !c.nodes.some(n => n.callFrame.functionName === "workload")) throw Error("cpu");
                if (!h.samples.some(s => s.size > 0) || !JSON.stringify(h.head).includes("workload")) throw Error("heap");
                const next = await worker.startHeapProfile();
                await next[Symbol.asyncDispose]();
            } finally { await worker.terminate(); }
            try { await worker.startCpuProfile(); throw Error("exited"); }
            catch (e) { if (e.code !== "ERR_WORKER_NOT_RUNNING") throw e; }
            console.log("ok");
        });
    "#]).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "ok",
        "{output:?}"
    );
}
