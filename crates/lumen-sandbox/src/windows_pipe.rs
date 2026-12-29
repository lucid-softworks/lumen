//! A concurrently launched process can inherit the child's pipe writer. In
//! that case killing the worker does not wake a blocking read with EOF.
use std::ffi::c_void;
use std::io::{self, PipeReader, Read};
use std::os::windows::io::{AsRawHandle, RawHandle};
use std::ptr::null_mut;
use std::time::{Duration, Instant};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn PeekNamedPipe(
        pipe: RawHandle,
        buffer: *mut c_void,
        size: u32,
        read: *mut u32,
        available: *mut u32,
        left: *mut u32,
    ) -> i32;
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
