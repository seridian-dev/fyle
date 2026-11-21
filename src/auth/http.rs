//! Minimal HTTP seam for the sign-in and account flows. Headless: no GUI imports.
//!
//! `HttpClient` is the only way auth and account code reach the network, so
//! tests substitute a fake. `UreqClient` is the production client: rustls only,
//! no redirects, bounded response bodies and a global timeout.

use std::io::Read;
use std::time::Duration;
use thiserror::Error;

/// Largest response body accepted from the identity or files API.
pub const MAX_BODY_BYTES: u64 = 256 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum HttpError {
    #[error("request refused: URL must use https (http is allowed only for loopback)")]
    InsecureUrl,
    #[error("request URL is not valid")]
    InvalidUrl,
    #[error("network request failed: {0}")]
    Transport(String),
    #[error("response body exceeds the size limit")]
    BodyTooLarge,
}

/// Network seam. Implementations must not follow redirects for token or API calls.
pub trait HttpClient: Send + Sync {
    fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<HttpResponse, HttpError>;
    fn post_form(
        &self,
        url: &str,
        form: &[(&str, &str)],
        headers: &[(&str, &str)],
    ) -> Result<HttpResponse, HttpError>;
}

/// Accept `https` everywhere and `http` only for loopback hosts.
pub fn check_transport_url(url: &str) -> Result<(), HttpError> {
    let parsed = url::Url::parse(url).map_err(|_| HttpError::InvalidUrl)?;
    match parsed.scheme() {
        "https" => Ok(()),
        "http" if matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")) => Ok(()),
        _ => Err(HttpError::InsecureUrl),
    }
}

/// Production client backed by `ureq` with the rustls TLS backend.
pub struct UreqClient {
    agent: ureq::Agent,
}

impl Default for UreqClient {
    fn default() -> Self {
        Self::new()
    }
}

impl UreqClient {
    #[must_use]
    pub fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .max_redirects(0)
            .http_status_as_error(false)
            .user_agent(concat!("Fyle/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            agent: config.into(),
        }
    }
}

impl HttpClient for UreqClient {
    fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<HttpResponse, HttpError> {
        check_transport_url(url)?;
        let mut request = self.agent.get(url);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = request.call().map_err(|error| transport_error(&error))?;
        read_response(response)
    }

    fn post_form(
        &self,
        url: &str,
        form: &[(&str, &str)],
        headers: &[(&str, &str)],
    ) -> Result<HttpResponse, HttpError> {
        check_transport_url(url)?;
        let mut request = self.agent.post(url);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = request
            .send_form(form.iter().copied())
            .map_err(|error| transport_error(&error))?;
        read_response(response)
    }
}

/// Keep the error text generic: it never carries request bodies or tokens.
fn transport_error(error: &ureq::Error) -> HttpError {
    HttpError::Transport(error.to_string())
}

fn read_response(
    mut response: ureq::http::Response<ureq::Body>,
) -> Result<HttpResponse, HttpError> {
    let status = response.status().as_u16();
    let mut body = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_BODY_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(|error| HttpError::Transport(error.to_string()))?;
    if u64::try_from(body.len()).unwrap_or(u64::MAX) > MAX_BODY_BYTES {
        return Err(HttpError::BodyTooLarge);
    }
    Ok(HttpResponse { status, body })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    /// Serve one connection with fixed raw response bytes; report the request head and body.
    fn serve_once(response: Vec<u8>) -> (String, mpsc::Receiver<String>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let url = format!(
            "http://127.0.0.1:{}/",
            listener.local_addr().expect("addr").port()
        );
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("timeout");
            let request = read_request(&mut stream);
            let _ = tx.send(request);
            let _ = stream.write_all(&response);
        });
        (url, rx)
    }

    /// Read the request head, then exactly `Content-Length` body bytes.
    fn read_request(stream: &mut std::net::TcpStream) -> String {
        let mut buf = Vec::new();
        let mut chunk = [0_u8; 1024];
        loop {
            let n = stream.read(&mut chunk).unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&buf).to_string();
            if let Some(head_end) = text.find("\r\n\r\n") {
                let length = text[..head_end]
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                if buf.len() >= head_end + 4 + length {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&buf).to_string()
    }

    fn ok_response(body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    #[test]
    fn get_returns_status_and_body_and_sends_headers() {
        let (url, rx) = serve_once(ok_response("ok"));
        let response = UreqClient::new()
            .get(&url, &[("Accept", "application/json")])
            .expect("response");
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"ok");
        let request = rx.recv().expect("request");
        assert!(request.starts_with("GET / HTTP/1.1"), "{request}");
        assert!(
            request
                .to_ascii_lowercase()
                .contains("accept: application/json"),
            "{request}"
        );
    }

    #[test]
    fn redirects_are_returned_not_followed() {
        let (url, _rx) = serve_once(
            b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_vec(),
        );
        let response = UreqClient::new().get(&url, &[]).expect("response");
        assert_eq!(response.status, 302);
    }

    #[test]
    fn error_statuses_are_returned_with_their_body() {
        let body = r#"{"error":{"code":"unauthorized","message":"no"}}"#;
        let raw = format!(
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let (url, _rx) = serve_once(raw.into_bytes());
        let response = UreqClient::new().get(&url, &[]).expect("response");
        assert_eq!(response.status, 401);
        assert_eq!(response.body, body.as_bytes());
    }

    #[test]
    fn oversized_bodies_are_refused() {
        let body = "x".repeat(usize::try_from(MAX_BODY_BYTES).expect("fits") + 1);
        let (url, _rx) = serve_once(ok_response(&body));
        assert_eq!(
            UreqClient::new().get(&url, &[]),
            Err(HttpError::BodyTooLarge)
        );
    }

    #[test]
    fn post_form_sends_urlencoded_body() {
        let (url, rx) = serve_once(ok_response("{}"));
        let response = UreqClient::new()
            .post_form(
                &url,
                &[("grant_type", "refresh_token"), ("refresh_token", "rt-1")],
                &[],
            )
            .expect("response");
        assert_eq!(response.status, 200);
        let request = rx.recv().expect("request");
        assert!(request.starts_with("POST / HTTP/1.1"), "{request}");
        assert!(
            request
                .to_ascii_lowercase()
                .contains("content-type: application/x-www-form-urlencoded"),
            "{request}"
        );
        assert!(
            request.ends_with("grant_type=refresh_token&refresh_token=rt-1"),
            "{request}"
        );
    }

    #[test]
    fn plaintext_http_to_a_remote_host_is_refused_without_network() {
        assert_eq!(
            UreqClient::new().get("http://accounts.example.test/token", &[]),
            Err(HttpError::InsecureUrl)
        );
        assert_eq!(
            UreqClient::new().post_form("http://accounts.example.test/token", &[], &[]),
            Err(HttpError::InsecureUrl)
        );
    }

    #[test]
    fn transport_check_allows_https_and_loopback_http_only() {
        assert!(check_transport_url("https://api.seridian.dev/v1").is_ok());
        assert!(check_transport_url("http://127.0.0.1:9/x").is_ok());
        assert!(check_transport_url("http://localhost:9/x").is_ok());
        assert_eq!(
            check_transport_url("ftp://127.0.0.1/x"),
            Err(HttpError::InsecureUrl)
        );
        assert_eq!(check_transport_url("not a url"), Err(HttpError::InvalidUrl));
    }
}
