use std::process::Command;

fn assert_script_passes(script: &str) {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", script])
        .output()
        .expect("run Lumen");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "pass");
}

#[test]
fn ordinary_errors_use_the_prepare_stack_trace_hook_on_first_read() {
    assert_script_passes(
        r#"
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
    "#,
    );
}

#[test]
fn ordinary_errors_capture_the_limit_before_the_formatter_is_read() {
    assert_script_passes(
        r#"
        function capture() { return new Error("probe"); }
        function outer() { return capture(); }
        function expect(actual, expected) {
            if (actual !== expected) throw new Error(actual + " !== " + expected);
        }

        Error.stackTraceLimit = 1;
        const one = outer();
        Error.stackTraceLimit = 0;
        const zero = outer();
        Error.prepareStackTrace = (_, frames) => frames.map(f => f.getFunctionName()).join(",");
        expect(one.stack, "capture");
        Error.stackTraceLimit = 5;
        expect(zero.stack, "");

        Error.stackTraceLimit = 1;
        const plain = outer();
        delete Error.prepareStackTrace;
        Error.stackTraceLimit = 0;
        expect(plain.stack.split("\n").length, 2);

        let reads = 0;
        Object.defineProperty(Error, "stackTraceLimit", {
            configurable: true,
            get() { reads++; return 2; },
        });
        const disabled = outer();
        Object.defineProperty(Error, "stackTraceLimit", {value: 2});
        Error.prepareStackTrace = () => "should not run";
        expect(disabled.stack, undefined);
        expect(reads, 0);
        console.log("pass");
    "#,
    );
}

#[test]
fn frame_delimiters_in_names_do_not_create_extra_callsites() {
    assert_script_passes(
        r#"
        function capture() { return new Error(); }
        const name = "first\n    at second";
        Object.defineProperty(capture, "name", {value: name});
        Error.stackTraceLimit = 1;
        Error.prepareStackTrace = (_, frames) => frames;
        const frames = capture().stack;
        if (frames.length !== 1 || frames[0].getFunctionName() !== name) throw Error("split name");
        console.log("pass");
    "#,
    );
}

#[test]
fn class_method_frames_include_the_declaring_class() {
    assert_script_passes(
        r#"
        class Example {
            run() { return new Error("test").stack; }
            static run() { return new Error("test").stack; }
            nested() { function inner() { return new Error().stack; } return inner(); }
        }
        class Child extends Example {}
        if (!new Child().run().includes("at Example.run")
            || !Example.run().includes("at Example.run")
            || !new Example().nested().includes("at inner")
            || Example.prototype.run.name !== "run") throw Error("method frame");
        console.log("pass");
        "#,
    );
}
