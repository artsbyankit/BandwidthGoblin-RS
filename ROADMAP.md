# Plan for BandwidthGoblin Rust

Written 22 December 2026, at version 0.1.0. What works today is in [STATUS.md](STATUS.md); this is what comes next and why.

**How to read it.** Work goes from step 1 down, but a step doesn't have to be finished before the next starts. Each item says what is wrong or missing, what to do, and how we know it is done. Size: **S** is one small change, **M** touches several parts, **L** is a project of its own.

**Rules that stay**

- Everything is written in Rust, with no other program inside.
- The app keeps its own look and calm feel. New controls fit in; they don't pile up.
- Nobody is asked to sign in to a site inside the app, and nothing reads a browser's cookies.
- Copy protection, age checks and private posts are not worked around.
- Sites are asked politely: requests are spaced out, and the app stops when a site says it is busy.
- "Works" means it was run for real, not only that the tests pass.
- Credit to Plexo and the libraries stays at the front.

## At a glance

| Step | Version | Aim |
| --- | --- | --- |
| 1 | 0.1.x | Prove what is already built |
| 2 | 0.2 | Fix the known weak spots |
| 3 | 0.3 | Playlists, and video sites that hold up |
| 4 | 0.4 | A browser extension people can simply install |
| 5 | 0.5 | Installing and updating without warnings |
| 6 | 0.6 | More control over downloads and networks |
| 7 | 0.7 | Look, motion and access for everyone |
| 8 | 1.0 | Ready to recommend to anyone |
| 9 | later | Android, Usenet and other big pieces |

## Step 1: prove what is already built (0.1.x)

Most of this needs hands and real accounts, not code. It comes first because each test may turn up something that changes the order below.

| # | What | How we know it is done | Size |
| --- | --- | --- | --- |
| 1.1 | **Windows 10 and 11 by hand.** Follow the list in [docs/windows-linux.md](docs/windows-linux.md): start, two networks on one download, a file over 5 GB, a torrent, a YouTube video with Defender on. | Every line ticked on one real PC | M |
| 1.2 | **Linux by hand.** Ubuntu and Fedora, both Wayland and X11. Check that two networks are really both used by an ordinary user, not only by root. | Every line ticked on both | M |
| 1.3 | **Apple silicon.** The same code has never been started on an M-series Mac. | Opens, downloads, sleeps and wakes | S |
| 1.4 | **The extension, signed in.** One click on each: a private X post, a private Instagram post, a Facebook post reached by scrolling, a Reddit gallery, a Pinterest pin. Facebook's feed matters most: that path has only seen made-up pages. | The right files arrive for each | S |
| 1.5 | **Firefox.** Load the extension and repeat two of the clicks. | Same result as Chrome | S |
| 1.6 | **TikTok**, from a place where it isn't blocked. Its links may need a cookie the app never asks for; if so, decide whether to drop it. | Works, or is taken off the list honestly | S |
| 1.7 | **An Instagram post with pictures and videos** that isn't age-restricted. | Every item arrives and plays | S |
| 1.8 | **Subtitles on screen** in VLC, IINA and QuickTime: right language, right moment, also in long videos. | Checked in all three | S |
| 1.9 | **By hand in the window:** opening and dropping a `.torrent`, "Start again" on a data limit, Settings folding while the window is dragged, holding to cancel. | Each tried once, notes kept | S |
| 1.10 | **Awkward places to save:** a read-only folder, a folder deleted mid-download, a full disk, a USB stick pulled out, a 250-character name with emoji. | A plain message each time, nothing lost | M |
| 1.11 | **A data limit reached during a streamed video**, and while a torrent is sharing. | Stops at the limit, carries on after "Start again" | S |

## Step 2: fix the known weak spots (0.2)

Things already seen or strongly suspected.

**Networks and data**

- **2.1 Never use a switched-off network unasked (S, do first).** If every network left on disconnects, the app turns the others on again, so it can quietly use up a phone's data. It should wait instead, and say "Waiting for Ethernet. Use iPhone instead?" with a button. Done when unplugging the only allowed network never sends a byte over another.
- **2.2 Count every byte against a data limit (M).** Bytes from a slow part raced on two connections, from first checks of a link, and from reading web pages aren't counted, so the limit can be passed by a little. Done when the app's count is within 2% of the system's own for a mixed hour of downloads.
- **2.3 Clearer reason when a limit stops a download (S).** A download that can't be split says "every network" is at its limit when only its own one is.
- **2.4 Windows: use IPv6 as well (M).** A network that has both IPv4 and IPv6 is used over IPv4 only.

**Torrents**

- **2.5 File names Windows can't have (M).** A torrent with `:`, `?` or `"` in a name fails there. Such letters need replacing on disk while the torrent keeps its own names inside.
- **2.6 Sharing that reaches people (M).** Nothing listens for incoming connections, so sharing only works with people the app can reach first. Listen on each network, ask the router for a port if the user agrees, and show whether it is reachable.
- **2.7 Trackers that redirect (S).** A tracker's address is checked once; a redirect to an address inside the home network should be refused as well.
- **2.8 Carry on sharing after a restart (S)**, up to the same limit.

**Safety**

- **2.9 Only our extension may send links (S).** Any browser extension can hand the app a link today. Fix the extension's identity and accept only that one.
- **2.10 Keep feeding it broken files (M).** The part that reads video files and playlists takes data from strangers. Run automated random-input testing on it for hours, not only the hand-made bad files there now.

**Speed and weight**

- **2.11 Idle should be idle (M).** With 300 finished downloads the window uses about 10% of one processor core while nothing happens. Find the cause (the moving glow is the first suspect), stop drawing when the window is hidden or untouched, and draw only the rows in view. Aim: under 2%.
- **2.12 A day-long run (S).** Memory rose from 97 to 132 MB in 85 seconds and then levelled off. Run for 24 hours with a steady queue to be sure it isn't a leak.

**Files**

- **2.13 A page saved in place of a file (S).** When a video page can't be read at all, its web page can still end up saved as the download. It should fail with a message.

## Step 3: playlists, and video sites that hold up (0.3)

- **3.1 YouTube playlists (M).** A playlist link becomes one waiting entry that reads the list and is then replaced by one download per video, in order. Skips private and deleted videos and ones already in the list. At most 200 at first, and it says so when a list is longer. Mixes, Watch Later and Liked videos get a plain message, because they need a sign-in or never end. Closing the app halfway must not add anything twice.
  - Then: a small sheet to pick which videos, and a folder named after the playlist with numbered files.
- **3.2 A check before a video starts (M).** Show the title, picture, length and size for each quality, and let one download differ from the settings (quality, sound only, subtitles).
- **3.3 Subtitle choice (M).** Pick languages, and save a separate `.srt` file if wanted.
- **3.4 Know when a site changes (M).** Video sites change without notice. A daily automatic check of a few public links per site should open an issue when one breaks, before users report it.
- **3.5 Fix sites without a whole new version (L).** Today a broken site needs a new release. Look at moving the changeable parts (names, addresses, patterns) to a small signed file the app can fetch.
- **3.6 Dailymotion (S).** It answers some requests with a refusal. Find out whether slower or fewer requests are enough. The app won't pretend to be something it isn't.
- **3.7 Vimeo (S).** Most public videos are refused without the page's own visitor pass. Leave it, and have the extension handle Vimeo pages the user has open.
- **3.8 More kinds of stream (L).** DASH streams, HEVC and AV1 in streamed video, and streams with ad breaks. Copy-protected ones stay out.
- **3.9 Live streams (L).** Record from now until stopped, with the size growing. After 3.8.
- **3.10 New sites by demand.** Add a site when people ask for it in issues, one at a time, each with saved test pages.

## Step 4: an extension people can simply install (0.4)

- **4.1 Put it in the stores (M).** Chrome Web Store (one small fee) and Firefox Add-ons (free, needs an account). Firefox forgets a hand-loaded extension on every restart, so this is the only real way there. Needs a privacy page that says plainly what it reads: the page you click on, and nothing else. The stores may refuse YouTube links; the YouTube part may have to be left out of the Chrome one.
- **4.2 See what was found before sending (M).** A small list with pictures and ticks, in place of sending everything at once.
- **4.3 Right-click a link: "Download with BandwidthGoblin" (S).**
- **4.4 Start the app if it is closed (M)**, in place of a message that it isn't open.
- **4.5 Take over ordinary downloads (L), off by default.** Files the browser would download go to the app, with a list of sites to leave alone and a smallest size. Files behind a sign-in need the browser's session: decide first whether that fits the "no cookies" rule.
- **4.6 Say what was missed, and why (S).** For example "2 of 8 pictures haven't loaded: scroll through the album, then click again".
- **4.7 Safari (L).** Has to be packed as a Mac app and signed. Only after 5.1.

## Step 5: installing and updating without warnings (0.5)

- **5.1 Sign the Mac app (S, but costs money).** An Apple developer account is a yearly fee. Without it every user meets a warning.
- **5.2 Sign the Windows app (M, costs money).** Look at the free signing offered to open-source projects before paying.
- **5.3 A real Windows installer (M).** Start menu entry, uninstaller, the right icon in Explorer, and opening `.torrent` and magnet links.
- **5.4 Open magnet links and `.torrent` files on every system (M).**
- **5.5 Tell people about a new version (S)**, with what changed and a link. Then **update by itself (L)**: checked against a signature, never during a download, and can be switched off.
- **5.6 Package managers (S each).** Homebrew, winget, Flathub, AUR.
- **5.7 A Fedora package and an AppImage (S).** Only `.deb` and `.tar.gz` exist now.
- **5.8 A website page for the Rust app (S)**, with the checklist and downloads.

## Step 6: more control (0.6)

- **6.1 Speed limit for each network (M)**, beside the total one.
- **6.2 Schedule (M).** Download only at certain hours or days, for example at night.
- **6.3 Data limits by day or week (S).** The engine can count by day or month already; only months are shown, and weeks are new.
- **6.4 Many downloads at once (M).** Select several to pause, resume, retry or remove; paste a long list of links and tick which to take.
- **6.5 Order and priority (S).** Drag to reorder; "this one next".
- **6.6 Folders by kind (S).** Videos, music and torrents each to their own folder; choose the folder for one download.
- **6.7 New link for an old download (M).** When a link has run out, paste a fresh one and keep what is there.
- **6.8 Check a file (S).** Paste a checksum and see whether it matches.
- **6.9 Sites that need a name and password (M)**, kept in the system's own keychain.
- **6.10 Proxy (M)**, for all networks or one.
- **6.11 When it is all done (S).** A notification; if wanted, sleep or shut down.
- **6.12 Menu bar and tray (M).** Speed at a glance, pause all, keep going with the window closed. Start with the computer, if wanted.
- **6.13 Command line (M).** The engine has no window in it, so a small `goblin get <link>` is close.

## Step 7: look, motion and access for everyone (0.7)

- **7.1 Try every animation by hand (S).** Many were only checked in still pictures. Fix what feels wrong before adding any.
- **7.2 The networks-into-speed picture (M).** It reads well on dark and weakly on light. Give it real light on the graphics card, if it keeps 60 frames a second.
- **7.3 Real progressive blur (M)** where the list meets the bottom line and behind an open sheet. If it costs smoothness, the fade that is there now stays.
- **7.4 A muddy glow on light (S)** when many sites download at once.
- **7.5 Small windows (S).** Show that a sheet scrolls, and keep Save in view at the smallest size.
- **7.6 Keyboard and screen readers (M).** Reach everything with the keyboard, see where you are, and have names read aloud by VoiceOver and Narrator.
- **7.7 Text size (S).** A larger setting, and follow the system's.
- **7.8 Less motion (S).** Follow the system's "reduce motion".
- **7.9 Languages (L).** Move every sentence out of the code, then start with the languages people ask for and someone can check. The Inter font covers Latin, Greek and Cyrillic letters only, so others need a second font.
- **7.10 A first-run page (S).** Which networks were found, which one is a phone with limited data, and where files go.

## Step 8: ready for anyone (1.0)

1.0 is a promise, not a list of features. All of these have to be true:

- [ ] Steps 1 and 2 are finished, on Mac, Windows and Linux
- [ ] Two weeks of daily use on each system without a lost or damaged file
- [ ] Signed on Mac and Windows, and updates arrive in the app
- [ ] The extension is in at least one store
- [ ] No red line in STATUS.md that a new user would trip over in the first hour
- [ ] Downloads and settings made in 0.1 still open
- [ ] A short help page and a way to send a problem report with private details taken out
- [ ] Someone who isn't us has read the security-sensitive parts

## Step 9: later, each a project of its own

- **9.1 Android (L).** The engine was kept apart from the window for this. Wi-Fi and mobile data at the same time is where a phone gains most. Needs a new touch layout, background downloads within Android's rules, and sharing a link to the app. Google Play may not accept YouTube downloads; F-Droid or a direct file would.
- **9.2 iPhone (L).** Apple's rules on background work and on YouTube make this doubtful. Look into it before promising anything.
- **9.3 Usenet (L).** The Electron edition has it. Only if people ask.
- **9.4 Steer it from a phone (L).** See and add downloads on the computer from a page on the home network, off by default and with a code.
- **9.5 Convert after downloading (L).** Smaller files, or other sound formats such as Opus and FLAC. Pure Rust video encoders are still slow, so sound first.
- **9.6 Bring over the Electron edition's list (M)**, so people can switch without starting again.

## Behind the scenes, all along

- Split `engine.rs` into parts: it holds downloads, torrents, video joining and saving in one very long file.
- Run the tests on all three systems with every change, and test real video joining with sample files kept in the repo.
- Measure speed on every release (one network, two networks, a torrent), so a slowdown is noticed.
- Tidy leftovers: unused drawing code, and warnings about old calls in the window toolkit.
- Update libraries once a month, and watch for security notices.
- Make THIRD-PARTY-LICENSES.txt automatically with each release.
- Update STATUS.md in the same change that alters what works.

## Decisions only the owner can make

| Question | Needed for | Suggestion |
| --- | --- | --- |
| Pay for Apple's yearly developer account? | 5.1, 4.7 | Yes, once a few people use it |
| Pay for the Chrome store, and open a Firefox account? | 4.1 | Yes, after 1.4 passes |
| May the extension pass on a signed-in download's session, if the user turns it on? | 4.5 | Leave it out for now |
| What happens to the Electron edition once this one has caught up? | 1.0 | Keep it, fixes only |
| Android before or after 1.0? | 9.1 | After |

## What to do first

1. Items 1.1 to 1.4: they decide what else is urgent.
2. Item 2.1: it can cost someone money.
3. Item 3.1: the most obvious thing missing.
4. Item 2.11: people notice a warm laptop.
5. Item 4.1: the extension is only useful once it is easy to install.
