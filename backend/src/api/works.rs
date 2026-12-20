use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::models::{WorkItemRow, WorkRow};
use crate::pipeline::works;
use crate::state::AppState;

fn item_label(i: &WorkItemRow) -> String {
    if i.kind == "episode" {
        format!(
            "S{:02}E{:02} {}",
            i.season_number.unwrap_or(0),
            i.episode_number.unwrap_or(0),
            i.title
        )
    } else {
        i.title.clone()
    }
}

async fn work_summary(state: &AppState, work: &WorkRow) -> AppResult<Value> {
    let items = works::get_items(&state.pool, work.id).await?;
    let stats = works::compute_stats(&items);
    let missing_preview: Vec<String> = items
        .iter()
        .filter(|i| i.released && !i.ignored && !i.present)
        .take(6)
        .map(item_label)
        .collect();
    let mut v = serde_json::to_value(work)?;
    v["stats"] = serde_json::to_value(&stats)?;
    v["missingPreview"] = json!(missing_preview);
    Ok(v)
}

async fn work_detail(state: &AppState, work_id: i64) -> AppResult<Value> {
    let work = works::get_work(&state.pool, work_id).await?;
    let items = works::get_items(&state.pool, work_id).await?;
    let stats = works::compute_stats(&items);
    let files: Vec<crate::models::MediaFileRow> =
        sqlx::query_as("SELECT * FROM media_files WHERE work_id = $1 ORDER BY id")
            .bind(work_id)
            .fetch_all(&state.pool)
            .await?;
    let mut v = serde_json::to_value(&work)?;
    v["stats"] = serde_json::to_value(&stats)?;
    v["items"] = serde_json::to_value(&items)?;
    v["files"] = serde_json::to_value(&files)?;
    Ok(v)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorksQuery {
    pub status: Option<String>,
    pub kind: Option<String>,
    pub q: Option<String>,
}

pub async fn list_works(
    State(state): State<AppState>,
    Query(q): Query<WorksQuery>,
) -> AppResult<Json<Value>> {
    let mut sql = String::from("SELECT * FROM works WHERE 1=1");
    let mut binds: Vec<String> = Vec::new();
    if let Some(status) = q.status.as_deref().filter(|s| !s.is_empty() && *s != "all") {
        binds.push(status.to_string());
        sql.push_str(&format!(" AND status = ${}", binds.len()));
    }
    if let Some(kind) = q.kind.as_deref().filter(|s| !s.is_empty() && *s != "all") {
        binds.push(kind.to_string());
        sql.push_str(&format!(" AND kind = ${}", binds.len()));
    }
    if let Some(text) = q.q.as_deref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        binds.push(format!("%{text}%"));
        sql.push_str(&format!(" AND title ILIKE ${}", binds.len()));
    }
    sql.push_str(" ORDER BY updated_at DESC, id DESC LIMIT 600");
    let mut query = sqlx::query_as::<_, WorkRow>(&sql);
    for b in &binds {
        query = query.bind(b);
    }
    let works_rows = query.fetch_all(&state.pool).await?;
    let mut items = Vec::with_capacity(works_rows.len());
    for w in &works_rows {
        items.push(work_summary(&state, w).await?);
    }
    Ok(Json(json!({ "items": items, "total": items.len() })))
}

pub async fn get_work(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    Ok(Json(work_detail(&state, id).await?))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteWorkQuery {
    pub delete_files: Option<bool>,
}

/// 删除作品记录；`?deleteFiles=true` 时同时删除云盘上的作品目录与全部文件。
pub async fn delete_work(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<DeleteWorkQuery>,
) -> AppResult<Json<Value>> {
    let res = works::delete_work(&state, id, q.delete_files.unwrap_or(false)).await?;
    Ok(Json(res))
}

#[derive(Debug, Deserialize)]
pub struct IgnoreReq {
    pub ignored: bool,
}

pub async fn ignore_item(
    State(state): State<AppState>,
    Path((work_id, item_id)): Path<(i64, i64)>,
    Json(req): Json<IgnoreReq>,
) -> AppResult<Json<Value>> {
    works::set_item_ignored(&state, work_id, item_id, req.ignored).await?;
    Ok(Json(work_detail(&state, work_id).await?))
}

pub async fn ignore_season(
    State(state): State<AppState>,
    Path((work_id, season)): Path<(i64, i32)>,
    Json(req): Json<IgnoreReq>,
) -> AppResult<Json<Value>> {
    works::set_season_ignored(&state, work_id, season, req.ignored).await?;
    Ok(Json(work_detail(&state, work_id).await?))
}

pub async fn confirm(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    works::confirm_work(&state, id).await?;
    Ok(Json(work_detail(&state, id).await?))
}

#[derive(Debug, Deserialize)]
pub struct ConfirmBatchReq {
    pub ids: Vec<i64>,
}

pub async fn confirm_batch(
    State(state): State<AppState>,
    Json(req): Json<ConfirmBatchReq>,
) -> AppResult<Json<Value>> {
    if req.ids.is_empty() {
        return Err(AppError::bad("未选择任何作品"));
    }
    let mut succeeded: Vec<i64> = Vec::new();
    let mut failed: Vec<Value> = Vec::new();
    for id in req.ids {
        match works::confirm_work(&state, id).await {
            Ok(_) => succeeded.push(id),
            Err(e) => failed.push(json!({ "id": id, "message": e.to_string() })),
        }
    }
    Ok(Json(json!({ "succeeded": succeeded, "failed": failed })))
}

pub async fn refresh_works(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let (checked, changed) = works::refresh_all_incomplete(&state).await?;
    Ok(Json(json!({ "checked": checked, "changed": changed })))
}
