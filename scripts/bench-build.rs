//! rustc --edition 2021 -O scripts/bench-build.rs -o target/bench-build
//! target/bench-build target/release/lumen-cli "$(bun -p process.execPath)"
//! Both arguments should be native executables. Bun is only a comparison tool.
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn measure(dir: &Path, tools: &[PathBuf; 2], entry: &str, expected: &str, compile: bool) {
    let name = if compile { "compile" } else { "build" };
    let mut samples = [Vec::new(), Vec::new()];
    let output = dir.join(if compile { "app.exe" } else { "app.js" });
    for round in 0..13 {
        for index in [round % 2, 1 - round % 2] {
            let mut cmd = Command::new(&tools[index]);
            cmd.current_dir(dir);
            match (index, compile) {
                (0, true) => cmd.arg("compile"),
                (_, true) => cmd.args(["build", "--compile"]),
                _ => cmd.arg("build"),
            };
            cmd.args([entry, "--outfile"]).arg(&output);
            let start = Instant::now();
            let result = cmd.output().unwrap();
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            assert!(result.status.success(), "{cmd:?}: {result:?}");
            assert!(output.metadata().unwrap().len() > 0);
            if round < 2 {
                let mut check = if compile {
                    Command::new(&output)
                } else {
                    let mut run = Command::new(&tools[index]);
                    run.arg(&output);
                    run
                };
                let result = check.current_dir(dir).output().unwrap();
                assert!(result.status.success(), "{check:?}: {result:?}");
                assert_eq!(String::from_utf8(result.stdout).unwrap().trim(), expected);
            } else {
                samples[index].push(elapsed);
            }
            fs::remove_file(&output).unwrap();
        }
    }
    for times in &mut samples {
        times.sort_by(f64::total_cmp);
    }
    println!(
        "{entry:12} {name:7}  Lumen {:7.2} ms  Bun {:7.2} ms",
        samples[0][5], samples[1][5]
    );
}

fn main() {
    let tools: [PathBuf; 2] = std::env::args_os()
        .skip(1)
        .map(|p| fs::canonicalize(p).unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .expect("provide paths to the Lumen and Bun binaries");
    let path = std::env::temp_dir().join(format!("lumen-build-bench-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let dir = Scratch(path);
    let mut app = String::new();
    let mut flat = String::new();
    let mut sum = String::from("console.log(0");
    for i in 0..100 {
        writeln!(app, "import {{value as v{i}}} from './m{i}.ts';").unwrap();
        fs::write(
            dir.0.join(format!("m{i}.ts")),
            format!("export const value: number = {i};"),
        )
        .unwrap();
        write!(sum, " + v{i}").unwrap();
    }
    writeln!(app, "{sum});").unwrap();
    for i in 0..4096 {
        writeln!(flat, "const v{i}: number = {i};").unwrap();
    }
    flat.push_str("console.log(v4095);");
    fs::write(dir.0.join("graph.ts"), app).unwrap();
    fs::write(dir.0.join("flat.ts"), flat).unwrap();
    fs::write(
        dir.0.join("cli.ts"),
        "const n: number = 42; console.log(n);",
    )
    .unwrap();
    fs::write(
        dir.0.join("typed.ts"),
        r#"interface Value { n: number }
export function inc(x: Value): number { return x.n + 1; }"#,
    )
    .unwrap();
    fs::write(
        dir.0.join("view.tsx"),
        r#"/** @jsxRuntime classic */
/** @jsx React.createElement */
import { inc } from "./typed.ts";
const React = {createElement: (tag: string, attrs: unknown, child: number) => child};
console.log(<p>{inc({n:41})}</p>);"#,
    )
    .unwrap();
    // Also build real JavaScript from the runtime, with a small observable
    // use of the exported function so the comparator must retain its body.
    fs::write(
        dir.0.join("punycode.js"),
        concat!(
            "const __builtins = new Map();\n",
            include_str!("../crates/lumen-node/src/js/punycode.js"),
            r#"
console.log(__builtins.get("punycode").toASCII("bücher"));"#
        ),
    )
    .unwrap();
    println!("Median wall time, 2 warmups + 11 samples, alternating order");
    for (entry, expected) in [
        ("cli.ts", "42"),
        ("view.tsx", "42"),
        ("punycode.js", "xn--bcher-kva"),
        ("graph.ts", "4950"),
        ("flat.ts", "4095"),
    ] {
        for compile in [false, true] {
            measure(&dir.0, &tools, entry, expected, compile);
        }
    }
}
