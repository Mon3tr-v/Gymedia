use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ws::{Message as AxMessage, WebSocketUpgrade};
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::Response;
use axum::routing::{any, get};
use axum::Router;
use futures::{SinkExt, StreamExt};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;
use tokio::sync::RwLock;

use crate::settings::{self, StrmSettings};
use crate::state::AppState;
use crate::strm;

#[derive(Clone)]
pub struct ProxyState {
    pub app: AppState,
    settings_cache: Arc<RwLock<Option<(Instant, StrmSettings)>>>,
    target_cache: Arc<RwLock<HashMap<i64, (Instant, Option<PlayTarget>)>>>,
    http: reqwest::Client,
}

#[derive(Clone, Debug)]
pub struct PlayTarget {
    pub file_id: String,
    #[allow(dead_code)]
    pub size: i64,
}

impl ProxyState {
    pub fn new(app: AppState) -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .no_proxy()
            .http1_only()
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            app,
            settings_cache: Arc::new(RwLock::new(None)),
            target_cache: Arc::new(RwLock::new(HashMap::new())),
            http,
        }
    }

    async fn load_cfg(&self) -> Option<StrmSettings> {
        {
            let guard = self.settings_cache.read().await;
            if let Some((at, s)) = guard.as_ref() {
                if at.elapsed() < Duration::from_secs(3) {
                    return Some(s.clone());
                }
            }
        }
        let s = settings::load_strm(&self.app.pool, &self.app.crypto_key).await.ok()?;
        *self.settings_cache.write().await = Some((Instant::now(), s.clone()));
        Some(s)
    }
}

pub async fn serve(state: ProxyState, bind: &str) -> anyhow::Result<()> {
    let app = Router::new()
        .route("/embywebsocket", get(ws_handler))
        .route("/emby/embywebsocket", get(ws_handler))
        .fallback(any(proxy_http))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!("emby reverse proxy listening on {bind}");
    axum::serve(listener, app).await?;
    Ok(())
}

// ---------- WebSocket ----------

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(st): State<ProxyState>,
    uri: axum::http::Uri,
) -> Response {
    let Some(cfg) = st.load_cfg().await else {
        return text_response(StatusCode::INTERNAL_SERVER_ERROR, "failed to load settings");
    };
    if cfg.emby_url.trim().is_empty() {
        return text_response(StatusCode::SERVICE_UNAVAILABLE, "emby upstream not configured");
    }
    let pq = uri
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/embywebsocket");
    let Some(ws_url) = build_ws_url(&cfg.emby_url, pq) else {
        return text_response(StatusCode::BAD_REQUEST, "invalid emby url");
    };
    match tokio_tungstenite::connect_async(ws_url.as_str()).await {
        Ok((upstream, _)) => ws.on_upgrade(move |client| bridge_ws(client, upstream)),
        Err(e) => {
            tracing::warn!("emby ws connect failed: {e}");
            text_response(StatusCode::BAD_GATEWAY, "cannot connect emby websocket")
        }
    }
}

fn build_ws_url(emby_url: &str, path_and_query: &str) -> Option<String> {
    let mut url = reqwest::Url::parse(emby_url.trim()).ok()?;
    let scheme = match url.scheme() {
        "http" => "ws",
        "https" => "wss",
        _ => return None,
    };
    url.set_scheme(scheme).ok()?;
    let (path, query) = match path_and_query.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path_and_query, None),
    };
    url.set_path(path);
    url.set_query(query);
    Some(url.to_string())
}

async fn bridge_ws(
    client: axum::extract::ws::WebSocket,
    upstream: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
) {
    let (mut c_tx, mut c_rx) = client.split();
    let (mut u_tx, mut u_rx) = upstream.split();

    let c2u = async {
        while let Some(Ok(msg)) = c_rx.next().await {
            match msg {
                AxMessage::Text(t) => {
                    if u_tx
                        .send(tokio_tungstenite::tungstenite::Message::Text(t.to_string().into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                AxMessage::Binary(b) => {
                    if u_tx
                        .send(tokio_tungstenite::tungstenite::Message::Binary(b.to_vec().into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                AxMessage::Ping(p) => {
                    let _ = u_tx
                        .send(tokio_tungstenite::tungstenite::Message::Ping(p.to_vec().into()))
                        .await;
                }
                AxMessage::Pong(p) => {
                    let _ = u_tx
                        .send(tokio_tungstenite::tungstenite::Message::Pong(p.to_vec().into()))
                        .await;
                }
                AxMessage::Close(_) => {
                    let _ = u_tx
                        .send(tokio_tungstenite::tungstenite::Message::Close(None))
                        .await;
                    break;
                }
            }
        }
    };

    let u2c = async {
        while let Some(Ok(msg)) = u_rx.next().await {
            match msg {
                tokio_tungstenite::tungstenite::Message::Text(t) => {
                    if c_tx.send(AxMessage::Text(t.to_string().into())).await.is_err() {
                        break;
                    }
                }
                tokio_tungstenite::tungstenite::Message::Binary(b) => {
                    if c_tx.send(AxMessage::Binary(b.to_vec().into())).await.is_err() {
                        break;
                    }
                }
                tokio_tungstenite::tungstenite::Message::Ping(p) => {
                    let _ = c_tx.send(AxMessage::Ping(p.to_vec().into())).await;
                }
                tokio_tungstenite::tungstenite::Message::Pong(p) => {
                    let _ = c_tx.send(AxMessage::Pong(p.to_vec().into())).await;
                }
                tokio_tungstenite::tungstenite::Message::Close(_) => {
                    let _ = c_tx.send(AxMessage::Close(None)).await;
                    break;
                }
                _ => {}
            }
        }
    };

    tokio::select! {
        _ = c2u => {},
        _ = u2c => {},
    }
}

// ---------- HTTP proxy ----------

static MEDIA_PATH_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)^/(?:emby/)?(?:videos|items)/(\d+)/(stream|original|download)(?:\.([a-z0-9]+))?$").unwrap()
});

async fn proxy_http(State(st): State<ProxyState>, req: Request) -> Response {
    let Some(cfg) = st.load_cfg().await else {
        return text_response(StatusCode::INTERNAL_SERVER_ERROR, "failed to load settings");
    };
    if cfg.emby_url.trim().is_empty() {
        return text_response(StatusCode::SERVICE_UNAVAILABLE, "emby upstream not configured");
    }

    let method = req.method().clone();
    let uri = req.uri().clone();
    let headers = req.headers().clone();

    // 播放网关：STRM 内的 /playgy 地址经 API 响应改写为本反代地址后，由这里校验签名并 302 到网盘直链。
    if (method == Method::GET || method == Method::HEAD) && uri.path().starts_with("/playgy/") {
        let sig = query_param(uri.query().unwrap_or(""), "sig").unwrap_or_default();
        if let Some((file_id, size)) = strm::parse_playgy_path(uri.path()) {
            return strm::playgy_response(&st.app, &file_id, size, &sig).await;
        }
        return text_response(StatusCode::FORBIDDEN, "invalid playgy url");
    }

    // Direct media request for our STRM files → 302 to cloud CDN (or relay for browser clients).
    if (method == Method::GET || method == Method::HEAD) && is_direct_media_request(uri.path(), uri.query().unwrap_or("")) {
        if let Some(item_id) = extract_item_id(uri.path()) {
            let fallback_key = client_api_key(uri.query(), &headers);
            if let Some(target) = resolve_target(&st, &cfg, item_id, fallback_key.as_deref()).await {
                let is_browser = headers
                    .get(header::USER_AGENT)
                    .and_then(|v| v.to_str().ok())
                    .map(is_browser_ua)
                    .unwrap_or(false);
                if is_browser {
                    tracing::info!("emby proxy: relay stream item {item_id} (browser)");
                    return relay_media(&st, &target, &headers).await;
                }
                tracing::info!("emby proxy: 302 direct stream item {item_id}");
                return redirect_media(&st, &target).await;
            }
            tracing::debug!("emby proxy: no play target for item {item_id}, forwarding");
        }
    }

    forward_http(&st, &cfg, req, method, uri, headers).await
}

fn is_direct_media_request(path: &str, query: &str) -> bool {
    let lower_path = path.to_lowercase();
    if !MEDIA_PATH_RE.is_match(path) {
        return false;
    }
    let query_lower = query.to_lowercase();
    if query_lower.contains("transcodingprotocol") || query_lower.contains("transcodereasons") {
        return false;
    }
    if let Some(caps) = MEDIA_PATH_RE.captures(path) {
        let kind = caps.get(2).map(|m| m.as_str().to_lowercase()).unwrap_or_default();
        if let Some(ext) = caps.get(3) {
            let ext = ext.as_str().to_lowercase();
            if ext == "m3u8"
                || matches!(ext.as_str(), "srt" | "ass" | "ssa" | "vtt" | "sub" | "idx" | "sup" | "ttml" | "dfxp")
            {
                return false;
            }
        }
        if kind == "original" || kind == "download" {
            return true;
        }
    }
    // Emby direct stream URLs normally include Static=true; transcoding requests do not.
    query_lower.contains("static=true") || lower_path.contains("/original") || lower_path.contains("/download")
}

fn extract_item_id(path: &str) -> Option<i64> {
    MEDIA_PATH_RE.captures(path)?.get(1)?.as_str().parse::<i64>().ok()
}

fn client_api_key(query: Option<&str>, headers: &HeaderMap) -> Option<String> {
    for name in ["x-emby-token", "x-mediabrowser-token"] {
        if let Some(v) = headers.get(name).and_then(|v| v.to_str().ok()) {
            if !v.trim().is_empty() {
                return Some(v.trim().to_string());
            }
        }
    }
    if let Some(q) = query {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k.eq_ignore_ascii_case("api_key") && !v.trim().is_empty() {
                    return Some(urlencoding::decode(v).map(|s| s.to_string()).unwrap_or_else(|_| v.to_string()));
                }
            }
        }
    }
    None
}

fn is_browser_ua(ua: &str) -> bool {
    let l = ua.to_lowercase();
    l.contains("mozilla")
        && (l.contains("chrome") || l.contains("safari") || l.contains("firefox") || l.contains("edg") || l.contains("applewebkit"))
}

async fn resolve_target(
    st: &ProxyState,
    cfg: &StrmSettings,
    item_id: i64,
    fallback_key: Option<&str>,
) -> Option<PlayTarget> {
    {
        let guard = st.target_cache.read().await;
        if let Some((at, cached)) = guard.get(&item_id) {
            let ttl = if cached.is_some() {
                Duration::from_secs(600)
            } else {
                Duration::from_secs(30)
            };
            if at.elapsed() < ttl {
                return cached.clone();
            }
        }
    }
    let found = lookup_target(st, cfg, item_id, fallback_key).await;
    st.target_cache
        .write()
        .await
        .insert(item_id, (Instant::now(), found.clone()));
    found
}

async fn lookup_target(
    st: &ProxyState,
    cfg: &StrmSettings,
    item_id: i64,
    fallback_key: Option<&str>,
) -> Option<PlayTarget> {
    let api_key = if !cfg.emby_api_key.trim().is_empty() {
        cfg.emby_api_key.trim().to_string()
    } else {
        fallback_key?.to_string()
    };
    let base = cfg.emby_url.trim_end_matches('/');
    let key = urlencoding::encode(&api_key);
    let mut item_json: Option<Value> = None;
    // Emby 4.10 removed `GET /Items/{id}` (404). `GET /Items?Ids=` works on both old and new versions;
    // the singular endpoint is kept as a fallback for older servers.
    let lookup_urls = [
        format!("{base}/Items?Ids={item_id}&Fields=Path,MediaSources&api_key={key}"),
        format!("{base}/Items/{item_id}?Fields=Path,MediaSources&api_key={key}"),
    ];
    for url in lookup_urls {
        if let Ok(resp) = st.http.get(&url).send().await {
            if resp.status().is_success() {
                if let Ok(v) = resp.json::<Value>().await {
                    let item = if v.get("Items").is_some() {
                        v.get("Items").and_then(Value::as_array).and_then(|a| a.first().cloned())
                    } else if v.get("Id").is_some() {
                        Some(v)
                    } else {
                        None
                    };
                    if let Some(item) = item {
                        item_json = Some(item);
                        break;
                    }
                }
            }
        }
    }
    let Some(v) = item_json else {
        tracing::debug!("emby proxy: item {item_id} lookup returned no item");
        return None;
    };
    let mut candidates: Vec<String> = Vec::new();
    if let Some(s) = v.get("Path").and_then(Value::as_str) {
        candidates.push(s.to_string());
    }
    if let Some(ms) = v.get("MediaSources").and_then(Value::as_array) {
        for m in ms {
            for field in ["Path", "DirectStreamUrl"] {
                if let Some(s) = m.get(field).and_then(Value::as_str) {
                    candidates.push(s.to_string());
                }
            }
        }
    }
    for cand in candidates {
        if let Some((file_id, size)) = strm::parse_play_target_from_str(&cand) {
            return Some(PlayTarget { file_id, size });
        }
        if cand.to_lowercase().ends_with(".strm") {
            if let Some(t) = read_strm_target(cfg, &cand).await {
                return Some(t);
            }
        }
    }
    None
}

async fn read_strm_target(cfg: &StrmSettings, emby_path: &str) -> Option<PlayTarget> {
    let data_dir_local = cfg.data_dir.trim().trim_end_matches('/');
    let emby_data = cfg.emby_data_dir.trim().trim_end_matches('/');
    // Emby on Windows reports `D:\...\data\strm\...`; normalise separators before mapping.
    let normalized = emby_path.replace('\\', "/");
    let local_root = format!("{data_dir_local}/strm/");
    let rel = if !emby_data.is_empty() {
        let prefix = format!("{emby_data}/strm/");
        normalized.strip_prefix(&prefix).map(|s| s.to_string())
    } else {
        None
    }
    .or_else(|| normalized.strip_prefix(&local_root).map(|s| s.to_string()))
    .or_else(|| {
        // Last resort: map anything under a `strm` directory to the configured local STRM root.
        normalized.find("/strm/").map(|idx| normalized[idx + "/strm/".len()..].to_string())
    })?;
    let local_path = format!("{local_root}{rel}");
    let content = tokio::fs::read_to_string(&local_path).await.ok()?;
    let (file_id, size) = strm::parse_play_target_from_str(content.trim())?;
    Some(PlayTarget { file_id, size })
}

async fn redirect_media(st: &ProxyState, target: &PlayTarget) -> Response {
    match st.app.guangya.download_url(&target.file_id).await {
        Ok(url) => match HeaderValue::from_str(&url) {
            Ok(loc) => Response::builder()
                .status(StatusCode::FOUND)
                .header(header::LOCATION, loc)
                .header(header::CACHE_CONTROL, "no-store")
                .header(header::CONTENT_LENGTH, "0")
                .body(Body::empty())
                .unwrap_or_else(|_| text_response(StatusCode::INTERNAL_SERVER_ERROR, "redirect failed")),
            Err(_) => text_response(StatusCode::BAD_GATEWAY, "invalid direct url"),
        },
        Err(e) => {
            tracing::warn!("emby proxy: direct url failed for {}: {e}", target.file_id);
            text_response(StatusCode::BAD_GATEWAY, "failed to resolve direct url")
        }
    }
}

async fn relay_media(st: &ProxyState, target: &PlayTarget, req_headers: &HeaderMap) -> Response {
    let url = match st.app.guangya.download_url(&target.file_id).await {
        Ok(u) => u,
        Err(e) => {
            tracing::warn!("emby proxy relay: direct url failed: {e}");
            return text_response(StatusCode::BAD_GATEWAY, "failed to resolve direct url");
        }
    };
    let mut rb = st.app.guangya.download_client().get(&url);
    if let Some(range) = req_headers.get(header::RANGE) {
        rb = rb.header(header::RANGE, range.clone());
    }
    if let Some(ua) = req_headers.get(header::USER_AGENT) {
        rb = rb.header(header::USER_AGENT, ua.clone());
    }
    let resp = match rb.send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("emby proxy relay fetch failed: {e}");
            return text_response(StatusCode::BAD_GATEWAY, "upstream fetch failed");
        }
    };
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut out_headers = HeaderMap::new();
    for name in [
        header::CONTENT_TYPE,
        header::CONTENT_LENGTH,
        header::CONTENT_RANGE,
        header::ACCEPT_RANGES,
        header::LAST_MODIFIED,
        header::ETAG,
    ] {
        if let Some(v) = resp.headers().get(&name) {
            out_headers.insert(name, v.clone());
        }
    }
    out_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let stream = resp.bytes_stream().map(|r| r.map_err(std::io::Error::other));
    let mut response = Response::builder()
        .status(status)
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| text_response(StatusCode::INTERNAL_SERVER_ERROR, "relay failed"));
    *response.headers_mut() = out_headers;
    response
}

/// 取查询参数原始值（返回 URL 解码后的字符串）。
fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k.eq_ignore_ascii_case(key) {
                return Some(
                    urlencoding::decode(v)
                        .map(|s| s.to_string())
                        .unwrap_or_else(|_| v.to_string()),
                );
            }
        }
    }
    None
}

/// 由客户端请求头推导反代对外访问基地址（经 nginx/FRP 时使用原始 Host 与 X-Forwarded-Proto）。
fn proxy_public_base(headers: &HeaderMap, uri: &axum::http::Uri) -> Option<String> {
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').next().unwrap_or("").trim().to_ascii_lowercase())
        .filter(|s| s == "http" || s == "https")
        .unwrap_or_else(|| "http".to_string());
    let host_raw = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').next().unwrap_or("").trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| uri.authority().map(|a| a.as_str().to_string()))?;
    if host_raw.is_empty()
        || host_raw
            .chars()
            .any(|c| c.is_whitespace() || c == '"' || c == '\'' || c == '\\')
    {
        return None;
    }
    Some(format!("{proto}://{host_raw}"))
}

/// Emby JSON 响应中的 `http(s)://<内网地址>/playgy/...` 绝对地址（来自 .strm 内容）。
static PLAYGY_ABS_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"https?://[^/"\s]+/playgy/"#).unwrap());

/// 把响应 JSON 中指向内网地址的 `/playgy/...` 改成当前反代的外部地址，
/// 这样 STRM 继续写内网地址（供 Emby 本机扫描/探测），远程客户端拿到的播放地址也能经反代访问。
fn rewrite_playgy_urls(text: &str, proxy_base: &str) -> (String, usize) {
    if !text.contains("/playgy/") {
        return (text.to_string(), 0);
    }
    let count = PLAYGY_ABS_RE.find_iter(text).count();
    if count == 0 {
        return (text.to_string(), 0);
    }
    let replacement = format!("{}/playgy/", proxy_base.trim_end_matches('/'));
    let replaced = PLAYGY_ABS_RE
        .replace_all(text, |_: &regex::Captures| replacement.clone())
        .into_owned();
    (replaced, count)
}

async fn forward_http(
    st: &ProxyState,
    cfg: &StrmSettings,
    req: Request,
    method: Method,
    uri: axum::http::Uri,
    headers: HeaderMap,
) -> Response {
    let proxy_base = proxy_public_base(&headers, &uri);
    let mut url = match reqwest::Url::parse(cfg.emby_url.trim()) {
        Ok(u) => u,
        Err(_) => return text_response(StatusCode::BAD_REQUEST, "invalid emby url"),
    };
    url.set_path(uri.path());
    url.set_query(uri.query());

    let mut fwd = HeaderMap::new();
    for (name, value) in headers.iter() {
        if is_hop_by_hop(name) || *name == header::HOST || *name == header::ACCEPT_ENCODING {
            continue;
        }
        fwd.append(name.clone(), value.clone());
    }
    // Preserve original Host so Emby generates absolute URLs pointing at the proxy address.
    if let Some(host) = headers.get(header::HOST) {
        fwd.insert(header::HOST, host.clone());
    }

    let body = req.into_body();
    let mut builder = st.http.request(method.clone(), url).headers(fwd);
    if method != Method::GET && method != Method::HEAD && method != Method::OPTIONS {
        let body_stream = body
            .into_data_stream()
            .map(|r| r.map_err(|e| std::io::Error::other(e.to_string())));
        builder = builder.body(reqwest::Body::wrap_stream(body_stream));
    }

    let resp = match builder.send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("emby proxy upstream error: {e}");
            return text_response(StatusCode::BAD_GATEWAY, "emby upstream error");
        }
    };
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let is_json = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.to_ascii_lowercase().contains("application/json"))
        .unwrap_or(false);
    let encoded = resp
        .headers()
        .get(header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .map(|v| !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("identity"))
        .unwrap_or(false);
    let buffer_json = is_json
        && !encoded
        && method != Method::HEAD
        && status != StatusCode::NO_CONTENT
        && status != StatusCode::NOT_MODIFIED;
    let mut out_headers = HeaderMap::new();
    for (name, value) in resp.headers().iter() {
        if is_hop_by_hop(name) || (buffer_json && *name == header::CONTENT_LENGTH) {
            continue;
        }
        out_headers.append(name.clone(), value.clone());
    }
    if buffer_json {
        let bytes = match resp.bytes().await {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!("emby proxy upstream body error: {e}");
                return text_response(StatusCode::BAD_GATEWAY, "emby upstream body error");
            }
        };
        let out_bytes = match (std::str::from_utf8(&bytes), proxy_base.as_deref()) {
            (Ok(text), Some(base)) => {
                let (rewritten, count) = rewrite_playgy_urls(text, base);
                if count > 0 {
                    tracing::debug!("emby proxy: rewrote {count} playgy url(s) to {base}");
                    rewritten.into_bytes()
                } else {
                    bytes.to_vec()
                }
            }
            _ => bytes.to_vec(),
        };
        if let Ok(v) = HeaderValue::from_str(&out_bytes.len().to_string()) {
            out_headers.insert(header::CONTENT_LENGTH, v);
        }
        let mut response = Response::builder()
            .status(status)
            .body(Body::from(out_bytes))
            .unwrap_or_else(|_| text_response(StatusCode::INTERNAL_SERVER_ERROR, "proxy error"));
        *response.headers_mut() = out_headers;
        return response;
    }
    let stream = resp.bytes_stream().map(|r| r.map_err(std::io::Error::other));
    let mut response = Response::builder()
        .status(status)
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| text_response(StatusCode::INTERNAL_SERVER_ERROR, "proxy error"));
    *response.headers_mut() = out_headers;
    response
}

fn is_hop_by_hop(name: &HeaderName) -> bool {
    matches!(
        name.as_str().to_lowercase().as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "proxy-connection"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
    )
}

fn text_response(status: StatusCode, msg: &str) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(msg.to_string()))
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrite_playgy_urls_replaces_internal_host_and_keeps_query() {
        let text = r#"{"MediaSources":[{"Path":"http://192.168.31.253:3000/playgy/123/456/a%20b.mkv?sig=abc","DirectStreamUrl":"/videos/8/original.mkv"}]}"#;
        let (out, count) = rewrite_playgy_urls(text, "http://47.109.76.198:17520");
        assert_eq!(count, 1);
        assert!(out.contains(r#""Path":"http://47.109.76.198:17520/playgy/123/456/a%20b.mkv?sig=abc""#));
        assert!(out.contains(r#""DirectStreamUrl":"/videos/8/original.mkv""#));
        assert!(!out.contains("192.168.31.253"));
    }

    #[test]
    fn rewrite_playgy_urls_handles_https_multiple_and_relative() {
        let text = r#"{"a":"https://old.example:8443/playgy/1/2/x.mkv?sig=1","b":"http://10.0.0.5/playgy/3/4/y.mkv?sig=2","c":"/playgy/5/6/z.mkv","d":"http://other/not-playgy/1"}"#;
        let (out, count) = rewrite_playgy_urls(text, "https://media.example.com/");
        assert_eq!(count, 2);
        assert!(out.contains(r#""a":"https://media.example.com/playgy/1/2/x.mkv?sig=1""#));
        assert!(out.contains(r#""b":"https://media.example.com/playgy/3/4/y.mkv?sig=2""#));
        assert!(out.contains(r#""c":"/playgy/5/6/z.mkv""#));
        assert!(out.contains(r#""d":"http://other/not-playgy/1""#));
    }

    #[test]
    fn rewrite_leaves_text_without_playgy_untouched() {
        let text = r#"{"hello":"world"}"#;
        let (out, count) = rewrite_playgy_urls(text, "http://proxy:8099");
        assert_eq!(count, 0);
        assert_eq!(out, text);
    }

    #[test]
    fn proxy_public_base_prefers_forwarded_headers() {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, HeaderValue::from_static("47.109.76.198:17520"));
        let uri: axum::http::Uri = "/Items?Ids=1".parse().unwrap();
        assert_eq!(
            proxy_public_base(&h, &uri).as_deref(),
            Some("http://47.109.76.198:17520")
        );
        h.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        h.insert("x-forwarded-host", HeaderValue::from_static("emby.example.com"));
        assert_eq!(
            proxy_public_base(&h, &uri).as_deref(),
            Some("https://emby.example.com")
        );
    }

    #[test]
    fn query_param_decodes_sig() {
        assert_eq!(
            query_param("DeviceId=x&sig=aa55bd&api_key=k", "sig").as_deref(),
            Some("aa55bd")
        );
        assert_eq!(query_param("x=1", "sig"), None);
    }
}
