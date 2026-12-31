use std::sync::Arc;

use sqlx::PgPool;

use crate::bus::EventBus;
use crate::config::AppConfig;
use crate::crypto::CryptoKeys;
use crate::guangya::GuangyaManager;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub redis: redis::Client,
    pub config: Arc<AppConfig>,
    pub crypto_keys: Arc<CryptoKeys>,
    pub bus: EventBus,
    pub guangya: Arc<GuangyaManager>,
    /// 随机 token，保护仅限容器内访问的 Range 探测代理（/internal/probe/{fileId}?token=...）
    pub probe_token: String,
    /// 探测代理的本机基地址，例如 http://127.0.0.1:8080
    pub probe_base_url: String,
    /// STRM 全量同步是否正在进行（防并发）
    pub strm_running: Arc<std::sync::atomic::AtomicBool>,
    /// 串行化全量 STRM 同步与入库后按作品增量同步，避免并发改写 strm_files / 本地文件
    pub strm_op_lock: Arc<tokio::sync::Mutex<()>>,
    /// 入库后按作品增量生成 STRM 的串行队列发送端
    pub strm_work_tx: tokio::sync::mpsc::UnboundedSender<i64>,
    /// 排队或处理中的按作品 STRM 任务数
    pub strm_work_pending: Arc<std::sync::atomic::AtomicUsize>,
    /// JSON 秒传后台任务运行时状态（同一时刻只允许一个导入/导出任务）
    pub miaochuan: Arc<crate::miaochuan::MiaochuanRuntime>,
    /// 通用后台操作进度（确认入库/检查更新/删除/重试/重匹配等，前端右下角悬浮展示）
    pub ops: Arc<crate::ops::OperationManager>,
    /// 跨重匹配任务共享的进程级目录缓存（带 TTL，写操作/清理后按需失效）
    pub dir_cache: Arc<crate::pipeline::mover::DirCache>,
    /// 云盘写操作全局串行闸门（扫描、重匹配/重试、确认入库、删除、忽略、检查更新等共享；
    /// 同一时刻只允许一个会移动/删除/重命名云盘目录或改写作品状态的任务执行，其余排队）
    pub cloud_write_gate: Arc<tokio::sync::Semaphore>,
    /// `/playgy` 有效签名请求的进程级速率限制（保护光鸭取链接口不被泄露 URL 刷爆）
    pub play_rate: Arc<crate::strm::PlayRateLimiter>,
}
