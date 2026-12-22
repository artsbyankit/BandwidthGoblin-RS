//! Numbers as people read them.

use bandwidthgoblin_core::{DownloadView, Status};

const KB: f64 = 1024.0;
const MB: f64 = KB * 1024.0;
const GB: f64 = MB * 1024.0;

fn unit_for(bytes: f64) -> (f64, &'static str) {
    // Just under a boundary rounds up to it, so the larger unit takes over there
    // ("1.0 MB", never "1024 KB").
    if bytes >= GB * 0.9995 {
        (GB, "GB")
    } else if bytes >= MB * 0.9995 {
        (MB, "MB")
    } else {
        (KB, "KB")
    }
}

fn number(value: f64) -> String {
    if value >= 99.95 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

/// "521.9 KB", "432 MB", "3.1 GB".
pub fn size(bytes: u64) -> String {
    let (div, unit) = unit_for(bytes as f64);
    format!("{} {unit}", number(bytes as f64 / div))
}

/// "0.7 of 3.1 GB": both numbers in the total's unit.
pub fn of(done: u64, total: u64) -> String {
    let (div, unit) = unit_for(total as f64);
    format!("{} of {} {unit}", number(done as f64 / div), number(total as f64 / div))
}

/// Speed split into number and unit: ("22.7", "MB/s").
pub fn speed_parts(bytes_per_sec: f64) -> (String, &'static str) {
    if bytes_per_sec >= MB * 0.1 {
        (format!("{:.1}", bytes_per_sec / MB), "MB/s")
    } else {
        (format!("{:.0}", bytes_per_sec / KB), "KB/s")
    }
}

pub fn speed(bytes_per_sec: f64) -> String {
    let (n, u) = speed_parts(bytes_per_sec);
    format!("{n} {u}")
}

/// Time left, kept simple: seconds under a minute ("30 sec"), whole minutes under an hour
/// ("3 min"), hours and minutes under two hours ("1 h 30 min"), whole hours beyond ("3 h").
pub fn duration(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    if s < 60 {
        format!("{s} sec")
    } else if s < 3600 {
        format!("{} min", s / 60)
    } else if s < 7200 {
        match s % 3600 / 60 {
            0 => "1 h".into(),
            m => format!("1 h {m} min"),
        }
    } else {
        format!("{} h", (s as f64 / 3600.0).round())
    }
}

/// "About 2 min", for the summary line.
pub fn about(secs: f64) -> String {
    format!("About {}", duration(secs))
}

/// What a download says while its name and size are still being asked for; `None` once they are known.
pub fn checking(d: &DownloadView) -> Option<&'static str> {
    let unknown = d.status == Status::Starting && d.total_bytes.is_none() && d.downloaded_bytes == 0;
    unknown.then(|| if bandwidthgoblin_core::engine::torrent_link(&d.url) { "Looking for the torrent…" } else { "Checking the link…" })
}

/// "cdn.kernel.org" from a link.
pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.rsplit_once('@').map_or(host, |(_, h)| h)
}

/// "~/Downloads" instead of the full home path.
pub fn tilde(path: &std::path::Path) -> String {
    // Whole folder names only: /Users/ann is not inside /Users/an.
    match std::env::var_os("HOME").filter(|home| !home.is_empty()).and_then(|home| path.strip_prefix(home).ok().map(|rest| rest.to_owned())) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// Free space on the drive holding `path`, in bytes.
pub fn free_space(path: &std::path::Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        // Safety: `c` is a valid C string and `stat` is a properly sized, writable struct.
        if unsafe { libc::statvfs(c.as_ptr(), &mut stat) } == 0 {
            return Some(stat.f_bavail as u64 * stat.f_frsize as u64);
        }
        None
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut free = 0u64;
        // Safety: `wide` ends in a zero, and the figures not asked for may be null.
        let done = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
        (done != 0).then_some(free)
    }
}

/// A time in seconds since 1970 by this computer's clock: ((year, month from 0, day), hour, minute).
#[cfg(unix)]
fn local(t: u64) -> ((i32, usize, i32), i32, i32) {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = t as libc::time_t;
    // Safety: both pointers are valid for the call.
    unsafe { libc::localtime_r(&t, &mut tm) };
    ((tm.tm_year, tm.tm_mon.clamp(0, 11) as usize, tm.tm_mday), tm.tm_hour, tm.tm_min)
}

#[cfg(windows)]
fn local(t: u64) -> ((i32, usize, i32), i32, i32) {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    // Windows counts tenths of a microsecond since 1601.
    let ticks = t.saturating_add(11_644_473_600).saturating_mul(10_000_000);
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut here): (SYSTEMTIME, SYSTEMTIME) = unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
    // Safety: the pointers are valid for the calls; null means the time zone in use.
    unsafe {
        FileTimeToSystemTime(&file, &mut utc);
        SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut here);
    }
    ((here.wYear as i32, here.wMonth.clamp(1, 12) as usize - 1, here.wDay as i32), here.wHour as i32, here.wMinute as i32)
}

/// "Today 08:14 AM" / "Yesterday 6:02 PM" / "Dec 3" for a time in seconds since 1970.
pub fn when(secs: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (day, hour, minute) = local(secs);
    let clock = format!("{}:{:02} {}", (hour + 11) % 12 + 1, minute, if hour < 12 { "AM" } else { "PM" });
    // Compared as calendar days, so "yesterday" also works on the first of January.
    if day == local(now).0 {
        format!("Today {clock}")
    } else if day == local(now.saturating_sub(86_400)).0 {
        format!("Yesterday {clock}")
    } else {
        const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        format!("{} {}", MONTHS[day.1], day.2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_like_the_design() {
        assert_eq!(size(534_426), "522 KB");
        assert_eq!(size(52_000), "50.8 KB");
        assert_eq!(size(432 * 1024 * 1024), "432 MB");
        assert_eq!(size(3_328_599_655), "3.1 GB");
        assert_eq!(of(751_619_277, 3_328_599_655), "0.7 of 3.1 GB");
    }

    #[test]
    fn times_and_speeds() {
        // Kept simple: seconds under a minute, minutes alone under an hour, hours and
        // minutes under two hours, hours alone past that.
        assert_eq!(duration(47.2), "47 sec");
        assert_eq!(duration(112.0), "1 min");
        assert_eq!(duration(5400.0), "1 h 30 min");
        assert_eq!(duration(7500.0), "2 h");
        assert_eq!(about(130.0), "About 2 min");
        assert_eq!(speed(23.8 * 1024.0 * 1024.0), "23.8 MB/s");
        assert_eq!(speed(50.0 * 1024.0), "50 KB/s");
    }

    #[test]
    fn host_of_a_link() {
        assert_eq!(host("https://cdn.kernel.org/pub/linux.tar.xz"), "cdn.kernel.org");
        assert_eq!(host("http://user:pw@example.com:8080?x=1"), "example.com:8080");
    }
}
