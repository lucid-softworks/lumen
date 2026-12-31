//! Multiplexed registry GETs. Each verified TLS socket has one I/O owner.
//! Callers consume response streams independently of other streams' readers.
mod hpack;
mod ready;
mod tables;
mod wire;
use super::{url, RegistryClient, MAX_BODY, TIMEOUT};
use std::{
    collections::HashMap,
    io::{self, Read},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        mpsc, Arc, Condvar, Mutex,
    },
    task::Poll,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Pools {
    origins: Mutex<HashMap<String, Arc<Origin>>>,
    connectors: Mutex<Vec<std::thread::JoinHandle<()>>>,
    limit: usize,
    hedge: bool,
}

impl Drop for Pools {
    fn drop(&mut self) {
        // Finish TLS setup before dropping the lanes. OpenSSL process-exit
        // cleanup must never race a connector or a socket owner's thread exit.
        for connector in self.connectors.get_mut().unwrap().drain(..) {
            let _ = connector.join();
        }
    }
}

impl Pools {
    pub fn configure(&mut self, jobs: usize, hedge: bool) {
        self.limit = jobs;
        self.hedge = hedge;
    }

    fn origin(&self, url: &url::Url) -> Option<Arc<Origin>> {
        if self.limit == 0 {
            return None;
        }
        let mut map = self.origins.lock().unwrap();
        Some(
            map.entry(url.origin())
                .or_insert_with(|| Arc::new(Origin::new(self.limit)))
                .clone(),
        )
    }

    pub fn warm(&self, pool: &RegistryClient, url: &url::Url) -> bool {
        let Some(origin) = self.origin(url) else {
            return false;
        };
        origin.lane(pool, url).is_some()
    }

    pub fn get(
        &self,
        pool: &RegistryClient,
        url: &url::Url,
        accept: &str,
        gzip: bool,
    ) -> Result<Option<Response>, String> {
        let Some(mut pending) = self.start(pool, url, accept, gzip)? else {
            return Ok(None);
        };
        loop {
            if let Poll::Ready(result) = pending.poll(false) {
                return result;
            }
            std::thread::park_timeout(Duration::from_millis(10));
        }
    }

    pub fn start(
        &self,
        pool: &RegistryClient,
        url: &url::Url,
        accept: &str,
        gzip: bool,
    ) -> Result<Option<PendingArchive>, String> {
        let Some(origin) = self.origin(url) else {
            return Ok(None);
        };
        let host = url
            .port
            .map_or_else(|| url.host.clone(), |port| format!("{}:{port}", url.host));
        let request = hpack::request(&host, &format!("{}{}", url.path, url.query), accept, gzip);
        if request.len() > 16384 {
            return Ok(None);
        }
        let Some(lane) = origin.lane(pool, url) else {
            return Ok(None);
        };
        let Some(primary) = lane.submit(&request) else {
            return Ok(None);
        };
        Ok(Some(PendingArchive {
            eligible: self.hedge
                && matches!(url.host.as_str(), "registry.npmjs.org" | "npm.jsr.io")
                && url.port.is_none(),
            url: url.href(),
            gzip,
            origin,
            block: request,
            start: Instant::now(),
            primary: Some(primary),
            backup: None,
            held: false,
            error: None,
        }))
    }
}

/// The transport wakes the submitting thread on headers. Dropping a
/// pending request cancels all outstanding streams.
pub struct PendingArchive {
    origin: Arc<Origin>,
    url: String,
    block: Vec<u8>,
    start: Instant,
    primary: Option<Request>,
    backup: Option<Request>,
    eligible: bool,
    gzip: bool,
    held: bool,
    error: Option<String>,
}
impl Drop for PendingArchive {
    fn drop(&mut self) {
        if self.held {
            self.origin.hedging.store(false, Relaxed);
        }
    }
}

impl PendingArchive {
    /// Poll until Ready, then drop the handle. Only a pre-header
    /// transport failure permits a fallback to another connection.
    pub fn poll_archive(
        &mut self,
        tail: bool,
    ) -> Poll<Result<Option<Box<dyn Read + Send>>, String>> {
        self.poll(tail)
            .map(|result| result.map(|body| body.map(|r| Box::new(r) as Box<dyn Read + Send>)))
    }

    fn poll(&mut self, tail: bool) -> Poll<Result<Option<Response>, String>> {
        let elapsed = self.start.elapsed();
        for slot in [&mut self.primary, &mut self.backup] {
            let Some(req) = slot else { continue };
            let reply = match req.reply.try_recv() {
                Ok(r) => r,
                Err(mpsc::TryRecvError::Empty) => continue,
                Err(mpsc::TryRecvError::Disconnected) => {
                    *slot = None;
                    continue;
                }
            };
            let mut request = slot.take().unwrap();
            let Reply { headers, body, .. } = reply;
            let status = headers.status.ok_or("missing response status")?;
            if status != 200 {
                self.error = Some(format!("{}: HTTP {status}", self.url));
                continue;
            }
            if headers.length.is_some_and(|len| len > MAX_BODY as usize) {
                return Poll::Ready(Err("response body too large".into()));
            }
            self.origin.observe(elapsed);
            request.start_body(elapsed, headers.length.unwrap_or(0));
            return Poll::Ready(Ok(Some(Response {
                request,
                coding: headers.coding,
                body,
                chunk: io::Cursor::default(),
                consumed: 0,
                done: false,
            })));
        }
        if (self.primary.is_none() && self.backup.is_none())
            || elapsed >= TIMEOUT
            || (self.error.is_some() && elapsed >= self.origin.delay(self.gzip) * 2)
        {
            return Poll::Ready(self.error.take().map_or(Ok(None), Err));
        }
        if self.eligible && !self.held && self.error.is_none() {
            let delay = if tail {
                self.origin.tail_delay()
            } else {
                self.origin.delay(self.gzip)
            };
            if elapsed >= delay {
                if let Some(other) = self
                    .primary
                    .as_ref()
                    .and_then(|r| self.origin.spare(&r.lane, tail))
                {
                    self.held = true;
                    self.backup = other.submit(&self.block);
                }
            }
        }
        Poll::Pending
    }
}

#[derive(Default)]
struct Connections {
    ready: Vec<Arc<Lane>>,
    opening: usize,
    disabled: bool,
}

struct Origin {
    lanes: Mutex<Connections>,
    available: Condvar,
    limit: usize,
    samples: Mutex<([usize; 32], usize)>,
    p90: AtomicUsize,
    reserve: AtomicUsize,
    next: AtomicUsize,
    latency: AtomicUsize,
    completed: AtomicUsize,
    credits: AtomicUsize,
    hedging: AtomicBool,
}
impl Origin {
    fn new(limit: usize) -> Self {
        Self {
            lanes: Default::default(),
            available: Condvar::new(),
            limit: limit.min(8),
            samples: Default::default(),
            p90: 0.into(),
            reserve: 0.into(),
            next: 0.into(),
            latency: 0.into(),
            completed: 0.into(),
            credits: 0.into(),
            hedging: false.into(),
        }
    }
    fn lane(self: &Arc<Self>, pool: &RegistryClient, url: &url::Url) -> Option<Arc<Lane>> {
        let mut state = self.lanes.lock().unwrap();
        state.ready.retain(|l| !l.dead.load(Relaxed));
        if state.disabled && state.ready.is_empty() {
            return None;
        }
        let active: usize = state.ready.iter().map(|l| l.busy.load(Relaxed)).sum();
        let desired = (2 + active.div_ceil(3)).min(self.limit);
        // Do not serialize the first requests behind the slowest handshake.
        while !state.disabled && state.ready.len() + state.opening < desired {
            let connectors = &pool.multiplex.connectors;
            // Share DNS, trust roots and idle HTTP/1.1 sockets without
            // retaining the pool that joins this connector.
            let pool = RegistryClient {
                multiplex: Default::default(),
                ..pool.clone()
            };
            let (origin, url) = (self.clone(), url.clone());
            let slot = state.ready.len() + state.opening;
            state.opening += 1;
            match std::thread::Builder::new()
                .name("registry-connect".into())
                .spawn(move || {
                    let conn = Lane::connect(&pool, &url, slot);
                    let mut s = origin.lanes.lock().unwrap();
                    s.opening -= 1;
                    match conn {
                        Ok(lane) => s.ready.push(Arc::new(lane)),
                        Err(_) => s.disabled = true,
                    }
                    origin.available.notify_all();
                }) {
                Ok(handle) => connectors.lock().unwrap().push(handle),
                Err(_) => {
                    state.opening -= 1;
                    state.disabled = true;
                    break;
                }
            }
        }
        let state = self
            .available
            .wait_while(state, |s| s.ready.is_empty() && s.opening != 0)
            .unwrap();
        let n = state.ready.len();
        if n == 0 {
            return None;
        }
        let start = self.next.fetch_add(1, Relaxed) % n;
        state
            .ready
            .iter()
            .cycle()
            .skip(start)
            .take(n)
            .min_by_key(|l| l.cost())
            .cloned()
    }
    fn tail_delay(&self) -> Duration {
        Duration::from_millis(self.p90.load(Relaxed).clamp(20, 120) as u64)
    }
    fn observe(&self, elapsed: Duration) {
        let ms = elapsed.as_millis().clamp(1, 1000) as usize;
        let old = self.latency.load(Relaxed);
        self.latency.store(
            if old == 0 {
                ms
            } else {
                (old * 7 + ms).div_ceil(8)
            },
            Relaxed,
        );
        let mut samples = self.samples.lock().unwrap();
        let at = samples.1 % 32;
        samples.0[at] = ms;
        samples.1 += 1;
        if samples.1.is_multiple_of(8) {
            let mut sorted = samples.0;
            let recent = &mut sorted[..samples.1.min(32)];
            recent.sort_unstable();
            self.p90.store(recent[(recent.len() - 1) * 9 / 10], Relaxed);
        }
        let count = self.completed.fetch_add(1, Relaxed) + 1;
        if count.is_multiple_of(48) {
            self.reserve.store(1, Relaxed);
        } else if count.is_multiple_of(24) {
            self.credits.store(1, Relaxed);
        }
    }
    fn delay(&self, metadata: bool) -> Duration {
        // A metadata stall holds up a whole dependency level.
        let ms = self.latency.load(Relaxed);
        Duration::from_millis(if metadata {
            (ms * 2).clamp(35, 350)
        } else {
            (ms * 3).clamp(45, 600)
        } as u64)
    }
    fn spare(&self, primary: &Arc<Lane>, tail: bool) -> Option<Arc<Lane>> {
        let credit = if tail && self.reserve.load(Relaxed) != 0 {
            &self.reserve
        } else {
            &self.credits
        };
        if credit.load(Relaxed) == 0 {
            return None;
        }
        let state = self.lanes.lock().unwrap();
        let other = state
            .ready
            .iter()
            .filter(|l| {
                !Arc::ptr_eq(l, primary) && !l.dead.load(Relaxed) && l.busy.load(Relaxed) < 3
            })
            .min_by_key(|l| l.cost())?;
        if self.hedging.swap(true, Relaxed) {
            return None;
        }
        if credit.swap(0, Relaxed) == 0 {
            self.hedging.store(false, Relaxed);
            return None;
        }
        Some(other.clone())
    }
}

struct Lane {
    owner: Option<std::thread::JoinHandle<()>>,
    commands: mpsc::Sender<Command>,
    notify: ready::Notify,
    busy: AtomicUsize,
    header_ms: AtomicUsize,
    bytes_left: AtomicUsize,
    bytes_per_ms: AtomicUsize,
    dead: Arc<AtomicBool>,
}
type Token = Arc<()>;
struct Reply {
    headers: hpack::Headers,
    body: mpsc::Receiver<Vec<u8>>,
}
struct Job {
    wake: std::thread::Thread,
    token: Token,
    block: Vec<u8>,
    reply: mpsc::Sender<Reply>,
}
enum Command {
    Start(Job),
    Cancel(Token),
    Credit(Token, u32),
    Stop,
}

fn smooth(metric: &AtomicUsize, sample: usize) {
    let old = metric.load(Relaxed);
    metric.store(
        if old == 0 {
            sample
        } else {
            (old * 7 + sample).div_ceil(8)
        },
        Relaxed,
    );
}

impl Lane {
    fn cost(&self) -> usize {
        let latency = self.header_ms.load(Relaxed).max(1);
        let queued = self.bytes_left.load(Relaxed) / self.bytes_per_ms.load(Relaxed).max(1024);
        latency + self.busy.load(Relaxed) * (latency / 4 + 2) + queued.min(250)
    }

    fn connect(pool: &RegistryClient, url: &url::Url, _slot: usize) -> Result<Self, String> {
        let tcp = super::tcp(url, Some(pool))?;
        let (notify, ready) = ready::Ready::new(&tcp).map_err(|e| e.to_string())?;
        let ctx = pool
            .tls
            .get_or_init(lumen_tls::ClientContext::verified)
            .as_ref()
            .map_err(Clone::clone)?;
        let connect = |tcp| {
            #[cfg(unix)]
            if url.port.is_none() {
                if let Some(dir) = std::env::var_os("LUMEN_TLS_SESSION_DIR") {
                    return ctx.connect_registry(tcp, &url.host, std::path::Path::new(&dir), _slot);
                }
            }
            ctx.connect_with_alpn(
                tcp,
                url.host.trim_matches(['[', ']']),
                &["h2".into(), "http/1.1".into()],
            )
        };
        let stream = connect(tcp)?;
        if stream.alpn_protocol() != "h2" {
            pool.idle
                .lock()
                .unwrap()
                .entry(url.origin())
                .or_default()
                .push((Duration::MAX, io::BufReader::new(Box::new(stream))));
            return Err("HTTP/2 not negotiated".into());
        }
        let (commands, rx) = mpsc::channel();
        let dead = Arc::new(AtomicBool::new(false));
        let closed = dead.clone();
        let owner = std::thread::Builder::new()
            .name("registry-h2".into())
            .spawn(move || {
                let result = wire::run(stream, ready, rx);
                closed.store(true, Relaxed);
                if let Err(error) = result {
                    if std::env::var_os("LUMEN_HTTP_TRACE").is_some() {
                        eprintln!("registry HTTP/2: {error}");
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            owner: Some(owner),
            commands,
            notify,
            busy: 0.into(),
            header_ms: 0.into(),
            bytes_left: 0.into(),
            bytes_per_ms: 0.into(),
            dead,
        })
    }
    fn send(&self, cmd: Command) -> bool {
        if self.commands.send(cmd).is_err() {
            return false;
        }
        self.notify.wake();
        true
    }
    fn submit(self: &Arc<Self>, block: &[u8]) -> Option<Request> {
        let (reply, rx) = mpsc::channel();
        let token = Arc::new(());
        if !self.send(Command::Start(Job {
            wake: std::thread::current(),
            token: token.clone(),
            block: block.to_vec(),
            reply,
        })) {
            return None;
        }
        self.busy.fetch_add(1, Relaxed);
        Some(Request {
            reply: rx,
            lane: self.clone(),
            token,
            finished: false,
            remaining: 0,
            received: 0,
            since: Instant::now(),
        })
    }
}
impl Drop for Lane {
    fn drop(&mut self) {
        self.send(Command::Stop);
        if let Some(owner) = self.owner.take() {
            let _ = owner.join();
        }
    }
}
struct Request {
    reply: mpsc::Receiver<Reply>,
    lane: Arc<Lane>,
    token: Token,
    finished: bool,
    remaining: usize,
    received: usize,
    since: Instant,
}
impl Request {
    fn start_body(&mut self, elapsed: Duration, len: usize) {
        smooth(
            &self.lane.header_ms,
            elapsed.as_millis().clamp(1, 1000) as usize,
        );
        self.since = Instant::now();
        self.remaining = len;
        self.lane.bytes_left.fetch_add(len, Relaxed);
    }
    fn advance(&mut self, n: usize) {
        self.received += n;
        let credited = n.min(self.remaining);
        self.remaining -= credited;
        self.lane.bytes_left.fetch_sub(credited, Relaxed);
    }
}
impl Drop for Request {
    fn drop(&mut self) {
        if !self.finished {
            self.lane.send(Command::Cancel(self.token.clone()));
        }
        self.lane.bytes_left.fetch_sub(self.remaining, Relaxed);
        if self.finished && self.received >= 16384 {
            let rate = self.received / self.since.elapsed().as_millis().clamp(1, 60000) as usize;
            smooth(&self.lane.bytes_per_ms, rate);
        }
        self.lane.busy.fetch_sub(1, Relaxed);
    }
}

pub(super) struct Response {
    request: Request,
    pub coding: Option<String>,
    body: mpsc::Receiver<Vec<u8>>,
    chunk: io::Cursor<Vec<u8>>,
    consumed: u32,
    done: bool,
}
impl Read for Response {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = self.chunk.read(buf)?;
            if n != 0 || self.done || buf.is_empty() {
                self.consumed += n as u32;
                if self.consumed >= 128 << 10 {
                    self.request
                        .lane
                        .send(Command::Credit(self.request.token.clone(), self.consumed));
                    self.consumed = 0;
                }
                return Ok(n);
            }
            let next = self
                .body
                .recv_timeout(TIMEOUT)
                .map_err(|_| io::Error::other("incomplete HTTP/2 body"))?;
            self.request.advance(next.len());
            self.done = next.is_empty();
            self.request.finished = self.done;
            self.chunk = io::Cursor::new(next);
        }
    }
}
impl Response {
    pub fn finish(&mut self) -> Result<(), String> {
        if self.read(&mut [0]).map_err(|e| e.to_string())? != 0 {
            return Err("unconsumed HTTP/2 data".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_pool_joins_connectors_and_socket_owners() {
        let pool = Pools::default();
        let origin = Arc::new(Origin::new(8));
        pool.origins
            .lock()
            .unwrap()
            .insert("test".into(), origin.clone());
        let (done, exit) = mpsc::channel();
        let connector = std::thread::spawn(move || {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let socket = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (notify, ready) = ready::Ready::new(&socket).unwrap();
            let (commands, rx) = mpsc::channel();
            let owner = std::thread::spawn(move || {
                assert!(matches!(rx.recv(), Ok(Command::Stop)));
                drop(ready);
                done.send(()).unwrap();
            });
            origin.lanes.lock().unwrap().ready.push(Arc::new(Lane {
                owner: Some(owner),
                commands,
                notify,
                busy: 0.into(),
                header_ms: 0.into(),
                bytes_left: 0.into(),
                bytes_per_ms: 0.into(),
                dead: Default::default(),
            }));
        });
        pool.connectors.lock().unwrap().push(connector);
        drop(pool);
        assert_eq!(exit.try_recv(), Ok(()));
    }

    #[test]
    fn hedge_budget_does_not_accumulate_or_ignore_latency() {
        let origin = Origin::new(64);
        assert_eq!(origin.limit, 8);
        assert_eq!(origin.delay(false), Duration::from_millis(45));
        for _ in 0..23 {
            origin.observe(Duration::from_millis(40));
        }
        assert_eq!(origin.credits.load(Relaxed), 0);
        assert_eq!(origin.delay(false), Duration::from_millis(120));
        origin.observe(Duration::from_millis(40));
        assert_eq!(origin.credits.load(Relaxed), 1);
        assert_eq!(origin.reserve.load(Relaxed), 0);
        assert_eq!(origin.tail_delay(), Duration::from_millis(40));
        for _ in 0..128 {
            origin.observe(Duration::from_secs(2));
        }
        assert_eq!(origin.credits.load(Relaxed), 1);
        assert_eq!(origin.reserve.load(Relaxed), 1);
        assert_eq!(origin.tail_delay(), Duration::from_millis(120));
        assert_eq!(origin.delay(false), Duration::from_millis(600));
    }
}
