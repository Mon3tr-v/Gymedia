pub mod mover;
pub mod works;

use std::collections::{HashMap, HashSet};

use chrono::{Datelike, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::bus::{log_activity, publish};
use crate::error::{AppError, AppResult};
use crate::guangya::CloudFile;
use crate::media::classify::{self, ClassificationSettings, ClassifyInput};
use crate::media::naming::{self, NameContext, Scope};
use crate::media::parser::{self, ParsedMedia};
use crate::media::probe::{self, MediaProbe};
use crate::media::subtitle::{self, CompanionRole};
use crate::media::{is_sample_name, is_video_ext};
use crate::models::{MediaFileRow, TaskRow, WorkItemRow};
use crate::settings::{self, Directories, FlowDir, NamingSettings, ScanSettings};
use crate::state::AppState;
use crate::tmdb::{self, TmdbClient, TvDetail};
use works::{SyncSummary, TmdbSyncCtx, WorkMetaInput};

pub struct ScanContext {
    pub tmdb: TmdbClient,
    pub naming: NamingSettings,
    pub scan: ScanSettings,
    pub dirs: Directories,
    pub classification: ClassificationSettings,
    pub min_score: f64,
    pub today: NaiveDate,
    pub region: String,
    /// 目录查找缓存：扫描使用独立实例；重匹配任务复用 AppState 进程级共享实例
    pub dir_cache: std::sync::Arc<mover::DirCache>,
    /// 本次扫描移出文件后可能变空的源目录 id（扫描结束按需清理）
    touched_dirs: std::sync::Mutex<HashSet<String>>,
}

impl ScanContext {
    pub async fn load(state: &AppState) -> AppResult<Self> {
        let s = settings::load_settings(&state.pool, &state.crypto_keys).await?;
        let tmdb = TmdbClient::new(&s.tmdb)?;
        let min_score = s.scan.min_match_score.clamp(0.0, 1.0);
        let region = s.tmdb.region.clone();
        Ok(Self {
            tmdb,
            naming: s.naming,
            scan: s.scan,
            dirs: s.directories,
            classification: s.classification,
            min_score,
            today: Utc::now().date_naive(),
            region,
            dir_cache: std::sync::Arc::new(mover::DirCache::new()),
            touched_dirs: std::sync::Mutex::new(HashSet::new()),
        })
    }

    fn touch_dir(&self, dir_id: &str) {
        if dir_id.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.touched_dirs.lock() {
            guard.insert(dir_id.to_string());
        }
    }

    fn take_touched_dirs(&self) -> HashSet<String> {
        match self.touched_dirs.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(_) => HashSet::new(),
        }
    }
}

fn keyword_tokens(items: &[tmdb::KeywordItem]) -> Vec<String> {
    let mut out = Vec::with_capacity(items.len() * 2);
    for k in items {
        let name = k.name.trim().to_lowercase();
        if !name.is_empty() {
            out.push(name);
        }
        out.push(k.id.to_string());
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub tmdb_type: String,
    pub tmdb_id: i64,
    pub title: String,
    pub original_title: String,
    pub year: Option<i32>,
    pub overview: Option<String>,
    pub poster_path: Option<String>,
    pub score: f64,
    /// TMDB 热度，仅用于同分候选的消歧
    #[serde(default)]
    pub popularity: Option<f64>,
}

enum MatchDecision {
    Matched(i64),
    Failed { reason: String },
}

fn norm_title(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn levenshtein(a: &[char], b: &[char]) -> usize {
    let n = a.len();
    let m = b.len();
    if n == 0 {
        return m;
    }
    if m == 0 {
        return n;
    }
    let mut prev: Vec<usize> = (0..=m).collect();
    let mut cur: Vec<usize> = vec![0; m + 1];
    for i in 1..=n {
        cur[0] = i;
        for j in 1..=m {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[m]
}

fn title_similarity(a: &str, b: &str) -> f64 {
    let na = norm_title(a);
    let nb = norm_title(b);
    if na.is_empty() || nb.is_empty() {
        return 0.0;
    }
    if na == nb {
        return 1.0;
    }
    let ca: Vec<char> = na.chars().collect();
    let cb: Vec<char> = nb.chars().collect();
    if na.contains(&nb) || nb.contains(&na) {
        let short = ca.len().min(cb.len()) as f64;
        let long = ca.len().max(cb.len()) as f64;
        return 0.80 + 0.15 * (short / long);
    }
    let dist = levenshtein(&ca, &cb) as f64;
    let maxlen = ca.len().max(cb.len()) as f64;
    (1.0 - dist / maxlen).max(0.0)
}

fn score_title(queries: &[String], cand_title: &str, cand_orig: &str) -> f64 {
    let mut best = 0.0_f64;
    for q in queries {
        best = best
            .max(title_similarity(q, cand_title))
            .max(title_similarity(q, cand_orig));
    }
    best
}

/// 候选标题相似度：主标题 / 原名 + TMDB 别名与多语言译名。
/// 解决文件名使用英文标题、而 TMDB 在 zh-CN 下只返回本地化标题与原名时的 0 分问题
/// （例如 GIRLS BAND CRY → 少女乐队的呐喊 / ガールズバンドクライ）。
fn score_candidate_title(
    queries: &[String],
    cand_title: &str,
    cand_orig: &str,
    aliases: &[String],
) -> f64 {
    let mut best = score_title(queries, cand_title, cand_orig);
    for q in queries {
        for a in aliases {
            best = best.max(title_similarity(q, a));
        }
    }
    best
}

/// 初始最高分低于该值时，才补查候选的 TMDB 别名/多语言译名重新打分（避免正常匹配时多发详情请求）。
const ALIAS_ENRICH_BELOW: f64 = 0.9;

/// 对低置信度候选批量补查 TMDB 别名/译名并重算分数（别名结果有进程内缓存）。
async fn enrich_candidates_with_aliases(
    tmdb: &TmdbClient,
    kind: &str,
    parsed: &ParsedMedia,
    out: &mut [Candidate],
) {
    if out.is_empty() {
        return;
    }
    let best = out.iter().map(|c| c.score).fold(0.0_f64, f64::max);
    if best >= ALIAS_ENRICH_BELOW {
        return;
    }
    let aliases: Vec<Vec<String>> = futures::future::join_all(out.iter().map(|c| {
        let id = c.tmdb_id;
        async move {
            let res = if kind == "tv" {
                tmdb.tv_match_titles(id).await
            } else {
                tmdb.movie_match_titles(id).await
            };
            res.unwrap_or_default()
        }
    }))
    .await;
    for (c, alias) in out.iter_mut().zip(aliases) {
        if alias.is_empty() {
            continue;
        }
        let raw = score_candidate_title(&parsed.title_queries, &c.title, &c.original_title, &alias);
        c.score = adjust_year(raw, parsed.year, c.year);
    }
}

fn adjust_year(score: f64, parsed_year: Option<i32>, cand_year: Option<i32>) -> f64 {
    let s = match (parsed_year, cand_year) {
        (Some(p), Some(c)) => {
            let d = (p - c).abs();
            if d == 0 {
                score
            } else if d == 1 {
                score - 0.08
            } else {
                score - 0.35
            }
        }
        (Some(_), None) => score - 0.05,
        _ => score,
    };
    (s.clamp(0.0, 1.0) * 1000.0).round() / 1000.0
}

async fn search_movie_candidates(tmdb: &TmdbClient, parsed: &ParsedMedia) -> AppResult<Vec<Candidate>> {
    let mut out: Vec<Candidate> = Vec::new();
    for q in &parsed.title_queries {
        let mut results = tmdb.search_movie(q, parsed.year).await?;
        if results.is_empty() {
            results = tmdb.search_movie(q, None).await?;
        }
        if results.is_empty() {
            continue;
        }
        for r in results.into_iter().take(12) {
            if out.iter().any(|c| c.tmdb_id == r.id) {
                continue;
            }
            let cy = tmdb::parse_date(&r.release_date).map(|d| d.year());
            let s = adjust_year(
                score_title(&parsed.title_queries, &r.title, &r.original_title),
                parsed.year,
                cy,
            );
            out.push(Candidate {
                tmdb_type: "movie".into(),
                tmdb_id: r.id,
                title: r.title,
                original_title: r.original_title,
                year: cy,
                overview: r.overview,
                poster_path: r.poster_path,
                score: s,
                popularity: r.popularity,
            });
        }
    }
    enrich_candidates_with_aliases(tmdb, "movie", parsed, &mut out).await;
    out.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    out.truncate(8);
    Ok(out)
}

async fn search_tv_candidates(tmdb: &TmdbClient, parsed: &ParsedMedia) -> AppResult<Vec<Candidate>> {
    let mut out: Vec<Candidate> = Vec::new();
    for q in &parsed.title_queries {
        let mut results = tmdb.search_tv(q, parsed.year).await?;
        if results.is_empty() {
            results = tmdb.search_tv(q, None).await?;
        }
        if results.is_empty() {
            continue;
        }
        for r in results.into_iter().take(12) {
            if out.iter().any(|c| c.tmdb_id == r.id) {
                continue;
            }
            let cy = tmdb::parse_date(&r.first_air_date).map(|d| d.year());
            let s = adjust_year(
                score_title(&parsed.title_queries, &r.name, &r.original_name),
                parsed.year,
                cy,
            );
            out.push(Candidate {
                tmdb_type: "tv".into(),
                tmdb_id: r.id,
                title: r.name,
                original_title: r.original_name,
                year: cy,
                overview: r.overview,
                poster_path: r.poster_path,
                score: s,
                popularity: r.popularity,
            });
        }
    }
    enrich_candidates_with_aliases(tmdb, "tv", parsed, &mut out).await;
    out.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    out.truncate(8);
    Ok(out)
}

/// Interactive TMDB search used by the re-match dialog (keyword or filename text → candidates).
pub async fn search_tmdb(
    state: &AppState,
    kind: &str,
    query: &str,
    year: Option<i32>,
) -> AppResult<Vec<Candidate>> {
    let q = query.trim();
    if q.is_empty() {
        return Err(AppError::bad("请输入要搜索的片名或文件名关键词"));
    }
    let st = settings::load_settings(&state.pool, &state.crypto_keys).await?;
    let tmdb = TmdbClient::new(&st.tmdb)?;
    let parsed = ParsedMedia {
        raw: q.to_string(),
        title: q.to_string(),
        title_queries: vec![q.to_string()],
        year,
        kind_hint: kind.to_string(),
        ..Default::default()
    };
    if kind == "tv" {
        search_tv_candidates(&tmdb, &parsed).await
    } else {
        search_movie_candidates(&tmdb, &parsed).await
    }
}

fn decide(cands: &[Candidate], min_score: f64) -> MatchDecision {
    let Some(best) = cands.first() else {
        return MatchDecision::Failed {
            reason: "TMDB 搜索无结果".into(),
        };
    };
    if best.score < min_score {
        return MatchDecision::Failed {
            reason: format!(
                "匹配度过低（最高 {:.2} < 阈值 {:.2}）：{}",
                best.score, min_score, best.title
            ),
        };
    }
    if let Some(second) = cands.get(1) {
        if second.tmdb_id != best.tmdb_id && second.score >= min_score && second.score >= best.score - 0.03 {
            // 同分/近似分候选（常见于动画与真人版共用原名）：若热度差距悬殊，取明显更热门的一方
            if let (Some(p1), Some(p2)) = (best.popularity, second.popularity) {
                if p1 >= p2 * 1.5 + 1.0 {
                    return MatchDecision::Matched(best.tmdb_id);
                }
                if p2 >= p1 * 1.5 + 1.0 {
                    return MatchDecision::Matched(second.tmdb_id);
                }
            }
            return MatchDecision::Failed {
                reason: format!("存在多个相近候选：{} 与 {}", best.title, second.title),
            };
        }
    }
    MatchDecision::Matched(best.tmdb_id)
}

// ---------- Inbox discovery ----------

struct InboxSnapshot {
    videos: Vec<CloudFile>,
    files_by_parent: HashMap<String, Vec<CloudFile>>,
    dirs_by_parent: HashMap<String, Vec<CloudFile>>,
    rel_by_parent: HashMap<String, String>,
    dir_parent: HashMap<String, String>,
}

fn dir_skipped(name: &str, patterns: &[String]) -> bool {
    let lname = name.trim().to_lowercase();
    patterns.iter().any(|p| {
        let p = p.trim().to_lowercase();
        if p.is_empty() {
            return false;
        }
        if let Some(prefix) = p.strip_suffix('*') {
            lname.starts_with(prefix)
        } else {
            lname == p
        }
    })
}

async fn discover_inbox(
    state: &AppState,
    dirs: &Directories,
    scan: &ScanSettings,
) -> AppResult<InboxSnapshot> {
    let inbox = dirs.require_flow(FlowDir::Inbox)?;
    let mut snap = InboxSnapshot {
        videos: Vec::new(),
        files_by_parent: HashMap::new(),
        dirs_by_parent: HashMap::new(),
        rel_by_parent: HashMap::new(),
        dir_parent: HashMap::new(),
    };
    let mut stack: Vec<(String, String)> = vec![(inbox.id.clone(), format!("/{}", inbox.name))];
    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(inbox.id.clone());
    while let Some((dir_id, rel)) = stack.pop() {
        let children = state
            .guangya
            .list_all(&dir_id)
            .await
            .map_err(|e| AppError::upstream(format!("列出目录失败（{rel}）：{e}")))?;
        let mut files = Vec::new();
        let mut sub_dirs = Vec::new();
        for c in children {
            if c.is_dir {
                sub_dirs.push(c);
            } else {
                files.push(c);
            }
        }
        for f in &files {
            if is_video_ext(&subtitle::ext_of(&f.file_name)) && !is_sample_name(&f.file_name) {
                snap.videos.push(f.clone());
            }
        }
        snap.files_by_parent.insert(dir_id.clone(), files);
        snap.rel_by_parent.insert(dir_id.clone(), rel.clone());
        for d in &sub_dirs {
            if dir_skipped(&d.file_name, &scan.skip_dirs) {
                continue;
            }
            if visited.insert(d.file_id.clone()) {
                snap.dirs_by_parent
                    .entry(dir_id.clone())
                    .or_default()
                    .push(d.clone());
                snap.dir_parent.insert(d.file_id.clone(), dir_id.clone());
                stack.push((d.file_id.clone(), format!("{rel}/{}", d.file_name)));
            }
        }
    }
    snap.videos
        .sort_by(|a, b| a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase()));
    Ok(snap)
}

/// 按需清理 inbox 子目录：只处理本次扫描中移出过文件的目录，沿快照父链逐层向上；
/// 每层最多 list 一次，非空立即停止，永不删除 inbox 本身。
async fn cleanup_touched_inbox_dirs(
    state: &AppState,
    inbox_id: &str,
    snap: &InboxSnapshot,
    touched: HashSet<String>,
) -> usize {
    let mut removed = 0usize;
    let mut checked: HashSet<String> = HashSet::new();
    for start in touched {
        let mut dir_id = start;
        for _ in 0..64 {
            if dir_id.is_empty() || dir_id == inbox_id || !checked.insert(dir_id.clone()) {
                break;
            }
            let children = match state.guangya.list_all(&dir_id).await {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!("cleanup inbox dir {dir_id} failed: {e}");
                    break;
                }
            };
            if !children.is_empty() {
                break;
            }
            if state.guangya.delete_files(&[dir_id.clone()]).await.is_err() {
                break;
            }
            removed += 1;
            match snap.dir_parent.get(&dir_id) {
                Some(parent) => dir_id = parent.clone(),
                None => break,
            }
        }
    }
    if removed > 0 {
        state.dir_cache.clear();
    }
    removed
}

// ---------- Tasks ----------

pub async fn get_task(pool: &sqlx::PgPool, id: i64) -> AppResult<TaskRow> {
    let row: Option<TaskRow> = sqlx::query_as("SELECT * FROM tasks WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    row.ok_or_else(|| AppError::not_found(format!("任务 {id} 不存在")))
}

async fn publish_task_row(state: &AppState, row: &TaskRow) {
    if let Ok(v) = serde_json::to_value(row) {
        publish(state, "task", v).await;
    }
}

async fn emit_scan_progress(
    state: &AppState,
    task_id: i64,
    processed: i32,
    succeeded: i32,
    failed: i32,
    message: String,
) -> AppResult<()> {
    if let Some(t) = sqlx::query_as::<_, TaskRow>(
        "UPDATE tasks SET processed = $1, succeeded = $2, failed = $3, message = $4 WHERE id = $5 RETURNING *",
    )
    .bind(processed)
    .bind(succeeded)
    .bind(failed)
    .bind(message)
    .bind(task_id)
    .fetch_optional(&state.pool)
    .await?
    {
        publish_task_row(state, &t).await;
    }
    Ok(())
}

/// 用 `UPDATE ... RETURNING *` 一条 SQL 完成更新并发布 SSE 事件，避免更新后再 SELECT 一次。
async fn update_task_returning(
    state: &AppState,
    sql: &str,
    binds: &[&str],
    task_id: i64,
) -> AppResult<()> {
    let mut q = sqlx::query_as::<_, TaskRow>(sql);
    for b in binds {
        q = q.bind(*b);
    }
    let row = q.bind(task_id).fetch_optional(&state.pool).await?;
    if let Some(t) = row {
        publish_task_row(state, &t).await;
    }
    Ok(())
}

pub async fn start_scan(state: AppState) -> AppResult<TaskRow> {
    let running: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM tasks WHERE kind = 'scan' AND status = 'running' ORDER BY id DESC LIMIT 1",
    )
    .fetch_optional(&state.pool)
    .await?;
    if let Some((id,)) = running {
        return Err(AppError::conflict(format!("已有扫描任务正在运行（#{id}）")));
    }
    // 真正的互斥由迁移 0009 的唯一部分索引 tasks_one_running_scan_uniq 保证；
    // 并发请求同时通过上面的预检查时，后到的 INSERT 会触发唯一冲突并返回 409。
    let inserted: Result<(i64,), sqlx::Error> = sqlx::query_as(
        "INSERT INTO tasks (kind, status, message) VALUES ('scan', 'running', '准备扫描…') RETURNING id",
    )
    .fetch_one(&state.pool)
    .await;
    let id = match inserted {
        Ok((id,)) => id,
        Err(sqlx::Error::Database(db)) if db.is_unique_violation() => {
            let running_id: Option<i64> = sqlx::query_scalar(
                "SELECT id FROM tasks WHERE kind = 'scan' AND status = 'running' ORDER BY id DESC LIMIT 1",
            )
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten();
            let suffix = running_id
                .map(|i| format!("（#{i}）"))
                .unwrap_or_default();
            return Err(AppError::conflict(format!("已有扫描任务正在运行{suffix}")));
        }
        Err(e) => return Err(e.into()),
    };
    let st = state.clone();
    tokio::spawn(async move {
        run_scan(st, id).await;
    });
    get_task(&state.pool, id).await
}

pub async fn run_scan(state: AppState, task_id: i64) {
    use futures::FutureExt;
    use std::panic::AssertUnwindSafe;
    // 与重匹配/确认/删除/忽略/检查更新等所有云盘写操作共享全局串行闸门，避免并发操作同一目录。
    let gate = state.cloud_write_gate.clone().acquire_owned().await.ok();
    if let Ok(Some(t)) = sqlx::query_as::<_, TaskRow>(
        "UPDATE tasks SET message = '正在执行扫描…' WHERE id = $1 AND status = 'running' RETURNING *",
    )
    .bind(task_id)
    .fetch_optional(&state.pool)
    .await
    {
        publish_task_row(&state, &t).await;
    }
    // 捕获任务内 panic，避免 tasks 行永久停留在 running 状态。
    let result = AssertUnwindSafe(run_scan_inner(&state, task_id))
        .catch_unwind()
        .await;
    drop(gate);
    let err_msg = match result {
        Ok(Ok(())) => return,
        Ok(Err(e)) => format!("{e}"),
        Err(payload) => {
            let detail = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".to_string());
            tracing::error!("scan task {task_id} panicked: {detail}");
            "扫描任务异常中断（内部错误），请查看服务日志后重试".to_string()
        }
    };
    let _ = update_task_returning(
        &state,
        "UPDATE tasks SET status = 'failed', message = $1, finished_at = now() WHERE id = $2 RETURNING *",
        &[err_msg.as_str()],
        task_id,
    )
    .await;
    log_activity(
        &state,
        "error",
        "scan",
        &format!("扫描失败：{err_msg}"),
        Some(json!({ "taskId": task_id })),
    )
    .await;
}

async fn run_scan_inner(state: &AppState, task_id: i64) -> AppResult<()> {
    if !state.guangya.is_logged_in().await {
        return Err(AppError::bad("光鸭云盘未登录，请先在「设置 → 云盘账号」登录"));
    }
    let ctx = ScanContext::load(state).await?;
    for f in FlowDir::ALL {
        ctx.dirs.require_flow(f)?;
    }
    if ctx.dirs.root.as_ref().map(|r| r.id.is_empty()).unwrap_or(true) {
        return Err(AppError::bad("尚未配置云盘根目录"));
    }
    log_activity(state, "info", "scan", "开始扫描 inbox", Some(json!({ "taskId": task_id }))).await;
    let snap = discover_inbox(state, &ctx.dirs, &ctx.scan).await?;
    let total = snap.videos.len() as i32;
    if let Some(t) = sqlx::query_as::<_, TaskRow>(
        "UPDATE tasks SET total = $1, message = $2 WHERE id = $3 RETURNING *",
    )
    .bind(total)
    .bind(format!("发现 {total} 个视频文件"))
    .bind(task_id)
    .fetch_optional(&state.pool)
    .await?
    {
        publish_task_row(state, &t).await;
    }

    // 一次批量查询已存在的 media_files，避免扫描时每个文件都查一次数据库。
    let cloud_ids: Vec<String> = snap.videos.iter().map(|f| f.file_id.clone()).collect();
    let existing_rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT id, cloud_file_id, status FROM media_files WHERE cloud_file_id = ANY($1)",
    )
    .bind(&cloud_ids)
    .fetch_all(&state.pool)
    .await?;
    let mut existing_map: std::collections::HashMap<String, (i64, String)> = existing_rows
        .into_iter()
        .map(|(id, cloud_file_id, status)| (cloud_file_id, (id, status)))
        .collect();

    let mut processed = 0i32;
    let mut succeeded = 0i32;
    let mut failed = 0i32;
    let mut last_progress_emit: Option<std::time::Instant> = None;
    for file in &snap.videos {
        let existing = existing_map.get(&file.file_id).cloned();
        let media_id = match existing {
            Some((id, status)) => {
                if status != "pending" && status != "probing" {
                    processed += 1;
                    let due = last_progress_emit
                        .map(|t| t.elapsed().as_millis() >= 300)
                        .unwrap_or(true)
                        || processed == total;
                    if due {
                        last_progress_emit = Some(std::time::Instant::now());
                        emit_scan_progress(
                            state,
                            task_id,
                            processed,
                            succeeded,
                            failed,
                            format!("跳过：{}", file.file_name),
                        )
                        .await?;
                    }
                    continue;
                }
                id
            }
            None => {
                let rel = snap
                    .rel_by_parent
                    .get(&file.parent_id)
                    .cloned()
                    .unwrap_or_else(|| "/inbox".into());
                let rel_path = format!("{rel}/{}", file.file_name);
                let ext = subtitle::ext_of(&file.file_name);
                let (id,): (i64,) = sqlx::query_as(
                    "INSERT INTO media_files (cloud_file_id, parent_id, name, original_name, ext, size, cloud_path, status) \
                     VALUES ($1, $2, $3, $3, $4, $5, $6, 'pending') RETURNING id",
                )
                .bind(&file.file_id)
                .bind(&file.parent_id)
                .bind(&file.file_name)
                .bind(&ext)
                .bind(file.file_size)
                .bind(&rel_path)
                .fetch_one(&state.pool)
                .await?;
                existing_map.insert(file.file_id.clone(), (id, "pending".into()));
                id
            }
        };
        let siblings = snap.files_by_parent.get(&file.parent_id).cloned().unwrap_or_default();
        let sib_dirs = snap.dirs_by_parent.get(&file.parent_id).cloned().unwrap_or_default();
        let rel = snap.rel_by_parent.get(&file.parent_id).cloned().unwrap_or_else(|| "/inbox".into());
        match process_media_file(state, &ctx, media_id, file, &siblings, &sib_dirs, &rel).await {
            Ok(true) => succeeded += 1,
            Ok(false) => failed += 1,
            Err(e) => {
                failed += 1;
                log_activity(
                    state,
                    "error",
                    "scan",
                    &format!("处理 {} 异常：{e}", file.file_name),
                    Some(json!({ "mediaId": media_id })),
                )
                .await;
            }
        }
        processed += 1;
        // 进度写库/SSE 事件按 300ms 节流，避免扫描大量小文件时产生请求风暴；任务结束与错误路径仍会写入最终状态。
        let due = last_progress_emit
            .map(|t| t.elapsed().as_millis() >= 300)
            .unwrap_or(true)
            || processed == total;
        if due {
            last_progress_emit = Some(std::time::Instant::now());
            emit_scan_progress(
                state,
                task_id,
                processed,
                succeeded,
                failed,
                format!("已处理：{}", file.file_name),
            )
            .await?;
        }
    }
    let touched = ctx.take_touched_dirs();
    if let Some(inbox) = ctx.dirs.get(FlowDir::Inbox) {
        let removed = cleanup_touched_inbox_dirs(state, &inbox.id, &snap, touched).await;
        if removed > 0 {
            tracing::info!("scan: cleaned {removed} empty inbox dirs");
        }
    }
    // 兜底修复历史/本轮遗留的「已移动未改名」伴随文件
    let mut repair_note = String::new();
    match repair_unmoved_companions(state).await {
        Ok((fixed, failed)) if fixed > 0 || failed > 0 => {
            repair_note = format!("；伴随文件补齐 {fixed} 个，失败 {failed} 个");
        }
        Ok(_) => {}
        Err(e) => tracing::warn!("repair unmoved companions failed: {e}"),
    }
    let msg = format!(
        "扫描完成：共 {total} 个视频，成功 {succeeded}，失败 {failed}{repair_note}"
    );
    if let Some(t) = sqlx::query_as::<_, TaskRow>(
        "UPDATE tasks SET status = 'success', processed = $1, succeeded = $2, failed = $3, message = $4, finished_at = now() WHERE id = $5 RETURNING *",
    )
    .bind(processed)
    .bind(succeeded)
    .bind(failed)
    .bind(&msg)
    .bind(task_id)
    .fetch_optional(&state.pool)
    .await?
    {
        publish_task_row(state, &t).await;
    }
    log_activity(state, "info", "scan", &msg, Some(json!({ "taskId": task_id }))).await;
    Ok(())
}

/// 同类告警去重：同一作品同类型已有未读告警时不再重复插入。
async fn alert_once(
    state: &AppState,
    kind: &str,
    work_id: Option<i64>,
    title: &str,
    message: &str,
) -> AppResult<()> {
    let exists: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM alerts WHERE kind = $1 AND work_id IS NOT DISTINCT FROM $2 AND read = false LIMIT 1",
    )
    .bind(kind)
    .bind(work_id)
    .fetch_optional(&state.pool)
    .await?;
    if exists.is_some() {
        return Ok(());
    }
    works::create_alert(state, kind, work_id, title, message).await?;
    Ok(())
}

/// 修复 `companion_files.moved = false` 的遗留项：按记录的父目录在云盘定位文件，
/// 名称与 `target_name` 不一致则串行改名（带重试），成功后置 `moved = true`。
/// 返回 `(已修复数, 仍失败数)`。
pub async fn repair_unmoved_companions(state: &AppState) -> AppResult<(usize, usize)> {
    let rows: Vec<(i64, String, String, String)> = sqlx::query_as(
        "SELECT id, cloud_file_id, parent_id, target_name FROM companion_files WHERE moved = false ORDER BY id",
    )
    .fetch_all(&state.pool)
    .await?;
    let mut fixed = 0usize;
    let mut failed = 0usize;
    let mut failures: Vec<String> = Vec::new();
    // 同一目录只列一次：批量失败后可能有几十个字幕需要补齐，避免逐条重复 list 父目录
    let mut by_parent: std::collections::HashMap<String, Vec<(i64, String, String)>> =
        std::collections::HashMap::new();
    let mut parent_order: Vec<String> = Vec::new();
    for (id, cloud_file_id, parent_id, target_name) in rows {
        if !by_parent.contains_key(&parent_id) {
            parent_order.push(parent_id.clone());
        }
        by_parent
            .entry(parent_id)
            .or_default()
            .push((id, cloud_file_id, target_name));
    }
    for parent_id in parent_order {
        let items = by_parent.remove(&parent_id).unwrap_or_default();
        let files = match state.guangya.list_all(&parent_id).await {
            Ok(files) => files,
            Err(e) => {
                for (_, _, target_name) in items {
                    failed += 1;
                    failures.push(format!("读取目录失败（{target_name}）：{e}"));
                }
                continue;
            }
        };
        let name_by_id: std::collections::HashMap<&str, &str> = files
            .iter()
            .filter(|f| !f.is_dir)
            .map(|f| (f.file_id.as_str(), f.file_name.as_str()))
            .collect();
        for (id, cloud_file_id, target_name) in items {
            let expected = target_name
                .rsplit('/')
                .next()
                .unwrap_or(target_name.as_str())
                .to_string();
            let Some(current_name) = name_by_id.get(cloud_file_id.as_str()).copied() else {
                failed += 1;
                failures.push(format!("云盘目录中未找到文件：{target_name}"));
                continue;
            };
            if current_name != expected {
                if let Err(e) = state.guangya.rename(&cloud_file_id, &expected).await {
                    failed += 1;
                    failures.push(format!("重命名 {current_name} 失败：{e}"));
                    tokio::time::sleep(std::time::Duration::from_millis(180)).await;
                    continue;
                }
                tokio::time::sleep(std::time::Duration::from_millis(180)).await;
            }
            sqlx::query("UPDATE companion_files SET moved = true WHERE id = $1")
                .bind(id)
                .execute(&state.pool)
                .await?;
            fixed += 1;
        }
    }
    if fixed > 0 || failed > 0 {
        let msg = if failures.is_empty() {
            format!("伴随文件补齐：修正 {fixed} 个")
        } else {
            format!(
                "伴随文件补齐：修正 {fixed} 个，失败 {failed} 个（{}）",
                failures.join("；")
            )
        };
        log_activity(
            state,
            if failed > 0 { "error" } else { "info" },
            "place",
            &msg,
            Some(json!({ "fixed": fixed, "failed": failed, "failures": failures })),
        )
        .await;
        if failed > 0 {
            let _ = alert_once(state, "companion_failed", None, "伴随文件补齐失败", &msg).await;
        }
    }
    Ok((fixed, failed))
}

// ---------- Per-file processing ----------

struct ProcessFail {
    code: &'static str,
    reason: String,
    candidates: Option<Vec<Candidate>>,
}

impl From<AppError> for ProcessFail {
    fn from(e: AppError) -> Self {
        Self {
            code: "error",
            reason: e.to_string(),
            candidates: None,
        }
    }
}

impl From<sqlx::Error> for ProcessFail {
    fn from(e: sqlx::Error) -> Self {
        ProcessFail::from(AppError::from(e))
    }
}

fn fail(code: &'static str, reason: impl Into<String>) -> ProcessFail {
    ProcessFail {
        code,
        reason: reason.into(),
        candidates: None,
    }
}

pub async fn get_media(state: &AppState, id: i64) -> AppResult<MediaFileRow> {
    let row: Option<MediaFileRow> = sqlx::query_as("SELECT * FROM media_files WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.pool)
        .await?;
    row.ok_or_else(|| AppError::not_found(format!("媒体文件 {id} 不存在")))
}

/// 用所在目录名补充片名查询（文件名标题被缩写/缺少全名时，如
/// `Komi-san S2 [13]` 的父目录为 `... Komi-san wa, Komyushou Desu. S2 ...`）。
fn augment_queries_from_path(parsed: &mut ParsedMedia, rel_path: &str) {
    let mut segs: Vec<&str> = rel_path.split('/').filter(|s| !s.trim().is_empty()).collect();
    if segs.is_empty() {
        return;
    }
    segs.pop(); // 最后一段是文件名
    for seg in segs.iter().rev().take(2) {
        for q in parser::folder_title_queries(seg) {
            let nq = norm_title(&q);
            if nq.is_empty() {
                continue;
            }
            if parsed
                .title_queries
                .iter()
                .any(|existing| norm_title(existing) == nq)
            {
                continue;
            }
            parsed.title_queries.push(q);
        }
    }
}

/// 文件名没有显式季标（Season 2 / S2 / 第2期 等）时，从父目录（含嵌套发布目录）继承季号。
/// 例如 `... Dandadan S2 [Ma10p_1080p]/Dandadan [13].mkv` 或 `... Show Season 2/Show [01].mkv`。
fn inherit_season_from_path(parsed: &mut ParsedMedia, dir_path: &str) {
    if parsed.season_explicit {
        return;
    }
    if let Some(season) = parser::season_from_path(dir_path) {
        parsed.season = Some(season);
        parsed.season_explicit = true;
    }
}

pub async fn process_media_file(
    state: &AppState,
    ctx: &ScanContext,
    media_id: i64,
    file: &CloudFile,
    siblings: &[CloudFile],
    sibling_dirs: &[CloudFile],
    rel_dir: &str,
) -> AppResult<bool> {
    match process_media_file_core(state, ctx, media_id, file, siblings, sibling_dirs, rel_dir).await {
        Ok(()) => Ok(true),
        Err(pf) => {
            fail_media_file(state, ctx, media_id, file, pf.code, &pf.reason, pf.candidates, siblings).await?;
            Ok(false)
        }
    }
}

struct PlacePlan {
    work_id: i64,
    work_title: String,
    item_ids: Vec<i64>,
    /// 分类目录名（空字符串 = 未启用分类/未命中），位于流转目录与作品目录之间
    category: String,
    segments: Vec<String>,
    final_stem: String,
    final_name: String,
    tmdb_type: &'static str,
    tmdb_id: i64,
    season: Option<i32>,
    episode: Option<i32>,
    episode_end: Option<i32>,
    #[allow(dead_code)]
    parsed: Value,
    #[allow(dead_code)]
    probe: Value,
}

async fn process_media_file_core(
    state: &AppState,
    ctx: &ScanContext,
    media_id: i64,
    file: &CloudFile,
    siblings: &[CloudFile],
    sibling_dirs: &[CloudFile],
    rel_dir: &str,
) -> Result<(), ProcessFail> {
    let row = get_media(state, media_id).await?;
    sqlx::query("UPDATE media_files SET status = 'probing', updated_at = now() WHERE id = $1")
        .bind(media_id)
        .execute(&state.pool)
        .await?;

    // 1. Parse filename. For re-matching prefer the parse of the ORIGINAL filename captured at scan
    // time, because the cloud file may already carry a renamed (previously matched) filename.
    let ext = subtitle::ext_of(&file.file_name);
    let stem = subtitle::stem_of(&file.file_name);
    let mut parsed = if row.forced {
        row.parsed
            .clone()
            .and_then(|v| serde_json::from_value::<ParsedMedia>(v).ok())
            .unwrap_or_else(|| parser::parse_filename(stem))
    } else {
        parser::parse_filename(stem)
    };
    if row.forced {
        if let Some(s) = row.season_number {
            parsed.season = Some(s);
            parsed.season_explicit = true;
        }
        if let Some(e) = row.episode_number {
            parsed.episode = Some(e);
        }
        if parsed.episode.is_some() {
            parsed.kind_hint = "tv".into();
            if parsed.season.is_none() {
                parsed.season = Some(1);
            }
        }
    }
    let path_hint = row
        .cloud_path
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        .unwrap_or(rel_dir);
    augment_queries_from_path(&mut parsed, path_hint);
    let season_dir = path_hint
        .rsplit_once(|c| c == '/' || c == '\\')
        .map(|(dir, _)| dir)
        .filter(|dir| !dir.trim().is_empty())
        .unwrap_or(rel_dir);
    inherit_season_from_path(&mut parsed, season_dir);
    let parsed_val = serde_json::to_value(&parsed).unwrap_or(Value::Null);
    sqlx::query("UPDATE media_files SET parsed = $1, updated_at = now() WHERE id = $2")
        .bind(&parsed_val)
        .bind(media_id)
        .execute(&state.pool)
        .await?;

    // 2. Resolve TMDB entity
    let (tmdb_type, tmdb_id): (String, i64) = if row.forced {
        let ty = row.tmdb_type.clone().unwrap_or_default();
        let id = row.tmdb_id.unwrap_or(0);
        if (ty != "movie" && ty != "tv") || id <= 0 {
            return Err(fail("error", "手动匹配缺少有效的 TMDB 类型或 ID"));
        }
        if ty == "tv" && parsed.episode.is_none() {
            return Err(fail(
                "parse_failed",
                "该剧集文件无法从文件名或手动指定中确定集数",
            ));
        }
        (ty, id)
    } else {
        if parsed.title.trim().is_empty() {
            return Err(fail("parse_failed", "无法从文件名解析出有效标题"));
        }
        if parsed.kind_hint == "tv" {
            let cands = search_tv_candidates(&ctx.tmdb, &parsed).await?;
            let cands_val = serde_json::to_value(&cands).unwrap_or(Value::Null);
            let _ = sqlx::query("UPDATE media_files SET candidates = $1 WHERE id = $2")
                .bind(&cands_val)
                .bind(media_id)
                .execute(&state.pool)
                .await;
            match decide(&cands, ctx.min_score) {
                MatchDecision::Matched(id) => ("tv".to_string(), id),
                MatchDecision::Failed { reason } => {
                    return Err(ProcessFail {
                        code: "unmatched",
                        reason,
                        candidates: Some(cands),
                    })
                }
            }
        } else {
            let cands = search_movie_candidates(&ctx.tmdb, &parsed).await?;
            let cands_val = serde_json::to_value(&cands).unwrap_or(Value::Null);
            let _ = sqlx::query("UPDATE media_files SET candidates = $1 WHERE id = $2")
                .bind(&cands_val)
                .bind(media_id)
                .execute(&state.pool)
                .await;
            match decide(&cands, ctx.min_score) {
                MatchDecision::Matched(id) => ("movie".to_string(), id),
                MatchDecision::Failed { reason } => {
                    return Err(ProcessFail {
                        code: "unmatched",
                        reason,
                        candidates: Some(cands),
                    })
                }
            }
        }
    };

    if tmdb_type == "tv" {
        process_tv(state, ctx, &row, file, siblings, sibling_dirs, &parsed, parsed_val, tmdb_id, ext).await
    } else {
        process_movie(state, ctx, &row, file, siblings, sibling_dirs, &parsed, parsed_val, tmdb_id, ext).await
    }
}

/// 远端 ffprobe（经由内部 Range 代理，不下载完整视频）；强制重匹配复用已保存的真实探测结果。
/// 仅在解析、TMDB 匹配与重复检查都通过后才调用，失败/重复文件不再浪费探测。
async fn probe_media(
    state: &AppState,
    ctx: &ScanContext,
    row: &MediaFileRow,
    file: &CloudFile,
) -> Result<(MediaProbe, Value), ProcessFail> {
    let reused_probe: Option<MediaProbe> = if row.forced {
        row.probe
            .clone()
            .and_then(|v| serde_json::from_value::<MediaProbe>(v).ok())
    } else {
        None
    };
    let probe = match reused_probe {
        Some(p) => p,
        None => {
            let probe_url = format!(
                "{}/internal/probe/{}?token={}",
                state.probe_base_url,
                urlencoding::encode(&file.file_id),
                urlencoding::encode(&state.probe_token)
            );
            probe::probe_source(&probe_url, &ctx.scan.ffprobe_path, ctx.scan.probe_timeout_secs)
                .await
                .map_err(|e| fail("probe_failed", e.to_string()))?
        }
    };
    let probe_val = serde_json::to_value(&probe).unwrap_or(Value::Null);
    let _ = sqlx::query("UPDATE media_files SET probe = $1, updated_at = now() WHERE id = $2")
        .bind(&probe_val)
        .bind(row.id)
        .execute(&state.pool)
        .await;
    Ok((probe, probe_val))
}

#[allow(clippy::too_many_arguments)]
async fn process_movie(
    state: &AppState,
    ctx: &ScanContext,
    row: &MediaFileRow,
    file: &CloudFile,
    siblings: &[CloudFile],
    sibling_dirs: &[CloudFile],
    parsed: &ParsedMedia,
    parsed_val: Value,
    movie_id: i64,
    ext: String,
) -> Result<(), ProcessFail> {
    let detail = ctx
        .tmdb
        .movie_detail(movie_id)
        .await
        .map_err(|e| fail("error", format!("获取 TMDB 电影详情失败：{e}")))?;
    let classify_input = ClassifyInput {
        genres: detail.genres.iter().map(|g| g.id).collect(),
        original_language: detail.original_language.clone(),
        production_countries: detail
            .production_countries
            .iter()
            .map(|c| c.iso_3166_1.clone())
            .collect(),
        origin_country: vec![],
        keywords: keyword_tokens(&detail.keywords.keywords),
    };
    let computed_category =
        classify::classify(&ctx.classification.movie, &classify_input).unwrap_or_default();
    let rel_date = detail.regional_release_date(&ctx.region);
    let year = rel_date.map(|d| d.year());
    let released_now = matches!(rel_date, Some(d) if d <= ctx.today);
    let tctx = TmdbSyncCtx {
        tmdb: &ctx.tmdb,
        region: &ctx.region,
        today: ctx.today,
    };

    if let Some(coll) = detail.belongs_to_collection.clone() {
        let coll_ctx = NameContext {
            title: coll.name.clone(),
            original_title: coll.name.clone(),
            collection: Some(coll.name.clone()),
            collection_tmdbid: Some(coll.id),
            ..Default::default()
        };
        let folder_name = naming::render(&ctx.naming.collection_folder, Scope::Folder, &coll_ctx)
            .map_err(|e| fail("error", format!("合集目录模板渲染失败：{e}")))?;
        if folder_name.trim().is_empty() {
            return Err(fail("error", "合集目录模板渲染结果为空，请检查命名模板"));
        }
        let work = works::upsert_work_meta(
            &state.pool,
            &WorkMetaInput {
                kind: "collection",
                tmdb_id: coll.id,
                title: &coll.name,
                original_title: &coll.name,
                year: None,
                poster_path: coll.poster_path.as_deref().or(detail.poster_path.as_deref()),
                overview: None,
                folder_name: &folder_name,
            },
        )
        .await?;
        works::sync_collection_items(state, &tctx, work.id, coll.id, Some(&detail))
            .await
            .map_err(|e| fail("error", format!("同步合集条目失败：{e}")))?;
        let category = if work.category.is_empty() {
            computed_category.clone()
        } else {
            work.category.clone()
        };
        let items = works::get_items(&state.pool, work.id).await?;
        let item: &WorkItemRow = items
            .iter()
            .find(|i| i.kind == "movie" && i.tmdb_id == Some(movie_id))
            .ok_or_else(|| fail("error", "合集中未找到当前电影条目"))?;
        if item.present {
            return Err(fail(
                "duplicate",
                format!("电影《{}》已存在于合集《{}》中", detail.title, work.title),
            ));
        }
        let (probe, probe_val) = probe_media(state, ctx, row, file).await?;
        let movie_folder_ctx = NameContext {
            title: detail.title.clone(),
            original_title: detail.original_title.clone(),
            year,
            tmdbid: Some(movie_id),
            rating: detail.vote_average,
            collection: Some(coll.name.clone()),
            collection_tmdbid: Some(coll.id),
            ..Default::default()
        };
        let movie_folder = naming::render(
            &ctx.naming.collection_movie_folder,
            Scope::Folder,
            &movie_folder_ctx,
        )
        .map_err(|e| fail("error", format!("合集子目录模板渲染失败：{e}")))?;
        let file_ctx = NameContext {
            probe: Some(probe.clone()),
            group: parsed.group.clone(),
            ..movie_folder_ctx
        };
        let final_stem = naming::render_filename(&ctx.naming.movie_file, Scope::File, &file_ctx)
            .map_err(|e| fail("error", format!("电影文件模板渲染失败：{e}")))?;
        if final_stem.is_empty() {
            return Err(fail("error", "电影文件模板渲染结果为空，请检查命名模板"));
        }
        let final_name = format!("{final_stem}.{ext}");
        let plan = PlacePlan {
            work_id: work.id,
            work_title: work.title.clone(),
            item_ids: vec![item.id],
            category,
            segments: vec![work.folder_name.clone(), movie_folder],
            final_stem,
            final_name,
            tmdb_type: "movie",
            tmdb_id: movie_id,
            season: None,
            episode: None,
            episode_end: None,
            parsed: parsed_val,
            probe: probe_val,
        };
        place_and_finish(state, ctx, row, file, siblings, sibling_dirs, plan).await
    } else {
        let movie_ctx = NameContext {
            title: detail.title.clone(),
            original_title: detail.original_title.clone(),
            year,
            tmdbid: Some(movie_id),
            rating: detail.vote_average,
            ..Default::default()
        };
        let folder_name = naming::render(&ctx.naming.movie_folder, Scope::Folder, &movie_ctx)
            .map_err(|e| fail("error", format!("电影目录模板渲染失败：{e}")))?;
        if folder_name.trim().is_empty() {
            return Err(fail("error", "电影目录模板渲染结果为空，请检查命名模板"));
        }
        let work = works::upsert_work_meta(
            &state.pool,
            &WorkMetaInput {
                kind: "movie",
                tmdb_id: movie_id,
                title: &detail.title,
                original_title: &detail.original_title,
                year,
                poster_path: detail.poster_path.as_deref(),
                overview: Some(&detail.overview),
                folder_name: &folder_name,
            },
        )
        .await?;
        let item = ensure_movie_item(state, work.id, movie_id, &detail.title, rel_date, released_now).await?;
        if item.present {
            return Err(fail("duplicate", format!("电影《{}》的文件已存在", detail.title)));
        }
        let (probe, probe_val) = probe_media(state, ctx, row, file).await?;
        let category = if work.category.is_empty() {
            computed_category.clone()
        } else {
            work.category.clone()
        };
        let file_ctx = NameContext {
            probe: Some(probe.clone()),
            group: parsed.group.clone(),
            ..movie_ctx
        };
        let final_stem = naming::render_filename(&ctx.naming.movie_file, Scope::File, &file_ctx)
            .map_err(|e| fail("error", format!("电影文件模板渲染失败：{e}")))?;
        if final_stem.is_empty() {
            return Err(fail("error", "电影文件模板渲染结果为空，请检查命名模板"));
        }
        let final_name = format!("{final_stem}.{ext}");
        let plan = PlacePlan {
            work_id: work.id,
            work_title: work.title.clone(),
            item_ids: vec![item.id],
            category,
            segments: vec![work.folder_name.clone()],
            final_stem,
            final_name,
            tmdb_type: "movie",
            tmdb_id: movie_id,
            season: None,
            episode: None,
            episode_end: None,
            parsed: parsed_val,
            probe: probe_val,
        };
        place_and_finish(state, ctx, row, file, siblings, sibling_dirs, plan).await
    }
}

async fn ensure_movie_item(
    state: &AppState,
    work_id: i64,
    tmdb_id: i64,
    title: &str,
    air_date: Option<NaiveDate>,
    released: bool,
) -> AppResult<WorkItemRow> {
    let existing: Option<WorkItemRow> = sqlx::query_as(
        "SELECT * FROM work_items WHERE work_id = $1 AND kind = 'movie' AND tmdb_id = $2",
    )
    .bind(work_id)
    .bind(tmdb_id)
    .fetch_optional(&state.pool)
    .await?;
    if let Some(it) = existing {
        return Ok(it);
    }
    let item: WorkItemRow = sqlx::query_as(
        "INSERT INTO work_items (work_id, kind, tmdb_id, title, air_date, released) \
         VALUES ($1, 'movie', $2, $3, $4, $5) RETURNING *",
    )
    .bind(work_id)
    .bind(tmdb_id)
    .bind(title)
    .bind(air_date)
    .bind(released)
    .fetch_one(&state.pool)
    .await?;
    Ok(item)
}

fn find_episode_targets<'a>(
    items: &'a [WorkItemRow],
    season: i32,
    ep: i32,
    ep_end: i32,
) -> Vec<&'a WorkItemRow> {
    let mut v: Vec<&'a WorkItemRow> = Vec::new();
    for e in ep..=ep_end {
        if let Some(it) = items.iter().find(|i| {
            i.kind == "episode" && i.season_number == Some(season) && i.episode_number == Some(e)
        }) {
            v.push(it);
        }
    }
    v
}

fn tv_episode_exists(items: &[WorkItemRow], season: i32, ep: i32) -> bool {
    items.iter().any(|i| {
        i.kind == "episode" && i.season_number == Some(season) && i.episode_number == Some(ep)
    })
}

/// 当按文件名解析出的 (season, ep) 在 TMDB 条目中不存在时，兼容常见发布命名：
/// 1) 分季但集号跨季累计（如 `S2 [13]` → S2E01、`S3 [48]` → S3E01）：减去此前正季的集数；
/// 2) TMDB 只有单个正季而文件名/目录标注了 S2/S3（如 `Komi-san S2 [13]`）：回退到唯一正季同集号。
fn remap_missing_tv_target(
    items: &[WorkItemRow],
    season: i32,
    ep: i32,
    ep_end: i32,
) -> Option<(i32, i32, i32)> {
    let season_exists = items
        .iter()
        .any(|i| i.kind == "episode" && i.season_number == Some(season));
    if season_exists {
        // 各正季最大集号（用于累计集号偏移）
        let mut season_max: std::collections::BTreeMap<i32, i32> = std::collections::BTreeMap::new();
        for it in items.iter().filter(|i| i.kind == "episode") {
            if let (Some(s), Some(e)) = (it.season_number, it.episode_number) {
                if s > 0 {
                    season_max.entry(s).and_modify(|m| *m = (*m).max(e)).or_insert(e);
                }
            }
        }
        let prior: i32 = season_max.iter().filter(|(s, _)| **s < season).map(|(_, m)| *m).sum();
        let mut local = ep - prior;
        let mut local_end = ep_end - prior;
        // 1) 显式季号 + 累计集号（如 S2 [13] → S2E01）
        if local >= 1
            && tv_episode_exists(items, season, local)
            && tv_episode_exists(items, season, local_end.max(local))
        {
            return Some((season, local, local_end.max(local)));
        }
        // 2) 文件名未标季号（解析为 S1）但集号跨入后续分季（如 Boku no Kokoro [13] → S2E01）
        let mut cur_season = season;
        let mut guard = 0;
        while guard < season_max.len() + 2 {
            guard += 1;
            let next = season_max.keys().copied().find(|s| *s > cur_season)?;
            let cur_max = *season_max.get(&cur_season).unwrap_or(&0);
            local -= cur_max;
            local_end -= cur_max;
            cur_season = next;
            if local >= 1
                && tv_episode_exists(items, cur_season, local)
                && tv_episode_exists(items, cur_season, local_end.max(local))
            {
                return Some((cur_season, local, local_end.max(local)));
            }
        }
        return None;
    }
    let mut seasons: Vec<i32> = items
        .iter()
        .filter(|i| i.kind == "episode")
        .filter_map(|i| i.season_number)
        .filter(|s| *s > 0)
        .collect();
    seasons.sort_unstable();
    seasons.dedup();
    if seasons.len() == 1 {
        let only = seasons[0];
        if tv_episode_exists(items, only, ep) && tv_episode_exists(items, only, ep_end.max(ep)) {
            return Some((only, ep, ep_end.max(ep)));
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
async fn process_tv(
    state: &AppState,
    ctx: &ScanContext,
    row: &MediaFileRow,
    file: &CloudFile,
    siblings: &[CloudFile],
    sibling_dirs: &[CloudFile],
    parsed: &ParsedMedia,
    parsed_val: Value,
    tv_id: i64,
    ext: String,
) -> Result<(), ProcessFail> {
    let detail: TvDetail = ctx
        .tmdb
        .tv_detail(tv_id)
        .await
        .map_err(|e| fail("error", format!("获取 TMDB 剧集详情失败：{e}")))?;
    let classify_input = ClassifyInput {
        genres: detail.genres.iter().map(|g| g.id).collect(),
        original_language: detail.original_language.clone(),
        production_countries: vec![],
        origin_country: detail.origin_country.clone(),
        keywords: keyword_tokens(&detail.keywords.results),
    };
    let computed_category =
        classify::classify(&ctx.classification.tv, &classify_input).unwrap_or_default();
    let mut season = parsed
        .season
        .ok_or_else(|| fail("parse_failed", "无法确定季号（Sxx）"))?;
    let mut ep = parsed
        .episode
        .ok_or_else(|| fail("parse_failed", "无法确定集号（Exx）"))?;
    let mut ep_end = parsed.episode_end.unwrap_or(ep).max(ep);
    let first_air = tmdb::parse_date(&detail.first_air_date);
    let year = first_air.map(|d| d.year());
    let base_ctx = NameContext {
        title: detail.name.clone(),
        original_title: detail.original_name.clone(),
        year,
        tmdbid: Some(tv_id),
        rating: detail.vote_average,
        ..Default::default()
    };
    let folder_name = naming::render(&ctx.naming.tv_folder, Scope::Folder, &base_ctx)
        .map_err(|e| fail("error", format!("剧集目录模板渲染失败：{e}")))?;
    if folder_name.trim().is_empty() {
        return Err(fail("error", "剧集目录模板渲染结果为空，请检查命名模板"));
    }
    let work = works::upsert_work_meta(
        &state.pool,
        &WorkMetaInput {
            kind: "tv",
            tmdb_id: tv_id,
            title: &detail.name,
            original_title: &detail.original_name,
            year,
            poster_path: detail.poster_path.as_deref(),
            overview: Some(&detail.overview),
            folder_name: &folder_name,
        },
    )
    .await?;
    let tctx = TmdbSyncCtx {
        tmdb: &ctx.tmdb,
        region: &ctx.region,
        today: ctx.today,
    };
    works::sync_tv_items(state, &tctx, work.id, &detail)
        .await
        .map_err(|e| fail("error", format!("同步剧集条目失败：{e}")))?;
    let category = if work.category.is_empty() {
        computed_category.clone()
    } else {
        work.category.clone()
    };
    let items = works::get_items(&state.pool, work.id).await?;
    let mut targets = find_episode_targets(&items, season, ep, ep_end);
    if targets.is_empty() {
        if let Some((ns, ne, nend)) = remap_missing_tv_target(&items, season, ep, ep_end) {
            tracing::info!(
                "tv target remapped for {}: S{:02}E{:02} -> S{:02}E{:02}",
                row.name,
                season,
                ep,
                ns,
                ne
            );
            season = ns;
            ep = ne;
            ep_end = nend;
            targets = find_episode_targets(&items, season, ep, ep_end);
        }
    }
    if targets.is_empty() {
        return Err(fail(
            "unmatched",
            format!(
                "TMDB 剧集《{}》中不存在 S{season:02}E{ep:02}",
                detail.name
            ),
        ));
    }
    if let Some(it) = targets.iter().find(|i| i.present) {
        return Err(fail(
            "duplicate",
            format!(
                "《{}》S{season:02}E{:02} 的文件已存在",
                detail.name,
                it.episode_number.unwrap_or(0)
            ),
        ));
    }
    let (probe, probe_val) = probe_media(state, ctx, row, file).await?;
    let primary = *targets.first().unwrap();
    let season_ctx = NameContext {
        season: Some(season),
        ..base_ctx.clone()
    };
    let season_name = naming::render(&ctx.naming.season_folder, Scope::Folder, &season_ctx)
        .map_err(|e| fail("error", format!("季目录模板渲染失败：{e}")))?;
    let file_ctx = NameContext {
        season: Some(season),
        episode: Some(ep),
        episode_title: Some(primary.title.clone()),
        air_date: primary.air_date.map(|d| d.to_string()),
        probe: Some(probe.clone()),
        group: parsed.group.clone(),
        ..base_ctx
    };
    let final_stem = naming::render_filename(&ctx.naming.episode_file, Scope::File, &file_ctx)
        .map_err(|e| fail("error", format!("剧集文件模板渲染失败：{e}")))?;
    if final_stem.is_empty() {
        return Err(fail("error", "剧集文件模板渲染结果为空，请检查命名模板"));
    }
    let final_name = format!("{final_stem}.{ext}");
    let plan = PlacePlan {
        work_id: work.id,
        work_title: work.title.clone(),
        item_ids: targets.iter().map(|t| t.id).collect(),
        category,
        segments: vec![work.folder_name.clone(), season_name],
        final_stem,
        final_name,
        tmdb_type: "tv",
        tmdb_id: tv_id,
        season: Some(season),
        episode: Some(ep),
        episode_end: if ep_end > ep { Some(ep_end) } else { None },
        parsed: parsed_val,
        probe: probe_val,
    };
    place_and_finish(state, ctx, row, file, siblings, sibling_dirs, plan).await
}

#[allow(clippy::too_many_arguments)]
async fn place_and_finish(
    state: &AppState,
    ctx: &ScanContext,
    row: &MediaFileRow,
    file: &CloudFile,
    siblings: &[CloudFile],
    sibling_dirs: &[CloudFile],
    plan: PlacePlan,
) -> Result<(), ProcessFail> {
    let media_id = row.id;

    let placement: AppResult<()> = async {
        let work = works::get_work(&state.pool, plan.work_id).await?;
        let items = works::get_items(&state.pool, plan.work_id).await?;
        // 仅在内存中把目标条目标记为 present 来预判完整度，避免云盘操作前先写库/失败后回滚。
        let stats = works::compute_stats_with_present(&items, &plan.item_ids);
        let desired = if stats.complete {
            FlowDir::Staging
        } else {
            FlowDir::Incomplete
        };
        let desired_status = works::status_for_dir(desired);
        let dst_dir = ctx.dirs.require_flow(desired)?;
        let category = plan.category.clone();

        // 目标父容器：<流转目录>/<类型顶层目录>/<分类?>（分类为空时为类型顶层目录）
        let container_id = mover::ensure_work_parent_cached(
            &state.guangya,
            &dst_dir.id,
            &work.kind,
            &category,
            Some(ctx.dir_cache.as_ref()),
        )
        .await
        .map_err(|e| AppError::upstream(format!("准备类型/分类目录失败：{e}")))?;

        let mut folder_id = work.folder_id.clone().filter(|s| !s.is_empty());

        // 作品所在流转目录/分类目录变化时，先把作品目录整体移动过去（如 incomplete → staging、或首次启用分类）
        if work.status != desired_status || work.category != category {
            if let Some(fid) = folder_id.clone() {
                let _ = mover::move_folder_merge(&state.guangya, &fid, &work.folder_name, &container_id)
                    .await
                    .map_err(|e| AppError::upstream(format!("移动作品目录失败：{e}")))?;
                // 目录被移动后缓存失效（目标路径随后由 ensure_folder_path_cached 重新解析）
                ctx.dir_cache.clear();
                state.dir_cache.clear();
            }
        }
        let ensured = mover::ensure_folder_path_cached(
            &state.guangya,
            &container_id,
            &plan.segments,
            Some(ctx.dir_cache.as_ref()),
        )
        .await
        .map_err(|e| AppError::upstream(format!("准备目标目录失败：{e}")))?;
        let leaf_id = ensured.leaf_id.clone();
        folder_id = Some(ensured.top_id.clone());

        // Move + rename the video (skip calls that would be no-ops)
        if file.parent_id != leaf_id {
            state
                .guangya
                .move_files(&[file.file_id.clone()], &leaf_id)
                .await
                .map_err(|e| AppError::upstream(format!("移动视频文件失败：{e}")))?;
            ctx.touch_dir(&file.parent_id);
        }
        if file.file_name != plan.final_name {
            state
                .guangya
                .rename(&file.file_id, &plan.final_name)
                .await
                .map_err(|e| AppError::upstream(format!("重命名视频文件失败：{e}")))?;
        }

        let target_dir = crate::models::relative_target_dir(&work.kind, &category, &plan.segments);
        // 云盘移动/改名完成后，所有关键 DB 更新（条目 present、media_files、works、同作品其它文件状态）
        // 放入同一个事务，避免中途失败留下半更新状态。
        let mut tx = state.pool.begin().await?;
        sqlx::query(
            "UPDATE work_items SET present = true, media_file_id = $1, updated_at = now() WHERE id = ANY($2)",
        )
        .bind(media_id)
        .bind(&plan.item_ids)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE media_files SET status = $1, parent_id = $2, name = $3, renamed_name = $4, target_dir = $5, \
             work_id = $6, work_item_id = $7, tmdb_type = $8, tmdb_id = $9, season_number = $10, episode_number = $11, \
             episode_end = $12, failure_code = NULL, failure_reason = NULL, updated_at = now() WHERE id = $13",
        )
        .bind(desired_status)
        .bind(&leaf_id)
        .bind(&plan.final_name)
        .bind(&plan.final_name)
        .bind(&target_dir)
        .bind(plan.work_id)
        .bind(plan.item_ids[0])
        .bind(plan.tmdb_type)
        .bind(plan.tmdb_id)
        .bind(plan.season)
        .bind(plan.episode)
        .bind(plan.episode_end)
        .bind(media_id)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "UPDATE works SET status = $1, folder_id = $2, folder_name = $3, category = $4, updated_at = now() WHERE id = $5",
        )
        .bind(desired_status)
        .bind(folder_id.as_deref())
        .bind(&plan.segments[0])
        .bind(&category)
        .bind(plan.work_id)
        .execute(&mut *tx)
        .await?;
        // 作品状态发生变化（如第 N 个文件补齐后 incomplete → staged）时，同步同作品已有媒体文件状态
        if work.status != desired_status {
            sqlx::query(
                "UPDATE media_files SET status = $1, updated_at = now() WHERE work_id = $2 AND status <> $1",
            )
            .bind(desired_status)
            .bind(plan.work_id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;

        log_activity(
            state,
            "info",
            "classify",
            &format!(
                "《{}》分类：{}",
                work.title,
                if category.is_empty() { "未分类" } else { category.as_str() }
            ),
            Some(json!({ "workId": work.id, "category": category })),
        )
        .await;

        // Companions (same-stem subtitles / audio / fonts) + sibling Fonts directory:
        // batch move (one API call) → bounded-concurrency rename → one multi-row DB insert.
        struct CompanionRow {
            cloud_file_id: String,
            parent_id: String,
            original_name: String,
            role: String,
            lang: String,
            target_name: String,
            moved: bool,
        }
        let mut comp_rows: Vec<CompanionRow> = Vec::new();
        let video_stem = subtitle::stem_of(&file.file_name);
        let mut comp_plans: Vec<(String, String, CompanionRole, Option<String>, String, String)> =
            Vec::new();
        for sib in siblings {
            if sib.file_id == file.file_id || sib.is_dir {
                continue;
            }
            if let Some(info) = subtitle::classify_companion(&sib.file_name, video_stem) {
                let cext = subtitle::ext_of(&sib.file_name);
                let target_name = match info.role {
                    CompanionRole::Font => format!("{}.{}", plan.final_stem, cext),
                    _ => match &info.lang_tags {
                        Some(lang) => format!("{}.{}.{}", plan.final_stem, lang, cext),
                        None => format!("{}.{}", plan.final_stem, cext),
                    },
                };
                comp_plans.push((
                    sib.file_id.clone(),
                    sib.file_name.clone(),
                    info.role,
                    info.lang_tags,
                    target_name,
                    sib.parent_id.clone(),
                ));
            }
        }

        // 1) move companions in one batch; fall back to serial per-file moves on batch failure
        let mut move_ok: Vec<bool> = vec![true; comp_plans.len()];
        let mut comp_failures: Vec<String> = Vec::new();
        let need_move: Vec<usize> = comp_plans
            .iter()
            .enumerate()
            .filter(|(_, p)| p.5 != leaf_id)
            .map(|(i, _)| i)
            .collect();
        if !need_move.is_empty() {
            let ids: Vec<String> = need_move.iter().map(|&i| comp_plans[i].0.clone()).collect();
            match state.guangya.move_files(&ids, &leaf_id).await {
                Ok(()) => {}
                Err(e) => {
                    tracing::warn!("batch move companions failed, fallback per file: {e}");
                    for &i in &need_move {
                        match state
                            .guangya
                            .move_files(&[comp_plans[i].0.clone()], &leaf_id)
                            .await
                        {
                            Ok(()) => {}
                            Err(e2) => {
                                move_ok[i] = false;
                                comp_failures
                                    .push(format!("移动 {} 失败：{e2}", comp_plans[i].1));
                            }
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                    }
                }
            }
            for &i in &need_move {
                if move_ok[i] {
                    ctx.touch_dir(&comp_plans[i].5);
                }
            }
        }

        // 2) rename only when the name actually changes; strictly serial with a short gap
        let mut rename_ok: Vec<bool> = vec![true; comp_plans.len()];
        for i in 0..comp_plans.len() {
            if !move_ok[i] || comp_plans[i].1 == comp_plans[i].4 {
                continue;
            }
            match state.guangya.rename(&comp_plans[i].0, &comp_plans[i].4).await {
                Ok(()) => {}
                Err(e) => {
                    rename_ok[i] = false;
                    tracing::warn!("companion {} rename failed: {e}", comp_plans[i].1);
                    comp_failures.push(format!("重命名 {} 失败：{e}", comp_plans[i].1));
                }
            }
            // 串行逐个改名，留轻微间隔避免触发光鸭限流
            tokio::time::sleep(std::time::Duration::from_millis(180)).await;
        }
        for (i, (cfid, orig, role, lang, target, _src_parent)) in
            comp_plans.into_iter().enumerate()
        {
            comp_rows.push(CompanionRow {
                cloud_file_id: cfid,
                parent_id: leaf_id.clone(),
                original_name: orig,
                role: role.as_str().to_string(),
                lang: lang.unwrap_or_default(),
                target_name: target,
                moved: move_ok[i] && rename_ok[i],
            });
        }

        // 3) Sibling Fonts/ directory fonts move to <leaf>/Fonts/<original name> (batch move, serial fallback)
        if let Some(fdir) = sibling_dirs
            .iter()
            .find(|d| d.is_dir && subtitle::is_fonts_dir(&d.file_name))
        {
            match state.guangya.list_all(&fdir.file_id).await {
                Err(e) => {
                    comp_failures.push(format!("读取字体目录 {} 失败：{e}", fdir.file_name))
                }
                Ok(files) => {
                    let font_files: Vec<CloudFile> =
                        files.into_iter().filter(|f| !f.is_dir).collect();
                    if !font_files.is_empty() {
                        match mover::ensure_folder_path_cached(
                            &state.guangya,
                            &leaf_id,
                            &["Fonts".to_string()],
                            Some(ctx.dir_cache.as_ref()),
                        )
                        .await
                        {
                            Err(e) => comp_failures
                                .push(format!("准备字体目录 {} 失败：{e}", fdir.file_name)),
                            Ok(fonts_dir) => {
                                let font_ids: Vec<String> =
                                    font_files.iter().map(|f| f.file_id.clone()).collect();
                                let mut moved_flags = vec![true; font_files.len()];
                                match state.guangya.move_files(&font_ids, &fonts_dir.leaf_id).await {
                                    Ok(()) => {}
                                    Err(e) => {
                                        tracing::warn!(
                                            "batch move fonts failed, fallback per file: {e}"
                                        );
                                        for (i, f) in font_files.iter().enumerate() {
                                            match state
                                                .guangya
                                                .move_files(&[f.file_id.clone()], &fonts_dir.leaf_id)
                                                .await
                                            {
                                                Ok(()) => {}
                                                Err(e2) => {
                                                    moved_flags[i] = false;
                                                    comp_failures.push(format!(
                                                        "移动字体 {} 失败：{e2}",
                                                        f.file_name
                                                    ));
                                                }
                                            }
                                            tokio::time::sleep(std::time::Duration::from_millis(
                                                120,
                                            ))
                                            .await;
                                        }
                                    }
                                }
                                for (i, f) in font_files.iter().enumerate() {
                                    if moved_flags[i] {
                                        ctx.touch_dir(&f.parent_id);
                                    }
                                    comp_rows.push(CompanionRow {
                                        cloud_file_id: f.file_id.clone(),
                                        parent_id: fonts_dir.leaf_id.clone(),
                                        original_name: f.file_name.clone(),
                                        role: "font".into(),
                                        lang: String::new(),
                                        target_name: format!("Fonts/{}", f.file_name),
                                        moved: moved_flags[i],
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }

        // 4) single multi-row insert for all companion records
        if !comp_rows.is_empty() {
            let media_ids: Vec<i64> = comp_rows.iter().map(|_| media_id).collect();
            let cloud_ids: Vec<String> =
                comp_rows.iter().map(|r| r.cloud_file_id.clone()).collect();
            let parent_ids: Vec<String> = comp_rows.iter().map(|r| r.parent_id.clone()).collect();
            let original_names: Vec<String> =
                comp_rows.iter().map(|r| r.original_name.clone()).collect();
            let roles: Vec<String> = comp_rows.iter().map(|r| r.role.clone()).collect();
            let langs: Vec<String> = comp_rows.iter().map(|r| r.lang.clone()).collect();
            let target_names: Vec<String> =
                comp_rows.iter().map(|r| r.target_name.clone()).collect();
            let moved_flags: Vec<bool> = comp_rows.iter().map(|r| r.moved).collect();
            if let Err(e) = sqlx::query(
                "INSERT INTO companion_files (media_file_id, cloud_file_id, parent_id, original_name, role, lang_tags, target_name, moved) \
                 SELECT * FROM UNNEST($1::bigint[], $2::text[], $3::text[], $4::text[], $5::text[], $6::text[], $7::text[], $8::bool[])",
            )
            .bind(&media_ids)
            .bind(&cloud_ids)
            .bind(&parent_ids)
            .bind(&original_names)
            .bind(&roles)
            .bind(&langs)
            .bind(&target_names)
            .bind(&moved_flags)
            .execute(&state.pool)
            .await
            {
                tracing::warn!("insert companion rows failed: {e}");
                comp_failures.push(format!("写入伴随文件记录失败：{e}"));
            }
        }

        if !comp_failures.is_empty() {
            let detail = comp_failures.join("；");
            let msg = format!(
                "《{}》{} 有 {} 个伴随文件未完成移动/改名：{detail}",
                plan.work_title,
                plan.final_name,
                comp_failures.len()
            );
            tracing::warn!("{msg}");
            log_activity(
                state,
                "error",
                "place",
                &msg,
                Some(json!({
                    "mediaId": media_id,
                    "workId": plan.work_id,
                    "failures": comp_failures,
                })),
            )
            .await;
            let title = format!("《{}》伴随文件处理失败", plan.work_title);
            if let Err(e) =
                alert_once(state, "companion_failed", Some(plan.work_id), &title, &msg).await
            {
                tracing::warn!("create companion failure alert failed: {e}");
            }
        }

        // 空目录清理延迟到扫描结束按需执行，避免每个文件全量遍历云盘目录树
        Ok(())
    }
    .await;

    match placement {
        Ok(()) => {
            works::emit_work(state, plan.work_id).await;
            let status = works::evaluate_work(&state.pool, plan.work_id)
                .await
                .map(|s| if s.complete { "staged" } else { "incomplete" })
                .unwrap_or("incomplete");
            let log_kind = works::get_work(&state.pool, plan.work_id)
                .await
                .map(|w| w.kind)
                .unwrap_or_else(|_| {
                    if plan.tmdb_type == "tv" { "tv".to_string() } else { "movie".to_string() }
                });
            let log_target = crate::models::relative_target_dir(
                &log_kind,
                &plan.category,
                &plan.segments,
            );
            log_activity(
                state,
                "info",
                "place",
                &format!(
                    "《{}》{} → {}/{}",
                    plan.work_title,
                    row.name,
                    if status == "staged" { "中转站" } else { "不完整目录" },
                    log_target
                ),
                Some(json!({
                    "mediaId": media_id,
                    "workId": plan.work_id,
                    "targetDir": log_target,
                    "targetName": plan.final_name,
                })),
            )
            .await;
            Ok(())
        }
        Err(e) => {
            // 主 DB 事务已回滚（不会残留 present=true）；清理本次处理新建但没有任何已就绪条目的空作品。
            let present_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM work_items WHERE work_id = $1 AND present = true")
                    .bind(plan.work_id)
                    .fetch_one(&state.pool)
                    .await
                    .unwrap_or(0);
            if present_count == 0 {
                let _ = sqlx::query("DELETE FROM works WHERE id = $1 AND status <> 'library'")
                    .bind(plan.work_id)
                    .execute(&state.pool)
                    .await;
            }
            Err(ProcessFail {
                code: "transfer_failed",
                reason: e.to_string(),
                candidates: None,
            })
        }
    }
}

async fn fail_media_file(
    state: &AppState,
    ctx: &ScanContext,
    media_id: i64,
    file: &CloudFile,
    code: &str,
    reason: &str,
    candidates: Option<Vec<Candidate>>,
    siblings: &[CloudFile],
) -> AppResult<()> {
    let dirs = settings::load_directories(&state.pool).await?;
    let sub = match code {
        "probe_failed" => "probe_failed",
        "unmatched" | "parse_failed" => "unmatched",
        "duplicate" => "duplicate",
        "transfer_failed" => "transfer_failed",
        _ => "error",
    };
    let mut new_parent: Option<String> = None;
    if let Some(failed) = dirs.get(FlowDir::Failed) {
        let moved = async {
            let ensured = mover::ensure_folder_path_cached(
                &state.guangya,
                &failed.id,
                &[sub.to_string()],
                Some(ctx.dir_cache.as_ref()),
            )
            .await?;
            let mut ids = vec![file.file_id.clone()];
            let mut source_dirs = vec![file.parent_id.clone()];
            let video_stem = subtitle::stem_of(&file.file_name);
            for s in siblings {
                if s.file_id != file.file_id
                    && !s.is_dir
                    && subtitle::classify_companion(&s.file_name, video_stem).is_some()
                {
                    ids.push(s.file_id.clone());
                    source_dirs.push(s.parent_id.clone());
                }
            }
            state.guangya.move_files(&ids, &ensured.leaf_id).await?;
            Ok::<(String, Vec<String>), AppError>((ensured.leaf_id, source_dirs))
        }
        .await;
        match moved {
            Ok((lid, source_dirs)) => {
                new_parent = Some(lid);
                for d in &source_dirs {
                    ctx.touch_dir(d);
                }
            }
            Err(e) => tracing::warn!("move failed file to failed dir failed: {e}"),
        }
    }
    let candidates_val = candidates.and_then(|c| serde_json::to_value(c).ok());
    if let Some(np) = &new_parent {
        sqlx::query(
            "UPDATE media_files SET status = 'failed', failure_code = $1, failure_reason = $2, \
             candidates = COALESCE($3, candidates), parent_id = $4, work_id = NULL, work_item_id = NULL, updated_at = now() WHERE id = $5",
        )
        .bind(code)
        .bind(reason)
        .bind(&candidates_val)
        .bind(np)
        .bind(media_id)
        .execute(&state.pool)
        .await?;
    } else {
        sqlx::query(
            "UPDATE media_files SET status = 'failed', failure_code = $1, failure_reason = $2, \
             candidates = COALESCE($3, candidates), work_id = NULL, work_item_id = NULL, updated_at = now() WHERE id = $4",
        )
        .bind(code)
        .bind(reason)
        .bind(&candidates_val)
        .bind(media_id)
        .execute(&state.pool)
        .await?;
    }
    log_activity(
        state,
        "warn",
        "failed",
        &format!("{} 处理失败（{code}）：{reason}", file.file_name),
        Some(json!({ "mediaId": media_id, "code": code })),
    )
    .await;
    Ok(())
}

/// Manual re-match (forced TMDB entity) or plain retry of a media file.
/// Works for failed files as well as already placed files (incomplete / staged / library):
/// the file is detached from its old work (old work is deleted when it has no files left, its
/// empty cloud folders are cleaned up later), then re-processed with the forced TMDB entity.
/// For `tv`, season and episode are resolved from arguments first, then from the filename parse.
pub async fn rematch_media(
    state: &AppState,
    media_id: i64,
    forced: bool,
    tmdb_type: Option<&str>,
    tmdb_id: Option<i64>,
    season: Option<i32>,
    episode: Option<i32>,
) -> AppResult<MediaFileRow> {
    let row = get_media(state, media_id).await?;
    let mut ctx = ScanContext::load(state).await?;
    // 跨重匹配任务共享进程级目录缓存，避免每个任务重复 list 相同分类/作品/季目录
    ctx.dir_cache = state.dir_cache.clone();
    for f in FlowDir::ALL {
        ctx.dirs.require_flow(f)?;
    }

    if forced {
        let ty = tmdb_type.unwrap_or("");
        let id = tmdb_id.unwrap_or(0);
        if (ty != "movie" && ty != "tv") || id <= 0 {
            return Err(AppError::bad("请提供有效的 tmdbType（movie/tv）与 tmdbId"));
        }
        let (eff_season, eff_episode) = if ty == "tv" {
            let parsed_existing: Option<ParsedMedia> = row
                .parsed
                .clone()
                .and_then(|v| serde_json::from_value(v).ok());
            let s = season.or(parsed_existing.as_ref().and_then(|p| p.season));
            let e = episode.or(parsed_existing.as_ref().and_then(|p| p.episode));
            match (s, e) {
                (Some(s), Some(e)) if s >= 0 && e >= 0 => (Some(s), Some(e)),
                _ => return Err(AppError::bad("剧集重匹配必须指定季（season）和集（episode）")),
            }
        } else {
            (None, None)
        };

        // Validate the TMDB entity before detaching the file from its current work.
        if ty == "movie" {
            ctx.tmdb
                .movie_detail(id)
                .await
                .map_err(|e| AppError::bad(format!("无法获取 TMDB 电影 {id}：{e}")))?;
        } else {
            ctx.tmdb
                .tv_detail(id)
                .await
                .map_err(|e| AppError::bad(format!("无法获取 TMDB 剧集 {id}：{e}")))?;
        }

        detach_from_work(state, &row).await?;

        sqlx::query(
            "UPDATE media_files SET forced = true, tmdb_type = $1, tmdb_id = $2, season_number = $3, episode_number = $4, \
             episode_end = NULL, status = 'pending', failure_code = NULL, failure_reason = NULL, \
             work_id = NULL, work_item_id = NULL, updated_at = now() WHERE id = $5",
        )
        .bind(ty)
        .bind(id)
        .bind(eff_season)
        .bind(eff_episode)
        .bind(media_id)
        .execute(&state.pool)
        .await?;
    } else {
        // Retry keeps the previous forced choice (if any); plain failed files stay non-forced and get re-searched.
        detach_from_work(state, &row).await?;
        sqlx::query(
            "UPDATE media_files SET status = 'pending', failure_code = NULL, failure_reason = NULL, updated_at = now() WHERE id = $1",
        )
        .bind(media_id)
        .execute(&state.pool)
        .await?;
    }

    let row = get_media(state, media_id).await?;
    let cloud_file = CloudFile {
        file_id: row.cloud_file_id.clone(),
        parent_id: row.parent_id.clone(),
        file_name: row.name.clone(),
        file_size: row.size,
        gcid: String::new(),
        res_type: 1,
        is_dir: false,
        ctime: 0,
        utime: 0,
    };
    let children = state
        .guangya
        .list_all(&row.parent_id)
        .await
        .map_err(|e| AppError::upstream(format!("读取文件所在目录失败：{e}")))?;
    let siblings: Vec<CloudFile> = children.iter().filter(|c| !c.is_dir).cloned().collect();
    let sib_dirs: Vec<CloudFile> = children.into_iter().filter(|c| c.is_dir).collect();
    let _ = process_media_file(state, &ctx, media_id, &cloud_file, &siblings, &sib_dirs, "").await?;
    get_media(state, media_id).await
}

/// 启动「全部重试」：对当前 status='failed' 的全部媒体文件逐个重试（后台任务，进度供前端右下角悬浮展示）。
/// 重试逻辑与单条「重试」一致（保留之前的强制匹配选择，否则重新解析并搜索 TMDB）。
pub async fn start_retry_all_failed(state: AppState) -> AppResult<crate::ops::JobView> {
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM media_files WHERE status = 'failed' ORDER BY updated_at DESC, id DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    if ids.is_empty() {
        return Err(AppError::bad("当前没有失败项"));
    }
    let total = ids.len() as i64;
    let (job, created) = crate::ops::create_job(
        &state,
        "retry_all_failed",
        format!("全部重试（{total} 个失败项）"),
        total,
        Some("retry_all_failed".into()),
        json!({ "count": total }),
    )
    .await?;
    if created {
        let st = state.clone();
        let jid = job.id.clone();
        tokio::spawn(async move {
            run_retry_all_failed(st, jid, ids).await;
        });
    }
    Ok(job)
}

async fn run_retry_all_failed(state: AppState, job_id: String, ids: Vec<i64>) {
    // 与扫描/确认/删除/单条重匹配等共用全局云盘写串行闸门，整批执行期间不再并发其它云盘写操作
    let _gate = state.cloud_write_gate.clone().acquire_owned().await.ok();
    let total = ids.len() as i64;
    let mut processed: i64 = 0;
    let mut succeeded: i64 = 0;
    let mut failed: i64 = 0;
    for id in ids {
        let name: String = sqlx::query_scalar::<_, String>("SELECT name FROM media_files WHERE id = $1")
            .bind(id)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        if !name.is_empty() {
            crate::ops::update_job(&state, &job_id, |j| j.current = name.clone()).await;
        }
        let status: Option<String> = sqlx::query_scalar::<_, String>(
            "SELECT status FROM media_files WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten();
        match status.as_deref() {
            Some("failed") => {
                match rematch_media(&state, id, false, None, None, None, None).await {
                    Ok(row)
                        if row.status != "failed"
                            && row.status != "pending"
                            && row.status != "probing" =>
                    {
                        succeeded += 1;
                    }
                    Ok(_) => {
                        failed += 1;
                    }
                    Err(e) => {
                        failed += 1;
                        // rematch_media 先把状态置为 pending 后再处理；出错时兜底标回 failed，避免条目滞留 pending
                        let reason = format!("重试异常：{e}");
                        let _ = sqlx::query(
                            "UPDATE media_files SET status = 'failed', failure_code = COALESCE(failure_code, 'error'), \
                             failure_reason = $1, updated_at = now() WHERE id = $2 AND status IN ('pending', 'probing')",
                        )
                        .bind(&reason)
                        .bind(id)
                        .execute(&state.pool)
                        .await;
                    }
                }
            }
            None => {
                // 记录已被删除，跳过
            }
            Some(_) => {
                // 运行期间已被单条重试/手动匹配处理（不再是 failed），跳过避免重复处理
            }
        }
        processed += 1;
        crate::ops::update_job(&state, &job_id, |j| {
            j.processed = processed;
            j.succeeded = succeeded;
            j.failed = failed;
            j.current.clear();
        })
        .await;
    }
    crate::ops::update_job(&state, &job_id, |j| j.current = "清理空目录…".into()).await;
    let _ = works::cleanup_flow_dirs(&state).await;
    let status = crate::ops::final_status(succeeded, failed);
    let msg = format!("全部重试完成：成功 {succeeded}，仍失败 {failed}");
    crate::ops::finish_job(
        &state,
        &job_id,
        status,
        msg.clone(),
        json!({ "total": total, "succeeded": succeeded, "failed": failed }),
    )
    .await;
    let level = if failed > 0 { "warn" } else { "info" };
    log_activity(
        &state,
        level,
        "retry",
        &msg,
        Some(json!({ "total": total, "succeeded": succeeded, "failed": failed })),
    )
    .await;
}

/// Detaches a media file from its work before re-matching: releases the work item, deletes the work
/// when no other files remain, and clears the previous companion records (rebuilt on re-placement).
async fn detach_from_work(state: &AppState, row: &MediaFileRow) -> AppResult<()> {
    let mut needs_location_sync = false;
    let mut old_work_id = None;
    let mut tx = state.pool.begin().await?;
    if let Some(work_id) = row.work_id {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM works WHERE id = $1)")
                .bind(work_id)
                .fetch_one(&mut *tx)
                .await?;
        if exists {
            sqlx::query(
                "UPDATE work_items SET present = false, media_file_id = NULL, updated_at = now() WHERE media_file_id = $1",
            )
            .bind(row.id)
            .execute(&mut *tx)
            .await?;
            let remaining: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM work_items WHERE work_id = $1 AND present = true",
            )
            .bind(work_id)
            .fetch_one(&mut *tx)
            .await
            .unwrap_or(0);
            if remaining == 0 {
                sqlx::query("DELETE FROM works WHERE id = $1")
                    .bind(work_id)
                    .execute(&mut *tx)
                    .await?;
                tracing::info!(
                    "work {work_id} removed after its last file was detached for re-match"
                );
            } else {
                needs_location_sync = true;
                old_work_id = Some(work_id);
            }
        }
    }
    sqlx::query("DELETE FROM companion_files WHERE media_file_id = $1")
        .bind(row.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    if needs_location_sync {
        if let Some(work_id) = old_work_id {
            let _ = works::sync_work_location(state, work_id).await;
            works::emit_work(state, work_id).await;
        }
    }
    Ok(())
}

/// Used by the scheduled job: sync all non-library works.
pub async fn refresh_all(state: &AppState) -> AppResult<(usize, usize)> {
    works::refresh_all_incomplete(state).await
}

pub fn _unused_sync_marker(_: SyncSummary) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alias_titles_resolve_english_filename_to_localized_tv() {
        let queries = vec!["GIRLS BAND CRY".to_string()];
        // 仅有 zh-CN 本地化标题 + 日文原名时得 0 分（修复前无法匹配的原因）
        let base = score_title(&queries, "少女乐队的呐喊", "ガールズバンドクライ");
        assert_eq!(base, 0.0);
        // 加入 TMDB alternative_titles / translations 中的英文名后可以匹配
        let aliases = vec![
            "哭泣少女乐队".to_string(),
            "Girls Band Cry".to_string(),
            "GIRLS BAND CRY".to_string(),
        ];
        let score = score_candidate_title(&queries, "少女乐队的呐喊", "ガールズバンドクライ", &aliases);
        assert_eq!(score, 1.0);
    }

    #[test]
    fn alias_score_keeps_primary_title_match() {
        let queries = vec!["Breaking Bad".to_string()];
        let aliases = vec!["绝命毒师".to_string()];
        assert_eq!(
            score_candidate_title(&queries, "Breaking Bad", "Breaking Bad", &aliases),
            1.0
        );
    }

    fn wi(season: i32, ep: i32) -> WorkItemRow {
        WorkItemRow {
            id: i64::from(season) * 1000 + i64::from(ep),
            work_id: 1,
            kind: "episode".into(),
            tmdb_id: Some(1),
            season_number: Some(season),
            episode_number: Some(ep),
            title: String::new(),
            air_date: None,
            released: true,
            ignored: false,
            present: false,
            media_file_id: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    fn cand(id: i64, score: f64, popularity: f64) -> Candidate {
        Candidate {
            tmdb_type: "tv".into(),
            tmdb_id: id,
            title: format!("t{id}"),
            original_title: String::new(),
            year: Some(2021),
            overview: None,
            poster_path: None,
            score,
            popularity: Some(popularity),
        }
    }

    #[test]
    fn remap_cumulative_season_episode_numbers() {
        // 分季且集号跨季累计：S2 [13] → S2E01
        let mut many: Vec<WorkItemRow> = (1..=12).map(|e| wi(1, e)).collect();
        many.extend((1..=12).map(|e| wi(2, e)));
        assert_eq!(remap_missing_tv_target(&many, 2, 13, 13), Some((2, 1, 1)));
        assert_eq!(remap_missing_tv_target(&many, 2, 13, 14), Some((2, 1, 2)));
        assert_eq!(remap_missing_tv_target(&many, 2, 25, 25), None);
    }

    #[test]
    fn remap_single_tmdb_season_marks_s2_to_season_one() {
        // TMDB 只有一季 24 集，发布标为 S2 但集号 13-24 连续
        let items: Vec<WorkItemRow> = (1..=24).map(|e| wi(1, e)).collect();
        assert_eq!(remap_missing_tv_target(&items, 2, 13, 13), Some((1, 13, 13)));
        // 多季作品没有分季缺失时不做单季回退
        let mut multi = items.clone();
        multi.extend((1..=12).map(|e| wi(2, e)));
        assert_eq!(remap_missing_tv_target(&multi, 3, 1, 1), None);
    }

    #[test]
    fn episode_targets_support_jjk_grouped_cumulative_numbers() {
        let mut items: Vec<WorkItemRow> = (1..=24).map(|e| wi(1, e)).collect();
        items.extend((1..=23).map(|e| wi(2, e)));
        items.extend((1..=12).map(|e| wi(3, e)));
        assert_eq!(remap_missing_tv_target(&items, 3, 48, 48), Some((3, 1, 1)));
        assert_eq!(remap_missing_tv_target(&items, 2, 25, 25), Some((2, 1, 1)));
        // 未标季号且集号跨过 S1 上限 → 视为累计集号落入 S2
        assert_eq!(remap_missing_tv_target(&items, 1, 25, 25), Some((2, 1, 1)));
        assert_eq!(remap_missing_tv_target(&items, 1, 60, 60), None);
    }

    #[test]
    fn remap_default_season_overflow_into_split_season() {
        // 文件 01-25 未标季号（解析为 S1），TMDB 分为 S1 12 集 + S2 13 集
        let mut items: Vec<WorkItemRow> = (1..=12).map(|e| wi(1, e)).collect();
        items.extend((1..=13).map(|e| wi(2, e)));
        assert_eq!(remap_missing_tv_target(&items, 1, 13, 13), Some((2, 1, 1)));
        assert_eq!(remap_missing_tv_target(&items, 1, 25, 25), Some((2, 13, 13)));
        assert_eq!(remap_missing_tv_target(&items, 1, 26, 26), None);
    }

    #[test]
    fn decide_breaks_exact_score_tie_by_popularity() {
        let cs = vec![cand(129637, 1.0, 3.1552), cand(123876, 1.0, 20.45)];
        assert!(matches!(decide(&cs, 0.9), MatchDecision::Matched(123876)));
        // 热度接近时仍视为多候选歧义，不擅自选择
        let cs2 = vec![cand(1, 1.0, 5.0), cand(2, 1.0, 6.0)];
        assert!(matches!(decide(&cs2, 0.9), MatchDecision::Failed { .. }));
    }

    #[test]
    fn inherit_season_from_parent_folder_variants() {
        // Dandadan S2 文件夹内文件仅标 [13]，从目录继承 S2 后可累计集号重映射到 S2E01
        let mut parsed = parser::parse_filename("[Nekomoe kissaten&VCB-Studio] Dandadan [13][Ma10p_1080p]");
        assert_eq!(parsed.season, Some(1));
        assert!(!parsed.season_explicit);
        inherit_season_from_path(
            &mut parsed,
            "inbox/[Nekomoe kissaten&VCB-Studio] Dandadan S2 [Ma10p_1080p]",
        );
        assert_eq!(parsed.season, Some(2));
        assert!(parsed.season_explicit);

        // Season 2 目录 + 无季标文件名
        let mut p2 = parser::parse_filename("Show [03][Ma10p_1080p]");
        inherit_season_from_path(&mut p2, "inbox/Show Season 02 [Ma10p_1080p]");
        assert_eq!(p2.season, Some(2));

        // 文件名已有显式季标时不被父目录覆盖
        let mut p3 = parser::parse_filename("Show S01E05 [1080p]");
        inherit_season_from_path(&mut p3, "inbox/Show Season 2 [Ma10p_1080p]");
        assert_eq!(p3.season, Some(1));
        assert_eq!(p3.episode, Some(5));

        // 继承 S2 后，累计集号 [13] 可重映射到分季后的 S2E01
        let mut items: Vec<WorkItemRow> = (1..=12).map(|e| wi(1, e)).collect();
        items.extend((1..=12).map(|e| wi(2, e)));
        assert_eq!(
            remap_missing_tv_target(&items, parsed.season.unwrap(), parsed.episode.unwrap(), parsed.episode.unwrap()),
            Some((2, 1, 1))
        );
    }

    #[test]
    fn augment_queries_from_parent_folder_name() {
        let mut parsed = parser::parse_filename(
            "[Nekomoe kissaten&VCB-Studio] Komi-san S2 [13][Ma10p_1080p][x265_flac_aac]",
        );
        assert_eq!(parsed.title, "Komi-san");
        assert_eq!(parsed.season, Some(2));
        assert_eq!(parsed.episode, Some(13));
        augment_queries_from_path(
            &mut parsed,
            "/inbox/[VCB-Studio] Komi-san/[Nekomoe kissaten&VCB-Studio] Komi-san wa, Komyushou Desu. S2 [Ma10p_1080p]/[Nekomoe kissaten&VCB-Studio] Komi-san S2 [13][Ma10p_1080p][x265_flac_aac].mkv",
        );
        assert!(
            parsed
                .title_queries
                .iter()
                .any(|q| q == "Komi-san wa, Komyushou Desu"),
            "{:?}",
            parsed.title_queries
        );
        // 目录补充查询不应重复已有标题
        assert_eq!(
            parsed
                .title_queries
                .iter()
                .filter(|q| norm_title(q) == norm_title("Komi-san"))
                .count(),
            1
        );
    }
}
