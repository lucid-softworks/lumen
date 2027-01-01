use lumen_runtime::Runtime;

fn check(script: &str) {
    Runtime::new()
        .eval_module(script, "system_error_numbers.mjs")
        .unwrap();
}

/// The numbers come from the host through the standard library, not from a copy of the table.
#[cfg(unix)]
#[test]
fn names_follow_the_numbers_of_the_host() {
    use std::io::{Error, ErrorKind};
    let pairs = [
        ("E2BIG", ErrorKind::ArgumentListTooLong),
        ("EADDRINUSE", ErrorKind::AddrInUse),
        ("EADDRNOTAVAIL", ErrorKind::AddrNotAvailable),
        ("ECONNABORTED", ErrorKind::ConnectionAborted),
        ("ECONNREFUSED", ErrorKind::ConnectionRefused),
        ("ECONNRESET", ErrorKind::ConnectionReset),
        ("EEXIST", ErrorKind::AlreadyExists),
        ("EHOSTUNREACH", ErrorKind::HostUnreachable),
        ("ENETDOWN", ErrorKind::NetworkDown),
        ("ENETUNREACH", ErrorKind::NetworkUnreachable),
        ("ENOENT", ErrorKind::NotFound),
        ("ENOTCONN", ErrorKind::NotConnected),
        ("ENOTEMPTY", ErrorKind::DirectoryNotEmpty),
        ("EPIPE", ErrorKind::BrokenPipe),
        ("ETIMEDOUT", ErrorKind::TimedOut),
    ];
    let expected: Vec<String> = pairs
        .into_iter()
        .map(|(name, kind)| {
            let number = (1..200)
                .find(|&number| Error::from_raw_os_error(number).kind() == kind)
                .unwrap_or_else(|| panic!("the host has no {name}"));
            format!("[\"{name}\", {number}]")
        })
        .collect();
    check(&format!(
        r#"
        import os from "node:os";
        import util from "node:util";
        for (const [name, number] of [{}]) {{
            const found = [util.getSystemErrorName(-number), os.constants.errno[name]];
            if (found[0] !== name || found[1] !== number) throw Error(`${{name}} ${{number}}: ${{found}}`);
            const error = util._errnoException(-number, "call");
            if (error.code !== name || error.message !== `call ${{name}}`) throw error;
        }}
        "#,
        expected.join(", ")
    ));
}

#[test]
fn the_map_agrees_with_the_os_constants() {
    check(
        r#"
        import os from "node:os";
        import util from "node:util";
        const map = util.getSystemErrorMap();
        const names = [...map.values()].map(([name]) => name);
        // Two errors with one number would hide one of them.
        if (map.size !== 85 || new Set(names).size !== 85) throw Error(`${map.size} errors`);
        if (names[0] !== "E2BIG" || names.at(-1) !== "ENOEXEC") throw Error(`order: ${names}`);
        for (const [number, [name, message]] of map) {
            if (!message || util.getSystemErrorMessage(number) !== message) throw Error(name);
            const errno = os.constants.errno[name];
            if (process.platform !== "win32" && errno !== undefined && number !== -errno) {
                throw Error(`${name}: ${number} and ${errno}`);
            }
        }
        "#,
    );
}

/// Node uses libuv's own numbers on Windows, and has fewer signals there.
#[cfg(windows)]
#[test]
fn windows_has_its_own_numbers() {
    check(
        r#"
        import constants from "node:constants";
        import os from "node:os";
        import util from "node:util";
        for (const [number, name] of [
            [-4092, "EACCES"], [-4078, "ECONNREFUSED"], [-4058, "ENOENT"], [-4048, "EPERM"],
            [-4040, "ESRCH"], [-4039, "ETIMEDOUT"],
        ]) {
            if (util.getSystemErrorName(number) !== name) throw Error(`${number} is not ${name}`);
        }
        if (util.getSystemErrorName(-2) !== "Unknown system error -2") throw Error("-2");
        const { errno, signals, dlopen } = os.constants;
        const found = [errno.ENOENT, errno.ECONNREFUSED, errno.WSAECONNREFUSED, constants.ENOTEMPTY];
        if (found.join() !== "2,107,10061,41") throw Error(`errno: ${found}`);
        const list = Object.entries(signals).flat().join();
        if (list !== "SIGHUP,1,SIGINT,2,SIGQUIT,3,SIGILL,4,SIGABRT,22,SIGFPE,8,SIGKILL,9,SIGSEGV,11,SIGTERM,15,SIGBREAK,21,SIGWINCH,28") {
            throw Error(`signals: ${list}`);
        }
        if (Object.keys(dlopen).length) throw Error("dlopen");
        "#,
    );
}
