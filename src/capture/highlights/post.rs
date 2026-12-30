//! Taking what a game posts: one HTTP request a connection, answered 200
//! (Counter-Strike sends its next news only once it's been told so).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

/// The most a request's heading and body may be.
const HEAD: usize = 16 * 1024;
const BODY: usize = 1024 * 1024;

/// The request's body, once it's been answered. None if it isn't a POST, or
/// doesn't come properly.
pub fn take(c: &mut TcpStream) -> Option<Vec<u8>> {
    let _ = c.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = c.set_write_timeout(Some(Duration::from_secs(2)));
    let body = read(c);
    let answer = if body.is_some() { "200 OK" } else { "400 Bad Request" };
    let _ = c.write_all(format!("HTTP/1.1 {answer}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes());
    body
}

fn read(c: &mut TcpStream) -> Option<Vec<u8>> {
    let mut got = Vec::new();
    let mut buf = [0u8; 8192];
    let end = loop {
        if let Some(i) = got.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if got.len() > HEAD {
            return None;
        }
        match c.read(&mut buf) {
            Ok(n) if n > 0 => got.extend_from_slice(&buf[..n]),
            _ => return None,
        }
    };
    let head = String::from_utf8_lossy(&got[..end]).into_owned();
    if !head.starts_with("POST ") {
        return None;
    }
    let field = |name: &str| {
        head.lines().filter_map(|l| l.split_once(':')).find(|(k, _)| k.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim())
    };
    let len: usize = field("content-length")?.parse().ok().filter(|n| *n <= BODY)?;
    if field("expect").is_some_and(|v| v.eq_ignore_ascii_case("100-continue")) {
        c.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").ok()?;
    }
    let mut body = got.split_off(end);
    while body.len() < len {
        match c.read(&mut buf) {
            Ok(n) if n > 0 => body.extend_from_slice(&buf[..n]),
            _ => return None,
        }
    }
    body.truncate(len);
    Some(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// What's made of a request sent in these parts, and what's answered.
    fn send(parts: &[&str]) -> (Option<Vec<u8>>, String) {
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let t = std::thread::spawn(move || take(&mut l.accept().unwrap().0));
        for p in parts {
            c.write_all(p.as_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut answer = String::new();
        let _ = c.read_to_string(&mut answer);
        (t.join().unwrap(), answer)
    }

    #[test]
    fn takes_a_post_however_it_comes() {
        let (body, answer) = send(&["POST / HTTP/1.1\r\nHost: x\r\ncontent-le", "ngth: 11\r\n\r\n{\"a\":", "true}\n"]);
        assert_eq!(body.unwrap(), b"{\"a\":true}\n");
        assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"));
    }

    #[test]
    fn turns_the_rest_away() {
        let (body, answer) = send(&["GET / HTTP/1.1\r\nHost: x\r\n\r\n"]);
        assert!(body.is_none() && answer.starts_with("HTTP/1.1 400"));
        assert!(send(&["POST / HTTP/1.1\r\nContent-Length: 99999999\r\n\r\n"]).0.is_none());
        assert!(send(&["POST / HTTP/1.1\r\n\r\n"]).0.is_none());
    }
}
