use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::{bail, Result};
use tiny_http::{Header, Method, Request, Response, Server};
use tracing::warn;

use crate::map::store;

const INDEX_HTML: &str = include_str!("assets/index.html");
const APP_JS: &str = include_str!("assets/app.js");
const APP_CSS: &str = include_str!("assets/app.css");

/// Tries this many ports after the requested one before giving up.
const PORT_TRIES: u16 = 20;

/// The live view: a few static files plus the map's `state.json`, read from disk on every request, so
/// the view shows whatever the pipeline last saved and holds no state of its own. Local only.
pub struct View {
    server: Arc<Server>,
    addr: SocketAddr,
    handle: Option<JoinHandle<()>>,
}

impl View {
    /// Binds 127.0.0.1 on `port` or the next free one; `0` picks any free port.
    pub fn start(output: PathBuf, port: u16) -> Result<Self> {
        let server = Arc::new(bind(port)?);
        let addr = server.server_addr().to_ip().expect("bound to an IP address");
        let serving = server.clone();
        let handle = std::thread::spawn(move || {
            for request in serving.incoming_requests() {
                respond(request, &output, addr.port());
            }
        });

        Ok(Self { server, addr, handle: Some(handle) })
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/", self.addr.port())
    }

    /// Serves until the process is stopped.
    pub fn wait(mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        self.server.unblock();
    }
}

fn bind(port: u16) -> Result<Server> {
    if port == 0 {
        return Server::http("127.0.0.1:0").map_err(|e| anyhow::anyhow!("binding the view: {e}"));
    }

    for candidate in port..port.saturating_add(PORT_TRIES) {
        if let Ok(server) = Server::http(("127.0.0.1", candidate)) {
            return Ok(server);
        }
    }

    bail!("no free port for the view between {port} and {}", port.saturating_add(PORT_TRIES - 1))
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("static header is valid")
}

/// Only requests addressed to this local port are answered, so a web page elsewhere cannot read the
/// map through DNS rebinding.
fn host_allowed(request: &Request, port: u16) -> bool {
    request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Host"))
        .is_some_and(|h| {
            let host = h.value.as_str();
            host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}")
        })
}

fn respond(request: Request, output: &std::path::Path, port: u16) {
    let (status, content_type, body): (u16, &str, Vec<u8>) = if !host_allowed(&request, port) {
        (403, "text/plain; charset=utf-8", b"forbidden".to_vec())
    } else if request.method() != &Method::Get {
        (405, "text/plain; charset=utf-8", b"method not allowed".to_vec())
    } else {
        match request.url().split('?').next().unwrap_or("") {
            "/" | "/index.html" => (200, "text/html; charset=utf-8", INDEX_HTML.as_bytes().to_vec()),
            "/app.js" => (200, "text/javascript; charset=utf-8", APP_JS.as_bytes().to_vec()),
            "/app.css" => (200, "text/css; charset=utf-8", APP_CSS.as_bytes().to_vec()),
            "/state.json" => match std::fs::read(store::state_path(output)) {
                Ok(bytes) => (200, "application/json", bytes),
                Err(_) => (404, "application/json", br#"{"error":"no map yet: run crew-docs scan"}"#.to_vec()),
            },
            _ => (404, "text/plain; charset=utf-8", b"not found".to_vec()),
        }
    };

    let response = Response::from_data(body)
        .with_status_code(status)
        .with_header(header("Content-Type", content_type))
        .with_header(header(
            "Content-Security-Policy",
            "default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; frame-ancestors 'none'",
        ))
        .with_header(header("X-Content-Type-Options", "nosniff"))
        .with_header(header("Referrer-Policy", "no-referrer"))
        .with_header(header("Cache-Control", "no-store"));

    if let Err(e) = request.respond(response) {
        warn!(error = %e, "view response failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;

    fn get(port: u16, path: &str, host: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(stream, "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).unwrap();
        let status = raw[9..12].parse().unwrap();
        let body = raw.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
        (status, body)
    }

    #[test]
    fn serves_assets_and_state_to_local_hosts_only() {
        let dir = tempfile::tempdir().unwrap();
        let view = View::start(dir.path().to_path_buf(), 0).unwrap();
        let port = view.addr.port();
        let host = format!("127.0.0.1:{port}");

        assert_eq!(get(port, "/state.json", &host).0, 404);
        std::fs::write(dir.path().join("state.json"), r#"{"version":1}"#).unwrap();
        assert_eq!(get(port, "/state.json", &host), (200, r#"{"version":1}"#.to_string()));
        assert_eq!(get(port, "/", &format!("localhost:{port}")).0, 200);
        assert_eq!(get(port, "/app.js", &host).0, 200);
        assert_eq!(get(port, "/../state.json", &host).0, 404);
        assert_eq!(get(port, "/state.json", "evil.example:80").0, 403);
    }

    #[test]
    fn assets_never_build_html_from_strings() {
        for asset in [INDEX_HTML, APP_JS] {
            assert!(!asset.contains("innerHTML"));
            assert!(!asset.contains("outerHTML"));
            assert!(!asset.contains("insertAdjacentHTML"));
            assert!(!asset.contains("document.write"));
        }
    }
}
