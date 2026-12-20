use crate::stream::{valid_file, Broadcast, Shared};
use anyhow::{ensure, Context, Result};
use axum::{
    body::{to_bytes, Body, Bytes},
    extract::{ConnectInfo, State},
    http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode},
    response::{IntoResponse, Response},
    Json, Router,
};
use if_addrs::IfAddr;
use serde_json::Value;
use std::{
    collections::HashMap,
    env, fs,
    net::{Ipv4Addr, SocketAddr},
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    sync::Arc,
};
use tokio::{
    net::{TcpListener, UnixListener},
    sync::{mpsc, oneshot, watch},
};

type Views = watch::Receiver<(Value, Value)>;
type Commands = mpsc::Sender<(String, oneshot::Sender<bool>)>;
type Files = HashMap<&'static str, (&'static str, Bytes)>;
const CSP: &str = "default-src 'self'; media-src 'self' blob:; img-src 'self' blob: data:; worker-src 'self' blob:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";
fn load_files() -> Result<Files> {
    let mut files = Files::new();
    for (path, file) in [
        ("/", "site/index.html"),
        ("/about/", "site/about/index.html"),
        ("/schedule/", "site/schedule/index.html"),
        ("/style.css", "site/style.css"),
        ("/mark.svg", "site/mark.svg"),
        ("/austin.svg", "site/austin.svg"),
        ("/watch.js", "site/watch.js"),
        ("/schedule.js", "site/schedule.js"),
        ("/hls.min.js", "vendor/hls.min.js"),
        ("/control/", "server/control/index.html"),
        ("/control/panel.js", "server/control/panel.js"),
    ] {
        let mime = match file.rsplit('.').next().unwrap() {
            "svg" => "image/svg+xml",
            "html" => "text/html; charset=utf-8",
            "js" => "text/javascript; charset=utf-8",
            "css" => "text/css; charset=utf-8",
            _ => unreachable!(),
        };
        files.insert(
            path,
            (
                mime,
                Bytes::from(fs::read(file).with_context(|| format!("Reading {file}"))?),
            ),
        );
    }
    Ok(files)
}

#[derive(Clone)]
struct Web {
    stream: Shared,
    view: Views,
    commands: Commands,
    files: Arc<Files>,
}
#[derive(Clone)]
enum Access {
    Local(u16),
    Edge(Option<String>),
    Lan(String, u32, u32), // host:port, network, mask
}
impl Access {
    fn allowed(&self, host: &str, peer: Option<SocketAddr>) -> bool {
        match self {
            Self::Local(port) => {
                host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}")
            }
            Self::Edge(alias) => host == "jsrtv.org" || alias.as_deref() == Some(host),
            Self::Lan(expected, network, mask) => {
                host == expected
                    && matches!(peer,Some(SocketAddr::V4(addr)) if u32::from(*addr.ip()) & mask == *network)
            }
        }
    }
}
fn subnet(address: &str) -> Result<(Ipv4Addr, u32, u32)> {
    let message = "JSRTV_LAN must be this computer’s private IPv4 address";
    let ip = address.parse::<Ipv4Addr>().context(message)?;
    ensure!(ip.is_private(), message);
    for interface in if_addrs::get_if_addrs()? {
        if let IfAddr::V4(v4) = interface.addr {
            if v4.ip == ip {
                let mask = u32::from(v4.netmask);
                ensure!(
                    mask != 0 && mask.leading_ones() == mask.count_ones(),
                    message
                );
                return Ok((ip, u32::from(ip) & mask, mask));
            }
        }
    }
    anyhow::bail!(message)
}
fn router(mut web: Web, access: Access) -> Router {
    if !matches!(access, Access::Local(_)) {
        Arc::make_mut(&mut web.files).retain(|path, _| !path.starts_with("/control/"));
    }
    Router::new().fallback(handle).with_state((web, access))
}
async fn handle(State((web, access)): State<(Web, Access)>, req: Request<Body>) -> Response {
    let mut response = dispatch(&web, &access, req)
        .await
        .unwrap_or_else(IntoResponse::into_response);
    for (key, value) in [
        ("cache-control", "no-store"),
        ("x-content-type-options", "nosniff"),
        ("cross-origin-resource-policy", "same-origin"),
        ("referrer-policy", "no-referrer"),
        ("content-security-policy", CSP),
    ] {
        response
            .headers_mut()
            .insert(key, HeaderValue::from_static(value));
    }
    response
}
fn single<'a>(h: &'a HeaderMap, key: &str) -> Result<Option<&'a str>, StatusCode> {
    let mut values = h.get_all(key).iter();
    let first = values.next();
    if values.next().is_some() {
        return Err(StatusCode::FORBIDDEN);
    }
    first
        .map(|v| v.to_str().map_err(|_| StatusCode::FORBIDDEN))
        .transpose()
}
async fn dispatch(web: &Web, access: &Access, req: Request<Body>) -> Result<Response, StatusCode> {
    let h = req.headers();
    let host = single(h, "host")?.ok_or(StatusCode::FORBIDDEN)?;
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|p| p.0);
    if !access.allowed(host, peer) {
        return Err(StatusCode::FORBIDDEN);
    }
    let origin = single(h, "origin")?;
    let scheme = if matches!(access, Access::Edge(_)) && host == "jsrtv.org" {
        "https"
    } else {
        "http"
    };
    if origin.is_some_and(|o| !o.is_empty() && o != format!("{scheme}://{host}")) {
        return Err(StatusCode::FORBIDDEN);
    }
    let path = req.uri().path();
    let control = matches!(access, Access::Local(_)) && path == "/api/control";
    if path.starts_with("/api/") && web.view.borrow().0.is_null() {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    if control && req.method() == Method::POST {
        if origin.is_none_or(str::is_empty)
            || single(h, "content-type")? != Some("application/json")
            || single(h, "x-jsrtv")? != Some("confirm")
        {
            return Err(StatusCode::FORBIDDEN);
        }
        let data = to_bytes(req.into_body(), 256)
            .await
            .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
        let body: Value = serde_json::from_slice(&data).map_err(|_| StatusCode::BAD_REQUEST)?;
        let network = body["network"].as_str().ok_or(StatusCode::BAD_REQUEST)?;
        let (tx, rx) = oneshot::channel();
        web.commands
            .send((network.to_owned(), tx))
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        return match rx.await {
            Ok(true) => Ok(StatusCode::NO_CONTENT.into_response()),
            Ok(false) => Err(StatusCode::BAD_REQUEST),
            Err(_) => Err(StatusCode::SERVICE_UNAVAILABLE),
        };
    }
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    if path == "/api/live" || control {
        let mut value = {
            let pair = web.view.borrow();
            if control {
                pair.1.clone()
            } else {
                pair.0.clone()
            }
        };
        if !value.is_object() {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        let (status, version) = web.stream.lock().unwrap().status();
        value["status"] = Value::String(status);
        value["version"] = version.parse::<u64>().ok().into();
        return Ok(Json(value).into_response());
    }
    let redirect = format!("{path}/");
    if web.files.contains_key(redirect.as_str()) {
        return Ok((StatusCode::FOUND, [(header::LOCATION, redirect)]).into_response());
    }
    let (mime, bytes) = if let Some(file) = path.strip_prefix("/stream/").filter(|f| valid_file(f))
    {
        let version = form_urlencoded::parse(req.uri().query().unwrap_or_default().as_bytes())
            .find(|(k, _)| k == "v")
            .map(|(_, v)| v);
        let bytes = web
            .stream
            .lock()
            .unwrap()
            .read(file, version.as_deref())
            .ok_or(StatusCode::NOT_FOUND)?;
        (
            if file.ends_with(".ts") {
                "video/mp2t"
            } else {
                "application/vnd.apple.mpegurl"
            },
            bytes,
        )
    } else {
        web.files.get(path).cloned().ok_or(StatusCode::NOT_FOUND)?
    };
    Ok(([(header::CONTENT_TYPE, mime)], bytes).into_response())
}

// Unlink our socket on shutdown (or if binding the other endpoint fails),
// but never remove a newer process's replacement.
struct SocketFile {
    path: &'static str,
    inode: u64,
    device: u64,
}
impl Drop for SocketFile {
    fn drop(&mut self) {
        if let Ok(meta) = fs::symlink_metadata(self.path) {
            if meta.ino() == self.inode && meta.dev() == self.device && meta.file_type().is_socket()
            {
                let _ = fs::remove_file(self.path);
            }
        }
    }
}
fn socket(path: &'static str, mode: u32) -> Result<(UnixListener, SocketFile)> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        ensure!(
            meta.file_type().is_socket(),
            "Refusing to replace non-socket {path}"
        );
        match std::os::unix::net::UnixStream::connect(path) {
            Ok(_) => anyhow::bail!("Socket already in use: {path}"),
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => fs::remove_file(path)?,
            Err(e) => return Err(e.into()),
        }
    }
    let listener = UnixListener::bind(path)?;
    let meta = fs::symlink_metadata(path)?;
    let guard = SocketFile {
        path,
        inode: meta.ino(),
        device: meta.dev(),
    };
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok((listener, guard))
}
fn var(key: &str) -> Option<String> {
    env::var(key).ok().filter(|s| !s.is_empty())
}
/// Reserve all endpoints before returning; the caller can now safely tune.
pub async fn serve(stream: Broadcast, view: Views, commands: Commands) -> Result<()> {
    let lan = var("JSRTV_LAN").as_deref().map(subnet).transpose()?;
    let web = Web {
        stream: stream.shared.clone(),
        view,
        commands,
        files: Arc::new(load_files()?),
    };
    if var("JSRTV_EDGE").as_deref() == Some("1") {
        // Lock both bind mounts before probing stale sockets, including concurrent starts.
        let locks = Arc::new([fs::File::open(".runtime")?, fs::File::open("run")?]);
        for directory in locks.iter() {
            directory.try_lock()?;
        }
        let local = socket(".runtime/control.sock", 0o600)?;
        let watch = socket("run/watch.sock", 0o666)?;
        let mut servers = stream.servers.lock().unwrap();
        for ((listener, guard), access) in [
            (local, Access::Local(8787)),
            (watch, Access::Edge(var("JSRTV_VIEWER_ALIAS"))),
        ] {
            let app = router(web.clone(), access);
            let instance = locks.clone();
            servers.push(tokio::spawn(async move {
                let _guard = (guard, instance);
                if let Err(e) = axum::serve(listener, app).await {
                    eprintln!("Unix listener: {e}");
                }
            }));
        }
    } else {
        let port = var("PORT").as_deref().unwrap_or("8787").parse::<u16>()?;
        let local = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
        let port = local.local_addr()?.port();
        let mut listeners = vec![(local, Access::Local(port))];
        if let Some((ip, network, mask)) = lan {
            let listener = TcpListener::bind((ip, port)).await?;
            listeners.push((listener, Access::Lan(format!("{ip}:{port}"), network, mask)));
        }
        let mut servers = stream.servers.lock().unwrap();
        for (listener, access) in listeners {
            let app =
                router(web.clone(), access).into_make_service_with_connect_info::<SocketAddr>();
            servers.push(tokio::spawn(async move {
                if let Err(e) = axum::serve(listener, app).await {
                    eprintln!("TCP listener: {e}");
                }
            }));
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use serde_json::json;
    use tower::ServiceExt;

    #[tokio::test]
    async fn operator_requires_same_origin_confirmation_and_reply() {
        let (_tx, view) = watch::channel((json!({}), json!({"manual":"SECRET"})));
        let (commands, mut rx) = mpsc::channel(1);
        let app = router(
            Web {
                stream: Shared::default(),
                view,
                commands,
                files: Default::default(),
            },
            Access::Local(9090),
        );
        let post = |origin: &str, mime: &str, confirm: &str, body: &str| {
            app.clone().oneshot(
                Request::post("/api/control")
                    .header("host", "localhost:9090")
                    .header("origin", origin)
                    .header("content-type", mime)
                    .header("x-jsrtv", confirm)
                    .body(Body::from(body.to_owned()))
                    .unwrap(),
            )
        };
        let good = "http://localhost:9090";
        let mime = "application/json";
        let body = r#"{"network":"NBC"}"#;
        for (origin, ct, x) in [
            ("", mime, "confirm"),
            ("https://other", mime, "confirm"),
            (good, "text/plain", "confirm"),
            (good, mime, ""),
        ] {
            assert_eq!(post(origin, ct, x, body).await.unwrap().status(), 403);
        }
        assert_eq!(
            post(good, mime, "confirm", &"x".repeat(257))
                .await
                .unwrap()
                .status(),
            413
        );
        assert_eq!(
            post(good, mime, "confirm", "{}").await.unwrap().status(),
            400
        );
        assert!(rx.try_recv().is_err());
        for (ok, code) in [(true, 204), (false, 400)] {
            let reply = async {
                let (name, result) = rx.recv().await.unwrap();
                assert_eq!(name, "NBC");
                result.send(ok).unwrap();
            };
            let (res, _) = tokio::join!(post(good, mime, "confirm", body), reply);
            assert_eq!(res.unwrap().status(), code);
        }
    }
    #[tokio::test]
    async fn viewer_policy() {
        let (_tx, view) = watch::channel((json!({}), json!({"manual":"SECRET"})));
        let (commands, _) = mpsc::channel(1);
        let app = router(
            Web {
                stream: Shared::default(),
                view,
                commands,
                files: Default::default(),
            },
            Access::Edge(None),
        );
        for (method, path, origin, code) in [
            ("POST", "/api/control", "https://jsrtv.org", 405),
            ("GET", "/api/live", "http://jsrtv.org", 403),
            ("GET", "/api/live", "https://jsrtv.org", 200),
            ("HEAD", "/api/live", "https://jsrtv.org", 200),
        ] {
            let res = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .header("host", "jsrtv.org")
                        .header("origin", origin)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), code);
            for name in [
                "cache-control",
                "x-content-type-options",
                "cross-origin-resource-policy",
                "referrer-policy",
                "content-security-policy",
            ] {
                assert!(res.headers().contains_key(name));
            }
            let bytes = to_bytes(res.into_body(), 4096).await.unwrap();
            if code == 200 && method == "GET" {
                assert_eq!(
                    serde_json::from_slice::<Value>(&bytes).unwrap(),
                    json!({"status":"starting","version":null})
                );
            } else {
                assert!(bytes.is_empty());
            }
        }
    }
    #[test]
    fn lan_only() {
        for ip in ["0.0.0.0", "::", "127.0.0.1", "8.8.8.8"] {
            assert!(subnet(ip).is_err());
        }
        let lan = Access::Lan(
            "192.168.1.2:8787".into(),
            u32::from_be_bytes([192, 168, 1, 0]),
            0xffffff00,
        );
        assert!(lan.allowed(
            "192.168.1.2:8787",
            Some("192.168.1.42:3000".parse().unwrap())
        ));
        assert!(!lan.allowed(
            "192.168.1.2:8787",
            Some("192.168.2.42:3000".parse().unwrap())
        ));
    }
}
