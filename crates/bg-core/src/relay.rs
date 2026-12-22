//! A small SOCKS5 relay on this computer, for the torrent engine's peer connections.
//!
//! The torrent library can send every connection through one proxy. This is that proxy: each
//! connection it is asked for leaves through one of the networks in use (the one with the fewest
//! open connections), so a torrent draws on all of them, and what each network carried is counted.
//! It is what Plexo's `connect` hook does for its torrent library.

use crate::limit::SpeedLimit;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// One network connections may leave through.
#[derive(Clone)]
pub struct Route {
    /// The network's id (its device name), or "default" for whatever the OS picks.
    pub id: String,
    /// Its address, used where a socket can't be bound to a device.
    pub address: Option<IpAddr>,
    /// The network's count of bytes delivered since the engine started.
    pub counter: Arc<AtomicU64>,
    /// Its count of everything else that uses up its data: what was sent to peers and trackers.
    pub sent: Arc<AtomicU64>,
    /// Set while the network is not to be used (it has reached its data limit): no new
    /// connections go out over it and the open ones are ended.
    pub closed: Arc<AtomicBool>,
}

#[derive(Default)]
struct Shared {
    routes: Mutex<Vec<Route>>,
    open: Mutex<HashMap<String, Arc<AtomicUsize>>>,
    carried: Mutex<HashMap<String, Arc<AtomicU64>>>,
    /// Ports on this computer that connections may go to: the app's own peer lists.
    own: Mutex<HashSet<u16>>,
}

pub struct Relay {
    pub port: u16,
    shared: Arc<Shared>,
}

impl Relay {
    /// Starts listening on this computer only. Must be called inside the engine's runtime.
    pub async fn start(limit: Arc<SpeedLimit>) -> std::io::Result<Relay> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let shared = Arc::new(Shared::default());
        let for_task = shared.clone();
        tokio::spawn(async move {
            loop {
                // Too many open files, for one: that passes, and torrents still need this.
                let Ok((stream, _)) = listener.accept().await else {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                };
                let (shared, limit) = (for_task.clone(), limit.clone());
                tokio::spawn(async move {
                    let _ = serve(stream, shared, limit).await;
                });
            }
        });
        Ok(Relay { port, shared })
    }

    /// The networks to use from now on. Connections already open stay where they are.
    pub fn set_routes(&self, routes: Vec<Route>) {
        *self.shared.routes.lock().unwrap_or_else(|e| e.into_inner()) = routes;
    }

    /// Lets connections through to one of the app's own ports on this computer, or stops that.
    pub fn allow_own(&self, port: u16, allow: bool) {
        let mut own = self.shared.own.lock().unwrap_or_else(|e| e.into_inner());
        if allow {
            own.insert(port);
        } else {
            own.remove(&port);
        }
    }

    /// Bytes each network has delivered through the relay so far.
    pub fn carried(&self) -> HashMap<String, u64> {
        let carried = self.shared.carried.lock().unwrap_or_else(|e| e.into_inner());
        carried.iter().map(|(id, bytes)| (id.clone(), bytes.load(Ordering::Relaxed))).collect()
    }
}

/// Counts a connection as open on its network until dropped.
struct Open(Arc<AtomicUsize>);
impl Drop for Open {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

async fn serve(mut client: TcpStream, shared: Arc<Shared>, limit: Arc<SpeedLimit>) -> std::io::Result<()> {
    let bad = |what: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_string());
    // Greeting: version 5 and the ways to sign in it offers; none is needed here.
    let mut head = [0u8; 2];
    client.read_exact(&mut head).await?;
    if head[0] != 5 {
        return Err(bad("not SOCKS5"));
    }
    let mut methods = vec![0u8; head[1] as usize];
    client.read_exact(&mut methods).await?;
    client.write_all(&[5, 0]).await?;
    // Request: only "connect" is served.
    let mut request = [0u8; 4];
    client.read_exact(&mut request).await?;
    let target = match request[3] {
        1 => {
            let mut raw = [0u8; 6];
            client.read_exact(&mut raw).await?;
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(raw[0], raw[1], raw[2], raw[3])), u16::from_be_bytes([raw[4], raw[5]]))
        }
        4 => {
            let mut raw = [0u8; 18];
            client.read_exact(&mut raw).await?;
            let mut ip = [0u8; 16];
            ip.copy_from_slice(&raw[..16]);
            SocketAddr::new(IpAddr::V6(Ipv6Addr::from(ip)), u16::from_be_bytes([raw[16], raw[17]]))
        }
        3 => {
            let mut len = [0u8; 1];
            client.read_exact(&mut len).await?;
            let mut raw = vec![0u8; len[0] as usize + 2];
            client.read_exact(&mut raw).await?;
            let port = u16::from_be_bytes([raw[raw.len() - 2], raw[raw.len() - 1]]);
            let host = String::from_utf8_lossy(&raw[..raw.len() - 2]).into_owned();
            let found = tokio::net::lookup_host((host.as_str(), port)).await?.next();
            found.ok_or_else(|| bad("unknown host"))?
        }
        _ => return Err(bad("unknown address kind")),
    };
    if request[1] != 1 {
        client.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Err(bad("only connect is served"));
    }
    if target.ip() == Ipv4Addr::LOCALHOST && shared.own.lock().unwrap_or_else(|e| e.into_inner()).contains(&target.port()) {
        let mut own = TcpStream::connect(target).await?;
        client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        tokio::io::copy_bidirectional(&mut client, &mut own).await?;
        return Ok(());
    }
    // The least busy network first; the others if it can't reach this peer.
    let mut routes = shared.routes.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let open_of = |id: &str| shared.open.lock().unwrap_or_else(|e| e.into_inner()).entry(id.to_string()).or_default().clone();
    routes.retain(|route| !route.closed.load(Ordering::Relaxed));
    routes.sort_by_key(|route| open_of(&route.id).load(Ordering::Relaxed));
    let mut connected = None;
    for route in routes {
        let open = open_of(&route.id);
        open.fetch_add(1, Ordering::Relaxed);
        let guard = Open(open);
        if let Ok(Ok(peer)) = tokio::time::timeout(Duration::from_secs(10), connect_via(&route, target)).await {
            connected = Some((peer, route, guard));
            break;
        }
    }
    let Some((peer, route, _guard)) = connected else {
        client.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Err(bad("peer unreachable"));
    };
    client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    let carried = shared.carried.lock().unwrap_or_else(|e| e.into_inner()).entry(route.id.clone()).or_default().clone();
    let (mut from_peer, mut to_peer) = peer.into_split();
    let (mut from_client, mut to_client) = client.into_split();
    let up = async {
        let mut buffer = vec![0u8; 16 * 1024];
        while let Ok(read) = from_client.read(&mut buffer).await {
            if read == 0 || to_peer.write_all(&buffer[..read]).await.is_err() {
                break;
            }
            route.sent.fetch_add(read as u64, Ordering::Relaxed);
        }
        let _ = to_peer.shutdown().await;
    };
    let down = async {
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            if route.closed.load(Ordering::Relaxed) {
                break;
            }
            let read = match from_peer.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(read) => read,
            };
            limit.throttle(read as u64).await;
            if to_client.write_all(&buffer[..read]).await.is_err() {
                break;
            }
            carried.fetch_add(read as u64, Ordering::Relaxed);
            route.counter.fetch_add(read as u64, Ordering::Relaxed);
        }
        let _ = to_client.shutdown().await;
    };
    // A peer that only takes would not be noticed when the network reaches its limit.
    let limit_reached = async {
        while !route.closed.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    };
    // Either side closing ends the connection.
    tokio::select! {
        _ = up => {}
        _ = down => {}
        _ = limit_reached => {}
    }
    Ok(())
}

/// The network's own address, where a socket can't be tied to the device (Windows, and Linux
/// before 5.7, which keeps that for root): it picks the way out instead.
fn own_address(route: &Route, v6: bool) -> Option<IpAddr> {
    route.address.filter(|address| address.is_ipv6() == v6 && route.id != "default" && !(crate::net::DEVICE_BINDING && crate::net::may_bind(&route.id)))
}

/// A UDP socket whose packets leave through the network.
pub(crate) async fn udp_via(route: &Route, v6: bool) -> std::io::Result<tokio::net::UdpSocket> {
    let any: IpAddr = if v6 { Ipv6Addr::UNSPECIFIED.into() } else { Ipv4Addr::UNSPECIFIED.into() };
    let own = own_address(route, v6);
    let socket = tokio::net::UdpSocket::bind((own.unwrap_or(any), 0)).await?;
    if own.is_none() && route.id != "default" {
        bind(&socket, route, v6)?;
    }
    Ok(socket)
}

async fn connect_via(route: &Route, target: SocketAddr) -> std::io::Result<TcpStream> {
    let socket = if target.is_ipv4() { tokio::net::TcpSocket::new_v4()? } else { tokio::net::TcpSocket::new_v6()? };
    if let Some(address) = own_address(route, target.is_ipv6()) {
        socket.bind(SocketAddr::new(address, 0))?;
    } else if route.id != "default" {
        bind(&socket, route, target.is_ipv6())?;
    }
    socket.connect(target).await
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn bind(socket: &impl std::os::fd::AsRawFd, route: &Route, v6: bool) -> std::io::Result<()> {
    let name = std::ffi::CString::new(route.id.as_str()).map_err(|_| std::io::ErrorKind::InvalidInput)?;
    let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
    if index == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let (level, option) = if v6 { (libc::IPPROTO_IPV6, libc::IPV6_BOUND_IF) } else { (libc::IPPROTO_IP, libc::IP_BOUND_IF) };
    let done = unsafe { libc::setsockopt(socket.as_raw_fd(), level, option, &index as *const _ as *const libc::c_void, std::mem::size_of_val(&index) as libc::socklen_t) };
    if done != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn bind(socket: &impl std::os::fd::AsRawFd, route: &Route, _v6: bool) -> std::io::Result<()> {
    let name = route.id.as_bytes();
    let done = unsafe { libc::setsockopt(socket.as_raw_fd(), libc::SOL_SOCKET, libc::SO_BINDTODEVICE, name.as_ptr() as *const libc::c_void, name.len() as libc::socklen_t) };
    if done != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

// Windows sends a connection out through the device its source address belongs to; this is for the
// other kind of address, where the device itself is named.
#[cfg(windows)]
fn bind(socket: &impl std::os::windows::io::AsRawSocket, route: &Route, v6: bool) -> std::io::Result<()> {
    use windows_sys::Win32::Networking::WinSock::{setsockopt, IPPROTO_IP, IPPROTO_IPV6, IPV6_UNICAST_IF, IP_UNICAST_IF};
    let index = crate::win::interface_index(&route.id).ok_or(std::io::ErrorKind::NotFound)?;
    // Windows wants the number in network byte order for IPv4 only.
    let (level, option, value) = if v6 { (IPPROTO_IPV6, IPV6_UNICAST_IF, index) } else { (IPPROTO_IP, IP_UNICAST_IF, index.to_be()) };
    // SAFETY: the socket is open and `value` is four bytes.
    let done = unsafe { setsockopt(socket.as_raw_socket() as _, level as _, option as _, (&value as *const u32).cast(), 4) };
    if done != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

// Nothing more to go by here than the address, which is used before this.
#[cfg(not(any(windows, target_os = "macos", target_os = "ios", target_os = "linux", target_os = "android")))]
fn bind<T>(_socket: &T, _route: &Route, _v6: bool) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn relays_a_connection_and_counts_what_came_back() {
        // A "peer" that answers with a known reply.
        let peer = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let peer_port = peer.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut stream, _) = peer.accept().await.unwrap();
            let mut hello = [0u8; 5];
            stream.read_exact(&mut hello).await.unwrap();
            stream.write_all(&[7u8; 1000]).await.unwrap();
        });
        let relay = Relay::start(Arc::new(SpeedLimit::default())).await.unwrap();
        let counter = Arc::new(AtomicU64::new(0));
        relay.set_routes(vec![Route { id: "default".into(), address: None, counter: counter.clone(), sent: Default::default(), closed: Default::default() }]);
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, relay.port)).await.unwrap();
        client.write_all(&[5, 1, 0]).await.unwrap();
        let mut answer = [0u8; 2];
        client.read_exact(&mut answer).await.unwrap();
        assert_eq!(answer, [5, 0]);
        let port = peer_port.to_be_bytes();
        client.write_all(&[5, 1, 0, 1, 127, 0, 0, 1, port[0], port[1]]).await.unwrap();
        let mut reply = [0u8; 10];
        client.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply[1], 0);
        client.write_all(b"hello").await.unwrap();
        let mut got = vec![0u8; 1000];
        client.read_exact(&mut got).await.unwrap();
        assert!(got.iter().all(|b| *b == 7));
        assert_eq!(counter.load(Ordering::Relaxed), 1000);
        assert_eq!(relay.carried()["default"], 1000);
    }
}
