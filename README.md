<p align="center"><img src="assets/logo.png" width="128" alt="BandwidthGoblin logo"></p>

<h1 align="center">BandwidthGoblin Rust</h1>

<p align="center">
  A free, open-source download manager that uses every connection your computer has at once:<br>
  Wi-Fi, Ethernet and a tethered phone, together on one download. Written in Rust.
</p>

<p align="center">
  <a href="https://github.com/artsbyankit/BandwidthGoblin-RS/releases/latest"><b>Download</b></a> ·
  <a href="STATUS.md"><b>What works and what doesn't yet</b></a> ·
  <a href="ROADMAP.md">What comes next</a> ·
  <a href="#install">Install</a> ·
  <a href="#credits">Credits</a>
</p>

<p align="center"><img src="assets/screenshot.png" width="820" alt="Two torrents and a YouTube video downloading"></p>

This is the Rust edition of [BandwidthGoblin](https://github.com/artsbyankit/BandwidthGoblin), which is built with Electron. It is a first version: the [checklist](STATUS.md) says what works, what is half tested and what is still in progress.

## Credits

BandwidthGoblin is not original work.

- **It is based on [Plexo](https://github.com/anmolkapil/plexo) by [Anmol Kapil](https://github.com/anmolkapil)** ([getplexo.app](https://getplexo.app), MIT). The idea of one download over several networks, the app's design and the download logic come from Plexo. The engine here is a port of Plexo's TypeScript to Rust, and the way the browser extension talks to the app follows Plexo's. If you like it, [star Plexo](https://github.com/anmolkapil/plexo) and [support its author](https://ko-fi.com/I5Q128RXSP).
- **[yt-dlp](https://github.com/yt-dlp/yt-dlp)** (Unlicense): reading video sites follows its methods. **[FFmpeg](https://ffmpeg.org)** does the joining of picture and sound in the original app. In this edition both jobs are done by its own Rust code; neither program is inside.
- **[librqbit](https://github.com/ikatson/rqbit)** by Igor Katson (Apache 2.0) is the torrent engine.
- **[Symphonia](https://github.com/pdeljanov/Symphonia)** by Philip Deljanov (MPL 2.0) decodes sound, and **[rusty_mp3](https://github.com/Remade-With-Rust/remade_ffmpeg_rs)** (Apache 2.0) writes MP3s.
- **[egui](https://github.com/emilk/egui)** by Emil Ernerfeldt draws the window; [tokio](https://tokio.rs), [reqwest](https://github.com/seanmonstar/reqwest), [hyper](https://hyper.rs) and [rustls](https://github.com/rustls/rustls) do the networking.
- **[Inter](https://rsms.me/inter)** by Rasmus Andersson (SIL Open Font License) is the font.
- The rules for how many connections to open follow [Gopeed](https://github.com/GopeedLab/gopeed), [aria2](https://aria2.github.io) and [Surge](https://github.com/surge-downloader/surge), as Plexo's notes say.

Every other library and its licence is in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).

The work on top of Plexo is vibe coded, written with AI ([Claude Code](https://claude.com/claude-code)) rather than by hand. Problems in it are ours, not Plexo's: please report them [here](https://github.com/artsbyankit/BandwidthGoblin-RS/issues).

## Install

Get the file for your computer from the [latest release](https://github.com/artsbyankit/BandwidthGoblin-RS/releases/latest). The builds aren't signed with a paid certificate, so your system asks before the first start.

### Mac (macOS 11 or newer)

1. Download the `.dmg`: `apple-silicon` for M1 and later, `intel` for older Macs.
2. Open it and drag BandwidthGoblin Rust onto Applications.
3. Open the app. If macOS says it can't check it, go to System Settings, Privacy & Security, and choose **Open Anyway**.

### Windows 10 and 11

1. Download the `windows` `.zip` and unpack it anywhere.
2. Start `BandwidthGoblin.exe`. At "Windows protected your PC", choose **More info**, then **Run anyway**.

### Linux

On Ubuntu 22.04, Debian 12 or newer, download the `.deb` (`amd64` for most PCs, `arm64` for ARM) and install it:

```bash
sudo apt install ./bandwidthgoblin-rust_*.deb
```

On any other distribution, unpack the `.tar.gz` for yourself only:

```bash
tar xzf bandwidthgoblin-*-linux-*.tar.gz -C ~/.local --strip-components=1
```

The Mac version is the one used every day. **The Windows and Linux versions are new and have hardly been tried**: please say what breaks.

### Browser extension

For posts a site shows only to you. It isn't in any store: load the [extension](extension) folder by hand, as [its page](extension/README.md) explains.

## What it does

- Downloads one file over several networks at once, with pause, resume (also after a restart), a queue, a speed limit and a monthly data limit for each network
- Torrents: magnet links and `.torrent` files. It never writes over a file you already have
- YouTube videos, up to 4K with AV1 or VP9, with subtitles built in; or only the sound as M4A, MP3 or WAV
- Public posts on X, Instagram, Facebook, Reddit and Pinterest, with every picture of a post
- Streamed video (`.m3u8`) and most pages that name their video
- A Simple and a Detailed layout, light and dark, and a Performance mode for slower computers

Only download what you have the right to download.

The [checklist](STATUS.md) goes through all of it, with what isn't there yet.

## Two networks only help when they are two connections

Wi-Fi from your router plus a phone tethered over USB is faster than either. Wi-Fi and Ethernet on the same router share one connection, so the total stays the same.

## Build it yourself

You need [Rust](https://rustup.rs) (stable) and a C compiler. [docs/windows-linux.md](docs/windows-linux.md) has what Windows and Linux need.

```bash
cargo run --release -p bandwidthgoblin
```

To make the files in the releases: `scripts/bundle-macos.sh --dmg`, `scripts/bundle-linux.sh` or `scripts/bundle-windows.ps1`. The tests use a local test server:

```bash
cargo test --workspace
```

| Folder | What is in it |
| --- | --- |
| `crates/bg-core` | the download engine, with no window |
| `crates/bg-desktop` | the desktop app |
| `extension` | the browser extension |
| `scripts` | make the installers |

## Licence

MIT. [LICENSE](LICENSE) keeps Plexo's copyright notice.
