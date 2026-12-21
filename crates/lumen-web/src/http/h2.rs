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
        mpsc, Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Pools {
    origins: Mutex<HashMap<String, Arc<Origin>>>,
    limit: usize,
    hedge: bool,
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
        let (tx, rx) = mpsc::channel();
        let start = Instant::now();
        let Some(mut primary) = lane.submit(&request, tx.clone()) else {
            return Ok(None);
        };
        let mut backup = None;
        // Only hedge a public, idempotent registry GET before headers. Never
        // open a new connection for a backup or replay delivered body bytes.
        let delay = origin.delay(gzip);
        let eligible = self.hedge
            && origin.credits.load(Relaxed) != 0
            && matches!(url.host.as_str(), "registry.npmjs.org" | "npm.jsr.io")
            && url.port.is_none();
        let immediate = if eligible {
            rx.recv_timeout(delay).ok()
        } else {
            None
        };
        if immediate.is_none() && start.elapsed() >= delay && eligible {
            if let Some(other) = origin.spare(&lane) {
                backup = other.submit(&request, tx.clone());
                if backup.is_none() {
                    origin.hedging.store(false, Relaxed);
                }
            }
        }
        drop(tx);
        let mut reply = immediate.or_else(|| rx.recv_timeout(TIMEOUT).ok());
        if backup.is_some() {
            if reply
                .as_ref()
                .is_some_and(|r| r.headers.status != Some(200))
            {
                if let Ok(other) = rx.recv_timeout(delay) {
                    if other.headers.status == Some(200) {
                        reply = Some(other);
                    }
                }
            }
            origin.hedging.store(false, Relaxed);
        }
        // A closed stream before delivery can safely use the HTTP/1.1 path.
        let Some(Reply {
            token,
            headers,
            body,
        }) = reply
        else {
            return Ok(None);
        };
        if !Arc::ptr_eq(&primary.token, &token) {
            primary = backup.take().ok_or("unexpected HTTP/2 response")?;
        }
        let status = headers.status.ok_or("missing response status")?;
        if status != 200 {
            return Err(format!("{}: HTTP {status}", url.href()));
        }
        if headers.length.is_some_and(|len| len > MAX_BODY as usize) {
            return Err("response body too large".into());
        }
        origin.observe(start.elapsed());
        primary.start_body(start.elapsed(), headers.length.unwrap_or(0));
        Ok(Some(Response {
            request: primary,
            coding: headers.coding,
            body,
            chunk: io::Cursor::default(),
            consumed: 0,
            done: false,
        }))
    }
}

struct Origin {
    lanes: Vec<OnceLock<Option<Arc<Lane>>>>,
    next: AtomicUsize,
    latency: AtomicUsize,
    completed: AtomicUsize,
    credits: AtomicUsize,
    hedging: AtomicBool,
    disabled: AtomicBool,
}
impl Origin {
    fn new(limit: usize) -> Self {
        Self {
            lanes: (0..limit.min(8)).map(|_| OnceLock::new()).collect(),
            next: 0.into(),
            latency: 0.into(),
            completed: 0.into(),
            credits: 0.into(),
            hedging: false.into(),
            disabled: false.into(),
        }
    }
    fn lane(&self, pool: &RegistryClient, url: &url::Url) -> Option<Arc<Lane>> {
        if self.disabled.load(Relaxed) {
            return None;
        }
        let at = self.next.fetch_add(1, Relaxed) % self.lanes.len();
        // Rotate the starting point for ties. Start each connection once,
        // then prefer the least predicted delay among negotiated sockets.
        if self.lanes[at].get().is_some() {
            return self
                .lanes
                .iter()
                .cycle()
                .skip(at)
                .take(self.lanes.len())
                .filter_map(|s| s.get()?.as_ref())
                .filter(|l| !l.dead.load(Relaxed))
                .min_by_key(|l| l.cost())
                .cloned();
        }
        self.lanes[at]
            .get_or_init(|| {
                let opened = Lane::connect(pool, url);
                if opened.is_err() {
                    self.disabled.store(true, Relaxed);
                }
                opened.ok().map(Arc::new)
            })
            .clone()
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
        if self.completed.fetch_add(1, Relaxed) % 24 == 23 {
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
    fn spare(&self, primary: &Arc<Lane>) -> Option<Arc<Lane>> {
        if self.credits.load(Relaxed) == 0 {
            return None;
        }
        let other = self
            .lanes
            .iter()
            .filter_map(|slot| slot.get()?.as_ref())
            .filter(|l| {
                !Arc::ptr_eq(l, primary) && !l.dead.load(Relaxed) && l.busy.load(Relaxed) < 3
            })
            .min_by_key(|l| l.cost())?;
        if self.hedging.swap(true, Relaxed) {
            return None;
        }
        if self.credits.swap(0, Relaxed) == 0 {
            self.hedging.store(false, Relaxed);
            return None;
        }
        Some(other.clone())
    }
}

struct Lane {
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
    token: Token,
    headers: hpack::Headers,
    body: mpsc::Receiver<Vec<u8>>,
}
struct Job {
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

    fn connect(pool: &RegistryClient, url: &url::Url) -> Result<Self, String> {
        let tcp = super::tcp(url, Some(pool))?;
        let (notify, ready) = ready::Ready::new(&tcp).map_err(|e| e.to_string())?;
        let ctx = pool
            .tls
            .get_or_init(lumen_tls::ClientContext::verified)
            .as_ref()
            .map_err(Clone::clone)?;
        let stream = ctx.connect_with_alpn(
            tcp,
            url.host.trim_matches(['[', ']']),
            &["h2".into(), "http/1.1".into()],
        )?;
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
        std::thread::Builder::new()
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
    fn submit(self: &Arc<Self>, block: &[u8], reply: mpsc::Sender<Reply>) -> Option<Request> {
        let token = Arc::new(());
        if !self.send(Command::Start(Job {
            token: token.clone(),
            block: block.to_vec(),
            reply,
        })) {
            return None;
        }
        self.busy.fetch_add(1, Relaxed);
        Some(Request {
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
    }
}
struct Request {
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
    fn hedge_budget_does_not_accumulate_or_ignore_latency() {
        let origin = Origin::new(64);
        assert_eq!(origin.lanes.len(), 8);
        assert_eq!(origin.delay(false), Duration::from_millis(45));
        for _ in 0..23 {
            origin.observe(Duration::from_millis(40));
        }
        assert_eq!(origin.credits.load(Relaxed), 0);
        assert_eq!(origin.delay(false), Duration::from_millis(120));
        origin.observe(Duration::from_millis(40));
        assert_eq!(origin.credits.load(Relaxed), 1);
        for _ in 0..128 {
            origin.observe(Duration::from_secs(2));
        }
        assert_eq!(origin.credits.load(Relaxed), 1);
        assert_eq!(origin.delay(false), Duration::from_millis(600));
    }
}
