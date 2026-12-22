//! The engine against a real HTTP server on this machine: whole downloads, checked byte for
//! byte. As in Plexo's e2e tests, nothing here is retried: a download test that only passes
//! sometimes is a failing test.

use bandwidthgoblin_core::{DownloadView, Engine, EngineConfig, Network, NetworkKind, Status, PART_SUFFIX};
use sha2::{Digest, Sha256};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const MIB: usize = 1024 * 1024;

/// How the test server misbehaves.
#[derive(Default)]
struct Behaviour {
    /// Bytes a second down each connection; 0 is as fast as it goes.
    throttle: AtomicU64,
    /// Ignores Range and always sends the whole file with 200.
    no_ranges: AtomicBool,
    /// Every third ranged request is answered 503, and every fourth is cut off half way.
    chaos: AtomicBool,
    /// Answers everything 404.
    gone: AtomicBool,
    /// Until this many milliseconds after the server started, ranged requests are answered
    /// 429 with "Retry-After: 1".
    busy_until_ms: AtomicU64,
    /// The first, one-byte request is refused while busy too.
    busy_from_the_start: AtomicBool,
    refusals: AtomicU64,
    requests: AtomicU64,
    body_bytes: AtomicU64,
}

struct Server {
    addr: SocketAddr,
    data: Arc<Vec<u8>>,
    behaviour: Arc<Behaviour>,
    started: Instant,
    _runtime: tokio::runtime::Runtime,
}

impl Server {
    fn start(size: usize) -> Self {
        // Not compressible and not periodic, so a block written to the wrong place shows.
        let mut state = 0x2545F4914F6CDD1Du64;
        let data: Arc<Vec<u8>> = Arc::new(
            (0..size)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    (state >> 24) as u8
                })
                .collect(),
        );
        let behaviour = Arc::new(Behaviour::default());
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let listener = runtime.block_on(tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))).unwrap();
        let addr = listener.local_addr().unwrap();
        let (served, how) = (data.clone(), behaviour.clone());
        let started = Instant::now();
        runtime.spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else { return };
                tokio::spawn(serve(socket, served.clone(), how.clone(), started));
            }
        });
        Self { addr, data, behaviour, started, _runtime: runtime }
    }

    fn url(&self, name: &str) -> String {
        format!("http://{}/{name}", self.addr)
    }

    fn sha(&self) -> Vec<u8> {
        Sha256::digest(&self.data[..]).to_vec()
    }
}

async fn serve(mut socket: tokio::net::TcpStream, data: Arc<Vec<u8>>, how: Arc<Behaviour>, started: Instant) {
    let mut buffer = Vec::new();
    loop {
        // One request's head.
        let head_end = loop {
            if let Some(at) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                break at + 4;
            }
            let mut chunk = [0u8; 4096];
            match socket.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => buffer.extend_from_slice(&chunk[..n]),
            }
        };
        let head = String::from_utf8_lossy(&buffer[..head_end]).to_string();
        buffer.drain(..head_end);
        let count = how.requests.fetch_add(1, Ordering::Relaxed) + 1;

        let range = head
            .lines()
            .find_map(|line| line.to_ascii_lowercase().strip_prefix("range: bytes=").map(str::to_string))
            .and_then(|range| {
                let (from, to) = range.trim().split_once('-')?;
                let from: usize = from.parse().ok()?;
                let to: usize = if to.is_empty() { data.len() - 1 } else { to.parse().ok()? };
                Some((from, to.min(data.len() - 1)))
            })
            .filter(|_| !how.no_ranges.load(Ordering::Relaxed));

        if how.gone.load(Ordering::Relaxed) {
            let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n").await;
            continue;
        }
        // The one-byte probe is always answered, so chaos only hits the download itself.
        let probing = matches!(range, Some((0, 0)));
        if (!probing || how.busy_from_the_start.load(Ordering::Relaxed)) && (started.elapsed().as_millis() as u64) < how.busy_until_ms.load(Ordering::Relaxed) {
            how.refusals.fetch_add(1, Ordering::Relaxed);
            let _ = socket.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\n\r\n").await;
            continue;
        }
        let chaos = how.chaos.load(Ordering::Relaxed) && !probing;
        if chaos && count % 3 == 0 {
            let _ = socket.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n").await;
            continue;
        }
        let (status, from, to) = match range {
            Some((from, to)) => ("206 Partial Content", from, to),
            None => ("200 OK", 0, data.len() - 1),
        };
        let mut response = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nETag: \"test-v1\"\r\nContent-Disposition: attachment; filename=\"test file.bin\"\r\n",
            to - from + 1
        );
        if range.is_some() {
            response += &format!("Content-Range: bytes {from}-{to}/{}\r\n", data.len());
        }
        response += "\r\n";
        if socket.write_all(response.as_bytes()).await.is_err() {
            return;
        }
        let cut_at = if chaos && count % 4 == 0 { from + (to - from) / 2 } else { usize::MAX };
        let mut at = from;
        while at <= to {
            if at >= cut_at {
                return; // drops the connection mid-body
            }
            let end = (at + 16 * 1024).min(to + 1);
            if socket.write_all(&data[at..end]).await.is_err() {
                return;
            }
            how.body_bytes.fetch_add((end - at) as u64, Ordering::Relaxed);
            let throttle = how.throttle.load(Ordering::Relaxed);
            if throttle > 0 {
                tokio::time::sleep(Duration::from_secs_f64((end - at) as f64 / throttle as f64)).await;
            }
            at = end;
        }
    }
}

struct Fixture {
    engine: Engine,
    data: tempfile::TempDir,
    downloads: tempfile::TempDir,
}

/// Two "networks" that both leave through loopback: what the engine sees as two ways out.
fn two_networks() -> Vec<Network> {
    ["net-a", "net-b"]
        .map(|id| Network { id: id.into(), label: id.into(), kind: NetworkKind::Other, address: Ipv4Addr::LOCALHOST.into() })
        .to_vec()
}

fn engine_in(data: &Path, downloads: &Path) -> Engine {
    Engine::new(EngineConfig { data_dir: data.into(), download_dir: downloads.into(), networks: Some(two_networks()) }).unwrap()
}

fn fixture() -> Fixture {
    let (data, downloads) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    Fixture { engine: engine_in(data.path(), downloads.path()), data, downloads }
}

/// Waits until `done` says so, failing the test after `secs`.
fn wait_for(engine: &Engine, id: u64, secs: u64, what: &str, done: impl Fn(&DownloadView) -> bool) -> DownloadView {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let view = engine.download(id).expect("the download is listed");
        if done(&view) {
            return view;
        }
        if let Status::Failed(message) = &view.status {
            panic!("waiting for {what}, the download failed: {message}");
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}: {view:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn sha_of(path: &Path) -> Vec<u8> {
    Sha256::digest(std::fs::read(path).unwrap()).to_vec()
}

fn part_of(path: &Path) -> std::path::PathBuf {
    format!("{}{PART_SUFFIX}", path.display()).into()
}

#[test]
fn downloads_a_file_over_two_networks() {
    let server = Server::start(12 * MIB);
    // Slow enough per connection that both networks have to take part.
    server.behaviour.throttle.store(600_000, Ordering::Relaxed);
    let fx = fixture();
    let id = fx.engine.add(&server.url("whatever")).unwrap();
    let view = wait_for(&fx.engine, id, 60, "completion", |v| v.status == Status::Completed);

    assert_eq!(view.file_name, "test file.bin", "named by Content-Disposition");
    assert_eq!(view.path, fx.downloads.path().join("test file.bin"));
    assert_eq!(view.total_bytes, Some(12 * MIB as u64));
    assert_eq!(view.downloaded_bytes, 12 * MIB as u64);
    assert_eq!(sha_of(&view.path), server.sha(), "the file is byte-for-byte what the server has");
    assert!(!part_of(&view.path).exists(), "the part file is gone");
    assert_eq!(view.blocks.len(), 12);

    // Both networks delivered a real share, and the shares add up to the file.
    assert_eq!(view.by_network.len(), 2, "{:?}", view.by_network);
    assert_eq!(view.by_network.iter().map(|(_, bytes)| bytes).sum::<u64>(), 12 * MIB as u64);
    for (network, bytes) in &view.by_network {
        assert!(*bytes >= MIB as u64, "{network} delivered only {bytes} bytes");
    }
}

#[test]
fn pause_keeps_progress_and_resume_fetches_only_the_rest() {
    let server = Server::start(8 * MIB);
    server.behaviour.throttle.store(250_000, Ordering::Relaxed);
    let fx = fixture();
    let id = fx.engine.add(&server.url("a.bin")).unwrap();
    wait_for(&fx.engine, id, 30, "a third of the file", |v| v.downloaded_bytes > 3 * MIB as u64);

    fx.engine.pause(id);
    let paused = wait_for(&fx.engine, id, 5, "the pause", |v| v.status == Status::Paused && v.streams == 0);
    assert!(part_of(&paused.path).exists(), "the part file is kept");
    assert!(!paused.path.exists());
    std::thread::sleep(Duration::from_millis(400));
    let later = fx.engine.download(id).unwrap();
    assert_eq!(later.downloaded_bytes, paused.downloaded_bytes, "nothing arrives while paused");
    let sent_before = server.behaviour.body_bytes.load(Ordering::Relaxed);

    server.behaviour.throttle.store(0, Ordering::Relaxed);
    fx.engine.resume(id);
    let done = wait_for(&fx.engine, id, 30, "completion", |v| {
        assert!(v.downloaded_bytes >= paused.downloaded_bytes, "progress never goes backwards on resume");
        v.status == Status::Completed
    });
    assert_eq!(sha_of(&done.path), server.sha());

    // What was fetched after the resume is what was missing, not the whole file again.
    let sent_after = server.behaviour.body_bytes.load(Ordering::Relaxed) - sent_before;
    let missing = 8 * MIB as u64 - paused.downloaded_bytes;
    assert!(sent_after <= missing + MIB as u64, "re-fetched {sent_after} bytes for {missing} missing");
}

#[test]
fn a_download_carries_on_after_the_app_restarts() {
    let server = Server::start(8 * MIB);
    server.behaviour.throttle.store(250_000, Ordering::Relaxed);
    let (data, downloads) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());

    let engine = engine_in(data.path(), downloads.path());
    let id = engine.add(&server.url("a.bin")).unwrap();
    let before = wait_for(&engine, id, 30, "some of the file", |v| v.downloaded_bytes > 2 * MIB as u64);
    drop(engine); // the app closes mid-download
    // The server notices its old connections are gone on its next write to each; only what it
    // sends after that belongs to the restarted app.
    std::thread::sleep(Duration::from_millis(400));

    let sent_before = server.behaviour.body_bytes.load(Ordering::Relaxed);
    server.behaviour.throttle.store(0, Ordering::Relaxed);
    let engine = engine_in(data.path(), downloads.path());
    let restored = engine.download(id).expect("the download is still listed");
    assert!(restored.downloaded_bytes >= 2 * MIB as u64, "its progress was saved: {restored:?}");
    let done = wait_for(&engine, id, 30, "completion", |v| v.status == Status::Completed);
    assert_eq!(sha_of(&done.path), server.sha());
    let sent_after = server.behaviour.body_bytes.load(Ordering::Relaxed) - sent_before;
    assert!(sent_after <= 8 * MIB as u64 - before.downloaded_bytes + 2 * MIB as u64, "re-fetched {sent_after} bytes");
}

#[test]
fn a_server_without_ranges_still_downloads_in_one_piece() {
    let server = Server::start(3 * MIB);
    server.behaviour.no_ranges.store(true, Ordering::Relaxed);
    let fx = fixture();
    let id = fx.engine.add(&server.url("a.bin")).unwrap();
    let done = wait_for(&fx.engine, id, 30, "completion", |v| v.status == Status::Completed);
    assert_eq!(done.blocks.len(), 1);
    assert_eq!(sha_of(&done.path), server.sha());
}

#[test]
fn refusals_and_dropped_connections_dont_corrupt_the_file() {
    let server = Server::start(16 * MIB);
    server.behaviour.chaos.store(true, Ordering::Relaxed);
    server.behaviour.throttle.store(2_000_000, Ordering::Relaxed);
    let fx = fixture();
    let id = fx.engine.add(&server.url("a.bin")).unwrap();
    let done = wait_for(&fx.engine, id, 90, "completion", |v| v.status == Status::Completed);
    assert_eq!(done.downloaded_bytes, 16 * MIB as u64);
    assert_eq!(sha_of(&done.path), server.sha());
}

#[test]
fn a_busy_server_is_left_alone_for_as_long_as_it_asks() {
    let server = Server::start(4 * MIB);
    // Busy for the next 1.5 s, asking each time to be left alone for a second.
    let busy_until = server.started.elapsed().as_millis() as u64 + 1500;
    server.behaviour.busy_until_ms.store(busy_until, Ordering::Relaxed);
    let fx = fixture();
    let id = fx.engine.add(&server.url("a.bin")).unwrap();
    let done = wait_for(&fx.engine, id, 30, "completion", |v| v.status == Status::Completed);
    assert_eq!(sha_of(&done.path), server.sha());
    // Four streams started; each network stops asking once it is told to wait, so the server is
    // asked at most twice by each stream (once before the wait, once during the second round),
    // not hammered every few hundred milliseconds.
    let refusals = server.behaviour.refusals.load(Ordering::Relaxed);
    assert!((1..=8).contains(&refusals), "{refusals} requests were refused");
}

#[test]
fn a_server_too_busy_for_the_first_request_is_asked_again_later() {
    let server = Server::start(MIB);
    // Every request is refused (429) for the next 3 s, the very first one included.
    server.behaviour.busy_from_the_start.store(true, Ordering::Relaxed);
    server.behaviour.busy_until_ms.store(server.started.elapsed().as_millis() as u64 + 3000, Ordering::Relaxed);
    let fx = fixture();
    let id = fx.engine.add(&server.url("a.bin")).unwrap();
    let done = wait_for(&fx.engine, id, 30, "completion", |v| v.status == Status::Completed);
    assert_eq!(sha_of(&done.path), server.sha());
    // It waited instead of asking over and over: a handful of refusals, not hundreds.
    let refusals = server.behaviour.refusals.load(Ordering::Relaxed);
    assert!((1..=6).contains(&refusals), "{refusals} requests were refused");
}

#[test]
fn a_network_at_its_data_limit_is_left_alone_and_the_count_outlives_the_app() {
    let server = Server::start(12 * MIB);
    server.behaviour.throttle.store(600_000, Ordering::Relaxed);
    let (data, downloads) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let engine = engine_in(data.path(), downloads.path());
    let limited = engine.networks()[0].network.id.clone();
    engine.set_data_caps([(limited.clone(), 2 * MIB as u64)].into());
    let id = engine.add(&server.url("a.bin")).unwrap();
    let view = wait_for(&engine, id, 90, "completion", |v| v.status == Status::Completed);
    assert_eq!(sha_of(&view.path), server.sha());
    // It stopped at its limit, give or take the pieces already on their way; the other finished the file.
    let brought = view.by_network.iter().find(|(id, _)| *id == limited).map_or(0, |(_, bytes)| *bytes);
    assert!((2 * MIB as u64..=6 * MIB as u64).contains(&brought), "the limited network brought {brought} bytes");
    let seen = engine.networks().into_iter().find(|n| n.network.id == limited).unwrap();
    assert!(seen.over_limit && seen.used_bytes >= 2 * MIB as u64, "{} used, over: {}", seen.used_bytes, seen.over_limit);
    let used = seen.used_bytes;
    drop(engine);

    // The app opens again: the count is still there, and with every network at its limit nothing is fetched.
    let engine = engine_in(data.path(), downloads.path());
    let again = engine.networks();
    assert_eq!(again.iter().find(|n| n.network.id == limited).unwrap().used_bytes, used);
    engine.set_data_caps(again.iter().map(|n| (n.network.id.clone(), 1)).collect());
    let id = engine.add(&server.url("b.bin")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Status::Failed(message) = engine.download(id).unwrap().status {
            assert!(message.contains("data limit"), "{message}");
            break;
        }
        assert!(Instant::now() < deadline, "never stopped");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Starting the count again lets downloads through.
    engine.reset_data_used(None);
    engine.set_data_caps(Default::default());
    engine.resume(id);
    wait_for_or_fail(&engine, id);
}

fn wait_for_or_fail(engine: &Engine, id: u64) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while engine.download(id).unwrap().status != Status::Completed {
        assert!(Instant::now() < deadline, "never finished: {:?}", engine.download(id).unwrap().status);
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_missing_file_fails_with_a_plain_message() {
    let server = Server::start(MIB);
    server.behaviour.gone.store(true, Ordering::Relaxed);
    let fx = fixture();
    let id = fx.engine.add(&server.url("a.bin")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Status::Failed(message) = fx.engine.download(id).unwrap().status {
            assert!(message.contains("isn't there"), "{message}");
            break;
        }
        assert!(Instant::now() < deadline, "never failed");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(std::fs::read_dir(fx.downloads.path()).unwrap().next().is_none(), "nothing was created");
}

#[test]
fn removing_a_download_deletes_its_part_file() {
    let server = Server::start(8 * MIB);
    server.behaviour.throttle.store(200_000, Ordering::Relaxed);
    let fx = fixture();
    let id = fx.engine.add(&server.url("a.bin")).unwrap();
    let view = wait_for(&fx.engine, id, 30, "some of the file", |v| v.downloaded_bytes > MIB as u64);
    assert!(part_of(&view.path).exists());

    fx.engine.remove(id, true);
    assert!(fx.engine.download(id).is_none());
    // Gone at once, not only when the streams have wound down: the app may be closed right after.
    #[cfg(unix)]
    assert!(!part_of(&view.path).exists(), "the part file outlived the removal");
    let deadline = Instant::now() + Duration::from_secs(5);
    while part_of(&view.path).exists() {
        assert!(Instant::now() < deadline, "the part file was left behind");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!view.path.exists());
    assert!(fx.data.path().join("engine.json").exists() || fx.engine.downloads().is_empty());
}

#[test]
fn the_speed_limit_holds() {
    let server = Server::start(3 * MIB);
    let fx = fixture();
    fx.engine.set_speed_limit(Some(MIB as u64));
    let started = Instant::now();
    let id = fx.engine.add(&server.url("a.bin")).unwrap();
    wait_for(&fx.engine, id, 30, "completion", |v| v.status == Status::Completed);
    let secs = started.elapsed().as_secs_f64();
    // 3 MiB at 1 MiB/s: about 3 s. Unlimited, loopback does it in milliseconds.
    assert!((2.5..6.0).contains(&secs), "took {secs:.2}s");
}

#[test]
fn the_queue_runs_only_as_many_as_allowed() {
    let server = Server::start(4 * MIB);
    server.behaviour.throttle.store(300_000, Ordering::Relaxed);
    let fx = fixture();
    fx.engine.set_max_active(1);
    let first = fx.engine.add(&server.url("a.bin")).unwrap();
    let second = fx.engine.add(&server.url("a.bin")).unwrap();
    wait_for(&fx.engine, first, 30, "the first to start", |v| v.downloaded_bytes > 0);
    assert_eq!(fx.engine.download(second).unwrap().status, Status::Queued, "the second waits its turn");

    server.behaviour.throttle.store(0, Ordering::Relaxed);
    let a = wait_for(&fx.engine, first, 30, "the first", |v| v.status == Status::Completed);
    let b = wait_for(&fx.engine, second, 30, "the second", |v| v.status == Status::Completed);
    // Same name from the server: the second gets its own file rather than overwriting.
    assert_eq!(a.path.file_name().unwrap(), "test file.bin");
    assert_eq!(b.path.file_name().unwrap(), "test file (1).bin");
    assert_eq!(sha_of(&b.path), server.sha());
}

#[test]
fn only_http_links_are_accepted() {
    let fx = fixture();
    assert!(fx.engine.add("not a link").is_err());
    assert!(fx.engine.add("ftp://example.com/file").is_err());
    assert!(fx.engine.downloads().is_empty());
}
