#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
#[test]
fn hrtime_shares_an_origin_across_processes() {
    let sample = || {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .args([
                "-e",
                r#"
                const t = process.hrtime();
                const ns = BigInt(t[0])*1000000000n + BigInt(t[1]);
                const now = process.hrtime.bigint();
                if (now < ns || process.hrtime(t)[0] < 0) throw Error("clock went backwards");
                if (Number(now)/1e9 <= process.uptime()) throw Error("process-local origin");
                console.log(String(now));
            "#,
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .parse::<u64>()
            .unwrap()
    };
    let first = sample();
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(sample() >= first + 50_000_000);
}
