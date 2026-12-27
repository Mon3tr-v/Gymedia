use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;

use crate::crypto::{decrypt_secret, encrypt_secret};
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
    /// Emby API Key（加密存储）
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

fn parse_or_default<T: for<'de> Deserialize<'de> + Default>(v: Option<Value>) -> T {
    match v {
        Some(v) => serde_json::from_value(v).unwrap_or_default(),
        None => T::default(),
    }
}

pub fn decrypt_tmdb(key: &[u8; 32], tmdb: &mut TmdbSettings) {
    tmdb.api_key = decrypt_secret(key, &tmdb.api_key);
    tmdb.proxy.password = decrypt_secret(key, &tmdb.proxy.password);
}

pub fn encrypt_tmdb(key: &[u8; 32], tmdb: &TmdbSettings) -> TmdbSettings {
    let mut out = tmdb.clone();
    out.api_key = encrypt_secret(key, &tmdb.api_key);
    out.proxy.password = encrypt_secret(key, &tmdb.proxy.password);
    out
}

pub async fn load_tmdb(pool: &PgPool, key: &[u8; 32]) -> AppResult<TmdbSettings> {
    let mut tmdb: TmdbSettings = parse_or_default(get_raw(pool, "tmdb").await?);
    decrypt_tmdb(key, &mut tmdb);
    Ok(tmdb)
}

pub async fn save_tmdb(pool: &PgPool, key: &[u8; 32], tmdb: &TmdbSettings) -> AppResult<()> {
    let enc = encrypt_tmdb(key, tmdb);
    set_raw(pool, "tmdb", serde_json::to_value(enc)?).await
}

pub async fn load_scan(pool: &PgPool) -> AppResult<ScanSettings> {
    Ok(parse_or_default(get_raw(pool, "scan").await?))
}

pub async fn save_scan(pool: &PgPool, scan: &ScanSettings) -> AppResult<()> {
    set_raw(pool, "scan", serde_json::to_value(scan)?).await
}

pub async fn load_directories(pool: &PgPool) -> AppResult<Directories> {
    Ok(parse_or_default(get_raw(pool, "directories").await?))
}

pub async fn save_directories(pool: &PgPool, dirs: &Directories) -> AppResult<()> {
    set_raw(pool, "directories", serde_json::to_value(dirs)?).await
}

pub async fn load_naming(pool: &PgPool) -> AppResult<NamingSettings> {
    Ok(parse_or_default(get_raw(pool, "naming").await?))
}

pub async fn save_naming(pool: &PgPool, naming: &NamingSettings) -> AppResult<()> {
    set_raw(pool, "naming", serde_json::to_value(naming)?).await
}

pub async fn load_classification(pool: &PgPool) -> AppResult<ClassificationSettings> {
    Ok(parse_or_default(get_raw(pool, "classification").await?))
}

pub async fn save_classification(pool: &PgPool, cfg: &ClassificationSettings) -> AppResult<()> {
    set_raw(pool, "classification", serde_json::to_value(cfg)?).await
}

pub async fn load_strm(pool: &PgPool, key: &[u8; 32]) -> AppResult<StrmSettings> {
    let mut s: StrmSettings = parse_or_default(get_raw(pool, "strm").await?);
    s.emby_api_key = decrypt_secret(key, &s.emby_api_key);
    s.sync_subtitles = true;
    if s.data_dir.trim().is_empty() {
        s.data_dir = "/data".into();
    }
    Ok(s)
}

pub async fn save_strm(pool: &PgPool, key: &[u8; 32], strm: &StrmSettings) -> AppResult<()> {
    let mut enc = strm.clone();
    enc.emby_api_key = encrypt_secret(key, &strm.emby_api_key);
    set_raw(pool, "strm", serde_json::to_value(enc)?).await
}

pub async fn load_settings(pool: &PgPool, key: &[u8; 32]) -> AppResult<Settings> {
    Ok(Settings {
        tmdb: load_tmdb(pool, key).await?,
        scan: load_scan(pool).await?,
        directories: load_directories(pool).await?,
        naming: load_naming(pool).await?,
        classification: load_classification(pool).await?,
        strm: load_strm(pool, key).await?,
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

pub async fn load_session(pool: &PgPool, key: &[u8; 32]) -> AppResult<GuangyaSession> {
    let Some(value) = get_raw(pool, "guangya_session").await? else {
        return Ok(GuangyaSession::default());
    };
    let mut session: GuangyaSession = parse_or_default(Some(value));
    session.access_token = decrypt_secret(key, &session.access_token);
    session.refresh_token = decrypt_secret(key, &session.refresh_token);
    Ok(session)
}

pub async fn save_session(pool: &PgPool, key: &[u8; 32], session: &GuangyaSession) -> AppResult<()> {
    let mut enc = session.clone();
    enc.access_token = encrypt_secret(key, &session.access_token);
    enc.refresh_token = encrypt_secret(key, &session.refresh_token);
    set_raw(pool, "guangya_session", serde_json::to_value(enc)?).await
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
}
