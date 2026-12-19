const format = options => new Intl.DateTimeFormat('en-US', { timeZone: 'America/Chicago', ...options }).format
export const clock = format({ hour: 'numeric', minute: '2-digit' })
const date = format({ weekday: 'long', month: 'short', day: 'numeric' })
const shortDate = format({ weekday: 'short' })
const games = document.querySelector('#games')
const note = document.querySelector('#note')

function element(tag, text, className) {
  const el = document.createElement(tag)
  el.textContent = text
  if (className) el.className = className
  return el
}

let last
export function render(data, compact = false) {
  if (!data) {
    if (!last) games.replaceChildren(element('p', 'The schedule is temporarily unavailable.'))
    note.textContent = last ? 'Updates paused. Trying to reconnect…' : ''
    note.hidden = !last
    return
  }
  const { manual, partial, plan, reason, version } = data
  const list = compact ? plan.filter(p => !p.current).slice(0, 4) : plan
  const today = date(Date.now())
  const runningLong = ['overtime', 'stale', 'unconfirmed'].includes(reason)
  note.textContent = manual ? 'The regular schedule is paused.' :
    runningLong ? 'The current game is running long. Later starts may change.' :
    partial ? 'Some local listings are unavailable. Times may change.' : ''
  note.hidden = !note.textContent
  const key = JSON.stringify([list, today, runningLong, version])
  if (last === key) return
  last = key
  const rows = document.createDocumentFragment()
  let day
  for (const p of list) {
    if (!compact && day !== date(p.join)) {
      day = date(p.join)
      rows.append(element('h2', day))
    }
    const row = element('div', '', 'game')
    const time = element('time', p.current && version ? 'On now' : clock(p.join))
    time.dateTime = new Date(p.join).toISOString()
    if (compact && date(p.join) !== today) time.prepend(element('small', shortDate(p.join)))
    if (p.current && version) time.className = 'active'
    const copy = element('div', '', 'event')
    copy.append(element('strong', p.title))
    const meta = [p.sport, p.network]
    if (!compact) meta[1] += ' ' + p.channel
    if (p.join > p.start && !p.current) meta.push('Game starts ' + clock(p.start).replace(' ', '\u00a0'))
    copy.append(element('small', meta.join(' · ')))
    row.append(time, copy)
    if (p.current && version && !compact) {
      const watch = element('a', 'Watch live', 'more')
      watch.href = '/'
      row.append(watch)
    }
    rows.append(row)
  }
  if (!list.length) rows.append(element('p', 'No more games are listed for today or tomorrow.'))
  games.replaceChildren(rows)
}

export async function follow(callback) {
  let data = null
  try {
    const res = await fetch('/api/live', { cache: 'no-store', signal: AbortSignal.timeout(8000) })
    if (!res.ok) throw new Error('Unavailable')
    data = await res.json()
  } catch { /* Keep the last schedule visible during a network outage. */ }
  callback(data)
  setTimeout(() => follow(callback), document.hidden ? 10_000 : 3000)
}

if (document.querySelector('.guide')) follow(data => render(data))
