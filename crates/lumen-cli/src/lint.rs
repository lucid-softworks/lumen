//! Native lint command. Only configured JavaScript plugins need a realm.
mod additional;
mod config;
mod constants;
mod defaults;
mod expressions;
mod file_rules;
mod imports;
mod jsx_rules;
mod node;
mod optional;
mod oxc;
mod paths;
mod plugin;
mod promise;
mod report;
mod rules;
mod scan;
mod scope;
mod shorthand;
mod testsuites;
mod typescript;
mod updates;
use rules::{Checks, Rule, RULES};
use std::{
    borrow::Cow,
    fs,
    io::{self, Read, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

pub const USAGE: &str = "lumen-cli lint [--fix] [--format json] [paths...]";
const HELP: &str = "Check JavaScript, TypeScript, JSX and TSX without running the code.
  --rules                  List implemented checks
  --import-plugin          Enable import and export rules
  --react-perf-plugin      Check JSX prop allocations
  --nextjs-plugin          Enable Next.js rules
  --node-plugin            Enable Node rules
  --promise-plugin         Enable Promise rules
  --jest-plugin            Enable Jest rules
  --vitest-plugin          Enable Vitest rules
  --debug files            Print selected files without loading plugins
  --no-error-on-unmatched-pattern  Allow unmatched globs
  --ignore-path FILE       Use an alternate ignore file
  --rule NAME:LEVEL        Set off, warn or error
  -A, -W, -D NAME          Allow, warn or deny a rule or all
  --fix                    Apply supported automatic fixes
  --fix-suggestions        Include supported suggestions
  --fix-dangerously        Include changes that may alter behavior
  --quiet                  Show only errors
  --max-warnings N         Fail above N warnings
  -f, --format FORMAT      text, stylish, unix, github or json
  -c, --config PATH        Read an Oxlint JSON config
  --no-config-lookup       Skip project configuration
  --disable-nested-config  Use the root configuration throughout
  --no-inline-config       Ignore inline rule directives
  --ignore-pattern GLOB    Skip matching files
  --no-ignore              Skip ignore files
  --threads N              Limit parallel file checks
  --stdin-filename FILE    Use FILE when reading stdin with -
  --                       End options
Experimental. Use --rules to check available coverage.";
type Result<T> = std::result::Result<T, String>;
#[derive(Clone, Default)]
struct Options {
    plugin: plugin::Config,
    native: config::Native,
    suggest: bool,
    dangerous: bool,
    fix: bool,
    json: bool,
    format: String,
    allow_empty: bool,
    quiet: bool,
    silent: bool,
    no_inline: bool,
    no_ignore: bool,
    max: Option<usize>,
    threads: usize,
    parallel_parse: bool,
    stdin: String,
    ignore: Vec<String>,
    levels: Vec<Option<u8>>,
    extra_plugins: Vec<String>,
}
#[derive(Debug)]
struct Finding {
    secondary: Vec<Range<usize>>,
    rule: Option<Cow<'static, str>>,
    level: u8,
    range: Range<usize>,
    message: Cow<'static, str>,
    fix: Option<(Range<usize>, String)>,
}
struct Report {
    path: PathBuf,
    src: String,
    findings: Vec<Finding>,
}
fn severity(value: &str) -> Result<u8> {
    match value.trim().trim_matches(['"', '\'']) {
        "off" | "allow" | "0" => Ok(0),
        "warn" | "warning" | "1" => Ok(1),
        "deny" | "error" | "2" => Ok(2),
        _ => Err(format!("invalid severity {value}")),
    }
}
fn number(s: &str) -> Result<usize> {
    s.parse()
        .map_err(|_| format!("expected a nonnegative integer, got {s}"))
}
pub fn run(mut args: impl Iterator<Item = String>) -> Result<u8> {
    let mut opt = Options {
        levels: vec![None; RULES.len()],
        stdin: "stdin.js".into(),
        ..Options::default()
    };
    let mut config = None;
    let mut lookup = true;
    let mut nested = true;
    let mut rules = Vec::new();
    let mut paths = Vec::new();
    let mut list = false;
    let mut debug_files = false;
    let mut ignore_files = Vec::new();
    while let Some(arg) = args.next() {
        let (key, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(a, b)| (a, Some(b)));
        let mut value = || {
            inline
                .map(String::from)
                .or_else(|| args.next())
                .ok_or_else(|| format!("{key} needs a value"))
        };
        match key {
            "-h" | "--help" => {
                println!("{USAGE}\n{HELP}");
                return Ok(0);
            }
            "--" => {
                paths.extend(args);
                break;
            }
            "--rules" => list = true,
            "--debug" => {
                if value()? != "files" {
                    return Err("only --debug files is supported".into());
                }
                debug_files = true;
            }
            "--ignore-path" => ignore_files.push(PathBuf::from(value()?)),
            "--no-error-on-unmatched-pattern" => opt.allow_empty = true,
            "--disable-unicorn-plugin" => rules.push(("unicorn/*".into(), 0)),
            "--disable-typescript-plugin" => rules.push(("typescript/*".into(), 0)),
            "--disable-oxc-plugin" => rules.push(("oxc/*".into(), 0)),
            "--react-plugin" => opt.extra_plugins.push("react".into()),
            "--promise-plugin" => opt.extra_plugins.push("promise".into()),
            "--import-plugin" => opt.extra_plugins.push("import".into()),
            "--react-perf-plugin" => opt.extra_plugins.push("react_perf".into()),
            "--nextjs-plugin" => opt.extra_plugins.push("nextjs".into()),
            "--node-plugin" => opt.extra_plugins.push("node".into()),
            "--vitest-plugin" => opt.extra_plugins.push("vitest".into()),
            "--jest-plugin" => opt.extra_plugins.push("jest".into()),
            "--fix" | "--fix-suggestions" | "--fix-dangerously" => {
                opt.fix = true;
                opt.suggest |= key != "--fix";
                opt.dangerous |= key == "--fix-dangerously";
            }
            "--quiet" => opt.quiet = true,
            "--silent" => opt.silent = true,
            "--no-inline-config" => opt.no_inline = true,
            "--no-config-lookup" => lookup = false,
            "--disable-nested-config" => nested = false,
            "--no-ignore" => opt.no_ignore = true,
            "--ignore-pattern" => opt.ignore.push(value()?),
            "--stdin" => paths.push("-".into()),
            "--stdin-filename" => opt.stdin = value()?,
            "--threads" | "--concurrency" => opt.threads = number(&value()?)?,
            "--max-warnings" => opt.max = Some(number(&value()?)?),
            "--deny-warnings" => opt.max = Some(0),
            "-f" | "--format" => {
                opt.format = value()?;
                opt.json = match opt.format.as_str() {
                    "json" => true,
                    "stylish" | "text" | "default" | "unix" | "github" => false,
                    x => return Err(format!("unsupported format '{x}'")),
                }
            }
            "-c" | "--config" => config = Some(PathBuf::from(value()?)),
            "-W" | "-A" | "-D" | "--warn" | "--allow" | "--deny" => rules.push((
                value()?,
                match key {
                    "-W" | "--warn" => 1,
                    "-D" | "--deny" => 2,
                    _ => 0,
                },
            )),
            "--rule" => {
                let pair = value()?;
                let (name, v) = pair
                    .split_once(':')
                    .or_else(|| pair.split_once('='))
                    .ok_or("expected --rule NAME:LEVEL")?;
                rules.push((name.to_owned(), severity(v)?))
            }
            _ if key.starts_with('-') && key != "-" => {
                return Err(format!("unknown option '{key}'"))
            }
            _ => paths.push(arg),
        }
    }
    if list && opt.json {
        println!("{}", report::catalog());
        return Ok(0);
    }
    if list {
        let mut names: Vec<_> = RULES
            .iter()
            .map(|(_, n, ..)| {
                if n.contains('/') {
                    n.to_string()
                } else {
                    format!("eslint/{n}")
                }
            })
            .collect();
        names.sort_unstable();
        println!("{}", names.join("\n"));
        return Ok(0);
    }
    let initial = (lookup && nested && config.is_none()).then(|| opt.clone());
    if lookup && config.is_none() {
        let p = PathBuf::from(".oxlintrc.json");
        if p.is_file() {
            config = Some(p)
        }
    }
    let mut layers = Vec::new();
    if let Some(p) = config {
        opt.configure(&p, &mut layers, &mut vec![])?
    }
    if opt.no_ignore {
        opt.ignore.clear()
    } else {
        for path in ignore_files {
            let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            opt.ignore.extend(
                text.lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.starts_with('#'))
                    .map(str::to_owned),
            )
        }
    }
    let mut results = Vec::new();
    let mut threads = 1;
    if paths.iter().any(|p| p == "-") {
        if paths.len() != 1 || opt.fix {
            return Err("stdin requires a single input and does not support --fix".into());
        }
        let mut src = String::new();
        io::stdin()
            .read_to_string(&mut src)
            .map_err(|e| e.to_string())?;
        let path = PathBuf::from(&opt.stdin);
        let (effective, _) = config::groups(vec![path.clone()], &layers, &opt, &rules)?
            .pop()
            .unwrap();
        let mut plugin = plugin::Host::start(&effective.plugin)?;
        results.push(check(&path, src, &effective, plugin.as_mut())?);
        opt = effective;
    } else {
        if paths.is_empty() {
            paths.push(".".into())
        }
        let files = paths::discover(paths, &opt)?;
        let batches = config::projects(files, &opt, &layers, initial.as_ref(), &rules)?;
        if debug_files {
            let mut files: Vec<_> = batches.iter().flat_map(|(_, batch)| batch).collect();
            files.sort_unstable();
            let mut out = io::stdout().lock();
            for p in files {
                writeln!(out, "{}", p.display()).map_err(|e| e.to_string())?
            }
            return Ok(0);
        }
        for (mut effective, files) in batches {
            threads = threads.max(process(files, &mut effective, &mut results)?);
        }
        opt.cli(&rules)?;
        results.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    }
    let mut warnings = 0;
    let mut errors = 0;
    for file in &results {
        for d in &file.findings {
            if d.level == 2 {
                errors += 1
            } else {
                warnings += 1
            }
        }
    }
    if !opt.silent {
        let text = report::format(&results, &opt, threads, errors, warnings);
        io::stdout()
            .lock()
            .write_all(text.as_bytes())
            .map_err(|e| e.to_string())?;
    }
    Ok(u8::from(
        errors > 0 || opt.max.is_some_and(|n| warnings > n),
    ))
}
fn error(offset: usize, message: impl Into<Cow<'static, str>>) -> Vec<Finding> {
    vec![Finding {
        rule: None,
        secondary: Vec::new(),
        range: offset..offset,
        level: 2,
        message: message.into(),
        fix: None,
    }]
}
fn analyze(
    src: &str,
    ext: &str,
    opt: &Options,
    path: &Path,
    plugin: Option<&mut plugin::Host>,
) -> Result<Vec<Finding>> {
    let f = match scan::scan(src, ext) {
        Ok(f) => f,
        Err((pos, msg)) => return Ok(error(pos, msg)),
    };
    let mut checks = Checks {
        path,
        f: &f,
        opts: opt,
        out: Vec::new(),
        disabled: Vec::new(),
    };
    let mut native = || {
        checks.directives()?;
        checks.visit();
        checks.bindings()
    };
    if !f.ts && !f.jsx {
        let module = ext == "mjs"
            || ext != "cjs"
                && f.t.iter().enumerate().any(|(i, _)| {
                    matches!(f.at(i), "export" | "import" | "await") && !f.property(i)
                });
        // File-level concurrency leaves cores idle for a single large input.
        // Overlap independent native checks with parsing. Keep all diagnostics
        // private until the parser succeeds, including before invoking plugins.
        let parallel = opt.parallel_parse && src.len() >= 128 * 1024;
        let syntax = if parallel {
            std::thread::scope(|scope| -> Result<_> {
                let parser = std::thread::Builder::new()
                    .stack_size(16 << 20)
                    .spawn_scoped(scope, || lumen_host::check_syntax(src, module))
                    .map_err(|e| e.to_string())?;
                native()?;
                parser.join().map_err(|_| "syntax worker failed".into())
            })?
        } else {
            lumen_host::check_syntax(src, module)
        };
        if let Err(e) = syntax {
            let offset = if e.at_eof {
                src.len()
            } else {
                src.match_indices('\n')
                    .take(e.line.saturating_sub(1) as usize)
                    .last()
                    .map_or(0, |(i, _)| i + 1)
            };
            return Ok(error(offset, e.message));
        }
        if !parallel {
            native()?
        }
    } else {
        for (i, t) in f.t.iter().enumerate() {
            if t.kind == scan::Kind::Op
                && f.at(i) == "="
                && matches!(f.at(i + 1), ";" | ")" | "}" | "," | "")
                || t.kind == scan::Kind::Name
                    && matches!(f.at(i), "let" | "var" | "const")
                    && f.at(i + 1) == "="
                    && !f.property(i)
            {
                return Ok(error(t.end, "Expected expression"));
            }
        }
        native()?;
    }
    if let Some(host) = plugin {
        host.run(&mut checks, path)?
    }
    checks.out.sort_by_key(|d| d.range.start);
    Ok(checks.out)
}
fn check(
    path: &Path,
    mut src: String,
    opt: &Options,
    mut plugin: Option<&mut plugin::Host>,
) -> Result<Report> {
    let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("js");
    let mut findings = analyze(&src, ext, opt, path, plugin.as_deref_mut())?;
    if opt.fix && findings.iter().any(|d| d.fix.is_some()) {
        // A lint run applies one batch of edits. Touching edits conflict.
        // Retain original positions for diagnostics that could not be fixed.
        let mut edits: Vec<_> = findings
            .iter()
            .enumerate()
            .filter_map(|(id, d)| d.fix.as_ref().map(|(r, text)| (r, text, id)))
            .collect();
        edits.sort_by_key(|(r, _, _)| (r.start, r.end));
        let mut applied = vec![false; findings.len()];
        let mut next = String::with_capacity(src.len());
        let mut cursor = None;
        for (range, text, id) in edits {
            if cursor.is_some_and(|end| range.start <= end) {
                continue;
            }
            next.push_str(&src[cursor.unwrap_or(0)..range.start]);
            next.push_str(text);
            applied[id] = true;
            cursor = Some(range.end);
        }
        let pos = cursor.unwrap_or(0);
        next.push_str(&src[pos..]);
        let updated = analyze(&next, ext, opt, path, plugin)?;
        if updated.iter().any(|d| d.rule.is_none()) {
            return Err(format!(
                "{}: fix would introduce a syntax error",
                path.display()
            ));
        }
        if fs::read_to_string(path).map_err(|e| e.to_string())? != src {
            return Err(format!("{} changed during lint", path.display()));
        }
        fs::write(path, &next).map_err(|e| format!("{}: {e}", path.display()))?;
        findings = findings
            .into_iter()
            .zip(applied)
            .filter_map(|(d, fixed)| (!fixed).then_some(d))
            .collect();
    }
    if findings.is_empty() {
        src = String::new()
    }
    Ok(Report {
        path: path.to_owned(),
        src,
        findings,
    })
}

fn process(files: Vec<PathBuf>, opt: &mut Options, results: &mut Vec<Report>) -> Result<usize> {
    let mut plugin = plugin::Host::start(&opt.plugin)?;
    let threads;
    let cpus = std::thread::available_parallelism().map_or(1, usize::from);
    if let Some(host) = plugin.as_mut() {
        threads = 1;
        for path in &files {
            let src = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            results.push(check(path, src, opt, Some(host))?)
        }
    } else {
        threads = files.len().clamp(
            1,
            if opt.threads == 0 {
                cpus.min(32)
            } else {
                opt.threads.min(128)
            },
        );
        opt.parallel_parse = files.len() == 1 && opt.threads != 1 && cpus > 1;
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| -> Result<()> {
            let mut workers = Vec::new();
            for _ in 0..threads {
                workers.push(
                    std::thread::Builder::new()
                        .stack_size(16 << 20)
                        .spawn_scoped(scope, || {
                            let mut batch = Vec::new();
                            while let Some(path) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                                batch.push(
                                    fs::read_to_string(path)
                                        .map_err(|e| format!("{}: {e}", path.display()))
                                        .and_then(|src| check(path, src, opt, None)),
                                )
                            }
                            batch
                        })
                        .map_err(|e| e.to_string())?,
                )
            }
            for worker in workers {
                for file in worker.join().map_err(|_| "lint worker failed")? {
                    results.push(file?)
                }
            }
            Ok(())
        })?;
    }
    Ok(threads)
}
