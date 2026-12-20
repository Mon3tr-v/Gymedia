use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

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
use crate::settings::{self, StrmSettings, StrmSource};
use crate::state::AppState;

const SUB_EXTS: &[&str] = &["ass", "ssa", "srt", "sup", "sub", "idx", "vtt"];
const AUDIO_EXTS: &[&str] = &["mka", "flac", "opus", "aac", "ac3", "eac3", "dts", "thd", "m4a", "mp3", "wav"];
const FONT_EXTS: &[&str] = &["ttf", "otf", "ttc", "woff", "woff2"];
const EXTRA_EXTS: &[&str] = &["nfo", "jpg", "jpeg", "png", "webp", "bmp"];
const MAX_ERRORS: usize = 30;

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

fn play_key(crypto_key: &[u8; 32]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(crypto_key);
    h.update(b"gymedia-strm-play-v1");
    h.finalize().into()
}

pub fn sign_play(crypto_key: &[u8; 32], file_id: &str, size: i64) -> String {
    let key = play_key(crypto_key);
    let msg = format!("{file_id}\n{size}");
    hex::encode(hmac_sha256(&key, msg.as_bytes()))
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

pub fn verify_play(crypto_key: &[u8; 32], file_id: &str, size: i64, sig: &str) -> bool {
    let expect = sign_play(crypto_key, file_id, size);
    constant_time_eq(&expect, &sig.trim().to_lowercase())
}

pub fn play_url(base_url: &str, crypto_key: &[u8; 32], file_id: &str, size: i64, filename: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    let sig = sign_play(crypto_key, file_id, size);
    format!(
        "{base}/playgy/{file_id}/{size}/{}?sig={sig}",
        urlencoding::encode(filename)
    )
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

/// 播放网关共用实现（主站 /playgy 与内置 Emby 反代 /playgy 共用）：
/// 校验 HMAC 签名后实时向光鸭换取直链并返回 302，不暴露光鸭 token 与签名直链。
pub async fn playgy_response(state: &AppState, file_id: &str, size: i64, sig: &str) -> Response {
    if !verify_play(&state.crypto_key, file_id, size, sig) {
        return plain_text(StatusCode::FORBIDDEN, "invalid signature");
    }
    if file_id.is_empty() || file_id.len() > 128 {
        return plain_text(StatusCode::BAD_REQUEST, "invalid file id");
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
    let running = state.strm_running.load(Ordering::SeqCst);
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

/// 作品确认入库后调用：若开启「入库后自动同步」则后台启动一次 STRM 同步（同步内容跟随已保存的同步内容开关）。
/// 返回是否成功启动；已有同步进行中时返回 false。
pub async fn spawn_library_auto_sync(state: &AppState) -> bool {
    let Ok(cfg) = settings::load_strm(&state.pool, &state.crypto_key).await else {
        return false;
    };
    if !auto_sync_ready(&cfg) {
        return false;
    }
    spawn_sync(state.clone())
}

/// Starts a background sync if none is running. Returns false when already running.
pub fn spawn_sync(state: AppState) -> bool {
    if state
        .strm_running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return false;
    }
    tokio::spawn(async move {
        let payload = match run_sync(&state).await {
            Ok(stats) => json!({
                "ok": stats.error_count == 0,
                "finishedAt": Utc::now().to_rfc3339(),
                "stats": stats,
                "message": if stats.error_count == 0 { "同步完成".to_string() } else { format!("同步完成，但有 {} 个错误", stats.error_count) },
            }),
            Err(e) => json!({
                "ok": false,
                "finishedAt": Utc::now().to_rfc3339(),
                "message": e.to_string(),
            }),
        };
        let _ = settings::set_raw(&state.pool, "strm_status", payload).await;
        state.strm_running.store(false, Ordering::SeqCst);
    });
    true
}

pub async fn run_sync(state: &AppState) -> AppResult<SyncStats> {
    let cfg = settings::load_strm(&state.pool, &state.crypto_key).await?;
    let strm_root = PathBuf::from(&cfg.data_dir).join("strm");
    if cfg.sources.is_empty() {
        // No sources configured: clean up files generated by previously removed sources.
        let mut stats = SyncStats::default();
        let active: HashSet<String> = HashSet::new();
        cleanup_removed_sources(state, &strm_root, &active, &mut stats).await;
        cleanup_orphan_metadata(state, &strm_root, &mut stats).await;
        remove_empty_subdirs(&strm_root);
        return Ok(stats);
    }
    if cfg.base_url.trim().is_empty() {
        return Err(AppError::bad("请先填写外部访问地址"));
    }
    tokio::fs::create_dir_all(&strm_root)
        .await
        .map_err(|e| AppError::internal(format!("创建 STRM 输出目录失败：{e}")))?;

    let mut stats = SyncStats::default();
    let mut font_lib = if cfg.embed_ass_fonts {
        let local_font_dir = Path::new(cfg.local_font_dir.trim());
        let local_font = if cfg.local_font_dir.trim().is_empty() {
            None
        } else {
            Some(local_font_dir)
        };
        let mut lib = FontLibrary::new(Path::new(&cfg.data_dir), local_font);
        match lib.scan_local() {
            Ok(n) => {
                if n > 0 {
                    tracing::info!("strm: loaded {n} local fonts for ASS embedding");
                }
            }
            Err(e) => stats.push_error(format!("扫描本地字体目录失败：{e}")),
        }
        Some(lib)
    } else {
        None
    };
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
        remove_empty_subdirs(&out_root);
    }

    cleanup_removed_sources(state, &strm_root, &active, &mut stats).await;
    cleanup_orphan_metadata(state, &strm_root, &mut stats).await;
    remove_empty_subdirs(&strm_root);
    Ok(stats)
}

async fn sync_source(
    state: &AppState,
    cfg: &StrmSettings,
    src: &StrmSource,
    out_root: &Path,
    strm_root: &Path,
    mut font_lib: Option<&mut FontLibrary>,
    stats: &mut SyncStats,
) -> Result<(), String> {
    let (desired_list, listing_ok, cloud_fonts) = collect_desired(state, cfg, src, stats).await;
    if let Some(lib) = font_lib.as_deref_mut() {
        lib.add_cloud_fonts(cloud_fonts);
    }

    // De-dup by rel_path (keep last)
    let mut desired_map: HashMap<String, DesiredItem> = HashMap::new();
    for item in desired_list {
        desired_map.insert(item.rel_path.clone(), item);
    }

    let existing_rows: Vec<StrmRow> = sqlx::query_as("SELECT * FROM strm_files WHERE source_id = $1")
        .bind(&src.id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| format!("读取本地 STRM 索引失败：{e}"))?;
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
    let mut out: Vec<DesiredItem> = Vec::new();
    let mut fonts: Vec<CloudFontAsset> = Vec::new();
    let mut listing_ok = true;
    let mut stack: Vec<(String, String, bool)> = vec![(source.id.clone(), String::new(), false)];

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
                    if !FONT_EXTS.contains(&ext.as_str()) {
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
        for (f, stem) in &video_files {
            let content = play_url(
                &cfg.base_url,
                &state.crypto_key,
                &f.file_id,
                f.file_size,
                &f.file_name,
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
                let (kind, enabled) = if SUB_EXTS.contains(&ext.as_str()) {
                    ("subtitle", true)
                } else if AUDIO_EXTS.contains(&ext.as_str()) {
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

fn safe_join(root: &Path, rel: &str) -> Option<PathBuf> {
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
    path.starts_with(root) && path != root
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

/// 清理不再受 `strm_files` 索引管理的残留文件（主要是 Emby 生成的 .nfo / 图片，以及整目录残留）：
/// - 子树下已没有任何受管文件的目录：删除其中全部文件并移除目录（如已删除作品/已移除源留下的 NFO/海报目录）；
/// - 仍有受管文件的目录：删除已移除视频对应的 `.nfo` / 同主名图片 / 未索引 `.strm`，保留受管文件、
///   目录级元数据（tvshow.nfo / season.nfo / poster 等）以及仍受管视频的同主名附属文件。
/// 返回该目录子树是否包含受管文件。
fn sweep_orphans(dir: &Path, tracked: &HashSet<PathBuf>, removed: &mut usize) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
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
            let child_has = sweep_orphans(p, tracked, removed);
            if child_has {
                has_tracked = true;
            }
            child_dirs.push((p.clone(), child_has));
        } else if tracked.contains(p) {
            has_tracked = true;
        }
    }
    // 无受管文件的子目录：递归清理后整目录移除
    for (p, child_has) in child_dirs {
        if !child_has {
            let _ = std::fs::remove_dir_all(&p);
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
    for (p, name, is_dir) in &entries {
        if *is_dir || tracked.contains(p) {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if has_tracked {
            let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
            let removable = ext == "strm" || is_emby_meta_ext(ext);
            if !removable {
                continue;
            }
            let stem = lower.rsplit_once('.').map(|(s, _)| s).unwrap_or(&lower);
            if is_folder_level_meta(stem) || owned_by_tracked_video(&lower, &video_stems) {
                continue;
            }
        }
        if std::fs::remove_file(p).is_ok() {
            *removed += 1;
        }
    }
    has_tracked
}

/// 同步收尾：清理不再被 `strm_files` 引用的 Emby 元数据（NFO/海报/剧照等）与空目录残留。
async fn cleanup_orphan_metadata(state: &AppState, strm_root: &Path, stats: &mut SyncStats) {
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
    let mut removed = 0usize;
    let _ = sweep_orphans(strm_root, &tracked, &mut removed);
    stats.removed += removed;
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
    fn sign_and_verify_play_url() {
        let key = [7u8; 32];
        let sig = sign_play(&key, "123456", 2048);
        assert!(verify_play(&key, "123456", 2048, &sig));
        assert!(!verify_play(&key, "123456", 2049, &sig));
        assert!(!verify_play(&key, "123457", 2048, &sig));

        let url = play_url("http://192.168.1.10:3000/", &key, "123456", 2048, "测试 影片.mkv");
        assert!(url.starts_with("http://192.168.1.10:3000/playgy/123456/2048/"));
        assert!(url.contains("?sig="));
        let (fid, size) = parse_play_target_from_str(&url).unwrap();
        assert_eq!(fid, "123456");
        assert_eq!(size, 2048);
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
        w(&season1.join("Show - S01E02.mkv.strm"), "stale strm");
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
        w(&old_season.join("Old - S01E01.mkv.nfo"), "old ep nfo");

        let tracked: HashSet<PathBuf> = [ep1.clone(), ep3.clone()].into_iter().collect();
        let mut removed = 0usize;
        let has = sweep_orphans(&base, &tracked, &mut removed);
        assert!(has);
        assert_eq!(removed, 7, "stale ep sidecars(2)+stale strm(1)+old show nfo/poster/ep nfo(3)+actor image(1)");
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

}
