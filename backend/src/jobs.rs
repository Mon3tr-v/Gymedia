use std::time::Duration;

use crate::bus::log_activity;
use crate::error::AppResult;
use crate::pipeline;
use crate::settings;
use crate::state::AppState;

/// Marks tasks left in "running" as failed (single backend instance assumption).
pub async fn recover_stale_tasks(state: &AppState) {
    let res = sqlx::query(
        "UPDATE tasks SET status = 'failed', message = '服务重启，任务中断', finished_at = now() WHERE status = 'running'",
    )
    .execute(&state.pool)
    .await;
    if let Ok(r) = res {
        if r.rows_affected() > 0 {
            tracing::warn!("marked {} stale running task(s) as failed", r.rows_affected());
        }
    }
}

/// 启动时恢复因崩溃/重启遗留在 pending/probing 的媒体文件：
/// 它们可能来自重匹配/重试（已从旧作品 detach，文件也不在 inbox，普通扫描永远不会再碰到），
/// 统一回滚条目的 present 引用并标记为 failed/error，使其在失败页可见并可重试/重新匹配；
/// 同时清理因此变成零文件且非 library 的空作品。
pub async fn recover_interrupted_media(state: &AppState) -> AppResult<u64> {
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM media_files WHERE status IN ('pending', 'probing') ORDER BY id",
    )
    .fetch_all(&state.pool)
    .await?;
    if ids.is_empty() {
        return Ok(0);
    }

    let mut tx = state.pool.begin().await?;
    let affected_works: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT work_id FROM ( \
             SELECT work_id FROM media_files WHERE id = ANY($1) AND work_id IS NOT NULL \
             UNION \
             SELECT work_id FROM work_items WHERE media_file_id = ANY($1) \
         ) t",
    )
    .bind(&ids)
    .fetch_all(&mut *tx)
    .await?;

    sqlx::query(
        "UPDATE work_items SET present = false, media_file_id = NULL, updated_at = now() \
         WHERE media_file_id = ANY($1)",
    )
    .bind(&ids)
    .execute(&mut *tx)
    .await?;

    let recovered = sqlx::query(
        "UPDATE media_files SET status = 'failed', failure_code = 'error', \
         failure_reason = '服务重启，任务中断，请重试或重新匹配', \
         work_id = NULL, work_item_id = NULL, updated_at = now() \
         WHERE id = ANY($1) AND status IN ('pending', 'probing')",
    )
    .bind(&ids)
    .execute(&mut *tx)
    .await?
    .rows_affected();

    for work_id in affected_works {
        let present: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM work_items WHERE work_id = $1 AND present = true",
        )
        .bind(work_id)
        .fetch_one(&mut *tx)
        .await?;
        if present == 0 {
            sqlx::query("DELETE FROM works WHERE id = $1 AND status <> 'library'")
                .bind(work_id)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;

    if recovered > 0 {
        tracing::warn!(
            "recovered {recovered} interrupted media file(s) (pending/probing) as failed"
        );
        log_activity(
            state,
            "warn",
            "scan",
            &format!("服务重启：{recovered} 个未完成媒体文件已标记为失败，可在失败页重试或重新匹配"),
            Some(serde_json::json!({ "count": recovered })),
        )
        .await;
    }
    Ok(recovered)
}

/// Periodic TMDB refresh: detects newly aired/released items and creates alerts.
pub fn spawn_scheduler(state: AppState) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(30)).await;
        run_refresh_tick(&state).await;
        loop {
            let hours = settings::load_scan(&state.pool)
                .await
                .map(|s| s.refresh_hours.max(1))
                .unwrap_or(6);
            tokio::time::sleep(Duration::from_secs(hours.saturating_mul(3600))).await;
            run_refresh_tick(&state).await;
        }
    });
}

async fn run_refresh_tick(state: &AppState) {
    match settings::load_tmdb(&state.pool, &state.crypto_keys).await {
        Ok(t) if !t.api_key.trim().is_empty() => {}
        _ => return,
    }
    match pipeline::refresh_all(state).await {
        Ok((checked, changed)) => {
            if checked > 0 {
                tracing::info!("scheduled TMDB refresh: checked={checked}, changed={changed}");
            }
        }
        Err(e) => tracing::warn!("scheduled TMDB refresh failed: {e}"),
    }
}
