//! Videos that sites serve in pieces (HLS, `.m3u8`): finding the pieces, and making one MP4 of them.
//!
//! A link leads to a playlist, usually by way of a list of the same video in several sizes. The
//! playlist names the pieces, a few seconds each. The engine lays them one after another in the
//! part file, fetched like the blocks of any download, and `join` here turns that into a video
//! that plays: pieces in MP4 form are read by `mux`, pieces in MPEG-TS form (and bare AAC sound)
//! are unpacked first. Nothing is re-encoded.
//!
//! Vimeo and Dailymotion are asked through the public address their own embedded players use
//! (the one yt-dlp, Unlicense, documents). Copy-protected (DRM) and locked videos are refused.
//!
//! Written for this app from RFC 8216 (HLS), ISO/IEC 13818-1 (MPEG-TS), 14496-3 (AAC) and
//! 14496-10 (H.264).

use crate::youtube::SoundFormat;
use crate::mux::{boxed, full, made_track, read_tracks, Sample, Track};
use crate::net::Patiently;
use crate::youtube::VideoPrefs;
use reqwest::Client;
use serde_json::Value;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(20);
/// Playlists are text; the longest run to a few hundred kilobytes.
const PLAYLIST_LIMIT: usize = 16 * 1024 * 1024;
/// Pieces up to this size are fetched whole: starting one again after a pause costs little.
const MOST_WHOLE: u64 = 32 * 1024 * 1024;
const MOST_PIECES: usize = 50_000;
/// The clock of MPEG-TS: ticks a second, in a counter of 33 bits that starts over when full.
const TS_CLOCK: u32 = 90_000;

const PROTECTED: &str = "This video is copy-protected (DRM), so it can't be saved";
const LOCKED: &str = "This video's pieces are locked with a key, which this app can't open yet";
const LIVE: &str = "This is a live stream. It can be saved once it has ended";
const UNREADABLE: &str = "The video's data isn't in a form this app can join";

/// One piece of a stream.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub url: String,
    /// Where in the file at `url` it starts, and its length when the playlist gives one.
    pub from: u64,
    pub len: Option<u64>,
    pub secs: f64,
    /// The clock may jump before this piece.
    pub cut: bool,
    /// Not media itself but the header (EXT-X-MAP) that the pieces after it need.
    pub header: bool,
}

/// A video in pieces: its picture (often with the sound in it), then its sound if that is apart.
#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    /// What to call it, without an extension.
    pub name: String,
    /// How sharp it is, from the list of sizes: its height in lines and its bits a second.
    pub sharp: (u32, u64),
    pub groups: Vec<Vec<Piece>>,
}

impl Stream {
    /// Whether the other is the same stream in the same pieces, though perhaps at other addresses.
    /// Sites can offer two networks different sizes, so the pieces' own names count too.
    pub fn same(&self, other: &Stream) -> bool {
        let file = |p: &Piece| p.url.split(['?', '#']).next().and_then(|u| u.rsplit('/').next()).map(str::to_string);
        self.sharp == other.sharp
            && self.groups.len() == other.groups.len()
            && self.groups.iter().zip(&other.groups).all(|(a, b)| a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a.from, a.len, a.secs.to_bits(), a.header) == (b.from, b.len, b.secs.to_bits(), b.header) && file(a) == file(b)))
    }
}

/// What a link turned out to be.
#[derive(Debug, Clone, PartialEq)]
pub enum Found {
    /// One plain file after all: its address and what to call it (without an extension).
    Whole(String, String),
    Pieces(Stream),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Site {
    /// The video's number, and the key an unlisted one has in its link.
    Vimeo(String, Option<String>),
    Dailymotion(String),
}

fn site(url: &str) -> Option<Site> {
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let host = host.trim_start_matches("www.");
    let path: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
    let query = |key: &str| parsed.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned());
    match host {
        "vimeo.com" | "player.vimeo.com" => {
            // The number is the last part (vimeo.com/channels/staffpicks/123), or is followed by the key.
            let at = path.iter().position(|s| s.len() >= 5 && s.bytes().all(|b| b.is_ascii_digit()))?;
            // An album or a person can have a number too, without being one video.
            if at > 0 && matches!(path[at - 1], "album" | "showcase" | "user" | "event" | "ondemand") {
                return None;
            }
            let key = path.get(at + 1).filter(|s| s.len() >= 6 && s.bytes().all(|b| b.is_ascii_hexdigit())).map(|s| s.to_string()).or_else(|| query("h"));
            Some(Site::Vimeo(path[at].to_string(), key.filter(|k| k.bytes().all(|b| b.is_ascii_alphanumeric()))))
        }
        "dailymotion.com" | "geo.dailymotion.com" | "dai.ly" => {
            let id = match &path[..] {
                [id] if host == "dai.ly" => id.to_string(),
                [.., "video", id] => id.split('_').next()?.to_string(),
                _ => query("video")?,
            };
            (id.len() >= 5 && id.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(Site::Dailymotion(id))
        }
        _ => None,
    }
}

/// Whether a link's own name says it is a playlist.
pub fn is_playlist(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.path().to_ascii_lowercase().ends_with(".m3u8"))
}

/// Whether `open` can read this link.
pub fn reads(url: &str) -> bool {
    is_playlist(url) || site(url).is_some()
}

/// Finds the pieces of the video at `url`, asking through `client` (so through that network).
pub async fn open(client: &Client, url: &str, prefs: VideoPrefs) -> Result<Found, String> {
    match site(url) {
        Some(Site::Vimeo(id, key)) => {
            crate::net::pace("vimeo", Duration::from_secs(1)).await;
            let key = key.map(|k| format!("?h={k}")).unwrap_or_default();
            let (status, answer) = ask(client, &format!("https://player.vimeo.com/video/{id}/config{key}"), "Vimeo").await?;
            match vimeo(status, &answer, &id, prefs)? {
                Found::Whole(url, name) => Ok(Found::Whole(url, name)),
                Found::Pieces(at) => playlist(client, &at.groups[0][0].url, Some(at.name), prefs).await,
            }
        }
        Some(Site::Dailymotion(id)) => {
            crate::net::pace("dailymotion", Duration::from_secs(1)).await;
            let (_, answer) = ask(client, &format!("https://www.dailymotion.com/player/metadata/video/{id}"), "Dailymotion").await?;
            let (link, name) = dailymotion(&answer, &id)?;
            playlist(client, &link, Some(name), prefs).await.map_err(|e| {
                // Its video servers now and then turn away what isn't a web browser; the app doesn't pose as one.
                if e == REFUSED { "Dailymotion turned the app away. Try again in a few minutes".to_string() } else { e }
            })
        }
        None => playlist(client, url, None, prefs).await,
    }
}

/// A site's answer about a video: the status, and the body as JSON (null when it isn't any).
async fn ask(client: &Client, url: &str, name: &str) -> Result<(u16, Value), String> {
    let response = client.get(url).timeout(PATIENCE).patiently().await.map_err(|e| format!("{name} couldn't be reached: {}", crate::probe::describe(&e)))?;
    if crate::net::busy(response.status()) {
        return Err(crate::net::busy_message(name));
    }
    let status = response.status().as_u16();
    let body = response.bytes().await.map_err(|e| format!("{name}'s answer couldn't be read: {}", crate::probe::describe(&e)))?;
    Ok((status, serde_json::from_slice(&body).unwrap_or(Value::Null)))
}

/// A stream of which only the playlist's address is known yet.
fn at(url: &str, name: String) -> Found {
    Found::Pieces(Stream { name, sharp: (0, 0), groups: vec![vec![Piece { url: url.to_string(), from: 0, len: None, secs: 0.0, cut: false, header: false }]] })
}

/// Reads what Vimeo's player is told about a video.
fn vimeo(status: u16, answer: &Value, id: &str, prefs: VideoPrefs) -> Result<Found, String> {
    if status == 404 {
        return Err("Vimeo has no video at this link".to_string());
    }
    let request = &answer["request"];
    if !request["files"].is_object() {
        return Err("Vimeo didn't show this video: it is private, needs a sign-in, or may only be played on certain pages".to_string());
    }
    if !answer["video"]["live_event"].is_null() && request["files"]["hls"].is_null() {
        return Err(LIVE.to_string());
    }
    let title: String = answer["video"]["title"].as_str().filter(|t| !t.is_empty()).unwrap_or("Vimeo video").chars().take(120).collect();
    let name = format!("{title} [{id}]");
    // Some videos are also there as one plain file, which is simplest.
    let cap = tallest(prefs) as u64;
    let lines = |f: &Value| f["height"].as_u64().unwrap_or(0).min(f["width"].as_u64().unwrap_or(u64::MAX));
    let plain = request["files"]["progressive"].as_array().into_iter().flatten().filter(|f| f["url"].is_string() && lines(f) <= cap).max_by_key(|f| lines(f));
    let hls = &request["files"]["hls"];
    if let Some(plain) = plain.filter(|_| !prefs.audio_only || !hls.is_object()) {
        return Ok(Found::Whole(plain["url"].as_str().unwrap_or_default().to_string(), name));
    }
    if !request["drm"].is_null() {
        return Err(PROTECTED.to_string());
    }
    let cdns = hls["cdns"].as_object().ok_or("Vimeo offered no video this app can save")?;
    let cdn = hls["default_cdn"].as_str().and_then(|name| cdns.get(name)).or_else(|| cdns.values().next()).unwrap_or(&Value::Null);
    // The list without the newer formats, unless those are wanted.
    let link = if prefs.av1 { cdn["url"].as_str().or(cdn["avc_url"].as_str()) } else { cdn["avc_url"].as_str().or(cdn["url"].as_str()) };
    Ok(at(link.ok_or("Vimeo offered no video this app can save")?, name))
}

/// Reads what Dailymotion's player is told about a video: its playlist's address and its name.
fn dailymotion(answer: &Value, id: &str) -> Result<(String, String), String> {
    let error = &answer["error"];
    if !error.is_null() {
        let why = error["title"].as_str().or(error["message"].as_str()).unwrap_or("this video can't be played");
        return Err(format!("Dailymotion: {}", why.trim_end_matches('.')));
    }
    if answer["mode"].as_str() == Some("live") {
        return Err(LIVE.to_string());
    }
    if answer["is_password_protected"].as_bool() == Some(true) || answer["private"].as_bool() == Some(true) && !answer["qualities"].is_object() {
        return Err("Dailymotion didn't show this video: it is private or has a password".to_string());
    }
    if answer["protected_delivery"].as_bool() == Some(true) {
        return Err(PROTECTED.to_string());
    }
    let link = answer["qualities"]["auto"].as_array().into_iter().flatten().find(|q| q["type"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("application/x-mpegurl"))).and_then(|q| q["url"].as_str());
    let title: String = answer["title"].as_str().filter(|t| !t.is_empty()).unwrap_or("Dailymotion video").chars().take(120).collect();
    Ok((link.ok_or("Dailymotion didn't show this video (private, removed, or not offered here)")?.to_string(), format!("{title} [{id}]")))
}

const REFUSED: &str = "The server refused access to this video";

/// A playlist's text and where it was in the end.
async fn text(client: &Client, url: &str) -> Result<(String, url::Url), String> {
    let mut response = client.get(url).timeout(PATIENCE).patiently().await.map_err(|e| format!("The video's playlist couldn't be read: {}", crate::probe::describe(&e)))?;
    match response.status().as_u16() {
        _ if crate::net::busy(response.status()) => return Err(crate::net::busy_message("The server")),
        401 | 403 => return Err(REFUSED.to_string()),
        404 | 410 => return Err("The video isn't there any more (the link may have expired)".to_string()),
        _ if response.status().is_success() => {}
        status => return Err(format!("The server answered {status} for the video's playlist")),
    }
    let landed = response.url().clone();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| format!("The video's playlist couldn't be read: {}", crate::probe::describe(&e)))? {
        body.extend_from_slice(&chunk);
        if body.len() > PLAYLIST_LIMIT {
            return Err("That playlist is too long to be one".to_string());
        }
    }
    let text = String::from_utf8_lossy(&body).trim_start_matches('\u{feff}').trim_start().to_string();
    if !text.starts_with("#EXTM3U") {
        return Err("That link doesn't lead to a video playlist".to_string());
    }
    Ok((text, landed))
}

async fn playlist(client: &Client, url: &str, name: Option<String>, prefs: VideoPrefs) -> Result<Found, String> {
    let (list, base) = text(client, url).await?;
    let name = name.unwrap_or_else(|| name_of(&base));
    let mut lists = vec![(list, base)];
    let mut sharp = (0, 0);
    if is_master(&lists[0].0) {
        let (links, its) = choose(&lists[0].0, &lists[0].1, prefs)?;
        sharp = its;
        lists.clear();
        for link in &links {
            lists.push(text(client, link).await?);
        }
    }
    let groups = lists.iter().map(|(list, base)| pieces(list, base)).collect::<Result<Vec<_>, _>>()?;
    Ok(Found::Pieces(Stream { name, sharp, groups }))
}

/// A name out of a playlist's address: its own, or its folder's when it is called what they all are.
fn name_of(url: &url::Url) -> String {
    let parts: Vec<String> = url.path_segments().map(|s| s.filter(|p| !p.is_empty()).map(|p| percent_encoding::percent_decode_str(p).decode_utf8_lossy().into_owned()).collect()).unwrap_or_default();
    let common = ["master", "playlist", "index", "prog_index", "manifest", "chunklist", "stream", "main", "video", "hls"];
    let stem = |p: &String| p.rsplit_once('.').map_or(p.clone(), |(s, _)| s.to_string());
    parts.iter().rev().map(stem).find(|p| p.len() > 1 && !common.contains(&p.to_ascii_lowercase().as_str())).unwrap_or_else(|| url.host_str().unwrap_or("video").to_string())
}

fn is_master(list: &str) -> bool {
    list.lines().any(|l| l.starts_with("#EXT-X-STREAM-INF"))
}

/// The `NAME=value` pairs after a tag's colon; commas inside quotes don't part them.
fn attributes(text: &str) -> HashMap<String, String> {
    let mut found = HashMap::new();
    let mut rest = text;
    while let Some((key, after)) = rest.split_once('=') {
        let (value, next) = match after.strip_prefix('"') {
            Some(quoted) => match quoted.split_once('"') {
                Some((value, next)) => (value, next.split_once(',').map_or("", |(_, n)| n)),
                None => (quoted, ""),
            },
            None => after.split_once(',').unwrap_or((after, "")),
        };
        found.insert(key.trim().to_ascii_uppercase(), value.trim().to_string());
        rest = next;
    }
    found
}

/// The tallest picture wanted, in lines. Without a wish, 1080: above that sites use the newer
/// formats, which come with asking for those.
fn tallest(prefs: VideoPrefs) -> u32 {
    prefs.max_height.unwrap_or(if prefs.av1 { u32::MAX } else { 1080 })
}

/// Picks from a list of the same video in several sizes: the address of the playlist to use,
/// and of the one with its sound when that is apart. With how sharp it is (lines, bits a second).
fn choose(master: &str, base: &url::Url, prefs: VideoPrefs) -> Result<(Vec<String>, (u32, u64)), String> {
    struct Variant {
        link: String,
        lines: u32,
        rate: u64,
        h264: bool,
        aac: bool,
        picture: bool,
        sound: Option<String>,
    }
    let mut variants = Vec::new();
    let mut sounds: Vec<HashMap<String, String>> = Vec::new();
    let mut lines = master.lines().map(str::trim);
    while let Some(line) = lines.next() {
        if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA:") {
            let media = attributes(rest);
            if media.get("TYPE").is_some_and(|t| t == "AUDIO") {
                sounds.push(media);
            }
        } else if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let about = attributes(rest);
            let Some(link) = lines.by_ref().find(|l| !l.is_empty() && !l.starts_with('#')) else { break };
            let codecs = about.get("CODECS").map(|c| c.to_ascii_lowercase()).unwrap_or_default();
            let has = |kinds: &[&str]| codecs.split(',').any(|c| kinds.iter().any(|k| c.trim().starts_with(k)));
            // Portrait videos are measured across: 1080 by 1920 is "1080p" too.
            let size = about.get("RESOLUTION").and_then(|r| r.split_once(['x', 'X'])).and_then(|(w, h)| Some(w.trim().parse::<u32>().ok()?.min(h.trim().parse().ok()?)));
            variants.push(Variant {
                link: base.join(link).map_err(|_| UNREADABLE.to_string())?.to_string(),
                lines: size.unwrap_or(0),
                rate: about.get("BANDWIDTH").and_then(|b| b.parse().ok()).unwrap_or(0),
                h264: codecs.is_empty() || has(&["avc1", "avc3"]),
                aac: !has(&["ac-3", "ec-3", "opus", "flac", "alac", "mp4a.40.34", "mp4a.69", "mp4a.6b"]),
                picture: size.is_some() || codecs.is_empty() || has(&["avc", "hvc", "hev", "av01", "vp0", "dvh"]),
                sound: about.get("AUDIO").cloned(),
            });
        }
    }
    if variants.iter().any(|v| v.picture) {
        variants.retain(|v| v.picture);
    }
    // AAC sound is what goes in an MP4 that plays everywhere.
    if variants.iter().any(|v| v.aac) {
        variants.retain(|v| v.aac);
    }
    // H.264 plays everywhere; anything else is used when asked for, or when there is nothing else.
    if !prefs.av1 && variants.iter().any(|v| v.h264) {
        variants.retain(|v| v.h264);
    }
    let cap = tallest(prefs);
    if variants.iter().any(|v| v.lines <= cap) {
        variants.retain(|v| v.lines <= cap);
    } else if let Some(least) = variants.iter().map(|v| v.lines).min() {
        variants.retain(|v| v.lines == least);
    }
    let best = if prefs.audio_only { variants.into_iter().min_by_key(|v| v.rate) } else { variants.into_iter().max_by_key(|v| (v.lines, v.h264, v.rate)) };
    let best = best.ok_or("The playlist names no video this app can use")?;
    // Its sound: the one marked as the usual one, else the first. One without an address is in the picture's pieces.
    let mine: Vec<&HashMap<String, String>> = sounds.iter().filter(|s| s.get("GROUP-ID") == best.sound.as_ref() && best.sound.is_some()).collect();
    let yes = |s: &&&HashMap<String, String>, key: &str| s.get(key).is_some_and(|v| v == "YES");
    let sound = mine.iter().find(|s| yes(s, "DEFAULT")).or_else(|| mine.iter().find(|s| yes(s, "AUTOSELECT"))).or(mine.first());
    let sound = sound.and_then(|s| s.get("URI")).and_then(|u| base.join(u).ok()).map(String::from).filter(|s| *s != best.link);
    let sharp = (best.lines, best.rate);
    let links = match sound {
        Some(sound) if prefs.audio_only => vec![sound],
        Some(sound) => vec![best.link, sound],
        None => vec![best.link],
    };
    Ok((links, sharp))
}

/// Reads a playlist of pieces.
fn pieces(list: &str, base: &url::Url) -> Result<Vec<Piece>, String> {
    let mut found: Vec<Piece> = Vec::new();
    let (mut secs, mut cut, mut gap, mut ended) = (0.0, false, false, false);
    let mut range: Option<(u64, Option<u64>)> = None;
    let mut map: Option<(String, u64, Option<u64>)> = None;
    // "length@start"; without a start it goes on where the piece before it stopped.
    let span = |text: &str| -> Option<(u64, Option<u64>)> {
        let (len, at) = text.trim().split_once('@').map_or((text.trim(), None), |(l, a)| (l, Some(a)));
        Some((len.parse().ok().filter(|l| *l > 0)?, match at { Some(at) => Some(at.parse().ok()?), None => None }))
    };
    let full = |link: &str| base.join(link).map(String::from).map_err(|_| UNREADABLE.to_string());
    for line in list.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            secs = rest.split(',').next().and_then(|s| s.trim().parse().ok()).filter(|s: &f64| s.is_finite() && *s >= 0.0).unwrap_or(0.0);
        } else if let Some(rest) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            range = Some(span(rest).ok_or(UNREADABLE)?);
        } else if let Some(rest) = line.strip_prefix("#EXT-X-KEY:") {
            let key = attributes(rest);
            match key.get("METHOD").map(String::as_str) {
                None | Some("NONE") => {}
                // A key in the usual format is no copy protection, but this app doesn't unlock it.
                Some("AES-128") if key.get("KEYFORMAT").is_none_or(|f| f == "identity") => return Err(LOCKED.to_string()),
                _ => return Err(PROTECTED.to_string()),
            }
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MAP:") {
            let about = attributes(rest);
            let (len, from) = match about.get("BYTERANGE") {
                Some(text) => span(text).map(|(l, a)| (Some(l), a.unwrap_or(0))).ok_or(UNREADABLE)?,
                None => (None, 0),
            };
            let next = (full(about.get("URI").ok_or(UNREADABLE)?)?, from, len);
            if map.as_ref() != Some(&next) {
                found.push(Piece { url: next.0.clone(), from, len, secs: 0.0, cut: false, header: true });
                map = Some(next);
            }
        } else if line == "#EXT-X-DISCONTINUITY" {
            cut = true;
        } else if line == "#EXT-X-GAP" {
            gap = true;
        } else if line == "#EXT-X-ENDLIST" || line.replace(' ', "") == "#EXT-X-PLAYLIST-TYPE:VOD" {
            ended = true;
        } else if !line.is_empty() && !line.starts_with('#') {
            let url = full(line)?;
            let (from, len) = match range.take() {
                Some((len, Some(from))) => (from, Some(len)),
                Some((len, None)) => (found.last().filter(|p| p.url == url).map_or(0, |p| p.from + p.len.unwrap_or(0)), Some(len)),
                None => (0, None),
            };
            // A piece the server says it doesn't have leaves a hole in time.
            if !std::mem::take(&mut gap) {
                found.push(Piece { url, from, len, secs, cut, header: false });
                cut = false;
            } else {
                cut = true;
            }
            secs = 0.0;
        }
        if found.len() > MOST_PIECES {
            return Err("This video is in more pieces than the app can handle".to_string());
        }
    }
    if !ended {
        return Err(LIVE.to_string());
    }
    if !found.iter().any(|p| !p.header) {
        return Err("The playlist names no video this app can use".to_string());
    }
    Ok(found)
}

/// Asks how big each file is that the pieces lie in, sharing the questions out over the networks.
/// Each network brings the stream as it was told of it; the answer goes by the first one's addresses.
pub async fn measure(told: &[(Client, Stream)]) -> Result<HashMap<String, u64>, String> {
    use futures_util::StreamExt;
    let mut files: Vec<(usize, usize)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (g, group) in told.first().map(|(_, s)| &s.groups).into_iter().flatten().enumerate() {
        for (p, piece) in group.iter().enumerate() {
            if seen.insert(&piece.url) {
                files.push((g, p));
            }
        }
    }
    let asks = files.into_iter().enumerate().map(|(i, (g, p))| async move {
        let mut why = String::new();
        // Another network, or the same one again, when the first try fails.
        for turn in 0..told.len().max(3) {
            let (client, stream) = &told[(i + turn) % told.len()];
            match size(client, &stream.groups[g][p].url).await {
                Ok(size) => return Ok((told[0].1.groups[g][p].url.clone(), size)),
                Err(error) => why = error,
            }
        }
        Err(why)
    });
    let mut asks = futures_util::stream::iter(asks).buffer_unordered(8 * told.len().max(1));
    let mut sizes = HashMap::new();
    while let Some(answer) = asks.next().await {
        let (url, size) = answer?;
        sizes.insert(url, size);
    }
    Ok(sizes)
}

async fn size(client: &Client, url: &str) -> Result<u64, String> {
    use reqwest::header::{ACCEPT_ENCODING, CONTENT_LENGTH, CONTENT_RANGE, RANGE};
    let response = client.get(url).timeout(PATIENCE).header(RANGE, "bytes=0-0").header(ACCEPT_ENCODING, "identity").patiently().await.map_err(|e| format!("A piece of the video couldn't be reached: {}", crate::probe::describe(&e)))?;
    let text = |name| response.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
    let size = match response.status().as_u16() {
        206 => text(CONTENT_RANGE).and_then(|v| v.rsplit_once('/')?.1.trim().parse().ok()),
        200 => text(CONTENT_LENGTH).and_then(|v| v.parse().ok()),
        _ if crate::net::busy(response.status()) => return Err(crate::net::busy_message("The server")),
        401 | 403 => return Err(REFUSED.to_string()),
        404 | 410 => return Err("A piece of this video isn't there any more (the link may have expired)".to_string()),
        status => return Err(format!("The server answered {status} for a piece of the video")),
    };
    if response.status().as_u16() == 206 {
        // Read to its end, so the connection can carry the next question.
        let _ = response.bytes().await;
    }
    size.filter(|s| *s > 0).ok_or_else(|| "The server doesn't say how big the video's pieces are, so they can't be fetched".to_string())
}

/// Where a piece ended up in the part file.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Laid {
    start: u64,
    len: u64,
    secs: f64,
    cut: bool,
    header: bool,
}

/// A stretch of the part file that comes from one address: pieces that follow each other in one
/// file are fetched as one.
#[derive(Debug, Clone, PartialEq)]
pub struct Stretch {
    pub start: u64,
    pub len: u64,
    /// Where it starts in the file it comes from, and the size of that whole file.
    pub from: u64,
    pub whole: u64,
    /// It is a file of its own, asked for as players do: whole, without a range. Some servers
    /// send the wrong bytes for a range of a piece they haven't looked at before.
    pub entire: bool,
    /// Its first piece: the group and the number in it.
    pub piece: (usize, usize),
}

/// How the pieces lie in the part file.
#[derive(Debug, Clone)]
pub struct Layout {
    groups: Vec<Vec<Laid>>,
    sound_only: bool,
    sound: SoundFormat,
    pub stretches: Vec<Stretch>,
    pub total: u64,
}

impl Layout {
    pub fn new(stream: &Stream, sizes: &HashMap<String, u64>, prefs: VideoPrefs) -> Result<Layout, String> {
        let mut layout = Layout { groups: Vec::new(), sound_only: prefs.audio_only, sound: prefs.sound, stretches: Vec::new(), total: 0 };
        for (g, group) in stream.groups.iter().enumerate() {
            let mut laid = Vec::with_capacity(group.len());
            for (p, piece) in group.iter().enumerate() {
                let whole = *sizes.get(&piece.url).ok_or(UNREADABLE)?;
                let len = piece.len.unwrap_or(whole.saturating_sub(piece.from));
                if len == 0 || piece.from.checked_add(len).is_none_or(|end| end > whole) {
                    return Err("The video's playlist doesn't match its files".to_string());
                }
                laid.push(Laid { start: layout.total, len, secs: piece.secs, cut: piece.cut, header: piece.header });
                match layout.stretches.last_mut() {
                    Some(last) if p > 0 && group[p - 1].url == piece.url && last.from + last.len == piece.from => last.len += len,
                    _ => layout.stretches.push(Stretch { start: layout.total, len, from: piece.from, whole, entire: piece.len.is_none() && whole <= MOST_WHOLE, piece: (g, p) }),
                }
                layout.total += len;
            }
            layout.groups.push(laid);
        }
        Ok(layout)
    }

    /// Where the blocks start that the part file is fetched in, about `block_size` long: never
    /// inside a piece that is fetched whole.
    pub fn cuts(&self, block_size: u64) -> Vec<u64> {
        let mut cuts = vec![0];
        for stretch in &self.stretches {
            let last = *cuts.last().expect("starts with one");
            if stretch.start > last && (stretch.start - last >= block_size || !stretch.entire || stretch.start - last + stretch.len > block_size * 2) {
                cuts.push(stretch.start);
            }
            if !stretch.entire {
                let last = *cuts.last().expect("starts with one");
                let end = stretch.start + stretch.len;
                cuts.extend((1..).map(|n| last + n * block_size).take_while(|at| *at < end));
            }
        }
        cuts
    }

    /// A mark that stays the same as long as the pieces do, whatever their addresses become.
    pub fn mark(&self) -> String {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for number in self.groups.iter().flatten().flat_map(|l| [l.start, l.len, l.secs.to_bits()]) {
            hash = (hash ^ number).wrapping_mul(0x0100_0000_01b3).rotate_left(17);
        }
        format!("hls:{}:{hash:016x}", match (self.sound_only, self.sound) { (false, _) => "v", (true, SoundFormat::M4a) => "a", (true, other) => other.ext() })
    }

    pub fn extension(&self) -> &'static str {
        if self.sound_only { self.sound.ext() } else { "mp4" }
    }
}

/// The files made on the way to `out`, gone again when it is done.
pub fn leftovers(out: &Path) -> [PathBuf; 2] {
    [".pieces", ".sound"].map(|end| {
        let mut name = out.as_os_str().to_owned();
        name.push(end);
        PathBuf::from(name)
    })
}

/// Makes one MP4 (or M4A, or MP3) at `out` of the pieces that lie in `source`.
pub fn join(source: &File, layout: &Layout, out: &Path) -> Result<(), String> {
    let [unpacked, sound] = leftovers(out);
    let made = (|| {
        let tracks = tracks(source, layout, &unpacked)?;
        if !layout.sound_only || layout.sound == SoundFormat::M4a {
            return crate::mux::join_tracks(source, tracks, &[], out);
        }
        crate::mux::join_tracks(source, tracks, &[], &sound)?;
        let made = File::open(&sound).map_err(|e| format!("Couldn't read the downloaded sound: {e}"))?;
        if layout.sound == SoundFormat::Wav { crate::audio::to_wav(made, out) } else { crate::audio::to_mp3(made, out) }
    })();
    let _ = std::fs::remove_file(&unpacked);
    let _ = std::fs::remove_file(&sound);
    made
}

fn tracks(source: &File, layout: &Layout, unpacked: &Path) -> Result<Vec<Track>, String> {
    // Each track with the second its own clock starts at.
    let mut all: Vec<(Track, f64)> = Vec::new();
    let mut spool: Option<Spool> = None;
    for group in &layout.groups {
        let first = group.first().ok_or(UNREADABLE)?;
        let head = read(source, first.start, first.len.min(400))?;
        let mut found = if head.get(4..8).is_some_and(|k| [b"ftyp", b"moov", b"styp", b"moof", b"sidx"].iter().any(|t| k == *t)) {
            let end = group.last().map_or(0, |l| l.start + l.len);
            read_tracks(source, first.start, end - first.start)?.into_iter().map(timed).collect::<Result<Vec<_>, _>>()?
        } else {
            let spool = match &mut spool {
                Some(spool) => spool,
                None => spool.insert(Spool::new(unpacked)?),
            };
            unpack(source, group, spool)?
        };
        // Sound that comes apart is the one to use, also when the picture's pieces carry some.
        if found.iter().any(|(t, _)| t.is_sound()) {
            all.retain(|(t, _)| !t.is_sound());
        }
        all.append(&mut found);
    }
    if let Some(spool) = spool {
        spool.done()?;
    }
    if layout.sound_only {
        all.retain(|(t, _)| t.is_sound());
    }
    // One picture and one sound: what else a file has (other languages) is left out.
    let mut had = [false; 2];
    all.retain(|(t, _)| !std::mem::replace(&mut had[t.is_sound() as usize], true));
    if all.is_empty() {
        return Err(if layout.sound_only { "This video has no sound this app can save" } else { UNREADABLE }.to_string());
    }
    let zero = all.iter().map(|(_, start)| *start).fold(f64::INFINITY, f64::min);
    Ok(all
        .into_iter()
        .map(|(mut track, start)| {
            // Clocks that are far apart don't belong together: both then start at once.
            let late = start - zero;
            track.delay = if late < 10.0 { (late * 1000.0).round() as u64 } else { 0 };
            track
        })
        .collect())
}

fn read(source: &File, start: u64, len: u64) -> Result<Vec<u8>, String> {
    let mut whole = vec![0u8; usize::try_from(len).map_err(|_| UNREADABLE)?];
    crate::mux::read_at(source, &mut whole, start).map_err(|e| format!("Couldn't read the downloaded video: {e}"))?;
    Ok(whole)
}

/// When a track shows its first picture, from where its samples' clock starts.
fn lead(samples: &[Sample]) -> i64 {
    let mut clock = 0i64;
    let mut least = i64::MAX;
    for sample in samples.iter().take(16) {
        least = least.min(clock + sample.shift as i64);
        clock += sample.duration as i64;
    }
    if samples.is_empty() { 0 } else { least }
}

/// A track read from MP4 pieces: holes between its pieces are filled, so sound and picture stay
/// together, and the second it starts at is worked out.
fn timed(mut track: Track) -> Result<(Track, f64), String> {
    // Copy-protected media says so in its description, whatever the playlist said.
    if track.stsd.windows(4).any(|w| w == b"encv" || w == b"enca") {
        return Err(PROTECTED.to_string());
    }
    let start = track.times.first().map_or(0, |t| t.1);
    let (mut clock, mut done) = (start, 0);
    for (first, time) in std::mem::take(&mut track.times) {
        clock += track.samples[done..first].iter().map(|s| s.duration as u64).sum::<u64>();
        done = first;
        let hole = time.saturating_sub(clock);
        // A longer jump is a new clock, not a hole.
        if first > 0 && hole > 0 && hole < 10 * track.timescale as u64 {
            let last = &mut track.samples[first - 1].duration;
            *last = last.saturating_add(hole as u32);
        }
        clock = time;
    }
    let begins = start as f64 + lead(&track.samples) as f64;
    let begins = begins / track.timescale as f64;
    Ok((track, begins))
}

/// The file unpacked samples are written to on their way into the MP4.
struct Spool {
    out: BufWriter<File>,
    file: Arc<File>,
    at: u64,
}

impl Spool {
    fn new(path: &Path) -> Result<Self, String> {
        let make = || {
            let file = File::options().create(true).truncate(true).read(true).write(true).open(path)?;
            Ok(Spool { out: BufWriter::with_capacity(1 << 20, file.try_clone()?), file: Arc::new(file), at: 0 })
        };
        make().map_err(|e: std::io::Error| format!("Couldn't write the finished video: {e}"))
    }

    fn put(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.at += bytes.len() as u64;
        self.out.write_all(bytes).map_err(|e| format!("Couldn't write the finished video: {e}"))
    }

    fn done(mut self) -> Result<(), String> {
        self.out.flush().map_err(|e| format!("Couldn't write the finished video: {e}"))
    }
}

/// The difference between two readings of the 33-bit clock, either way round.
fn apart(later: u64, earlier: u64) -> i64 {
    const FULL: i64 = 1 << 33;
    let d = (later as i64 - earlier as i64).rem_euclid(FULL);
    if d >= FULL / 2 { d - FULL } else { d }
}

/// Turns the pieces' own clocks into one that runs through.
#[derive(Default)]
struct Clock {
    /// The piece being read: what its own clock says at its start, and when that is.
    own: u64,
    time: i64,
    secs: f64,
    begun: bool,
}

impl Clock {
    /// A new piece begins, whose first time is `own`.
    fn piece(&mut self, own: u64, piece: &Laid) {
        if self.begun {
            let length = (self.secs * TS_CLOCK as f64).round() as i64;
            let off = apart(own, self.own) - length;
            // What the piece says is right, unless its clock was set anew.
            let runs_on = off.abs() < if piece.cut { TS_CLOCK as i64 / 2 } else { 10 * TS_CLOCK as i64 };
            self.time += length + if runs_on { off } else { 0 };
        } else {
            self.begun = true;
            self.time = own as i64;
        }
        self.own = own;
        self.secs = piece.secs;
    }

    fn at(&self, own: u64) -> i64 {
        self.time + apart(own, self.own)
    }
}

/// Unpacks pieces that are MPEG-TS, or bare AAC sound, into samples in `spool`.
fn unpack(source: &File, group: &[Laid], spool: &mut Spool) -> Result<Vec<(Track, f64)>, String> {
    let mut clock = Clock::default();
    let mut unpacker = Unpacker::default();
    for piece in group.iter().filter(|p| !p.header) {
        if piece.len > 1 << 30 {
            return Err(UNREADABLE.to_string());
        }
        let bytes = read(source, piece.start, piece.len)?;
        if let Some(sync) = ts_start(&bytes) {
            let bytes = &bytes[sync..];
            if let Some(own) = first_time(bytes) {
                clock.piece(own, piece);
            }
            unpacker.packets(bytes, &clock, spool)?;
        } else {
            let (own, sound) = tagged(&bytes);
            if sound.first() != Some(&0xff) {
                return Err(UNREADABLE.to_string());
            }
            // Without a time of its own it follows the piece before it.
            let next = own.unwrap_or_else(|| if clock.begun { (clock.own as i64 + (clock.secs * TS_CLOCK as f64) as i64) as u64 } else { 0 });
            clock.piece(next, piece);
            unpacker.sound.put(Some(clock.at(next)), sound, spool)?;
        }
    }
    unpacker.finish(spool)
}

/// Where MPEG-TS packets start in `b`: each opens with 0x47, every 188 bytes.
fn ts_start(b: &[u8]) -> Option<usize> {
    (0..b.len().min(188 * 2)).find(|i| b[*i] == 0x47 && (1..4).all(|n| b.get(i + 188 * n).is_none_or(|x| *x == 0x47)) && b.len() >= i + 188)
}

/// Bare sound with its ID3 tag taken off, and the time the tag gives.
fn tagged(mut b: &[u8]) -> (Option<u64>, &[u8]) {
    const OWNER: &[u8] = b"com.apple.streaming.transportStreamTimestamp\0";
    let mut time = None;
    while b.len() >= 10 && b.starts_with(b"ID3") {
        let size = b[6..10].iter().fold(0usize, |a, x| a << 7 | (*x & 0x7f) as usize) + if b[5] & 0x10 != 0 { 20 } else { 10 };
        let tag = &b[..size.min(b.len())];
        if let Some(at) = tag.windows(OWNER.len()).position(|w| w == OWNER) {
            time = tag.get(at + OWNER.len()..at + OWNER.len() + 8).map(|v| u64::from_be_bytes(v.try_into().expect("eight bytes")) & 0x1_ffff_ffff).or(time);
        }
        b = &b[tag.len()..];
    }
    (time, b)
}

/// One packet: its stream's number, whether something starts in it, and what it carries.
fn packet(p: &[u8]) -> Option<(u16, bool, &[u8])> {
    if p.len() < 188 || p[0] != 0x47 || p[1] & 0x80 != 0 || p[3] & 0x10 == 0 {
        return None;
    }
    let from = if p[3] & 0x20 != 0 { 5 + p[4] as usize } else { 4 };
    Some((u16::from_be_bytes([p[1] & 0x1f, p[2]]), p[1] & 0x40 != 0, p.get(from..188)?))
}

/// The head of a run of picture or sound: when it is shown, when it is decoded, where the data starts.
fn pes(b: &[u8]) -> Option<(Option<u64>, Option<u64>, usize)> {
    if b.len() < 9 || b[..3] != [0, 0, 1] || !matches!(b[3], 0xc0..=0xef | 0xbd | 0xfd) {
        return None;
    }
    let time = |at: usize| b.get(at..at + 5).map(|t| (t[0] as u64 >> 1 & 7) << 30 | (t[1] as u64) << 22 | (t[2] as u64 >> 1) << 15 | (t[3] as u64) << 7 | t[4] as u64 >> 1);
    let shown = if b[7] & 0x80 != 0 { time(9) } else { None };
    let decoded = if b[7] & 0xc0 == 0xc0 { time(14) } else { None };
    Some((shown, decoded.or(shown), 9 + b[8] as usize))
}

/// The earliest time in a piece, from the first of each of its streams.
fn first_time(b: &[u8]) -> Option<u64> {
    let mut seen: Vec<u16> = Vec::new();
    let mut first: Option<u64> = None;
    for (pid, _, body) in b.chunks_exact(188).filter_map(packet).filter(|(_, starts, _)| *starts) {
        if seen.contains(&pid) {
            continue;
        }
        if let Some(time) = pes(body).filter(|_| body[3] != 0xbd).and_then(|p| p.1) {
            seen.push(pid);
            first = Some(first.map_or(time, |f| if apart(time, f) < 0 { time } else { f }));
        }
    }
    first
}

#[derive(Default)]
struct Unpacker {
    pmt: Option<u16>,
    /// The picture's and the sound's stream numbers.
    pids: [Option<u16>; 2],
    /// What has come of each so far, since something last started in it.
    open: [Vec<u8>; 2],
    /// When that is shown and decoded.
    when: [Option<(i64, i64)>; 2],
    picture: Picture,
    sound: Sound,
}

impl Unpacker {
    fn packets(&mut self, bytes: &[u8], clock: &Clock, spool: &mut Spool) -> Result<(), String> {
        let mut at = 0;
        while at + 188 <= bytes.len() {
            if bytes[at] != 0x47 {
                // Out of step: on to the next place that looks like a packet.
                at += 1;
                continue;
            }
            let p = packet(&bytes[at..at + 188]);
            at += 188;
            let Some((pid, starts, body)) = p else { continue };
            if pid == 0 && starts {
                self.pmt = program(body).or(self.pmt);
            } else if Some(pid) == self.pmt && starts {
                self.pids = streams(body)?.unwrap_or(self.pids);
            } else if let Some(which) = self.pids.iter().position(|p| *p == Some(pid)) {
                let mut body = body;
                if starts {
                    self.flush(which, spool)?;
                    let Some((shown, decoded, from)) = pes(body) else { continue };
                    self.when[which] = shown.zip(decoded).map(|(s, d)| (clock.at(s), clock.at(d)));
                    body = body.get(from..).unwrap_or_default();
                }
                self.open[which].extend_from_slice(body);
            }
        }
        Ok(())
    }

    fn flush(&mut self, which: usize, spool: &mut Spool) -> Result<(), String> {
        let data = std::mem::take(&mut self.open[which]);
        let when = self.when[which].take();
        if data.is_empty() {
            return Ok(());
        }
        if which == 0 { self.picture.put(when, &data, spool) } else { self.sound.put(when.map(|w| w.0), &data, spool) }
    }

    fn finish(mut self, spool: &mut Spool) -> Result<Vec<(Track, f64)>, String> {
        self.flush(0, spool)?;
        self.flush(1, spool)?;
        let mut tracks = Vec::new();
        tracks.extend(self.picture.finish(spool)?);
        tracks.extend(self.sound.finish(spool));
        Ok(tracks)
    }
}

/// A table's contents, past its head and without its checksum.
fn table(b: &[u8], id: u8) -> Option<&[u8]> {
    let b = b.get(1 + *b.first()? as usize..)?;
    let len = u16::from_be_bytes([*b.get(1)? & 0x0f, *b.get(2)?]) as usize;
    (b[0] == id && len >= 9).then(|| b.get(8..(3 + len - 4).min(b.len())))?
}

/// The stream that lists the first program's parts.
fn program(b: &[u8]) -> Option<u16> {
    table(b, 0)?.chunks_exact(4).find(|p| p[..2] != [0, 0]).map(|p| u16::from_be_bytes([p[2] & 0x1f, p[3]]))
}

/// The picture's and the sound's stream numbers.
fn streams(b: &[u8]) -> Result<Option<[Option<u16>; 2]>, String> {
    let Some(b) = table(b, 2).filter(|b| b.len() >= 4) else { return Ok(None) };
    let mut b = b.get(4 + (u16::from_be_bytes([b[2] & 0x0f, b[3]]) as usize)..).unwrap_or_default();
    let mut found = [None; 2];
    let mut other = [""; 2];
    while b.len() >= 5 {
        let pid = u16::from_be_bytes([b[1] & 0x1f, b[2]]);
        match b[0] {
            0x1b => found[0] = found[0].or(Some(pid)),
            0x0f => found[1] = found[1].or(Some(pid)),
            0x24 | 0x01 | 0x02 | 0x10 => other[0] = "This video's picture is in an older or newer format than this app can join",
            0x03 | 0x04 | 0x11 | 0x81 | 0x87 => other[1] = "This video's sound is in a format this app can't join",
            // H.264 and AAC with parts of them locked.
            0xdb | 0xcf | 0xc1 | 0xc2 => return Err(PROTECTED.to_string()),
            _ => {}
        }
        b = b.get(5 + (u16::from_be_bytes([b[3] & 0x0f, b[4]]) as usize)..).unwrap_or_default();
    }
    // Better to say so than to save a video without its picture or sound.
    match (0..2).find(|i| found[*i].is_none() && !other[*i].is_empty()) {
        Some(i) => Err(other[i].to_string()),
        None => Ok(Some(found)),
    }
}

/// The H.264 picture, being put together.
#[derive(Default)]
struct Picture {
    samples: Vec<Sample>,
    /// When each sample is decoded.
    times: Vec<i64>,
    /// The frame being gathered, and when it is shown and decoded. Runs of the stream needn't
    /// stop where frames do.
    open: Vec<u8>,
    open_when: Option<(i64, i64)>,
    /// The descriptions decoders need up front (SPS and PPS).
    sps: Vec<Vec<u8>>,
    pps: Vec<Vec<u8>>,
}

/// The units of an H.264 stream, which part them with 00 00 01.
fn units(b: &[u8]) -> Vec<&[u8]> {
    let mut found = Vec::new();
    let mut from: Option<usize> = None;
    let mut i = 0;
    while i + 3 <= b.len() {
        // The last of the three can't be more than 1: most places are passed over by it alone.
        if b[i + 2] > 1 {
            i += 3;
        } else if b[i..i + 3] == [0, 0, 1] {
            if let Some(from) = from {
                found.push(&b[from..i]);
            }
            i += 3;
            from = Some(i);
        } else {
            i += 1;
        }
    }
    if let Some(from) = from {
        found.push(&b[from..]);
    }
    // Zeros at the end belong to the gap, not to the unit.
    found.into_iter().map(|u| &u[..u.iter().rposition(|x| *x != 0).map_or(0, |n| n + 1)]).filter(|u| !u.is_empty()).collect()
}

/// Where frames begin in `b`, from `from` on: at each mark between frames; in a stream without
/// those, at the first unit that can only open a frame.
fn frames(b: &[u8], from: usize) -> Vec<usize> {
    let mut marks = Vec::new();
    let mut first = None;
    let mut i = from;
    while i + 3 < b.len() {
        if b[i + 2] > 1 {
            i += 3;
        } else if b[i..i + 3] == [0, 0, 1] {
            match b[i + 3] & 0x1f {
                9 => marks.push(i),
                6..=8 => first = first.or(Some(i)),
                // A slice that starts at the picture's first block.
                1 | 5 if b.get(i + 4).is_some_and(|x| x & 0x80 != 0) => first = first.or(Some(i)),
                _ => {}
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    if marks.is_empty() { first.into_iter().collect() } else { marks }
}

impl Picture {
    /// Takes the next run of the stream; the time is that of the first frame that begins in it.
    fn put(&mut self, when: Option<(i64, i64)>, data: &[u8], spool: &mut Spool) -> Result<(), String> {
        // The mark before a frame can itself be split over two runs.
        let from = self.open.len().saturating_sub(3);
        self.open.extend_from_slice(data);
        let begins = frames(&self.open, from);
        let mut when = when;
        let mut gone = 0;
        for at in begins {
            let rest = self.open.split_off(at - gone);
            let frame = std::mem::replace(&mut self.open, rest);
            let its = std::mem::replace(&mut self.open_when, when.take());
            self.frame(its, &frame, spool)?;
            gone = at;
        }
        Ok(())
    }

    fn frame(&mut self, when: Option<(i64, i64)>, data: &[u8], spool: &mut Spool) -> Result<(), String> {
        let mut sample = Vec::with_capacity(data.len() + 64);
        let (mut sync, mut picture) = (false, false);
        for unit in units(data) {
            let kind = unit[0] & 0x1f;
            match kind {
                // Marks between frames, and filling.
                9..=12 => continue,
                7 | 8 => {
                    let known = if kind == 7 { &mut self.sps } else { &mut self.pps };
                    if known.iter().any(|k| k == unit) {
                        continue;
                    }
                    // A new one with the number of an old one has to stay where it takes over.
                    let number = |u: &[u8]| Bits::new(u.get(if kind == 7 { 4 } else { 1 }..).unwrap_or_default()).number();
                    if !known.iter().any(|k| number(k) == number(unit)) {
                        known.push(unit.to_vec());
                        continue;
                    }
                }
                5 => (sync, picture) = (true, true),
                1..=4 => picture = true,
                // "From here on the picture can be put together" (recovery point).
                6 if unit.get(1) == Some(&6) => sync = true,
                _ => {}
            }
            sample.extend((unit.len() as u32).to_be_bytes());
            sample.extend_from_slice(unit);
        }
        if !picture || self.sps.is_empty() {
            // Nothing to see, or it can't be decoded: a stream that starts mid-way.
            return Ok(());
        }
        let last = self.times.last().copied();
        let next = last.map_or(0, |l| l + (l - self.times.iter().rev().nth(1).copied().unwrap_or(l - 3003)));
        let (shown, decoded) = when.unwrap_or((next, next));
        // Decoding only goes forward.
        let decoded = last.map_or(decoded, |l| decoded.max(l + 1));
        self.samples.push(Sample { at: spool.at, size: sample.len() as u32, duration: 0, shift: (shown - decoded).clamp(i32::MIN as i64, i32::MAX as i64) as i32, sync: sync || self.samples.is_empty() });
        self.times.push(decoded);
        spool.put(&sample)
    }

    fn finish(mut self, spool: &mut Spool) -> Result<Option<(Track, f64)>, String> {
        let (last, when) = (std::mem::take(&mut self.open), self.open_when.take());
        self.frame(when, &last, spool)?;
        if self.samples.is_empty() {
            return Ok(None);
        }
        for i in 1..self.samples.len() {
            self.samples[i - 1].duration = (self.times[i] - self.times[i - 1]).clamp(1, u32::MAX as i64) as u32;
        }
        let count = self.samples.len();
        self.samples[count - 1].duration = if count > 1 { self.samples[count - 2].duration } else { 3003 };
        let sps = &self.sps[0];
        let (width, height) = picture_size(sps).ok_or(UNREADABLE)?;
        let mut config = vec![1, sps[1], sps[2], sps[3], 0xff, 0xe0 | self.sps.len().min(31) as u8];
        for unit in self.sps.iter().take(31) {
            config.extend((unit.len() as u16).to_be_bytes());
            config.extend(unit);
        }
        config.push(self.pps.len().min(255) as u8);
        for unit in self.pps.iter().take(255) {
            config.extend((unit.len() as u16).to_be_bytes());
            config.extend(unit);
        }
        if let Some((chroma, luma_bits, chroma_bits)) = deep(sps) {
            config.extend([0xfc | chroma, 0xf8 | luma_bits, 0xf8 | chroma_bits, 0]);
        }
        let mut entry = vec![0, 0, 0, 0, 0, 0, 0, 1];
        entry.extend([0u8; 16]);
        entry.extend((width as u16).to_be_bytes());
        entry.extend((height as u16).to_be_bytes());
        entry.extend(0x0048_0000u32.to_be_bytes());
        entry.extend(0x0048_0000u32.to_be_bytes());
        entry.extend([0, 0, 0, 0, 0, 1]);
        entry.extend([0u8; 32]);
        entry.extend([0, 0x18, 0xff, 0xff]);
        entry.extend(boxed(b"avcC", &config));
        let begins = self.times[0] + lead(&self.samples);
        Ok(Some((made_track(Some((width, height)), &boxed(b"avc1", &entry), TS_CLOCK, self.samples, spool.file.clone()), begins as f64 / TS_CLOCK as f64)))
    }
}

/// Reads bit by bit, over the 03 that H.264 puts after two zeros.
struct Bits {
    bytes: Vec<u8>,
    at: usize,
}

impl Bits {
    fn new(b: &[u8]) -> Self {
        let mut bytes = Vec::with_capacity(b.len());
        let mut zeros = 0;
        for x in b {
            if zeros >= 2 && *x == 3 {
                zeros = 0;
                continue;
            }
            zeros = if *x == 0 { zeros + 1 } else { 0 };
            bytes.push(*x);
        }
        Bits { bytes, at: 0 }
    }

    fn bit(&mut self) -> Option<u32> {
        let bit = self.bytes.get(self.at / 8)? >> (7 - self.at % 8) & 1;
        self.at += 1;
        Some(bit as u32)
    }

    fn bits(&mut self, n: usize) -> Option<u32> {
        (0..n).try_fold(0, |a, _| Some(a << 1 | self.bit()?))
    }

    /// A number written with as many zeros in front as it has bits (Exp-Golomb).
    fn number(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some(((1u64 << zeros) - 1) as u32 + self.bits(zeros)?)
    }

    fn signed(&mut self) -> Option<i32> {
        let n = self.number()? as i64;
        Some(if n % 2 == 1 { (n + 1) / 2 } else { -n / 2 } as i32)
    }
}

/// Whether a profile's description has the part on colour depth in it.
fn high(profile: u8) -> bool {
    matches!(profile, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135)
}

/// Colour detail and depth (beyond 8 bits, of brightness and colour), of the profiles that say.
fn deep(sps: &[u8]) -> Option<(u8, u8, u8)> {
    if !high(*sps.get(1)?) {
        return None;
    }
    let mut b = Bits::new(sps.get(4..)?);
    b.number()?;
    let chroma = b.number()?;
    if chroma == 3 {
        b.bit()?;
    }
    Some((chroma as u8 & 3, b.number()? as u8 & 7, b.number()? as u8 & 7))
}

/// The size of the picture an SPS describes.
fn picture_size(sps: &[u8]) -> Option<(u32, u32)> {
    let mut b = Bits::new(sps.get(4..)?);
    b.number()?;
    let mut chroma = 1;
    if high(sps[1]) {
        chroma = b.number()?;
        if chroma == 3 && b.bit()? == 1 {
            chroma = 0;
        }
        b.number()?;
        b.number()?;
        b.bit()?;
        if b.bit()? == 1 {
            for i in 0..if chroma == 3 { 12 } else { 8 } {
                if b.bit()? == 0 {
                    continue;
                }
                let (mut last, mut next) = (8i32, 8i32);
                for _ in 0..if i < 6 { 16 } else { 64 } {
                    if next != 0 {
                        next = (last + b.signed()?).rem_euclid(256);
                    }
                    last = if next == 0 { last } else { next };
                }
            }
        }
    }
    b.number()?;
    match b.number()? {
        0 => {
            b.number()?;
        }
        1 => {
            b.bit()?;
            b.signed()?;
            b.signed()?;
            for _ in 0..b.number()?.min(255) {
                b.signed()?;
            }
        }
        _ => {}
    }
    b.number()?;
    b.bit()?;
    let across = b.number()?.checked_add(1)?.checked_mul(16)?;
    let down = b.number()?.checked_add(1)?.checked_mul(16)?;
    let frames = b.bit()?;
    if frames == 0 {
        b.bit()?;
    }
    let down = down.checked_mul(2 - frames)?;
    b.bit()?;
    let (mut cut_across, mut cut_down) = (0, 0);
    if b.bit()? == 1 {
        let (left, right, top, bottom) = (b.number()?, b.number()?, b.number()?, b.number()?);
        cut_across = left.checked_add(right)?.checked_mul(if matches!(chroma, 1 | 2) { 2 } else { 1 })?;
        cut_down = top.checked_add(bottom)?.checked_mul(if chroma == 1 { 2 } else { 1 } * (2 - frames))?;
    }
    let size = (across.checked_sub(cut_across)?, down.checked_sub(cut_down)?);
    (size.0 > 0 && size.1 > 0 && size.0 <= 0xffff && size.1 <= 0xffff).then_some(size)
}

const RATES: [u32; 13] = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];

/// The AAC sound, being put together.
#[derive(Default)]
struct Sound {
    samples: Vec<Sample>,
    /// (kind, rate's number, channels), as its first frame says.
    config: Option<(u8, u8, u8)>,
    /// The start of a frame whose rest hasn't come yet.
    carry: Vec<u8>,
    /// When the first frame plays, and how long the sound is so far, in its own samples.
    first: i64,
    length: i64,
}

impl Sound {
    fn put(&mut self, when: Option<i64>, data: &[u8], spool: &mut Spool) -> Result<(), String> {
        let mut b = std::mem::take(&mut self.carry);
        // The time given is that of the first frame that starts in this run.
        let own = b.len();
        b.extend_from_slice(data);
        let mut when = when;
        let mut at = 0;
        while at + 7 <= b.len() {
            let h = &b[at..];
            if h[0] != 0xff || h[1] & 0xf6 != 0xf0 {
                at += 1;
                continue;
            }
            let size = (h[3] as usize & 3) << 11 | (h[4] as usize) << 3 | h[5] as usize >> 5;
            let head = if h[1] & 1 == 0 { 9 } else { 7 };
            let config = ((h[2] >> 6) + 1, h[2] >> 2 & 0xf, (h[2] & 1) << 2 | h[3] >> 6);
            if size <= head || config.1 as usize >= RATES.len() {
                at += 1;
                continue;
            }
            if h.len() < size {
                break;
            }
            let rate = RATES[self.config.get_or_insert(config).1 as usize] as i64;
            if config != self.config.expect("set above") {
                return Err("This video changes its format part-way, which this app can't join".to_string());
            }
            if config.2 == 0 || h[6] & 3 != 0 {
                return Err("This video's sound is in a format this app can't join".to_string());
            }
            let mut skip = false;
            if at >= own {
                if let Some(time) = when.take() {
                    if self.samples.is_empty() {
                        self.first = time;
                    }
                    // Small differences are rounding; a real hole is filled and an overlap dropped,
                    // or the sound would drift away from the picture.
                    let off = (time - self.first) * rate / TS_CLOCK as i64 - self.length;
                    if off > 2048 {
                        if let Some(last) = self.samples.last_mut() {
                            last.duration = last.duration.saturating_add(off as u32);
                            self.length += off;
                        }
                    } else if off < -2048 {
                        skip = true;
                        // The next frame is a frame's length closer.
                        when = Some(time + 1024 * TS_CLOCK as i64 / rate);
                    }
                }
            }
            if !skip {
                self.samples.push(Sample { at: spool.at, size: (size - head) as u32, duration: 1024, shift: 0, sync: true });
                self.length += 1024;
                spool.put(&h[head..size])?;
            }
            at += size;
        }
        self.carry = b[at.min(b.len())..].to_vec();
        Ok(())
    }

    fn finish(self, spool: &Spool) -> Option<(Track, f64)> {
        let (kind, rate_number, channels) = self.config.filter(|_| !self.samples.is_empty())?;
        let rate = RATES[rate_number as usize];
        let specific = [kind << 3 | rate_number >> 1, rate_number << 7 | channels << 3];
        let mut decoder = vec![0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 2];
        decoder.extend(specific);
        let mut about = vec![0, 1, 0, 4, decoder.len() as u8];
        about.extend(decoder);
        about.extend([6, 1, 2]);
        let mut esds = vec![3, about.len() as u8];
        esds.extend(about);
        let mut entry = vec![0, 0, 0, 0, 0, 0, 0, 1];
        entry.extend([0u8; 8]);
        entry.extend((if channels == 7 { 8u16 } else { channels as u16 }).to_be_bytes());
        entry.extend(16u16.to_be_bytes());
        entry.extend([0u8; 4]);
        entry.extend((rate.min(0xffff) << 16).to_be_bytes());
        entry.extend(full(b"esds", 0, 0, &esds));
        Some((made_track(None, &boxed(b"mp4a", &entry), rate, self.samples, spool.file.clone()), self.first as f64 / TS_CLOCK as f64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base() -> url::Url {
        url::Url::parse("https://v.example/a/b/master.m3u8?t=1").unwrap()
    }

    #[test]
    fn knows_the_links_of_its_sites() {
        let vimeo = |id: &str, key: Option<&str>| Some(Site::Vimeo(id.into(), key.map(str::to_string)));
        assert_eq!(site("https://vimeo.com/76979871"), vimeo("76979871", None));
        assert_eq!(site("https://vimeo.com/76979871/8272103f6e"), vimeo("76979871", Some("8272103f6e")));
        assert_eq!(site("https://vimeo.com/channels/staffpicks/76979871"), vimeo("76979871", None));
        assert_eq!(site("https://player.vimeo.com/video/76979871?h=8272103f6e&x=1"), vimeo("76979871", Some("8272103f6e")));
        assert_eq!(site("https://vimeo.com/album/2632481"), None);
        assert_eq!(site("https://vimeo.com/watch"), None);
        assert_eq!(site("https://www.dailymotion.com/video/x5kesuj_a-title"), Some(Site::Dailymotion("x5kesuj".into())));
        assert_eq!(site("https://dai.ly/x5kesuj"), Some(Site::Dailymotion("x5kesuj".into())));
        assert_eq!(site("https://geo.dailymotion.com/player.html?video=x5kesuj"), Some(Site::Dailymotion("x5kesuj".into())));
        assert_eq!(site("https://www.dailymotion.com/somebody"), None);
        assert!(is_playlist("https://e.com/a/x.M3U8?t=1") && !is_playlist("https://e.com/?u=x.m3u8"));
    }

    const MASTER: &str = r#"#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="snd",NAME="Commentary, long",URI="c.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="snd",NAME="Main",DEFAULT=YES,URI="../s.m3u8?x=1"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="in",NAME="In the picture",DEFAULT=YES
#EXT-X-STREAM-INF:BANDWIDTH=60000,CODECS="mp4a.40.2",AUDIO="snd"
sound.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2000,CODECS="avc1.64001f,mp4a.40.2",RESOLUTION=1280x720,AUDIO="in"
720.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=6000,CODECS="avc1.640028,mp4a.40.2",RESOLUTION=1080x1920,AUDIO="snd"

/v/1080.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=9000,CODECS="avc1.640028,ac-3",RESOLUTION=1920x1080,AUDIO="snd"
ac3.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=9000,CODECS="hvc1.2.4.L150,mp4a.40.2",RESOLUTION=3840x2160,AUDIO="snd"
2160.m3u8
"#;

    #[test]
    fn picks_the_size_and_its_sound() {
        let pick = |prefs| choose(MASTER, &base(), prefs).unwrap().0;
        let usual = VideoPrefs::default();
        assert_eq!(pick(usual), ["https://v.example/v/1080.m3u8", "https://v.example/a/s.m3u8?x=1"]);
        assert_eq!(pick(VideoPrefs { max_height: Some(720), ..usual }), ["https://v.example/a/b/720.m3u8"]);
        // Nothing that small: the smallest there is.
        assert_eq!(pick(VideoPrefs { max_height: Some(100), ..usual }), ["https://v.example/a/b/720.m3u8"]);
        assert_eq!(pick(VideoPrefs { av1: true, ..usual })[0], "https://v.example/a/b/2160.m3u8");
        assert!(is_master(MASTER));
        assert!(choose("#EXTM3U\n", &base(), usual).is_err());
    }

    #[test]
    fn reads_pieces_with_headers_and_ranges() {
        let list = "#EXTM3U\n#EXT-X-MAP:URI=\"m.mp4\",BYTERANGE=\"700@0\"\n#EXTINF:6.0,\n#EXT-X-BYTERANGE:300@700\nm.mp4\n#EXTINF:5.5,title\n#EXT-X-BYTERANGE:200\nm.mp4\n#EXT-X-DISCONTINUITY\n#EXTINF:4,\nhttps://o.example/n.mp4\n#EXT-X-ENDLIST\n";
        let found = pieces(list, &base()).unwrap();
        assert_eq!(found.iter().map(|p| (p.from, p.len, p.secs, p.cut, p.header)).collect::<Vec<_>>(), [(0, Some(700), 0.0, false, true), (700, Some(300), 6.0, false, false), (1000, Some(200), 5.5, false, false), (0, None, 4.0, true, false)]);
        assert_eq!(found[0].url, "https://v.example/a/b/m.mp4");
        // Ranges that follow each other in one file are fetched as one stretch.
        let stream = Stream { name: "n".into(), sharp: (720, 1), groups: vec![found] };
        let sizes = HashMap::from([("https://v.example/a/b/m.mp4".to_string(), 5000), ("https://o.example/n.mp4".to_string(), 40)]);
        let layout = Layout::new(&stream, &sizes, VideoPrefs::default()).unwrap();
        assert_eq!(layout.stretches, [Stretch { start: 0, len: 1200, from: 0, whole: 5000, entire: false, piece: (0, 0) }, Stretch { start: 1200, len: 40, from: 0, whole: 40, entire: true, piece: (0, 3) }]);
        assert_eq!(layout.cuts(500), [0, 500, 1000]);
        assert_eq!(layout.total, 1240);
        // The mark goes by the pieces, not by their addresses.
        let mut moved = stream.clone();
        moved.groups[0].iter_mut().for_each(|p| p.url = p.url.replace("example", "test"));
        assert!(stream.same(&moved));
        assert!(!stream.same(&Stream { sharp: (480, 1), ..stream.clone() }));
        let sizes = sizes.into_iter().map(|(k, v)| (k.replace("example", "test"), v)).collect();
        assert_eq!(Layout::new(&moved, &sizes, VideoPrefs::default()).unwrap().mark(), layout.mark());
        assert!(Layout::new(&stream, &HashMap::from([("https://v.example/a/b/m.mp4".to_string(), 900), ("https://o.example/n.mp4".to_string(), 40)]), VideoPrefs::default()).is_err());
    }

    #[test]
    fn blocks_never_start_inside_a_piece() {
        let piece = |n: usize| Piece { url: format!("https://e.com/{n}"), from: 0, len: None, secs: 6.0, cut: false, header: false };
        let lens = [10u64, 60, 50, 30, 900, 5, 5];
        let stream = Stream { name: "n".into(), sharp: (0, 0), groups: vec![(0..5).map(piece).collect(), (5..7).map(piece).collect()] };
        let layout = Layout::new(&stream, &lens.iter().enumerate().map(|(n, len)| (format!("https://e.com/{n}"), *len)).collect(), VideoPrefs::default()).unwrap();
        assert_eq!(layout.cuts(100), [0, 120, 150, 1050]);
    }

    #[test]
    fn refuses_live_and_locked_streams() {
        let why = |list: &str| pieces(list, &base()).unwrap_err();
        assert_eq!(why("#EXTM3U\n#EXTINF:6,\na.ts\n"), LIVE);
        assert_eq!(why("#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n#EXTINF:6,\na.ts\n#EXT-X-ENDLIST"), LOCKED);
        assert_eq!(why("#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://x\",KEYFORMAT=\"com.apple.streamingkeydelivery\"\n#EXTINF:6,\na.ts\n#EXT-X-ENDLIST"), PROTECTED);
        assert!(pieces("#EXTM3U\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:6,\na.ts\n#EXT-X-ENDLIST", &base()).is_ok());
        assert!(pieces("#EXTM3U\n#EXT-X-ENDLIST", &base()).is_err());
    }

    #[test]
    fn reads_what_the_players_are_told() {
        let usual = VideoPrefs::default();
        let link = |f: Found| match f { Found::Pieces(s) => (s.groups[0][0].url.clone(), s.name), Found::Whole(u, n) => (format!("whole {u}"), n) };
        let mut answer = json!({"video": {"title": "A film"}, "request": {"files": {"hls": {"default_cdn": "b", "cdns": {"a": {"avc_url": "https://a/"}, "b": {"avc_url": "https://b/", "url": "https://b/all"}}}, "progressive": []}}});
        assert_eq!(link(vimeo(200, &answer, "7", usual).unwrap()), ("https://b/".into(), "A film [7]".into()));
        assert_eq!(link(vimeo(200, &answer, "7", VideoPrefs { av1: true, ..usual }).unwrap()).0, "https://b/all");
        answer["request"]["drm"] = json!({"cdms": {}});
        assert_eq!(vimeo(200, &answer, "7", usual).unwrap_err(), PROTECTED);
        answer["request"]["files"]["progressive"] = json!([{"url": "https://p/360", "width": 640, "height": 360}, {"url": "https://p/720", "width": 1280, "height": 720}]);
        assert_eq!(link(vimeo(200, &answer, "7", usual).unwrap()).0, "whole https://p/720");
        assert!(vimeo(403, &Value::Null, "7", usual).unwrap_err().contains("private"));

        let answer = json!({"title": "Clip", "mode": "vod", "qualities": {"auto": [{"type": "application/x-mpegURL", "url": "https://d/x.m3u8"}]}});
        assert_eq!(dailymotion(&answer, "x1").unwrap(), ("https://d/x.m3u8".into(), "Clip [x1]".into()));
        assert_eq!(dailymotion(&json!({"error": {"title": "Content deleted."}}), "x1").unwrap_err(), "Dailymotion: Content deleted");
        assert_eq!(dailymotion(&json!({"mode": "live", "qualities": {}}), "x1").unwrap_err(), LIVE);
    }

    #[test]
    fn names_a_playlist_by_what_is_its_own() {
        let name = |u: &str| name_of(&url::Url::parse(u).unwrap());
        assert_eq!(name("https://e.com/films/My%20film.m3u8"), "My film");
        assert_eq!(name("https://e.com/films/bikes/master.m3u8"), "bikes");
        assert_eq!(name("https://e.com/index.m3u8"), "e.com");
    }

    #[test]
    fn the_clock_runs_through_jumps_and_starting_over() {
        let piece = |cut| Laid { start: 0, len: 1, secs: 10.0, cut, header: false };
        const FULL: u64 = 1 << 33;
        assert_eq!(apart(5, FULL - 5), 10);
        assert_eq!(apart(FULL - 5, 5), -10);
        let mut clock = Clock::default();
        clock.piece(FULL - 450_000, &piece(false));
        let zero = clock.at(FULL - 450_000);
        assert_eq!(clock.at(0) - zero, 450_000);
        // Starts over half way through; the piece is really a bit longer than the playlist says.
        clock.piece(450_900, &piece(false));
        assert_eq!(clock.at(450_900) - zero, 900_900);
        // A clock set anew goes on where the last piece ended.
        clock.piece(123, &piece(true));
        assert_eq!(clock.at(123 + 90) - zero, 1_800_900 + 90);
    }

    #[test]
    fn parts_h264_and_reads_its_size() {
        assert_eq!(units(&[0, 0, 0, 1, 9, 0xf0, 0, 0, 1, 0x65, 1, 2, 0, 0, 0, 1, 0x41, 7]), [&[9u8, 0xf0][..], &[0x65, 1, 2], &[0x41, 7]]);
        // From real files: 1280x720 High, and 1920x1080 High (which is 1088 with 8 lines cut).
        let hd = [0x67, 0x64, 0x00, 0x1f, 0xac, 0xd9, 0x40, 0x50, 0x05, 0xbb, 0x01, 0x10, 0x00, 0x00, 0x03, 0x00, 0x10, 0x00, 0x00, 0x03, 0x03, 0xc0, 0xf1, 0x83, 0x19, 0x60];
        assert_eq!(picture_size(&hd), Some((1280, 720)));
        assert_eq!(deep(&hd), Some((1, 0, 0)));
        let full = [0x67, 0x64, 0x00, 0x28, 0xac, 0xd9, 0x40, 0x78, 0x02, 0x27, 0xe5, 0xc0, 0x44, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0xf0, 0x3c, 0x60, 0xc6, 0x58];
        assert_eq!(picture_size(&full), Some((1920, 1080)));
        assert_eq!(picture_size(&[0x67, 0x64]), None);
    }

    #[test]
    fn frames_are_found_wherever_the_runs_stop() {
        let sps: &[u8] = &[0, 0, 1, 0x67, 0x64, 0x00, 0x1f, 0xac, 0xd9, 0x40, 0x50, 0x05, 0xbb, 0x01, 0x10, 0x00, 0x00, 0x03, 0x00, 0x10, 0x00, 0x00, 0x03, 0x03, 0xc0, 0xf1, 0x83, 0x19, 0x60, 0, 0, 1, 0x68, 1];
        let mark: &[u8] = &[0, 0, 0, 1, 9, 0xf0];
        let stream = [mark, sps, &[0, 0, 1, 0x65, 0x88, 1, 2, 3], mark, &[0, 0, 1, 0x41, 0x9a, 4, 0, 0, 1, 0x41, 0x1a, 5], mark, &[0, 0, 1, 0x41, 0x9a, 6, 7]].concat();
        let second = mark.len() + sps.len() + 8;
        // Cut in front of the second frame, inside its mark, and well past it.
        for cut in [second, second + 2, second + 3] {
            let dir = tempfile::tempdir().unwrap();
            let mut spool = Spool::new(&dir.path().join("s")).unwrap();
            let mut picture = Picture::default();
            picture.put(Some((3000, 0)), &stream[..cut], &mut spool).unwrap();
            picture.put(Some((6000, 3000)), &stream[cut..], &mut spool).unwrap();
            let (track, start) = picture.finish(&mut spool).unwrap().unwrap();
            assert_eq!(track.samples.iter().map(|s| (s.size, s.duration, s.sync)).collect::<Vec<_>>(), [(9, 3000, true), (14, 3000, false), (8, 3000, false)]);
            assert_eq!(start, 3000.0 / 90_000.0);
        }
    }

    fn adts(size: usize) -> Vec<u8> {
        let whole = size + 7;
        let mut b = vec![0xff, 0xf1, 1 << 6 | 4 << 2, 2 << 6 | (whole >> 11) as u8, (whole >> 3) as u8, (whole << 5) as u8 | 0x1f, 0xfc];
        b.extend(vec![0x21; size]);
        b
    }

    #[test]
    fn sound_is_cut_at_its_frames() {
        let dir = tempfile::tempdir().unwrap();
        let mut spool = Spool::new(&dir.path().join("s")).unwrap();
        let mut sound = Sound::default();
        let run = [adts(100), adts(50), adts(60)].concat();
        // The third frame's end comes with the next run, whose time is that of the frame after it.
        sound.put(Some(9000), &run[..190], &mut spool).unwrap();
        assert_eq!(sound.samples.len(), 2);
        sound.put(Some(9000 + 3 * 1024 * 90_000 / 44_100), &[&run[190..], &adts(10)[..]].concat(), &mut spool).unwrap();
        assert_eq!(sound.samples.iter().map(|s| (s.at, s.size, s.duration)).collect::<Vec<_>>(), [(0, 100, 1024), (100, 50, 1024), (150, 60, 1024), (210, 10, 1024)]);
        // A second of nothing is kept as time, not dropped.
        sound.put(Some(9000 + 4 * 1024 * 90_000 / 44_100 + 90_000), &adts(5), &mut spool).unwrap();
        assert!((sound.samples[3].duration as i64 - 1024 - 44_100).abs() < 4);
        // Sound that was there already is left out.
        sound.put(Some(9000), &adts(5), &mut spool).unwrap();
        assert_eq!(sound.samples.len(), 5);
        let (track, start) = sound.finish(&spool).unwrap();
        assert!(track.is_sound() && track.timescale == 44_100 && start == 0.1);
    }

    #[test]
    fn bare_sound_gives_its_time() {
        let mut tag = b"ID3\x04\0\0\0\0\0\x3f".to_vec();
        tag.extend(b"PRIV\0\0\0\x35\0\0com.apple.streaming.transportStreamTimestamp\0");
        tag.extend(900_000u64.to_be_bytes());
        tag.extend([0xff, 0xf1]);
        assert_eq!(tagged(&tag), (Some(900_000), &[0xff, 0xf1][..]));
        assert_eq!(tagged(&[0xff, 0xf1]), (None, &[0xff, 0xf1][..]));
    }

    #[test]
    fn broken_data_is_refused_not_trusted() {
        let mut state = 7u32;
        for len in 0..600 {
            let junk: Vec<u8> = (0..len).map(|_| { state = state.wrapping_mul(1664525).wrapping_add(1013904223); (state >> 24) as u8 }).collect();
            let _ = (picture_size(&junk), deep(&junk), units(&junk), tagged(&junk), pes(&junk), table(&junk, 2), streams(&junk), program(&junk), packet(&junk), first_time(&junk), ts_start(&junk));
        }
    }
}
