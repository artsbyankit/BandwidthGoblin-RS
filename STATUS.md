# What works, and what is in progress

As of version 0.1.0 (22 December 2026). "Works" means it was run for real on a Mac, not only in the automatic tests.

What comes next is in the [plan](ROADMAP.md).

✅ works · 🟡 partly, or not fully tested · ❌ not working or not built

If you try something marked 🟡, please [say how it went](https://github.com/artsbyankit/BandwidthGoblin-RS/issues).

| Video sites | | |
| --- | --- | --- |
| YouTube, up to 4K with AV1 or VP9 | ✅ | |
| Pages with a video in them, streamed video (`.m3u8`) | ✅ | |
| Dailymotion | 🟡 | works, but the site often turns the app away |
| Vimeo | 🟡 | most videos are refused by Vimeo |
| TikTok | 🟡 | built, never tested on the real site |
| YouTube playlists | ❌ | in progress |
| Live streams, copy-protected video | ❌ | can't be saved |

| Social posts | | |
| --- | --- | --- |
| Public posts on X, Instagram, Facebook, Reddit, Pinterest | ✅ | every picture of a post |
| Instagram posts with both pictures and videos | 🟡 | not tested yet |
| Private or age-restricted posts | ❌ | only through the browser extension, below |

| Browser extension | | |
| --- | --- | --- |
| Public Instagram posts, YouTube, ordinary video pages | ✅ | in Chromium |
| X | 🟡 | finds the files; sending them to the app isn't tested |
| Facebook, Reddit, TikTok, Pinterest | 🟡 | tested on saved or made-up pages only |
| Private posts, Firefox | 🟡 | not tested yet |
| Safari | ❌ | not built |

| Sound and subtitles | | |
| --- | --- | --- |
| Sound only, as M4A, MP3 (320 kbps) or WAV | ✅ | |
| Subtitles built into YouTube videos | 🟡 | saved in the file; not checked on screen |

| Torrents | | |
| --- | --- | --- |
| Magnet links, links to `.torrent` files, several at once, resume | ✅ | |
| Never writes over your files; cancelling removes only its own | ✅ | |
| Opening or dropping a `.torrent` file | 🟡 | not tried by hand |
| Sharing finished torrents | 🟡 | works in tests; little tried for real |

| Downloads and networks | | |
| --- | --- | --- |
| Direct links, pause, resume, queue, speed limit, recovery after a forced quit | ✅ | |
| Several networks at once | ✅ | |
| Monthly data limit for each network | ✅ | not tested with streamed video |
| Read-only or deleted download folder | 🟡 | not tested |
| All the networks you left on disconnect | 🟡 | the app then uses the others, which could be your phone's |
| Usenet, schedules, proxies, automatic updates, translations | ❌ | not built |

| Systems | | |
| --- | --- | --- |
| Mac, Intel | ✅ | the version used every day |
| Mac, Apple silicon | 🟡 | same code, not tried on one |
| Windows 10 and 11 | 🟡 | builds and passes its tests; not tried by hand |
| Linux | 🟡 | builds and passes its tests; not tried by hand |
| Android, iPhone | ❌ | not built |
