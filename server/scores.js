import { DateTime } from 'luxon'
import { MINUTE, ZONE, words } from './programs.js'
import { inBatches } from './guide.js'

export function record(competitor) {
  const overall = competitor.records?.find(r => r.type === 'total' || r.name === 'overall')
  if (!/^\d+-\d+(-\d+)?$/.test(overall?.summary)) return null
  const [wins, losses, ties = 0] = overall.summary.split('-').map(Number)
  const played = wins + losses + ties
  return played ? (wins + ties / 2) / played : null
}

function gameStatus(status) {
  // Don't infer final from "post", a 0:00 clock, or the end of a TV slot.
  const canceled = /CANCEL|POSTPON|ABANDON/.test(status.name)
  const final = status.completed === true || status.name === 'STATUS_FINAL'
  return {
    state: canceled ? 'canceled' : final ? 'final' : status.state === 'in' ? 'live' : 'scheduled',
    detail: status.shortDetail || status.description,
  }
}

export function parseScores(data) {
  if (!Array.isArray(data.events)) throw new Error('Missing scoreboard')
  const games = []
  for (const event of data.events) {
    const c = event.competitions?.[0]
    const teams = c?.competitors
    const status = c?.status?.type || event.status?.type
    const start = Date.parse(c?.date || event.date)
    if (!event.id || !status || !start || teams?.length !== 2 || teams.some(t => !t.team)) continue
    const spread = c.odds?.[0]?.spread
    games.push({
      eventId: event.id, start, title: event.name,
      networks: (c.broadcasts || []).flatMap(b => b.names || []).map(s => s.toUpperCase()),
      teams: teams.map(({ team }) => [team.displayName, team.location, team.shortDisplayName,
        team.name, team.abbreviation].filter(Boolean).map(words)),
      records: teams.map(record),
      spread: Number.isFinite(spread) ? Math.abs(spread) : null,
      ...gameStatus(status),
    })
  }
  return games
}

function teamMatches(side, names) {
  const value = words(side).replace(/\s+fc$/, '').replace(/^fc /, '').replace(/^connecticut$/, 'uconn')
  return names.includes(value)
}

export function matchGame(program, games) {
  const sides = program.title.split(':').at(-1).split(/\s+(?:@|at|vs\.?|versus|v\.)\s+/i)
  const matches = games.filter(game => {
    const delta = Math.abs(game.start - program.start)
    if (game.networks.length && !game.networks.includes(program.network)) return false
    if (sides.length === 2) {
      const [a, b] = game.teams
      return delta <= 90 * MINUTE &&
        ((teamMatches(sides[0], a) && teamMatches(sides[1], b)) ||
         (teamMatches(sides[0], b) && teamMatches(sides[1], a)))
    }
    // A generic local slot is not evidence of a specific regional matchup.
    return program.title === program.series && delta <= 30 * MINUTE && game.networks.includes(program.network)
  })
  return matches.length === 1 ? matches[0] : null
}

const dateKey = p => DateTime.fromMillis(p.start, { zone: ZONE }).toFormat('yyyyMMdd')

export class Scoreboards {
  constructor(request = fetch) {
    this.request = request
    this.lastFetch = new Map()
  }

  async refresh(programs, previous, now) {
    const boards = new Map()
    const scores = {}
    for (const p of programs) {
      if (!p.league) continue
      const score = previous[p.id]
      if (score) scores[p.id] = score
      if (score?.state === 'final' || score?.state === 'canceled') continue
      const key = p.league + '/' + dateKey(p)
      if (!boards.has(key)) boards.set(key, [])
      boards.get(key).push(p)
    }
    for (const key of this.lastFetch.keys()) if (!boards.has(key)) this.lastFetch.delete(key)
    const results = await inBatches([...boards], async ([key, slots]) => {
      const p = slots[0]
      const interval = slots.some(s => s.start <= now + 15 * MINUTE && (s.end >= now || s.held))
        ? 45_000 : 15 * MINUTE
      if (now - (this.lastFetch.get(key) || 0) < interval) return
      const query = new URLSearchParams({ dates: dateKey(p), limit: 1000 })
      if (p.league.endsWith('college-basketball')) query.set('groups', '50')
      const url = `https://site.api.espn.com/apis/site/v2/sports/${p.league}/scoreboard?${query}`
      const response = await this.request(url, { signal: AbortSignal.timeout(8000) })
      if (!response.ok) throw new Error(`Scoreboard HTTP ${response.status}`)
      const games = parseScores(await response.json())
      for (const slot of slots) {
        const prior = scores[slot.id]
        // Once identified, follow that event through schedule changes and OT.
        const game = prior ? games.find(g => g.eventId === prior.eventId) : matchGame(slot, games)
        if (!game) continue
        const { teams, networks, start, ...fields } = game
        scores[slot.id] = { ...fields, checked: now }
      }
      this.lastFetch.set(key, now)
    })
    for (const result of results) {
      if (result.status === 'rejected') console.warn('Score refresh failed:', result.reason.message)
    }
    // If the daily board drops the game at midnight or during overtime,
    // ask for the exact event instead of guessing from the next listing.
    const held = programs.find(p => p.held)
    const prior = scores[held?.id]
    if (prior && prior.checked < now && !['final', 'canceled'].includes(prior.state)) {
      try {
        const id = encodeURIComponent(prior.eventId)
        const url = `https://site.api.espn.com/apis/site/v2/sports/${held.league}/summary?event=${id}`
        const res = await this.request(url, { signal: AbortSignal.timeout(8000) })
        if (!res.ok) throw new Error(`Game HTTP ${res.status}`)
        const { header } = await res.json()
        const status = header?.competitions?.[0]?.status?.type
        if (status && header.id === prior.eventId) {
          scores[held.id] = { ...prior, ...gameStatus(status), checked: now }
        }
      } catch (err) {
        console.warn('Game status unavailable:', err.message)
      }
    }
    return scores
  }
}
