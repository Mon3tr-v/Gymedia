use std::time::Duration;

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
    match settings::load_tmdb(&state.pool, &state.crypto_key).await {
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
