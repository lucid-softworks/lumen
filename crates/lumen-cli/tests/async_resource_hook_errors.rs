use std::process::Command;

#[test]
fn async_resource_hook_errors_remain_fatal_like_node() {
    for phase in ["before", "after"] {
        let source = format!(
            r#"
            const {{ AsyncResource, createHook }} = require('node:async_hooks');
            let entered = false;
            const resource = new AsyncResource('fatal');
            createHook({{
                {phase}(id) {{
                    if (id === resource.asyncId()) {{
                        throw new Error('fatal lifecycle hook: ' + entered);
                    }}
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
        let expected_error = format!("fatal lifecycle hook: {}", phase == "after");

        for executable in ["node", env!("CARGO_BIN_EXE_lumen-cli")] {
            let output = Command::new(executable)
                .args(["-e", &source])
                .output()
                .expect("run async hook error fixture");

            assert_eq!(
                output.status.code(),
                Some(1),
                "{executable}, {phase}: {output:?}"
            );
            assert!(
                output.stdout.is_empty(),
                "{executable}, {phase}: {output:?}"
            );
            assert!(
                String::from_utf8_lossy(&output.stderr).contains(&expected_error),
                "{executable}, {phase}: {output:?}"
            );
        }
    }
}
