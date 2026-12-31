//! Borrow the common, unambiguous HTTP/1.1 subset directly from the receive
//! buffer. This parser never diagnoses a bad request. All other syntax goes
//! to read_request, including chunked bodies, upgrades and non-ASCII headers.

use super::{Request, CAPACITY};

pub(super) enum Result {
    Reply { consumed: usize, keep_alive: bool },
    Incomplete,
    Fallback,
}

pub(super) fn execute(
    bytes: &[u8],
    handler: &impl Fn(&Request<'_>, &mut Vec<u8>) -> bool,
    output: &mut Vec<u8>,
) -> Result {
    let mut lines = bytes.split_inclusive(|b| *b == b'\n');
    let Some(line) = lines.next() else {
        return Result::Incomplete;
    };
    let Some(request_line) = line.strip_suffix(b" HTTP/1.1\r\n") else {
        return if line.ends_with(b"\n") {
            Result::Fallback
        } else {
            Result::Incomplete
        };
    };
    let Ok(line_str) = std::str::from_utf8(request_line) else {
        return Result::Fallback;
    };
    let Some((method, target)) = line_str.split_once(' ') else {
        return Result::Fallback;
    };
    if !matches!(method, "GET" | "POST") || !target.starts_with('/') {
        return Result::Fallback;
    }

    let mut offset = line.len();
    let mut headers = [("", ""); 32];
    let mut count = 0;
    let mut has_host = false;
    let mut length = None;
    let mut keep_alive = true;
    loop {
        let Some(line) = lines.next() else {
            return Result::Incomplete;
        };
        offset += line.len();
        if line == b"\r\n" {
            break;
        }
        let Some(line) = line.strip_suffix(b"\r\n") else {
            return if line.ends_with(b"\n") {
                Result::Fallback
            } else {
                Result::Incomplete
            };
        };
        let Ok(line) = std::str::from_utf8(line) else {
            return Result::Fallback;
        };
        let Some((name, raw)) = line.split_once(':') else {
            return Result::Fallback;
        };
        if count == headers.len()
            || name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || !raw.bytes().all(|b| matches!(b, b' '..=b'~' | b'\t'))
        {
            return Result::Fallback;
        }
        let value = raw.trim_matches([' ', '\t']);
        if name.eq_ignore_ascii_case("host") {
            if has_host || !valid_host(value) {
                return Result::Fallback;
            }
            has_host = true;
        } else if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Result::Fallback;
            }
            let Ok(size) = value.parse::<usize>() else {
                return Result::Fallback;
            };
            if size > CAPACITY || (method == "GET" && size != 0) {
                return Result::Fallback;
            }
            length = Some(size);
        } else if name.eq_ignore_ascii_case("connection") {
            if value.eq_ignore_ascii_case("close") {
                keep_alive = false;
            } else if !value.eq_ignore_ascii_case("keep-alive") {
                return Result::Fallback;
            }
        } else if name.eq_ignore_ascii_case("transfer-encoding")
            || name.eq_ignore_ascii_case("upgrade")
            || name.eq_ignore_ascii_case("expect")
        {
            return Result::Fallback;
        }
        headers[count] = (name, value);
        count += 1;
    }
    let consumed = offset + length.unwrap_or(0);
    if !has_host || consumed > CAPACITY {
        return Result::Fallback;
    }
    let Some(body) = bytes.get(offset..consumed) else {
        return Result::Incomplete;
    };
    let request = Request {
        method,
        target,
        headers: &headers[..count],
        body,
        keep_alive,
    };
    if request
        .target
        .bytes()
        .all(|b| b.is_ascii_graphic() && !matches!(b, b'#' | b'\\'))
        && handler(&request, output)
        && !output.is_empty()
    {
        Result::Reply {
            consumed,
            keep_alive,
        }
    } else {
        Result::Fallback
    }
}

// Restrict the authority to a subset guaranteed to pass the Request URL
// constructor. Leave IDNA, IPv6 and WHATWG numeric host syntax to the JS path.
fn valid_host(value: &str) -> bool {
    let name = match value.split_once(':') {
        Some((name, port))
            if port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok() =>
        {
            name
        }
        Some(_) => return false,
        None => value,
    };
    if name.as_bytes().last().is_some_and(u8::is_ascii_digit) {
        return name.parse::<std::net::Ipv4Addr>().is_ok();
    }
    name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && !label
                    .as_bytes()
                    .get(..4)
                    .is_some_and(|p| p.eq_ignore_ascii_case(b"xn--"))
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && name
            .rsplit('.')
            .next()
            .is_some_and(|last| last.as_bytes()[0].is_ascii_alphabetic())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_body_and_consumes_exactly_one_frame() {
        let post = b"POST /path?q=1 HTTP/1.1\r\nHost: localhost:1234\r\nCoNtEnT-LeNgTh: 3\r\nX-Foo: a\t\r\nX-Foo: b\r\n\r\na\0b";
        let get = b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: Close\r\n\r\n";
        let mut response = vec![];
        for end in 0..post.len() {
            assert!(matches!(
                execute(
                    &post[..end],
                    &|_, _| panic!("early dispatch"),
                    &mut response
                ),
                Result::Incomplete
            ));
        }
        let input = [post.as_slice(), get.as_slice()].concat();
        let result = execute(
            &input,
            &|req, out| {
                assert_eq!(req.method, "POST");
                assert_eq!(req.target, "/path?q=1");
                assert_eq!(&req.headers[2..], &[("X-Foo", "a"), ("X-Foo", "b")]);
                assert_eq!(req.body, b"a\0b");
                assert!(req.keep_alive);
                out.push(1);
                true
            },
            &mut response,
        );
        let Result::Reply {
            consumed,
            keep_alive: true,
        } = result
        else {
            panic!()
        };
        assert_eq!(consumed, post.len());
        response.clear();
        assert!(matches!(
            execute(
                &input[consumed..],
                &|req, out| {
                    assert!(!req.keep_alive);
                    out.push(2);
                    true
                },
                &mut response
            ),
            Result::Reply {
                keep_alive: false,
                ..
            }
        ));
    }

    #[test]
    fn hands_off_unsupported_frames_without_running_handler() {
        for headers in [
            "Host: invalid:99999",
            "Host: 0xff.555",
            "Host: a\r\nHost: b",
            "Host: a\r\nUpgrade: websocket",
            "Host: a\r\nTransfer-Encoding: chunked",
            "Host: a\r\nContent-Length: 0\r\nContent-Length: 0",
            "Host: a\r\nContent-Length: 4",
            "Host: a\r\nBad Field: 1",
            "Host: a\r\nBad: \0",
            "X-Other: a",
        ] {
            let wire = format!("GET / HTTP/1.1\r\n{headers}\r\n\r\n");
            assert!(matches!(
                execute(wire.as_bytes(), &|_, _| panic!("{headers}"), &mut vec![]),
                Result::Fallback
            ));
        }
        assert!(matches!(
            execute(
                b"GET / HTTP/1.1\r\nHost: example.org\r\n\r\n",
                &|_, _| false,
                &mut vec![]
            ),
            Result::Fallback
        ));
    }
}
