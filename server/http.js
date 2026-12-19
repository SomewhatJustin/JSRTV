import { readFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { BlockList, isIPv4 } from 'node:net'
import { networkInterfaces } from 'node:os'

const files = {
  '/': 'site/index.html',
  '/about/': 'site/about/index.html',
  '/schedule/': 'site/schedule/index.html',
  '/style.css': 'site/style.css',
  '/mark.svg': 'site/mark.svg',
  '/austin.svg': 'site/austin.svg',
  '/watch.js': 'site/watch.js',
  '/schedule.js': 'site/schedule.js',
  '/hls.min.js': 'node_modules/hls.js/dist/hls.min.js',
}
const localFiles = {
  '/control/': 'server/control/index.html',
  '/control/panel.js': 'server/control/panel.js',
}
const types = {
  svg: 'image/svg+xml', html: 'text/html; charset=utf-8', js: 'text/javascript; charset=utf-8',
  css: 'text/css; charset=utf-8', m3u8: 'application/vnd.apple.mpegurl', ts: 'video/mp2t',
}

// Bind only to a named home interface, never a wildcard, and only accept
// viewers on its subnet. Local operator endpoints are absent on that socket.
export function subnetFor(address) {
  const local = Object.values(networkInterfaces()).flat().find(i => i.address === address)
  if (!isIPv4(address) || !/^(192\.168\.|10\.|172\.(1[6-9]|2\d|3[01])\.)/.test(address) || !local?.cidr) {
    throw new Error('JSRTV_LAN must be this computer’s private IPv4 address')
  }
  const clients = new BlockList()
  clients.addSubnet(address, Number(local.cidr.split('/')[1]))
  return clients
}

export function web(controller, address, clients, { viewerAlias } = {}) {
  const local = address === '127.0.0.1'
  const routes = new Map(Object.entries(local ? { ...files, ...localFiles } : files).map(
    ([path, file]) => [path, { type: types[file.split('.').at(-1)], bytes: readFileSync(new URL('../' + file, import.meta.url)) }]
  ))
  return createServer((req, res) => {
    const port = req.socket.localPort
    const host = req.headers.host
    res.setHeader('Cache-Control', 'no-store')
    res.setHeader('X-Content-Type-Options', 'nosniff')
    res.setHeader('Cross-Origin-Resource-Policy', 'same-origin')
    res.setHeader('Referrer-Policy', 'no-referrer')
    res.setHeader('Content-Security-Policy', "default-src 'self'; media-src 'self' blob:; img-src 'self' blob: data:; worker-src 'self' blob:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'")
    const end = status => res.writeHead(status).end()
    // Production uses two Unix sockets. Only the viewer socket is mounted
    // in Caddy. The operator socket is reached through a local SSH forward.
    const edge = !port && !local
    const origin = edge && host === 'jsrtv.org' ? 'https://jsrtv.org' : 'http://' + host
    if (edge) {
      if (host !== 'jsrtv.org' && !(viewerAlias && host === viewerAlias)) return end(403)
    } else {
      const expectedPort = port || 8787
      if (host !== `${address}:${expectedPort}` && !(local && host === `localhost:${expectedPort}`)) return end(403)
      if (!local && !clients.check(req.socket.remoteAddress)) return end(403)
    }
    if (req.headers.origin && req.headers.origin !== origin) return end(403)
    const [path, query] = req.url.split('?')
    if (path.startsWith('/api/') && !controller.choice) return end(503)
    if (local && path === '/api/control' && req.method === 'POST') {
      if (req.headers.origin !== 'http://' + host ||
          req.headers['content-type'] !== 'application/json' || req.headers['x-jsrtv'] !== 'confirm') return end(403)
      let body = ''
      req.setEncoding('utf8')
      req.on('data', chunk => { if (body.length < 256) body += chunk })
      req.on('end', () => {
        try {
          if (body.length > 256) return end(413)
          controller.override(JSON.parse(body).network)
          end(204)
        } catch {
          end(400)
        }
      })
      return
    }
    if (!['GET', 'HEAD'].includes(req.method)) return end(405)
    if (path === '/api/live' || (local && path === '/api/control')) {
      res.setHeader('Content-Type', 'application/json')
      return res.end(JSON.stringify(path === '/api/live' ? controller.view() : controller.control()))
    }
    if (routes.has(path + '/')) return res.writeHead(302, { Location: path + '/' }).end()
    let { bytes, type } = routes.get(path) || {}
    if (/^\/stream\/(live\.m3u8|\d+\.ts)$/.test(path)) {
      bytes = controller.stream.read(path.slice(8), new URLSearchParams(query).get('v'))
      type = types[path.split('.').at(-1)]
    }
    if (!bytes) return end(404)
    res.setHeader('Content-Type', type)
    res.setHeader('Content-Length', bytes.length)
    res.end(bytes)
  })
}
