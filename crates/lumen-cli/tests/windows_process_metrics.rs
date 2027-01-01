#![cfg(windows)]

fn run(script: &str) -> String {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", script])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn memory_follows_an_allocation() {
    let output = run(r#"
        const size = 64 * 1024 * 1024;
        const before = process.memoryUsage().rss;
        const buffer = Buffer.alloc(size, 1);
        const after = process.memoryUsage.rss();
        const { maxRSS, majorPageFault } = process.resourceUsage();
        console.log(
          before > 1024 * 1024, after - before > size * 0.9, after - before < size * 2,
          // maxRSS is in KiB, and every touched page faults once.
          maxRSS * 1024 >= after * 0.9, maxRSS * 1024 < after * 2, majorPageFault >= size / 4096,
          buffer.length === size,
        );
    "#);
    assert_eq!(output, ["true"; 7].join(" "));
}

#[test]
fn cpu_time_follows_the_work() {
    let output = run(r#"
        const start = process.cpuUsage();
        const begin = Date.now();
        while (Date.now() - begin < 300);
        const { user, system } = process.cpuUsage(start);
        const total = process.resourceUsage();
        console.log(
          // The clock of Windows ticks every 16 ms, and a busy machine can take half of the time.
          user + system > 100_000, user + system < 1_500_000,
          total.userCPUTime >= user, total.systemCPUTime >= system,
        );
    "#);
    assert_eq!(output, ["true"; 4].join(" "));
}

#[test]
fn file_operations_and_system_memory_are_counted() {
    let output = run(r#"
        const fs = require("fs"), os = require("os"), path = require("path");
        const dir = fs.mkdtempSync(path.join(os.tmpdir(), "lumen-metrics-"));
        try {
            const before = process.resourceUsage();
            for (let i = 0; i < 20; i++) fs.writeFileSync(path.join(dir, "file"), "x");
            for (let i = 0; i < 10; i++) fs.readFileSync(path.join(dir, "file"));
            const after = process.resourceUsage();
            console.log(after.fsWrite - before.fsWrite >= 20, after.fsRead - before.fsRead >= 10);
        } finally {
            fs.rmSync(dir, { recursive: true });
        }
        console.log(process.availableMemory() > 16 * 1024 * 1024, process.constrainedMemory());
    "#);
    assert_eq!(output, "true true\ntrue 0");
}
