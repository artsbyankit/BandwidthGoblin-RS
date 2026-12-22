//! Reads a link to a post on a social site and finds the files in it: its video, or every
//! picture of a post with several.
//!
//! Each site is asked the way its own public pages are, with no sign-in and no other program:
//! - Facebook: the reel or video page carries the addresses of the video.
//! - Pinterest: its public widget service describes a pin (pictures, video, pages of an idea pin).
//! - Instagram: the post's public embed page carries its pictures and video.
//! - TikTok: the video page carries a block of data with the video's address.
//!
//! The methods are the publicly known ones that yt-dlp (<https://github.com/yt-dlp/yt-dlp>,
//! Unlicense) and cobalt (<https://github.com/imputnet/cobalt>) use; the code here is this
//! app's own. Sites change these pages without notice, so each reader fails with a plain
//! message rather than saving the wrong thing. Private posts and ones that need a sign-in
//! can't be read.

use crate::net::Patiently;
use serde_json::Value;
use std::time::Duration;

const BROWSER: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const PATIENCE: Duration = Duration::from_secs(25);
/// The most of a page that is read: these pages run to a few megabytes.
const PAGE_LIMIT: usize = 24 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Site {
    Facebook,
    Pinterest,
    Instagram,
    TikTok,
    Reddit,
    X,
}

impl Site {
    pub fn name(self) -> &'static str {
        match self {
            Site::Facebook => "Facebook",
            Site::Pinterest => "Pinterest",
            Site::Instagram => "Instagram",
            Site::TikTok => "TikTok",
            Site::Reddit => "Reddit",
            Site::X => "X",
        }
    }
}

/// One file of a post.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Media {
    pub url: String,
    /// What to call it, without an extension.
    pub name: String,
    /// The extension to use when the server doesn't say.
    pub ext: &'static str,
}

fn host_of(url: &str) -> Option<(url::Url, String)> {
    let parsed = url::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let host = ["www.", "m.", "mobile.", "web.", "mbasic.", "in.", "vm.", "vt."].iter().find_map(|p| host.strip_prefix(p)).unwrap_or(&host).to_string();
    Some((parsed, host))
}

/// The site a link belongs to, if it is a post this app can read.
pub fn site(url: &str) -> Option<Site> {
    let (parsed, host) = host_of(url)?;
    let path = parsed.path();
    match host.as_str() {
        "facebook.com" if ["/reel/", "/watch", "/share/", "/videos/", "/video.php"].iter().any(|p| path.contains(p)) => Some(Site::Facebook),
        "fb.watch" => Some(Site::Facebook),
        "pin.it" => Some(Site::Pinterest),
        h if (h == "pinterest.com" || h.starts_with("pinterest.") || h.ends_with(".pinterest.com")) && path.contains("/pin/") => Some(Site::Pinterest),
        "instagram.com" if ["/p/", "/reel/", "/reels/", "/tv/"].iter().any(|p| path.contains(p)) => Some(Site::Instagram),
        "tiktok.com" => Some(Site::TikTok),
        "x.com" | "twitter.com" if path.contains("/status/") => Some(Site::X),
        "reddit.com" | "old.reddit.com" | "new.reddit.com" if ["/comments/", "/s/", "/gallery/"].iter().any(|p| path.contains(p)) => Some(Site::Reddit),
        _ => None,
    }
}

async fn page(client: &reqwest::Client, url: &str) -> Result<(String, String), String> {
    Ok(fetch(client, url, false).await?.expect("only none when just web pages are wanted"))
}

/// A page's text and where it landed. With `only_pages`, `None` when the link turns out to be
/// a file and not a web page (nothing of it is read).
async fn fetch(client: &reqwest::Client, url: &str, only_pages: bool) -> Result<Option<(String, String)>, String> {
    let response = client
        .get(url)
        .timeout(PATIENCE)
        .header(reqwest::header::USER_AGENT, BROWSER)
        .header(reqwest::header::ACCEPT, "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .header(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
        .header("Sec-Fetch-Mode", "navigate")
        .header("Sec-Fetch-Dest", "document")
        .header("Sec-Fetch-Site", "none")
        .patiently()
        .await
        .map_err(|e| format!("The site couldn't be reached: {}", crate::probe::describe(&e)))?;
    if crate::net::busy(response.status()) {
        return Err(crate::net::busy_message("The site"));
    }
    if !response.status().is_success() {
        return Err(format!("The site turned the request down ({})", response.status().as_u16()));
    }
    let kind = response.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    if only_pages && !kind.contains("html") {
        return Ok(None);
    }
    let landed = response.url().to_string();
    let mut response = response;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| format!("The site's page couldn't be read: {}", crate::probe::describe(&e)))? {
        body.extend_from_slice(&chunk);
        if body.len() > PAGE_LIMIT {
            break;
        }
    }
    Ok(Some((String::from_utf8_lossy(&body).into_owned(), landed)))
}

/// The video on a page from any site, when the page names it the way pages do for link
/// previews and players: `None` when the link is a file and not a page, an empty list when it
/// is a page with no video named. One plain file where there is one, else a playlist of pieces
/// (`ext` is then "m3u8"); DASH isn't read.
pub async fn any_page(client: &reqwest::Client, url: &str) -> Result<Option<Vec<Media>>, String> {
    let Some((html, landed)) = fetch(client, url, true).await? else { return Ok(None) };
    Ok(Some(page_files(&html, &landed)))
}

/// The value of `name="value"` inside one HTML tag.
fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find(name) {
        let start = from + at;
        from = start + name.len();
        // A whole attribute name, not the tail of another (`src` in `data-src`).
        if start > 0 && !lower.as_bytes()[start - 1].is_ascii_whitespace() {
            continue;
        }
        let rest = tag[from..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else { continue };
        let rest = rest.trim_start();
        let value = match rest.chars().next()? {
            q @ ('"' | '\'') => rest[1..].split(q).next()?,
            _ => rest.split(|c: char| c.is_ascii_whitespace() || c == '>').next()?,
        };
        return Some(value.replace("&amp;", "&").replace("&quot;", "\"").replace("&#39;", "'").replace("&#x27;", "'").trim().to_string());
    }
    None
}

/// Every `<name ...>` tag in a page.
fn tags<'a>(html: &'a str, name: &str) -> Vec<&'a str> {
    let lower = html.to_ascii_lowercase();
    let open = format!("<{name}");
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = lower[from..].find(&open) {
        let start = from + at;
        let end = lower[start..].find('>').map_or(html.len(), |e| start + e);
        from = end;
        if lower.as_bytes().get(start + open.len()).is_some_and(|b| b.is_ascii_whitespace()) && html.is_char_boundary(start) && html.is_char_boundary(end) {
            found.push(&html[start..end]);
        }
    }
    found
}

pub fn page_files(html: &str, landed: &str) -> Vec<Media> {
    let base = url::Url::parse(landed).ok();
    let metas = tags(html, "meta");
    let meta = |keys: &[&str]| -> Vec<String> {
        metas.iter().filter(|tag| ["property", "name", "itemprop"].iter().any(|a| attr(tag, a).is_some_and(|k| keys.contains(&k.to_ascii_lowercase().as_str())))).filter_map(|tag| attr(tag, "content")).collect()
    };
    // In the order pages can be trusted: what they tell link previews, then what their own
    // player is given, then what they tell search engines.
    let mut links = meta(&["og:video:secure_url", "og:video:url", "og:video", "twitter:player:stream", "contenturl"]);
    for tag in tags(html, "video").into_iter().chain(tags(html, "source")) {
        links.extend(attr(tag, "src"));
    }
    let mut rest = html;
    // A page names a few at most; one made of nothing else must not keep the app busy.
    for _ in 0..100 {
        let Some(at) = rest.find("\"contentUrl\"") else { break };
        rest = &rest[at..];
        links.extend(json_string(&first_bytes(rest, 4000).replacen("\"contentUrl\": \"", "\"contentUrl\":\"", 1), "contentUrl"));
        rest = &rest[12..];
    }
    let title = meta(&["og:title", "twitter:title"]).into_iter().next().or_else(|| {
        let lower = html.to_ascii_lowercase();
        let start = lower.find("<title")?;
        let start = start + lower[start..].find('>')? + 1;
        html.get(start..start + lower[start..].find("</title")?).map(|t| t.replace("&amp;", "&").replace("&quot;", "\"").replace("&#39;", "'"))
    });
    let host = base.as_ref().and_then(|u| u.host_str()).unwrap_or("video").trim_start_matches("www.").to_string();
    let name: String = title.map(|t| t.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|t| !t.is_empty()).unwrap_or(host).chars().take(120).collect();
    // A player's own settings sit in the page's scripts: only the playlist is looked for there,
    // and it only counts when nothing above is a plain file.
    links.extend(playlist_links(html));
    let mut files: Vec<Media> = Vec::new();
    for link in links {
        let Some(full) = base.as_ref().and_then(|b| b.join(&link).ok()).or_else(|| url::Url::parse(&link).ok()) else { continue };
        let path = full.path().to_ascii_lowercase();
        let ext = [("mp4", "mp4"), ("m4v", "mp4"), ("webm", "webm"), ("mov", "mov"), ("m3u8", "m3u8")].iter().find(|(e, _)| path.ends_with(&format!(".{e}"))).map(|(_, e)| *e);
        // A player page or a cut-up stream is not a file to save.
        let Some(ext) = ext else { continue };
        if matches!(full.scheme(), "http" | "https") && (ext != "m3u8" || files.is_empty()) {
            files.push(Media { url: full.to_string(), name: name.clone(), ext });
            // A playlist only holds the place until a plain file turns up.
            if ext != "m3u8" {
                break;
            }
        }
    }
    if files.iter().any(|f| f.ext != "m3u8") {
        files.retain(|f| f.ext != "m3u8");
    }
    // One video per page: the first named is the page's own; later ones are usually the
    // same in other sizes or other videos it suggests.
    files.truncate(1);
    files
}

/// Addresses of playlists (.m3u8) written out in full anywhere in a page.
fn playlist_links(html: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = html[from..].find(".m3u8").map(|a| from + a).filter(|_| found.len() < 100) {
        let stops = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`' | '(' | ')');
        // Not looked for further back than an address is long.
        let floor = (at.saturating_sub(2000)..=at).find(|i| html.is_char_boundary(*i)).unwrap_or(at);
        let start = html[floor..at].char_indices().rev().find(|(_, c)| stops(*c)).map_or(floor, |(i, c)| floor + i + c.len_utf8());
        let end = html[at..].find(stops).map_or(html.len(), |e| at + e);
        from = end.max(at + 5);
        let link = html[start..end].replace("\\/", "/").replace("\\u0026", "&").replace("&amp;", "&").replace("&quot;", "").trim_end_matches(['\\', ',', ';']).to_string();
        if link.starts_with("https://") || link.starts_with("http://") {
            found.push(link);
        }
    }
    found
}

/// The start of `text`, `most` bytes at most, never cut inside a letter.
fn first_bytes(text: &str, most: usize) -> &str {
    let mut end = text.len().min(most);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The text of the JSON string that follows `"key":` in `text`, unescaped.
fn json_string(text: &str, key: &str) -> Option<String> {
    let marker = format!("\"{key}\":\"");
    let start = text.find(&marker)? + marker.len();
    let mut end = start;
    let bytes = text.as_bytes();
    while end < bytes.len() && bytes[end] != b'"' {
        end += if bytes[end] == b'\\' { 2 } else { 1 };
    }
    serde_json::from_str::<String>(&format!("\"{}\"", text.get(start..end)?)).ok().filter(|s| !s.is_empty())
}

/// The digits after `marker` in a path.
fn digits_after(path: &str, marker: &str) -> Option<String> {
    let rest = &path[path.find(marker)? + marker.len()..];
    let id: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    (!id.is_empty()).then_some(id)
}

/// Whether the start of the video at `url` names a picture format only newer players open
/// (VP9 or AV1) and not H.264. QuickTime refuses those.
async fn needs_a_newer_player(client: &reqwest::Client, url: &str) -> bool {
    let Ok(mut response) = client.get(url).timeout(PATIENCE).header(reqwest::header::USER_AGENT, BROWSER).header(reqwest::header::RANGE, "bytes=0-131071").send().await else {
        return false;
    };
    let mut head = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        head.extend_from_slice(&chunk);
        if head.len() >= 131_072 {
            break;
        }
    }
    let has = |tag: &[u8]| head.windows(4).any(|w| w == tag);
    (has(b"vp09") || has(b"av01")) && !has(b"avc1")
}

async fn facebook(client: &reqwest::Client, url: &str, compatible: bool) -> Result<Vec<Media>, String> {
    let (html, landed) = page(client, url).await?;
    let mut hd = json_string(&html, "browser_native_hd_url");
    let sd = json_string(&html, "browser_native_sd_url");
    // Facebook's sharper copy is often VP9; when files must open everywhere, the H.264 copy is taken.
    if let (true, Some(sharp), Some(_)) = (compatible, &hd, &sd) {
        if needs_a_newer_player(client, sharp).await {
            hd = None;
        }
    }
    let video = hd
        .or(sd)
        .or_else(|| json_string(&html, "playable_url_quality_hd"))
        .or_else(|| json_string(&html, "playable_url"))
        .ok_or("Facebook didn't show this video without a sign-in (private, removed, or not a video)")?;
    let path = url::Url::parse(&landed).map(|u| u.path().to_string()).unwrap_or_default();
    let id = ["/reel/", "/videos/", "/watch/"].iter().find_map(|m| digits_after(&path, m)).or_else(|| json_string(&html, "video_id")).unwrap_or_default();
    Ok(vec![Media { url: video, name: format!("Facebook video {id}").trim().to_string(), ext: "mp4" }])
}

async fn pinterest(client: &reqwest::Client, url: &str) -> Result<Vec<Media>, String> {
    // A short link (pin.it) leads to the pin's page; the page's address has the number.
    let mut address = url.to_string();
    if !address.contains("/pin/") {
        address = page(client, url).await?.1;
    }
    let path = url::Url::parse(&address).map(|u| u.path().to_string()).unwrap_or_default();
    let id = digits_after(&path, "/pin/").ok_or("That isn't a link to one pin")?;
    let response = client
        .get(format!("https://widgets.pinterest.com/v3/pidgets/pins/info/?pin_ids={id}"))
        .timeout(PATIENCE)
        .header(reqwest::header::USER_AGENT, BROWSER)
        .patiently()
        .await
        .map_err(|e| format!("Pinterest couldn't be reached: {}", crate::probe::describe(&e)))?;
    if crate::net::busy(response.status()) {
        return Err(crate::net::busy_message("Pinterest"));
    }
    let answer: Value = response.json().await.map_err(|_| "Pinterest's answer couldn't be read".to_string())?;
    let pin = answer["data"].get(0).filter(|p| p.is_object() && p["error"].is_null()).ok_or("Pinterest didn't show this pin (private or removed)")?;
    let mut files = pinterest_files(pin, &id)?;
    // The answer names small copies; the picture as it was uploaded is asked for by name.
    for file in &mut files {
        if let Some((url, ext)) = pinterest_original(client, &file.url).await {
            file.url = url;
            file.ext = ext;
        }
    }
    Ok(files)
}

/// The full-size copy of a Pinterest picture, if there is one. It lies under "originals" with
/// the same name, but its kind (JPEG, PNG, GIF…) may differ from the small copy's, so each is tried.
async fn pinterest_original(client: &reqwest::Client, small: &str) -> Option<(String, &'static str)> {
    let (_, key) = small.strip_prefix("https://i.pinimg.com/")?.split_once('/')?;
    let (stem, kind) = key.rsplit_once('.')?;
    const KINDS: [&str; 5] = ["jpg", "png", "gif", "webp", "jpeg"];
    let own = KINDS.into_iter().find(|k| *k == kind)?;
    for ext in std::iter::once(own).chain(KINDS.into_iter().filter(|k| *k != own)) {
        let url = format!("https://i.pinimg.com/originals/{stem}.{ext}");
        let asked = client.get(&url).timeout(Duration::from_secs(8)).header(reqwest::header::USER_AGENT, BROWSER).header(reqwest::header::RANGE, "bytes=0-0").send().await;
        if asked.is_ok_and(|r| r.status().is_success()) {
            return Some((url, ext));
        }
    }
    None
}

/// The best video address in a Pinterest "video_list": a plain MP4, the largest there is.
fn pinterest_video(list: &Value) -> Option<String> {
    list.as_object()?
        .values()
        .filter_map(|v| Some((v["url"].as_str().filter(|u| u.contains(".mp4"))?, v["width"].as_u64().unwrap_or(0))))
        .max_by_key(|(_, width)| *width)
        .map(|(url, _)| url.to_string())
}

/// The largest picture address in a Pinterest "images" object. Sizes are keyed "564x",
/// "736x", "orig"…; the original is asked for first.
fn pinterest_image(images: &Value) -> Option<String> {
    let images = images.as_object()?;
    let rank = |key: &str| if key.starts_with("orig") { u64::MAX } else { key.trim_end_matches('x').parse::<u64>().unwrap_or(0) };
    images.iter().filter_map(|(key, v)| Some((rank(key), v["url"].as_str()?))).max_by_key(|(rank, _)| *rank).map(|(_, url)| url.to_string())
}

pub fn pinterest_files(pin: &Value, id: &str) -> Result<Vec<Media>, String> {
    let mut files = Vec::new();
    let image_ext = |url: &str| if url.ends_with(".png") { "png" } else if url.ends_with(".gif") { "gif" } else if url.ends_with(".webp") { "webp" } else { "jpg" };
    // An idea pin: several pages, each a picture or a video. All of them are taken.
    if let Some(pages) = pin["story_pin_data"]["pages"].as_array() {
        for page in pages {
            for block in page["blocks"].as_array().into_iter().flatten() {
                if let Some(video) = pinterest_video(&block["video"]["video_list"]) {
                    files.push((video, "mp4"));
                } else if let Some(image) = pinterest_image(&block["image"]["images"]) {
                    let ext = image_ext(&image);
                    files.push((image, ext));
                }
            }
        }
    }
    if files.is_empty() {
        if let Some(video) = pinterest_video(&pin["videos"]["video_list"]) {
            files.push((video, "mp4"));
        } else if let Some(image) = pinterest_image(&pin["images"]) {
            let ext = image_ext(&image);
            files.push((image, ext));
        }
    }
    if files.is_empty() {
        return Err("Pinterest showed no picture or video for this pin".to_string());
    }
    let many = files.len() > 1;
    Ok(files
        .into_iter()
        .enumerate()
        .map(|(i, (url, ext))| Media { url, name: if many { format!("Pinterest pin {id} ({} of {})", i + 1, 0) } else { format!("Pinterest pin {id}") }, ext })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|mut m| {
            m.name = m.name.replace(" of 0)", ")");
            m
        })
        .collect())
}

async fn instagram(client: &reqwest::Client, url: &str) -> Result<Vec<Media>, String> {
    let path = url::Url::parse(url).map(|u| u.path().to_string()).unwrap_or_default();
    let code = ["/p/", "/reel/", "/reels/", "/tv/"]
        .iter()
        .find_map(|m| path.find(m).map(|at| path[at + m.len()..].split('/').next().unwrap_or("").to_string()))
        .filter(|c| !c.is_empty())
        .ok_or("That isn't a link to one Instagram post")?;
    // The post's own page lists what is in it; the embed page is the fallback (pictures only).
    if let Ok((html, _)) = page(client, &format!("https://www.instagram.com/p/{code}/")).await {
        let files = instagram_page_files(&html, &code);
        if !files.is_empty() {
            return Ok(files);
        }
    }
    let (html, _) = page(client, &format!("https://www.instagram.com/p/{code}/embed/captioned/")).await?;
    instagram_files(&html, &code)
}

/// Reads the post's page: each thing in the post has its pictures ("image_versions2") and,
/// if it is a video, its "video_versions" after them. The first of each list is the largest.
pub fn instagram_page_files(html: &str, code: &str) -> Vec<Media> {
    let mut files: Vec<(String, &'static str)> = Vec::new();
    let marker = "\"image_versions2\":";
    let mut rest = html;
    while let Some(at) = rest.find(marker) {
        let node = &rest[at + marker.len()..];
        let end = node.find(marker).unwrap_or(node.len());
        let part = &node[..end];
        let video = part.find("\"video_versions\":[").and_then(|v| json_string(&part[v..], "url"));
        match video {
            Some(video) => files.push((video, "mp4")),
            None => {
                if let Some(image) = json_string(part, "url") {
                    files.push((image, "jpg"));
                }
            }
        }
        rest = &node[end..];
    }
    // A post with several repeats its first picture as the cover.
    let mut seen = std::collections::HashSet::new();
    files.retain(|(url, _)| seen.insert(url.split('?').next().unwrap_or(url).to_string()));
    let many = files.len() > 1;
    files.into_iter().enumerate().map(|(i, (url, ext))| Media { url, name: if many { format!("Instagram {code} ({})", i + 1) } else { format!("Instagram {code}") }, ext }).collect()
}

/// Reads the embed page: its data sits in the page as JSON inside a JSON string.
pub fn instagram_files(html: &str, code: &str) -> Result<Vec<Media>, String> {
    let mut files: Vec<(String, &'static str)> = Vec::new();
    // The data block, once unescaped, holds "video_url" and "display_url" for every slide.
    let inner = json_string(html, "contextJSON").unwrap_or_default();
    for text in [inner.as_str(), html] {
        if !files.is_empty() {
            break;
        }
        // Each slide of a post with several comes as its own node; a single post has one.
        let mut rest = text;
        while let Some(at) = rest.find("\"display_url\":\"") {
            let node = &rest[at..];
            let next = node[15..].find("\"display_url\":\"").map_or(node.len(), |n| n + 15);
            let node_text = &node[..next];
            match json_string(node_text, "video_url") {
                Some(video) => files.push((video, "mp4")),
                None => {
                    if let Some(image) = json_string(node_text, "display_url") {
                        files.push((image, "jpg"));
                    }
                }
            }
            rest = &node[next..];
        }
    }
    // A post with several repeats its first picture as the cover.
    let mut seen = std::collections::HashSet::new();
    files.retain(|(url, _)| seen.insert(url.split('?').next().unwrap_or(url).to_string()));
    // The embed page shows only the cover of a video: that is not the post, so it isn't saved.
    if files.iter().all(|(_, ext)| *ext == "jpg") && (inner.contains("\"is_video\":true") || html.contains("\"is_video\":true")) {
        return Err("Instagram didn't show this video without a sign-in (try again in a few minutes)".to_string());
    }
    if files.is_empty() {
        // The plain embed of a single picture has no data block, only the picture itself.
        if let Some(at) = html.find("class=\"EmbeddedMediaImage\"") {
            let tag = first_bytes(&html[at..], 4000);
            if let Some(src) = tag.find("src=\"").map(|s| &tag[s + 5..]).and_then(|s| s.split('"').next()) {
                files.push((src.replace("&amp;", "&"), "jpg"));
            }
        }
    }
    if files.is_empty() {
        return Err("Instagram didn't show this post without a sign-in. Open it in your browser and use the BandwidthGoblin extension there".to_string());
    }
    let many = files.len() > 1;
    Ok(files
        .into_iter()
        .enumerate()
        .map(|(i, (url, ext))| Media { url, name: if many { format!("Instagram {code} ({})", i + 1) } else { format!("Instagram {code}") }, ext })
        .collect())
}

async fn tiktok(client: &reqwest::Client, url: &str) -> Result<Vec<Media>, String> {
    // Short links lead to the video's page; the page's address has the number.
    let mut address = url.to_string();
    if !address.contains("/video/") && !address.contains("/photo/") {
        address = page(client, url).await?.1;
    }
    let path = url::Url::parse(&address).map(|u| u.path().to_string()).unwrap_or_default();
    let id = digits_after(&path, "/video/").or_else(|| digits_after(&path, "/photo/")).ok_or("That isn't a link to one TikTok video")?;
    let (html, _) = page(client, &format!("https://www.tiktok.com/@i/video/{id}")).await?;
    tiktok_files(&html, &id)
}

pub fn tiktok_files(html: &str, id: &str) -> Result<Vec<Media>, String> {
    let marker = "id=\"__UNIVERSAL_DATA_FOR_REHYDRATION__\"";
    let data = html
        .find(marker)
        .and_then(|at| html[at..].find('>').map(|gt| &html[at + gt + 1..]))
        .and_then(|rest| rest.find("</script>").map(|end| &rest[..end]))
        .and_then(|json| serde_json::from_str::<Value>(json).ok())
        .ok_or("TikTok's page couldn't be read (it may be blocked on this network)")?;
    let item = &data["__DEFAULT_SCOPE__"]["webapp.video-detail"]["itemInfo"]["itemStruct"];
    // A photo post: every picture of it.
    if let Some(images) = item["imagePost"]["images"].as_array() {
        let files: Vec<Media> = images
            .iter()
            .filter_map(|image| image["imageURL"]["urlList"].get(0)?.as_str())
            .enumerate()
            .map(|(i, url)| Media { url: url.to_string(), name: format!("TikTok {id} ({})", i + 1), ext: "jpg" })
            .collect();
        if !files.is_empty() {
            return Ok(files);
        }
    }
    let video = item["video"]["playAddr"].as_str().filter(|u| !u.is_empty()).or_else(|| item["video"]["downloadAddr"].as_str().filter(|u| !u.is_empty()));
    let video = video.ok_or("TikTok didn't show this video (private, removed, or blocked on this network)")?;
    Ok(vec![Media { url: video.to_string(), name: format!("TikTok {id}"), ext: "mp4" }])
}

/// The key X's own web page uses for visitors who aren't signed in. Public, the same for everyone.
const X_KEY: &str = "AAAAAAAAAAAAAAAAAAAAANRILgAAAAAAnNwIzUejRCOuH5E6I8xnZz4puTs%3D1Zv7ttfk8LF81IUq16cHjhLTvJu4FA33AGWWjCpTnA";
/// What X's post service insists on being told (which parts of a post to include).
const X_FEATURES: &str = r#"{"creator_subscriptions_tweet_preview_api_enabled":true,"tweetypie_unmention_optimization_enabled":true,"responsive_web_edit_tweet_api_enabled":true,"graphql_is_translatable_rweb_tweet_is_translatable_enabled":true,"view_counts_everywhere_api_enabled":true,"longform_notetweets_consumption_enabled":true,"responsive_web_twitter_article_tweet_consumption_enabled":false,"tweet_awards_web_tipping_enabled":false,"freedom_of_speech_not_reach_fetch_enabled":true,"standardized_nudges_misinfo":true,"tweet_with_visibility_results_prefer_gql_limited_actions_policy_enabled":true,"longform_notetweets_rich_text_read_enabled":true,"longform_notetweets_inline_media_enabled":true,"responsive_web_graphql_exclude_directive_enabled":true,"verified_phone_label_enabled":false,"responsive_web_media_download_video_enabled":false,"responsive_web_graphql_skip_user_profile_image_extensions_enabled":false,"responsive_web_graphql_timeline_navigation_enabled":true,"responsive_web_enhance_cards_enabled":false}"#;

async fn x(client: &reqwest::Client, url: &str) -> Result<Vec<Media>, String> {
    let path = url::Url::parse(url).map(|u| u.path().to_string()).unwrap_or_default();
    let id = digits_after(&path, "/status/").ok_or("That isn't a link to one post")?;
    let unreachable = |e: reqwest::Error| match e.status() {
        Some(status) if crate::net::busy(status) => crate::net::busy_message("X"),
        _ => format!("X couldn't be reached: {}", crate::probe::describe(&e)),
    };
    // A visitor's pass first, as X's own page gets one, then the post is asked for with it.
    let pass: Value = client
        .post("https://api.x.com/1.1/guest/activate.json")
        .timeout(PATIENCE)
        .header(reqwest::header::USER_AGENT, BROWSER)
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {X_KEY}"))
        .header(reqwest::header::CONTENT_LENGTH, "0")
        .patiently()
        .await
        .and_then(|r| if crate::net::busy(r.status()) { r.error_for_status() } else { Ok(r) })
        .map_err(unreachable)?
        .json()
        .await
        .map_err(|_| "X didn't let this app in as a visitor (try again in a few minutes)".to_string())?;
    let pass = pass["guest_token"].as_str().ok_or("X didn't let this app in as a visitor (try again in a few minutes)")?;
    let wanted = format!(r#"{{"tweetId":"{id}","withCommunity":false,"includePromotedContent":false,"withVoice":false}}"#);
    let answer: Value = client
        .get("https://api.x.com/graphql/2ICDjqPd81tulZcYrtpTuQ/TweetResultByRestId")
        .query(&[("variables", wanted.as_str()), ("features", X_FEATURES)])
        .timeout(PATIENCE)
        .header(reqwest::header::USER_AGENT, BROWSER)
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {X_KEY}"))
        .header("x-guest-token", pass)
        .patiently()
        .await
        .and_then(|r| if crate::net::busy(r.status()) { r.error_for_status() } else { Ok(r) })
        .map_err(unreachable)?
        .json()
        .await
        .map_err(|_| "X's answer couldn't be read".to_string())?;
    x_files(&answer, &id)
}

/// Reads X's answer about one post: each video as its sharpest MP4, each photo at full size.
pub fn x_files(answer: &Value, id: &str) -> Result<Vec<Media>, String> {
    let result = &answer["data"]["tweetResult"]["result"];
    let post = if result["tweet"].is_object() { &result["tweet"] } else { result };
    if !post["legacy"].is_object() {
        return Err("X only shows this post when signed in. Open it in your browser and use the BandwidthGoblin extension there".to_string());
    }
    let empty = Vec::new();
    let mut files: Vec<(String, &'static str)> = Vec::new();
    for media in post["legacy"]["extended_entities"]["media"].as_array().unwrap_or(&empty) {
        let video = media["video_info"]["variants"]
            .as_array()
            .and_then(|all| all.iter().filter(|v| v["content_type"].as_str() == Some("video/mp4")).max_by_key(|v| v["bitrate"].as_u64().unwrap_or(0)))
            .and_then(|v| v["url"].as_str());
        if let Some(video) = video {
            files.push((video.to_string(), "mp4"));
        } else if let Some(photo) = media["media_url_https"].as_str() {
            let ext = if photo.ends_with(".png") { "png" } else { "jpg" };
            files.push((format!("{photo}?name=orig"), ext));
        }
    }
    if files.is_empty() {
        return Err("This post has no video or picture in it".to_string());
    }
    let many = files.len() > 1;
    Ok(files.into_iter().enumerate().map(|(i, (url, ext))| Media { url, name: if many { format!("X post {id} ({})", i + 1) } else { format!("X post {id}") }, ext }).collect())
}

async fn reddit(client: &reqwest::Client, url: &str) -> Result<Vec<Media>, String> {
    // A share link (/s/...) leads to the post; the post's embed page is open to everyone.
    let mut address = url.split(['?', '#']).next().unwrap_or(url).to_string();
    if address.contains("/s/") && !address.contains("/comments/") {
        address = page(client, url).await?.1;
    }
    let path = url::Url::parse(&address).map(|u| u.path().to_string()).unwrap_or_default();
    // The embed page is found by community and post together; a short link (/gallery/id,
    // /comments/id) leaves the community out, and Reddit doesn't tell visitors which it is.
    if path.starts_with("/gallery/") || path.starts_with("/comments/") {
        return Err("This short Reddit link doesn't say which community the post is in: open the post and copy its full link (reddit.com/r/…/comments/…)".to_string());
    }
    if !path.contains("/comments/") {
        return Err("That Reddit link doesn't lead to a post".to_string());
    }
    // Reddit now and then refuses a first visit and accepts the next.
    let embed = format!("https://embed.reddit.com{path}?embed=true");
    let mut answer = page(client, &embed).await;
    for _ in 0..2 {
        if answer.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
        answer = page(client, &embed).await;
    }
    let (html, _) = answer?;
    let id = path.split("/comments/").nth(1).and_then(|r| r.split('/').next()).unwrap_or_default().to_string();
    let files = reddit_files(&html, &id);
    if files.is_empty() {
        return Err("Reddit didn't show a video or picture in this post (text, a link elsewhere, or removed)".to_string());
    }
    Ok(files)
}

/// Reads a Reddit embed page: a video's ready-made MP4s (the last is the sharpest), else its pictures.
pub fn reddit_files(html: &str, id: &str) -> Vec<Media> {
    let marker = "packaged-media-json=\"";
    if let Some(at) = html.find(marker) {
        let rest = &html[at + marker.len()..];
        let raw = rest[..rest.find('"').unwrap_or(rest.len())].replace("&quot;", "\"").replace("&amp;", "&");
        if let Ok(data) = serde_json::from_str::<serde_json::Value>(&raw) {
            let best = data["playbackMp4s"]["permutations"].as_array().and_then(|all| all.iter().max_by_key(|p| p["source"]["dimensions"]["height"].as_u64().unwrap_or(0)).and_then(|p| p["source"]["url"].as_str().map(str::to_string)));
            if let Some(url) = best {
                return vec![Media { url, name: format!("Reddit {id}"), ext: "mp4" }];
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut pictures = Vec::new();
    let mut rest = html;
    // Galleries show only smaller copies, "preview.redd.it/some-title-v0-<name>.jpg?width=…":
    // the picture as it was uploaded is "i.redd.it/<name>.jpg".
    while let Some(at) = ["https://i.redd.it/", "https://preview.redd.it/"].iter().filter_map(|h| rest.find(h)).min() {
        let tail = &rest[at..];
        let end = tail.find(|c: char| !(c.is_ascii_alphanumeric() || "/:._-".contains(c))).unwrap_or(tail.len());
        let name = tail[..end].rsplit('/').next().unwrap_or_default();
        let name = if tail.starts_with("https://preview.") { name.rsplit('-').next().unwrap_or(name) } else { name };
        let link = &format!("https://i.redd.it/{name}");
        if let Some(ext) = ["jpg", "jpeg", "png", "gif", "webp"].into_iter().find(|e| link.ends_with(&format!(".{e}"))) {
            if seen.insert(link.to_string()) {
                pictures.push((link.to_string(), ext));
            }
        }
        rest = &tail[end.max(1)..];
    }
    let many = pictures.len() > 1;
    pictures.into_iter().enumerate().map(|(i, (url, ext))| Media { url, name: if many { format!("Reddit {id} ({})", i + 1) } else { format!("Reddit {id}") }, ext }).collect()
}

/// Finds the files of the post at `url`, asking through `client` (so through that network).
///
/// `compatible` asks for files every player opens (H.264), even when a sharper copy exists.
pub async fn resolve(client: &reqwest::Client, url: &str, compatible: bool) -> Result<Vec<Media>, String> {
    let site = site(url).ok_or("This kind of link isn't supported yet")?;
    // How far apart requests to each site are kept. None of these sites publishes a limit for
    // visitors who aren't signed in, except Reddit (about ten requests a minute); the rest are
    // set well under what was seen to work in testing.
    let (name, gap) = match site {
        Site::Reddit => ("reddit", 6),
        Site::Instagram => ("instagram", 4),
        Site::X => ("x", 3),
        Site::Facebook => ("facebook", 3),
        Site::TikTok => ("tiktok", 3),
        Site::Pinterest => ("pinterest", 2),
    };
    crate::net::pace(name, Duration::from_secs(gap)).await;
    match site {
        Site::Reddit => reddit(client, url).await,
        Site::X => x(client, url).await,
        Site::Facebook => facebook(client, url, compatible).await,
        Site::Pinterest => pinterest(client, url).await,
        Site::Instagram => instagram(client, url).await,
        Site::TikTok => tiktok(client, url).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pages_cut_inside_a_letter_are_read() {
        // The stretch looked at ends inside the "é", one byte in.
        let head = r#""contentUrl":"https://v.example/a.mp4","x":""#;
        let html = format!("{head}{}é tail", "a".repeat(4000 - head.len() - 1));
        assert_eq!(page_files(&html, "https://example.com/")[0].url, "https://v.example/a.mp4");
        let head = r#"class="EmbeddedMediaImage" src="https://i.example/a.jpg" "#;
        let html = format!("{head}{}é tail", "a".repeat(4000 - head.len() - 1));
        assert_eq!(instagram_files(&html, "C").unwrap()[0].url, "https://i.example/a.jpg");
    }

    #[test]
    fn a_page_made_to_be_slow_is_not() {
        let began = std::time::Instant::now();
        // Many different videos, then the same search-engine word over and over.
        let html: String = (0..60_000).map(|i| format!("<video src=/{i}.mp4>")).collect();
        assert_eq!(page_files(&html, "https://example.com/").len(), 1);
        assert!(page_files(&"\"contentUrl\"".repeat(400_000), "https://example.com/").is_empty());
        assert!(began.elapsed() < Duration::from_secs(8), "took {:?}", began.elapsed());
    }

    #[test]
    fn knows_which_links_it_can_read() {
        assert_eq!(site("https://www.facebook.com/reel/1234567890123456"), Some(Site::Facebook));
        assert_eq!(site("https://fb.watch/abc/"), Some(Site::Facebook));
        assert_eq!(site("https://www.facebook.com/facebook"), None);
        assert_eq!(site("https://in.pinterest.com/pin/424605071146572575/"), Some(Site::Pinterest));
        assert_eq!(site("https://pin.it/4xYz"), Some(Site::Pinterest));
        assert_eq!(site("https://www.pinterest.com/pinterest/"), None);
        assert_eq!(site("https://www.instagram.com/reel/Cabc123/?igsh=x"), Some(Site::Instagram));
        assert_eq!(site("https://www.instagram.com/nasa/"), None);
        assert_eq!(site("https://vm.tiktok.com/ZMabc/"), Some(Site::TikTok));
        assert_eq!(site("https://example.com/reel/1"), None);
    }

    #[test]
    fn reads_escaped_json_strings() {
        let html = r#"x "browser_native_hd_url":"https:\/\/v.example\/a.mp4?x=1\u0026y=2" y"#;
        assert_eq!(json_string(html, "browser_native_hd_url").as_deref(), Some("https://v.example/a.mp4?x=1&y=2"));
        assert_eq!(json_string(html, "missing"), None);
    }

    #[test]
    fn pinterest_takes_the_video_or_every_page() {
        let video = json!({"images": {"564x": {"url": "https://i/564x/a.jpg"}}, "videos": {"video_list": {
            "V_HLSV4": {"url": "https://v/a.m3u8", "width": 1080}, "V_720P": {"url": "https://v/a_720w.mp4", "width": 720}}}});
        assert_eq!(pinterest_files(&video, "7").unwrap(), vec![Media { url: "https://v/a_720w.mp4".into(), name: "Pinterest pin 7".into(), ext: "mp4" }]);
        let image = json!({"images": {"236x": {"url": "https://i/236x/a.png"}, "564x": {"url": "https://i/564x/a.png"}}});
        assert_eq!(pinterest_files(&image, "7").unwrap()[0], Media { url: "https://i/564x/a.png".into(), name: "Pinterest pin 7".into(), ext: "png" });
        let idea = json!({"images": {"564x": {"url": "https://i/cover.jpg"}}, "story_pin_data": {"pages": [
            {"blocks": [{"image": {"images": {"736x": {"url": "https://i/1.jpg"}}}}]},
            {"blocks": [{"video": {"video_list": {"V_EXP7": {"url": "https://v/2.mp4", "width": 720}}}}]}]}});
        let files = pinterest_files(&idea, "7").unwrap();
        assert_eq!(files.iter().map(|f| (f.url.as_str(), f.name.as_str())).collect::<Vec<_>>(), [("https://i/1.jpg", "Pinterest pin 7 (1)"), ("https://v/2.mp4", "Pinterest pin 7 (2)")]);
    }

    #[test]
    fn instagram_takes_every_slide() {
        let inner = r#"{"shortcode_media":{"display_url":"https://i/cover.jpg?a=1","edge_sidecar_to_children":{"edges":[{"node":{"display_url":"https://i/cover.jpg?a=2","is_video":false}},{"node":{"display_url":"https://i/2.jpg","video_url":"https://v/2.mp4"}}]}}}"#;
        let html = format!("<script>x({{\"contextJSON\":{}}})</script>", serde_json::to_string(inner).unwrap());
        let files = instagram_files(&html, "Cabc").unwrap();
        assert_eq!(files.iter().map(|f| (f.url.as_str(), f.ext)).collect::<Vec<_>>(), [("https://i/cover.jpg?a=1", "jpg"), ("https://v/2.mp4", "mp4")]);
        assert!(instagram_files("<html>login</html>", "Cabc").is_err());
    }

    #[test]
    fn instagram_page_gives_the_video_and_every_slide() {
        let reel = r#"{"code":"C1","image_versions2":{"candidates":[{"url":"https:\/\/i\/cover.jpg"}]},"video_versions":[{"type":101,"url":"https:\/\/v\/reel.mp4?a=1\u0026b=2"}]}"#;
        assert_eq!(instagram_page_files(reel, "C1"), vec![Media { url: "https://v/reel.mp4?a=1&b=2".into(), name: "Instagram C1".into(), ext: "mp4" }]);
        let slides = r#"{"image_versions2":{"candidates":[{"url":"https:\/\/i\/1.jpg?x"}]},"carousel_media":[{"image_versions2":{"candidates":[{"url":"https:\/\/i\/1.jpg?y"}]}},{"image_versions2":{"candidates":[{"url":"https:\/\/i\/2.jpg"}]},"video_versions":[{"url":"https:\/\/v\/2.mp4"}]}]}"#;
        let files = instagram_page_files(slides, "C2");
        assert_eq!(files.iter().map(|f| (f.url.as_str(), f.name.as_str())).collect::<Vec<_>>(), [("https://i/1.jpg?x", "Instagram C2 (1)"), ("https://v/2.mp4", "Instagram C2 (2)")]);
        assert!(instagram_page_files("<html>login</html>", "C3").is_empty());
    }

    #[test]
    fn reddit_takes_the_sharpest_video_or_the_pictures() {
        let video = r#"<shreddit-player packaged-media-json="{&quot;playbackMp4s&quot;:{&quot;permutations&quot;:[{&quot;source&quot;:{&quot;url&quot;:&quot;https://p/a_220.mp4?m=1&amp;s=2&quot;,&quot;dimensions&quot;:{&quot;height&quot;:220}}},{&quot;source&quot;:{&quot;url&quot;:&quot;https://p/a_720.mp4?m=1&amp;s=3&quot;,&quot;dimensions&quot;:{&quot;height&quot;:720}}}]}}" x>"#;
        assert_eq!(reddit_files(video, "abc"), vec![Media { url: "https://p/a_720.mp4?m=1&s=3".into(), name: "Reddit abc".into(), ext: "mp4" }]);
        let pictures = r#"<img src="https://i.redd.it/one.jpg"> <img src="https://i.redd.it/one.jpg"> <a href="https://i.redd.it/two.png?x">"#;
        assert_eq!(reddit_files(pictures, "abc").iter().map(|f| (f.url.as_str(), f.name.as_str(), f.ext)).collect::<Vec<_>>(), [("https://i.redd.it/one.jpg", "Reddit abc (1)", "jpg"), ("https://i.redd.it/two.png", "Reddit abc (2)", "png")]);
        // A gallery: each picture in several sizes, in the post's order, taken as uploaded.
        let gallery = r#"<img src="https://preview.redd.it/a-title-v0-9cn7z0.jpg?width=640&amp;s=1" srcset="https://preview.redd.it/a-title-v0-9cn7z0.jpg?width=320&amp;s=2 320w"><img src="https://preview.redd.it/a-title-v0-8dcbz0.png?width=640&amp;s=3">"#;
        assert_eq!(reddit_files(gallery, "abc").iter().map(|f| f.url.as_str()).collect::<Vec<_>>(), ["https://i.redd.it/9cn7z0.jpg", "https://i.redd.it/8dcbz0.png"]);
        assert_eq!(site("https://www.reddit.com/r/x/s/RJJz4LCqAr"), Some(Site::Reddit));
        assert_eq!(site("https://www.reddit.com/gallery/lvzqh4"), Some(Site::Reddit));
    }

    #[test]
    fn any_page_gives_the_video_it_names() {
        let html = r#"<html><head><title>A &amp; B</title><meta property="og:video" content="https://cdn.example/v/clip.mp4?a=1&amp;b=2"><meta name="twitter:player" content="https://example.com/embed/1"></head><body><video data-src="x" src="/low.webm"></video></body></html>"#;
        let files = page_files(html, "https://example.com/watch/1");
        assert_eq!(files.len(), 1);
        assert_eq!((files[0].url.as_str(), files[0].name.as_str(), files[0].ext), ("https://cdn.example/v/clip.mp4?a=1&b=2", "A & B", "mp4"));
        // A relative player source, and search-engine data.
        let files = page_files(r#"<video controls><source type="video/mp4" src='media/a.mp4'></video>"#, "https://example.com/dir/page.html");
        assert_eq!(files[0].url, "https://example.com/dir/media/a.mp4");
        assert_eq!(files[0].name, "example.com");
        let files = page_files(r#"<script type="application/ld+json">{"@type":"VideoObject","contentUrl": "https:\/\/v.example\/a.mov"}</script>"#, "https://example.com/");
        assert_eq!((files[0].url.as_str(), files[0].ext), ("https://v.example/a.mov", "mov"));
        // A stream in pieces, from what the page says or out of its player's settings.
        let files = page_files(r#"<meta property="og:video" content="https://e.com/a.m3u8"><p>hi</p>"#, "https://e.com/");
        assert_eq!((files[0].url.as_str(), files[0].ext), ("https://e.com/a.m3u8", "m3u8"));
        let script = r#"<title>T</title><script>play({"file":"https:\/\/e.com\/v\/b.m3u8?a=1\u0026b=2","x":1})</script>"#;
        assert_eq!(page_files(script, "https://e.com/")[0].url, "https://e.com/v/b.m3u8?a=1&b=2");
        // A plain file wins; no video at all gives nothing.
        assert_eq!(page_files(&format!(r#"{script}<video src="/c.mp4"></video>"#), "https://e.com/")[0].url, "https://e.com/c.mp4");
        assert!(page_files("<p>hi .m3u8</p>", "https://e.com/").is_empty());
    }

    #[test]
    fn x_takes_the_sharpest_video_and_full_size_photos() {
        let answer = serde_json::json!({ "data": { "tweetResult": { "result": { "legacy": { "extended_entities": { "media": [
            { "type": "video", "media_url_https": "https://p/thumb.jpg", "video_info": { "variants": [
                { "content_type": "application/x-mpegURL", "url": "https://v/pl.m3u8" },
                { "bitrate": 832000, "content_type": "video/mp4", "url": "https://v/360.mp4" },
                { "bitrate": 2176000, "content_type": "video/mp4", "url": "https://v/720.mp4" } ] } },
            { "type": "photo", "media_url_https": "https://p/a.png" } ] } } } } } });
        let files = x_files(&answer, "7").unwrap();
        assert_eq!(files.iter().map(|f| (f.url.as_str(), f.name.as_str(), f.ext)).collect::<Vec<_>>(), [("https://v/720.mp4", "X post 7 (1)", "mp4"), ("https://p/a.png?name=orig", "X post 7 (2)", "png")]);
        assert!(x_files(&serde_json::json!({ "data": { "tweetResult": {} } }), "7").is_err());
        assert_eq!(site("https://x.com/someone/status/1585341984679469056?s=20"), Some(Site::X));
        assert_eq!(site("https://mobile.twitter.com/someone/status/20"), Some(Site::X));
    }

    #[test]
    fn tiktok_reads_the_page_data() {
        let data = json!({"__DEFAULT_SCOPE__": {"webapp.video-detail": {"itemInfo": {"itemStruct": {"video": {"playAddr": "https://v/t.mp4"}}}}}});
        let html = format!("<script id=\"__UNIVERSAL_DATA_FOR_REHYDRATION__\" type=\"application/json\">{data}</script>");
        assert_eq!(tiktok_files(&html, "9").unwrap(), vec![Media { url: "https://v/t.mp4".into(), name: "TikTok 9".into(), ext: "mp4" }]);
        assert!(tiktok_files("<html></html>", "9").is_err());
    }

    #[test]
    fn a_plain_file_goes_before_a_playlist() {
        let page = r#"<video src="/live/a.m3u8"></video><video src="/film.mp4"></video><script>x("https://a.example/b.m3u8")</script>"#;
        let files = page_files(page, "https://a.example/watch");
        assert_eq!(files.iter().map(|f| f.url.as_str()).collect::<Vec<_>>(), ["https://a.example/film.mp4"]);
        let page = r#"<script>x("https:\/\/a.example\/b.m3u8?k=1")</script>"#;
        assert_eq!(page_files(page, "https://a.example/watch")[0].url, "https://a.example/b.m3u8?k=1");
    }
}
