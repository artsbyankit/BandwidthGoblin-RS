# Checking the app on Windows and Linux

The code was written on a Mac and has hardly been tried on either system. This is what to check on

## Windows 10 or 11

Needs [Rust](https://rustup.rs) (the MSVC one) and Visual Studio Build Tools with "Desktop
development with C++" (which includes CMake, in case aws-lc asks for it).

```powershell
cargo test -p bandwidthgoblin-core
cargo test -p bandwidthgoblin
powershell -ExecutionPolicy Bypass -File scripts\bundle-windows.ps1
```

Over SSH only the build and tests work: open the app from the desktop itself (or Remote Desktop).
Unpack the zip and start `BandwidthGoblin.exe`:

1. One window opens, with no console behind it. Starting it again brings the first one forward.
2. The networks card lists Wi-Fi, Ethernet and a tethered phone, each as the right kind, and not
   WSL, Hyper-V, VirtualBox, a VPN or an unplugged port.
3. With two networks on, one download draws on both (compare with Task Manager, Performance).
   Do the same with a torrent (Windows may ask about the firewall; it should work after "No" too).
   Unplug one network half way: the download carries on.
4. A file over 5 GB starts at full speed at once, with no minutes of disk writing first
   (that would mean the part file is not sparse). Try once on an exFAT stick as well.
5. Cancel a running download: its `.bgpart` file goes. Finish a YouTube video: it is joined and
   renamed with Defender on.
6. Free space, "Today 8:14 AM" times and a daily data limit follow the computer's own clock.
7. "Show in folder" selects the file, also with spaces, commas and é in the name.
8. A torrent whose file names have `:` or `?` in them (see "Known gaps").
9. Graphics: a normal start, then `$env:WGPU_BACKEND="gl"`, `"vulkan"` and `"dx12"` before
   starting it, and once in a virtual machine or over Remote Desktop with no graphics card.

## Linux

Needs Rust and a C compiler. On Ubuntu or Debian: `sudo apt install build-essential cmake pkg-config`.
Build on the oldest system it should run on: the binary needs that glibc or newer.

```bash
export RUST_FONTCONFIG_DLOPEN=1   # or install libfontconfig1-dev
cargo test -p bandwidthgoblin-core
cargo test -p bandwidthgoblin
scripts/bundle-linux.sh
tar xzf target/bandwidthgoblin-*-linux-*.tar.gz -C ~/.local --strip-components=1
```

1. The app is in the menu with its icon, under both Wayland and X11 (sign out and in once if
   `~/.local/bin` was only just made: it has to be on the PATH).
2. The networks card lists the real devices, and not docker, podman, libvirt, `tun0` or `wg0`.
3. With two networks on, one download draws on both (`ip -s link`), run as an ordinary user.
   If the second one gets nothing, check `ip route` (each needs its own default route) and
   `sysctl net.ipv4.conf.all.rp_filter` (1 drops the answers; 2 is right).
4. On a kernel older than 5.7 only root may bind to a device. The app then goes by address, which
   works for the main network only, unless routing rules are set up for the others.
5. The folder picker opens (it needs `xdg-desktop-portal`, or `zenity`), and downloads go to the
   system's own Downloads folder on a system that isn't in English.
6. "Show in folder" opens the folder. Close the lid and open it again: downloads carry on.
7. Graphics: a normal start, then with `WGPU_BACKEND=gl` and `WGPU_BACKEND=vulkan`, and once in a
   virtual machine with no graphics card (needs `libegl1` and Mesa's software driver).

## Known gaps

- Torrents: the torrent library uses file names as they come. On Windows a name with `:`, `?` or
  `"` in it can't be created.
- Windows: a network with both IPv4 and IPv6 is used over IPv4 only for ordinary downloads.
- Windows: the exe itself has the plain icon in Explorer; the window has the right one.
- The system's own font is used on macOS only.
