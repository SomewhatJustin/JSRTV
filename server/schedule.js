import { createHash } from 'node:crypto'
import { DEFAULT, MINUTE, favorite } from './programs.js'

export const UNKNOWN_GRACE = 20 * MINUTE
const FINAL_DELAY = 60_000 // Leave time for the broadcast to catch up with the scorer.

function rating(score) {
  const records = score?.records
  if (!records || records.some(n => n == null)) return null
  const [a, b] = records
  // Reward high winning percentages while penalizing a lopsided pairing.
  return (a + b) / 2 - Math.abs(a - b) / 4
}

export function pick(candidates, scores, seed) {
  let pool = candidates
  function narrow(metric) {
    const values = pool.map(metric)
    const best = Math.max(...values)
    pool = pool.filter((_, i) => values[i] === best)
  }
  narrow(p => p.tier)
  narrow(p => favorite({ ...p, title: scores[p.id]?.title || p.title }))
  narrow(p => Number(p.league === 'football/nfl'))
  narrow(p => Number(p.league === 'football/college-football'))
  // Don't treat missing data as a losing record. Compare like with like.
  if (pool.every(p => rating(scores[p.id]) !== null)) narrow(p => rating(scores[p.id]))
  if (pool.every(p => scores[p.id]?.spread != null) && pool.every(p => p.league === pool[0].league)) {
    narrow(p => -scores[p.id].spread)
  }
  // One lottery per airing, stable across refreshes and restarts.
  narrow(p => createHash('sha256').update(seed + p.id).digest().readUInt32BE())
  return pool[0]
}

const finished = score => ['final', 'canceled'].includes(score?.state)
const canOverrun = p => p.league || / (?:vs\.?|at|@|versus) /i.test(p.title)

export function holdReason(p, score, now) {
  if (!p || score?.state === 'canceled') return null
  if (score?.state === 'final') return now < score.checked + FINAL_DELAY ? 'final' : null
  if (now < p.end) return 'playing'
  // A tracked game needs a positive final, even if a request just timed out.
  if (score) return now - score.checked > 3 * MINUTE ? 'stale' : 'overtime'
  if (canOverrun(p) && now < p.end + UNKNOWN_GRACE) return 'unconfirmed'
  return null
}

function nextPick(games, scores, seed, time) {
  const available = games.filter(p => !finished(scores[p.id]) && p.end > time)
  const current = available.filter(p => p.start <= time)
  if (!current.length) return null
  // A kickoff show and the game can occupy separate rows. Compare games
  // starting together even when one station lists the precise kickoff.
  const starting = available.filter(p => p.start > time && p.start <= time + 15 * MINUTE &&
    current.some(c => c.start >= time - 15 * MINUTE))
  return pick([...current, ...starting], scores, seed)
}

function onStation(listings, network, time) {
  return listings.find(p => p.network === network && p.start <= time && p.end > time)
}

export function decide({ listings, scores, held, manual, seed }, now) {
  if (manual) {
    return { network: manual, program: onStation(listings, manual, now), reason: 'manual' }
  }
  const reason = holdReason(held, scores[held?.id], now)
  if (reason) return { network: held.network, program: held, held, reason }
  const games = listings.filter(p => p.tier)
  const winner = nextPick(games, scores, seed, now)
  if (winner?.start <= now) {
    return { network: winner.network, program: winner, held: winner, reason: 'playing' }
  }
  const network = winner?.network || DEFAULT
  return { network, program: onStation(listings, network, now), reason: winner ? 'pregame' : 'fallback' }
}

// Simulate the same choices at each handoff. The projected end of an
// overrun is deliberately provisional. Real switching always uses holdReason.
export function project(state, decision, now) {
  const { listings, scores, seed } = state
  const games = listings.filter(p => p.tier && p.end > now && !finished(scores[p.id]))
  const result = []
  let time = now
  if (decision.held) {
    result.push({ ...decision.held, join: decision.held.start, current: true })
    time = Math.max(now, decision.held.end)
  }
  while (time < Infinity) {
    let winner = nextPick(games, scores, seed, time)
    if (!winner) {
      time = Math.min(...games.map(g => g.start).filter(t => t > time))
      continue
    }
    const join = Math.max(winner.start, time)
    result.push({ ...winner, join })
    time = winner.end
  }
  return result
}
