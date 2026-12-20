use anyhow::{ensure, Context, Result};
use axum::{
    body::{to_bytes, Bytes},
    extract::{Request, State},
    http::{Method, StatusCode},
    Router,
};
use serde_json::Value;
use std::{
    collections::VecDeque,
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{self, AsyncBufReadExt, AsyncReadExt, BufReader},
    net::TcpListener,
    process::{ChildStderr, Command},
    sync::watch,
    task::JoinHandle,
    time::{sleep, Instant},
};
use uuid::Uuid;

const STATIONS: [(&str, &str); 4] = [
    ("FOX", "7.1"),
    ("ABC", "24.1"),
    ("NBC", "36.1"),
    ("CBS", "42.1"),
];
const PLAYLIST: &str = "live.m3u8";
fn curl() -> Command {
    let mut cmd = Command::new("curl");
    cmd.kill_on_drop(true).stdin(Stdio::null()).args([
        "-q",
        "--noproxy",
        "*",
        "--fail",
        "--silent",
        "--show-error",
        "--connect-timeout",
        "5",
    ]);
    cmd
}
async fn get(host: &str, path: &str) -> Result<Value> {
    let out = curl()
        .args(["--max-time", "8", "--max-filesize", "1048576"])
        .arg(format!("http://{host}/{path}.json"))
        .output()
        .await?;
    ensure!(
        out.status.success(),
        "Tuner {path}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(serde_json::from_slice(&out.stdout)?)
}
fn channels(lineup: &Value, status: &Value) -> Result<Vec<String>> {
    ensure!(
        status
            .as_array()
            .context("Invalid status")?
            .iter()
            .any(|t| t["Resource"] == "tuner1"),
        "Website tuner is unavailable"
    );
    let entries = lineup.as_array().context("Invalid lineup")?;
    let mut result = vec![];
    for (network, channel) in STATIONS {
        if entries.iter().any(|c| {
            c["GuideNumber"] == channel
                && (c["DRM"].is_null() || c["DRM"] == false || c["DRM"] == 0 || c["DRM"] == "")
        }) {
            result.push(network.to_string());
        }
    }
    ensure!(
        result.iter().any(|n| n == "ABC"),
        "Missing default station KVUE 24.1"
    );
    Ok(result)
}

#[derive(Default)]
struct Window {
    playlist: Option<Bytes>,
    pending: Option<Bytes>,
    segments: VecDeque<(String, Bytes)>,
}
impl Window {
    fn get(&self, file: &str) -> Option<Bytes> {
        if file == PLAYLIST {
            return self.playlist.clone();
        }
        self.segments
            .iter()
            .find(|(name, _)| name == file)
            .map(|(_, b)| b.clone())
    }
    // FFmpeg sends separate PUTs; the small playlist can finish first.
    // Only advance the public playlist once all its segments are present.
    fn insert(&mut self, file: &str, data: Bytes) -> bool {
        if file == PLAYLIST {
            self.pending = Some(data);
        } else if let Some((_, bytes)) = self.segments.iter_mut().find(|(name, _)| name == file) {
            *bytes = data;
        } else {
            if self.segments.len() >= 12 {
                self.segments.pop_front();
            }
            self.segments.push_back((file.to_owned(), data));
        }
        let Some(list) = self
            .pending
            .as_deref()
            .and_then(|s| std::str::from_utf8(s).ok())
        else {
            return false;
        };
        if list
            .lines()
            .filter(|line| line.ends_with(".ts"))
            .any(|name| self.get(name).is_none())
        {
            return false;
        }
        self.playlist = self.pending.take();
        true
    }
}
struct Previous {
    expires: Instant,
    version: String,
    window: Window,
}
#[derive(Default)]
pub(crate) struct Feed {
    token: Option<String>,
    updated: Option<Instant>,
    started: u64,
    failure: Option<&'static str>,
    ready: bool,
    window: Window,
    previous: Option<Previous>,
    closed: bool,
}
pub(crate) type Shared = Arc<Mutex<Feed>>;
impl Feed {
    pub(crate) fn status(&self) -> (String, String) {
        if self.ready {
            ("ready".into(), self.started.to_string())
        } else {
            (self.failure.unwrap_or("starting").into(), String::new())
        }
    }
    fn begin(&mut self, token: String) {
        self.token = Some(token);
        self.started = (SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64)
            .max(self.started + 1);
        self.updated = Some(Instant::now());
        self.failure = None;
    }
    fn reset(&mut self, failure: Option<&'static str>) {
        self.token = None;
        self.updated = None;
        self.ready = false;
        self.failure = failure;
        self.window = Window::default();
    }
    fn switch(&mut self) {
        if self.ready {
            self.previous = Some(Previous {
                expires: Instant::now() + Duration::from_secs(15),
                version: self.started.to_string(),
                window: std::mem::take(&mut self.window),
            });
        }
        self.reset(None);
    }
    fn expire(&mut self) {
        if self
            .previous
            .as_ref()
            .is_some_and(|p| Instant::now() >= p.expires)
        {
            self.previous = None;
        }
    }
    pub(crate) fn read(&mut self, file: &str, version: Option<&str>) -> Option<Bytes> {
        self.expire();
        let current = self.window.get(file);
        if let Some(old) = &self.previous {
            if version == Some(old.version.as_str()) || (file.ends_with(".ts") && current.is_none())
            {
                return old.window.get(file);
            }
        }
        current
    }
}
pub(crate) fn valid_file(file: &str) -> bool {
    file == PLAYLIST
        || file
            .strip_suffix(".ts")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}
fn sink(state: Shared) -> Router {
    Router::new().fallback(ingest).with_state(state)
}
async fn ingest(State(shared): State<Shared>, req: Request) -> StatusCode {
    let (parts, body) = req.into_parts();
    let Some((token, file)) = parts
        .uri
        .path()
        .strip_prefix('/')
        .and_then(|s| s.split_once('/'))
    else {
        return StatusCode::NOT_FOUND;
    };
    if parts.method != Method::PUT
        || !valid_file(file)
        || shared.lock().unwrap().token.as_deref() != Some(token)
    {
        return StatusCode::NOT_FOUND;
    }
    let Ok(data) = to_bytes(body, 6_000_000).await else {
        return StatusCode::PAYLOAD_TOO_LARGE;
    };
    let mut s = shared.lock().unwrap();
    // A station change may have happened while the upload was in flight.
    if s.token.as_deref() != Some(token) {
        return StatusCode::NOT_FOUND;
    }
    if s.window.insert(file, data) {
        s.updated = Some(Instant::now());
        s.ready = s.window.segments.len() >= 3;
    }
    StatusCode::OK
}

#[derive(Clone)]
pub struct Broadcast {
    pub(crate) shared: Shared,
    station: watch::Sender<Option<&'static str>>,
    manager: Arc<tokio::sync::Mutex<Option<JoinHandle<()>>>>,
    pub(crate) servers: Arc<Mutex<Vec<JoinHandle<()>>>>,
}
/// Inspect the configured receiver and open the private PUT sink. No tuning until tune().
pub async fn start(host: String) -> Result<(Broadcast, Vec<String>)> {
    ensure!(
        !host.is_empty()
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        "Invalid station or tuner host"
    );
    let (lineup, status) = tokio::try_join!(get(&host, "lineup"), get(&host, "status"))?;
    let channels = channels(&lineup, &status)?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let shared = Shared::default();
    let app = sink(shared.clone());
    let sink_task = tokio::spawn(async move {
        use hyper::server::conn::http1;
        use hyper_util::{rt::TokioIo, service::TowerToHyperService};
        // FFmpeg closes each PUT without waiting for the response. With
        // half-close disabled Hyper can cancel a complete upload on EOF.
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                sleep(Duration::from_secs(1)).await;
                continue;
            };
            let service = TowerToHyperService::new(app.clone());
            tokio::spawn(async move {
                let _ = http1::Builder::new()
                    .half_close(true)
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    let (station, rx) = watch::channel(None);
    let manager = tokio::spawn(supervise(shared.clone(), host, port, rx));
    Ok((
        Broadcast {
            shared,
            station,
            manager: Arc::new(tokio::sync::Mutex::new(Some(manager))),
            servers: Arc::new(Mutex::new(vec![sink_task])),
        },
        channels,
    ))
}
impl Broadcast {
    pub fn tune(&self, network: &str) {
        let Some((_, channel)) = STATIONS.into_iter().find(|(name, _)| *name == network) else {
            return;
        };
        let mut state = self.shared.lock().unwrap();
        if state.closed || *self.station.borrow() == Some(channel) {
            return;
        }
        state.switch();
        self.station.send_replace(Some(channel));
    }
    /// Version is a decimal timestamp when ready and empty otherwise.
    pub fn status(&self) -> (String, String) {
        self.shared.lock().unwrap().status()
    }
    pub async fn close(&self) {
        {
            let mut state = self.shared.lock().unwrap();
            state.closed = true;
            state.previous = None;
            state.reset(None);
            self.station.send_replace(None);
        }
        let mut manager = self.manager.lock().await;
        if let Some(task) = manager.take() {
            let _ = task.await;
        }
        let servers = std::mem::take(&mut *self.servers.lock().unwrap());
        for task in servers {
            task.abort();
            let _ = task.await;
        }
    }
}

async fn supervise(
    shared: Shared,
    host: String,
    port: u16,
    mut rx: watch::Receiver<Option<&'static str>>,
) {
    if rx.changed().await.is_err() {
        return;
    }
    loop {
        let token = Uuid::new_v4().to_string();
        let channel = {
            let mut s = shared.lock().unwrap();
            let Some(channel) = *rx.borrow_and_update() else {
                return;
            };
            s.begin(token.clone());
            channel
        };
        let input = format!("http://{host}:5004/tuner1/v{channel}");
        let output = format!("http://127.0.0.1:{port}/{token}/");
        let mut tail = Vec::new();
        let failure = tokio::select! {
            change = rx.changed() => {
                if change.is_err() { return }
                continue
            },
            result = pipeline(&input, &output, &mut tail) => match result {
                Ok(reason) => reason,
                Err(e) => {
                    eprintln!("Stream input: {e}");
                    "offline"
                }
            },
            _ = watchdog(&shared) => "offline",
        };
        {
            let mut s = shared.lock().unwrap();
            if s.token.as_ref() != Some(&token) {
                continue;
            }
            s.reset(Some(failure));
        }
        eprintln!(
            "Stream interrupted: {failure} {}",
            String::from_utf8_lossy(&tail).replace(&token, "stream")
        );
        let delay = if failure == "busy" { 15 } else { 5 };
        tokio::select! {
            change = rx.changed() => if change.is_err() { return },
            _ = sleep(Duration::from_secs(delay)) => shared.lock().unwrap().expire(),
        }
    }
}
async fn watchdog(shared: &Shared) {
    loop {
        sleep(Duration::from_secs(1)).await;
        let mut s = shared.lock().unwrap();
        s.expire();
        if s.updated
            .is_none_or(|t| t.elapsed() > Duration::from_secs(25))
        {
            return;
        }
    }
}
async fn drain(mut stderr: ChildStderr, tail: &mut Vec<u8>) {
    let mut chunk = [0; 4096];
    while let Ok(n) = stderr.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        tail.extend_from_slice(&chunk[..n]);
        tail.drain(..tail.len().saturating_sub(2200));
    }
}
// Both children are owned by this future. Cancellation on switch, timeout or
// shutdown drops both kill_on_drop handles, including during header validation.
async fn pipeline(input: &str, output: &str, tail: &mut Vec<u8>) -> Result<&'static str> {
    let mut source = curl()
        .args([
            "--no-buffer",
            "--speed-limit",
            "1024",
            "--speed-time",
            "15",
            "--dump-header",
            "-",
            input,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut ts = BufReader::new(source.stdout.take().unwrap());
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") {
        let remaining = 8192 - header.len();
        ensure!(
            remaining > 0
                && (&mut ts)
                    .take(remaining as u64)
                    .read_until(b'\n', &mut header)
                    .await?
                    > 0,
            "Incomplete tuner response"
        );
    }
    let header = String::from_utf8_lossy(&header).to_ascii_lowercase();
    if header.contains("804 tuner in use") {
        return Ok("busy");
    }
    let mut lines = header.lines();
    let ok = lines
        .next()
        .and_then(|line| line.strip_prefix("http/"))
        .and_then(|s| s.split_once(' '))
        .is_some_and(|(version, status)| {
            !version.is_empty()
                && version.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                && status.starts_with("200 ")
        });
    let mut resources =
        lines.filter_map(|line| line.strip_prefix("x-hdhomerun-resource:").map(str::trim));
    ensure!(
        ok && resources.next() == Some("tuner1") && resources.next().is_none(),
        "Unexpected tuner resource or status"
    );
    let mut encoder = Command::new("ffmpeg")
        .kill_on_drop(true)
        .args(ENCODER)
        .arg(format!("{output}%d.ts"))
        .arg(format!("{output}live.m3u8"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = encoder.stdin.take().unwrap();
    let stderr = encoder.stderr.take().unwrap();
    tokio::select! {
        _ = io::copy(&mut ts, &mut stdin) => {},
        _ = source.wait() => {},
        _ = encoder.wait() => {},
        _ = drain(stderr, tail) => {},
    }
    Ok("offline")
}

// x264 preserves broadcast captions, including stations with in-band SEI.
#[rustfmt::skip]
const ENCODER: &[&str] = &[
    "-nostdin", "-hide_banner", "-loglevel", "error", "-fflags", "+discardcorrupt+genpts",
    "-f", "mpegts", "-probesize", "3000000", "-analyzeduration", "2500000",
    "-i", "pipe:0", "-map", "0:v:0", "-map", "0:a:0",
    "-vf", "yadif=mode=send_frame:deint=interlaced,fps=30000/1001,scale=1280:720,setsar=1,format=yuv420p", "-c:v", "libx264", "-preset", "veryfast",
    "-tune", "zerolatency", "-profile:v", "high", "-b:v", "3500k",
    "-maxrate", "5M", "-bufsize", "8M", "-g", "60",
    "-bf", "0", "-force_key_frames", "expr:gte(n,n_forced*60)", "-c:a", "aac",
    "-ar", "48000", "-ac", "2", "-b:a", "128k",
    "-af", "aresample=async=1000", "-f", "hls", "-hls_time", "2",
    "-hls_list_size", "7", "-hls_start_number_source", "epoch", "-hls_flags", "independent_segments+omit_endlist+program_date_time",
    "-method", "PUT", "-hls_segment_filename",
];
#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    #[tokio::test]
    async fn sink_rejects_stale_writers_and_bounds_memory() {
        let state = Shared::default();
        state.lock().unwrap().begin("current".into());
        let app = sink(state.clone());
        let put =
            |path: String, body: Body| app.clone().oneshot(Request::put(path).body(body).unwrap());
        for file in ["/old/1.ts", "/current/foo.ts", "/current/live.m3u8/extra"] {
            assert_eq!(put(file.into(), Body::empty()).await.unwrap().status(), 404);
        }
        assert_eq!(
            put("/current/1.ts".into(), Body::from(vec![0u8; 6_000_001]))
                .await
                .unwrap()
                .status(),
            413
        );
        for i in 0..20 {
            assert_eq!(
                put(format!("/current/{i}.ts"), Body::from("ts"))
                    .await
                    .unwrap()
                    .status(),
                200
            );
            assert_eq!(
                put("/current/live.m3u8".into(), Body::from("list"))
                    .await
                    .unwrap()
                    .status(),
                200
            );
            assert_eq!(state.lock().unwrap().status().0 == "ready", i >= 2);
        }
        let mut s = state.lock().unwrap();
        assert!(s.read("7.ts", None).is_none());
        assert!(s.read("8.ts", None).is_some());
        let v = s.status().1;
        s.switch();
        assert!(s.read("live.m3u8", Some(&v)).is_some());
        assert!(s.read("live.m3u8", None).is_none());
        assert!(s.read("19.ts", None).is_some());
        s.previous.as_mut().unwrap().expires = Instant::now();
        assert!(s.read("19.ts", None).is_none());
    }
    #[tokio::test]
    async fn playlist_cannot_announce_a_segment_still_uploading() {
        let state = Shared::default();
        state.lock().unwrap().begin("current".into());
        let app = sink(state.clone());
        for (name, data) in [
            ("1.ts", "first"),
            ("2.ts", "second"),
            (PLAYLIST, "#EXTM3U\n1.ts\n2.ts\n"),
            (PLAYLIST, "#EXTM3U\n1.ts\n2.ts\n3.ts\n"),
        ] {
            let request = Request::put(format!("/current/{name}"))
                .body(Body::from(data))
                .unwrap();
            assert_eq!(app.clone().oneshot(request).await.unwrap().status(), 200);
        }
        assert_eq!(
            state.lock().unwrap().read(PLAYLIST, None).unwrap(),
            "#EXTM3U\n1.ts\n2.ts\n"
        );
        let request = Request::put("/current/3.ts")
            .body(Body::from("third"))
            .unwrap();
        app.oneshot(request).await.unwrap();
        assert_eq!(
            state.lock().unwrap().read(PLAYLIST, None).unwrap(),
            "#EXTM3U\n1.ts\n2.ts\n3.ts\n"
        );
        assert_eq!(state.lock().unwrap().status().0, "ready");
    }
    #[test]
    fn lineup_requires_website_tuner_and_default() {
        let lineup = serde_json::json!([{"GuideNumber":"24.1"}]);
        assert!(channels(&lineup, &serde_json::json!([{"Resource":"tuner0"}])).is_err());
        assert!(channels(
            &serde_json::json!([]),
            &serde_json::json!([{"Resource":"tuner1"}])
        )
        .is_err());
    }
}
