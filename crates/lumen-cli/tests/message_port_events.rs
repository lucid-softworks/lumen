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

#[test]
fn node_listener_objects_receive_raw_messages_and_remove_by_identity() {
    let script = r#"
        const { MessageChannel } = require("node:worker_threads");
        const { port1: a, port2: b } = new MessageChannel();
        const observed = [];
        const watchdog = setTimeout(() => {
            console.log("timed out");
            a.close();
            b.close();
        }, 2000);
        const listener = { handleEvent() { observed.push("stale"); } };
        const removed = { handleEvent() { observed.push("removed"); } };
        const once = { handleEvent(data) { observed.push([this === once, data, "once"]); } };
        let getterReads = 0;
        const getter = { get handleEvent() {
            const access = ++getterReads;
            return function(data) {
                observed.push([this === getter, data, access]);
            };
        } };
        const close = { handleEvent(event) {
            console.log(this === close, event.type);
            clearTimeout(watchdog);
        } };
        if (b.on("message", listener) !== b) throw Error("on returns port");
        b.addListener("message", listener).on("message", removed).once("message", once);
        b.once("message", getter);
        if (b.off("message", removed) !== b) throw Error("off returns port");
        if (!b.hasRef()) throw Error("registered object ref");
        listener.handleEvent = function(data) {
            observed.push([this === listener, data]);
            if (data === "again") {
                setImmediate(() => {
                    console.log(JSON.stringify(observed), b.hasRef(), getterReads);
                    b.off("message", listener);
                    console.log(b.hasRef());
                    b.once("close", close);
                    b.on("close", function(...args) {
                        console.log(this === b, args.length, args[0]?.type);
                    });
                    a.close();
                    b.close();
                });
            }
        };
        a.postMessage("hi");
        a.postMessage("again");
    "#;
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", script])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        b"[[true,\"hi\"],[true,\"hi\",\"once\"],[true,\"hi\",3],[true,\"again\"]] true 3\nfalse\ntrue close\ntrue 1 close\n"
    );
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn node_listener_nullish_values_warn_and_numbers_throw() {
    let script = r#"
        const { port1: a, port2: b } = new (require("node:worker_threads").MessageChannel)();
        const warnings = [];
        process.on("warning", warning => { warnings.push(warning.name); });
        for (const method of ["on", "once", "addListener"]) {
            if (b[method]("message", null) !== b ||
                b[method]("message", undefined) !== b || b.hasRef()) throw Error(method + " nullish");
            let error;
            try { b[method]("message", 42); } catch (caught) { error = caught; }
            if (!(error instanceof TypeError) || error.code !== "ERR_INVALID_ARG_TYPE" ||
                b.hasRef()) throw Error(method + " number");
        }
        for (const method of ["off", "removeListener"]) {
            if (b[method]("message", null) !== b ||
                b[method]("message", undefined) !== b || b.hasRef()) throw Error(method + " nullish");
            let error;
            try { b[method]("message", 42); } catch (caught) { error = caught; }
            if (!(error instanceof TypeError) || error.code !== "ERR_INVALID_ARG_TYPE" ||
                b.hasRef()) throw Error(method + " number");
        }
        for (const method of ["on", "once", "off", "addListener", "removeListener"]) {
            const sentinel = Error("getter");
            let reads = 0;
            const listener = { get handleEvent() { reads++; throw sentinel; } };
            let error;
            try { b[method]("message", listener); } catch (caught) { error = caught; }
            if (error !== sentinel || reads !== 1 || b.hasRef()) throw Error(method + " getter");
        }
        for (const listener of [{}, { handleEvent: null }]) {
            b.on("message", listener);
            if (!b.hasRef()) throw Error("non-callable object ref");
            b.off("message", listener);
            if (b.hasRef()) throw Error("non-callable object unref");
        }
        setTimeout(() => {
            console.log(warnings.length, warnings.every(name => name === "AddEventListenerArgumentTypeWarning"));
            a.close();
            b.close();
        }, 0);
    "#;
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", script])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"6 true\n");
}

#[test]
fn node_listener_removal_validates_before_mutating() {
    let script = r#"
        const {MessageChannel} = require("node:worker_threads");
        const methods = ["off", "removeListener", "removeEventListener"];
        function next(index) {
            if (index === methods.length) {
                console.log("removal validation passed");
                return;
            }
            const method = methods[index];
            const {port1: a, port2: b} = new MessageChannel();
            const sentinel = Error("getter");
            let reads = 0, fail = false;
            const received = [];
            const listener = {
                get handleEvent() {
                    reads++;
                    if (fail) throw sentinel;
                    return data => received.push(data);
                },
            };
            b.on("message", listener);
            fail = true;
            reads = 0;
            let error;
            try { b[method]("message", listener); } catch (caught) { error = caught; }
            if (error !== sentinel || reads !== 1 || !b.hasRef()) {
                throw Error(method + " mutated or failed to validate the listener");
            }
            fail = false;
            a.postMessage("retained");
            setTimeout(() => {
                if (JSON.stringify(received) !== '["retained"]') throw Error(method + " lost delivery");
                reads = 0;
                b[method]("message", listener);
                if (reads !== 1 || b.hasRef()) throw Error(method + " successful removal");
                a.close();
                b.close();
                next(index + 1);
            }, 40);
        }
        next(0);
    "#;
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", script])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"removal validation passed\n");
}

#[test]
fn event_target_listener_registration_validates_before_mutating() {
    let script = r#"
        const {MessageChannel} = require("node:worker_threads");
        const {port1: a, port2: b} = new MessageChannel();
        const sentinel = Error("getter");
        let fail = true, reads = 0;
        const received = [];
        const obj = {
            get handleEvent() {
                reads++;
                if (fail) throw sentinel;
                return event => received.push(event.data);
            },
        };
        function expectGetter(method, expectedRef) {
            reads = 0;
            let error;
            try { b[method]("message", obj); } catch (caught) { error = caught; }
            if (error !== sentinel || reads !== 1 || b.hasRef() !== expectedRef) {
                throw Error(method + " changed registration before validation");
            }
        }
        expectGetter("addEventListener", false);
        expectGetter("removeEventListener", false);
        fail = false;
        reads = 0;
        b.addEventListener("message", obj);
        if (reads !== 1 || !b.hasRef()) throw Error("valid registration");
        fail = true;
        expectGetter("addEventListener", true);
        expectGetter("removeEventListener", true);
        fail = false;
        a.postMessage("retained");
        setTimeout(() => {
            if (JSON.stringify(received) !== '["retained"]') throw Error("lost delivery");
            reads = 0;
            b.removeEventListener("message", obj);
            if (reads !== 1 || b.hasRef()) throw Error("valid removal");
            a.close();
            b.close();
            console.log("registration validation passed");
        }, 40);
    "#;
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", script])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"registration validation passed\n");
}

#[test]
fn event_target_options_are_read_before_listener_validation() {
    let script = r#"
        const {MessageChannel} = require("node:worker_threads");
        const {port1: a, port2: b} = new MessageChannel();
        const captureError = Error("capture");
        const listenerError = Error("listener");
        let order = [], throwCapture = true, throwListener = true;
        const options = {
            get once() { order.push("once"); return false; },
            get capture() {
                order.push("capture");
                if (throwCapture) throw captureError;
                return false;
            },
            get passive() { order.push("passive"); return false; },
            get signal() { order.push("signal"); return undefined; },
        };
        const listener = {
            get handleEvent() {
                order.push("listener");
                if (throwListener) throw listenerError;
                return () => {};
            },
        };
        function check(expectedError, expectedOrder, expectedRef) {
            order = [];
            let caught;
            try { b.addEventListener("message", listener, options); }
            catch (error) { caught = error; }
            if (caught !== expectedError || order.join() !== expectedOrder ||
                b.hasRef() !== expectedRef) {
                throw Error("unexpected registration: " + order + " " + caught);
            }
        }
        check(captureError, "once,capture", false);
        throwCapture = false;
        check(listenerError, "once,capture,passive,signal,listener", false);
        throwListener = false;
        check(undefined, "once,capture,passive,signal,listener", true);
        check(undefined, "once,capture,passive,signal,listener", true);
        b.removeEventListener("message", listener);
        if (b.hasRef()) throw Error("duplicate registration remained");
        const controller = new AbortController();
        controller.abort();
        throwListener = true;
        order = [];
        b.addEventListener("message", listener, { signal: controller.signal });
        if (order.length || b.hasRef()) throw Error("aborted signal validated listener");
        a.close();
        b.close();
        console.log("option order passed");
    "#;
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", script])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"option order passed\n");
}
