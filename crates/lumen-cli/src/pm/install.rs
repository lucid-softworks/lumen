//! Build links in a sibling directory, then swap the tree and metadata together.
use super::{plan, registry, store, Dependencies, Graph, Registry, Result};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

// A single project can have hundreds of root symlinks. The staging
// directory is private and names are unique. Partition only large batches,
// wait for every worker before the swap, and leave tiny projects serial.
fn project_links(modules: &Path, deps: &Dependencies, files: usize) -> Result<()> {
    let count = files.min(deps.len() / 12);
    if count <= 1 {
        return links(modules, deps, ".lumen/graph", false);
    }
    let entries: Vec<_> = deps.iter().collect();
    std::thread::scope(|scope| {
        let mut batches = entries.chunks(entries.len().div_ceil(count));
        let first = batches.next().unwrap();
        let create = |batch: &[(&String, &String)]| {
            links(modules, batch.iter().copied(), ".lumen/graph", false)
        };
        let jobs: Vec<_> = batches
            .map(|batch| scope.spawn(move || create(batch)))
            .collect();
        create(first)?;
        for job in jobs {
            job.join().map_err(|_| "link worker failed")??;
        }
        Ok(())
    })
}

fn links<'a>(
    modules: &Path,
    deps: impl IntoIterator<Item = (&'a String, &'a String)>,
    prefix: &str,
    check: bool,
) -> Result<()> {
    let mut last_scope = None;
    for (name, version) in deps {
        let dest = modules.join(name);
        let (target_name, version) = registry::parts(name, version);
        let id = format!("{}@{version}", target_name.replace('/', "+"));
        let scope = if name.starts_with('@') { ".." } else { "" };
        let target = Path::new(scope)
            .join(prefix)
            .join(id)
            .join("node_modules")
            .join(target_name);
        if check {
            if fs::read_link(&dest)? != target {
                return Err("changed dependency link".into());
            }
            continue;
        }
        if let Some((scope, _)) = name.split_once('/') {
            if last_scope != Some(scope) {
                fs::create_dir_all(dest.parent().unwrap())?;
                last_scope = Some(scope);
            }
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, dest)?;
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(target, dest)?;
    }
    Ok(())
}

struct Stage {
    path: PathBuf,
    moves: Vec<(PathBuf, PathBuf)>,
}

impl Stage {
    fn new() -> Result<Self> {
        Self::under(Path::new("."))
    }
    fn under(parent: &Path) -> Result<Self> {
        for i in 0..100 {
            let path = parent.join(format!(".lumen-{}-{i}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => {
                    return Ok(Self {
                        path,
                        moves: Vec::new(),
                    })
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Err("cannot create staging directory".into())
    }
    fn rename(&mut self, from: PathBuf, to: PathBuf) -> Result<()> {
        fs::rename(&from, &to)?;
        self.moves.push((from, to));
        Ok(())
    }
    fn replace(&mut self, name: &str) -> Result<()> {
        let dest = PathBuf::from(name);
        if dest.try_exists()? {
            self.rename(dest.clone(), self.path.join(format!("old-{name}")))?;
        }
        self.rename(self.path.join(name), dest)
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        for (from, to) in self.moves.drain(..).rev() {
            if let Err(error) = fs::rename(to, from) {
                eprintln!(
                    "rollback failed: {error}. Backups retained in {}",
                    self.path.display()
                );
                return;
            }
        }
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn package_path(id: &str) -> Result<PathBuf> {
    let (name, _) = id.rsplit_once('@').ok_or("invalid package id")?;
    Ok(PathBuf::from(id.replace('/', "+"))
        .join("node_modules")
        .join(name))
}

// Each resolved ID owns one fresh subtree. Create parents first instead
// of repeatedly probing missing ancestors with create_dir_all.
fn prepare_package(tree: &Path, relative: &Path) -> io::Result<PathBuf> {
    let mut path = tree.to_owned();
    for component in relative {
        path.push(component);
        fs::create_dir(&path)?;
    }
    Ok(path)
}

// Largest jobs first, preserving resolver order for equal estimates.
type ArchiveJob = (usize, std::cmp::Reverse<usize>, String, String, String);

#[derive(Default)]
struct ArchiveQueue {
    pending: std::collections::BinaryHeap<ArchiveJob>,
    closed: bool,
}

#[derive(Default)]
struct Downloads {
    queue: std::sync::Mutex<ArchiveQueue>,
    ready: std::sync::Condvar,
}

type Delivery = std::sync::mpsc::SyncSender<(String, String, PathBuf, Result<store::Source>)>;

struct Pending {
    request: lumen_web::PendingArchive,
    transfer: registry::Transfer,
    job: ArchiveJob,
    path: PathBuf,
}

impl Downloads {
    fn dispatch(
        &self,
        store: &Path,
        workers: &registry::Workers,
        tree: &Path,
        offline: bool,
        cold: bool,
        deliver: &Delivery,
    ) -> Result<()> {
        use std::task::Poll;
        let send = |id: String, integrity: String, path: PathBuf, source: Result<store::Source>| {
            if source.is_ok() {
                workers.network.backlog(true, workers.files);
            }
            deliver
                .send((id, integrity, path, source))
                .map_err(|_| io::Error::other("extraction queue closed"))
        };
        let fallback = |id: String, url: String, integrity: String, path: PathBuf| -> Result<()> {
            if let Err(e) = store::transfer(workers, &url, |source| {
                send(id.clone(), integrity.clone(), path.clone(), Ok(source))
            }) {
                send(id, integrity, path, Err(e))?;
            }
            Ok(())
        };
        let mut pending = Vec::<Pending>::new();
        let mut waiting = None;
        loop {
            let tail = {
                let q = self.queue.lock().unwrap();
                q.closed && q.pending.is_empty() && workers.network.draining()
            };
            let mut index = 0;
            while index < pending.len() {
                let Poll::Ready(response) = pending[index].request.poll_archive(tail) else {
                    index += 1;
                    continue;
                };
                let Pending {
                    job: (_, _, id, url, integrity),
                    transfer,
                    path,
                    request,
                } = pending.swap_remove(index);
                drop(request);
                match response {
                    Ok(Some(body)) => send(
                        id,
                        integrity,
                        path,
                        Ok(store::Source::Streaming(body, Some(transfer))),
                    )?,
                    Ok(None) => fallback(id, url, integrity, path)?,
                    Err(e) => send(id, integrity, path, Err(e.into()))?,
                }
            }
            if waiting.is_none() {
                let next = if pending.is_empty() {
                    self.take()
                } else {
                    self.queue.lock().unwrap().pending.pop()
                };
                if let Some(job) = next {
                    let path = package_path(&job.2)?;
                    // On an empty store, start the transfer immediately. The
                    // extractor creates the subtree only for a successful response.
                    let source = if cold {
                        store::validate_integrity(&job.4).map(|_| None)
                    } else {
                        workers
                            .disk
                            .run(|| prepare_package(tree, &path))
                            .map_err(Into::into)
                            .and_then(|target| {
                                store::cached(store, workers, &job.4, &target, offline)
                            })
                    };
                    match source {
                        Ok(None) => waiting = Some((job, path)),
                        Ok(Some(source)) => {
                            send(job.2, job.4, path, Ok(source))?;
                            continue;
                        }
                        Err(e) => {
                            send(job.2, job.4, path, Err(e))?;
                            continue;
                        }
                    }
                } else if pending.is_empty() {
                    return Ok(());
                }
            }
            if waiting.is_some() {
                if let Some(transfer) = workers.network.archive() {
                    let (job, path) = waiting.take().unwrap();
                    match workers.client.start_archive(&job.3) {
                        Ok(Some(request)) => pending.push(Pending {
                            request,
                            transfer,
                            job,
                            path,
                        }),
                        Ok(None) => fallback(job.2, job.3, job.4, path)?,
                        Err(e) => send(job.2, job.4, path, Err(e.into()))?,
                    }
                    continue;
                }
            }
            // Headers unpark the owner. The timer also revisits queue
            // admission, transport failure and slow-request deadlines.
            std::thread::park_timeout(std::time::Duration::from_millis(1));
        }
    }

    fn enqueue(&self, job: ArchiveJob) {
        self.queue.lock().unwrap().pending.push(job);
        self.ready.notify_one();
    }
    fn take(&self) -> Option<ArchiveJob> {
        self.ready
            .wait_while(self.queue.lock().unwrap(), |q| {
                q.pending.is_empty() && !q.closed
            })
            .unwrap()
            .pending
            .pop()
    }
    fn close(&self, discard: bool) {
        let mut queue = self.queue.lock().unwrap();
        queue.closed = true;
        if discard {
            queue.pending.clear();
        }
        self.ready.notify_all();
    }
}

pub(super) struct Build {
    stage: Stage,
    changed: bool,
    empty_store: bool,
    linked: std::collections::BTreeMap<String, plan::Records>,
    ready: std::collections::BTreeMap<String, plan::Records>,
}

impl Build {
    pub fn new(store: &Path) -> Result<Self> {
        // An empty index alone doesn't rule out a cache of verified tarballs.
        let empty_store = store.read_dir().is_ok_and(|mut dir| dir.next().is_none());
        fs::create_dir_all(store.join("index"))?;
        let graphs = store.join("graphs");
        fs::create_dir_all(&graphs)?;
        let stage = Stage::under(&graphs)?;
        fs::create_dir(stage.path.join("tree"))?;
        Ok(Self {
            stage,
            changed: false,
            empty_store,
            linked: Default::default(),
            ready: Default::default(),
        })
    }

    // As soon as a new version has a validated URL, download and unpack it
    // while the resolver fetches metadata for the next dependency layer.
    pub fn resolve(
        &mut self,
        store: &Path,
        registry: &mut Registry,
        graph: Graph,
        old: Graph,
        frozen: bool,
    ) -> Result<Graph> {
        use std::sync::{mpsc, Mutex};
        let queue = Downloads::default();
        let history = store.join("index").read_dir()?.next().is_some();
        let tree = self.stage.path.join("tree");
        let workers = registry.workers.clone();
        let offline = registry.offline;
        let cold = self.empty_store && !history && !offline;
        let index = if cold && cfg!(unix) {
            Some(store::IndexBatch::new(self.stage.path.join("index"))?)
        } else {
            None
        };
        let staged_index = index.as_ref();
        workers
            .blobs
            .get_or_init(|| std::sync::Arc::new(store::Blobs::new(store, history)));
        let jobs = if offline {
            workers.files
        } else {
            workers.archive_jobs(frozen, old.packages.len())
        };
        if !offline {
            workers.tune_network(jobs);
        }
        let (deliver, incoming) =
            mpsc::sync_channel::<(String, String, PathBuf, Result<store::Source>)>(
                workers.files * 2,
            );
        let incoming = Mutex::new(incoming);
        let (finished, completed) = mpsc::channel();
        let mut scheduled = 0usize;
        std::thread::scope(|scope| {
            let mut downloads = Vec::new();
            let mut extractors = Vec::new();
            let result = registry.resolve(graph, old, frozen, |id, pkg, new, cost| {
                self.changed |= new;
                scheduled += 1;
                // On an empty store extractors also own directory creation.
                // Grow the pool sooner to keep up with the incoming bodies.
                let demand = if cold {
                    scheduled.saturating_mul(2)
                } else {
                    scheduled
                };
                if extractors.len() < workers.extractors(demand) {
                    let (finished, incoming, workers, tree) =
                        (finished.clone(), &incoming, &workers, &tree);
                    extractors.push(scope.spawn(move || loop {
                        let next = incoming.lock().unwrap().recv();
                        let Ok((id, integrity, target, source)) = next else {
                            return;
                        };
                        if source.is_ok() {
                            workers.network.backlog(false, workers.files);
                        }
                        let records = source
                            .and_then(|source| {
                                let dest = if cold {
                                    workers.disk.run(|| prepare_package(tree, &target))?
                                } else {
                                    tree.join(&target)
                                };
                                let body = store::install(
                                    store,
                                    workers,
                                    &integrity,
                                    &dest,
                                    staged_index,
                                    source,
                                )?;
                                workers.disk.run(|| plan::package(tree, &target, &body))
                            })
                            .map_err(|e| format!("installing {id}: {e}").into());
                        if finished.send((id, records)).is_err() {
                            return;
                        }
                    }));
                }
                // A dispatcher multiplexes several outstanding streams. Keep
                // enough independent workers for cache hits and HTTP/1.1.
                if downloads.len() < if offline { jobs } else { jobs.min(8) } {
                    let deliver = deliver.clone();
                    let (queue, workers, tree) = (&queue, &workers, &tree);
                    downloads.push(scope.spawn(move || {
                        queue.dispatch(store, workers, tree, offline, cold, &deliver)
                    }));
                }
                let estimate = if history && cost == 0 {
                    store::estimate(store, &pkg.integrity)
                } else {
                    cost
                };
                queue.enqueue((
                    estimate,
                    std::cmp::Reverse(scheduled),
                    id.to_owned(),
                    pkg.tarball.clone(),
                    pkg.integrity.clone(),
                ));
                Ok(())
            });
            queue.close(result.is_err());
            drop(deliver);
            drop(finished);
            let mut graph = result?;
            let mut failures = std::collections::BTreeMap::new();
            // Link only after extraction has closed the package directory.
            // Optional edges may disappear during pruning, so defer those
            // parents until publication. Required edges of survivors are stable.
            for (id, records) in completed {
                match records {
                    Ok(records) => {
                        let pkg = &graph.packages[&id];
                        if !pkg.deps.is_empty() && pkg.extras.optional.is_empty() {
                            let local = PathBuf::from(id.replace('/', "+")).join("node_modules");
                            links(&tree.join(&local), &pkg.deps, "../..", false)?;
                            self.linked.insert(
                                id.clone(),
                                plan::Records::links(&tree, &local, &pkg.deps)?,
                            );
                        }
                        self.ready.insert(id, records);
                    }
                    Err(error) => {
                        failures.insert(id, error);
                    }
                }
            }
            for handle in downloads {
                handle.join().map_err(|_| "download worker failed")??;
            }
            for handle in extractors {
                handle.join().map_err(|_| "extraction worker failed")?;
            }
            if let Some(index) = staged_index {
                index.publish(&store.join("index"))?;
            }
            if !failures.is_empty() {
                graph.prune_optional(failures)?;
                // Each directory corresponds to a resolved package. Compute
                // surviving names once instead of rescanning the whole graph
                // for every directory after an optional download failed.
                let surviving: std::collections::HashSet<std::ffi::OsString> = graph
                    .packages
                    .keys()
                    .map(|id| id.replace('/', "+").into())
                    .collect();
                for entry in fs::read_dir(&tree)? {
                    let entry = entry?;
                    if !surviving.contains(&entry.file_name()) {
                        fs::remove_dir_all(entry.path())?;
                    }
                }
            }
            Ok(graph)
        })
    }

    pub fn resolved_new_packages(&self) -> bool {
        self.changed
    }

    pub fn publish(
        mut self,
        store: &Path,
        key: &str,
        graph: &Graph,
        workers: std::sync::Arc<registry::Workers>,
        offline: bool,
    ) -> Result<()> {
        let tree = self.stage.path.join("tree");
        let files = workers.files;
        std::thread::scope(|scope| {
            // Close registry sockets and release TLS state during publication.
            if !offline {
                scope.spawn(move || drop(workers));
            }
            let link_records = registry::parallel(
                files,
                graph
                    .packages
                    .iter()
                    .filter(|(id, pkg)| !pkg.deps.is_empty() && !self.linked.contains_key(*id))
                    .collect(),
                |(id, pkg)| {
                    let local = PathBuf::from(id.replace('/', "+")).join("node_modules");
                    links(&tree.join(&local), &pkg.deps, "../..", false)?;
                    Ok((id.clone(), plan::Records::links(&tree, &local, &pkg.deps)?))
                },
            )?;
            self.linked.extend(link_records);
            plan::write(&tree, key, graph, &self.ready, &self.linked)?;
            let graphs = store.join("graphs");
            let dest = graphs.join(key);
            // Serialize only publication and repair. Racing cold installs share
            // the winner's complete tree and discard their own staging area.
            #[cfg(unix)]
            let _guard = publication_lock(&graphs)?;
            if dest.try_exists()? {
                if plan::load(&dest, key, files).is_ok() {
                    return Ok(());
                }
                self.stage
                    .rename(dest.clone(), self.stage.path.join("damaged"))?;
            }
            self.stage.rename(tree, dest)?;
            self.stage.moves.clear();
            Ok(())
        })
    }
}

#[cfg(unix)]
fn publication_lock(dir: &Path) -> io::Result<fs::File> {
    use std::os::fd::AsRawFd;
    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    let file = fs::File::open(dir)?;
    // SAFETY: LOCK_EX on a live directory descriptor, released by close.
    if unsafe { flock(file.as_raw_fd(), 2) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(file)
}

pub(super) fn attach(
    store: &Path,
    key: &str,
    pins: &Dependencies,
    files: usize,
    updates: Vec<(&str, String)>,
) -> Result<bool> {
    let modules = Path::new("node_modules");
    if let Ok(meta) = modules.symlink_metadata() {
        if !meta.is_dir()
            || (!modules.join(".lumen/installed").is_file()
                && fs::read_dir(modules)?.next().is_some())
        {
            return Err("unmanaged node_modules. Move it aside before installing".into());
        }
    }
    let shared = store.join("graphs").join(key);
    // An empty install has no dependency links that traverse the graph.
    let needs_graph_link = !cfg!(windows) || !pins.is_empty();
    if updates.is_empty()
        && fs::read_to_string(modules.join(".lumen/installed")).is_ok_and(|id| id == key)
        && (!needs_graph_link
            || fs::read_link(modules.join(".lumen/graph")).is_ok_and(|p| p == shared))
        && links(modules, pins, ".lumen/graph", true).is_ok()
    {
        return Ok(false);
    }
    let mut stage = Stage::new()?;
    let tree = stage.path.join(modules);
    let local = tree.join(".lumen");
    fs::create_dir_all(&local)?;
    if needs_graph_link {
        #[cfg(unix)]
        std::os::unix::fs::symlink(shared, local.join("graph"))?;
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(shared, local.join("graph"))?;
    }
    project_links(&tree, pins, files)?;
    fs::write(local.join("installed"), key)?;
    for (name, contents) in &updates {
        fs::write(stage.path.join(name), contents)?;
    }
    stage.replace("node_modules")?;
    for (name, _) in updates {
        stage.replace(name)?;
    }
    stage.moves.clear();
    Ok(true)
}

#[test]
fn failed_swap_restores_previous_files() {
    let root = Stage::new().unwrap();
    let original = root.path.join("manifest");
    fs::write(&original, "old").unwrap();
    {
        let mut stage = Stage::new().unwrap();
        let replacement = stage.path.join("replacement");
        fs::write(&replacement, "new").unwrap();
        stage
            .rename(original.clone(), stage.path.join("backup"))
            .unwrap();
        stage.rename(replacement, original.clone()).unwrap();
        assert!(stage
            .rename(stage.path.join("missing"), root.path.join("lock"))
            .is_err());
    }
    assert_eq!(fs::read_to_string(original).unwrap(), "old");
}

#[test]
fn downloads_prefer_cost_and_preserve_order_for_ties() {
    let queue = Downloads::default();
    for (i, cost) in [0, 25, 50, 25].into_iter().enumerate() {
        queue.enqueue((
            cost,
            std::cmp::Reverse(i),
            i.to_string(),
            String::new(),
            String::new(),
        ));
    }
    queue.close(false);
    let ids: Vec<_> = std::iter::from_fn(|| queue.take())
        .map(|job| job.2)
        .collect();
    assert_eq!(ids, ["2", "1", "3", "0"]);
}
