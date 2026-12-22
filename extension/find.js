// Finds the video or pictures of the post on screen, in data the page has already loaded.
// Runs inside the page, only when the toolbar button is clicked. It reads no cookie, asks the
// site for nothing, and gives back only the links of the files.
(() => {
  const here = new URL(location.href)
  // Files the post has that couldn't be read, so they are never left out without a word.
  let missed = 0
  const site = here.hostname.replace(/^(www|m|mobile|web)\./, '')

  // Looks through an object and what is in it for all that `wanted` accepts.
  const searchAll = (roots, wanted, most = 60000, enough = Infinity) => {
    const seen = new Set()
    const hits = []
    const queue = roots.filter((r) => r && typeof r === 'object')
    for (let i = 0; i < queue.length && i < most; i++) {
      const value = queue[i]
      if (seen.has(value) || value instanceof Node || value === window) continue
      seen.add(value)
      try {
        if (wanted(value) && hits.push(value) >= enough) return hits
        for (const key of Object.keys(value)) {
          // The page's own tree leads everywhere: only its data is of interest.
          if (/^(return|child|sibling|alternate|stateNode|_owner|_debug)/.test(key)) continue
          const next = value[key]
          if (next && typeof next === 'object') queue.push(next)
        }
      } catch {}
    }
    return hits
  }
  const search = (roots, wanted, most) => searchAll(roots, wanted, most, 1)[0] || null

  const fiberOf = (element) => element[Object.keys(element).find((k) => k.startsWith('__reactFiber$'))]

  // The data React drew an element from: its own, then what surrounds it, nearest first.
  const drawnFrom = (element) => {
    const found = []
    for (const node of [element, ...element.querySelectorAll('div, video, img')].slice(0, 400)) {
      let fiber = fiberOf(node)
      for (let up = 0; fiber && up < (node === element ? 25 : 6); up++, fiber = fiber.return) {
        if (fiber.memoizedProps) found.push(fiber.memoizedProps)
      }
    }
    return found
  }

  // The data a page opened directly carries in its own text, from the scripts that mention `words`.
  const carried = (words, scripts = 'script[type="application/json"]', json = (text) => text) =>
    [...document.querySelectorAll(scripts)].filter((s) => s.textContent.includes(words)).map((s) => { try { return JSON.parse(json(s.textContent)) } catch { return null } })

  // Facebook and Pinterest keep what they load while you scroll in one store (Relay) and hand
  // their elements only references to it. Gives the records `wanted` accepts, references followed.
  const stored = (wanted) => {
    let source
    for (const element of [...document.querySelectorAll('[role="main"], video, img, div')].slice(0, 1000)) {
      for (let fiber = fiberOf(element); fiber && !source; fiber = fiber.return) {
        const props = fiber.memoizedProps
        source = [props?.environment, props?.value?.environment, props?.value].find((e) => typeof e?.getStore === 'function')?.getStore().getSource()
      }
      if (source) break
    }
    if (!source) return []
    const made = new Map()
    const follow = (v) => (v?.__ref ? open(v.__ref) : v?.__refs ? v.__refs.map((id) => id && open(id)) : v)
    const open = (id) => {
      if (made.has(id)) return made.get(id)
      const record = source.get(id)
      if (!record) return null
      const plain = {}
      made.set(id, plain)
      for (const key of Object.keys(record)) {
        // One field asked for in several sizes is several keys: image({"width":100}), and so on.
        let name = key.split('(')[0]
        while (name in plain) name += '+'
        Object.defineProperty(plain, name, { enumerable: true, get: () => follow(record[key]) })
      }
      return plain
    }
    return source.getRecordIDs().map(open).filter((o) => o && wanted(o))
  }

  // Of several posts in a feed, the one nearest the middle of the window.
  const middle = (elements) => {
    const from = (e) => {
      const r = e.getBoundingClientRect()
      return Math.abs((Math.max(r.top, 0) + Math.min(r.bottom, innerHeight)) / 2 - innerHeight / 2) + (r.bottom < 0 || r.top > innerHeight ? 1e6 : 0)
    }
    return [...elements].sort((a, b) => from(a) - from(b))[0]
  }
  const sharpest = (list, size) => [...list].sort((a, b) => size(b) - size(a))[0]
  const named = (files, name) => files.map((f, i) => ({ url: f.url, name: `${name}${files.length > 1 ? ` (${i + 1})` : ''}.${f.ext}` }))

  const x = () => {
    const posts = [...document.querySelectorAll('article')]
    const idOf = (post) => [...post.querySelectorAll('a[href*="/status/"]')].map((a) => a.pathname.match(/\/status\/(\d+)/)?.[1]).find(Boolean)
    let id = here.pathname.match(/\/status\/(\d+)/)?.[1]
    const post = (id && posts.find((p) => p.querySelector(`a[href*="/status/${id}"]`))) || middle(posts)
    if (!post) return []
    id = id || idOf(post)
    if (!id) return []
    const from = drawnFrom(post)
    // X's page hands a post's files to its gallery together with the post they belong to, which
    // tells them from a quoted post's. The older page keeps them inside the post itself.
    const own = search(from, (o) => o.permalink?.restId === id && o.__id)?.__id
    const gallery = own && search(from, (o) => Array.isArray(o.mediaItems) && o.mediaItems[0]?.media_url_https && o.tweet?.__id === own)
    const listed = (t) => (t.extended_entities || t.legacy?.extended_entities)?.media
    const older = gallery ? null : search(from, (o) => (o.id_str === id || o.rest_id === id) && Array.isArray(listed(o)))
    // The gallery only names a video's cover; the video itself is with its player.
    const played = (m) => search(from, (o) => o.tweet?.__id === own && o.media?.media_url_https === m.media_url_https && o.media.video_info?.variants)?.media
    const files = (gallery?.mediaItems || (older && listed(older)) || []).flatMap((m) => {
      if (m.type !== 'photo') {
        const variants = (m.video_info || played(m)?.video_info)?.variants || []
        const video = sharpest(variants.filter((v) => v.content_type === 'video/mp4'), (v) => v.bitrate || 0)
        if (!video) missed++
        return video ? [{ url: video.url, ext: 'mp4' }] : []
      }
      return [{ url: `${m.media_url_https}?name=orig`, ext: m.media_url_https.endsWith('.png') ? 'png' : 'jpg' }]
    })
    return named(files, `X post ${id}`)
  }

  const instagram = () => {
    const CODE = /\/(?:p|reel|reels|tv)\/([\w-]+)/
    const post = middle(document.querySelectorAll('article')) || document.querySelector('main') || document.body
    const code = here.pathname.match(CODE)?.[1] || [...post.querySelectorAll('a[href]')].map((a) => a.pathname.match(CODE)?.[1]).find(Boolean)
    if (!code) return []
    const wanted = (o) => (o.code === code || o.shortcode === code) && (o.video_versions || o.image_versions2 || o.carousel_media)
    // A page opened directly carries its post as data; one reached by scrolling was drawn from it.
    const found = search(drawnFrom(post), wanted) || search(carried(code), wanted, 400000)
    if (!found) return []
    const files = (found.carousel_media?.length ? found.carousel_media : [found]).flatMap((m) => {
      const area = (v) => (v.width || 0) * (v.height || 0)
      const video = m.video_versions?.length && sharpest(m.video_versions, area)
      if (video) return [{ url: video.url, ext: 'mp4' }]
      const image = m.image_versions2?.candidates?.length && sharpest(m.image_versions2.candidates, area)
      return image ? [{ url: image.url, ext: 'jpg' }] : []
    })
    return named(files, `Instagram ${code}`)
  }

  const facebook = () => {
    // The page's own text first, then what came later.
    const about = (words, wanted) => [...searchAll(carried(words), wanted, 400000), ...stored(wanted)]
    const MEDIA = /\/(?:reel|videos(?:\/[^/]+)?|photos(?:\/[^/]+)?)\/(\d+)/
    const POST = /\/(?:posts|permalink)\/(?:[^/]+\/)?(pfbid\w+|\d+)/
    const mediaIn = (url) => url.pathname.match(MEDIA)?.[1] || (/^\/(photo|photo\.php|watch|watch\/live|video\.php)\/?$/.test(url.pathname) && (url.searchParams.get('fbid') || url.searchParams.get('v'))) || null
    const postIn = (url) => url.pathname.match(POST)?.[1] || url.searchParams.get('story_fbid')

    const storyNamed = (name) => about(name, (o) => o.id && Array.isArray(o.attachments) && (o.post_id === name || [o.permalink_url, o.wwwURL, o.url].some((u) => typeof u === 'string' && u.split(/[/?&=]/).includes(name))))[0]?.id
    // A post in a feed: comments are articles too, but inside the post's or with a label.
    const shown = () => {
      const front = [...document.querySelectorAll('[role="dialog"]')].filter((d) => d.querySelector('[role="article"]')).pop() || document
      const post = middle([...front.querySelectorAll('[role="article"], [aria-posinset]')].filter((a) => !a.parentElement.closest('[role="article"], [aria-posinset]') && !(a.getAttribute('role') === 'article' && a.hasAttribute('aria-label'))))
      if (!post) return {}
      let fiber = fiberOf(post)
      for (let up = 0; fiber && up < 40; up++, fiber = fiber.return) {
        // The nearest reference to a story is the post's own: 'UzpfS' is how those ids begin.
        const story = Object.values(fiber.memoizedProps || {}).find((v) => typeof v?.__id === 'string' && v.__id.startsWith('UzpfS'))
        if (story) return { story: story.__id }
      }
      const links = [...post.querySelectorAll('a[href]')].filter((a) => a.closest('[role="article"], [aria-posinset]') === post).map((a) => new URL(a.href, here))
      const name = links.map(postIn).find(Boolean)
      return name ? { story: storyNamed(name) } : { media: links.map(mediaIn).find(Boolean) }
    }

    let media = mediaIn(here)
    let story = !media && postIn(here) && storyNamed(postIn(here))
    if (!media && !story) ({ media, story } = shown())
    const ids = new Set(media ? [media] : [])
    let count = ids.size
    if (story) {
      // Only `attachments` is the post's own; a post it shares is under `attached_story`.
      for (const own of about(story, (o) => o.id === story && Array.isArray(o.attachments))) {
        let listed = 0
        for (const a of own.attachments) {
          const styled = a?.styles?.attachment
          const groups = [a, styled].flatMap((o) => Object.keys(o || {}).filter((k) => k.includes('subattachments')).map((k) => o[k])).filter(Boolean)
          const parts = groups.flatMap((g) => g.nodes || (Array.isArray(g) ? g : [])).map((n) => n?.media)
          const all = (parts.length ? parts : [a?.media, styled?.media]).filter((m) => m?.id && /^(Photo|Video)$/.test(m.__typename || m.__isMedia))
          all.forEach((m) => ids.add(m.id))
          // An album names how many it has, and only the first few of them.
          listed += Math.max(new Set(all.map((m) => m.id)).size, ...groups.map((g) => g.count || 0))
        }
        count = Math.max(count, listed)
      }
    }
    if (!ids.size) return []
    const known = [...ids].map((id) => about(id, (o) => o.id === id))
    const files = known.flatMap((parts) => {
      const links = (key) => parts.flatMap((o) => [o.videoDeliveryLegacyFields?.[key], o[key]])
      const whole = parts.flatMap((o) => o.videoDeliveryResponseFragment?.videoDeliveryResponseResult?.progressive_urls || [])
      const quality = (hd) => whole.filter((p) => (p.metadata?.quality === 'HD') === hd).map((p) => p.progressive_url)
      // These have sound and picture in one file. The sharper ones in the DASH list don't.
      const video = [...links('browser_native_hd_url'), ...links('playable_url_quality_hd'), ...quality(true), ...links('browser_native_sd_url'), ...links('playable_url'), ...quality(false)].find((u) => u && !/\.mpd/.test(u))
      if (video) return [{ url: video, ext: 'mp4' }]
      // A video's cover is not the video.
      if (!parts.some((o) => o.__typename === 'Photo' || o.__isMedia === 'Photo')) return []
      const pictures = parts.flatMap((o) => ['viewer_image', 'photo_image', 'image'].flatMap((k) => Object.keys(o).filter((n) => n.replace(/\++$/, '') === k).map((n) => o[n]))).filter((i) => i?.uri)
      const picture = sharpest(pictures, (i) => (i.width || 0) * (i.height || 0))
      return picture ? [{ url: picture.uri, ext: /dst-jpg/.test(picture.uri) || !/\.png\?/.test(picture.uri) ? 'jpg' : 'png' }] : []
    })
    missed += Math.max(count, ids.size) - files.length
    return named(files, `Facebook ${media || known.length === 1 ? [...ids][0] : atob(story).split(':').pop()}`)
  }

  const reddit = () => {
    const id = here.pathname.match(/\/(?:comments|gallery)\/(\w+)/)?.[1]
    const post = (id && document.getElementById(`t3_${id}`)) || middle(document.querySelectorAll('shreddit-post, shreddit-ad-post'))
    if (!post) return []
    const type = post.getAttribute('post-type')
    const own = (what) => [...post.querySelectorAll(what)].filter((e) => e.closest('shreddit-post, shreddit-ad-post') === post)
    const files = new Map()
    const add = (link) => {
      let url
      try { url = new URL(link, here) } catch { return false }
      // A preview is a smaller copy of the picture of the same name on i.redd.it.
      const [, name, ext] = url.pathname.match(/^\/(?:[^/]*-)?(\w+)\.(jpe?g|png|gif|webp)$/i) || []
      if (!name || !/^(i|preview)\.redd\.it$/.test(url.hostname)) return false
      files.set(name, { url: `https://i.redd.it/${name}.${ext}`, ext: ext.toLowerCase().replace('jpeg', 'jpg') })
      return true
    }
    const imageLinks = (img) => [img.getAttribute('src'), img.getAttribute('data-lazy-src'), ...(img.getAttribute('srcset') || img.getAttribute('data-lazy-srcset') || '').split(/\s+/)].filter(Boolean)
    // Of a picture or GIF post, the post itself names the file.
    if (add(post.getAttribute('content-href'))) return named([...files.values()], `Reddit ${post.id.slice(3)}`)
    const players = own('shreddit-player, shreddit-player-2')
    for (const player of players) {
      // Reddit streams sound and picture apart, but also names whole files for its share button.
      let whole = []
      try { whole = JSON.parse(player.getAttribute('packaged-media-json')).playbackMp4s.permutations.map((p) => p.source) } catch {}
      const video = sharpest(whole.filter((s) => s?.url), (s) => (s.dimensions?.width || 0) * (s.dimensions?.height || 0))
      if (video) files.set(video.url, { url: video.url, ext: 'mp4' })
      else missed++
    }
    const pages = own('gallery-carousel li')
    for (const page of pages) {
      if (![...page.querySelectorAll('img')].flatMap(imageLinks).some(add)) missed++
    }
    // Pictures within a text post.
    if (!players.length && !pages.length) own('[slot="text-body"] img, [slot="post-media-container"] img').forEach((img) => imageLinks(img).some(add))
    if (!files.size && !missed && /^(video|gif|image|gallery)$/.test(type)) missed++
    return named([...files.values()], `Reddit ${post.id.slice(3)}`)
  }

  const tiktok = () => {
    const ID = /\/(?:video|photo)\/(\d+)/
    const post = middle(document.querySelectorAll('article, [data-e2e="recommend-list-item-container"]')) || document.body
    const id = here.pathname.match(ID)?.[1] || post.querySelector('[id^="xgwrapper-"]')?.id.match(/(\d{10,})$/)?.[1] || [...post.querySelectorAll('a[href]')].map((a) => a.pathname.match(ID)?.[1]).find(Boolean)
    if (!id) return []
    const wanted = (o) => o.id === id && (o.video || o.imagePost)
    const found = search(carried(id), wanted, 400000) || search(drawnFrom(post), wanted)
    if (!found) return []
    const link = (list) => (Array.isArray(list) ? list : [list]).find((u) => typeof u === 'string' && u.startsWith('https:'))
    const pictures = found.imagePost?.images
    if (pictures?.length) {
      const files = pictures.flatMap((p) => {
        const url = link(p.imageURL?.urlList)
        if (!url) missed++
        return url ? [{ url, ext: new URL(url).pathname.match(/\.(png|webp)$/)?.[1] || 'jpg' }] : []
      })
      return named(files, `TikTok ${id}`)
    }
    const sizes = (found.video.bitrateInfo || []).map((b) => ({ url: link(b.PlayAddr?.UrlList), area: (b.PlayAddr?.Width || 0) * (b.PlayAddr?.Height || 0), rate: b.Bitrate || 0 })).filter((b) => b.url)
    // `downloadAddr` has a watermark over the picture, so it isn't used.
    const url = sizes.sort((a, b) => b.area - a.area || b.rate - a.rate)[0]?.url || link(found.video.playAddr)
    if (!url) missed++
    return url ? named([{ url, ext: 'mp4' }], `TikTok ${id}`) : []
  }

  const pinterest = () => {
    // In a wall of pins none is the one on screen: only an opened pin counts.
    const id = here.pathname.match(/\/pin\/(?:.*--)?([\w-]+)/)?.[1]
    if (!id) return []
    const wanted = (o) => (o.entityId === id || o.id === id) && Object.keys(o).some((k) => /^(images|videos)/.test(k))
    const parts = [
      ...searchAll(carried(id), wanted, 400000),
      // Pinterest's newer pages carry theirs as the second half of a call: name("query", {data}).
      ...searchAll(carried(id, 'script[data-relay-completed-request]', (t) => t.slice(t.indexOf('", {') + 3, t.lastIndexOf('}') + 1)), wanted, 400000),
      ...stored(wanted)
    ]
    if (!parts.length) return []
    // Every size of one picture or video, whatever the page calls each.
    const sizes = (things) => searchAll(things, (o) => typeof o.url === 'string' && /^https:\/\/[\w.-]+\.pinimg\.com\//.test(o.url), 5000)
    const area = (s) => (s.width || 0) * (s.height || 0)
    const pick = (videos, images) => {
      const video = sharpest(sizes(videos).filter((s) => /\.mp4$/.test(new URL(s.url).pathname)), area)
      if (video) return [{ url: video.url, ext: 'mp4' }]
      // Its cover is not the video.
      const image = !videos.length && sharpest(sizes(images).filter((s) => /\.(jpe?g|png|gif|webp)$/i.test(s.url)), (s) => (s.url.includes('/originals/') ? 1e12 : 0) + area(s))
      if (image) return [{ url: image.url, ext: image.url.match(/\w+$/)[0].toLowerCase().replace('jpeg', 'jpg') }]
      missed++
      return []
    }
    const under = (o, name) => Object.keys(o || {}).filter((k) => name.test(k)).map((k) => o[k]).filter((v) => v && typeof v === 'object')
    const first = (name, inner) => parts.flatMap((o) => under(o, name)).map((o) => under(o, inner)[0]).find((l) => Array.isArray(l) && l.length)
    const pages = first(/^story_?pin_?data/i, /^pages/)
    const slots = first(/^carousel_?data/i, /^carousel_?slots/i)
    const files = pages?.some((p) => under(p, /^blocks/)[0]?.some?.((b) => under(b, /^(video|image)/).length))
      ? pages.flatMap((p) => under(p, /^blocks/)[0] || []).flatMap((b) => {
          const [videos, images] = [under(b, /^video/), under(b, /^image/)]
          return videos.length || images.length ? pick(videos, images) : []
        })
      : slots
        ? slots.flatMap((s) => pick(under(s, /^video/), under(s, /^image/)))
        : pick(parts.flatMap((o) => under(o, /^videos/)), parts.flatMap((o) => under(o, /^images/)))
    return named(files, `Pinterest ${id}`)
  }

  // Any other site: the video being shown, if it is one plain file.
  const any = () => {
    const shown = middle([...document.querySelectorAll('video')].filter((v) => /^https?:/.test(v.currentSrc || v.src)))
    const link = shown?.currentSrc || shown?.src || document.querySelector('meta[property="og:video:secure_url"], meta[property="og:video"]')?.content
    let file
    try { file = new URL(link, here) } catch { return [] }
    if (!/^https?:$/.test(file.protocol) || /\.(m3u8|mpd)$/i.test(file.pathname)) return []
    const ext = file.pathname.match(/\.(mp4|webm|mov|m4v)$/i)?.[1].toLowerCase()
    if (!ext && !shown) return []
    return named([{ url: file.href, ext: ext || 'mp4' }], (document.title || site).slice(0, 120))
  }

  const find = () => {
    // The app reads these for itself, from the page's own link.
    if (/^(youtube\.com|youtu\.be|music\.youtube\.com)$/.test(site)) return /\/(watch|shorts|live)/.test(here.pathname) ? [{ url: here.href }] : []
    if (site === 'x.com' || site === 'twitter.com') return x()
    if (site === 'instagram.com') return instagram()
    if (site === 'facebook.com') return facebook()
    if (/(^|\.)reddit\.com$/.test(site)) return reddit()
    if (site === 'tiktok.com') return tiktok()
    if (/(^|\.)pinterest\.[a-z.]+$/.test(site)) return pinterest()
    return any()
  }
  try {
    return { files: find(), missed }
  } catch {
    return { files: [], missed }
  }
})()
