#![cfg(unix)]

use lumen_runtime::Runtime;

#[test]
fn process_kill_delivers_the_named_signal_and_rejects_bad_arguments() {
    let source = r#"
        import { spawn } from "node:child_process";
        import { once } from "node:events";
        const check = (actual, expected) => {
            if (actual !== expected) throw Error(`got ${actual}, expected ${expected}`);
        };
        const failure = (...args) => {
            try { process.kill(...args); } catch (e) { return [e.name, e.code, e.errno, e.syscall, e.message].join(); }
            return "no error";
        };

        // Signal 0 only looks for the process, so a wrong argument can't stop the test run.
        for (const pid of ["abc", undefined, null, 1.5, {}, NaN, 2 ** 40]) {
            check(failure(pid, 0), 'TypeError,ERR_INVALID_ARG_TYPE,,,The "pid" argument must be of type number');
        }
        check(process.kill(process.pid, 0), true);
        check(process.kill(String(process.pid), 0), true);
        check(failure(99999999, 0), "Error,ESRCH,-3,kill,kill ESRCH");
        check(failure(99999999), "Error,ESRCH,-3,kill,kill ESRCH");
        check(failure(process.pid, 999), "Error,EINVAL,-22,kill,kill EINVAL");

        // A number that isn't a 32-bit integer is no signal, so the system isn't asked.
        check(failure(99999999, 9.5), "TypeError,ERR_UNKNOWN_SIGNAL,,,Unknown signal: 9.5");
        check(failure(99999999, 2 ** 32), "TypeError,ERR_UNKNOWN_SIGNAL,,,Unknown signal: 4294967296");

        const child = spawn("sleep", ["30"]);
        const exited = once(child, "exit");
        await once(child, "spawn");
        for (const [signal, shown] of [["NOPE", "NOPE"], ["sigterm", "sigterm"], ["constructor", "constructor"], [{}, "{}"]]) {
            check(failure(child.pid, signal), `TypeError,ERR_UNKNOWN_SIGNAL,,,Unknown signal: ${shown}`);
        }
        check(process.kill(child.pid, "SIGUSR2"), true);
        check((await exited)[1], "SIGUSR2");
    "#;
    Runtime::new()
        .eval_module(source, "process_kill.mjs")
        .unwrap();
}
