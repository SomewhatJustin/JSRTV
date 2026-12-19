import assert from 'node:assert/strict'
import { once } from 'node:events'
import { mkdtempSync, rmSync } from 'node:fs'
import { request } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { Controller } from '../server/controller.js'
import { web, subnetFor } from '../server/http.js'
import { Broadcast, inputURL } from '../server/stream.js'
import { networks, MINUTE } from '../server/programs.js'

function fixture(t) {
  const dir = mkdtempSync(join(tmpdir(), 'jsrtv-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const stream = {
    state: 'ready', version: 1234, segments: new Map([['live.m3u8', '#EXTM3U'], ['123.ts', 'simulated']]),
    read(file) { return this.segments.get(file) },
    calls: [], tune(network) { this.network = network; this.calls.push(network) },
  }
  const controller = new Controller(stream, dir)
  controller.select(Date.now())
  return { dir, stream, controller }
}

test('the single streaming input always uses tuner1 and cannot request an arbitrary URL', () => {
  for (const network of networks) {
    assert.match(inputURL('hdhomerun.local', network), /^http:\/\/hdhomerun.local:5004\/tuner1\/v[\d.]+$/)
  }
  assert.throws(() => inputURL('hdhomerun.local/auto', 'FOX'))
  assert.throws(() => inputURL('hdhomerun.local', '../tuner0'))
  for (const address of ['0.0.0.0', '::', '127.0.0.1', '8.8.8.8']) assert.throws(() => subnetFor(address))
})

test('do not retune while held, preserve the lock and manual override on restart', t => {
  const { controller, stream, dir } = fixture(t)
  const now = Date.now()
  const game = { id: 'first', title: 'A at B', network: 'FOX', start: now, end: now + MINUTE, tier: 3 }
  controller.state.listings = [game]
  controller.state.scores.first = { state: 'live', checked: now }
  controller.select(now)
  controller.select(now + 20_000)
  assert.deepEqual(stream.calls, ['ABC', 'FOX'])
  const restart = new Controller(stream, dir)
  restart.select(now + 5 * MINUTE)
  assert.equal(restart.choice.network, 'FOX')
  restart.override('CBS')
  const second = new Controller(stream, dir)
  second.select(now)
  assert.equal(second.choice.reason, 'manual')
  assert.equal(second.choice.network, 'CBS')
  second.override('auto')
  assert.equal(second.choice.network, 'FOX')
  assert.throws(() => second.override('tuner0'))
})

async function serve(t, local) {
  const { controller, stream } = fixture(t)
  const address = local ? '127.0.0.1' : '192.168.100.100'
  const server = web(controller, address, { check: () => true })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  t.after(() => server.close())
  const port = server.address().port
  const host = address + ':' + port
  const headers = { host, origin: 'http://' + host, 'Content-Type': 'application/json', 'X-JSRTV': 'confirm' }
  const call = (path, method = 'GET', extra = {}) => new Promise((resolve, reject) => {
    const req = request({ host: '127.0.0.1', port, path, method, headers: { ...headers, ...extra } }, res => {
      let body = ''
      res.setEncoding('utf8')
      res.on('data', data => { body += data })
      res.on('end', () => resolve({ body, status: res.statusCode, headers: res.headers }))
    })
    req.on('error', reject)
    req.end(method === 'POST' ? '{"network":"NBC"}' : '')
  })
  return { call, stream }
}

test('viewer routes are read-only and repeated viewers share the same feed', async t => {
  const { call, stream } = await serve(t, false)
  for (const path of ['/', '/api/live', '/schedule/', '/about/', '/style.css', '/hls.min.js',
    '/austin.svg', '/mark.svg', '/watch.js', '/schedule.js', '/stream/live.m3u8', '/stream/123.ts']) {
    const res = await call(path)
    assert.equal(res.status, 200, path)
    assert.ok(res.body.length)
    assert.equal(res.headers['cache-control'], 'no-store')
  }
  for (const path of ['/control/', '/control/panel.js', '/api/control', '/stream/../server/main.js',
    '/.runtime/schedule.json', '/stream/42.ts', '/stream/%2e%2e/']) assert.equal((await call(path)).status, 404)
  assert.equal((await call('/api/control', 'POST')).status, 405)
  assert.equal((await call('/api/live', 'GET', { host: 'jsrtv.org' })).status, 403)
  assert.equal((await call('/stream/live.m3u8', 'GET', { origin: 'https://other.example' })).status, 403)
  assert.deepEqual(stream.calls, ['ABC'])
})

test('operator controls require an explicit same-origin request on loopback', async t => {
  const { call, stream } = await serve(t, true)
  for (const path of ['/control/', '/control/panel.js', '/api/control']) assert.equal((await call(path)).status, 200)
  for (const headers of [{ origin: '' }, { origin: 'https://example.com' }, { 'X-JSRTV': '' }, { 'Content-Type': 'text/plain' }]) {
    assert.equal((await call('/api/control', 'POST', headers)).status, 403)
  }
  assert.deepEqual(stream.calls, ['ABC'])
  assert.equal((await call('/api/control', 'POST')).status, 204)
  assert.deepEqual(stream.calls, ['ABC', 'NBC'])
})

test('the local encoder sink rejects stale writers and keeps a bounded in-memory window', async t => {
  const stream = new Broadcast('unused')
  await stream.open()
  t.after(() => stream.close())
  stream.session = { token: 'current', started: 42 }
  const put = file => fetch(`http://127.0.0.1:${stream.sink.address().port}/${file}`,
    { method: 'PUT', body: 'segment' })
  assert.equal((await put('old/42.ts')).status, 404)
  for (let i = 0; i < 20; i++) {
    assert.equal((await put(`current/${i}.ts`)).status, 200)
    await put('current/live.m3u8')
  }
  assert.equal(stream.version, 42)
  assert.equal(stream.segments.size, 13)
  assert.ok(!stream.segments.has('0.ts'))
  assert.ok(stream.segments.has('19.ts'))
  stream.check = () => {}
  stream.tune('FOX')
  assert.ok(!stream.segments.size)
  assert.equal(stream.read('live.m3u8', '42').toString(), 'segment')
  assert.equal(stream.read('19.ts').toString(), 'segment')
  assert.equal(stream.read('live.m3u8', '43'), undefined)
})

test('production separates HTTPS viewers and the forwarded control room by Unix socket', async t => {
  const { controller, dir } = fixture(t)
  async function open(name, address) {
    const socketPath = join(dir, name)
    const server = web(controller, address)
    server.listen(socketPath)
    await once(server, 'listening')
    t.after(() => server.close())
    return (path, host, origin) => new Promise((resolve, reject) => {
      const req = request({ socketPath, path, headers: { host, origin } }, res => {
        res.resume()
        res.on('end', () => resolve(res.statusCode))
      })
      req.on('error', reject)
      req.end()
    })
  }
  const watch = await open('watch.sock', 'jsrtv.org')
  const control = await open('control.sock', '127.0.0.1')
  const site = ['jsrtv.org', 'https://jsrtv.org']
  const mac = ['127.0.0.1:8787', 'http://127.0.0.1:8787']
  assert.equal(await watch('/api/live', ...site), 200)
  assert.equal(await watch('/stream/live.m3u8', ...site), 200)
  assert.equal(await watch('/api/control', ...site), 404)
  assert.equal(await watch('/api/control', ...mac), 403)
  assert.equal(await control('/api/control', ...mac), 200)
  assert.equal(await control('/api/control', ...site), 403)
})
