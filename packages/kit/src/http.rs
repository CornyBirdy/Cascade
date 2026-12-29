//! HTTPS through Windows' own WinHTTP (the system's proxy settings, no
//! certificates to carry). Redirects aren't followed when a request carries
//! a sign-in, so a key never goes to another host.

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Networking::WinHttp::*;

#[derive(Debug, PartialEq)]
pub enum Error {
    /// No connection, or no answer.
    Offline,
    /// An answer other than 2xx: its status and body.
    Status(u32, String),
    /// The answer couldn't be read.
    Bad(String),
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Splits `https://host/path` into host and path.
pub fn split(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://")?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    (!host.is_empty() && !host.contains(['@', ':', ' '])).then_some((host, path))
}

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// A request: `method` to `url` with `headers`, and a body for POST.
pub fn request(method: &str, url: &str, headers: &[(&str, &str)], body: Option<&[u8]>) -> Result<Vec<u8>, Error> {
    let (host, path) = split(url).ok_or_else(|| Error::Bad("not an https link".into()))?;
    unsafe {
        let agent = wide("Cascade");
        let session = Handle(WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0));
        if session.0.is_null() {
            return Err(Error::Offline);
        }
        WinHttpSetTimeouts(session.0, 8000, 8000, 10000, 15000);
        let h = wide(host);
        let conn = Handle(WinHttpConnect(session.0, h.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0));
        if conn.0.is_null() {
            return Err(Error::Offline);
        }
        let (verb, object) = (wide(method), wide(path));
        let req = Handle(WinHttpOpenRequest(
            conn.0,
            verb.as_ptr(),
            object.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ));
        if req.0.is_null() {
            return Err(Error::Offline);
        }
        let off = WINHTTP_DISABLE_REDIRECTS;
        WinHttpSetOption(req.0, WINHTTP_OPTION_DISABLE_FEATURE, &off as *const u32 as *const c_void, 4);
        let text: String = headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
        let hw: Vec<u16> = text.encode_utf16().collect();
        let (bp, bl) = match body {
            Some(b) => (b.as_ptr() as *const c_void, b.len() as u32),
            None => (null(), 0),
        };
        let hp = if hw.is_empty() { null() } else { hw.as_ptr() };
        if WinHttpSendRequest(req.0, hp, hw.len() as u32, bp, bl, bl, 0) == 0 {
            return Err(Error::Offline);
        }
        if WinHttpReceiveResponse(req.0, null_mut()) == 0 {
            return Err(Error::Offline);
        }
        let mut status = 0u32;
        let mut len = 4u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            &mut status as *mut u32 as *mut c_void,
            &mut len,
            null_mut(),
        );
        let mut out = Vec::new();
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            let mut read = 0u32;
            if WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut read) == 0 || read == 0 {
                break;
            }
            out.extend_from_slice(&buf[..read as usize]);
            if out.len() > 16 << 20 {
                return Err(Error::Bad("too big".into()));
            }
        }
        if !(200..300).contains(&status) {
            return Err(Error::Status(status, String::from_utf8_lossy(&out).chars().take(300).collect()));
        }
        Ok(out)
    }
}

/// GET returning JSON.
pub fn get_json(url: &str, headers: &[(&str, &str)]) -> Result<serde_json::Value, Error> {
    let body = request("GET", url, headers, None)?;
    serde_json::from_slice(&body).map_err(|e| Error::Bad(e.to_string()))
}

/// POST of `body` returning JSON.
pub fn post_json(url: &str, headers: &[(&str, &str)], body: &[u8]) -> Result<serde_json::Value, Error> {
    let body = request("POST", url, headers, Some(body))?;
    serde_json::from_slice(&body).map_err(|e| Error::Bad(e.to_string()))
}

/// `s` made safe for a URL's query.
pub fn escape(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_and_escapes() {
        assert_eq!(split("https://api.github.com/x?y=1"), Some(("api.github.com", "/x?y=1")));
        assert_eq!(split("https://a.b"), Some(("a.b", "/")));
        assert_eq!(split("http://a.b/"), None);
        assert_eq!(split("https://user@evil.com/"), None);
        assert_eq!(escape("is:pr @me"), "is%3Apr%20%40me");
    }
}
