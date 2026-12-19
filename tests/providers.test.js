import test from 'node:test'
import assert from 'node:assert/strict'
import { fetchListings, parseStation, intervals } from '../server/guide.js'
import { parseScores, record, matchGame, Scoreboards } from '../server/scores.js'
import { MINUTE } from '../server/programs.js'

function station(date, matchup) {
  const row = (clock, name, description = '') => `<tr>
    <td class="ott-channel-time">${clock}</td>
    <td><h5 class="ott-channel-show__title"><a href="/guide/listings/456/football/">${name}</a></h5>
      ${description ? '<img alt="TV Sport">' : ''}
      <h6 class="ott-channel-show__meta">${description}</h6></td></tr>`
  return `<section id="schedule">
    <select id="dateselected"><option selected value="${date}"></option></select>
    <table>${row('11:30 pm', 'Local news')}${row('12:05 am', 'Late Show')}
    ${row('11:00 am', 'The NFL Today', 'Preview')}
    ${row('12:00 pm', 'NFL Football', matchup)}
    ${row('3:25 pm', 'Local news')}</table></section>`
}
const date = '2026-12-20'
const start = Date.parse(date + 'T12:00:00-06:00')
const programs = intervals(parseStation(station(date, 'Jaguars at Texans'), 'CBS', date))
const game = programs.find(p => p.tier)

test('Austin guide uses Central time, precise boundaries and the actual station matchup', () => {
  assert.equal(programs[0].start, Date.parse('2026-12-19T23:30:00-06:00'))
  assert.equal(programs[1].start, Date.parse(date + 'T00:05:00-06:00'))
  assert.deepEqual(programs.filter(p => p.tier).map(p => p.title), ['Jaguars at Texans'])
  assert.equal(game.start, start)
  assert.equal(game.end, start + 205 * MINUTE)
  const summer = '2026-07-01'
  const july = parseStation(station(summer, 'Test'), 'FOX', summer)
  assert.equal(july[3].start, Date.parse(summer + 'T12:00:00-05:00'))
  assert.throws(() => parseStation(station(date, ''), 'NBC', summer))
  assert.throws(() => parseStation('unavailable', 'NBC', date))
})

test('one missing station retains cached games while healthy stations update', async () => {
  const request = async url => {
    const date = new URL(url).searchParams.get('dt')
    if (url.includes('keye')) throw new Error('provider outage')
    return new Response(station(date, 'Bills at Bears'))
  }
  const { listings, partial } = await fetchListings(start, programs, request)
  assert.ok(partial)
  assert.equal(listings.find(p => p.id === game.id).title, 'Jaguars at Texans')
  assert.equal(listings.find(p => p.id === 'FOX-' + start).title, 'Bills at Bears')
  assert.equal(listings.filter(p => p.id === game.id).length, 1)
  await assert.rejects(fetchListings(start, programs, async () => new Response('', { status: 503 })))
})

function event(id, a, b, network = 'CBS', status = { state: 'in', shortDetail: 'OT' }) {
  return {
    id, date: new Date(start).toISOString(), name: a + ' at ' + b, competitions: [{
      competitors: [a, b].map(name => ({ team: { name }, records: [{ type: 'total', summary: '3-2-1' }] })),
      odds: [{ spread: -2.5 }], broadcasts: [{ names: [network] }], status: { type: status },
    }],
  }
}
const local = event('local', 'Jaguars', 'Texans')
const regional = event('other', 'Giants', 'Browns')
const news = { events: [regional, local] }

test('scoreboard enrichment rejects ambiguous, off-network, wrong-team and wrong-time games', () => {
  const parsed = parseScores(news)
  const result = matchGame(game, parsed)
  assert.equal(result.eventId, 'local')
  assert.equal(result.spread, 2.5)
  assert.equal(result.state, 'live')
  assert.equal(result.detail, 'OT')
  assert.deepEqual(result.records, [3.5 / 6, 3.5 / 6])
  assert.equal(matchGame({ ...game, network: 'FOX' }, parsed), null)
  assert.equal(matchGame({ ...game, title: 'Texans at Chiefs' }, parsed), null)
  assert.equal(matchGame({ ...game, start: start + 240 * MINUTE }, parsed), null)
  assert.equal(matchGame({ ...game, title: game.series }, parsed), null)
  assert.equal(matchGame({ ...game, title: game.series }, [result]), result)
  assert.equal(record({ records: [{ type: 'total', summary: '0-0' }] }), null)
  assert.equal(record({ records: [{ type: 'total', summary: '0-3' }] }), 0)
})

test('stale or changed listings never substitute a different game for a tracked event', async () => {
  let response = news
  const boards = new Scoreboards(async () => Response.json(response))
  const slots = [{ ...game, held: true }]
  const first = await boards.refresh(slots, {}, start)
  assert.equal(first[game.id].eventId, 'local')
  response = { events: [regional] }
  const stale = await boards.refresh(slots, first, start + 60 * MINUTE)
  assert.deepEqual(stale, first)
  response = { events: [event('local', 'Jaguars', 'Texans', 'CBS', { state: 'post', completed: true })] }
  const last = await boards.refresh(slots, stale, start + 220 * MINUTE)
  assert.equal(last[game.id].state, 'final')
  assert.equal(last[game.id].checked, start + 220 * MINUTE)
})

test('postponement and a clock reaching zero are distinct from a final', () => {
  const statuses = [
    { state: 'post', completed: false, shortDetail: '0:00' },
    { state: 'post', name: 'STATUS_POSTPONED' },
    { state: 'post', name: 'STATUS_FINAL' },
  ]
  const games = parseScores({ events: statuses.map(status => event('a', 'A', 'B', 'FOX', status)) })
  assert.deepEqual(games.map(g => g.state), ['scheduled', 'canceled', 'final'])
})

test('a dropped game can reach final through its own event summary', async () => {
  const boards = new Scoreboards(async url => {
    if (url.includes('scoreboard?')) return Response.json({ events: [] })
    assert.ok(url.endsWith('/summary?event=local'))
    const status = { type: { completed: true, shortDetail: 'Final/OT' } }
    return Response.json({ header: { id: 'local', competitions: [{ status }] } })
  })
  const prior = { [game.id]: { eventId: 'local', state: 'live', checked: start } }
  const scores = await boards.refresh([{ ...game, held: true }], prior, game.end + MINUTE)
  assert.equal(scores[game.id].state, 'final')
  assert.equal(scores[game.id].detail, 'Final/OT')
})
