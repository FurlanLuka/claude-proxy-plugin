use std::io::Read;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::{bail, Result};
use tiny_http::{Header, Method, Request, Response, Server};
use tracing::warn;

use crate::map::store;
use crate::serve::status::{self, SharedStatus};
use crate::view::api;
use crate::view::cache::IndexCache;
use crate::view::mcp;

const INDEX_HTML: &str = include_str!("assets/index.html");
const APP_JS: &str = include_str!("assets/app.js");
const APP_CSS: &str = include_str!("assets/app.css");
/// The search page. It lives beside the live scan view until that view is redesigned.
const FIND_HTML: &str = include_str!("assets/find.html");
const FIND_JS: &str = include_str!("assets/find.js");
const FIND_CSS: &str = include_str!("assets/find.css");

/// Tries this many ports after the requested one before giving up.
const PORT_TRIES: u16 = 20;
/// Largest MCP message read. A search or a read is a few hundred bytes.
const MAX_BODY: u64 = 64 * 1024;

/// The view: a few static files plus the map's `state.json`, read from disk on every request, so the
/// view shows whatever the pipeline last saved and holds no state of its own. Also the map's MCP
/// endpoint for agents, and under `serve` the server's status.
pub struct View {
    server: Arc<Server>,
    addr: SocketAddr,
    handle: Option<JoinHandle<()>>,
}

/// What a request may see and which Host names it may arrive under.
struct Site {
    output: PathBuf,
    /// `Host` header values accepted. Anything else is refused, so a web page elsewhere cannot read
    /// the map through DNS rebinding.
    hosts: Vec<String>,
    status: Option<SharedStatus>,
    index: IndexCache,
}

impl View {
    /// Binds 127.0.0.1 on `port` or the next free one; `0` picks any free port.
    pub fn start(output: PathBuf, port: u16) -> Result<Self> {
        Self::start_with_hosts(output, port, &[])
    }

    /// Like [`View::start`], also answering to `extra` host names: the name a proxy in front of it
    /// forwards with (`tailscale serve`), as `server.hosts` lists them.
    pub fn start_with_hosts(output: PathBuf, port: u16, extra: &[String]) -> Result<Self> {
        let server = bind(port)?;
        let port = server.server_addr().to_ip().expect("bound to an IP address").port();
        let mut hosts = vec![format!("127.0.0.1:{port}"), format!("localhost:{port}")];
        hosts.extend(extra.iter().cloned());

        Ok(Self::spawn(server, Site { output, hosts, status: None, index: IndexCache::default() }))
    }

    /// Binds exactly `listen` for `crew-docs serve`, with no fallback port: agents keep the MCP URL.
    /// `hosts` are names the server is reached by besides its address, such as a tailnet name.
    pub fn serve(output: PathBuf, listen: SocketAddr, hosts: &[String], status: SharedStatus) -> Result<Self> {
        let server = Server::http(listen).map_err(|e| anyhow::anyhow!("listening on {listen}: {e}"))?;
        let port = server.server_addr().to_ip().expect("bound to an IP address").port();
        let bound = SocketAddr::new(listen.ip(), port);
        let mut allowed = vec![bound.to_string(), format!("127.0.0.1:{port}"), format!("localhost:{port}")];

        for host in hosts {
            allowed.push(host.clone());

            if !host.contains(':') {
                allowed.push(format!("{host}:{port}"));
            }
        }

        Ok(Self::spawn(server, Site { output, hosts: allowed, status: Some(status), index: IndexCache::default() }))
    }

    fn spawn(server: Server, site: Site) -> Self {
        let server = Arc::new(server);
        let addr = server.server_addr().to_ip().expect("bound to an IP address");
        let serving = server.clone();
        let handle = std::thread::spawn(move || {
            for request in serving.incoming_requests() {
                respond(request, &site);
            }
        });

        Self { server, addr, handle: Some(handle) }
    }

    pub fn url(&self) -> String {
        format!("http://{}/", self.addr)
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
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

fn header_value<'r>(request: &'r Request, name: &'static str) -> Option<&'r str> {
    request.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.as_str())
}

fn host_allowed(request: &Request, site: &Site) -> bool {
    header_value(request, "Host").is_some_and(|host| site.hosts.iter().any(|h| h == host))
}

/// A browser always sends `Origin` on a cross-site POST; agents send none. Only pages from this server
/// itself may post.
fn origin_allowed(request: &Request, site: &Site) -> bool {
    match header_value(request, "Origin") {
        None => true,
        Some(origin) => site.hosts.iter().any(|h| origin == format!("http://{h}")),
    }
}

type Reply = (u16, &'static str, Vec<u8>);

fn plain(status: u16, text: &str) -> Reply {
    (status, "text/plain; charset=utf-8", text.as_bytes().to_vec())
}

fn respond(mut request: Request, site: &Site) {
    let (path, query) = match request.url().split_once('?') {
        Some((path, query)) => (path.to_string(), query.to_string()),
        None => (request.url().to_string(), String::new()),
    };
    let (status, content_type, body): Reply = if !host_allowed(&request, site) {
        let host: String = header_value(&request, "Host").unwrap_or("").chars().take(100).collect();
        warn!(host, "refused a request for a host name not in server.hosts");
        plain(403, &format!("unknown host {host:?}: add it to \"server\": {{ \"hosts\": [...] }} in crew-docs.json"))
    } else if path == "/mcp" {
        answer_mcp(&mut request, site)
    } else if request.method() != &Method::Get {
        plain(405, "method not allowed")
    } else if let Some(answer) = api::respond(&path, &query, &site.index, &site.output) {
        match answer {
            Ok(value) => (200, "application/json", serde_json::to_vec(&value).unwrap_or_default()),
            Err(error) => (error.status(), "application/json", error.body()),
        }
    } else {
        match path.as_str() {
            "/" | "/index.html" => (200, "text/html; charset=utf-8", INDEX_HTML.as_bytes().to_vec()),
            "/app.js" => (200, "text/javascript; charset=utf-8", APP_JS.as_bytes().to_vec()),
            "/app.css" => (200, "text/css; charset=utf-8", APP_CSS.as_bytes().to_vec()),
            "/find" | "/find/" => (200, "text/html; charset=utf-8", FIND_HTML.as_bytes().to_vec()),
            "/find.js" => (200, "text/javascript; charset=utf-8", FIND_JS.as_bytes().to_vec()),
            "/find.css" => (200, "text/css; charset=utf-8", FIND_CSS.as_bytes().to_vec()),
            "/state.json" => match std::fs::read(store::state_path(&site.output)) {
                Ok(bytes) => (200, "application/json", bytes),
                Err(_) => (404, "application/json", br#"{"error":"no map yet: run crew-docs scan"}"#.to_vec()),
            },
            "/server.json" => match &site.status {
                Some(shared) => (200, "application/json", status::to_json(shared)),
                None => (404, "application/json", br#"{"error":"not running under crew-docs serve"}"#.to_vec()),
            },
            _ => plain(404, "not found"),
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

fn answer_mcp(request: &mut Request, site: &Site) -> Reply {
    if request.method() != &Method::Post {
        return plain(405, "POST JSON-RPC messages here");
    }

    if !origin_allowed(request, site) {
        return plain(403, "forbidden");
    }

    let mut body = Vec::new();

    if request.as_reader().take(MAX_BODY + 1).read_to_end(&mut body).is_err() {
        return plain(400, "could not read the request");
    }

    if body.len() as u64 > MAX_BODY {
        return plain(413, "message too large");
    }

    let index = || site.index.get(&site.output).map(|(_, index)| index).map_err(|e| e.message());

    match mcp::handle(&site.output, &index, &body) {
        Some(reply) => (200, "application/json", serde_json::to_vec(&reply).unwrap_or_default()),
        None => (202, "application/json", Vec::new()),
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
        let port = view.port();
        let host = format!("127.0.0.1:{port}");

        assert_eq!(get(port, "/state.json", &host).0, 404);
        std::fs::write(dir.path().join("state.json"), r#"{"version":1}"#).unwrap();
        assert_eq!(get(port, "/state.json", &host), (200, r#"{"version":1}"#.to_string()));
        assert_eq!(get(port, "/", &format!("localhost:{port}")).0, 200);
        assert_eq!(get(port, "/app.js", &host).0, 200);
        assert_eq!(get(port, "/find", &host).0, 200);
        assert_eq!(get(port, "/find.js", &host).0, 200);
        assert_eq!(get(port, "/find.css", &host).0, 200);
        assert_eq!(get(port, "/../state.json", &host).0, 404);
        assert_eq!(get(port, "/state.json", "evil.example:80").0, 403);
    }

    #[test]
    fn assets_never_build_html_from_strings() {
        for asset in [INDEX_HTML, APP_JS, FIND_HTML, FIND_JS] {
            assert!(!asset.contains("innerHTML"));
            assert!(!asset.contains("outerHTML"));
            assert!(!asset.contains("insertAdjacentHTML"));
            assert!(!asset.contains("document.write"));
        }
    }

    fn post(port: u16, path: &str, host: &str, origin: Option<&str>, body: &[u8]) -> (u16, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let origin = origin.map(|o| format!("Origin: {o}\r\n")).unwrap_or_default();
        write!(
            stream,
            "POST {path} HTTP/1.1\r\nHost: {host}\r\n{origin}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        let _ = stream.write_all(body);
        let mut raw = String::new();
        let _ = stream.read_to_string(&mut raw);
        let status = raw.get(9..12).and_then(|s| s.parse().ok()).unwrap_or(0);
        let body = raw.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
        (status, body)
    }

    fn served(dir: &std::path::Path, hosts: &[String]) -> (View, SharedStatus) {
        let status = status::shared(crate::serve::status::ServerStatus { month: "2026-12".into(), budget_dollars: 40.0, ..Default::default() });
        let view = View::serve(dir.to_path_buf(), "127.0.0.1:0".parse().unwrap(), hosts, status.clone()).unwrap();
        (view, status)
    }

    const LIST_TOOLS: &[u8] = br#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;

    #[test]
    fn agents_reach_the_mcp_endpoint_by_address_or_configured_name() {
        let dir = tempfile::tempdir().unwrap();
        let (view, _) = served(dir.path(), &["docs.tail.ts.net".to_string()]);
        let port = view.port();

        let (status, body) = post(port, "/mcp", &format!("127.0.0.1:{port}"), None, LIST_TOOLS);
        assert_eq!(status, 200);
        assert!(body.contains("search_docs"), "{body}");

        assert_eq!(post(port, "/mcp", &format!("docs.tail.ts.net:{port}"), None, LIST_TOOLS).0, 200);
        assert_eq!(post(port, "/mcp", "docs.tail.ts.net", None, LIST_TOOLS).0, 200);
        let (refused, hint) = post(port, "/mcp", "evil.example", None, LIST_TOOLS);
        assert_eq!(refused, 403);
        assert!(hint.contains("server") && hint.contains("hosts"), "{hint}");
    }

    #[test]
    fn browser_pages_from_elsewhere_cannot_post() {
        let dir = tempfile::tempdir().unwrap();
        let (view, _) = served(dir.path(), &[]);
        let port = view.port();
        let host = format!("127.0.0.1:{port}");

        assert_eq!(post(port, "/mcp", &host, Some("http://evil.example"), LIST_TOOLS).0, 403);
        assert_eq!(post(port, "/mcp", &host, Some("null"), LIST_TOOLS).0, 403);
        assert_eq!(post(port, "/mcp", &host, Some(&format!("http://{host}")), LIST_TOOLS).0, 200);
    }

    #[test]
    fn oversized_and_misdirected_messages_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (view, _) = served(dir.path(), &[]);
        let port = view.port();
        let host = format!("127.0.0.1:{port}");
        let huge = vec![b' '; (MAX_BODY + 10) as usize];

        assert_eq!(post(port, "/mcp", &host, None, &huge).0, 413);
        assert_eq!(get(port, "/mcp", &host).0, 405);
        assert_eq!(post(port, "/state.json", &host, None, b"{}").0, 405);
        assert_eq!(post(port, "/mcp", &host, None, br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).0, 202);
    }

    #[test]
    fn the_server_status_is_served_only_under_serve() {
        let dir = tempfile::tempdir().unwrap();
        let (view, status) = served(dir.path(), &[]);
        let port = view.port();
        status.lock().unwrap().month_spend = 12.5;

        let (code, body) = get(port, "/server.json", &format!("127.0.0.1:{port}"));
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();

        assert_eq!(code, 200);
        assert_eq!(json["month_spend"], 12.5);
        assert_eq!(json["budget_dollars"], 40.0);

        let local = View::start(dir.path().to_path_buf(), 0).unwrap();
        assert_eq!(get(local.port(), "/server.json", &format!("127.0.0.1:{}", local.port())).0, 404);
    }

    #[test]
    fn an_ipv6_listen_address_is_reachable_by_its_bracketed_host() {
        let dir = tempfile::tempdir().unwrap();
        let status = status::shared(Default::default());
        let Ok(view) = View::serve(dir.path().to_path_buf(), "[::1]:0".parse().unwrap(), &[], status) else {
            return; // no IPv6 loopback on this machine
        };
        let port = view.port();
        let mut stream = TcpStream::connect(("::1", port)).unwrap();
        write!(stream, "GET /server.json HTTP/1.1\r\nHost: [::1]:{port}\r\nConnection: close\r\n\r\n").unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).unwrap();

        assert!(raw.starts_with("HTTP/1.1 200"), "{raw}");
    }

    #[test]
    fn serve_binds_exactly_or_fails() {
        let dir = tempfile::tempdir().unwrap();
        let (view, status) = served(dir.path(), &[]);
        let taken: SocketAddr = format!("127.0.0.1:{}", view.port()).parse().unwrap();

        assert!(View::serve(dir.path().to_path_buf(), taken, &[], status).is_err());
    }
}
