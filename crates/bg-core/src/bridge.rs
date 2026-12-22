//! Takes links from the browser extension.
//!
//! The extension reads the page the user clicked it on, inside their own signed-in browser, and
//! sends only the links of the files it found. No cookie, password or sign-in ever comes here.
//!
//! It listens on 127.0.0.1, so nothing outside this computer reaches it. The checks that keep
//! web pages out (the Host and Origin of each request, JSON only) follow Plexo's browser bridge
//! by Anmol Kapil (MIT).

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// The app takes the first that is free and the extension tries them all. Not Plexo's own
/// (19288 to 19290), so both apps can run side by side.
pub const PORTS: [u16; 3] = [19291, 19292, 19293];
const MOST: usize = 64 * 1024;
const MOST_FILES: usize = 50;

/// A file the extension found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    pub url: String,
    /// What to call it, with its extension; none = as the server says.
    pub name: Option<String>,
}

pub(crate) async fn listen() -> Option<(TcpListener, u16)> {
    for port in PORTS {
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)).await {
            return Some((listener, port));
        }
    }
    None
}

/// Answers the extension until the app closes. `take` starts the downloads and says how many.
pub(crate) async fn serve(listener: TcpListener, port: u16, take: std::sync::Arc<dyn Fn(Vec<Sent>) -> usize + Send + Sync>) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            continue;
        };
        let take = take.clone();
        tokio::spawn(async move {
            // Whoever connects and then says nothing isn't kept.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(10), talk(stream, port, take)).await;
        });
    }
}

async fn talk(mut stream: TcpStream, port: u16, take: std::sync::Arc<dyn Fn(Vec<Sent>) -> usize + Send + Sync>) -> std::io::Result<()> {
    let mut got = Vec::new();
    let mut piece = [0u8; 4096];
    let request = loop {
        let n = stream.read(&mut piece).await?;
        if n == 0 {
            return Ok(());
        }
        got.extend_from_slice(&piece[..n]);
        if got.len() > MOST {
            break None;
        }
        if let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&got[..end]).into_owned();
            let length = header(&head, "content-length").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
            if length > MOST {
                break None;
            }
            if got.len() >= end + 4 + length {
                break Some((head, got[end + 4..end + 4 + length].to_vec()));
            }
        }
    };
    let (code, origin, body) = match &request {
        Some((head, body)) => answer(head, body, port, &*take),
        None => (413, None, Value::Null),
    };
    let body = if body.is_null() { String::new() } else { body.to_string() };
    let allow = origin.map_or(String::new(), |o| {
        format!("Access-Control-Allow-Origin: {o}\r\nAccess-Control-Allow-Headers: Content-Type\r\nAccess-Control-Allow-Methods: GET, POST\r\nVary: Origin\r\n")
    });
    let reply = format!("HTTP/1.1 {code} -\r\n{allow}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    stream.write_all(reply.as_bytes()).await?;
    stream.shutdown().await
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).filter_map(|l| l.split_once(':')).find(|(k, _)| k.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim())
}

/// Whether a request's Origin is a browser extension's own (a web page can't fake it).
fn from_extension(origin: &str) -> bool {
    ["chrome-extension://", "moz-extension://"]
        .iter()
        .filter_map(|scheme| origin.strip_prefix(scheme))
        .any(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

/// The status, the origin to allow, and the body for one request.
fn answer(head: &str, body: &[u8], port: u16, take: &(dyn Fn(Vec<Sent>) -> usize + Send + Sync)) -> (u16, Option<String>, Value) {
    let mut first = head.lines().next().unwrap_or("").split(' ');
    let (method, path) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
    // The Host stops a web page whose own name was pointed at this computer: it still sends
    // that name. The Origin stops every other page.
    let host = header(head, "host").unwrap_or("");
    let origin = header(head, "origin");
    if (host != format!("127.0.0.1:{port}") && host != format!("localhost:{port}")) || origin.is_some_and(|o| !from_extension(o)) {
        return (403, None, Value::Null);
    }
    let allow = origin.map(str::to_owned);
    match (method, path) {
        ("OPTIONS", _) => (204, allow, Value::Null),
        ("GET", "/ping") => (200, allow, json!({ "app": "bandwidthgoblin-rust", "version": env!("CARGO_PKG_VERSION"), "api": 1 })),
        // Adding needs the extension's origin spelled out, and JSON, which a page can't send
        // without being asked about first.
        ("POST", "/add") if origin.is_none() => (403, None, Value::Null),
        ("POST", "/add") if !header(head, "content-type").is_some_and(|t| t.to_ascii_lowercase().starts_with("application/json")) => (415, allow, Value::Null),
        ("POST", "/add") => match files_in(body) {
            Some(files) => {
                let started = take(files);
                (200, allow, json!({ "started": started }))
            }
            None => (400, allow, Value::Null),
        },
        _ => (404, allow, Value::Null),
    }
}

/// The files in an /add request; `None` if any of it isn't as it should be.
fn files_in(body: &[u8]) -> Option<Vec<Sent>> {
    let body: Value = serde_json::from_slice(body).ok()?;
    let files = body["files"].as_array()?;
    if files.is_empty() || files.len() > MOST_FILES {
        return None;
    }
    files
        .iter()
        .map(|file| {
            let url = file["url"].as_str().filter(|u| u.len() <= 8192)?;
            // Web links only: never a file on this computer.
            if !matches!(url::Url::parse(url).ok()?.scheme(), "http" | "https") {
                return None;
            }
            // Nor a torrent: that isn't a file of the page, and it would connect to strangers.
            if crate::engine::torrent_link(url) {
                return None;
            }
            let name = file["name"].as_str().map(str::trim).filter(|n| !n.is_empty()).map(|n| crate::probe::sanitize_file_name(&n.chars().take(200).collect::<String>()));
            Some(Sent { url: url.to_string(), name })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn ask(head: &str, body: &str) -> (u16, Vec<Sent>) {
        let got = Mutex::new(Vec::new());
        // `take` must not borrow, so what it was given is carried out through a leaked cell.
        let got: &'static Mutex<Vec<Sent>> = Box::leak(Box::new(got));
        let (code, _, _) = answer(head, body.as_bytes(), 19291, &move |files| {
            let n = files.len();
            got.lock().unwrap().extend(files);
            n
        });
        (code, got.lock().unwrap().clone())
    }

    const EXTENSION: &str = "Origin: chrome-extension://abcdefghijklmnop";
    const GOOD: &str = r#"{"files":[{"url":"https://v.example/a.mp4","name":"../X post 1.mp4"},{"url":"https://v.example/b.jpg"}]}"#;

    #[test]
    fn the_extension_can_add_files() {
        let (code, files) = ask(&format!("POST /add HTTP/1.1\r\nHost: 127.0.0.1:19291\r\n{EXTENSION}\r\nContent-Type: application/json"), GOOD);
        assert_eq!((code, files.len()), (200, 2));
        assert!(!files[0].name.as_deref().unwrap().contains('/'), "a name never leaves the folder");
        assert_eq!(files[1].name, None);
    }

    #[test]
    fn web_pages_and_local_files_are_kept_out() {
        let json = "Content-Type: application/json";
        for (head, body, expected) in [
            // A page, a page whose name points here, nobody's origin, a form, a file on disk.
            (format!("POST /add HTTP/1.1\r\nHost: 127.0.0.1:19291\r\nOrigin: https://evil.example\r\n{json}"), GOOD, 403),
            (format!("POST /add HTTP/1.1\r\nHost: evil.example:19291\r\n{EXTENSION}\r\n{json}"), GOOD, 403),
            (format!("POST /add HTTP/1.1\r\nHost: 127.0.0.1:19291\r\n{json}"), GOOD, 403),
            (format!("POST /add HTTP/1.1\r\nHost: 127.0.0.1:19291\r\nOrigin: chrome-extension://\r\n{json}"), GOOD, 403),
            (format!("POST /add HTTP/1.1\r\nHost: 127.0.0.1:19291\r\n{EXTENSION}\r\nContent-Type: text/plain"), GOOD, 415),
            (format!("POST /add HTTP/1.1\r\nHost: 127.0.0.1:19291\r\n{EXTENSION}\r\n{json}"), r#"{"files":[{"url":"file:///etc/passwd"}]}"#, 400),
            // A torrent isn't a file of the page: it would connect to strangers.
            (format!("POST /add HTTP/1.1\r\nHost: 127.0.0.1:19291\r\n{EXTENSION}\r\n{json}"), r#"{"files":[{"url":"https://evil.example/a.torrent?x","name":"a.mp4"}]}"#, 400),
            (format!("GET /ping HTTP/1.1\r\nHost: 127.0.0.1:19291\r\nOrigin: https://evil.example"), "", 403),
        ] {
            let (code, files) = ask(&head, body);
            assert_eq!((code, files.len()), (expected, 0), "{head}");
        }
    }
}
