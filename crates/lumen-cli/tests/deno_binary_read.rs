use std::{fs, process::Command};

#[test]
fn binary_reads_keep_bytes_and_respect_grants() {
    let root = std::env::temp_dir().join(format!("lumen-deno-bytes-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("data.bin"), [239, 187, 191, 0, 255]).unwrap();
    fs::write(root.join("check.mjs"), r#"
        const url = new URL('./data.bin', import.meta.url);
        const [text, binary] = await Promise.all([Deno.readTextFile(url), Deno.readFile('data.bin')]);
        for (const bytes of [Deno.readFileSync(url), binary]) {
            if (!(bytes instanceof Uint8Array) || bytes.join() !== '239,187,191,0,255') throw Error('binary');
        }
        if (Deno.readTextFileSync('data.bin') !== '\0�' || text !== '\0�') throw Error('text');
        for (const read of [Deno.readFileSync, Deno.readFile]) {
            try { await read('check.mjs'); throw Error('unexpected read'); }
            catch (e) { if (!(e instanceof Deno.errors.NotCapable)) throw e; }
        }
        console.log('ok');
    "#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .args(["--allow-read=data.bin", "check.mjs"])
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "ok");
}
