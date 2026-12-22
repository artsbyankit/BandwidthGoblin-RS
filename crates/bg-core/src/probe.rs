//! What a link is before it is downloaded: its size, whether it can be fetched in ranges, and
//! its file name. Follows Plexo's `probe.ts` and `contentDisposition.ts` (MIT, Anmol Kapil).

use percent_encoding::percent_decode_str;
use reqwest::header::{HeaderMap, ACCEPT_ENCODING, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, ETAG, LAST_MODIFIED, RANGE};
use reqwest::StatusCode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    /// Where the link ended up after redirects.
    pub final_url: String,
    /// `None` when the server doesn't say.
    pub total_bytes: Option<u64>,
    /// The server answers byte-range requests.
    pub splittable: bool,
    pub file_name: String,
    /// What identifies this version of the file, to tell if it changed before resuming.
    pub validator: Option<String>,
    /// The link is a web page, not a file.
    pub html: bool,
}

#[derive(Debug)]
pub enum ProbeError {
    /// The server answered with an error status.
    Status(StatusCode),
    Network(reqwest::Error),
}

impl std::fmt::Display for ProbeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Status(status) => write!(f, "The server answered {status}"),
            Self::Network(error) => write!(f, "Couldn't reach the server: {}", describe(error)),
        }
    }
}

/// What went wrong with a request, in plain words where it is a common thing; otherwise the
/// error with its causes, which carry the useful part.
pub fn describe(error: &reqwest::Error) -> String {
    let mut cause = std::error::Error::source(error);
    while let Some(inner) = cause {
        let text = inner.to_string();
        if text.contains("dns error") || text.contains("failed to lookup address") {
            return "there is no such address, or no internet connection".to_string();
        }
        if let Some(io) = inner.downcast_ref::<std::io::Error>() {
            use std::io::ErrorKind::*;
            match io.kind() {
                ConnectionRefused => return "it refused the connection".to_string(),
                ConnectionReset | ConnectionAborted | BrokenPipe | UnexpectedEof => return "the connection was cut off".to_string(),
                NetworkUnreachable | HostUnreachable | NetworkDown => return "there is no way to it from this network".to_string(),
                _ => {}
            }
        }
        cause = inner.source();
    }
    if error.is_timeout() {
        return "it didn't answer in time".to_string();
    }
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        text = format!("{text}: {cause}");
        source = cause.source();
    }
    text
}

pub async fn probe(client: &reqwest::Client, url: &str) -> Result<Probe, ProbeError> {
    // One byte, to learn whether ranges work without downloading anything. Identity encoding:
    // a compressed body's length isn't the file's.
    let mut response = client
        .get(url)
        .header(RANGE, "bytes=0-0")
        .header(ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(ProbeError::Network)?;
    // An empty file has no first byte to give: ask again for the whole (empty) thing.
    if response.status() == StatusCode::RANGE_NOT_SATISFIABLE {
        response = client.get(url).header(ACCEPT_ENCODING, "identity").send().await.map_err(ProbeError::Network)?;
    }
    let status = response.status();
    if !status.is_success() {
        return Err(ProbeError::Status(status));
    }
    let headers = response.headers();
    let final_url = response.url().to_string();
    let (total_bytes, splittable) = if status == StatusCode::PARTIAL_CONTENT {
        (content_range_total(headers), true)
    } else {
        (header(headers, CONTENT_LENGTH.as_str()).and_then(|v| v.parse().ok()), false)
    };
    Ok(Probe {
        html: header(headers, "content-type").is_some_and(|kind| kind.to_ascii_lowercase().contains("html")),
        file_name: file_name(headers, &final_url),
        validator: header(headers, ETAG.as_str()).or_else(|| header(headers, LAST_MODIFIED.as_str())),
        splittable: splittable && total_bytes.is_some(),
        total_bytes,
        final_url,
    })
}

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers.get(name)?.to_str().ok().map(str::to_string)
}

/// The total from "bytes 0-0/12345".
fn content_range_total(headers: &HeaderMap) -> Option<u64> {
    header(headers, CONTENT_RANGE.as_str())?.rsplit_once('/')?.1.trim().parse().ok()
}

fn file_name(headers: &HeaderMap, url: &str) -> String {
    let named = header(headers, CONTENT_DISPOSITION.as_str()).and_then(|v| disposition_file_name(&v));
    let from_url = || {
        let parsed = url::Url::parse(url).ok()?;
        let last = parsed.path_segments()?.filter(|s| !s.is_empty()).next_back()?.to_string();
        Some(percent_decode_str(&last).decode_utf8_lossy().into_owned())
    };
    sanitize_file_name(&named.or_else(from_url).unwrap_or_default())
}

/// The file name in a Content-Disposition header: `filename*=UTF-8''…` wins over `filename=`.
pub fn disposition_file_name(value: &str) -> Option<String> {
    let mut plain = None;
    // Split on the semicolons between parameters, not the ones inside a quoted name.
    let mut parts = Vec::new();
    let (mut start, mut quoted, mut escaped) = (0, false, false);
    for (at, c) in value.char_indices() {
        if std::mem::take(&mut escaped) {
            continue;
        }
        match c {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => {
                parts.push(&value[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&value[start..]);
    for part in parts.into_iter().map(str::trim) {
        let Some((key, raw)) = part.split_once('=') else { continue };
        let raw = raw.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "filename*" => {
                let raw = raw.trim_matches('"');
                let encoded = raw.splitn(3, '\'').nth(2).unwrap_or(raw);
                let decoded = percent_decode_str(encoded).decode_utf8_lossy().into_owned();
                // Not UTF-8 after all: the plain name, if there is one, is the better guess.
                if !decoded.is_empty() && !decoded.contains('\u{FFFD}') {
                    return Some(decoded);
                }
            }
            "filename" => {
                let inner = raw.strip_prefix('"').map_or(raw, |r| r.strip_suffix('"').unwrap_or(r));
                plain = Some(inner.replace("\\\"", "\""));
            }
            _ => {}
        }
    }
    plain.filter(|name| !name.is_empty())
}

/// A name safe to create on any OS: no path separators, no reserved characters, never empty.
pub fn sanitize_file_name(name: &str) -> String {
    // Control and direction-changing characters go too: the second kind can make
    // an .exe read as a harmless .pdf.
    let hidden = |c: char| c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}');
    let cleaned: String = name.chars().map(|c| if hidden(c) || "/\\:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let cleaned = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if cleaned.is_empty() {
        return "download".to_string();
    }
    // Leave room under the usual 255-byte limit for " (12)" and the part-file suffix,
    // shortening the name rather than cutting off its extension.
    let (stem, extension) = match cleaned.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < cleaned.len() && cleaned.len() - dot <= 16 && cleaned[dot + 1..].chars().all(char::is_alphanumeric) => cleaned.split_at(dot),
        _ => (cleaned, ""),
    };
    let mut end = stem.len().min(200 - extension.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    let stem = stem[..end].trim_end_matches(['.', ' ']);
    // Windows keeps these names for devices, whatever the extension.
    let device = stem.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || (device.chars().count() == 4 && (device.starts_with("COM") || device.starts_with("LPT")) && device.ends_with(|c: char| c.is_ascii_digit() || "¹²³".contains(c)));
    format!("{}{stem}{extension}", if reserved || stem.is_empty() { "_" } else { "" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_content_disposition() {
        assert_eq!(disposition_file_name("attachment; filename=\"a b.zip\"").as_deref(), Some("a b.zip"));
        assert_eq!(disposition_file_name("attachment; filename=plain.bin").as_deref(), Some("plain.bin"));
        assert_eq!(
            disposition_file_name("attachment; filename=\"fallback.txt\"; filename*=UTF-8''na%C3%AFve%20file.txt").as_deref(),
            Some("naïve file.txt")
        );
        assert_eq!(disposition_file_name("inline"), None);
    }

    #[test]
    fn names_are_made_safe() {
        assert_eq!(sanitize_file_name("con.txt"), "_con.txt");
        assert_eq!(sanitize_file_name("COM1"), "_COM1");
        assert_eq!(sanitize_file_name("lpt².log"), "_lpt².log");
        assert_eq!(sanitize_file_name("a title. . "), "a title");
        assert_eq!(sanitize_file_name(&format!("{}.zip", "a".repeat(300))), format!("{}.zip", "a".repeat(196)));
        assert_eq!(disposition_file_name("attachment; filename=\"Q3; final.pdf\""), Some("Q3; final.pdf".to_string()));
        assert_eq!(sanitize_file_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(sanitize_file_name("a:b*c?.txt"), "a_b_c_.txt");
        assert_eq!(sanitize_file_name("  ..  "), "download");
        assert_eq!(sanitize_file_name(""), "download");
        assert!(sanitize_file_name(&"é".repeat(400)).len() <= 200);
    }

    #[test]
    fn falls_back_to_the_url() {
        let headers = HeaderMap::new();
        assert_eq!(file_name(&headers, "https://example.com/files/My%20File.iso?x=1"), "My File.iso");
        assert_eq!(file_name(&headers, "https://example.com/"), "download");
    }

    #[tokio::test]
    async fn common_failures_are_said_plainly() {
        let client = reqwest::Client::new();
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let refused = client.get(format!("http://{closed}/a.zip")).send().await.unwrap_err();
        assert_eq!(describe(&refused), "it refused the connection");
        let unknown = client.get("http://no-such-host.invalid/a.zip").send().await.unwrap_err();
        assert_eq!(describe(&unknown), "there is no such address, or no internet connection");
    }
}
