// A real inherited descriptor, not a synthetic output slot. Unix sh can address extra
// descriptors directly, so contributors need neither a second JS runtime nor a network.
#[cfg(unix)]
#[test]
fn spawn_sync_captures_numbered_pipes_and_keeps_holes() {
    let run = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            const { spawnSync } = require('node:child_process');
            const r = spawnSync('sh', ['-c', 'printf out; printf three >&3; printf five >&5'], {
                stdio: ['ignore', 'pipe', 'ignore', 'pipe', null, 'pipe']
            });
            if (r.status !== 0 || r.output.length !== 6 || r.output[0] !== null ||
                r.stderr !== null || r.output[4] !== null || r.output[1] !== r.stdout ||
                r.stdout.toString() !== 'out' || !Buffer.isBuffer(r.output[3]) ||
                r.output[3].toString() !== 'three' || r.output[5].toString() !== 'five')
                throw Error('wrong descriptor/result');
            const txt = spawnSync('sh', ['-c', 'printf text >&3'], {
                encoding: 'utf8', stdio: ['ignore', 'ignore', 'pipe', 'pipe']
            });
            if (txt.output[3] !== 'text' || txt.stdout !== null || txt.stderr !== '')
                throw Error('wrong encoding or ignored stdout');
            // This exceeds the pipe buffer on typical Unix systems. A parent that only
            // reads fd 3 after wait_with_output() would block forever.
            const large = spawnSync('sh', ['-c', 'dd if=/dev/zero bs=65536 count=8 >&3 2>/dev/null'], {
                stdio: ['ignore', 'ignore', 'ignore', 'pipe']
            });
            if (large.status !== 0 || large.output[3].length !== 524288 ||
                large.output[3][524287] !== 0) throw Error('truncated extra pipe');
        "#,
        ])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
}
