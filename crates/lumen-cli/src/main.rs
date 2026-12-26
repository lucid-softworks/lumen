//! lumen-cli — run JS on the lumen runtime, node/deno style.
//!
//! Usage:
//!   lumen-cli                          repl when stdin is a terminal, else eval stdin
//!   lumen-cli repl                     repl explicitly (even when piped — for scripting it)
//!   lumen-cli <file.js> [args...]      run a script to loop quiescence
//!   lumen-cli -e '<code>'              evaluate a string
//!   lumen-cli lint [options] [paths...]
//!   lumen-cli build --compile <entry> [--outfile <path>]
//!   lumen-cli -v | --version           print the version
//!   --tier=interp|bytecode|jit, --tier-threshold=N   select the engine execution tier

mod lint;
mod pm;
mod standalone;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod title;

use std::io::{IsTerminal, Read};
use std::process::ExitCode;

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

// glibc passes argc/argv to ELF initializers before Rust allocates its
// main-thread state. Short-lived package commands don't need mimalloc's
// eager arena commit. Leave the JS runtime and explicit user options alone.
#[cfg(all(
    target_os = "linux",
    target_env = "gnu",
    any(
        feature = "mimalloc",
        all(target_arch = "x86_64", feature = "linux-x64-allocator")
    )
))]
#[used]
#[link_section = ".init_array.00101"]
static CLI_ALLOCATOR_OPTIONS: unsafe extern "C" fn(i32, *const *const std::ffi::c_char) = {
    unsafe extern "C" fn configure(argc: i32, argv: *const *const std::ffi::c_char) {
        extern "C" {
            fn mi_option_set_default(option: std::ffi::c_int, value: std::ffi::c_long);
        }
        // SAFETY: glibc supplies argc valid C strings. The option number
        // comes from mi_option_arena_eager_commit in the pinned mimalloc v3.
        if argc > 1 {
            let arg = unsafe { std::ffi::CStr::from_ptr(*argv.add(1)) }.to_bytes();
            if matches!(
                arg,
                b"install"
                    | b"i"
                    | b"add"
                    | b"remove"
                    | b"rm"
                    | b"-v"
                    | b"--version"
                    | b"-h"
                    | b"--help"
            ) {
                unsafe { mi_option_set_default(4, 0) };
            }
        }
    }
    configure
};

// A small serial workload with short handoffs between JavaScript and native
// workers can benefit from sharing one CPU's caches. Opt in before starting
// any workers so the kernel applies the same mask to every new thread.
#[cfg(target_os = "linux")]
fn pin_current_cpu() -> std::io::Result<()> {
    use std::os::raw::c_int;
    extern "C" {
        fn sched_getcpu() -> c_int;
        fn sched_setaffinity(pid: c_int, size: usize, mask: *const usize) -> c_int;
    }
    // SAFETY: sched_getcpu has no pointer arguments.
    let cpu = unsafe { sched_getcpu() };
    if cpu < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let cpu = cpu as usize;
    let bits = usize::BITS as usize;
    let mut mask = vec![0usize; cpu / bits + 1];
    mask[cpu / bits] = 1 << (cpu % bits);
    // SAFETY: pid zero selects this thread. The kernel reads exactly the
    // supplied number of bytes from a live array of native unsigned words.
    if unsafe { sched_setaffinity(0, std::mem::size_of_val(&mask[..]), mask.as_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn start_runtime(tier: Option<lumen_host::Tier>) -> Runtime {
    Runtime::try_with_tier(tier)
        .unwrap_or_else(|e| die(1, &format!("cannot start runtime worker pool: {e}")))
}

fn main() -> ExitCode {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    title::prepare();
    #[cfg(target_os = "linux")]
    if std::env::var("LUMEN_CPU_AFFINITY").as_deref() == Ok("current") {
        if let Err(e) = pin_current_cpu() {
            die(1, &format!("cannot pin Lumen to the current CPU: {e}"));
        }
    }
    match standalone::embedded() {
        Ok(Some(image)) => {
            let mut runtime = start_runtime(None);
            runtime.throw_unhandled_rejections();
            #[cfg(all(target_os = "linux", target_env = "gnu"))]
            title::install(runtime.engine());
            if let Err(e) = runtime.run_aot(&image) {
                return report_error(1, format!("Uncaught {e}"));
            }
            return finish_runtime(runtime);
        }
        Ok(None) => {}
        Err(e) => die(1, &format!("cannot read launcher: {e}")),
    }
    let mut tier = None;
    let mut threshold = None;
    let mut eval_source = None;
    let mut file = None;
    let mut force_repl = false;
    let mut options = lumen_runtime::DenoOptions::default();

    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if eval_source.is_none() && a.starts_with("--allow-env=") {
            for key in a["--allow-env=".len()..].split(',') {
                if key.is_empty() || key.contains('=') {
                    die(2, "expected a nonempty environment variable name");
                }
                options.env.push(key.to_owned());
            }
        } else if eval_source.is_none() && a.starts_with("--allow-read=") {
            for path in a["--allow-read=".len()..].split(',') {
                options.read.push(
                    std::fs::canonicalize(path).unwrap_or_else(|e| {
                        die(2, &format!("invalid --allow-read path {path}: {e}"))
                    }),
                );
            }
        } else if let Some(t) = a.strip_prefix("--tier=") {
            tier = Some(match t {
                "bytecode" => lumen_host::Tier::Bytecode,
                "jit" => lumen_host::Tier::Jit,
                "interp" => lumen_host::Tier::Interp,
                other => die(2, &format!("unknown tier '{other}' (interp|bytecode|jit)")),
            });
        } else if let Some(n) = a.strip_prefix("--tier-threshold=") {
            threshold = Some(n.parse::<u32>().unwrap_or_else(|_| {
                die(
                    2,
                    &format!(
                        "invalid --tier-threshold '{n}' (expected an unsigned 32-bit integer)"
                    ),
                )
            }));
        } else if a == "--test-update-snapshots" && eval_source.is_none() {
            // process::install_data_props exposes this flag to node:test through execArgv.
            continue;
        } else if a == "-e" || a == "--eval" {
            match args.next() {
                Some(code) => eval_source = Some(code),
                None => die(2, "-e expects code"),
            }
        } else if matches!(a.as_str(), "install" | "i" | "add" | "remove" | "rm")
            && eval_source.is_none()
        {
            if let Err(error) = pm::run(&a, args) {
                die(1, &format!("{a} failed: {error}"));
            }
            return ExitCode::SUCCESS;
        } else if a == "lint" && eval_source.is_none() {
            return match lint::run(args) {
                Ok(code) => ExitCode::from(code),
                Err(message) => die(2, &format!("lint: {message}")),
            };
        } else if a == "build" {
            if let Err(e) = standalone::build(args) {
                die(2, &format!("build failed: {e}"));
            }
            return ExitCode::SUCCESS;
        } else if a == "repl" && file.is_none() {
            force_repl = true;
        } else if a == "-h" || a == "--help" {
            println!(
                "usage: lumen-cli [--allow-env=KEY,...] [--allow-read=PATH,...] [repl | file.js [args...] | -e code] [--tier=interp|bytecode|jit] [--test-update-snapshots]\n       {}\n       {}\n       {}", standalone::USAGE, lint::USAGE, pm::USAGE
            );
            return ExitCode::SUCCESS;
        } else if a == "-v" || a == "--version" {
            println!("lumen {}", full_version());
            return ExitCode::SUCCESS;
        } else {
            // First free arg is the script; the rest belong to it (visible via process.argv).
            file = Some(a);
            break;
        }
    }

    if eval_source.is_some() {
        // For eval the first positional argument belongs to the program.
        options.args.extend(file.take());
    }
    options.args.extend(args);
    if eval_source.is_some() {
        if let Some(index) = options.args.iter().position(|a| a == "--") {
            options.args.remove(index);
        }
    }
    lumen_runtime::configure_deno(options);
    let mut runtime = start_runtime(tier);
    if eval_source.is_some() || file.is_some() || (!force_repl && !std::io::stdin().is_terminal()) {
        runtime.throw_unhandled_rejections();
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    title::install(runtime.engine());
    if let Some(n) = threshold {
        runtime.engine().set_tier_threshold(n);
    }

    // A piped /dev/stdin has no regular file for the module loader to
    // reopen. Use the same reader as implicit stdin, leaving redirects alone.
    #[cfg(unix)]
    if file.as_deref() == Some("/dev/stdin") {
        use std::os::unix::fs::FileTypeExt;
        if std::fs::metadata("/dev/stdin").is_ok_and(|m| m.file_type().is_fifo()) {
            file = None;
        }
    }
    let result = if let Some(code) = eval_source {
        run_source(&mut runtime, &code)
    } else if let Some(path) = file {
        if !std::path::Path::new(&path).is_file() {
            return report_error(2, format!("cannot read {path}: not a file"));
        }
        // ESM vs CommonJS like Node: .mjs -> module, .cjs -> commonjs, .js -> the nearest
        // package.json "type". A module runs through the import graph; CJS as `require.main`.
        runtime.engine().enable_file_diagnostics();
        let result = if is_esm_entry(&path) {
            runtime.run_module(&path)
        } else {
            runtime.run_main(&path)
        };
        result.map_err(|e| format!("Uncaught {e}"))
    } else if force_repl || std::io::stdin().is_terminal() {
        println!(
            "lumen {} (.help for help, .exit or Ctrl-D to quit)",
            full_version()
        );
        let stdin = std::io::stdin();
        Repl::new(runtime).run(&mut stdin.lock(), &mut std::io::stdout());
        return ExitCode::SUCCESS;
    } else {
        let mut src = String::new();
        if std::io::stdin().read_to_string(&mut src).is_err() {
            return report_error(2, "cannot read stdin");
        }
        run_source(&mut runtime, &src)
    };
    if let Err(message) = result {
        return report_error(1, message);
    }
    finish_runtime(runtime)
}

fn finish_runtime(mut runtime: Runtime) -> ExitCode {
    let code = match runtime.emit_process_exit() {
        Ok(code) => code,
        Err(error) => return report_error(1, format!("Uncaught {error}")),
    };
    // All runtime resources and worker threads are cleaned up before final process exit.
    // Cached free allocation blocks can then be reclaimed with the process address space.
    drop(runtime);
    #[cfg(not(target_arch = "wasm32"))]
    lumen_host::ClassAlloc::exit(code);
    #[cfg(target_arch = "wasm32")]
    ExitCode::from(code as u8)
}

/// Evaluate + loop to quiescence; uncaught top-level throws exit 1 (console output already
/// streamed as the script ran).
fn run_source(runtime: &mut Runtime, src: &str) -> Result<(), String> {
    match runtime.eval(src) {
        Ok(Completion::Value(_)) => Ok(()),
        Ok(Completion::Throw { name, message }) if name.is_empty() => {
            Err(format!("Uncaught {message}"))
        }
        Ok(Completion::Throw { name, message }) => Err(format!("Uncaught {name}: {message}")),
        Err(e) => Err(format!("SyntaxError: {} (line {})", e.message, e.line)),
    }
}

// Return through main so a live Runtime drops after the diagnostic is written.
fn report_error(code: u8, message: impl std::fmt::Display) -> ExitCode {
    eprintln!("{message}");
    ExitCode::from(code)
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
        // Bare and relative entries must also see package scopes above the current directory.
        _ => p
            .canonicalize()
            .is_ok_and(|entry| lumen_runtime::file_is_esm(&entry)),
    }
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
