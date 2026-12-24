#![cfg(unix)]
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    os::unix::fs::MetadataExt,
    path::Path,
    process::Command,
};

struct TempDir(std::path::PathBuf);
impl TempDir {
    fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "lumen-pm-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn package(name: &str, version: &str, code: &str) -> Vec<u8> {
    let manifest = format!(
        r#"{{"name":"{name}","version":"{version}","scripts":{{"postinstall":"exit 1"}}}}"#
    );
    archive(&[
        ("package/package.json", manifest.as_str(), b'0'),
        ("package/index.js", code, b'0'),
    ])
}

fn archive(entries: &[(&str, &str, u8)]) -> Vec<u8> {
    let mut tar = Vec::new();
    for &(path, contents, kind) in entries {
        let mut header = [0u8; 512];
        header[..path.len()].copy_from_slice(path.as_bytes());
        header[156] = kind;
        header[100..107].copy_from_slice(b"0000644");
        header[124..135].copy_from_slice(format!("{:011o}", contents.len()).as_bytes());
        header[148..156].fill(b' ');
        let sum: usize = header.iter().map(|&b| b as usize).sum();
        header[148..155].copy_from_slice(format!("{sum:07o}").as_bytes());
        header[155] = 0;
        tar.extend(header);
        tar.extend(contents.as_bytes());
        tar.resize(tar.len().next_multiple_of(512), 0);
    }
    tar.extend([0; 1024]);
    lumen_host::deflate::gzip_compress(&tar)
}

fn registry(requests: usize) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mut responses = HashMap::new();
    let mut metadata = HashMap::<&str, Vec<String>>::new();
    for (name, version, deps, code) in [
        ("leaf", "1.0.0", "{}", "module.exports = 1;"),
        ("leaf", "1.1.0", "{}", "module.exports = 11;"),
        ("leaf", "2.0.0", "{}", "module.exports = 2;"),
        (
            "@scope/parent",
            "1.0.0",
            r#"{"leaf":"^1.0.0"}"#,
            "module.exports = require('leaf');",
        ),
        (
            "@jsr/scope__parent",
            "1.0.0",
            r#"{"leaf":"^1.0.0"}"#,
            "module.exports = require('leaf');",
        ),
        ("broken", "1.0.0", "{}", "bad"),
        (
            "consumer",
            "1.0.0",
            "{}",
            "module.exports = require('leaf');",
        ),
        ("native", "1.0.0", "{}", "ok"),
        ("foreign", "1.0.0", "{}", "wrong platform"),
    ] {
        let path = format!("/{name}-{version}.tgz");
        let bytes = package(name, version, code);
        let integrity = lumen_node::sha512_base64(&bytes);
        let extra = match name {
            "consumer" => {
                r#""peerDependencies":{"leaf":"^1","absent":"*"},"peerDependenciesMeta":{"absent":{"optional":true}},"optionalDependencies":{"native":"1","foreign":"1"},"#
            }
            "foreign" => r#""os":["nonexistent"],"#,
            _ => "",
        };
        metadata.entry(name).or_default().push(format!(r#""{version}":{{"dependencies":{deps},{extra}"dist":{{"integrity":"sha512-{integrity}","tarball":"{base}{path}"}}}}"#));
        responses.insert(
            path,
            if name == "broken" {
                package(name, version, "tampered")
            } else {
                bytes
            },
        );
    }
    for (name, versions) in metadata {
        let latest = if name == "leaf" { "2.0.0" } else { "1.0.0" };
        let body = format!(
            r#"{{"dist-tags":{{"latest":"{latest}"}},"versions":{{{}}}}}"#,
            versions.join(",")
        );
        responses.insert(format!("/{}", name.replace('/', "%2f")), body.into_bytes());
    }
    std::thread::spawn(move || {
        for stream in listener.incoming().take(requests) {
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
    cli_registries(dir, base, base, args, success)
}

fn cli_registries(dir: &Path, base: &str, jsr: &str, args: &[&str], success: bool) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(dir)
        .env("LUMEN_REGISTRY", base)
        .env("LUMEN_JSR_REGISTRY", jsr)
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
    let root = TempDir::new();
    let a = root.path().join("a");
    let b = root.path().join("b");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    let base = registry(7);
    cli(&a, &base, &["add", "-D", "@scope/parent", "leaf@2"], true);
    let manifest = fs::read(a.join("package.json")).unwrap();
    let text = std::str::from_utf8(&manifest).unwrap();
    assert!(text.contains(r#""@scope/parent": "^1.0.0""#));
    assert!(text.contains(r#""leaf": "2""#));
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
    assert_eq!(first.nlink(), 2);
    assert_eq!(
        fs::canonicalize(a.join(file)).unwrap(),
        fs::canonicalize(b.join(file)).unwrap()
    );
    assert!(first.permissions().readonly());
    assert!(!a.join("node_modules/.lumen/graph/leaf@1.0.0").exists());
    cli(&b, &base, &["remove", "@scope/parent", "--offline"], true);
    assert!(!b.join("node_modules/@scope/parent").is_symlink());
    assert!(!b.join("node_modules/.lumen/graph/leaf@1.1.0").exists());
    assert!(a.join(file).is_file());
    fs::write(b.join("package.json"), manifest).unwrap();
    assert!(cli(&b, &base, &["install", "--frozen-lockfile"], false).contains("differs"));
}

#[test]
fn rejects_unsafe_names_and_preserves_unmanaged_modules() {
    let dir = TempDir::new();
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

#[test]
fn updates_each_original_lock_and_replays_pins_without_registry_access() {
    let root = TempDir::new();
    for (filename, initial) in [
        (
            "pnpm-lock.yaml",
            "lockfileVersion: '9.0'\nimporters:\n  .: {}\n",
        ),
        (
            "bun.lock",
            r#"{"lockfileVersion":1, "workspaces":{"":{}}, "packages":{},}"#,
        ),
        (
            "package-lock.json",
            r#"{"lockfileVersion":3, "packages":{"":{}}}"#,
        ),
    ] {
        let dir = root.path().join(filename).join("project");
        fs::create_dir_all(&dir).unwrap();
        let base = registry(7);
        let path = dir.join(filename);
        fs::write(&path, initial).unwrap();
        fs::write(dir.join("package.json"), "{}").unwrap();
        cli(&dir, &base, &["add", "-D", "@scope/parent", "leaf@2"], true);
        let updated = fs::read_to_string(&path).unwrap();
        assert!(updated.contains("devDependencies"));
        assert!(updated.contains("1.1.0") && updated.contains("2.0.0"));
        cli(
            &dir,
            &base,
            &["install", "--offline", "--frozen-lockfile"],
            true,
        );
        cli(&dir, &base, &["install", "--offline"], true);
        assert_eq!(fs::read_to_string(&path).unwrap(), updated);
        fs::write(
            dir.join("main.cjs"),
            "console.log(require('@scope/parent'), require('leaf'));",
        )
        .unwrap();
        assert_eq!(cli(&dir, &base, &["main.cjs"], true).trim(), "11 2");
        assert!(cli(&dir, &base, &["add", "broken"], false).contains("integrity mismatch"));
        assert_eq!(fs::read_to_string(&path).unwrap(), updated);
        cli(&dir, &base, &["remove", "leaf", "--offline"], true);
        let pruned = fs::read_to_string(&path).unwrap();
        assert!(!pruned.contains("2.0.0"));
        assert!(pruned.contains("1.1.0"));
        cli(
            &dir,
            &base,
            &["install", "--offline", "--frozen-lockfile"],
            true,
        );
        fs::write(dir.join("package.json"), "{}").unwrap();
        cli(&dir, &base, &["install", "--frozen-lockfile"], false);
        assert_eq!(fs::read_to_string(&path).unwrap(), pruned);
        cli(&dir, &base, &["install", "--offline"], true);
        assert!(!fs::read_to_string(path).unwrap().contains("1.1.0"));
        assert!(!dir.join("lumen.lock").exists());
    }
}

#[test]
fn chooses_existing_lock_before_lumen_and_respects_package_manager() {
    let dir = TempDir::new();
    let base = "https://registry.npmjs.org";
    let write = |name: &str, body: &str| fs::write(dir.path().join(name), body).unwrap();
    write("package.json", "{}");
    write("lumen.lock", "leave me alone");
    write(
        "pnpm-lock.yaml",
        "lockfileVersion: '9.0'\nimporters:\n  .: {}\n",
    );
    write("package-lock.json", "invalid");
    cli(dir.path(), base, &["install", "--offline"], true);
    write("package.json", r#"{"packageManager":"npm@11.0.0"}"#);
    assert!(cli(dir.path(), base, &["install", "--offline"], false)
        .contains("invalid package-lock.json"));
    assert_eq!(
        fs::read_to_string(dir.path().join("lumen.lock")).unwrap(),
        "leave me alone"
    );
}

#[test]
fn pnpm_uses_older_pin_without_resolving_again() {
    let root = TempDir::new();
    let dir = root.path().join("project");
    fs::create_dir(&dir).unwrap();
    let base = registry(1);
    let hash = lumen_node::sha512_base64(&package("leaf", "1.0.0", "module.exports = 1;"));
    let lock = format!(
        r#"lockfileVersion: '9.0'
importers:
  .:
    dependencies:
      leaf:
        specifier: ^1
        version: 1.0.0
packages:
  leaf@1.0.0:
    resolution: {{integrity: sha512-{hash}, tarball: '{base}/leaf-1.0.0.tgz'}}
snapshots:
  leaf@1.0.0: {{}}
"#
    );
    fs::write(
        dir.join("package.json"),
        r#"{"dependencies":{"leaf":"^1"}}"#,
    )
    .unwrap();
    fs::write(dir.join("pnpm-lock.yaml"), &lock).unwrap();
    cli(&dir, &base, &["install", "--frozen-lockfile"], true);
    assert_eq!(
        fs::read_to_string(dir.join("node_modules/leaf/index.js")).unwrap(),
        "module.exports = 1;"
    );
    assert_eq!(
        fs::read_to_string(dir.join("pnpm-lock.yaml")).unwrap(),
        lock
    );
    assert!(!dir.join("lumen.lock").exists());
}

#[test]
fn jsr_package_with_npm_dependency() {
    let root = TempDir::new();
    let dir = root.path().join("project");
    fs::create_dir(&dir).unwrap();
    let npm = registry(2);
    let jsr = registry(2);
    let run = |args: &[&str]| cli_registries(&dir, &npm, &jsr, args, true);
    run(&["add", "jsr:@scope/parent"]);
    let lock = fs::read_to_string(dir.join("lumen.lock")).unwrap();
    assert!(lock.contains(&format!("{jsr}/@jsr/scope__parent-")));
    assert!(lock.contains(&format!("{npm}/leaf-")));
    fs::remove_dir_all(dir.join("node_modules")).unwrap();
    run(&["install", "--offline", "--frozen-lockfile"]);
    fs::write(
        dir.join("main.cjs"),
        "console.log(require('@scope/parent'));",
    )
    .unwrap();
    assert_eq!(run(&["main.cjs"]).trim(), "11");
    run(&["remove", "jsr:@scope/parent"]);
    assert!(!dir.join("node_modules/@scope/parent").exists());
}

#[test]
fn unchanged_tree_repair_and_indexed_reinstall() {
    use std::os::unix::fs::PermissionsExt;
    let root = TempDir::new();
    let dir = root.path().join("project");
    fs::create_dir(&dir).unwrap();
    let base = registry(2);
    cli(&dir, &base, &["add", "leaf@2"], true);
    let install = || {
        cli(
            &dir,
            &base,
            &["install", "--offline", "--frozen-lockfile"],
            true,
        )
    };
    let tree = dir.join("node_modules");
    let inode = fs::metadata(&tree).unwrap().ino();
    assert!(install().contains("Already up to date"));
    assert_eq!(fs::metadata(&tree).unwrap().ino(), inode);
    let file = tree.join("leaf/index.js");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    fs::write(&file, "damaged").unwrap();
    install();
    assert_eq!(fs::read_to_string(&file).unwrap(), "module.exports = 2;");
    let store = root.path().join("store");
    for entry in fs::read_dir(store).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "tgz") {
            fs::remove_file(path).unwrap();
        }
    }
    fs::remove_file(&file).unwrap();
    install();
    assert!(file.is_file());
    fs::remove_dir_all(tree).unwrap();
    install();
    assert_eq!(fs::read_to_string(file).unwrap(), "module.exports = 2;");
}

#[test]
fn indexed_reinstall_accepts_legacy_shards_without_archives() {
    let root = TempDir::new();
    let dir = root.path().join("project");
    fs::create_dir(&dir).unwrap();
    let base = registry(2);
    cli(&dir, &base, &["add", "leaf@2"], true);
    let store = root.path().join("store");
    let mut moved = 0;
    for entry in fs::read_dir(&store).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "tgz") {
            fs::remove_file(path).unwrap();
        } else if path.file_name().unwrap().len() == 1 {
            for file in fs::read_dir(path).unwrap() {
                let file = file.unwrap();
                let key = file.file_name().into_string().unwrap();
                let legacy = store.join(&key[..2]);
                fs::create_dir_all(&legacy).unwrap();
                fs::rename(file.path(), legacy.join(&key)).unwrap();
                moved += 1;
            }
        }
    }
    assert!(moved >= 2);
    fs::remove_dir_all(dir.join("node_modules")).unwrap();
    fs::remove_dir_all(store.join("graphs")).unwrap();
    cli(
        &dir,
        &base,
        &["install", "--offline", "--frozen-lockfile"],
        true,
    );
    assert_eq!(
        fs::read_to_string(dir.join("node_modules/leaf/index.js")).unwrap(),
        "module.exports = 2;"
    );
}

#[test]
fn concurrent_projects_repair_corrupt_plan_without_network() {
    let root = TempDir::new();
    let seed = root.path().join("seed");
    fs::create_dir(&seed).unwrap();
    let base = registry(4);
    cli(&seed, &base, &["add", "@scope/parent"], true);
    let tree = fs::canonicalize(seed.join("node_modules/.lumen/graph")).unwrap();
    fs::write(tree.join("plan"), b"truncated").unwrap();
    let projects: Vec<_> = (0..4)
        .map(|i| {
            let project = root.path().join(format!("app-{i}"));
            fs::create_dir(&project).unwrap();
            for file in ["package.json", "lumen.lock"] {
                fs::copy(seed.join(file), project.join(file)).unwrap();
            }
            project
        })
        .collect();
    std::thread::scope(|scope| {
        for dir in &projects {
            scope.spawn(|| {
                cli(
                    dir,
                    &base,
                    &["install", "--offline", "--frozen-lockfile"],
                    true,
                )
            });
        }
    });
    assert!(fs::metadata(tree.join("plan")).unwrap().len() > 88);
    for dir in &projects {
        assert_eq!(
            fs::canonicalize(dir.join("node_modules/.lumen/graph")).unwrap(),
            tree
        );
        assert!(dir.join("node_modules/@scope/parent/index.js").is_file());
    }
    assert!(cli(
        &seed,
        &base,
        &["install", "--offline", "--frozen-lockfile"],
        true
    )
    .contains("Already up to date"));
    fs::write(seed.join("lumen.lock"), "invalid lock").unwrap();
    assert!(cli(
        &seed,
        &base,
        &["install", "--offline", "--frozen-lockfile"],
        false
    )
    .contains("invalid lumen.lock"));
}

#[test]
fn damaged_download_does_not_publish_staged_files() {
    let root = TempDir::new();
    let dir = root.path().join("app");
    fs::create_dir(&dir).unwrap();
    let base = registry(2);
    assert!(cli(&dir, &base, &["add", "broken"], false).contains("integrity mismatch"));
    let store = root.path().join("store");
    for name in ["graphs", "index"] {
        assert_eq!(fs::read_dir(store.join(name)).unwrap().count(), 0);
    }
    assert!(!dir.join("node_modules").exists());
}

#[test]
fn chunked_archive_spans_multiple_inflate_windows() {
    let root = TempDir::new();
    let dir = root.path().join("app");
    fs::create_dir(&dir).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    // Keep the compressed response above the network handoff threshold.
    let mut state = 1u32;
    let code: String = (0..350_000)
        .map(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            char::from(b' ' + (state >> 26) as u8)
        })
        .collect();
    let bytes = package("big", "1.0.0", &code);
    assert!(bytes.len() > 128 << 10);
    let hash = lumen_node::sha512_base64(&bytes);
    let metadata = format!(
        r#"{{"versions":{{"1.0.0":{{"dist":{{"integrity":"sha512-{hash}","tarball":"{base}/big.tgz"}}}}}}}}"#
    );
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        for body in [metadata.as_bytes(), &bytes] {
            let mut lines = BufReader::new(&stream).lines();
            while !lines.next().unwrap().unwrap().is_empty() {}
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"
            )
            .unwrap();
            for chunk in body.chunks(37) {
                write!(stream, "{:x}\r\n", chunk.len()).unwrap();
                stream.write_all(chunk).unwrap();
                stream.write_all(b"\r\n").unwrap();
            }
            stream.write_all(b"0\r\nX-Test: done\r\n\r\n").unwrap();
        }
    });
    cli(&dir, &base, &["add", "big@1"], true);
    server.join().unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("node_modules/big/index.js")).unwrap(),
        code
    );
}

#[test]
fn resolves_children_while_an_unrelated_root_is_pending() {
    concurrent_lookup(false);
}

#[test]
fn prefetches_required_peers_before_selecting_the_transitive_provider() {
    concurrent_lookup(true);
}

fn concurrent_lookup(peer: bool) {
    use std::{sync::mpsc, time::Duration};
    let root = TempDir::new();
    let dir = root.path().join("app");
    fs::create_dir(&dir).unwrap();
    fs::write(
        dir.join("package.json"),
        r#"{"dependencies":{"fast":"1","slow":"1"}}"#,
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server_base = base.clone();
    let server = std::thread::spawn(move || {
        let (seen, child) = mpsc::channel();
        let mut slow = None;
        let mut child = Some(child);
        // Both roots share one compressed metadata response for their child.
        for stream in listener.incoming().take(6) {
            let mut stream = stream.unwrap();
            let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
            let request = lines.next().unwrap();
            let path = request.split_whitespace().nth(1).unwrap();
            let headers: Vec<_> = lines.take_while(|s| !s.is_empty()).collect();
            let name = path[1..].trim_end_matches(".tgz");
            let bytes = package(name, "1.0.0", "module.exports = 1;");
            if path.ends_with(".tgz") {
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                    bytes.len()
                )
                .unwrap();
                stream.write_all(&bytes).unwrap();
                continue;
            }
            assert!(headers
                .iter()
                .any(|h| h.eq_ignore_ascii_case("accept-encoding: gzip")));
            let deps = if name == "child" {
                seen.send(()).unwrap();
                "{}"
            } else {
                r#"{"child":"1"}"#
            };
            let section = if peer && name == "fast" {
                "peerDependencies"
            } else {
                "dependencies"
            };
            let integrity = lumen_node::sha512_base64(&bytes);
            let data = format!(
                r#"{{"versions":{{"1.0.0":{{"{section}":{deps},"dist":{{"integrity":"sha512-{integrity}","tarball":"{server_base}/{name}.tgz"}}}}}}}}"#
            );
            let compressed = lumen_host::deflate::gzip_compress(data.as_bytes());
            let respond = move || {
                write!(stream,"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",compressed.len()).unwrap();
                stream.write_all(&compressed).unwrap();
            };
            if name == "slow" {
                let child = child.take().unwrap();
                slow = Some(std::thread::spawn(move || {
                    child
                        .recv_timeout(Duration::from_secs(5))
                        .expect("dependency resolution stalled at the root level");
                    let mut respond = respond;
                    respond();
                }));
            } else {
                let mut respond = respond;
                respond();
            }
        }
        slow.unwrap().join().unwrap();
    });
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&dir)
        .env("LUMEN_REGISTRY", base)
        .env("LUMEN_STORE_DIR", root.path().join("store"))
        .env("LUMEN_NETWORK_CONCURRENCY", "4")
        .arg("install")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    server.join().unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("3 packages"));
}

#[test]
fn peers_and_optional_edges_survive_offline_replay() {
    let root = TempDir::new();
    let dir = root.path().join("peer");
    fs::create_dir(&dir).unwrap();
    let base = registry(7);
    fs::write(
        dir.join("package.json"),
        r#"{"dependencies":{"consumer":"1","leaf":"1.0.0"}}"#,
    )
    .unwrap();
    cli(&dir, &base, &["install"], true);
    let modules = dir.join("node_modules");
    let peers = modules.join("consumer/../leaf");
    // Follow the actual package directory before walking to its siblings.
    assert_eq!(
        fs::canonicalize(&peers).unwrap(),
        fs::canonicalize(modules.join("leaf")).unwrap()
    );
    assert!(modules.join("consumer/../native/package.json").exists());
    assert!(!modules.join("consumer/../foreign").exists());
    assert!(!modules.join("consumer/../absent").exists());
    let plan = modules.join(".lumen/graph/plan");
    let mut bytes = fs::read(&plan).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&plan, &bytes).unwrap();
    cli(
        &dir,
        &base,
        &["install", "--frozen-lockfile", "--offline"],
        true,
    );
    assert!(modules.join("consumer/../native/package.json").exists());
    assert_ne!(fs::read(plan).unwrap(), bytes);
}

#[test]
fn missing_required_peer_is_installed_and_failed_optional_is_pruned() {
    let root = TempDir::new();
    let dir = root.path().join("peer");
    fs::create_dir(&dir).unwrap();
    fs::write(
        dir.join("package.json"),
        r#"{"dependencies":{"consumer":"1"},"optionalDependencies":{"broken":"1"}}"#,
    )
    .unwrap();
    cli(&dir, &registry(9), &["install"], true);
    assert_eq!(
        fs::read_to_string(dir.join("node_modules/consumer/../leaf/index.js")).unwrap(),
        "module.exports = 11;"
    );
    assert!(!dir.join("node_modules/broken").exists());
}

#[test]
fn large_plan_checks_nested_files_and_recovers_offline() {
    let root = TempDir::new();
    let dir = root.path().join("project");
    let store = root.path().join("store");
    fs::create_dir(&dir).unwrap();
    fs::create_dir(&store).unwrap();
    let names: Vec<_> = (0..1500)
        .map(|i| format!("package/sub/file-{i}.js"))
        .collect();
    let mut entries = vec![("package/package.json", "{}", b'0')];
    entries.extend(names.iter().map(|name| (name.as_str(), "same", b'0')));
    let bytes = archive(&entries);
    let hash = lumen_node::sha512_base64(&bytes);
    fs::write(store.join(format!("{}.tgz", hash.replace('/', "_"))), bytes).unwrap();
    let base = "http://127.0.0.1:1";
    fs::write(dir.join("package.json"), r#"{"dependencies":{"many":"1"}}"#).unwrap();
    fs::write(dir.join("lumen.lock"),format!(r#"{{"roots":{{"dependencies":{{"many":"1"}}}},"pins":{{"many":"1.0.0"}},"packages":{{"many@1.0.0":{{"tarball":"{base}/many.tgz","integrity":"sha512-{hash}","deps":{{}}}}}}}}"#)).unwrap();
    let install = || {
        cli(
            &dir,
            base,
            &["install", "--offline", "--frozen-lockfile"],
            true,
        )
    };
    install();
    let plan = dir.join("node_modules/.lumen/graph/plan");
    assert!(fs::metadata(&plan).unwrap().len() > 64 << 10);
    assert!(install().contains("Already up to date"));
    let nested = dir.join("node_modules/many/sub/file-1400.js");
    fs::remove_file(&nested).unwrap();
    install();
    assert_eq!(fs::read_to_string(nested).unwrap(), "same");
    let mut damaged = fs::read(&plan).unwrap();
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&plan, &damaged).unwrap();
    install();
    assert_ne!(fs::read(plan).unwrap(), damaged);
}

#[test]
fn archive_metadata_nested_fixtures_and_duplicate_paths() {
    for (name, link, kind, contents, success) in [
        ("valid", "package/./index.js", b'0', "ok", true),
        ("conflict", "package/./index.js", b'0', "different", false),
        ("escape", "package/../outside", b'0', "bad", false),
        ("link", "package/path", b'2', "", false),
        (
            "bundled",
            "package/node_modules/foo/index.js",
            b'0',
            "bad",
            false,
        ),
    ] {
        let root = TempDir::new();
        let dir = root.path().join("project");
        fs::create_dir(&dir).unwrap();
        let archive = archive(&[
            ("pax_global_header", "14 comment=ok\n", b'g'),
            ("package/package.json", "{}", b'0'),
            ("package/test/node_modules/fixture/index.js", "test", b'0'),
            ("package/index.js", "ok", b'0'),
            (link, contents, kind),
        ]);
        let hash = lumen_node::sha512_base64(&archive);
        let store = root.path().join("store");
        fs::create_dir(&store).unwrap();
        fs::write(
            store.join(format!("{}.tgz", hash.replace('/', "_"))),
            archive,
        )
        .unwrap();
        fs::write(
            dir.join("package.json"),
            format!(r#"{{"dependencies":{{"{name}":"1"}}}}"#),
        )
        .unwrap();
        let base = "http://127.0.0.1:1";
        fs::write(dir.join("lumen.lock"),format!(r#"{{"roots":{{"dependencies":{{"{name}":"1"}}}},"pins":{{"{name}":"1.0.0"}},"packages":{{"{name}@1.0.0":{{"tarball":"{base}/file.tgz","integrity":"sha512-{hash}","deps":{{}}}}}}}}"#)).unwrap();
        cli(
            &dir,
            base,
            &["install", "--offline", "--frozen-lockfile"],
            success,
        );
        assert_eq!(dir.join("node_modules").exists(), success);
        if success {
            assert_eq!(
                fs::read_to_string(dir.join("node_modules/valid/index.js")).unwrap(),
                "ok"
            );
            assert!(dir
                .join("node_modules/valid/test/node_modules/fixture/index.js")
                .exists());
        }
    }
}

#[test]
fn root_peers_and_optional_requests_remain_separate() {
    let root = TempDir::new();
    let dir = root.path().join("app");
    fs::create_dir(&dir).unwrap();
    let base = registry(4);
    fs::write(dir.join("package.json"),r#"{"peerDependencies":{"leaf":"^1","missing":"*"},"peerDependenciesMeta":{"missing":{"optional":true}},"optionalDependencies":{"native":"1"}}"#).unwrap();
    cli(&dir, &base, &["install"], true);
    assert!(dir.join("node_modules/leaf/package.json").exists());
    assert!(dir.join("node_modules/native/package.json").exists());
    assert!(!dir.join("node_modules/missing").exists());
    cli(&dir, &base, &["remove", "native"], true);
    assert!(!dir.join("node_modules/native").exists());
    assert!(fs::read_to_string(dir.join("package.json"))
        .unwrap()
        .contains("missing"));
    cli(
        &dir,
        &base,
        &["install", "--frozen-lockfile", "--offline"],
        true,
    );
}

#[test]
fn parallel_scoped_alias_links_repair_without_replacing_shared_files() {
    let root = TempDir::new();
    let dir = root.path().join("aliases");
    fs::create_dir(&dir).unwrap();
    let base = registry(2);
    let deps = (0..64)
        .map(|i| format!(r#""@one/alias-{i}":"npm:leaf@2""#))
        .collect::<Vec<_>>()
        .join(",");
    fs::write(
        dir.join("package.json"),
        format!(r#"{{"dependencies":{{{deps}}}}}"#),
    )
    .unwrap();
    let install = |workers: &str, offline: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lumen-cli"));
        cmd.current_dir(&dir)
            .env("LUMEN_REGISTRY", &base)
            .env("LUMEN_STORE_DIR", root.path().join("store"))
            .env("LUMEN_FS_CONCURRENCY", workers)
            .arg("install");
        if offline {
            cmd.args(["--offline", "--frozen-lockfile"]);
        }
        let result = cmd.output().unwrap();
        assert!(result.status.success(), "{result:?}");
    };
    install("4", false);
    let tree = dir.join("node_modules");
    let file = tree.join("@one/alias-0/index.js");
    let inode = fs::metadata(&file).unwrap().ino();
    let lock = fs::read(dir.join("lumen.lock")).unwrap();
    for workers in ["1", "4"] {
        fs::remove_file(tree.join("@one/alias-33")).unwrap();
        install(workers, true);
        for i in 0..64 {
            let alias = tree.join(format!("@one/alias-{i}"));
            assert_eq!(
                fs::read_link(&alias).unwrap(),
                Path::new("../.lumen/graph/leaf@2.0.0/node_modules/leaf")
            );
            let meta = fs::metadata(alias.join("index.js")).unwrap();
            assert_eq!(meta.ino(), inode);
            assert_eq!(meta.nlink(), 2);
            assert_eq!(meta.mode() & 0o7777, 0o444);
        }
        assert_eq!(fs::read(dir.join("lumen.lock")).unwrap(), lock);
    }
}

#[path = "package_manager/bench.rs"]
mod bench;
