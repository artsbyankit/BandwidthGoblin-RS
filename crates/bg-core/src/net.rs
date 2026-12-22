//! Finding the machine's networks, and an HTTP client bound to each.
//!
//! Follows Plexo's `src/main/network/` (`interfaces.ts`, `classifyInterface.ts`,
//! `deviceBinding.ts`; MIT, Anmol Kapil). Each network gets its own HTTP client whose sockets
//! are bound to the device itself (`IP_BOUND_IF` on macOS, `SO_BINDTODEVICE` on Linux and
//! Android), so IPv4 and IPv6 both leave through it.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::IpAddr;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetworkKind {
    Wifi,
    Ethernet,
    /// A tethered phone or another USB adapter.
    Usb,
    Bridge,
    Other,
}

impl NetworkKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Wifi => "Wi-Fi",
            Self::Ethernet => "Ethernet",
            Self::Usb => "USB tethering",
            Self::Bridge => "Bridge",
            Self::Other => "Network",
        }
    }
}

/// One way out to the internet: a device with a usable address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Network {
    /// The OS device name (en0, wlan0, "Wi-Fi"); also its id in saved progress.
    pub id: String,
    /// What the OS calls it for people ("Wi-Fi", "iPhone USB"), or the device name.
    pub label: String,
    pub kind: NetworkKind,
    /// Its address, for showing: the IPv4 one when it has both.
    pub address: IpAddr,
}

/// What a hardware port's human name says it is.
pub fn classify_interface(hardware_port_name: &str) -> NetworkKind {
    let name = hardware_port_name.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| name.contains(n));
    if has(&["wi-fi", "wifi", "wireless", "wlan", "802.11", "airport"]) {
        NetworkKind::Wifi
    } else if has(&["rndis", "remote ndis", "tether", "apple mobile device", "iphone", "ipad", "usb"]) {
        NetworkKind::Usb
    } else if name.contains("bridge") {
        NetworkKind::Bridge
    } else if has(&["ethernet", "lan"]) {
        NetworkKind::Ethernet
    } else {
        NetworkKind::Other
    }
}

/// Linux names a device by what it is (wlp2s0, enp3s0, enx…, usb0, eth0).
pub fn classify_linux_device(device: &str) -> NetworkKind {
    let usb_port_in_path = device.starts_with("en")
        && device.char_indices().any(|(i, c)| {
            c == 'u' && i > 1 && device[i + 1..].chars().next().is_some_and(|d| d.is_ascii_digit())
        });
    if device.starts_with("wl") {
        NetworkKind::Wifi
    } else if device.starts_with("usb") || device.starts_with("enx") || usb_port_in_path {
        NetworkKind::Usb
    } else if device.starts_with("en") || device.starts_with("eth") {
        NetworkKind::Ethernet
    } else if device.starts_with("br") || device.starts_with("virbr") {
        NetworkKind::Bridge
    } else {
        NetworkKind::Other
    }
}

/// Parses `networksetup -listallhardwareports`. Each block is "Hardware Port: Wi-Fi",
/// "Device: en0", "Ethernet Address: …", always in that order. Read by position, not by label:
/// a Mac in another language translates the labels as well as the names.
pub fn parse_mac_hardware_ports(stdout: &str) -> HashMap<String, String> {
    let mut ports = HashMap::new();
    for block in stdout.split("\n\n") {
        let mut values = block.lines().filter_map(|line| line.split_once(':')).map(|(_, v)| v.trim());
        if let (Some(port), Some(device)) = (values.next(), values.next()) {
            // A BSD device name (en0, bridge0) tells a real block from the trailing VLAN list.
            let letters = device.trim_end_matches(|c: char| c.is_ascii_digit());
            let is_device = !letters.is_empty()
                && letters.len() < device.len()
                && letters.chars().all(|c| c.is_ascii_lowercase());
            if !port.is_empty() && is_device {
                ports.insert(device.to_string(), port.to_string());
            }
        }
    }
    ports
}

#[cfg(target_os = "macos")]
fn hardware_port_names() -> HashMap<String, String> {
    std::process::Command::new("networksetup")
        .arg("-listallhardwareports")
        .output()
        .ok()
        .map(|out| parse_mac_hardware_ports(&String::from_utf8_lossy(&out.stdout)))
        .unwrap_or_default()
}

#[cfg(not(target_os = "macos"))]
fn hardware_port_names() -> HashMap<String, String> {
    HashMap::new()
}

/// An address a download can leave from: not loopback, and not link-local (which is all a
/// device has when nothing answered its DHCP request).
fn usable(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => !v4.is_loopback() && !v4.is_link_local() && !v4.is_unspecified(),
        // fe80::/10 is link-local; fc00::/7 (unique local) can still be routed out by a router.
        IpAddr::V6(v6) => !v6.is_loopback() && !v6.is_unspecified() && (v6.segments()[0] & 0xffc0) != 0xfe80,
    }
}

/// The devices the computer's own route table sends "anywhere else" to, from Linux's
/// `/proc/net/route` (IPv4) and `/proc/net/ipv6_route`.
pub fn parse_linux_default_routes(v4: &str, v6: &str) -> std::collections::HashSet<String> {
    let v4 = v4.lines().filter_map(|line| {
        let parts: Vec<&str> = line.split_whitespace().collect();
        (parts.len() > 7 && parts[1] == "00000000" && parts[7] == "00000000").then(|| parts[0].to_string())
    });
    let v6 = v6.lines().filter_map(|line| {
        let parts: Vec<&str> = line.split_whitespace().collect();
        (parts.len() > 9 && parts[1] == "00" && parts[0].bytes().all(|b| b == b'0') && parts[9] != "lo").then(|| parts[9].to_string())
    });
    v4.chain(v6).collect()
}

/// Whether a Linux device isn't a way out of its own: a VPN tunnel, or a made-up device (a
/// container's bridge, say) with no route out. A bridge or bond that carries the computer's own
/// connection has one, and stays.
#[cfg(target_os = "linux")]
fn inner_linux_device(device: &str, routed: &std::collections::HashSet<String>) -> bool {
    let dir = std::path::Path::new("/sys/class/net").join(device);
    let made_up = std::fs::canonicalize(&dir).is_ok_and(|path| path.starts_with("/sys/devices/virtual"));
    let tunnel = dir.join("tun_flags").exists() || std::fs::read_to_string(dir.join("uevent")).is_ok_and(|text| text.contains("DEVTYPE=wireguard"));
    made_up && (tunnel || !routed.contains(device))
}

/// Active networks with a usable IPv4 or IPv6 address, in a stable order.
pub fn list_networks() -> Vec<Network> {
    let ports = hardware_port_names();
    let mut networks: Vec<Network> = Vec::new();
    #[cfg(windows)]
    let adapters = crate::win::adapters();
    #[cfg(target_os = "linux")]
    let routed = {
        let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
        parse_linux_default_routes(&read("/proc/net/route"), &read("/proc/net/ipv6_route"))
    };
    for iface in if_addrs::get_if_addrs().unwrap_or_default() {
        let address = iface.ip();
        // VPN tunnels, Apple's device-to-device links and the inner side of virtual machines
        // and sharing aren't separate ways out.
        let skipped = ["utun", "awdl", "llw", "anpi", "ap", "bridge", "vmnet", "vboxnet", "docker", "virbr", "veth"].iter().any(|prefix| {
            iface.name.strip_prefix(prefix).is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit()))
        });
        if iface.is_loopback() || skipped || !usable(&address) {
            continue;
        }
        #[cfg(windows)]
        if adapters.as_ref().is_some_and(|adapters| !adapters.contains_key(&iface.name)) {
            continue;
        }
        #[cfg(target_os = "linux")]
        if inner_linux_device(&iface.name, &routed) {
            continue;
        }
        if let Some(known) = networks.iter_mut().find(|n| n.id == iface.name) {
            // IPv4 is what people recognise ("192.168.1.23").
            if address.is_ipv4() && !known.address.is_ipv4() {
                known.address = address;
            }
            continue;
        }
        let port = ports.get(&iface.name);
        let kind = match port {
            Some(port) => classify_interface(port),
            None if cfg!(any(target_os = "linux", target_os = "android")) => classify_linux_device(&iface.name),
            None => classify_interface(&iface.name),
        };
        #[cfg(windows)]
        let kind = adapters.as_ref().and_then(|adapters| adapters.get(&iface.name)).copied().unwrap_or(kind);
        networks.push(Network { label: port.cloned().unwrap_or_else(|| iface.name.clone()), id: iface.name, kind, address });
    }
    for network in &mut networks {
        // An iPhone's hotspot hands out 172.20.10.x whatever macOS calls the port it is on.
        if matches!(network.address, IpAddr::V4(v4) if v4.octets()[..3] == [172, 20, 10]) && network.kind == NetworkKind::Ethernet {
            network.kind = NetworkKind::Usb;
        }
    }
    networks.sort_by(|a, b| a.id.cmp(&b.id));
    networks
}

pub const USER_AGENT: &str = concat!("BandwidthGoblin/", env!("CARGO_PKG_VERSION"));

/// An HTTP client whose every connection leaves through `network`. `None`: the OS default route.
pub fn client_for(network: Option<&Network>) -> reqwest::Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(15))
        // Each stream is its own connection, as in a download manager: HTTP/2 would put every
        // stream of a network on one TCP connection, and one lost packet would stall them all.
        .http1_only()
        .pool_max_idle_per_host(64)
        // Some sites hand out a cookie on the way to the file and want it back.
        .cookie_store(true)
        .redirect(reqwest::redirect::Policy::limited(10));
    if let Some(network) = network {
        // A proxy set for the whole system would carry every network's traffic out the same
        // way; a connection pinned to a network goes straight out through it.
        builder = builder.no_proxy();
        builder = if network.address.is_loopback() || !DEVICE_BINDING || !may_bind(&network.id) {
            // Loopback (tests), or a system where the device can't be bound: the source address
            // picks the route.
            builder.local_address(network.address)
        } else {
            // Bound to the device and to no address, so both IPv4 and IPv6 leave through it.
            bind_device(builder, &network.id)
        };
    }
    builder.build()
}

/// Whether sockets can be bound to a device here.
pub const DEVICE_BINDING: bool = cfg!(any(target_os = "android", target_os = "linux", target_os = "macos", target_os = "ios"));

#[cfg(any(target_os = "android", target_os = "linux", target_os = "macos", target_os = "ios"))]
fn bind_device(builder: reqwest::ClientBuilder, device: &str) -> reqwest::ClientBuilder {
    builder.interface(device)
}

/// Whether this program is allowed to bind sockets to a device: Linux before 5.7 keeps that
/// for root, and every connection would fail.
#[cfg(any(target_os = "android", target_os = "linux"))]
pub(crate) fn may_bind(device: &str) -> bool {
    use std::os::fd::AsRawFd;
    let Ok(socket) = std::net::UdpSocket::bind((std::net::Ipv4Addr::UNSPECIFIED, 0)) else { return true };
    // SAFETY: the socket is open and the name is `device.len()` bytes long.
    let done = unsafe { libc::setsockopt(socket.as_raw_fd(), libc::SOL_SOCKET, libc::SO_BINDTODEVICE, device.as_ptr().cast(), device.len() as libc::socklen_t) };
    done == 0 || std::io::Error::last_os_error().kind() != std::io::ErrorKind::PermissionDenied
}

#[cfg(not(any(target_os = "android", target_os = "linux")))]
pub(crate) fn may_bind(_device: &str) -> bool {
    true
}

// Windows sends a connection out through the device its source address belongs to, so the address
// is enough there. A network with both kinds of address is used for IPv4 only (reqwest takes one).
#[cfg(not(any(target_os = "android", target_os = "linux", target_os = "macos", target_os = "ios")))]
fn bind_device(builder: reqwest::ClientBuilder, _device: &str) -> reqwest::ClientBuilder {
    builder
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_hardware_port_names() {
        assert_eq!(classify_interface("Wi-Fi"), NetworkKind::Wifi);
        assert_eq!(classify_interface("iPhone USB"), NetworkKind::Usb);
        assert_eq!(classify_interface("Thunderbolt Bridge"), NetworkKind::Bridge);
        assert_eq!(classify_interface("Ethernet"), NetworkKind::Ethernet);
        assert_eq!(classify_interface("USB 10/100/1000 LAN"), NetworkKind::Usb);
        assert_eq!(classify_interface("en7"), NetworkKind::Other);
    }

    #[test]
    fn classifies_linux_device_names() {
        assert_eq!(classify_linux_device("wlp2s0"), NetworkKind::Wifi);
        assert_eq!(classify_linux_device("enp0s20f0u1"), NetworkKind::Usb);
        assert_eq!(classify_linux_device("enx3a5b0c1d2e4f"), NetworkKind::Usb);
        assert_eq!(classify_linux_device("enp3s0"), NetworkKind::Ethernet);
        assert_eq!(classify_linux_device("eth0"), NetworkKind::Ethernet);
        assert_eq!(classify_linux_device("virbr0"), NetworkKind::Bridge);
    }

    #[test]
    fn finds_linux_default_routes() {
        let v4 = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
                  wlp2s0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
                  tun0\t00000000\t0108000A\t0003\t0\t0\t0\t00000080\t0\t0\t0\n\
                  docker0\t000011AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0\n";
        let zeros = "0".repeat(32);
        let v6 = format!("{zeros} 00 {zeros} 00 fe800000000000000000000000000001 00000400 00000001 00000000 00000003 enp3s0\n{zeros} 00 {zeros} 00 {zeros} ffffffff 00000001 00000000 00200200 lo\n");
        let mut found: Vec<String> = parse_linux_default_routes(v4, &v6).into_iter().collect();
        found.sort();
        assert_eq!(found, ["enp3s0", "wlp2s0"]);
    }

    #[test]
    fn parses_networksetup_by_position() {
        let out = "\nHardware Port: Wi-Fi\nDevice: en0\nEthernet Address: aa:bb\n\nMatériel: iPhone USB\nPériphérique: en3\nAdresse: cc:dd\n\nVLAN Configurations\n===================\n  interface: en0\n";
        let ports = parse_mac_hardware_ports(out);
        assert_eq!(ports["en0"], "Wi-Fi");
        assert_eq!(ports["en3"], "iPhone USB");
        assert_eq!(ports.len(), 2);
    }
}

/// Whether a server's answer means "too busy, ask again later" (429 Too Many Requests, 503).
pub fn busy(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 429 | 503)
}

/// What to tell the person when a site stays busy after the waits.
pub fn busy_message(site: &str) -> String {
    format!("{site} is getting too many requests right now and asked to be left alone for a bit. Try again in a few minutes")
}

/// Sending a request the polite way: a site that answers "too busy" is given the pause it
/// asks for (Retry-After, at most eight seconds here) and asked again, twice at most. Asking
/// again at once is what gets an address shut out for longer.
pub(crate) trait Patiently {
    async fn patiently(self) -> reqwest::Result<reqwest::Response>;
}

impl Patiently for reqwest::RequestBuilder {
    async fn patiently(self) -> reqwest::Result<reqwest::Response> {
        let mut request = self;
        for pause in [2u64, 5] {
            let Some(again) = request.try_clone() else { break };
            let response = request.send().await?;
            if !busy(response.status()) {
                return Ok(response);
            }
            let asked = response.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
            tokio::time::sleep(std::time::Duration::from_secs(asked.unwrap_or(pause).clamp(1, 8))).await;
            request = again;
        }
        request.send().await
    }
}

/// Keeps requests to one site at least `gap` apart, however many links are waiting: the caller
/// is held until its turn. Sites shut out an address that asks too fast, and stay shut for
/// minutes to hours, so asking slowly is quicker in the end. Never holds longer than 12 s.
pub async fn pace(site: &'static str, gap: std::time::Duration) {
    static NEXT: std::sync::Mutex<Vec<(&'static str, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());
    let now = std::time::Instant::now();
    let turn = {
        let mut next = NEXT.lock().unwrap_or_else(|e| e.into_inner());
        let at = match next.iter().position(|(s, _)| *s == site) {
            Some(at) => at,
            None => {
                next.push((site, now));
                next.len() - 1
            }
        };
        let turn = next[at].1.max(now).min(now + std::time::Duration::from_secs(12));
        next[at].1 = turn + gap;
        turn
    };
    tokio::time::sleep_until(turn.into()).await;
}
