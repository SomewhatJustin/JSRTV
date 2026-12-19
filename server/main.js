import { once } from 'node:events'
import { chmodSync, rmSync } from 'node:fs'
import { Controller } from './controller.js'
import { Broadcast, inspect } from './stream.js'
import { subnetFor, web } from './http.js'

const host = process.env.HDHOMERUN_HOST || 'hdhomerun.local'
const lan = process.env.JSRTV_LAN
const clients = lan && subnetFor(lan)
const port = Number(process.env.PORT || 8787)
const stream = new Broadcast(host)
const channels = await inspect(host)
if (!channels.includes('ABC')) throw new Error('Missing default station KVUE 24.1')
const controller = new Controller(stream, '.runtime', channels)
const servers = []
async function listen(address, socket) {
  const server = web(controller, address, clients, { viewerAlias: process.env.JSRTV_VIEWER_ALIAS })
  if (socket) {
    // This container is the only writer in its two dedicated bind mounts.
    rmSync(socket, { force: true })
    server.listen(socket)
  } else server.listen(port, address)
  await once(server, 'listening')
  if (socket) chmodSync(socket, address === '127.0.0.1' ? 0o600 : 0o666)
  servers.push(server)
}
function close() {
  for (const s of servers) s.close()
  controller.close()
}
try {
  await stream.open()
  // Reserve the port before touching the tuner, including on a second launch.
  if (process.env.JSRTV_EDGE === '1') {
    await listen('127.0.0.1', '.runtime/control.sock')
    await listen('jsrtv.org', 'run/watch.sock')
  } else {
    await listen('127.0.0.1')
    if (lan) await listen(lan)
  }
  await controller.start()
  for (const server of servers) {
    const endpoint = server.address()
    console.log('Listening on', typeof endpoint === 'string' ? endpoint : `http://${endpoint.address}:${port}/`)
  }
} catch (err) {
  close()
  throw err
}
process.once('SIGINT', close)
process.once('SIGTERM', close)
