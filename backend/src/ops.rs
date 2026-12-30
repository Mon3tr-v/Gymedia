use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::Mutex;

use crate::bus::publish;
use crate::error::{AppError, AppResult};
use crate::state::AppState;

/// 内存中保留的最近后台操作数量（含运行中与已结束）。
const MAX_JOBS: usize = 40;

/// 通用后台操作进度（供前端右下角悬浮进度条展示）。
/// 所有耗时操作（批量入库、检查更新、删除、重试、重匹配等）在后台线程执行，
/// 通过 `GET /api/jobs` 与 SSE `job` 事件增量推送。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobView {
    pub id: String,
    /// confirm_work / confirm_works / delete_work / refresh_works / retry_media /
    /// rematch_media / delete_media / retry_all_failed / ignore_item / ignore_season
    pub kind: String,
    pub title: String,
    /// running | success | failed | partial
    pub status: String,
    pub total: i64,
    pub processed: i64,
    pub succeeded: i64,
    pub failed: i64,
    /// 正在处理的对象（文件/作品标题）
    pub current: String,
    pub message: String,
    pub created_at: String,
    pub started_at: String,
    pub finished_at: String,
    /// 额外结果数据（如 workId/mediaId/succeeded/failed 列表）
    pub result: Value,
    /// 关联对象信息（如 workId/itemId/mediaId），供前端按对象禁用/刷新
    pub meta: Value,
    /// 去重键：相同键的运行中任务只保留一个（不序列化给前端）
    #[serde(skip)]
    pub key: String,
}

impl JobView {
    pub fn is_running(&self) -> bool {
        self.status == "running"
    }
}

/// 后台操作注册表（单实例内存态；进程重启后未完成操作会由各自入口报错处理）。
#[derive(Default)]
pub struct OperationManager {
    inner: Mutex<VecDeque<JobView>>,
    seq: AtomicU64,
}

impl OperationManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// 创建任务；若 `key` 非空且已有同键运行中任务，则直接返回该任务（created=false）。
    /// 总数达到上限且全部为运行中任务时拒绝新建，避免内存任务表无限增长。
    pub async fn create(
        &self,
        kind: &str,
        title: String,
        total: i64,
        key: Option<String>,
        meta: Value,
    ) -> AppResult<(JobView, bool)> {
        let mut q = self.inner.lock().await;
        if let Some(k) = key.as_deref().filter(|k| !k.is_empty()) {
            if let Some(existing) = q.iter().find(|j| j.is_running() && j.key == k) {
                return Ok((existing.clone(), false));
            }
        }
        while q.len() >= MAX_JOBS {
            if let Some(pos) = q.iter().rposition(|j| !j.is_running()) {
                q.remove(pos);
            } else {
                return Err(AppError::conflict(
                    "后台任务数量已达上限（全部在运行中），请稍后再试",
                ));
            }
        }
        let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let now = Utc::now().to_rfc3339();
        let job = JobView {
            id: format!("op{n}"),
            kind: kind.to_string(),
            title,
            status: "running".into(),
            total: total.max(0),
            processed: 0,
            succeeded: 0,
            failed: 0,
            current: String::new(),
            message: "已开始".into(),
            created_at: now.clone(),
            started_at: now,
            finished_at: String::new(),
            result: Value::Null,
            meta,
            key: key.unwrap_or_default(),
        };
        q.push_front(job.clone());
        Ok((job, true))
    }

    pub async fn patch<F: FnOnce(&mut JobView)>(&self, id: &str, f: F) -> Option<JobView> {
        let mut q = self.inner.lock().await;
        let job = q.iter_mut().find(|j| j.id == id)?;
        f(job);
        Some(job.clone())
    }

    /// 标记任务结束（不修改 processed/succeeded/failed，由调用方在 completion 前填写）。
    pub async fn complete(
        &self,
        id: &str,
        status: &str,
        message: String,
        result: Value,
    ) -> Option<JobView> {
        let mut q = self.inner.lock().await;
        let job = q.iter_mut().find(|j| j.id == id)?;
        job.status = status.to_string();
        job.message = message;
        job.result = result;
        job.current = String::new();
        job.finished_at = Utc::now().to_rfc3339();
        Some(job.clone())
    }

    pub async fn list(&self, active_only: bool, limit: usize) -> Vec<JobView> {
        let q = self.inner.lock().await;
        q.iter()
            .filter(|j| !active_only || j.is_running())
            .take(limit)
            .cloned()
            .collect()
    }

    pub async fn get(&self, id: &str) -> Option<JobView> {
        let q = self.inner.lock().await;
        q.iter().find(|j| j.id == id).cloned()
    }
}

async fn emit(state: &AppState, job: &JobView) {
    if let Ok(v) = serde_json::to_value(job) {
        publish(state, "job", v).await;
    }
}

/// 创建任务并广播 `job` 事件；若命中同键运行中任务则不重复广播。
pub async fn create_job(
    state: &AppState,
    kind: &str,
    title: String,
    total: i64,
    key: Option<String>,
    meta: Value,
) -> AppResult<(JobView, bool)> {
    let (job, created) = state.ops.create(kind, title, total, key, meta).await?;
    if created {
        emit(state, &job).await;
    }
    Ok((job, created))
}

/// 更新进度并广播事件。
pub async fn update_job<F: FnOnce(&mut JobView)>(state: &AppState, id: &str, f: F) {
    if let Some(job) = state.ops.patch(id, f).await {
        emit(state, &job).await;
    }
}

/// 标记任务结束并广播事件。`status`: success | failed | partial。
pub async fn finish_job(
    state: &AppState,
    id: &str,
    status: &str,
    message: String,
    result: Value,
) {
    if let Some(job) = state.ops.complete(id, status, message, result).await {
        emit(state, &job).await;
    }
}

/// 任务最终状态判定：全部成功 success；部分成功 partial；全部失败 failed。
pub fn final_status(succeeded: i64, failed: i64) -> &'static str {
    if failed == 0 {
        "success"
    } else if succeeded == 0 {
        "failed"
    } else {
        "partial"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn create_dedupes_running_jobs_and_completes() {
        let mgr = OperationManager::new();
        let (a, created) = mgr
            .create("retry_media", "重试：a.mkv".into(), 1, Some("retry:1".into()), json!({"mediaId": 1}))
            .await
            .unwrap();
        assert!(created);
        let (b, created2) = mgr
            .create("retry_media", "重试：a.mkv".into(), 1, Some("retry:1".into()), json!({"mediaId": 1}))
            .await
            .unwrap();
        assert!(!created2);
        assert_eq!(a.id, b.id);

        mgr.patch(&a.id, |j| {
            j.processed = 1;
            j.succeeded = 1;
        })
        .await
        .unwrap();
        let done = mgr
            .complete(&a.id, "success", "完成".into(), json!({"mediaId": 1}))
            .await
            .unwrap();
        assert_eq!(done.status, "success");
        assert!(!done.finished_at.is_empty());
        assert_eq!(done.succeeded, 1);

        // 完成后同键可创建新任务
        let (c, created3) = mgr
            .create("retry_media", "重试：a.mkv".into(), 1, Some("retry:1".into()), Value::Null)
            .await
            .unwrap();
        assert!(created3);
        assert_ne!(c.id, a.id);

        let active = mgr.list(true, 10).await;
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, c.id);
    }

    #[tokio::test]
    async fn list_keeps_recent_jobs_and_final_status() {
        let mgr = OperationManager::new();
        for i in 0..(MAX_JOBS + 5) {
            let (j, _) = mgr
                .create("confirm_work", format!("任务 {i}"), 1, None, Value::Null)
                .await
                .unwrap();
            mgr.complete(&j.id, "success", "完成".into(), Value::Null).await;
        }
        let all = mgr.list(false, 100).await;
        assert_eq!(all.len(), MAX_JOBS);
        assert_eq!(final_status(2, 0), "success");
        assert_eq!(final_status(0, 1), "failed");
        assert_eq!(final_status(1, 1), "partial");
    }

    #[tokio::test]
    async fn create_rejects_when_all_slots_are_running() {
        let mgr = OperationManager::new();
        for i in 0..MAX_JOBS {
            mgr.create("confirm_work", format!("运行中 {i}"), 1, None, Value::Null)
                .await
                .unwrap();
        }
        let err = mgr
            .create("confirm_work", "超出上限".into(), 1, None, Value::Null)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("上限"));
        assert_eq!(mgr.list(false, 100).await.len(), MAX_JOBS);
    }
}
