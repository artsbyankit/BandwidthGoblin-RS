//! Reads a YouTube link: the video's title and the addresses of its video and audio streams.
//!
//! The method follows yt-dlp's YouTube extractor (<https://github.com/yt-dlp/yt-dlp>, Unlicense):
//! ask YouTube's own player service the way one of its apps does, with a client whose answers
//! carry plain addresses, so nothing has to be deciphered. No other program is run.
//! YouTube changes this service now and then; the client's details are kept together in
//! `CLIENT` so that an update is a change in one place.

use serde_json::{json, Value};
use std::time::Duration;

/// The app YouTube is asked as. From yt-dlp's client table (`visionos`).
struct Client {
    name: &'static str,
    version: &'static str,
    /// The number YouTube knows the client by.
    id: &'static str,
    user_agent: &'static str,
    make: &'static str,
    model: &'static str,
    os: &'static str,
    os_version: &'static str,
}

const CLIENT: Client = Client {
    name: "VISIONOS",
    version: "1.02",
    id: "101",
    user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
    make: "Apple",
    model: "RealityDevice17,1",
    os: "visionOS",
    os_version: "26.5.23O471",
};

const PATIENCE: Duration = Duration::from_secs(20);

/// The file a video's sound is saved as.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SoundFormat {
    /// The sound exactly as the site has it: nothing is lost, and the file is the smallest.
    #[default]
    M4a,
    /// Encoded again at 320 kbit/s, the most MP3 allows.
    Mp3,
    /// Decoded and not packed again: nothing more is lost, about 10 MB a minute.
    Wav,
}

impl SoundFormat {
    pub fn ext(self) -> &'static str {
        match self {
            SoundFormat::M4a => "m4a",
            SoundFormat::Mp3 => "mp3",
            SoundFormat::Wav => "wav",
        }
    }
}

/// What the user wants of a video.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VideoPrefs {
    /// No taller than this, in lines (1080, 720…); `None` is the best there is.
    pub max_height: Option<u32>,
    /// AV1 where offered: smaller files and the only way above 1080p, but older players
    /// can't show it. Off: H.264, which plays everywhere.
    pub av1: bool,
    /// Subtitles built into the video file, where the video has any.
    #[serde(default = "yes")]
    pub subtitles: bool,
    /// Only the sound, as an M4A file (AAC, as YouTube made it: nothing is re-encoded).
    #[serde(default)]
    pub audio_only: bool,
    /// With `audio_only`: the kind of file to make.
    #[serde(default)]
    pub sound: SoundFormat,
}

fn yes() -> bool {
    true
}

impl Default for VideoPrefs {
    fn default() -> Self {
        Self { max_height: None, av1: false, subtitles: true, audio_only: false, sound: SoundFormat::M4a }
    }
}

/// One subtitle track on offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caption {
    /// Where its lines can be fetched (YouTube's "json3" form).
    pub url: String,
    /// Its language, as YouTube writes it ("en", "pt-BR").
    pub lang: String,
    /// What a player should call it ("English", "German (auto-generated)").
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct Stream {
    pub itag: u64,
    pub url: String,
    pub bytes: u64,
    pub height: u32,
}

#[derive(Debug, Clone)]
pub struct Video {
    pub id: String,
    pub title: String,
    pub video: Stream,
    pub audio: Stream,
    /// The subtitle tracks worth having (see `captions`).
    pub captions: Vec<Caption>,
}

/// The video's id, if `url` is a link to one YouTube video.
pub fn video_id(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").or_else(|| host.strip_prefix("m.")).or_else(|| host.strip_prefix("music.")).unwrap_or(&host);
    let mut parts = parsed.path_segments()?;
    let id = match host {
        "youtu.be" => parts.next()?.to_string(),
        "youtube.com" | "youtube-nocookie.com" => match parts.next()? {
            "watch" => parsed.query_pairs().find(|(k, _)| k == "v")?.1.into_owned(),
            "shorts" | "live" | "embed" | "v" => parts.next()?.to_string(),
            _ => return None,
        },
        _ => return None,
    };
    (id.len() == 11 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')).then_some(id)
}

/// A link to some other site's video page, which this app can't read yet.
pub fn other_video_site(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else { return false };
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let host = host.trim_start_matches("www.").trim_start_matches("m.");
    matches!(host, "youtube.com" | "youtu.be" | "music.youtube.com" | "vimeo.com" | "twitch.tv" | "tiktok.com" | "dailymotion.com")
}

fn request(client: &reqwest::Client, service: &str) -> reqwest::RequestBuilder {
    client
        .post(format!("https://www.youtube.com/youtubei/v1/{service}?prettyPrint=false"))
        .timeout(PATIENCE)
        .header(reqwest::header::USER_AGENT, CLIENT.user_agent)
        .header("X-YouTube-Client-Name", CLIENT.id)
        .header("X-YouTube-Client-Version", CLIENT.version)
        .header(reqwest::header::ORIGIN, "https://www.youtube.com")
}

async fn answer(request: reqwest::RequestBuilder) -> Result<Value, String> {
    use crate::net::Patiently;
    let response = request.patiently().await.map_err(|e| format!("YouTube couldn't be reached: {}", crate::probe::describe(&e)))?;
    if crate::net::busy(response.status()) {
        return Err(crate::net::busy_message("YouTube"));
    }
    if !response.status().is_success() {
        return Err(format!("YouTube turned the request down ({})", response.status().as_u16()));
    }
    response.json().await.map_err(|_| "YouTube's answer couldn't be read".to_string())
}

/// Asks YouTube, through `client` (so through that network), what `id` is and where its
/// streams are. The addresses are good for a few hours and for that network's address.
pub async fn resolve(client: &reqwest::Client, id: &str, prefs: VideoPrefs) -> Result<Video, String> {
    // YouTube answers only a visitor it has handed a token to.
    let context = |visitor: Option<&str>| {
        let mut c = json!({
            "clientName": CLIENT.name, "clientVersion": CLIENT.version, "deviceMake": CLIENT.make, "deviceModel": CLIENT.model,
            "osName": CLIENT.os, "osVersion": CLIENT.os_version, "userAgent": CLIENT.user_agent, "hl": "en",
        });
        if let Some(visitor) = visitor {
            c["visitorData"] = json!(visitor);
        }
        json!({ "client": c })
    };
    let hello = answer(request(client, "visitor_id").json(&json!({ "context": context(None) }))).await?;
    let visitor = hello["responseContext"]["visitorData"].as_str().ok_or("YouTube's answer couldn't be read")?.to_string();
    let player = answer(request(client, "player").header("X-Goog-Visitor-Id", &visitor).json(&json!({
        "context": context(Some(&visitor)),
        "videoId": id,
        "playbackContext": { "contentPlaybackContext": { "html5Preference": "HTML5_PREF_WANTS" } },
        "contentCheckOk": true,
        "racyCheckOk": true,
    })))
    .await?;
    pick(&player, id, prefs)
}

/// Chooses the streams out of the player service's answer.
pub fn pick(player: &Value, id: &str, prefs: VideoPrefs) -> Result<Video, String> {
    let status = &player["playabilityStatus"];
    if status["status"].as_str() != Some("OK") {
        let reason = status["reason"].as_str().unwrap_or("this video can't be played");
        return Err(if reason.contains("Sign in") {
            "YouTube wants a sign-in for this video (age-restricted, private, or too many requests from this network)".to_string()
        } else {
            format!("YouTube: {reason}")
        });
    }
    let empty = Vec::new();
    let formats = player["streamingData"]["adaptiveFormats"].as_array().unwrap_or(&empty);
    // Only streams with a plain address and a known size, in a wrapping the joiner reads:
    // MP4, and for the picture also WebM with VP9. Opus sound (WebM) is left alone.
    let usable = |f: &&Value, kind: &str| {
        f["mimeType"].as_str().is_some_and(|m| m.starts_with(kind)) && f["url"].is_string() && bytes(f).is_some() && f["isDrc"].as_bool() != Some(true)
    };
    let codec = |f: &Value| f["mimeType"].as_str().and_then(|m| m.split("codecs=\"").nth(1)).unwrap_or("").to_string();
    let number = |f: &Value, key: &str| f[key].as_u64().unwrap_or(0);

    let cap = prefs.max_height.unwrap_or(u32::MAX) as u64;
    // VP9 is how YouTube keeps sizes above 1080p of videos that have no AV1 copy; like AV1 it
    // needs a recent player, so it goes with the same choice.
    let vp9 = |f: &Value| codec(f).starts_with("vp9") || codec(f).starts_with("vp09");
    // HDR copies look washed out on ordinary screens: taken only when there is nothing else.
    let hdr = |f: &Value| f["qualityLabel"].as_str().is_some_and(|l| l.contains("HDR")) || codec(f).starts_with("vp9.2") || codec(f).starts_with("vp09.02");
    let mut pictures: Vec<&Value> = formats.iter().filter(|f| usable(f, "video/mp4") || (prefs.av1 && usable(f, "video/webm") && vp9(f))).collect();
    // Within the height asked for where there is one; otherwise the smallest on offer.
    if pictures.iter().any(|f| number(f, "height") <= cap) {
        pictures.retain(|f| number(f, "height") <= cap);
    } else if let Some(least) = pictures.iter().map(|f| number(f, "height")).min() {
        pictures.retain(|f| number(f, "height") == least);
    }
    // H.264 plays everywhere; without AV1 allowed, it is used whenever the video has it.
    if !prefs.av1 && pictures.iter().any(|f| codec(f).starts_with("avc1")) {
        pictures.retain(|f| codec(f).starts_with("avc1"));
    }
    let picture = pictures
        .into_iter()
        .max_by_key(|f| (number(f, "height"), !hdr(f), number(f, "fps"), prefs.av1 == codec(f).starts_with("av01"), vp9(f), number(f, "bitrate")))
        .ok_or("YouTube offered no video stream this app can use")?;
    let sound = formats
        .iter()
        .filter(|f| usable(f, "audio/mp4"))
        // The original language before dubbed tracks, then the fullest.
        .max_by_key(|f| (f["audioTrack"].is_null() || f["audioTrack"]["audioIsDefault"].as_bool() == Some(true), number(f, "bitrate")))
        .ok_or("YouTube offered no audio stream this app can use")?;
    let stream = |f: &Value| Stream {
        itag: number(f, "itag"),
        url: f["url"].as_str().unwrap_or_default().to_string(),
        bytes: bytes(f).unwrap_or(0),
        height: number(f, "height") as u32,
    };
    Ok(Video {
        id: id.to_string(),
        title: player["videoDetails"]["title"].as_str().unwrap_or("YouTube video").to_string(),
        video: stream(picture),
        audio: stream(sound),
        captions: if prefs.subtitles && !prefs.audio_only { captions(player) } else { Vec::new() },
    })
}

/// Every subtitle track the uploader made, plus YouTube's automatic captions in the video's own
/// language, plus English translated by YouTube when there is no English track. Not the 100+
/// languages YouTube can machine-translate into. (The Beta's rule.)
pub fn captions(player: &Value) -> Vec<Caption> {
    let empty = Vec::new();
    let offered = player["captions"]["playerCaptionsTracklistRenderer"]["captionTracks"].as_array().unwrap_or(&empty);
    let base = |lang: &str| lang.split('-').next().unwrap_or(lang).to_ascii_lowercase();
    let label = |t: &Value| t["name"]["runs"][0]["text"].as_str().or_else(|| t["name"]["simpleText"].as_str()).unwrap_or("").to_string();
    let address = |t: &Value| t["baseUrl"].as_str().filter(|u| u.starts_with("https://")).map(|u| format!("{u}&fmt=json3"));
    let auto = |t: &&Value| t["kind"].as_str() == Some("asr");
    let mut tracks = Vec::new();
    for t in offered.iter().filter(|t| !auto(t)) {
        if let (Some(url), Some(lang)) = (address(t), t["languageCode"].as_str()) {
            let name = label(t);
            tracks.push(Caption { url, lang: lang.to_string(), name: if name.is_empty() { lang.to_string() } else { name } });
        }
    }
    let covered = |tracks: &[Caption], lang: &str| tracks.iter().any(|t| base(&t.lang) == lang);
    let spoken = offered.iter().find(auto);
    if let Some(t) = spoken {
        if let (Some(url), Some(lang)) = (address(t), t["languageCode"].as_str()) {
            if !covered(&tracks, &base(lang)) {
                let name = label(t);
                let plain = name.split(" (").next().unwrap_or(lang);
                tracks.push(Caption { url, lang: lang.to_string(), name: format!("{} (auto-generated)", if plain.is_empty() { lang } else { plain }) });
            }
        }
    }
    if !covered(&tracks, "en") {
        let source = spoken.or_else(|| offered.iter().find(|t| t["isTranslatable"].as_bool() == Some(true)));
        if let Some(url) = source.filter(|t| t["isTranslatable"].as_bool() == Some(true)).and_then(address) {
            tracks.push(Caption { url: format!("{url}&tlang=en"), lang: "en".to_string(), name: "English (auto-translated)".to_string() });
        }
    }
    tracks
}

/// The lines of YouTube's "json3" captions: (start, end, text), in thousandths of a second.
pub fn caption_lines(json3: &Value) -> Vec<(u64, u64, String)> {
    let empty = Vec::new();
    let mut lines: Vec<(u64, u64, String)> = Vec::new();
    for event in json3["events"].as_array().unwrap_or(&empty) {
        let Some(parts) = event["segs"].as_array() else { continue };
        let text: String = parts.iter().filter_map(|s| s["utf8"].as_str()).collect();
        let text = text.trim().to_string();
        let start = event["tStartMs"].as_u64().unwrap_or(0);
        let length = event["dDurationMs"].as_u64().unwrap_or(0);
        if text.is_empty() || length == 0 {
            continue;
        }
        lines.push((start, start + length, text));
    }
    lines.sort_by_key(|l| l.0);
    // Automatic captions overlap (each line stays while the next arrives): one line at a time.
    for i in 1..lines.len() {
        let next = lines[i].0;
        if lines[i - 1].1 > next {
            lines[i - 1].1 = next;
        }
    }
    lines.retain(|l| l.1 > l.0);
    lines
}

/// Fetches what it can of the video's subtitle tracks; a track that won't come is left out.
pub async fn fetch_captions(client: &reqwest::Client, video: &Video) -> Vec<crate::mux::Text> {
    let mut texts = Vec::new();
    for caption in &video.captions {
        let Ok(response) = client.get(&caption.url).timeout(PATIENCE).header(reqwest::header::USER_AGENT, CLIENT.user_agent).send().await else { continue };
        let Ok(body) = response.json::<Value>().await else { continue };
        let lines = caption_lines(&body);
        if !lines.is_empty() {
            texts.push(crate::mux::Text { lang: caption.lang.clone(), name: caption.name.clone(), lines });
        }
    }
    texts
}

fn bytes(format: &Value) -> Option<u64> {
    format["contentLength"].as_str().and_then(|v| v.parse().ok()).filter(|n| *n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_id_in_every_kind_of_link() {
        for link in [
            "https://www.youtube.com/watch?v=jNQXAC9IVRw",
            "https://youtu.be/jNQXAC9IVRw?si=abc",
            "https://m.youtube.com/watch?t=3&v=jNQXAC9IVRw",
            "https://www.youtube.com/shorts/jNQXAC9IVRw",
            "https://music.youtube.com/watch?v=jNQXAC9IVRw&list=x",
            "https://www.youtube.com/embed/jNQXAC9IVRw",
        ] {
            assert_eq!(video_id(link).as_deref(), Some("jNQXAC9IVRw"), "{link}");
        }
        for link in ["https://www.youtube.com/@channel", "https://www.youtube.com/playlist?list=PL1", "https://example.com/watch?v=jNQXAC9IVRw", "https://youtu.be/short"] {
            assert_eq!(video_id(link), None, "{link}");
        }
    }

    fn answer() -> Value {
        let f = |itag: u64, mime: &str, height: u64, bitrate: u64| json!({"itag": itag, "mimeType": mime, "height": height, "fps": 30, "bitrate": bitrate, "contentLength": "1000", "url": format!("https://x/{itag}")});
        json!({
            "playabilityStatus": {"status": "OK"},
            "videoDetails": {"title": "A / title"},
            "streamingData": {"adaptiveFormats": [
                f(401, "video/mp4; codecs=\"av01.0.13M.08\"", 2160, 9000),
                f(299, "video/mp4; codecs=\"avc1.64002A\"", 1080, 5000),
                f(399, "video/mp4; codecs=\"av01.0.09M.08\"", 1080, 3000),
                f(298, "video/mp4; codecs=\"avc1.4D4020\"", 720, 2500),
                f(248, "video/webm; codecs=\"vp9\"", 1080, 2800),
                f(139, "audio/mp4; codecs=\"mp4a.40.5\"", 0, 48),
                f(140, "audio/mp4; codecs=\"mp4a.40.2\"", 0, 128),
                f(251, "audio/webm; codecs=\"opus\"", 0, 160),
            ]}
        })
    }

    #[test]
    fn picks_by_what_was_asked() {
        let chosen = |max_height, av1| {
            let v = pick(&answer(), "x", VideoPrefs { max_height, av1, ..Default::default() }).unwrap();
            (v.video.itag, v.audio.itag)
        };
        assert_eq!(chosen(None, false), (299, 140));
        assert_eq!(chosen(None, true), (401, 140));
        assert_eq!(chosen(Some(1080), true), (399, 140));
        assert_eq!(chosen(Some(720), false), (298, 140));
        assert_eq!(chosen(Some(144), false), (298, 140));
    }

    #[test]
    fn goes_above_1080p_with_vp9_when_that_is_all_there_is() {
        let f = |itag: u64, mime: &str, height: u64, label: &str| json!({"itag": itag, "mimeType": mime, "height": height, "fps": 60, "bitrate": 9000, "qualityLabel": label, "contentLength": "1000", "url": format!("https://x/{itag}")});
        let player = json!({ "playabilityStatus": {"status": "OK"}, "streamingData": {"adaptiveFormats": [
            f(315, "video/webm; codecs=\"vp9\"", 2160, "2160p60"),
            f(337, "video/webm; codecs=\"vp9.2\"", 2160, "2160p60 HDR"),
            f(701, "video/mp4; codecs=\"av01.0.13M.10.0.110.09.16.09.0\"", 2160, "2160p60 HDR"),
            f(299, "video/mp4; codecs=\"avc1.64002A\"", 1080, "1080p60"),
            f(303, "video/webm; codecs=\"vp9\"", 1080, "1080p60"),
            f(140, "audio/mp4; codecs=\"mp4a.40.2\"", 0, ""),
        ]}});
        let chosen = |max_height, av1| pick(&player, "x", VideoPrefs { max_height, av1, ..Default::default() }).unwrap().video.itag;
        // The ordinary-colour 4K copy, before the HDR ones.
        assert_eq!(chosen(None, true), 315);
        // H.264 stays the choice where nothing sharper was asked for.
        assert_eq!(chosen(None, false), 299);
        assert_eq!(chosen(Some(1080), true), 303);
    }

    #[test]
    fn keeps_the_subtitles_worth_having() {
        let track = |lang: &str, name: &str, kind: Option<&str>| json!({ "baseUrl": format!("https://y/tt?lang={lang}"), "languageCode": lang, "name": { "runs": [{ "text": name }] }, "kind": kind, "isTranslatable": true });
        // The uploader's German, and automatic captions for the spoken Spanish: English is added, translated.
        let player = json!({ "captions": { "playerCaptionsTracklistRenderer": { "captionTracks": [track("de", "German", None), track("es", "Spanish (auto-generated)", Some("asr"))] } } });
        let got = captions(&player);
        assert_eq!(got.iter().map(|c| (c.lang.as_str(), c.name.as_str())).collect::<Vec<_>>(), [("de", "German"), ("es", "Spanish (auto-generated)"), ("en", "English (auto-translated)")]);
        assert_eq!(got[2].url, "https://y/tt?lang=es&fmt=json3&tlang=en");
        // An uploader's English leaves the automatic English out.
        let player = json!({ "captions": { "playerCaptionsTracklistRenderer": { "captionTracks": [track("en", "English", None), track("en", "English (auto-generated)", Some("asr"))] } } });
        assert_eq!(captions(&player).len(), 1);
        assert!(captions(&json!({})).is_empty());
    }

    #[test]
    fn reads_caption_lines_one_at_a_time() {
        let body = json!({ "events": [
            { "tStartMs": 0, "dDurationMs": 500 },
            { "tStartMs": 1000, "dDurationMs": 3000, "segs": [{ "utf8": "Hello " }, { "utf8": "there" }] },
            { "tStartMs": 2000, "dDurationMs": 10, "segs": [{ "utf8": "\n" }] },
            { "tStartMs": 3000, "dDurationMs": 2000, "segs": [{ "utf8": "Again" }] },
        ] });
        assert_eq!(caption_lines(&body), vec![(1000, 3000, "Hello there".to_string()), (3000, 5000, "Again".to_string())]);
    }

    #[test]
    fn says_why_a_video_cannot_be_had() {
        let refused = json!({"playabilityStatus": {"status": "LOGIN_REQUIRED", "reason": "Sign in to confirm your age"}});
        assert!(pick(&refused, "x", VideoPrefs::default()).unwrap_err().contains("sign-in"));
    }
}
