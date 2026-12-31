//! A blocking HTTP/1.1 *server* on `std::net::TcpListener`, the mirror of the fetch client in
//! `http.rs`. `Lumen.serve(handler)` (see `js/server.js`) drives a WinterCG-style fetch
//! handler: each connection is parsed into a `Request`, the handler returns a `Response`, and
//! the bytes are written back — the same `(Request) -> Response` contract Deno.serve/Bun.serve
//! and Cloudflare Workers converge on (WinterTC's Minimum Common API standardizes
//! fetch/Request/Response but not a server, so this follows that cross-runtime convention).
//!
//! ## How it runs on the loop
//! The engine is single-threaded and `!Send`, so the JS handler must run on the loop thread.
//! Accept and response tasks use dedicated threads, so concurrent fetches waiting for
//! this same server cannot exhaust the workers needed to answer them. One accept is
//! armed per listener. Its completion re-arms the listener before dispatching to JS.
//!
//! ## Limitations
//! - **Keep-alive**: enabled for HTTP/1.1 with unambiguous framing unless either side opts out.
//! - **Streaming**: request and response bodies are fully buffered (no chunked *response*
//!   output, no backpressure) — same limitation the fetch client / body streams have today.
//! - **No HTTP/2, no `Expect: 100-continue`, no trailers on responses, no `Date` header**
//!   (formatting an HTTP-date without a date library is deferred), **no TLS/https** (same
//!   STOP-AND-FLAG as the client: TLS can't be built on std alone).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use lumen_host::{CompletionSender, Ctx, TaskId, TaskRegistry, ThreadPool, Value};

use crate::http::read_chunked;
use crate::read_header_pairs;
#[cfg(target_os = "linux")]
mod guards;
#[cfg(target_os = "linux")]
mod plan;
#[cfg(target_os = "linux")]
mod reactor;
#[cfg(target_os = "linux")]
pub use plan::{enable_idle_servers, prepare_server_guards};

/// A slow or idle client must not pin a reader thread forever: bound the header/body read.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Request-line + headers size cap (a hostile client can't balloon the worker).
const MAX_HEADER_BYTES: usize = 64 << 10;
/// Request-body cap, matching the client's response cap in `http.rs`.
const MAX_BODY: u64 = 32 << 20;
/// How often sockets with an observed `request.signal` are checked for a client disconnect.
const DISCONNECT_POLL: Duration = Duration::from_millis(50);
/// Leading bytes shared by every response from `build_response`, used to probe FIN without
/// emitting an unsolicited `100 Continue` interim response.
const RESPONSE_PROBE_PREFIX: &[u8] = b"HTTP/1.1 ";
/// Number of probe bytes needed to distinguish a half-close from a full close.
/// Linux reports the RST from the first byte via `POLLERR | POLLHUP`; non-Linux targets may
/// report only `POLLHUP` for FIN until a second write fails with reset/broken pipe.
#[cfg(target_os = "linux")]
const PROBE_STEPS: usize = 1;
#[cfg(not(target_os = "linux"))]
const PROBE_STEPS: usize = 2;

/// Live servers, keyed by the id handed to JS. Lives in `OpState`; the accept decoder reads it
/// to re-arm and the `close` op flips the `closed` flag. JS values (`dispatch`) are `!Send` and
/// so only ever touched on the loop thread — never moved into a pool closure.
#[derive(Default)]
pub(crate) struct ServerRegistry {
    writers: Option<ThreadPool>,
    next: u64,
    servers: HashMap<u64, ServerEntry>,
    sockets: Arc<Mutex<LiveSockets>>,
    dispatched: HashMap<u32, TrackedSocket>,
}

// Track a socket from accept through the final write. Its shutdown handle can interrupt
// a blocking read without taking ownership from the reader or writer.
struct WatchedSocket {
    server: u64,
    task: TaskId,
    probe_allowed: bool,
    next_probe: Option<Instant>,
}

#[derive(Default)]
struct LiveSockets {
    next: u64,
    by_server: HashMap<u64, HashMap<u64, TcpStream>>,
    /// Bytes of `RESPONSE_PROBE_PREFIX` already written for the active request on a socket.
    prefix_sent: HashMap<u64, usize>,
    /// Socket id -> watch entry while its request is unanswered.
    watched: HashMap<u64, WatchedSocket>,
    /// Whether the thread that polls `watched` is running.
    watching: bool,
}

struct TrackedSocket {
    sockets: Arc<Mutex<LiveSockets>>,
    server: u64,
    id: u64,
    pending: Option<Vec<u8>>,
    reader: Option<mpsc::Sender<(TaskId, TcpStream, TrackedSocket)>>,
    probe_allowed: bool,
}

impl TrackedSocket {
    fn new(
        sockets: &Arc<Mutex<LiveSockets>>,
        server: u64,
        stream: &TcpStream,
    ) -> std::io::Result<Self> {
        let handle = stream.try_clone()?;
        let mut set = sockets.lock().expect("socket registry poisoned");
        let id = set.next;
        set.next += 1;
        set.by_server.entry(server).or_default().insert(id, handle);
        Ok(Self {
            sockets: Arc::clone(sockets),
            server,
            id,
            pending: None,
            reader: None,
            probe_allowed: false,
        })
    }
}

impl TrackedSocket {
    fn was_closed(&self) -> bool {
        !self
            .sockets
            .lock()
            .expect("socket registry poisoned")
            .by_server
            .get(&self.server)
            .is_some_and(|s| s.contains_key(&self.id))
    }
}

impl Drop for TrackedSocket {
    fn drop(&mut self) {
        let mut set = self.sockets.lock().expect("socket registry poisoned");
        set.watched.remove(&self.id);
        set.prefix_sent.remove(&self.id);
        if let Some(streams) = set.by_server.get_mut(&self.server) {
            streams.remove(&self.id);
            if streams.is_empty() {
                set.by_server.remove(&self.server);
            }
        }
    }
}

struct ServerEntry {
    #[cfg(target_os = "linux")]
    candidate: Option<plan::Candidate>,
    listener: Arc<TcpListener>,
    local_addr: SocketAddr,
    /// Flipped by `close()`; the accept loop checks it and stops re-arming.
    closed: Arc<AtomicBool>,
    /// The fixed JS `__dispatch(serverId, connId, ...)` callback (same for every accept of
    /// this server); it looks the user handler up by id.
    dispatch: Value,
    accept_task: Option<TaskId>,
    unref: bool,
}

impl ServerEntry {
    fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut address = self.local_addr;
        if address.ip().is_unspecified() {
            address.set_ip(if address.is_ipv4() {
                IpAddr::V4(Ipv4Addr::LOCALHOST)
            } else {
                IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
            });
        }
        let _ = TcpStream::connect_timeout(&address, Duration::from_secs(1));
    }
}

// An embedded runtime can now finish with an accept still blocked on an idle listener.
impl Drop for ServerRegistry {
    fn drop(&mut self) {
        for server in self.servers.values() {
            server.close();
        }
    }
}

/// What one accept task sends back to the loop (all fields `Send`).
struct AcceptTaskResult {
    server_id: u64,
    outcome: AcceptOutcome,
}

#[allow(
    clippy::large_enum_variant,
    reason = "Pass the accepted request inline without an allocation per connection"
)]
enum AcceptOutcome {
    /// A parsed request plus the still-open socket to answer on.
    Request(Accepted),
    /// The listener was shut down (or `accept()` failed): stop serving this server.
    Closed,
}

struct Accepted {
    stream: TcpStream,
    tracked: TrackedSocket,
    peer: SocketAddr,
    method: String,
    /// Absolute URL (`http://<host><target>`) so the JS `Request` constructor accepts it.
    url: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    head: Vec<u8>,
}

// ---- native ops -------------------------------------------------------------------------------

/// `__http_server.listen(hostname, port, dispatch)` -> `[serverId, boundPort]`. Binds, registers
/// the server, and arms the first accept. Throws if the bind fails.
pub(crate) fn op_server_listen(
    ctx: &mut Ctx,
    _this: Value,
    args: &[Value],
) -> Result<Value, Value> {
    let host = ctx
        .coerce_string(args.first().unwrap_or(&Value::Undefined))?
        .to_string();
    let port = match args.get(1) {
        Some(Value::Num(n)) if *n >= 0.0 && *n <= 65535.0 => *n as u16,
        _ => return Err(ctx.make_error("TypeError", "listen: port must be 0..=65535")),
    };
    let dispatch = match args.get(2) {
        Some(v) if v.is_callable() => v.clone(),
        _ => return Err(ctx.make_error("TypeError", "listen: dispatch must be a function")),
    };

    let listener = TcpListener::bind((host.as_str(), port))
        .map_err(|e| ctx.make_error("Error", format!("listen {host}:{port}: {e}")))?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| ctx.make_error("Error", format!("local_addr: {e}")))?;
    let listener = Arc::new(listener);
    let closed = Arc::new(AtomicBool::new(false));

    let id = {
        let reg = ctx
            .host_mut::<ServerRegistry>()
            .expect("web installs ServerRegistry");
        let id = reg.next;
        reg.next += 1;
        reg.servers.insert(
            id,
            ServerEntry {
                #[cfg(target_os = "linux")]
                candidate: None,
                listener: Arc::clone(&listener),
                local_addr,
                closed: Arc::clone(&closed),
                dispatch: dispatch.clone(),
                accept_task: None,
                unref: false,
            },
        );
        id
    };

    #[cfg(target_os = "linux")]
    let compiled = args
        .get(3)
        .and_then(|handler| plan::install(ctx, id, handler));
    #[cfg(target_os = "linux")]
    if let Some(handler) = compiled {
        reactor::arm(ctx, id, listener, closed, local_addr, dispatch, handler)?;
    } else {
        arm_accept(ctx, id, listener, closed, local_addr, dispatch)?;
    }
    #[cfg(not(target_os = "linux"))]
    arm_accept(ctx, id, listener, closed, local_addr, dispatch)?;

    Ok(ctx.make_array(vec![
        Value::Num(id as f64),
        Value::Num(local_addr.port() as f64),
    ]))
}

/// `__http_server.respond(connId, status, statusText, headers, body, resolve, reject)`.
/// Serializes the response and writes it off the loop thread; the promise settles when the write
/// finishes (or the client hung up). The socket is taken out of the resource table here, so a
/// second respond on the same connection rejects.
pub(crate) fn op_server_respond(
    ctx: &mut Ctx,
    _this: Value,
    args: &[Value],
) -> Result<Value, Value> {
    let conn_id = match args.first() {
        Some(Value::Num(n)) if *n >= 0.0 => *n as u32,
        _ => return Err(ctx.make_error("TypeError", "respond: bad connection id")),
    };
    let status = match args.get(1) {
        Some(Value::Num(n)) if *n >= 100.0 && *n <= 999.0 => *n as u16,
        _ => return Err(ctx.make_error("TypeError", "respond: status must be 100..=999")),
    };
    let status_text = ctx
        .coerce_string(args.get(2).unwrap_or(&Value::Undefined))?
        .to_string();
    let headers = read_header_pairs(ctx, args.get(3).unwrap_or(&Value::Undefined))?;
    let body = match args.get(4) {
        None | Some(Value::Undefined) | Some(Value::Null) => Vec::new(),
        Some(v) => ctx.typed_array_bytes(v).unwrap_or_default(),
    };
    let (resolve, reject) = match (args.get(5), args.get(6)) {
        (Some(res), Some(rej)) if res.is_callable() && rej.is_callable() => {
            (res.clone(), rej.clone())
        }
        _ => return Err(ctx.make_error("TypeError", "respond expects (resolve, reject)")),
    };

    // Take ownership of the socket (removing it from the table); `Rc::try_unwrap` succeeds
    // because the table held the only reference.
    let stream = ctx
        .resource_table()
        .close(conn_id)
        .and_then(|rc| rc.downcast::<TcpStream>().ok())
        .and_then(|rc| std::rc::Rc::try_unwrap(rc).ok());
    let Some(stream) = stream else {
        return Err(ctx.make_error(
            "TypeError",
            "respond: unknown or already-answered connection",
        ));
    };

    let (tracked, prefix_sent) = take_dispatched(ctx, conn_id)?;
    let reusable = tracked.as_ref().is_some_and(|t| t.pending.is_some())
        && status >= 200
        && allows_reuse(&headers, body.len());
    let bytes = build_response(status, &status_text, &headers, &body, reusable);
    let skip = if prefix_sent <= RESPONSE_PROBE_PREFIX.len()
        && bytes.starts_with(&RESPONSE_PROBE_PREFIX[..prefix_sent])
    {
        prefix_sent
    } else {
        0
    };

    let id = TaskRegistry::register(ctx, resolve, Some(reject), decode_write, "WRITEWRAP")?;
    let spawn = ctx
        .op_state()
        .get::<CompletionSender>()
        .expect("runtime installs the completion sender")
        .clone();
    // Never queue writes behind fetches waiting for these responses. Lazily
    // share a bounded set of writers across all listeners in the realm.
    let writers = ctx
        .host_mut::<ServerRegistry>()
        .expect("server registry")
        .writers
        .get_or_insert_with(|| spawn.worker_pool(2));
    writers.spawn_blocking(id, move || {
        Box::new(write_response(&stream, &bytes[skip..]).map(|()| {
            if reusable {
                tracked.map(|tracked| (stream, tracked))
            } else {
                let _ = stream.shutdown(Shutdown::Both);
                None
            }
        }))
    });

    Ok(Value::Undefined)
}

/// `__http_server.close(serverId)`. Flags the listener closed and pokes it with a throwaway
/// connection so the blocked `accept()` wakes, sees the flag, and stops re-arming.
pub(crate) fn op_server_close(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let id = match args.first() {
        Some(Value::Num(n)) if *n >= 0.0 => *n as u64,
        _ => return Ok(Value::Undefined),
    };
    if let Some(server) = ctx
        .host_mut::<ServerRegistry>()
        .and_then(|reg| reg.servers.get(&id))
    {
        server.close();
    }
    Ok(Value::Undefined)
}

/// Change only this listener's accept task; pending response writes remain referenced.
pub(crate) fn op_server_ref(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let [Value::Num(id), Value::Bool(referenced), ..] = args else {
        return Ok(Value::Undefined);
    };
    if let Some(task) = ctx
        .host_mut::<ServerRegistry>()
        .and_then(|reg| reg.servers.get_mut(&(*id as u64)))
        .and_then(|server| {
            server.unref = !*referenced;
            server.accept_task
        })
    {
        let tasks = ctx.host_mut::<TaskRegistry>().expect("task registry");
        if *referenced {
            tasks.set_ref(task);
        } else {
            tasks.set_unref(task);
        }
    }
    Ok(Value::Undefined)
}

/// Close existing HTTP connections, not the listener or upgraded sockets.
pub(crate) fn op_server_close_connections(
    ctx: &mut Ctx,
    _this: Value,
    args: &[Value],
) -> Result<Value, Value> {
    let Some(Value::Num(server)) = args.first() else {
        return Ok(Value::Undefined);
    };
    let server = *server as u64;
    let reg = ctx.host_mut::<ServerRegistry>().expect("server registry");
    let handles = reg
        .sockets
        .lock()
        .expect("socket registry poisoned")
        .by_server
        .remove(&server);
    if let Some(handles) = handles {
        for stream in handles.values() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
    let resources: Vec<_> = reg
        .dispatched
        .iter()
        .filter_map(|(&rid, socket)| (socket.server == server).then_some(rid))
        .collect();
    for rid in resources {
        let _ = take_dispatched(ctx, rid)?;
        ctx.resource_table().close(rid);
    }
    Ok(Value::Undefined)
}

/// Upgrades take ownership of the socket and are not subject to HTTP shutdown.
pub(crate) fn op_server_detach(
    ctx: &mut Ctx,
    _this: Value,
    args: &[Value],
) -> Result<Value, Value> {
    if let Some(Value::Num(id)) = args.first() {
        let _ = take_dispatched(ctx, *id as u32)?;
    }
    Ok(Value::Undefined)
}

/// Stop tracking an unanswered request, which also releases its disconnect callback and returns
/// how many bytes of `RESPONSE_PROBE_PREFIX` were already written for it.
fn take_dispatched(ctx: &mut Ctx, conn_id: u32) -> Result<(Option<TrackedSocket>, usize), Value> {
    let Some(tracked) = ctx
        .host_mut::<ServerRegistry>()
        .expect("server registry")
        .dispatched
        .remove(&conn_id)
    else {
        return Ok((None, 0));
    };
    let (watch, prefix_sent) = {
        let mut set = tracked.sockets.lock().expect("socket registry poisoned");
        let watch = set.watched.remove(&tracked.id);
        let prefix_sent = set.prefix_sent.remove(&tracked.id).unwrap_or(0);
        (watch, prefix_sent)
    };
    if let Some(entry) = watch {
        cancel_watch(ctx, entry.task)?;
    }
    Ok((Some(tracked), prefix_sent))
}

fn cancel_watch(ctx: &mut Ctx, task: TaskId) -> Result<(), Value> {
    if let Some(entry) = ctx
        .host_mut::<TaskRegistry>()
        .expect("task registry")
        .take(task)
    {
        entry.scope.destroy(ctx)?;
    }
    Ok(())
}

/// `__http_server.watch(connId, onDisconnect)`. Calls back once if the client disconnects before
/// the request is answered. Returns true, without a callback, if it is already gone.
pub(crate) fn op_server_watch(ctx: &mut Ctx, _this: Value, args: &[Value]) -> Result<Value, Value> {
    let [Value::Num(conn_id), callback, ..] = args else {
        return Ok(Value::Bool(false));
    };
    // Registration can run JS async hooks. Look up the connection afterwards, outside the lock.
    let task = TaskRegistry::register(
        ctx,
        callback.clone(),
        None,
        |_, _| Ok(vec![]),
        "HTTPINCOMINGMESSAGE",
    )?;
    let Some((server, id, sockets, probe_allowed)) = ctx
        .host_mut::<ServerRegistry>()
        .and_then(|reg| reg.dispatched.get(&(*conn_id as u32)))
        .map(|s| (s.server, s.id, Arc::clone(&s.sockets), s.probe_allowed))
    else {
        cancel_watch(ctx, task)?;
        return Ok(Value::Bool(false));
    };
    let mut live = sockets.lock().expect("socket registry poisoned");
    let disconnected = live
        .by_server
        .get(&server)
        .and_then(|streams| streams.get(&id))
        .is_some_and(|stream| peer_state(stream, false).0);
    if disconnected {
        drop(live);
        cancel_watch(ctx, task)?;
        return Ok(Value::Bool(true));
    }

    live.watched.insert(
        id,
        WatchedSocket {
            server,
            task,
            probe_allowed,
            next_probe: None,
        },
    );
    if !live.watching {
        live.watching = true;
        let done = ctx
            .op_state()
            .get::<CompletionSender>()
            .expect("completion sender")
            .clone();
        let sockets = Arc::clone(&sockets);
        std::thread::spawn(move || watch_disconnects(&sockets, &done));
    }
    Ok(Value::Bool(false))
}

/// One thread serves every watched socket in the realm and exits once none are left.
fn watch_disconnects(sockets: &Mutex<LiveSockets>, done: &CompletionSender) {
    loop {
        std::thread::sleep(DISCONNECT_POLL);
        let mut live = sockets.lock().expect("socket registry poisoned");
        let watched: Vec<_> = live
            .watched
            .iter()
            .map(|(&id, entry)| (id, entry.server, entry.probe_allowed, entry.next_probe))
            .collect();
        let mut gone = Vec::new();
        for (id, server, probe_allowed, next_probe) in watched {
            let Some(stream) = live
                .by_server
                .get(&server)
                .and_then(|streams| streams.get(&id))
            else {
                gone.push(id);
                continue;
            };
            let sent = live.prefix_sent.get(&id).copied().unwrap_or(0);
            let watch_fin = probe_allowed && next_probe.is_none();
            let (disconnected, write_closed) = peer_state(stream, watch_fin);
            if disconnected {
                gone.push(id);
                continue;
            }
            let due = next_probe.map_or(write_closed, |at| Instant::now() >= at);
            if due && probe_allowed && sent < RESPONSE_PROBE_PREFIX.len() {
                // FIN alone is ambiguous: shutdown(SHUT_WR) and close() look the same until we
                // write. Sending the next byte of the real HTTP/1.1 status line lets a fully
                // closed peer's TCP stack send a reset, while a half-closed peer simply buffers
                // the start of its actual final response with no synthetic 100 Continue.
                let mut stream = stream;
                if stream
                    .write_all(&RESPONSE_PROBE_PREFIX[sent..sent + 1])
                    .is_err()
                {
                    gone.push(id);
                } else {
                    live.prefix_sent.insert(id, sent + 1);
                    if let Some(entry) = live.watched.get_mut(&id) {
                        // A reader can drain a probe and close later without another FIN.
                        // Space out subsequent rounds to conserve the finite status prefix.
                        let count = sent + 1;
                        let delay = if count.is_multiple_of(PROBE_STEPS) {
                            Duration::from_millis(250 << (count / PROBE_STEPS - 1))
                        } else {
                            Duration::ZERO
                        };
                        entry.next_probe = Some(Instant::now() + delay);
                    }
                }
            }
        }
        for id in gone {
            if let Some(entry) = live.watched.remove(&id) {
                done.post(entry.task, true, |ctx, callback| {
                    ctx.invoke(callback, Value::Undefined, &[]).map(|_| ())
                });
            }
        }
        if live.watched.is_empty() {
            live.watching = false;
            return;
        }
    }
}

/// Return (fully disconnected, peer closed its sending side). Reads nothing, so pipelined
/// requests stay queued and do not hide the close.
fn peer_state(stream: &TcpStream, watch_fin: bool) -> (bool, bool) {
    #[cfg(unix)]
    use std::os::fd::AsRawFd;
    #[cfg(windows)]
    use std::os::windows::io::AsRawSocket;
    #[cfg(unix)]
    type Handle = i32;
    #[cfg(windows)]
    type Handle = usize;
    #[repr(C)]
    struct PollFd {
        fd: Handle,
        events: i16,
        returned: i16,
    }
    #[cfg(windows)]
    #[link(name = "ws2_32")]
    extern "system" {
        #[link_name = "WSAPoll"]
        fn poll(fds: *mut PollFd, count: u32, timeout: i32) -> i32;
    }
    #[cfg(target_vendor = "apple")]
    type PollCount = u32;
    #[cfg(all(unix, not(target_vendor = "apple")))]
    type PollCount = std::os::raw::c_ulong;
    #[cfg(unix)]
    extern "C" {
        fn poll(fds: *mut PollFd, count: PollCount, timeout: i32) -> i32;
    }
    // A peer's FIN only closes its sending side: it may still be waiting for our response.
    // Never treat ordinary readability (POLLIN/POLLRDNORM) as FIN, because unread pipelined
    // request bytes also make the socket readable while the client stays open.
    // - Linux reports FIN as POLLRDHUP (on request) and reset/hangup as POLLERR | POLLHUP.
    // - Non-Linux Unix reports FIN as POLLHUP when POLLIN is requested, and errors as POLLERR.
    // - Windows WSAPoll reports POLLERR/POLLHUP automatically with events = 0.
    #[cfg(target_os = "linux")]
    let (events, err_mask, fin_mask) = (if watch_fin { 0x2000 } else { 0 }, 0x8 | 0x10, 0x2000);
    #[cfg(all(unix, not(target_os = "linux")))]
    let (events, err_mask, fin_mask) = (if watch_fin { 0x1 } else { 0 }, 0x8, 0x10);
    #[cfg(windows)]
    let (events, err_mask, fin_mask) = (0, 0x1, 0x2);
    #[cfg(unix)]
    let fd = stream.as_raw_fd();
    #[cfg(windows)]
    let fd = stream.as_raw_socket() as Handle;
    let mut entry = PollFd {
        fd,
        events,
        returned: 0,
    };
    // SAFETY: The socket is live, the count matches the single entry, and a zero timeout
    // returns at once.
    let ready = unsafe { poll(&mut entry, 1, 0) };
    let returned = if ready > 0 { entry.returned } else { 0 };
    #[cfg(target_os = "linux")]
    let disconnected = returned & err_mask != 0;
    #[cfg(not(target_os = "linux"))]
    let disconnected = returned & err_mask != 0 || stream.take_error().ok().flatten().is_some();
    let write_closed = watch_fin && returned & fin_mask != 0;
    (disconnected, write_closed)
}

/// `__http_server.version()` -> the runtime version string (backs `Lumen.version`).
pub(crate) fn op_server_version(
    _ctx: &mut Ctx,
    _this: Value,
    _args: &[Value],
) -> Result<Value, Value> {
    Ok(Value::from_string(env!("CARGO_PKG_VERSION").to_string()))
}

// ---- completion decoders (run on the loop thread with &mut Ctx) --------------------------------

/// Settle one accept: on a request, stash the socket, re-arm the next accept, and return the
/// args for `__dispatch(serverId, connId, method, url, headers, body, remoteHost, remotePort)`.
/// On close, return `[serverId, -1]` (JS resolves `finished`) and do not re-arm.
fn decode_accept(
    ctx: &mut Ctx,
    payload: Box<dyn std::any::Any + Send>,
) -> Result<Vec<Value>, Value> {
    let AcceptTaskResult { server_id, outcome } = *payload
        .downcast::<AcceptTaskResult>()
        .expect("accept payload");

    let accepted = match outcome {
        AcceptOutcome::Closed => {
            if let Some(reg) = ctx.host_mut::<ServerRegistry>() {
                reg.servers.remove(&server_id);
            }
            return Ok(vec![Value::Num(server_id as f64), Value::Num(-1.0)]);
        }
        AcceptOutcome::Request(accepted) => accepted,
    };

    // Re-arm the next accept from the still-live server entry (a concurrent close removes the
    // entry, in which case this connection is the last one we serve).
    let rearm = ctx
        .host_mut::<ServerRegistry>()
        .and_then(|reg| reg.servers.get(&server_id))
        .map(|e| {
            (
                Arc::clone(&e.listener),
                Arc::clone(&e.closed),
                e.local_addr,
                e.dispatch.clone(),
            )
        });

    if let Some((listener, closed, local_addr, dispatch)) = rearm {
        arm_accept(ctx, server_id, listener, closed, local_addr, dispatch)?;
    }

    dispatch_request(ctx, server_id, accepted)
}

fn dispatch_request(
    ctx: &mut Ctx,
    server_id: u64,
    accepted: Accepted,
) -> Result<Vec<Value>, Value> {
    if accepted.tracked.was_closed() {
        // A force-close happened after parsing but before JS dispatch.
        return Ok(vec![Value::Num(server_id as f64), Value::Num(-2.0)]);
    }
    let peer = accepted.peer;
    let method = accepted.method;
    let url = accepted.url;
    let header_pairs = accepted.headers;
    let body = accepted.body;
    let conn_id = ctx.resource_table().add(accepted.stream);
    ctx.host_mut::<ServerRegistry>()
        .expect("server registry")
        .dispatched
        .insert(conn_id, accepted.tracked);

    let headers_val = header_pairs_to_js(ctx, header_pairs);
    let body_val = if body.is_empty() {
        Value::Undefined
    } else {
        ctx.make_uint8array(&body)?
    };
    Ok(vec![
        Value::Num(server_id as f64),
        Value::Num(conn_id as f64),
        Value::from_string(method),
        Value::from_string(url),
        headers_val,
        body_val,
        Value::from_string(peer.ip().to_string()),
        Value::Num(peer.port() as f64),
        if accepted.head.is_empty() {
            Value::Undefined
        } else {
            ctx.make_uint8array(&accepted.head)?
        },
    ])
}

/// Settle a response write: `resolve()` on success, `reject(error)` if the socket write failed
/// (client hung up mid-response, etc.).
fn decode_write(
    ctx: &mut Ctx,
    payload: Box<dyn std::any::Any + Send>,
) -> Result<Vec<Value>, Value> {
    match *payload
        .downcast::<Result<Option<(TcpStream, TrackedSocket)>, String>>()
        .expect("write payload")
    {
        Ok(socket) => {
            if let Some((stream, tracked)) = socket {
                arm_next_request(ctx, stream, tracked)?;
            }
            Ok(vec![])
        }
        Err(message) => Err(ctx.make_error("Error", message)),
    }
}

// ---- helpers ----------------------------------------------------------------------------------

// Wait off the writer pool so idle connections cannot stall unrelated responses.
// The listener already has a pending accept. This completion only dispatches.
fn arm_next_request(
    ctx: &mut Ctx,
    stream: TcpStream,
    mut tracked: TrackedSocket,
) -> Result<(), Value> {
    let server_id = tracked.server;
    let Some(server) = ctx
        .host_mut::<ServerRegistry>()
        .and_then(|reg| reg.servers.get(&server_id))
    else {
        return Ok(());
    };
    if server.closed.load(Ordering::SeqCst) {
        return Ok(());
    }
    let dispatch = server.dispatch.clone();
    // The socket owns the only sender between reads. Dropping it (close,
    // upgrade, failed write) retires the worker without joining on the JS thread.
    if tracked.reader.is_none() {
        let host = server.local_addr.to_string();
        let done = ctx
            .op_state()
            .get::<CompletionSender>()
            .expect("completion sender")
            .clone();
        let (tx, rx) = mpsc::channel::<(TaskId, TcpStream, TrackedSocket)>();
        tracked.reader = Some(tx);
        std::thread::spawn(move || {
            while let Ok((id, stream, mut tracked)) = rx.recv() {
                let accepted = (|| {
                    let peer = stream.peer_addr().ok()?;
                    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
                    let (method, url, headers, body, head) =
                        read_request(&stream, &host, &mut tracked).ok()?;
                    Some(Accepted {
                        stream,
                        tracked,
                        peer,
                        method,
                        url,
                        headers,
                        body,
                        head,
                    })
                })();
                if !done.complete(id, Box::new((server_id, accepted))) {
                    break;
                }
            }
        });
    }
    let id = TaskRegistry::register(
        ctx,
        dispatch,
        None,
        decode_next_request,
        "HTTPINCOMINGMESSAGE",
    )?;
    ctx.host_mut::<TaskRegistry>().unwrap().set_unref(id);
    let reader = tracked.reader.as_ref().unwrap().clone();
    if reader.send((id, stream, tracked)).is_err() {
        ctx.host_mut::<TaskRegistry>().unwrap().take(id);
    }
    Ok(())
}

fn decode_next_request(
    ctx: &mut Ctx,
    payload: Box<dyn std::any::Any + Send>,
) -> Result<Vec<Value>, Value> {
    let (id, request) = *payload
        .downcast::<(u64, Option<Accepted>)>()
        .expect("next request");
    if let Some(request) = request {
        if ctx
            .host_mut::<ServerRegistry>()
            .and_then(|reg| reg.servers.get(&id))
            .is_some_and(|server| !server.closed.load(Ordering::SeqCst))
        {
            return dispatch_request(ctx, id, request);
        }
    }
    Ok(vec![Value::Num(id as f64), Value::Num(-2.0)])
}

/// Register a fresh accept task (its `on_ok` is `dispatch`) and spawn it off the loop thread.
fn arm_accept(
    ctx: &mut Ctx,
    server_id: u64,
    listener: Arc<TcpListener>,
    closed: Arc<AtomicBool>,
    local_addr: SocketAddr,
    dispatch: Value,
) -> Result<(), Value> {
    let id = TaskRegistry::register(ctx, dispatch, None, decode_accept, "TCPSERVERWRAP")?;
    let server = ctx
        .host_mut::<ServerRegistry>()
        .and_then(|reg| reg.servers.get_mut(&server_id))
        .expect("accept is armed for a registered listener");
    server.accept_task = Some(id);
    if server.unref {
        ctx.host_mut::<TaskRegistry>()
            .expect("task registry")
            .set_unref(id);
    }
    let spawn = ctx
        .op_state()
        .get::<CompletionSender>()
        .expect("runtime installs the completion sender")
        .clone();
    let fallback_host = local_addr.to_string();
    let sockets = Arc::clone(
        &ctx.host_mut::<ServerRegistry>()
            .expect("server registry")
            .sockets,
    );
    spawn.run_blocking(id, move || {
        Box::new(AcceptTaskResult {
            server_id,
            outcome: accept_one(&listener, &closed, &fallback_host, &sockets, server_id),
        })
    });
    Ok(())
}

/// Accept and parse exactly one good request (answering malformed ones with 400 inline and
/// moving on), or report the listener as closed.
fn accept_one(
    listener: &TcpListener,
    closed: &AtomicBool,
    fallback_host: &str,
    sockets: &Arc<Mutex<LiveSockets>>,
    server_id: u64,
) -> AcceptOutcome {
    loop {
        let (stream, peer) = match listener.accept() {
            Ok(pair) => pair,
            Err(_) => return AcceptOutcome::Closed,
        };
        let Ok(mut tracked) = TrackedSocket::new(sockets, server_id, &stream) else {
            continue;
        };
        if closed.load(Ordering::SeqCst) {
            return AcceptOutcome::Closed; // woken by close()'s throwaway connection
        }
        stream.set_read_timeout(Some(READ_TIMEOUT)).ok();
        match read_request(&stream, fallback_host, &mut tracked) {
            Ok((method, url, headers, body, head)) => {
                return AcceptOutcome::Request(Accepted {
                    stream,
                    tracked,
                    peer,
                    method,
                    url,
                    headers,
                    body,
                    head,
                })
            }
            Err(msg) if msg == INVALID_HEADER_TOKEN => {
                // An empty method cannot be a parsed request. Pass the live
                // socket to JS for clientError or the default 400 response.
                return AcceptOutcome::Request(Accepted {
                    stream,
                    tracked,
                    peer,
                    method: String::new(),
                    url: String::new(),
                    headers: Vec::new(),
                    body: Vec::new(),
                    head: Vec::new(),
                });
            }
            Err(msg) => {
                let _ = write_simple(&stream, 400, "Bad Request", msg.as_bytes());
                // Keep serving: fall through to accept the next connection.
            }
        }
    }
}

const INVALID_HEADER_TOKEN: &str = "Invalid header token";

/// Parse a request off the socket: request line, headers, and a Content-Length/chunked body.
/// Returns the method, URL, headers, body and buffered bytes after the request.
#[allow(clippy::type_complexity)]
fn read_request(
    stream: &TcpStream,
    fallback_host: &str,
    tracked: &mut TrackedSocket,
) -> Result<(String, String, Vec<(String, String)>, Vec<u8>, Vec<u8>), String> {
    tracked.probe_allowed = false;
    let prefix = tracked.pending.take().unwrap_or_default();
    let mut reader = BufReader::new(prefix.as_slice().chain(stream));

    let mut request_line = String::new();
    let n = reader
        .read_line(&mut request_line)
        .map_err(|e| format!("read request line: {e}"))?;
    if n == 0 {
        return Err("empty request".to_string());
    }
    let mut parts = request_line.trim_end().split(' ');
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let version = parts.next().unwrap_or("");
    let http_11 = version.eq_ignore_ascii_case("HTTP/1.1");
    if method.is_empty() {
        return Err("malformed request line".to_string());
    }

    let mut headers = Vec::new();
    let mut header_bytes = request_line.len();
    loop {
        let mut line = String::new();
        let hn = reader
            .read_line(&mut line)
            .map_err(|e| format!("read headers: {e}"))?;
        if hn == 0 {
            break; // EOF before the blank line: tolerate it
        }
        header_bytes += hn;
        if header_bytes > MAX_HEADER_BYTES {
            return Err("request headers too large".to_string());
        }
        // Take off the line ending and nothing else: another CR belongs to the header.
        let line = line.strip_suffix('\n').unwrap_or(&line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(INVALID_HEADER_TOKEN.into());
        };
        if !crate::valid_header_name(name) {
            return Err(INVALID_HEADER_TOKEN.into());
        }
        // `Headers` rejects these too, but by then the request has reached the handler.
        if value.contains(['\0', '\r']) {
            return Err(INVALID_HEADER_TOKEN.into());
        }
        headers.push((
            name.to_string(),
            value.trim_matches([' ', '\t']).to_string(),
        ));
    }
    // Upgraded and tunneled (CONNECT) sockets leave HTTP framing, so never write response bytes
    // from the disconnect watcher on them.
    tracked.probe_allowed =
        header(&headers, "upgrade").is_none() && !method.eq_ignore_ascii_case("CONNECT");

    let host = match header(&headers, "host") {
        Some(host) => host,
        None if http_11 => {
            return Err("missing Host header".to_string());
        }
        None => fallback_host.to_string(),
    };
    let url = if target.starts_with("http://") || target.starts_with("https://") {
        target // absolute-form (proxy requests)
    } else if target.starts_with('/') {
        format!("http://{host}{target}")
    } else {
        // authority-form (CONNECT) or asterisk-form: not meaningfully routable; give a URL the
        // Request constructor still accepts.
        format!("http://{host}/{target}")
    };

    let body = read_request_body(&mut reader, &headers, &method)?;
    // Bound concurrent readers per server. A response beyond the limit closes normally.
    if version == "HTTP/1.1"
        && !method.eq_ignore_ascii_case("CONNECT")
        // A handler can supply body bytes for HEAD that the client will never consume.
        && !method.eq_ignore_ascii_case("HEAD")
        && allows_reuse(&headers, body.len())
        && tracked
            .sockets
            .lock()
            .expect("socket registry")
            .by_server
            .get(&tracked.server)
            .is_some_and(|sockets| sockets.len() <= 64)
    {
        tracked.pending = Some(reader.buffer().to_vec());
    }
    // Preserve any bytes already read past the upgrade headers for the new protocol.
    Ok((
        method.to_ascii_uppercase(),
        url,
        headers,
        body,
        reader.buffer().to_vec(),
    ))
}

fn read_request_body(
    reader: &mut impl BufRead,
    headers: &[(String, String)],
    method: &str,
) -> Result<Vec<u8>, String> {
    if method.eq_ignore_ascii_case("GET") || method.eq_ignore_ascii_case("HEAD") {
        return Ok(Vec::new());
    }
    if header(headers, "transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        return read_chunked(reader).map_err(|e| format!("chunked body: {e}"));
    }
    match header(headers, "content-length").and_then(|v| v.parse::<u64>().ok()) {
        Some(len) => {
            let mut body = vec![0u8; len.min(MAX_BODY) as usize];
            std::io::Read::read_exact(reader, &mut body).map_err(|e| format!("read body: {e}"))?;
            Ok(body)
        }
        // No framing on a request means no body (unlike a response, there is no read-to-EOF).
        None => Ok(Vec::new()),
    }
}

// Reusing a socket with unconsumed body bytes would parse them as another request.
fn allows_reuse(headers: &[(String, String)], len: usize) -> bool {
    let mut length = None;
    for (key, value) in headers {
        if key.eq_ignore_ascii_case("connection") {
            if !value.eq_ignore_ascii_case("keep-alive") {
                return false;
            }
        } else if key.eq_ignore_ascii_case("transfer-encoding")
            || key.eq_ignore_ascii_case("upgrade")
        {
            return false;
        } else if key.eq_ignore_ascii_case("content-length") {
            if length.is_some() || value.parse::<usize>() != Ok(len) {
                return false;
            }
            length = Some(len);
        }
    }
    true
}

/// Serialize a response. We own `Connection`/`Transfer-Encoding` and add `Content-Length` and a
/// `Server` header when the handler didn't set them; everything else the handler chose passes
/// through verbatim.
fn build_response(
    status: u16,
    status_text: &str,
    headers: &[(String, String)],
    body: &[u8],
    reusable: bool,
) -> Vec<u8> {
    let reason = if status_text.is_empty() {
        reason_phrase(status)
    } else {
        status_text
    };
    let mut out = Vec::with_capacity(body.len() + 256);
    write!(out, "HTTP/1.1 {status} {reason}\r\n").unwrap();

    let (mut has_content_length, mut has_server) = (false, false);
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("connection") || k.eq_ignore_ascii_case("transfer-encoding") {
            continue; // we own connection framing
        }
        has_content_length |= k.eq_ignore_ascii_case("content-length");
        has_server |= k.eq_ignore_ascii_case("server");
        out.extend_from_slice(k.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(v.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    if !has_content_length {
        write!(out, "Content-Length: {}\r\n", body.len()).unwrap();
    }
    if !has_server {
        out.extend_from_slice(
            concat!("Server: lumen/", env!("CARGO_PKG_VERSION"), "\r\n").as_bytes(),
        );
    }
    if reusable {
        out.extend_from_slice(b"Connection: keep-alive\r\n\r\n");
    } else {
        out.extend_from_slice(b"Connection: close\r\n\r\n");
    }
    out.extend_from_slice(body);
    out
}

/// A bare status-only response used for the inline 400 path.
fn simple_response(status: u16, reason: &str, body: &[u8]) -> Vec<u8> {
    let mut bytes = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

fn write_simple(stream: &TcpStream, status: u16, reason: &str, body: &[u8]) -> std::io::Result<()> {
    let mut s = stream;
    s.write_all(&simple_response(status, reason, body))?;
    s.flush()?;
    let _ = stream.shutdown(Shutdown::Both);
    Ok(())
}

fn write_response(stream: &TcpStream, bytes: &[u8]) -> Result<(), String> {
    stream
        .set_write_timeout(Some(READ_TIMEOUT))
        .map_err(|e| e.to_string())?;
    let mut s = stream;
    s.write_all(bytes)
        .map_err(|e| format!("response write: {e}"))?;
    s.flush().map_err(|e| e.to_string())
}

fn header(headers: &[(String, String)], name: &str) -> Option<String> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
}

fn header_pairs_to_js(ctx: &Ctx, headers: Vec<(String, String)>) -> Value {
    let pairs = headers
        .into_iter()
        .map(|(k, v)| ctx.make_array(vec![Value::from_string(k), Value::from_string(v)]))
        .collect();
    ctx.make_array(pairs)
}

/// The default reason phrase for the common statuses; anything else gets an empty phrase (valid
/// per HTTP — clients ignore it).
fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        410 => "Gone",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn socket_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(addr).unwrap();
        let (server, _) = listener.accept().unwrap();
        (server, client)
    }

    fn wait_peer_state(stream: &TcpStream, watch_fin: bool, pred: impl Fn((bool, bool)) -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            let state = peer_state(stream, watch_fin);
            if pred(state) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for peer_state, last={state:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn reuse_requires_unambiguous_framing() {
        assert!(allows_reuse(&[], 0));
        let length = ("Content-Length".to_string(), "3".to_string());
        assert!(allows_reuse(std::slice::from_ref(&length), 3));
        assert!(!allows_reuse(std::slice::from_ref(&length), 0));
        assert!(!allows_reuse(&[length.clone(), length], 3));
        for (key, value) in [
            ("Connection", "close"),
            ("connection", "keep-alive, close"),
            ("Upgrade", "websocket"),
            ("Transfer-Encoding", "chunked"),
            ("Content-Length", "invalid"),
        ] {
            assert!(!allows_reuse(&[(key.into(), value.into())], 0));
        }
    }

    #[test]
    fn peer_state_ignores_unread_pipelined_bytes_while_open() {
        let (mut server, mut client) = socket_pair();
        client
            .write_all(b"GET /first HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\n\r\n")
            .unwrap();
        let mut buf = [0u8; 128];
        let _ = server.read(&mut buf).unwrap();
        client
            .write_all(b"GET /second HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(peer_state(&server, true), (false, false));
    }

    #[test]
    fn peer_state_reports_write_closed_on_half_close_and_preserves_response() {
        let (mut server, mut client) = socket_pair();
        client
            .write_all(b"GET /half HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut buf = [0u8; 128];
        let _ = server.read(&mut buf).unwrap();
        client.shutdown(Shutdown::Write).unwrap();

        wait_peer_state(&server, true, |(disconnected, write_closed)| {
            !disconnected && write_closed
        });
        server
            .write_all(&RESPONSE_PROBE_PREFIX[..PROBE_STEPS])
            .unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(!peer_state(&server, false).0);

        let response = build_response(200, "OK", &[], b"delayed", false);
        server.write_all(&response[PROBE_STEPS..]).unwrap();
        server.shutdown(Shutdown::Both).unwrap();

        let mut received = Vec::new();
        client.read_to_end(&mut received).unwrap();
        assert_eq!(received, response);
        assert!(!String::from_utf8_lossy(&received).contains("100 Continue"));
    }

    #[test]
    fn peer_state_detects_full_disconnect_after_prefix_probe_with_pipelined_data() {
        let (mut server, mut client) = socket_pair();
        client
            .write_all(b"GET /first HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\n\r\n")
            .unwrap();
        let mut buf = [0u8; 128];
        let _ = server.read(&mut buf).unwrap();
        client
            .write_all(b"GET /second HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(peer_state(&server, true), (false, false));

        client.shutdown(Shutdown::Both).unwrap();
        drop(client);

        wait_peer_state(&server, true, |(_, write_closed)| write_closed);
        let mut disconnected = false;
        for step in 0..PROBE_STEPS {
            if server
                .write_all(&RESPONSE_PROBE_PREFIX[step..step + 1])
                .is_err()
            {
                disconnected = true;
                break;
            }
            let deadline = std::time::Instant::now() + Duration::from_millis(500);
            while std::time::Instant::now() < deadline {
                if peer_state(&server, false).0 {
                    disconnected = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            if disconnected {
                break;
            }
        }
        assert!(disconnected);
    }

    #[test]
    fn build_response_always_starts_with_probe_prefix() {
        for status in [200, 204, 400, 500] {
            let response = build_response(status, "", &[], b"body", false);
            assert!(
                response.starts_with(RESPONSE_PROBE_PREFIX),
                "status {status} response missing probe prefix"
            );
        }
    }
}
