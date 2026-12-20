//! Persistent, single-writer broadcast scheduler. All schedule times are Unix milliseconds.
mod schedule;
#[cfg(test)]
mod tests;

use antenna_core::broadcast::{fetch_listings, refresh_scores};
use anyhow::{ensure, Context, Result};
use schedule::*;
use serde_json::{json, Value};
use std::{
    fs,
    future::Future,
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::{self, Interval, MissedTickBehavior},
};
use uuid::Uuid;

type View = watch::Sender<(Value, Value)>;
type Commands = mpsc::Receiver<(String, oneshot::Sender<bool>)>;

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn describe(network: &str, p: &Value, score: &Value) -> Value {
    let mut row = json!({"network":network});
    if let Some((_, station, channel, _)) = antenna_core::broadcast::STATIONS
        .into_iter()
        .find(|(name, ..)| *name == network)
    {
        row["station"] = station.into();
        row["channel"] = channel.into();
    }
    let title = if p["title"] == p["series"] && !text(score, "title").is_empty() {
        text(score, "title")
    } else {
        text(p, "title")
    };
    row["title"] = if title.is_empty() {
        "Local programming"
    } else {
        title
    }
    .into();
    for key in ["start", "end", "sport", "current", "join"] {
        if let Some(v) = p.get(key) {
            row[key] = v.clone();
        }
    }
    row
}

fn views(s: &Value, choice: &Choice, now: i64, channels: &[String]) -> (Value, Value) {
    let p = choice.program.unwrap_or(&Value::Null);
    let plan: Vec<_> = project(s, choice, now)
        .iter()
        .map(|p| describe(text(p, "network"), p, score(s, p)))
        .collect();
    let mut public = json!({
        "now": describe(choice.network, p, score(s, p)),
        "reason": choice.reason,
        "plan": plan,
    });
    for key in ["updated", "partial"] {
        if let Some(v) = s.get(key) {
            public[key] = v.clone();
        }
    }
    let mut control = public.clone();
    public["manual"] = (!text(s, "manual").is_empty()).into();
    if let Some(manual) = s.get("manual") {
        control["manual"] = manual.clone();
    }
    if let Some(checked) = choice.held.and_then(|p| score(s, p).get("checked")) {
        control["checked"] = checked.clone();
    }
    control["channels"] = Value::Array(
        channels
            .iter()
            .map(|network| {
                let p = on_station(s, network, now).unwrap_or(&Value::Null);
                let score = score(s, p);
                let mut row = describe(network, p, score);
                if let Some(detail) = score.get("detail") {
                    row["detail"] = detail.clone();
                }
                row
            })
            .collect(),
    );
    (public, control)
}

struct Controller<F> {
    state: Value,
    file: PathBuf,
    channels: Vec<String>,
    view: View,
    tune: F,
    tuned: String,
}

impl<F: Fn(&str)> Controller<F> {
    fn open(file: &Path, channels: Vec<String>, view: View, tune: F) -> Result<Self> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(file.parent().context("missing runtime directory")?)?;
        let mut state: Value = match fs::read(file) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("invalid schedule.json")?,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                json!({"listings":[],"scores":{},"seed":Uuid::new_v4().to_string(),"updated":0})
            }
            Err(e) => return Err(e.into()),
        };
        ensure!(
            state["scores"].is_object() && state["seed"].is_string(),
            "invalid schedule cache"
        );
        // A previous run may have seen affiliates which the current tuner lacks.
        let available = |n: &str| channels.iter().any(|c| c == n);
        state["listings"]
            .as_array_mut()
            .context("invalid cached listings")?
            .retain(|p| available(text(p, "network")));
        if !available(text(&state, "manual")) && !state["manual"].is_null() {
            state["manual"] = Value::Null;
        }
        if !available(text(&state["held"], "network")) && !state["held"].is_null() {
            state["held"] = Value::Null;
        }
        Ok(Self {
            state,
            file: file.to_owned(),
            channels,
            view,
            tune,
            tuned: String::new(),
        })
    }

    fn save(&self) -> Result<()> {
        let tmp = self.file.with_extension("json.tmp");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(&serde_json::to_vec(&self.state)?)?;
        fs::rename(tmp, &self.file)?;
        Ok(())
    }

    fn select(&mut self, now: i64) -> Result<()> {
        let choice = decide(&self.state, now);
        let view = views(&self.state, &choice, now, &self.channels);
        let network = choice.network.to_owned();
        let held = choice.held.unwrap_or(&Value::Null);
        if self.state["held"]["id"] != held["id"] {
            self.state["held"] = held.clone();
            self.save()?;
        }
        if self.tuned != network {
            (self.tune)(&network);
            self.tuned = network;
        }
        self.view.send_replace(view);
        Ok(())
    }

    fn command(&mut self, network: &str, now: i64) -> Result<bool> {
        if network != "auto" && !self.channels.iter().any(|n| n == network) {
            return Ok(false);
        }
        self.state["manual"] = if network == "auto" {
            Value::Null
        } else {
            network.into()
        };
        self.state["held"] = Value::Null;
        self.save()?;
        self.select(now)?;
        Ok(true)
    }

    fn guide(&mut self, now: i64, result: Result<(Vec<Value>, bool)>) -> i64 {
        let minutes = match result {
            Ok((mut rows, partial)) => {
                rows.retain(|p| self.channels.iter().any(|n| n == text(p, "network")));
                self.state["listings"] = Value::Array(rows);
                self.state["updated"] = now.into();
                self.state["partial"] = partial.into();
                if partial {
                    5
                } else {
                    40
                }
            }
            Err(err) => {
                eprintln!("Guide unavailable, retaining cached listings: {err}");
                self.state["partial"] = true.into();
                2
            }
        };
        now + minutes * MINUTE
    }

    fn score_requests(&self, now: i64) -> Vec<Value> {
        let mut requests: Vec<_> = listings(&self.state)
            .iter()
            .filter(|p| active(p, now))
            .cloned()
            .collect();
        // Core matches slots one-to-one. Mark an existing airing rather than
        // introducing a second candidate for the same scoreboard event.
        let held = &self.state["held"];
        if held.is_object() {
            if let Some(slot) = requests.iter_mut().find(|p| p["id"] == held["id"]) {
                slot["held"] = true.into();
            } else {
                let mut slot = held.clone();
                slot["held"] = true.into();
                requests.push(slot);
            }
        }
        requests
    }

    // Keep a single provider request in flight across ticks and overrides. Only
    // the loop owns the cache, so a stale snapshot cannot undo a manual change.
    async fn wait_for<T>(
        &mut self,
        work: impl Future<Output = T>,
        commands: &mut Commands,
        tick: &mut Interval,
        running: bool,
    ) -> Result<Option<T>> {
        tokio::pin!(work);
        loop {
            tokio::select! {
                msg = commands.recv() => {
                    let Some((network, reply)) = msg else { return Ok(None) };
                    let accepted = self.command(&network, now())?;
                    let _ = reply.send(accepted);
                }
                _ = tick.tick(), if running => self.select(now())?,
                result = &mut work => return Ok(Some(result)),
            }
        }
    }
}

/// Publish (viewer, operator) snapshots until all command senders disconnect.
/// The caller supplies inspected station names, including the ABC fallback.
pub async fn run(
    channels: Vec<String>,
    view: View,
    commands: Commands,
    tune: impl Fn(&str) + Send + Sync + 'static,
) -> Result<()> {
    ensure!(
        channels.iter().any(|n| n == "ABC"),
        "Missing default station KVUE 24.1"
    );
    let c = Controller::open(Path::new(".runtime/schedule.json"), channels, view, tune)?;
    drive(c, commands, fetch_listings, refresh_scores).await
}

async fn drive(
    mut c: Controller<impl Fn(&str)>,
    mut commands: Commands,
    fetch_listings: impl AsyncFn(i64, &[Value]) -> Result<(Vec<Value>, bool)>,
    refresh_scores: impl AsyncFn(&[Value], &Value, i64) -> Value,
) -> Result<()> {
    if !listings(&c.state).is_empty() || !c.state["manual"].is_null() || !c.state["held"].is_null()
    {
        c.select(now())?;
    }
    let mut tick = time::interval(Duration::from_secs(3));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut next_guide = 0;
    let mut running = false;
    loop {
        let at = now();
        if at >= next_guide {
            let previous = listings(&c.state).to_vec();
            let Some(result) = c
                .wait_for(
                    fetch_listings(at, &previous),
                    &mut commands,
                    &mut tick,
                    running,
                )
                .await?
            else {
                return Ok(());
            };
            next_guide = c.guide(at, result);
        }
        let active = c.score_requests(at);
        let previous = c.state["scores"].clone();
        let Some(scores) = c
            .wait_for(
                refresh_scores(&active, &previous, at),
                &mut commands,
                &mut tick,
                running,
            )
            .await?
        else {
            return Ok(());
        };
        c.state["scores"] = scores;
        c.save()?;
        c.select(now())?;
        if !running {
            tick.reset();
            running = true;
        }
        if c.wait_for(
            time::sleep(Duration::from_secs(45)),
            &mut commands,
            &mut tick,
            true,
        )
        .await?
        .is_none()
        {
            return Ok(());
        }
    }
}
