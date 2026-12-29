#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[path = "../src/linux.rs"]
mod linux;

#[cfg(not(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    target_os = "macos",
    all(windows, target_pointer_width = "64")
)))]
fn main() {}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn main() {
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;

    if let Ok(probe) = std::env::var("LUMEN_TEST_SECCOMP") {
        linux::restrict(2, 128 * 1024 * 1024).unwrap();
        match probe.as_str() {
            "file" => {
                let _ = std::fs::File::open("/etc/passwd");
            }
            "network" => {
                let _ = std::net::UdpSocket::bind("127.0.0.1:0");
            }
            _ => unreachable!(),
        }
        // Neither operation should return, even with an error.
        std::process::exit(1);
    }
    for probe in ["file", "network"] {
        let status = Command::new(std::env::current_exe().unwrap())
            .env("LUMEN_TEST_SECCOMP", probe)
            .status()
            .unwrap();
        assert_eq!(status.signal(), Some(31), "{probe} expected SIGSYS");
    }
}

#[cfg(target_os = "macos")]
#[path = "../src/macos.rs"]
mod macos;
#[cfg(any(target_os = "macos", all(windows, target_pointer_width = "64")))]
mod support;
#[cfg(all(windows, target_pointer_width = "64"))]
#[path = "../src/windows.rs"]
mod windows;

#[cfg(any(target_os = "macos", all(windows, target_pointer_width = "64")))]
fn main() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};

    let exe = std::env::current_exe().unwrap();
    if exe.file_stem().unwrap() == "worker" {
        #[cfg(target_os = "macos")]
        {
            macos::restrict(2, 128 * 1024 * 1024).unwrap();
            check_vm_limit();
        }
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
        let (address, path) = line.trim_end().split_once(' ').unwrap();
        assert!(std::fs::File::open(path).is_err());
        assert!(TcpStream::connect(address).is_err());
        std::io::stdout().write_all(b"denied").unwrap();
        return;
    }

    let worker = support::stage(&exe);
    let private = std::env::temp_dir().join(format!("lumen-private-{}", std::process::id()));
    std::fs::File::create_new(&private).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    #[cfg(windows)]
    let (_child, mut input, output) = windows::spawn(&worker, 2, 128 * 1024 * 1024).unwrap();
    #[cfg(target_os = "macos")]
    let (mut child, mut input, output) = {
        use std::process::{Command, Stdio};
        let mut child = Command::new(&worker)
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        (child, input, output)
    };
    writeln!(
        input,
        "{} {}",
        listener.local_addr().unwrap(),
        private.display()
    )
    .unwrap();
    let mut result = String::new();
    output.take(1024).read_to_string(&mut result).unwrap();
    #[cfg(target_os = "macos")]
    {
        let status = child.wait().unwrap();
        assert!(
            status.success(),
            "signed containment probe exited with {status}"
        );
    }
    std::fs::remove_file(private).unwrap();
    assert_eq!(result, "denied");
}

// Bypass GlobalAlloc so a heap-only limit cannot pass this test.
#[cfg(target_os = "macos")]
fn check_vm_limit() {
    use std::ffi::c_void;
    unsafe extern "C" {
        fn mmap(
            addr: *mut c_void,
            len: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            offset: i64,
        ) -> *mut c_void;
        fn munmap(addr: *mut c_void, len: usize) -> i32;
    }
    // SAFETY: anonymous private mappings at kernel-selected addresses. No
    // pointers are dereferenced and the small mapping is released immediately.
    unsafe {
        let map = |len| mmap(std::ptr::null_mut(), len, 3, 0x1002, -1, 0);
        let small = map(16384);
        assert_ne!(small as isize, -1);
        assert_eq!(munmap(small, 16384), 0);
        assert_eq!(map(256 * 1024 * 1024) as isize, -1);
        assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(12)); // ENOMEM
    }
}
