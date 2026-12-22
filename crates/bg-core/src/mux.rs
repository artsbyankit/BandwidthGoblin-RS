//! Joins a video track and an audio track into one ordinary MP4, without re-encoding.
//!
//! YouTube serves each track as its own fragmented MP4 (`moov`, then `moof`/`mdat` pairs).
//! This reads the sample tables out of the fragments and writes one file with the samples
//! interleaved and a single index (`moov`) at the front, so it plays while still copying to a
//! slow disk or over a network. The samples themselves are copied byte for byte.
//!
//! Written for this app from the ISO base media file format (ISO/IEC 14496-12); it does what
//! `ffmpeg -c copy` does for these two inputs, and nothing more.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

#[cfg(unix)]
pub(crate) fn read_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buf, offset)
}

#[cfg(windows)]
pub(crate) fn read_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = file.seek_read(buf, offset)?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buf = &mut buf[n..];
        offset += n as u64;
    }
    Ok(())
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4).map(|v| u32::from_be_bytes([v[0], v[1], v[2], v[3]]))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    b.get(at..at + 8).map(|v| u64::from_be_bytes(v.try_into().expect("eight bytes")))
}

/// The boxes directly inside `b`: (type, body, the whole box).
fn boxes(b: &[u8]) -> Vec<([u8; 4], &[u8], &[u8])> {
    let mut found = Vec::new();
    let mut at = 0;
    while at + 8 <= b.len() {
        let mut size = u32_at(b, at).unwrap_or(0) as u64;
        let mut head = 8;
        if size == 1 {
            let Some(large) = u64_at(b, at + 8) else { break };
            size = large;
            head = 16;
        } else if size == 0 {
            size = (b.len() - at) as u64;
        }
        if size < head as u64 || size > (b.len() - at) as u64 {
            break;
        }
        let end = at + size as usize;
        found.push(([b[at + 4], b[at + 5], b[at + 6], b[at + 7]], &b[at + head..end], &b[at..end]));
        at = end;
    }
    found
}

fn find<'a>(b: &'a [u8], kind: &[u8; 4]) -> Option<(&'a [u8], &'a [u8])> {
    boxes(b).into_iter().find(|(t, _, _)| t == kind).map(|(_, body, whole)| (body, whole))
}

#[derive(Clone, Copy)]
pub(crate) struct Sample {
    /// Where its bytes are in the source file.
    pub(crate) at: u64,
    pub(crate) size: u32,
    pub(crate) duration: u32,
    /// Shown this much after it is decoded.
    pub(crate) shift: i32,
    pub(crate) sync: bool,
}

pub(crate) struct Track {
    tkhd: Vec<u8>,
    hdlr: Vec<u8>,
    /// `vmhd` or `smhd`.
    media_header: Vec<u8>,
    dinf: Vec<u8>,
    pub(crate) stsd: Vec<u8>,
    pub(crate) timescale: u32,
    pub(crate) samples: Vec<Sample>,
    /// Where each fragment starts: its first sample, and the time the fragment itself gives.
    pub(crate) times: Vec<(usize, u64)>,
    /// Starts this many thousandths of a second after the movie does.
    pub(crate) delay: u64,
    /// The file its samples lie in, when that isn't the one being joined.
    pub(crate) own: Option<std::sync::Arc<File>>,
    /// A subtitle track: its samples lie in these bytes, not in the source file.
    text: Option<Vec<u8>>,
    /// The language for players' menus, as three letters ("eng"); `None` leaves it unsaid.
    lang: Option<[u8; 3]>,
    /// What players should call it.
    name: Option<String>,
}

/// A subtitle track to build into the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    /// Its language as two letters, with or without a region ("en", "pt-BR").
    pub lang: String,
    pub name: String,
    /// (start, end, text), in thousandths of a second, in order and not overlapping.
    pub lines: Vec<(u64, u64, String)>,
}

/// The three-letter code players' menus go by, for the languages subtitles come in most.
fn three_letters(lang: &str) -> Option<[u8; 3]> {
    const KNOWN: &[(&str, &[u8; 3])] = &[
        ("en", b"eng"), ("es", b"spa"), ("fr", b"fra"), ("de", b"deu"), ("it", b"ita"), ("pt", b"por"), ("ru", b"rus"), ("ja", b"jpn"),
        ("ko", b"kor"), ("zh", b"zho"), ("ar", b"ara"), ("hi", b"hin"), ("bn", b"ben"), ("ur", b"urd"), ("ta", b"tam"), ("te", b"tel"),
        ("mr", b"mar"), ("gu", b"guj"), ("kn", b"kan"), ("ml", b"mal"), ("pa", b"pan"), ("id", b"ind"), ("ms", b"msa"), ("vi", b"vie"),
        ("th", b"tha"), ("tr", b"tur"), ("pl", b"pol"), ("nl", b"nld"), ("sv", b"swe"), ("no", b"nor"), ("da", b"dan"), ("fi", b"fin"),
        ("cs", b"ces"), ("el", b"ell"), ("he", b"heb"), ("iw", b"heb"), ("hu", b"hun"), ("ro", b"ron"), ("uk", b"ukr"), ("fa", b"fas"),
        ("fil", b"fil"), ("bg", b"bul"), ("sr", b"srp"), ("hr", b"hrv"), ("sk", b"slk"), ("ca", b"cat"), ("ne", b"nep"), ("si", b"sin"),
        ("sq", b"sqi"), ("az", b"aze"), ("be", b"bel"), ("bs", b"bos"), ("eo", b"epo"), ("et", b"est"), ("ka", b"kat"), ("is", b"isl"),
        ("lv", b"lav"), ("lt", b"lit"), ("sl", b"slv"), ("uz", b"uzb"), ("mk", b"mkd"), ("hy", b"hye"), ("kk", b"kaz"), ("mn", b"mon"),
        ("my", b"mya"), ("km", b"khm"), ("lo", b"lao"), ("af", b"afr"), ("sw", b"swa"), ("eu", b"eus"), ("gl", b"glg"), ("cy", b"cym"),
    ];
    let base = lang.split('-').next().unwrap_or(lang).to_ascii_lowercase();
    KNOWN.iter().find(|(two, _)| *two == base).map(|(_, three)| **three)
}

/// A subtitle track (3GPP timed text, the kind MP4 players read) of `text`, for a picture
/// `width` by `height`.
fn text_track(text: &Text, width: u32, height: u32) -> Track {
    let mut data = Vec::new();
    let mut samples = Vec::new();
    let mut clock = 0u64;
    let mut push = |data: &mut Vec<u8>, words: &str, length: u64| {
        let words = &words.as_bytes()[..words.len().min(60_000)];
        let at = data.len() as u64;
        data.extend((words.len() as u16).to_be_bytes());
        data.extend(words);
        samples.push(Sample { at, size: words.len() as u32 + 2, duration: length.min(u32::MAX as u64) as u32, shift: 0, sync: true });
    };
    for (start, end, words) in &text.lines {
        if *start < clock || end <= start {
            continue;
        }
        // Nothing is shown between lines: an empty sample fills the time.
        if *start > clock {
            push(&mut data, "", start - clock);
        }
        push(&mut data, words, end - start);
        clock = *end;
    }
    // Track header: in the movie but not switched on (the viewer picks it from the player's
    // menu), in the group of tracks of which one shows at a time.
    let mut tkhd = vec![0u8; 8];
    tkhd.extend(0u32.to_be_bytes());
    tkhd.extend([0u8; 4]);
    tkhd.extend(0u32.to_be_bytes());
    tkhd.extend([0u8; 8]);
    tkhd.extend(0u16.to_be_bytes());
    tkhd.extend(2u16.to_be_bytes());
    tkhd.extend([0u8; 4]);
    for cell in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        tkhd.extend(cell.to_be_bytes());
    }
    tkhd.extend((width << 16).to_be_bytes());
    tkhd.extend((height << 16).to_be_bytes());
    let mut hdlr = vec![0u8; 4];
    hdlr.extend(b"sbtl");
    hdlr.extend([0u8; 12]);
    hdlr.extend(b"SubtitleHandler\0");
    // The one kind of sample: white text, centred at the bottom.
    let mut entry = vec![0u8; 6];
    entry.extend(1u16.to_be_bytes());
    entry.extend(0u32.to_be_bytes());
    entry.extend([1u8, 0xff]);
    entry.extend([0u8; 4]);
    entry.extend([0u8; 8]);
    entry.extend([0, 0, 0, 0, 0, 1, 0, 18, 0xff, 0xff, 0xff, 0xff]);
    let mut fonts = 1u16.to_be_bytes().to_vec();
    fonts.extend(1u16.to_be_bytes());
    fonts.push(5);
    fonts.extend(b"Serif");
    entry.extend(boxed(b"ftab", &fonts));
    let stsd = full(b"stsd", 0, 0, &[&1u32.to_be_bytes()[..], &boxed(b"tx3g", &entry)].concat());
    let dref = full(b"dref", 0, 0, &[&1u32.to_be_bytes()[..], &full(b"url ", 0, 1, &[])].concat());
    Track {
        tkhd: full(b"tkhd", 0, 2, &tkhd[..]),
        hdlr: full(b"hdlr", 0, 0, &hdlr),
        media_header: full(b"nmhd", 0, 0, &[]),
        dinf: boxed(b"dinf", &dref),
        stsd,
        timescale: 1000,
        samples,
        times: Vec::new(),
        delay: 0,
        own: None,
        text: Some(data),
        lang: three_letters(&text.lang),
        name: Some(text.name.clone()),
    }
}

impl Track {
    pub(crate) fn is_sound(&self) -> bool {
        self.media_header.get(4..8) == Some(b"smhd")
    }

    fn duration(&self) -> u64 {
        self.samples.iter().map(|s| s.duration as u64).sum()
    }
}

const MOST_SAMPLES: usize = 1 << 24;

/// A track made from samples of another wrapping: a picture of this size, or sound. `entry` is
/// the box that says how it is coded.
pub(crate) fn made_track(picture: Option<(u32, u32)>, entry: &[u8], timescale: u32, samples: Vec<Sample>, own: std::sync::Arc<File>) -> Track {
    let (width, height) = picture.unwrap_or((0, 0));
    let mut tkhd = vec![0u8; 32];
    tkhd.extend(if picture.is_none() { [1, 0, 0, 0] } else { [0u8; 4] });
    for cell in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000, width << 16, height << 16] {
        tkhd.extend(cell.to_be_bytes());
    }
    let mut hdlr = vec![0u8; 4];
    hdlr.extend(if picture.is_some() { b"vide" } else { b"soun" });
    hdlr.extend([0u8; 12]);
    hdlr.extend(if picture.is_some() { b"VideoHandler\0" } else { b"SoundHandler\0" });
    let dref = full(b"dref", 0, 0, &[&1u32.to_be_bytes()[..], &full(b"url ", 0, 1, &[])].concat());
    Track {
        tkhd: full(b"tkhd", 0, 3, &tkhd),
        hdlr: full(b"hdlr", 0, 0, &hdlr),
        media_header: if picture.is_some() { full(b"vmhd", 0, 1, &[0u8; 8]) } else { full(b"smhd", 0, 0, &[0u8; 4]) },
        dinf: boxed(b"dinf", &dref),
        stsd: full(b"stsd", 0, 0, &[&1u32.to_be_bytes()[..], entry].concat()),
        timescale,
        samples,
        times: Vec::new(),
        delay: 0,
        own: Some(own),
        text: None,
        lang: None,
        name: None,
    }
}

/// The picture and sound tracks a `moov` describes; anything else in it (timed notes) is left out.
fn watched(moov: &[u8]) -> Vec<&[u8]> {
    let kind = |trak: &[u8]| find(trak, b"mdia").and_then(|(mdia, _)| find(mdia, b"hdlr")).and_then(|(hdlr, _)| hdlr.get(8..12)).map(|k| k == b"vide" || k == b"soun");
    boxes(moov).into_iter().filter(|(t, body, _)| t == b"trak" && kind(body) == Some(true)).map(|(_, body, _)| body).collect()
}

/// Every picture and sound track of the fragmented MP4 at `start..start + len` of `file`.
pub(crate) fn read_tracks(file: &File, start: u64, len: u64) -> Result<Vec<Track>, String> {
    let mut at = start;
    let mut count = 1;
    let mut head = [0u8; 8];
    while at + 8 <= start + len && read_at(file, &mut head, at).is_ok() {
        let size = u32_at(&head, 0).unwrap_or(0) as u64;
        if &head[4..8] == b"moov" && (8..=64 * 1024 * 1024).contains(&size) && at + size <= start + len {
            let mut whole = vec![0u8; size as usize];
            read_at(file, &mut whole, at).map_err(|e| format!("Couldn't read the downloaded video: {e}"))?;
            count = watched(&whole[8..]).len().min(32);
            break;
        }
        if size < 8 {
            break;
        }
        at += size;
    }
    (0..count.max(1)).map(|nth| read_track(file, start, len, nth)).collect()
}

/// Reads one track (the `nth` of its picture and sound tracks) of the fragmented MP4 that lies
/// at `start..start + len` of `file`.
fn read_track(file: &File, start: u64, len: u64, nth: usize) -> Result<Track, String> {
    let bad = || "The video's data isn't in a form this app can join".to_string();
    let io = |e: std::io::Error| format!("Couldn't read the downloaded video: {e}");
    let mut track: Option<Track> = None;
    let (mut default_duration, mut default_size, mut default_flags) = (0u32, 0u32, 0u32);
    // Its number, where the file has other tracks to tell it from.
    let mut only: Option<u32> = None;
    let mut held = 0u64;
    let mut at = start;
    let end = start + len;
    while at + 8 <= end {
        let mut head = [0u8; 16];
        let take = 16.min(end - at) as usize;
        read_at(file, &mut head[..take], at).map_err(io)?;
        let mut size = u32_at(&head, 0).unwrap_or(0) as u64;
        if size == 1 {
            size = u64_at(&head, 8).ok_or_else(bad)?;
        } else if size == 0 {
            size = end - at;
        }
        if size < 8 || size > end - at {
            return Err(bad());
        }
        let kind = &head[4..8];
        if kind == b"moov" || kind == b"moof" {
            // Indexes are small; the media itself (mdat) is never read here.
            if size > 64 * 1024 * 1024 {
                return Err(bad());
            }
            let mut whole = vec![0u8; size as usize];
            read_at(file, &mut whole, at).map_err(io)?;
            let body = &whole[8..];
            if kind == b"moov" {
                let trak = watched(body).into_iter().nth(nth).ok_or_else(bad)?;
                let id = find(trak, b"tkhd").and_then(|(t, _)| u32_at(t, if t.first() == Some(&1) { 20 } else { 12 }));
                only = id.filter(|_| boxes(body).iter().filter(|(t, _, _)| t == b"trak").count() > 1);
                let defaults = find(body, b"mvex").map(|(mvex, _)| boxes(mvex)).unwrap_or_default().into_iter().find(|(t, trex, _)| t == b"trex" && (only.is_none() || u32_at(trex, 4) == only));
                if let Some((_, trex, _)) = defaults {
                    default_duration = u32_at(trex, 12).unwrap_or(0);
                    default_size = u32_at(trex, 16).unwrap_or(0);
                    default_flags = u32_at(trex, 20).unwrap_or(0);
                }
                let (_, tkhd) = find(trak, b"tkhd").ok_or_else(bad)?;
                let (mdia, _) = find(trak, b"mdia").ok_or_else(bad)?;
                let (mdhd, _) = find(mdia, b"mdhd").ok_or_else(bad)?;
                let timescale = u32_at(mdhd, if mdhd.first() == Some(&1) { 20 } else { 12 }).filter(|t| *t > 0).ok_or_else(bad)?;
                let (_, hdlr) = find(mdia, b"hdlr").ok_or_else(bad)?;
                let (minf, _) = find(mdia, b"minf").ok_or_else(bad)?;
                let (_, media_header) = find(minf, b"vmhd").or_else(|| find(minf, b"smhd")).ok_or_else(bad)?;
                let (_, dinf) = find(minf, b"dinf").ok_or_else(bad)?;
                let (_, stsd) = find(minf, b"stbl").and_then(|(stbl, _)| find(stbl, b"stsd")).ok_or_else(bad)?;
                // A stream in pieces may repeat its header; the same one changes nothing.
                if let Some(track) = &track {
                    if track.stsd != stsd || track.timescale != timescale {
                        return Err("This video changes its format part-way, which this app can't join".to_string());
                    }
                    at += size;
                    continue;
                }
                track = Some(Track {
                    tkhd: tkhd.to_vec(),
                    hdlr: hdlr.to_vec(),
                    media_header: media_header.to_vec(),
                    dinf: dinf.to_vec(),
                    stsd: stsd.to_vec(),
                    timescale,
                    samples: Vec::new(),
                    times: Vec::new(),
                    delay: 0,
                    own: None,
                    text: None,
                    lang: None,
                    name: None,
                });
            } else {
                let track = track.as_mut().ok_or_else(bad)?;
                for (kind, traf, _) in boxes(body) {
                    if &kind != b"traf" {
                        continue;
                    }
                    let (tfhd, _) = find(traf, b"tfhd").ok_or_else(bad)?;
                    if only.is_some() && u32_at(tfhd, 4) != only {
                        continue;
                    }
                    if let Some((tfdt, _)) = find(traf, b"tfdt") {
                        let time = if tfdt.first() == Some(&1) { u64_at(tfdt, 4) } else { u32_at(tfdt, 4).map(u64::from) };
                        track.times.push((track.samples.len(), time.ok_or_else(bad)?));
                    }
                    let flags = u32_at(tfhd, 0).ok_or_else(bad)? & 0x00ff_ffff;
                    let mut p = 8;
                    let mut base = at;
                    if flags & 0x1 != 0 {
                        base = u64_at(tfhd, p).and_then(|b| start.checked_add(b)).ok_or_else(bad)?;
                        p += 8;
                    }
                    if flags & 0x2 != 0 {
                        p += 4;
                    }
                    let (mut duration, mut size, mut sample_flags) = (default_duration, default_size, default_flags);
                    for (bit, value) in [(0x8, &mut duration), (0x10, &mut size), (0x20, &mut sample_flags)] {
                        if flags & bit != 0 {
                            *value = u32_at(tfhd, p).ok_or_else(bad)?;
                            p += 4;
                        }
                    }
                    let mut next = base;
                    for (kind, trun, _) in boxes(traf) {
                        if &kind != b"trun" {
                            continue;
                        }
                        let flags = u32_at(trun, 0).ok_or_else(bad)? & 0x00ff_ffff;
                        let count = u32_at(trun, 4).ok_or_else(bad)? as usize;
                        let mut p = 8;
                        if flags & 0x1 != 0 {
                            next = base.checked_add_signed(u32_at(trun, p).ok_or_else(bad)? as i32 as i64).ok_or_else(bad)?;
                            p += 4;
                        }
                        let first_flags = if flags & 0x4 != 0 {
                            p += 4;
                            u32_at(trun, p - 4)
                        } else {
                            None
                        };
                        for i in 0..count {
                            let mut sample = Sample { at: next, size, duration, shift: 0, sync: true };
                            let mut its_flags = sample_flags;
                            if flags & 0x100 != 0 {
                                sample.duration = u32_at(trun, p).ok_or_else(bad)?;
                                p += 4;
                            }
                            if flags & 0x200 != 0 {
                                sample.size = u32_at(trun, p).ok_or_else(bad)?;
                                p += 4;
                            }
                            if flags & 0x400 != 0 {
                                its_flags = u32_at(trun, p).ok_or_else(bad)?;
                                p += 4;
                            }
                            if flags & 0x800 != 0 {
                                sample.shift = u32_at(trun, p).ok_or_else(bad)? as i32;
                                p += 4;
                            }
                            if i == 0 {
                                its_flags = first_flags.unwrap_or(its_flags);
                            }
                            sample.sync = its_flags & 0x0001_0000 == 0;
                            // Bytes are in one sample only, and even a day of video has fewer of them.
                            held += sample.size as u64;
                            if sample.at.checked_add(sample.size as u64).is_none_or(|e| e > end) || held > len || track.samples.len() >= MOST_SAMPLES {
                                return Err(bad());
                            }
                            next += sample.size as u64;
                            track.samples.push(sample);
                        }
                    }
                }
            }
        }
        at += size;
    }
    track.filter(|t| !t.samples.is_empty()).ok_or_else(bad)
}

/// One element's head in a WebM file: its name, its length (`None` when not said) and how
/// many bytes the head itself takes.
fn ebml_head(b: &[u8]) -> Option<(u32, Option<u64>, usize)> {
    let id_len = b.first()?.leading_zeros() as usize + 1;
    if id_len > 4 || b.len() <= id_len {
        return None;
    }
    let id = b[..id_len].iter().fold(0u32, |a, x| a << 8 | *x as u32);
    let size_len = b[id_len].leading_zeros() as usize + 1;
    if size_len > 8 || b.len() < id_len + size_len {
        return None;
    }
    let size = b[id_len + 1..id_len + size_len].iter().fold(b[id_len] as u64 & (0xff >> size_len), |a, x| a << 8 | *x as u64);
    Some((id, (size != (1u64 << (7 * size_len)) - 1).then_some(size), id_len + size_len))
}

/// The elements that lie one after another in `b`.
fn ebml_children(mut b: &[u8]) -> Vec<(u32, &[u8])> {
    let mut found = Vec::new();
    while let Some((id, Some(size), head)) = ebml_head(b) {
        let Some(body) = b.get(head..head + size as usize) else { break };
        found.push((id, body));
        b = &b[head + size as usize..];
    }
    found
}

fn ebml_number(b: &[u8]) -> u64 {
    b.iter().take(8).fold(0, |a, x| a << 8 | *x as u64)
}

fn ebml_float(b: &[u8]) -> f64 {
    match b.len() {
        4 => f32::from_be_bytes([b[0], b[1], b[2], b[3]]) as f64,
        8 => f64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
        _ => 0.0,
    }
}

/// What an HDR film says of the screen it was made on, as the boxes MP4 players read: that
/// screen's colours and brightness (`mdcv`) and the film's brightest spots (`clli`).
/// Empty when the WebM file's colour element says neither.
fn hdr_boxes(colour: &[(u32, &[u8])]) -> Vec<u8> {
    let get = |all: &[(u32, &[u8])], want: u32| all.iter().find(|(id, _)| *id == want).map(|(_, b)| b.to_vec());
    let mut out = Vec::new();
    let screen = get(colour, 0x55D0).unwrap_or_default();
    let screen = ebml_children(&screen);
    // Green, blue, red, then white, each across and up, in steps of 0.00002.
    let points: Option<Vec<f64>> = [0x55D3, 0x55D4, 0x55D5, 0x55D6, 0x55D1, 0x55D2, 0x55D7, 0x55D8].iter().map(|id| get(&screen, *id).map(|b| ebml_float(&b))).collect();
    if let (Some(points), Some(most), Some(least)) = (points, get(&screen, 0x55D9), get(&screen, 0x55DA)) {
        let mut body: Vec<u8> = points.iter().flat_map(|v| ((v * 50_000.0).round() as u16).to_be_bytes()).collect();
        // Brightness in steps of 0.0001 candela.
        body.extend(((ebml_float(&most) * 10_000.0).round() as u32).to_be_bytes());
        body.extend(((ebml_float(&least) * 10_000.0).round() as u32).to_be_bytes());
        out.extend(boxed(b"mdcv", &body));
    }
    if let (Some(peak), Some(average)) = (get(colour, 0x55BC), get(colour, 0x55BD)) {
        let light = |b: &[u8]| (ebml_number(b).min(0xffff) as u16).to_be_bytes();
        out.extend(boxed(b"clli", &[light(&peak), light(&average)].concat()));
    }
    out
}

/// Reads one WebM file with VP9 video that lies at `start..start + len` of `file` (what
/// YouTube serves above 1080p when a video has no AV1 copy), as a track for an MP4.
/// VP9 in MP4 is laid down in "VP Codec ISO Media File Format Binding"; frames are copied as they are.
fn read_webm(file: &File, start: u64, len: u64) -> Result<Track, String> {
    let bad = || "The video's data isn't in a form this app can join".to_string();
    let io = |e: std::io::Error| format!("Couldn't read the downloaded video: {e}");
    const SEGMENT: u32 = 0x1853_8067;
    const INFO: u32 = 0x1549_A966;
    const TRACKS: u32 = 0x1654_AE6B;
    const CLUSTER: u32 = 0x1F43_B675;
    let end = start + len;
    let mut at = start;
    // Times are counted in ticks of this many nanoseconds.
    let mut tick = 1_000_000u64;
    let mut length = 0f64;
    // The picture track's number, size and colours (primaries, transfer, matrix, full range).
    let mut picture: Option<(u64, u32, u32, [u8; 3], bool)> = None;
    let mut hdr = Vec::new();
    let mut cluster_time = 0u64;
    let mut samples: Vec<Sample> = Vec::new();
    let mut times: Vec<u64> = Vec::new();
    while at + 2 <= end {
        // An element's head, and for a frame the few bytes that follow it.
        let mut head = [0u8; 28];
        let take = 28.min(end - at) as usize;
        read_at(file, &mut head[..take], at).map_err(io)?;
        let (id, size, n) = ebml_head(&head[..take]).ok_or_else(bad)?;
        let body = at + n as u64;
        // These hold the rest: stepped into, not over.
        if matches!(id, SEGMENT | CLUSTER | 0xA0) {
            at = body;
            continue;
        }
        let size = size.ok_or_else(bad)?;
        if body + size > end {
            return Err(bad());
        }
        match id {
            INFO | TRACKS => {
                if size > 4 * 1024 * 1024 {
                    return Err(bad());
                }
                let mut whole = vec![0u8; size as usize];
                read_at(file, &mut whole, body).map_err(io)?;
                for (id, b) in ebml_children(&whole) {
                    match id {
                        0x2AD7B1 => tick = ebml_number(b).max(1),
                        0x4489 => length = ebml_float(b),
                        // A track: only a VP9 picture is of use here.
                        0xAE => {
                            let parts = ebml_children(b);
                            let get = |want: u32| parts.iter().find(|(id, _)| *id == want).map(|(_, b)| *b);
                            if get(0x83).map(ebml_number) != Some(1) || get(0x86) != Some(b"V_VP9") {
                                continue;
                            }
                            let video = ebml_children(get(0xE0).unwrap_or_default());
                            let of = |all: &[(u32, &[u8])], want: u32| all.iter().find(|(id, _)| *id == want).map(|(_, b)| ebml_number(b));
                            let colour = ebml_children(video.iter().find(|(id, _)| *id == 0x55B0).map(|(_, b)| *b).unwrap_or_default());
                            // Where the file doesn't say, the usual HD colours (BT.709).
                            let said = |want: u32| of(&colour, want).filter(|v| (1..=255).contains(v) && *v != 2).unwrap_or(1) as u8;
                            hdr = hdr_boxes(&colour);
                            picture = Some((
                                get(0xD7).map(ebml_number).ok_or_else(bad)?,
                                of(&video, 0xB0).ok_or_else(bad)? as u32,
                                of(&video, 0xBA).ok_or_else(bad)? as u32,
                                [said(0x55BB), said(0x55BA), said(0x55B1)],
                                of(&colour, 0x55B9) == Some(2),
                            ));
                        }
                        _ => {}
                    }
                }
            }
            // A cluster's time; each frame in it gives its own time from there.
            0xE7 if size <= 8 => cluster_time = ebml_number(&head[n..(n + size as usize).min(take)]),
            // A frame (alone, or inside a group).
            0xA3 | 0xA1 => {
                let b = &head[n..take];
                let number_len = b.first().ok_or_else(bad)?.leading_zeros() as usize + 1;
                if number_len > 8 || b.len() < number_len + 3 || size < number_len as u64 + 3 {
                    return Err(bad());
                }
                let number = b[1..number_len].iter().fold(b[0] as u64 & (0xff >> number_len), |a, x| a << 8 | *x as u64);
                if picture.is_some_and(|p| p.0 == number) {
                    let flags = b[number_len + 2];
                    let own = (size - number_len as u64 - 3).try_into().map_err(|_| bad())?;
                    // Several frames packed into one (lacing) isn't done for video.
                    if flags & 0x06 != 0 {
                        return Err(bad());
                    }
                    times.push(cluster_time.saturating_add_signed(i16::from_be_bytes([b[number_len], b[number_len + 1]]) as i64));
                    samples.push(Sample { at: body + number_len as u64 + 3, size: own, duration: 0, shift: 0, sync: id == 0xA1 || flags & 0x80 != 0 });
                }
            }
            // A frame in a group that leans on another frame can't be started from.
            0xFB => {
                if let Some(last) = samples.last_mut() {
                    last.sync = false;
                }
            }
            _ => {}
        }
        at = body + size;
    }
    let (_, width, height, colours, full_range) = picture.ok_or_else(bad)?;
    if samples.is_empty() || width == 0 || height == 0 || width > 0xffff || height > 0xffff {
        return Err(bad());
    }
    // Each frame lasts until the next; the last one until the end, or as long as the one before.
    let ends = (length.max(0.0) as u64).max(*times.last().unwrap_or(&0));
    for i in 0..samples.len() {
        let next = times.get(i + 1).copied().unwrap_or(ends);
        samples[i].duration = next.saturating_sub(times[i]).min(u32::MAX as u64) as u32;
    }
    if let [.., before, last] = &mut samples[..] {
        if last.duration == 0 {
            last.duration = before.duration;
        }
    }
    let timescale = (1_000_000_000 / tick).clamp(1, u32::MAX as u64) as u32;

    // The first frame says which flavour of VP9 this is (profile, and 10 or 12 bits in the deeper ones).
    let mut first = [0u8; 8];
    let take = (samples[0].size as usize).min(8);
    read_at(file, &mut first[..take], samples[0].at).map_err(io)?;
    let bit = |i: usize| first[i / 8] >> (7 - i % 8) & 1;
    let profile = bit(2) | bit(3) << 1;
    if bit(0) != 1 || bit(1) != 0 || profile == 1 || profile == 3 {
        return Err(bad());
    }
    // After the profile: three one-bit marks, then a 24-bit sync code, then the depth.
    let depth = if profile == 2 { if bit(4 + 4 + 24) == 1 { 12 } else { 10 } } else { 8 };
    let seconds = samples.iter().map(|s| s.duration as f64).sum::<f64>() / timescale as f64;
    let fast = seconds > 0.0 && samples.len() as f64 / seconds > 40.0;
    let level = match width as u64 * height as u64 {
        0..=122_880 => 20,
        122_881..=552_960 => 30,
        552_961..=983_040 => if fast { 40 } else { 31 },
        983_041..=2_228_224 => if fast { 41 } else { 40 },
        2_228_225..=8_912_896 => if fast { 51 } else { 50 },
        _ => if fast { 61 } else { 60 },
    };
    let config = [profile, level, depth << 4 | 1 << 1 | full_range as u8, colours[0], colours[1], colours[2], 0, 0];
    let mut entry = vec![0u8; 6];
    entry.extend(1u16.to_be_bytes());
    entry.extend([0u8; 16]);
    entry.extend((width as u16).to_be_bytes());
    entry.extend((height as u16).to_be_bytes());
    entry.extend(0x0048_0000u32.to_be_bytes());
    entry.extend(0x0048_0000u32.to_be_bytes());
    entry.extend([0u8; 4]);
    entry.extend(1u16.to_be_bytes());
    entry.extend([0u8; 32]);
    entry.extend(0x0018u16.to_be_bytes());
    entry.extend((-1i16).to_be_bytes());
    entry.extend(full(b"vpcC", 1, 0, &config));
    // The colours again, in the box players and editors look in whatever the codec. For HDR this
    // is what tells them to show it as such.
    let mut colr = b"nclx".to_vec();
    colr.extend(colours.iter().flat_map(|c| [0, *c]));
    colr.push((full_range as u8) << 7);
    entry.extend(boxed(b"colr", &colr));
    entry.extend(hdr);

    let mut tkhd = vec![0u8; 8];
    tkhd.extend(0u32.to_be_bytes());
    tkhd.extend([0u8; 4]);
    tkhd.extend(0u32.to_be_bytes());
    tkhd.extend([0u8; 16]);
    for cell in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        tkhd.extend(cell.to_be_bytes());
    }
    tkhd.extend((width << 16).to_be_bytes());
    tkhd.extend((height << 16).to_be_bytes());
    let mut hdlr = vec![0u8; 4];
    hdlr.extend(b"vide");
    hdlr.extend([0u8; 12]);
    hdlr.extend(b"VideoHandler\0");
    let dref = full(b"dref", 0, 0, &[&1u32.to_be_bytes()[..], &full(b"url ", 0, 1, &[])].concat());
    Ok(Track {
        tkhd: full(b"tkhd", 0, 3, &tkhd),
        hdlr: full(b"hdlr", 0, 0, &hdlr),
        media_header: full(b"vmhd", 0, 1, &[0u8; 8]),
        dinf: boxed(b"dinf", &dref),
        stsd: full(b"stsd", 0, 0, &[&1u32.to_be_bytes()[..], &boxed(b"vp09", &entry)].concat()),
        timescale,
        samples,
        times: Vec::new(),
        delay: 0,
        own: None,
        text: None,
        lang: None,
        name: None,
    })
}

pub(crate) fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(body.len() + 8);
    b.extend(((body.len() + 8) as u32).to_be_bytes());
    b.extend(kind);
    b.extend(body);
    b
}

pub(crate) fn full(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut b = (((version as u32) << 24) | flags).to_be_bytes().to_vec();
    b.extend(body);
    boxed(kind, &b)
}

/// A run of samples of one track that sits together in the file.
struct Chunk {
    track: usize,
    first: usize,
    count: usize,
    /// From the first byte of media.
    at: u64,
}

/// Samples of the tracks by turns, about half a second of each at a time.
fn interleave(tracks: &[Track]) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    let mut next = vec![0usize; tracks.len()];
    let mut clock = vec![0u64; tracks.len()];
    let mut at = 0u64;
    loop {
        // The track that is furthest behind goes next.
        let Some(t) = (0..tracks.len())
            .filter(|t| next[*t] < tracks[*t].samples.len())
            .min_by(|a, b| (clock[*a] as u128 * tracks[*b].timescale as u128).cmp(&(clock[*b] as u128 * tracks[*a].timescale as u128)))
        else {
            return chunks;
        };
        let track = &tracks[t];
        let first = next[t];
        let (mut ticks, mut bytes) = (0u64, 0u64);
        while next[t] < track.samples.len() && (next[t] == first || (ticks < track.timescale as u64 / 2 && bytes < 1 << 20)) {
            let sample = &track.samples[next[t]];
            ticks += sample.duration as u64;
            bytes += sample.size as u64;
            next[t] += 1;
        }
        clock[t] += ticks;
        chunks.push(Chunk { track: t, first, count: next[t] - first, at });
        at += bytes;
    }
}

fn trak(track: &Track, id: u32, chunks: &[Chunk], media_start: u64) -> Vec<u8> {
    let movie_duration = (track.duration() as u128 * 1000 / track.timescale as u128) as u64;
    let shown = movie_duration + track.delay;
    // The header as it came, with this file's track number and length.
    let mut tkhd = track.tkhd.clone();
    let v1 = tkhd.get(8) == Some(&1);
    if tkhd.len() >= if v1 { 8 + 36 } else { 8 + 32 } {
        if track.text.is_none() {
            tkhd[11] |= 3;
        }
        let id_at = if v1 { 8 + 20 } else { 8 + 12 };
        tkhd[id_at..id_at + 4].copy_from_slice(&id.to_be_bytes());
        if v1 {
            tkhd[id_at + 8..id_at + 16].copy_from_slice(&shown.to_be_bytes());
        } else {
            tkhd[id_at + 8..id_at + 12].copy_from_slice(&(shown.min(u32::MAX as u64) as u32).to_be_bytes());
        }
    }
    let samples = &track.samples;

    let mut stts = Vec::new();
    let mut runs = 0u32;
    let mut i = 0;
    while i < samples.len() {
        let mut j = i;
        while j < samples.len() && samples[j].duration == samples[i].duration {
            j += 1;
        }
        stts.extend(((j - i) as u32).to_be_bytes());
        stts.extend(samples[i].duration.to_be_bytes());
        runs += 1;
        i = j;
    }
    let mut stbl = track.stsd.clone();
    stbl.extend(full(b"stts", 0, 0, &[&runs.to_be_bytes()[..], &stts].concat()));

    if samples.iter().any(|s| s.shift != 0) {
        let mut ctts = Vec::new();
        let mut runs = 0u32;
        let mut i = 0;
        while i < samples.len() {
            let mut j = i;
            while j < samples.len() && samples[j].shift == samples[i].shift {
                j += 1;
            }
            ctts.extend(((j - i) as u32).to_be_bytes());
            ctts.extend(samples[i].shift.to_be_bytes());
            runs += 1;
            i = j;
        }
        stbl.extend(full(b"ctts", 1, 0, &[&runs.to_be_bytes()[..], &ctts].concat()));
    }
    if samples.iter().any(|s| !s.sync) {
        let keys: Vec<u8> = samples.iter().enumerate().filter(|(_, s)| s.sync).flat_map(|(i, _)| (i as u32 + 1).to_be_bytes()).collect();
        stbl.extend(full(b"stss", 0, 0, &[&((keys.len() / 4) as u32).to_be_bytes()[..], &keys].concat()));
    }

    let mine: Vec<&Chunk> = chunks.iter().filter(|c| c.track == (id - 1) as usize).collect();
    let mut stsc = Vec::new();
    let mut runs = 0u32;
    for (i, chunk) in mine.iter().enumerate() {
        if i == 0 || mine[i - 1].count != chunk.count {
            stsc.extend((i as u32 + 1).to_be_bytes());
            stsc.extend((chunk.count as u32).to_be_bytes());
            stsc.extend(1u32.to_be_bytes());
            runs += 1;
        }
    }
    stbl.extend(full(b"stsc", 0, 0, &[&runs.to_be_bytes()[..], &stsc].concat()));

    let mut stsz = 0u32.to_be_bytes().to_vec();
    stsz.extend((samples.len() as u32).to_be_bytes());
    stsz.extend(samples.iter().flat_map(|s| s.size.to_be_bytes()));
    stbl.extend(full(b"stsz", 0, 0, &stsz));

    let mut co64 = (mine.len() as u32).to_be_bytes().to_vec();
    co64.extend(mine.iter().flat_map(|c| (media_start + c.at).to_be_bytes()));
    stbl.extend(full(b"co64", 0, 0, &co64));

    let mut minf = track.media_header.clone();
    minf.extend(&track.dinf);
    minf.extend(boxed(b"stbl", &stbl));

    let mut mdhd = vec![0u8; 16];
    mdhd.extend(track.timescale.to_be_bytes());
    mdhd.extend(track.duration().to_be_bytes());
    // The language, three letters packed five bits each ("und": not said), then nothing.
    let letters = track.lang.unwrap_or(*b"und");
    let packed = letters.iter().fold(0u16, |all, c| (all << 5) | (c.saturating_sub(0x60) as u16 & 0x1f));
    mdhd.extend(packed.to_be_bytes());
    mdhd.extend([0, 0]);
    let mut mdia = full(b"mdhd", 1, 0, &mdhd);
    mdia.extend(&track.hdlr);
    mdia.extend(boxed(b"minf", &minf));

    let mut trak = tkhd;
    // Pictures are shown a little after they are decoded; the edit starts the track at its
    // first picture, so sound and picture stay together.
    let lead = samples.iter().take(16).map(|s| s.shift).min().unwrap_or(0).max(0);
    if lead > 0 || track.delay > 0 {
        let mut elst = (1 + (track.delay > 0) as u32).to_be_bytes().to_vec();
        if track.delay > 0 {
            // Nothing at first: this track starts later than the others.
            elst.extend((track.delay.min(u32::MAX as u64) as u32).to_be_bytes());
            elst.extend((-1i32).to_be_bytes());
            elst.extend(0x0001_0000u32.to_be_bytes());
        }
        elst.extend((movie_duration.min(u32::MAX as u64) as u32).to_be_bytes());
        elst.extend(lead.to_be_bytes());
        elst.extend(0x0001_0000u32.to_be_bytes());
        trak.extend(boxed(b"edts", &full(b"elst", 0, 0, &elst)));
    }
    trak.extend(boxed(b"mdia", &mdia));
    if let Some(name) = &track.name {
        trak.extend(boxed(b"udta", &boxed(b"name", name.as_bytes())));
    }
    boxed(b"trak", &trak)
}

fn moov(tracks: &[Track], chunks: &[Chunk], media_start: u64) -> Vec<u8> {
    let longest = tracks.iter().map(|t| (t.duration() as u128 * 1000 / t.timescale as u128) as u64 + t.delay).max().unwrap_or(0);
    let mut mvhd = vec![0u8; 8];
    mvhd.extend(1000u32.to_be_bytes());
    mvhd.extend((longest.min(u32::MAX as u64) as u32).to_be_bytes());
    mvhd.extend(0x0001_0000u32.to_be_bytes());
    mvhd.extend([1, 0]);
    mvhd.extend([0u8; 10]);
    for cell in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        mvhd.extend(cell.to_be_bytes());
    }
    mvhd.extend([0u8; 24]);
    mvhd.extend((tracks.len() as u32 + 1).to_be_bytes());
    let mut body = full(b"mvhd", 0, 0, &mvhd);
    for (i, track) in tracks.iter().enumerate() {
        body.extend(trak(track, i as u32 + 1, chunks, media_start));
    }
    boxed(b"moov", &body)
}

/// Joins the tracks that lie one after another in `source` (each `(start, length)` a
/// fragmented MP4 with one track, or a WebM file with VP9 video) into one MP4 at `out`, with `texts` as subtitle tracks.
pub fn join(source: &File, parts: &[(u64, u64)], texts: &[Text], out: &Path) -> Result<(), String> {
    // Each part says what it is in its first bytes: a WebM file opens with the EBML mark.
    let read = |(start, len): &(u64, u64)| {
        let mut mark = [0u8; 4];
        let webm = *len >= 4 && read_at(source, &mut mark, *start).is_ok() && mark == [0x1A, 0x45, 0xDF, 0xA3];
        if webm { read_webm(source, *start, *len) } else { read_track(source, *start, *len, 0) }
    };
    join_tracks(source, parts.iter().map(read).collect::<Result<_, _>>()?, texts, out)
}

/// Writes tracks already read, whose samples lie in `source` (or in a file of their own), as one MP4.
pub(crate) fn join_tracks(source: &File, mut tracks: Vec<Track>, texts: &[Text], out: &Path) -> Result<(), String> {
    // Subtitles are laid over the picture: they take its size (the last eight bytes of its header).
    let size = |t: &Track| {
        let n = t.tkhd.len();
        (n >= 8).then(|| (u32::from_be_bytes([t.tkhd[n - 8], t.tkhd[n - 7], t.tkhd[n - 6], t.tkhd[n - 5]]) >> 16, u32::from_be_bytes([t.tkhd[n - 4], t.tkhd[n - 3], t.tkhd[n - 2], t.tkhd[n - 1]]) >> 16))
    };
    let (width, height) = tracks.iter().filter_map(size).max().filter(|(w, h)| *w > 0 && *h > 0).unwrap_or((1280, 720));
    let longest = tracks.iter().map(|t| t.duration() * 1000 / t.timescale.max(1) as u64).max().unwrap_or(0);
    for text in texts {
        // Lines that start after the video ends are of no use.
        let mut text = text.clone();
        text.lines.retain(|l| l.0 < longest);
        for line in &mut text.lines {
            line.1 = line.1.min(longest);
        }
        let track = text_track(&text, width, height);
        if !track.samples.is_empty() {
            tracks.push(track);
        }
    }
    let chunks = interleave(&tracks);
    // Sound alone is an M4A file; players go by this mark as well as by the name.
    let sound_only = tracks.iter().all(Track::is_sound);
    let mut ftyp = if sound_only { b"M4A ".to_vec() } else { b"isom".to_vec() };
    ftyp.extend(0x200u32.to_be_bytes());
    ftyp.extend(if sound_only { &b"M4A isomiso2mp42"[..] } else { &b"isomiso2mp41"[..] });
    let ftyp = boxed(b"ftyp", &ftyp);
    // The index's size doesn't depend on where the media starts, so it is laid out twice:
    // once to learn its size, once with the real positions.
    let index_len = moov(&tracks, &chunks, 0).len() as u64;
    let media_start = ftyp.len() as u64 + index_len + 16;
    let index = moov(&tracks, &chunks, media_start);
    let media_len: u64 = tracks.iter().flat_map(|t| &t.samples).map(|s| s.size as u64).sum();

    let write = |e: std::io::Error| format!("Couldn't write the finished video: {e}");
    let read = |e: std::io::Error| format!("Couldn't read the downloaded video: {e}");
    let mut file = BufWriter::with_capacity(1 << 20, File::create(out).map_err(write)?);
    file.write_all(&ftyp).map_err(write)?;
    file.write_all(&index).map_err(write)?;
    file.write_all(&1u32.to_be_bytes()).map_err(write)?;
    file.write_all(b"mdat").map_err(write)?;
    file.write_all(&(media_len + 16).to_be_bytes()).map_err(write)?;
    let mut buf = Vec::new();
    for chunk in &chunks {
        let samples = &tracks[chunk.track].samples[chunk.first..chunk.first + chunk.count];
        if let Some(text) = &tracks[chunk.track].text {
            for sample in samples {
                file.write_all(&text[sample.at as usize..sample.at as usize + sample.size as usize]).map_err(write)?;
            }
            continue;
        }
        let source = tracks[chunk.track].own.as_deref().unwrap_or(source);
        // Samples that lie together in the source are read in one go.
        let mut i = 0;
        while i < samples.len() {
            let mut j = i + 1;
            let mut len = samples[i].size as u64;
            while j < samples.len() && samples[j].at == samples[i].at + len {
                len += samples[j].size as u64;
                j += 1;
            }
            buf.resize(len as usize, 0);
            read_at(source, &mut buf, samples[i].at).map_err(read)?;
            file.write_all(&buf).map_err(write)?;
            i = j;
        }
    }
    file.into_inner().map_err(|e| write(e.into_error()))?.sync_all().map_err(write)
}

#[cfg(test)]
mod tests {
    use super::{boxed, full};

    /// A sound track in fragments: its header box, and the fragment boxes in `rest`.
    fn fragmented(tkhd: &[u8], rest: &[u8]) -> Vec<u8> {
        let minf = [full(b"smhd", 0, 0, &[0; 4]), boxed(b"dinf", &[]), boxed(b"stbl", &full(b"stsd", 0, 0, &[0; 4]))].concat();
        let mdhd = full(b"mdhd", 0, 0, &[&[0; 8][..], &1000u32.to_be_bytes(), &[0; 8]].concat());
        let mdia = [mdhd, full(b"hdlr", 0, 0, &[&[0; 4][..], b"soun", &[0; 12]].concat()), boxed(b"minf", &minf)].concat();
        let trak = [boxed(b"tkhd", tkhd), boxed(b"mdia", &mdia)].concat();
        [&boxed(b"moov", &boxed(b"trak", &trak))[..], rest].concat()
    }

    fn fragment(tfhd: &[u8], trun: &[u8]) -> Vec<u8> {
        boxed(b"moof", &boxed(b"traf", &[boxed(b"tfhd", tfhd), boxed(b"trun", trun)].concat()))
    }

    fn joined(file: &[u8]) -> Result<(), String> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("in"), file).unwrap();
        super::join(&std::fs::File::open(dir.path().join("in")).unwrap(), &[(0, file.len() as u64)], &[], &dir.path().join("out"))
    }

    /// A box that gives its size in 64 bits.
    fn sized(size: u64) -> Vec<u8> {
        [&1u32.to_be_bytes()[..], b"free", &size.to_be_bytes()].concat()
    }

    #[test]
    fn a_box_with_an_impossible_size_is_refused() {
        // Inside another box, and on its own, where it would lead back to the start for ever.
        assert_eq!(super::boxes(&[boxed(b"free", &[]), sized(u64::MAX)].concat()).len(), 1);
        assert!(joined(&[boxed(b"free", &[]), sized(u64::MAX - 7)].concat()).is_err());
    }

    #[test]
    fn a_fragment_with_impossible_numbers_is_refused() {
        // An ordinary one is joined.
        let one = fragment(&[0; 8], &[&0x200u32.to_be_bytes()[..], &1u32.to_be_bytes(), &5u32.to_be_bytes()].concat());
        assert_eq!(joined(&fragmented(&[0; 84], &one)), Ok(()));
        // Samples of no size, more than memory could hold.
        let many = fragment(&[0; 8], &[&[0; 4][..], &20_000_000u32.to_be_bytes()].concat());
        assert!(joined(&fragmented(&[0; 84], &many)).is_err());
        // Media that lies past the end of all numbers.
        let far = fragment(&[&1u32.to_be_bytes()[..], &[0; 4], &u64::MAX.to_be_bytes()].concat(), &[&0x200u32.to_be_bytes()[..], &1u32.to_be_bytes(), &5u32.to_be_bytes()].concat());
        assert!(joined(&[&[0u8, 0, 0, 8][..], b"free", &fragmented(&[0; 84], &far)].concat()).is_err());
        // The same bytes named as sample after sample: a small file would fill the disk.
        let run = boxed(b"trun", &[&0x201u32.to_be_bytes()[..], &1u32.to_be_bytes(), &0u32.to_be_bytes(), &700u32.to_be_bytes()].concat());
        let again = boxed(b"moof", &boxed(b"traf", &[boxed(b"tfhd", &[0; 8]), run.repeat(1000)].concat()));
        assert!(joined(&fragmented(&[0; 84], &again)).is_err());
    }

    #[test]
    fn a_short_track_header_is_not_written_past() {
        let one = fragment(&[0; 8], &[&0x200u32.to_be_bytes()[..], &1u32.to_be_bytes(), &5u32.to_be_bytes()].concat());
        let _ = joined(&fragmented(&[&[1u8][..], &[0; 31]].concat(), &one));
    }

    #[test]
    fn carries_hdr_brightness_into_mp4_boxes() {
        let element = |id: u16, body: &[u8]| [&id.to_be_bytes()[..], &[0x80 | body.len() as u8], body].concat();
        let screen: Vec<u8> = [(0x55D1u16, 0.68f32), (0x55D2, 0.32), (0x55D3, 0.265), (0x55D4, 0.69), (0x55D5, 0.15), (0x55D6, 0.06), (0x55D7, 0.3127), (0x55D8, 0.329), (0x55D9, 1000.0), (0x55DA, 0.0001)]
            .iter()
            .flat_map(|(id, v)| element(*id, &v.to_be_bytes()))
            .collect();
        let colour = [element(0x55BC, &[0x03, 0xe8]), element(0x55BD, &[200]), element(0x55D0, &screen)].concat();
        let got = super::hdr_boxes(&super::ebml_children(&colour));
        let numbers = |b: &[u8]| b.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect::<Vec<_>>();
        assert_eq!(&got[4..8], b"mdcv");
        assert_eq!(numbers(&got[8..24]), [13250, 34500, 7500, 3000, 34000, 16000, 15635, 16450]);
        assert_eq!(got[24..32], [10_000_000u32.to_be_bytes(), 1u32.to_be_bytes()].concat());
        assert_eq!(&got[36..40], b"clli");
        assert_eq!(numbers(&got[40..]), [1000, 200]);
        assert!(super::hdr_boxes(&[]).is_empty());
    }

    /// BG_MUX_TEST="video.mp4,audio.m4a,out.mp4" joins two real files (a manual check).
    #[test]
    fn joins_real_files_when_asked() {
        let Ok(spec) = std::env::var("BG_MUX_TEST") else { return };
        let names: Vec<&str> = spec.split(',').collect();
        let (video, audio) = (std::fs::read(names[0]).unwrap(), std::fs::read(names[1]).unwrap());
        let both = std::env::temp_dir().join("bg-mux-test.bin");
        std::fs::write(&both, [&video[..], &audio[..]].concat()).unwrap();
        let source = std::fs::File::open(&both).unwrap();
        super::join(&source, &[(0, video.len() as u64), (video.len() as u64, audio.len() as u64)], &[super::Text { lang: "en".into(), name: "English".into(), lines: vec![(1000, 3000, "First line".into()), (4000, 6000, "Second line".into())] }], std::path::Path::new(names[2])).unwrap();
    }
}
