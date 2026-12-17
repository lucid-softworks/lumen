//! lumen-cli — run JS on the lumen runtime, node/deno style.
//!
//! Usage:
//!   lumen-cli                          repl when stdin is a terminal, else eval stdin
//!   lumen-cli repl                     repl explicitly (even when piped — for scripting it)
//!   lumen-cli <file.js> [args...]      run a script to loop quiescence
//!   lumen-cli -e '<code>'              evaluate a string
//!   lumen-cli build --compile <entry> [--outfile <path>]
//!   lumen-cli -v | --version           print the version
//!   --tier=interp|bytecode|jit, --tier-threshold=N   select the engine execution tier

mod standalone;

use std::io::{IsTerminal, Read};

use lumen_host::Completion;
use lumen_repl::Repl;
use lumen_runtime::Runtime;

// Match the engine CLI's bounded small-allocation cache. Runtime startup and module
// parsing otherwise pay system malloc/free costs for every short-lived AST/object.
#[cfg(all(
    not(target_arch = "wasm32"),
    not(all(
        target_os = "linux",
        any(
            feature = "mimalloc",
            all(target_arch = "x86_64", feature = "linux-x64-allocator")
        )
    ))
))]
#[global_allocator]
static GLOBAL_ALLOC: lumen_host::ClassAlloc = lumen_host::ClassAlloc;

// This is confined to the Linux CLI; engine and runtime crates keep
// using their embedder's allocator.
#[cfg(all(
    target_os = "linux",
    any(
        feature = "mimalloc",
        all(target_arch = "x86_64", feature = "linux-x64-allocator")
    )
))]
#[global_allocator]
static GLOBAL_ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    match standalone::embedded() {
        Ok(Some(image)) => {
            if let Err(e) = Runtime::new().run_aot(&image) {
                die(1, &format!("Uncaught {e}"));
            }
            return;
        }
        Ok(None) => {}
        Err(e) => die(1, &format!("cannot read launcher: {e}")),
    }
    let mut tier = None;
    let mut threshold = None;
    let mut eval_source = None;
    let mut file = None;
    let mut force_repl = false;

    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if let Some(t) = a.strip_prefix("--tier=") {
            tier = Some(match t {
                "bytecode" => lumen_host::Tier::Bytecode,
                "jit" => lumen_host::Tier::Jit,
                "interp" => lumen_host::Tier::Interp,
                other => die(2, &format!("unknown tier '{other}' (interp|bytecode|jit)")),
            });
        } else if let Some(n) = a.strip_prefix("--tier-threshold=") {
            threshold = n.parse::<u32>().ok();
        } else if a == "-e" || a == "--eval" {
            match args.next() {
                Some(code) => eval_source = Some(code),
                None => die(2, "-e expects code"),
            }
        } else if a == "build" {
            if let Err(e) = standalone::build(args) {
                die(2, &format!("build failed: {e}"));
            }
            return;
        } else if a == "repl" && file.is_none() {
            force_repl = true;
        } else if a == "-h" || a == "--help" {
            println!(
                "usage: lumen-cli [repl | file.js [args...] | -e code] [--tier=interp|bytecode|jit]\n       {}", standalone::USAGE
            );
            return;
        } else if a == "-v" || a == "--version" {
            println!("lumen {}", full_version());
            return;
        } else {
            // First free arg is the script; the rest belong to it (visible via process.argv).
            file = Some(a);
            break;
        }
    }

    let mut runtime = Runtime::with_tier(tier);
    if let Some(n) = threshold {
        runtime.engine().set_tier_threshold(n);
    }

    if let Some(code) = eval_source {
        run_source(&mut runtime, &code);
    } else if let Some(path) = file {
        if !std::path::Path::new(&path).is_file() {
            die(2, &format!("cannot read {path}: not a file"));
        }
        // ESM vs CommonJS like Node: .mjs -> module, .cjs -> commonjs, .js -> the nearest
        // package.json "type". A module runs through the import graph; CJS as `require.main`.
        let result = if is_esm_entry(&path) {
            runtime.run_module(&path)
        } else {
            runtime.run_main(&path)
        };
        if let Err(e) = result {
            die(1, &format!("Uncaught {e}"));
        }
    } else if force_repl || std::io::stdin().is_terminal() {
        println!(
            "lumen {} (.help for help, .exit or Ctrl-D to quit)",
            full_version()
        );
        let stdin = std::io::stdin();
        Repl::new(runtime).run(&mut stdin.lock(), &mut std::io::stdout());
        return;
    } else {
        let mut src = String::new();
        if std::io::stdin().read_to_string(&mut src).is_err() {
            die(2, "cannot read stdin");
        }
        run_source(&mut runtime, &src);
    }
    // All runtime resources and worker threads are cleaned up before final process exit.
    // Cached free allocation blocks can then be reclaimed with the process address space.
    drop(runtime);
    #[cfg(not(target_arch = "wasm32"))]
    lumen_host::ClassAlloc::exit(0);
}

/// Evaluate + loop to quiescence; uncaught top-level throws exit 1 (console output already
/// streamed as the script ran).
fn run_source(runtime: &mut Runtime, src: &str) {
    match runtime.eval(src) {
        Ok(Completion::Value(_)) => {}
        Ok(Completion::Throw { name, message }) => {
            if name.is_empty() {
                die(1, &format!("Uncaught {message}"));
            }
            die(1, &format!("Uncaught {name}: {message}"));
        }
        Err(e) => die(1, &format!("SyntaxError: {} (line {})", e.message, e.line)),
    }
}

/// Node's entry-point module-kind rule: `.mjs` is always ESM, `.cjs` always CommonJS, and
/// `.js` (or anything else) follows the nearest `package.json` `"type": "module"`.
fn is_esm_entry(path: &str) -> bool {
    let p = std::path::Path::new(path);
    match p.extension().and_then(|e| e.to_str()) {
        Some("mjs") => true,
        Some("cjs" | "cts") => false,
        Some("mts") => true,
        // JSX files use ESM imports (`import React …`); run them through the module graph so the
        // runtime's `.jsx` transpile hook applies.
        Some("jsx") => true,
        _ => nearest_package_type_is_module(p),
    }
}

fn nearest_package_type_is_module(file: &std::path::Path) -> bool {
    let mut dir = file.parent();
    while let Some(d) = dir {
        let pkg = d.join("package.json");
        if pkg.is_file() {
            return std::fs::read_to_string(&pkg)
                .ok()
                .and_then(|t| json_type_field(&t))
                .as_deref()
                == Some("module");
        }
        dir = d.parent();
    }
    false
}

/// Minimal scan for `"type": "..."` — the workspace ships no JSON crate.
fn json_type_field(json: &str) -> Option<String> {
    let mut rest = &json[json.find("\"type\"")? + 6..];
    rest = rest
        .trim_start()
        .strip_prefix(':')?
        .trim_start()
        .strip_prefix('"')?;
    rest.find('"').map(|end| rest[..end].to_string())
}

fn die(code: i32, message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(code);
}

/// `0.1.2`, or `0.1.2-nightly (abc1234)` when the build set LUMEN_VERSION_SUFFIX (the nightly
/// workflow passes `-nightly (<short sha>)`).
fn full_version() -> String {
    format!(
        "{}{}",
        env!("CARGO_PKG_VERSION"),
        option_env!("LUMEN_VERSION_SUFFIX").unwrap_or("")
    )
}
