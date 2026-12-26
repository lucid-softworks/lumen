use super::{rules::RULES, Options, Report};
use crate::pm::document::quote;
use std::fmt::Write;

struct Lines {
    starts: Vec<usize>,
}
impl Lines {
    fn new(src: &str) -> Self {
        let mut starts = vec![0];
        for (i, c) in src.char_indices() {
            if matches!(c, '\n' | '\u{2028}' | '\u{2029}')
                || c == '\r' && !src[i + 1..].starts_with('\n')
            {
                starts.push(i + c.len_utf8())
            }
        }
        Self { starts }
    }
    fn loc(&self, pos: usize) -> (usize, usize) {
        let line = self.starts.partition_point(|&start| start <= pos);
        (line, pos - self.starts[line - 1] + 1)
    }
}
/// Rule discovery lists only checks implemented by this binary. In particular,
/// callers must be able to detect unsupported rules before running a project.
pub(super) fn catalog() -> String {
    let mut list = Vec::new();
    for (rule, key, default, _) in RULES {
        let (scope, value) = key.split_once('/').unwrap_or(("eslint", key));
        let recommended = *default != 0;
        let mut row = String::new();
        write!(row,r#"{{"scope":"{scope}","value":"{value}","category":"{}","type_aware":false,"fix":"{}","default":{recommended},"recommended":{recommended}"#,rule.category(),rule.fix_kind()).unwrap();
        if *key != "no-extra-semi" {
            write!(
                row,
                r#","docs_url":"https://oxc.rs/docs/guide/usage/linter/rules/{scope}/{value}.html""#
            )
            .unwrap()
        }
        row.push('}');
        list.push(row);
    }
    list.sort_unstable();
    format!("[{}]", list.join(","))
}

fn escape(text: &str, property: bool) -> String {
    let s = text
        .replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A");
    if property {
        s.replace(':', "%3A").replace(',', "%2C")
    } else {
        s
    }
}
fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

pub(super) fn format(
    files: &[Report],
    opt: &Options,
    threads: usize,
    errors: usize,
    warnings: usize,
) -> String {
    let mut out = String::new();
    if opt.json {
        out.push_str("{\"diagnostics\":[")
    }
    let mut count = 0;
    for file in files {
        let path = file.path.to_string_lossy();
        let loc = Lines::new(&file.src);
        let mut header = false;
        for d in &file.findings {
            if opt.quiet && d.level == 1 {
                continue;
            }
            let (line, column) = loc.loc(d.range.start);
            let name = d.rule.as_deref().unwrap_or("syntax");
            let severity = if d.level == 2 { "error" } else { "warning" };
            let (scope, short) = name.rsplit_once('/').unwrap_or(("eslint", name));
            let scope = match scope {
                "nextjs" => "next",
                "react_perf" => "react-perf",
                _ => scope,
            };
            if opt.json {
                if count > 0 {
                    out.push(',')
                }
                out.push_str("{\"message\":");
                quote(&mut out, &d.message);
                out.push_str(",\"code\":");
                quote(&mut out, &format!("{scope}({short})"));
                write!(out, ",\"severity\":\"{severity}\",\"filename\":").unwrap();
                quote(&mut out, &path);
                out.push_str(",\"labels\":[");
                for (idx, range) in std::iter::once(&d.range).chain(&d.secondary).enumerate() {
                    if idx != 0 {
                        out.push(',')
                    }
                    let (line, column) = loc.loc(range.start);
                    write!(out,"{{\"span\":{{\"offset\":{},\"length\":{},\"line\":{line},\"column\":{column}}}}}",range.start,range.len()).unwrap();
                }
                out.push_str("]}");
            } else if matches!(opt.format.as_str(), "github" | "stylish" | "unix") {
                let code = format!("{scope}({short})");
                match opt.format.as_str() {
                    "github" => {
                        let (last, end) = loc.loc(d.range.end);
                        let message =
                            escape(&format!("{path}:{line}:{column}: {}", d.message), false);
                        writeln!(out,"::{severity} file={},line={line},endLine={last},col={column},endColumn={end},title={}::{message}",escape(&path,true),escape(&code,true)).unwrap()
                    }
                    "unix" => {
                        let kind = if d.level == 2 { "Error" } else { "Warning" };
                        writeln!(out, "{path}:{line}:{column}: {} [{kind}/{code}]", d.message)
                            .unwrap()
                    }
                    _ => {
                        if !header {
                            let full = std::path::absolute(&file.path)
                                .unwrap_or_else(|_| file.path.clone());
                            writeln!(out, "\n{}", full.display()).unwrap();
                            header = true
                        }
                        let location = format!("{line}:{column}");
                        writeln!(out, "  {location:<5}  {severity}  {}  {code}", d.message).unwrap()
                    }
                }
            } else {
                writeln!(
                    out,
                    "{path}:{line}:{column}: {severity}: {}  {name}",
                    d.message
                )
                .unwrap()
            }
            count += 1
        }
    }
    let total = files.len();
    let enabled = RULES
        .iter()
        .filter(|(r, _, default, _)| opt.levels[*r as usize].unwrap_or(*default) != 0)
        .count()
        + opt.plugin.enabled();
    if opt.json {
        writeln!(out,"],\"number_of_files\":{total},\"number_of_rules\":{enabled},\"threads_count\":{threads}}}").unwrap()
    } else if opt.format == "unix" {
        if count > 0 {
            writeln!(out, "\n{count} problem{}", plural(count)).unwrap()
        }
    } else if opt.format == "stylish" {
        if count > 0 {
            writeln!(
                out,
                "\n✖ {count} problem{} ({errors} error{}, {warnings} warning{})",
                plural(count),
                plural(errors),
                plural(warnings)
            )
            .unwrap()
        }
    } else if opt.format == "github" {
        writeln!(
            out,
            "\nFound {warnings} warning{} and {errors} error{}.",
            plural(warnings),
            plural(errors)
        )
        .unwrap()
    } else {
        writeln!(
            out,
            "Linted {total} files, {errors} errors, {warnings} warnings"
        )
        .unwrap()
    }
    out
}
