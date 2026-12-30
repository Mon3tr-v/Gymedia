use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;

use crate::crypto::{decrypt_secret, encrypt_secret, CryptoKeys, PREFIX_V1};
use crate::error::{AppError, AppResult};
use crate::media::classify::ClassificationSettings;

// ---------- Directory references ----------

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DirRef {
    pub id: String,
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FlowDir {
    Inbox,
    Staging,
    Incomplete,
    Failed,
    Library,
}

impl FlowDir {
    pub const ALL: [FlowDir; 5] = [
        FlowDir::Inbox,
        FlowDir::Staging,
        FlowDir::Incomplete,
        FlowDir::Failed,
        FlowDir::Library,
    ];

    pub fn key(&self) -> &'static str {
        match self {
            FlowDir::Inbox => "inbox",
            FlowDir::Staging => "staging",
            FlowDir::Incomplete => "incomplete",
            FlowDir::Failed => "failed",
            FlowDir::Library => "library",
        }
    }

    pub fn dir_name(&self) -> &'static str {
        self.key()
    }

    #[allow(dead_code)]
    pub fn from_status(status: &str) -> Option<FlowDir> {
        match status {
            "staged" => Some(FlowDir::Staging),
            "incomplete" => Some(FlowDir::Incomplete),
            "library" => Some(FlowDir::Library),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Directories {
    pub root: Option<DirRef>,
    pub inbox: Option<DirRef>,
    pub staging: Option<DirRef>,
    pub incomplete: Option<DirRef>,
    pub failed: Option<DirRef>,
    pub library: Option<DirRef>,
}

impl Directories {
    pub fn get(&self, flow: FlowDir) -> Option<&DirRef> {
        match flow {
            FlowDir::Inbox => self.inbox.as_ref(),
            FlowDir::Staging => self.staging.as_ref(),
            FlowDir::Incomplete => self.incomplete.as_ref(),
            FlowDir::Failed => self.failed.as_ref(),
            FlowDir::Library => self.library.as_ref(),
        }
    }

    pub fn set(&mut self, flow: FlowDir, dir: Option<DirRef>) {
        match flow {
            FlowDir::Inbox => self.inbox = dir,
            FlowDir::Staging => self.staging = dir,
            FlowDir::Incomplete => self.incomplete = dir,
            FlowDir::Failed => self.failed = dir,
            FlowDir::Library => self.library = dir,
        }
    }

    /// Returns an error if any flow directory is missing.
    pub fn require_flow(&self, flow: FlowDir) -> AppResult<&DirRef> {
        self.get(flow).ok_or_else(|| {
            AppError::bad(format!(
                "目录 {} 尚未配置，请先在「设置 → 目录配置」中完成配置",
                flow.dir_name()
            ))
        })
    }
}

// ---------- TMDB + proxy ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProxySettings {
    pub enabled: bool,
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

impl Default for ProxySettings {
    fn default() -> Self {
        Self {
            enabled: false,
            scheme: "http".into(),
            host: String::new(),
            port: 7890,
            username: String::new(),
            password: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TmdbSettings {
    pub api_key: String,
    pub language: String,
    pub region: String,
    pub proxy: ProxySettings,
}

impl Default for TmdbSettings {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            language: "zh-CN".into(),
            region: "CN".into(),
            proxy: ProxySettings::default(),
        }
    }
}

// ---------- Scan ----------

pub const DEFAULT_SKIP_DIRS: &[&str] = &[
    "CDs", "SPs", "Scans", "Extras", "Bonus", "OST", "Menu", "NCOP", "NCED", "PV", "CM",
    "Samples", "Fonts", "Subs", "Storyboards",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ScanSettings {
    pub skip_dirs: Vec<String>,
    pub min_match_score: f64,
    pub ffprobe_path: String,
    pub probe_timeout_secs: u64,
    pub refresh_hours: u64,
}

impl Default for ScanSettings {
    fn default() -> Self {
        Self {
            skip_dirs: DEFAULT_SKIP_DIRS.iter().map(|s| s.to_string()).collect(),
            min_match_score: 0.72,
            ffprobe_path: "ffprobe".into(),
            probe_timeout_secs: 90,
            refresh_hours: 6,
        }
    }
}

// ---------- Naming ----------

pub fn default_movie_folder() -> String {
    "{title} ({year}) [tmdb-{tmdbid}]".into()
}
pub fn default_movie_file() -> String {
    "{title} ({year}) - {resolution} {video_codec} {audio_codec} {hdr}".into()
}
pub fn default_collection_folder() -> String {
    "{collection} [tmdb-{collection_tmdbid}]".into()
}
pub fn default_collection_movie_folder() -> String {
    "{title} ({year}) [tmdb-{tmdbid}]".into()
}
pub fn default_tv_folder() -> String {
    "{title} ({year}) [tmdb-{tmdbid}]".into()
}
pub fn default_season_folder() -> String {
    "Season {season:02}".into()
}
pub fn default_episode_file() -> String {
    "{title} - S{season:02}E{episode:02} - {episode_title} - {resolution} {video_codec} {audio_codec} {hdr}".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NamingSettings {
    pub movie_folder: String,
    pub movie_file: String,
    pub collection_folder: String,
    pub collection_movie_folder: String,
    pub tv_folder: String,
    pub season_folder: String,
    pub episode_file: String,
}

impl Default for NamingSettings {
    fn default() -> Self {
        Self {
            movie_folder: default_movie_folder(),
            movie_file: default_movie_file(),
            collection_folder: default_collection_folder(),
            collection_movie_folder: default_collection_movie_folder(),
            tv_folder: default_tv_folder(),
            season_folder: default_season_folder(),
            episode_file: default_episode_file(),
        }
    }
}

// ---------- STRM / Emby 反代 ----------

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct StrmSource {
    pub id: String,
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StrmSettings {
    /// 本地数据目录（容器内路径），STRM 输出到 `<dataDir>/strm`
    pub data_dir: String,
    /// 外部可访问的 Gymedia 地址（Emby 与播放器都能访问），用于生成 /playgy 播放入口
    pub base_url: String,
    /// 需要生成 STRM 的云盘目录（可多选）
    pub sources: Vec<StrmSource>,
    /// 字幕同步（固定开启）
    pub sync_subtitles: bool,
    /// 同步字体目录（Fonts）
    pub sync_fonts: bool,
    /// 同步外部音轨文件
    pub sync_audio: bool,
    /// 作品确认入库后自动在后台同步 STRM（同步内容跟随下方各开关）
    pub auto_sync_library: bool,
    /// 同步 NFO / 图片等额外文件
    pub sync_extras: bool,
    /// 同步 ASS/SSA 字幕时将用到的字体子集化并内嵌到字幕 [Fonts] 段
    pub embed_ass_fonts: bool,
    /// 本地字体目录（容器内路径，留空表示不启用；Docker 通过映射挂入）
    pub local_font_dir: String,
    /// Emby 上游地址（内置反代目标）
    pub emby_url: String,
    /// Emby 中看到的数据目录路径（留空 = 与 dataDir 相同）
    pub emby_data_dir: String,
    /// Emby API Key（旧版兼容字段，加密存储）：反代直链/中继已改为只校验调用方自己的 Emby Token，
    /// 不再使用此 Key 为无 Token 请求查询条目；保留以兼容已有配置与设置 API，可留空。
    pub emby_api_key: String,
}

impl Default for StrmSettings {
    fn default() -> Self {
        Self {
            data_dir: "/data".into(),
            base_url: String::new(),
            sources: Vec::new(),
            sync_subtitles: true,
            sync_fonts: false,
            sync_audio: false,
            sync_extras: false,
            embed_ass_fonts: false,
            local_font_dir: "/fonts".into(),
            auto_sync_library: true,
            emby_url: String::new(),
            emby_data_dir: String::new(),
            emby_api_key: String::new(),
        }
    }
}

/// 规范化并校验 STRM 设置（不处理 embyApiKey 的保留逻辑，由 API 层合并）。
pub fn normalize_strm_settings(s: &StrmSettings) -> AppResult<StrmSettings> {
    let mut out = s.clone();

    let data_dir = s.data_dir.trim().trim_end_matches('/').to_string();
    let data_dir = if data_dir.is_empty() { "/data".to_string() } else { data_dir };
    if !data_dir.starts_with('/') || data_dir.split('/').any(|c| c == "..") {
        return Err(AppError::bad("数据目录必须是绝对路径，且不能包含 .."));
    }
    out.data_dir = data_dir;

    out.base_url = s.base_url.trim().trim_end_matches('/').to_string();
    if !out.base_url.is_empty() {
        let lower = out.base_url.to_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            return Err(AppError::bad("外部访问地址需以 http:// 或 https:// 开头"));
        }
    }

    out.emby_url = s.emby_url.trim().trim_end_matches('/').to_string();
    if !out.emby_url.is_empty() {
        let lower = out.emby_url.to_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            return Err(AppError::bad("Emby 地址需以 http:// 或 https:// 开头"));
        }
    }

    let emby_data_dir = s.emby_data_dir.trim().trim_end_matches('/').to_string();
    if !emby_data_dir.is_empty() && (!emby_data_dir.starts_with('/') || emby_data_dir.split('/').any(|c| c == "..")) {
        return Err(AppError::bad("Emby 数据目录必须是绝对路径，且不能包含 .."));
    }
    out.emby_data_dir = emby_data_dir;

    // 本地字体目录：可留空（不启用）；非空需为绝对路径（Unix `/...` 或 Windows 盘符路径），不允许 `..`
    let local_font_dir = s.local_font_dir.trim().to_string();
    if !local_font_dir.is_empty() {
        let bytes = local_font_dir.as_bytes();
        let unix_abs = local_font_dir.starts_with('/');
        let win_abs = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'/' | b'\\');
        if !unix_abs && !win_abs {
            return Err(AppError::bad("本地字体目录需为绝对路径，留空表示不启用"));
        }
        if local_font_dir.split(['/', '\\']).any(|c| c == "..") {
            return Err(AppError::bad("本地字体目录不能包含 .."));
        }
        if local_font_dir == "/" || (win_abs && local_font_dir.trim_end_matches(['/', '\\']).len() == 2) {
            return Err(AppError::bad("本地字体目录不能为根目录"));
        }
    }
    out.local_font_dir = local_font_dir.trim_end_matches(['/', '\\']).to_string();

    // 字幕同步固定开启
    out.sync_subtitles = true;

    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut sources = Vec::with_capacity(s.sources.len());
    for (idx, src) in s.sources.iter().enumerate() {
        let id = src.id.trim().to_string();
        let path = src.path.trim().to_string();
        let name = src.name.trim().trim_end_matches('.').trim().to_string();
        let label = format!("第 {} 个源目录", idx + 1);
        if id.is_empty() {
            return Err(AppError::bad(format!("{label}：缺少云盘目录 ID")));
        }
        if name.is_empty() {
            return Err(AppError::bad(format!("{label}：目录名为空")));
        }
        if name == "." || name == ".." || name.chars().count() > 80 {
            return Err(AppError::bad(format!("{label}：目录名无效")));
        }
        if name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        {
            return Err(AppError::bad(format!("{label}：目录名「{name}」包含非法字符")));
        }
        if !seen.insert(name.to_lowercase()) {
            return Err(AppError::bad(format!("源目录名「{name}」重复，请移除重复目录")));
        }
        sources.push(StrmSource { id, name, path });
    }
    out.sources = sources;
    Ok(out)
}

// ---------- Aggregate ----------

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub tmdb: TmdbSettings,
    pub scan: ScanSettings,
    pub directories: Directories,
    pub naming: NamingSettings,
    pub classification: ClassificationSettings,
    pub strm: StrmSettings,
}

// ---------- Guangya session ----------

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct GuangyaSession {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: Option<i64>,
    /// Raw `/v1/user/me` response (or normalized user object).
    pub user: Option<Value>,
    pub logged_in_at: Option<i64>,
}

impl GuangyaSession {
    pub fn logged_in(&self) -> bool {
        !self.access_token.is_empty()
    }
}

// ---------- Low level storage helpers ----------

pub async fn get_raw(pool: &PgPool, key: &str) -> AppResult<Option<Value>> {
    let row: Option<(Value,)> = sqlx::query_as("SELECT value FROM settings WHERE key = $1")
        .bind(key)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|r| r.0))
}

pub async fn set_raw(pool: &PgPool, key: &str, value: Value) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO settings (key, value, updated_at) VALUES ($1, $2, now()) \
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
    )
    .bind(key)
    .bind(value)
    .execute(pool)
    .await?;
    Ok(())
}

/// 严格解析已存在的设置 JSON：缺失（None）才使用默认值；已存储但损坏/结构不兼容时返回错误，
/// 不再静默回退默认值（例如 strm.sources 解析失败回退为空会导致同步误删全部 STRM 与索引）。
fn parse_setting<T: DeserializeOwned + Default>(v: Option<Value>, key: &str) -> AppResult<T> {
    match v {
        Some(v) => serde_json::from_value(v).map_err(|e| {
            let msg = format!(
                "设置项 {key} 数据损坏，无法解析（已拒绝静默回退默认值以免误删配置/STRM）：{e}"
            );
            tracing::error!("{msg}");
            AppError::internal(msg)
        }),
        None => Ok(T::default()),
    }
}

fn decrypt_secret_field(keys: &CryptoKeys, stored: &str, label: &str) -> AppResult<String> {
    decrypt_secret(keys, stored).map_err(|e| {
        let msg = format!("解密 {label} 失败（请确认 APP_SECRET 未被更改或密文未损坏）：{e}");
        tracing::error!("{msg}");
        AppError::internal(msg)
    })
}

fn encrypt_secret_field(settings_key: &[u8; 32], plain: &str, label: &str) -> AppResult<String> {
    encrypt_secret(settings_key, plain).map_err(|e| {
        let msg = format!("加密 {label} 失败：{e}");
        tracing::error!("{msg}");
        AppError::internal(msg)
    })
}

pub fn decrypt_tmdb(keys: &CryptoKeys, tmdb: &mut TmdbSettings) -> AppResult<()> {
    tmdb.api_key = decrypt_secret_field(keys, &tmdb.api_key, "TMDB API Key")?;
    tmdb.proxy.password = decrypt_secret_field(keys, &tmdb.proxy.password, "TMDB 代理密码")?;
    Ok(())
}

pub fn encrypt_tmdb(keys: &CryptoKeys, tmdb: &TmdbSettings) -> AppResult<TmdbSettings> {
    let mut out = tmdb.clone();
    out.api_key = encrypt_secret_field(&keys.settings, &tmdb.api_key, "TMDB API Key")?;
    out.proxy.password = encrypt_secret_field(&keys.settings, &tmdb.proxy.password, "TMDB 代理密码")?;
    Ok(out)
}

pub async fn load_tmdb(pool: &PgPool, keys: &CryptoKeys) -> AppResult<TmdbSettings> {
    let mut tmdb: TmdbSettings = parse_setting(get_raw(pool, "tmdb").await?, "tmdb")?;
    decrypt_tmdb(keys, &mut tmdb)?;
    Ok(tmdb)
}

pub async fn save_tmdb(pool: &PgPool, keys: &CryptoKeys, tmdb: &TmdbSettings) -> AppResult<()> {
    let enc = encrypt_tmdb(keys, tmdb)?;
    set_raw(pool, "tmdb", serde_json::to_value(enc)?).await
}

pub async fn load_scan(pool: &PgPool) -> AppResult<ScanSettings> {
    parse_setting(get_raw(pool, "scan").await?, "scan")
}

pub async fn save_scan(pool: &PgPool, scan: &ScanSettings) -> AppResult<()> {
    set_raw(pool, "scan", serde_json::to_value(scan)?).await
}

pub async fn load_directories(pool: &PgPool) -> AppResult<Directories> {
    parse_setting(get_raw(pool, "directories").await?, "directories")
}

pub async fn save_directories(pool: &PgPool, dirs: &Directories) -> AppResult<()> {
    set_raw(pool, "directories", serde_json::to_value(dirs)?).await
}

pub async fn load_naming(pool: &PgPool) -> AppResult<NamingSettings> {
    parse_setting(get_raw(pool, "naming").await?, "naming")
}

pub async fn save_naming(pool: &PgPool, naming: &NamingSettings) -> AppResult<()> {
    set_raw(pool, "naming", serde_json::to_value(naming)?).await
}

pub async fn load_classification(pool: &PgPool) -> AppResult<ClassificationSettings> {
    parse_setting(get_raw(pool, "classification").await?, "classification")
}

pub async fn save_classification(pool: &PgPool, cfg: &ClassificationSettings) -> AppResult<()> {
    set_raw(pool, "classification", serde_json::to_value(cfg)?).await
}

pub async fn load_strm(pool: &PgPool, keys: &CryptoKeys) -> AppResult<StrmSettings> {
    let mut s: StrmSettings = parse_setting(get_raw(pool, "strm").await?, "strm")?;
    s.emby_api_key = decrypt_secret_field(keys, &s.emby_api_key, "Emby API Key")?;
    s.sync_subtitles = true;
    if s.data_dir.trim().is_empty() {
        s.data_dir = "/data".into();
    }
    Ok(s)
}

pub async fn save_strm(pool: &PgPool, keys: &CryptoKeys, strm: &StrmSettings) -> AppResult<()> {
    let mut enc = strm.clone();
    enc.emby_api_key = encrypt_secret_field(&keys.settings, &strm.emby_api_key, "Emby API Key")?;
    set_raw(pool, "strm", serde_json::to_value(enc)?).await
}

pub async fn load_settings(pool: &PgPool, keys: &CryptoKeys) -> AppResult<Settings> {
    Ok(Settings {
        tmdb: load_tmdb(pool, keys).await?,
        scan: load_scan(pool).await?,
        directories: load_directories(pool).await?,
        naming: load_naming(pool).await?,
        classification: load_classification(pool).await?,
        strm: load_strm(pool, keys).await?,
    })
}

pub async fn get_or_create_device_id(pool: &PgPool) -> AppResult<String> {
    if let Some(Value::String(id)) = get_raw(pool, "device_id").await? {
        if !id.is_empty() {
            return Ok(id);
        }
    }
    let id = format!("{:032x}", rand::random::<u128>());
    set_raw(pool, "device_id", Value::String(id.clone())).await?;
    Ok(id)
}

pub async fn load_session(pool: &PgPool, keys: &CryptoKeys) -> AppResult<GuangyaSession> {
    let Some(value) = get_raw(pool, "guangya_session").await? else {
        return Ok(GuangyaSession::default());
    };
    let mut session: GuangyaSession = parse_setting(Some(value), "guangya_session")?;
    session.access_token = decrypt_secret_field(keys, &session.access_token, "光鸭 accessToken")?;
    session.refresh_token = decrypt_secret_field(keys, &session.refresh_token, "光鸭 refreshToken")?;
    Ok(session)
}

pub async fn save_session(
    pool: &PgPool,
    keys: &CryptoKeys,
    session: &GuangyaSession,
) -> AppResult<()> {
    let mut enc = session.clone();
    enc.access_token = encrypt_secret_field(&keys.settings, &session.access_token, "光鸭 accessToken")?;
    enc.refresh_token = encrypt_secret_field(&keys.settings, &session.refresh_token, "光鸭 refreshToken")?;
    set_raw(pool, "guangya_session", serde_json::to_value(enc)?).await
}

// ---------- Startup ciphertext migration (enc:v1 -> enc:v2) ----------

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SecretMigrationStats {
    pub migrated: usize,
    pub skipped: usize,
    pub failed: usize,
    pub rows_updated: usize,
}

fn migrate_field_value(
    row_key: &str,
    field_label: &str,
    slot: &mut Value,
    keys: &CryptoKeys,
    stats: &mut SecretMigrationStats,
) {
    let Some(stored) = slot.as_str() else {
        stats.skipped += 1;
        return;
    };
    if !stored.starts_with(PREFIX_V1) {
        stats.skipped += 1;
        return;
    }
    let outcome = decrypt_secret(keys, stored)
        .and_then(|plain| encrypt_secret(&keys.settings, &plain));
    match outcome {
        Ok(v2) => {
            *slot = Value::String(v2);
            stats.migrated += 1;
        }
        Err(e) => {
            tracing::error!(
                "settings secret migration: failed to migrate {row_key}.{field_label}: {e}; leaving stored value unchanged"
            );
            stats.failed += 1;
        }
    }
}

/// Converts `enc:v1:` secret fields in one settings row value to `enc:v2:`,
/// leaving v2/plaintext values and undecryptable ciphertext untouched.
pub(crate) fn migrate_secret_fields_for_row(
    row_key: &str,
    value: &mut Value,
    keys: &CryptoKeys,
) -> SecretMigrationStats {
    let mut stats = SecretMigrationStats::default();
    let Some(obj) = value.as_object_mut() else {
        return stats;
    };
    match row_key {
        "tmdb" => {
            if let Some(slot) = obj.get_mut("apiKey") {
                migrate_field_value(row_key, "apiKey", slot, keys, &mut stats);
            }
            if let Some(proxy) = obj.get_mut("proxy").and_then(Value::as_object_mut) {
                if let Some(slot) = proxy.get_mut("password") {
                    migrate_field_value(row_key, "proxy.password", slot, keys, &mut stats);
                }
            }
        }
        "strm" => {
            if let Some(slot) = obj.get_mut("embyApiKey") {
                migrate_field_value(row_key, "embyApiKey", slot, keys, &mut stats);
            }
        }
        "guangya_session" => {
            if let Some(slot) = obj.get_mut("accessToken") {
                migrate_field_value(row_key, "accessToken", slot, keys, &mut stats);
            }
            if let Some(slot) = obj.get_mut("refreshToken") {
                migrate_field_value(row_key, "refreshToken", slot, keys, &mut stats);
            }
        }
        _ => {}
    }
    stats
}

/// One-time startup migration that upgrades `enc:v1:` settings secrets to
/// `enc:v2:` row-by-row in transactions. Failed entries are left untouched.
pub async fn migrate_settings_secrets(
    pool: &PgPool,
    keys: &CryptoKeys,
) -> AppResult<SecretMigrationStats> {
    const TARGET_KEYS: [&str; 3] = ["tmdb", "strm", "guangya_session"];
    let mut total = SecretMigrationStats::default();
    for row_key in TARGET_KEYS {
        let mut tx = pool.begin().await?;
        let row: Option<(Value,)> =
            sqlx::query_as("SELECT value FROM settings WHERE key = $1 FOR UPDATE")
                .bind(row_key)
                .fetch_optional(&mut *tx)
                .await?;
        let Some((mut value,)) = row else {
            tx.commit().await?;
            continue;
        };
        let row_stats = migrate_secret_fields_for_row(row_key, &mut value, keys);
        total.migrated += row_stats.migrated;
        total.skipped += row_stats.skipped;
        total.failed += row_stats.failed;
        if row_stats.migrated > 0 {
            sqlx::query("UPDATE settings SET value = $1, updated_at = now() WHERE key = $2")
                .bind(&value)
                .bind(row_key)
                .execute(&mut *tx)
                .await?;
            total.rows_updated += 1;
        }
        tx.commit().await?;
    }
    tracing::info!(
        "settings secret migration complete: migrated={} rows_updated={} skipped={} failed={}",
        total.migrated,
        total.rows_updated,
        total.skipped,
        total.failed
    );
    Ok(total)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_naming_templates_match_conventions() {
        let n = NamingSettings::default();
        assert_eq!(n.movie_folder, "{title} ({year}) [tmdb-{tmdbid}]");
        assert_eq!(n.movie_file, "{title} ({year}) - {resolution} {video_codec} {audio_codec} {hdr}");
        assert_eq!(n.collection_folder, "{collection} [tmdb-{collection_tmdbid}]");
        assert_eq!(n.collection_movie_folder, "{title} ({year}) [tmdb-{tmdbid}]");
        assert_eq!(n.tv_folder, "{title} ({year}) [tmdb-{tmdbid}]");
        assert_eq!(n.season_folder, "Season {season:02}");
        assert_eq!(n.episode_file, "{title} - S{season:02}E{episode:02} - {episode_title} - {resolution} {video_codec} {audio_codec} {hdr}");
    }

    #[test]
    fn normalize_local_font_dir_allows_abs_and_empty() {
        let mut s = StrmSettings::default();
        s.local_font_dir = "/fonts/".into();
        assert_eq!(normalize_strm_settings(&s).unwrap().local_font_dir, "/fonts");

        s.local_font_dir = "  ".into();
        assert_eq!(normalize_strm_settings(&s).unwrap().local_font_dir, "");

        s.local_font_dir = "D:////Fonts////".into();
        assert_eq!(normalize_strm_settings(&s).unwrap().local_font_dir, "D:////Fonts");

        s.local_font_dir = "fonts".into();
        assert!(normalize_strm_settings(&s).is_err());

        s.local_font_dir = "/fonts/../secret".into();
        assert!(normalize_strm_settings(&s).is_err());

        s.local_font_dir = "/".into();
        assert!(normalize_strm_settings(&s).is_err());

        s.local_font_dir = "C:////".into();
        assert!(normalize_strm_settings(&s).is_err());
    }

    fn test_keys() -> CryptoKeys {
        CryptoKeys::derive("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
    }

    #[test]
    fn malformed_settings_return_error_instead_of_silent_default() {
        let missing: StrmSettings = parse_setting(None, "strm").unwrap();
        assert!(missing.sources.is_empty());
        let err = parse_setting::<StrmSettings>(
            Some(serde_json::json!({ "sources": "not-an-array" })),
            "strm",
        )
        .unwrap_err();
        assert!(err.to_string().contains("strm"));
        assert!(err.to_string().contains("数据损坏"));
    }

    #[test]
    fn migration_converts_v1_secrets_to_v2_and_skips_others() {
        use crate::crypto::{encrypt_secret, encrypt_secret_v1, PREFIX_V2};

        let keys = test_keys();
        let v1_api = encrypt_secret_v1(&keys.legacy, "tmdb-key").unwrap();
        let v1_pw = encrypt_secret_v1(&keys.legacy, "proxy-pw").unwrap();
        let v2_existing = encrypt_secret(&keys.settings, "already-v2").unwrap();

        let mut tmdb = serde_json::json!({
            "apiKey": v1_api,
            "language": "zh-CN",
            "proxy": { "enabled": true, "password": v1_pw }
        });
        let stats = migrate_secret_fields_for_row("tmdb", &mut tmdb, &keys);
        assert_eq!(stats.migrated, 2);
        assert_eq!(stats.failed, 0);
        let api = tmdb["apiKey"].as_str().unwrap();
        let pw = tmdb["proxy"]["password"].as_str().unwrap();
        assert!(api.starts_with(PREFIX_V2));
        assert!(pw.starts_with(PREFIX_V2));
        assert_eq!(decrypt_secret(&keys, api).unwrap(), "tmdb-key");
        assert_eq!(decrypt_secret(&keys, pw).unwrap(), "proxy-pw");
        assert_eq!(tmdb["language"], "zh-CN");

        let mut strm = serde_json::json!({ "embyApiKey": v2_existing, "baseUrl": "http://x" });
        let stats = migrate_secret_fields_for_row("strm", &mut strm, &keys);
        assert_eq!(stats.migrated, 0);
        assert_eq!(stats.skipped, 1);
        assert_eq!(strm["embyApiKey"], v2_existing);

        let mut strm_plain = serde_json::json!({ "embyApiKey": "plain-key" });
        let stats = migrate_secret_fields_for_row("strm", &mut strm_plain, &keys);
        assert_eq!(stats.migrated, 0);
        assert_eq!(stats.skipped, 1);
        assert_eq!(strm_plain["embyApiKey"], "plain-key");

        let v1_access = encrypt_secret_v1(&keys.legacy, "access-token").unwrap();
        let broken_v1 = format!("{}not-valid-base64!!!", crate::crypto::PREFIX_V1);
        let mut session = serde_json::json!({
            "accessToken": v1_access,
            "refreshToken": broken_v1,
            "expiresAt": 123
        });
        let stats = migrate_secret_fields_for_row("guangya_session", &mut session, &keys);
        assert_eq!(stats.migrated, 1);
        assert_eq!(stats.failed, 1);
        let migrated = session["accessToken"].as_str().unwrap();
        assert!(migrated.starts_with(PREFIX_V2));
        assert_eq!(decrypt_secret(&keys, migrated).unwrap(), "access-token");
        assert_eq!(session["refreshToken"], broken_v1);
        assert_eq!(session["expiresAt"], 123);
    }

    #[test]
    fn migration_counts_non_string_fields_as_skipped_and_preserves_them() {
        let keys = test_keys();

        let mut tmdb = serde_json::json!({
            "apiKey": null,
            "proxy": { "password": 12345 }
        });
        let stats = migrate_secret_fields_for_row("tmdb", &mut tmdb, &keys);
        assert_eq!(stats.migrated, 0);
        assert_eq!(stats.failed, 0);
        assert_eq!(stats.skipped, 2);
        assert!(tmdb["apiKey"].is_null());
        assert_eq!(tmdb["proxy"]["password"], 12345);

        let nested = serde_json::json!({ "nested": true });
        let mut strm = serde_json::json!({ "embyApiKey": nested.clone() });
        let stats = migrate_secret_fields_for_row("strm", &mut strm, &keys);
        assert_eq!(stats.migrated, 0);
        assert_eq!(stats.failed, 0);
        assert_eq!(stats.skipped, 1);
        assert_eq!(strm["embyApiKey"], nested);
    }

    #[test]
    fn migration_leaves_undecryptable_v1_untouched() {
        use crate::crypto::encrypt_secret_v1;

        let source_keys = test_keys();
        let wrong_keys = CryptoKeys::derive(
            "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210",
        );
        let wrong_key_v1 = encrypt_secret_v1(&source_keys.legacy, "secret").unwrap();
        let mut value = serde_json::json!({
            "apiKey": wrong_key_v1,
            "proxy": { "password": wrong_key_v1 }
        });
        let stats = migrate_secret_fields_for_row("tmdb", &mut value, &wrong_keys);
        assert_eq!(stats.migrated, 0);
        assert_eq!(stats.failed, 2);
        assert_eq!(value["apiKey"], wrong_key_v1);
        assert_eq!(value["proxy"]["password"], wrong_key_v1);
    }
}
