#![cfg(windows)]

use std::process::Command;

fn run(script: &str, env: &[(&str, &str)]) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lumen-cli"));
    let output = command
        .envs(env.iter().copied())
        .args(["-e", script])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn system(program: &str) -> String {
    let output = Command::new(program).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[test]
fn names_match_the_system_tools() {
    let hostname = run(r#"console.log(require("os").hostname())"#, &[]);
    assert_eq!(hostname.to_lowercase(), system("hostname").to_lowercase());

    let user = run(
        r#"
        const user = require("os").userInfo();
        console.log([user.username, user.uid, user.gid, user.shell, Object.keys(user)].join("|"));
        "#,
        &[],
    );
    // whoami prints "domain\user" in lowercase.
    let whoami = system("whoami");
    let name = whoami.rsplit('\\').next().unwrap().to_lowercase();
    assert_eq!(
        user.to_lowercase(),
        format!("{name}|-1|-1||uid,gid,username,homedir,shell")
    );
}

#[test]
fn version_processors_memory_and_uptime_are_filled() {
    let output = run(
        r#"
        const os = require("os");
        const cpus = os.cpus();
        const busy = cpus.reduce((sum, cpu) => sum + cpu.times.user + cpu.times.sys, 0);
        const idle = cpus.reduce((sum, cpu) => sum + cpu.times.idle, 0);
        console.log(
          /^\d+\.\d+\.\d+$/.test(os.release()),
          os.version().startsWith("Windows "),
          cpus.length >= os.availableParallelism(),
          cpus.every(cpu => cpu.model && cpu.model === cpu.model.trim() && cpu.speed > 0),
          cpus.every(cpu => Object.values(cpu.times).every(ms => Number.isInteger(ms) && ms >= 0)),
          busy > 0, idle > 0,
          os.freemem() > 0, os.freemem() < os.totalmem(),
          // All processors together cannot run for longer than the system.
          os.uptime() > 0, (busy + idle) / cpus.length < (os.uptime() + 60) * 1000,
        );
        "#,
        &[],
    );
    assert_eq!(output, ["true"; 11].join(" "));
}

#[test]
fn network_interfaces_include_loopback() {
    let output = run(
        r#"
        const rows = Object.values(require("os").networkInterfaces()).flat();
        console.log(JSON.stringify(rows.find(row => row.address === "127.0.0.1")));
        console.log(rows.every(row => row.cidr.startsWith(row.address + "/")));
        console.log(rows.every(row => (row.family === "IPv6") === ("scopeid" in row)));
        "#,
        &[],
    );
    assert_eq!(
        output.lines().collect::<Vec<_>>(),
        [
            r#"{"address":"127.0.0.1","netmask":"255.0.0.0","family":"IPv4","mac":"00:00:00:00:00:00","internal":true,"cidr":"127.0.0.1/8"}"#,
            "true",
            "true",
        ]
    );
}

#[test]
fn directories_follow_the_windows_variables() {
    let script = r#"const os = require("os"); console.log(os.homedir(), os.tmpdir())"#;
    // Git Bash sets HOME to a path that other programs cannot open.
    let env = [
        ("HOME", "/c/Users/other"),
        ("USERPROFILE", r"C:\Users\me"),
        ("TEMP", r"C:\temp one\"),
        ("TMP", r"C:\tmp two"),
    ];
    assert_eq!(run(script, &env), r"C:\Users\me C:\temp one");
    let root = [("USERPROFILE", r"C:\Users\me"), ("TEMP", r"D:\")];
    assert_eq!(run(script, &root), r"C:\Users\me D:\");
}
