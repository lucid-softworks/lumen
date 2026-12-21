//! npm registry ranges. Each alternative is an intersection of comparisons.
//! Unqualified ranges exclude prereleases unless a comparator names the same core.
use super::Result;
use std::cmp::Ordering;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Version {
    core: [u64; 3],
    pre: String,
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core
            .cmp(&other.core)
            .then_with(|| self.pre.is_empty().cmp(&other.pre.is_empty()))
            .then_with(|| {
                let mut lhs = self.pre.split('.');
                let mut rhs = other.pre.split('.');
                loop {
                    let (a, b) = match (lhs.next(), rhs.next()) {
                        (Some(a), Some(b)) => (a, b),
                        (a, b) => return a.cmp(&b),
                    };
                    let numeric = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
                    let cmp = match (numeric(a), numeric(b)) {
                        (true, true) => a.len().cmp(&b.len()).then(a.cmp(b)),
                        (false, false) => a.cmp(b),
                        (a, b) => b.cmp(&a),
                    };
                    if cmp != Ordering::Equal {
                        return cmp;
                    }
                }
            })
    }
}
impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn identifiers(s: &str, pre: bool) -> bool {
    s.split('.').all(|part| {
        !part.is_empty()
            && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            && !(pre
                && part.len() > 1
                && part.starts_with('0')
                && part.bytes().all(|c| c.is_ascii_digit()))
    })
}

fn partial(input: &str) -> Option<(Version, usize)> {
    let (input, build) = input
        .split_once('+')
        .map_or((input, None), |(a, b)| (a, Some(b)));
    if build.is_some_and(|s| !identifiers(s, false)) {
        return None;
    }
    let (input, pre) = match input.split_once('-') {
        Some((core, pre)) if identifiers(pre, true) => (core, pre),
        Some(_) => return None,
        None => (input, ""),
    };
    let mut core = [0; 3];
    let mut count = 0;
    for (i, part) in input.split('.').enumerate() {
        if i >= 3 {
            return None;
        }
        if matches!(part, "*" | "x" | "X") {
            continue;
        }
        if count != i
            || !part.bytes().all(|c| c.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return None;
        }
        core[i] = part.parse().ok()?;
        count += 1;
    }
    if count != 3 && (!pre.is_empty() || build.is_some()) {
        return None;
    }
    Some((
        Version {
            core,
            pre: pre.into(),
        },
        count,
    ))
}

fn exact(s: &str) -> Option<Version> {
    partial(s).and_then(|(v, n)| (n == 3).then_some(v))
}
pub fn valid(s: &str) -> bool {
    exact(s).is_some()
}

#[derive(Debug)]
enum Bound {
    AtLeast(Version),
    Above(Version),
    Below(Version),
    AtMost(Version),
    Exact(Version),
}
impl Bound {
    fn accepts(&self, v: &Version, prerelease: &mut bool) -> bool {
        let (bound, ok) = match self {
            Self::AtLeast(b) => (b, v >= b),
            Self::Above(b) => (b, v > b),
            Self::Below(b) => (b, v < b),
            Self::AtMost(b) => (b, v <= b),
            Self::Exact(b) => (b, v == b),
        };
        *prerelease |= !bound.pre.is_empty() && bound.core == v.core;
        ok
    }
}

fn next(mut version: Version, index: usize) -> Result<Version> {
    version.core[index] = version.core[index]
        .checked_add(1)
        .ok_or("version overflow")?;
    version.core[index + 1..].fill(0);
    version.pre.clear();
    Ok(version)
}

fn comparator(op: &str, raw: &str, bounds: &mut Vec<Bound>) -> Result<()> {
    use Bound::*;
    let (v, n) = partial(raw.strip_prefix('v').unwrap_or(raw))
        .ok_or_else(|| format!("invalid version range {raw}"))?;
    if n == 0 {
        if matches!(op, "<" | ">") {
            bounds.push(Below(v));
        }
        return Ok(());
    }
    match op {
        ">=" => bounds.push(AtLeast(v)),
        ">" if n < 3 => bounds.push(AtLeast(next(v, n - 1)?)),
        ">" => bounds.push(Above(v)),
        "<" => bounds.push(Below(v)),
        "<=" if n < 3 => bounds.push(Below(next(v, n - 1)?)),
        "<=" => bounds.push(AtMost(v)),
        "=" | "" if n == 3 => bounds.push(Exact(v)),
        "=" | "" | "~" | "~>" | "^" => {
            let index = match op {
                "^" => v.core[..n].iter().position(|&k| k != 0).unwrap_or(n - 1),
                "~" | "~>" => 1.min(n - 1),
                _ => n - 1,
            };
            bounds.push(AtLeast(v.clone()));
            bounds.push(Below(next(v, index)?));
        }
        _ => return Err("invalid comparator".into()),
    }
    Ok(())
}

fn parse(range: &str) -> Result<Vec<Vec<Bound>>> {
    range
        .split("||")
        .map(|part| {
            let mut bounds = vec![];
            let mut terms = part.split_whitespace();
            if let [low, "-", high] = terms.clone().collect::<Vec<_>>().as_slice() {
                comparator(">=", low, &mut bounds)?;
                comparator("<=", high, &mut bounds)?;
            } else {
                while let Some(term) = terms.next() {
                    let op = [">=", "<=", "~>", ">", "<", "=", "^", "~"]
                        .into_iter()
                        .find(|op| term.starts_with(op))
                        .unwrap_or("");
                    let mut version = &term[op.len()..];
                    if version.is_empty() {
                        version = terms.next().ok_or("missing comparator version")?;
                    }
                    comparator(op, version, &mut bounds)?;
                }
            }
            Ok(bounds)
        })
        .collect()
}

fn satisfies(version: &Version, alternatives: &[Vec<Bound>]) -> bool {
    alternatives.iter().any(|bounds| {
        let mut allowed = version.pre.is_empty();
        bounds.iter().all(|b| b.accepts(version, &mut allowed)) && allowed
    })
}

// Reuse parsed releases across all parents of one registry package. Sort
// newest first, retaining the last spelling when versions compare equal.
pub(super) struct Releases(Vec<(Version, usize)>);

impl Releases {
    pub fn new<'a>(versions: impl Iterator<Item = &'a str>) -> Self {
        let mut releases: Vec<_> = versions
            .enumerate()
            .filter_map(|(i, text)| Some((exact(text)?, i)))
            .collect();
        releases.sort_unstable_by(|a, b| b.cmp(a));
        Self(releases)
    }

    pub fn select(&self, range: &str) -> Result<usize> {
        let alternatives = parse(range)?;
        self.0
            .iter()
            .find(|(v, _)| satisfies(v, &alternatives))
            .map(|(_, i)| *i)
            .ok_or_else(|| format!("no version satisfies {range}").into())
    }
}

pub fn highest<'a>(versions: impl Iterator<Item = &'a str>, range: &str) -> Result<&'a str> {
    let alternatives = parse(range)?;
    versions
        .filter_map(|s| Some((exact(s)?, s)))
        .filter(|(version, _)| satisfies(version, &alternatives))
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, s)| s)
        .ok_or_else(|| format!("no version satisfies {range}").into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_index_matches_scan_including_build_ties() {
        let names = ["invalid", "1.0.0+a", "1.0.0+b", "2.0.0-beta.3", "2.0.1"];
        let index = Releases::new(names.iter().copied());
        for range in ["*", "^1", "^2", "2.0.0-beta.3", "~1 || ^2"] {
            let expected = highest(names.iter().copied(), range).unwrap();
            assert_eq!(names[index.select(range).unwrap()], expected);
        }
        assert!(index.select(">=3").is_err());
    }

    #[test]
    fn npm_ranges() {
        let versions = [
            "0.0.1",
            "0.0.3",
            "0.1.1",
            "0.2.2",
            "1.0.1",
            "1.1.2",
            "2.0.0",
            "2.1.0-rc.2",
            "2.1.0-rc.10",
        ];
        for (range, expected) in [
            ("^0.0.1", "0.0.1"),
            ("^0.0", "0.0.3"),
            ("^0.1", "0.1.1"),
            ("~1.0", "1.0.1"),
            ("1.x", "1.1.2"),
            ("0.1 - 1.0", "1.0.1"),
            (">= 1 <2 || 0.2", "1.1.2"),
            ("*", "2.0.0"),
            ("^2.1.0-rc.1", "2.1.0-rc.10"),
        ] {
            assert_eq!(
                highest(versions.iter().copied(), range).unwrap(),
                expected,
                "{range}"
            );
        }
        assert!(highest(versions.iter().copied(), "file:../x").is_err());
    }
}
