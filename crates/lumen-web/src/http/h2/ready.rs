//! Wake the connection owner for either network input or queued requests.
use std::{io, net::TcpStream};
#[cfg(unix)]
use std::{
    io::{Read, Write},
    os::fd::{AsRawFd, FromRawFd},
};
#[cfg(unix)]
type Signal = std::os::unix::net::UnixStream;
#[cfg(windows)]
type Signal = std::net::UdpSocket;

pub(super) struct Notify(Signal);
impl Notify {
    pub fn wake(&self) {
        // A full socket already has a pending wakeup.
        #[cfg(unix)]
        let _ = (&self.0).write(&[1]);
        #[cfg(windows)]
        let _ = self.0.send(&[1]);
    }
}

pub(super) struct Ready {
    signal: Signal,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    queue: std::os::fd::OwnedFd,
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    socket: TcpStream,
}

impl Ready {
    pub fn new(tcp: &TcpStream) -> io::Result<(Notify, Self)> {
        #[cfg(unix)]
        let (tx, signal) = Signal::pair()?;
        #[cfg(windows)]
        let (tx, signal) = {
            let tx = Signal::bind("127.0.0.1:0")?;
            let rx = Signal::bind("127.0.0.1:0")?;
            tx.connect(rx.local_addr()?)?;
            rx.connect(tx.local_addr()?)?;
            (tx, rx)
        };
        tx.set_nonblocking(true)?;
        signal.set_nonblocking(true)?;
        Ok((
            Notify(tx),
            Self {
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                queue: platform::register([tcp.as_raw_fd(), signal.as_raw_fd()])?,
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                socket: tcp.try_clone()?,
                signal,
            },
        ))
    }

    pub fn wait(&mut self) -> io::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        platform::wait(self.queue.as_raw_fd())?;
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        platform::wait(&self.socket, &self.signal)?;
        let mut buf = [0; 256];
        #[cfg(unix)]
        while let Ok(n) = self.signal.read(&mut buf) {
            if n < buf.len() {
                break;
            }
        }
        #[cfg(windows)]
        while self.signal.recv(&mut buf).is_ok() {}
        Ok(())
    }
}

fn checked(n: i32) -> io::Result<i32> {
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(n)
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::os::fd::OwnedFd;
    // We only need the readiness mask. Reserve room for the kernel's
    // epoll_event on architectures with either packed or aligned data.
    extern "C" {
        fn epoll_create1(flags: i32) -> i32;
        fn epoll_ctl(ep: i32, op: i32, fd: i32, event: *mut [u32; 4]) -> i32;
        fn epoll_wait(ep: i32, event: *mut [u32; 4], max: i32, timeout: i32) -> i32;
    }
    pub fn register(fds: [i32; 2]) -> io::Result<OwnedFd> {
        // SAFETY: The new descriptor is owned once. Each call reads one
        // initialized event with EPOLLIN and zero user data.
        unsafe {
            let ep = OwnedFd::from_raw_fd(checked(epoll_create1(0o2000000))?);
            for fd in fds {
                checked(epoll_ctl(ep.as_raw_fd(), 1, fd, &mut [1, 0, 0, 0]))?;
            }
            Ok(ep)
        }
    }
    pub fn wait(ep: i32) -> io::Result<()> {
        // SAFETY: Space for one event, matching maxevents.
        checked(unsafe { epoll_wait(ep, &mut [0; 4], 1, 1000) })?;
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::os::fd::OwnedFd;
    #[repr(C)]
    struct Event {
        ident: usize,
        filter: i16,
        flags: u16,
        fflags: u32,
        data: isize,
        udata: usize,
    }
    extern "C" {
        fn kqueue() -> i32;
        fn kevent(
            q: i32,
            changes: *const Event,
            n: i32,
            events: *mut Event,
            max: i32,
            timeout: *const [isize; 2],
        ) -> i32;
    }
    pub fn register(fds: [i32; 2]) -> io::Result<OwnedFd> {
        let changes = fds.map(|fd| Event {
            ident: fd as usize,
            filter: -1,
            flags: 1,
            fflags: 0,
            data: 0,
            udata: 0,
        });
        // SAFETY: The queue is uniquely owned and changes contains two EVFILT_READ entries.
        unsafe {
            let q = OwnedFd::from_raw_fd(checked(kqueue())?);
            checked(kevent(
                q.as_raw_fd(),
                changes.as_ptr(),
                2,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            ))?;
            Ok(q)
        }
    }
    pub fn wait(q: i32) -> io::Result<()> {
        let mut event = std::mem::MaybeUninit::<Event>::uninit();
        // SAFETY: One writable event and a one-second timespec.
        checked(unsafe { kevent(q, std::ptr::null(), 0, event.as_mut_ptr(), 1, &[1, 0]) })?;
        Ok(())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod platform {
    use super::*;
    #[cfg(windows)]
    use std::os::windows::io::AsRawSocket;
    #[cfg(windows)]
    type Handle = usize;
    #[cfg(unix)]
    type Handle = i32;
    #[repr(C)]
    struct Poll {
        fd: Handle,
        events: i16,
        returned: i16,
    }
    #[cfg(windows)]
    #[link(name = "ws2_32")]
    extern "system" {
        fn WSAPoll(fds: *mut Poll, count: u32, timeout: i32) -> i32;
    }
    #[cfg(unix)]
    extern "C" {
        fn poll(fds: *mut Poll, count: std::os::raw::c_ulong, timeout: i32) -> i32;
    }
    pub fn wait(tcp: &TcpStream, signal: &Signal) -> io::Result<()> {
        #[cfg(windows)]
        let handles = [
            tcp.as_raw_socket() as usize,
            signal.as_raw_socket() as usize,
        ];
        #[cfg(unix)]
        let handles = [tcp.as_raw_fd(), signal.as_raw_fd()];
        let mut fds = handles.map(|fd| Poll {
            fd,
            events: if cfg!(windows) { 0x100 } else { 1 },
            returned: 0,
        });
        // SAFETY: Both sockets are live and the array has exactly two entries.
        #[cfg(windows)]
        let n = unsafe { WSAPoll(fds.as_mut_ptr(), 2, 1000) };
        #[cfg(unix)]
        let n = unsafe { poll(fds.as_mut_ptr(), 2, 1000) };
        checked(n)?;
        Ok(())
    }
}
