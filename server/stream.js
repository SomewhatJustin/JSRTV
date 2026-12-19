import { spawn, execFile } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { createServer } from 'node:http'
import { promisify } from 'node:util'
import { STATIONS, networks } from './programs.js'

const curl = ['-q', '--noproxy', '*', '--fail', '--silent', '--show-error', '--connect-timeout', '5']
const run = promisify(execFile)

export function inputURL(host, network) {
  if (!networks.includes(network) || !/^[\w.-]+$/.test(host)) throw new Error('Invalid station or tuner host')
  // Never use /auto/, lock overrides or a fallback to the personal tuner.
  return `http://${host}:5004/tuner1/v${STATIONS[network].channel}`
}

export async function inspect(host) {
  inputURL(host, 'ABC')
  const get = async path => JSON.parse((await run('curl', [...curl, '--max-time', '8',
    `http://${host}/${path}.json`])).stdout)
  const [lineup, status] = await Promise.all([get('lineup'), get('status')])
  const channels = networks.filter(network => lineup.some(c =>
    c.GuideNumber === STATIONS[network].channel && !c.DRM))
  if (!status.some(t => t.Resource === 'tuner1')) throw new Error('Website tuner is unavailable')
  return channels
}

function encoderArgs(url) {
  // x264 preserves broadcast captions. VideoToolbox fails on some stations'
  // in-band SEI data and stripping it would also strip closed captions.
  const encoder = ['-c:v', 'libx264', '-preset', 'veryfast', '-tune', 'zerolatency']
  return [
    '-nostdin', '-hide_banner', '-loglevel', 'error', '-fflags', '+discardcorrupt+genpts',
    '-f', 'mpegts', '-probesize', '3000000', '-analyzeduration', '2500000', '-i', 'pipe:0',
    '-map', '0:v:0', '-map', '0:a:0', '-vf',
    'yadif=mode=send_frame:deint=interlaced,fps=30000/1001,scale=1280:720,setsar=1,format=yuv420p',
    ...encoder, '-profile:v', 'high', '-b:v', '3500k', '-maxrate', '5M', '-bufsize', '8M',
    '-g', '60', '-bf', '0', '-force_key_frames', 'expr:gte(n,n_forced*60)',
    '-c:a', 'aac', '-ar', '48000', '-ac', '2', '-b:a', '128k', '-af', 'aresample=async=1000',
    '-f', 'hls', '-hls_time', '2', '-hls_list_size', '7', '-hls_start_number_source', 'epoch',
    '-hls_flags', 'independent_segments+omit_endlist+program_date_time',
    '-method', 'PUT', '-hls_segment_filename', url + '%d.ts', url + 'live.m3u8',
  ]
}

// FFmpeg writes a short rolling HLS window to a loopback-only sink. No video
// is archived, written to the site tree, or sent to a third party.
export class Broadcast {
  constructor(host) {
    this.host = host
    this.sink = createServer((req, res) => this.ingest(req, res))
    this.segments = new Map()
    this.state = 'starting'
    this.retryAt = 0
  }

  async open() {
    await new Promise((resolve, reject) => {
      this.sink.once('error', reject)
      this.sink.listen(0, '127.0.0.1', resolve)
    })
    this.timer = setInterval(() => this.check(), 1000)
  }

  ingest(req, res) {
    const session = this.session
    const [, token, file] = req.url.split('/')
    if (req.method !== 'PUT' || !session || token !== session.token || !/^(live\.m3u8|\d+\.ts)$/.test(file)) {
      return res.writeHead(404).end()
    }
    let length = 0
    const chunks = []
    req.on('data', chunk => {
      length += chunk.length
      if (length > 6_000_000) req.destroy()
      else chunks.push(chunk)
    })
    req.on('end', () => {
      if (this.session === session) {
        this.segments.set(file, Buffer.concat(chunks))
        if (file === 'live.m3u8') {
          session.updated = Date.now()
          if (this.segments.size >= 4) this.state = 'ready'
        } else if (this.segments.size > 13) {
          const oldest = [...this.segments.keys()].find(name => name.endsWith('.ts'))
          this.segments.delete(oldest)
        }
      }
      res.writeHead(200).end()
    })
  }

  get version() {
    return this.state === 'ready' && this.session ? this.session.started : null
  }

  read(file, version) {
    // Let clients finish in-flight requests while the next encoder warms up.
    if (this.previous && (version === String(this.previous.version) ||
        (file.endsWith('.ts') && !this.segments.has(file)))) {
      return this.previous.segments.get(file)
    }
    return this.segments.get(file)
  }

  tune(network) {
    if (this.network === network) return
    if (this.version) {
      this.previous = { version: this.version, segments: new Map(this.segments) }
      clearTimeout(this.retire)
      this.retire = setTimeout(() => { this.previous = null }, 15_000)
    }
    this.stop()
    this.network = network
    this.state = 'starting'
    this.retryAt = 0
    this.check()
  }

  check() {
    if (!this.network || this.retryAt > Date.now()) return
    if (this.session) {
      if (Date.now() - this.session.updated > 25_000) this.fail(this.session, 'offline')
      return
    }
    const session = { token: randomUUID(), started: Date.now(), updated: Date.now() }
    this.session = session
    this.state = 'starting'
    const url = `http://127.0.0.1:${this.sink.address().port}/${session.token}/`
    const source = spawn('curl', [...curl, '--no-buffer', '--speed-limit', '1024', '--speed-time', '15',
      '--dump-header', '-', inputURL(this.host, this.network)])
    session.source = source
    const fail = () => this.fail(session, 'offline')
    source.on('error', fail)
    source.on('exit', fail)
    source.stderr.resume()
    // Keep the response header and TS bytes in the same pipe, so we can
    // verify the allocated resource before passing any data to the encoder.
    let buffer = Buffer.alloc(0)
    const readHeader = chunk => {
      buffer = Buffer.concat([buffer, chunk])
      const end = buffer.indexOf('\r\n\r\n')
      if (end < 0 && buffer.length < 8192) return
      source.stdout.off('data', readHeader)
      if (this.session !== session) return
      const header = buffer.subarray(0, end).toString('ascii')
      if (/804 Tuner In Use/i.test(header)) return this.fail(session, 'busy')
      if (end < 0 || !/^HTTP\/[\d.]+ 200 /.test(header) ||
          !/^X-HDHomeRun-Resource:\s*tuner1\s*$/im.test(header)) return fail()
      const encoder = spawn('ffmpeg', encoderArgs(url), { stdio: ['pipe', 'ignore', 'pipe'] })
      session.encoder = encoder
      encoder.on('error', fail)
      encoder.on('exit', fail)
      encoder.stdin.on('error', fail)
      encoder.stderr.on('data', data => {
        session.lastError = ((session.lastError || '') + data.toString().replaceAll(session.token, 'stream')).slice(-2200)
      })
      encoder.stdin.write(buffer.subarray(end + 4))
      source.stdout.pipe(encoder.stdin)
    }
    source.stdout.on('data', readHeader)
  }

  fail(session, state) {
    if (this.session !== session) return
    console.warn('Stream interrupted:', state, session.lastError || '')
    this.stop()
    this.state = state
    this.retryAt = Date.now() + (state === 'busy' ? 15_000 : 5000)
  }

  stop() {
    const old = this.session
    this.session = null
    old?.source?.kill()
    old?.encoder?.kill()
    this.segments.clear()
  }

  close() {
    clearInterval(this.timer)
    clearTimeout(this.retire)
    this.previous = null
    this.stop()
    this.sink.close()
  }
}
