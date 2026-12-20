//! Resolve a breadth of the dependency graph at a time so unrelated packages
//! can share a bounded set of persistent connections.
use super::{
    dependencies,
    document::{self, Format, Value},
    validate_name, version, Dependencies, Graph, Package, Result,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    sync::{Arc, Condvar, Mutex},
    thread,
};

fn limit(name: &str, default: usize) -> Result<usize> {
    match env::var(name) {
        Ok(value) => value
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=64).contains(n))
            .ok_or_else(|| format!("{name} must be between 1 and 64").into()),
        Err(_) => Ok(default),
    }
}

pub(super) struct Gate {
    slots: Mutex<usize>,
    ready: Condvar,
}

impl Gate {
    fn new(n: usize) -> Self {
        Self {
            slots: Mutex::new(n),
            ready: Condvar::new(),
        }
    }
    pub fn run<T>(&self, f: impl FnOnce() -> T) -> T {
        let mut slots = self
            .ready
            .wait_while(self.slots.lock().unwrap(), |n| *n == 0)
            .unwrap();
        *slots -= 1;
        drop(slots);
        let result = f();
        *self.slots.lock().unwrap() += 1;
        self.ready.notify_one();
        result
    }
}

pub(super) struct Workers {
    pub network: Gate,
    pub disk: Gate,
    pub jobs: usize,
    pub files: usize,
    pub client: lumen_web::RegistryClient,
}

pub(super) fn parallel<T: Send, U: Send>(
    limit: usize,
    jobs: Vec<T>,
    run: impl Fn(T) -> Result<U> + Sync,
) -> Result<Vec<U>> {
    let count = jobs.len().min(limit);
    if count <= 1 {
        return jobs.into_iter().map(run).collect();
    }
    let jobs = Mutex::new(jobs.into_iter());
    thread::scope(|scope| {
        let workers: Vec<_> = (0..count)
            .map(|_| {
                scope.spawn(|| -> Result<Vec<U>> {
                    let mut results = Vec::new();
                    loop {
                        let Some(job) = jobs.lock().unwrap().next() else {
                            break;
                        };
                        results.push(run(job)?);
                    }
                    Ok(results)
                })
            })
            .collect();
        let mut results = Vec::new();
        for worker in workers {
            results.extend(worker.join().map_err(|_| "package worker failed")??);
        }
        Ok(results)
    })
}

fn endpoint(key: &str, default: &str) -> Result<String> {
    let registry = env::var(key).unwrap_or_else(|_| default.into());
    let base = format!("{}/", registry.trim_end_matches('/'));
    let local = base
        .strip_prefix("http://127.0.0.1:")
        .and_then(|s| s.split_once('/'))
        .is_some_and(|(port, _)| port.parse::<u16>().is_ok());
    if !base.starts_with("https://") && !local {
        return Err(format!("expected HTTPS or loopback for {key}").into());
    }
    Ok(base)
}

pub(super) fn jsr_name(name: &str) -> Result<String> {
    validate_name(name)?;
    let scoped = name
        .strip_prefix('@')
        .ok_or("JSR needs a scoped name such as @std/assert")?;
    Ok(format!("@jsr/{}", scoped.replace('/', "__")))
}

// pnpm uses jsr:^1. npm and Bun encode the same request as an npm alias.
fn request<'a>(name: &str, spec: &'a str) -> Result<(String, &'a str)> {
    if let Some(range) = spec.strip_prefix("jsr:") {
        if let Some((target, range)) = range.rsplit_once('@').filter(|(n, _)| !n.is_empty()) {
            return Ok((jsr_name(target)?, range));
        }
        if range.starts_with('@') {
            return Ok((jsr_name(range)?, "latest"));
        }
        return Ok((jsr_name(name)?, range));
    }
    if let Some(target) = spec.strip_prefix("npm:").filter(|s| s.starts_with("@jsr/")) {
        let (target, range) = target
            .rsplit_once('@')
            .filter(|(n, _)| !n.is_empty())
            .unwrap_or((target, "latest"));
        validate_name(target)?;
        return Ok((target.into(), range));
    }
    Ok((name.into(), spec))
}

// Preserve the local import name while keying the store by registry identity.
pub(super) fn parts<'a>(name: &'a str, pin: &'a str) -> (&'a str, &'a str) {
    if pin.starts_with("@jsr/") {
        if let Some((target, version)) = pin.rsplit_once('@') {
            return (target, version);
        }
    }
    (name, pin)
}

pub(super) fn id(name: &str, pin: &str) -> String {
    let (target, version) = parts(name, pin);
    format!("{target}@{version}")
}

pub(super) struct Registry {
    pub base: String,
    pub jsr: String,
    offline: bool,
    pub workers: Arc<Workers>,
    metadata: BTreeMap<String, Value>,
}

impl Registry {
    pub fn new(offline: bool) -> Result<Self> {
        let cores = thread::available_parallelism().map_or(4, usize::from);
        let jobs = limit("LUMEN_NETWORK_CONCURRENCY", (cores * 2).clamp(8, 32))?;
        let files = limit("LUMEN_FS_CONCURRENCY", cores.min(8))?;
        Ok(Self {
            base: endpoint("LUMEN_REGISTRY", "https://registry.npmjs.org")?,
            jsr: endpoint("LUMEN_JSR_REGISTRY", "https://npm.jsr.io")?,
            offline,
            workers: Arc::new(Workers {
                jobs,
                files,
                network: Gate::new(jobs),
                disk: Gate::new(files),
                client: Default::default(),
            }),
            metadata: BTreeMap::new(),
        })
    }

    fn origin(&self, name: &str) -> &str {
        if name.starts_with("@jsr/") {
            &self.jsr
        } else {
            &self.base
        }
    }

    fn prefetch<'a>(
        &mut self,
        requests: impl Iterator<Item = (&'a String, &'a String)>,
    ) -> Result<()> {
        let mut missing = BTreeSet::new();
        for (name, spec) in requests {
            let (target, _) = request(name, spec)?;
            if !self.metadata.contains_key(&target) {
                missing.insert(target);
            }
        }
        if self.offline && !missing.is_empty() {
            return Err(format!("offline cache miss for {}", missing.first().unwrap()).into());
        }
        let docs = parallel(self.workers.jobs, missing.into_iter().collect(), |name| {
            let url = format!("{}{}", self.origin(&name), name.replace('/', "%2f"));
            let bytes = self.workers.network.run(|| {
                self.workers.client.get(
                    &url,
                    "application/vnd.npm.install-v1+json, application/json",
                )
            })?;
            let doc = document::parse(std::str::from_utf8(&bytes)?, Format::Json)
                .map_err(|e| format!("invalid metadata for {name}: {e}"))?;
            Ok((name, doc))
        })?;
        self.metadata.extend(docs);
        Ok(())
    }

    pub fn latest(&mut self, name: &str) -> Result<String> {
        let name = name.to_owned();
        let range = "latest".to_owned();
        self.prefetch(std::iter::once((&name, &range)))?;
        self.select(&name, &range)
    }

    fn select(&self, name: &str, spec: &str) -> Result<String> {
        let (target, range) = request(name, spec)?;
        let doc = &self.metadata[&target];
        let versions = &doc["versions"];
        let version = if let Some(tag) = doc["dist-tags"].get(range) {
            let version = tag.text()?;
            if versions.get(version).is_none() {
                return Err(format!("missing {name}@{version}").into());
            }
            version
        } else {
            version::highest(versions.entries()?.iter().map(|(k, _)| k.as_str()), range)
                .map_err(|e| format!("resolving {name}@{range}: {e}"))?
        };
        Ok(if name == target {
            version.into()
        } else {
            format!("{target}@{version}")
        })
    }

    fn package(&self, name: &str, version: &str) -> Result<Package> {
        let doc = self
            .metadata
            .get(name)
            .ok_or_else(|| format!("incomplete lockfile for {name}@{version}"))?;
        let record = &doc["versions"][version];
        Ok(Package {
            ranges: dependencies(record, "dependencies")?,
            tarball: record["dist"]["tarball"].text()?.into(),
            integrity: record["dist"]["integrity"].text()?.into(),
            deps: Dependencies::new(),
        })
    }

    pub fn resolve(
        &mut self,
        mut graph: Graph,
        mut old: Graph,
        frozen: bool,
        mut download: impl FnMut(&str, &Package) -> Result<()>,
    ) -> Result<Graph> {
        let mut requested = std::mem::take(&mut graph.pins);
        let mut unlocked = Dependencies::new();
        for (name, range) in graph.roots.iter().flatten() {
            if graph.pins.contains_key(name) || unlocked.contains_key(name) {
                return Err(format!("duplicate dependency {name}").into());
            }
            let pin = requested.remove(name).or_else(|| {
                if old
                    .roots
                    .iter()
                    .any(|section| section.get(name) == Some(range))
                {
                    old.pins.remove(name)
                } else {
                    None
                }
            });
            if let Some(pin) = pin {
                if parts(name, &pin).0 != request(name, range)?.0 {
                    return Err(format!("wrong registry pin for {name}").into());
                }
                graph.pins.insert(name.clone(), pin);
            } else if frozen {
                return Err(format!("missing resolution for {name}").into());
            } else {
                unlocked.insert(name.clone(), range.clone());
            }
        }
        self.prefetch(unlocked.iter())?;
        for (name, range) in unlocked {
            let pin = self.select(&name, &range)?;
            graph.pins.insert(name, pin);
        }
        let mut pending: Vec<_> = graph.pins.clone().into_iter().collect();
        while !pending.is_empty() {
            let mut fresh = Vec::new();
            for (alias, pin) in std::mem::take(&mut pending) {
                let (name, version) = parts(&alias, &pin);
                validate_name(name)?;
                if !version::valid(version) {
                    return Err(format!("invalid version for {name}: {version}").into());
                }
                let id = format!("{name}@{version}");
                if graph.packages.contains_key(&id) {
                    continue;
                }
                let new = !old.packages.contains_key(&id);
                let pkg = match old.packages.remove(&id) {
                    Some(pkg) => {
                        pending.extend(pkg.deps.clone());
                        pkg
                    }
                    None if frozen => return Err(format!("incomplete lockfile for {id}").into()),
                    None => {
                        fresh.push(id.clone());
                        self.package(name, version)?
                    }
                };
                if !pkg.tarball.starts_with(self.origin(name)) {
                    return Err(format!("tarball outside configured registry for {id}").into());
                }
                if new {
                    download(&id, &pkg)?;
                }
                graph.packages.insert(id, pkg);
            }
            self.prefetch(fresh.iter().flat_map(|id| graph.packages[id].ranges.iter()))?;
            for id in fresh {
                let pkg = graph.packages.get_mut(&id).unwrap();
                for (child, range) in &pkg.ranges {
                    pkg.deps.insert(child.clone(), self.select(child, range)?);
                }
                pending.extend(pkg.deps.clone());
            }
        }
        Ok(graph)
    }
}
