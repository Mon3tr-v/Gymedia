use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::Response;
use chrono::Utc;
use futures::StreamExt;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use tokio::io::AsyncWriteExt;

use crate::ass_fonts::{self, CloudFontAsset, FontLibrary};
use crate::error::{AppError, AppResult};
use crate::media::{is_sample_name, is_video_ext, subtitle};
use crate::models::kind_root_dir;
use crate::settings::{self, StrmSettings, StrmSource};
use crate::state::AppState;

const EXTRA_EXTS: &[&str] = &["nfo", "jpg", "jpeg", "png", "webp", "bmp"];
const MAX_ERRORS: usize = 30;

/// 默认 `/playgy` 签名链接有效期：30 天（可用 `PLAYGY_URL_TTL_SECS` 覆盖）。
pub const DEFAULT_PLAY_URL_TTL_SECS: i64 = 30 * 24 * 3600;
const MIN_PLAY_URL_TTL_SECS: i64 = 60;
const MAX_PLAY_URL_TTL_SECS: i64 = 366 * 24 * 3600;

/// `/playgy` 速率限制：默认 5 req/s 持续速率、20 次突发（进程级，覆盖主站与 Emby 反代两个网关）。
const PLAY_RATE_PER_SEC: f64 = 5.0;
const PLAY_RATE_BURST: f64 = 20.0;

// ---------- /playgy signing ----------

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        let mut h = Sha256::new();
        h.update(key);
        k[..32].copy_from_slice(&h.finalize());
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner_key = [0x36u8; BLOCK];
    let mut outer_key = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        inner_key[i] ^= k[i];
        outer_key[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(inner_key);
    inner.update(msg);
    let inner_digest = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_key);
    outer.update(inner_digest);
    outer.finalize().into()
}

/// `/playgy` 签名覆盖 `file_id + size + exp`（过期时间 Unix 秒），避免泄露 URL 被永久换链。
pub fn sign_play(play_key: &[u8; 32], file_id: &str, size: i64, exp: i64) -> String {
    let msg = format!("{file_id}\n{size}\n{exp}");
    hex::encode(hmac_sha256(play_key, msg.as_bytes()))
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

pub fn verify_play(play_key: &[u8; 32], file_id: &str, size: i64, exp: i64, sig: &str) -> bool {
    let expect = sign_play(play_key, file_id, size, exp);
    constant_time_eq(&expect, &sig.trim().to_lowercase())
}

/// 校验签名并检查过期时间（`exp <= now` 视为已过期）。
pub fn verify_play_at(
    play_key: &[u8; 32],
    file_id: &str,
    size: i64,
    exp: i64,
    sig: &str,
    now: i64,
) -> bool {
    exp > now && verify_play(play_key, file_id, size, exp, sig)
}

/// 当前 `/playgy` 链接有效期（秒）；`PLAYGY_URL_TTL_SECS` 可覆盖，范围 60 秒 ~ 366 天。
pub fn play_url_ttl_secs() -> i64 {
    std::env::var("PLAYGY_URL_TTL_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|v| *v > 0)
        .map(|v| v.clamp(MIN_PLAY_URL_TTL_SECS, MAX_PLAY_URL_TTL_SECS))
        .unwrap_or(DEFAULT_PLAY_URL_TTL_SECS)
}

/// 新生成 `.strm` 链接时使用的过期时间戳（Unix 秒）。
pub fn current_play_exp() -> i64 {
    Utc::now().timestamp().saturating_add(play_url_ttl_secs())
}

pub fn play_url(
    base_url: &str,
    play_key: &[u8; 32],
    file_id: &str,
    size: i64,
    filename: &str,
    exp: i64,
) -> String {
    let base = base_url.trim().trim_end_matches('/');
    let sig = sign_play(play_key, file_id, size, exp);
    format!(
        "{base}/playgy/{file_id}/{size}/{}?exp={exp}&sig={sig}",
        urlencoding::encode(filename)
    )
}

/// `/playgy` 进程级令牌桶限速器（签名有效后才消耗令牌，避免无效请求耗尽配额）。
pub struct PlayRateLimiter {
    rate_per_sec: f64,
    burst: f64,
    state: tokio::sync::Mutex<PlayRateState>,
}

struct PlayRateState {
    tokens: f64,
    last: Instant,
}

impl Default for PlayRateLimiter {
    fn default() -> Self {
        Self::with_limits(PLAY_RATE_PER_SEC, PLAY_RATE_BURST)
    }
}

impl PlayRateLimiter {
    pub fn with_limits(rate_per_sec: f64, burst: f64) -> Self {
        let rate = if rate_per_sec.is_finite() && rate_per_sec > 0.0 {
            rate_per_sec
        } else {
            PLAY_RATE_PER_SEC
        };
        let cap = if burst.is_finite() && burst >= 1.0 {
            burst
        } else {
            PLAY_RATE_BURST
        };
        Self {
            rate_per_sec: rate,
            burst: cap,
            state: tokio::sync::Mutex::new(PlayRateState {
                tokens: cap,
                last: Instant::now(),
            }),
        }
    }

    pub async fn try_acquire(&self) -> bool {
        let mut st = self.state.lock().await;
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(st.last).as_secs_f64();
        st.last = now;
        st.tokens = (st.tokens + elapsed * self.rate_per_sec).min(self.burst);
        if st.tokens >= 1.0 {
            st.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// Extracts `(file_id, size)` from a `/playgy/...` request path (filename may be omitted).
pub fn parse_playgy_path(path: &str) -> Option<(String, i64)> {
    let rest = path.strip_prefix("/playgy/")?;
    let mut parts = rest.split('/');
    let file_id = parts.next()?.trim();
    let size: i64 = parts.next()?.trim().parse().ok()?;
    if file_id.is_empty() || size < 0 {
        return None;
    }
    Some((file_id.to_string(), size))
}

fn plain_text(status: StatusCode, msg: &str) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(msg.to_string()))
        .unwrap()
}

fn rate_limited_response() -> Response {
    Response::builder()
        .status(StatusCode::TOO_MANY_REQUESTS)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::RETRY_AFTER, "1")
        .body(Body::from("too many requests"))
        .unwrap_or_else(|_| plain_text(StatusCode::TOO_MANY_REQUESTS, "too many requests"))
}

/// 播放网关共用实现（主站 /playgy 与内置 Emby 反代 /playgy 共用）：
/// 校验 HMAC 签名与 `exp` 过期时间（并做进程级限速）后实时向光鸭换取直链并返回 302。
pub async fn playgy_response(
    state: &AppState,
    file_id: &str,
    size: i64,
    sig: &str,
    exp: Option<i64>,
) -> Response {
    if file_id.is_empty() || file_id.len() > 128 {
        return plain_text(StatusCode::BAD_REQUEST, "invalid file id");
    }
    let Some(exp) = exp else {
        return plain_text(StatusCode::FORBIDDEN, "invalid or expired signature");
    };
    let now = Utc::now().timestamp();
    if !verify_play_at(&state.crypto_keys.play, file_id, size, exp, sig, now) {
        return plain_text(StatusCode::FORBIDDEN, "invalid or expired signature");
    }
    if !state.play_rate.try_acquire().await {
        return rate_limited_response();
    }
    match state.guangya.download_url(file_id).await {
        Ok(url) => match HeaderValue::from_str(&url) {
            Ok(loc) => Response::builder()
                .status(StatusCode::FOUND)
                .header(header::LOCATION, loc)
                .header(header::CACHE_CONTROL, "no-store")
                .header(header::CONTENT_LENGTH, "0")
                .body(Body::empty())
                .unwrap_or_else(|_| plain_text(StatusCode::INTERNAL_SERVER_ERROR, "redirect failed")),
            Err(_) => plain_text(StatusCode::BAD_GATEWAY, "invalid direct url"),
        },
        Err(e) => {
            tracing::warn!("playgy: get direct url failed for file {file_id}: {e}");
            plain_text(StatusCode::BAD_GATEWAY, "failed to resolve direct url")
        }
    }
}

/// Extracts `(file_id, size)` from a `/playgy/{file_id}/{size}/{filename}` URL (absolute or relative).
pub fn parse_play_target_from_str(s: &str) -> Option<(String, i64)> {
    let idx = s.find("/playgy/")?;
    let rest = &s[idx + "/playgy/".len()..];
    let path = rest.split('?').next().unwrap_or(rest).split('#').next().unwrap_or(rest);
    let mut parts = path.split('/');
    let file_id = parts.next()?.trim();
    let size_raw = parts.next()?.trim();
    let size: i64 = size_raw.parse().ok()?;
    if file_id.is_empty() || size < 0 {
        return None;
    }
    Some((file_id.to_string(), size))
}

// ---------- Sync engine ----------

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStats {
    pub sources: usize,
    pub videos: usize,
    pub subtitles: usize,
    pub fonts: usize,
    pub audio: usize,
    pub extras: usize,
    pub written: usize,
    pub skipped: usize,
    pub removed: usize,
    pub embedded_subtitles: usize,
    pub embedded_fonts: usize,
    pub error_count: usize,
    pub errors: Vec<String>,
    #[serde(skip)]
    missing_font_seen: HashSet<String>,
}

impl SyncStats {
    fn push_error(&mut self, msg: String) {
        self.error_count += 1;
        if self.errors.len() < MAX_ERRORS && !self.errors.iter().any(|e| e == &msg) {
            self.errors.push(msg);
        }
    }

    fn push_missing_font(&mut self, source: &str, font: &str) {
        let key = format!("{source}\u{1f}{font}");
        if self.missing_font_seen.insert(key) {
            self.error_count += 1;
            if self.errors.len() < MAX_ERRORS {
                let msg = format!("[{source}] 字幕缺少字体：{font}（请将字体放入源目录 Fonts 或数据目录 fonts）");
                if !self.errors.iter().any(|e| e == &msg) {
                    self.errors.push(msg);
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
struct DesiredItem {
    rel_path: String,
    cloud_file_id: String,
    cloud_name: String,
    kind: &'static str,
    size: i64,
    utime: i64,
    content: Option<String>,
}

#[derive(Debug, FromRow)]
#[allow(dead_code)]
struct StrmRow {
    id: i64,
    source_id: String,
    rel_path: String,
    local_path: String,
    cloud_file_id: String,
    cloud_name: String,
    kind: String,
    size: i64,
    utime: i64,
    content: Option<String>,
    processed: i32,
}

pub async fn status(state: &AppState) -> Value {
    let running = state.strm_running.load(Ordering::SeqCst)
        || state.strm_work_pending.load(Ordering::SeqCst) > 0;
    let last = settings::get_raw(&state.pool, "strm_status")
        .await
        .ok()
        .flatten()
        .unwrap_or(Value::Null);
    json!({ "running": running, "last": last })
}

/// 是否满足「入库后自动同步」条件：开关开启、已配置源目录与外部访问地址。
pub fn auto_sync_ready(cfg: &StrmSettings) -> bool {
    cfg.auto_sync_library
        && !cfg.sources.is_empty()
        && !cfg.base_url.trim().is_empty()
}

/// 作品确认入库后调用：若开启「入库后自动同步」则把该作品加入按作品增量生成 STRM 的串行队列。
/// 返回是否成功入队（不触发全量源目录扫描）。
pub async fn schedule_work_auto_sync(state: &AppState, work_id: i64) -> bool {
    let Ok(cfg) = settings::load_strm(&state.pool, &state.crypto_keys).await else {
        return false;
    };
    if !auto_sync_ready(&cfg) {
        return false;
    }
    state.strm_work_pending.fetch_add(1, Ordering::SeqCst);
    if state.strm_work_tx.send(work_id).is_err() {
        state.strm_work_pending.fetch_sub(1, Ordering::SeqCst);
        return false;
    }
    true
}

/// 入库后按作品增量生成 STRM 的后台串行队列 worker。
pub fn spawn_work_sync_worker(
    state: AppState,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<i64>,
) {
    tokio::spawn(async move {
        use futures::FutureExt;
        while let Some(work_id) = rx.recv().await {
            let outcome = async {
                let _op_guard = state.strm_op_lock.lock().await;
                std::panic::AssertUnwindSafe(run_work_sync(&state, work_id))
                    .catch_unwind()
                    .await
            }
            .await;
            state.strm_work_pending.fetch_sub(1, Ordering::SeqCst);
            let payload = match outcome {
                Ok(Ok(Some((title, stats)))) => json!({
                    "ok": stats.error_count == 0,
                    "finishedAt": Utc::now().to_rfc3339(),
                    "message": if stats.error_count == 0 {
                        format!("《{title}》STRM 已生成")
                    } else {
                        format!("《{title}》STRM 生成完成，但有 {} 个错误", stats.error_count)
                    },
                    "workId": work_id,
                    "stats": stats,
                }),
                Ok(Ok(None)) => continue,
                Ok(Err(e)) => {
                    tracing::warn!("work {work_id} strm sync failed: {e}");
                    json!({
                        "ok": false,
                        "finishedAt": Utc::now().to_rfc3339(),
                        "message": format!("作品 #{work_id} STRM 生成失败：{e}"),
                        "workId": work_id,
                    })
                }
                Err(payload) => {
                    let detail = panic_detail(payload.as_ref());
                    tracing::error!("work {work_id} strm sync panicked: {detail}");
                    json!({
                        "ok": false,
                        "finishedAt": Utc::now().to_rfc3339(),
                        "message": format!("作品 #{work_id} STRM 生成异常中断：{detail}"),
                        "workId": work_id,
                    })
                }
            };
            let _ = settings::set_raw(&state.pool, "strm_status", payload).await;
        }
    });
}

fn panic_detail(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_string())
}

/// RAII guard：任务退出（正常返回或 panic unwind）都会把 `strm_running` 复位。
struct RunningFlagGuard(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for RunningFlagGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Starts a background full sync if none is running/pending. Returns false when busy.
pub fn spawn_sync(state: AppState) -> bool {
    if state.strm_work_pending.load(Ordering::SeqCst) > 0 {
        return false;
    }
    if state
        .strm_running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return false;
    }
    tokio::spawn(async move {
        let _op_guard = state.strm_op_lock.lock().await;
        let _running_guard = RunningFlagGuard(state.strm_running.clone());
        use futures::FutureExt;
        let outcome = std::panic::AssertUnwindSafe(run_sync(&state))
            .catch_unwind()
            .await;
        let payload = match outcome {
            Ok(Ok(stats)) => json!({
                "ok": stats.error_count == 0,
                "finishedAt": Utc::now().to_rfc3339(),
                "stats": stats,
                "message": if stats.error_count == 0 { "同步完成".to_string() } else { format!("同步完成，但有 {} 个错误", stats.error_count) },
            }),
            Ok(Err(e)) => json!({
                "ok": false,
                "finishedAt": Utc::now().to_rfc3339(),
                "message": e.to_string(),
            }),
            Err(payload) => {
                let detail = panic_detail(payload.as_ref());
                tracing::error!("strm sync panicked: {detail}");
                json!({
                    "ok": false,
                    "finishedAt": Utc::now().to_rfc3339(),
                    "message": "STRM 同步异常中断（内部错误），请查看服务日志后重试",
                })
            }
        };
        let _ = settings::set_raw(&state.pool, "strm_status", payload).await;
        // `_running_guard` 在作用域结束时自动复位 strm_running。
    });
    true
}

pub async fn run_sync(state: &AppState) -> AppResult<SyncStats> {
    let cfg = settings::load_strm(&state.pool, &state.crypto_keys).await?;
    let strm_root = PathBuf::from(&cfg.data_dir).join("strm");
    if cfg.sources.is_empty() {
        // No sources configured: clean up files generated by previously removed sources.
        let mut stats = SyncStats::default();
        let active: HashSet<String> = HashSet::new();
        cleanup_removed_sources(state, &strm_root, &active, &mut stats).await;
        let managed_roots: HashSet<PathBuf> = HashSet::new();
        cleanup_orphan_metadata(state, &strm_root, &managed_roots, &mut stats).await;
        return Ok(stats);
    }
    if cfg.base_url.trim().is_empty() {
        return Err(AppError::bad("请先填写外部访问地址"));
    }
    tokio::fs::create_dir_all(&strm_root)
        .await
        .map_err(|e| AppError::internal(format!("创建 STRM 输出目录失败：{e}")))?;

    let mut stats = SyncStats::default();
    let mut font_lib = build_font_library(&cfg, &mut stats).await?;
    let mut active: HashSet<String> = HashSet::new();
    for src in &cfg.sources {
        active.insert(src.id.clone());
        stats.sources += 1;
        let out_root = strm_root.join(&src.name);
        if let Err(e) = sync_source(
            state,
            &cfg,
            src,
            &out_root,
            &strm_root,
            font_lib.as_mut(),
            &mut stats,
        )
        .await
        {
            stats.push_error(format!("[{}] {e}", src.name));
        }
        remove_empty_subdirs_async(&out_root).await;
    }

    cleanup_removed_sources(state, &strm_root, &active, &mut stats).await;
    // 仅对当前仍配置的源目录子树清理未索引残留，避免误删用户自行放入 STRM 根目录的文件。
    let managed_roots: HashSet<PathBuf> = cfg
        .sources
        .iter()
        .map(|s| strm_root.join(&s.name))
        .collect();
    cleanup_orphan_metadata(state, &strm_root, &managed_roots, &mut stats).await;
    Ok(stats)
}

fn normalize_cloud_path(path: &str) -> String {
    let mut s = path.trim().replace('\\', "/");
    while s.contains("//") {
        s = s.replace("//", "/");
    }
    if s.is_empty() {
        return "/".to_string();
    }
    if !s.starts_with('/') {
        s.insert(0, '/');
    }
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    s
}

/// 计算已入库作品在某个 STRM 源目录下的相对路径（如 `TV Shows/分类/作品目录`）。
/// 源目录可以是 library 目录本身、其祖先目录（如云盘根目录）或其中的子目录。
pub fn work_rel_path_in_source(
    library_id: &str,
    library_path: &str,
    source_id: &str,
    source_path: &str,
    kind: &str,
    category: &str,
    folder_name: &str,
) -> Option<String> {
    let folder_name = folder_name.trim();
    if folder_name.is_empty() {
        return None;
    }
    let mut segments = vec![kind_root_dir(kind).to_string()];
    let category = category.trim();
    if !category.is_empty() {
        segments.push(category.to_string());
    }
    segments.push(folder_name.to_string());
    let work_rel = segments.join("/");
    let lib_base = normalize_cloud_path(library_path);
    let src_base = normalize_cloud_path(source_path);
    if source_id == library_id || src_base == lib_base {
        return Some(work_rel);
    }
    let full = if lib_base == "/" {
        format!("/{work_rel}")
    } else {
        format!("{lib_base}/{work_rel}")
    };
    if src_base == "/" {
        return Some(full.trim_start_matches('/').to_string());
    }
    let prefix = format!("{src_base}/");
    full.strip_prefix(&prefix)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 入库后按作品增量生成 STRM：只读取该作品云盘目录，不扫描整个源目录。
/// 返回 `Ok(None)` 表示作品已不在媒体库/已删除或没有可处理源目录。
pub async fn run_work_sync(
    state: &AppState,
    work_id: i64,
) -> AppResult<Option<(String, SyncStats)>> {
    let work = crate::pipeline::works::get_work(&state.pool, work_id).await?;
    if work.status != "library" {
        return Ok(None);
    }
    let Some(folder_id) = work
        .folder_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let cfg = settings::load_strm(&state.pool, &state.crypto_keys).await?;
    if cfg.sources.is_empty() {
        return Ok(None);
    }
    if cfg.base_url.trim().is_empty() {
        return Err(AppError::bad("请先填写外部访问地址"));
    }
    let dirs = settings::load_directories(&state.pool).await?;
    let Some(library) = dirs.library.as_ref() else {
        return Ok(None);
    };
    let strm_root = PathBuf::from(&cfg.data_dir).join("strm");
    tokio::fs::create_dir_all(&strm_root)
        .await
        .map_err(|e| AppError::internal(format!("创建 STRM 输出目录失败：{e}")))?;

    let mut stats = SyncStats::default();
    let mut font_lib = build_font_library(&cfg, &mut stats).await?;
    if let Some(lib) = font_lib.as_mut() {
        let mut root_fonts = Vec::new();
        for src in &cfg.sources {
            collect_source_root_fonts(state, src, &mut root_fonts).await;
        }
        lib.add_cloud_fonts(root_fonts);
    }

    for src in &cfg.sources {
        let Some(rel) = work_rel_path_in_source(
            &library.id,
            &library.path,
            &src.id,
            &src.path,
            &work.kind,
            &work.category,
            &work.folder_name,
        ) else {
            continue;
        };
        stats.sources += 1;
        let out_root = strm_root.join(&src.name);
        let Some(work_out_dir) = safe_join(&out_root, &rel) else {
            stats.push_error(format!("[{}] 非法作品路径：{rel}", src.name));
            continue;
        };
        match sync_work_under_source(
            state,
            &cfg,
            src,
            folder_id,
            &rel,
            &out_root,
            &strm_root,
            font_lib.as_mut(),
            &mut stats,
        )
        .await
        {
            Ok(true) => {
                cleanup_work_orphans(state, &work_out_dir, &mut stats).await;
                remove_empty_subdirs_async(&work_out_dir).await;
            }
            Ok(false) => {}
            Err(e) => stats.push_error(format!("[{}] {e}", src.name)),
        }
    }
    if stats.sources == 0 {
        stats.push_error(format!(
            "《{}》的作品目录不在任何已配置的 STRM 源目录下",
            work.title
        ));
    }
    Ok(Some((work.title, stats)))
}

#[allow(clippy::too_many_arguments)]
async fn sync_work_under_source(
    state: &AppState,
    cfg: &StrmSettings,
    src: &StrmSource,
    work_folder_id: &str,
    rel_path: &str,
    out_root: &Path,
    strm_root: &Path,
    font_lib: Option<&mut FontLibrary>,
    stats: &mut SyncStats,
) -> Result<bool, String> {
    let (desired_list, listing_ok, cloud_fonts) =
        collect_desired_from(state, cfg, src, work_folder_id, rel_path, stats).await;
    apply_desired(
        state,
        cfg,
        src,
        out_root,
        strm_root,
        font_lib,
        desired_list,
        listing_ok,
        cloud_fonts,
        Some(rel_path),
        stats,
    )
    .await?;
    Ok(listing_ok)
}

/// 只清理该作品本地目录内的残留元数据/空目录，不触碰其他作品或源目录。
async fn cleanup_work_orphans(state: &AppState, work_dir: &Path, stats: &mut SyncStats) {
    if !work_dir.is_dir() {
        return;
    }
    let rows: Vec<String> = match sqlx::query_scalar("SELECT local_path FROM strm_files")
        .fetch_all(&state.pool)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            stats.push_error(format!("读取 STRM 索引失败，跳过作品元数据清理：{e}"));
            return;
        }
    };
    let tracked: HashSet<PathBuf> = rows.into_iter().map(PathBuf::from).collect();
    let dir = work_dir.to_path_buf();
    let removed = tokio::task::spawn_blocking(move || {
        let mut removed = 0usize;
        let sweep_dir = dir.clone();
        let managed: HashSet<PathBuf> = [dir].into_iter().collect();
        let _ = sweep_orphans(&sweep_dir, &tracked, &managed, &mut removed);
        removed
    })
    .await
    .unwrap_or(0);
    stats.removed += removed;
}

async fn collect_source_root_fonts(
    state: &AppState,
    src: &StrmSource,
    out: &mut Vec<CloudFontAsset>,
) {
    let entries = match state.guangya.list_all(&src.id).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(
                "strm: list source root for cloud fonts failed ({}): {e}",
                src.name
            );
            return;
        }
    };
    let root_is_fonts = src
        .path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .map(|s| s.eq_ignore_ascii_case("fonts"))
        .unwrap_or(false);
    if root_is_fonts {
        collect_cloud_fonts_dir(state, &src.id, out).await;
    }
    for e in entries {
        if e.is_dir && e.file_name.eq_ignore_ascii_case("fonts") {
            collect_cloud_fonts_dir(state, &e.file_id, out).await;
        }
    }
}

/// 仅在 `Fonts` 目录子树内递归收集字体文件，避免为按作品增量同步扫描整个源目录。
async fn collect_cloud_fonts_dir(state: &AppState, root_id: &str, out: &mut Vec<CloudFontAsset>) {
    let mut stack: Vec<(String, usize)> = vec![(root_id.to_string(), 0)];
    while let Some((dir_id, depth)) = stack.pop() {
        if depth > 16 {
            continue;
        }
        let entries = match state.guangya.list_all(&dir_id).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("strm: list cloud font dir {dir_id} failed: {e}");
                continue;
            }
        };
        for f in entries {
            if f.is_dir {
                if !f.file_name.starts_with('.') {
                    stack.push((f.file_id.clone(), depth + 1));
                }
                continue;
            }
            if f.file_name.contains('/') {
                continue;
            }
            let ext = subtitle::ext_of(&f.file_name);
            if subtitle::FONT_EXTS.contains(&ext.as_str()) {
                out.push(CloudFontAsset {
                    file_id: f.file_id.clone(),
                    file_name: f.file_name.clone(),
                    size: f.file_size,
                });
            }
        }
    }
}

async fn build_font_library(
    cfg: &StrmSettings,
    stats: &mut SyncStats,
) -> AppResult<Option<FontLibrary>> {
    if !cfg.embed_ass_fonts {
        return Ok(None);
    }
    let local_font: Option<PathBuf> = if cfg.local_font_dir.trim().is_empty() {
        None
    } else {
        Some(PathBuf::from(cfg.local_font_dir.trim()))
    };
    let data_dir = PathBuf::from(&cfg.data_dir);
    // 字体目录扫描与字体元数据解析均为阻塞文件 IO/CPU 操作，放入 blocking 线程池避免卡住 runtime。
    let (lib, scan_res) = tokio::task::spawn_blocking(move || {
        let mut lib = FontLibrary::new(&data_dir, local_font.as_deref());
        let res = lib.scan_local();
        (lib, res)
    })
    .await
    .map_err(|e| AppError::internal(format!("扫描本地字体目录任务异常：{e}")))?;
    match scan_res {
        Ok(n) => {
            if n > 0 {
                tracing::info!("strm: loaded {n} local fonts for ASS embedding");
            }
        }
        Err(e) => stats.push_error(format!("扫描本地字体目录失败：{e}")),
    }
    Ok(Some(lib))
}

async fn sync_source(
    state: &AppState,
    cfg: &StrmSettings,
    src: &StrmSource,
    out_root: &Path,
    strm_root: &Path,
    font_lib: Option<&mut FontLibrary>,
    stats: &mut SyncStats,
) -> Result<(), String> {
    let (desired_list, listing_ok, cloud_fonts) = collect_desired(state, cfg, src, stats).await;
    apply_desired(
        state,
        cfg,
        src,
        out_root,
        strm_root,
        font_lib,
        desired_list,
        listing_ok,
        cloud_fonts,
        None,
        stats,
    )
    .await
}

/// 把收集到的期望文件写入本地目录与 `strm_files` 索引。
/// `scope_prefix` 为 `Some(prefix)` 时只读取/清理该前缀下的索引（用于按作品增量同步），
/// 为 `None` 时处理整个源目录（全量同步）。
#[allow(clippy::too_many_arguments)]
async fn apply_desired(
    state: &AppState,
    cfg: &StrmSettings,
    src: &StrmSource,
    out_root: &Path,
    strm_root: &Path,
    mut font_lib: Option<&mut FontLibrary>,
    desired_list: Vec<DesiredItem>,
    listing_ok: bool,
    cloud_fonts: Vec<CloudFontAsset>,
    scope_prefix: Option<&str>,
    stats: &mut SyncStats,
) -> Result<(), String> {
    if let Some(lib) = font_lib.as_deref_mut() {
        lib.add_cloud_fonts(cloud_fonts);
    }

    // De-dup by rel_path (keep last)
    let mut desired_map: HashMap<String, DesiredItem> = HashMap::new();
    for item in desired_list {
        desired_map.insert(item.rel_path.clone(), item);
    }

    let existing_rows: Vec<StrmRow> = if let Some(prefix) = scope_prefix {
        sqlx::query_as("SELECT * FROM strm_files WHERE source_id = $1 AND starts_with(rel_path, $2)")
            .bind(&src.id)
            .bind(format!("{prefix}/"))
            .fetch_all(&state.pool)
            .await
            .map_err(|e| format!("读取本地 STRM 索引失败：{e}"))?
    } else {
        sqlx::query_as("SELECT * FROM strm_files WHERE source_id = $1")
            .bind(&src.id)
            .fetch_all(&state.pool)
            .await
            .map_err(|e| format!("读取本地 STRM 索引失败：{e}"))?
    };
    let mut existing: HashMap<String, StrmRow> = existing_rows
        .into_iter()
        .map(|r| (r.rel_path.clone(), r))
        .collect();

    tokio::fs::create_dir_all(out_root)
        .await
        .map_err(|e| format!("创建输出目录失败：{e}"))?;

    let strm_root_owned = strm_root.to_path_buf();
    for (rel_path, item) in desired_map.iter() {
        let prev = existing.remove(rel_path);
        let Some(local_path) = safe_join(out_root, rel_path) else {
            stats.push_error(format!("[{}] 非法路径：{rel_path}", src.name));
            continue;
        };
        let local_path_str = local_path.to_string_lossy().to_string();
        if let Some(prev_row) = &prev {
            if prev_row.local_path != local_path_str {
                let old_path = PathBuf::from(&prev_row.local_path);
                if is_within(strm_root, &old_path) {
                    let _ = tokio::fs::remove_file(&old_path).await;
                }
            }
        }
        if item.kind == "video" {
            let content = item.content.clone().unwrap_or_default();
            let local_ok = tokio::fs::read_to_string(&local_path).await.map(|s| s == content).unwrap_or(false);
            if local_ok {
                stats.skipped += 1;
            } else {
                write_text_atomic(&local_path, &content)
                    .await
                    .map_err(|e| format!("写入 {} 失败：{e}", rel_path))?;
                stats.written += 1;
            }
            sqlx::query(
                "INSERT INTO strm_files (source_id, rel_path, local_path, cloud_file_id, cloud_name, kind, size, utime, content, processed, updated_at) \
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9, 0, now()) \
                 ON CONFLICT (source_id, rel_path) DO UPDATE SET local_path = EXCLUDED.local_path, cloud_file_id = EXCLUDED.cloud_file_id, \
                 cloud_name = EXCLUDED.cloud_name, kind = EXCLUDED.kind, size = EXCLUDED.size, utime = EXCLUDED.utime, \
                 content = EXCLUDED.content, processed = 0, updated_at = now()",
            )
            .bind(&src.id)
            .bind(rel_path)
            .bind(&local_path_str)
            .bind(&item.cloud_file_id)
            .bind(&item.cloud_name)
            .bind(item.kind)
            .bind(item.size)
            .bind(item.utime)
            .bind(&item.content)
            .execute(&state.pool)
            .await
            .map_err(|e| format!("写入 STRM 索引失败：{e}"))?;
            let _ = &strm_root_owned;
        } else {
            let meta_len = tokio::fs::metadata(&local_path).await.map(|m| m.len() as i64).ok();
            let want_embed = cfg.embed_ass_fonts
                && item.kind == "subtitle"
                && ass_fonts::is_ass_subtitle(&item.cloud_name);
            let desired_processed: i32 = if want_embed { 1 } else { 0 };
            let same_row = prev
                .as_ref()
                .map(|r| {
                    r.cloud_file_id == item.cloud_file_id
                        && r.size == item.size
                        && r.utime == item.utime
                        && r.local_path == local_path_str
                        && r.kind == item.kind
                        && r.processed == desired_processed
                })
                .unwrap_or(false);
            let mut processed = if same_row { desired_processed } else { 0 };
            let skip = same_row
                && meta_len.is_some()
                && (want_embed || meta_len == Some(item.size));
            if skip {
                stats.skipped += 1;
            } else {
                match download_cloud_file(state, &item.cloud_file_id, &local_path).await {
                    Ok(()) => {
                        stats.written += 1;
                    }
                    Err(e) => {
                        stats.push_error(format!("[{}] 下载 {} 失败：{}", src.name, rel_path, e));
                        continue;
                    }
                }
                processed = 0;
                if want_embed {
                    if let Some(lib) = font_lib.as_deref_mut() {
                        match tokio::fs::read(&local_path).await {
                            Ok(raw) => {
                                let outcome =
                                    ass_fonts::embed_ass_subtitle(state, lib, &raw).await;
                                if outcome.changed {
                                    if let Err(e) =
                                        write_bytes_atomic(&local_path, &outcome.bytes).await
                                    {
                                        stats.push_error(format!(
                                            "[{}] 写入内嵌字幕后文件失败 {}：{}",
                                            src.name, rel_path, e
                                        ));
                                    } else if outcome.handled {
                                        processed = 1;
                                    }
                                } else if outcome.handled {
                                    processed = 1;
                                }
                                if outcome.embedded_fonts > 0 {
                                    stats.embedded_subtitles += 1;
                                    stats.embedded_fonts += outcome.embedded_fonts;
                                }
                                for err in outcome.errors {
                                    stats.push_error(format!(
                                        "[{}] 字幕 {} 内嵌字体失败：{}",
                                        src.name, rel_path, err
                                    ));
                                }
                                for font_name in outcome.missing_fonts {
                                    stats.push_missing_font(&src.name, &font_name);
                                }
                            }
                            Err(e) => {
                                stats.push_error(format!(
                                    "[{}] 读取字幕 {} 失败：{}",
                                    src.name, rel_path, e
                                ));
                            }
                        }
                    }
                }
            }
            sqlx::query(
                "INSERT INTO strm_files (source_id, rel_path, local_path, cloud_file_id, cloud_name, kind, size, utime, content, processed, updated_at) \
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,NULL,$9, now()) \
                 ON CONFLICT (source_id, rel_path) DO UPDATE SET local_path = EXCLUDED.local_path, cloud_file_id = EXCLUDED.cloud_file_id, \
                 cloud_name = EXCLUDED.cloud_name, kind = EXCLUDED.kind, size = EXCLUDED.size, utime = EXCLUDED.utime, \
                 content = NULL, processed = EXCLUDED.processed, updated_at = now()",
            )
            .bind(&src.id)
            .bind(rel_path)
            .bind(&local_path_str)
            .bind(&item.cloud_file_id)
            .bind(&item.cloud_name)
            .bind(item.kind)
            .bind(item.size)
            .bind(item.utime)
            .bind(processed)
            .execute(&state.pool)
            .await
            .map_err(|e| format!("写入 STRM 索引失败：{e}"))?;
        }
    }

    // Stale entries (only when cloud listing was complete, to avoid mass deletion on network errors)
    if listing_ok {
        for (_, row) in existing.into_iter() {
            let path = PathBuf::from(&row.local_path);
            if is_within(strm_root, &path) {
                let _ = tokio::fs::remove_file(&path).await;
            }
            sqlx::query("DELETE FROM strm_files WHERE id = $1")
                .bind(row.id)
                .execute(&state.pool)
                .await
                .ok();
            stats.removed += 1;
        }
    } else if !existing.is_empty() {
        stats.push_error(format!("[{}] 云盘目录读取不完整，已跳过清理失效文件", src.name));
    }
    Ok(())
}

async fn collect_desired(
    state: &AppState,
    cfg: &StrmSettings,
    source: &StrmSource,
    stats: &mut SyncStats,
) -> (Vec<DesiredItem>, bool, Vec<CloudFontAsset>) {
    collect_desired_from(state, cfg, source, &source.id, "", stats).await
}

/// 递归收集某个云盘子树内的期望文件；`base_rel` 为该子树根在源目录内的相对路径。
async fn collect_desired_from(
    state: &AppState,
    cfg: &StrmSettings,
    source: &StrmSource,
    root_id: &str,
    base_rel: &str,
    stats: &mut SyncStats,
) -> (Vec<DesiredItem>, bool, Vec<CloudFontAsset>) {
    let mut out: Vec<DesiredItem> = Vec::new();
    let mut fonts: Vec<CloudFontAsset> = Vec::new();
    let mut listing_ok = true;
    let mut stack: Vec<(String, String, bool)> = vec![(root_id.to_string(), base_rel.to_string(), false)];

    while let Some((dir_id, rel_dir, parent_in_fonts)) = stack.pop() {
        let entries = match state.guangya.list_all(&dir_id).await {
            Ok(v) => v,
            Err(e) => {
                listing_ok = false;
                stats.push_error(format!("[{}] 读取云盘目录失败：{e}", source.name));
                continue;
            }
        };
        let mut files = Vec::new();
        let mut dirs = Vec::new();
        for e in entries {
            if e.is_dir {
                dirs.push(e);
            } else {
                files.push(e);
            }
        }
        let dir_name = rel_dir.rsplit('/').next().unwrap_or("").to_lowercase();
        let in_fonts = parent_in_fonts || dir_name == "fonts";

        if in_fonts {
            if cfg.embed_ass_fonts || cfg.sync_fonts {
                for f in &files {
                    if f.file_name.contains('/') {
                        continue;
                    }
                    let ext = subtitle::ext_of(&f.file_name);
                    if !subtitle::FONT_EXTS.contains(&ext.as_str()) {
                        continue;
                    }
                    if cfg.embed_ass_fonts {
                        fonts.push(CloudFontAsset {
                            file_id: f.file_id.clone(),
                            file_name: f.file_name.clone(),
                            size: f.file_size,
                        });
                    }
                    if cfg.sync_fonts {
                        out.push(DesiredItem {
                            rel_path: join_rel(&rel_dir, &f.file_name),
                            cloud_file_id: f.file_id.clone(),
                            cloud_name: f.file_name.clone(),
                            kind: "font",
                            size: f.file_size,
                            utime: f.utime,
                            content: None,
                        });
                        stats.fonts += 1;
                    }
                }
                for d in dirs {
                    if d.file_name == "." || d.file_name == ".." || d.file_name.contains('/') {
                        continue;
                    }
                    stack.push((d.file_id.clone(), join_rel(&rel_dir, &d.file_name), true));
                }
            }
            continue;
        }

        let mut video_stems: Vec<String> = Vec::new();
        let mut video_files: Vec<(&crate::guangya::CloudFile, String)> = Vec::new();
        for f in &files {
            let ext = subtitle::ext_of(&f.file_name);
            if !is_video_ext(&ext) || is_sample_name(&f.file_name) || f.file_name.contains('/') {
                continue;
            }
            let stem = subtitle::stem_of(&f.file_name).to_string();
            video_stems.push(stem.clone());
            video_files.push((f, stem));
        }
        let play_exp = current_play_exp();
        for (f, stem) in &video_files {
            let content = play_url(
                &cfg.base_url,
                &state.crypto_keys.play,
                &f.file_id,
                f.file_size,
                &f.file_name,
                play_exp,
            );
            out.push(DesiredItem {
                rel_path: join_rel(&rel_dir, &format!("{stem}.strm")),
                cloud_file_id: f.file_id.clone(),
                cloud_name: f.file_name.clone(),
                kind: "video",
                size: f.file_size,
                utime: f.utime,
                content: Some(content),
            });
            stats.videos += 1;
        }

        if !video_stems.is_empty() {
            let matches_video = |name: &str| -> bool {
                let stem = subtitle::stem_of(name);
                video_stems
                    .iter()
                    .any(|v| stem == *v || stem.starts_with(&format!("{v}.")))
            };
            for f in &files {
                if f.file_name.contains('/') {
                    continue;
                }
                let ext = subtitle::ext_of(&f.file_name);
                let (kind, enabled) = if subtitle::SUBTITLE_EXTS.contains(&ext.as_str()) {
                    ("subtitle", true)
                } else if subtitle::AUDIO_EXTS.contains(&ext.as_str()) {
                    ("audio", cfg.sync_audio)
                } else if EXTRA_EXTS.contains(&ext.as_str()) {
                    ("extra", cfg.sync_extras)
                } else {
                    continue;
                };
                if !enabled {
                    continue;
                }
                if kind != "extra" && !matches_video(&f.file_name) {
                    continue;
                }
                match kind {
                    "subtitle" => stats.subtitles += 1,
                    "audio" => stats.audio += 1,
                    "extra" => stats.extras += 1,
                    _ => {}
                }
                out.push(DesiredItem {
                    rel_path: join_rel(&rel_dir, &f.file_name),
                    cloud_file_id: f.file_id.clone(),
                    cloud_name: f.file_name.clone(),
                    kind,
                    size: f.file_size,
                    utime: f.utime,
                    content: None,
                });
            }
        }

        for d in dirs {
            if d.file_name == "." || d.file_name == ".." || d.file_name.contains('/') {
                continue;
            }
            stack.push((d.file_id.clone(), join_rel(&rel_dir, &d.file_name), false));
        }
    }
    (out, listing_ok, fonts)
}

async fn cleanup_removed_sources(
    state: &AppState,
    strm_root: &Path,
    active: &HashSet<String>,
    stats: &mut SyncStats,
) {
    let ids: Vec<String> = match sqlx::query_scalar("SELECT DISTINCT source_id FROM strm_files")
        .fetch_all(&state.pool)
        .await
    {
        Ok(v) => v,
        Err(_) => return,
    };
    for sid in ids {
        if active.contains(&sid) {
            continue;
        }
        let rows: Vec<(i64, String)> = match sqlx::query_as("SELECT id, local_path FROM strm_files WHERE source_id = $1")
            .bind(&sid)
            .fetch_all(&state.pool)
            .await
        {
            Ok(v) => v,
            Err(_) => continue,
        };
        for (id, local_path) in rows {
            let path = PathBuf::from(&local_path);
            if is_within(strm_root, &path) {
                let _ = tokio::fs::remove_file(&path).await;
            }
            let _ = sqlx::query("DELETE FROM strm_files WHERE id = $1")
                .bind(id)
                .execute(&state.pool)
                .await;
            stats.removed += 1;
        }
    }
}

/// 字幕/字体等有限下载的整体超时（秒，默认 300，可用 `GUANGYA_DOWNLOAD_TIMEOUT_SECS` 覆盖，范围 30–3600）。
fn download_timeout_secs() -> u64 {
    std::env::var("GUANGYA_DOWNLOAD_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .map(|v| v.clamp(30, 3600))
        .unwrap_or(300)
}

pub(crate) async fn download_cloud_file(state: &AppState, file_id: &str, dest: &Path) -> Result<(), String> {
    let url = state
        .guangya
        .download_url(file_id)
        .await
        .map_err(|e| format!("获取下载链接失败：{e}"))?;
    let resp = state
        .guangya
        .download_client()
        .get(&url)
        .timeout(Duration::from_secs(download_timeout_secs()))
        .send()
        .await
        .map_err(|e| format!("下载请求失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("下载失败：HTTP {}", resp.status().as_u16()));
    }
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("创建目录失败：{e}"))?;
    }
    let tmp = tmp_path(dest);
    let write_result: Result<(), String> = async {
        let mut file = tokio::fs::File::create(&tmp)
            .await
            .map_err(|e| format!("创建文件失败：{e}"))?;
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| format!("下载中断：{e}"))?;
            file.write_all(&chunk)
                .await
                .map_err(|e| format!("写入失败：{e}"))?;
        }
        file.flush().await.map_err(|e| format!("写入失败：{e}"))?;
        drop(file);
        tokio::fs::rename(&tmp, dest)
            .await
            .map_err(|e| format!("保存文件失败：{e}"))?;
        Ok(())
    }
    .await;
    if write_result.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
    write_result
}

async fn write_text_atomic(dest: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("创建目录失败：{e}"))?;
    }
    let tmp = tmp_path(dest);
    tokio::fs::write(&tmp, content.as_bytes())
        .await
        .map_err(|e| format!("写入失败：{e}"))?;
    tokio::fs::rename(&tmp, dest)
        .await
        .map_err(|e| format!("保存失败：{e}"))?;
    Ok(())
}

async fn write_bytes_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("创建目录失败：{e}"))?;
    }
    let tmp = tmp_path(dest);
    tokio::fs::write(&tmp, bytes)
        .await
        .map_err(|e| format!("写入失败：{e}"))?;
    tokio::fs::rename(&tmp, dest)
        .await
        .map_err(|e| format!("保存失败：{e}"))?;
    Ok(())
}

fn tmp_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().map(|s| s.to_os_string()).unwrap_or_default();
    name.push(".part");
    dest.with_file_name(name)
}

fn join_rel(base: &str, name: &str) -> String {
    if base.is_empty() {
        name.to_string()
    } else {
        format!("{base}/{name}")
    }
}

pub(crate) fn safe_join(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut path = root.to_path_buf();
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains('\\') {
            return None;
        }
        path.push(seg);
    }
    if path.starts_with(root) && path != root {
        Some(path)
    } else {
        None
    }
}

pub fn is_within(root: &Path, path: &Path) -> bool {
    // 先做词法判断，再用 canonicalize 解析符号链接与 `..` 后复核，防止目录内软链把删除/读取引到根外。
    if !(path.starts_with(root) && path != root) {
        return false;
    }
    match (root.canonicalize(), path.canonicalize()) {
        (Ok(r), Ok(p)) => p.starts_with(&r) && p != r,
        _ => false,
    }
}

/// Emby 在 STRM 同目录自动生成的元数据/图片扩展名（nfo、海报、剧照、缩略图等）。
fn is_emby_meta_ext(ext: &str) -> bool {
    matches!(
        ext,
        "nfo" | "jpg" | "jpeg" | "png" | "webp" | "bmp" | "gif" | "tbn" | "svg" | "ico"
    )
}

/// 目录级元数据文件名（不属于某个具体视频，只要目录下仍有受管文件就保留）。
fn is_folder_level_meta(stem: &str) -> bool {
    if matches!(
        stem,
        "tvshow" | "season" | "movie" | "poster" | "folder" | "cover" | "fanart" | "backdrop"
            | "banner" | "logo" | "clearlogo" | "clearart" | "landscape" | "thumb" | "default"
    ) {
        return true;
    }
    // Emby 季度级图片：season01-poster / season-specials-poster / season01-fanart 等
    if let Some(rest) = stem.strip_prefix("season") {
        if rest.is_empty() {
            return true;
        }
        let rest = rest.trim_start_matches(['-', '_', ' ']);
        if rest == "all" {
            return true;
        }
        let digits_end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        if digits_end > 0 {
            let after = rest[digits_end..].trim_start_matches(['-', '_', ' ']);
            if after.is_empty()
                || matches!(after, "poster" | "fanart" | "backdrop" | "banner" | "thumb" | "landscape")
            {
                return true;
            }
        }
    }
    false
}

/// 该元数据文件是否对应同目录下某个仍受管的视频 `<video_stem>.*` / `<video_stem>-xxx` / `<video_stem>_xxx`。
fn owned_by_tracked_video(lower_name: &str, video_stems: &[String]) -> bool {
    video_stems.iter().any(|stem| {
        lower_name
            .strip_prefix(stem.as_str())
            .map(|rest| {
                rest.is_empty()
                    || rest.starts_with('.')
                    || rest.starts_with('-')
                    || rest.starts_with('_')
            })
            .unwrap_or(false)
    })
}

/// 清理不再受 `strm_files` 索引管理的残留文件（主要是 Emby 生成的 .nfo / 图片，以及空目录残留）：
/// - 仍有受管文件的目录：删除已移除视频对应的 `.nfo` / 同主名图片 / 未索引 `.strm`，保留受管文件、
///   目录级元数据（tvshow.nfo / season.nfo / poster 等）以及仍受管视频的同主名附属文件；
/// - 子树下已没有任何受管文件的目录：只删除明确由 Emby/本工具生成的元数据/图片/`.strm` 文件，
///   保留用户自行放入的其它文件，并在目录为空时才删除目录（绝不 `remove_dir_all` 整棵未索引目录）。
/// 返回该目录子树是否包含受管文件。
fn is_generated_strm(path: &Path) -> bool {
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 2048];
    let Ok(n) = f.read(&mut buf) else {
        return false;
    };
    let text = String::from_utf8_lossy(&buf[..n]);
    text.contains("/playgy/") && (text.contains("http://") || text.contains("https://"))
}

fn sweep_orphans(
    dir: &Path,
    tracked: &HashSet<PathBuf>,
    managed_roots: &HashSet<PathBuf>,
    removed: &mut usize,
) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    let managed = managed_roots.iter().any(|root| dir.starts_with(root));
    let mut entries: Vec<(PathBuf, String, bool)> = Vec::new();
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else {
            continue;
        };
        entries.push((e.path(), e.file_name().to_string_lossy().to_string(), ft.is_dir()));
    }
    let mut has_tracked = false;
    let mut child_dirs: Vec<(PathBuf, bool)> = Vec::new();
    for (p, _name, is_dir) in &entries {
        if *is_dir {
            let child_has = sweep_orphans(p, tracked, managed_roots, removed);
            if child_has {
                has_tracked = true;
            }
            child_dirs.push((p.clone(), child_has));
        } else if tracked.contains(p) {
            has_tracked = true;
        }
    }
    let video_stems: Vec<String> = entries
        .iter()
        .filter(|(p, name, is_dir)| {
            !*is_dir && tracked.contains(p) && name.to_ascii_lowercase().ends_with(".strm")
        })
        .map(|(_, name, _)| {
            name.to_ascii_lowercase()
                .trim_end_matches(".strm")
                .to_string()
        })
        .collect();
    // 当前目录存在非生成物扩展名的用户文件/自建 .strm 时，未受管目录整体视为用户目录，不清理任何文件。
    let has_user_content = entries.iter().any(|(p, name, is_dir)| {
        if *is_dir || tracked.contains(p) {
            return false;
        }
        let lower = name.to_ascii_lowercase();
        let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
        if ext == "strm" {
            !is_generated_strm(p)
        } else {
            !is_emby_meta_ext(ext)
        }
    });
    // 非当前配置源目录的子树一律不删除文件（只递归统计受管文件），避免误删用户文件。
    if managed && (has_tracked || !has_user_content) {
        for (p, name, is_dir) in &entries {
            if *is_dir || tracked.contains(p) {
                continue;
            }
            let lower = name.to_ascii_lowercase();
            let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
            // 只处理明确可删除的生成物/元数据扩展名；用户自行放入的其它文件（.mkv/.ass/.txt 等）一律保留。
            if !(ext == "strm" || is_emby_meta_ext(ext)) {
                continue;
            }
            if ext == "strm" && !is_generated_strm(p) {
                // 仅删除本工具生成的 /playgy/ 播放地址 STRM，保护用户自建 .strm。
                continue;
            }
            if has_tracked {
                let stem = lower.rsplit_once('.').map(|(s, _)| s).unwrap_or(&lower);
                if is_folder_level_meta(stem) || owned_by_tracked_video(&lower, &video_stems) {
                    continue;
                }
            }
            if std::fs::remove_file(p).is_ok() {
                *removed += 1;
            }
        }
    }
    // 无受管文件的子目录只在其已经为空时用 remove_dir 移除；包含用户文件的目录保留。
    if managed {
        for (p, child_has) in child_dirs {
            if !child_has {
                let _ = std::fs::remove_dir(&p);
            }
        }
    }
    has_tracked
}

/// 同步收尾：清理不再被 `strm_files` 引用的 Emby 元数据（NFO/海报/剧照等）与空目录残留。
async fn cleanup_orphan_metadata(
    state: &AppState,
    strm_root: &Path,
    managed_roots: &HashSet<PathBuf>,
    stats: &mut SyncStats,
) {
    if !strm_root.is_dir() {
        return;
    }
    let rows: Vec<String> = match sqlx::query_scalar("SELECT local_path FROM strm_files")
        .fetch_all(&state.pool)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            stats.push_error(format!("读取 STRM 索引失败，跳过元数据清理：{e}"));
            return;
        }
    };
    let tracked: HashSet<PathBuf> = rows.into_iter().map(PathBuf::from).collect();
    let root = strm_root.to_path_buf();
    let managed = managed_roots.clone();
    let removed = tokio::task::spawn_blocking(move || {
        let mut removed = 0usize;
        let _ = sweep_orphans(&root, &tracked, &managed, &mut removed);
        removed
    })
    .await
    .unwrap_or(0);
    stats.removed += removed;
}

async fn remove_empty_subdirs_async(root: &Path) {
    let root = root.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || remove_empty_subdirs(&root)).await;
}

fn remove_empty_subdirs(root: &Path) {
    fn walk(dir: &Path) -> bool {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return false;
        };
        let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
        entries.sort();
        let mut has_entries = false;
        for p in entries {
            if p.is_dir() {
                if walk(&p) {
                    let _ = std::fs::remove_dir(&p);
                } else {
                    has_entries = true;
                }
            } else {
                has_entries = true;
            }
        }
        !has_entries
    }
    let _ = walk(root);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify_play_url_with_expiry() {
        let key = [7u8; 32];
        let exp = 2_000_000_000i64;
        let sig = sign_play(&key, "123456", 2048, exp);
        assert!(verify_play(&key, "123456", 2048, exp, &sig));
        assert!(!verify_play(&key, "123456", 2049, exp, &sig));
        assert!(!verify_play(&key, "123457", 2048, exp, &sig));
        assert!(!verify_play(&key, "123456", 2048, exp + 1, &sig));

        let url = play_url(
            "http://192.168.1.10:3000/",
            &key,
            "123456",
            2048,
            "测试 影片.mkv",
            exp,
        );
        assert!(url.starts_with("http://192.168.1.10:3000/playgy/123456/2048/"));
        assert!(url.contains(&format!("?exp={exp}&sig={sig}")));
        let (fid, size) = parse_play_target_from_str(&url).unwrap();
        assert_eq!(fid, "123456");
        assert_eq!(size, 2048);
    }

    #[test]
    fn play_signature_rejects_expired_and_tampered_urls() {
        let key = [9u8; 32];
        let now = 1_800_000_000i64;
        let exp = now + 3600;
        let sig = sign_play(&key, "file-1", 4096, exp);
        assert!(verify_play_at(&key, "file-1", 4096, exp, &sig, now));
        assert!(verify_play_at(&key, "file-1", 4096, exp, &sig, exp - 1));
        assert!(!verify_play_at(&key, "file-1", 4096, exp, &sig, exp));
        assert!(!verify_play_at(&key, "file-1", 4096, exp, &sig, exp + 1));
        // 修改过期时间/大小/文件 ID 或替换签名都必须失败
        assert!(!verify_play_at(&key, "file-1", 4096, exp + 1, &sig, now));
        assert!(!verify_play_at(&key, "file-1", 4097, exp, &sig, now));
        assert!(!verify_play_at(&key, "file-2", 4096, exp, &sig, now));
        assert!(!verify_play_at(&key, "file-1", 4096, exp, "not-a-valid-signature", now));
    }

    #[test]
    fn play_key_rotation_does_not_affect_settings_keys_and_invalidates_old_signatures() {
        let secret = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let rotated_secret = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
        let keys = crate::crypto::CryptoKeys::derive(secret);
        let rotated = crate::crypto::CryptoKeys::derive_with_play_secret(secret, Some(rotated_secret));
        assert_eq!(keys.settings, rotated.settings);
        assert_eq!(keys.legacy, rotated.legacy);
        assert_ne!(keys.play, rotated.play);

        let exp = 2_000_000_000i64;
        let old_sig = sign_play(&keys.play, "123456", 2048, exp);
        let old_url_sig = old_sig.clone();
        assert!(verify_play(&keys.play, "123456", 2048, exp, &old_sig));
        assert!(!verify_play(&rotated.play, "123456", 2048, exp, &old_url_sig));
        // settings 密钥不受 PLAYGY_SECRET 轮换影响
        let enc = crate::crypto::encrypt_secret(&keys.settings, "tmdb-key").unwrap();
        assert_eq!(crate::crypto::decrypt_secret(&rotated, &enc).unwrap(), "tmdb-key");
    }

    #[tokio::test]
    async fn play_rate_limiter_limits_burst_and_refills() {
        let limiter = PlayRateLimiter::with_limits(1000.0, 2.0);
        assert!(limiter.try_acquire().await);
        assert!(limiter.try_acquire().await);
        assert!(!limiter.try_acquire().await);
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        assert!(limiter.try_acquire().await);
    }

    #[test]
    fn play_url_ttl_env_is_parsed_and_clamped() {
        // 这里只验证默认值/范围函数不会 panic；不修改进程环境变量以免影响并行测试。
        let ttl = play_url_ttl_secs();
        assert!(ttl >= MIN_PLAY_URL_TTL_SECS && ttl <= MAX_PLAY_URL_TTL_SECS);
    }

    #[test]
    fn parse_play_url_variants() {
        assert_eq!(
            parse_play_target_from_str("http://host:3000/playgy/abc/123/name.mkv?sig=x").unwrap(),
            ("abc".to_string(), 123)
        );
        assert_eq!(
            parse_play_target_from_str("/playgy/999/1/a.mkv").unwrap(),
            ("999".to_string(), 1)
        );
        assert!(parse_play_target_from_str("http://host/other/1/2/x").is_none());
    }
    #[test]
    fn auto_sync_requires_toggle_sources_and_base_url() {
        let mut cfg = StrmSettings::default();
        assert!(!auto_sync_ready(&cfg), "default has no sources");
        cfg.base_url = "http://192.168.1.10:3000".into();
        cfg.sources = vec![StrmSource { id: "1".into(), name: "lib".into(), path: "/lib".into() }];
        assert!(auto_sync_ready(&cfg));
        cfg.auto_sync_library = false;
        assert!(!auto_sync_ready(&cfg));
        cfg.auto_sync_library = true;
        cfg.base_url = "  ".into();
        assert!(!auto_sync_ready(&cfg));
    }

    #[test]
    fn work_rel_path_in_source_handles_library_ancestor_and_subdir_sources() {
        let folder = "苍天有泪 (1998) [tmdb-107733]";
        assert_eq!(
            work_rel_path_in_source(
                "lib-id",
                "/来自：媒体库/library",
                "lib-id",
                "/来自：媒体库/library",
                "tv",
                "华语剧集",
                folder,
            ),
            Some(format!("TV Shows/华语剧集/{folder}"))
        );
        assert_eq!(
            work_rel_path_in_source(
                "lib-id",
                "/来自：媒体库/library",
                "lib-id",
                "/来自：媒体库/library/",
                "movie",
                "  ",
                "电影 (2024) [1]",
            ),
            Some("Movies/电影 (2024) [1]".to_string())
        );
        // 源目录为 library 的祖先（例如云盘根目录）时，相对路径包含 library 这段目录名。
        assert_eq!(
            work_rel_path_in_source(
                "lib-id",
                "/来自：媒体库/library",
                "root-id",
                "/来自：媒体库",
                "tv",
                "华语剧集",
                folder,
            ),
            Some(format!("library/TV Shows/华语剧集/{folder}"))
        );
        // 源目录为 library 的子目录时，相对路径从该子目录开始。
        assert_eq!(
            work_rel_path_in_source(
                "lib-id",
                "/lib",
                "sub-id",
                "/lib/TV Shows",
                "tv",
                "华语剧集",
                folder,
            ),
            Some(format!("华语剧集/{folder}"))
        );
        assert_eq!(
            work_rel_path_in_source("lib-id", "/lib", "other-id", "/other", "tv", "剧集", folder),
            None
        );
        assert_eq!(
            work_rel_path_in_source("lib-id", "/lib", "lib-id", "/lib", "tv", "", "  "),
            None
        );
    }

    #[test]
    fn sweep_orphans_cleans_sidecar_metadata_and_orphan_dirs() {
        let base = std::env::temp_dir().join(format!("gymedia-strm-sweep-{}", uuid::Uuid::new_v4().simple()));
        let show = base.join("library/Show (2024) [1]");
        let season1 = show.join("Season 01");
        let season2 = show.join("Season 02");
        let old_show = base.join("library/Old Show (2010) [2]");
        let old_season = old_show.join("Season 01");
        std::fs::create_dir_all(&season1).unwrap();
        std::fs::create_dir_all(&season2).unwrap();
        std::fs::create_dir_all(&old_season).unwrap();
        let w = |p: &Path, s: &str| std::fs::write(p, s).unwrap();
        let ep1 = season1.join("Show - S01E01.mkv.strm");
        w(&ep1, "strm");
        w(&season1.join("Show - S01E01.mkv.nfo"), "nfo");
        w(&season1.join("Show - S01E01.mkv-thumb.jpg"), "jpg");
        w(&season1.join("Show - S01E02.mkv.nfo"), "stale nfo");
        w(&season1.join("Show - S01E02.mkv-thumb.jpg"), "stale jpg");
        w(
            &season1.join("Show - S01E02.mkv.strm"),
            "http://example.test/playgy/1/2/a",
        );
        w(&season1.join("season.nfo"), "season meta");
        w(&show.join("tvshow.nfo"), "show meta");
        w(&show.join("poster.jpg"), "poster");
        w(&show.join("season01-poster.jpg"), "season poster");
        let ep3 = season2.join("Show - S02E01.mkv.strm");
        w(&ep3, "strm");
        w(&season2.join("Show - S02E01.mkv.nfo"), "nfo");
        let actors = season2.join(".actors").join("person");
        std::fs::create_dir_all(&actors).unwrap();
        w(&actors.join("actor.jpg"), "actor");
        w(&old_show.join("tvshow.nfo"), "old");
        w(&old_show.join("poster.jpg"), "old poster");
        w(&old_show.join("old.strm"), "https://example.test/playgy/1/2/old");
        w(&old_season.join("Old - S01E01.mkv.nfo"), "old ep nfo");

        let tracked: HashSet<PathBuf> = [ep1.clone(), ep3.clone()].into_iter().collect();
        let managed: HashSet<PathBuf> = [base.join("library")].into_iter().collect();
        let mut removed = 0usize;
        let has = sweep_orphans(&base, &tracked, &managed, &mut removed);
        assert!(has);
        assert_eq!(
            removed, 8,
            "stale ep sidecars(2)+stale strm(1)+old show nfo/poster/strm/ep nfo(4)+actor image(1)"
        );
        assert!(ep1.exists() && ep3.exists());
        assert!(season1.join("Show - S01E01.mkv.nfo").exists());
        assert!(season1.join("Show - S01E01.mkv-thumb.jpg").exists());
        assert!(season1.join("season.nfo").exists());
        assert!(show.join("tvshow.nfo").exists());
        assert!(show.join("poster.jpg").exists());
        assert!(show.join("season01-poster.jpg").exists());
        assert!(!season1.join("Show - S01E02.mkv.nfo").exists());
        assert!(!season1.join("Show - S01E02.mkv-thumb.jpg").exists());
        assert!(!season1.join("Show - S01E02.mkv.strm").exists());
        assert!(!season2.join(".actors").exists());
        assert!(!old_show.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sweep_orphans_preserves_user_files_in_unindexed_dirs() {
        let base = std::env::temp_dir().join(format!(
            "gymedia-strm-preserve-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let orphan = base.join("library/Old Show");
        let nested = orphan.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(orphan.join("tvshow.nfo"), "nfo").unwrap();
        std::fs::write(orphan.join("poster.jpg"), "jpg").unwrap();
        std::fs::write(orphan.join("user_notes.txt"), "keep me").unwrap();
        std::fs::write(orphan.join("home_video.mkv"), "keep me too").unwrap();
        std::fs::write(orphan.join("user.strm"), "custom user strm").unwrap();
        std::fs::write(
            orphan.join("generated.strm"),
            "http://example.test/playgy/1/2/a",
        )
        .unwrap();
        std::fs::write(nested.join("readme.md"), "keep nested").unwrap();

        let tracked: HashSet<PathBuf> = HashSet::new();
        // 1) 非当前配置源目录的子树：不删除任何文件，即使是 .nfo/.jpg 等生成物扩展名
        let mut removed = 0usize;
        let no_managed: HashSet<PathBuf> = HashSet::new();
        let has = sweep_orphans(&base, &tracked, &no_managed, &mut removed);
        assert!(!has);
        assert_eq!(removed, 0);
        assert!(orphan.join("tvshow.nfo").exists());
        assert!(orphan.join("poster.jpg").exists());

        // 2) 当前配置源目录内但目录含用户自建文件（含 .strm）：整个未受管目录视为用户目录，全部保留
        let managed: HashSet<PathBuf> = [base.join("library")].into_iter().collect();
        let has = sweep_orphans(&base, &tracked, &managed, &mut removed);
        assert!(!has);
        assert_eq!(removed, 0, "directory with user content must be preserved untouched");
        assert!(orphan.join("tvshow.nfo").exists());
        assert!(orphan.join("poster.jpg").exists());
        assert!(orphan.join("generated.strm").exists());
        assert!(orphan.join("user_notes.txt").exists());
        assert!(orphan.join("home_video.mkv").exists());
        assert!(orphan.join("user.strm").exists());
        assert!(nested.join("readme.md").exists());
        assert!(orphan.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn is_within_rejects_outside_root_and_root_itself() {
        let base = std::env::temp_dir().join(format!(
            "gymedia-strm-within-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let root = base.join("root");
        let outside = base.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let inside_file = root.join("a.strm");
        let outside_file = outside.join("b.strm");
        std::fs::write(&inside_file, "x").unwrap();
        std::fs::write(&outside_file, "x").unwrap();
        assert!(is_within(&root, &inside_file));
        assert!(!is_within(&root, &outside_file));
        assert!(!is_within(&root, &root));
        assert!(!is_within(&root, &root.join("does-not-exist.strm")));
        let _ = std::fs::remove_dir_all(&base);
    }
}
