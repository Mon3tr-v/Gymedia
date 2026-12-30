use std::collections::HashMap;
use std::path::PathBuf;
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
use sha2::{Digest, Sha256};
use tokio::sync::RwLock;

use crate::settings::{self, StrmSettings};
use crate::state::AppState;
use crate::strm;

const TARGET_CACHE_TTL_HIT: Duration = Duration::from_secs(600);
const TARGET_CACHE_TTL_MISS: Duration = Duration::from_secs(30);
const TARGET_CACHE_MAX: usize = 4096;

/// 条目解析缓存键：`(item_id, SHA-256(client_token) 指纹)`，不同 Token 互相隔离。
type TargetCacheKey = (i64, String);

#[derive(Clone)]
pub struct ProxyState {
    pub app: AppState,
    settings_cache: Arc<RwLock<Option<(Instant, StrmSettings)>>>,
    target_cache: Arc<RwLock<HashMap<TargetCacheKey, (Instant, Option<PlayTarget>)>>>,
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
        // 上游客户端：连接超时 + 读空闲超时（不限制活跃流式响应的总时长），避免上游卡死。
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(120))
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
        let s = settings::load_strm(&self.app.pool, &self.app.crypto_keys).await.ok()?;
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
    // 限制客户端 WebSocket 帧/消息大小，避免恶意大消息占用内存。
    let ws = ws
        .max_message_size(WS_MAX_MESSAGE_BYTES)
        .max_frame_size(WS_MAX_FRAME_BYTES);
    match tokio_tungstenite::connect_async(ws_url.as_str()).await {
        Ok((upstream, _)) => ws.on_upgrade(move |client| bridge_ws(client, upstream)),
        Err(e) => {
            tracing::warn!("emby ws connect failed: {e}");
            text_response(StatusCode::BAD_GATEWAY, "cannot connect emby websocket")
        }
    }
}

const WS_MAX_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
const WS_MAX_FRAME_BYTES: usize = 1024 * 1024;
const WS_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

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
        loop {
            let msg = match tokio::time::timeout(WS_IDLE_TIMEOUT, c_rx.next()).await {
                Ok(Some(Ok(msg))) => msg,
                _ => break,
            };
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
        loop {
            let msg = match tokio::time::timeout(WS_IDLE_TIMEOUT, u_rx.next()).await {
                Ok(Some(Ok(msg))) => msg,
                _ => break,
            };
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

    // 播放网关：STRM 内的 /playgy 地址经 API 响应改写为本反代地址后，由这里校验签名与 exp 并 302 到网盘直链。
    if (method == Method::GET || method == Method::HEAD) && uri.path().starts_with("/playgy/") {
        let query = uri.query().unwrap_or("");
        let sig = query_param(query, "sig").unwrap_or_default();
        let exp = query_param(query, "exp").and_then(|v| v.trim().parse::<i64>().ok());
        if let Some((file_id, size)) = strm::parse_playgy_path(uri.path()) {
            return strm::playgy_response(&st.app, &file_id, size, &sig, exp).await;
        }
        return text_response(StatusCode::FORBIDDEN, "invalid playgy url");
    }

    // Direct media request for our STRM files → 302 to cloud CDN (or relay for browser clients).
    // 只对携带调用方自己的 Emby Token、且用该 Token 能通过 Emby 查询到条目的请求做加速；
    // 不使用服务端配置的 embyApiKey 为无 Token 请求查条目，避免绕过 Emby 鉴权。
    // 无 Token / Token 无效或无权限时不拦截，原样透传 Emby（由 Emby 返回 401/403）。
    if (method == Method::GET || method == Method::HEAD) && is_direct_media_request(uri.path(), uri.query().unwrap_or("")) {
        if let Some(item_id) = extract_item_id(uri.path()) {
            if let Some(client_token) = client_api_key(uri.query(), &headers) {
                if let Some(target) = resolve_target(&st, &cfg, item_id, &client_token).await {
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
                tracing::debug!("emby proxy: no play target for item {item_id} with client token, forwarding");
            } else {
                tracing::debug!("emby proxy: direct media request for item {item_id} has no Emby token, forwarding");
            }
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

/// 提取调用方自己的 Emby Token：
/// 1) `X-Emby-Token` / `X-MediaBrowser-Token` 头；
/// 2) `X-Emby-Authorization` / `Authorization` 头的 `MediaBrowser ..., Token="..."`；
/// 3) query 的 `api_key`（Emby 客户端常用）或 `X-Emby-Token`。
fn client_api_key(query: Option<&str>, headers: &HeaderMap) -> Option<String> {
    // 仅使用调用方请求自带的 Emby Token；不读取配置中的服务端 embyApiKey 注入身份。
    for name in ["x-emby-token", "x-mediabrowser-token"] {
        if let Some(v) = headers.get(name).and_then(|v| v.to_str().ok()) {
            let token = v.trim();
            if !token.is_empty() {
                return Some(token.to_string());
            }
        }
    }
    for name in ["x-emby-authorization", header::AUTHORIZATION.as_str()] {
        if let Some(v) = headers.get(name).and_then(|v| v.to_str().ok()) {
            if let Some(token) = parse_authorization_token(v) {
                return Some(token);
            }
        }
    }
    if let Some(q) = query {
        for pair in q.split('&') {
            let Some((k, v)) = pair.split_once('=') else {
                continue;
            };
            if (k.eq_ignore_ascii_case("api_key") || k.eq_ignore_ascii_case("x-emby-token"))
                && !v.trim().is_empty()
            {
                let decoded = urlencoding::decode(v)
                    .map(|s| s.to_string())
                    .unwrap_or_else(|_| v.to_string());
                let token = decoded.trim();
                if !token.is_empty() {
                    return Some(token.to_string());
                }
            }
        }
    }
    None
}

/// 解析 Emby 的 `MediaBrowser Client="...", Device="...", Token="..."` 授权头。
fn parse_authorization_token(value: &str) -> Option<String> {
    for part in value.split(',') {
        let Some((key, val)) = part.split_once('=') else {
            continue;
        };
        // 容忍 `MediaBrowser Token="..."` 这种首个参数前带协议名前缀的写法。
        let key = key.split_whitespace().last().unwrap_or("");
        if key.eq_ignore_ascii_case("token") {
            let token = val.trim().trim_matches('"').trim();
            if !token.is_empty() {
                return Some(token.to_string());
            }
        }
    }
    None
}

fn token_fingerprint(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    let digest = hasher.finalize();
    hex::encode(&digest[..16])
}

fn target_cache_key(item_id: i64, token: &str) -> TargetCacheKey {
    (item_id, token_fingerprint(token))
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
    client_token: &str,
) -> Option<PlayTarget> {
    let key = target_cache_key(item_id, client_token);
    {
        let guard = st.target_cache.read().await;
        if let Some((at, cached)) = guard.get(&key) {
            let ttl = if cached.is_some() {
                TARGET_CACHE_TTL_HIT
            } else {
                TARGET_CACHE_TTL_MISS
            };
            if at.elapsed() < ttl {
                return cached.clone();
            }
        }
    }
    let found = lookup_target(st, cfg, item_id, client_token).await;
    {
        let mut guard = st.target_cache.write().await;
        if guard.len() >= TARGET_CACHE_MAX {
            let now = Instant::now();
            guard.retain(|_, (at, cached)| {
                let ttl = if cached.is_some() {
                    TARGET_CACHE_TTL_HIT
                } else {
                    TARGET_CACHE_TTL_MISS
                };
                now.saturating_duration_since(*at) < ttl
            });
            if guard.len() >= TARGET_CACHE_MAX {
                // 先按各自 TTL 清过期项；仍满时淘汰最旧条目，避免 clear-all 丢掉全部热点缓存。
                while guard.len() >= TARGET_CACHE_MAX {
                    let Some(oldest) = guard
                        .iter()
                        .min_by_key(|(_, (at, _))| *at)
                        .map(|(k, _)| k.clone())
                    else {
                        break;
                    };
                    guard.remove(&oldest);
                }
            }
        }
        guard.insert(key, (Instant::now(), found.clone()));
    }
    found
}

async fn lookup_target(
    st: &ProxyState,
    cfg: &StrmSettings,
    item_id: i64,
    client_token: &str,
) -> Option<PlayTarget> {
    // 只用调用方自己的 Emby Token 查询条目：既验证身份，也遵循 Emby 自身的媒体库访问权限。
    // 不再使用服务端 embyApiKey 兜底，否则无 Token 请求可绕过 Emby 鉴权获取直链。
    let base = cfg.emby_url.trim_end_matches('/');
    let key = urlencoding::encode(client_token);
    let mut item_json: Option<Value> = None;
    // Emby 4.10 removed `GET /Items/{id}` (404). `GET /Items?Ids=` works on both old and new versions;
    // the singular endpoint is kept as a fallback for older servers.
    let lookup_urls = [
        format!("{base}/Items?Ids={item_id}&Fields=Path,MediaSources&api_key={key}"),
        format!("{base}/Items/{item_id}?Fields=Path,MediaSources&api_key={key}"),
    ];
    for url in lookup_urls {
        let resp = match st
            .http
            .get(&url)
            .timeout(Duration::from_secs(15))
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => continue,
        };
        if matches!(resp.status().as_u16(), 401 | 403) {
            tracing::debug!(
                "emby proxy: item {item_id} lookup unauthorized ({})",
                resp.status()
            );
            return None;
        }
        if !resp.status().is_success() {
            continue;
        }
        let Ok(v) = resp.json::<Value>().await else {
            continue;
        };
        let item = if v.get("Items").is_some() {
            v.get("Items")
                .and_then(Value::as_array)
                .and_then(|a| a.first().cloned())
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
    let Some(v) = item_json else {
        tracing::debug!("emby proxy: item {item_id} lookup returned no item");
        return None;
    };
    extract_play_target(cfg, &candidates_from_item(&v)).await
}

fn candidates_from_item(v: &Value) -> Vec<String> {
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
    candidates
}

async fn extract_play_target(cfg: &StrmSettings, candidates: &[String]) -> Option<PlayTarget> {
    for cand in candidates {
        if let Some((file_id, size)) = strm::parse_play_target_from_str(cand) {
            return Some(PlayTarget { file_id, size });
        }
        if cand.to_lowercase().ends_with(".strm") {
            if let Some(t) = read_strm_target(cfg, cand).await {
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
    let rel = rel.trim_start_matches('/');
    if rel.is_empty() || !rel.to_ascii_lowercase().ends_with(".strm") {
        return None;
    }
    // 仅允许读取本地数据目录 `<dataDir>/strm/` 内的 .strm 文件，拒绝 `..`/绝对路径等越界路径。
    let root = PathBuf::from(data_dir_local).join("strm");
    let local_path = strm::safe_join(&root, rel)?;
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
        let bytes = match tokio::time::timeout(Duration::from_secs(60), resp.bytes()).await {
            Ok(Ok(b)) => b,
            Ok(Err(e)) => {
                tracing::warn!("emby proxy upstream body error: {e}");
                return text_response(StatusCode::BAD_GATEWAY, "emby upstream body error");
            }
            Err(_) => {
                tracing::warn!("emby proxy upstream JSON body timed out");
                return text_response(StatusCode::GATEWAY_TIMEOUT, "emby upstream body timeout");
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

    #[test]
    fn client_token_extraction_from_headers_authorization_and_query() {
        let empty = HeaderMap::new();
        assert_eq!(client_api_key(Some("api_key=from-query"), &empty).as_deref(), Some("from-query"));
        assert_eq!(client_api_key(Some("api_key=a%2Bb%3D"), &empty).as_deref(), Some("a+b="));
        assert_eq!(client_api_key(Some("api_key="), &empty), None);
        assert_eq!(client_api_key(Some("x-emby-token=qtoken"), &empty).as_deref(), Some("qtoken"));
        assert_eq!(client_api_key(None, &empty), None);

        let mut h = HeaderMap::new();
        h.insert(
            "x-emby-authorization",
            HeaderValue::from_static(r#"MediaBrowser Client="Emby Web", Device="Chrome", DeviceId="d1", Version="4.8", Token="hdr-auth-token""#),
        );
        assert_eq!(client_api_key(None, &h).as_deref(), Some("hdr-auth-token"));

        h.insert("x-emby-token", HeaderValue::from_static("  direct-token  "));
        assert_eq!(client_api_key(Some("api_key=from-query"), &h).as_deref(), Some("direct-token"));

        let mut h2 = HeaderMap::new();
        h2.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static(r#"MediaBrowser Token="bearer-style-token""#),
        );
        assert_eq!(client_api_key(None, &h2).as_deref(), Some("bearer-style-token"));

        let mut h3 = HeaderMap::new();
        h3.insert("x-mediabrowser-token", HeaderValue::from_static("mb-token"));
        assert_eq!(client_api_key(None, &h3).as_deref(), Some("mb-token"));
    }

    #[test]
    fn target_cache_key_isolates_item_and_token_without_storing_raw_token() {
        let a = target_cache_key(7, "token-a");
        let a_again = target_cache_key(7, "token-a");
        let b = target_cache_key(7, "token-b");
        let other_item = target_cache_key(8, "token-a");
        assert_eq!(a, a_again);
        assert_ne!(a, b);
        assert_ne!(a, other_item);
        assert!(!a.1.contains("token-a"));
        assert_eq!(a.1.len(), 32);
    }

    #[test]
    fn candidates_from_item_includes_path_and_media_sources() {
        let item = serde_json::json!({
            "Path": "/data/strm/Show/ep.strm",
            "MediaSources": [
                {"Path": "http://host:3000/playgy/123/456/a.mkv?sig=x", "DirectStreamUrl": "/videos/8/original.mkv"},
                {"Path": "/data/strm/Show/other.strm"}
            ]
        });
        let candidates = candidates_from_item(&item);
        assert_eq!(
            candidates,
            vec![
                "/data/strm/Show/ep.strm".to_string(),
                "http://host:3000/playgy/123/456/a.mkv?sig=x".to_string(),
                "/videos/8/original.mkv".to_string(),
                "/data/strm/Show/other.strm".to_string(),
            ]
        );
    }

    #[tokio::test]
    async fn read_strm_target_maps_strm_and_rejects_path_traversal() {
        let base = std::env::temp_dir().join(format!(
            "gymedia-emby-proxy-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let show_dir = base.join("strm").join("Show");
        tokio::fs::create_dir_all(&show_dir).await.unwrap();
        tokio::fs::write(
            show_dir.join("ep.strm"),
            "http://host:3000/playgy/fid123/456/ep.mkv?sig=deadbeef",
        )
        .await
        .unwrap();
        tokio::fs::write(
            base.join("secret.strm"),
            "http://host:3000/playgy/evil/1/secret.mkv?sig=deadbeef",
        )
        .await
        .unwrap();
        let data_dir = base.to_string_lossy().replace('\\', "/");
        let cfg = StrmSettings {
            data_dir: data_dir.clone(),
            ..Default::default()
        };

        let valid = format!("{data_dir}/strm/Show/ep.strm");
        let t = read_strm_target(&cfg, &valid).await.unwrap();
        assert_eq!(t.file_id, "fid123");
        assert_eq!(t.size, 456);

        // Windows 分隔符路径同样可按 `/strm/` 后缀映射。
        let win_path = valid.replace('/', "\\");
        let t = read_strm_target(&cfg, &win_path).await.unwrap();
        assert_eq!(t.file_id, "fid123");

        // Emby 挂载路径与本地 dataDir 不同的前缀映射。
        let cfg_mapped = StrmSettings {
            data_dir: data_dir.clone(),
            emby_data_dir: format!("{data_dir}/emby-mount"),
            ..Default::default()
        };
        let mapped = format!("{data_dir}/emby-mount/strm/Show/ep.strm");
        let t = read_strm_target(&cfg_mapped, &mapped).await.unwrap();
        assert_eq!(t.file_id, "fid123");

        // 任何 `..` 越界路径都必须拒绝（即使目标 .strm 文件真实存在）。
        assert!(read_strm_target(&cfg, &format!("{data_dir}/strm/../secret.strm")).await.is_none());
        assert!(read_strm_target(&cfg, &format!("{data_dir}/strm/Show/../../secret.strm")).await.is_none());
        assert!(read_strm_target(&cfg_mapped, &format!("{data_dir}/emby-mount/strm/../secret.strm")).await.is_none());
        assert!(read_strm_target(&cfg, &format!("{data_dir}/strm/Show/not-strm.txt")).await.is_none());
        assert!(read_strm_target(&cfg, "/etc/passwd").await.is_none());

        let _ = tokio::fs::remove_dir_all(&base).await;
    }
}
