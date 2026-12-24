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
        for d in &file.findings {
            if opt.quiet && d.level == 1 {
                continue;
            }
            let (line, column) = loc.loc(d.range.start);
            let name = d.rule.as_deref().unwrap_or("syntax");
            let severity = if d.level == 2 { "error" } else { "warning" };
            if opt.json {
                if count > 0 {
                    out.push(',')
                }
                out.push_str("{\"message\":");
                quote(&mut out, &d.message);
                let (plugin, short) = name.rsplit_once('/').unwrap_or(("eslint", name));
                out.push_str(",\"code\":");
                quote(&mut out, &format!("{plugin}({short})"));
                write!(out, ",\"severity\":\"{severity}\",\"filename\":").unwrap();
                quote(&mut out, &path);
                out.push_str(",\"labels\":[");
                for (idx, range) in std::iter::once(&d.range)
                    .chain(d.secondary.as_ref())
                    .enumerate()
                {
                    if idx != 0 {
                        out.push(',')
                    }
                    let (line, column) = loc.loc(range.start);
                    write!(out,"{{\"span\":{{\"offset\":{},\"length\":{},\"line\":{line},\"column\":{column}}}}}",range.start,range.len()).unwrap();
                }
                out.push_str("]}");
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
    } else {
        writeln!(
            out,
            "Linted {total} files, {errors} errors, {warnings} warnings"
        )
        .unwrap()
    }
    out
}
