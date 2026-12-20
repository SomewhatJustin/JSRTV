//! The subprocess has a private cwd, PATH and environment. No real tuner or runtime sockets.
use jsrtv_media::{serve, start, Broadcast};
use serde_json::{json, Value};
use std::{env, fs, os::unix::fs::PermissionsExt, process::Command, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    sync::{mpsc, watch},
    time::{sleep, timeout},
};

#[tokio::test]
async fn invalid_host() {
    assert!(start("mock.invalid/auto".into()).await.is_err());
}

#[test]
fn mock_tuner() {
    if let Ok(mode) = env::var("JSRTV_TEST_CHILD") {
        assert!(env::current_dir()
            .unwrap()
            .starts_with(env!("CARGO_MANIFEST_DIR")));
        assert!(std::path::Path::new("curl").is_file());
        if mode == "tcp" {
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(exercise_tcp());
            return;
        }
        tokio::runtime::Runtime::new().unwrap().block_on(exercise());
        return;
    }
    let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let dir = tmp.path();
    for path in [
        "site/about",
        "site/schedule",
        "server/control",
        ".runtime",
        "run",
    ] {
        fs::create_dir_all(dir.join(path)).unwrap();
    }
    for name in [
        "index.html",
        "about/index.html",
        "schedule/index.html",
        "mark.svg",
        "austin.svg",
        "watch.js",
        "schedule.js",
        "style.css",
    ] {
        fs::write(dir.join("site").join(name), name).unwrap();
    }
    for name in ["index.html", "panel.js"] {
        fs::write(dir.join("server/control").join(name), "SECRET").unwrap();
    }
    fs::create_dir_all(dir.join("vendor")).unwrap();
    fs::write(dir.join("vendor/hls.min.js"), "hls.min.js").unwrap();
    let shim = dir.join("curl");
    fs::write(&shim,r#"#!/bin/sh
for arg do url=$arg; done
case "$url" in
http://mock.invalid/lineup.json) echo '[{"GuideNumber":"24.1"},{"GuideNumber":"42.1","DRM":1},{"GuideNumber":"7.1"},{"GuideNumber":"36.1","DRM":0}]';;
http://mock.invalid/status.json) echo '[{"Resource":"tuner1"}]';;
http://mock.invalid:5004/tuner1/v24.1)
  echo ABC >> calls
  printf 'HTTP/1.1 200 OK\r\nX-HDHomeRun-Resource: tuner1\r\n\r\n'
  cat fixture.ts
  exec sleep 40;;
http://mock.invalid:5004/tuner1/v7.1)
  echo FOX >> calls
  printf 'HTTP/1.1 804 Tuner In Use\r\n\r\n'; exit 22;;
http://mock.invalid:5004/tuner1/v36.1)
  echo NBC >> calls
  printf 'HTTP/1.1 200 OK\r\nX-HDHomeRun-Resource: tuner0\r\n\r\n';exec sleep 40;;
*) exit 99;;
esac
"#).unwrap();
    fs::set_permissions(shim, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(Command::new("ffmpeg")
        .current_dir(dir)
        .args([
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=30",
            "-f",
            "lavfi",
            "-i",
            "sine",
            "-t",
            "11",
            "-c:v",
            "mpeg2video",
            "-c:a",
            "mp2",
            "-f",
            "mpegts",
            "fixture.ts"
        ])
        .status()
        .unwrap()
        .success());
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    for mode in ["tcp", "edge"] {
        assert!(Command::new(env::current_exe().unwrap())
            .args(["--exact", "mock_tuner", "--nocapture"])
            .current_dir(dir)
            .env(
                "PATH",
                format!("{}:{}", dir.display(), env::var("PATH").unwrap())
            )
            .env("JSRTV_TEST_CHILD", mode)
            .env("PORT", port.to_string())
            .env("JSRTV_EDGE", if mode == "edge" { "1" } else { "0" })
            .env("JSRTV_VIEWER_ALIAS", "watch.test:8080")
            .env_remove("JSRTV_LAN")
            .status()
            .unwrap()
            .success());
    }
}

async fn exercise_tcp() {
    let port = env::var("PORT").unwrap().parse::<u16>().unwrap();
    let addr = ("127.0.0.1", port);
    let (stream, _) = start("mock.invalid".into()).await.unwrap();
    let (_tx, rx) = watch::channel((json!({}), json!({"manual":"SECRET"})));
    let (cmd, _) = mpsc::channel(1);
    let occupied = tokio::net::TcpListener::bind(addr).await.unwrap();
    assert!(serve(stream.clone(), rx.clone(), cmd.clone())
        .await
        .is_err());
    drop(occupied);
    serve(stream.clone(), rx, cmd).await.unwrap();
    for (method, path, code) in [
        ("GET", "/control", 302),
        ("HEAD", "/control/", 200),
        ("GET", "/control/", 200),
    ] {
        let mut conn = tokio::net::TcpStream::connect(addr).await.unwrap();
        conn.write_all(
            format!(
                "{method} {path} HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut data = String::new();
        conn.read_to_string(&mut data).await.unwrap();
        assert!(data.starts_with(&format!("HTTP/1.1 {code} ")));
        if code == 302 {
            assert!(data.contains("location: /control/"));
        } else {
            assert!(data.contains("content-length: 6"));
            assert_eq!(data.ends_with("SECRET"), method == "GET");
        }
    }
    assert!(!std::path::Path::new("calls").exists());
    stream.close().await;
    assert!(tokio::net::TcpStream::connect(addr).await.is_err());
}
const WATCH: &str = "run/watch.sock";
const LOCAL: &str = ".runtime/control.sock";
async fn get(sock: &str, host: &str, path: &str, code: u16) -> Vec<u8> {
    let mut conn = UnixStream::connect(sock).await.unwrap();
    conn.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await
    .unwrap();
    let mut data = Vec::new();
    conn.read_to_end(&mut data).await.unwrap();
    let end = data.windows(4).position(|b| b == b"\r\n\r\n").unwrap();
    let headers = String::from_utf8_lossy(&data[..end]);
    assert!(
        headers.starts_with(&format!("HTTP/1.1 {code} ")),
        "{path}: {headers}"
    );
    assert!(headers.contains("cache-control: no-store"));
    data.split_off(end + 4)
}
async fn wait_for(stream: &Broadcast, status: &str) {
    timeout(Duration::from_secs(20), async {
        while stream.status().0 != status {
            sleep(Duration::from_millis(30)).await
        }
    })
    .await
    .unwrap_or_else(|_| panic!("wanted {status}, got {:?}", stream.status()));
}
async fn exercise() {
    let (stream, channels) = start("mock.invalid".into()).await.unwrap();
    assert_eq!(channels, ["FOX", "ABC", "NBC"]);
    let (tx, rx) = watch::channel((Value::Null, Value::Null));
    let (cmd, _) = mpsc::channel(1);
    serve(stream.clone(), rx.clone(), cmd.clone())
        .await
        .unwrap();
    assert!(
        serve(stream.clone(), rx, cmd).await.is_err(),
        "duplicate edge startup must not replace live sockets"
    );
    for (sock, mode) in [(WATCH, 0o666), (LOCAL, 0o600)] {
        assert_eq!(
            fs::metadata(sock).unwrap().permissions().mode() & 0o777,
            mode
        );
    }
    let host = "jsrtv.org";
    get(WATCH, host, "/api/live", 503).await;
    tx.send((json!({"manual":false}), json!({"manual":"SECRET"})))
        .unwrap();
    for path in [
        "/",
        "/about/",
        "/schedule/",
        "/style.css",
        "/watch.js",
        "/schedule.js",
        "/mark.svg",
        "/austin.svg",
        "/hls.min.js",
    ] {
        assert!(!get(WATCH, host, path, 200).await.is_empty());
    }
    for path in [
        "/control/",
        "/control/panel.js",
        "/api/control",
        "/stream/%2e%2e/",
        "/.runtime/schedule.json",
    ] {
        assert!(get(WATCH, host, path, 404).await.is_empty());
    }
    get(WATCH, "watch.test:8080", "/api/live", 200).await;
    get(WATCH, "localhost:8787", "/api/live", 403).await;
    get(LOCAL, host, "/api/control", 403).await;
    get(LOCAL, "127.0.0.1:8787", "/api/control", 200).await;
    assert!(!std::path::Path::new("calls").exists());
    stream.tune("ABC");
    wait_for(&stream, "ready").await;
    let version = stream.status().1;
    stream.tune("ABC");
    let data: Value = serde_json::from_slice(&get(WATCH, host, "/api/live", 200).await).unwrap();
    assert_eq!(
        data,
        json!({"status":"ready","manual":false,"version":version.parse::<u64>().unwrap()})
    );
    let path = format!("/stream/live.m3u8?v={version}");
    let list = String::from_utf8(get(WATCH, host, &path, 200).await).unwrap();
    assert!(list.contains("#EXT-X-PROGRAM-DATE-TIME:"));
    let files: Vec<_> = list.lines().filter(|s| s.ends_with(".ts")).collect();
    assert!(files.len() >= 3);
    for name in &files {
        let data = get(WATCH, host, &format!("/stream/{name}"), 200).await;
        assert_eq!(data.len() % 188, 0);
        assert!(data.chunks(188).all(|pkt| pkt[0] == 0x47));
    }
    let file = files[0];
    let segment = get(WATCH, host, &format!("/stream/{file}"), 200).await;
    assert_eq!(segment[0], 0x47);
    stream.tune("FOX");
    wait_for(&stream, "busy").await;
    get(WATCH, host, &path, 200).await;
    get(WATCH, host, "/stream/live.m3u8", 404).await;
    assert_eq!(
        get(WATCH, host, &format!("/stream/{file}"), 200).await,
        segment
    );
    stream.tune("NBC");
    wait_for(&stream, "offline").await;
    timeout(Duration::from_secs(8), async {
        while fs::read_to_string("calls").unwrap().lines().count() < 4 {
            sleep(Duration::from_millis(100)).await
        }
    })
    .await
    .unwrap();
    stream.close().await;
    assert!(!std::path::Path::new(WATCH).exists() && !std::path::Path::new(LOCAL).exists());
    assert_eq!(fs::read_to_string("calls").unwrap(), "ABC\nFOX\nNBC\nNBC\n");
}
