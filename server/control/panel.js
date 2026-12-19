const form = document.querySelector('form')
const channels = document.querySelector('#channels')
const result = document.querySelector('#result')
const apply = document.querySelector('button')
let saved
const reasons = {
  playing: 'Staying with the current game.',
  final: 'Final confirmed. Allowing the TV feed to catch up.',
  manual: 'Automatic selection is paused.',
  fallback: 'No game on air. Showing ABC.',
  pregame: 'On the station with the next kickoff.',
  overtime: 'Past the scheduled end. Waiting for final.',
  stale: 'Score feed delayed. Holding until final or manual override.',
  unconfirmed: 'No matched score. Holding for 20 minutes past the scheduled end.',
}

function update() {
  apply.disabled = !saved || saved === form.elements.network?.value
}

async function refresh() {
  try {
    const response = await fetch('/api/control', { signal: AbortSignal.timeout(5000) })
    if (!response.ok) throw new Error()
    const data = await response.json()
    document.querySelector('#mode').textContent =
      `${data.now.network} · ${data.now.title} · ${data.status === 'ready' ? 'On air' : data.status}`
    document.querySelector('#detail').textContent = reasons[data.reason] +
      (data.checked ? ' Last score check at ' + new Date(data.checked).toLocaleTimeString() + '.' : '')
    const mode = data.manual || 'auto'
    const options = [{ network: 'auto', title: 'Follow the sports schedule' }, ...data.channels]
    for (const p of options) {
      let input = document.getElementById(p.network)
      if (!input) {
        const label = document.createElement('label')
        input = document.createElement('input')
        input.id = input.value = p.network
        input.type = 'radio'
        input.name = 'network'
        const name = document.createElement('strong')
        name.textContent = p.network === 'auto' ? 'Automatic' : p.network + ' ' + p.channel
        label.append(input, name, document.createElement('span'))
        channels.append(label)
      }
      if (saved !== mode) input.checked = mode === p.network
      input.parentElement.lastChild.textContent = [p.title, p.detail].filter(Boolean).join(' · ')
    }
    saved = mode
    update()
  } catch {
    saved = null
    update()
    document.querySelector('#mode').textContent = 'Unable to reach the tuner controller.'
  }
}

form.addEventListener('change', update)
form.addEventListener('submit', async event => {
  event.preventDefault()
  const network = form.elements.network.value
  const action = network === 'auto' ? 'Resume automatic selection' : 'Switch to ' + network
  if (!confirm(action + ' for everyone watching? This can interrupt a game.')) return
  apply.disabled = true
  try {
    const response = await fetch('/api/control', {
      method: 'POST', headers: { 'Content-Type': 'application/json', 'X-JSRTV': 'confirm' },
      body: JSON.stringify({ network }),
    })
    if (!response.ok) throw new Error()
    result.textContent = network === 'auto' ? 'Automatic selection resumed.' : network + ' selected.'
  } catch {
    result.textContent = 'Could not confirm the change. Check the current station.'
  }
  await refresh()
})
refresh()
setInterval(refresh, 5000)
