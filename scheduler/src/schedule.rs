use antenna_core::broadcast::{favorite_rank, hold_reason};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(crate) const MINUTE: i64 = 60_000;
const KICKOFF: i64 = 15 * MINUTE;

pub(crate) fn text<'a>(p: &'a Value, key: &str) -> &'a str {
    p[key].as_str().unwrap_or_default()
}
fn start(p: &Value) -> i64 {
    p["start"].as_i64().unwrap_or_default()
}
fn end(p: &Value) -> i64 {
    p["end"].as_i64().unwrap_or_default()
}
pub(crate) fn listings(s: &Value) -> &[Value] {
    s["listings"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}
pub(crate) fn score<'a>(s: &'a Value, p: &Value) -> &'a Value {
    &s["scores"][text(p, "id")]
}
pub(crate) fn active(p: &Value, now: i64) -> bool {
    p["tier"].as_i64().unwrap_or_default() > 0 && end(p) > now
}
pub(crate) fn on_station<'a>(s: &'a Value, network: &str, time: i64) -> Option<&'a Value> {
    listings(s)
        .iter()
        .find(|p| p["network"] == network && start(p) <= time && end(p) > time)
}

fn rating(score: &Value) -> Option<f64> {
    let records = score["records"].as_array()?;
    let a = records.first()?.as_f64()?;
    let b = records.get(1)?.as_f64()?;
    Some((a + b) / 2.0 - (a - b).abs() / 4.0)
}

// Favor the identified matchup even if the guide only names a series.
fn preference(s: &Value, p: &Value) -> u8 {
    let title = text(score(s, p), "title");
    if title.is_empty() {
        return favorite_rank(p);
    }
    let mut game = p.clone();
    game["title"] = title.into();
    favorite_rank(&game)
}

// Missing data disqualifies a metric, not a game. Narrow in stages so
// a different league eliminated earlier does not suppress spread comparison.
fn narrow<T: PartialOrd>(pool: &mut Vec<&Value>, metric: impl Fn(&Value) -> Option<T>) {
    if pool.len() < 2 {
        return;
    }
    let Some(values) = pool.iter().map(|p| metric(p)).collect::<Option<Vec<_>>>() else {
        return;
    };
    let best = values
        .iter()
        .reduce(|a, b| if a < b { b } else { a })
        .unwrap();
    let mut metrics = values.iter();
    pool.retain(|_| metrics.next() == Some(best));
}
fn pick<'a>(s: &Value, mut pool: Vec<&'a Value>) -> Option<&'a Value> {
    narrow(&mut pool, |p| p["tier"].as_i64());
    narrow(&mut pool, |p| {
        Some((
            preference(s, p),
            p["league"] == "football/nfl",
            p["league"] == "football/college-football",
        ))
    });
    narrow(&mut pool, |p| rating(score(s, p)));
    if pool.iter().all(|p| p["league"] == pool[0]["league"]) {
        narrow(&mut pool, |p| Some(-score(s, p)["spread"].as_f64()?));
    }
    narrow(&mut pool, |p| {
        let hash = Sha256::new()
            .chain_update(text(s, "seed"))
            .chain_update(text(p, "id"))
            .finalize();
        Some(u32::from_be_bytes(hash[..4].try_into().unwrap()))
    });
    pool.first().copied()
}

fn games(s: &Value, now: i64) -> Vec<&Value> {
    listings(s)
        .iter()
        .filter(|p| active(p, now) && !matches!(text(score(s, p), "state"), "final" | "canceled"))
        .collect()
}
fn next_pick<'a>(s: &Value, games: &[&'a Value], time: i64) -> Option<&'a Value> {
    let mut pool: Vec<_> = games
        .iter()
        .copied()
        .filter(|p| start(p) <= time && end(p) > time)
        .collect();
    if pool.is_empty() {
        return None;
    }
    if pool
        .iter()
        .any(|p| start(p) >= time.saturating_sub(KICKOFF))
    {
        pool.extend(games.iter().copied().filter(|p| {
            start(p) > time && start(p) <= time.saturating_add(KICKOFF) && end(p) > time
        }));
    }
    pick(s, pool)
}

pub(crate) struct Choice<'a> {
    pub network: &'a str,
    pub program: Option<&'a Value>,
    pub held: Option<&'a Value>,
    pub reason: &'static str,
}
pub(crate) fn decide(s: &Value, now: i64) -> Choice<'_> {
    let station = |network, reason| Choice {
        network,
        reason,
        program: on_station(s, network, now),
        held: None,
    };
    let locked = |p, reason| Choice {
        network: text(p, "network"),
        program: Some(p),
        held: Some(p),
        reason,
    };
    if let Some(network) = s["manual"].as_str().filter(|n| !n.is_empty()) {
        return station(network, "manual");
    }
    let held = &s["held"];
    if !held.is_null() {
        if let Some(reason) = hold_reason(held, score(s, held), now) {
            return locked(held, reason);
        }
    }
    match next_pick(s, &games(s, now), now) {
        Some(p) if start(p) <= now => locked(p, "playing"),
        Some(p) => station(text(p, "network"), "pregame"),
        None => station("ABC", "fallback"),
    }
}

pub(crate) fn project(s: &Value, choice: &Choice, now: i64) -> Vec<Value> {
    let games = games(s, now);
    let mut plan = Vec::new();
    let mut time = now;
    if let Some(held) = choice.held {
        let mut p = held.clone();
        p["join"] = start(held).into();
        p["current"] = true.into();
        plan.push(p);
        time = time.max(end(held));
    }
    loop {
        if let Some(winner) = next_pick(s, &games, time) {
            let mut p = winner.clone();
            p["join"] = start(winner).max(time).into();
            plan.push(p);
            time = end(winner);
        } else if let Some(next) = games.iter().map(|p| start(p)).filter(|t| *t > time).min() {
            time = next;
        } else {
            break;
        }
    }
    plan
}
