use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobsQuery {
    pub active: Option<bool>,
    pub limit: Option<usize>,
}

/// 列出后台操作（默认最近 30 条，新→旧）；`active=true` 仅返回运行中的任务。
pub async fn list_jobs(
    State(state): State<AppState>,
    Query(q): Query<JobsQuery>,
) -> AppResult<Json<Value>> {
    let limit = q.limit.unwrap_or(30).clamp(1, 100);
    let jobs = state
        .ops
        .list(q.active.unwrap_or(false), limit)
        .await;
    Ok(Json(json!({ "jobs": jobs })))
}

pub async fn get_job(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<Value>> {
    let job = state
        .ops
        .get(&id)
        .await
        .ok_or_else(|| AppError::not_found(format!("后台任务 {id} 不存在")))?;
    Ok(Json(json!({ "job": job })))
}
