//! A blocking HTTP/1.1 client on `std::net::TcpStream`, run on the threadpool by the fetch
//! op. Fetch closes connections and can follow up to five redirects. Registry GETs reuse
//! connections for framed responses and reject redirects. HTTPS uses lumen-tls's dynamically loaded system OpenSSL
//! backend with CA and hostname verification; no TLS crate is linked into the workspace.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::url;
mod h2;

pub(crate) struct HttpResponse {
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<ResponseBody>,
    /// Where the response actually came from (after redirects).
    pub url: String,
    pub redirected: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RedirectMode {
    Follow,
    Error,
    Manual,
}

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: usize = 5;
/// Response-body cap so a hostile server can't balloon the worker (32 MiB).
const MAX_BODY: u64 = 32 << 20;

#[derive(Debug)]
pub(crate) enum FetchError {
    Refused(String),
    UnexpectedRedirect,
    Other(String),
}

impl From<String> for FetchError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

// Registry clients use the same connection helpers but expose plain diagnostics.
impl From<FetchError> for String {
    fn from(error: FetchError) -> Self {
        match error {
            FetchError::Refused(message) | FetchError::Other(message) => message,
            FetchError::UnexpectedRedirect => "unexpected redirect".to_string(),
        }
    }
}

pub(crate) fn request(
    method: &str,
    target: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    address: Option<std::net::IpAddr>,
    proxy: Option<(String, String)>,
    redirect: RedirectMode,
) -> Result<HttpResponse, FetchError> {
    let mut method = method.to_ascii_uppercase();
    let mut target = target.to_string();
    let mut body = body.map(|b| b.to_vec());
    for redirect_count in 0..=MAX_REDIRECTS {
        let u = url::parse(&target, None)?;
        match u.scheme.as_str() {
            "http" | "https" => {}
            other => return Err(format!("fetch: unsupported scheme '{other}'").into()),
        }
        // Evaluate bypass rules again for every redirect. Pinned requests must
        // connect directly to the address already checked by the caller.
        let forward = match &proxy {
            Some((target, bypass))
                if address.is_none() && u.scheme == "http" && !bypass_proxy(&u, bypass) =>
            {
                let proxy = url::parse(target, None)
                    .map_err(|_| "fetch: invalid HTTP proxy".to_string())?;
                if proxy.scheme != "http"
                    || !proxy.username.is_empty()
                    || !proxy.password.is_empty()
                {
                    return Err("fetch: expected an unauthenticated HTTP proxy"
                        .to_string()
                        .into());
                }
                Some(proxy)
            }
            _ => None,
        };
        // Each exchange owns its connection. Release a misdirected response
        // before opening a fresh connection to the same destination.
        let send = || {
            let conn = connect(forward.as_ref().unwrap_or(&u), None, address)?;
            exchange(
                &method,
                &u,
                headers,
                body.as_deref(),
                conn,
                None,
                forward.is_some(),
            )
            .map_err(FetchError::from)
        };
        let mut response = send()?;
        if response.status == 421 && method == "GET" && body.is_none() && address.is_none() {
            drop(response);
            response = send()?;
        }
        let is_redirect = matches!(response.status, 301 | 302 | 303 | 307 | 308);
        if is_redirect && redirect == RedirectMode::Error {
            return Err(FetchError::UnexpectedRedirect);
        }
        // A pinned Node request must return redirects to the caller. Never
        // reuse a checked address for another origin or resolve a new one.
        if is_redirect && address.is_none() && redirect == RedirectMode::Follow {
            if let Some(location) = header(&response.headers, "location") {
                target = url::parse(&location, Some(&u.href()))?.href();
                // 303 changes methods other than GET/HEAD to GET; 301/302 change POST.
                if (response.status == 303 && method != "GET" && method != "HEAD")
                    || (matches!(response.status, 301 | 302) && method == "POST")
                {
                    method = "GET".to_string();
                    body = None;
                }
                continue;
            }
        }
        return Ok(HttpResponse {
            url: u.href(),
            redirected: redirect_count != 0,
            ..response
        });
    }
    Err(format!("fetch '{target}': too many redirects").into())
}

fn header(headers: &[(String, String)], name: &str) -> Option<String> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
}

fn bypass_proxy(url: &url::Url, rules: &str) -> bool {
    let host = url.host.to_ascii_lowercase();
    rules.split(',').map(str::trim).any(|rule| {
        if rule == "*" {
            return true;
        }
        let (name, port) = match rule.rsplit_once(':') {
            Some((name, port)) if !name.contains(':') || name.ends_with(']') => (name, Some(port)),
            _ => (rule, None),
        };
        if port.is_some_and(|p| p.parse::<u16>().ok() != Some(url.port.unwrap_or(80))) {
            return false;
        }
        let name = name.to_ascii_lowercase();
        let suffix = name.strip_prefix("*.").or_else(|| name.strip_prefix('.'));
        match suffix {
            Some(domain) => host
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.')),
            None => host == name,
        }
    })
}

type Connection = BufReader<Box<dyn ReadWrite + Send>>;
type IdleConnections = HashMap<String, Vec<(Duration, Connection)>>;

fn tcp(u: &url::Url, pool: Option<&RegistryClient>) -> Result<TcpStream, FetchError> {
    let port = u.port.unwrap_or(if u.scheme == "https" { 443 } else { 80 });
    let address = (u.host.trim_matches(['[', ']']), port);
    let stream = match pool {
        Some(pool) => {
            // Resolve the host and start TCP while OpenSSL loads trust roots.
            let open = || {
                let addrs = pool.resolve(u, address)?;
                TcpStream::connect(addrs.as_slice())
            };
            if u.scheme == "https"
                && pool.tls.get().is_none()
                && !pool
                    .initializing
                    .swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                std::thread::scope(|scope| {
                    scope.spawn(|| pool.tls.get_or_init(lumen_tls::ClientContext::verified));
                    open()
                })
            } else {
                open()
            }
        }
        None => TcpStream::connect(address),
    }
    .map_err(|e| {
        let message = format!("fetch '{}': connect: {e}", u.href());
        if e.kind() == std::io::ErrorKind::ConnectionRefused {
            FetchError::Refused(message)
        } else {
            FetchError::Other(message)
        }
    })?;
    if pool.is_some() {
        stream.set_nodelay(true).ok();
    }
    stream.set_read_timeout(Some(TIMEOUT)).ok();
    stream.set_write_timeout(Some(TIMEOUT)).ok();

    Ok(stream)
}

fn connect(
    u: &url::Url,
    pool: Option<&RegistryClient>,
    address: Option<std::net::IpAddr>,
) -> Result<Connection, FetchError> {
    // Only override the TCP destination. Keep the URL host for TLS and Host.
    let stream = if let Some(ip) = address {
        let mut destination = u.clone();
        destination.host = ip.to_string();
        tcp(&destination, pool)?
    } else {
        tcp(u, pool)?
    };
    let stream: Box<dyn ReadWrite + Send> = if u.scheme == "https" {
        let host = u.host.trim_matches(['[', ']']);
        Box::new(
            match pool {
                Some(pool) => pool
                    .tls
                    .get_or_init(lumen_tls::ClientContext::verified)
                    .as_ref()
                    .map_err(Clone::clone)?
                    .connect(stream, host),
                None => lumen_tls::TlsStream::connect(stream, host),
            }
            .map_err(|error| format!("fetch '{}': {error}", u.href()))?,
        )
    } else {
        Box::new(stream)
    };
    Ok(BufReader::new(stream))
}

type Consumer<'a> = dyn FnMut(&mut dyn Read, Option<&str>) -> std::io::Result<()> + 'a;

fn exchange(
    method: &str,
    u: &url::Url,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    mut reader: Connection,
    registry: Option<(&RegistryClient, &mut Consumer<'_>)>,
    absolute_form: bool,
) -> Result<HttpResponse, String> {
    let connection = if registry.is_some() {
        "keep-alive"
    } else {
        "close"
    };
    let host_header = match u.port {
        Some(p) => format!("{}:{}", u.host, p),
        None => u.host.clone(),
    };
    let prefix = if absolute_form {
        format!("http://{host_header}")
    } else {
        String::new()
    };
    let mut req = format!(
        "{method} {prefix}{}{} HTTP/1.1\r\nHost: {host_header}\r\nConnection: {connection}\r\n",
        u.path, u.query
    );
    let mut have_ua = false;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("host")
            || k.eq_ignore_ascii_case("connection")
            || k.eq_ignore_ascii_case("content-length")
        {
            continue; // we own these
        }
        have_ua |= k.eq_ignore_ascii_case("user-agent");
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !have_ua {
        req.push_str(concat!(
            "User-Agent: lumen/",
            env!("CARGO_PKG_VERSION"),
            "\r\n"
        ));
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    } else if method.eq_ignore_ascii_case("POST")
        || method.eq_ignore_ascii_case("PUT")
        || method.eq_ignore_ascii_case("PATCH")
    {
        req.push_str("Content-Length: 0\r\n");
    }
    req.push_str("\r\n");

    let sent = registry.as_ref().map(|_| std::time::Instant::now());
    let stream = reader.get_mut();
    stream
        .write_all(req.as_bytes())
        .and_then(|()| body.map_or(Ok(()), |b| stream.write_all(b)))
        .map_err(|e| format!("fetch '{}': write: {e}", u.href()))?;

    let mut status_line = String::new();
    reader
        .read_line(&mut status_line)
        .map_err(|e| format!("fetch '{}': read: {e}", u.href()))?;
    let latency = sent.map(|start| start.elapsed());
    // "HTTP/1.1 200 OK"
    let mut parts = status_line.trim_end().splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    let status: u16 = parts.next().and_then(|s| s.parse().ok()).ok_or_else(|| {
        format!(
            "fetch '{}': malformed status line {status_line:?}",
            u.href()
        )
    })?;
    let status_text = parts.next().unwrap_or("").to_string();

    let mut headers_out = Vec::new();
    loop {
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|e| format!("fetch '{}': read headers: {e}", u.href()))?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(i) = line.find(':') {
            headers_out.push((line[..i].to_string(), line[i + 1..].trim().to_string()));
        }
    }

    let mut body = None;
    if let Some((pool, consume)) = registry {
        let length = header(&headers_out, "content-length").and_then(|s| s.parse::<u64>().ok());
        let encoding = header(&headers_out, "transfer-encoding");
        let coding = header(&headers_out, "content-encoding");
        let framed = if status != 200 {
            false
        } else if let (Some(len), None) = (length, &encoding) {
            if len > MAX_BODY {
                return Err("response body too large".into());
            }
            let mut input = (&mut reader).take(len);
            consume(&mut input, coding.as_deref()).map_err(|e| e.to_string())?;
            if input.limit() != 0 {
                return Err("incomplete registry response".into());
            }
            true
        } else if encoding
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case("chunked"))
        {
            let mut chunks = Chunked::new(&mut reader);
            consume(&mut chunks, coding.as_deref()).map_err(|e| e.to_string())?;
            if !chunks.done {
                return Err("incomplete chunked response".into());
            }
            true
        } else if encoding.is_some() {
            return Err("unsupported registry transfer encoding".into());
        } else {
            let mut input = (&mut reader).take(MAX_BODY + 1);
            consume(&mut input, coding.as_deref()).map_err(|e| e.to_string())?;
            if input.limit() == 0 {
                return Err("response body too large".into());
            }
            false
        };
        let close = headers_out.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("connection")
                && v.split(',').any(|t| t.trim().eq_ignore_ascii_case("close"))
        });
        if version == "HTTP/1.1" && status == 200 && framed && !close && reader.buffer().is_empty()
        {
            pool.idle
                .lock()
                .unwrap()
                .entry(u.origin())
                .or_default()
                .push((latency.unwrap(), reader));
        }
    } else if method != "HEAD" && !matches!(status, 100..=199 | 204 | 304) {
        let chunked = header(&headers_out, "transfer-encoding")
            .is_some_and(|v| v.eq_ignore_ascii_case("chunked"));
        let length = header(&headers_out, "content-length").and_then(|s| s.parse::<u64>().ok());
        body = Some(if chunked {
            ResponseBody {
                reader: Box::new(Chunked::new(reader)),
                remaining: None,
            }
        } else {
            if length.is_some_and(|n| n > MAX_BODY) {
                return Err("response body too large".into());
            }
            ResponseBody {
                reader: Box::new(reader.take(length.unwrap_or(MAX_BODY))),
                remaining: length,
            }
        });
    }
    Ok(HttpResponse {
        status,
        status_text,
        headers: headers_out,
        body,
        url: String::new(), // stamped by the redirect loop
        redirected: false,
    })
}

trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

/// The socket stays idle between reads. Only the buffered reader's prefix
/// is retained until a consumer explicitly requests the next chunk.
pub(crate) struct ResponseBody {
    reader: Box<dyn Read + Send>,
    remaining: Option<u64>,
}

impl ResponseBody {
    pub fn next_chunk(mut self) -> Result<(Vec<u8>, Option<Self>), String> {
        let mut bytes = vec![0; 64 * 1024];
        let n = self.reader.read(&mut bytes).map_err(|e| e.to_string())?;
        bytes.truncate(n);
        if let Some(left) = &mut self.remaining {
            *left -= n as u64;
            if *left == 0 {
                return Ok((bytes, None));
            }
            if n == 0 {
                return Err("incomplete response body".into());
            }
        }
        Ok((bytes, (n != 0).then_some(self)))
    }
}

pub(crate) struct Chunked<R> {
    reader: R,
    remaining: usize,
    pending_crlf: bool,
    budget: Option<u64>,
    done: bool,
}

impl<R: BufRead> Chunked<R> {
    fn new(reader: R) -> Self {
        Self {
            reader,
            remaining: 0,
            pending_crlf: false,
            budget: Some(MAX_BODY),
            done: false,
        }
    }

    pub(crate) fn new_unbounded(reader: R) -> Self {
        Self {
            reader,
            remaining: 0,
            pending_crlf: false,
            budget: None,
            done: false,
        }
    }
}

impl<R: BufRead> Read for Chunked<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use std::io::Error;
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        if self.pending_crlf {
            let mut crlf = [0; 2];
            self.reader.read_exact(&mut crlf)?;
            if crlf != *b"\r\n" {
                return Err(Error::other("invalid chunk terminator"));
            }
            self.pending_crlf = false;
        }
        if self.remaining == 0 {
            let mut line = String::new();
            self.reader.read_line(&mut line)?;
            let size = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16)
                .map_err(|_| Error::other("invalid chunk size"))?;
            if size == 0 {
                loop {
                    line.clear();
                    if self.reader.read_line(&mut line)? == 0 {
                        return Err(Error::other("truncated chunk trailer"));
                    }
                    if line.trim_end().is_empty() {
                        self.done = true;
                        return Ok(0);
                    }
                }
            }
            if let Some(budget) = self.budget {
                self.budget = Some(
                    budget
                        .checked_sub(size as u64)
                        .ok_or_else(|| Error::other("response body too large"))?,
                );
            }
            self.remaining = size;
        }
        let limit = buf.len().min(self.remaining);
        let n = self.reader.read(&mut buf[..limit])?;
        if n == 0 {
            return Err(Error::other("truncated chunk"));
        }
        self.remaining -= n;
        if self.remaining == 0 {
            self.pending_crlf = true;
        }
        Ok(n)
    }
}

pub(crate) fn read_chunked(reader: &mut impl BufRead) -> std::io::Result<Vec<u8>> {
    let mut body = Vec::new();
    Chunked::new(reader).read_to_end(&mut body)?;
    Ok(body)
}

/// Per-install pool. Only completed, framed GET responses can return a
/// connection to the same origin. Redirects never leave the configured registry.
pub use h2::PendingArchive;
#[derive(Default, Clone)]
pub struct RegistryClient {
    multiplex: Arc<h2::Pools>,
    initializing: Arc<std::sync::atomic::AtomicBool>,
    tls: Arc<std::sync::OnceLock<Result<lumen_tls::ClientContext, String>>>,
    idle: Arc<Mutex<IdleConnections>>,
    addresses: Arc<Mutex<HashMap<String, Arc<Mutex<Routes>>>>>,
}

// Prefer quick responses on the serial dependency path. Measure time to
// the status line so archive size and local extraction do not affect rank.
fn fastest<T>(idle: &mut Vec<(Duration, T)>) -> Option<T> {
    let index = idle
        .iter()
        .enumerate()
        .min_by_key(|(_, (time, _))| *time)?
        .0;
    Some(idle.swap_remove(index).1)
}

// A burst of new sockets shouldn't all start at the first CDN address.
// Rotate only the preferred family, keeping the resolver's fallback order.
#[derive(Default)]
struct Routes {
    addresses: Vec<SocketAddr>,
    next: usize,
}

impl Routes {
    fn candidates(&mut self) -> Vec<SocketAddr> {
        let mut result = self.addresses.clone();
        if let Some(first) = result.first() {
            let count = result
                .iter()
                .take_while(|a| a.is_ipv4() == first.is_ipv4())
                .count();
            result[..count].rotate_left(self.next);
            self.next = (self.next + 1) % count;
        }
        result
    }
}

impl RegistryClient {
    pub fn multiplexed(limit: usize, hedge: bool) -> Self {
        let mut client = Self::default();
        Arc::get_mut(&mut client.multiplex)
            .unwrap()
            .configure(limit, hedge);
        client
    }
    fn resolve(&self, url: &url::Url, address: (&str, u16)) -> std::io::Result<Vec<SocketAddr>> {
        // Coalesce concurrent lookups per origin without blocking another
        // registry on this origin's DNS lookup.
        let routes = self
            .addresses
            .lock()
            .unwrap()
            .entry(url.origin())
            .or_default()
            .clone();
        let mut routes = routes.lock().unwrap();
        if routes.addresses.is_empty() {
            routes.addresses = address.to_socket_addrs()?.collect();
        }
        Ok(routes.candidates())
    }

    /// Best-effort warm-up for pending downloads. Handshake failures never
    /// bypass the regular request path or certificate validation.
    pub fn preconnect(&self, target: &str) {
        let Ok(url) = url::parse(target, None) else {
            return;
        };
        if url.scheme != "https" {
            return;
        }
        if self.multiplex.warm(self, &url) {
            return;
        }
        if let Ok(conn) = connect(&url, Some(self), None) {
            self.idle
                .lock()
                .unwrap()
                .entry(url.origin())
                .or_default()
                .push((Duration::MAX, conn));
        }
    }

    pub fn get(&self, target: &str, accept: &str) -> Result<Vec<u8>, String> {
        self.get_progress(target, accept, |_| {})
    }

    /// Expose the decoded prefix for incremental indexing. The consumer must
    /// wait for success before committing results (including gzip checks).
    pub fn get_progress(
        &self,
        target: &str,
        accept: &str,
        mut progress: impl FnMut(&[u8]),
    ) -> Result<Vec<u8>, String> {
        let mut data = Vec::new();
        self.receive(target, accept, true, |input, coding| match coding {
            Some(value) if value.eq_ignore_ascii_case("gzip") => {
                lumen_host::deflate::gzip_stream(input, MAX_BODY as usize, |chunk| {
                    data.extend_from_slice(chunk);
                    progress(&data);
                    Ok(())
                })
                .map_err(std::io::Error::other)
            }
            None | Some("identity") => {
                let mut buf = [0; 32768];
                loop {
                    let n = input.read(&mut buf)?;
                    if n == 0 {
                        break Ok(());
                    }
                    data.extend_from_slice(&buf[..n]);
                    progress(&data);
                }
            }
            _ => Err(std::io::Error::other(
                "unsupported registry content encoding",
            )),
        })?;
        Ok(data)
    }

    /// Start an HTTP/2 archive without waiting for response headers.
    /// None requests the ordinary HTTP/1.1 fallback.
    pub fn start_archive(&self, target: &str) -> Result<Option<PendingArchive>, String> {
        if target.chars().any(char::is_control) {
            return Err("unexpected control character in request".into());
        }
        let url = url::parse(target, None)?;
        if url.scheme != "https" {
            return Ok(None);
        }
        self.multiplex.start(self, &url, "*/*", false)
    }

    /// Stream framed downloads directly to a consumer. Never replay a partial delivery.
    pub fn get_stream(
        &self,
        target: &str,
        accept: &str,
        consume: impl FnOnce(&mut dyn Read) -> std::io::Result<()>,
    ) -> Result<(), String> {
        self.receive(target, accept, false, |input, _| consume(input))
    }

    fn receive(
        &self,
        target: &str,
        accept: &str,
        gzip: bool,
        consume: impl FnOnce(&mut dyn Read, Option<&str>) -> std::io::Result<()>,
    ) -> Result<(), String> {
        if target.chars().chain(accept.chars()).any(char::is_control) {
            return Err("unexpected control character in request".into());
        }
        let url = url::parse(target, None)?;
        if !matches!(url.scheme.as_str(), "http" | "https") {
            return Err("expected HTTP or HTTPS".into());
        }
        if url.scheme == "https" {
            if let Some(mut response) = self.multiplex.get(self, &url, accept, gzip)? {
                let coding = response.coding.take();
                consume(&mut response, coding.as_deref()).map_err(|e| e.to_string())?;
                return response.finish();
            }
        }
        let mut headers = vec![("Accept".into(), accept.into())];
        if gzip {
            headers.push(("Accept-Encoding".into(), "gzip".into()));
        }
        let cached = self
            .idle
            .lock()
            .unwrap()
            .get_mut(&url.origin())
            .and_then(fastest);
        let mut consumer = Some(consume);
        let send = |conn, callback: &mut Consumer<'_>| {
            exchange(
                "GET",
                &url,
                &headers,
                None,
                conn,
                Some((self, callback)),
                false,
            )
        };
        let mut receive = |conn| {
            send(conn, &mut |reader, coding| {
                consumer.take().unwrap()(reader, coding)
            })
        };
        let response = match cached {
            Some(conn) => match receive(conn) {
                Err(_) if consumer.is_some() => {
                    send(connect(&url, Some(self), None)?, &mut |r, coding| {
                        consumer.take().unwrap()(r, coding)
                    })?
                }
                result => result?,
            },
            None => receive(connect(&url, Some(self), None)?)?,
        };
        if response.status != 200 {
            return Err(format!("{target}: HTTP {}", response.status));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registry_rotates_preferred_addresses_and_keeps_fallbacks() {
        let mut routes = Routes::default();
        assert!(routes.candidates().is_empty());
        let a = "127.0.0.1:443".parse().unwrap();
        let b = "127.0.0.2:443".parse().unwrap();
        let other = "[::1]:443".parse().unwrap();
        routes.addresses = vec![a, b, other];
        assert_eq!(routes.candidates(), [a, b, other]);
        assert_eq!(routes.candidates(), [b, a, other]);
        assert_eq!(routes.candidates(), [a, b, other]);
    }

    #[test]
    fn registry_dns_cache_is_scoped_by_origin() {
        let pool = RegistryClient::default();
        let a = url::parse("https://registry.example/a", None).unwrap();
        let b = url::parse("https://registry.example:8443/b", None).unwrap();
        let resolve = |url, port| pool.resolve(url, ("127.0.0.1", port)).unwrap()[0].port();
        assert_eq!(resolve(&a, 443), 443);
        assert_eq!(resolve(&b, 8443), 8443);
        assert_eq!(resolve(&a, 1234), 443);
    }

    #[test]
    fn registry_prefers_fast_responses_over_recent_or_untested_sockets() {
        let mut idle = vec![
            (Duration::MAX, "unmeasured"),
            (Duration::from_millis(5), "fast"),
            (Duration::from_millis(20), "slow"),
        ];
        assert_eq!(fastest(&mut idle), Some("fast"));
        assert_eq!(fastest(&mut idle), Some("slow"));
        assert_eq!(fastest(&mut idle), Some("unmeasured"));
        assert_eq!(fastest(&mut idle), None);
    }

    #[test]
    fn registry_reuses_framed_connections() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            drop(listener);
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(socket);
            for response in [
                "Content-Length: 3\r\n\r\none",
                "Transfer-Encoding: chunked\r\n\r\n3\r\ntwo\r\n0\r\n\r\n",
                "Connection: close\r\nContent-Length: 5\r\n\r\nthree",
            ] {
                let mut line = String::new();
                while line != "\r\n" {
                    line.clear();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                }
                write!(reader.get_mut(), "HTTP/1.1 200 OK\r\n{response}").unwrap();
            }
        });
        let client = RegistryClient::default();
        for path in ["one", "two", "three"] {
            assert_eq!(
                client.get(&format!("{base}/{path}"), "*/*").unwrap(),
                path.as_bytes()
            );
        }
        server.join().unwrap();
    }

    #[test]
    fn registry_streams_chunked_gzip_and_checks_the_trailer() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            drop(listener);
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(socket);
            let mut data = lumen_host::deflate::gzip_compress(b"metadata");
            for _ in 0..2 {
                let mut line = String::new();
                while line != "\r\n" {
                    line.clear();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                }
                let writer = reader.get_mut();
                write!(writer, "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Encoding: gzip\r\n\r\n").unwrap();
                for chunk in data.chunks(7) {
                    write!(writer, "{:x}\r\n", chunk.len()).unwrap();
                    writer.write_all(chunk).unwrap();
                    writer.write_all(b"\r\n").unwrap();
                }
                writer.write_all(b"0\r\n\r\n").unwrap();
                *data.last_mut().unwrap() ^= 1;
            }
        });
        let client = RegistryClient::default();
        assert_eq!(client.get(&base, "*/*").unwrap(), b"metadata");
        assert!(client
            .get(&base, "*/*")
            .unwrap_err()
            .contains("invalid gzip trailer"));
        server.join().unwrap();
    }

    #[test]
    fn chunked_decoding() {
        let raw = b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n";
        let mut r = std::io::BufReader::new(&raw[..]);
        assert_eq!(read_chunked(&mut r).unwrap(), b"Wikipedia");
    }

    #[test]
    #[ignore = "requires external network and a system OpenSSL trust store"]
    fn https_uses_verified_tls() {
        let response = request(
            "GET",
            "https://example.com/",
            &[],
            None,
            None,
            None,
            RedirectMode::Follow,
        )
        .unwrap();
        assert_eq!(response.status, 200);
    }
}
