//! A video in pieces, from a real HTTP server on this machine to the finished file.

use bandwidthgoblin_core::{Engine, EngineConfig, Network, NetworkKind, Status, VideoPrefs};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Serves `files` by path. With `whole`, Range is ignored, as some servers of small pieces do.
fn serve(files: HashMap<String, Vec<u8>>, whole: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    let files = Arc::new(files);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let files = files.clone();
            std::thread::spawn(move || {
                let mut stream = stream;
                let mut asked = Vec::new();
                let mut buf = [0u8; 4096];
                while !asked.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(n) if n > 0 => asked.extend_from_slice(&buf[..n]),
                        _ => return,
                    }
                }
                let asked = String::from_utf8_lossy(&asked).into_owned();
                let path = asked.split(' ').nth(1).unwrap_or("").to_string();
                let range = asked.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("range: bytes=").map(str::to_string)).filter(|_| !whole);
                let kind = if path.ends_with("html") { "text/html" } else { "application/octet-stream" };
                let answer = match (files.get(&path), range) {
                    (None, _) => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
                    (Some(body), None) => [format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes(), body.clone()].concat(),
                    (Some(body), Some(range)) => {
                        let (from, to) = range.trim().split_once('-').unwrap();
                        let (from, to) = (from.parse::<usize>().unwrap(), to.parse::<usize>().unwrap().min(body.len() - 1));
                        [format!("HTTP/1.1 206 Partial Content\r\nContent-Type: {kind}\r\nContent-Range: bytes {from}-{to}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len(), to + 1 - from).into_bytes(), body[from..=to].to_vec()].concat()
                    }
                };
                let _ = stream.write_all(&answer);
            });
        }
    });
    at
}

/// Bare AAC frames whose contents count up, `count` of them from number `from`.
fn sound(from: u32, count: u32) -> Vec<u8> {
    let mut all = Vec::new();
    for n in from..from + count {
        let whole = 400 + 7usize;
        all.extend([0xff, 0xf1, 1 << 6 | 3 << 2, 2 << 6 | (whole >> 11) as u8, (whole >> 3) as u8, (whole << 5) as u8 | 0x1f, 0xfc]);
        all.extend(n.to_be_bytes().repeat(100));
    }
    all
}

fn run(at: &str, page: &str, prefs: VideoPrefs) -> (Status, Vec<u8>, String, Vec<(String, u64)>) {
    let dir = tempfile::tempdir().unwrap();
    // Two ways to the same machine stand in for two networks.
    let networks = ["one", "two"].map(|id| Network { id: id.into(), label: id.into(), kind: NetworkKind::Other, address: "127.0.0.1".parse().unwrap() }).to_vec();
    let engine = Engine::new(EngineConfig { data_dir: dir.path().join("data"), download_dir: dir.path().to_path_buf(), networks: Some(networks) }).unwrap();
    engine.set_video_prefs(prefs);
    let id = engine.add(&format!("{at}{page}")).unwrap();
    let began = Instant::now();
    loop {
        let view = engine.download(id).unwrap();
        if matches!(view.status, Status::Completed | Status::Failed(_)) {
            let file = std::fs::read(&view.path).unwrap_or_default();
            // Nothing made on the way is left behind.
            let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().map(|f| f.file_name().into_string().unwrap()).filter(|n| n != "data" && *n != view.file_name).collect();
            assert!(view.status != Status::Completed || left.is_empty(), "{left:?}");
            return (view.status, file, view.file_name, view.by_network);
        }
        assert!(began.elapsed() < Duration::from_secs(30), "{view:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn film() -> HashMap<String, Vec<u8>> {
    let mut list = "#EXTM3U\n#EXT-X-TARGETDURATION:22\n".to_string();
    let mut files = HashMap::new();
    for i in 0..12u32 {
        list += &format!("#EXTINF:21.33333,\np/{i}.aac?sig=x\n");
        files.insert(format!("/film/p/{i}.aac?sig=x"), sound(i * 1000, 1000));
    }
    files.insert("/film/index.m3u8".to_string(), (list.clone() + "#EXT-X-ENDLIST\n").into_bytes());
    files.insert("/film/live.m3u8".to_string(), list.into_bytes());
    files.insert("/watch.html".to_string(), br#"<title>My film</title><script>player.setup({"file":"\/film\/index.m3u8","backup":"HOST\/film\/index.m3u8"})</script>"#.to_vec());
    files
}

/// Every frame is there once, in order.
fn check(file: &[u8]) {
    let at = file.len() - 12_000 * 400;
    for n in 0..12_000u32 {
        let from = at + n as usize * 400;
        assert_eq!(file[from..from + 400], n.to_be_bytes().repeat(100)[..], "frame {n}");
    }
}

#[test]
fn pieces_become_one_file_over_both_networks() {
    let at = serve(film(), false);
    let (status, file, name, by_network) = run(&at, "/film/index.m3u8", VideoPrefs::default());
    assert_eq!(status, Status::Completed);
    assert_eq!(name, "film.mp4");
    check(&file);
    assert_eq!(by_network.len(), 2, "{by_network:?}");
}

#[test]
fn a_server_without_ranges_still_works() {
    let at = serve(film(), true);
    let (status, file, _, _) = run(&at, "/film/index.m3u8", VideoPrefs::default());
    assert_eq!(status, Status::Completed);
    check(&file);
}

#[test]
fn a_page_that_names_a_playlist_gives_its_video() {
    let mut files = film();
    // The address is only known once the server is up, so the page is on a server of its own.
    let at = serve(files.clone(), false);
    let page = String::from_utf8(files.remove("/watch.html").unwrap()).unwrap().replace("HOST", &at.replace('/', "\\/"));
    let pages = serve(HashMap::from([("/watch.html".to_string(), page.into_bytes())]), false);
    let (status, file, name, _) = run(&pages, "/watch.html", VideoPrefs { audio_only: true, ..Default::default() });
    assert_eq!(status, Status::Completed);
    assert_eq!(name, "My film.m4a");
    check(&file);
}

#[test]
fn a_live_stream_is_refused() {
    let at = serve(film(), false);
    let (status, ..) = run(&at, "/film/live.m3u8", VideoPrefs::default());
    assert!(matches!(status, Status::Failed(why) if why.contains("live")));
}

#[test]
fn progress_outlives_a_restart() {
    let at = serve(film(), false);
    let dir = tempfile::tempdir().unwrap();
    let network = Network { id: "one".into(), label: "one".into(), kind: NetworkKind::Other, address: "127.0.0.1".parse().unwrap() };
    let start = || Engine::new(EngineConfig { data_dir: dir.path().join("data"), download_dir: dir.path().to_path_buf(), networks: Some(vec![network.clone()]) }).unwrap();
    let engine = start();
    engine.set_speed_limit(Some(2_000_000));
    let id = engine.add(&format!("{at}/film/index.m3u8")).unwrap();
    let wait = |engine: &Engine, done: &dyn Fn(&bandwidthgoblin_core::DownloadView) -> bool| {
        let began = Instant::now();
        while !done(&engine.download(id).unwrap()) {
            assert!(began.elapsed() < Duration::from_secs(30), "{:?}", engine.download(id));
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait(&engine, &|v| v.downloaded_bytes > 1_500_000);
    engine.pause(id);
    std::thread::sleep(Duration::from_millis(500));
    let had = engine.download(id).unwrap().downloaded_bytes;
    drop(engine);
    let engine = start();
    assert_eq!(engine.download(id).unwrap().downloaded_bytes, had);
    engine.set_speed_limit(None);
    engine.resume(id);
    // It goes on from there rather than from nothing.
    wait(&engine, &|v| v.status == Status::Downloading || v.status == Status::Completed);
    assert!(engine.download(id).unwrap().downloaded_bytes >= had);
    wait(&engine, &|v| v.status == Status::Completed);
    check(&std::fs::read(engine.download(id).unwrap().path).unwrap());
}
