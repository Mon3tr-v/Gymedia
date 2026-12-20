use std::sync::Arc;

use sqlx::PgPool;

use crate::bus::EventBus;
use crate::config::AppConfig;
use crate::guangya::GuangyaManager;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub redis: redis::Client,
    pub config: Arc<AppConfig>,
    pub crypto_key: Arc<[u8; 32]>,
    pub bus: EventBus,
    pub guangya: Arc<GuangyaManager>,
    /// 随机 token，保护仅限容器内访问的 Range 探测代理（/internal/probe/{fileId}?token=...）
    pub probe_token: String,
    /// 探测代理的本机基地址，例如 http://127.0.0.1:8080
    pub probe_base_url: String,
    /// STRM 同步是否正在进行（防并发）
    pub strm_running: Arc<std::sync::atomic::AtomicBool>,
    /// JSON 秒传后台任务运行时状态（同一时刻只允许一个导入/导出任务）
    pub miaochuan: Arc<crate::miaochuan::MiaochuanRuntime>,
    /// 失败项「全部重试」后台任务进度（同一时刻只允许一个）
    pub retry_batch: Arc<crate::pipeline::RetryBatchState>,
}
