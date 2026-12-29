//! One isolated Lumen process per evaluation. See docs/sandbox.md for the threat model.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod wire;

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Hard ceilings for one worker, including parsing and microtasks.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub cpu_seconds: u32,
    pub address_space_bytes: u64,
    pub wall_time: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            cpu_seconds: 1,
            address_space_bytes: 128 * 1024 * 1024,
            wall_time: Duration::from_secs(3),
        }
    }
}

#[derive(Debug)]
pub enum Error {
    /// Parse error or uncaught exception. The message is untrusted.
    JavaScript(String),
    Timeout,
    /// Startup, protocol or process failure, including CPU and memory exhaustion.
    Worker(io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::JavaScript(message) => write!(f, "JavaScript error: {message}"),
            Self::Timeout => f.write_str("sandbox wall deadline exceeded"),
            Self::Worker(error) => write!(f, "sandbox worker failed: {error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Worker(error)
    }
}

type Callback = dyn Fn(&str) -> Result<String, String> + Send + Sync;

// Reap even if spawning the watchdog fails or a callback unwinds.
struct Worker(std::process::Child);

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Reusable host policy. No JavaScript state survives between requests.
pub struct Sandbox {
    binary: PathBuf,
    limits: Limits,
    functions: HashMap<String, Box<Callback>>,
}

impl Sandbox {
    /// Use a trusted, absolute path to the matching lumen-sandbox executable.
    pub fn new(binary: impl Into<PathBuf>, limits: Limits) -> Self {
        Self {
            binary: binary.into(),
            limits,
            functions: HashMap::new(),
        }
    }

    /// Allow hostCall(name, input). Callbacks run in the host and must bound their
    /// own runtime, memory and side effects. An Err throws in JavaScript.
    pub fn expose(
        &mut self,
        name: &str,
        callback: impl Fn(&str) -> Result<String, String> + Send + Sync + 'static,
    ) {
        self.functions.insert(name.to_owned(), Box::new(callback));
    }

    /// Evaluate a script with each request limit clamped to the worker policy.
    pub fn eval(&self, source: &str, request: Limits) -> Result<String, Error> {
        let cpu = request.cpu_seconds.min(self.limits.cpu_seconds);
        let bytes = request
            .address_space_bytes
            .min(self.limits.address_space_bytes);
        let wall = request.wall_time.min(self.limits.wall_time);
        if !self.binary.is_absolute()
            || cpu == 0
            || bytes == 0
            || wall.is_zero()
            || source.len() > wire::MAX_BYTES
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid sandbox path, limits or source length",
            )
            .into());
        }
        let child = Command::new(&self.binary)
            .args([cpu.to_string(), bytes.to_string()])
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut worker = Worker(child);
        let mut input = worker.0.stdin.take().unwrap();
        let mut output = worker.0.stdout.take().unwrap();

        // Never rely on the guest reaching an interrupt check or closing a pipe.
        // Dropping the sender (including on callback panic) also triggers cleanup.
        let start = Instant::now();
        std::thread::scope(|scope| {
            let (done, stop) = mpsc::channel::<()>();
            let watchdog = std::thread::Builder::new().spawn_scoped(scope, move || {
                let expired = matches!(
                    stop.recv_timeout(wall.saturating_sub(start.elapsed())),
                    Err(mpsc::RecvTimeoutError::Timeout)
                );
                drop(worker);
                expired
            })?;
            let result = self.exchange(source, &mut input, &mut output, start, wall);
            let elapsed = start.elapsed();
            drop(done);
            if watchdog.join().unwrap() || elapsed >= wall {
                Err(Error::Timeout)
            } else {
                result
            }
        })
    }

    fn exchange(
        &self,
        source: &str,
        mut input: impl Write,
        mut output: impl Read,
        start: Instant,
        wall: Duration,
    ) -> Result<String, Error> {
        wire::send(&mut input, source)?;
        let mut calls = 0;
        loop {
            match wire::tag(&mut output)? {
                wire::VALUE => return Ok(wire::receive(&mut output)?),
                wire::ERROR => return Err(Error::JavaScript(wire::receive(&mut output)?)),
                wire::CALL if calls < 1024 => {
                    calls += 1;
                    let name = wire::receive(&mut output)?;
                    let arg = wire::receive(&mut output)?;
                    if start.elapsed() >= wall {
                        return Err(Error::Timeout);
                    }
                    let reply = match self.functions.get(&name) {
                        Some(callback) => callback(&arg),
                        None => Err("host function denied".to_owned()),
                    };
                    let (tag, text) = match reply {
                        Ok(text) => (wire::VALUE, text),
                        Err(text) => (wire::ERROR, text),
                    };
                    input.write_all(&[tag])?;
                    wire::send(&mut input, &text)?;
                }
                wire::CALL => return Err(io::Error::other("too many host calls").into()),
                _ => return Err(io::Error::other("invalid sandbox message").into()),
            }
        }
    }
}
