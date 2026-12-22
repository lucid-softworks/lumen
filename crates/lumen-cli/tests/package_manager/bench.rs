//! End-to-end install timings against the same immutable loopback registry.
//! Each tool gets its own home, cache and lockfile. No access to public npm.
use super::{archive, TempDir};
use std::{
    collections::HashMap,
    env, fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Instant,
};

fn dependencies(ids: impl Iterator<Item = usize>) -> String {
    ids.map(|id| format!(r#""fixture-{id}":"1.0.0""#))
        .collect::<Vec<_>>()
        .join(",")
}

fn registry(count: usize, files: usize) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mut responses = HashMap::new();
    for id in 0..count {
        let name = format!("fixture-{id}");
        let children = dependencies((id + 1..(id + 10).min(count)).filter(|_| id % 10 == 0));
        let manifest =
            format!(r#"{{"name":"{name}","version":"1.0.0","dependencies":{{{children}}}}}"#);
        let mut entries = vec![("package/package.json".to_string(), manifest.clone())];
        for n in 1..files {
            entries.push((
                format!("package/lib/f{n}.js"),
                format!("module.exports = '{name}/{n}';\n"),
            ));
        }
        let bytes = archive(
            &entries
                .iter()
                .map(|(p, s)| (p.as_str(), s.as_str(), b'0'))
                .collect::<Vec<_>>(),
        );
        let hash = lumen_node::sha512_base64(&bytes);
        let path = format!("/{name}/-/{name}-1.0.0.tgz");
        let body = format!(
            r#"{{"name":"{name}","dist-tags":{{"latest":"1.0.0"}},"versions":{{"1.0.0":{{{},"dist":{{"tarball":"{base}{path}","integrity":"sha512-{hash}"}}}}}}}}"#,
            &manifest[1..manifest.len() - 1]
        );
        responses.insert(format!("/{name}"), body.into_bytes());
        responses.insert(path, bytes);
    }
    let responses = Arc::new(responses);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let responses = responses.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                loop {
                    line.clear();
                    if !matches!(reader.read_line(&mut line), Ok(n) if n>0) {
                        return;
                    }
                    let Some(data) = line
                        .split_whitespace()
                        .nth(1)
                        .and_then(|path| responses.get(path))
                    else {
                        return;
                    };
                    loop {
                        line.clear();
                        if !matches!(reader.read_line(&mut line), Ok(n) if n>0) {
                            return;
                        }
                        if line == "\r\n" {
                            break;
                        }
                    }
                    let mut packet = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
                        data.len()
                    )
                    .into_bytes();
                    packet.extend(data);
                    if reader.get_mut().write_all(&packet).is_err() {
                        return;
                    }
                }
            });
        }
    });
    base
}

fn verify(root: &Path, count: usize, files: usize) {
    for id in 0..count {
        let name = format!("fixture-{id}");
        let direct = root.join("node_modules").join(&name);
        let dir = if direct.exists() {
            direct
        } else {
            let parent = root
                .join(format!("node_modules/fixture-{}", id / 10 * 10))
                .canonicalize()
                .unwrap();
            parent.parent().unwrap().join(&name)
        };
        assert!(dir.join("package.json").is_file(), "{dir:?}");
        for n in 1..files {
            assert_eq!(
                fs::read_to_string(dir.join(format!("lib/f{n}.js"))).unwrap(),
                format!("module.exports = '{name}/{n}';\n")
            );
        }
    }
}

fn run(binary: &Path, name: &str, base: &str, count: usize, files: usize) -> [f64; 4] {
    let temp = TempDir::new();
    let root = temp.path().join("project");
    fs::create_dir(&root).unwrap();
    let deps = dependencies((0..count).step_by(10));
    fs::write(
        root.join("package.json"),
        format!(r#"{{"name":"fixture","private":true,"dependencies":{{{deps}}}}}"#),
    )
    .unwrap();
    let cache = temp.path().join("cache");
    let mut cmd = Command::new(binary);
    cmd.current_dir(&root)
        .env_clear()
        .env("HOME", temp.path())
        .env("PATH", env::var_os("PATH").unwrap())
        .arg("install");
    if name.starts_with("Bun") {
        if name == "Bun-link" {
            cmd.arg("--backend=hardlink");
        }
        cmd.env("BUN_INSTALL_CACHE_DIR", &cache)
            .arg("--ignore-scripts")
            .arg(format!("--registry={base}"));
    } else {
        cmd.env("LUMEN_STORE_DIR", &cache)
            .env("LUMEN_REGISTRY", base);
    }
    let mut times = [0.; 4];
    for (stage, elapsed) in times.iter_mut().enumerate() {
        if stage == 1 {
            cmd.arg("--frozen-lockfile");
            fs::remove_dir_all(&cache).unwrap();
        }
        if stage == 2 {
            cmd.arg("--offline");
        }
        if stage == 1 || stage == 2 {
            fs::remove_dir_all(root.join("node_modules")).unwrap();
        }
        let start = Instant::now();
        let result = cmd.output().unwrap();
        *elapsed = start.elapsed().as_secs_f64() * 1000.;
        assert!(result.status.success(), "stage {stage} {cmd:?}: {result:?}");
        verify(&root, count, files);
        if name != "Bun" {
            use std::os::unix::fs::MetadataExt;
            let file = root.join("node_modules/fixture-0/lib/f1.js");
            assert!(
                fs::metadata(&file).unwrap().nlink() >= 2,
                "{name} did not hard-link {file:?}"
            );
        }
    }
    times
}

#[test]
#[ignore = "requires release binaries and loopback sockets"]
fn bench_install() {
    let binary = |key| {
        PathBuf::from(env::var_os(key).expect("set LUMEN_BENCH_CLI and BUN_BENCH_CLI"))
            .canonicalize()
            .unwrap()
    };
    let mut tools = vec![("Lumen", binary("LUMEN_BENCH_CLI"))];
    if env::var_os("LUMEN_BENCH_BASE").is_some() {
        tools.insert(0, ("Base", binary("LUMEN_BENCH_BASE")));
    }
    tools.push(("Bun", binary("BUN_BENCH_CLI")));
    tools.push(("Bun-link", binary("BUN_BENCH_CLI")));
    let rounds: usize = env::var("BENCH_ROUNDS")
        .unwrap_or("7".into())
        .parse()
        .unwrap();
    assert!(rounds > 0 && rounds % 2 == 1);
    println!("packages files/pkg tool fresh-ms frozen-ms relink-ms unchanged-ms");
    for (count, files) in [(1, 3), (100, 8), (400, 12)] {
        let base = registry(count, files);
        let mut samples = vec![vec![Vec::<f64>::new(); 4]; tools.len()];
        for round in 0..=rounds {
            for j in 0..tools.len() {
                let i = (round + j) % tools.len();
                let (name, binary) = &tools[i];
                let times = run(binary, name, &base, count, files);
                if round > 0 {
                    for (s, t) in samples[i].iter_mut().zip(times) {
                        s.push(t);
                    }
                }
            }
        }
        for ((name, _), mut columns) in tools.iter().zip(samples) {
            print!("{count:>5} {files:>5} {name:>8}");
            for col in &mut columns {
                col.sort_by(f64::total_cmp);
                print!(" {:9.3}", col[rounds / 2]);
            }
            println!();
        }
    }
}

// Separate filesystem control for cold installs. Prepare names, bytes and
// directories before timing. No child processes, registry, unpacking,
// checksums, indexes, plans or symlinks are included in these numbers.
#[test]
#[ignore = "filesystem microbenchmark"]
fn bench_cold_files() {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let workers = std::thread::available_parallelism().unwrap().get().min(12);
    for (count, files) in [(100, 8), (400, 12)] {
        let mut samples = [Vec::new(), Vec::new()];
        for round in 0..=7 {
            for turn in 0..2 {
                let link = (round + turn) % 2;
                let temp = TempDir::new();
                let store = temp.path();
                for i in 0..64 {
                    fs::create_dir(store.join(i.to_string())).unwrap();
                }
                let mut jobs = vec![Vec::new(); workers];
                for id in 0..count {
                    let dir = store.join(format!("fixture-{id}"));
                    fs::create_dir(&dir).unwrap();
                    for n in 0..files {
                        let data = format!("module.exports = 'fixture-{id}/{n}';\n");
                        let blob = store.join(format!("{}/{id}-{n}", (id * files + n) % 64));
                        jobs[id % workers].push((dir.join(n.to_string()), blob, data));
                    }
                }
                let start = Instant::now();
                std::thread::scope(|scope| {
                    for batch in &jobs {
                        scope.spawn(move || {
                            for (path, blob, data) in batch {
                                let mut out = fs::OpenOptions::new()
                                    .create_new(true)
                                    .write(true)
                                    .mode(0o444)
                                    .open(path)
                                    .unwrap();
                                out.write_all(data.as_bytes()).unwrap();
                                drop(out);
                                if link == 1 {
                                    fs::hard_link(path, blob).unwrap();
                                }
                            }
                        });
                    }
                });
                let ms = start.elapsed().as_secs_f64() * 1000.;
                if round > 0 {
                    samples[link].push(ms);
                }
                for (path, _, _) in jobs.iter().flatten() {
                    assert_eq!(fs::metadata(path).unwrap().nlink(), (link + 1) as u64);
                }
            }
        }
        for col in &mut samples {
            col.sort_by(f64::total_cmp);
        }
        println!(
            "{} files, {workers} workers: write {:.3} ms, write + hard link {:.3} ms",
            count * files,
            samples[0][3],
            samples[1][3]
        );
    }
}
