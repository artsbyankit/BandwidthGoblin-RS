//! Finding a torrent's peers through every network in use.
//!
//! The torrent library announces and looks peers up over whatever route the OS picks, once.
//! Here each network asks for itself: every tracker is announced to from every network (HTTP
//! ones, and UDP ones as in BEP 15), and each network has its own place in the DHT. A tracker
//! or a peer list only one network can reach is then still found.
//!
//! The library has no call to hand it a peer, but it does take peers from trackers. So the
//! peers found here are handed over by a tiny tracker of our own, on this computer only, which
//! is the one tracker the library is told about ([`PeerSearch::link`]).

use crate::relay::Route;
use futures_util::StreamExt;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Notify};
use tokio_util::sync::CancellationToken;

/// Open trackers anyone may use, added to torrents that aren't private.
const PUBLIC_TRACKERS: &[&str] = &[
    "udp://tracker.opentrackr.org:1337/announce",
    "udp://open.demonii.com:1337/announce",
    "udp://open.stealth.si:80/announce",
    "udp://tracker.torrent.eu.org:451/announce",
    "udp://exodus.desync.com:6969/announce",
    "udp://explodie.org:6969/announce",
    "http://tracker.opentrackr.org:1337/announce",
];
/// A torrent naming more trackers than this has the rest left out.
const MOST_TRACKERS: usize = 50;
/// Far more peers than one torrent ever connects to: a tracker making them up is stopped here.
const MOST_PEERS: usize = 20_000;
/// Trackers want a port. Nothing listens on it: peers are only ever connected to from here.
const PORT: u16 = 4240;
/// "Left to download" while the size isn't known yet. Not zero, which would say "I have it all"
/// and be answered with no seeds.
const LEFT_UNKNOWN: u64 = 1 << 30;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A number nobody can guess, good enough for transaction ids and a private address.
fn random() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish()
}

/// One network to search through.
#[derive(Clone)]
pub struct Way {
    pub route: Route,
    /// The HTTP client bound to it.
    pub client: reqwest::Client,
}

impl Way {
    fn open(&self) -> bool {
        !self.route.closed.load(Ordering::Relaxed)
    }
    /// A network that only leads to this computer (tests).
    fn loopback(&self) -> bool {
        self.route.address.is_some_and(|a| a.is_loopback())
    }
    /// Whether an address is out on the internet: nothing is announced on the local network,
    /// and a peer list can't point the app at the router.
    fn may_reach(&self, ip: IpAddr) -> bool {
        self.loopback() || on_the_internet(ip)
    }
    fn count(&self, bytes: usize) {
        self.route.sent.fetch_add(bytes as u64, Ordering::Relaxed);
    }
}

fn on_the_internet(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            // 100.64.0.0/10 is a phone company's or VPN's own inner network.
            !(v4.is_private() || v4.is_loopback() || v4.is_link_local() || v4.is_multicast() || v4.is_broadcast() || a == 0 || a >= 240 || (a == 100 && (64..128).contains(&b)))
        }
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => on_the_internet(IpAddr::V4(v4)),
            None => (v6.segments()[0] & 0xe000) == 0x2000,
        },
    }
}

// ---- what a torrent says about itself ----

/// What has to be known of a magnet link or torrent file before the library gets it.
pub struct Described {
    pub trackers: Vec<String>,
    /// Private: only its own trackers may be asked, nothing else.
    pub private: bool,
}

/// The trackers a magnet link names. Whether it is private shows only once its details arrive.
pub fn describe_magnet(link: &str) -> Described {
    let trackers = url::Url::parse(link).map(|u| u.query_pairs().filter(|(k, _)| k == "tr" || k.starts_with("tr.")).map(|(_, v)| v.into_owned()).collect()).unwrap_or_default();
    Described { trackers, private: false }
}

/// The magnet link with `tracker` as its only tracker.
pub fn magnet_with(link: &str, tracker: &str) -> String {
    let (head, query) = link.split_once('?').unwrap_or((link, ""));
    let kept = query.split('&').filter(|part| {
        // Read as the library will read it: "t%72" is "tr" too.
        let plain = percent_encoding::percent_decode_str(part).decode_utf8_lossy().to_ascii_lowercase();
        let (key, value) = plain.split_once('=').unwrap_or((&plain, ""));
        // "so" chooses files by number, and the library lists every number of a range like
        // 0-99999999999: one that could fill the memory is left out.
        let endless = key == "so" && (value.len() > 2000 || value.split(|c: char| !c.is_ascii_digit()).any(|n| n.len() > 4));
        !part.is_empty() && key != "tr" && !key.starts_with("tr.") && !endless
    });
    let tracker = format!("tr={}", percent_encoding::utf8_percent_encode(tracker, percent_encoding::NON_ALPHANUMERIC));
    format!("{head}?{}", kept.chain([tracker.as_str()]).collect::<Vec<_>>().join("&"))
}

pub fn describe_file(bytes: &[u8]) -> Option<Described> {
    let root = parse(bytes)?;
    let private = matches!(root.get(b"info")?.get(b"private"), Some(Value::Int(1)));
    let mut trackers: Vec<String> = Vec::new();
    let mut add = |value: &Value| {
        if let Value::Bytes(raw) = value {
            trackers.extend(std::str::from_utf8(raw).ok().map(str::to_string));
        }
    };
    root.get(b"announce").into_iter().for_each(&mut add);
    if let Some(Value::List(tiers)) = root.get(b"announce-list") {
        for tier in tiers {
            if let Value::List(tier) = tier {
                tier.iter().for_each(&mut add);
            }
        }
    }
    Some(Described { trackers, private })
}

/// The torrent file with `tracker` as its only tracker. The part that gives the torrent its
/// identity ("info") is copied as it is.
pub fn file_with(bytes: &[u8], tracker: &str) -> Option<Vec<u8>> {
    let Value::Dict(entries) = parse(bytes)? else { return None };
    let (_, _, info) = entries.iter().find(|(key, ..)| *key == b"info")?;
    let mut out = format!("d8:announce{}:{tracker}4:info", tracker.len()).into_bytes();
    out.extend_from_slice(info);
    out.push(b'e');
    Some(out)
}

/// A value in BitTorrent's own notation.
#[derive(Debug, PartialEq)]
enum Value<'a> {
    Int(i64),
    Bytes(&'a [u8]),
    List(Vec<Value<'a>>),
    /// Key, value, and the value as written.
    Dict(Vec<(&'a [u8], Value<'a>, &'a [u8])>),
}

impl<'a> Value<'a> {
    fn get(&self, key: &[u8]) -> Option<&Value<'a>> {
        match self {
            Value::Dict(entries) => entries.iter().find(|(k, ..)| *k == key).map(|(_, v, _)| v),
            _ => None,
        }
    }
    fn int(&self) -> Option<i64> {
        if let Value::Int(n) = self { Some(*n) } else { None }
    }
}

fn parse(bytes: &[u8]) -> Option<Value<'_>> {
    parse_value(bytes, 0).map(|(value, _)| value)
}

/// The value at the start of `s`, and what follows it.
fn parse_value(s: &[u8], depth: usize) -> Option<(Value<'_>, &[u8])> {
    // Nested deeper than any real torrent: made to exhaust the stack.
    if depth > 32 {
        return None;
    }
    match s.first()? {
        b'i' => {
            let end = s.iter().position(|b| *b == b'e')?;
            Some((Value::Int(std::str::from_utf8(&s[1..end]).ok()?.parse().ok()?), &s[end + 1..]))
        }
        b'0'..=b'9' => {
            let (text, rest) = parse_text(s)?;
            Some((Value::Bytes(text), rest))
        }
        b'l' => {
            let (mut rest, mut items) = (&s[1..], Vec::new());
            while *rest.first()? != b'e' {
                let (item, after) = parse_value(rest, depth + 1)?;
                items.push(item);
                rest = after;
            }
            Some((Value::List(items), &rest[1..]))
        }
        b'd' => {
            let (mut rest, mut entries) = (&s[1..], Vec::new());
            while *rest.first()? != b'e' {
                let (key, at) = parse_text(rest)?;
                let (value, after) = parse_value(at, depth + 1)?;
                entries.push((key, value, &at[..at.len() - after.len()]));
                rest = after;
            }
            Some((Value::Dict(entries), &rest[1..]))
        }
        _ => None,
    }
}

fn parse_text(s: &[u8]) -> Option<(&[u8], &[u8])> {
    let colon = s.iter().take(12).position(|b| *b == b':')?;
    let len: usize = std::str::from_utf8(&s[..colon]).ok()?.parse().ok()?;
    let rest = &s[colon + 1..];
    (len <= rest.len()).then(|| rest.split_at(len))
}

// ---- talking to a tracker ----

#[derive(Clone, Copy, PartialEq, Debug)]
enum Event {
    None = 0,
    Completed = 1,
    Started = 2,
    Stopped = 3,
}

/// What an announce says about us.
#[derive(Clone, Copy)]
struct Announce {
    info_hash: [u8; 20],
    peer_id: [u8; 20],
    downloaded: u64,
    left: u64,
    uploaded: u64,
    event: Event,
    key: u32,
}

#[derive(Debug, PartialEq)]
struct Answer {
    /// How long the tracker wants to be left alone.
    interval: Duration,
    peers: Vec<SocketAddr>,
}

fn compact_peers(raw: &[u8], v6: bool) -> Vec<SocketAddr> {
    raw.chunks_exact(if v6 { 18 } else { 6 })
        .map(|peer| {
            let (ip, port) = peer.split_at(peer.len() - 2);
            let ip = match <[u8; 4]>::try_from(ip) {
                Ok(v4) => IpAddr::V4(Ipv4Addr::from(v4)),
                Err(_) => IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(ip).expect("16 bytes"))),
            };
            SocketAddr::new(ip, u16::from_be_bytes([port[0], port[1]]))
        })
        .collect()
}

fn udp_connect_packet(transaction: u32) -> Vec<u8> {
    let mut out = 0x41727101980u64.to_be_bytes().to_vec();
    out.extend(0u32.to_be_bytes());
    out.extend(transaction.to_be_bytes());
    out
}

fn udp_announce_packet(connection: u64, transaction: u32, a: &Announce) -> Vec<u8> {
    let mut out = connection.to_be_bytes().to_vec();
    out.extend(1u32.to_be_bytes());
    out.extend(transaction.to_be_bytes());
    out.extend(a.info_hash);
    out.extend(a.peer_id);
    out.extend(a.downloaded.to_be_bytes());
    out.extend(a.left.to_be_bytes());
    out.extend(a.uploaded.to_be_bytes());
    out.extend((a.event as u32).to_be_bytes());
    out.extend(0u32.to_be_bytes()); // our address: the one it comes from
    out.extend(a.key.to_be_bytes());
    out.extend((-1i32).to_be_bytes()); // as many peers as it likes to give
    out.extend(PORT.to_be_bytes());
    out
}

/// The body of a UDP tracker's answer to `transaction`: `None` if it answers something else,
/// an error if the tracker refused.
fn udp_body(packet: &[u8], transaction: u32, action: u32) -> Option<Result<&[u8], String>> {
    let word = |at: usize| packet.get(at..at + 4).map(|w| u32::from_be_bytes(w.try_into().expect("4 bytes")));
    if word(4)? != transaction {
        return None;
    }
    match word(0)? {
        3 => Some(Err(String::from_utf8_lossy(&packet[8..]).into_owned())),
        got if got == action => Some(Ok(&packet[8..])),
        _ => None,
    }
}

fn udp_answer(body: &[u8], v6: bool) -> Option<Answer> {
    let interval = u32::from_be_bytes(body.get(..4)?.try_into().ok()?);
    // Then how many have part of it and how many all of it.
    Some(Answer { interval: Duration::from_secs(interval as u64), peers: compact_peers(body.get(12..)?, v6) })
}

fn http_answer(body: &[u8]) -> Result<Answer, String> {
    let root = parse(body).ok_or("not a tracker's answer")?;
    if let Some(Value::Bytes(reason)) = root.get(b"failure reason") {
        return Err(String::from_utf8_lossy(reason).into_owned());
    }
    let interval = root.get(b"min interval").or(root.get(b"interval")).and_then(Value::int).unwrap_or(1800);
    let mut peers = match root.get(b"peers") {
        Some(Value::Bytes(raw)) => compact_peers(raw, false),
        Some(Value::List(list)) => list
            .iter()
            .filter_map(|peer| {
                let Some(Value::Bytes(ip)) = peer.get(b"ip") else { return None };
                Some(SocketAddr::new(std::str::from_utf8(ip).ok()?.parse().ok()?, peer.get(b"port")?.int()?.try_into().ok()?))
            })
            .collect(),
        _ => Vec::new(),
    };
    if let Some(Value::Bytes(raw)) = root.get(b"peers6") {
        peers.extend(compact_peers(raw, true));
    }
    Ok(Answer { interval: Duration::from_secs(interval.max(0) as u64), peers })
}

fn http_address(tracker: &url::Url, a: &Announce) -> url::Url {
    let raw = |bytes: &[u8]| percent_encoding::percent_encode(bytes, percent_encoding::NON_ALPHANUMERIC).to_string();
    let mut query = tracker.query().map(|q| format!("{q}&")).unwrap_or_default();
    query += &format!("info_hash={}&peer_id={}&port={PORT}&uploaded={}&downloaded={}&left={}&compact=1&numwant=200&key={}", raw(&a.info_hash), raw(&a.peer_id), a.uploaded, a.downloaded, a.left, a.key);
    match a.event {
        Event::None => {}
        Event::Started => query += "&event=started",
        Event::Completed => query += "&event=completed",
        Event::Stopped => query += "&event=stopped",
    }
    let mut address = tracker.clone();
    address.set_query(Some(&query));
    address
}

async fn announce(way: &Way, tracker: &url::Url, a: &Announce) -> Result<Answer, String> {
    let host = tracker.host_str().ok_or("no host")?.trim_matches(['[', ']']);
    let udp = tracker.scheme() == "udp";
    let port = tracker.port_or_known_default().ok_or("no port")?;
    let found: Vec<SocketAddr> = tokio::time::timeout(Duration::from_secs(10), tokio::net::lookup_host((host, port))).await.map_err(|_| "no such host")?.map_err(|e| e.to_string())?.filter(|to| way.may_reach(to.ip())).collect();
    if found.is_empty() {
        return Err("not on the internet".to_string());
    }
    if !udp {
        let mut response = way.client.get(http_address(tracker, a)).timeout(Duration::from_secs(20)).send().await.map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(response.status().to_string());
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
            body.extend_from_slice(&chunk);
            way.count(chunk.len());
            if body.len() > 1 << 20 {
                return Err("too long an answer".to_string());
            }
        }
        return http_answer(&body);
    }
    // Its IPv4 and its IPv6 side know different peers.
    let ask = |v6: bool| {
        let to = found.iter().copied().find(|to| to.is_ipv6() == v6);
        async move { udp_announce(way, to.ok_or("no such address")?, a).await }
    };
    match tokio::join!(ask(false), ask(true)) {
        (Ok(mut four), Ok(six)) => {
            four.peers.extend(six.peers);
            Ok(four)
        }
        (four, six) => four.or_else(|e| six.map_err(|_| e)),
    }
}

async fn udp_announce(way: &Way, to: SocketAddr, a: &Announce) -> Result<Answer, String> {
    let socket = crate::relay::udp_via(&way.route, to.is_ipv6()).await.map_err(|e| e.to_string())?;
    socket.connect(to).await.map_err(|e| e.to_string())?;
    let connected = udp_ask(way, &socket, 0, udp_connect_packet).await?;
    let connection = u64::from_be_bytes(connected.get(..8).ok_or("cut short")?.try_into().expect("8 bytes"));
    let body = udp_ask(way, &socket, 1, |t| udp_announce_packet(connection, t, a)).await?;
    udp_answer(&body, to.is_ipv6()).ok_or_else(|| "cut short".to_string())
}

/// Sends a packet and waits for its answer; a lost one is sent once more.
async fn udp_ask(way: &Way, socket: &tokio::net::UdpSocket, action: u32, packet: impl Fn(u32) -> Vec<u8>) -> Result<Vec<u8>, String> {
    let mut buffer = vec![0u8; 8192];
    for wait in [3, 8] {
        let transaction = random() as u32;
        let out = packet(transaction);
        way.count(socket.send(&out).await.map_err(|e| e.to_string())?);
        let answered = tokio::time::timeout(Duration::from_secs(wait), async {
            loop {
                let read = socket.recv(&mut buffer).await.map_err(|e| e.to_string())?;
                way.count(read);
                if let Some(body) = udp_body(&buffer[..read], transaction, action) {
                    return body.map(<[u8]>::to_vec);
                }
            }
        });
        if let Ok(answer) = answered.await {
            return answer;
        }
    }
    Err("no answer".to_string())
}

// ---- each network's place in the DHT ----

/// The DHT nodes running now, one for each network, shared by the torrents that need them. One
/// stops when the last torrent using it does, so an idle app sends nothing.
#[derive(Default)]
pub struct DhtNodes(Mutex<HashMap<String, Weak<DhtNode>>>);

struct DhtNode {
    dht: librqbit::dht::Dht,
    _stop: tokio_util::sync::DropGuard,
}

impl DhtNodes {
    async fn on(&self, route: &Route) -> Result<Arc<DhtNode>, String> {
        let running = lock(&self.0).get(&route.id).and_then(Weak::upgrade);
        if let Some(node) = running {
            return Ok(node);
        }
        use librqbit::dht::{DhtBuilder, DhtConfig};
        // Where a socket can't be bound to a device, its source address picks the route.
        let by_address = !crate::net::DEVICE_BINDING;
        let device = if route.id == "default" || by_address { None } else { Some(librqbit_dualstack_sockets::BindDevice::new_from_name(&route.id).map_err(|e| e.to_string())?) };
        let stop = CancellationToken::new();
        let config = DhtConfig {
            bind_device: device.as_ref(),
            listen_addr: route.address.filter(|_| by_address).map(|address| SocketAddr::new(address, 0)),
            cancellation_token: Some(stop.clone()),
            ..Default::default()
        };
        let dht = DhtBuilder::with_config(config).await.map_err(|e| e.to_string())?;
        let node = Arc::new(DhtNode { dht, _stop: stop.drop_guard() });
        // Another torrent may have started one meanwhile: that one is kept.
        let mut nodes = lock(&self.0);
        if let Some(other) = nodes.get(&route.id).and_then(Weak::upgrade) {
            return Ok(other);
        }
        nodes.insert(route.id.clone(), Arc::downgrade(&node));
        Ok(node)
    }
}

// ---- the search ----

#[derive(Default)]
struct Found {
    /// In the order they were found, each once.
    peers: Vec<SocketAddr>,
    seen: HashSet<SocketAddr>,
    by_network: HashMap<String, HashSet<SocketAddr>>,
}

struct Shared {
    ways: Vec<Way>,
    trackers: Vec<url::Url>,
    /// Trackers of ours, not the torrent's.
    extra: Vec<url::Url>,
    nodes: Arc<DhtNodes>,
    found: Mutex<Found>,
    /// Something was found.
    news: Notify,
    started: AtomicBool,
    private: AtomicBool,
    /// Downloaded, left, uploaded.
    progress: [AtomicU64; 3],
    /// Every piece came in here and now, which trackers are told once.
    done: AtomicBool,
    /// Turns true when it is finished and will be seeded: every tracker is asked again at once.
    seeding: watch::Sender<bool>,
    key: u32,
    stop: CancellationToken,
    /// Ends what a private torrent may not have.
    stop_open: CancellationToken,
}

/// The search for one torrent's peers. It ends, and the trackers are told, when dropped.
pub struct PeerSearch {
    shared: Arc<Shared>,
    /// Where the library asks for the peers.
    pub link: String,
    pub port: u16,
}

impl Drop for PeerSearch {
    fn drop(&mut self) {
        self.shared.stop.cancel();
    }
}

impl PeerSearch {
    /// Gets ready to search through `ways`. The search starts when the library first asks at
    /// `link`: it says then which torrent it is.
    pub async fn start(ways: Vec<Way>, torrent: Described, nodes: Arc<DhtNodes>) -> std::io::Result<PeerSearch> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let usable = |t: &str| url::Url::parse(t.trim()).ok().filter(|t| matches!(t.scheme(), "udp" | "http" | "https") && t.host_str().is_some());
        // The same tracker with and without its usual path is one tracker.
        let same = |t: &url::Url| (t.scheme().to_string(), t.host_str().map(str::to_ascii_lowercase), t.port_or_known_default(), t.path().trim_end_matches('/').trim_end_matches("/announce").to_string(), t.query().map(str::to_string));
        let mut known = HashSet::new();
        let trackers: Vec<url::Url> = torrent.trackers.iter().filter_map(|t| usable(t)).filter(|t| known.insert(same(t))).take(MOST_TRACKERS).collect();
        let extra = if torrent.private || ways.iter().all(Way::loopback) { Vec::new() } else { PUBLIC_TRACKERS.iter().filter_map(|t| usable(t)).filter(|t| known.insert(same(t))).collect() };
        let stop = CancellationToken::new();
        let shared = Arc::new(Shared {
            ways,
            trackers,
            extra,
            nodes,
            found: Default::default(),
            news: Notify::new(),
            started: AtomicBool::new(false),
            private: AtomicBool::new(torrent.private),
            progress: [AtomicU64::new(0), AtomicU64::new(LEFT_UNKNOWN), AtomicU64::new(0)],
            done: AtomicBool::new(false),
            seeding: watch::Sender::new(false),
            key: random() as u32,
            stop_open: stop.child_token(),
            stop: stop.clone(),
        });
        // The path keeps other programs, and web pages, from asking here.
        let path = format!("/{:016x}{:016x}", random(), random());
        let link = format!("http://127.0.0.1:{port}{path}");
        let for_task = shared.clone();
        tokio::spawn(async move {
            // What the library has been told already.
            let told = Arc::new(Mutex::new(0usize));
            loop {
                let stream = tokio::select! {
                    _ = stop.cancelled() => return,
                    accepted = listener.accept() => match accepted {
                        Ok((stream, _)) => stream,
                        Err(_) => {
                            tokio::time::sleep(Duration::from_millis(200)).await;
                            continue;
                        }
                    },
                };
                let (shared, path, told, stop) = (for_task.clone(), path.clone(), told.clone(), stop.clone());
                tokio::spawn(async move {
                    tokio::select! {
                        _ = stop.cancelled() => {}
                        _ = hand_over(stream, &shared, &path, &told) => {}
                    }
                });
            }
        });
        Ok(PeerSearch { shared, link, port })
    }

    /// What the trackers are told from the next announce on.
    pub fn progress(&self, downloaded: u64, left: u64, uploaded: u64) {
        for (slot, value) in self.shared.progress.iter().zip([downloaded, left, uploaded]) {
            slot.store(value, Ordering::Relaxed);
        }
    }

    /// The torrent is whole. `now`: it wasn't when the search began. `seeding`: ask the
    /// trackers at once for peers that still need it.
    pub fn finished(&self, now: bool, seeding: bool) {
        self.shared.done.store(now, Ordering::Relaxed);
        if seeding {
            self.shared.seeding.send_replace(true);
        }
    }

    /// The torrent turned out to be private (a magnet link doesn't say): from here on only its
    /// own trackers are asked, over one network.
    pub fn set_private(&self) {
        self.shared.private.store(true, Ordering::Relaxed);
        self.shared.stop_open.cancel();
    }

    /// How many different peers each network's search has found.
    pub fn found(&self) -> HashMap<String, usize> {
        lock(&self.shared.found).by_network.iter().map(|(id, peers)| (id.clone(), peers.len())).collect()
    }
}

impl Shared {
    fn add(&self, way: &Way, peers: impl IntoIterator<Item = SocketAddr>) {
        let mut found = lock(&self.found);
        for peer in peers {
            if peer.port() == 0 || !way.may_reach(peer.ip()) {
                continue;
            }
            if !found.seen.contains(&peer) {
                if found.peers.len() >= MOST_PEERS {
                    break;
                }
                found.seen.insert(peer);
                found.peers.push(peer);
            }
            found.by_network.entry(way.route.id.clone()).or_default().insert(peer);
        }
        drop(found);
        self.news.notify_waiters();
    }

    fn begin(self: &Arc<Self>, info_hash: [u8; 20], peer_id: [u8; 20]) {
        if self.started.swap(true, Ordering::Relaxed) {
            return;
        }
        for (first, way) in self.ways.iter().enumerate() {
            let open = self.stop_open.clone();
            // A private torrent's trackers count what each member sends and gets, and may take
            // one member at two addresses for cheating: they are asked over one network.
            let private = self.private.load(Ordering::Relaxed);
            if first == 0 || !private {
                for tracker in &self.trackers {
                    let stop = if first == 0 { self.stop.clone() } else { open.clone() };
                    tokio::spawn(self.clone().keep_announcing(tracker.clone(), first, info_hash, peer_id, stop));
                }
            }
            if !private {
                for tracker in &self.extra {
                    tokio::spawn(self.clone().keep_announcing(tracker.clone(), first, info_hash, peer_id, open.clone()));
                }
                if !way.loopback() {
                    tokio::spawn(self.clone().keep_looking_up(way.clone(), info_hash, open));
                }
            }
        }
    }

    fn said(&self, info_hash: [u8; 20], peer_id: [u8; 20], event: Event) -> Announce {
        let [downloaded, left, uploaded] = [0, 1, 2].map(|i| self.progress[i].load(Ordering::Relaxed));
        Announce { info_hash, peer_id, downloaded, left, uploaded, event, key: self.key }
    }

    /// Announces to one tracker over one network for as long as the search lasts.
    async fn keep_announcing(self: Arc<Self>, tracker: url::Url, first: usize, info_hash: [u8; 20], peer_id: [u8; 20], stop: CancellationToken) {
        // The network it is announced over; a private torrent's moves on when one fails.
        let mut at = first;
        let mut joined = false;
        let mut completed = false;
        let mut failures = 0u32;
        let mut seeding = self.seeding.subscribe();
        while !stop.is_cancelled() {
            if !self.ways[at].open() && self.private.load(Ordering::Relaxed) {
                at = (0..self.ways.len()).map(|step| (at + step) % self.ways.len()).find(|i| self.ways[*i].open()).unwrap_or(at);
            }
            let way = &self.ways[at];
            if !way.open() {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_secs(5)) => continue,
                }
            }
            let event = if !joined {
                Event::Started
            } else if self.done.load(Ordering::Relaxed) && !completed {
                Event::Completed
            } else {
                Event::None
            };
            let said = self.said(info_hash, peer_id, event);
            let answer = tokio::select! {
                _ = stop.cancelled() => break,
                answer = announce(way, &tracker, &said) => answer,
            };
            let wait = match answer {
                Ok(answer) => {
                    failures = 0;
                    joined = true;
                    completed |= event == Event::Completed;
                    self.add(way, answer.peers);
                    answer.interval.clamp(Duration::from_secs(60), Duration::from_secs(3600))
                }
                Err(_) => {
                    failures += 1;
                    if self.private.load(Ordering::Relaxed) {
                        at = (at + 1) % self.ways.len();
                    }
                    Duration::from_secs(15 << failures.min(6))
                }
            };
            tokio::select! {
                _ = stop.cancelled() => break,
                Ok(()) = seeding.changed() => {}
                _ = tokio::time::sleep(wait) => {}
            }
        }
        // Leaving, said once: the tracker stops handing our address out.
        if joined && self.ways[at].open() {
            let leave = async {
                if self.done.load(Ordering::Relaxed) && !completed {
                    let _ = announce(&self.ways[at], &tracker, &self.said(info_hash, peer_id, Event::Completed)).await;
                }
                let _ = announce(&self.ways[at], &tracker, &self.said(info_hash, peer_id, Event::Stopped)).await;
            };
            let _ = tokio::time::timeout(Duration::from_secs(5), leave).await;
        }
    }

    /// Looks the torrent up in the DHT over one network, for as long as the search lasts.
    async fn keep_looking_up(self: Arc<Self>, way: Way, info_hash: [u8; 20], stop: CancellationToken) {
        while !stop.is_cancelled() {
            if way.open() {
                if let Ok(node) = self.nodes.on(&way.route).await {
                    // Nothing is announced there: nobody could connect to us.
                    let mut peers = node.dht.get_peers(librqbit::dht::Id20::new(info_hash), None);
                    while way.open() {
                        tokio::select! {
                            _ = stop.cancelled() => return,
                            peer = peers.next() => match peer {
                                Some(peer) => self.add(&way, [peer]),
                                None => break,
                            },
                            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                        }
                    }
                }
            }
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
        }
    }
}

/// Answers the library's announce with the peers found since the last one, waiting for some.
async fn hand_over(mut stream: TcpStream, shared: &Arc<Shared>, path: &str, told: &Mutex<usize>) -> Option<()> {
    let mut head = Vec::new();
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        if head.len() > 16 * 1024 || stream.read_buf(&mut head).await.ok()? == 0 {
            return None;
        }
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let (asked, query) = head.strip_prefix("GET ")?.split(' ').next()?.split_once('?')?;
    if asked != path {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
        return None;
    }
    let value = |name: &str| query.split('&').find_map(|part| part.strip_prefix(name)?.strip_prefix('=')).map(|v| percent_encoding::percent_decode_str(v).collect::<Vec<u8>>());
    let id = |name: &str| value(name).and_then(|v| <[u8; 20]>::try_from(v).ok());
    shared.begin(id("info_hash")?, id("peer_id")?);
    // A fresh start of the library's own search: it is told everything again.
    if value("event").is_some_and(|e| e == b"started") {
        *lock(told) = 0;
    }
    let from = *lock(told);
    let _ = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let news = shared.news.notified();
            tokio::pin!(news);
            news.as_mut().enable();
            if lock(&shared.found).peers.len() > from {
                return;
            }
            news.await;
        }
    })
    .await;
    let fresh: Vec<SocketAddr> = lock(&shared.found).peers.iter().skip(from).copied().collect();
    let body = answer_body(&fresh);
    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    stream.write_all(head.as_bytes()).await.ok()?;
    stream.write_all(&body).await.ok()?;
    stream.shutdown().await.ok()?;
    *lock(told) = from + fresh.len();
    Some(())
}

fn answer_body(peers: &[SocketAddr]) -> Vec<u8> {
    let (mut four, mut six) = (Vec::new(), Vec::new());
    for peer in peers {
        let port = peer.port().to_be_bytes();
        match peer.ip().to_canonical() {
            IpAddr::V4(v4) => four.extend(v4.octets().into_iter().chain(port)),
            IpAddr::V6(v6) => six.extend(v6.octets().into_iter().chain(port)),
        }
    }
    // Asked again after a second: the answer waits until there is something new.
    let mut out = format!("d8:intervali1e5:peers{}:", four.len()).into_bytes();
    out.extend(four);
    out.extend(format!("6:peers6{}:", six.len()).into_bytes());
    out.extend(six);
    out.push(b'e');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_tracker_cannot_fill_the_memory_with_peers() {
        let route = Route { id: "default".into(), address: None, counter: Default::default(), sent: Default::default(), closed: Default::default() };
        let way = Way { route, client: reqwest::Client::new() };
        let search = PeerSearch::start(vec![way.clone()], Described { trackers: Vec::new(), private: true }, Default::default()).await.unwrap();
        search.shared.add(&way, (0..200_000u32).map(|i| SocketAddr::new(Ipv4Addr::from(0x0800_0000 + i).into(), 1)));
        assert!(search.found()["default"] <= 20_000, "{} kept", search.found()["default"]);
        assert!(lock(&search.shared.found).peers.len() <= 20_000);
    }

    #[test]
    fn a_magnet_link_cannot_hide_a_tracker_or_name_endless_files() {
        // "t%72" is "tr": the library would have read it and asked that tracker by itself.
        assert_eq!(magnet_with("magnet:?xt=urn:btih:abc&t%72=udp%3A%2F%2Fa%3A1", "http://x"), "magnet:?xt=urn:btih:abc&tr=http%3A%2F%2Fx");
        // The library makes a list of every number in the range.
        assert_eq!(magnet_with("magnet:?xt=urn:btih:abc&so=0-99999999999", "http://x"), "magnet:?xt=urn:btih:abc&tr=http%3A%2F%2Fx");
        assert_eq!(magnet_with("magnet:?xt=urn:btih:abc&so=0,3-5", "http://x"), "magnet:?xt=urn:btih:abc&so=0,3-5&tr=http%3A%2F%2Fx");
    }

    const SAID: Announce = Announce { info_hash: [0xaa; 20], peer_id: [0xbb; 20], downloaded: 1, left: 2, uploaded: 3, event: Event::Started, key: 9 };

    #[test]
    fn udp_packets_follow_bep_15() {
        assert_eq!(udp_connect_packet(7), [0, 0, 4, 0x17, 0x27, 0x10, 0x19, 0x80, 0, 0, 0, 0, 0, 0, 0, 7]);
        let packet = udp_announce_packet(5, 7, &SAID);
        assert_eq!(packet.len(), 98);
        assert_eq!(packet[..16], [0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 1, 0, 0, 0, 7]);
        assert_eq!((packet[16], packet[36]), (0xaa, 0xbb));
        assert_eq!((packet[63], packet[71], packet[79], packet[83]), (1, 2, 3, 2));
        assert_eq!(packet[92..96], [0xff; 4]);
        assert_eq!(packet[96..], PORT.to_be_bytes());
    }

    #[test]
    fn udp_answers_are_read_and_strangers_ignored() {
        let mut packet = vec![0, 0, 0, 1, 0, 0, 0, 7, 0, 0, 7, 8, 0, 0, 0, 1, 0, 0, 0, 2];
        packet.extend([1, 2, 3, 4, 0x1a, 0xe1, 5, 6, 7, 8, 0, 80, 9]); // the last peer is cut short
        let body = udp_body(&packet, 7, 1).unwrap().unwrap();
        assert_eq!(udp_answer(body, false).unwrap(), Answer { interval: Duration::from_secs(1800), peers: vec!["1.2.3.4:6881".parse().unwrap(), "5.6.7.8:80".parse().unwrap()] });
        assert!(udp_body(&packet, 8, 1).is_none(), "another transaction");
        assert!(udp_body(&packet, 7, 0).is_none(), "another action");
        assert!(udp_body(&[0, 0], 7, 1).is_none());
        assert!(udp_answer(&body[..10], false).is_none());
        assert_eq!(udp_body(b"\0\0\0\x03\0\0\0\x07no", 7, 1), Some(Err("no".to_string())));
        let mut six = vec![0; 12];
        six.extend("2001:db8::1".parse::<Ipv6Addr>().unwrap().octets());
        six.extend([0, 99]);
        assert_eq!(udp_answer(&six, true).unwrap().peers, vec!["[2001:db8::1]:99".parse().unwrap()]);
    }

    #[test]
    fn http_answers_are_read_in_both_forms() {
        let compact = http_answer(b"d8:intervali900e5:peers6:\x01\x02\x03\x04\x00\x50e").unwrap();
        assert_eq!(compact, Answer { interval: Duration::from_secs(900), peers: vec!["1.2.3.4:80".parse().unwrap()] });
        let listed = http_answer(b"d8:intervali900e5:peersld2:ip7:1.2.3.44:porti80eed2:ip3:bad4:porti1eeee").unwrap();
        assert_eq!(listed.peers, compact.peers);
        assert_eq!(http_answer(b"d14:failure reason4:nopee"), Err("nope".to_string()));
        assert!(http_answer(b"<html>").is_err());
        assert!(http_answer(b"d5:peers99:xe").is_err());
        assert!(parse(&[b'l'; 100_000]).is_none(), "nested without end");
    }

    #[test]
    fn http_address_carries_raw_bytes_and_keeps_a_passkey() {
        let address = http_address(&"https://t.example/ann?passkey=x".parse().unwrap(), &SAID);
        assert!(address.as_str().starts_with("https://t.example/ann?passkey=x&info_hash=%AA%AA"));
        assert!(address.as_str().ends_with("&event=started"));
    }

    #[test]
    fn a_torrents_trackers_are_swapped_and_its_identity_kept() {
        let info = b"d6:lengthi1e4:name1:a7:privatei1ee";
        let mut file = b"d8:announce10:udp://a:1/13:announce-listll10:udp://a:1/el10:udp://b:2/ee4:info".to_vec();
        file.extend(info);
        file.push(b'e');
        let described = describe_file(&file).unwrap();
        assert!(described.private);
        assert_eq!(described.trackers, ["udp://a:1/", "udp://a:1/", "udp://b:2/"]);
        let ours = file_with(&file, "http://x/").unwrap();
        assert_eq!(ours, [b"d8:announce9:http://x/4:info".as_slice(), info, b"e"].concat());

        let magnet = "magnet:?xt=urn:btih:abc&dn=A%20B&tr=udp%3A%2F%2Fa%3A1&tr.1=udp%3A%2F%2Fb%3A2";
        assert_eq!(describe_magnet(magnet).trackers, ["udp://a:1", "udp://b:2"]);
        assert_eq!(magnet_with(magnet, "http://x"), "magnet:?xt=urn:btih:abc&dn=A%20B&tr=http%3A%2F%2Fx");
    }

    #[test]
    fn only_internet_addresses_are_used() {
        for inside in ["192.168.1.1", "10.0.0.1", "127.0.0.1", "169.254.1.1", "100.64.0.1", "0.0.0.0", "239.192.152.143", "::1", "fe80::1", "fd00::1", "::ffff:192.168.1.1"] {
            assert!(!on_the_internet(inside.parse().unwrap()), "{inside}");
        }
        for outside in ["8.8.8.8", "100.128.0.1", "2001:4860::1", "::ffff:8.8.8.8"] {
            assert!(on_the_internet(outside.parse().unwrap()), "{outside}");
        }
    }

    #[test]
    fn what_is_handed_over_reads_back() {
        let peers: Vec<SocketAddr> = vec!["1.2.3.4:80".parse().unwrap(), "[2001:db8::1]:99".parse().unwrap()];
        assert_eq!(http_answer(&answer_body(&peers)).unwrap().peers, peers);
    }

    #[tokio::test]
    async fn a_private_torrent_gets_no_other_trackers() {
        let route = Route { id: "default".into(), address: None, counter: Default::default(), sent: Default::default(), closed: Default::default() };
        let way = Way { route, client: reqwest::Client::new() };
        let search = |private| PeerSearch::start(vec![way.clone()], Described { trackers: vec!["udp://a:1".into(), "udp://a:1/announce".into(), "wss://b".into()], private }, Default::default());
        assert_eq!(search(true).await.unwrap().shared.extra.len(), 0);
        let open = search(false).await.unwrap();
        assert_eq!((open.shared.trackers.len(), open.shared.extra.len()), (1, PUBLIC_TRACKERS.len()));
    }
}
