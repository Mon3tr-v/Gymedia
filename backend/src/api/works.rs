use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::models::{WorkItemRow, WorkRow};
use crate::ops;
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

fn work_summary_from_items(work: &WorkRow, items: &[crate::models::WorkItemRow]) -> AppResult<Value> {
    let stats = works::compute_stats(items);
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
    pub page: Option<i64>,
    pub page_size: Option<i64>,
}

pub async fn list_works(
    State(state): State<AppState>,
    Query(q): Query<WorksQuery>,
) -> AppResult<Json<Value>> {
    let mut where_sql = String::new();
    let mut binds: Vec<String> = Vec::new();
    if let Some(status) = q.status.as_deref().filter(|s| !s.is_empty() && *s != "all") {
        binds.push(status.to_string());
        where_sql.push_str(&format!(" AND status = ${}", binds.len()));
    }
    if let Some(kind) = q.kind.as_deref().filter(|s| !s.is_empty() && *s != "all") {
        binds.push(kind.to_string());
        where_sql.push_str(&format!(" AND kind = ${}", binds.len()));
    }
    if let Some(text) = q.q.as_deref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        binds.push(format!("%{text}%"));
        where_sql.push_str(&format!(" AND title ILIKE ${}", binds.len()));
    }
    let page = q.page.unwrap_or(1).max(1);
    let page_size = q.page_size.unwrap_or(60).clamp(1, 200);
    let offset = (page - 1) * page_size;

    let count_sql = format!("SELECT COUNT(*) FROM works WHERE 1=1{where_sql}");
    let mut count_query = sqlx::query_scalar::<_, i64>(&count_sql);
    for b in &binds {
        count_query = count_query.bind(b);
    }
    let total = count_query.fetch_one(&state.pool).await?;

    let sql = format!(
        "SELECT * FROM works WHERE 1=1{where_sql} ORDER BY updated_at DESC, id DESC LIMIT ${} OFFSET ${}",
        binds.len() + 1,
        binds.len() + 2
    );
    let mut query = sqlx::query_as::<_, WorkRow>(&sql);
    for b in &binds {
        query = query.bind(b);
    }
    let works_rows = query.bind(page_size).bind(offset).fetch_all(&state.pool).await?;
    // 一次批量查询当前页所有作品的条目，替代逐作品 get_items 的 N+1。
    let ids: Vec<i64> = works_rows.iter().map(|w| w.id).collect();
    let items_map = works::get_items_for_works(&state.pool, &ids).await?;
    let mut items = Vec::with_capacity(works_rows.len());
    for w in &works_rows {
        let work_items = items_map.get(&w.id).map(Vec::as_slice).unwrap_or(&[]);
        items.push(work_summary_from_items(w, work_items)?);
    }
    Ok(Json(json!({
        "items": items,
        "total": total,
        "page": page,
        "pageSize": page_size,
    })))
}

pub async fn get_work(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    Ok(Json(work_detail(&state, id).await?))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteWorkQuery {
    pub delete_files: Option<bool>,
}

/// 删除作品记录（后台任务）；`?deleteFiles=true` 时同时删除云盘上的作品目录与全部文件。
pub async fn delete_work(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<DeleteWorkQuery>,
) -> AppResult<Json<Value>> {
    let delete_files = q.delete_files.unwrap_or(false);
    let work = works::get_work(&state.pool, id).await?;
    let title = if delete_files {
        format!("删除《{}》（含云盘文件）", work.title)
    } else {
        format!("删除《{}》", work.title)
    };
    let (job, created) = ops::create_job(
        &state,
        "delete_work",
        title,
        1,
        Some(format!("delete_work:{id}")),
        json!({ "workId": id, "title": work.title, "deleteFiles": delete_files }),
    )
    .await?;
    if created {
        let st = state.clone();
        let jid = job.id.clone();
        let work_title = work.title.clone();
        tokio::spawn(async move {
            ops::update_job(&st, &jid, |j| j.current = "排队中：等待其它云盘操作完成…".into()).await;
            let _gate = st.cloud_write_gate.clone().acquire_owned().await.ok();
            ops::update_job(&st, &jid, |j| {
                j.current = if delete_files {
                    "正在删除云盘作品目录与文件…".into()
                } else {
                    "正在删除作品记录…".into()
                };
            })
            .await;
            match works::delete_work(&st, id, delete_files).await {
                Ok(res) => {
                    ops::update_job(&st, &jid, |j| {
                        j.processed = 1;
                        j.succeeded = 1;
                    })
                    .await;
                    let msg = if delete_files {
                        format!("已删除《{work_title}》（含云盘文件）")
                    } else {
                        format!("已删除《{work_title}》")
                    };
                    ops::finish_job(&st, &jid, "success", msg, res).await;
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
                        format!("删除《{work_title}》失败：{reason}"),
                        json!({ "workId": id, "error": reason }),
                    )
                    .await;
                }
            }
        });
    }
    Ok(Json(json!({ "job": job })))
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
    let work = works::get_work(&state.pool, work_id).await?;
    let verb = if req.ignored { "忽略" } else { "取消忽略" };
    let (job, created) = ops::create_job(
        &state,
        "ignore_item",
        format!("{verb}《{}》条目", work.title),
        1,
        Some(format!("ignore_item:{item_id}")),
        json!({ "workId": work_id, "itemId": item_id, "ignored": req.ignored }),
    )
    .await?;
    if created {
        let st = state.clone();
        let jid = job.id.clone();
        let title = work.title.clone();
        tokio::spawn(async move {
            ops::update_job(&st, &jid, |j| j.current = "排队中：等待其它云盘操作完成…".into()).await;
            let _gate = st.cloud_write_gate.clone().acquire_owned().await.ok();
            ops::update_job(&st, &jid, |j| j.current = "正在更新忽略状态并同步位置…".into()).await;
            match works::set_item_ignored(&st, work_id, item_id, req.ignored).await {
                Ok(row) => {
                    ops::update_job(&st, &jid, |j| {
                        j.processed = 1;
                        j.succeeded = 1;
                    })
                    .await;
                    ops::finish_job(
                        &st,
                        &jid,
                        "success",
                        format!("{verb}《{title}》条目完成"),
                        json!({ "workId": work_id, "itemId": item_id, "ignored": req.ignored, "status": row.status }),
                    )
                    .await;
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
                        format!("{verb}条目失败：{reason}"),
                        json!({ "workId": work_id, "itemId": item_id, "error": reason }),
                    )
                    .await;
                }
            }
        });
    }
    Ok(Json(json!({ "job": job })))
}

pub async fn ignore_season(
    State(state): State<AppState>,
    Path((work_id, season)): Path<(i64, i32)>,
    Json(req): Json<IgnoreReq>,
) -> AppResult<Json<Value>> {
    let work = works::get_work(&state.pool, work_id).await?;
    let verb = if req.ignored { "忽略" } else { "取消忽略" };
    let (job, created) = ops::create_job(
        &state,
        "ignore_season",
        format!("{verb}《{}》第 {season} 季缺失", work.title),
        1,
        Some(format!("ignore_season:{work_id}:{season}")),
        json!({ "workId": work_id, "season": season, "ignored": req.ignored }),
    )
    .await?;
    if created {
        let st = state.clone();
        let jid = job.id.clone();
        let title = work.title.clone();
        tokio::spawn(async move {
            ops::update_job(&st, &jid, |j| j.current = "排队中：等待其它云盘操作完成…".into()).await;
            let _gate = st.cloud_write_gate.clone().acquire_owned().await.ok();
            ops::update_job(&st, &jid, |j| j.current = "正在更新整季忽略状态并同步位置…".into()).await;
            match works::set_season_ignored(&st, work_id, season, req.ignored).await {
                Ok(row) => {
                    ops::update_job(&st, &jid, |j| {
                        j.processed = 1;
                        j.succeeded = 1;
                    })
                    .await;
                    ops::finish_job(
                        &st,
                        &jid,
                        "success",
                        format!("{verb}《{title}》第 {season} 季缺失完成"),
                        json!({ "workId": work_id, "season": season, "ignored": req.ignored, "status": row.status }),
                    )
                    .await;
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
                        format!("{verb}整季缺失失败：{reason}"),
                        json!({ "workId": work_id, "season": season, "error": reason }),
                    )
                    .await;
                }
            }
        });
    }
    Ok(Json(json!({ "job": job })))
}

pub async fn confirm(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    let work = works::get_work(&state.pool, id).await?;
    if work.status != "staged" {
        return Err(AppError::conflict("只有中转站中的作品可以确认入库"));
    }
    let (job, created) = ops::create_job(
        &state,
        "confirm_work",
        format!("确认入库《{}》", work.title),
        1,
        Some(format!("confirm_work:{id}")),
        json!({ "workId": id, "title": work.title }),
    )
    .await?;
    if created {
        let st = state.clone();
        let jid = job.id.clone();
        let title = work.title.clone();
        tokio::spawn(async move {
            ops::update_job(&st, &jid, |j| j.current = "排队中：等待其它云盘操作完成…".into()).await;
            let _gate = st.cloud_write_gate.clone().acquire_owned().await.ok();
            ops::update_job(&st, &jid, |j| j.current = "正在移入媒体库并清理空目录…".into()).await;
            match works::confirm_work(&st, id).await {
                Ok((w, strm_queued)) => {
                    ops::update_job(&st, &jid, |j| {
                        j.processed = 1;
                        j.succeeded = 1;
                    })
                    .await;
                    ops::finish_job(
                        &st,
                        &jid,
                        "success",
                        format!("《{}》已移入媒体库", w.title),
                        json!({ "workId": id, "title": w.title, "strmQueued": strm_queued }),
                    )
                    .await;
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
                        format!("《{title}》确认入库失败：{reason}"),
                        json!({ "workId": id, "error": reason }),
                    )
                    .await;
                }
            }
        });
    }
    Ok(Json(json!({ "job": job })))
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
    let mut seen = std::collections::HashSet::new();
    let ids: Vec<i64> = req.ids.into_iter().filter(|id| seen.insert(*id)).collect();
    let total = ids.len() as i64;
    let mut key_ids = ids.clone();
    key_ids.sort_unstable();
    let batch_key = format!(
        "confirm_works:{}",
        key_ids
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",")
    );
    let (job, created) = ops::create_job(
        &state,
        "confirm_works",
        format!("批量确认入库（{total} 个作品）"),
        total,
        Some(batch_key),
        json!({ "ids": ids }),
    )
    .await?;
    if created {
        let st = state.clone();
        let jid = job.id.clone();
        tokio::spawn(async move {
            run_confirm_batch_job(st, jid, ids).await;
        });
    }
    Ok(Json(json!({ "job": job })))
}

async fn run_confirm_batch_job(state: AppState, job_id: String, ids: Vec<i64>) {
    ops::update_job(&state, &job_id, |j| j.current = "排队中：等待其它云盘操作完成…".into()).await;
    let _gate = state.cloud_write_gate.clone().acquire_owned().await.ok();
    let mut succeeded: Vec<Value> = Vec::new();
    let mut failed: Vec<Value> = Vec::new();
    let mut strm_queued: i64 = 0;
    for (i, id) in ids.iter().enumerate() {
        let title = works::get_work(&state.pool, *id)
            .await
            .map(|w| w.title)
            .unwrap_or_else(|_| format!("#{id}"));
        ops::update_job(&state, &job_id, |j| {
            j.current = format!("正在处理《{title}》…");
        })
        .await;
        // 每个作品入库成功后立即加入自己的按作品增量 STRM 队列，不等整批结束、不做全量扫描
        match works::confirm_work(&state, *id).await {
            Ok((w, queued)) => {
                if queued {
                    strm_queued += 1;
                }
                succeeded.push(json!({ "id": id, "title": w.title }));
            }
            Err(e) => failed.push(json!({ "id": id, "title": title, "message": e.to_string() })),
        }
        let processed = (i + 1) as i64;
        let sc = succeeded.len() as i64;
        let fc = failed.len() as i64;
        ops::update_job(&state, &job_id, |j| {
            j.processed = processed;
            j.succeeded = sc;
            j.failed = fc;
            j.current.clear();
        })
        .await;
    }
    let sc = succeeded.len() as i64;
    let fc = failed.len() as i64;
    let status = ops::final_status(sc, fc);
    let first_err = failed
        .first()
        .and_then(|f| f["message"].as_str())
        .unwrap_or("")
        .to_string();
    let msg = if fc == 0 {
        format!("已确认入库 {sc} 个作品")
    } else if sc == 0 {
        format!("{fc} 个作品入库失败：{first_err}")
    } else {
        format!("已确认入库 {sc} 个作品，{fc} 个失败：{first_err}")
    };
    ops::finish_job(
        &state,
        &job_id,
        status,
        msg,
        json!({ "succeeded": succeeded, "failed": failed, "strmQueued": strm_queued }),
    )
    .await;
}

pub async fn refresh_works(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, title FROM works WHERE status <> 'library' ORDER BY id")
            .fetch_all(&state.pool)
            .await?;
    let total = rows.len() as i64;
    let (job, created) = ops::create_job(
        &state,
        "refresh_works",
        format!("检查更新（{total} 个作品）"),
        total,
        Some("refresh_works".into()),
        json!({ "count": total }),
    )
    .await?;
    if created {
        let st = state.clone();
        let jid = job.id.clone();
        tokio::spawn(async move {
            run_refresh_works_job(st, jid, rows).await;
        });
    }
    Ok(Json(json!({ "job": job })))
}

async fn run_refresh_works_job(state: AppState, job_id: String, rows: Vec<(i64, String)>) {
    // 设置与 TmdbClient 只加载/创建一次，供本批全部作品复用（不再每个作品重建 reqwest Client）。
    let st = match works::load_tmdb_sync_settings(&state).await {
        Ok(st) => st,
        Err(e) => {
            let msg = format!("检查更新失败（读取 TMDB 配置）：{e}");
            ops::finish_job(
                &state,
                &job_id,
                "failed",
                msg,
                json!({ "checked": 0, "changed": 0, "failed": rows.len() as i64 }),
            )
            .await;
            return;
        }
    };
    let tmdb = match crate::tmdb::TmdbClient::new(&st.tmdb) {
        Ok(t) => t,
        Err(e) => {
            let msg = format!("检查更新失败（TMDB 配置无效）：{e}");
            ops::finish_job(
                &state,
                &job_id,
                "failed",
                msg,
                json!({ "checked": 0, "changed": 0, "failed": rows.len() as i64 }),
            )
            .await;
            return;
        }
    };
    let today = chrono::Utc::now().date_naive();
    let tctx = works::TmdbSyncCtx {
        tmdb: &tmdb,
        region: &st.tmdb.region,
        today,
    };
    let mut processed: i64 = 0;
    let mut changed: i64 = 0;
    let mut failed: i64 = 0;
    for (id, title) in &rows {
        ops::update_job(&state, &job_id, |j| {
            j.current = format!("排队中：正在检查《{title}》…");
        })
        .await;
        let gate = state.cloud_write_gate.clone().acquire_owned().await.ok();
        ops::update_job(&state, &job_id, |j| {
            j.current = format!("正在检查《{title}》…");
        })
        .await;
        let refreshed = works::refresh_work_with_ctx(&state, *id, &tctx).await;
        drop(gate);
        match refreshed {
            Ok(s) => {
                if !s.new_items.is_empty() || !s.newly_released.is_empty() {
                    changed += 1;
                }
            }
            Err(e) => {
                failed += 1;
                tracing::warn!("refresh work {id} failed: {e}");
            }
        }
        processed += 1;
        let sc = processed - failed;
        ops::update_job(&state, &job_id, |j| {
            j.processed = processed;
            j.succeeded = sc;
            j.failed = failed;
            j.current.clear();
        })
        .await;
    }
    let checked = processed;
    let succeeded = checked - failed;
    let status = ops::final_status(succeeded, failed);
    let msg = if failed == 0 {
        if changed > 0 {
            format!("已检查 {checked} 个作品，{changed} 个有内容更新")
        } else {
            format!("已检查 {checked} 个作品，暂无变化")
        }
    } else if succeeded == 0 {
        format!("检查更新失败（{failed} 个作品）")
    } else {
        format!("已检查 {checked} 个作品（{failed} 个失败），{changed} 个有内容更新")
    };
    ops::finish_job(
        &state,
        &job_id,
        status,
        msg,
        json!({ "checked": checked, "changed": changed, "failed": failed }),
    )
    .await;
}
