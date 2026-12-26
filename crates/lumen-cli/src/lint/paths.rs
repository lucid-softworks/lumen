use super::{Options, Result};
use std::{
    fs,
    path::{Path, PathBuf},
};

// Match a path component with '*' and '?' without regex compilation.
fn component(pattern: &str, text: &str) -> bool {
    let (a, b) = (pattern.as_bytes(), text.as_bytes());
    let (mut i, mut j, mut star, mut retry) = (0, 0, None, 0);
    while j < b.len() {
        if a.get(i) == Some(&b'*') {
            i += 1;
            star = Some(i);
            retry = j
        } else if a.get(i).is_some_and(|c| *c == b'?' || *c == b[j]) {
            i += 1;
            j += 1
        } else if let Some(after) = star {
            retry += 1;
            j = retry;
            i = after
        } else {
            return false;
        }
    }
    a[i..].iter().all(|c| *c == b'*')
}
pub(super) fn matches(pattern: &str, text: &str) -> bool {
    if let Some((prefix, rest)) = pattern.split_once('{') {
        if let Some((alts, end)) = rest.split_once('}') {
            if !end.contains('{') {
                return alts
                    .split(',')
                    .any(|alt| matches(&format!("{prefix}{alt}{end}"), text));
            }
        }
    }
    if !pattern.contains('/') {
        return component(pattern, text.rsplit('/').next().unwrap());
    }
    let a: Vec<_> = pattern.split('/').collect();
    let b: Vec<_> = text.split('/').collect();
    let (mut i, mut j, mut star, mut retry) = (0, 0, None, 0);
    while j < b.len() {
        if a.get(i) == Some(&"**") {
            i += 1;
            star = Some(i);
            retry = j
        } else if a.get(i).is_some_and(|p| component(p, b[j])) {
            i += 1;
            j += 1
        } else if let Some(after) = star {
            retry += 1;
            j = retry;
            i = after
        } else {
            return false;
        }
    }
    a[i..].iter().all(|p| *p == "**")
}
struct Walk<'a> {
    opt: &'a Options,
    found: Vec<PathBuf>,
    ignore: Vec<(PathBuf, String)>,
}
impl Walk<'_> {
    fn skip(&self, path: &Path, dir: bool) -> bool {
        if dir
            && matches!(
                path.file_name().and_then(|s| s.to_str()),
                Some("node_modules" | ".git" | ".hg" | ".svn")
            )
        {
            return true;
        }
        let mut skip = false;
        for (root, pattern) in &self.ignore {
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let neg = pattern.starts_with('!');
            let pattern = pattern.trim_start_matches('!');
            if !dir && pattern.ends_with('/') {
                continue;
            }
            let rel = rel.to_string_lossy().replace('\\', "/");
            let rel = rel.trim_start_matches("./");
            if pattern.starts_with('/') && !pattern[1..].contains('/') && rel.contains('/') {
                continue;
            }
            if matches(pattern.trim_matches('/'), rel) {
                skip = !neg
            }
        }
        skip
    }
    fn load_ignores(&mut self, path: &Path) -> Result<()> {
        if !self.opt.no_ignore {
            for name in [".gitignore", ".eslintignore"] {
                let p = path.join(name);
                match fs::read_to_string(&p) {
                    Ok(src) => self.ignore.extend(
                        src.lines()
                            .map(str::trim)
                            .filter(|s| !s.is_empty() && !s.starts_with('#'))
                            .map(|s| (path.to_owned(), s.to_string())),
                    ),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(format!("{}: {e}", p.display())),
                }
            }
        }
        Ok(())
    }
    // A subdirectory argument still inherits ignore files up to the project root.
    fn parents(&mut self, path: &Path) -> Result<bool> {
        if path.is_absolute() {
            return Ok(true);
        }
        for ancestor in path
            .ancestors()
            .skip(1)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            if self.skip(ancestor, true) {
                return Ok(false);
            }
            self.load_ignores(ancestor)?;
        }
        Ok(true)
    }
    fn walk(&mut self, path: &Path, pattern: Option<&str>) -> Result<()> {
        let start = self.ignore.len();
        self.load_ignores(path)?;
        for item in fs::read_dir(path).map_err(|e| format!("{}: {e}", path.display()))? {
            let entry = item.map_err(|e| e.to_string())?;
            let ty = entry.file_type().map_err(|e| e.to_string())?;
            let file = entry.path();
            if ty.is_symlink() || self.skip(&file, ty.is_dir()) {
                continue;
            }
            if ty.is_dir() {
                self.walk(&file, pattern)?
            } else if ty.is_file()
                && matches!(
                    file.extension().and_then(|s| s.to_str()),
                    Some("js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts")
                )
                && pattern.is_none_or(|p| {
                    matches(
                        p,
                        file.to_string_lossy()
                            .replace('\\', "/")
                            .trim_start_matches("./"),
                    )
                })
            {
                self.found.push(file)
            }
        }
        self.ignore.truncate(start);
        Ok(())
    }
}
pub(super) fn discover(args: Vec<String>, opt: &Options) -> Result<Vec<PathBuf>> {
    let mut walk = Walk {
        opt,
        found: Vec::new(),
        ignore: opt
            .ignore
            .iter()
            .map(|x| (PathBuf::new(), x.clone()))
            .collect(),
    };
    for arg in args {
        walk.ignore.truncate(opt.ignore.len());
        let path = Path::new(&arg);
        let path = path
            .strip_prefix(".")
            .ok()
            .filter(|v| !v.as_os_str().is_empty())
            .unwrap_or(path);
        if arg.contains(['*', '?']) {
            let first = arg.find(['*', '?']).unwrap();
            let root =
                arg[..first]
                    .rsplit_once('/')
                    .map_or(".", |(s, _)| if s.is_empty() { "/" } else { s });
            let n = walk.found.len();
            let root = Path::new(root);
            if opt.allow_empty && !root.exists() {
                continue;
            }
            if !walk.parents(root)? || walk.skip(root, true) {
                continue;
            }
            walk.walk(root, Some(arg.trim_start_matches("./")))?;
            if n == walk.found.len() && !opt.allow_empty {
                return Err(format!("no matches for '{arg}'"));
            }
        } else {
            let ty = match fs::symlink_metadata(path) {
                Err(e) if opt.allow_empty && e.kind() == std::io::ErrorKind::NotFound => continue,
                result => result.map_err(|e| format!("{arg}: {e}"))?,
            };
            if !walk.parents(path)? || walk.skip(path, ty.is_dir()) {
                continue;
            }
            if ty.is_dir() {
                walk.walk(path, None)?
            } else if ty.is_file() {
                walk.found.push(path.to_owned())
            } else {
                return Err(format!("expected a regular file or directory: {arg}"));
            }
        }
    }
    for p in &mut walk.found {
        if let Ok(rel) = p.strip_prefix(".") {
            *p = rel.to_owned()
        }
    }
    walk.found.sort_unstable();
    walk.found.dedup();
    Ok(walk.found)
}
