use std::collections::{HashMap, HashSet};

use chrono::{Datelike, NaiveDate, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::bus::{log_activity, publish};
use crate::error::{AppError, AppResult};
use crate::models::{WorkItemRow, WorkRow};
use crate::pipeline::mover;
use crate::settings::{self, FlowDir};
use crate::state::AppState;
use crate::tmdb::{self, EpisodeGroupDetail, MovieDetail, TmdbClient, TvDetail};

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WorkStats {
    pub total: i64,
    pub required: i64,
    pub present: i64,
    pub missing: i64,
    pub ignored: i64,
    pub unreleased: i64,
    pub complete: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SyncSummary {
    pub new_items: Vec<String>,
    pub newly_released: Vec<String>,
}

pub struct TmdbSyncCtx<'a> {
    pub tmdb: &'a TmdbClient,
    pub region: &'a str,
    pub today: NaiveDate,
}

pub fn compute_stats(items: &[WorkItemRow]) -> WorkStats {
    stats_with_extra_present(items, &[])
}

/// 与 `compute_stats` 相同，但把 `present_ids` 中的条目视为已就绪（用于落盘前在内存中预判完整度，
/// 不必先写库再回滚）。
pub fn compute_stats_with_present(items: &[WorkItemRow], present_ids: &[i64]) -> WorkStats {
    stats_with_extra_present(items, present_ids)
}

fn stats_with_extra_present(items: &[WorkItemRow], present_ids: &[i64]) -> WorkStats {
    let total = items.len() as i64;
    let ignored = items.iter().filter(|i| i.ignored).count() as i64;
    let unreleased = items
        .iter()
        .filter(|i| !i.released && !i.ignored)
        .count() as i64;
    let required_items: Vec<&WorkItemRow> = items
        .iter()
        .filter(|i| i.released && !i.ignored)
        .collect();
    let required = required_items.len() as i64;
    let present = required_items
        .iter()
        .filter(|i| i.present || present_ids.contains(&i.id))
        .count() as i64;
    let missing = required - present;
    WorkStats {
        total,
        required,
        present,
        missing,
        ignored,
        unreleased,
        complete: missing == 0,
    }
}

pub async fn get_work(pool: &PgPool, id: i64) -> AppResult<WorkRow> {
    let row: Option<WorkRow> = sqlx::query_as("SELECT * FROM works WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    row.ok_or_else(|| AppError::not_found(format!("作品 {id} 不存在")))
}

#[allow(dead_code)]
pub async fn get_work_by_tmdb(pool: &PgPool, kind: &str, tmdb_id: i64) -> AppResult<Option<WorkRow>> {
    let row: Option<WorkRow> =
        sqlx::query_as("SELECT * FROM works WHERE kind = $1 AND tmdb_id = $2")
            .bind(kind)
            .bind(tmdb_id)
            .fetch_optional(pool)
            .await?;
    Ok(row)
}

pub async fn get_items(pool: &PgPool, work_id: i64) -> AppResult<Vec<WorkItemRow>> {
    let rows: Vec<WorkItemRow> = sqlx::query_as(
        "SELECT * FROM work_items WHERE work_id = $1 ORDER BY COALESCE(season_number, 0), COALESCE(episode_number, 0), id",
    )
    .bind(work_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// 批量取多个作品的条目（一次查询），避免列表页 N+1。
pub async fn get_items_for_works(
    pool: &PgPool,
    work_ids: &[i64],
) -> AppResult<HashMap<i64, Vec<WorkItemRow>>> {
    let mut map: HashMap<i64, Vec<WorkItemRow>> = HashMap::new();
    if work_ids.is_empty() {
        return Ok(map);
    }
    let rows: Vec<WorkItemRow> = sqlx::query_as(
        "SELECT * FROM work_items WHERE work_id = ANY($1) \
         ORDER BY work_id, COALESCE(season_number, 0), COALESCE(episode_number, 0), id",
    )
    .bind(work_ids)
    .fetch_all(pool)
    .await?;
    for row in rows {
        map.entry(row.work_id).or_default().push(row);
    }
    Ok(map)
}

pub async fn evaluate_work(pool: &PgPool, work_id: i64) -> AppResult<WorkStats> {
    let items = get_items(pool, work_id).await?;
    Ok(compute_stats(&items))
}

pub fn status_for_dir(dir: FlowDir) -> &'static str {
    match dir {
        FlowDir::Staging => "staged",
        FlowDir::Incomplete => "incomplete",
        FlowDir::Library => "library",
        FlowDir::Inbox => "pending",
        FlowDir::Failed => "failed",
    }
}

/// 删除云盘上的单个对象；若云端返回「文件不存在 / 已删除」（code 143/149）则视为已清理继续。
async fn delete_cloud_one_tolerant(state: &AppState, file_id: &str) -> AppResult<()> {
    let id = file_id.trim();
    if id.is_empty() {
        return Ok(());
    }
    match state.guangya.delete_files(&[id.to_string()]).await {
        Ok(()) => Ok(()),
        Err(e) => {
            let msg = e.to_string();
            let not_found = crate::guangya::upstream_error_code(&msg)
                .map(crate::guangya::is_not_found_code)
                .unwrap_or(false);
            if not_found || msg.contains("不存在") || msg.contains("已删除") {
                tracing::info!("delete cloud file {id}: already absent, treat as deleted");
                Ok(())
            } else {
                Err(e)
            }
        }
    }
}

/// 云盘删除成功后的事务性 DB 清理（带短暂重试）：跨云盘/DB 无法真正原子，
/// 但可显著降低瞬时 DB 抖动导致“云盘已删、记录仍在”的概率；失败后用户重试删除时云端 143/149 会被视为已清理。
async fn delete_work_rows_with_retry(
    state: &AppState,
    work_id: i64,
    media_ids: &[i64],
) -> AppResult<()> {
    let mut last_err: Option<AppError> = None;
    for attempt in 0..3u64 {
        let result = async {
            let mut tx = state.pool.begin().await?;
            if !media_ids.is_empty() {
                sqlx::query("DELETE FROM companion_files WHERE media_file_id = ANY($1)")
                    .bind(media_ids)
                    .execute(&mut *tx)
                    .await?;
            }
            sqlx::query("DELETE FROM media_files WHERE work_id = $1")
                .bind(work_id)
                .execute(&mut *tx)
                .await?;
            // work_items 与 alerts 对 works 有 ON DELETE CASCADE
            sqlx::query("DELETE FROM works WHERE id = $1")
                .bind(work_id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok::<(), AppError>(())
        }
        .await;
        match result {
            Ok(()) => return Ok(()),
            Err(e) => {
                tracing::warn!("delete work {work_id} DB cleanup attempt {} failed: {e}", attempt + 1);
                last_err = Some(e);
                if attempt < 2 {
                    tokio::time::sleep(std::time::Duration::from_millis(150 * (attempt + 1))).await;
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| AppError::internal("删除作品记录失败")))
}

/// 删除作品记录；`delete_files=true` 时先去云盘删除作品目录（失败则中止，不删记录），
/// 云盘目录/文件已不存在时视为已清理继续。删除记录会同时清理作品条目、媒体文件映射、伴随文件记录与相关提醒。
/// 删除云盘文件后若 STRM 同步空闲，会后台触发一次同步以清理本地 .strm 与 NFO/图片等元数据。
pub async fn delete_work(state: &AppState, work_id: i64, delete_files: bool) -> AppResult<Value> {
    let work = get_work(&state.pool, work_id).await?;
    let media_ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM media_files WHERE work_id = $1")
        .bind(work_id)
        .fetch_all(&state.pool)
        .await?;
    let mut cloud_targets = 0usize;
    // 记录被删作品目录的父目录，删除后只沿这条父链向上清理空目录（避免全盘遍历上千目录）
    let mut folder_old_parent: Option<String> = None;
    if delete_files {
        if let Some(fid) = work.folder_id.as_ref().map(|f| f.trim()).filter(|f| !f.is_empty()) {
            folder_old_parent = state.guangya.parent_id_of(fid).await.ok().flatten();
            delete_cloud_one_tolerant(state, fid).await?;
            cloud_targets = 1;
        } else {
            let mut ids: Vec<String> = sqlx::query_scalar(
                "SELECT cloud_file_id FROM media_files WHERE work_id = $1 AND cloud_file_id <> ''",
            )
            .bind(work_id)
            .fetch_all(&state.pool)
            .await?;
            if !media_ids.is_empty() {
                let comp: Vec<String> = sqlx::query_scalar(
                    "SELECT cloud_file_id FROM companion_files WHERE media_file_id = ANY($1) AND cloud_file_id <> ''",
                )
                .bind(&media_ids)
                .fetch_all(&state.pool)
                .await?;
                ids.extend(comp);
            }
            ids.sort();
            ids.dedup();
            for id in &ids {
                delete_cloud_one_tolerant(state, id).await?;
            }
            // 云盘目录/文件已直接删除：清空进程级目录缓存，避免后续任务拿到失效目录 id
            state.dir_cache.clear();
            cloud_targets = ids.len();
        }
    }

    delete_work_rows_with_retry(state, work_id, &media_ids).await?;

    let mut strm_sync_started = false;
    if delete_files {
        if let Some(pid) = folder_old_parent.as_deref() {
            let _ = cleanup_old_parent_upward(state, pid).await;
        } else {
            // 无目录信息（逐文件删除）或取父失败时，退回仅遍历 5 个流转目录的清理
            let _ = cleanup_flow_dirs(state).await;
        }
        strm_sync_started = crate::strm::spawn_sync(state.clone());
    }
    publish(
        state,
        "work",
        json!({ "workId": work_id, "deleted": true, "deleteFiles": delete_files }),
    )
    .await;
    log_activity(
        state,
        "info",
        "work",
        &format!(
            "已删除作品《{}》{}",
            work.title,
            if delete_files { "（含云盘文件）" } else { "" }
        ),
        Some(json!({
            "workId": work_id,
            "deleteFiles": delete_files,
            "mediaRecords": media_ids.len(),
            "cloudTargets": cloud_targets,
        })),
    )
    .await;
    Ok(json!({
        "ok": true,
        "workId": work_id,
        "deleteFiles": delete_files,
        "mediaRecords": media_ids.len(),
        "cloudTargets": cloud_targets,
        "strmSyncStarted": strm_sync_started,
    }))
}

/// 删除失败项关联的伴随记录与 media_files 行（事务 + 重试）。
async fn delete_failed_media_row_with_retry(state: &AppState, media_id: i64) -> AppResult<()> {
    let mut last_err: Option<AppError> = None;
    for attempt in 0..3u64 {
        let result = async {
            let mut tx = state.pool.begin().await?;
            sqlx::query("DELETE FROM companion_files WHERE media_file_id = $1")
                .bind(media_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM media_files WHERE id = $1")
                .bind(media_id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok::<(), AppError>(())
        }
        .await;
        match result {
            Ok(()) => return Ok(()),
            Err(e) => {
                tracing::warn!(
                    "delete failed media {media_id} DB cleanup attempt {} failed: {e}",
                    attempt + 1
                );
                last_err = Some(e);
                if attempt < 2 {
                    tokio::time::sleep(std::time::Duration::from_millis(150 * (attempt + 1))).await;
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| AppError::internal("删除失败项记录失败")))
}

/// 删除失败项记录（仅 `status = 'failed'`）；`delete_files=true` 时同时删除云盘上的失败文件及关联伴随文件。
pub async fn delete_failed_media(state: &AppState, media_id: i64, delete_files: bool) -> AppResult<Value> {
    let row = crate::pipeline::get_media(state, media_id).await?;
    if row.status != "failed" {
        return Err(AppError::bad("仅失败项支持删除记录"));
    }
    let companion_ids: Vec<String> = sqlx::query_scalar(
        "SELECT cloud_file_id FROM companion_files WHERE media_file_id = $1 AND cloud_file_id <> ''",
    )
    .bind(media_id)
    .fetch_all(&state.pool)
    .await?;
    let mut cloud_targets = 0usize;
    if delete_files {
        delete_cloud_one_tolerant(state, &row.cloud_file_id).await?;
        cloud_targets += 1;
        for cid in &companion_ids {
            if cid.trim().is_empty() || cid == &row.cloud_file_id {
                continue;
            }
            delete_cloud_one_tolerant(state, cid).await?;
            cloud_targets += 1;
        }
    }
    delete_failed_media_row_with_retry(state, media_id).await?;
    if let Some(wid) = row.work_id {
        let _ = sync_work_location(state, wid).await;
    }
    log_activity(
        state,
        "info",
        "failed",
        &format!(
            "已删除失败项 {}{}",
            row.name,
            if delete_files { "（含云盘文件）" } else { "" }
        ),
        Some(json!({ "mediaId": media_id, "deleteFiles": delete_files })),
    )
    .await;
    Ok(json!({
        "ok": true,
        "mediaId": media_id,
        "deleteFiles": delete_files,
        "cloudTargets": cloud_targets,
    }))
}

/// Removes empty cloud folders below root, never touching root itself or the 5 flow folders.
/// 单文件重匹配/重试后的局部清理：只沿给定旧目录父链向上删空目录。
pub async fn cleanup_old_parent_upward(state: &AppState, start_id: &str) -> usize {
    if start_id.trim().is_empty() {
        return 0;
    }
    let dirs = match settings::load_directories(&state.pool).await {
        Ok(d) => d,
        Err(_) => return 0,
    };
    let Some(root) = dirs.root.as_ref() else { return 0 };
    if root.id.is_empty() {
        return 0;
    }
    let mut protected: HashSet<String> = HashSet::new();
    protected.insert(root.id.clone());
    for flow in FlowDir::ALL {
        if let Some(d) = dirs.get(flow) {
            if !d.id.is_empty() {
                protected.insert(d.id.clone());
            }
        }
    }
    let removed = mover::cleanup_empty_ancestors_upward(&state.guangya, start_id, &protected).await;
    if removed > 0 {
        state.dir_cache.clear();
    }
    removed
}

/// 清理 5 个流转目录内部的空目录（不遍历云盘根目录下的其它用户目录，如 `/ready`）。
pub async fn cleanup_flow_dirs(state: &AppState) -> AppResult<usize> {
    let dirs = settings::load_directories(&state.pool).await?;
    let Some(root) = dirs.root.as_ref() else {
        return Ok(0);
    };
    if root.id.is_empty() {
        return Ok(0);
    }
    let mut protected: HashSet<String> = HashSet::new();
    protected.insert(root.id.clone());
    let mut roots: Vec<String> = Vec::new();
    for flow in FlowDir::ALL {
        if let Some(d) = dirs.get(flow) {
            if !d.id.is_empty() {
                protected.insert(d.id.clone());
                roots.push(d.id.clone());
            }
        }
    }
    if roots.is_empty() {
        return Ok(0);
    }
    match mover::cleanup_empty_dirs(&state.guangya, &roots, &protected).await {
        Ok(n) => {
            if n > 0 {
                state.dir_cache.clear();
            }
            Ok(n)
        }
        Err(e) => {
            tracing::warn!("cleanup empty dirs failed: {e}");
            Ok(0)
        }
    }
}

pub async fn emit_work(state: &AppState, work_id: i64) {
    match get_work(&state.pool, work_id).await {
        Ok(w) => {
            let stats = evaluate_work(&state.pool, work_id).await.unwrap_or_default();
            publish(
                state,
                "work",
                json!({
                    "id": w.id,
                    "kind": w.kind,
                    "title": w.title,
                    "status": w.status,
                    "needsAttention": w.needs_attention,
                    "stats": stats,
                }),
            )
            .await;
        }
        Err(_) => {}
    }
}

pub struct WorkMetaInput<'a> {
    pub kind: &'a str,
    pub tmdb_id: i64,
    pub title: &'a str,
    pub original_title: &'a str,
    pub year: Option<i32>,
    pub poster_path: Option<&'a str>,
    pub overview: Option<&'a str>,
    pub folder_name: &'a str,
}

pub async fn upsert_work_meta(pool: &PgPool, m: &WorkMetaInput<'_>) -> AppResult<WorkRow> {
    let row: WorkRow = sqlx::query_as(
        "INSERT INTO works (kind, tmdb_id, title, original_title, year, poster_path, overview, folder_name, status) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'incomplete') \
         ON CONFLICT (kind, tmdb_id) DO UPDATE SET \
           title = EXCLUDED.title, \
           original_title = EXCLUDED.original_title, \
           year = COALESCE(EXCLUDED.year, works.year), \
           poster_path = COALESCE(EXCLUDED.poster_path, works.poster_path), \
           overview = COALESCE(EXCLUDED.overview, works.overview), \
           folder_name = CASE WHEN works.folder_name = '' THEN EXCLUDED.folder_name ELSE works.folder_name END, \
           updated_at = now() \
         RETURNING *",
    )
    .bind(m.kind)
    .bind(m.tmdb_id)
    .bind(m.title)
    .bind(m.original_title)
    .bind(m.year)
    .bind(m.poster_path)
    .bind(m.overview)
    .bind(m.folder_name)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

/// Moves a work folder to the flow directory matching its current completeness and updates status.
/// Library works are never moved. Returns the (possibly updated) work row.
pub async fn sync_work_location(state: &AppState, work_id: i64) -> AppResult<WorkRow> {
    let work = get_work(&state.pool, work_id).await?;
    if work.status == "library" {
        return Ok(work);
    }
    let stats = evaluate_work(&state.pool, work_id).await?;
    let desired = if stats.complete {
        FlowDir::Staging
    } else {
        FlowDir::Incomplete
    };
    let desired_status = status_for_dir(desired);
    if work.status == desired_status {
        return Ok(work);
    }
    let dirs = settings::load_directories(&state.pool).await?;
    let src_flow = status_to_flow(&work.status)
        .ok_or_else(|| AppError::internal(format!("作品状态异常: {}", work.status)))?;
    let _src_dir = dirs.require_flow(src_flow)?;
    let dst_dir = dirs.require_flow(desired)?;
    let dst_container = mover::ensure_work_parent_cached(
        &state.guangya,
        &dst_dir.id,
        &work.kind,
        &work.category,
        Some(&state.dir_cache),
    )
    .await
    .map_err(|e| AppError::upstream(format!("创建类型/分类目录失败: {e}")))?;

    let mut old_parent: Option<String> = None;
    let new_folder_id = if let Some(fid) = work.folder_id.as_ref().filter(|f| !f.is_empty()) {
        // 移动前记录旧父目录，移动后只沿该父链向上清理空目录
        old_parent = state.guangya.parent_id_of(fid).await.ok().flatten();
        let nid = mover::move_folder_merge(&state.guangya, fid, &work.folder_name, &dst_container)
            .await
            .map_err(|e| AppError::upstream(format!("移动作品目录失败: {e}")))?;
        state.dir_cache.clear();
        nid
    } else {
        mover::ensure_work_folder(
            &state.guangya,
            &dst_dir.id,
            &work.kind,
            &work.category,
            &work.folder_name,
            Some(&state.dir_cache),
        )
        .await
        .map_err(|e| AppError::upstream(format!("创建作品目录失败: {e}")))?
    };
    let db_result: AppResult<WorkRow> = async {
        let mut tx = state.pool.begin().await?;
        let updated: WorkRow = sqlx::query_as(
            "UPDATE works SET status = $1, folder_id = $2, updated_at = now() WHERE id = $3 RETURNING *",
        )
        .bind(desired_status)
        .bind(&new_folder_id)
        .bind(work_id)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query("UPDATE media_files SET status = $1, updated_at = now() WHERE work_id = $2")
            .bind(desired_status)
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(updated)
    }
    .await;
    let updated = match db_result {
        Ok(w) => w,
        Err(e) => {
            // DB 事务失败：尽力把已移动的云盘作品目录移回原父目录，保持云端与 DB 一致。
            if let Some(pid) = old_parent.as_deref() {
                if mover::move_folder_merge(
                    &state.guangya,
                    &new_folder_id,
                    &work.folder_name,
                    pid,
                )
                .await
                .is_ok()
                {
                    state.dir_cache.clear();
                }
            }
            return Err(e);
        }
    };
    if let Some(pid) = old_parent.as_deref() {
        let _ = cleanup_old_parent_upward(state, pid).await;
    }
    emit_work(state, work_id).await;
    let msg = if stats.complete {
        format!("《{}》已完整，移入中转站", work.title)
    } else {
        format!("《{}》尚不完整，移入不完整目录", work.title)
    };
    log_activity(state, "info", "work", &msg, Some(json!({ "workId": work_id }))).await;
    Ok(updated)
}

fn status_to_flow(status: &str) -> Option<FlowDir> {
    match status {
        "staged" => Some(FlowDir::Staging),
        "incomplete" => Some(FlowDir::Incomplete),
        "library" => Some(FlowDir::Library),
        _ => None,
    }
}

/// User confirms a staging work → move folder from staging to library.
/// 单作品确认默认在入库后触发一次 STRM 自动同步。
pub async fn confirm_work(state: &AppState, work_id: i64) -> AppResult<WorkRow> {
    confirm_work_inner(state, work_id, true).await
}

/// 批量确认入库使用：不在此处触发自动同步，由批次结束后统一触发一次。
pub async fn confirm_work_without_auto_sync(state: &AppState, work_id: i64) -> AppResult<WorkRow> {
    confirm_work_inner(state, work_id, false).await
}

async fn confirm_work_inner(
    state: &AppState,
    work_id: i64,
    auto_sync: bool,
) -> AppResult<WorkRow> {
    let work = get_work(&state.pool, work_id).await?;
    if work.status != "staged" {
        return Err(AppError::conflict("只有中转站中的作品可以确认入库"));
    }
    let dirs = settings::load_directories(&state.pool).await?;
    let _staging = dirs.require_flow(FlowDir::Staging)?;
    let library = dirs.require_flow(FlowDir::Library)?;
    let folder_id = work
        .folder_id
        .as_ref()
        .filter(|f| !f.is_empty())
        .ok_or_else(|| AppError::conflict("作品缺少云盘目录信息，无法移动"))?;
    let lib_container = mover::ensure_work_parent_cached(
        &state.guangya,
        &library.id,
        &work.kind,
        &work.category,
        Some(&state.dir_cache),
    )
    .await
    .map_err(|e| AppError::upstream(format!("创建类型/分类目录失败: {e}")))?;
    // 移动前记录旧父目录（中转站分类目录），移动后只沿该父链向上清理空目录
    let old_parent = state.guangya.parent_id_of(folder_id).await.ok().flatten();
    let new_id = mover::move_folder_merge(&state.guangya, folder_id, &work.folder_name, &lib_container)
        .await
        .map_err(|e| AppError::upstream(format!("移入媒体库失败: {e}")))?;
    state.dir_cache.clear();
    let db_result: AppResult<WorkRow> = async {
        let mut tx = state.pool.begin().await?;
        let updated: WorkRow = sqlx::query_as(
            "UPDATE works SET status = 'library', folder_id = $1, updated_at = now() WHERE id = $2 RETURNING *",
        )
        .bind(&new_id)
        .bind(work_id)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query("UPDATE media_files SET status = 'library', updated_at = now() WHERE work_id = $1")
            .bind(work_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(updated)
    }
    .await;
    let updated = match db_result {
        Ok(w) => w,
        Err(e) => {
            // DB 事务失败：尽力把已移入媒体库的云盘作品目录移回中转站原父目录。
            if let Some(pid) = old_parent.as_deref() {
                if mover::move_folder_merge(&state.guangya, &new_id, &work.folder_name, pid)
                    .await
                    .is_ok()
                {
                    state.dir_cache.clear();
                }
            }
            return Err(e);
        }
    };
    if let Some(pid) = old_parent.as_deref() {
        let _ = cleanup_old_parent_upward(state, pid).await;
    }
    emit_work(state, work_id).await;
    log_activity(
        state,
        "info",
        "library",
        &format!("《{}》已确认入库", work.title),
        Some(json!({ "workId": work_id })),
    )
    .await;
    // 设置项「入库后自动同步」开启时，入库后后台触发一次 STRM 同步（内容跟随字幕/字体/音轨/NFO 开关）
    if auto_sync {
        let _ = crate::strm::spawn_library_auto_sync(state).await;
    }
    Ok(updated)
}

pub async fn set_item_ignored(
    state: &AppState,
    work_id: i64,
    item_id: i64,
    ignored: bool,
) -> AppResult<WorkRow> {
    let res = sqlx::query(
        "UPDATE work_items SET ignored = $1, updated_at = now() WHERE id = $2 AND work_id = $3",
    )
    .bind(ignored)
    .bind(item_id)
    .bind(work_id)
    .execute(&state.pool)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::not_found("条目不存在"));
    }
    emit_work(state, work_id).await;
    sync_work_location(state, work_id).await
}

/// Ignores/un-ignores every missing item of a season (present episodes are unaffected).
pub async fn set_season_ignored(
    state: &AppState,
    work_id: i64,
    season: i32,
    ignored: bool,
) -> AppResult<WorkRow> {
    let _work = get_work(&state.pool, work_id).await?;
    sqlx::query(
        "UPDATE work_items SET ignored = $1, updated_at = now() \
         WHERE work_id = $2 AND season_number = $3 AND present = false",
    )
    .bind(ignored)
    .bind(work_id)
    .bind(season)
    .execute(&state.pool)
    .await?;
    emit_work(state, work_id).await;
    sync_work_location(state, work_id).await
}

pub async fn create_alert(
    state: &AppState,
    kind: &str,
    work_id: Option<i64>,
    title: &str,
    message: &str,
) -> AppResult<i64> {
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO alerts (kind, work_id, title, message) VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(kind)
    .bind(work_id)
    .bind(title)
    .bind(message)
    .fetch_one(&state.pool)
    .await?;
    publish(
        state,
        "alert",
        json!({ "id": id, "kind": kind, "workId": work_id, "title": title, "message": message }),
    )
    .await;
    Ok(id)
}

// ---------- TMDB sync ----------

/// 由 TMDB episode group（分季组）生成的标准条目（季/集均为分组后的本地编号）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupedEpisode {
    pub season: i32,
    pub episode: i32,
    pub tmdb_episode_id: i64,
    pub title: String,
    pub air_date: Option<NaiveDate>,
}

/// 从分季组的子分组名解析季号：`Specials`→0，`Season 3`/`Season 3: Part 1`→3，`第 2 季`→2。
pub fn parse_group_season(name: &str) -> Option<i32> {
    let trimmed = name.trim();
    let lower = trimmed.to_lowercase();
    if lower.contains("special") || trimmed.contains("特别") || trimmed.contains("番外") {
        return Some(0);
    }
    if let Some(pos) = lower.find("season") {
        let rest = &lower[pos + "season".len()..];
        let digits: String = rest
            .trim_start_matches(|c: char| !c.is_ascii_digit())
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(n) = digits.parse::<i32>() {
            if n > 0 {
                return Some(n);
            }
        }
    }
    if let Some(pos) = trimmed.find('第') {
        let rest = trimmed[pos + '第'.len_utf8()..].trim_start();
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = digits.parse::<i32>() {
            if n > 0 && rest.contains('季') {
                return Some(n);
            }
        }
    }
    None
}

/// 把 TMDB 分季组展开成条目：按子分组名称/顺序得到季号，组内按 `order` 排列后从 1 连续编号。
/// 同名季（如 "Season 3" 与 "Season 3 Part 2"）会合并并续接集号。
pub fn build_group_items(group: &EpisodeGroupDetail) -> Vec<GroupedEpisode> {
    let mut subgroups = group.groups.clone();
    subgroups.sort_by_key(|g| g.order);
    let mut offsets: HashMap<i32, i32> = HashMap::new();
    let mut used_seasons: HashSet<i32> = HashSet::new();
    let mut next_fallback = 1i32;
    let mut out = Vec::new();
    for sg in subgroups {
        let season = match parse_group_season(&sg.name) {
            Some(n) => n,
            None => {
                while used_seasons.contains(&next_fallback) {
                    next_fallback += 1;
                }
                let n = next_fallback;
                next_fallback += 1;
                n
            }
        };
        used_seasons.insert(season);
        let mut eps = sg.episodes;
        eps.sort_by_key(|e| e.order);
        let base = offsets.get(&season).copied().unwrap_or(0);
        let ep_count = eps.len() as i32;
        for (idx, ep) in eps.into_iter().enumerate() {
            let local = base + idx as i32 + 1;
            let title = if ep.name.trim().is_empty() {
                format!("第{}集", local)
            } else {
                ep.name.trim().to_string()
            };
            out.push(GroupedEpisode {
                season,
                episode: local,
                tmdb_episode_id: ep.id,
                title,
                air_date: tmdb::parse_date(&ep.air_date),
            });
        }
        offsets.insert(season, base + ep_count);
    }
    out
}

/// 选择可用的 TMDB 分季组（type=6）：优先名为 "Seasons" 的组，并校验其覆盖了
/// 标准非特别篇季的全部集（避免采用不完整/过时的自定义分组）。
async fn resolve_episode_group(
    tctx: &TmdbSyncCtx<'_>,
    tv: &TvDetail,
) -> Option<EpisodeGroupDetail> {
    let groups = match tctx.tmdb.episode_groups(tv.id).await {
        Ok(g) => g,
        Err(e) => {
            tracing::warn!("episode groups {}/ list failed: {e}", tv.id);
            return None;
        }
    };
    let mut candidates: Vec<_> = groups.iter().filter(|g| g.r#type == 6).collect();
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by_key(|g| {
        if g.name.trim().eq_ignore_ascii_case("seasons") {
            0
        } else {
            1
        }
    });
    let mut standard_ids: HashSet<i64> = HashSet::new();
    for season in &tv.seasons {
        if season.season_number == 0 {
            continue;
        }
        match tctx.tmdb.season_detail(tv.id, season.season_number).await {
            Ok(sd) => standard_ids.extend(sd.episodes.iter().map(|e| e.id)),
            Err(e) => tracing::warn!(
                "episode group validation: season detail {}/{} failed: {e}",
                tv.id,
                season.season_number
            ),
        }
    }
    for cand in candidates {
        let detail = match tctx.tmdb.episode_group_detail(&cand.id).await {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!("episode group {} detail failed: {e}", cand.id);
                continue;
            }
        };
        if detail.groups.is_empty() {
            continue;
        }
        let group_ids: HashSet<i64> = detail
            .groups
            .iter()
            .flat_map(|g| g.episodes.iter().map(|e| e.id))
            .collect();
        let missing = standard_ids
            .iter()
            .filter(|id| !group_ids.contains(id))
            .count();
        if missing == 0 {
            return Some(detail);
        }
        tracing::info!(
            "episode group {} ({}) skipped: missing {} standard episodes",
            cand.id,
            cand.name,
            missing
        );
    }
    None
}

/// 未知上映/播出日期视为「未上映/未播出」（不计缺失）；只有明确日期且不晚于今天才算已发布。
fn released_on(air: Option<NaiveDate>, today: NaiveDate) -> bool {
    matches!(air, Some(d) if d <= today)
}

/// 剧集级发布判定上下文：用于处理 TMDB 部分旧剧集缺失 `air_date` 的情况。
#[derive(Debug, Clone, Copy)]
struct TvReleaseInfo<'a> {
    status: &'a str,
    first_air_date: Option<&'a str>,
    last_air_date: Option<&'a str>,
    max_regular_season: i32,
}

impl<'a> TvReleaseInfo<'a> {
    fn from_detail(tv: &'a TvDetail) -> Self {
        let max_regular_season = tv
            .seasons
            .iter()
            .filter(|s| s.season_number > 0)
            .map(|s| s.season_number)
            .max()
            .unwrap_or(0);
        Self {
            status: tv.status.as_str(),
            first_air_date: tv.first_air_date.as_deref(),
            last_air_date: tv.last_air_date.as_deref(),
            max_regular_season,
        }
    }

    fn parse_date_str(value: Option<&str>) -> Option<NaiveDate> {
        value
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .and_then(|v| NaiveDate::parse_from_str(v, "%Y-%m-%d").ok())
    }

    /// 已完结/已取消且已有播出记录的剧集：TMDB 缺失单集播出日期时按已播出处理，
    /// 避免老剧的缺失集被误判为「未播出」而绕过完整度检查。
    fn ended_and_aired(&self, today: NaiveDate) -> bool {
        let status = self.status.trim().to_ascii_lowercase();
        if !matches!(status.as_str(), "ended" | "canceled" | "cancelled") {
            return false;
        }
        let anchor = Self::parse_date_str(self.last_air_date)
            .or_else(|| Self::parse_date_str(self.first_air_date));
        matches!(anchor, Some(d) if d <= today)
    }

    /// 返回 `(released, from_explicit_air_date)`：
    /// - 有明确 `air_date`：仅当日期不晚于今天才算已播出；
    /// - 无 `air_date`：已完结剧集（且已开播）按已播出处理；连载剧仅对非最新一季且季已开播的历史季回退为已播出，
    ///   最新一季/特别篇的未知日期仍按未播出处理，避免把未定档新集误计为缺失。
    fn episode_release(
        &self,
        season_number: i32,
        episode_air: Option<NaiveDate>,
        season_air: Option<NaiveDate>,
        today: NaiveDate,
    ) -> (bool, bool) {
        if let Some(d) = episode_air {
            return (d <= today, true);
        }
        if self.ended_and_aired(today) {
            return (true, false);
        }
        if season_number > 0
            && self.max_regular_season > 0
            && season_number < self.max_regular_season
            && matches!(season_air, Some(d) if d <= today)
        {
            return (true, false);
        }
        (false, false)
    }
}

pub async fn sync_tv_items(
    state: &AppState,
    tctx: &TmdbSyncCtx<'_>,
    work_id: i64,
    tv: &TvDetail,
) -> AppResult<SyncSummary> {
    if let Some(group) = resolve_episode_group(tctx, tv).await {
        return sync_tv_items_from_group(state, tctx, work_id, tv, &group).await;
    }
    sync_tv_items_standard(state, tctx, work_id, tv).await
}

async fn sync_tv_items_from_group(
    state: &AppState,
    tctx: &TmdbSyncCtx<'_>,
    work_id: i64,
    tv: &TvDetail,
    group: &EpisodeGroupDetail,
) -> AppResult<SyncSummary> {
    let mut summary = SyncSummary::default();
    let existing = get_items(&state.pool, work_id).await?;
    let wanted = build_group_items(group);
    let release_info = TvReleaseInfo::from_detail(tv);
    let mut matched: HashSet<i64> = HashSet::new();
    // 所有条目写入（更新/新增/清理）放在同一事务内，避免中途失败留下半同步条目。
    let mut tx = state.pool.begin().await?;
    for ge in &wanted {
        let air = ge.air_date;
        let season_air = tv
            .seasons
            .iter()
            .find(|s| s.season_number == ge.season)
            .and_then(|s| tmdb::parse_date(&s.air_date));
        let (released_now, explicit_release) =
            release_info.episode_release(ge.season, air, season_air, tctx.today);
        let title = ge.title.clone();
        let label = format!("S{:02}E{:02} {}", ge.season, ge.episode, title);
        if let Some(item) = existing.iter().find(|i| {
            i.kind == "episode"
                && i.season_number == Some(ge.season)
                && i.episode_number == Some(ge.episode)
        }) {
            matched.insert(item.id);
            let newly = !item.released && explicit_release;
            let released = item.released || released_now;
            if newly
                || item.tmdb_id != Some(ge.tmdb_episode_id)
                || item.title != title
                || item.air_date != air
                || item.released != released
            {
                sqlx::query(
                    "UPDATE work_items SET tmdb_id = $1, title = $2, air_date = $3, released = $4, updated_at = now() WHERE id = $5",
                )
                .bind(ge.tmdb_episode_id)
                .bind(&title)
                .bind(air)
                .bind(released)
                .bind(item.id)
                .execute(&mut *tx)
                .await?;
            }
            if newly {
                summary.newly_released.push(label);
            }
        } else {
            sqlx::query(
                "INSERT INTO work_items (work_id, kind, tmdb_id, season_number, episode_number, title, air_date, released) \
                 VALUES ($1, 'episode', $2, $3, $4, $5, $6, $7)",
            )
            .bind(work_id)
            .bind(ge.tmdb_episode_id)
            .bind(ge.season)
            .bind(ge.episode)
            .bind(&title)
            .bind(air)
            .bind(released_now)
            .execute(&mut *tx)
            .await?;
            summary.new_items.push(label);
        }
    }
    // 分季结构外且未绑定文件的旧条目（如原版未拆分的长季条目）直接清理
    for item in &existing {
        if item.kind == "episode" && !matched.contains(&item.id) {
            if item.present || item.media_file_id.is_some() {
                tracing::warn!(
                    "grouped sync keeps present item {} (S{:?}E{:?}) for work {}",
                    item.id,
                    item.season_number,
                    item.episode_number,
                    work_id
                );
            } else {
                sqlx::query("DELETE FROM work_items WHERE id = $1")
                    .bind(item.id)
                    .execute(&mut *tx)
                    .await?;
            }
        }
    }
    tx.commit().await?;
    Ok(summary)
}

async fn sync_tv_items_standard(
    state: &AppState,
    tctx: &TmdbSyncCtx<'_>,
    work_id: i64,
    tv: &TvDetail,
) -> AppResult<SyncSummary> {
    let mut summary = SyncSummary::default();
    let existing = get_items(&state.pool, work_id).await?;
    let release_info = TvReleaseInfo::from_detail(tv);
    // 先完成 TMDB 网络请求（不持有数据库事务），再一次性事务写入条目。
    let mut episodes: Vec<(i32, i64, i32, String, Option<NaiveDate>, bool, bool)> = Vec::new();
    for season in &tv.seasons {
        let sn = season.season_number;
        let sd = match tctx.tmdb.season_detail(tv.id, sn).await {
            Ok(sd) => sd,
            Err(e) => {
                tracing::warn!("season detail {}/{} failed: {e}", tv.id, sn);
                continue;
            }
        };
        let season_air = tmdb::parse_date(&season.air_date);
        for ep in &sd.episodes {
            let air = tmdb::parse_date(&ep.air_date);
            let (released_now, explicit_release) =
                release_info.episode_release(sn, air, season_air, tctx.today);
            let title = if ep.name.trim().is_empty() {
                format!("第{}集", ep.episode_number)
            } else {
                ep.name.trim().to_string()
            };
            episodes.push((
                sn,
                ep.id,
                ep.episode_number,
                title,
                air,
                released_now,
                explicit_release,
            ));
        }
    }
    let mut tx = state.pool.begin().await?;
    for (sn, ep_id, ep_num, title, air, released_now, explicit_release) in &episodes {
        let label = format!("S{sn:02}E{ep_num:02} {title}");
        if let Some(item) = existing.iter().find(|i| {
            i.kind == "episode"
                && i.season_number == Some(*sn)
                && i.episode_number == Some(*ep_num)
        }) {
            let newly = !item.released && *explicit_release;
            let released = item.released || *released_now;
            if newly
                || item.tmdb_id != Some(*ep_id)
                || item.title != *title
                || item.air_date != *air
                || item.released != released
            {
                sqlx::query(
                    "UPDATE work_items SET tmdb_id = $1, title = $2, air_date = $3, released = $4, updated_at = now() WHERE id = $5",
                )
                .bind(*ep_id)
                .bind(title)
                .bind(*air)
                .bind(released)
                .bind(item.id)
                .execute(&mut *tx)
                .await?;
            }
            if newly {
                summary.newly_released.push(label);
            }
        } else {
            sqlx::query(
                "INSERT INTO work_items (work_id, kind, tmdb_id, season_number, episode_number, title, air_date, released) \
                 VALUES ($1, 'episode', $2, $3, $4, $5, $6, $7)",
            )
            .bind(work_id)
            .bind(*ep_id)
            .bind(*sn)
            .bind(*ep_num)
            .bind(title)
            .bind(*air)
            .bind(*released_now)
            .execute(&mut *tx)
            .await?;
            summary.new_items.push(label);
        }
    }
    tx.commit().await?;
    Ok(summary)
}

pub async fn sync_collection_items(
    state: &AppState,
    tctx: &TmdbSyncCtx<'_>,
    work_id: i64,
    collection_id: i64,
    known_current: Option<&MovieDetail>,
) -> AppResult<SyncSummary> {
    let mut summary = SyncSummary::default();
    let coll = tctx.tmdb.collection_detail(collection_id).await?;
    let existing = get_items(&state.pool, work_id).await?;
    // 先完成 TMDB 详情请求（不持有数据库事务），再一次性事务写入条目。
    let mut plan: Vec<(i64, String, Option<NaiveDate>, bool)> = Vec::new();
    for part in &coll.parts {
        let existing_item = existing
            .iter()
            .find(|i| i.kind == "movie" && i.tmdb_id == Some(part.id));
        let need_detail = match existing_item {
            None => true,
            Some(it) => !it.released,
        };
        let (rel_date, title) = if let Some(d) = known_current.filter(|d| d.id == part.id) {
            (d.regional_release_date(tctx.region), d.title.clone())
        } else if need_detail {
            match tctx.tmdb.movie_detail(part.id).await {
                Ok(d) => (d.regional_release_date(tctx.region), d.title.clone()),
                Err(e) => {
                    tracing::warn!("collection part detail {} failed: {e}", part.id);
                    (tmdb::parse_date(&part.release_date), part.title.clone())
                }
            }
        } else {
            (tmdb::parse_date(&part.release_date), part.title.clone())
        };
        let released_now = released_on(rel_date, tctx.today);
        let final_title = if title.trim().is_empty() {
            part.title.clone()
        } else {
            title
        };
        plan.push((part.id, final_title, rel_date, released_now));
    }
    let mut tx = state.pool.begin().await?;
    for (part_id, final_title, rel_date, released_now) in &plan {
        let existing_item = existing
            .iter()
            .find(|i| i.kind == "movie" && i.tmdb_id == Some(*part_id));
        let label = format!(
            "{} ({})",
            final_title,
            rel_date
                .map(|d| d.year().to_string())
                .unwrap_or_else(|| "未知年份".into())
        );
        if let Some(item) = existing_item {
            let newly = !item.released && *released_now;
            let released = if rel_date.is_none() { false } else { item.released || *released_now };
            if newly || item.title != *final_title || item.air_date != *rel_date || item.released != released {
                sqlx::query(
                    "UPDATE work_items SET title = $1, air_date = $2, released = $3, updated_at = now() WHERE id = $4",
                )
                .bind(final_title)
                .bind(*rel_date)
                .bind(released)
                .bind(item.id)
                .execute(&mut *tx)
                .await?;
            }
            if newly {
                summary.newly_released.push(label);
            }
        } else {
            sqlx::query(
                "INSERT INTO work_items (work_id, kind, tmdb_id, title, air_date, released) VALUES ($1, 'movie', $2, $3, $4, $5)",
            )
            .bind(work_id)
            .bind(*part_id)
            .bind(final_title)
            .bind(*rel_date)
            .bind(*released_now)
            .execute(&mut *tx)
            .await?;
            summary.new_items.push(label);
        }
    }
    tx.commit().await?;
    Ok(summary)
}

/// 构造批量刷新用的 TMDB 上下文（设置与 HTTP Client 由调用方一次性加载/创建并复用）。
pub async fn load_tmdb_sync_settings(state: &AppState) -> AppResult<settings::Settings> {
    settings::load_settings(&state.pool, &state.crypto_keys).await
}

/// Refresh one work from TMDB: adds new episodes/movies, flips unreleased→released items,
/// creates alerts and syncs the folder location.
#[allow(dead_code)]
pub async fn refresh_work(state: &AppState, work_id: i64) -> AppResult<SyncSummary> {
    let st = settings::load_settings(&state.pool, &state.crypto_keys).await?;
    let tmdb = TmdbClient::new(&st.tmdb)?;
    let today = Utc::now().date_naive();
    let tctx = TmdbSyncCtx {
        tmdb: &tmdb,
        region: &st.tmdb.region,
        today,
    };
    refresh_work_with_ctx(state, work_id, &tctx).await
}

/// 与 `refresh_work` 相同，但复用调用方预先构建的 TmdbClient/设置上下文（避免每个作品重建 client）。
pub async fn refresh_work_with_ctx(
    state: &AppState,
    work_id: i64,
    tctx: &TmdbSyncCtx<'_>,
) -> AppResult<SyncSummary> {
    let work = get_work(&state.pool, work_id).await?;
    let mut summary = SyncSummary::default();
    if work.status == "library" {
        return Ok(summary);
    }
    match work.kind.as_str() {
        "tv" => {
            let detail = tctx.tmdb.tv_detail(work.tmdb_id).await?;
            let year = tmdb::parse_date(&detail.first_air_date).map(|d| d.year());
            sqlx::query(
                "UPDATE works SET title = $1, original_title = $2, year = COALESCE($3, year), poster_path = COALESCE($4, poster_path), overview = $5, updated_at = now() WHERE id = $6",
            )
            .bind(&detail.name)
            .bind(&detail.original_name)
            .bind(year)
            .bind(&detail.poster_path)
            .bind(&detail.overview)
            .bind(work_id)
            .execute(&state.pool)
            .await?;
            summary = sync_tv_items(state, tctx, work_id, &detail).await?;
        }
        "collection" => {
            let coll = tctx.tmdb.collection_detail(work.tmdb_id).await?;
            sqlx::query(
                "UPDATE works SET title = $1, poster_path = COALESCE($2, poster_path), updated_at = now() WHERE id = $3",
            )
            .bind(&coll.name)
            .bind(&coll.poster_path)
            .bind(work_id)
            .execute(&state.pool)
            .await?;
            summary = sync_collection_items(state, tctx, work_id, coll.id, None).await?;
        }
        "movie" => {
            let d = tctx.tmdb.movie_detail(work.tmdb_id).await?;
            let rel_date = d.regional_release_date(tctx.region);
            let released_now = released_on(rel_date, tctx.today);
            let items = get_items(&state.pool, work_id).await?;
            if let Some(item) = items.first() {
                if released_now && !item.released {
                    sqlx::query(
                        "UPDATE work_items SET released = true, air_date = COALESCE($1, air_date), updated_at = now() WHERE id = $2",
                    )
                    .bind(rel_date)
                    .bind(item.id)
                    .execute(&state.pool)
                    .await?;
                    summary.newly_released.push(d.title.clone());
                } else if !released_now && item.released {
                    // 上映日期缺失/被延后到未来：回退为未上映，避免误计缺失
                    sqlx::query(
                        "UPDATE work_items SET released = false, air_date = $1, updated_at = now() WHERE id = $2",
                    )
                    .bind(rel_date)
                    .bind(item.id)
                    .execute(&state.pool)
                    .await?;
                }
            }
        }
        _ => {}
    }

    if !summary.new_items.is_empty() || !summary.newly_released.is_empty() {
        let mut parts: Vec<String> = Vec::new();
        if !summary.newly_released.is_empty() {
            parts.push(format!("已上映/播出：{}", summary.newly_released.join("、")));
        }
        if !summary.new_items.is_empty() {
            parts.push(format!("发现新内容：{}", summary.new_items.join("、")));
        }
        let note = parts.join("；");
        let title = format!("《{}》有内容更新", work.title);
        let message = format!("《{}》{}。请查看不完整页面，重新扫描或忽略相应条目。", work.title, note);
        sqlx::query("UPDATE works SET needs_attention = true, attention_note = $1, updated_at = now() WHERE id = $2")
            .bind(&note)
            .bind(work_id)
            .execute(&state.pool)
            .await?;
        let _ = create_alert(state, "work_update", Some(work_id), &title, &message).await;
    }
    let updated = sync_work_location(state, work_id).await?;
    if updated.status != work.status {
        emit_work(state, work_id).await;
    } else if !summary.new_items.is_empty() || !summary.newly_released.is_empty() {
        emit_work(state, work_id).await;
    }
    Ok(summary)
}

/// Refresh every non-library work. Returns (checked, changed).
pub async fn refresh_all_incomplete(state: &AppState) -> AppResult<(usize, usize)> {
    let rows: Vec<(i64,)> = sqlx::query_as("SELECT id FROM works WHERE status <> 'library' ORDER BY id")
        .fetch_all(&state.pool)
        .await?;
    if rows.is_empty() {
        return Ok((0, 0));
    }
    // 设置与 TmdbClient 只加载/创建一次，供本轮全部作品复用。
    let st = load_tmdb_sync_settings(state).await?;
    let tmdb = TmdbClient::new(&st.tmdb)?;
    let today = Utc::now().date_naive();
    let tctx = TmdbSyncCtx {
        tmdb: &tmdb,
        region: &st.tmdb.region,
        today,
    };
    let mut changed = 0usize;
    for (id,) in &rows {
        let gate = state.cloud_write_gate.clone().acquire_owned().await.ok();
        let result = refresh_work_with_ctx(state, *id, &tctx).await;
        drop(gate);
        match result {
            Ok(s) => {
                if !s.new_items.is_empty() || !s.newly_released.is_empty() {
                    changed += 1;
                }
            }
            Err(e) => tracing::warn!("refresh work {id} failed: {e}"),
        }
    }
    Ok((rows.len(), changed))
}

/// Sets work status back to incomplete when a newly added missing item shows up.
#[allow(dead_code)]
pub async fn clear_attention(state: &AppState, work_id: i64) -> AppResult<()> {
    sqlx::query("UPDATE works SET needs_attention = false, attention_note = NULL, updated_at = now() WHERE id = $1")
        .bind(work_id)
        .execute(&state.pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tmdb::{EpisodeGroupDetail, EpisodeGroupEpisode, EpisodeGroupSubgroup};

    fn ep(id: i64, season: i32, num: i32, order: i32, name: &str, air: Option<&str>) -> EpisodeGroupEpisode {
        EpisodeGroupEpisode {
            id,
            season_number: season,
            episode_number: num,
            name: name.to_string(),
            air_date: air.map(|s| s.to_string()),
            order,
        }
    }

    fn sub(id: &str, name: &str, order: i32, episodes: Vec<EpisodeGroupEpisode>) -> EpisodeGroupSubgroup {
        EpisodeGroupSubgroup {
            id: id.to_string(),
            name: name.to_string(),
            order,
            episodes,
        }
    }

    #[test]
    fn parses_season_numbers_from_episode_group_names() {
        assert_eq!(parse_group_season("Season 1"), Some(1));
        assert_eq!(parse_group_season("Season 3: Part 1"), Some(3));
        assert_eq!(parse_group_season("seasons 2"), Some(2));
        assert_eq!(parse_group_season("Specials"), Some(0));
        assert_eq!(parse_group_season("Special"), Some(0));
        assert_eq!(parse_group_season("特别篇"), Some(0));
        assert_eq!(parse_group_season("第 2 季"), Some(2));
        assert_eq!(parse_group_season("第3季"), Some(3));
        assert_eq!(parse_group_season("Story Arcs"), None);
    }

    #[test]
    fn builds_grouped_items_with_local_episode_numbers() {
        // 模仿 TMDB "Seasons" 组：原版第 1 季 1..=4 集被拆成 Season 1 (第1-2集) 与 Season 2 (第3-4集)，
        // 另有 Specials 季号为 0；子分组顺序与 episodes 顺序故意打乱。
        let group = EpisodeGroupDetail {
            id: "g".into(),
            name: "Seasons".into(),
            r#type: 6,
            groups: vec![
                sub("s2", "Season 2", 2, vec![
                    ep(14, 1, 4, 1, "第四集", Some("2024-01-11")),
                    ep(13, 1, 3, 0, "第三集", Some("2024-01-04")),
                ]),
                sub("s1", "Season 1", 1, vec![
                    ep(11, 1, 1, 0, "第一集", Some("2024-01-01")),
                    ep(12, 1, 2, 1, "第二集", Some("2024-01-08")),
                ]),
                sub("sp", "Specials", 0, vec![
                    ep(21, 0, 9, 0, "特别篇", Some("2023-12-31")),
                ]),
            ],
        };
        let items = build_group_items(&group);
        let got: Vec<(i32, i32, i64, &str)> = items
            .iter()
            .map(|i| (i.season, i.episode, i.tmdb_episode_id, i.title.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                (0, 1, 21, "特别篇"),
                (1, 1, 11, "第一集"),
                (1, 2, 12, "第二集"),
                (2, 1, 13, "第三集"),
                (2, 2, 14, "第四集"),
            ]
        );
        assert_eq!(items[0].air_date, NaiveDate::from_ymd_opt(2023, 12, 31));
        assert_eq!(items[3].air_date, NaiveDate::from_ymd_opt(2024, 1, 4));
    }

    #[test]
    fn unknown_air_date_counts_as_unreleased() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 23).unwrap();
        assert!(!released_on(None, today));
        assert!(!released_on(NaiveDate::from_ymd_opt(2026, 12, 24), today));
        assert!(released_on(NaiveDate::from_ymd_opt(2026, 12, 23), today));
        assert!(released_on(NaiveDate::from_ymd_opt(2024, 4, 9), today));
    }

    #[test]
    fn missing_episode_air_date_uses_tv_status_and_historical_season_fallback() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        let past = NaiveDate::from_ymd_opt(1998, 3, 25).unwrap();
        let future = NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();

        // 已完结老剧：单集 air_date 缺失时按已播出处理，但不视为“新播出”触发提醒。
        let ended = TvReleaseInfo {
            status: "Ended",
            first_air_date: Some("1998-03-25"),
            last_air_date: Some("1998-06-10"),
            max_regular_season: 1,
        };
        assert_eq!(ended.episode_release(1, None, Some(past), today), (true, false));
        assert_eq!(ended.episode_release(1, Some(past), Some(past), today), (true, true));
        assert_eq!(ended.episode_release(1, Some(future), Some(past), today), (false, true));

        let canceled = TvReleaseInfo {
            status: "Canceled",
            first_air_date: Some("2020-01-01"),
            last_air_date: Some("2020-02-01"),
            max_regular_season: 1,
        };
        assert_eq!(canceled.episode_release(1, None, None, today), (true, false));

        // 已完结但最后播出日在未来：仍按未播出处理。
        let ending = TvReleaseInfo {
            status: "Ended",
            first_air_date: Some("2026-01-01"),
            last_air_date: Some("2027-01-01"),
            max_regular_season: 1,
        };
        assert_eq!(ending.episode_release(1, None, None, today), (false, false));

        // 连载剧：历史季已开播时缺失日期回退为已播出；最新一季与特别篇保守按未播出。
        let ongoing = TvReleaseInfo {
            status: "Returning Series",
            first_air_date: Some("2020-01-01"),
            last_air_date: Some("2026-12-01"),
            max_regular_season: 2,
        };
        assert_eq!(ongoing.episode_release(1, None, Some(past), today), (true, false));
        assert_eq!(ongoing.episode_release(1, None, None, today), (false, false));
        assert_eq!(ongoing.episode_release(2, None, Some(past), today), (false, false));
        assert_eq!(ongoing.episode_release(0, None, Some(past), today), (false, false));
    }

    #[test]
    fn merges_split_groups_of_same_season_continuously() {
        let group = EpisodeGroupDetail {
            id: "g".into(),
            name: "Seasons".into(),
            r#type: 6,
            groups: vec![
                sub("a", "Season 3", 3, vec![
                    ep(31, 1, 48, 0, "甲", None),
                    ep(32, 1, 49, 1, "乙", None),
                ]),
                sub("b", "Season 3: Part 2", 4, vec![
                    ep(33, 1, 50, 0, "丙", None),
                ]),
            ],
        };
        let items = build_group_items(&group);
        let got: Vec<(i32, i32, i64)> = items
            .iter()
            .map(|i| (i.season, i.episode, i.tmdb_episode_id))
            .collect();
        assert_eq!(got, vec![(3, 1, 31), (3, 2, 32), (3, 3, 33)]);
    }
}
