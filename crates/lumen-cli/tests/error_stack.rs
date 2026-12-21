use std::process::Command;

#[test]
fn ordinary_errors_use_the_prepare_stack_trace_hook_on_first_read() {
    let script = r#"
        function origin() { return new TypeError("sample"); }
        const err = origin();
        let calls = 0;
        const marker = {};
        Error.prepareStackTrace = function (target, frames) {
            if (this !== Error || target !== err || !Array.isArray(frames))
                throw new Error("formatter arguments");
            if (!frames.some(frame => frame.getFunctionName() === "origin"))
                throw new Error("missing construction frame");
            calls++;
            return marker;
        };
        Error.prepareStackTrace.call = undefined;
        Object.defineProperty(err, "message", {get() {throw new Error("must not stringify")}});
        if (err.stack !== marker || err.stack !== marker || calls !== 1)
            throw new Error("custom value was not cached");
        const plain = new Error("plain");
        delete Error.prepareStackTrace;
        if (!plain.stack.startsWith("Error: plain")) throw new Error("default stack");
        Error.prepareStackTrace = () => "custom";
        if (!plain.stack.startsWith("Error: plain")) throw new Error("default stack changed");
        const target = {};
        Error.captureStackTrace(target);
        if (target.stack !== "custom" || new Error().stack !== "custom")
            throw new Error("ordinary/capture mismatch");
        const retry = new Error("retry");
        const failure = {};
        Error.prepareStackTrace = () => { throw failure; };
        try { void retry.stack; throw new Error("missing exception"); }
        catch (e) { if (e !== failure) throw e; }
        let retries = 0;
        Error.prepareStackTrace = function (e) {
            retries++;
            if (!e.stack.startsWith("Error: retry")) throw new Error("recursive formatter");
            return undefined;
        };
        if (retry.stack !== undefined || retry.stack !== undefined || retries !== 1)
            throw new Error("formatting must recover after throwing and cache undefined");
        console.log("pass");
    "#;
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", script])
        .output()
        .expect("run Lumen");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "pass");
}
