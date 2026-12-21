//! Resolve edges as metadata arrives. Requests for one package share a fetch,
//! including when different parents require different versions.
use super::{
    dependencies,
    document::{Metadata, Value},
    extras::{self, Extras},
    validate_name, version, Dependencies, Graph, Package, Result,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    env,
    sync::{mpsc, Arc, Condvar, Mutex},
    thread,
};

// Leave room for the root requests and cap speculative work even when
// the user raises the network limit for large downloads.
fn preconnect_count(roots: usize, jobs: usize) -> usize {
    if roots < 2 {
        return 0;
    }
    jobs.saturating_sub(roots).min(28)
}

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
    pub helpers: super::pool::Pool,
    slots: Mutex<Slots>,
    ready: Condvar,
    priority_ready: Condvar,
}

struct Slots {
    active: usize,
    limit: usize,
    tuning: Option<Tuning>,
    priority_waiters: usize,
    backlog: usize,
    congested: bool,
}

// Compare full windows of completions, not individual slow requests. Only
// reduce concurrency when higher latency buys no additional throughput.
struct Tuning {
    ceiling: usize,
    started: std::time::Instant,
    elapsed: std::time::Duration,
    samples: usize,
    previous: Option<(f64, f64)>,
}

impl Tuning {
    fn observe(&mut self, limit: usize, latency: std::time::Duration) -> usize {
        self.samples += 1;
        self.elapsed += latency;
        if self.samples < limit {
            return limit;
        }
        let mean = self.elapsed.as_secs_f64() / self.samples as f64;
        let rate = self.samples as f64 / self.started.elapsed().as_secs_f64().max(1e-6);
        self.started = std::time::Instant::now();
        self.elapsed = Default::default();
        self.samples = 0;
        let Some((prior, throughput)) = self.previous.replace((mean, rate)) else {
            return limit;
        };
        if mean > prior * 1.35 && rate < throughput * 1.05 {
            (limit - limit / 5).max(self.ceiling / 2)
        } else if mean < prior * 1.1 && rate >= throughput * 0.9 {
            (limit + 4).min(self.ceiling)
        } else {
            limit
        }
    }
}

pub(super) struct Spare<'a>(&'a Gate);
impl Drop for Spare<'_> {
    fn drop(&mut self) {
        let mut slots = self.0.slots.lock().unwrap();
        slots.active -= 1;
        self.0.ready.notify_one();
    }
}

impl Gate {
    // Never wait for a second disk slot while holding the first. When
    // many archives are ready, let them use the whole budget instead.
    pub fn spare(&self) -> Option<Spare<'_>> {
        let mut slots = self.slots.lock().unwrap();
        if slots.active >= slots.limit || slots.priority_waiters > 0 {
            return None;
        }
        slots.active += 1;
        Some(Spare(self))
    }

    fn new(n: usize) -> Self {
        Self {
            helpers: super::pool::Pool::new((n / 2).min(6)),
            slots: Mutex::new(Slots {
                active: 0,
                limit: n,
                tuning: None,
                priority_waiters: 0,
                backlog: 0,
                congested: false,
            }),
            ready: Condvar::new(),
            priority_ready: Condvar::new(),
        }
    }
    pub fn adapt(&self, ceiling: usize) {
        let mut slots = self.slots.lock().unwrap();
        slots.limit = ceiling;
        slots.tuning = Some(Tuning {
            ceiling,
            started: std::time::Instant::now(),
            elapsed: Default::default(),
            samples: 0,
            previous: None,
        });
    }
    // Restrict new archive starts when an entire pool of extraction
    // jobs is waiting. Priority metadata and in-flight bodies keep moving.
    pub fn backlog(&self, queued: bool, files: usize) {
        let mut s = self.slots.lock().unwrap();
        if s.tuning.is_none() {
            return;
        }
        if queued {
            s.backlog += 1;
        } else {
            s.backlog -= 1;
        }
        if s.backlog >= files {
            s.congested = true;
        } else if s.congested && s.backlog <= files / 2 {
            s.congested = false;
            self.ready.notify_all();
        }
    }
    pub fn run<T>(&self, f: impl FnOnce() -> T) -> T {
        self.schedule(false, f)
    }

    // A metadata request can unblock many more downloads. Let it claim
    // the next free connection ahead of a queued archive.
    fn schedule<T>(&self, priority: bool, f: impl FnOnce() -> T) -> T {
        let mut slots = self.slots.lock().unwrap();
        if priority {
            slots.priority_waiters += 1;
        }
        let ready = if priority {
            &self.priority_ready
        } else {
            &self.ready
        };
        let mut slots = ready
            .wait_while(slots, |s| {
                s.active >= s.limit
                    || (!priority
                        && (s.priority_waiters != 0
                            || (s.congested && s.active >= s.limit.div_ceil(2))))
            })
            .unwrap();
        if priority {
            slots.priority_waiters -= 1;
        }
        slots.active += 1;
        let started = slots.tuning.as_ref().map(|_| std::time::Instant::now());
        drop(slots);
        let result = f();
        self.release(started);
        result
    }

    pub fn draining(&self) -> bool {
        self.slots.lock().unwrap().active <= 6
    }
    pub fn archive(self: &Arc<Self>) -> Option<Transfer> {
        let mut s = self.slots.lock().unwrap();
        if s.priority_waiters != 0
            || s.active >= s.limit
            || (s.congested && s.active >= s.limit.div_ceil(2))
        {
            return None;
        }
        s.active += 1;
        Some(Transfer(
            self.clone(),
            s.tuning.as_ref().map(|_| std::time::Instant::now()),
        ))
    }
    fn release(&self, started: Option<std::time::Instant>) {
        let mut slots = self.slots.lock().unwrap();
        slots.active -= 1;
        let limit = slots.limit;
        if let (Some(start), Some(tuning)) = (started, &mut slots.tuning) {
            slots.limit = tuning.observe(limit, start.elapsed());
        }
        if slots.limit > limit {
            self.priority_ready.notify_all();
            self.ready.notify_all();
        } else if slots.active < slots.limit {
            if slots.priority_waiters != 0 {
                self.priority_ready.notify_one();
            }
            if slots.priority_waiters < slots.limit - slots.active {
                self.ready.notify_one();
            }
        }
    }
}

pub(super) struct Transfer(Arc<Gate>, Option<std::time::Instant>);
impl Drop for Transfer {
    fn drop(&mut self) {
        self.0.release(self.1);
    }
}

pub(super) struct Workers {
    pub network: Arc<Gate>,
    pub disk: Gate,
    pub blobs: std::sync::OnceLock<Arc<super::store::Blobs>>,
    pub jobs: usize,
    automatic_jobs: bool,
    pub files: usize,
    pub client: lumen_web::RegistryClient,
}

impl Workers {
    pub fn tune_network(&self, jobs: usize) {
        if self.automatic_jobs && jobs >= 8 {
            self.network.adapt(jobs);
        }
    }

    // Ramp up CPU workers as the graph grows. Small installs should not
    // immediately create a full extraction pool for a handful of archives.
    pub fn extractors(&self, scheduled: usize) -> usize {
        self.files.min(2 + scheduled.div_ceil(8))
    }

    pub fn archive_jobs(&self, frozen: bool, packages: usize) -> usize {
        if frozen && self.automatic_jobs {
            // Amortize handshakes across several archives on smaller graphs.
            // Keep enough parallelism for short installs and the full budget
            // when resolving new packages or processing large lockfiles.
            self.jobs.min((packages.div_ceil(6)).max(40))
        } else {
            self.jobs
        }
    }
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
    if let Some(target) = spec.strip_prefix("npm:") {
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
    pin.rsplit_once('@').unwrap_or((name, pin))
}

pub(super) fn id(name: &str, pin: &str) -> String {
    let (target, version) = parts(name, pin);
    format!("{target}@{version}")
}

type Lookup = (String, String, Option<String>);
#[derive(Default)]
struct Lookups {
    pending: Mutex<LookupState>,
    wake: Condvar,
}
#[derive(Default)]
struct LookupState {
    queue: std::collections::BinaryHeap<(usize, std::cmp::Reverse<usize>, String)>,
    jobs: BTreeMap<String, (usize, usize, String, Option<String>)>,
    sequence: usize,
    done: bool,
}
struct Close<'a>(&'a Lookups);
impl Drop for Close<'_> {
    fn drop(&mut self) {
        self.0.pending.lock().unwrap().done = true;
        self.0.wake.notify_all();
    }
}
impl Lookups {
    fn send(&self, target: String, url: String, range: Option<String>, score: usize) {
        let mut s = self.pending.lock().unwrap();
        s.sequence += 1;
        let seq = s.sequence;
        s.jobs.insert(target.clone(), (score, seq, url, range));
        s.queue.push((score, std::cmp::Reverse(seq), target));
        self.wake.notify_one();
    }
    fn promote(&self, target: &str, score: usize) {
        let mut s = self.pending.lock().unwrap();
        if let Some((old, seq, _, _)) = s.jobs.get_mut(target) {
            *old = (*old).max(score) + 32;
            let priority = (*old, std::cmp::Reverse(*seq), target.to_owned());
            s.queue.push(priority);
        }
    }
    fn next(&self) -> Option<Lookup> {
        let mut s = self.pending.lock().unwrap();
        while !s.done {
            while let Some((_, seq, target)) = s.queue.pop() {
                // Ignore entries superseded by a promotion or a retry.
                if s.jobs.get(&target).is_some_and(|j| j.1 == seq.0) {
                    let (_, _, url, range) = s.jobs.remove(&target).unwrap();
                    return Some((target, url, range));
                }
            }
            s = self.wake.wait(s).unwrap();
        }
        None
    }
}

pub(super) struct Registry {
    pub base: String,
    pub jsr: String,
    pub offline: bool,
    pub workers: Arc<Workers>,
    metadata: BTreeMap<String, Metadata>,
}

impl Registry {
    pub fn new(offline: bool) -> Result<Self> {
        let cores = thread::available_parallelism().map_or(4, usize::from);
        let jobs = limit("LUMEN_NETWORK_CONCURRENCY", (cores * 4).clamp(8, 64))?;
        let files = limit("LUMEN_FS_CONCURRENCY", cores.min(12))?;
        Ok(Self {
            base: endpoint("LUMEN_REGISTRY", "https://registry.npmjs.org")?,
            jsr: endpoint("LUMEN_JSR_REGISTRY", "https://npm.jsr.io")?,
            offline,
            workers: Arc::new(Workers {
                jobs,
                automatic_jobs: env::var_os("LUMEN_NETWORK_CONCURRENCY").is_none(),
                files,
                network: Arc::new(Gate::new(jobs)),
                disk: Gate::new(files),
                blobs: Default::default(),
                client: if env::var("LUMEN_HTTP2").as_deref() == Ok("0") {
                    Default::default()
                } else {
                    lumen_web::RegistryClient::multiplexed(
                        jobs,
                        env::var_os("LUMEN_NETWORK_CONCURRENCY").is_none(),
                    )
                },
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

    fn fetch(
        workers: &Workers,
        url: &str,
        mut range: Option<&str>,
        mut hint: impl FnMut(Vec<String>),
    ) -> Result<Metadata> {
        let mut index = super::document::Indexer::default();
        let bytes = workers.network.schedule(true, || {
            workers.client.get_progress(
                url,
                "application/vnd.npm.install-v1+json, application/json",
                |prefix| {
                    index.progress(prefix);
                    if let Some(record) = range.and_then(|r| index.hint(prefix, r)) {
                        range = None;
                        if let Ok(deps) = dependencies(&record, "dependencies") {
                            let names = deps
                                .into_iter()
                                .filter(|(n, _)| record["optionalDependencies"].get(n).is_none())
                                .filter_map(|(n, r)| request(&n, &r).ok().map(|(name, _)| name))
                                .filter(|n| !n.starts_with("@jsr/"))
                                .take(8)
                                .collect::<Vec<_>>();
                            if !names.is_empty() {
                                hint(names);
                            }
                        }
                    }
                },
            )
        })?;
        index
            .finish(String::from_utf8(bytes)?)
            .map_err(|e| format!("invalid metadata for {url}: {e}").into())
    }

    pub fn prefetch_latest(&mut self, names: impl Iterator<Item = String>) -> Result<()> {
        let mut missing = BTreeSet::new();
        for target in names {
            if !self.metadata.contains_key(&target) {
                missing.insert(target);
            }
        }
        if self.offline && !missing.is_empty() {
            return Err(format!("offline cache miss for {}", missing.first().unwrap()).into());
        }
        let docs = parallel(self.workers.jobs, missing.into_iter().collect(), |name| {
            let url = format!("{}{}", self.origin(&name), name.replace('/', "%2f"));
            let doc = Self::fetch(&self.workers, &url, None, |_| {})?;
            Ok((name, doc))
        })?;
        self.metadata.extend(docs);
        Ok(())
    }

    pub fn latest(&mut self, name: &str) -> Result<String> {
        self.select(name, "latest")
    }

    fn select(&self, name: &str, spec: &str) -> Result<String> {
        let (target, range) = request(name, spec)?;
        let doc = self
            .metadata
            .get(&target)
            .ok_or("missing package metadata")?;
        let versions = &doc.versions;
        let version = if let Some(tag) = doc.tags.get(range) {
            let version = tag.text()?;
            if !versions.iter().any(|(v, _)| v == version) {
                return Err(format!("missing {name}@{version}").into());
            }
            version
        } else {
            doc.highest(range)
                .map_err(|e| format!("resolving {name}@{range}: {e}"))?
        };
        Ok(if name == target {
            version.into()
        } else {
            format!("{target}@{version}")
        })
    }

    fn package(&self, name: &str, version: &str) -> Result<(Package, usize)> {
        let doc = self
            .metadata
            .get(name)
            .ok_or_else(|| format!("incomplete lockfile for {name}@{version}"))?;
        let record = &doc.record(version)?;
        let extras = Extras::read(record)?;
        let mut ranges = dependencies(record, "dependencies")?;
        ranges.retain(|name, _| !extras.optional.contains_key(name));
        let number = |field: &str| match &record["dist"][field] {
            Value::Literal(v) => v.parse::<usize>().unwrap_or_default(),
            _ => 0,
        };
        let cost = number("unpackedSize").saturating_add(number("fileCount").saturating_mul(4096));
        Ok((
            Package {
                extras,
                ranges,
                tarball: record["dist"]["tarball"].text()?.into(),
                integrity: record["dist"]["integrity"].text()?.into(),
                deps: Dependencies::new(),
            },
            cost,
        ))
    }

    pub fn resolve(
        &mut self,
        mut graph: Graph,
        mut old: Graph,
        frozen: bool,
        mut download: impl FnMut(&str, &Package, bool, usize) -> Result<()>,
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
            } else if graph.roots[2].contains_key(name) && old.roots[2].get(name) == Some(range) {
                continue;
            } else if frozen {
                return Err(format!("missing resolution for {name}").into());
            } else {
                unlocked.insert(name.clone(), range.clone());
            }
        }
        // Start platform binaries early, then spread the first requests
        // across roots. A root with many dependencies shouldn't monopolize
        // the first batch of connections. This only ranks work, never adds
        // edges or bypasses reachability and registry checks.
        let mut ranks = BTreeMap::new();
        let mut weight = BTreeMap::<String, usize>::new();
        if frozen && !self.offline && old.packages.len() > self.workers.jobs {
            for (name, pin) in &graph.pins {
                let root = id(name, pin);
                if let Some(pkg) = old.packages.get(&root) {
                    for (index, (name, pin)) in pkg.deps.iter().enumerate() {
                        let rank = ranks.entry(id(name, pin)).or_insert(index + 2);
                        *rank = (*rank).min(index + 2);
                    }
                }
                ranks.insert(root, 1);
            }
            // Estimate critical work from incoming edges and the next
            // two dependency layers, without recursively walking cycles.
            for (parent, pkg) in &old.packages {
                for (name, pin) in &pkg.deps {
                    let child = id(name, pin);
                    *weight.entry(parent.clone()).or_default() +=
                        2 + old.packages.get(&child).map_or(0, |p| p.deps.len());
                    *weight.entry(child).or_default() += 4;
                }
                for name in pkg.extras.optional.keys() {
                    if let Some(pin) = pkg.deps.get(name) {
                        ranks.insert(id(name, pin), 0);
                    }
                }
            }
        }
        let mut deferred = Vec::new();
        let speculate = !frozen && !self.offline && old.packages.is_empty();
        let mut probed = BTreeSet::new();
        enum Edge {
            Probe(String),
            Locked(String, String),
            Range {
                parent: Option<String>,
                name: String,
                range: String,
            },
        }
        let mut pending: VecDeque<_> = graph
            .pins
            .iter()
            .map(|(n, v)| Edge::Locked(n.clone(), v.clone()))
            .collect();
        pending.extend(unlocked.into_iter().map(|(name, range)| Edge::Range {
            parent: None,
            name,
            range,
        }));
        let mut peers = Vec::<(String, String, String, bool)>::new();
        let mut selections = BTreeMap::<(String, String), String>::new();
        let mut waiting = BTreeMap::<String, Vec<Edge>>::new();
        let workers = Arc::clone(&self.workers);
        enum Event {
            Hint(Vec<String>),
            Complete(String, Result<Metadata>),
        }
        let mut hints_left = 32usize;
        let jobs = Lookups::default();
        let mut depths = BTreeMap::<String, usize>::new();
        let mut required_peers = BTreeSet::new();
        let (completed, responses) = mpsc::channel();
        thread::scope(|scope| -> Result<()> {
            // Drop the sender before scoped workers are joined, including on error.
            let _close = Close(&jobs);
            let mut threads = 0;
            let mut first_batch = true;
            loop {
                let Some(edge) = pending.pop_front() else {
                    if waiting.is_empty() {
                        if peers.is_empty() {
                            break;
                        }
                        // Resolve peers after ordinary edges, so all compatible
                        // root and transitive providers are known regardless of
                        // registry response order.
                        let mut providers = BTreeMap::<&str, Vec<&str>>::new();
                        for id in graph.packages.keys() {
                            let (name, pin) = id.rsplit_once('@').unwrap();
                            providers.entry(name).or_default().push(pin);
                        }
                        let mut links = Vec::new();
                        for (parent, name, range, optional) in peers.drain(..) {
                            let pin = graph
                                .pins
                                .get(&name)
                                .map(String::as_str)
                                .filter(|p| extras::compatible(p, &range))
                                .or_else(|| {
                                    version::highest(
                                        providers.get(name.as_str())?.iter().copied(),
                                        &range,
                                    )
                                    .ok()
                                });
                            if let Some(pin) = pin {
                                links.push((parent, name, pin.to_owned()));
                            } else if !optional {
                                pending.push_back(Edge::Range {
                                    parent: Some(parent),
                                    name,
                                    range,
                                });
                            }
                        }
                        for (parent, name, pin) in links {
                            graph
                                .packages
                                .get_mut(&parent)
                                .unwrap()
                                .deps
                                .insert(name, pin);
                        }
                        continue;
                    }
                    // Overlap handshakes with the first registry round trip.
                    // Only warm origins we already need, under the same network limit.
                    if first_batch {
                        let spare = preconnect_count(waiting.len(), workers.jobs);
                        for name in waiting.keys().cycle().take(spare) {
                            let origin = self.origin(name).to_owned();
                            let workers = &workers;
                            if origin.starts_with("https://") {
                                scope.spawn(move || {
                                    workers.network.run(|| workers.client.preconnect(&origin))
                                });
                            }
                        }
                    }
                    first_batch = false;
                    let (name, result) = match responses.recv()? {
                        Event::Complete(n, r) => (n, r),
                        Event::Hint(names) => {
                            for name in names {
                                if hints_left == 0 {
                                    break;
                                }
                                if !waiting.contains_key(&name)
                                    && !self.metadata.contains_key(&name)
                                    && probed.insert(name.clone())
                                {
                                    pending.push_back(Edge::Probe(name));
                                    hints_left -= 1;
                                }
                            }
                            continue;
                        }
                    };
                    let edges = waiting.remove(&name).unwrap();
                    if result.is_err()
                        && edges.iter().all(|edge| match edge {
                            Edge::Range { parent, name, .. } => {
                                graph.optional(parent.as_deref(), name)
                            }
                            Edge::Probe(_) => true,
                            _ => false,
                        })
                    {
                        continue;
                    }
                    self.metadata.insert(name.clone(), result?);
                    pending.extend(
                        edges
                            .into_iter()
                            .filter(|edge| !matches!(edge, Edge::Probe(_))),
                    );
                    continue;
                };
                // Probe only metadata. Provider selection still waits for all
                // ordinary edges, and failed speculative requests alone are
                // ignored. Real requests join the same in-flight lookup.
                let target = match &edge {
                    Edge::Probe(target) => Some(target.clone()),
                    Edge::Range { name, range, .. } => Some(request(name, range)?.0),
                    Edge::Locked(..) => None,
                };
                let depth = match &edge {
                    Edge::Range {
                        parent: Some(p), ..
                    } => depths.get(p).copied().unwrap_or_default() + 1,
                    _ => 0,
                };
                if let Some(target) = target.as_ref().filter(|t| !self.metadata.contains_key(*t)) {
                    if self.offline {
                        return Err(format!("offline cache miss for {target}").into());
                    }
                    // Favor roots, requests shared by parents, deep chains
                    // and missing required peers. Speculative hints run last.
                    let score = match &edge {
                        Edge::Range { parent: None, .. } => 128,
                        _ if required_peers.contains(target) => 96,
                        Edge::Range { .. } => 32 + depth.min(48),
                        _ => 0,
                    };
                    let queue = waiting.entry(target.clone()).or_default();
                    queue.push(edge);
                    if queue.len() == 1 {
                        if threads < workers.jobs && threads < waiting.len() {
                            threads += 1;
                            scope.spawn(|| {
                                while let Some((target, url, range)) = jobs.next() {
                                    let result =
                                        Self::fetch(&workers, &url, range.as_deref(), |names| {
                                            let _ = completed.send(Event::Hint(names));
                                        });
                                    if completed.send(Event::Complete(target, result)).is_err() {
                                        break;
                                    }
                                }
                            });
                        }
                        let url = format!("{}{}", self.origin(target), target.replace('/', "%2f"));
                        // Do not speculate recursively, on private registries,
                        // or across registry boundaries.
                        let preview = match &waiting[target][0] {
                            Edge::Range { name, range, .. }
                                if speculate
                                    && hints_left > 0
                                    && self.origin(target) == "https://registry.npmjs.org/" =>
                            {
                                Some(request(name, range)?.1.to_owned())
                            }
                            _ => None,
                        };
                        jobs.send(target.clone(), url, preview, score);
                    } else {
                        jobs.promote(target, score);
                    }
                    continue;
                }
                let (alias, pin) = match edge {
                    Edge::Probe(_) => continue,
                    Edge::Locked(alias, pin) => (alias, pin),
                    Edge::Range {
                        parent,
                        name,
                        range,
                    } => {
                        let target = target.unwrap();
                        let optional = graph.optional(parent.as_deref(), &name);
                        let key = (name.clone(), range.clone());
                        let pin = if let Some(pin) = selections.get(&key) {
                            pin.clone()
                        } else {
                            match self.select(&name, &range) {
                                Ok(pin) => {
                                    selections.insert(key, pin.clone());
                                    pin
                                }
                                Err(_) if optional => continue,
                                Err(e) => return Err(e),
                            }
                        };
                        if optional
                            && !extras::supported(
                                &self.metadata[&target].record(parts(&name, &pin).1)?,
                            )
                        {
                            continue;
                        }
                        let pins = match parent {
                            Some(id) => &mut graph.packages.get_mut(&id).unwrap().deps,
                            None => &mut graph.pins,
                        };
                        pins.insert(name.clone(), pin.clone());
                        (name, pin)
                    }
                };
                let (name, version) = parts(&alias, &pin);
                validate_name(name)?;
                if !version::valid(version) {
                    return Err(format!("invalid version for {name}: {version}").into());
                }
                let id = format!("{name}@{version}");
                if graph.packages.contains_key(&id) {
                    continue;
                }
                depths.insert(id.clone(), depth);
                let locked = old.packages.remove(&id);
                let new = locked.is_none();
                let (pkg, cost) = match locked {
                    Some(pkg) => (pkg, 0),
                    None if frozen => return Err(format!("incomplete lockfile for {id}").into()),
                    None => self.package(name, version)?,
                };
                if !pkg.tarball.starts_with(self.origin(name)) {
                    return Err(format!("tarball outside configured registry for {id}").into());
                }
                let rank = ranks.get(&id).copied().unwrap_or(usize::MAX);
                if ranks.is_empty() || rank == 0 {
                    download(&id, &pkg, new, cost)?;
                } else {
                    deferred.push((rank, id.clone()));
                }
                if new {
                    for (peer, range) in &pkg.extras.peers {
                        if peer != name
                            && !pkg.ranges.contains_key(peer)
                            && !pkg.extras.optional.contains_key(peer)
                        {
                            let optional = pkg.extras.optional_peers.contains(peer);
                            if speculate
                                && !optional
                                && !graph.pins.contains_key(peer)
                                && !self.metadata.contains_key(peer)
                                && !waiting.contains_key(peer)
                                && probed.insert(peer.clone())
                            {
                                if let Ok((target, _)) = request(peer, range) {
                                    required_peers.insert(target.clone());
                                    pending.push_back(Edge::Probe(target));
                                }
                            }
                            peers.push((id.clone(), peer.clone(), range.clone(), optional));
                        }
                    }
                    pending.extend(pkg.ranges.iter().chain(&pkg.extras.optional).map(
                        |(name, range)| Edge::Range {
                            parent: Some(id.clone()),
                            name: name.clone(),
                            range: range.clone(),
                        },
                    ));
                } else {
                    pending.extend(
                        pkg.deps
                            .iter()
                            .map(|(name, pin)| Edge::Locked(name.clone(), pin.clone())),
                    );
                }
                graph.packages.insert(id, pkg);
            }
            Ok(())
        })?;
        deferred.sort_by_cached_key(|(rank, key)| {
            (
                (*rank).min(2),
                std::cmp::Reverse(weight.get(key).copied().unwrap_or_default()),
                *rank,
            )
        });
        for (_, key) in deferred {
            download(&key, &graph.packages[&key], false, 0)?;
        }
        // Release registry documents while the last archives are in flight.
        self.metadata.clear();
        Ok(graph)
    }
}

#[cfg(test)]
mod tests {
    use super::preconnect_count;

    #[test]
    fn shared_lookup_is_promoted_once_preserving_fifo_ties() {
        let queue = super::Lookups::default();
        for name in ["first", "second", "shared"] {
            queue.send(name.into(), String::new(), None, 4);
        }
        queue.promote("shared", 8);
        queue.promote("shared", 9);
        for name in ["shared", "first", "second"] {
            assert_eq!(queue.next().unwrap().0, name);
        }
        drop(super::Close(&queue));
        assert!(queue.next().is_none());
    }

    #[test]
    fn automatic_concurrency_backs_off_then_recovers_within_budget() {
        use std::time::{Duration, Instant};
        let mut tuning = super::Tuning {
            ceiling: 40,
            started: Instant::now(),
            elapsed: Duration::ZERO,
            samples: 0,
            previous: None,
        };
        let mut window = |limit: usize, previous, ms| {
            tuning.previous = Some(previous);
            tuning.started = Instant::now() - Duration::from_secs(1);
            for _ in 1..limit {
                assert_eq!(tuning.observe(limit, Duration::from_millis(ms)), limit);
            }
            tuning.observe(limit, Duration::from_millis(ms))
        };
        assert_eq!(window(40, (0.01, 100.), 30), 32);
        assert_eq!(window(20, (0.01, 100.), 30), 20);
        assert_eq!(window(32, (0.03, 1.), 10), 36);
        assert_eq!(window(40, (0.03, 1.), 10), 40);
    }

    #[test]
    fn frozen_archive_jobs_respect_explicit_and_machine_limits() {
        let mut registry = super::Registry::new(false).unwrap();
        let workers = std::sync::Arc::get_mut(&mut registry.workers).unwrap();
        workers.jobs = 64;
        workers.files = 12;
        assert_eq!(workers.extractors(1), 3);
        assert_eq!(workers.extractors(9), 4);
        assert_eq!(workers.extractors(500), 12);
        workers.files = 1;
        assert_eq!(workers.extractors(500), 1);
        workers.automatic_jobs = true;
        assert_eq!(workers.archive_jobs(true, 200), 40);
        assert_eq!(workers.archive_jobs(true, 301), 51);
        assert_eq!(workers.archive_jobs(true, 500), 64);
        assert_eq!(workers.archive_jobs(false, 0), 64);
        workers.automatic_jobs = false;
        assert_eq!(workers.archive_jobs(true, 200), 64);
        workers.automatic_jobs = true;
        workers.jobs = 8;
        assert_eq!(workers.archive_jobs(true, 200), 8);
    }

    #[test]
    fn preconnects_use_only_spare_slots() {
        assert_eq!(preconnect_count(1, 32), 0);
        assert_eq!(preconnect_count(4, 2), 0);
        assert_eq!(preconnect_count(3, 8), 5);
        assert_eq!(preconnect_count(3, 64), 28);
    }
}

#[test]
fn saturation_releases_capacity_without_blocking_a_single_worker() {
    let disk = Gate::new(1);
    disk.run(|| assert!(disk.spare().is_none()));
    assert!(disk.spare().is_some());
    let net = Gate::new(12);
    net.adapt(12);
    for _ in 0..4 {
        net.backlog(true, 4);
    }
    assert!(net.slots.lock().unwrap().congested);
    net.backlog(false, 4);
    assert!(net.slots.lock().unwrap().congested);
    net.backlog(false, 4);
    assert!(!net.slots.lock().unwrap().congested);
}
