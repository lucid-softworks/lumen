//! HTTP/2 framing, connection and stream flow control for bodyless GETs.
use super::{hpack, ready, Command, Job, Reply, MAX_BODY};
use std::{
    collections::{HashMap, VecDeque},
    io::{self, Write},
    sync::{mpsc, Arc},
};

const WINDOW: u32 = 512 << 10;
type Result<T> = std::result::Result<T, &'static str>;
fn frame(out: &mut Vec<u8>, kind: u8, flags: u8, id: u32, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes()[1..]);
    out.extend([kind, flags]);
    out.extend(id.to_be_bytes());
    out.extend_from_slice(data);
}

struct Stream {
    job: Job,
    body: Option<mpsc::Sender<Vec<u8>>>,
    expected: Option<usize>,
    received: usize,
    available: u32,
}

struct Session {
    decoder: hpack::Decoder,
    streams: HashMap<u32, Stream>,
    pending: VecDeque<Job>,
    next: u32,
    limit: usize,
    fragment: Option<(u32, bool, Vec<u8>)>,
    output: Vec<u8>,
    credit: u32,
    draining: bool,
}

impl Session {
    fn new() -> Self {
        let mut output = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_vec();
        let mut settings = vec![0, 2, 0, 0, 0, 0, 0, 4]; // no push, larger initial window
        settings.extend(WINDOW.to_be_bytes());
        frame(&mut output, 4, 0, 0, &settings);
        frame(&mut output, 8, 0, 0, &((16u32 << 20) - 65535).to_be_bytes());
        Self {
            decoder: hpack::Decoder::new(),
            streams: HashMap::new(),
            pending: VecDeque::new(),
            next: 1,
            limit: 100,
            fragment: None,
            output,
            credit: 0,
            draining: false,
        }
    }
    fn schedule(&mut self) {
        while !self.draining && self.streams.len() < self.limit {
            let Some(job) = self.pending.pop_front() else {
                break;
            };
            let id = self.next;
            self.next += 2;
            frame(&mut self.output, 1, 5, id, &job.block);
            self.streams.insert(
                id,
                Stream {
                    job,
                    body: None,
                    expected: None,
                    received: 0,
                    available: WINDOW,
                },
            );
        }
    }
    fn command(&mut self, cmd: Command) -> bool {
        match cmd {
            Command::Start(job) => {
                if !self.draining {
                    self.pending.push_back(job)
                }
            }
            Command::Stop => return false,
            Command::Cancel(token) => {
                self.pending.retain(|j| !Arc::ptr_eq(&j.token, &token));
                if let Some((&id, _)) = self
                    .streams
                    .iter()
                    .find(|(_, s)| Arc::ptr_eq(&s.job.token, &token))
                {
                    self.streams.remove(&id);
                    frame(&mut self.output, 3, 0, id, &8u32.to_be_bytes());
                }
            }
            Command::Credit(token, amount) => {
                if let Some((&id, s)) = self
                    .streams
                    .iter_mut()
                    .find(|(_, s)| Arc::ptr_eq(&s.job.token, &token))
                {
                    s.available += amount;
                    frame(&mut self.output, 8, 0, id, &amount.to_be_bytes());
                }
            }
        }
        true
    }
    fn end(&mut self, id: u32) -> Result<()> {
        if let Some(s) = self.streams.remove(&id) {
            if s.expected.is_none_or(|n| n == s.received) {
                let _ = s.body.ok_or("missing response headers")?.send(Vec::new());
            }
        }
        Ok(())
    }
    fn headers(&mut self, id: u32, end: bool, data: &[u8]) -> Result<()> {
        // Decode cancelled streams too: HPACK state is connection-wide.
        let h = self.decoder.decode(data)?;
        let Some(stream) = self.streams.get_mut(&id) else {
            return Ok(());
        };
        if stream.body.is_some() {
            if !end || h.status.is_some() || h.length.is_some() || h.coding.is_some() {
                return Err("invalid response trailers");
            }
        } else {
            let status = h.status.ok_or("missing status")?;
            if (100..200).contains(&status) {
                if end || status == 101 {
                    return Err("invalid interim response");
                }
                return Ok(());
            }
            let (tx, body) = mpsc::channel();
            stream.expected = h.length;
            stream.body = Some(tx);
            let _ = stream.job.reply.send(Reply { headers: h, body });
            stream.job.wake.unpark();
        }
        if end {
            self.end(id)?;
        }
        Ok(())
    }
    fn handle(&mut self, kind: u8, flags: u8, id: u32, mut data: &[u8]) -> Result<()> {
        if self.fragment.is_some() && kind != 9 {
            return Err("missing CONTINUATION");
        }
        let end = flags & 1 != 0;
        let size = data.len() as u32;
        if matches!(kind, 0 | 1) {
            if id == 0 || id.is_multiple_of(2) || id >= self.next {
                return Err("invalid response stream");
            }
            if flags & 8 != 0 {
                let (&pad, rest) = data.split_first().ok_or("missing padding")?;
                data = rest
                    .get(..rest.len().checked_sub(pad as usize).ok_or("bad padding")?)
                    .unwrap();
            }
        }
        match kind {
            0 => {
                self.credit += size;
                if self.credit >= 256 << 10 {
                    frame(&mut self.output, 8, 0, 0, &self.credit.to_be_bytes());
                    self.credit = 0;
                }
                if let Some(s) = self.streams.get_mut(&id) {
                    s.available = s
                        .available
                        .checked_sub(size)
                        .ok_or("stream window exceeded")?;
                    let pad = size - data.len() as u32;
                    if pad > 0 {
                        s.available += pad;
                        frame(&mut self.output, 8, 0, id, &pad.to_be_bytes());
                    }
                    s.received += data.len();
                    if s.received > MAX_BODY as usize {
                        return Err("oversized HTTP/2 response");
                    }
                    let tx = s.body.as_ref().ok_or("DATA before HEADERS")?;
                    if !data.is_empty() {
                        let _ = tx.send(data.to_vec());
                    }
                }
                if end {
                    self.end(id)?;
                }
            }
            1 => {
                if flags & 32 != 0 {
                    data = data.get(5..).ok_or("short priority")?;
                }
                if flags & 4 == 0 {
                    self.fragment = Some((id, end, data.into()));
                } else {
                    self.headers(id, end, data)?;
                }
            }
            9 => {
                let (stream, last, mut block) =
                    self.fragment.take().ok_or("unexpected continuation")?;
                if stream != id || block.len() + data.len() > 65536 {
                    return Err("invalid continuation");
                }
                block.extend_from_slice(data);
                if flags & 4 != 0 {
                    self.headers(id, last, &block)?;
                } else {
                    self.fragment = Some((id, last, block));
                }
            }
            3 if id != 0 && size == 4 => {
                self.streams.remove(&id);
            }
            4 if id == 0 && size.is_multiple_of(6) => {
                if end {
                    if size != 0 {
                        return Err("invalid SETTINGS ACK");
                    }
                } else {
                    for pair in data.as_chunks::<6>().0 {
                        if pair[..2] == [0, 3] {
                            self.limit = u32::from_be_bytes(pair[2..].try_into().unwrap()) as usize;
                            if self.limit == 0 {
                                return Err("no permitted HTTP/2 streams");
                            }
                        }
                    }
                    frame(&mut self.output, 4, 1, 0, &[]);
                }
            }
            6 if size == 8 && id == 0 => {
                if !end {
                    frame(&mut self.output, 6, 1, 0, data);
                }
            }
            7 if id == 0 && size >= 8 => {
                let last = u32::from_be_bytes(data[..4].try_into().unwrap()) & 0x7fffffff;
                self.draining = true;
                self.streams.retain(|&id, _| id <= last);
                self.pending.clear();
            }
            3..=7 => return Err("invalid HTTP/2 control frame"),
            _ => (), // No request body, so peer WINDOW_UPDATEs need no action.
        }
        Ok(())
    }
    fn frames(&mut self, input: &mut Vec<u8>) -> Result<()> {
        let mut offset = 0;
        while input.len() - offset >= 9 {
            let header = &input[offset..offset + 9];
            let size = u32::from_be_bytes([0, header[0], header[1], header[2]]) as usize;
            if size > 16384 {
                return Err("oversized HTTP/2 frame");
            }
            if input.len() - offset < 9 + size {
                break;
            }
            let id = u32::from_be_bytes(header[5..9].try_into().unwrap()) & 0x7fffffff;
            self.handle(
                header[3],
                header[4],
                id,
                &input[offset + 9..offset + 9 + size],
            )?;
            offset += 9 + size;
        }
        input.drain(..offset);
        Ok(())
    }
}

pub(super) fn run(
    mut tls: lumen_tls::TlsStream,
    mut ready: ready::Ready,
    rx: mpsc::Receiver<Command>,
) -> io::Result<()> {
    let mut session = Session::new();
    let mut input = Vec::with_capacity(32768);
    let mut buf = [0; 16384];
    loop {
        for cmd in rx.try_iter() {
            if !session.command(cmd) {
                return Ok(());
            }
        }
        if session.draining && session.streams.is_empty() {
            return Ok(());
        }
        session.schedule();
        if !session.output.is_empty() {
            tls.write_all(&session.output)?;
            session.output.clear();
        }
        // Drain OpenSSL as well as the kernel socket before sleeping.
        match tls.try_read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                input.extend_from_slice(&buf[..n]);
                session.frames(&mut input).map_err(io::Error::other)?;
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                ) =>
            {
                if let Err(e) = ready.wait() {
                    if e.kind() != io::ErrorKind::Interrupted {
                        return Err(e);
                    }
                }
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn start(s: &mut Session) -> (Arc<()>, mpsc::Receiver<Reply>) {
        let token = Arc::new(());
        let (reply, rx) = mpsc::channel();
        s.command(Command::Start(Job {
            wake: std::thread::current(),
            token: token.clone(),
            block: vec![],
            reply,
        }));
        s.schedule();
        (token, rx)
    }

    #[test]
    fn cancellation_preserves_sibling_and_fragmented_headers() {
        let mut s = Session::new();
        let (token, first) = start(&mut s);
        let (_, second) = start(&mut s);
        s.command(Command::Cancel(token));
        assert!(first.try_recv().is_err());
        let mut frames = Vec::new();
        frame(&mut frames, 1, 4, 1, &[0x88]);
        frame(&mut frames, 1, 0, 3, &[0x88, 0x5c]);
        frame(&mut frames, 9, 4, 3, &[1, b'2']);
        frame(&mut frames, 0, 1, 1, b"discard");
        frame(&mut frames, 0, 1, 3, b"ok");
        let mut input = Vec::new();
        for byte in frames {
            input.push(byte);
            s.frames(&mut input).unwrap();
        }
        let r = second.try_recv().unwrap();
        assert_eq!(r.body.try_recv().unwrap(), b"ok");
        assert!(r.body.try_recv().unwrap().is_empty());
        assert!(s.streams.is_empty());
    }

    #[test]
    fn truncated_body_has_no_success_marker() {
        let mut s = Session::new();
        let (_, rx) = start(&mut s);
        s.handle(1, 4, 1, &[0x88, 0x5c, 1, b'5']).unwrap();
        s.handle(0, 1, 1, b"abc").unwrap();
        let r = rx.try_recv().unwrap();
        assert_eq!(r.body.try_recv().unwrap(), b"abc");
        assert!(matches!(
            r.body.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn goaway_releases_pending_requests_for_fallback() {
        let mut s = Session::new();
        s.handle(4, 0, 0, &[0, 3, 0, 0, 0, 1]).unwrap();
        let (_, rx) = start(&mut s);
        let (_, pending) = start(&mut s);
        assert_eq!(s.pending.len(), 1);
        s.handle(7, 0, 0, &[0, 0, 0, 1, 0, 0, 0, 0]).unwrap();
        assert!(matches!(
            pending.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        s.handle(1, 5, 1, &[0x88]).unwrap();
        assert!(rx.try_recv().unwrap().body.try_recv().unwrap().is_empty());
    }
}
