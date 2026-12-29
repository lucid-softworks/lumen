#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "../src/linux.rs"]
mod linux;

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn main() {}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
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
