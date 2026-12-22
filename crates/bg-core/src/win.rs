//! What the engine asks Windows itself: the clock's offset, sparse files, and which adapters
//! lead out to the internet.

use crate::net::{classify_interface, NetworkKind};
use std::collections::HashMap;
use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    ConvertInterfaceAliasToLuid, ConvertInterfaceLuidToIndex, GetAdaptersAddresses, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST,
    GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
};
use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};

/// How far this computer's clock is ahead of UTC, in seconds.
pub fn local_offset() -> i64 {
    // SAFETY: the pointer is to a live value of the right type.
    let (which, zone) = unsafe {
        let mut zone: TIME_ZONE_INFORMATION = std::mem::zeroed();
        (GetTimeZoneInformation(&mut zone), zone)
    };
    // Bias is in minutes, and counts the other way: UTC = local time + bias.
    let season = match which {
        1 => zone.StandardBias,
        2 => zone.DaylightBias,
        _ => 0,
    };
    -60 * (zone.Bias + season) as i64
}

/// Lets a file have holes. Without it NTFS writes zeros over everything before the first byte
/// put near a file's end: minutes of waiting for a big file fetched in many places at once.
/// Drives that can't do it (FAT, exFAT) refuse, and work the slow way.
pub fn make_sparse(file: &std::fs::File) {
    use windows_sys::Win32::System::{Ioctl::FSCTL_SET_SPARSE, IO::DeviceIoControl};
    let mut returned = 0u32;
    // SAFETY: the handle is open for the whole call, and no buffers are passed.
    unsafe { DeviceIoControl(file.as_raw_handle(), FSCTL_SET_SPARSE, std::ptr::null(), 0, std::ptr::null_mut(), 0, &mut returned, std::ptr::null_mut()) };
}

/// A device's number, from the name Windows shows it under ("Wi-Fi").
pub fn interface_index(name: &str) -> Option<u32> {
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let mut index = 0u32;
    // SAFETY: `wide` ends in a zero, and the others are live values of the right types.
    let found = unsafe {
        let mut luid = std::mem::zeroed();
        ConvertInterfaceAliasToLuid(wide.as_ptr(), &mut luid) == 0 && ConvertInterfaceLuidToIndex(&luid, &mut index) == 0
    };
    (found && index != 0).then_some(index)
}

/// The adapters that are up and lead out through a router, by the name Windows shows them under.
/// That leaves out unplugged ones, VPN tunnels, and the inner side of virtual machines and WSL.
/// `None` if Windows can't be asked.
pub fn adapters() -> Option<HashMap<String, NetworkKind>> {
    const UP: i32 = 1;
    const NO_ERROR: u32 = 0;
    const TOO_SMALL: u32 = 111;
    // Windows's numbers for what an adapter is (IF_TYPE_…).
    const ETHERNET: u32 = 6;
    const WIFI: u32 = 71;
    const TUNNEL: u32 = 131;
    const MOBILE: u32 = 243;
    const MOBILE2: u32 = 244;
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size = 16 * 1024u32;
    let mut out = HashMap::new();
    for _ in 0..4 {
        // Eight-byte pieces, so the records in it are aligned.
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let first = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: the buffer is at least `size` bytes.
        match unsafe { GetAdaptersAddresses(0, flags, std::ptr::null(), first, &mut size) } {
            NO_ERROR => {}
            TOO_SMALL => continue,
            _ => return None,
        }
        let mut next = first.cast_const();
        // SAFETY: Windows filled the buffer with a list of records that ends in a null pointer.
        while let Some(adapter) = unsafe { next.as_ref() } {
            next = adapter.Next;
            let mobile = matches!(adapter.IfType, MOBILE | MOBILE2);
            // SAFETY: both are zero-ended strings inside the buffer.
            let (name, what) = unsafe { (text(adapter.FriendlyName), text(adapter.Description)) };
            let vpn = ["tap-windows", "wintun", "wireguard", "openvpn", "tailscale", "vpn"].iter().any(|v| what.to_lowercase().contains(v));
            // A mobile modem has no router of its own to name.
            if adapter.OperStatus != UP || adapter.IfType == TUNNEL || vpn || (adapter.FirstGatewayAddress.is_null() && !mobile) {
                continue;
            }
            let kind = match (adapter.IfType, classify_interface(&what)) {
                (WIFI, _) => NetworkKind::Wifi,
                (ETHERNET, NetworkKind::Other) => NetworkKind::Ethernet,
                (_, kind) => kind,
            };
            out.insert(name, kind);
        }
        return Some(out);
    }
    None
}

/// # Safety
/// `raw` is null or points to a zero-ended string.
unsafe fn text(raw: *const u16) -> String {
    if raw.is_null() {
        return String::new();
    }
    let len = (0..).take_while(|&i| unsafe { *raw.add(i) } != 0).count();
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(raw, len) })
}
