import { clock, follow, render } from './schedule.js'

const get = id => document.getElementById(id)
const video = get('video')
const message = get('message')
let version, hls, paused = false
let stalled = 0

function show(text) {
  message.textContent = text
  message.hidden = !text
}

function detach() {
  version = null
  video.onloadedmetadata = null
  hls?.destroy()
  hls = null
  video.removeAttribute('src')
  video.load()
}

function retry() {
  if (!version) return
  detach()
  show('Reconnecting to the broadcast…')
}

function play() {
  show('')
  if (!paused) video.play().catch(() => {
    // Some mobile browsers require a gesture. Keep native controls available.
    if (version) show('')
  })
}

function connect(id) {
  if (version) detach()
  version = id
  stalled = 0
  const path = '/stream/live.m3u8?v=' + id
  show('Loading the broadcast…')
  if (video.canPlayType('application/vnd.apple.mpegurl')) {
    video.src = path
    video.onloadedmetadata = play
  } else if (window.Hls?.isSupported()) {
    hls = new Hls({ liveSyncDurationCount: 3, backBufferLength: 12, maxBufferLength: 12 })
    hls.on(Hls.Events.ERROR, (_, e) => { if (e.fatal && version === id) retry() })
    hls.on(Hls.Events.MANIFEST_PARSED, play)
    hls.loadSource(path)
    hls.attachMedia(video)
  } else {
    show('Live playback requires a browser that supports HLS video.')
  }
}

video.addEventListener('error', retry)
video.addEventListener('playing', () => {
  paused = false
  stalled = 0
  show('')
})
video.addEventListener('waiting', () => { stalled ||= Date.now() })
video.addEventListener('pause', () => {
  if (version && video.readyState >= 2) paused = true
})
video.addEventListener('ended', retry)
video.addEventListener('timeupdate', () => { stalled = 0 })

const messages = {
  offline: 'The antenna signal is unavailable. Reconnecting…',
  busy: 'The broadcast is temporarily unavailable. Retrying…',
  starting: 'Tuning in…',
}
const timing = {
  overtime: 'Staying with the game until the finish.',
  stale: 'Waiting for confirmation of the final score.',
  unconfirmed: 'Checking for a late finish.',
  final: 'Final',
}

follow(data => {
  render(data, true)
  if (!data) {
    get('signal').textContent = 'Reconnecting'
    get('signal').classList.remove('active')
    if (!version) show('The broadcast is unavailable. Trying again…')
    return
  }
  const { now, status, reason } = data
  // Avoid repeating the same announcement every poll for screen readers.
  const label = (id, text) => {
    if (get(id).textContent !== text) get(id).textContent = text
  }
  if (!data.version && version && status === 'starting' && !paused && video.readyState >= 2) {
    label('signal', 'Switching')
    get('signal').classList.remove('active')
    return
  }
  label('station', `${now.network} ${now.channel} · ${now.station} Austin`)
  label('title', now.title)
  label('time', timing[reason] || (now.end ? `${clock(now.start)} – ${clock(now.end)} CT` : ''))
  label('signal', data.version ? 'Live' : status === 'starting' ? 'Tuning in' : 'Off air')
  get('signal').classList.toggle('active', Boolean(data.version))
  if (!data.version) {
    if (version) detach()
    show(messages[status] || messages.offline)
  } else if (version !== data.version) connect(data.version)
  else if (stalled && Date.now() - stalled > 15_000 && !video.paused) retry()
})
