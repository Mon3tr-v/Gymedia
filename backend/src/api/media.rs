use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use once_cell::sync::Lazy;
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::models::{ActivityLogRow, AlertRow, MediaFileRow, TaskRow};
use crate::ops;
use crate::pipeline;
use crate::settings;
use crate::state::AppState;
use crate::tmdb::TmdbClient;

async fn load_counts(pool: &sqlx::PgPool) -> AppResult<Value> {
    let row: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT \
         (SELECT COUNT(*) FROM works WHERE status = 'staged'), \
         (SELECT COUNT(*) FROM works WHERE status = 'incomplete'), \
         (SELECT COUNT(*) FROM works WHERE status = 'library'), \
         (SELECT COUNT(*) FROM media_files WHERE status = 'failed')",
    )
    .fetch_one(pool)
    .await?;
    Ok(json!({
        "staged": row.0,
        "incomplete": row.1,
        "library": row.2,
        "failed": row.3,
    }))
}

/// Lightweight counts for the global sidebar badges (avoids fetching full dashboard data on every SSE event).
pub async fn counts(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let stats = load_counts(&state.pool).await?;
    Ok(Json(json!({ "stats": stats })))
}

pub async fn dashboard(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let counts = load_counts(&state.pool).await?;
    let staged = counts["staged"].as_i64().unwrap_or(0);
    let incomplete = counts["incomplete"].as_i64().unwrap_or(0);
    let library = counts["library"].as_i64().unwrap_or(0);
    let failed = counts["failed"].as_i64().unwrap_or(0);
    let needs_attention: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM works WHERE needs_attention = true AND status <> 'library'",
    )
    .fetch_one(&state.pool)
    .await?;
    let alerts_unread: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM alerts WHERE read = false")
        .fetch_one(&state.pool)
        .await?;
    let alerts: Vec<AlertRow> = sqlx::query_as("SELECT * FROM alerts ORDER BY id DESC LIMIT 6")
        .fetch_all(&state.pool)
        .await?;
    let logs: Vec<ActivityLogRow> =
        sqlx::query_as("SELECT * FROM activity_logs ORDER BY id DESC LIMIT 14")
            .fetch_all(&state.pool)
            .await?;
    let active_task: Option<TaskRow> = sqlx::query_as(
        "SELECT * FROM tasks WHERE status = 'running' ORDER BY id DESC LIMIT 1",
    )
    .fetch_optional(&state.pool)
    .await?;
    let last_task: Option<TaskRow> =
        sqlx::query_as("SELECT * FROM tasks ORDER BY id DESC LIMIT 1")
            .fetch_optional(&state.pool)
            .await?;

    let session = state.guangya.session().await;
    let storage = if session.logged_in() {
        state.guangya.assets_cached().await.ok().map(|d| {
            json!({
                "total": d["totalSpaceSize"].as_i64().unwrap_or(0),
                "used": d["usedSpaceSize"].as_i64().unwrap_or(0),
            })
        })
    } else {
        None
    };
    Ok(Json(json!({
        "stats": {
            "staged": staged,
            "incomplete": incomplete,
            "library": library,
            "failed": failed,
            "needsAttention": needs_attention,
        },
        "alertsUnread": alerts_unread,
        "alerts": alerts,
        "logs": logs,
        "activeTask": active_task,
        "lastTask": last_task,
        "storage": storage,
        "guangya": {
            "loggedIn": session.logged_in(),
            "user": session.user,
            "expiresAt": session.expires_at,
        }
    })))
}

pub async fn start_scan(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let task = pipeline::start_scan(state).await?;
    Ok(Json(json!({ "task": task })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TasksQuery {
    pub limit: Option<i64>,
}

pub async fn list_tasks(
    State(state): State<AppState>,
    Query(q): Query<TasksQuery>,
) -> AppResult<Json<Value>> {
    let limit = q.limit.unwrap_or(15).clamp(1, 100);
    let tasks: Vec<TaskRow> =
        sqlx::query_as("SELECT * FROM tasks ORDER BY id DESC LIMIT $1")
            .bind(limit)
            .fetch_all(&state.pool)
            .await?;
    Ok(Json(json!({ "tasks": tasks })))
}

pub async fn get_task(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> AppResult<Json<Value>> {
    let task = pipeline::get_task(&state.pool, id).await?;
    Ok(Json(json!({ "task": task })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaQuery {
    pub status: Option<String>,
    pub page: Option<i64>,
    pub page_size: Option<i64>,
}

pub async fn list_media(
    State(state): State<AppState>,
    Query(q): Query<MediaQuery>,
) -> AppResult<Json<Value>> {
    let status = q.status.unwrap_or_else(|| "failed".into());
    let page = q.page.unwrap_or(1).max(1);
    let page_size = q.page_size.unwrap_or(20).clamp(1, 100);
    let offset = (page - 1) * page_size;
    let (items, total): (Vec<MediaFileRow>, i64) = if status == "all" {
        let items: Vec<MediaFileRow> = sqlx::query_as(
            "SELECT * FROM media_files ORDER BY updated_at DESC, id DESC LIMIT $1 OFFSET $2",
        )
        .bind(page_size)
        .bind(offset)
        .fetch_all(&state.pool)
        .await?;
        let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM media_files")
            .fetch_one(&state.pool)
            .await?;
        (items, total)
    } else {
        let items: Vec<MediaFileRow> = sqlx::query_as(
            "SELECT * FROM media_files WHERE status = $1 ORDER BY updated_at DESC, id DESC LIMIT $2 OFFSET $3",
        )
        .bind(&status)
        .bind(page_size)
        .bind(offset)
        .fetch_all(&state.pool)
        .await?;
        let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM media_files WHERE status = $1")
            .bind(&status)
            .fetch_one(&state.pool)
            .await?;
        (items, total)
    };
    Ok(Json(json!({
        "items": items,
        "total": total,
        "page": page,
        "pageSize": page_size,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TmdbSearchQuery {
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub query: Option<String>,
    pub year: Option<i32>,
}

/// Protected TMDB keyword search for the manual re-match dialog.
pub async fn tmdb_search(
    State(state): State<AppState>,
    Query(q): Query<TmdbSearchQuery>,
) -> AppResult<Json<Value>> {
    let kind = q.kind.unwrap_or_else(|| "movie".into());
    if kind != "movie" && kind != "tv" {
        return Err(AppError::bad("type 仅支持 movie 或 tv"));
    }
    let query = q.query.unwrap_or_default();
    let results = pipeline::search_tmdb(&state, &kind, &query, q.year).await?;
    Ok(Json(json!({ "results": results })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RematchReq {
    pub tmdb_type: Option<String>,
    pub tmdb_id: Option<i64>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
}

pub async fn rematch(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(req): Json<RematchReq>,
) -> AppResult<Json<Value>> {
    let ttype = req.tmdb_type.as_deref().unwrap_or("");
    let tid = req.tmdb_id.unwrap_or(0);
    if (ttype != "movie" && ttype != "tv") || tid <= 0 {
        return Err(AppError::bad("请提供有效的 tmdbType（movie/tv）与 tmdbId"));
    }
    let row = pipeline::get_media(&state, id).await?;
    let (job, created) = ops::create_job(
        &state,
        "rematch_media",
        format!("重新匹配：{}", row.name),
        1,
        Some(format!("rematch:{id}")),
        json!({ "mediaId": id, "name": row.name, "tmdbType": ttype, "tmdbId": tid }),
    )
    .await?;
    if created {
        let st = state.clone();
        let jid = job.id.clone();
        let ttype = ttype.to_string();
        let season = req.season;
        let episode = req.episode;
        let file_name = row.name.clone();
        let old_parent = row.parent_id.clone();
        tokio::spawn(async move {
            ops::update_job(&st, &jid, |j| j.current = format!("排队中：{file_name}")).await;
            let _gate = st.cloud_write_gate.clone().acquire_owned().await.ok();
            ops::update_job(&st, &jid, |j| j.current = format!("正在重新匹配：{file_name}")).await;
            let res = pipeline::rematch_media(
                &st,
                id,
                true,
                Some(ttype.as_str()),
                Some(tid),
                season,
                episode,
            )
            .await;
            finish_media_job(&st, &jid, id, "重新匹配", old_parent, res).await;
        });
    }
    Ok(Json(json!({ "job": job })))
}

pub async fn retry(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    let row = pipeline::get_media(&state, id).await?;
    if row.status != "failed" {
        return Err(AppError::bad("仅失败项支持重试；其它文件请使用手动重新匹配"));
    }
    let (job, created) = ops::create_job(
        &state,
        "retry_media",
        format!("重试：{}", row.name),
        1,
        Some(format!("retry:{id}")),
        json!({ "mediaId": id, "name": row.name }),
    )
    .await?;
    if created {
        let st = state.clone();
        let jid = job.id.clone();
        let file_name = row.name.clone();
        let old_parent = row.parent_id.clone();
        tokio::spawn(async move {
            ops::update_job(&st, &jid, |j| j.current = format!("排队中：{file_name}")).await;
            let _gate = st.cloud_write_gate.clone().acquire_owned().await.ok();
            ops::update_job(&st, &jid, |j| j.current = format!("正在重试：{file_name}")).await;
            let res = pipeline::rematch_media(&st, id, false, None, None, None, None).await;
            finish_media_job(&st, &jid, id, "重试", old_parent, res).await;
        });
    }
    Ok(Json(json!({ "job": job })))
}

/// 单条重试/重新匹配完成后的统一收尾：清理空目录、更新进度、结束任务并广播事件。
async fn finish_media_job(
    state: &AppState,
    job_id: &str,
    media_id: i64,
    verb: &str,
    old_parent_id: String,
    result: AppResult<MediaFileRow>,
) {
    match result {
        Ok(row) => {
            ops::update_job(state, job_id, |j| j.current = "清理空目录…".into()).await;
            // 只沿旧父目录向上清理空目录（等价于扫描的按需清理），不再全盘 DFS
            let _ = pipeline::works::cleanup_old_parent_upward(state, &old_parent_id).await;
            let success = !matches!(row.status.as_str(), "failed" | "pending" | "probing");
            let result_meta = json!({
                "mediaId": media_id,
                "status": row.status,
                "name": row.name,
                "renamedName": row.renamed_name,
                "error": row.failure_reason,
            });
            if success {
                ops::update_job(state, job_id, |j| {
                    j.processed = 1;
                    j.succeeded = 1;
                })
                .await;
                let name = row.renamed_name.clone().unwrap_or_else(|| row.name.clone());
                ops::finish_job(state, job_id, "success", format!("{verb}成功：{name}"), result_meta)
                    .await;
            } else {
                ops::update_job(state, job_id, |j| {
                    j.processed = 1;
                    j.failed = 1;
                })
                .await;
                let reason = row
                    .failure_reason
                    .clone()
                    .unwrap_or_else(|| "未知原因".into());
                ops::finish_job(
                    state,
                    job_id,
                    "failed",
                    format!("{verb}失败：{reason}"),
                    result_meta,
                )
                .await;
            }
        }
        Err(e) => {
            ops::update_job(state, job_id, |j| {
                j.processed = 1;
                j.failed = 1;
            })
            .await;
            let reason = e.to_string();
            ops::finish_job(
                state,
                job_id,
                "failed",
                format!("{verb}失败：{reason}"),
                json!({ "mediaId": media_id, "error": reason }),
            )
            .await;
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteMediaQuery {
    pub delete_files: Option<bool>,
}

/// 删除失败项记录（后台任务）；`?deleteFiles=true` 时同时删除云盘上的失败文件及关联伴随文件。
pub async fn delete_media(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<DeleteMediaQuery>,
) -> AppResult<Json<Value>> {
    let delete_files = q.delete_files.unwrap_or(false);
    let row = pipeline::get_media(&state, id).await?;
    if row.status != "failed" {
        return Err(AppError::bad("仅失败项支持删除记录"));
    }
    let title = if delete_files {
        format!("删除失败项（含云盘文件）：{}", row.name)
    } else {
        format!("删除失败项：{}", row.name)
    };
    let (job, created) = ops::create_job(
        &state,
        "delete_media",
        title,
        1,
        Some(format!("delete_media:{id}")),
        json!({ "mediaId": id, "name": row.name, "deleteFiles": delete_files }),
    )
    .await?;
    if created {
        let st = state.clone();
        let jid = job.id.clone();
        let file_name = row.name.clone();
        tokio::spawn(async move {
            ops::update_job(&st, &jid, |j| j.current = format!("排队中：{file_name}")).await;
            let _gate = st.cloud_write_gate.clone().acquire_owned().await.ok();
            ops::update_job(&st, &jid, |j| {
                j.current = if delete_files {
                    format!("正在删除云盘文件及关联字幕：{file_name}")
                } else {
                    format!("正在删除失败项记录：{file_name}")
                };
            })
            .await;
            match crate::pipeline::works::delete_failed_media(&st, id, delete_files).await {
                Ok(res) => {
                    ops::update_job(&st, &jid, |j| {
                        j.processed = 1;
                        j.succeeded = 1;
                    })
                    .await;
                    let msg = if delete_files {
                        "已删除失败项（含云盘文件）"
                    } else {
                        "已删除失败项"
                    };
                    ops::finish_job(&st, &jid, "success", msg.into(), res).await;
                }
                Err(e) => {
                    ops::update_job(&st, &jid, |j| {
                        j.processed = 1;
                        j.failed = 1;
                    })
                    .await;
                    let reason = e.to_string();
                    ops::finish_job(
                        &st,
                        &jid,
                        "failed",
                        format!("删除失败项失败：{reason}"),
                        json!({ "mediaId": id, "error": reason }),
                    )
                    .await;
                }
            }
        });
    }
    Ok(Json(json!({ "job": job })))
}

/// 启动失败项「全部重试」后台任务；同一时刻只允许一个任务（运行中返回已有任务）。
pub async fn retry_all_failed(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let job = pipeline::start_retry_all_failed(state).await?;
    Ok(Json(json!({ "job": job })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertsQuery {
    pub unread_only: Option<bool>,
}

pub async fn list_alerts(
    State(state): State<AppState>,
    Query(q): Query<AlertsQuery>,
) -> AppResult<Json<Value>> {
    let unread_only = q.unread_only.unwrap_or(false);
    let alerts: Vec<AlertRow> = if unread_only {
        sqlx::query_as("SELECT * FROM alerts WHERE read = false ORDER BY id DESC LIMIT 100")
            .fetch_all(&state.pool)
            .await?
    } else {
        sqlx::query_as("SELECT * FROM alerts ORDER BY id DESC LIMIT 100")
            .fetch_all(&state.pool)
            .await?
    };
    let unread: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM alerts WHERE read = false")
        .fetch_one(&state.pool)
        .await?;
    Ok(Json(json!({ "alerts": alerts, "unread": unread })))
}

pub async fn read_alert(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    sqlx::query("UPDATE alerts SET read = true WHERE id = $1")
        .bind(id)
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn read_all_alerts(State(state): State<AppState>) -> AppResult<Json<Value>> {
    sqlx::query("UPDATE alerts SET read = true WHERE read = false")
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({ "ok": true })))
}

// ---------- TMDB image proxy (public, used by <img>) ----------

static RE_IMG_PATH: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^/[A-Za-z0-9_\-]+\.(jpg|jpeg|png|webp|svg)$").unwrap());
const IMG_SIZES: &[&str] = &["w92", "w154", "w185", "w300", "w342", "w500", "w780", "original"];
/// 公开图片代理的 TMDB 客户端短期缓存，避免每张海报都读 DB + 新建 reqwest Client。
const IMAGE_CLIENT_TTL: std::time::Duration = std::time::Duration::from_secs(30);
static IMAGE_CLIENT_CACHE: Lazy<std::sync::Mutex<Option<(std::time::Instant, TmdbClient)>>> =
    Lazy::new(|| std::sync::Mutex::new(None));

pub fn clear_public_image_client_cache() {
    if let Ok(mut guard) = IMAGE_CLIENT_CACHE.lock() {
        *guard = None;
    }
}

async fn public_image_client(state: &AppState) -> AppResult<TmdbClient> {
    {
        if let Ok(guard) = IMAGE_CLIENT_CACHE.lock() {
            if let Some((at, client)) = guard.as_ref() {
                if at.elapsed() < IMAGE_CLIENT_TTL {
                    return Ok(client.clone());
                }
            }
        }
    }
    let t = settings::load_tmdb(&state.pool, &state.crypto_keys).await?;
    let client = TmdbClient::new(&t)?;
    if let Ok(mut guard) = IMAGE_CLIENT_CACHE.lock() {
        *guard = Some((std::time::Instant::now(), client.clone()));
    }
    Ok(client)
}

#[derive(Debug, Deserialize)]
pub struct ImageQuery {
    pub path: String,
    pub size: Option<String>,
}

pub async fn public_image(
    State(state): State<AppState>,
    Query(q): Query<ImageQuery>,
) -> AppResult<Response> {
    if !RE_IMG_PATH.is_match(&q.path) || q.path.contains("..") {
        return Err(AppError::bad("无效的图片路径"));
    }
    let size = q.size.unwrap_or_else(|| "w342".into());
    if !IMG_SIZES.contains(&size.as_str()) {
        return Err(AppError::bad("无效的图片尺寸"));
    }
    let client = public_image_client(&state).await?;
    let (content_type, bytes) = client.fetch_image(&size, &q.path).await?;
    let mut headers = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&content_type) {
        headers.insert(header::CONTENT_TYPE, v);
    }
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=86400"),
    );
    Ok((StatusCode::OK, headers, bytes).into_response())
}
