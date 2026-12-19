import { parseDocument, DomUtils } from 'htmlparser2'
import { selectAll, selectOne } from 'css-select'
import { DateTime } from 'luxon'
import { classify, networks, STATIONS, ZONE } from './programs.js'

// The series page can collapse different regional games into one matchup.
// Use each Austin affiliate's own local schedule, including its episode title.
const channelIds = { FOX: 69022778, ABC: 69023860, NBC: 69022810, CBS: 69023861 }
const text = el => el ? DomUtils.textContent(el).replace(/\s+/g, ' ').trim() : ''

export function parseStation(html, network, date) {
  const doc = parseDocument(html)
  const selected = selectOne('#dateselected option[selected]', doc)
  if (selected?.attribs.value !== date) throw new Error('Unexpected guide day')
  const day = DateTime.fromISO(date, { zone: ZONE })
  const entries = []
  for (const row of selectAll('#schedule tr', doc)) {
    const clock = text(selectOne('.ott-channel-time', row)).match(/^(\d+):(\d\d) ([ap])m$/i)
    const header = selectOne('.ott-channel-show__title', row)
    const series = text(header)
    if (!clock || !series) continue
    const hour = (+clock[1] % 12) + (clock[3].toLowerCase() === 'p' ? 12 : 0)
    const time = day.set({ hour, minute: +clock[2] })
    if (!time.isValid) continue
    const slug = selectOne('a', header)?.attribs.href?.split('/').at(-2)
    const episode = text(selectOne('.ott-channel-show__meta', row)).split(' - Season')[0]
    const sport = selectOne('img[alt="TV Sport"]', row) && classify(series, slug)
    const title = sport && episode && !/^(teams (tba|tbd)|tba|tbd|episode \d+|[\d/-]+)$/i.test(episode)
      ? episode : series
    entries.push({ network, series, title, time, ...sport })
  }
  if (!entries.length) throw new Error('Missing local listings')
  // A guide day starts late the preceding evening. The first drop from
  // evening to morning identifies midnight, independent of the viewer's zone.
  const midnight = entries.findIndex((p, i) => i && entries[i - 1].time.hour >= 12 && p.time.hour < 12)
  return entries.map(({ time, ...p }, i) => {
    const start = (i < midnight ? time.minus({ days: 1 }) : time).toMillis()
    return { ...p, start, id: `${network}-${start}` }
  })
}

export function intervals(rows) {
  const unique = new Map()
  for (const row of rows) unique.set(row.id, row)
  const result = [...unique.values()].sort((a, b) => a.start - b.start)
  const last = {}
  for (const p of result) {
    const prior = last[p.network]
    if (prior && p.start - prior.start <= 8 * 3_600_000) prior.end = p.start
    // Do not stretch a show all day if the following guide page failed.
    p.end = p.start + (p.tier ? 4 : 1) * 3_600_000
    last[p.network] = p
  }
  return result
}

export async function inBatches(values, fn) {
  const results = []
  for (let i = 0; i < values.length; i += 4) {
    results.push(...await Promise.allSettled(values.slice(i, i + 4).map(fn)))
  }
  return results
}

export async function fetchListings(now, previous, request = fetch) {
  const day = DateTime.fromMillis(now, { zone: ZONE }).startOf('day')
  const dates = [0, 1, 2].map(i => day.plus({ days: i }).toISODate())
  const jobs = dates.flatMap(date => networks.map(network => ({ network, date })))
  const pages = await inBatches(jobs, async ({ network, date }) => {
    const slug = STATIONS[network].station.toLowerCase()
    const url = `https://www.ontvtonight.com/guide/listings/channel/${channelIds[network]}/${slug}-hdtv.html?dt=${date}`
    const res = await request(url, {
      signal: AbortSignal.timeout(10_000), redirect: 'error',
      headers: { 'user-agent': 'JSRTV/1.0 (private TV guide)' },
    })
    if (!res.ok) throw new Error(`Guide HTTP ${res.status}`)
    return parseStation(await res.text(), network, date)
  })

  const rows = pages.flatMap(p => p.value || [])
  if (!rows.length) throw pages[0].reason
  const missing = jobs.filter((_, i) => pages[i].status === 'rejected')
  const cached = previous.filter(p => p.end > now && missing.some(job =>
    job.network === p.network && DateTime.fromMillis(p.start, { zone: ZONE }).toISODate() === job.date))
  const limit = +day.plus({ days: 2 })
  return {
    listings: intervals([...cached.map(p => ({ ...p })), ...rows]).filter(p => p.start < limit),
    partial: missing.length > 0,
  }
}
