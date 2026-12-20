use anyhow::{Result, ensure};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::{mpsc, watch},
};

#[tokio::main]
async fn main() -> Result<()> {
    let mut stop = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let host = std::env::var("HDHOMERUN_HOST").unwrap_or_else(|_| "hdhomerun.local".into());
    let (stream, channels) = jsrtv_media::start(host).await?;
    ensure!(channels.iter().any(|c| c == "ABC"), "missing KVUE 24.1");
    let (view, rx) = watch::channel(Default::default());
    let (tx, commands) = mpsc::channel(16);
    jsrtv_media::serve(stream.clone(), rx, tx).await?;
    let tuner = stream.clone();
    let result = tokio::select! {
        result = jsrtv_scheduler::run(channels, view, commands, move |network| tuner.tune(network)) => result,
        _ = stop.recv() => Ok(()),
        _ = interrupt.recv() => Ok(()),
    };
    stream.close().await;
    result
}
