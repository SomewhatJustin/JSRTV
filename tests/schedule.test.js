import test from 'node:test'
import assert from 'node:assert/strict'
import { MINUTE, classify, favorite } from '../server/programs.js'
import { decide, holdReason, pick, project, UNKNOWN_GRACE } from '../server/schedule.js'

function game(network, series, title, start = 0, end = 180) {
  return { network, id: network + start, series, title, start: start * MINUTE, end: end * MINUTE, ...classify(series) }
}
const state = (listings, held, scores = {}) => ({ listings, held, scores, seed: 'consistent' })
const nfl = game('FOX', 'NFL Football', 'Green Bay Packers at New York Jets')
const cowboys = game('CBS', 'NFL Football', 'Dallas Cowboys at New Orleans Saints')
const horns = game('ABC', 'College Football', 'Oklahoma vs. Texas')
const college = game('ABC', 'College Football', 'Texas A&M vs. Texas Tech')
const mlb = game('FOX', 'MLB Baseball', 'Texas Rangers at Houston Astros')
const nba = game('ABC', 'NBA Basketball', 'Celtics at Spurs')
const volleyball = game('NBC', "Women's College Volleyball", 'Texas Longhorns at Nebraska')
const other = game('FOX', 'Auto racing', 'Daytona 500')

test('sports rank first, then Texas, Dallas, NFL and other college football', () => {
  const order = [horns, cowboys, nfl, college, mlb, nba, volleyball, other]
  for (let i = 0; i < order.length; ++i) {
    assert.equal(pick(order.slice(i).reverse(), {}, 'seed'), order[i])
  }
  assert.equal(decide(state([volleyball, nfl]), 0).held, nfl)
  assert.equal(decide(state([other]), 0).held, other)
  assert.equal(decide(state([]), 0).network, 'ABC')
  assert.equal(pick([volleyball, game('ABC', 'College Volleyball', 'Ohio vs. Nebraska')], {}, 'test'), volleyball)
})

test('title shortcuts do not promote unrelated Texas teams', () => {
  for (const title of ['North Texas vs. Army', 'Texas A&M at Texas Tech', 'Texas State at Texas Southern', 'Oklahoma State Cowboys vs. Kansas']) {
    assert.equal(favorite({ ...college, title }), 0, title)
  }
  assert.equal(favorite(mlb), 0)
  assert.equal(favorite({ ...volleyball, title: 'Texas vs. Kansas' }), 2)
  assert.equal(favorite({ ...nfl, title: 'Dallas at Seattle' }), 1)
})

test('studio shows stay out of the sports plan', () => {
  for (const name of ['The NFL Today', 'NFL on FOX Pregame', 'College Football Scoreboard',
    'Football Night in America', 'Inside College Basketball', 'NCAA Women’s Volleyball Studio',
    'Texas GameDay', 'Dallas Cowboys: Special Edition', 'College Football Playoff Kickoff']) {
    assert.equal(classify(name), null, name)
  }
  assert.equal(classify('Olympic swimming').tier, 2)
  assert.equal(classify('High-School Football').tier, 5)
})

test('favor strong and competitive matchups, then close spreads, with a stable lottery', () => {
  const second = game('CBS', 'NFL Football', 'Giants vs. Steelers')
  const choices = [nfl, second]
  const scores = {
    [nfl.id]: { records: [0.9, 0.2], spread: 10 },
    [second.id]: { records: [0.6, 0.6], spread: 3 },
  }
  assert.equal(pick(choices, scores, 'seed'), second)
  scores[nfl.id].records = [0.9, 0.8]
  assert.equal(pick(choices, scores, 'seed'), nfl)
  scores[nfl.id].records = [null, null]
  assert.equal(pick(choices, scores, 'seed'), second)
  const selected = pick(choices, {}, 'seed')
  assert.equal(pick([...choices].reverse(), {}, 'seed'), selected)
  assert.equal(new Set(Array.from({ length: 30 }, (_, i) => pick(choices, {}, String(i)))).size, 2)
})

test('lock survives higher-ranked starts, overtime, stale scores and missing listings', () => {
  const earlier = game('NBC', 'NBA Basketball', 'Heat vs. Magic', -160, 10)
  const scores = { [earlier.id]: { state: 'live', checked: 12 * MINUTE } }
  const current = state([horns], earlier, scores)
  assert.equal(decide(current, 0).held, earlier)
  assert.equal(decide(current, 12 * MINUTE).reason, 'overtime')
  assert.equal(decide(current, 120 * MINUTE).reason, 'stale')
  scores[earlier.id] = { state: 'final', checked: 121 * MINUTE }
  assert.equal(decide(current, 121 * MINUTE).reason, 'final')
  assert.equal(decide(current, 122 * MINUTE).held, horns)
  assert.equal(holdReason(earlier, { state: 'canceled' }, 1), null)
  assert.equal(decide({ ...current, manual: 'FOX' }, 5).network, 'FOX')
})

test('unmatched games have bounded overrun protection and do not block the next day', () => {
  assert.equal(holdReason(college, null, college.end), 'unconfirmed')
  assert.equal(holdReason(college, null, college.end + UNKNOWN_GRACE), null)
  assert.equal(holdReason(other, null, other.end), null)
})

test('project the actual handoffs, include late joins, omit missed and canceled games', () => {
  const late = game('CBS', 'NFL Football', 'Bears at Vikings', 90, 270)
  const missed = game('ABC', 'NBA Basketball', 'Knicks vs. Heat', 30, 150)
  const canceled = game('FOX', 'MLB Baseball', 'Yankees at Rays', 300, 480)
  const later = game('ABC', 'College Football', 'Iowa at Tennessee', 500, 700)
  const s = state([late, missed, nfl, later, canceled], nfl, { [canceled.id]: { state: 'canceled' } })
  const plan = project(s, decide(s, MINUTE), MINUTE)
  assert.deepEqual(plan.map(p => p.id), [nfl.id, late.id, later.id])
  assert.deepEqual(plan.map(p => p.join), [0, nfl.end, later.start])
  const actual = decide({ ...s, held: null }, nfl.end)
  assert.equal(actual.held, late)
})

test('a precise kickoff competes with simultaneous half-hour listings without interrupting a held game', () => {
  const football = game('CBS', 'NFL Football', 'Team A vs. Team B', 10, 200)
  const s = state([nba, football])
  assert.equal(decide(s, 0).reason, 'pregame')
  assert.equal(project(s, decide(s, 0), 0)[0].join, football.start)
  assert.equal(decide(s, football.start).held, football)
  assert.equal(decide({ ...s, held: nba }, football.start).held, nba)
})
