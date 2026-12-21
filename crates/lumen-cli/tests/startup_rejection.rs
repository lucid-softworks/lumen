use std::process::Command;

#[test]
fn fatal_startup_rejection_stops_the_immediate_batch() {
    for schedule in ["setImmediate", "setTimeout"] {
        let src = format!(
            r#"
            process.on("uncaughtExceptionMonitor", (_, origin) => console.log(origin));
            {schedule}(() => Promise.reject(new Error("boom")));
            setImmediate(() => console.log("late"));
            const end = Date.now() + 10;
            while (Date.now() < end) {{}}
            "#
        );
        let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .args(["-e", &src])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{schedule}: {output:?}");
        assert_eq!(
            output.stdout, b"unhandledRejection\n",
            "{schedule}: {output:?}"
        );
    }
}
