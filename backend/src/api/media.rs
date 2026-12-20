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
use crate::pipeline;
use crate::settings;
use crate::state::AppState;
use crate::tmdb::TmdbClient;

pub async fn dashboard(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let staged: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM works WHERE status = 'staged'")
        .fetch_one(&state.pool)
        .await?;
    let incomplete: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM works WHERE status = 'incomplete'")
        .fetch_one(&state.pool)
        .await?;
    let library: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM works WHERE status = 'library'")
        .fetch_one(&state.pool)
        .await?;
    let failed: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM media_files WHERE status = 'failed'")
        .fetch_one(&state.pool)
        .await?;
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
        state.guangya.assets().await.ok().map(|d| {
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
    let row = pipeline::rematch_media(
        &state,
        id,
        true,
        req.tmdb_type.as_deref(),
        req.tmdb_id,
        req.season,
        req.episode,
    )
    .await?;
    let _ = pipeline::works::cleanup_flow_dirs(&state).await;
    Ok(Json(json!({ "item": row })))
}

pub async fn retry(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    let row = pipeline::rematch_media(&state, id, false, None, None, None, None).await?;
    let _ = pipeline::works::cleanup_flow_dirs(&state).await;
    Ok(Json(json!({ "item": row })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteMediaQuery {
    pub delete_files: Option<bool>,
}

/// 删除失败项记录；`?deleteFiles=true` 时同时删除云盘上的失败文件及关联伴随文件。
pub async fn delete_media(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<DeleteMediaQuery>,
) -> AppResult<Json<Value>> {
    let res = crate::pipeline::works::delete_failed_media(&state, id, q.delete_files.unwrap_or(false)).await?;
    Ok(Json(res))
}

/// 启动失败项「全部重试」后台任务；同一时刻只允许一个任务。
pub async fn retry_all_failed(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let progress = pipeline::start_retry_all_failed(state).await?;
    Ok(Json(json!({ "retry": progress })))
}

/// 查询失败项「全部重试」进度（Failed 页轮询 / 重新打开页面时恢复按钮状态）。
pub async fn retry_all_failed_status(State(state): State<AppState>) -> Json<Value> {
    let progress = state.retry_batch.snapshot().await;
    Json(json!({ "retry": progress }))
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
    let t = settings::load_tmdb(&state.pool, &state.crypto_key).await?;
    let client = TmdbClient::new(&t)?;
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
