//! Linux HTTP/1.1 transport for compiled handlers. A socket has exactly one owner.
//! Unsupported frames and rejected executions transfer it to the regular dispatcher
//! with the unconsumed prefix intact. No JS references leave the runtime thread.

use super::*;
use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;

mod frame;

// Keep the prefix within read_request's BufReader buffer so a fallback on the
// first frame can preserve every byte of a pipelined second request.
const CAPACITY: usize = 8192;
const IDLE_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct Request<'a> {
    pub method: &'a str,
    pub target: &'a str,
    pub headers: &'a [(&'a str, &'a str)],
    pub body: &'a [u8],
    pub keep_alive: bool,
}

pub(super) fn arm(
    ctx: &mut Ctx,
    server_id: u64,
    listener: Arc<TcpListener>,
    closed: Arc<AtomicBool>,
    local_addr: SocketAddr,
    dispatch: Value,
    handler: impl Fn(&Request<'_>, &mut Vec<u8>) -> bool + Send + 'static,
) -> Result<(), Value> {
    if listener.set_nonblocking(true).is_err() {
        return arm_accept(ctx, server_id, listener, closed, local_addr, dispatch);
    }
    let id = TaskRegistry::register(ctx, dispatch, None, decode_accept, "TCPSERVERWRAP")?;
    let reg = ctx.host_mut::<ServerRegistry>().expect("server registry");
    let sockets = Arc::clone(&reg.sockets);
    let server = reg.servers.get_mut(&server_id).expect("registered server");
    server.accept_task = Some(id);
    if server.unref {
        ctx.host_mut::<TaskRegistry>().unwrap().set_unref(id);
    }
    let done = ctx.op_state().get::<CompletionSender>().unwrap().clone();
    let worker = done.clone();
    done.run_blocking(id, move || {
        let mut clients = Vec::<Client>::new();
        let mut fds = Vec::new();
        // A slow unsupported body can hold a blocking reader until timeout.
        // Each outstanding handoff owns one clone, even before the JS loop wakes.
        let reads = Arc::new(());
        let host = local_addr.to_string();
        loop {
            let closing = closed.load(Ordering::Acquire);
            if closing {
                clients.retain(|c| !c.output.is_empty());
                if clients.is_empty() {
                    break;
                }
            }
            fds.clear();
            // Apply backpressure at accept, never by dropping an incoming frame.
            let slots = 256usize.saturating_sub(clients.len() + Arc::strong_count(&reads) - 1);
            let accepting = !closing && slots > 0;
            fds.push(PollFd::new(
                if accepting { listener.as_raw_fd() } else { -1 },
                READ,
            ));
            for client in &clients {
                let event = if client.output.is_empty() {
                    READ
                } else {
                    WRITE
                };
                fds.push(PollFd::new(client.stream.as_raw_fd(), event));
            }
            // SAFETY: fds contains exactly len initialized Linux pollfd entries. This
            // worker owns all sockets until the call returns, including during shutdown.
            if unsafe { poll(fds.as_mut_ptr(), fds.len() as _, 250) } < 0 {
                if io::Error::last_os_error().kind() == ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            let now = Instant::now();
            // Reverse traversal keeps the readiness indices valid across swap_remove.
            for index in (0..clients.len()).rev() {
                let client = &mut clients[index];
                if fds[index + 1].returned == 0 {
                    if now >= client.deadline {
                        if client.first && client.output.is_empty() && !closing {
                            // The ordinary first read reports a timeout as 400.
                            client.output =
                                build_response(400, "Bad Request", &[], b"read timeout", false);
                            client.keep_alive = false;
                            client.deadline = now + READ_TIMEOUT;
                        } else {
                            clients.swap_remove(index);
                        }
                    }
                    continue;
                }
                match client.drive(now, &closed, &handler) {
                    Action::Wait => continue,
                    Action::Close => drop(clients.swap_remove(index)),
                    Action::Dispatch => {
                        let client = clients.swap_remove(index);
                        client.dispatch(&worker, id, &host, Arc::clone(&reads));
                    }
                }
            }
            if fds[0].returned != 0 && !closed.load(Ordering::Acquire) {
                // Bound admission work to avoid starving established connections.
                for _ in 0..slots.min(32) {
                    match listener.accept() {
                        Ok((stream, peer)) => {
                            if let Ok(client) = Client::new(stream, peer, &sockets, server_id) {
                                clients.push(client);
                            }
                        }
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                        Err(_) => {
                            closed.store(true, Ordering::Release);
                            break;
                        }
                    }
                }
            }
        }
        Box::new(AcceptTaskResult {
            server_id,
            outcome: AcceptOutcome::Closed,
        })
    });
    Ok(())
}

const READ: i16 = 0x01;
const WRITE: i16 = 0x04;

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    returned: i16,
}

impl PollFd {
    fn new(fd: i32, events: i16) -> Self {
        Self {
            fd,
            events,
            returned: 0,
        }
    }
}

unsafe extern "C" {
    fn poll(fds: *mut PollFd, count: std::os::raw::c_ulong, timeout: i32) -> i32;
}

enum Action {
    Wait,
    Close,
    Dispatch,
}

struct Client {
    stream: TcpStream,
    peer: SocketAddr,
    tracked: TrackedSocket,
    input: Box<[u8; CAPACITY]>,
    start: usize,
    end: usize,
    output: Vec<u8>,
    sent: usize,
    first: bool,
    keep_alive: bool,
    deadline: Instant,
}

impl Client {
    fn new(
        stream: TcpStream,
        peer: SocketAddr,
        sockets: &Arc<Mutex<LiveSockets>>,
        server: u64,
    ) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        stream.set_nodelay(true)?;
        let tracked = TrackedSocket::new(sockets, server, &stream)?;
        Ok(Self {
            stream,
            peer,
            tracked,
            input: Box::new([0; CAPACITY]),
            start: 0,
            end: 0,
            output: Vec::with_capacity(512),
            sent: 0,
            first: true,
            keep_alive: true,
            deadline: Instant::now() + READ_TIMEOUT,
        })
    }

    // At most one socket read per readiness notification. Finish each response
    // before evaluating another frame, even when write backpressure intervenes.
    fn drive(
        &mut self,
        now: Instant,
        closed: &AtomicBool,
        handler: &impl Fn(&Request<'_>, &mut Vec<u8>) -> bool,
    ) -> Action {
        if self.output.is_empty() {
            if closed.load(Ordering::Acquire) {
                return Action::Close;
            }
            match self.stream.read(&mut self.input[self.end..]) {
                Ok(0) if self.end > 0 => return Action::Dispatch,
                // A connect followed by EOF is an empty request. Match read_request
                // without waking the realm and deoptimizing unrelated connections.
                Ok(0) if self.first => {
                    self.output = simple_response(400, "Bad Request", b"empty request");
                    self.keep_alive = false;
                }
                Ok(0) => return Action::Close,
                Ok(n) => self.end += n,
                Err(e) if retry(&e) => return Action::Wait,
                Err(_) => return Action::Close,
            }
            self.deadline = now
                + if self.first {
                    READ_TIMEOUT
                } else {
                    IDLE_TIMEOUT
                };
        }
        loop {
            if !self.output.is_empty() {
                match self.stream.write(&self.output[self.sent..]) {
                    Ok(0) => return Action::Close,
                    Ok(n) => self.sent += n,
                    Err(e) if retry(&e) => return Action::Wait,
                    Err(_) => return Action::Close,
                }
                if self.sent < self.output.len() {
                    self.deadline = now + READ_TIMEOUT;
                    return Action::Wait;
                }
                if !self.keep_alive {
                    return Action::Close;
                }
                self.output.clear();
                self.sent = 0;
                self.first = false;
                self.deadline = now + IDLE_TIMEOUT;
                if self.start == self.end {
                    self.start = 0;
                    self.end = 0;
                    return Action::Wait;
                }
            }
            if closed.load(Ordering::Acquire) {
                return Action::Close;
            }
            match frame::execute(&self.input[self.start..self.end], handler, &mut self.output) {
                frame::Result::Reply {
                    consumed,
                    keep_alive,
                } => {
                    self.start += consumed;
                    self.keep_alive = keep_alive;
                    self.deadline = now + READ_TIMEOUT;
                }
                frame::Result::Fallback => return Action::Dispatch,
                frame::Result::Incomplete => {
                    if self.start != 0 {
                        self.input.copy_within(self.start..self.end, 0);
                        self.end -= self.start;
                        self.start = 0;
                    }
                    return if self.end == CAPACITY {
                        Action::Dispatch
                    } else {
                        Action::Wait
                    };
                }
            }
        }
    }

    fn dispatch(self, done: &CompletionSender, id: TaskId, host: &str, permit: Arc<()>) {
        let Self {
            stream,
            peer,
            mut tracked,
            input,
            start,
            end,
            first,
            ..
        } = self;
        if stream.set_nonblocking(false).is_err() {
            return;
        }
        tracked.pending = Some(input[start..end].to_vec());
        let host = host.to_owned();
        done.post(id, false, move |ctx, callback| {
            if tracked.was_closed() {
                return Ok(());
            }
            if !first {
                return arm_next_request(ctx, stream, tracked);
            }
            // Use a separate task for this read. decode_accept would also
            // re-arm the listener, which remains owned by the reactor.
            let read = TaskRegistry::register(
                ctx,
                callback,
                None,
                decode_next_request,
                "HTTPINCOMINGMESSAGE",
            )?;
            ctx.host_mut::<TaskRegistry>().unwrap().set_unref(read);
            let sender = ctx.op_state().get::<CompletionSender>().unwrap().clone();
            if std::thread::Builder::new()
                .spawn(move || {
                    let _permit = permit;
                    let server = tracked.server;
                    stream.set_read_timeout(Some(READ_TIMEOUT)).ok();
                    let request = match read_request(&stream, &host, &mut tracked) {
                        Ok(fields) => Some(fields),
                        Err(msg) if msg == INVALID_HEADER_TOKEN => Some(Default::default()),
                        Err(msg) => {
                            let _ = write_simple(&stream, 400, "Bad Request", msg.as_bytes());
                            None
                        }
                    };
                    let accepted = request.map(|(method, url, headers, body, head)| Accepted {
                        stream,
                        tracked,
                        peer,
                        method,
                        url,
                        headers,
                        body,
                        head,
                    });
                    sender.complete(read, Box::new((server, accepted)));
                })
                .is_err()
            {
                ctx.host_mut::<TaskRegistry>().unwrap().take(read);
            }
            Ok(())
        });
    }
}

fn retry(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock)
}
