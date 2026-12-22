//! Servers and pages that misbehave on purpose, or only answer badly at the wrong moment.

use bandwidthgoblin_core::{Engine, EngineConfig, Network, NetworkKind, Status};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Answers each request (its head, and which one it is) with `answer`'s bytes; an empty
/// answer says nothing and keeps the connection open.
fn server(answer: impl Fn(&str, u64) -> Vec<u8> + Send + Sync + 'static) -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let (answer, count) = (Arc::new(answer), Arc::new(AtomicU64::new(0)));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (Ok(mut stream), answer, count) = (stream, answer.clone(), count.clone()) else { continue };
            std::thread::spawn(move || {
                let mut head = Vec::new();
                let mut piece = [0u8; 4096];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut piece) {
                        Ok(n) if n > 0 => head.extend_from_slice(&piece[..n]),
                        _ => return,
                    }
                }
                let bytes = answer(&String::from_utf8_lossy(&head).to_lowercase(), count.fetch_add(1, Ordering::SeqCst));
                if bytes.is_empty() {
                    std::thread::sleep(Duration::from_secs(60));
                }
                let _ = stream.write_all(&bytes);
            });
        }
    });
    address
}

fn page(html: &str) -> Vec<u8> {
    format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}", html.len()).into_bytes()
}

/// The part of `data` the request asks for.
fn part(head: &str, data: &[u8]) -> Vec<u8> {
    let range = head.lines().find_map(|l| l.strip_prefix("range: bytes=")).unwrap_or("0-");
    let (from, to) = range.trim().split_once('-').unwrap();
    let (from, to) = (from.parse::<usize>().unwrap(), to.parse().unwrap_or(data.len() - 1).min(data.len() - 1));
    let mut out = format!("HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp4\r\nETag: \"v\"\r\nContent-Range: bytes {from}-{to}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", data.len(), to - from + 1).into_bytes();
    out.extend(&data[from..=to]);
    out
}

fn engine(dir: &Path) -> Engine {
    let network = Network { id: "net".into(), label: "net".into(), kind: NetworkKind::Other, address: Ipv4Addr::LOCALHOST.into() };
    Engine::new(EngineConfig { data_dir: dir.join("state"), download_dir: dir.join("got"), networks: Some(vec![network]) }).unwrap()
}

/// How the download ends, one way or the other.
fn ended(engine: &Engine, id: u64) -> Status {
    let start = Instant::now();
    loop {
        let view = engine.download(id).unwrap();
        if matches!(view.status, Status::Completed | Status::Failed(_)) {
            return view.status;
        }
        assert!(start.elapsed() < Duration::from_secs(15), "still {:?}", view.status);
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_page_with_letters_in_awkward_places_does_not_hang_the_download() {
    let head = r#""contentUrl":"#;
    let html = format!("{head}{}é tail", "a".repeat(4000 - head.len() - 1));
    let at = server(move |_, _| page(&html));
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path());
    let id = engine.add(&format!("http://{at}/watch")).unwrap();
    assert_eq!(ended(&engine, id), Status::Completed);
}

#[test]
fn a_page_that_fails_on_resume_does_not_replace_the_video_with_itself() {
    let video: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 11) as u8).collect();
    let reads = AtomicU64::new(0);
    let served = video.clone();
    let at = server(move |head, _| {
        if head.starts_with("get /clip.mp4") {
            return part(head, &served);
        }
        // It is asked for twice at the start: what it is, then the page itself. Later the
        // site has nothing for us but a page saying so.
        if reads.fetch_add(1, Ordering::SeqCst) < 2 {
            return page(r#"<title>Clip</title><meta property="og:video" content="/clip.mp4">"#);
        }
        page("<title>Too many visitors</title>")
    });
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path());
    engine.set_speed_limit(Some(500_000));
    let id = engine.add(&format!("http://{at}/watch")).unwrap();
    let start = Instant::now();
    while engine.download(id).unwrap().downloaded_bytes < 200_000 {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(20));
    }
    engine.pause(id);
    std::thread::sleep(Duration::from_millis(500));
    let had = engine.download(id).unwrap();
    assert_eq!(had.file_name, "Clip.mp4");
    engine.set_speed_limit(None);
    engine.resume(id);
    let end = ended(&engine, id);
    assert!(matches!(end, Status::Failed(_)), "{end:?}: Clip.mp4 is {:?}", std::fs::read_to_string(&had.path));
    assert_eq!(engine.download(id).unwrap().downloaded_bytes, had.downloaded_bytes, "what was there is kept");
}

#[test]
fn a_page_is_never_saved_as_the_video_it_names() {
    let at = server(|_, _| page(r#"<title>Clip</title><meta property="og:video" content="/clip.mp4">"#));
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path());
    let id = engine.add(&format!("http://{at}/watch")).unwrap();
    let end = ended(&engine, id);
    assert!(matches!(end, Status::Failed(_)), "{end:?}: {:?}", engine.download(id).unwrap().path);
}

#[test]
fn an_impossible_size_is_refused() {
    let at = server(|_, _| b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/18446744073709551615\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx".to_vec());
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path());
    let id = engine.add(&format!("http://{at}/a.bin")).unwrap();
    assert!(matches!(ended(&engine, id), Status::Failed(_)));
}

#[test]
fn a_torrent_link_that_never_answers_can_be_paused_and_tried_again() {
    let asked = Arc::new(AtomicU64::new(0));
    let count = asked.clone();
    let at = server(move |_, _| {
        count.fetch_add(1, Ordering::SeqCst);
        Vec::new()
    });
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path());
    let id = engine.add(&format!("http://{at}/a.torrent")).unwrap();
    let wait = |n: u64| {
        let start = Instant::now();
        while asked.load(Ordering::SeqCst) < n {
            assert!(start.elapsed() < Duration::from_secs(8), "asked {} times", asked.load(Ordering::SeqCst));
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait(1);
    engine.pause(id);
    engine.resume(id);
    wait(2);
}

#[test]
fn a_torrent_file_without_end_is_given_up_on() {
    let at = server(|_, _| {
        let mut out = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
        out.resize(80 << 20, b'0');
        out
    });
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path());
    let id = engine.add(&format!("http://{at}/a.torrent")).unwrap();
    let Status::Failed(why) = ended(&engine, id) else { panic!("not refused") };
    assert!(why.contains("too big"), "{why}");
}

#[test]
fn nothing_starts_before_the_app_has_set_its_limits() {
    let asked = Arc::new(AtomicU64::new(0));
    let count = asked.clone();
    let at = server(move |head, _| {
        count.fetch_add(1, Ordering::SeqCst);
        part(head, &[7; 1000])
    });
    let dir = tempfile::tempdir().unwrap();
    let state = format!(
        r#"{{"next_id":2,"selected_networks":null,"speed_limit":null,"max_active":3,"data_used":{{"net":5000}},"data_key":1,"data_period":"Never","downloads":[{{"id":1,"url":"http://{at}/a.bin","final_url":"","file_name":"a.bin","path":"","status":"Queued","total":null,"splittable":false,"validator":null,"block_size":0,"block_count":0,"blocks":{{"progress":{{}},"complete":false}},"added_at":0}}]}}"#
    );
    std::fs::create_dir_all(dir.path().join("state")).unwrap();
    std::fs::write(dir.path().join("state/engine.json"), state).unwrap();
    // As the app does: the engine first, its settings a moment later.
    let engine = engine(dir.path());
    std::thread::sleep(Duration::from_millis(100));
    engine.set_max_active(2);
    engine.set_data_caps([("net".to_string(), 1000)].into());
    assert!(matches!(ended(&engine, 1), Status::Failed(_)), "a network over its limit was used");
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}
