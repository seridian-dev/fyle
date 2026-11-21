//! One-shot loopback redirect receiver for the OAuth authorization-code flow.
//!
//! Binds `127.0.0.1` only, on an ephemeral port, and accepts exactly one
//! request to `/callback`. Blocking std::net only; no async runtime.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};
use thiserror::Error;

const POLL_INTERVAL: Duration = Duration::from_millis(20);
const MAX_REQUEST_BYTES: usize = 8 * 1024;
const CALLBACK_PATH: &str = "/callback";
const SUCCESS_PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>Signed in</title>\
</head><body><p>Signed in to Fyle. You can close this window.</p></body></html>";
const FAILURE_PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>Sign-in</title>\
</head><body><p>Sign-in did not complete. You can close this window and try again.</p>\
</body></html>";
const NOT_FOUND_PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<title>Not found</title></head><body><p>Not found.</p></body></html>";

/// Authorization code returned by the provider. Debug output is redacted.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthorizationCode(String);

impl AuthorizationCode {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for AuthorizationCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AuthorizationCode(<redacted>)")
    }
}

#[derive(Debug, Error)]
pub enum LoopbackError {
    #[error("loopback I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("no sign-in callback arrived before the timeout")]
    Timeout,
    #[error("sign-in callback state did not match the request")]
    StateMismatch,
    #[error("sign-in callback did not include an authorization code")]
    MissingCode,
    #[error("sign-in provider returned error `{0}`")]
    Provider(String),
    #[error("malformed sign-in callback request")]
    BadRequest,
    #[error("unexpected sign-in callback path")]
    UnexpectedPath,
}

/// A bound loopback listener that will accept one callback.
pub struct LoopbackRedirect {
    listener: TcpListener,
    addr: SocketAddr,
}

impl LoopbackRedirect {
    /// Bind `127.0.0.1:0`. Never binds a wildcard address.
    pub fn bind() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let addr = listener.local_addr()?;
        Ok(Self { listener, addr })
    }

    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// `http://127.0.0.1:<port>/callback`
    #[must_use]
    pub fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}{CALLBACK_PATH}", self.addr.port())
    }

    /// Serve exactly one request and return the code if `state` matches.
    pub fn wait_for_code(
        self,
        expected_state: &str,
        timeout: Duration,
    ) -> Result<AuthorizationCode, LoopbackError> {
        let deadline = Instant::now() + timeout;
        self.listener.set_nonblocking(true)?;
        let mut stream = loop {
            match self.listener.accept() {
                Ok((stream, _peer)) => break stream,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return Err(LoopbackError::Timeout);
                    }
                    thread::sleep(POLL_INTERVAL);
                }
                Err(error) => return Err(error.into()),
            }
        };
        stream.set_nonblocking(false)?;
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        stream.set_read_timeout(Some(remaining))?;

        let outcome = read_request_target(&mut stream)
            .and_then(|target| evaluate_callback(&target, expected_state));
        respond(&mut stream, &outcome);
        outcome
    }
}

/// Read the request head and return the request-target of a `GET` request.
fn read_request_target(stream: &mut TcpStream) -> Result<String, LoopbackError> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0_u8; 1024];
    loop {
        let read = match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Err(LoopbackError::Timeout);
            }
            Err(error) => return Err(error.into()),
        };
        buf.extend_from_slice(&chunk[..read]);
        if find_head_end(&buf).is_some() {
            break;
        }
        if buf.len() > MAX_REQUEST_BYTES {
            return Err(LoopbackError::BadRequest);
        }
    }
    let head_end = find_head_end(&buf).unwrap_or(buf.len());
    let head = std::str::from_utf8(&buf[..head_end]).map_err(|_| LoopbackError::BadRequest)?;
    let request_line = head.lines().next().ok_or(LoopbackError::BadRequest)?;
    let mut parts = request_line.split(' ');
    match (parts.next(), parts.next(), parts.next()) {
        (Some("GET"), Some(target), Some(version)) if version.starts_with("HTTP/1.") => {
            Ok(target.to_owned())
        }
        _ => Err(LoopbackError::BadRequest),
    }
}

fn find_head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|window| window == b"\r\n\r\n")
}

/// Validate the callback target: path, provider error, state, then code.
fn evaluate_callback(
    target: &str,
    expected_state: &str,
) -> Result<AuthorizationCode, LoopbackError> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != CALLBACK_PATH {
        return Err(LoopbackError::UnexpectedPath);
    }
    let mut code = None;
    let mut state = None;
    let mut error = None;
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (raw_key, raw_value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = percent_decode(raw_key).ok_or(LoopbackError::BadRequest)?;
        let value = percent_decode(raw_value).ok_or(LoopbackError::BadRequest)?;
        match key.as_str() {
            "code" => code = Some(value),
            "state" => state = Some(value),
            "error" => error = Some(value),
            _ => {}
        }
    }
    if let Some(error) = error {
        return Err(LoopbackError::Provider(sanitize_error_code(&error)));
    }
    let state = state.ok_or(LoopbackError::StateMismatch)?;
    if !constant_time_eq(state.as_bytes(), expected_state.as_bytes()) {
        return Err(LoopbackError::StateMismatch);
    }
    match code {
        Some(code) if !code.is_empty() => Ok(AuthorizationCode(code)),
        _ => Err(LoopbackError::MissingCode),
    }
}

/// Keep provider error codes short and printable so they cannot inject text.
fn sanitize_error_code(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(64)
        .collect();
    if clean.is_empty() {
        "unknown".to_owned()
    } else {
        clean
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0_u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Decode `+` as space and `%XX` escapes. Returns `None` for invalid escapes or non-UTF-8.
fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = bytes.get(i + 1..i + 3)?;
                let hex = std::str::from_utf8(hex).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 2;
            }
            byte => out.push(byte),
        }
        i += 1;
    }
    String::from_utf8(out).ok()
}

fn respond(stream: &mut TcpStream, outcome: &Result<AuthorizationCode, LoopbackError>) {
    let (status, body) = match outcome {
        Ok(_) => ("200 OK", SUCCESS_PAGE),
        Err(LoopbackError::UnexpectedPath) => ("404 Not Found", NOT_FOUND_PAGE),
        Err(_) => ("400 Bad Request", FAILURE_PAGE),
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    // The browser may already have gone away; the flow result does not depend on this write.
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{IpAddr, Ipv4Addr, TcpStream};
    use std::thread;

    const WAIT: Duration = Duration::from_secs(5);

    /// Send a raw HTTP request to the listener and return the full response text.
    fn send(addr: SocketAddr, request: &str) -> String {
        let mut stream = TcpStream::connect(addr).expect("connect");
        stream.set_read_timeout(Some(WAIT)).expect("timeout");
        stream.write_all(request.as_bytes()).expect("write");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read");
        response
    }

    /// Run the receiver on a thread, perform one request, return (receiver result, HTTP response).
    fn round_trip(
        expected_state: &'static str,
        request_target: &str,
    ) -> (Result<AuthorizationCode, LoopbackError>, String) {
        let redirect = LoopbackRedirect::bind().expect("bind");
        let addr = redirect.local_addr();
        let server = thread::spawn(move || redirect.wait_for_code(expected_state, WAIT));
        let request = format!("GET {request_target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        let response = send(addr, &request);
        (server.join().expect("server thread"), response)
    }

    #[test]
    fn binds_loopback_only_with_ephemeral_port() {
        let redirect = LoopbackRedirect::bind().expect("bind");
        let addr = redirect.local_addr();
        assert_eq!(addr.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_ne!(addr.port(), 0);
    }

    #[test]
    fn redirect_uri_uses_chosen_port_and_callback_path() {
        let redirect = LoopbackRedirect::bind().expect("bind");
        let port = redirect.local_addr().port();
        assert_eq!(
            redirect.redirect_uri(),
            format!("http://127.0.0.1:{port}/callback")
        );
    }

    #[test]
    fn accepts_matching_state_and_returns_code() {
        let (result, response) = round_trip("s-123", "/callback?code=abc%2Bdef&state=s-123");
        assert_eq!(result.expect("code").as_str(), "abc+def");
        assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
        assert!(response.contains("You can close this window"), "{response}");
        assert!(response.contains("text/html"), "{response}");
    }

    #[test]
    fn rejects_mismatched_state_and_still_answers_politely() {
        let (result, response) = round_trip("expected", "/callback?code=abc&state=attacker");
        assert!(matches!(result, Err(LoopbackError::StateMismatch)));
        assert!(response.starts_with("HTTP/1.1 400 "), "{response}");
        assert!(!response.contains("abc"), "code must not be echoed");
    }

    #[test]
    fn provider_error_parameter_fails_the_flow() {
        let (result, response) = round_trip(
            "s-1",
            "/callback?error=access_denied&error_description=nope&state=s-1",
        );
        match result {
            Err(LoopbackError::Provider(code)) => assert_eq!(code, "access_denied"),
            other => panic!("expected provider error, got {other:?}"),
        }
        assert!(response.starts_with("HTTP/1.1 400 "), "{response}");
    }

    #[test]
    fn callback_without_code_is_rejected() {
        let (result, _) = round_trip("s-1", "/callback?state=s-1");
        assert!(matches!(result, Err(LoopbackError::MissingCode)));
    }

    #[test]
    fn other_paths_are_not_the_callback() {
        let (result, response) = round_trip("s-1", "/favicon.ico");
        assert!(matches!(result, Err(LoopbackError::UnexpectedPath)));
        assert!(response.starts_with("HTTP/1.1 404 "), "{response}");
    }

    #[test]
    fn times_out_when_no_request_arrives() {
        let redirect = LoopbackRedirect::bind().expect("bind");
        let started = std::time::Instant::now();
        let result = redirect.wait_for_code("s-1", Duration::from_millis(200));
        assert!(matches!(result, Err(LoopbackError::Timeout)));
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn debug_output_redacts_the_code() {
        let code = AuthorizationCode("very-secret".to_owned());
        assert!(!format!("{code:?}").contains("very-secret"));
    }
}
