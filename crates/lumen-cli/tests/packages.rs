#![cfg(feature = "aube")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

const CLI: &str = env!("CARGO_BIN_EXE_lumen-cli");

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "lumen packages {}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let project = Self(dir);
        project.write(
            "package.json",
            r#"{
            "name": "app", "version": "1.0.0",
            "dependencies": {"fixture-tool": "file:./dep"},
            "scripts": {
                "build": "fixture-tool",
                "nested": "\"$npm_execpath\" run build",
                "fail": "exit 27"
            }
        }"#,
        );
        fs::create_dir(project.0.join("dep")).unwrap();
        project.write(
            "dep/package.json",
            r#"{
            "name": "fixture-tool", "version": "1.0.0",
            "main": "index.cjs", "bin": {"fixture-tool": "tool.sh"}
        }"#,
        );
        project.write("dep/index.cjs", "module.exports = 42;");
        project.write("dep/tool.sh", "#!/bin/sh\nprintf 'tool=<%s>\\n' \"$@\"\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                project.0.join("dep/tool.sh"),
                fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
        project
    }

    fn write(&self, name: &str, data: &str) {
        fs::write(self.0.join(name), data).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        self.launch(Path::new(CLI), args)
    }

    fn launch(&self, exe: &Path, args: &[&str]) -> Command {
        let mut cmd = Command::new(exe);
        cmd.current_dir(&self.0)
            .args(args)
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("XDG_DATA_HOME", self.0.join("data"))
            .env("XDG_CACHE_HOME", self.0.join("cache"))
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("NO_COLOR", "1")
            .env("CI", "false")
            .env_remove("npm_lifecycle_event");
        cmd
    }

    fn run(&self, args: &[&str]) -> String {
        success(self.command(args).output().unwrap())
    }
}

fn success(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .replace("\r\n", "\n")
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn install_and_manage_a_local_dependency_then_load_it_in_lumen() {
    let dir = Project::new();
    dir.run(&["i", "--offline", "--no-frozen-lockfile"]);
    assert!(dir.0.join("aube-lock.yaml").is_file());
    dir.run(&["pm", "-C", ".", "install", "--offline", "--frozen-lockfile"]);
    assert!(dir.run(&["list", "--json"]).contains("fixture-tool"));
    dir.run(&["remove", "fixture-tool"]);
    assert!(!dir.0.join("node_modules/fixture-tool").exists());
    dir.run(&["add", "file:./dep"]);
    dir.write(
        "app.cjs",
        "console.log(require('fixture-tool'), process.argv.slice(2).join('|'));",
    );
    assert_eq!(
        dir.run(&["app.cjs", "install", "--help"]),
        "42 install|--help\n"
    );
}

#[cfg(unix)]
#[test]
fn scripts_check_dependencies_forward_arguments_and_propagate_exit_status() {
    let dir = Project::new();
    let out = dir.run(&["run", "build", "two words", "--help"]);
    assert!(out.contains("tool=<two words>\ntool=<--help>"), "{out}");
    assert!(dir.0.join("aube-lock.yaml").is_file());
    assert!(dir.run(&["aubr", "nested"]).contains("tool=<>"));
    let failed = dir.command(&["pm", "run", "fail"]).output().unwrap();
    assert_eq!(failed.status.code(), Some(27), "{failed:?}");
}

#[cfg(unix)]
#[test]
fn one_off_tools_use_a_temporary_install_or_the_project_binary() {
    let dir = Project::new();
    let out = dir.run(&["aubx", "-p", "file:./dep", "fixture-tool", "temporary"]);
    assert!(out.contains("tool=<temporary>"), "{out}");
    assert!(!dir.0.join("node_modules").exists());
    assert!(!dir.0.join("aube-lock.yaml").exists());
    dir.run(&["install", "--offline", "--no-frozen-lockfile"]);
    // Aube exec takes its own global flags before the separator.
    for cmd in ["exec", "x"] {
        let out = dir.run(&[cmd, "fixture-tool", "--", "--version"]);
        assert_eq!(out.trim(), "tool=<--version>", "{cmd}");
    }
    for cmd in ["dlx", "aubx"] {
        let out = dir.run(&[cmd, "fixture-tool", "--version"]);
        assert_eq!(out.trim(), "tool=<--version>", "{cmd}");
    }
}

#[test]
fn runtime_and_package_help_and_versions_are_separate() {
    let dir = Project::new();
    assert!(dir.run(&["--version"]).starts_with("lumen "));
    assert!(dir
        .run(&["pm", "--version"])
        .starts_with(aube::embed::AUBE.version));
    assert!(dir.run(&["--help"]).contains("lumen pm"));
    assert!(dir.run(&["pm", "--help"]).contains("publish"));
    assert!(dir.run(&["aube", "usage"]).contains("install"));
    assert!(dir.run(&["build", "--help"]).contains("--compile"));
}

#[cfg(unix)]
#[test]
fn symlinked_aube_commands_select_their_native_entry_points() {
    let dir = Project::new();
    for (name, args) in [
        ("aube", &["exec", "fixture-tool", "linked"][..]),
        ("aubr", &["build", "linked"][..]),
        ("aubx", &["fixture-tool", "linked"][..]),
    ] {
        let link = dir.0.join(name);
        std::os::unix::fs::symlink(CLI, &link).unwrap();
        let out = success(dir.launch(&link, args).output().unwrap());
        assert!(out.contains("tool=<linked>"), "{name}: {out}");
    }
}
