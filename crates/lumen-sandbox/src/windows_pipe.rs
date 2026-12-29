//! Another process can inherit either child pipe handle during spawn. Killing
//! the worker then cannot interrupt a blocking read or a full-pipe write.
use std::ffi::c_void;
use std::io::{self, PipeReader, PipeWriter, Read, Write};
use std::os::windows::io::{AsRawHandle, RawHandle};
use std::ptr::null_mut;
use std::time::{Duration, Instant};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetNamedPipeHandleState(
        pipe: RawHandle,
        mode: *const u32,
        max_collection: *mut u32,
        timeout: *mut u32,
    ) -> i32;
    fn PeekNamedPipe(
        pipe: RawHandle,
        buffer: *mut c_void,
        size: u32,
        read: *mut u32,
        available: *mut u32,
        left: *mut u32,
    ) -> i32;
}

pub(super) struct Writer {
    pipe: PipeWriter,
    start: Instant,
    wall: Duration,
}

impl Writer {
    pub fn new(pipe: PipeWriter, start: Instant, wall: Duration) -> io::Result<Self> {
        const PIPE_NOWAIT: u32 = 1;
        // SAFETY: This is the owned, writable end of an anonymous byte pipe.
        // Only change its wait mode. The child's read handle stays blocking.
        if unsafe {
            SetNamedPipeHandleState(pipe.as_raw_handle(), &PIPE_NOWAIT, null_mut(), null_mut())
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { pipe, start, wall })
    }
}

impl Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.start.elapsed() < self.wall {
            // A nonblocking byte pipe accepts as much as fits. Let write_all
            // advance past short writes and retry a full buffer here.
            match self.pipe.write(buf) {
                Ok(0) => std::thread::sleep(Duration::from_millis(1)),
                result => return result,
            }
        }
        Err(io::ErrorKind::TimedOut.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        // Writes are unbuffered. FlushFileBuffers would wait for the peer.
        Ok(())
    }
}

pub(super) struct Reader {
    pub pipe: PipeReader,
    pub start: Instant,
    pub wall: Duration,
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut spins = 0;
        while self.start.elapsed() < self.wall {
            let mut available = 0;
            // SAFETY: the owned pipe stays open and only the byte count is requested.
            if unsafe {
                PeekNamedPipe(
                    self.pipe.as_raw_handle(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut available,
                    null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            if available > 0 {
                // The supervisor owns the sole reader. No other thread can
                // consume these bytes between the peek and the read.
                let len = buf.len().min(available as usize);
                return self.pipe.read(&mut buf[..len]);
            }
            if spins < 32 {
                spins += 1;
                std::thread::yield_now();
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        Err(io::ErrorKind::TimedOut.into())
    }
}

#[cfg(test)]
#[test]
fn extra_writer_cannot_extend_deadline() {
    let (pipe, writer) = io::pipe().unwrap();
    let extra_writer = writer.try_clone().unwrap();
    drop(writer);
    let start = Instant::now();
    let mut reader = Reader {
        pipe,
        start,
        wall: Duration::from_millis(50),
    };
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(2));
        drop(extra_writer);
    });
    assert_eq!(
        reader.read(&mut [0]).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    assert!(start.elapsed() < Duration::from_secs(1));
    release.join().unwrap();
}

#[cfg(test)]
#[test]
fn extra_reader_cannot_extend_deadline() {
    let (reader, pipe) = io::pipe().unwrap();
    let extra_reader = reader.try_clone().unwrap();
    drop(reader);
    let start = Instant::now();
    let mut writer = Writer::new(pipe, start, Duration::from_millis(50)).unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(2));
        drop(extra_reader);
    });
    assert_eq!(
        writer.write_all(&vec![0; 1 << 20]).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    assert!(start.elapsed() < Duration::from_secs(1));
    release.join().unwrap();
}
