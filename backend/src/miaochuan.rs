use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, BufWriter, Cursor, Read, Write};
use std::marker::PhantomData;
use std::path::{Path as FsPath, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::Response;
use axum::Json;
use base64::Engine;
use chrono::{DateTime, Utc};
use futures::future::{join_all, BoxFuture};
use futures::stream::{FuturesUnordered, StreamExt};
use serde::de::{
    self, DeserializeSeed, Deserializer as SerdeDeserializer, IgnoredAny, MapAccess, SeqAccess,
    Visitor,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{FromRow, PgPool};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::error::{AppError, AppResult};
use crate::settings;
use crate::state::AppState;

/// 光鸭秒传接口（优先新版 userres 前缀，回退旧 bizuserres 前缀）。
const API_TOKEN_USER: &str = "/userres/v1/get_res_center_token";
const API_TOKEN_ND: &str = "/nd.bizuserres.s/v1/get_res_center_token";
const API_DELETE_TASK_USER: &str = "/userres/v1/file/delete_upload_task";
const API_DELETE_TASK_ND: &str = "/nd.bizuserres.s/v1/file/delete_upload_task";
const API_CREATE_DIR: &str = "/nd.bizuserres.s/v1/file/create_dir";
const API_FILE_DETAIL: &str = "/nd.bizuserres.s/v1/file/get_file_detail";
const API_COPY_FILE: &str = "/userres/v1/file/copy_file";
const API_TASK_STATUS: &str = "/userres/v1/get_task_status";
const API_FILE_LIST: &str = "/userres/v1/file/get_file_list";

/// 与 123FastLink 一致的 Base62 字母表（数字 → 小写 → 大写）。
const BASE62_ALPHABET: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
const MAX_FILES: usize = 2_000_000;
/// 上传的秒传 JSON 体积上限（流式落盘，不占内存；nginx client_max_body_size 同步为 512m）
const MAX_UPLOAD_BYTES: usize = 512 * 1024 * 1024;
/// 光鸭 fastlink 外层包装 JSON 的体积上限（只包含短字段 + 超长 link 字符串）
const MAX_FASTLINK_WRAPPER_BYTES: u64 = 256 * 1024 * 1024;
/// 光鸭 fastlink 解压后的标准 JSON 体积上限（流式落盘）
const MAX_FASTLINK_EXPANDED_BYTES: u64 = 1024 * 1024 * 1024;
/// 流式解析后分批写入 miaochuan_items 的批大小
const IMPORT_INSERT_CHUNK: usize = 5_000;
/// delete_upload_task 合并批量（未命中的 taskId 每攒满 50 个发一次请求）
const DELETE_TASK_BATCH: usize = 50;
const BATCH_SIZE: i64 = 200;
/// 导入任务同时保持的最大在途文件数（可用环境变量 MIAOCHUAN_CONCURRENCY 覆盖，范围 1–32）。
const DEFAULT_CONCURRENCY: usize = 24;
/// 每个接口桶初始的最小请求间隔毫秒数（实测光鸭按接口路径独立限流，单接口约 20–24 req/s；
/// 默认 45ms ≈ 22 req/s，可用环境变量 MIAOCHUAN_MIN_INTERVAL_MS 覆盖，范围 5–500）。
const DEFAULT_MIN_INTERVAL_MS: u64 = 45;
/// 处理结果攒够这么多条或距上次落库超过 FLUSH_INTERVAL_MS 时批量写入数据库。
const FLUSH_ROWS: usize = 32;
const FLUSH_INTERVAL_MS: u64 = 400;

// 限流桶按接口操作维度划分（不同接口路径在光鸭侧独立计数，可并行互不占配额）。
// 光鸭官方开放平台文档（https://app.guangyapan.com/pan/docs/open-api 第10节）：
// 接口按 IP 限流，官方 OpenAPI 的 get_file_list / get_task_status 为 5 次/秒/IP，
// get_file_detail / create_dir / rename / move_file / get_res_center_token /
// delete_upload_task 等为 2 次/秒/IP；超限返回 HTTP 429 或 HTTP 200 + code=127。
// 本模块调用的是 C 端接口（/userres/...），实测同一接口可到约 20 次/秒，
// 因此默认仍用 MIAOCHUAN_MIN_INTERVAL_MS=45ms；若改用官方 /openapi 端点，应调至 >=500ms（列表/任务状态 >=200ms）。
const BUCKET_TOKEN: &str = "get_res_center_token";
const BUCKET_CREATE_DIR: &str = "create_dir";
const BUCKET_DELETE_TASK: &str = "delete_upload_task";
const BUCKET_COPY_FILE: &str = "copy_file";
const BUCKET_TASK_STATUS: &str = "get_task_status";
const BUCKET_LIST: &str = "get_file_list";
/// 原生光鸭 JSON 云端直连复制：并发任务数、单次 copy_file 最多源 ID 数、单任务等待超时（秒）
const COPY_CONCURRENCY: usize = 12;
const COPY_BATCH_MAX: usize = 200;
const DEFAULT_COPY_TIMEOUT_SECS: u64 = 300;

struct BucketState {
    next_slot: tokio::time::Instant,
    interval: Duration,
    ok_run: u32,
    rate_hits: u32,
}

/// 按接口路径分桶的自适应限流器：每个接口独立按间隔均匀放行；某接口遇 127 时只冷却并降速该桶，
/// 连续成功后逐步恢复到初始速率。
struct RateLimiter {
    init_interval: Duration,
    max_interval: Duration,
    buckets: tokio::sync::Mutex<HashMap<&'static str, Arc<tokio::sync::Mutex<BucketState>>>>,
}

impl RateLimiter {
    fn new(init_interval: Duration) -> Self {
        let init_ms = (init_interval.as_millis() as u64).clamp(5, 500);
        let init_interval = Duration::from_millis(init_ms);
        Self {
            init_interval,
            max_interval: Duration::from_millis((init_ms * 3).clamp(20, 1500)),
            buckets: tokio::sync::Mutex::new(HashMap::new()),
        }
    }

    async fn bucket(&self, key: &'static str) -> Arc<tokio::sync::Mutex<BucketState>> {
        let mut map = self.buckets.lock().await;
        map.entry(key)
            .or_insert_with(|| {
                Arc::new(tokio::sync::Mutex::new(BucketState {
                    next_slot: tokio::time::Instant::now(),
                    interval: self.init_interval,
                    ok_run: 0,
                    rate_hits: 0,
                }))
            })
            .clone()
    }

    async fn acquire(&self, key: &'static str) {
        let bucket = self.bucket(key).await;
        let slot = {
            let mut st = bucket.lock().await;
            let now = tokio::time::Instant::now();
            let slot = if st.next_slot > now { st.next_slot } else { now };
            st.next_slot = slot + st.interval;
            slot
        };
        let now = tokio::time::Instant::now();
        if slot > now {
            tokio::time::sleep_until(slot).await;
        }
    }

    /// 该接口命中限流：只暂停/降速这个接口桶（指数退避 1s→2s→4s→8s，间隔 ×1.25，上限 3 倍）。
    async fn on_rate_limited(&self, key: &'static str) {
        let bucket = self.bucket(key).await;
        let mut st = bucket.lock().await;
        st.rate_hits = st.rate_hits.saturating_add(1);
        let shift = (st.rate_hits.saturating_sub(1)).min(3);
        let backoff_ms = (1050u64.saturating_mul(1u64 << shift)).min(8000);
        let until = tokio::time::Instant::now() + Duration::from_millis(backoff_ms);
        if st.next_slot < until {
            st.next_slot = until;
        }
        let cur_ms = st.interval.as_millis() as u64;
        let slower = (cur_ms * 125 / 100).max(cur_ms + 5);
        let capped = slower.min(self.max_interval.as_millis() as u64);
        st.interval = Duration::from_millis(capped);
        st.ok_run = 0;
    }

    /// 成功后累计，连续稳定 100 次时把间隔回调 2ms（不低于初始间隔）；并清零连续限流计数。
    async fn on_success(&self, key: &'static str) {
        let bucket = self.bucket(key).await;
        let mut st = bucket.lock().await;
        st.rate_hits = 0;
        if self.init_interval == self.max_interval {
            return;
        }
        if st.interval > self.init_interval {
            st.ok_run += 1;
            if st.ok_run >= 100 {
                let cur_ms = st.interval.as_millis() as u64;
                let faster = cur_ms.saturating_sub(2).max(self.init_interval.as_millis() as u64);
                st.interval = Duration::from_millis(faster);
                st.ok_run = 0;
            }
        }
    }
}

/// 未命中秒传库存后的待删除 taskId 队列：攒满 50 个合并一次 delete_upload_task。
#[derive(Default)]
struct DeleteQueue {
    inner: tokio::sync::Mutex<Vec<String>>,
}

impl DeleteQueue {
    async fn push(&self, task_id: String) {
        self.inner.lock().await.push(task_id);
    }

    async fn take_batch(&self, force: bool) -> Vec<String> {
        let mut g = self.inner.lock().await;
        let n = if force {
            g.len()
        } else if g.len() >= DELETE_TASK_BATCH {
            DELETE_TASK_BATCH
        } else {
            0
        };
        if n == 0 {
            return Vec::new();
        }
        g.drain(..n).collect()
    }
}

// ---------- Runtime ----------

pub struct JobControl {
    pub job_id: i64,
    pub paused: AtomicBool,
    pub canceled: AtomicBool,
}

impl JobControl {
    fn new(job_id: i64) -> Self {
        Self {
            job_id,
            paused: AtomicBool::new(false),
            canceled: AtomicBool::new(false),
        }
    }
    fn should_cancel(&self) -> bool {
        self.canceled.load(Ordering::SeqCst)
    }
    fn should_pause(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }
}

#[derive(Default)]
enum RuntimeSlot {
    #[default]
    Idle,
    /// 导入请求正在上传/解析请求体，尚未创建或激活后台任务；防止并发上传绕过互斥。
    Uploading,
    Running(Arc<JobControl>),
}

#[derive(Default)]
pub struct MiaochuanRuntime {
    slot: Mutex<RuntimeSlot>,
}

impl MiaochuanRuntime {
    fn lock_slot(&self) -> std::sync::MutexGuard<'_, RuntimeSlot> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn active_job_id(&self) -> Option<i64> {
        match &*self.lock_slot() {
            RuntimeSlot::Running(c) => Some(c.job_id),
            _ => None,
        }
    }
    pub fn is_busy(&self) -> bool {
        !matches!(*self.lock_slot(), RuntimeSlot::Idle)
    }
    fn control_for(&self, job_id: i64) -> Option<Arc<JobControl>> {
        match &*self.lock_slot() {
            RuntimeSlot::Running(c) if c.job_id == job_id => Some(c.clone()),
            _ => None,
        }
    }
    /// 在读取 512MB 上传请求体前原子占用秒传运行槽；失败（已有上传/任务）返回 None。
    pub fn try_reserve_upload(self: &Arc<Self>) -> Option<UploadReservation> {
        let mut slot = self.lock_slot();
        if matches!(*slot, RuntimeSlot::Idle) {
            *slot = RuntimeSlot::Uploading;
            Some(UploadReservation {
                runtime: self.clone(),
                armed: true,
            })
        } else {
            None
        }
    }
    fn activate_job(&self, job_id: i64, from_upload: bool) -> AppResult<Arc<JobControl>> {
        let mut slot = self.lock_slot();
        match &*slot {
            RuntimeSlot::Idle => {}
            RuntimeSlot::Uploading if from_upload => {}
            _ => {
                return Err(AppError::conflict(
                    "已有秒传任务正在进行中，请先等待完成或暂停/取消",
                ))
            }
        }
        let ctrl = Arc::new(JobControl::new(job_id));
        *slot = RuntimeSlot::Running(ctrl.clone());
        Ok(ctrl)
    }
    fn release_upload(&self) {
        let mut slot = self.lock_slot();
        if matches!(*slot, RuntimeSlot::Uploading) {
            *slot = RuntimeSlot::Idle;
        }
    }
    fn clear_job(&self, job_id: i64) {
        let mut slot = self.lock_slot();
        if matches!(&*slot, RuntimeSlot::Running(c) if c.job_id == job_id) {
            *slot = RuntimeSlot::Idle;
        }
    }
}

/// 上传阶段占位守卫：提前释放（如上传失败/请求提前返回）或激活为后台任务时转移占位。
pub struct UploadReservation {
    runtime: Arc<MiaochuanRuntime>,
    armed: bool,
}

impl UploadReservation {
    pub fn activate(mut self, job_id: i64) -> AppResult<Arc<JobControl>> {
        let ctrl = self.runtime.activate_job(job_id, true)?;
        self.armed = false;
        Ok(ctrl)
    }
}

impl Drop for UploadReservation {
    fn drop(&mut self) {
        if self.armed {
            self.runtime.release_upload();
        }
    }
}

/// 后台任务槽守卫：任务正常结束或 panic unwind 时都会清理运行槽。
struct JobSlotGuard {
    runtime: Arc<MiaochuanRuntime>,
    job_id: i64,
}

impl Drop for JobSlotGuard {
    fn drop(&mut self) {
        self.runtime.clear_job(self.job_id);
    }
}

/// 启动时把中断的任务置为可恢复状态。
pub async fn recover_stale(pool: &PgPool) {
    let _ = sqlx::query(
        "UPDATE miaochuan_jobs SET status = 'paused', message = '服务重启，任务已暂停，可点击继续', updated_at = now() \
         WHERE status = 'running' AND kind = 'import'",
    )
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "UPDATE miaochuan_jobs SET status = 'failed', message = '服务重启，导出已中断，请重新发起', finished_at = now(), updated_at = now() \
         WHERE status = 'running' AND kind = 'export'",
    )
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "UPDATE miaochuan_jobs SET status = 'failed', message = '服务重启，任务未完成，请重新发起', finished_at = now(), updated_at = now() \
         WHERE status = 'pending'",
    )
    .execute(pool)
    .await;
    // 清理上次进程遗留的导入临时 JSON（中断的上传/解析）
    if let Ok(mut rd) = tokio::fs::read_dir(upload_tmp_dir()).await {
        while let Ok(Some(ent)) = rd.next_entry().await {
            if ent.file_name().to_string_lossy().starts_with("upload-") {
                let _ = tokio::fs::remove_file(ent.path()).await;
            }
        }
    }
}

// ---------- Rows ----------

#[derive(Debug, Clone, FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobRow {
    pub id: i64,
    pub kind: String,
    pub status: String,
    pub sample: bool,
    pub source_name: String,
    pub target_dir_id: String,
    pub target_dir_path: String,
    pub total_files: i64,
    pub total_bytes: i64,
    pub processed: i64,
    pub success_count: i64,
    pub miss_count: i64,
    pub skip_count: i64,
    pub fail_count: i64,
    pub message: String,
    pub options: Value,
    pub result: Option<Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemView {
    pub id: i64,
    pub seq: i32,
    pub rel_path: String,
    pub dir_path: String,
    pub file_name: String,
    pub size: i64,
    pub md5: String,
    pub etag_raw: String,
    pub status: String,
    pub error: String,
    pub cloud_file_id: String,
    pub gcid: String,
    pub source_file_id: String,
    pub source_parent_id: String,
}

const JOB_COLS: &str = "id, kind, status, sample, source_name, target_dir_id, target_dir_path, total_files, total_bytes, processed, success_count, miss_count, skip_count, fail_count, message, options, result, created_at, updated_at, finished_at";
const ITEM_COLS: &str = "id, seq, rel_path, dir_path, file_name, size, md5, etag_raw, status, error, cloud_file_id, gcid, source_file_id, source_parent_id";

async fn fetch_job(pool: &PgPool, id: i64) -> AppResult<JobRow> {
    sqlx::query_as::<_, JobRow>(&format!("SELECT {JOB_COLS} FROM miaochuan_jobs WHERE id = $1"))
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AppError::not_found("任务不存在"))
}

// ---------- Parsing ----------

#[derive(Debug, Clone)]
pub struct CleanEntry {
    rel_path: String,
    dir_path: String,
    file_name: String,
    size: i64,
    md5: String,
    gcid: String,
    etag_raw: String,
    source_file_id: String,
    source_parent_id: String,
    skipped: Option<String>,
}

fn v_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn v_i64(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

fn first_nonempty(vals: &[String]) -> String {
    vals.iter().find(|s| !s.is_empty()).cloned().unwrap_or_default()
}

pub fn format_size(bytes: i64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let units = ["KB", "MB", "GB", "TB", "PB"];
    let mut v = bytes as f64 / 1024.0;
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{:.2} {}", v, units[i])
}

fn base62_to_md5(s: &str) -> Option<String> {
    if s.is_empty() || s.len() > 22 {
        return None;
    }
    let mut n: u128 = 0;
    for ch in s.bytes() {
        let idx = BASE62_ALPHABET.iter().position(|&c| c == ch)? as u128;
        n = n.checked_mul(62)?.checked_add(idx)?;
    }
    Some(format!("{n:032x}"))
}

fn base64_to_md5(s: &str) -> Option<String> {
    let norm = s.trim().replace('-', "+").replace('_', "/");
    let raw = norm.trim_end_matches('=');
    let bytes = base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(raw)
        .ok()?;
    if bytes.len() == 16 {
        Some(hex::encode(bytes))
    } else {
        None
    }
}

fn decode_md5(raw: &str, uses_base62: bool) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("缺少 etag/MD5".into());
    }
    let lower = s.to_ascii_lowercase();
    if lower.len() == 32 && lower.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(lower);
    }
    if uses_base62 {
        if let Some(h) = base62_to_md5(s) {
            return Ok(h);
        }
    }
    if let Some(h) = base64_to_md5(s) {
        return Ok(h);
    }
    if (19..=22).contains(&s.len()) {
        if let Some(h) = base62_to_md5(s) {
            return Ok(h);
        }
    }
    Err(format!("无效的 etag/MD5：{s}"))
}

fn clean_rel_path(raw: &str) -> Result<String, String> {
    let replaced = raw.trim().replace('\\', "/");
    let mut segs: Vec<String> = Vec::new();
    for seg in replaced.split('/') {
        let seg = seg.trim();
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err("路径包含 ..".into());
        }
        if seg.chars().any(|c| c.is_control()) {
            return Err("路径包含控制字符".into());
        }
        if seg.chars().count() > 255 {
            return Err("路径片段过长".into());
        }
        segs.push(seg.to_string());
    }
    if segs.is_empty() {
        return Err("路径为空".into());
    }
    Ok(segs.join("/"))
}

fn parse_size(v: &Value) -> Result<i64, String> {
    let n = match v {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()))
            .ok_or_else(|| "文件大小无效".to_string())?,
        Value::String(s) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("文件大小无效：{s}"))?,
        _ => return Err("缺少文件大小".into()),
    };
    if n < 0 {
        return Err("文件大小为负数".into());
    }
    Ok(n)
}

fn split_dir_file(rel: &str) -> (String, String) {
    match rel.rsplit_once('/') {
        Some((d, f)) => (d.to_string(), f.to_string()),
        None => (String::new(), rel.to_string()),
    }
}

// ---------- Streaming JSON parsing（整包不读入内存，百万级条目可用） ----------

#[derive(Debug, Default, Clone)]
struct PackMeta {
    uses_base62: bool,
    common_path: String,
    declared_files: Option<i64>,
    declared_size: Option<i64>,
    file_count: usize,
    source_tag: String,
}

#[derive(Debug, Default, Deserialize)]
struct RawEntry {
    #[serde(default)]
    path: Option<Value>,
    #[serde(default)]
    name: Option<Value>,
    #[serde(default)]
    size: Option<Value>,
    #[serde(default)]
    etag: Option<Value>,
    #[serde(default)]
    md5: Option<Value>,
    #[serde(default)]
    hash: Option<Value>,
    // 原生光鸭 JSON（光鸭秒传插件导出 / Gymedia 导出的光鸭格式）
    #[serde(default)]
    gcid: Option<Value>,
    #[serde(default, rename = "fileId")]
    file_id: Option<Value>,
    #[serde(default, rename = "parentId")]
    parent_id: Option<Value>,
    #[serde(default, rename = "sourceGuangya")]
    source_guangya: Option<Value>,
    #[serde(default, rename = "sourceTag")]
    source_tag: Option<Value>,
}

#[derive(Debug, Default, Clone)]
struct ParseSummary {
    total_files: usize,
    valid_count: usize,
    skip_count: usize,
    total_bytes: i64,
    dirs: usize,
}

struct FileCounter(usize);

impl<'de> Deserialize<'de> for FileCounter {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: SerdeDeserializer<'de>,
    {
        struct CounterVisitor;
        impl<'de> Visitor<'de> for CounterVisitor {
            type Value = FileCounter;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("files 数组")
            }
            fn visit_seq<A>(self, mut seq: A) -> Result<FileCounter, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut n = 0usize;
                while seq.next_element::<IgnoredAny>()?.is_some() {
                    n += 1;
                    if n > MAX_FILES {
                        return Err(de::Error::custom(format!("文件数量超过上限（{MAX_FILES}）")));
                    }
                }
                Ok(FileCounter(n))
            }
        }
        deserializer.deserialize_seq(CounterVisitor)
    }
}

#[derive(Default)]
struct HeaderScan {
    meta: PackMeta,
}

impl<'de> Deserialize<'de> for HeaderScan {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: SerdeDeserializer<'de>,
    {
        struct HeaderVisitor;
        impl<'de> Visitor<'de> for HeaderVisitor {
            type Value = HeaderScan;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("秒传 JSON 对象")
            }
            fn visit_map<A>(self, mut map: A) -> Result<HeaderScan, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut out = HeaderScan::default();
                let mut saw_files = false;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "files" => {
                            let c: FileCounter = map.next_value()?;
                            saw_files = true;
                            out.meta.file_count = c.0;
                        }
                        "usesBase62EtagsInExport" => {
                            let v: Value = map.next_value()?;
                            out.meta.uses_base62 = match v {
                                Value::Bool(b) => b,
                                Value::String(s) => s.eq_ignore_ascii_case("true"),
                                _ => false,
                            };
                        }
                        "commonPath" => {
                            let v: Value = map.next_value()?;
                            out.meta.common_path =
                                v.as_str().unwrap_or("").trim().trim_matches('/').to_string();
                        }
                        "totalFilesCount" => {
                            let v: Value = map.next_value()?;
                            out.meta.declared_files = v.as_i64();
                        }
                        "totalSize" => {
                            let v: Value = map.next_value()?;
                            out.meta.declared_size = v.as_i64();
                        }
                        "sourceTag" | "source" => {
                            let v: Value = map.next_value()?;
                            let tag = v.as_str().unwrap_or("").trim().to_ascii_lowercase();
                            if !tag.is_empty() {
                                out.meta.source_tag = tag;
                            }
                        }
                        _ => {
                            let _: IgnoredAny = map.next_value()?;
                        }
                    }
                }
                if !saw_files {
                    return Err(de::Error::custom("JSON 缺少 files 数组"));
                }
                Ok(out)
            }
        }
        deserializer.deserialize_map(HeaderVisitor)
    }
}

struct EntriesSeed<'a, T, F> {
    on_entry: &'a mut F,
    count: &'a mut usize,
    _marker: PhantomData<T>,
}

impl<'de, 'a, T, F> DeserializeSeed<'de> for EntriesSeed<'a, T, F>
where
    T: Deserialize<'de>,
    F: FnMut(T) -> AppResult<()>,
{
    type Value = ();
    fn deserialize<D>(self, deserializer: D) -> Result<(), D::Error>
    where
        D: SerdeDeserializer<'de>,
    {
        struct TopVisitor<'a, T, F> {
            on_entry: &'a mut F,
            count: &'a mut usize,
            _marker: PhantomData<T>,
        }
        impl<'de, 'a, T, F> Visitor<'de> for TopVisitor<'a, T, F>
        where
            T: Deserialize<'de>,
            F: FnMut(T) -> AppResult<()>,
        {
            type Value = ();
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("秒传 JSON 对象")
            }
            fn visit_map<A>(self, mut map: A) -> Result<(), A::Error>
            where
                A: MapAccess<'de>,
            {
                let on_entry = self.on_entry;
                let count = self.count;
                while let Some(key) = map.next_key::<String>()? {
                    if key == "files" {
                        map.next_value_seed(FilesSeed::<T, F> {
                            on_entry: &mut *on_entry,
                            count: &mut *count,
                            _marker: PhantomData,
                        })?;
                    } else {
                        let _: IgnoredAny = map.next_value()?;
                    }
                }
                Ok(())
            }
        }
        deserializer.deserialize_map(TopVisitor::<T, F> {
            on_entry: self.on_entry,
            count: self.count,
            _marker: PhantomData,
        })
    }
}

struct FilesSeed<'a, T, F> {
    on_entry: &'a mut F,
    count: &'a mut usize,
    _marker: PhantomData<T>,
}

impl<'de, 'a, T, F> DeserializeSeed<'de> for FilesSeed<'a, T, F>
where
    T: Deserialize<'de>,
    F: FnMut(T) -> AppResult<()>,
{
    type Value = ();
    fn deserialize<D>(self, deserializer: D) -> Result<(), D::Error>
    where
        D: SerdeDeserializer<'de>,
    {
        struct SeqVisitor<'a, T, F> {
            on_entry: &'a mut F,
            count: &'a mut usize,
            _marker: PhantomData<T>,
        }
        impl<'de, 'a, T, F> Visitor<'de> for SeqVisitor<'a, T, F>
        where
            T: Deserialize<'de>,
            F: FnMut(T) -> AppResult<()>,
        {
            type Value = ();
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("files 数组")
            }
            fn visit_seq<A>(self, mut seq: A) -> Result<(), A::Error>
            where
                A: SeqAccess<'de>,
            {
                let on_entry = self.on_entry;
                let count = self.count;
                let mut n = *count;
                while let Some(entry) = seq.next_element::<T>()? {
                    n += 1;
                    if n > MAX_FILES {
                        return Err(de::Error::custom(format!("文件数量超过上限（{MAX_FILES}）")));
                    }
                    on_entry(entry).map_err(|e| de::Error::custom(e.to_string()))?;
                }
                *count = n;
                Ok(())
            }
        }
        deserializer.deserialize_seq(SeqVisitor::<T, F> {
            on_entry: self.on_entry,
            count: self.count,
            _marker: PhantomData,
        })
    }
}

fn json_parse_err(e: serde_json::Error) -> AppError {
    AppError::bad(format!("JSON 解析失败：{e}"))
}

fn open_json_reader(path: &FsPath) -> AppResult<BufReader<File>> {
    let f = File::open(path).map_err(|e| AppError::internal(format!("打开临时 JSON 失败：{e}")))?;
    Ok(BufReader::with_capacity(1 << 20, f))
}

fn read_pack_meta(path: &FsPath) -> AppResult<PackMeta> {
    let reader = open_json_reader(path)?;
    let mut de = serde_json::Deserializer::from_reader(reader);
    let scan = HeaderScan::deserialize(&mut de).map_err(json_parse_err)?;
    de.end().map_err(json_parse_err)?;
    if scan.meta.file_count == 0 {
        return Err(AppError::bad("JSON 的 files 数组为空"));
    }
    Ok(scan.meta)
}

fn walk_entries_only<T, F>(path: &FsPath, mut on_entry: F) -> AppResult<usize>
where
    T: serde::de::DeserializeOwned,
    F: FnMut(T) -> AppResult<()>,
{
    let reader = open_json_reader(path)?;
    let mut de = serde_json::Deserializer::from_reader(reader);
    let mut count = 0usize;
    {
        let seed = EntriesSeed::<T, F> {
            on_entry: &mut on_entry,
            count: &mut count,
            _marker: PhantomData,
        };
        seed.deserialize(&mut de).map_err(json_parse_err)?;
    }
    de.end().map_err(json_parse_err)?;
    Ok(count)
}

fn raw_entry_path(raw: &RawEntry) -> String {
    raw.path
        .as_ref()
        .or(raw.name.as_ref())
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

fn raw_entry_etag(raw: &RawEntry) -> String {
    fn pick(v: &Option<Value>) -> String {
        match v {
            Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_string(),
            _ => String::new(),
        }
    }
    let e = pick(&raw.etag);
    if !e.is_empty() {
        return e;
    }
    let m = pick(&raw.md5);
    if !m.is_empty() {
        return m;
    }
    pick(&raw.hash)
}

fn raw_value_str(v: &Option<Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn is_gcid40(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn normalize_gcid(raw: &str) -> Result<String, String> {
    let t = raw.trim().to_ascii_uppercase();
    if t.is_empty() {
        return Ok(String::new());
    }
    if !is_gcid40(&t) {
        return Err(format!("gcid 长度 {} 位，应为 40 位十六进制", t.len()));
    }
    Ok(t)
}

fn is_gy_id(s: &str) -> bool {
    (15..=25).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

/// 原生光鸭可云端复制条目的源文件/目录 ID（仅当 sourceGuangya/sourceTag 标记且 ID 合法时保留）
fn raw_entry_source_ids(raw: &RawEntry, top_source_tag: &str) -> (String, String) {
    let flag = match raw.source_guangya.as_ref() {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s.eq_ignore_ascii_case("true"),
        Some(Value::Number(n)) => n.as_i64() == Some(1),
        _ => false,
    };
    let row_tag = raw_value_str(&raw.source_tag).to_ascii_lowercase();
    let is_source = flag || row_tag == "guangya" || top_source_tag == "guangya";
    if !is_source {
        return (String::new(), String::new());
    }
    let file_id = raw_value_str(&raw.file_id);
    let parent_id = raw_value_str(&raw.parent_id);
    if is_gy_id(&file_id) && is_gy_id(&parent_id) {
        (file_id, parent_id)
    } else {
        (String::new(), String::new())
    }
}

fn path_hash(p: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    p.hash(&mut h);
    h.finish()
}

struct Normalizer {
    uses_base62: bool,
    source_tag: String,
    strip_prefix: Option<String>,
    /// 已出现的路径哈希（精确 String 集合在 96 万条时约占 200MB，这里用 64 位哈希，碰撞概率可忽略）
    seen: HashSet<u64>,
    dirs: HashSet<String>,
}

impl Normalizer {
    fn new(meta: &PackMeta, strip_prefix: Option<String>) -> Self {
        Self {
            uses_base62: meta.uses_base62,
            source_tag: meta.source_tag.clone(),
            strip_prefix,
            seen: HashSet::new(),
            dirs: HashSet::new(),
        }
    }

    fn normalize(&mut self, idx: usize, raw: RawEntry) -> CleanEntry {
        let raw_path = raw_entry_path(&raw);
        let size_res = parse_size(raw.size.as_ref().unwrap_or(&Value::Null));
        let etag_raw = raw_entry_etag(&raw);
        let gcid_res = normalize_gcid(&raw_value_str(&raw.gcid));
        let gcid_ok = gcid_res.clone().unwrap_or_default();
        let (source_file_id, source_parent_id) = raw_entry_source_ids(&raw, &self.source_tag);
        let idx_label = if raw_path.is_empty() {
            format!("第 {} 项", idx + 1)
        } else {
            raw_path.clone()
        };
        let path_res = if raw_path.is_empty() {
            Err("缺少 path".to_string())
        } else {
            clean_rel_path(&raw_path)
        };
        let path_res = match (path_res, self.strip_prefix.as_deref()) {
            (Ok(p), Some(prefix)) => {
                if let Some(rest) = p.strip_prefix(prefix) {
                    if rest.is_empty() {
                        Err("路径为空".to_string())
                    } else {
                        Ok(rest.to_string())
                    }
                } else if p == prefix.trim_end_matches('/') {
                    Err("路径为空".to_string())
                } else {
                    Ok(p)
                }
            }
            (other, _) => other,
        };
        match path_res {
            Err(e) => {
                let (dir_path, file_name) = split_dir_file(&idx_label);
                CleanEntry {
                    rel_path: idx_label,
                    dir_path,
                    file_name,
                    size: size_res.unwrap_or(0),
                    md5: String::new(),
                    gcid: gcid_ok,
                    etag_raw,
                    source_file_id,
                    source_parent_id,
                    skipped: Some(e),
                }
            }
            Ok(path) => {
                let (dir_path, file_name) = split_dir_file(&path);
                if !self.seen.insert(path_hash(&path)) {
                    return CleanEntry {
                        rel_path: path,
                        dir_path,
                        file_name,
                        size: size_res.unwrap_or(0),
                        md5: String::new(),
                        gcid: gcid_ok,
                        etag_raw,
                        source_file_id,
                        source_parent_id,
                        skipped: Some("重复路径，已跳过".into()),
                    };
                }
                let size_opt = size_res.clone().ok();
                let md5_res = if etag_raw.is_empty() {
                    Err(if gcid_ok.is_empty() {
                        "缺少 etag/MD5 或 gcid".to_string()
                    } else {
                        // 原生光鸭（只有 gcid）走下面 gcid 分支
                        String::new()
                    })
                } else {
                    decode_md5(&etag_raw, self.uses_base62)
                };
                match (size_res, md5_res) {
                    (Err(e), _) => CleanEntry {
                        rel_path: path,
                        dir_path,
                        file_name,
                        size: 0,
                        md5: String::new(),
                        gcid: gcid_ok,
                        etag_raw,
                        source_file_id,
                        source_parent_id,
                        skipped: Some(e),
                    },
                    (Ok(size), Err(e)) => {
                        if !gcid_ok.is_empty() && gcid_res.is_ok() {
                            // 原生光鸭：只有 gcid（没有 MD5）
                            if !dir_path.is_empty() {
                                self.dirs.insert(dir_path.clone());
                            }
                            CleanEntry {
                                rel_path: path,
                                dir_path,
                                file_name,
                                size,
                                md5: String::new(),
                                gcid: gcid_ok,
                                etag_raw,
                                source_file_id,
                                source_parent_id,
                                skipped: None,
                            }
                        } else {
                            let err = if let Err(g_err) = &gcid_res { g_err.clone() } else { e };
                            CleanEntry {
                                rel_path: path,
                                dir_path,
                                file_name,
                                size: size_opt.unwrap_or(0),
                                md5: String::new(),
                                gcid: String::new(),
                                etag_raw,
                                source_file_id,
                                source_parent_id,
                                skipped: Some(err),
                            }
                        }
                    }
                    (Ok(size), Ok(md5)) => {
                        if !dir_path.is_empty() {
                            self.dirs.insert(dir_path.clone());
                        }
                        let gcid = if gcid_res.is_ok() { gcid_ok } else { String::new() };
                        CleanEntry {
                            rel_path: path,
                            dir_path,
                            file_name,
                            size,
                            md5,
                            gcid,
                            etag_raw,
                            source_file_id,
                            source_parent_id,
                            skipped: None,
                        }
                    }
                }
            }
        }
    }
}

/// 仅当所有条目都带 commonPath 前缀时返回要剥离的前缀（保持与原一次性解析一致的语义）。
fn determine_strip_prefix(path: &FsPath, meta: &PackMeta) -> AppResult<Option<String>> {
    if meta.common_path.is_empty() {
        return Ok(None);
    }
    let prefix = format!("{}/", meta.common_path);
    let mut all_match = true;
    walk_entries_only::<RawEntry, _>(path, |raw| {
        if !all_match {
            return Ok(());
        }
        let raw_path = raw_entry_path(&raw);
        let ok = if raw_path.is_empty() {
            false
        } else {
            match clean_rel_path(&raw_path) {
                Ok(p) => p == meta.common_path || p.starts_with(&prefix),
                Err(_) => false,
            }
        };
        if !ok {
            all_match = false;
        }
        Ok(())
    })?;
    Ok(if all_match { Some(prefix) } else { None })
}

struct PreviewStats {
    meta: PackMeta,
    valid_count: usize,
    skip_count: usize,
    total_files: usize,
    total_bytes: i64,
    dirs: usize,
    gcid_count: usize,
    copy_eligible_count: usize,
    skipped_samples: Vec<Value>,
}

fn preview_file(path: &FsPath) -> AppResult<PreviewStats> {
    let meta = read_pack_meta(path)?;
    let strip_prefix = determine_strip_prefix(path, &meta)?;
    let mut norm = Normalizer::new(&meta, strip_prefix);
    let mut stats = PreviewStats {
        meta: meta.clone(),
        valid_count: 0,
        skip_count: 0,
        total_files: 0,
        total_bytes: 0,
        dirs: 0,
        gcid_count: 0,
        copy_eligible_count: 0,
        skipped_samples: Vec::new(),
    };
    walk_entries_only::<RawEntry, _>(path, |raw| {
        let idx = stats.total_files;
        stats.total_files += 1;
        let entry = norm.normalize(idx, raw);
        match &entry.skipped {
            Some(err) => {
                stats.skip_count += 1;
                if stats.skipped_samples.len() < 5 {
                    stats
                        .skipped_samples
                        .push(json!({ "path": entry.rel_path, "error": err }));
                }
            }
            None => {
                stats.valid_count += 1;
                stats.total_bytes += entry.size;
                if !entry.gcid.is_empty() {
                    stats.gcid_count += 1;
                }
                if !entry.source_file_id.is_empty() && !entry.source_parent_id.is_empty() {
                    stats.copy_eligible_count += 1;
                }
            }
        }
        Ok(())
    })?;
    stats.dirs = norm.dirs.len();
    Ok(stats)
}

enum ParseMsg {
    Meta { total_files: usize, total_bytes: i64 },
    Chunk(Vec<CleanEntry>),
    Done(ParseSummary),
}

fn parse_for_import(
    path: &FsPath,
    tx: tokio::sync::mpsc::Sender<ParseMsg>,
    ctrl: Option<Arc<JobControl>>,
) -> AppResult<()> {
    let meta = read_pack_meta(path)?;
    // 先把文件总数发给后台任务，前端可在解析阶段看到进度范围
    let _ = tx.blocking_send(ParseMsg::Meta {
        total_files: meta.file_count,
        total_bytes: meta.declared_size.unwrap_or(0),
    });
    let strip_prefix = determine_strip_prefix(path, &meta)?;
    let mut norm = Normalizer::new(&meta, strip_prefix);
    let mut chunk: Vec<CleanEntry> = Vec::with_capacity(IMPORT_INSERT_CHUNK);
    let mut summary = ParseSummary::default();
    let mut idx = 0usize;
    walk_entries_only::<RawEntry, _>(path, |raw| {
        if ctrl.as_ref().map(|c| c.should_cancel()).unwrap_or(false) {
            return Err(AppError::internal("任务已取消"));
        }
        let entry = norm.normalize(idx, raw);
        idx += 1;
        summary.total_files += 1;
        match &entry.skipped {
            Some(_) => summary.skip_count += 1,
            None => {
                summary.valid_count += 1;
                summary.total_bytes += entry.size;
            }
        }
        chunk.push(entry);
        if chunk.len() >= IMPORT_INSERT_CHUNK {
            let batch = std::mem::replace(&mut chunk, Vec::with_capacity(IMPORT_INSERT_CHUNK));
            tx.blocking_send(ParseMsg::Chunk(batch))
                .map_err(|_| AppError::internal("导入接收端已关闭"))?;
        }
        Ok(())
    })?;
    if !chunk.is_empty() {
        tx.blocking_send(ParseMsg::Chunk(chunk))
            .map_err(|_| AppError::internal("导入接收端已关闭"))?;
    }
    summary.dirs = norm.dirs.len();
    tx.blocking_send(ParseMsg::Done(summary))
        .map_err(|_| AppError::internal("导入接收端已关闭"))?;
    Ok(())
}

struct SampleParseResult {
    items: Vec<CleanEntry>,
    valid_count: usize,
}

fn parse_for_sample(path: &FsPath, want: usize) -> AppResult<SampleParseResult> {
    let meta = read_pack_meta(path)?;
    let strip_prefix = determine_strip_prefix(path, &meta)?;
    let mut norm = Normalizer::new(&meta, strip_prefix);
    let want = want.max(1);
    let mut items: Vec<CleanEntry> = Vec::with_capacity(want);
    let mut valid_count = 0usize;
    let mut total_files = 0usize;
    walk_entries_only::<RawEntry, _>(path, |raw| {
        let idx = total_files;
        total_files += 1;
        let entry = norm.normalize(idx, raw);
        if entry.skipped.is_none() {
            valid_count += 1;
            if items.len() < want {
                items.push(entry);
            } else {
                // 蓄水池抽样：第 valid_count 个有效条目以 want/valid_count 概率进入样本
                let j = (rand::random::<u64>() % (valid_count as u64)) as usize;
                if j < want {
                    items[j] = entry;
                }
            }
        }
        Ok(())
    })?;
    Ok(SampleParseResult { items, valid_count })
}

/// 请求体流式写入本地临时文件（不整包进内存），超过上限立即中止。
/// Drop 时自动清理文件（除非通过 `into_path` 明确移交所有权），避免错误路径/请求取消泄漏临时文件。
struct TempUpload {
    path: PathBuf,
    cleanup_on_drop: bool,
}

impl TempUpload {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            cleanup_on_drop: true,
        }
    }

    async fn cleanup(&self) {
        let _ = tokio::fs::remove_file(&self.path).await;
    }

    /// 放弃自动清理并把路径所有权移交给调用方（暂存缓存/后台任务使用）。
    fn into_path(mut self) -> PathBuf {
        self.cleanup_on_drop = false;
        self.path.clone()
    }
}

impl Drop for TempUpload {
    fn drop(&mut self) {
        if self.cleanup_on_drop {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// 后台定时清理过期的暂存上传文件（避免长期无新上传时 TTL 文件一直占用磁盘）。
pub fn spawn_pending_upload_reaper() {
    tokio::spawn(async {
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            prune_pending_uploads();
        }
    });
}

fn upload_tmp_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("MIAOCHUAN_TMP_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    let data = PathBuf::from("/data");
    if data.is_dir() {
        return data.join("tmp");
    }
    std::env::temp_dir().join("gymedia-miaochuan")
}

/// 光鸭 fastlink 分享包装：
/// `{"format":"guangya-fastlink","fileName":"...","fileCount":N,"totalBytes":N,"link":"GYFLCPV2$d<base64url>"}`
/// 其中 link 去掉 `GYFLCPV2$d` 后是 base64url(raw deflate)，解压后第一行是原始文件名，第二行起是标准
/// `{"commonPath":...,"files":[...]}` JSON。解析为内部标准 JSON 后再走原有流式解析逻辑。
#[derive(Debug, Default, Deserialize)]
struct FastlinkWrapper {
    #[serde(default)]
    format: String,
    #[serde(default)]
    link: String,
}

fn expand_fastlink_if_needed(path: &FsPath) -> AppResult<Option<PathBuf>> {
    let mut head = Vec::with_capacity(4096);
    {
        let file = File::open(path)
            .map_err(|e| AppError::internal(format!("打开临时 JSON 失败：{e}")))?;
        file.take(4096)
            .read_to_end(&mut head)
            .map_err(|e| AppError::internal(format!("读取临时 JSON 失败：{e}")))?;
    }
    let head_text = String::from_utf8_lossy(&head);
    if !head_text.contains("guangya-fastlink") && !head_text.contains("GYFLCPV") {
        return Ok(None);
    }
    let file_len = std::fs::metadata(path)
        .map_err(|e| AppError::internal(format!("读取临时 JSON 元数据失败：{e}")))?
        .len();
    if file_len > MAX_FASTLINK_WRAPPER_BYTES {
        return Err(AppError::bad(format!(
            "fastlink 文件过大（上限 {} MB）",
            MAX_FASTLINK_WRAPPER_BYTES / (1024 * 1024)
        )));
    }
    let wrapper_file = File::open(path)
        .map_err(|e| AppError::internal(format!("打开临时 JSON 失败：{e}")))?;
    let wrapper: FastlinkWrapper =
        serde_json::from_reader(BufReader::with_capacity(1 << 20, wrapper_file))
            .map_err(|e| AppError::bad(format!("fastlink JSON 解析失败：{e}")))?;
    if wrapper.format != "guangya-fastlink" {
        if wrapper.link.starts_with("GYFLCPV") {
            return Err(AppError::bad(format!(
                "不支持的 fastlink 格式：{}",
                if wrapper.format.is_empty() {
                    "(空)"
                } else {
                    &wrapper.format
                }
            )));
        }
        return Ok(None);
    }
    if wrapper.link.len() as u64 > MAX_FASTLINK_WRAPPER_BYTES {
        return Err(AppError::bad("fastlink 数据过长"));
    }
    let body = wrapper
        .link
        .strip_prefix("GYFLCPV2$")
        .ok_or_else(|| AppError::bad("不支持的 fastlink 版本（仅支持 GYFLCPV2）"))?;
    let encoded = body
        .strip_prefix('d')
        .ok_or_else(|| AppError::bad("不支持的 fastlink 压缩标记（仅支持 d/deflate）"))?;
    let compressed = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(encoded.trim_end_matches('='))
        .map_err(|e| AppError::bad(format!("fastlink 数据编码无效：{e}")))?;

    let tmp_dir = path.parent().unwrap_or_else(|| FsPath::new("."));
    let out_path = tmp_dir.join(format!("upload-{}.json", uuid::Uuid::new_v4().simple()));
    let result = (|| -> AppResult<()> {
        let decoder = flate2::read::DeflateDecoder::new(Cursor::new(compressed));
        let mut reader = BufReader::with_capacity(1 << 20, decoder);
        // 第一行是原始导出文件名，真正的 JSON 从第二行开始；最多读取 64KB 防止恶意流无限占用内存。
        let mut first_line = Vec::new();
        reader
            .by_ref()
            .take(64 * 1024)
            .read_until(b'\n', &mut first_line)
            .map_err(|e| AppError::bad(format!("fastlink 解压失败：{e}")))?;
        if first_line.is_empty() {
            return Err(AppError::bad("fastlink 解压内容为空"));
        }
        let first_content = first_line
            .strip_prefix(&[0xEF, 0xBB, 0xBF])
            .unwrap_or(&first_line);
        let has_newline = first_content.ends_with(b"\n");
        let starts_json = first_content
            .iter()
            .find(|b| !b.is_ascii_whitespace())
            .map(|b| *b == b'{')
            .unwrap_or(false);

        let out_file = File::create(&out_path)
            .map_err(|e| AppError::internal(format!("创建 fastlink 临时文件失败：{e}")))?;
        let mut writer = BufWriter::with_capacity(1 << 20, out_file);
        if starts_json {
            writer
                .write_all(first_content)
                .map_err(|e| AppError::internal(format!("写入 fastlink 临时文件失败：{e}")))?;
        } else if !has_newline {
            return Err(AppError::bad("fastlink 解压内容格式无效（缺少文件名行与 JSON）"));
        }
        let mut limited = reader.take(MAX_FASTLINK_EXPANDED_BYTES + 1);
        let copied = std::io::copy(&mut limited, &mut writer)
            .map_err(|e| AppError::bad(format!("fastlink 解压失败：{e}")))?;
        if copied > MAX_FASTLINK_EXPANDED_BYTES {
            return Err(AppError::bad(format!(
                "fastlink 解压后内容过大（上限 {} MB）",
                MAX_FASTLINK_EXPANDED_BYTES / (1024 * 1024)
            )));
        }
        if !starts_json && copied == 0 {
            return Err(AppError::bad("fastlink 解压内容为空"));
        }
        writer
            .flush()
            .map_err(|e| AppError::internal(format!("写入 fastlink 临时文件失败：{e}")))?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&out_path);
        return Err(e);
    }
    Ok(Some(out_path))
}

/// 预览后暂存的已上传秒传 JSON：`parse` 返回 uploadId，`import` 可直接复用同一临时文件，避免重复上传大文件。
struct PendingUpload {
    path: PathBuf,
    created: Instant,
}

const PENDING_UPLOAD_TTL: Duration = Duration::from_secs(15 * 60);
const PENDING_UPLOAD_MAX: usize = 4;

static PENDING_UPLOADS: once_cell::sync::Lazy<Mutex<HashMap<String, PendingUpload>>> =
    once_cell::sync::Lazy::new(|| Mutex::new(HashMap::new()));

fn prune_pending_uploads() {
    let Ok(mut guard) = PENDING_UPLOADS.lock() else {
        return;
    };
    let now = Instant::now();
    let expired: Vec<String> = guard
        .iter()
        .filter(|(_, u)| now.saturating_duration_since(u.created) >= PENDING_UPLOAD_TTL)
        .map(|(k, _)| k.clone())
        .collect();
    for key in expired {
        if let Some(u) = guard.remove(&key) {
            let _ = std::fs::remove_file(&u.path);
        }
    }
}

fn stash_pending_upload(path: PathBuf) -> String {
    prune_pending_uploads();
    let id = uuid::Uuid::new_v4().simple().to_string();
    if let Ok(mut guard) = PENDING_UPLOADS.lock() {
        while guard.len() >= PENDING_UPLOAD_MAX {
            let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, u)| u.created)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(u) = guard.remove(&oldest) {
                let _ = std::fs::remove_file(&u.path);
            }
        }
        guard.insert(
            id.clone(),
            PendingUpload {
                path,
                created: Instant::now(),
            },
        );
    }
    id
}

fn take_pending_upload(id: &str) -> Option<PathBuf> {
    prune_pending_uploads();
    let entry = PENDING_UPLOADS.lock().ok()?.remove(id)?;
    if entry.created.elapsed() >= PENDING_UPLOAD_TTL {
        let _ = std::fs::remove_file(&entry.path);
        return None;
    }
    Some(entry.path)
}

async fn receive_body_to_temp(body: Body) -> AppResult<TempUpload> {
    let dir = upload_tmp_dir();
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| AppError::internal(format!("创建临时目录失败：{e}")))?;
    let path = dir.join(format!("upload-{}.json", uuid::Uuid::new_v4().simple()));
    let mut file = tokio::fs::File::create(&path)
        .await
        .map_err(|e| AppError::internal(format!("创建临时文件失败：{e}")))?;
    let mut total: usize = 0;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let bytes = match chunk {
            Ok(b) => b,
            Err(e) => {
                drop(file);
                let _ = tokio::fs::remove_file(&path).await;
                return Err(AppError::bad(format!("上传中断：{e}")));
            }
        };
        total = total.saturating_add(bytes.len());
        if total > MAX_UPLOAD_BYTES {
            drop(file);
            let _ = tokio::fs::remove_file(&path).await;
            return Err(AppError::bad(format!(
                "JSON 文件过大（上限 {} MB）",
                MAX_UPLOAD_BYTES / (1024 * 1024)
            )));
        }
        if let Err(e) = file.write_all(&bytes).await {
            drop(file);
            let _ = tokio::fs::remove_file(&path).await;
            return Err(AppError::internal(format!("写入临时文件失败：{e}")));
        }
    }
    if let Err(e) = file.flush().await {
        drop(file);
        let _ = tokio::fs::remove_file(&path).await;
        return Err(AppError::internal(format!("写入临时文件失败：{e}")));
    }
    drop(file);

    // 兼容光鸭 fastlink 分享包装文件：自动解压展开为标准秒传 JSON 临时文件。
    let expand_path = path.clone();
    let expanded = tokio::task::spawn_blocking(move || expand_fastlink_if_needed(&expand_path)).await;
    match expanded {
        Ok(Ok(Some(new_path))) => {
            let _ = tokio::fs::remove_file(&path).await;
            return Ok(TempUpload::new(new_path));
        }
        Ok(Ok(None)) => {}
        Ok(Err(e)) => {
            let _ = tokio::fs::remove_file(&path).await;
            return Err(e);
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(&path).await;
            return Err(AppError::internal(format!("解析 fastlink 文件失败：{e}")));
        }
    }
    Ok(TempUpload::new(path))
}

async fn insert_items_chunk(
    pool: &PgPool,
    job_id: i64,
    seq: &mut i32,
    chunk: &[CleanEntry],
) -> AppResult<()> {
    if chunk.is_empty() {
        return Ok(());
    }
    let n = chunk.len();
    let mut seqs: Vec<i32> = Vec::with_capacity(n);
    let mut rel_paths: Vec<String> = Vec::with_capacity(n);
    let mut dir_paths: Vec<String> = Vec::with_capacity(n);
    let mut file_names: Vec<String> = Vec::with_capacity(n);
    let mut sizes: Vec<i64> = Vec::with_capacity(n);
    let mut md5s: Vec<String> = Vec::with_capacity(n);
    let mut etags: Vec<String> = Vec::with_capacity(n);
    let mut statuses: Vec<String> = Vec::with_capacity(n);
    let mut errors: Vec<String> = Vec::with_capacity(n);
    let mut gcids: Vec<String> = Vec::with_capacity(n);
    let mut src_file_ids: Vec<String> = Vec::with_capacity(n);
    let mut src_parent_ids: Vec<String> = Vec::with_capacity(n);
    for e in chunk {
        *seq += 1;
        seqs.push(*seq);
        rel_paths.push(e.rel_path.clone());
        dir_paths.push(e.dir_path.clone());
        file_names.push(e.file_name.clone());
        sizes.push(e.size);
        md5s.push(e.md5.clone());
        etags.push(e.etag_raw.clone());
        gcids.push(e.gcid.clone());
        src_file_ids.push(e.source_file_id.clone());
        src_parent_ids.push(e.source_parent_id.clone());
        match &e.skipped {
            Some(reason) => {
                statuses.push("skipped".into());
                errors.push(reason.clone());
            }
            None => {
                statuses.push("pending".into());
                errors.push(String::new());
            }
        }
    }
    sqlx::query(
        "INSERT INTO miaochuan_items (job_id, seq, rel_path, dir_path, file_name, size, md5, etag_raw, status, error, gcid, source_file_id, source_parent_id) \
         SELECT $1, * FROM UNNEST($2::int[], $3::text[], $4::text[], $5::text[], $6::bigint[], $7::text[], $8::text[], $9::text[], $10::text[], $11::text[], $12::text[], $13::text[])",
    )
    .bind(job_id)
    .bind(seqs)
    .bind(rel_paths)
    .bind(dir_paths)
    .bind(file_names)
    .bind(sizes)
    .bind(md5s)
    .bind(etags)
    .bind(statuses)
    .bind(errors)
    .bind(gcids)
    .bind(src_file_ids)
    .bind(src_parent_ids)
    .execute(pool)
    .await?;
    Ok(())
}

// ---------- API: preview / import / export / jobs ----------

pub async fn parse_preview(State(_state): State<AppState>, body: Body) -> AppResult<Json<Value>> {
    let tmp = receive_body_to_temp(body).await?;
    let path = tmp.path.clone();
    let result = tokio::task::spawn_blocking(move || preview_file(&path)).await;
    let stats = match result {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            tmp.cleanup().await;
            return Err(e);
        }
        Err(e) => {
            tmp.cleanup().await;
            return Err(AppError::internal(format!("解析任务失败：{e}")));
        }
    };
    let upload_id = stash_pending_upload(tmp.into_path());
    Ok(Json(json!({
        "uploadId": upload_id,
        "validFiles": stats.valid_count,
        "skippedFiles": stats.skip_count,
        "totalFiles": stats.total_files,
        "totalBytes": stats.total_bytes,
        "formattedSize": format_size(stats.total_bytes),
        "dirCount": stats.dirs,
        "usesBase62Etags": stats.meta.uses_base62,
        "gcidFiles": stats.gcid_count,
        "copyEligibleFiles": stats.copy_eligible_count,
        "commonPath": stats.meta.common_path,
        "declaredFiles": stats.meta.declared_files,
        "declaredSize": stats.meta.declared_size,
        "skippedSamples": stats.skipped_samples,
    })))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ImportQuery {
    pub target_dir_id: String,
    pub target_dir_name: String,
    pub target_dir_path: String,
    pub sample: bool,
    pub sample_count: Option<usize>,
    /// `/api/miaochuan/parse` 返回的 uploadId：可直接复用预览时上传的临时文件，无需重复上传请求体。
    pub upload_id: Option<String>,
}

async fn create_import_job(
    pool: &PgPool,
    target_id: &str,
    target_path: &str,
    sample: bool,
    total_files: i64,
    total_bytes: i64,
    processed_init: i64,
    skip_init: i64,
    options: &Value,
    message: &str,
) -> AppResult<i64> {
    let job_id: i64 = sqlx::query_scalar(
        "INSERT INTO miaochuan_jobs \
         (kind, status, sample, source_name, target_dir_id, target_dir_path, total_files, total_bytes, processed, success_count, miss_count, skip_count, fail_count, options, message) \
         VALUES ('import', 'pending', $1, '', $2, $3, $4, $5, $6, 0, 0, $7, 0, $8, $9) RETURNING id",
    )
    .bind(sample)
    .bind(target_id)
    .bind(target_path)
    .bind(total_files)
    .bind(total_bytes)
    .bind(processed_init)
    .bind(skip_init)
    .bind(options)
    .bind(message)
    .fetch_one(pool)
    .await?;
    Ok(job_id)
}

async fn delete_job_row(pool: &PgPool, job_id: i64) {
    let _ = sqlx::query("DELETE FROM miaochuan_jobs WHERE id = $1")
        .bind(job_id)
        .execute(pool)
        .await;
}

pub async fn start_import(
    State(state): State<AppState>,
    Query(q): Query<ImportQuery>,
    body: Body,
) -> AppResult<Json<Value>> {
    if !state.guangya.is_logged_in().await {
        return Err(AppError::bad("光鸭云盘尚未登录，请先到「设置 → 云盘账号」登录"));
    }
    let target_id = q.target_dir_id.trim().to_string();
    if target_id.is_empty() {
        return Err(AppError::bad("请先选择存放目录"));
    }
    // 先原子占用运行槽再接收 512MB 请求体，避免并发上传各自写满临时文件后才在启动槽被拒。
    let reservation = state.miaochuan.try_reserve_upload().ok_or_else(|| {
        AppError::conflict("已有秒传任务正在进行中，请先等待完成或暂停/取消")
    })?;
    let tmp = if let Some(upload_id) = q.upload_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let path = take_pending_upload(upload_id).ok_or_else(|| {
            AppError::bad("上传缓存已过期或不存在，请重新选择文件后重试")
        })?;
        TempUpload::new(path)
    } else {
        receive_body_to_temp(body).await?
    };
    let path = tmp.path.clone();
    let sample = q.sample;
    let target_name = q.target_dir_name.trim().to_string();
    let target_path = q.target_dir_path.trim().to_string();
    let mut options = json!({
        "targetDirName": target_name,
        "targetDirPath": target_path,
    });

    if sample {
        // 抽样试跑：流式解析 + 蓄水池抽样，只在内存里保留样本
        let want = q.sample_count.unwrap_or(20).clamp(1, 200);
        let path_for_parse = path.clone();
        let parsed = tokio::task::spawn_blocking(move || parse_for_sample(&path_for_parse, want)).await;
        let parsed = match parsed {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                tmp.cleanup().await;
                return Err(e);
            }
            Err(e) => {
                tmp.cleanup().await;
                return Err(AppError::internal(format!("解析任务失败：{e}")));
            }
        };
        if parsed.valid_count == 0 {
            tmp.cleanup().await;
            return Err(AppError::bad("JSON 中没有可导入的有效文件"));
        }
        let total_files = parsed.items.len() as i64;
        let total_bytes: i64 = parsed.items.iter().map(|e| e.size).sum();
        let job_id = create_import_job(
            &state.pool,
            &target_id,
            &target_path,
            true,
            total_files,
            total_bytes,
            0,
            0,
            &options,
            "",
        )
        .await?;

        let sample_name = format!("秒传试跑-{job_id}");
        let limiter = RateLimiter::new(Duration::from_millis(import_min_interval_ms()));
        match ensure_cloud_dir(&state, &limiter, &target_id, &sample_name).await {
            Ok(root_id) => {
                options["sampleRootDirId"] = json!(root_id);
                options["sampleRootName"] = json!(sample_name);
                sqlx::query("UPDATE miaochuan_jobs SET options = $1, updated_at = now() WHERE id = $2")
                    .bind(&options)
                    .bind(job_id)
                    .execute(&state.pool)
                    .await?;
            }
            Err(e) => {
                let msg = format!("创建试跑目录失败：{e}");
                let _ = sqlx::query("UPDATE miaochuan_jobs SET status = 'failed', message = $1, finished_at = now(), updated_at = now() WHERE id = $2")
                    .bind(&msg)
                    .bind(job_id)
                    .execute(&state.pool)
                    .await;
                tmp.cleanup().await;
                return Err(AppError::upstream(msg));
            }
        }

        let mut seq = 0i32;
        if let Err(e) = insert_items_chunk(&state.pool, job_id, &mut seq, &parsed.items).await {
            delete_job_row(&state.pool, job_id).await;
            tmp.cleanup().await;
            return Err(e);
        }
        tmp.cleanup().await;
        let ctrl = match reservation.activate(job_id) {
            Ok(c) => c,
            Err(e) => {
                let msg = e.to_string();
                let _ = sqlx::query("UPDATE miaochuan_jobs SET status = 'failed', message = $1, finished_at = now(), updated_at = now() WHERE id = $2")
                    .bind(&msg)
                    .bind(job_id)
                    .execute(&state.pool)
                    .await;
                return Err(e);
            }
        };
        spawn_activated_job(&state, job_id, "import", ctrl);
        return Ok(Json(json!({ "job": fetch_job(&state.pool, job_id).await? })));
    }

    // 完整导入：先建 job，再交给后台任务流式解析、分批写库并继续秒传入库。
    // HTTP 请求立即返回，避免客户端刷新/断开时处理 future 被取消，任务永久卡在 pending。
    let job_id = create_import_job(
        &state.pool,
        &target_id,
        &target_path,
        false,
        0,
        0,
        0,
        0,
        &options,
        "正在解析并入库…",
    )
    .await?;

    let ctrl = match reservation.activate(job_id) {
        Ok(c) => c,
        Err(e) => {
            let msg = e.to_string();
            let _ = sqlx::query(
                "UPDATE miaochuan_jobs SET status = 'failed', message = $1, finished_at = now(), updated_at = now() WHERE id = $2",
            )
            .bind(&msg)
            .bind(job_id)
            .execute(&state.pool)
            .await;
            tmp.cleanup().await;
            return Err(e);
        }
    };
    let job_path = tmp.into_path();
    spawn_import_job(&state, job_id, job_path, ctrl);
    Ok(Json(json!({ "job": fetch_job(&state.pool, job_id).await? })))
}

/// 后台解析秒传 JSON + 分批写入 miaochuan_items；返回是否应继续执行 run_import。
async fn prepare_import(
    state: &AppState,
    job_id: i64,
    ctrl: &Arc<JobControl>,
    path: &FsPath,
) -> AppResult<bool> {
    let path_for_parse = path.to_path_buf();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<ParseMsg>(4);
    let ctrl_for_parse = ctrl.clone();
    let handle = tokio::task::spawn_blocking(move || parse_for_import(&path_for_parse, tx, Some(ctrl_for_parse)));
    let mut seq = 0i32;
    let mut summary: Option<ParseSummary> = None;
    let mut recv_err: Option<AppError> = None;
    let mut known_total: usize = 0;
    let mut canceled = false;
    loop {
        match rx.recv().await {
            Some(ParseMsg::Meta {
                total_files,
                total_bytes,
            }) => {
                known_total = total_files;
                let msg = format!("正在解析并入库：0/{total_files}");
                let _ = sqlx::query(
                    "UPDATE miaochuan_jobs SET total_files = $1, total_bytes = $2, message = $3, updated_at = now() \
                     WHERE id = $4 AND status = 'pending'",
                )
                .bind(total_files as i64)
                .bind(total_bytes)
                .bind(&msg)
                .bind(job_id)
                .execute(&state.pool)
                .await;
            }
            Some(ParseMsg::Chunk(chunk)) => {
                if ctrl.should_cancel() {
                    canceled = true;
                    break;
                }
                if let Err(e) = insert_items_chunk(&state.pool, job_id, &mut seq, &chunk).await {
                    recv_err = Some(e);
                    break;
                }
                let msg = if known_total > 0 {
                    format!("正在解析并入库：{seq}/{known_total}")
                } else {
                    format!("正在解析并入库：{seq}")
                };
                let _ = sqlx::query(
                    "UPDATE miaochuan_jobs SET message = $1, updated_at = now() WHERE id = $2 AND status = 'pending'",
                )
                .bind(&msg)
                .bind(job_id)
                .execute(&state.pool)
                .await;
            }
            Some(ParseMsg::Done(s)) => summary = Some(s),
            None => break,
        }
    }
    drop(rx);
    let joined = handle.await;
    if canceled {
        let _ = sqlx::query(
            "UPDATE miaochuan_jobs SET status = 'canceled', message = '解析阶段已取消', finished_at = now(), updated_at = now() WHERE id = $1",
        )
        .bind(job_id)
        .execute(&state.pool)
        .await;
        return Ok(false);
    }
    if let Some(e) = recv_err {
        return Err(e);
    }
    match joined {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(e),
        Err(e) => return Err(AppError::internal(format!("解析任务失败：{e}"))),
    }
    let Some(sum) = summary else {
        return Err(AppError::internal("解析未完成"));
    };
    if sum.valid_count == 0 {
        return Err(AppError::bad("JSON 中没有可导入的有效文件"));
    }
    let _ = sqlx::query(
        "UPDATE miaochuan_jobs SET total_files = $1, total_bytes = $2, processed = $3, skip_count = $4, message = '正在处理…', updated_at = now() WHERE id = $5",
    )
    .bind(sum.total_files as i64)
    .bind(sum.total_bytes)
    .bind(sum.skip_count as i64)
    .bind(sum.skip_count as i64)
    .bind(job_id)
    .execute(&state.pool)
    .await;
    Ok(true)
}

/// 在已激活的运行槽上后台完成「解析入库 → 秒传处理」，任务生命周期不绑定 HTTP 请求。
struct TempFileGuard(PathBuf);
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn mark_import_job_failed(st: &AppState, job_id: i64, msg: &str) {
    let _ = sqlx::query(
        "UPDATE miaochuan_jobs SET status = 'failed', message = $1, finished_at = now(), updated_at = now() \
         WHERE id = $2 AND status IN ('pending', 'running')",
    )
    .bind(msg)
    .bind(job_id)
    .execute(&st.pool)
    .await;
}

fn spawn_import_job(state: &AppState, job_id: i64, path: PathBuf, ctrl: Arc<JobControl>) {
    let st = state.clone();
    tokio::spawn(async move {
        use futures::FutureExt;
        // RAII 清理临时文件：正常结束、错误返回与 panic 展开都会删除临时 JSON。
        let _tmp_guard = TempFileGuard(path.clone());
        let _slot_guard = JobSlotGuard {
            runtime: st.miaochuan.clone(),
            job_id,
        };
        let outcome = std::panic::AssertUnwindSafe(async {
            let ready = prepare_import(&st, job_id, &ctrl, &path).await?;
            if ready {
                run_import(&st, job_id, ctrl.clone()).await?;
            }
            Ok::<(), AppError>(())
        })
        .catch_unwind()
        .await;
        match outcome {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                tracing::warn!("miaochuan job {job_id} failed: {e}");
                mark_import_job_failed(&st, job_id, &e.to_string()).await;
            }
            Err(payload) => {
                let detail = payload
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_string())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unknown panic".to_string());
                tracing::error!("miaochuan job {job_id} panicked: {detail}");
                mark_import_job_failed(
                    &st,
                    job_id,
                    "秒传任务异常中断（内部错误），请查看服务日志后重试",
                )
                .await;
            }
        }
    });
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportReq {
    pub dir_id: String,
    #[serde(default)]
    pub dir_name: String,
    #[serde(default)]
    pub dir_path: String,
}

pub async fn start_export(State(state): State<AppState>, Json(req): Json<ExportReq>) -> AppResult<Json<Value>> {
    if !state.guangya.is_logged_in().await {
        return Err(AppError::bad("光鸭云盘尚未登录，请先到「设置 → 云盘账号」登录"));
    }
    let dir_id = req.dir_id.trim().to_string();
    if dir_id.is_empty() {
        return Err(AppError::bad("请先选择要提取的云盘目录"));
    }
    if state.miaochuan.is_busy() {
        return Err(AppError::conflict("已有秒传任务正在进行中，请先等待完成或暂停/取消"));
    }
    let dir_name = req.dir_name.trim().to_string();
    let dir_path = req.dir_path.trim().to_string();
    let options = json!({ "targetDirName": dir_name, "targetDirPath": dir_path });
    let job_id: i64 = sqlx::query_scalar(
        "INSERT INTO miaochuan_jobs (kind, status, sample, source_name, target_dir_id, target_dir_path, options, message) \
         VALUES ('export', 'pending', false, $1, $2, $3, $4, '') RETURNING id",
    )
    .bind(&dir_name)
    .bind(&dir_id)
    .bind(&dir_path)
    .bind(&options)
    .fetch_one(&state.pool)
    .await?;
    if let Err(e) = spawn_job(&state, job_id, "export") {
        let msg = e.to_string();
        let _ = sqlx::query("UPDATE miaochuan_jobs SET status = 'failed', message = $1, finished_at = now(), updated_at = now() WHERE id = $2")
            .bind(&msg)
            .bind(job_id)
            .execute(&state.pool)
            .await;
        return Err(e);
    }
    Ok(Json(json!({ "job": fetch_job(&state.pool, job_id).await? })))
}

pub async fn list_jobs(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let jobs: Vec<JobRow> = sqlx::query_as::<_, JobRow>(&format!(
        "SELECT {JOB_COLS} FROM miaochuan_jobs ORDER BY id DESC LIMIT 50"
    ))
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "jobs": jobs, "activeJobId": state.miaochuan.active_job_id() })))
}

pub async fn get_job(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    let job = fetch_job(&state.pool, id).await?;
    Ok(Json(json!({ "job": job, "activeJobId": state.miaochuan.active_job_id() })))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ItemsQuery {
    pub status: Option<String>,
    pub page: Option<i64>,
    pub page_size: Option<i64>,
}

pub async fn list_items(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<ItemsQuery>,
) -> AppResult<Json<Value>> {
    let _ = fetch_job(&state.pool, id).await?;
    let page = q.page.unwrap_or(1).max(1);
    let page_size = q.page_size.unwrap_or(50).clamp(1, 200);
    let filter = q.status.unwrap_or_default();
    let offset = (page - 1) * page_size;
    let (total, items): (i64, Vec<ItemView>) = match filter.as_str() {
        "problem" | "problems" => {
            let total: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM miaochuan_items WHERE job_id = $1 AND status NOT IN ('pending', 'ok')",
            )
            .bind(id)
            .fetch_one(&state.pool)
            .await?;
            let rows = sqlx::query_as::<_, ItemView>(&format!(
                "SELECT {ITEM_COLS} FROM miaochuan_items WHERE job_id = $1 AND status NOT IN ('pending', 'ok') ORDER BY seq LIMIT $2 OFFSET $3"
            ))
            .bind(id)
            .bind(page_size)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?;
            (total, rows)
        }
        "" | "all" => {
            let total: i64 = sqlx::query_scalar("SELECT count(*) FROM miaochuan_items WHERE job_id = $1")
                .bind(id)
                .fetch_one(&state.pool)
                .await?;
            let rows = sqlx::query_as::<_, ItemView>(&format!(
                "SELECT {ITEM_COLS} FROM miaochuan_items WHERE job_id = $1 ORDER BY seq LIMIT $2 OFFSET $3"
            ))
            .bind(id)
            .bind(page_size)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?;
            (total, rows)
        }
        other => {
            let total: i64 = sqlx::query_scalar("SELECT count(*) FROM miaochuan_items WHERE job_id = $1 AND status = $2")
                .bind(id)
                .bind(other)
                .fetch_one(&state.pool)
                .await?;
            let rows = sqlx::query_as::<_, ItemView>(&format!(
                "SELECT {ITEM_COLS} FROM miaochuan_items WHERE job_id = $1 AND status = $2 ORDER BY seq LIMIT $3 OFFSET $4"
            ))
            .bind(id)
            .bind(other)
            .bind(page_size)
            .bind(offset)
            .fetch_all(&state.pool)
            .await?;
            (total, rows)
        }
    };
    Ok(Json(json!({ "total": total, "items": items })))
}

pub async fn pause_job(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    let job = fetch_job(&state.pool, id).await?;
    if job.kind != "import" {
        return Err(AppError::bad("导出任务不支持暂停"));
    }
    if let Some(ctrl) = state.miaochuan.control_for(id) {
        ctrl.paused.store(true, Ordering::SeqCst);
        return Ok(Json(json!({ "ok": true, "job": fetch_job(&state.pool, id).await? })));
    }
    if job.status == "paused" {
        return Ok(Json(json!({ "ok": true, "job": job })));
    }
    Err(AppError::bad("任务当前未在运行"))
}

pub async fn resume_job(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    let job = fetch_job(&state.pool, id).await?;
    if job.kind != "import" {
        return Err(AppError::bad("导出任务不支持继续，请重新发起导出"));
    }
    if job.status == "running" {
        return Ok(Json(json!({ "ok": true, "job": job })));
    }
    if job.status == "completed" {
        return Err(AppError::bad("任务已完成"));
    }
    if state.miaochuan.is_busy() {
        return Err(AppError::conflict("已有秒传任务正在进行中，请先等待完成或暂停/取消"));
    }
    let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM miaochuan_items WHERE job_id = $1 AND status = 'pending'")
        .bind(id)
        .fetch_one(&state.pool)
        .await?;
    if pending == 0 {
        return Err(AppError::bad("没有待处理的文件"));
    }
    // Mark pending synchronously so polling clients immediately see the job as active.
    sqlx::query(
        "UPDATE miaochuan_jobs SET status = 'pending', message = '正在继续…', updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .execute(&state.pool)
    .await?;
    if let Err(e) = spawn_job(&state, id, "import") {
        let _ = sqlx::query(
            "UPDATE miaochuan_jobs SET status = 'paused', message = '继续失败', updated_at = now() WHERE id = $1 AND status = 'pending'",
        )
        .bind(id)
        .execute(&state.pool)
        .await;
        return Err(e);
    }
    Ok(Json(json!({ "ok": true, "job": fetch_job(&state.pool, id).await? })))
}

pub async fn cancel_job(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    let job = fetch_job(&state.pool, id).await?;
    if let Some(ctrl) = state.miaochuan.control_for(id) {
        ctrl.canceled.store(true, Ordering::SeqCst);
        return Ok(Json(json!({ "ok": true, "job": fetch_job(&state.pool, id).await? })));
    }
    if matches!(job.status.as_str(), "pending" | "paused" | "running") {
        sqlx::query(
            "UPDATE miaochuan_jobs SET status = 'canceled', message = '已取消', finished_at = now(), updated_at = now() WHERE id = $1",
        )
        .bind(id)
        .execute(&state.pool)
        .await?;
    }
    Ok(Json(json!({ "ok": true, "job": fetch_job(&state.pool, id).await? })))
}

pub async fn delete_job(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    if state.miaochuan.active_job_id() == Some(id) {
        return Err(AppError::conflict("任务正在运行，请先取消后再删除"));
    }
    let res = sqlx::query("DELETE FROM miaochuan_jobs WHERE id = $1")
        .bind(id)
        .execute(&state.pool)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::not_found("任务不存在"));
    }
    Ok(Json(json!({ "ok": true })))
}

pub async fn cleanup_sample(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    let job = fetch_job(&state.pool, id).await?;
    if job.kind != "import" || !job.sample {
        return Err(AppError::bad("只有抽样试跑任务支持清理试跑文件"));
    }
    if state.miaochuan.active_job_id() == Some(id) || matches!(job.status.as_str(), "pending" | "running") {
        return Err(AppError::conflict("任务仍在进行中，请先等待完成或取消"));
    }
    if job.options.get("sampleCleaned").and_then(Value::as_bool) == Some(true) {
        return Err(AppError::bad("试跑目录已清理"));
    }
    let root_id = v_str(&job.options["sampleRootDirId"]);
    if root_id.is_empty() {
        return Err(AppError::bad("试跑目录不存在"));
    }
    let permit = state
        .cloud_write_gate
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| AppError::internal("云盘写操作闸门已关闭"))?;
    state
        .guangya
        .delete_files(&[root_id])
        .await
        .map_err(|e| AppError::upstream(format!("删除试跑目录失败：{e}")))?;
    drop(permit);
    let mut options = job.options.clone();
    options["sampleCleaned"] = json!(true);
    sqlx::query(
        "UPDATE miaochuan_jobs SET options = $1, message = CASE WHEN message = '' THEN '试跑目录已删除' ELSE message || '（试跑目录已删除）' END, updated_at = now() WHERE id = $2",
    )
    .bind(&options)
    .bind(id)
    .execute(&state.pool)
    .await?;
    Ok(Json(json!({ "ok": true, "job": fetch_job(&state.pool, id).await? })))
}

pub async fn download_export(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Response> {
    let job = fetch_job(&state.pool, id).await?;
    if job.kind != "export" {
        return Err(AppError::bad("不是导出任务"));
    }
    if job.status != "completed" {
        return Err(AppError::bad("导出尚未完成"));
    }
    let cfg = settings::load_strm(&state.pool, &state.crypto_keys).await?;
    let path = PathBuf::from(&cfg.data_dir)
        .join("exports")
        .join(format!("miaochuan-export-{id}.json"));
    // 流式返回导出文件，避免大文件整体读入内存。
    let len = tokio::fs::metadata(&path)
        .await
        .map_err(|e| AppError::not_found(format!("导出文件不存在：{e}")))?
        .len();
    let file = tokio::fs::File::open(&path)
        .await
        .map_err(|e| AppError::not_found(format!("导出文件不存在：{e}")))?;
    let stream = futures::stream::unfold(Some(file), |state| async move {
        let mut file = state?;
        let mut buf = vec![0u8; 64 * 1024];
        match file.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok::<Vec<u8>, std::io::Error>(buf), Some(file)))
            }
            Err(e) => Some((Err(e), None)),
        }
    });
    let suggested = job
        .result
        .as_ref()
        .and_then(|r| r.get("suggestedFileName"))
        .and_then(Value::as_str)
        .unwrap_or("miaochuan.json");
    let encoded = urlencoding::encode(suggested);
    let disp = format!("attachment; filename=\"miaochuan-export-{id}.json\"; filename*=UTF-8''{encoded}");
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header(header::CONTENT_DISPOSITION, disp)
        .header(header::CONTENT_LENGTH, len)
        .body(Body::from_stream(stream))
        .map_err(|e| AppError::internal(e.to_string()))
}

// ---------- Worker infra ----------

/// 仅从空闲状态原子激活任务（导出/继续暂停任务使用；不能抢占正在上传中的请求）。
fn spawn_job(state: &AppState, job_id: i64, kind: &str) -> AppResult<()> {
    let ctrl = state.miaochuan.activate_job(job_id, false)?;
    spawn_activated_job(state, job_id, kind, ctrl);
    Ok(())
}

/// 在已经激活的运行槽上启动后台任务（含 panic 时清理运行槽的 Drop 守卫）。
fn spawn_activated_job(state: &AppState, job_id: i64, kind: &str, ctrl: Arc<JobControl>) {
    let st = state.clone();
    let kind = kind.to_string();
    tokio::spawn(async move {
        let _slot_guard = JobSlotGuard {
            runtime: st.miaochuan.clone(),
            job_id,
        };
        let res = if kind == "export" {
            run_export(&st, job_id, ctrl.clone()).await
        } else {
            run_import(&st, job_id, ctrl.clone()).await
        };
        if let Err(e) = res {
            tracing::warn!("miaochuan job {job_id} failed: {e}");
            let msg = e.to_string();
            let _ = sqlx::query(
                "UPDATE miaochuan_jobs SET status = 'failed', message = $1, finished_at = now(), updated_at = now() \
                 WHERE id = $2 AND status IN ('pending', 'running')",
            )
            .bind(&msg)
            .bind(job_id)
            .execute(&st.pool)
            .await;
        }
    });
}

async fn post_with_fallback(state: &AppState, paths: &[&str], body: &Value) -> AppResult<Value> {
    let mut last_err: Option<AppError> = None;
    for path in paths {
        match state.guangya.post_api(path, body.clone()).await {
            Ok(v) => return Ok(v),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| AppError::upstream("光鸭接口调用失败")))
}

async fn ensure_cloud_dir(state: &AppState, rate: &RateLimiter, parent_id: &str, name: &str) -> AppResult<String> {
    let mut rate_hits = 0u64;
    let val = loop {
        rate.acquire(BUCKET_CREATE_DIR).await;
        let permit = state
            .cloud_write_gate
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| AppError::internal("云盘写操作闸门已关闭"))?;
        let val = state
            .guangya
            .post_api(
                API_CREATE_DIR,
                json!({ "parentId": parent_id, "dirName": name, "failIfNameExist": true }),
            )
            .await?;
        drop(permit);
        let code = v_i64(&val["code"]);
        let msg = v_str(&val["msg"]);
        if is_rate_limited(code, &msg) {
            rate_hits += 1;
            if rate_hits == 1 {
                tracing::warn!("miaochuan create_dir rate limited (code={code} {msg}), cooling down bucket");
            }
            if rate_hits < 8 {
                rate.on_rate_limited(BUCKET_CREATE_DIR).await;
                continue;
            }
        } else {
            rate.on_success(BUCKET_CREATE_DIR).await;
        }
        break val;
    };
    let code = v_i64(&val["code"]);
    let msg = v_str(&val["msg"]);
    if crate::guangya::api_response_ok(code, &msg) || code == 159 {
        let data = &val["data"];
        let id = first_nonempty(&[
            v_str(&data["fileId"]),
            v_str(&data["id"]),
            v_str(&data["dirId"]),
            v_str(&data["file_id"]),
        ]);
        if !id.is_empty() {
            return Ok(id);
        }
        if let Ok(children) = state.guangya.list_all(parent_id).await {
            if let Some(found) = children
                .into_iter()
                .find(|c| c.is_dir && c.file_name.eq_ignore_ascii_case(name))
            {
                return Ok(found.file_id);
            }
        }
        return Err(AppError::upstream(format!(
            "创建目录「{name}」未返回目录 ID（code={code}, msg={msg}）"
        )));
    }
    if code == 166 || msg.contains("违禁") {
        let detail = if msg.is_empty() { "名称不可用".to_string() } else { msg.clone() };
        return Err(AppError::upstream(format!(
            "目录名「{name}」不可用：{detail}（code=166）"
        )));
    }
    Err(AppError::upstream(format!(
        "创建目录「{name}」失败：{msg}（code={code}）"
    )))
}

/// 并发目录解析器：同一目录只创建一次（OnceCell 去重），不同目录可并发创建；
/// 嵌套路径按父目录 → 子目录递归解析，结果持久化到 miaochuan_dirs 供断点续跑复用。
struct DirResolver {
    state: AppState,
    job_id: i64,
    root_id: String,
    rate: Arc<RateLimiter>,
    cells: tokio::sync::Mutex<HashMap<String, Arc<tokio::sync::OnceCell<Result<String, String>>>>>,
}

impl DirResolver {
    fn new(
        state: &AppState,
        job_id: i64,
        root_id: String,
        rate: Arc<RateLimiter>,
        cached: HashMap<String, String>,
    ) -> Self {
        let mut cells: HashMap<String, Arc<tokio::sync::OnceCell<Result<String, String>>>> = HashMap::new();
        for (rel, id) in cached {
            let rel = rel.trim_matches('/').to_string();
            if rel.is_empty() {
                continue;
            }
            let cell = tokio::sync::OnceCell::new();
            let _ = cell.set(Ok(id));
            cells.insert(rel, Arc::new(cell));
        }
        Self {
            state: state.clone(),
            job_id,
            root_id,
            rate,
            cells: tokio::sync::Mutex::new(cells),
        }
    }

    fn resolve<'a>(&'a self, dir_path: &'a str) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            let path = dir_path.trim_matches('/');
            if path.is_empty() {
                return Ok(self.root_id.clone());
            }
            let cell = {
                let mut map = self.cells.lock().await;
                map.entry(path.to_string())
                    .or_insert_with(|| Arc::new(tokio::sync::OnceCell::new()))
                    .clone()
            };
            cell.get_or_init(|| async {
                let (parent_path, name) = match path.rfind('/') {
                    Some(i) => (&path[..i], &path[i + 1..]),
                    None => ("", path),
                };
                if name.is_empty() {
                    return self.resolve(parent_path).await;
                }
                let parent_id = self.resolve(parent_path).await?;
                let id = ensure_cloud_dir(&self.state, &self.rate, &parent_id, name)
                    .await
                    .map_err(|e| e.to_string())?;
                if let Err(e) = sqlx::query(
                    "INSERT INTO miaochuan_dirs (job_id, rel_dir, dir_id) VALUES ($1, $2, $3) \
                     ON CONFLICT (job_id, rel_dir) DO UPDATE SET dir_id = EXCLUDED.dir_id",
                )
                .bind(self.job_id)
                .bind(path)
                .bind(&id)
                .execute(&self.state.pool)
                .await
                {
                    tracing::warn!("miaochuan dir cache write failed: {e}");
                }
                Ok(id)
            })
            .await
            .clone()
        })
    }
}

/// 目录下已有条目的名称集合（区分文件与目录）。
#[derive(Debug, Default)]
struct DirNames {
    files: HashSet<String>,
    dirs: HashSet<String>,
}

impl DirNames {
    fn has_entry(&self, name: &str) -> bool {
        self.files.contains(name) || self.dirs.contains(name)
    }
}

/// 目标目录列表缓存（按目录 ID）：同一目录只列举一次，用于重复导入时跳过已存在同名文件/目录。
struct DirFileIndex {
    state: AppState,
    rate: Arc<RateLimiter>,
    cells: tokio::sync::Mutex<
        HashMap<String, Arc<tokio::sync::OnceCell<Result<Arc<tokio::sync::Mutex<DirNames>>, String>>>>,
    >,
}

impl DirFileIndex {
    fn new(state: &AppState, rate: Arc<RateLimiter>) -> Self {
        Self {
            state: state.clone(),
            rate,
            cells: tokio::sync::Mutex::new(HashMap::new()),
        }
    }

    async fn names_for(&self, dir_id: &str) -> Result<Arc<tokio::sync::Mutex<DirNames>>, String> {
        let cell = {
            let mut map = self.cells.lock().await;
            map.entry(dir_id.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::OnceCell::new()))
                .clone()
        };
        cell.get_or_init(|| async {
            list_dir_names(&self.state, &self.rate, dir_id)
                .await
                .map(|n| Arc::new(tokio::sync::Mutex::new(n)))
        })
        .await
        .clone()
    }
}

/// 分页读取目录列表（走独立的 get_file_list 限流桶；遇限流只冷却本桶并重试）。
async fn list_dir_names(state: &AppState, rate: &RateLimiter, dir_id: &str) -> Result<DirNames, String> {
    const PAGE_SIZE: i64 = 100;
    let mut out = DirNames::default();
    let mut received: i64 = 0;
    for page in 0..10_000i64 {
        let mut rate_hits = 0u64;
        let mut net_attempts = 0u64;
        let data = loop {
            rate.acquire(BUCKET_LIST).await;
            match state
                .guangya
                .post_api(
                    API_FILE_LIST,
                    json!({
                        "parentId": dir_id,
                        "page": page,
                        "pageSize": PAGE_SIZE,
                        "orderBy": 3,
                        "sortType": 1,
                    }),
                )
                .await
            {
                Ok(val) => {
                    let code = v_i64(&val["code"]);
                    let msg = v_str(&val["msg"]);
                    if is_rate_limited(code, &msg) {
                        rate_hits += 1;
                        if rate_hits == 1 {
                            tracing::warn!("miaochuan get_file_list rate limited (code={code} {msg}), cooling down bucket");
                        }
                        if rate_hits < 8 {
                            rate.on_rate_limited(BUCKET_LIST).await;
                            continue;
                        }
                        return Err(format!("目录列表限流重试失败：{msg}（code={code}）"));
                    }
                    rate.on_success(BUCKET_LIST).await;
                    if !crate::guangya::api_response_ok(code, &msg) {
                        return Err(format!("读取目录列表失败：{msg}（code={code}）"));
                    }
                    break json_data_obj(&val);
                }
                Err(e) => {
                    let es = e.to_string();
                    if is_rate_limited_error_text(&es) {
                        rate_hits += 1;
                        if rate_hits == 1 {
                            tracing::warn!("miaochuan get_file_list rate limited (upstream: {es}), cooling down bucket");
                        }
                        if rate_hits < 8 {
                            rate.on_rate_limited(BUCKET_LIST).await;
                            continue;
                        }
                        return Err(format!("目录列表限流重试失败：{es}"));
                    }
                    net_attempts += 1;
                    if net_attempts >= 4 {
                        return Err(format!("读取目录列表失败：{e}"));
                    }
                    tokio::time::sleep(Duration::from_millis(400 * net_attempts)).await;
                }
            }
        };
        let list = data["list"].as_array().cloned().unwrap_or_default();
        let total = v_i64(&data["total"]);
        let count = list.len() as i64;
        for item in &list {
            let name = v_str(item.get("fileName").unwrap_or(&Value::Null));
            if name.is_empty() {
                continue;
            }
            let res_type = v_i64(item.get("resType").unwrap_or(&Value::Null));
            if res_type == 2 {
                out.dirs.insert(name);
            } else {
                out.files.insert(name);
            }
        }
        received += count;
        if count < PAGE_SIZE {
            break;
        }
        if total > 0 && received >= total {
            break;
        }
    }
    Ok(out)
}

enum FlashOutcome {
    Ok { file_id: String },
    Miss { detail: String },
    Forbidden { detail: String },
    Failed { detail: String },
}

/// 光鸭的请求限流响应：优先用结构化业务码 127/429，文案仅作无 code 时的兜底。
fn is_rate_limited(code: i64, msg: &str) -> bool {
    crate::guangya::is_rate_limit_code(code) || msg.contains("频繁") || msg.contains("稍后重试")
}

/// 上游错误文本是否属于限频（官方文档：HTTP 429 或 HTTP 200 + code=127）。
fn is_rate_limited_error_text(err: &str) -> bool {
    if crate::guangya::upstream_error_code(err)
        .map(crate::guangya::is_rate_limit_code)
        .unwrap_or(false)
    {
        return true;
    }
    for marker in ["code=", "code "] {
        if let Some(pos) = err.rfind(marker) {
            let rest = &err[pos + marker.len()..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(code) = digits.parse::<i64>() {
                if crate::guangya::is_rate_limit_code(code) {
                    return true;
                }
            }
        }
    }
    let low = err.to_lowercase();
    low.contains("too many requests")
        || low.contains("rate limit")
        || low.contains("http 429")
        || low.contains("操作过于频繁")
        || low.contains("操作频繁")
        || low.contains("稍后重试")
}

/// 用一组候选请求体尝试一次秒传令牌调用（MD5 或 GCID）；限流/网络错误自动重试。
async fn attempt_token_once(
    state: &AppState,
    rate: &RateLimiter,
    delete_queue: &DeleteQueue,
    body: &Value,
) -> FlashOutcome {
    let mut last_err: Option<String>;
    let mut net_attempts = 0u64;
    let mut rate_hits = 0u64;
    loop {
        rate.acquire(BUCKET_TOKEN).await;
        match post_with_fallback(state, &[API_TOKEN_USER, API_TOKEN_ND], body).await {
            Ok(val) => {
                let code = v_i64(&val["code"]);
                let msg = v_str(&val["msg"]);
                let ml = msg.to_lowercase();
                let data = &val["data"];
                if code == 156 || ml.contains("秒传成功") || ml.contains("上传已完成") {
                    rate.on_success(BUCKET_TOKEN).await;
                    let file_id = first_nonempty(&[
                        v_str(&data["fileId"]),
                        v_str(&data["file_id"]),
                        v_str(&data["fileInfo"]["fileId"]),
                        v_str(&data["res"]["fileId"]),
                    ]);
                    return FlashOutcome::Ok { file_id };
                }
                if code == 166 || msg.contains("违禁") {
                    rate.on_success(BUCKET_TOKEN).await;
                    let detail = if msg.is_empty() { "文件名含违禁词（code=166）".to_string() } else { format!("{msg}（code=166）") };
                    return FlashOutcome::Forbidden { detail };
                }
                if is_rate_limited(code, &msg) {
                    rate_hits += 1;
                    if rate_hits == 1 {
                        tracing::warn!("miaochuan token rate limited (code={code} {msg}), cooling down bucket");
                    }
                    if rate_hits < 8 {
                        // 只冷却/降速 token 桶后重试，不把该文件判为失败，也不影响建目录/删除任务接口
                        rate.on_rate_limited(BUCKET_TOKEN).await;
                        continue;
                    }
                    let detail = if msg.is_empty() {
                        format!("操作过于频繁（code={code}），限流重试仍失败")
                    } else {
                        format!("{msg}（code={code}），限流重试仍失败")
                    };
                    return FlashOutcome::Failed { detail };
                }
                rate.on_success(BUCKET_TOKEN).await;
                let task_id = first_nonempty(&[v_str(&data["taskId"]), v_str(&data["task_id"])]);
                if !task_id.is_empty() {
                    delete_queue.push(task_id).await;
                    flush_delete_tasks(state, rate, delete_queue, false).await;
                }
                if crate::guangya::api_response_ok(code, &msg) {
                    let detail = if msg.is_empty() || msg.eq_ignore_ascii_case("success") {
                        "未命中秒传库存".to_string()
                    } else {
                        format!("未命中秒传库存：{msg}")
                    };
                    return FlashOutcome::Miss { detail };
                }
                let detail = if msg.is_empty() { format!("code={code}") } else { format!("{msg}（code={code}）") };
                return FlashOutcome::Failed { detail };
            }
            Err(e) => {
                let es = e.to_string();
                if is_rate_limited_error_text(&es) {
                    rate_hits += 1;
                    if rate_hits == 1 {
                        tracing::warn!("miaochuan token rate limited (upstream: {es}), cooling down bucket");
                    }
                    if rate_hits < 8 {
                        rate.on_rate_limited(BUCKET_TOKEN).await;
                        continue;
                    }
                    return FlashOutcome::Failed {
                        detail: format!("操作过于频繁，限流重试仍失败：{es}"),
                    };
                }
                last_err = Some(es);
                net_attempts += 1;
                if net_attempts >= 5 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(400 * net_attempts)).await;
            }
        }
    }
    FlashOutcome::Failed {
        detail: last_err.unwrap_or_else(|| "接口请求失败".into()),
    }
}

async fn flash_upload_one(
    state: &AppState,
    rate: &RateLimiter,
    delete_queue: &DeleteQueue,
    parent_id: &str,
    item: &ItemView,
) -> FlashOutcome {
    // capacity=2 is required by 光鸭 get_res_center_token (capacity=1 returns code 112 参数错误).
    let mut bodies: Vec<Value> = Vec::new();
    if !item.md5.is_empty() {
        bodies.push(json!({
            "capacity": 2,
            "name": item.file_name,
            "parentId": parent_id,
            "res": { "md5": item.md5, "fileSize": item.size },
        }));
    } else if !item.gcid.is_empty() {
        // 原生光鸭导出只有 gcid：按插件同样的候选顺序尝试（gcid+前 32 位 md5，再纯 gcid+size）
        let g = item.gcid.trim().to_ascii_lowercase();
        let fake_md5: String = g.chars().take(32).collect();
        bodies.push(json!({
            "capacity": 2,
            "name": item.file_name,
            "parentId": parent_id,
            "res": { "gcid": g, "md5": fake_md5, "fileSize": item.size },
        }));
        bodies.push(json!({
            "capacity": 2,
            "name": item.file_name,
            "parentId": parent_id,
            "res": { "gcid": g, "fileSize": item.size },
        }));
    } else {
        return FlashOutcome::Failed { detail: "缺少 MD5 与 GCID，无法秒传".into() };
    }
    let mut miss_detail = String::new();
    for body in bodies {
        match attempt_token_once(state, rate, delete_queue, &body).await {
            FlashOutcome::Miss { detail } => miss_detail = detail,
            other => return other,
        }
    }
    FlashOutcome::Miss { detail: miss_detail }
}

/// 合并发送 delete_upload_task：每满 50 个 taskId 一次请求；force=true 时清空队列剩余项。
async fn flush_delete_tasks(state: &AppState, rate: &RateLimiter, queue: &DeleteQueue, force: bool) {
    loop {
        let batch = queue.take_batch(force).await;
        if batch.is_empty() {
            break;
        }
        let body = json!({ "taskIds": batch });
        for attempt in 0..5u64 {
            rate.acquire(BUCKET_DELETE_TASK).await;
            match post_with_fallback(
                state,
                &[API_DELETE_TASK_USER, API_DELETE_TASK_ND],
                &body,
            )
            .await
            {
                Ok(v) => {
                    let code = v_i64(&v["code"]);
                    let msg = v_str(&v["msg"]);
                    if is_rate_limited(code, &msg) {
                        if attempt == 4 {
                            break;
                        }
                        rate.on_rate_limited(BUCKET_DELETE_TASK).await;
                        continue;
                    }
                    rate.on_success(BUCKET_DELETE_TASK).await;
                    break;
                }
                Err(e) => {
                    if is_rate_limited_error_text(&e.to_string()) {
                        rate.on_rate_limited(BUCKET_DELETE_TASK).await;
                    }
                    if attempt == 4 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(300 * (attempt + 1))).await;
                }
            }
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct Counters {
    processed: i64,
    success: i64,
    miss: i64,
    skip: i64,
    fail: i64,
}

impl Counters {
    fn record(&mut self, status: &str) {
        self.processed += 1;
        match status {
            "ok" => self.success += 1,
            "miss" => self.miss += 1,
            "forbidden" | "skipped" => self.skip += 1,
            _ => self.fail += 1,
        }
    }
}

struct ItemDone {
    id: i64,
    status: &'static str,
    error: String,
    file_id: String,
}

async fn update_job_counters(pool: &PgPool, job_id: i64, c: &Counters) -> AppResult<()> {
    sqlx::query(
        "UPDATE miaochuan_jobs SET processed = $1, success_count = $2, miss_count = $3, skip_count = $4, fail_count = $5, updated_at = now() WHERE id = $6",
    )
    .bind(c.processed)
    .bind(c.success)
    .bind(c.miss)
    .bind(c.skip)
    .bind(c.fail)
    .bind(job_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// 把缓冲的处理结果批量写回 miaochuan_items（单条 UNNEST UPDATE）并刷新任务计数。
async fn flush_results(pool: &PgPool, job_id: i64, writes: &mut Vec<ItemDone>, c: &Counters) -> AppResult<()> {
    if !writes.is_empty() {
        let ids: Vec<i64> = writes.iter().map(|w| w.id).collect();
        let statuses: Vec<String> = writes.iter().map(|w| w.status.to_string()).collect();
        let errors: Vec<String> = writes.iter().map(|w| w.error.clone()).collect();
        let file_ids: Vec<String> = writes.iter().map(|w| w.file_id.clone()).collect();
        sqlx::query(
            "UPDATE miaochuan_items AS i SET status = v.status, error = v.error, cloud_file_id = v.cloud_file_id, updated_at = now() \
             FROM UNNEST($1::bigint[], $2::text[], $3::text[], $4::text[]) AS v(id, status, error, cloud_file_id) \
             WHERE i.id = v.id",
        )
        .bind(ids)
        .bind(statuses)
        .bind(errors)
        .bind(file_ids)
        .execute(pool)
        .await?;
        writes.clear();
    }
    update_job_counters(pool, job_id, c).await?;
    Ok(())
}

async fn process_item(
    state: &AppState,
    resolver: &Arc<DirResolver>,
    existing: &Arc<DirFileIndex>,
    delete_queue: &Arc<DeleteQueue>,
    item: &ItemView,
) -> ItemDone {
    let parent_id = match resolver.resolve(&item.dir_path).await {
        Ok(id) => id,
        Err(e) => {
            return ItemDone {
                id: item.id,
                status: "dir_failed",
                error: format!("创建目录失败：{e}"),
                file_id: String::new(),
            };
        }
    };
    let names_arc = match existing.names_for(&parent_id).await {
        Ok(n) => n,
        Err(e) => {
            return ItemDone {
                id: item.id,
                status: "failed",
                error: format!("读取目标目录文件列表失败，未执行秒传：{e}"),
                file_id: String::new(),
            };
        }
    };
    // 先占位再上传：目标目录已存在同名文件（如重复导入同一个 JSON）时直接跳过，避免云端生成「名称 (1)」副本
    if !names_arc.lock().await.files.insert(item.file_name.clone()) {
        return ItemDone {
            id: item.id,
            status: "skipped",
            error: "目标目录已存在同名文件，已跳过".to_string(),
            file_id: String::new(),
        };
    }
    let outcome = flash_upload_one(state, &resolver.rate, delete_queue, &parent_id, item).await;
    let (status, error, file_id) = match outcome {
        FlashOutcome::Ok { file_id } => ("ok", String::new(), file_id),
        FlashOutcome::Miss { detail } => {
            names_arc.lock().await.files.remove(&item.file_name);
            ("miss", detail, String::new())
        }
        FlashOutcome::Forbidden { detail } => {
            names_arc.lock().await.files.remove(&item.file_name);
            ("forbidden", detail, String::new())
        }
        FlashOutcome::Failed { detail } => {
            names_arc.lock().await.files.remove(&item.file_name);
            ("failed", detail, String::new())
        }
    };
    ItemDone {
        id: item.id,
        status,
        error,
        file_id,
    }
}

fn import_concurrency() -> usize {
    std::env::var("MIAOCHUAN_CONCURRENCY")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(DEFAULT_CONCURRENCY)
        .clamp(1, 32)
}

fn import_min_interval_ms() -> u64 {
    std::env::var("MIAOCHUAN_MIN_INTERVAL_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_MIN_INTERVAL_MS)
        .clamp(5, 500)
}

async fn set_job_state(pool: &PgPool, job_id: i64, status: &str, message: &str, finish: bool) -> AppResult<()> {
    if finish {
        sqlx::query(
            "UPDATE miaochuan_jobs SET status = $1, message = $2, finished_at = now(), updated_at = now() WHERE id = $3",
        )
        .bind(status)
        .bind(message)
        .bind(job_id)
        .execute(pool)
        .await?;
    } else {
        sqlx::query(
            "UPDATE miaochuan_jobs SET status = $1, message = $2, updated_at = now() WHERE id = $3",
        )
        .bind(status)
        .bind(message)
        .bind(job_id)
        .execute(pool)
        .await?;
    }
    Ok(())
}

// ---------- Native 光鸭 JSON：云端直连复制（copy_file） ----------

fn import_copy_timeout_secs() -> u64 {
    std::env::var("MIAOCHUAN_COPY_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_COPY_TIMEOUT_SECS)
        .clamp(10, 3600)
}

#[derive(Debug, FromRow)]
struct CopyCandidateRow {
    id: i64,
    rel_path: String,
    source_file_id: String,
    source_parent_id: String,
}

#[derive(Debug, Clone)]
struct CopyUnit {
    src_id: String,
    target_parent: String,
    full_path: String,
    /// 目标父目录下复制后将出现的条目名（整夹复制为源文件夹名，根目录单文件为文件名）
    name: String,
    row_ids: Vec<i64>,
    bad: bool,
}

#[derive(Debug, Clone)]
struct CopyJob {
    target_parent: String,
    src_ids: Vec<String>,
    /// 与 src_ids 一一对应的目标条目名
    target_names: Vec<String>,
    /// 与 src_ids 一一对应的行 ID（按单元）
    unit_rows: Vec<Vec<i64>>,
    row_ids: Vec<i64>,
}

struct CopyPlan {
    jobs: Vec<CopyJob>,
    fallback_ids: Vec<i64>,
}

/// 按光鸭原生导出规则生成云端复制计划：
/// - 有目录层级的条目按源文件夹 parentId 整夹复制到「目标父目录」（路径去掉最后一级目录）；
/// - 无目录层级的文件按源 fileId 复制到根目录；
/// - 同一源文件夹映射到多处、或不同源映射到同一目标路径 → 回退普通秒传；
/// - 被上层文件夹整夹覆盖的下层目录并入上层单元；按目标父目录分组，每批最多 200 个源 ID。
fn build_copy_jobs(rows: Vec<CopyCandidateRow>) -> CopyPlan {
    let mut folder_units: Vec<CopyUnit> = Vec::new();
    let mut folder_by_src: HashMap<String, usize> = HashMap::new();
    let mut plain_units: Vec<CopyUnit> = Vec::new();
    let mut plain_by_src: HashMap<String, usize> = HashMap::new();

    for r in rows {
        let segs: Vec<&str> = r.rel_path.split('/').filter(|s| !s.is_empty()).collect();
        if segs.len() <= 1 {
            if let Some(&idx) = plain_by_src.get(&r.source_file_id) {
                plain_units[idx].row_ids.push(r.id);
            } else {
                plain_by_src.insert(r.source_file_id.clone(), plain_units.len());
                plain_units.push(CopyUnit {
                    src_id: r.source_file_id,
                    name: r.rel_path.clone(),
                    target_parent: String::new(),
                    full_path: String::new(),
                    row_ids: vec![r.id],
                    bad: false,
                });
            }
            continue;
        }
        let dirs = &segs[..segs.len() - 1];
        let target_parent = dirs[..dirs.len() - 1].join("/");
        let leaf = dirs[dirs.len() - 1];
        let full_path = if target_parent.is_empty() {
            leaf.to_string()
        } else {
            format!("{target_parent}/{leaf}")
        };
        if let Some(&idx) = folder_by_src.get(&r.source_parent_id) {
            let u = &mut folder_units[idx];
            if u.target_parent != target_parent || u.full_path != full_path {
                u.bad = true;
            }
            u.row_ids.push(r.id);
        } else {
            folder_by_src.insert(r.source_parent_id.clone(), folder_units.len());
            folder_units.push(CopyUnit {
                src_id: r.source_parent_id,
                name: leaf.to_string(),
                target_parent,
                full_path,
                row_ids: vec![r.id],
                bad: false,
            });
        }
    }

    // 同一目标路径来自不同源文件夹 → 两侧都回退
    let mut full_map: HashMap<String, usize> = HashMap::new();
    let mut bad = vec![false; folder_units.len()];
    for (i, u) in folder_units.iter().enumerate() {
        if u.bad {
            bad[i] = true;
            continue;
        }
        if let Some(&prev) = full_map.get(&u.full_path) {
            bad[prev] = true;
            bad[i] = true;
        } else {
            full_map.insert(u.full_path.clone(), i);
        }
    }

    let mut valid: Vec<usize> = (0..folder_units.len()).filter(|&i| !bad[i]).collect();
    valid.sort_by_key(|&i| folder_units[i].full_path.split('/').count());
    let mut accepted: Vec<CopyUnit> = Vec::new();
    let mut accepted_by_path: HashMap<String, usize> = HashMap::new();
    for i in valid {
        let u = folder_units[i].clone();
        let segs: Vec<&str> = u.full_path.split('/').collect();
        let mut pref = String::new();
        let mut ancestor: Option<usize> = None;
        for k in 0..segs.len().saturating_sub(1) {
            if !pref.is_empty() {
                pref.push('/');
            }
            pref.push_str(segs[k]);
            if let Some(&ai) = accepted_by_path.get(&pref) {
                ancestor = Some(ai);
                break;
            }
        }
        if let Some(ai) = ancestor {
            accepted[ai].row_ids.extend(u.row_ids);
        } else {
            accepted_by_path.insert(u.full_path.clone(), accepted.len());
            accepted.push(u);
        }
    }
    accepted.extend(plain_units);

    let mut fallback_ids: Vec<i64> = Vec::new();
    for (i, u) in folder_units.iter().enumerate() {
        if bad[i] {
            fallback_ids.extend(u.row_ids.iter().copied());
        }
    }

    let mut by_target: HashMap<String, Vec<CopyUnit>> = HashMap::new();
    for u in accepted {
        by_target
            .entry(u.target_parent.clone())
            .or_default()
            .push(u);
    }
    let mut targets: Vec<String> = by_target.keys().cloned().collect();
    targets.sort();
    let mut jobs: Vec<CopyJob> = Vec::new();
    for t in targets {
        let units = by_target.remove(&t).unwrap_or_default();
        for chunk in units.chunks(COPY_BATCH_MAX) {
            let mut src_ids = Vec::with_capacity(chunk.len());
            let mut target_names = Vec::with_capacity(chunk.len());
            let mut unit_rows = Vec::with_capacity(chunk.len());
            let mut row_ids = Vec::new();
            for u in chunk {
                src_ids.push(u.src_id.clone());
                target_names.push(u.name.clone());
                unit_rows.push(u.row_ids.clone());
                row_ids.extend(u.row_ids.iter().copied());
            }
            jobs.push(CopyJob {
                target_parent: t.clone(),
                src_ids,
                target_names,
                unit_rows,
                row_ids,
            });
        }
    }
    CopyPlan { jobs, fallback_ids }
}

/// 若目标父目录已存在同名条目，则把对应源单元改为逐文件处理（回退秒传），
/// 避免 copy_file 重复复制出「名称 (1)」副本。
fn split_copy_job_existing(job: CopyJob, names: &DirNames) -> (Option<CopyJob>, Vec<i64>) {
    let mut keep: Vec<usize> = Vec::new();
    let mut fallback_rows: Vec<i64> = Vec::new();
    for (i, name) in job.target_names.iter().enumerate() {
        if names.has_entry(name) {
            if let Some(rows) = job.unit_rows.get(i) {
                fallback_rows.extend(rows.iter().copied());
            }
        } else {
            keep.push(i);
        }
    }
    if keep.is_empty() {
        return (None, fallback_rows);
    }
    if keep.len() == job.src_ids.len() {
        return (Some(job), fallback_rows);
    }
    let filtered = CopyJob {
        target_parent: job.target_parent.clone(),
        src_ids: keep.iter().map(|&i| job.src_ids[i].clone()).collect(),
        target_names: keep.iter().map(|&i| job.target_names[i].clone()).collect(),
        unit_rows: keep.iter().map(|&i| job.unit_rows[i].clone()).collect(),
        row_ids: keep.iter().flat_map(|&i| job.unit_rows[i].iter().copied()).collect(),
    };
    (Some(filtered), fallback_rows)
}

fn json_data_obj(val: &Value) -> Value {
    match &val["data"] {
        Value::String(s) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
        other => other.clone(),
    }
}

/// 创建 copy_file 任务并返回 taskId（限流/网络错误自动重试）。
async fn copy_file_create(
    state: &AppState,
    rate: &RateLimiter,
    parent_id: &str,
    src_ids: &[String],
) -> AppResult<String> {
    let body = json!({ "fileIds": src_ids, "parentId": parent_id });
    let mut net_attempts = 0u64;
    let mut rate_hits = 0u64;
    loop {
        rate.acquire(BUCKET_COPY_FILE).await;
        let permit = state
            .cloud_write_gate
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| AppError::internal("云盘写操作闸门已关闭"))?;
        let copy_res = state.guangya.post_api(API_COPY_FILE, body.clone()).await;
        drop(permit);
        match copy_res {
            Ok(val) => {
                let code = v_i64(&val["code"]);
                let msg = v_str(&val["msg"]);
                if is_rate_limited(code, &msg) {
                    rate_hits += 1;
                    if rate_hits == 1 {
                        tracing::warn!("miaochuan copy_file rate limited (code={code} {msg}), cooling down bucket");
                    }
                    if rate_hits < 8 {
                        rate.on_rate_limited(BUCKET_COPY_FILE).await;
                        continue;
                    }
                    return Err(AppError::upstream(format!(
                        "云端复制限流重试失败：{msg}（code={code}）"
                    )));
                }
                rate.on_success(BUCKET_COPY_FILE).await;
                if !crate::guangya::api_response_ok(code, &msg) {
                    return Err(AppError::upstream(format!(
                        "云端复制请求失败：{msg}（code={code}）"
                    )));
                }
                let d = json_data_obj(&val);
                let task_id = first_nonempty(&[v_str(&d["taskId"]), v_str(&d["task_id"])]);
                if task_id.is_empty() {
                    return Err(AppError::upstream(format!(
                        "云端复制未返回任务 ID：{}",
                        val.to_string().chars().take(200).collect::<String>()
                    )));
                }
                return Ok(task_id);
            }
            Err(e) => {
                let es = e.to_string();
                if is_rate_limited_error_text(&es) {
                    rate_hits += 1;
                    if rate_hits == 1 {
                        tracing::warn!("miaochuan copy_file rate limited (upstream: {es}), cooling down bucket");
                    }
                    if rate_hits < 8 {
                        rate.on_rate_limited(BUCKET_COPY_FILE).await;
                        continue;
                    }
                    return Err(AppError::upstream(format!("云端复制限流重试失败：{es}")));
                }
                net_attempts += 1;
                if net_attempts >= 4 {
                    return Err(e);
                }
                tokio::time::sleep(Duration::from_millis(400 * net_attempts)).await;
            }
        }
    }
}

/// 轮询 get_task_status 直到复制任务完成（status 2）/失败（status 3 / detail.code ≠ 0）或超时。
async fn wait_copy_task(
    state: &AppState,
    rate: &RateLimiter,
    task_id: &str,
    timeout_secs: u64,
) -> AppResult<()> {
    let started = std::time::Instant::now();
    let timeout = Duration::from_secs(timeout_secs.max(10));
    let delays = [250u64, 400, 600, 800, 1000];
    let mut attempt = 0usize;
    loop {
        let delay = delays[attempt.min(delays.len() - 1)];
        tokio::time::sleep(Duration::from_millis(delay)).await;
        attempt += 1;
        if started.elapsed() >= timeout {
            return Err(AppError::upstream(format!(
                "云端复制任务超时（{} 秒）",
                timeout.as_secs()
            )));
        }
        rate.acquire(BUCKET_TASK_STATUS).await;
        match state
            .guangya
            .post_api(API_TASK_STATUS, json!({ "taskId": task_id }))
            .await
        {
            Ok(val) => {
                let code = v_i64(&val["code"]);
                let msg = v_str(&val["msg"]);
                if is_rate_limited(code, &msg) {
                    rate.on_rate_limited(BUCKET_TASK_STATUS).await;
                    continue;
                }
                rate.on_success(BUCKET_TASK_STATUS).await;
                if !crate::guangya::api_response_ok(code, &msg) {
                    return Err(AppError::upstream(format!(
                        "查询云端复制任务失败：{msg}（code={code}）"
                    )));
                }
                let st = json_data_obj(&val);
                let status = v_i64(&st["status"]);
                let detail_code = v_i64(&st["detail"]["code"]);
                let detail_msg = v_str(&st["detail"]["msg"]);
                if (status == 2 || status == 3) && detail_code != 0 {
                    return Err(AppError::upstream(format!(
                        "云端复制失败：{detail_msg}（detail code={detail_code}）"
                    )));
                }
                if status == 2 {
                    return Ok(());
                }
                if status == 3 {
                    return Err(AppError::upstream(if detail_msg.is_empty() {
                        "云端复制任务失败".to_string()
                    } else {
                        format!("云端复制失败：{detail_msg}")
                    }));
                }
            }
            Err(e) => {
                // 网络/临时错误：继续轮询直到超时；HTTP 429 同步冷却任务状态桶
                if is_rate_limited_error_text(&e.to_string()) {
                    rate.on_rate_limited(BUCKET_TASK_STATUS).await;
                }
            }
        }
    }
}

async fn execute_copy_job(
    state: &AppState,
    resolver: &Arc<DirResolver>,
    job: &CopyJob,
    timeout_secs: u64,
) -> AppResult<()> {
    let target_parent_id = resolver
        .resolve(&job.target_parent)
        .await
        .map_err(|e| AppError::upstream(format!("创建复制目标目录失败：{e}")))?;
    let task_id = copy_file_create(state, &resolver.rate, &target_parent_id, &job.src_ids).await?;
    wait_copy_task(state, &resolver.rate, &task_id, timeout_secs).await
}

async fn clear_copy_source_ids(pool: &PgPool, ids: &[i64]) {
    for chunk in ids.chunks(5000) {
        let _ = sqlx::query(
            "UPDATE miaochuan_items SET source_file_id = '', source_parent_id = '', updated_at = now() WHERE id = ANY($1)",
        )
        .bind(chunk.to_vec())
        .execute(pool)
        .await;
    }
}

/// 执行原生光鸭 JSON 的云端复制阶段：成功的行标记 ok，失败/冲突的行清空源 ID 回退普通秒传。
/// 返回 true 表示阶段中收到暂停/取消（未派发的任务保留源 ID，下次恢复时继续走复制）。
#[allow(clippy::too_many_arguments)]
async fn run_copy_phase(
    state: &AppState,
    job_id: i64,
    ctrl: &Arc<JobControl>,
    resolver: &Arc<DirResolver>,
    existing: &Arc<DirFileIndex>,
    c: &mut Counters,
    writes: &mut Vec<ItemDone>,
    last_flush: &mut std::time::Instant,
) -> AppResult<bool> {
    let rows: Vec<CopyCandidateRow> = sqlx::query_as(
        "SELECT id, rel_path, source_file_id, source_parent_id FROM miaochuan_items \
         WHERE job_id = $1 AND status = 'pending' AND source_file_id <> '' AND source_parent_id <> '' ORDER BY seq",
    )
    .bind(job_id)
    .fetch_all(&state.pool)
    .await?;
    if rows.is_empty() {
        return Ok(false);
    }
    let plan = build_copy_jobs(rows);
    if !plan.fallback_ids.is_empty() {
        clear_copy_source_ids(&state.pool, &plan.fallback_ids).await;
    }
    if plan.jobs.is_empty() {
        return Ok(false);
    }
    // 重复导入：目标父目录已有同名目录/文件时，该单元不使用整夹复制，改由逐文件阶段检查跳过/补齐
    let mut queued: Vec<CopyJob> = Vec::new();
    let mut pre_fallback_rows: Vec<i64> = Vec::new();
    for job in plan.jobs {
        let target_id = match resolver.resolve(&job.target_parent).await {
            Ok(id) => id,
            Err(_) => {
                queued.push(job);
                continue;
            }
        };
        match existing.names_for(&target_id).await {
            Ok(names_arc) => {
                let names = names_arc.lock().await;
                let (kept, fb) = split_copy_job_existing(job, &names);
                drop(names);
                pre_fallback_rows.extend(fb);
                if let Some(j) = kept {
                    queued.push(j);
                }
            }
            Err(_) => queued.push(job),
        }
    }
    if !pre_fallback_rows.is_empty() {
        clear_copy_source_ids(&state.pool, &pre_fallback_rows).await;
    }
    if queued.is_empty() {
        return Ok(false);
    }
    let msg = format!("正在云端复制：{} 个任务", queued.len());
    let _ = sqlx::query("UPDATE miaochuan_jobs SET message = $1, updated_at = now() WHERE id = $2")
        .bind(&msg)
        .bind(job_id)
        .execute(&state.pool)
        .await;

    let timeout_secs = import_copy_timeout_secs();
    let mut queue: std::collections::VecDeque<CopyJob> = queued.into_iter().collect();
    let mut inflight = FuturesUnordered::new();
    let mut stopped = ctrl.should_pause() || ctrl.should_cancel();

    loop {
        if ctrl.should_pause() || ctrl.should_cancel() {
            stopped = true;
        }
        if !stopped {
            while inflight.len() < COPY_CONCURRENCY {
                if let Some(job) = queue.pop_front() {
                    let st = state.clone();
                    let rs = resolver.clone();
                    inflight.push(async move {
                        let res = execute_copy_job(&st, &rs, &job, timeout_secs).await;
                        (job, res)
                    });
                } else {
                    break;
                }
            }
        }
        let Some((job, res)) = inflight.next().await else {
            break;
        };
        match res {
            Ok(()) => {
                for done_id in &job.row_ids {
                    c.record("ok");
                    writes.push(ItemDone {
                        id: *done_id,
                        status: "ok",
                        error: String::new(),
                        file_id: String::new(),
                    });
                }
            }
            Err(e) => {
                tracing::warn!(
                    "miaochuan copy job failed ({} files), fallback to flash: {e}",
                    job.row_ids.len()
                );
                clear_copy_source_ids(&state.pool, &job.row_ids).await;
            }
        }
        if writes.len() >= FLUSH_ROWS || last_flush.elapsed() >= Duration::from_millis(FLUSH_INTERVAL_MS) {
            flush_results(&state.pool, job_id, writes, c).await?;
            *last_flush = std::time::Instant::now();
        }
    }
    flush_results(&state.pool, job_id, writes, c).await?;
    *last_flush = std::time::Instant::now();
    Ok(stopped)
}

// ---------- Import worker ----------

async fn run_import(state: &AppState, job_id: i64, ctrl: Arc<JobControl>) -> AppResult<()> {
    let job = fetch_job(&state.pool, job_id).await?;
    let root_id = if job.sample {
        v_str(&job.options["sampleRootDirId"])
    } else {
        job.target_dir_id.clone()
    };
    if root_id.is_empty() {
        return Err(AppError::internal("任务缺少目标目录"));
    }
    set_job_state(&state.pool, job_id, "running", "正在处理…", false).await?;

    let mut c = Counters {
        processed: job.processed,
        success: job.success_count,
        miss: job.miss_count,
        skip: job.skip_count,
        fail: job.fail_count,
    };
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT rel_dir, dir_id FROM miaochuan_dirs WHERE job_id = $1")
            .bind(job_id)
            .fetch_all(&state.pool)
            .await?;
    let mut dir_cache: HashMap<String, String> = rows.into_iter().collect();
    dir_cache.insert(String::new(), root_id.clone());
    let rate = Arc::new(RateLimiter::new(Duration::from_millis(import_min_interval_ms())));
    let existing = Arc::new(DirFileIndex::new(state, rate.clone()));
    let resolver = Arc::new(DirResolver::new(state, job_id, root_id.clone(), rate, dir_cache));
    let delete_queue = Arc::new(DeleteQueue::default());
    let concurrency = import_concurrency();

    let mut writes: Vec<ItemDone> = Vec::with_capacity(FLUSH_ROWS);
    let mut last_flush = std::time::Instant::now();

    // 原生光鸭 JSON（带源 fileId/parentId）：先走云端直连复制快路径
    let paused_after_copy = run_copy_phase(
        state,
        job_id,
        &ctrl,
        &resolver,
        &existing,
        &mut c,
        &mut writes,
        &mut last_flush,
    )
    .await?;
    if paused_after_copy {
        flush_results(&state.pool, job_id, &mut writes, &c).await?;
        flush_delete_tasks(state, &resolver.rate, &delete_queue, true).await;
        if ctrl.should_cancel() {
            set_job_state(&state.pool, job_id, "canceled", "已取消", true).await?;
        } else {
            set_job_state(&state.pool, job_id, "paused", "已暂停", false).await?;
        }
        return Ok(());
    }
    let _ = sqlx::query(
        "UPDATE miaochuan_jobs SET message = '正在处理…', updated_at = now() WHERE id = $1 AND status = 'running'",
    )
    .bind(job_id)
    .execute(&state.pool)
    .await;

    loop {
        if ctrl.should_cancel() {
            flush_results(&state.pool, job_id, &mut writes, &c).await?;
            flush_delete_tasks(state, &resolver.rate, &delete_queue, true).await;
            set_job_state(&state.pool, job_id, "canceled", "已取消", true).await?;
            return Ok(());
        }
        if ctrl.should_pause() {
            flush_results(&state.pool, job_id, &mut writes, &c).await?;
            flush_delete_tasks(state, &resolver.rate, &delete_queue, true).await;
            set_job_state(&state.pool, job_id, "paused", "已暂停", false).await?;
            return Ok(());
        }
        let batch: Vec<ItemView> = sqlx::query_as::<_, ItemView>(&format!(
            "SELECT {ITEM_COLS} FROM miaochuan_items WHERE job_id = $1 AND status = 'pending' \
             AND (source_file_id = '' OR source_parent_id = '') ORDER BY seq LIMIT $2"
        ))
        .bind(job_id)
        .bind(BATCH_SIZE)
        .fetch_all(&state.pool)
        .await?;
        if batch.is_empty() {
            break;
        }
        // 滑动并发：始终保持最多 concurrency 个在途请求，谁先完成就立刻补位，避免整块等待拖慢吞吐。
        let mut inflight = FuturesUnordered::new();
        let mut items = batch.into_iter();
        loop {
            while inflight.len() < concurrency && !ctrl.should_pause() && !ctrl.should_cancel() {
                match items.next() {
                    Some(item) => {
                        let st = state.clone();
                        let rs = resolver.clone();
                        let ex = existing.clone();
                        let dq = delete_queue.clone();
                        inflight.push(async move { process_item(&st, &rs, &ex, &dq, &item).await });
                    }
                    None => break,
                }
            }
            let Some(done) = inflight.next().await else {
                break;
            };
            c.record(done.status);
            writes.push(done);
            if writes.len() >= FLUSH_ROWS || last_flush.elapsed() >= Duration::from_millis(FLUSH_INTERVAL_MS) {
                flush_results(&state.pool, job_id, &mut writes, &c).await?;
                last_flush = std::time::Instant::now();
            }
        }
        // 每批结束强制落库：下一批按 status='pending' 查询时不会再把缓冲里已处理完的条目重复取出。
        flush_results(&state.pool, job_id, &mut writes, &c).await?;
        last_flush = std::time::Instant::now();
    }

    flush_results(&state.pool, job_id, &mut writes, &c).await?;
    flush_delete_tasks(state, &resolver.rate, &delete_queue, true).await;
    let msg = format!(
        "完成：成功 {}，未命中 {}，跳过 {}，失败 {}",
        c.success, c.miss, c.skip, c.fail
    );
    set_job_state(&state.pool, job_id, "completed", &msg, true).await?;
    crate::bus::log_activity(
        state,
        if c.fail > 0 { "warn" } else { "info" },
        "miaochuan",
        &format!("秒传任务 #{job_id} {msg}"),
        Some(json!({ "jobId": job_id })),
    )
    .await;
    Ok(())
}

// ---------- Export worker ----------

#[derive(Clone)]
struct ExportFile {
    file_id: String,
    parent_id: String,
    rel_path: String,
    size: i64,
    gcid: String,
}

async fn write_export_entry(
    writer: &mut tokio::io::BufWriter<tokio::fs::File>,
    first: &mut bool,
    entry: &Value,
) -> AppResult<()> {
    let bytes = serde_json::to_vec(entry)?;
    if !*first {
        writer
            .write_all(b",")
            .await
            .map_err(|e| AppError::internal(format!("写入导出文件失败：{e}")))?;
    }
    *first = false;
    writer
        .write_all(&bytes)
        .await
        .map_err(|e| AppError::internal(format!("写入导出文件失败：{e}")))?;
    Ok(())
}

/// 删除未完成导出的临时文件（成功 rename 后解除武装）。
struct TmpFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TmpFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TmpFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

async fn run_export(state: &AppState, job_id: i64, ctrl: Arc<JobControl>) -> AppResult<()> {
    let job = fetch_job(&state.pool, job_id).await?;
    if job.target_dir_id.trim().is_empty() {
        return Err(AppError::internal("任务缺少来源目录"));
    }
    set_job_state(&state.pool, job_id, "running", "正在列举目录…", false).await?;

    let dir_name = job.source_name.trim().trim_matches('/').to_string();
    let entry_path = |rel: &str| -> String {
        if dir_name.is_empty() {
            format!("/{rel}")
        } else {
            format!("/{dir_name}/{rel}")
        }
    };
    // 原生光鸭插件导出格式（v1.1.6）：gcid + fileId + parentId + sourceGuangya，路径带前导 "/"
    let make_entry = |f: &ExportFile, gcid: &str| -> Value {
        json!({
            "size": f.size.to_string(),
            "path": entry_path(&f.rel_path),
            "gcid": gcid,
            "fileId": f.file_id,
            "cid": "",
            "parentId": f.parent_id,
            "downloadUrl": "",
            "sourceGuangya": true,
        })
    };

    let cfg = settings::load_strm(&state.pool, &state.crypto_keys).await?;
    let out_dir = PathBuf::from(&cfg.data_dir).join("exports");
    tokio::fs::create_dir_all(&out_dir)
        .await
        .map_err(|e| AppError::internal(format!("创建导出目录失败：{e}")))?;
    let file_path = out_dir.join(format!("miaochuan-export-{job_id}.json"));
    let tmp_path = out_dir.join(format!("miaochuan-export-{job_id}.json.tmp"));
    let mut tmp_guard = TmpFileGuard::new(tmp_path.clone());
    let out_file = tokio::fs::File::create(&tmp_path)
        .await
        .map_err(|e| AppError::internal(format!("写入导出文件失败：{e}")))?;
    let mut writer = tokio::io::BufWriter::new(out_file);
    // 流式写入：条目逐个序列化写入，计数/汇总字段放在 files 之后（JSON 字段顺序无语义差异）。
    writer
        .write_all(br#"{"scriptVersion":"1.1.6","scriptAuthor":"Gymedia","files":["#)
        .await
        .map_err(|e| AppError::internal(format!("写入导出文件失败：{e}")))?;
    let mut first_entry = true;

    let mut stack: Vec<(String, String)> = vec![(job.target_dir_id.clone(), String::new())];
    let mut dirs_done: i64 = 0;
    let mut discovered: i64 = 0;
    let mut discovered_bytes: i64 = 0;
    let mut success: i64 = 0;
    let mut skip: i64 = 0;
    let mut out_size: i64 = 0;
    let mut skipped_samples: Vec<Value> = Vec::new();
    let mut missing: Vec<ExportFile> = Vec::new();

    while let Some((dir_id, prefix)) = stack.pop() {
        if ctrl.should_cancel() {
            drop(writer);
            set_job_state(&state.pool, job_id, "canceled", "已取消", true).await?;
            return Ok(());
        }
        let children = state
            .guangya
            .list_all(&dir_id)
            .await
            .map_err(|e| AppError::upstream(format!("读取目录失败：{e}")))?;
        for child in children {
            let rel = if prefix.is_empty() {
                child.file_name.clone()
            } else {
                format!("{prefix}/{}", child.file_name)
            };
            if child.is_dir {
                stack.push((child.file_id.clone(), rel));
            } else {
                let parent_id = if child.parent_id.is_empty() {
                    dir_id.clone()
                } else {
                    child.parent_id.clone()
                };
                let gcid_raw = child.gcid.trim().to_ascii_uppercase();
                let gcid = if is_gcid40(&gcid_raw) { gcid_raw } else { String::new() };
                let f = ExportFile {
                    file_id: child.file_id.clone(),
                    parent_id,
                    rel_path: rel,
                    size: child.file_size,
                    gcid,
                };
                discovered += 1;
                discovered_bytes += f.size;
                if !f.gcid.is_empty() {
                    let gcid = f.gcid.clone();
                    let entry = make_entry(&f, &gcid);
                    write_export_entry(&mut writer, &mut first_entry, &entry).await?;
                    success += 1;
                    out_size += f.size;
                } else {
                    missing.push(f);
                }
            }
        }
        dirs_done += 1;
        if dirs_done % 5 == 0 {
            let msg = format!("正在列举目录：已发现 {discovered} 个文件");
            sqlx::query(
                "UPDATE miaochuan_jobs SET total_files = $1, total_bytes = $2, message = $3, updated_at = now() WHERE id = $4",
            )
            .bind(discovered)
            .bind(discovered_bytes)
            .bind(&msg)
            .bind(job_id)
            .execute(&state.pool)
            .await?;
        }
    }

    sqlx::query(
        "UPDATE miaochuan_jobs SET total_files = $1, total_bytes = $2, processed = 0, success_count = 0, skip_count = 0, fail_count = 0, message = '正在整理光鸭格式 JSON…', updated_at = now() WHERE id = $3",
    )
    .bind(discovered)
    .bind(discovered_bytes)
    .bind(job_id)
    .execute(&state.pool)
    .await?;

    // 极少数列表缺少 gcid 的文件回退详情接口补齐（仅这些少量条目驻留内存）
    for chunk in missing.chunks(4) {
        if ctrl.should_cancel() {
            drop(writer);
            set_job_state(&state.pool, job_id, "canceled", "已取消", true).await?;
            return Ok(());
        }
        let futs = chunk.iter().map(|f| {
            let gy = state.guangya.clone();
            let fid = f.file_id.clone();
            let row = f.clone();
            async move {
                let res = gy
                    .post_api(API_FILE_DETAIL, json!({ "fileId": fid }))
                    .await;
                (row, res)
            }
        });
        let results = join_all(futs).await;
        for (f, res) in results {
            let gcid_opt = match res {
                Ok(val) => {
                    let raw = v_str(&val["data"]["fileInfo"]["gcid"]).to_ascii_uppercase();
                    if is_gcid40(&raw) {
                        Some(raw)
                    } else {
                        None
                    }
                }
                Err(_) => None,
            };
            match gcid_opt {
                Some(gcid) => {
                    let entry = make_entry(&f, &gcid);
                    write_export_entry(&mut writer, &mut first_entry, &entry).await?;
                    success += 1;
                    out_size += f.size;
                }
                None => {
                    skip += 1;
                    if skipped_samples.len() < 50 {
                        skipped_samples.push(json!({
                            "path": entry_path(&f.rel_path),
                            "size": f.size,
                            "error": "无法获取 GCID"
                        }));
                    }
                }
            }
        }
        let processed = success + skip;
        sqlx::query(
            "UPDATE miaochuan_jobs SET processed = $1, success_count = $2, skip_count = $3, updated_at = now() WHERE id = $4",
        )
        .bind(processed)
        .bind(success)
        .bind(skip)
        .bind(job_id)
        .execute(&state.pool)
        .await?;
    }
    if missing.is_empty() {
        let _ = sqlx::query(
            "UPDATE miaochuan_jobs SET processed = $1, success_count = $2, skip_count = $3, updated_at = now() WHERE id = $4",
        )
        .bind(success)
        .bind(success)
        .bind(0i64)
        .bind(job_id)
        .execute(&state.pool)
        .await;
    }

    let formatted = format_size(out_size);
    let footer = format!(
        r#"],"totalFilesCount":{success},"totalSize":{out_size},"formattedTotalSize":{},"sourceTag":"guangya"}}"#,
        serde_json::to_string(&formatted)?
    );
    writer
        .write_all(footer.as_bytes())
        .await
        .map_err(|e| AppError::internal(format!("写入导出文件失败：{e}")))?;
    writer
        .flush()
        .await
        .map_err(|e| AppError::internal(format!("写入导出文件失败：{e}")))?;
    drop(writer);
    tokio::fs::rename(&tmp_path, &file_path)
        .await
        .map_err(|e| AppError::internal(format!("保存导出文件失败：{e}")))?;
    tmp_guard.disarm();

    let suggested = format!(
        "{}_秒传.json",
        if dir_name.is_empty() { "光鸭目录".to_string() } else { dir_name.clone() }
    );
    let result = json!({
        "format": "guangya",
        "totalFiles": success,
        "totalBytes": out_size,
        "formattedTotalSize": formatted,
        "skipped": skip,
        "skippedSamples": skipped_samples,
        "downloadReady": true,
        "suggestedFileName": suggested,
    });
    let msg = format!("导出完成：{} 个文件，{}", success, format_size(out_size));
    sqlx::query(
        "UPDATE miaochuan_jobs SET status = 'completed', processed = $1, success_count = $2, skip_count = $3, result = $4, message = $5, finished_at = now(), updated_at = now() WHERE id = $6",
    )
    .bind(success + skip)
    .bind(success)
    .bind(skip)
    .bind(&result)
    .bind(&msg)
    .bind(job_id)
    .execute(&state.pool)
    .await?;
    crate::bus::log_activity(
        state,
        "info",
        "miaochuan",
        &format!("提取秒传 JSON 任务 #{job_id}：{msg}"),
        Some(json!({ "jobId": job_id })),
    )
    .await;
    Ok(())
}

// ---------- Unit tests ----------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base62_decode_matches_123fastlink_alphabet() {
        assert_eq!(
            base62_to_md5("CWzuPUEKnzoaIaafriFhC").as_deref(),
            Some("14a38385fa7dd856237b274fd995c2a8")
        );
        // 前导零导致的短字符串也能还原为 32 位 hex
        assert_eq!(
            base62_to_md5("1").as_deref(),
            Some("00000000000000000000000000000001")
        );
        assert!(base62_to_md5("!!").is_none());
        assert!(base62_to_md5("zzzzzzzzzzzzzzzzzzzzzzz").is_none());
    }

    #[test]
    fn parse_hex_base64_and_base62_md5() {
        let hex = "df26d5234b7b6f9d6a4c4e8d0c7b1a20";
        assert_eq!(decode_md5(hex, false).unwrap(), hex);
        let b64 = base64::engine::general_purpose::STANDARD.encode(hex::decode(hex).unwrap());
        assert_eq!(decode_md5(&b64, false).unwrap(), hex);
        let b62 = "CWzuPUEKnzoaIaafriFhC";
        assert_eq!(decode_md5(b62, true).unwrap(), "14a38385fa7dd856237b274fd995c2a8");
        assert!(decode_md5("abc", false).is_err());
    }

    fn write_temp_pack(content: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "gymedia-mc-test-{}.json",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&path, content.as_bytes()).unwrap();
        path
    }

    fn collect_entries_for_test(content: &str) -> (PackMeta, Vec<CleanEntry>, usize) {
        let path = write_temp_pack(content);
        let result = (|| -> AppResult<(PackMeta, Vec<CleanEntry>, usize)> {
            let meta = read_pack_meta(&path)?;
            let strip = determine_strip_prefix(&path, &meta)?;
            let mut norm = Normalizer::new(&meta, strip);
            let mut entries = Vec::new();
            let mut idx = 0usize;
            walk_entries_only::<RawEntry, _>(&path, |raw| {
                entries.push(norm.normalize(idx, raw));
                idx += 1;
                Ok(())
            })?;
            Ok((meta, entries, norm.dirs.len()))
        })();
        let _ = std::fs::remove_file(&path);
        result.unwrap()
    }

    #[test]
    fn parse_pack_strips_common_path_and_skips_duplicates() {
        let raw = r#"{
          "usesBase62EtagsInExport": true,
          "commonPath": "测试包/",
          "files": [
            {"path": "测试包/剧集 (2024)/Season 1/S01E01.mkv", "size": "1024", "etag": "CWzuPUEKnzoaIaafriFhC"},
            {"path": "测试包/剧集 (2024)/Season 1/S01E01.mkv", "size": 1024, "etag": "CWzuPUEKnzoaIaafriFhC"},
            {"path": "测试包/剧集 (2024)/Season 1/S01E02.mkv", "size": 2048, "etag": "not-a-hash"}
          ]
        }"#;
        let (meta, entries, dirs) = collect_entries_for_test(raw);
        assert!(meta.uses_base62);
        assert_eq!(meta.common_path, "测试包");
        let valid: Vec<&CleanEntry> = entries.iter().filter(|e| e.skipped.is_none()).collect();
        assert_eq!(valid.len(), 1);
        assert_eq!(entries.len() - valid.len(), 2);
        assert_eq!(entries[0].rel_path, "剧集 (2024)/Season 1/S01E01.mkv");
        assert_eq!(entries[0].dir_path, "剧集 (2024)/Season 1");
        assert_eq!(entries[0].md5, "14a38385fa7dd856237b274fd995c2a8");
        assert!(entries[1].skipped.as_deref().unwrap().contains("重复路径"));
        assert!(entries[2].skipped.as_deref().unwrap().contains("无效"));
        assert_eq!(valid.iter().map(|e| e.size).sum::<i64>(), 1024);
        assert_eq!(dirs, 1);
    }

    #[test]
    fn parse_pack_rejects_traversal() {
        let raw = r#"{"files":[{"path":"../evil/a.mkv","size":1,"etag":"14a38385fa7dd856237b274fd995c2a8"}]}"#;
        let (_meta, entries, _dirs) = collect_entries_for_test(raw);
        assert!(entries[0].skipped.is_some());
        assert!(entries[0].skipped.as_deref().unwrap().contains(".."));
    }

    #[test]
    fn streaming_parse_is_key_order_independent() {
        // files 数组先于 commonPath / usesBase62EtagsInExport 出现时，两遍流式解析也要正确处理
        let raw = r#"{
          "files": [
            {"path": "包/剧/S01E01.mkv", "size": "10", "etag": "CWzuPUEKnzoaIaafriFhC"},
            {"path": "包/剧/S01E02.mkv", "size": 20, "etag": "df26d5234b7b6f9d6a4c4e8d0c7b1a20"}
          ],
          "usesBase62EtagsInExport": "true",
          "commonPath": "包/"
        }"#;
        let (meta, entries, dirs) = collect_entries_for_test(raw);
        assert!(meta.uses_base62);
        assert_eq!(meta.file_count, 2);
        assert_eq!(entries[0].rel_path, "剧/S01E01.mkv");
        assert_eq!(entries[0].md5, "14a38385fa7dd856237b274fd995c2a8");
        assert_eq!(entries[1].md5, "df26d5234b7b6f9d6a4c4e8d0c7b1a20");
        assert!(entries.iter().all(|e| e.skipped.is_none()));
        assert_eq!(dirs, 1);
    }

    #[test]
    fn preview_and_sample_streaming_agree() {
        let mut files = Vec::new();
        for i in 0..50 {
            files.push(format!(
                r#"{{"path":"剧/S01E{:02}.mkv","size":{},"etag":"{:032x}"}}"#,
                i,
                100 + i,
                i + 1
            ));
        }
        files.push(
            r#"{"path":"../bad.mkv","size":1,"etag":"0123456789abcdef0123456789abcdef"}"#
                .to_string(),
        );
        let raw = format!(r#"{{"usesBase62EtagsInExport":false,"files":[{}]}}"#, files.join(","));
        let path = write_temp_pack(&raw);
        let preview = preview_file(&path).unwrap();
        assert_eq!(preview.valid_count, 50);
        assert_eq!(preview.skip_count, 1);
        assert_eq!(preview.total_files, 51);
        assert_eq!(preview.dirs, 1);
        assert_eq!(preview.skipped_samples.len(), 1);
        let sample = parse_for_sample(&path, 10).unwrap();
        assert_eq!(sample.valid_count, 50);
        assert_eq!(sample.items.len(), 10);
        assert!(sample
            .items
            .iter()
            .all(|e| e.skipped.is_none() && e.rel_path.starts_with("剧/")));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn parse_rejects_empty_files_and_missing_array() {
        let path = write_temp_pack(r#"{"files":[]}"#);
        assert!(read_pack_meta(&path).unwrap_err().to_string().contains("为空"));
        let _ = std::fs::remove_file(&path);
        let path = write_temp_pack(r#"{"foo":1}"#);
        assert!(read_pack_meta(&path).unwrap_err().to_string().contains("files"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn fastlink_wrapper_expands_to_standard_json_pack() {
        use flate2::write::DeflateEncoder;
        use flate2::Compression;
        let inner = r#"{"commonPath":"","files":[
            {"path":"/动漫/剧集/第1集.mkv","size":123,"gcid":"3F4494A751021B8570BB706185E4A407AACEC485"},
            {"path":"/动漫/剧集/第2集.mkv","size":456,"gcid":"49FCD3EF47C956B0D2BE5931760B48EAE713D0D9"}
        ]}"#;
        let payload = format!("动漫_等2个项_2个文件_10.00G_test.gyfast.json\n{inner}");
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(payload.as_bytes()).unwrap();
        let compressed = encoder.finish().unwrap();
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&compressed);
        let wrapper = json!({
            "format": "guangya-fastlink",
            "fileName": "动漫_等2个项_2个文件_10.00G_test.gyfast.json",
            "fileCount": 2,
            "totalBytes": 579,
            "link": format!("GYFLCPV2$d{b64}")
        })
        .to_string();
        let wrapper_path = write_temp_pack(&wrapper);
        let expanded = expand_fastlink_if_needed(&wrapper_path)
            .unwrap()
            .expect("fastlink wrapper should expand");
        let pv = preview_file(&expanded).unwrap();
        assert_eq!(pv.valid_count, 2);
        assert_eq!(pv.gcid_count, 2);
        assert_eq!(pv.total_bytes, 579);
        assert_eq!(pv.skip_count, 0);
        let sample = parse_for_sample(&expanded, 10).unwrap();
        assert_eq!(sample.items.len(), 2);
        assert_eq!(sample.items[0].rel_path, "动漫/剧集/第1集.mkv");
        assert_eq!(sample.items[0].gcid, "3F4494A751021B8570BB706185E4A407AACEC485");

        let normal_path = write_temp_pack(r#"{"files":[]}"#);
        assert!(expand_fastlink_if_needed(&normal_path).unwrap().is_none());
        let bad_path = write_temp_pack(
            r#"{"format":"guangya-fastlink","link":"GYFLCPV2$d!!!not-base64!!!"}"#,
        );
        assert!(expand_fastlink_if_needed(&bad_path).is_err());

        let _ = std::fs::remove_file(&wrapper_path);
        let _ = std::fs::remove_file(&expanded);
        let _ = std::fs::remove_file(&normal_path);
        let _ = std::fs::remove_file(&bad_path);
    }

    #[test]
    fn pending_upload_cache_stores_and_consumes_once() {
        let path = write_temp_pack(r#"{"files":[{"path":"/a.mkv","size":1,"gcid":"3F4494A751021B8570BB706185E4A407AACEC485"}]}"#);
        let id = stash_pending_upload(path.clone());
        assert!(path.exists());
        let taken = take_pending_upload(&id).expect("cached upload should be returned once");
        assert_eq!(taken, path);
        assert!(take_pending_upload(&id).is_none());
        let _ = std::fs::remove_file(&taken);
    }

    #[test]
    fn parse_native_guangya_json_with_gcid_and_source_ids() {
        let raw = r#"{
          "scriptVersion": "1.1.4",
          "scriptAuthor": "sumuve",
          "totalFilesCount": 2,
          "totalSize": 300,
          "formattedTotalSize": "300 B",
          "sourceTag": "guangya",
          "files": [
            {"size":"100","path":"/演唱会/国产/2024/标题 (2024) {tmdb-1}/a.mkv","gcid":"3f4494a751021b8570bb706185e4a407aacec485","fileId":"1970880288072986662","cid":"","parentId":"1970968895571955796","downloadUrl":"","sourceGuangya":true},
            {"size":"200","path":"/演唱会/国产/2024/标题 (2024) {tmdb-1}/b.mkv","gcid":"49FCD3EF47C956B0D2BE5931760B48EAE713D0D9","fileId":"1970885390456406063","cid":"","parentId":"1970968895571955796","downloadUrl":"","sourceGuangya":true}
          ]
        }"#;
        let (meta, entries, dirs) = collect_entries_for_test(raw);
        assert_eq!(meta.source_tag, "guangya");
        assert_eq!(meta.file_count, 2);
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|e| e.skipped.is_none()));
        assert_eq!(entries[0].md5, "");
        assert_eq!(entries[0].gcid, "3F4494A751021B8570BB706185E4A407AACEC485");
        assert_eq!(entries[0].source_file_id, "1970880288072986662");
        assert_eq!(entries[0].source_parent_id, "1970968895571955796");
        assert_eq!(entries[0].rel_path, "演唱会/国产/2024/标题 (2024) {tmdb-1}/a.mkv");
        assert_eq!(entries[0].dir_path, "演唱会/国产/2024/标题 (2024) {tmdb-1}");
        assert_eq!(dirs, 1);

        let path = write_temp_pack(raw);
        let pv = preview_file(&path).unwrap();
        assert_eq!(pv.valid_count, 2);
        assert_eq!(pv.gcid_count, 2);
        assert_eq!(pv.copy_eligible_count, 2);
        assert_eq!(pv.total_bytes, 300);
        let sample = parse_for_sample(&path, 10).unwrap();
        assert_eq!(sample.items.len(), 2);
        assert!(sample.items.iter().all(|e| e.source_parent_id == "1970968895571955796"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn native_without_source_flags_is_not_copy_eligible() {
        let raw = r#"{"files":[
          {"size":10,"path":"A/b.mkv","gcid":"3F4494A751021B8570BB706185E4A407AACEC485","fileId":"1970880288072986662","parentId":"1970968895571955796"}
        ]}"#;
        let (meta, entries, _) = collect_entries_for_test(raw);
        assert!(meta.source_tag.is_empty());
        assert!(entries[0].skipped.is_none());
        assert_eq!(entries[0].gcid, "3F4494A751021B8570BB706185E4A407AACEC485");
        assert_eq!(entries[0].source_file_id, "");
        assert_eq!(entries[0].source_parent_id, "");
    }

    fn copy_row(id: i64, rel: &str, file_id: &str, parent_id: &str) -> CopyCandidateRow {
        CopyCandidateRow {
            id,
            rel_path: rel.to_string(),
            source_file_id: file_id.to_string(),
            source_parent_id: parent_id.to_string(),
        }
    }

    #[test]
    fn build_copy_jobs_groups_by_target_parent_and_merges_descendants() {
        let rows = vec![
            copy_row(1, "剧/Title/season.nfo", "f1", "pTitle"),
            copy_row(2, "剧/Title/Season 1/ep.mkv", "f2", "pSeason"),
            copy_row(3, "演唱会/国产/2024/TitleA/a.mkv", "f3", "pA"),
            copy_row(4, "演唱会/国产/2024/TitleB/b.mkv", "f4", "pB"),
            copy_row(5, "rootfile.mkv", "fRoot", "pRoot"),
        ];
        let plan = build_copy_jobs(rows);
        assert!(plan.fallback_ids.is_empty());
        // 3 个目标父目录：剧 / 演唱会/国产/2024 / 根目录
        assert_eq!(plan.jobs.len(), 3);
        let root_job = plan.jobs.iter().find(|j| j.target_parent.is_empty()).unwrap();
        assert_eq!(root_job.src_ids, vec!["fRoot".to_string()]);
        assert_eq!(root_job.row_ids, vec![5]);
        let show = plan.jobs.iter().find(|j| j.target_parent == "剧").unwrap();
        assert_eq!(show.src_ids, vec!["pTitle".to_string()]);
        assert_eq!(show.row_ids, vec![1, 2]);
        let concert = plan
            .jobs
            .iter()
            .find(|j| j.target_parent == "演唱会/国产/2024")
            .unwrap();
        assert_eq!(concert.src_ids, vec!["pA".to_string(), "pB".to_string()]);
        assert_eq!(concert.row_ids, vec![3, 4]);
    }

    #[test]
    fn build_copy_jobs_conflicts_fallback_and_batch_limit() {
        let rows = vec![
            // 两个不同源文件夹映射到同一目标路径 → 都回退
            copy_row(1, "A/Title/x.mkv", "f1", "p1"),
            copy_row(2, "A/Title/y.mkv", "f2", "p2"),
            // 同一源目录映射到不同路径 → 回退
            copy_row(3, "B/Title1/z.mkv", "f3", "p3"),
            copy_row(4, "C/Title2/w.mkv", "f4", "p3"),
            // 同一源目录下的普通多条（同目标）
            copy_row(5, "D/Title/a.mkv", "f5", "p5"),
            copy_row(6, "D/Title/b.mkv", "f6", "p5"),
        ];
        let plan = build_copy_jobs(rows);
        let mut fb = plan.fallback_ids.clone();
        fb.sort();
        assert_eq!(fb, vec![1, 2, 3, 4]);
        assert_eq!(plan.jobs.len(), 1);
        assert_eq!(plan.jobs[0].target_parent, "D");
        assert_eq!(plan.jobs[0].src_ids, vec!["p5".to_string()]);
        assert_eq!(plan.jobs[0].row_ids, vec![5, 6]);

        // 250 个不同源文件夹同目标父目录 → 拆成 200 + 50 两批
        let many: Vec<CopyCandidateRow> = (0..250)
            .map(|i| copy_row(i as i64, &format!("T/T{i}/f.mkv"), &format!("f{i}"), &format!("p{i}")))
            .collect();
        let plan2 = build_copy_jobs(many);
        assert_eq!(plan2.jobs.len(), 2);
        assert_eq!(plan2.jobs[0].src_ids.len(), COPY_BATCH_MAX);
        assert_eq!(plan2.jobs[1].src_ids.len(), 50);
    }

    #[test]
    fn copy_job_existing_target_names_fall_back_to_file_stage() {
        let rows = vec![
            copy_row(1, "演唱会/欧美/2023/TitleA/a.mkv", "f1", "pA"),
            copy_row(2, "演唱会/欧美/2023/TitleB/b.mkv", "f2", "pB"),
            copy_row(3, "root.mkv", "fRoot", "pRoot"),
        ];
        let plan = build_copy_jobs(rows);
        let job = plan
            .jobs
            .iter()
            .find(|j| j.target_parent == "演唱会/欧美/2023")
            .unwrap()
            .clone();
        assert_eq!(job.target_names, vec!["TitleA".to_string(), "TitleB".to_string()]);
        assert_eq!(job.unit_rows, vec![vec![1], vec![2]]);

        // 目标父目录已有 TitleA 文件夹 → 仅 TitleA 回退逐文件处理，TitleB 仍整夹复制
        let mut names = DirNames::default();
        names.dirs.insert("TitleA".to_string());
        let (kept, fb) = split_copy_job_existing(job, &names);
        let kept = kept.unwrap();
        assert_eq!(fb, vec![1]);
        assert_eq!(kept.src_ids, vec!["pB".to_string()]);
        assert_eq!(kept.target_names, vec!["TitleB".to_string()]);
        assert_eq!(kept.row_ids, vec![2]);

        // 全部同名存在 → 整个任务不再复制，全部回退逐文件阶段
        let mut names2 = DirNames::default();
        names2.dirs.insert("TitleA".to_string());
        names2.files.insert("TitleB".to_string());
        let plan2 = build_copy_jobs(vec![
            copy_row(1, "演唱/2023/TitleA/a.mkv", "f1", "pA"),
            copy_row(2, "演唱/2023/TitleB/b.mkv", "f2", "pB"),
        ]);
        let (kept2, mut fb2) = split_copy_job_existing(plan2.jobs[0].clone(), &names2);
        assert!(kept2.is_none());
        fb2.sort();
        assert_eq!(fb2, vec![1, 2]);

        // 根目录单文件已有同名文件 → 回退
        let root_job = plan
            .jobs
            .iter()
            .find(|j| j.target_parent.is_empty())
            .unwrap()
            .clone();
        let mut root_names = DirNames::default();
        root_names.files.insert("root.mkv".to_string());
        let (kept3, fb3) = split_copy_job_existing(root_job, &root_names);
        assert!(kept3.is_none());
        assert_eq!(fb3, vec![3]);
    }

    #[test]
    fn counters_count_existing_skips_separately() {
        let mut c = Counters::default();
        c.record("ok");
        c.record("miss");
        c.record("skipped");
        c.record("forbidden");
        c.record("failed");
        assert_eq!(c.processed, 5);
        assert_eq!(c.success, 1);
        assert_eq!(c.miss, 1);
        assert_eq!(c.skip, 2);
        assert_eq!(c.fail, 1);
    }

    #[test]
    fn rate_limit_error_text_recognizes_http_429_and_business_codes() {
        assert!(is_rate_limited_error_text("光鸭接口 x 失败: HTTP 429 Too Many Requests"));
        assert!(is_rate_limited_error_text("光鸭接口 x 失败: 操作过于频繁，请稍后重试"));
        assert!(is_rate_limited_error_text("upstream code=127"));
        assert!(!is_rate_limited_error_text("读取目录列表失败：文件不存在（code=146）"));
        assert!(!is_rate_limited_error_text("connection reset by peer"));
    }

    #[test]
    fn format_size_is_human_readable() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.50 KB");
        assert_eq!(format_size(142_214_693_846_458), "129.34 TB");
    }
}
