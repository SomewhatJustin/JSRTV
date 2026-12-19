export const MINUTE = 60_000
export const ZONE = 'America/Chicago'
export const STATIONS = {
  FOX: { station: 'KTBC', channel: '7.1' },
  ABC: { station: 'KVUE', channel: '24.1' },
  NBC: { station: 'KXAN', channel: '36.1' },
  CBS: { station: 'KEYE', channel: '42.1' },
}
export const networks = Object.keys(STATIONS)
export const DEFAULT = 'ABC'

export const words = value => (value || '').toLowerCase().normalize('NFD')
  .replace(/[\u0300-\u036f'’]/g, '').replace(/[^a-z0-9]+/g, ' ').trim()

// Only apply these rules to the local guide's sports listings. League keys
// double as ESPN scoreboard paths. An unrecognized sport still gets airtime.
const categories = [
  [/\bnfl\b|(?:sunday|monday|thursday) night football|super bowl/, 'NFL', 5, 'football/nfl'],
  [/football|bowl game/, 'College football', 5, 'football/college-football'],
  [/\bmlb\b|major league baseball|^world series/, 'MLB', 4, 'baseball/mlb'],
  [/\bnba\b/, 'NBA', 3, 'basketball/nba'],
  [/womens.*volleyball/, 'Volleyball', 2, 'volleyball/womens-college-volleyball'],
  [/volleyball/, 'Volleyball', 2],
  [/womens.*basketball/, 'College basketball', 2, 'basketball/womens-college-basketball'],
  [/\bwnba\b/, 'WNBA', 2, 'basketball/wnba'],
  [/college basketball|ncaa.*basketball/, 'College basketball', 2, 'basketball/mens-college-basketball'],
  [/college baseball|college world series/, 'College baseball', 2, 'baseball/college-baseball'],
  [/softball/, 'Softball', 2, 'softball/college-softball'],
  [/\bnhl\b|stanley cup/, 'NHL', 2, 'hockey/nhl'],
  [/premier league/, 'Premier League', 2, 'soccer/eng.1'],
  [/\bmls\b|major league soccer/, 'MLS', 2, 'soccer/usa.1'],
  [/olympic|paralympic|gymnast|track and field|athletics|swimming|diving|skating|skiing|snowboard|biathlon|bobsled|luge|curling|speedskating|hockey|marathon|cycling|wrestling|boxing|rowing|soccer|basketball|golf|tennis|rugby|surfing|triathlon|water polo|climbing|skateboard|badminton|lacrosse|archery|fencing|equestrian|weightlifting/, 'Sports', 2],
]

const studio = /\b(pre ?game|post ?game|scoreboard|studio|countdown|kickoff|game ?day|recap|highlights|preview|review|high school rewind|inside|showtime|football night in america|nfl today|fox nfl sunday|fox nfl kickoff|football today|game time with|champions edge|front office sports|more than the score|sportscenter|replay|classic games|road to the|shes in the game|whacked out sports|cowboys huddle|special edition|sports report|draft|documentary|awards)\b/

export function classify(title, slug = '') {
  const key = words(title)
  if (studio.test(key)) return null
  if (/high school football/.test(key)) return { sport: 'Football', tier: 5 }
  const match = categories.find(([pattern]) => pattern.test(`${key} ${words(slug)}`))
  if (!match) return { sport: 'Sports', tier: 1 }
  const [, sport, tier, league] = match
  return { sport, tier, league }
}

export function favorite(game) {
  const name = words(game.title)
  if (/\blonghorns\b/.test(name)) return 2
  // A guide often lists just "Texas at Oklahoma". Do not match Texas Tech,
  // Texas A&M, North Texas, or the Texas Rangers.
  if (/college/.test(game.league || '') &&
      /(?:^| (?:vs|at|versus) )texas(?: (?:vs|at|versus) |$)/.test(name)) return 2
  if (/\bdallas cowboys\b/.test(name) ||
      (game.league === 'football/nfl' && /\b(?:cowboys|dallas)\b/.test(name))) return 1
  return 0
}
