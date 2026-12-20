//! Dispatch package commands before starting any JavaScript runtime threads.
use aube::embed::{Host, AUBE, CLI_TRAMPOLINE_ARG};
use std::env;
use std::io::{self, Write};
use std::path::Path;
use std::process::{self, Command};

// A distinct program name makes npm_execpath re-enter through Aube's shim.
// Keep the upstream version, lockfiles, settings, store and Node selection.
static HOST: Host = Host {
    name: "lumen",
    display_name: "Lumen (Aube)",
    self_update_enabled: false,
    ..AUBE
};

pub const HELP: &str = "
Packages (Aube):
  lumen install | add | remove | update [args...]
  lumen run <script> [args...]    run a package.json script (aubr)
  lumen exec <tool> [args...]     run an installed command (x)
  lumen dlx <tool> [args...]      run a local tool or fetch it (aubx)
  lumen pm [args...]              full Aube CLI, including global flags (pm --help)";

pub fn dispatch() {
    let mut args = env::args_os();
    let program = args.next().unwrap_or_default();
    let stem = Path::new(&program).file_stem().and_then(|s| s.to_str());
    // Links named after Aube's applets use its native argv[0] dispatch.
    if matches!(stem, Some("aubr" | "aubx")) {
        process::exit(aube::cli_main(&HOST));
    }
    // On Windows, 'activate' creates hard links instead of shell shims.
    #[cfg(windows)]
    if matches!(
        stem,
        Some("node" | "npm" | "npx" | "pnpm" | "pnpx" | "yarn" | "yarnpkg")
    ) {
        process::exit(aube::cli_main(&HOST));
    }

    let first = args.next();
    let word = first.as_deref().and_then(|s| s.to_str());
    if stem != Some("aube") {
        match word {
            Some("pm" | "aube") => forward(None),
            Some("aubr") => forward(Some("run")),
            Some("aubx") => forward(Some("dlx")),
            // Lifecycle scripts and activated shims call back into this executable.
            Some(CLI_TRAMPOLINE_ARG | "__aube-shim" | "__complete_word__" | "usage") => {}
            Some("build" | "repl") | None => return,
            Some(name) if is_package_command(name) => {}
            _ => return,
        }
    }

    // The standalone Aube binary handles spec generation outside cli_main.
    if word == Some("usage")
        || (word == Some(CLI_TRAMPOLINE_ARG) && args.next().as_deref() == Some("usage".as_ref()))
    {
        if let Err(e) = io::stdout().write_all(aube::usage_kdl_for(HOST.name).as_bytes()) {
            if e.kind() != io::ErrorKind::BrokenPipe {
                super::die(1, &format!("cannot write package command spec: {e}"));
            }
        }
        process::exit(0);
    }
    process::exit(aube::cli_main(&HOST));
}

fn is_package_command(name: &str) -> bool {
    aube::command()
        .subcommands
        .iter()
        .any(|cmd| cmd.name == name || cmd.aliases.contains(&name))
}

// cli_main reads the real OS argv. For prefixed commands and shortcuts, replace
// argv[1] with Aube's trampoline, keeping all remaining arguments intact.
fn forward(command: Option<&str>) -> ! {
    let exe = env::current_exe().unwrap_or_else(|e| super::die(1, &e.to_string()));
    let mut child = Command::new(exe);
    child
        .arg(CLI_TRAMPOLINE_ARG)
        .args(command)
        .args(env::args_os().skip(2));
    #[cfg(unix)]
    let error = {
        use std::os::unix::process::CommandExt;
        child.exec()
    };
    #[cfg(not(unix))]
    let error = match child.status() {
        Ok(status) => process::exit(status.code().unwrap_or(1)),
        Err(error) => error,
    };
    super::die(1, &format!("cannot start package manager: {error}"))
}
