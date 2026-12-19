import { randomUUID } from 'node:crypto'
import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { fetchListings } from './guide.js'
import { decide, project } from './schedule.js'
import { Scoreboards } from './scores.js'
import { MINUTE, networks, STATIONS } from './programs.js'

function describe(p, score) {
  const network = p.network
  return {
    network, ...STATIONS[network],
    title: (p.title === p.series && score?.title) || p.title || 'Local programming',
    start: p.start, end: p.end, sport: p.sport,
    current: p.current, join: p.join,
  }
}

export class Controller {
  constructor(stream, dir, channels = networks) {
    this.stream = stream
    this.channels = channels
    this.boards = new Scoreboards()
    mkdirSync(dir, { recursive: true, mode: 0o700 })
    this.file = join(dir, 'schedule.json')
    this.state = existsSync(this.file) ? JSON.parse(readFileSync(this.file, 'utf8')) :
      { listings: [], scores: {}, seed: randomUUID(), updated: 0 }
    this.nextGuide = 0
    this.nextScore = 0
    this.loading = false
  }

  save() {
    writeFileSync(this.file + '.tmp', JSON.stringify(this.state), { mode: 0o600 })
    renameSync(this.file + '.tmp', this.file)
  }

  select(now) {
    const state = this.state
    const choice = decide(state, now)
    if (state.held?.id !== choice.held?.id) {
      state.held = choice.held
      this.save()
    }
    if (choice.network !== this.stream.network) {
      console.log(new Date(now).toISOString(), choice.network, choice.reason, choice.program?.title || '')
      this.stream.tune(choice.network)
    }
    this.choice = choice
    this.plan = project(state, choice, now)
  }

  override(network) {
    if (network !== 'auto' && !this.channels.includes(network)) throw new Error('Unknown channel')
    this.state.manual = network === 'auto' ? null : network
    this.state.held = null
    this.save()
    this.select(Date.now())
  }

  async refresh() {
    if (this.loading) return
    this.loading = true
    try {
      const now = Date.now()
      const s = this.state
      if (now >= this.nextGuide) {
        try {
          const { listings, partial } = await fetchListings(now, s.listings)
          s.listings = listings.filter(p => this.channels.includes(p.network))
          s.updated = now
          s.partial = partial
          this.nextGuide = now + (partial ? 5 : 40) * MINUTE
        } catch (err) {
          console.warn('Guide unavailable, retaining cached listings:', err.message)
          s.partial = true
          this.nextGuide = now + 2 * MINUTE
        }
      }
      const active = s.listings.filter(p => p.tier && p.end > now)
      if (s.held) active.push({ ...s.held, held: true })
      const scores = await this.boards.refresh(active, s.scores, now)
      s.scores = scores
      this.save()
      this.nextScore = Date.now() + 45_000
    } finally {
      this.loading = false
    }
  }

  async start() {
    if (this.state.listings.length || this.state.manual) this.select(Date.now())
    await this.refresh()
    this.select(Date.now())
    this.timer = setInterval(() => {
      const now = Date.now()
      this.select(now)
      if (now >= this.nextScore) this.refresh().catch(err => console.error(err.message))
    }, 3000)
  }

  view() {
    const { scores, partial, manual, updated } = this.state
    const { network, reason, program } = this.choice
    return {
      now: describe(program || { network }, scores[program?.id]), reason,
      plan: this.plan.map(p => describe(p, scores[p.id])),
      status: this.stream.state, version: this.stream.version,
      manual: Boolean(manual), partial, updated,
    }
  }

  control() {
    const now = Date.now()
    const { scores, listings, held, manual } = this.state
    return {
      ...this.view(), manual, checked: scores[held?.id]?.checked,
      channels: this.channels.map(network => {
        const p = listings.find(p => p.network === network && p.start <= now && p.end > now)
        return { ...describe(p || { network }, scores[p?.id]), detail: scores[p?.id]?.detail }
      }),
    }
  }

  close() {
    clearInterval(this.timer)
    this.stream.close()
  }
}
