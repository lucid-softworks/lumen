use std::process::Command;

#[test]
fn async_resource_hook_errors_remain_fatal_like_node() {
    for phase in ["before", "after"] {
        let error_message = format!("fatal lifecycle hook: {}", phase == "after");
        let cases = [
            (
                "new Error('fatal lifecycle hook: ' + entered)",
                error_message.as_str(),
            ),
            ("null", "Error: null"),
            ("undefined", "Error: undefined"),
            ("0", "Error: 0"),
            ("false", "Error: false"),
            ("'hook primitive'", "hook primitive"),
            ("17n", "17"),
            ("Symbol('hook')", "Symbol(hook)"),
            ("({ stack: 'custom hook stack' })", "custom hook stack"),
            // Hostile values produce different diagnostics, but both runtimes must terminate.
            ("({ get stack() { throw Error('stack getter'); } })", ""),
            ("({ toString() { throw Error('formatting'); } })", ""),
            (
                "({ [Symbol.toPrimitive]() { throw Error('coercion'); } })",
                "",
            ),
        ];

        for (thrown, expected_error) in cases {
            let source = format!(
                r#"
                const {{ AsyncResource, createHook }} = require('node:async_hooks');
                let entered = false;
                const resource = new AsyncResource('fatal');
                createHook({{
                    {phase}(id) {{
                        if (id === resource.asyncId()) throw {thrown};
                    }},
                }}).enable();
                try {{
                    resource.runInAsyncScope(() => {{ entered = true; }});
                }} catch {{
                    process.exitCode = 42;
                }}
                process.exitCode = 43;
                "#,
            );

            for executable in ["node", env!("CARGO_BIN_EXE_lumen-cli")] {
                let output = Command::new(executable)
                    .args(["-e", &source])
                    .output()
                    .expect("run async hook error fixture");
                let stderr = String::from_utf8_lossy(&output.stderr);

                assert_eq!(
                    output.status.code(),
                    Some(1),
                    "{executable}, {phase}, {thrown}: {output:?}"
                );
                assert!(
                    output.stdout.is_empty(),
                    "{executable}, {phase}, {thrown}: {output:?}"
                );
                assert!(!stderr.is_empty(), "{executable}, {phase}, {thrown}");
                if !expected_error.is_empty() {
                    assert!(
                        stderr.contains(expected_error),
                        "{executable}, {phase}, {thrown}: {output:?}"
                    );
                } else if executable != "node" {
                    assert!(
                        stderr.contains("Error: async hook threw an unprintable value"),
                        "{executable}, {phase}, {thrown}: {output:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn async_hook_reporting_failure_cannot_prevent_fatal_exit() {
    for phase in ["before", "after"] {
        let source = format!(
            r#"
            const {{ AsyncResource, createHook }} = require('node:async_hooks');
            const resource = new AsyncResource('fatal');
            process.stderr.write = () => {{ throw Error('reporting failed'); }};
            createHook({{
                {phase}(id) {{
                    if (id === resource.asyncId()) throw null;
                }},
            }}).enable();
            try {{
                resource.runInAsyncScope(() => {{}});
            }} catch {{}}
            process.exitCode = 43;
            "#,
        );

        for executable in ["node", env!("CARGO_BIN_EXE_lumen-cli")] {
            let output = Command::new(executable)
                .args(["-e", &source])
                .output()
                .expect("run async hook reporting failure fixture");

            assert_eq!(
                output.status.code(),
                Some(1),
                "{executable}, {phase}: {output:?}"
            );
            assert!(
                output.stdout.is_empty(),
                "{executable}, {phase}: {output:?}"
            );
        }
    }
}
