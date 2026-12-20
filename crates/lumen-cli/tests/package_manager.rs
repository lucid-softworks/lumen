#![cfg(unix)]

use base64::{engine::general_purpose::STANDARD, Engine};
use flate2::{write::GzEncoder, Compression};
use serde_json::{json, Value};
use sha2::{Digest, Sha512};
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    os::unix::fs::MetadataExt,
    path::Path,
    process::Command,
};

fn package(name: &str, version: &str, code: &str) -> Vec<u8> {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let manifest =
        json!({"name":name,"version":version,"scripts":{"postinstall":"exit 1"}}).to_string();
    for (path, contents) in [
        ("package/package.json", manifest.as_str()),
        ("package/index.js", code),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, path, contents.as_bytes())
            .unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

// Serve a bounded set of requests so unexpected registry traffic fails the test.
fn registry() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mut responses = HashMap::new();
    let mut metadata = json!({});
    for (name, version, deps, code) in [
        ("leaf", "1.0.0", json!({}), "module.exports = 1;"),
        ("leaf", "1.1.0", json!({}), "module.exports = 11;"),
        ("leaf", "2.0.0", json!({}), "module.exports = 2;"),
        (
            "@scope/parent",
            "1.0.0",
            json!({"leaf":"^1.0.0"}),
            "module.exports = require('leaf');",
        ),
        ("broken", "1.0.0", json!({}), "bad"),
    ] {
        let path = format!("/{name}-{version}.tgz");
        let bytes = package(name, version, code);
        let integrity = format!("sha512-{}", STANDARD.encode(Sha512::digest(&bytes)));
        metadata[name]["dist-tags"]["latest"] = json!(version);
        metadata[name]["versions"][version] = json!({
            "dependencies":deps, "dist":{"integrity":integrity,"tarball":format!("{base}{path}")}
        });
        responses.insert(path, if name == "broken" { vec![0] } else { bytes });
    }
    for (name, value) in metadata.as_object().unwrap() {
        responses.insert(
            format!("/{}", name.replace('/', "%2f")),
            value.to_string().into_bytes(),
        );
    }
    std::thread::spawn(move || {
        for stream in listener.incoming().take(7) {
            let mut stream = stream.unwrap();
            let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
            let request = lines.next().unwrap();
            let path = request.split_whitespace().nth(1).unwrap();
            for line in lines {
                if line.is_empty() {
                    break;
                }
            }
            let bytes = &responses[path];
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                bytes.len()
            )
            .unwrap();
            stream.write_all(bytes).unwrap();
        }
    });
    base
}

fn cli(dir: &Path, base: &str, args: &[&str], success: bool) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(dir)
        .env("LUMEN_REGISTRY", base)
        .env("LUMEN_STORE_DIR", dir.parent().unwrap().join("store"))
        .args(args)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.success(), success, "{args:?}: {stderr}");
    if success {
        String::from_utf8(output.stdout).unwrap()
    } else {
        stderr.into_owned()
    }
}

#[test]
fn shared_files_isolated_versions_and_offline_reinstall() {
    let root = tempfile::tempdir().unwrap();
    let a = root.path().join("a");
    let b = root.path().join("b");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    let base = registry();
    cli(&a, &base, &["add", "-D", "@scope/parent", "leaf@2"], true);
    let manifest = fs::read(a.join("package.json")).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&manifest).unwrap()["devDependencies"]["@scope/parent"],
        "^1.0.0"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&manifest).unwrap()["devDependencies"]["leaf"],
        "2"
    );
    fs::write(
        a.join("main.cjs"),
        "console.log(require('@scope/parent'), require('leaf'));",
    )
    .unwrap();
    assert_eq!(cli(&a, &base, &["main.cjs"], true).trim(), "11 2");
    let lock = fs::read(a.join("lumen.lock")).unwrap();
    assert!(cli(&a, &base, &["add", "broken"], false).contains("integrity mismatch"));
    assert_eq!(fs::read(a.join("package.json")).unwrap(), manifest);
    assert_eq!(fs::read(a.join("lumen.lock")).unwrap(), lock);
    fs::write(b.join("lumen.lock"), &lock).unwrap();
    fs::write(b.join("package.json"), &manifest).unwrap();
    cli(
        &b,
        &base,
        &["install", "--offline", "--frozen-lockfile"],
        true,
    );
    let file = "node_modules/@scope/parent/index.js";
    let first = fs::metadata(a.join(file)).unwrap();
    let second = fs::metadata(b.join(file)).unwrap();
    assert_eq!((first.dev(), first.ino()), (second.dev(), second.ino()));
    assert_eq!(first.nlink(), 3);
    assert!(first.permissions().readonly());
    assert!(!a.join("node_modules/.lumen/leaf@1.0.0").exists());
    cli(&b, &base, &["remove", "@scope/parent", "--offline"], true);
    assert!(!b.join("node_modules/@scope/parent").is_symlink());
    assert!(!b.join("node_modules/.lumen/leaf@1.1.0").exists());
    assert!(a.join(file).is_file());
    fs::write(b.join("package.json"), manifest).unwrap();
    assert!(cli(&b, &base, &["install", "--frozen-lockfile"], false).contains("differs"));
}

#[test]
fn rejects_unsafe_names_and_preserves_unmanaged_modules() {
    let dir = tempfile::tempdir().unwrap();
    let base = "https://registry.npmjs.org";
    assert!(
        cli(dir.path(), base, &["add", "@scope/..", "--offline"], false)
            .contains("invalid package name")
    );
    fs::write(dir.path().join("package.json"), "{}").unwrap();
    let modules = dir.path().join("node_modules");
    fs::create_dir(&modules).unwrap();
    fs::write(modules.join("keep"), "keep").unwrap();
    assert!(cli(dir.path(), base, &["install"], false).contains("unmanaged"));
    assert!(modules.join("keep").is_file());
}
