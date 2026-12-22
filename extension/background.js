// The app listens on the first of these that is free (crates/bg-core/src/bridge.rs).
const PORTS = [19291, 19292, 19293]

async function appPort() {
  const answers = await Promise.all(
    PORTS.map(async (port) => {
      try {
        const reply = await fetch(`http://127.0.0.1:${port}/ping`, { signal: AbortSignal.timeout(1500) })
        return (await reply.json()).app === 'bandwidthgoblin-rust' ? port : null
      } catch {
        return null
      }
    })
  )
  return answers.find(Boolean)
}

// This computer and the home or office network, by address or by the usual names.
const INSIDE = /^(\[.*\]|[^.]+|.*\.(localhost|local|lan|internal|home\.arpa)|(0|10|127)(\.\d+){3}|(192\.168|169\.254|172\.(1[6-9]|2\d|3[01])|100\.(6[4-9]|[7-9]\d|1[01]\d|12[0-7]))(\.\d+){2})$/

/** Whether a found file can be one of the page's own. The finder runs among the page's own
 * scripts, which can put anything in its answer: only what it would itself give is passed on. */
function fair(file, page) {
  try {
    const link = new URL(file.url)
    if (!/^https?:$/.test(link.protocol)) return false
    // Only a YouTube page is sent as itself, without a name.
    if (file.name === undefined) return /^((www|m|music)\.)?(youtube\.com|youtu\.be)$/.test(link.hostname)
    if (typeof file.name !== 'string' || !/\.(mp4|webm|mov|m4v|jpg|png|gif|webp)$/i.test(file.name)) return false
    return !INSIDE.test(link.hostname.replace(/\.$/, '')) || link.hostname === new URL(page).hostname
  } catch {
    return false
  }
}

/** What to tell the user about one click: [went well, words]. */
async function send(tabId, page) {
  const [found] = await chrome.scripting.executeScript({ target: { tabId }, world: 'MAIN', files: ['find.js'] })
  const { files: listed, missed = 0 } = found?.result || {}
  const files = (Array.isArray(listed) ? listed : []).filter((f) => fair(f, page)).slice(0, 50).map(({ url, name }) => ({ url, name }))
  if (!files.length && missed) return [false, 'This page gives no complete video file. If it isn’t playing yet, play it and click again.']
  if (!files.length) return [false, 'No video or picture found here. Open the post itself and try again.']
  const port = await appPort()
  if (!port) return [false, 'BandwidthGoblin isn’t open. Open it and click again.']
  const reply = await fetch(`http://127.0.0.1:${port}/add`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ files }),
    signal: AbortSignal.timeout(5000)
  })
  if (!reply.ok) return [false, 'BandwidthGoblin couldn’t take this one.']
  if (missed) return [false, `Sent ${files.length}, but ${missed} more hadn’t loaded. Play it, then click again.`]
  return [true, files.length > 1 ? `Sent ${files.length} files to BandwidthGoblin` : 'Sent to BandwidthGoblin']
}

function say(words) {
  document.getElementById('bandwidthgoblin-says')?.remove()
  const box = document.createElement('div')
  box.id = 'bandwidthgoblin-says'
  box.setAttribute('role', 'status')
  box.textContent = words
  box.style.cssText = 'position:fixed;top:16px;right:16px;z-index:2147483647;padding:10px 16px;border-radius:999px;background:#17191c;color:#fff;font:500 13px/1.4 system-ui,sans-serif;box-shadow:0 4px 16px rgba(0,0,0,.25)'
  document.documentElement.append(box)
  setTimeout(() => box.remove(), 4000)
}

async function clicked(tab) {
  const [ok, words] = await send(tab.id, tab.url).catch(() => [false, 'This page can’t be read.'])
  chrome.action.setBadgeBackgroundColor({ color: ok ? '#2f7d4f' : '#b3402e' })
  chrome.action.setBadgeText({ tabId: tab.id, text: ok ? '✓' : '!' })
  setTimeout(() => chrome.action.setBadgeText({ tabId: tab.id, text: '' }).catch(() => {}), 4000)
  await chrome.scripting.executeScript({ target: { tabId: tab.id }, func: say, args: [words] }).catch(() => {})
  return words
}

chrome.action.onClicked.addListener(clicked)
