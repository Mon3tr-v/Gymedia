use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::NaiveDate;
use futures::StreamExt;
use once_cell::sync::Lazy;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{AppError, AppResult};
use crate::settings::TmdbSettings;

pub const API_BASE: &str = "https://api.themoviedb.org/3";
pub const IMAGE_BASE: &str = "https://image.tmdb.org/t/p";

#[derive(Clone)]
pub struct TmdbClient {
    http: reqwest::Client,
    api_key: String,
    language: String,
}

pub fn parse_date(s: &Option<String>) -> Option<NaiveDate> {
    s.as_deref()
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
        .and_then(|v| NaiveDate::parse_from_str(v, "%Y-%m-%d").ok())
}

// ---------- 进程内短缓存（搜索结果 / 别名译名） ----------

const CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const CACHE_MAX_ENTRIES: usize = 4000;
/// 单张 TMDB 图片的大小上限，防止公开图片代理被用于拉取超大响应占用内存。
const IMAGE_MAX_BYTES: usize = 10 * 1024 * 1024;

#[derive(Clone)]
enum CachedValue {
    MovieSearch(Vec<MovieSearchItem>),
    TvSearch(Vec<TvSearchItem>),
    Titles(Vec<String>),
    MovieDetail(MovieDetail),
    TvDetail(TvDetail),
    SeasonDetail(SeasonDetail),
    CollectionDetail(CollectionDetail),
    EpisodeGroups(Vec<EpisodeGroupSummary>),
    EpisodeGroupDetail(EpisodeGroupDetail),
}

static TMDB_CACHE: Lazy<Mutex<HashMap<String, (Instant, CachedValue)>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

fn cache_get(key: &str) -> Option<CachedValue> {
    let mut guard = TMDB_CACHE.lock().ok()?;
    match guard.get(key) {
        Some((at, val)) if at.elapsed() < CACHE_TTL => Some(val.clone()),
        Some(_) => {
            guard.remove(key);
            None
        }
        None => None,
    }
}

fn cache_put(key: String, val: CachedValue) {
    if let Ok(mut guard) = TMDB_CACHE.lock() {
        if guard.len() >= CACHE_MAX_ENTRIES {
            // 先清过期项；仍满时淘汰最旧的约 10% 条目，避免 clear-all 造成热点抖动。
            guard.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
            if guard.len() >= CACHE_MAX_ENTRIES {
                let mut ages: Vec<(String, Instant)> = guard
                    .iter()
                    .map(|(k, (at, _))| (k.clone(), *at))
                    .collect();
                ages.sort_by_key(|(_, at)| *at);
                let remove_n = (CACHE_MAX_ENTRIES / 10).max(1);
                for (k, _) in ages.into_iter().take(remove_n) {
                    guard.remove(&k);
                }
            }
        }
        guard.insert(key, (Instant::now(), val));
    }
}

/// 清空 TMDB 缓存（切换 API Key/代理/语言等配置后调用，避免旧配置结果继续被复用）。
pub fn clear_cache() {
    if let Ok(mut guard) = TMDB_CACHE.lock() {
        guard.clear();
    }
}

impl TmdbClient {
    pub fn new(cfg: &TmdbSettings) -> AppResult<Self> {
        let api_key = cfg.api_key.trim().to_string();
        if api_key.is_empty() {
            return Err(AppError::bad("尚未配置 TMDB API Key"));
        }
        let mut builder = reqwest::Client::builder()
            .timeout(Duration::from_secs(25))
            .connect_timeout(Duration::from_secs(12))
            .user_agent("gymedia/0.1");
        if cfg.proxy.enabled {
            let host = cfg.proxy.host.trim();
            if host.is_empty() || cfg.proxy.port == 0 {
                return Err(AppError::bad("已启用代理但主机或端口为空"));
            }
            let scheme = match cfg.proxy.scheme.to_lowercase().as_str() {
                "https" => "https",
                "socks5" | "socks5h" | "socks" => "socks5h",
                _ => "http",
            };
            let url = format!("{scheme}://{host}:{}", cfg.proxy.port);
            let mut proxy = reqwest::Proxy::all(&url)
                .map_err(|e| AppError::bad(format!("代理配置无效 ({url}): {e}")))?;
            if !cfg.proxy.username.is_empty() {
                proxy = proxy.basic_auth(&cfg.proxy.username, &cfg.proxy.password);
            }
            builder = builder.proxy(proxy);
        }
        let http = builder
            .build()
            .map_err(|e| AppError::internal(format!("build tmdb http client failed: {e}")))?;
        Ok(Self {
            http,
            api_key,
            language: if cfg.language.trim().is_empty() {
                "zh-CN".into()
            } else {
                cfg.language.trim().to_string()
            },
        })
    }

    fn is_bearer(&self) -> bool {
        self.api_key.starts_with("eyJ")
    }

    async fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> AppResult<T> {
        let url = format!("{API_BASE}{path}");
        let mut req = self
            .http
            .get(&url)
            .query(&[("language", self.language.clone())]);
        if self.is_bearer() {
            req = req.bearer_auth(&self.api_key);
        } else {
            req = req.query(&[("api_key", self.api_key.clone())]);
        }
        for (k, v) in query {
            req = req.query(&[(k, v.clone())]);
        }
        let resp = req.send().await.map_err(|e| {
            AppError::Upstream(format!("TMDB 请求失败（请检查网络或代理设置）: {e}"))
        })?;
        let status = resp.status();
        if status.as_u16() == 401 {
            return Err(AppError::Upstream(
                "TMDB 鉴权失败（401）：API Key / 读访问令牌无效".into(),
            ));
        }
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            let snippet: String = body.chars().take(200).collect();
            return Err(AppError::Upstream(format!(
                "TMDB 接口 {path} 失败: HTTP {status} {snippet}"
            )));
        }
        resp.json::<T>()
            .await
            .map_err(|e| AppError::Upstream(format!("TMDB 响应解析失败: {e}")))
    }

    pub async fn test(&self) -> AppResult<()> {
        let _: Value = self.get("/configuration", &[]).await?;
        Ok(())
    }

    // ---------- Search ----------

    pub async fn search_movie(&self, query: &str, year: Option<i32>) -> AppResult<Vec<MovieSearchItem>> {
        let key = format!(
            "ms|{}|{}|{}",
            self.language,
            year.map(|y| y.to_string()).unwrap_or_default(),
            query.to_lowercase()
        );
        if let Some(CachedValue::MovieSearch(v)) = cache_get(&key) {
            return Ok(v);
        }
        let mut q: Vec<(&str, String)> = vec![
            ("query", query.to_string()),
            ("include_adult", "false".into()),
        ];
        if let Some(y) = year {
            q.push(("year", y.to_string()));
        }
        let resp: SearchResponse<MovieSearchItem> = self.get("/search/movie", &q).await?;
        cache_put(key, CachedValue::MovieSearch(resp.results.clone()));
        Ok(resp.results)
    }

    pub async fn search_tv(&self, query: &str, year: Option<i32>) -> AppResult<Vec<TvSearchItem>> {
        let key = format!(
            "ts|{}|{}|{}",
            self.language,
            year.map(|y| y.to_string()).unwrap_or_default(),
            query.to_lowercase()
        );
        if let Some(CachedValue::TvSearch(v)) = cache_get(&key) {
            return Ok(v);
        }
        let mut q: Vec<(&str, String)> = vec![
            ("query", query.to_string()),
            ("include_adult", "false".into()),
        ];
        if let Some(y) = year {
            q.push(("first_air_date_year", y.to_string()));
        }
        let resp: SearchResponse<TvSearchItem> = self.get("/search/tv", &q).await?;
        cache_put(key, CachedValue::TvSearch(resp.results.clone()));
        Ok(resp.results)
    }

    /// 候选作品的全部片名：主标题/原名 + TMDB 别名（alternative_titles）+ 多语言译名（translations）。
    /// 结果按 kind+id+语言 缓存 30 分钟，避免逐集搜索时重复请求。
    async fn alias_titles(&self, kind: &str, id: i64) -> AppResult<Vec<String>> {
        let key = format!("at|{kind}|{}|{id}", self.language);
        if let Some(CachedValue::Titles(v)) = cache_get(&key) {
            return Ok(v);
        }
        let detail: AliasDetail = self
            .get(
                &format!("/{kind}/{id}"),
                &[("append_to_response", "alternative_titles,translations".into())],
            )
            .await?;
        let titles = detail.collect_titles();
        cache_put(key, CachedValue::Titles(titles.clone()));
        Ok(titles)
    }

    pub async fn movie_match_titles(&self, id: i64) -> AppResult<Vec<String>> {
        self.alias_titles("movie", id).await
    }

    pub async fn tv_match_titles(&self, id: i64) -> AppResult<Vec<String>> {
        self.alias_titles("tv", id).await
    }

    // ---------- Details ----------

    pub async fn movie_detail(&self, id: i64) -> AppResult<MovieDetail> {
        let key = format!("md|{}|{id}", self.language);
        if let Some(CachedValue::MovieDetail(v)) = cache_get(&key) {
            return Ok(v);
        }
        let v: MovieDetail = self
            .get(
                &format!("/movie/{id}"),
                &[("append_to_response", "release_dates,keywords".into())],
            )
            .await?;
        cache_put(key, CachedValue::MovieDetail(v.clone()));
        Ok(v)
    }

    pub async fn collection_detail(&self, id: i64) -> AppResult<CollectionDetail> {
        let key = format!("cd|{}|{id}", self.language);
        if let Some(CachedValue::CollectionDetail(v)) = cache_get(&key) {
            return Ok(v);
        }
        let v: CollectionDetail = self.get(&format!("/collection/{id}"), &[]).await?;
        cache_put(key, CachedValue::CollectionDetail(v.clone()));
        Ok(v)
    }

    pub async fn tv_detail(&self, id: i64) -> AppResult<TvDetail> {
        let key = format!("td|{}|{id}", self.language);
        if let Some(CachedValue::TvDetail(v)) = cache_get(&key) {
            return Ok(v);
        }
        let v: TvDetail = self
            .get(&format!("/tv/{id}"), &[("append_to_response", "keywords".into())])
            .await?;
        cache_put(key, CachedValue::TvDetail(v.clone()));
        Ok(v)
    }

    pub async fn season_detail(&self, tv_id: i64, season_number: i32) -> AppResult<SeasonDetail> {
        let key = format!("sd|{}|{tv_id}|{season_number}", self.language);
        if let Some(CachedValue::SeasonDetail(v)) = cache_get(&key) {
            return Ok(v);
        }
        let v: SeasonDetail = self
            .get(&format!("/tv/{tv_id}/season/{season_number}"), &[])
            .await?;
        cache_put(key, CachedValue::SeasonDetail(v.clone()));
        Ok(v)
    }

    pub async fn episode_groups(&self, tv_id: i64) -> AppResult<Vec<EpisodeGroupSummary>> {
        let key = format!("egs|{}|{tv_id}", self.language);
        if let Some(CachedValue::EpisodeGroups(v)) = cache_get(&key) {
            return Ok(v);
        }
        let resp: EpisodeGroupsResponse = self
            .get(&format!("/tv/{tv_id}/episode_groups"), &[])
            .await?;
        cache_put(key, CachedValue::EpisodeGroups(resp.results.clone()));
        Ok(resp.results)
    }

    pub async fn episode_group_detail(&self, group_id: &str) -> AppResult<EpisodeGroupDetail> {
        let key = format!("egd|{}|{group_id}", self.language);
        if let Some(CachedValue::EpisodeGroupDetail(v)) = cache_get(&key) {
            return Ok(v);
        }
        let v: EpisodeGroupDetail = self
            .get(&format!("/tv/episode_group/{group_id}"), &[])
            .await?;
        cache_put(key, CachedValue::EpisodeGroupDetail(v.clone()));
        Ok(v)
    }

    // ---------- Images ----------

    pub async fn fetch_image(&self, size: &str, path: &str) -> AppResult<(String, Vec<u8>)> {
        let url = format!("{IMAGE_BASE}/{size}{path}");
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| AppError::Upstream(format!("TMDB 图片下载失败: {e}")))?;
        if !resp.status().is_success() {
            return Err(AppError::Upstream(format!(
                "TMDB 图片下载失败: HTTP {}",
                resp.status()
            )));
        }
        if let Some(len) = resp.content_length() {
            if len as usize > IMAGE_MAX_BYTES {
                return Err(AppError::Upstream("TMDB 图片超过大小上限".into()));
            }
        }
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("image/jpeg")
            .to_string();
        let mut bytes: Vec<u8> = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| AppError::Upstream(format!("TMDB 图片下载失败: {e}")))?;
            if bytes.len().saturating_add(chunk.len()) > IMAGE_MAX_BYTES {
                return Err(AppError::Upstream("TMDB 图片超过大小上限".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok((content_type, bytes))
    }
}

#[derive(Debug, Deserialize)]
struct SearchResponse<T> {
    #[serde(default = "Vec::new")]
    results: Vec<T>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MovieSearchItem {
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub original_title: String,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub poster_path: Option<String>,
    #[serde(default)]
    pub overview: Option<String>,
    #[serde(default)]
    pub popularity: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TvSearchItem {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub original_name: String,
    #[serde(default)]
    pub first_air_date: Option<String>,
    #[serde(default)]
    pub poster_path: Option<String>,
    #[serde(default)]
    pub overview: Option<String>,
    #[serde(default)]
    pub popularity: Option<f64>,
}

/// `/movie/{id}` 与 `/tv/{id}` 在追加 `alternative_titles,translations` 时返回的片名字段。
#[derive(Debug, Clone, Deserialize, Default)]
struct AliasDetail {
    #[serde(default)]
    name: String,
    #[serde(default)]
    original_name: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    original_title: String,
    #[serde(default)]
    alternative_titles: Option<AliasGroups>,
    #[serde(default)]
    translations: Option<TranslationGroups>,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct AliasGroups {
    /// TV 使用 results，电影使用 titles；两者都接收以兼容。
    #[serde(default)]
    results: Vec<AliasTitle>,
    #[serde(default)]
    titles: Vec<AliasTitle>,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct AliasTitle {
    #[serde(default)]
    title: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct TranslationGroups {
    #[serde(default)]
    translations: Vec<TranslationEntry>,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct TranslationEntry {
    #[serde(default)]
    data: TranslationData,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct TranslationData {
    #[serde(default)]
    name: String,
    #[serde(default)]
    title: String,
}

impl AliasDetail {
    fn collect_titles(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut push = |raw: &str| {
            let t = raw.trim();
            if t.is_empty() {
                return;
            }
            let key = t.to_lowercase();
            if seen.insert(key) {
                out.push(t.to_string());
            }
        };
        push(&self.name);
        push(&self.original_name);
        push(&self.title);
        push(&self.original_title);
        if let Some(g) = &self.alternative_titles {
            for a in &g.results {
                push(&a.title);
            }
            for a in &g.titles {
                push(&a.title);
            }
        }
        if let Some(t) = &self.translations {
            for e in &t.translations {
                push(&e.data.name);
                push(&e.data.title);
            }
        }
        out.truncate(120);
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionRef {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub poster_path: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseDates {
    #[serde(default = "Vec::new")]
    pub results: Vec<ReleaseDateCountry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseDateCountry {
    #[serde(default)]
    pub iso_3166_1: String,
    #[serde(default = "Vec::new")]
    pub release_dates: Vec<ReleaseDateEntry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseDateEntry {
    #[serde(default)]
    pub release_date: String,
    #[serde(rename = "type", default)]
    pub release_type: Option<i32>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[allow(dead_code)]
pub struct Genre {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[allow(dead_code)]
pub struct ProductionCountry {
    #[serde(default)]
    pub iso_3166_1: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct KeywordItem {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
}

/// `/movie/{id}?append_to_response=keywords` returns `keywords: { keywords: [...] }`.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct MovieKeywords {
    #[serde(default)]
    pub keywords: Vec<KeywordItem>,
}

/// `/tv/{id}?append_to_response=keywords` returns `keywords: { results: [...] }`.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct TvKeywords {
    #[serde(default)]
    pub results: Vec<KeywordItem>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MovieDetail {
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub original_title: String,
    #[serde(default)]
    pub overview: String,
    #[serde(default)]
    pub poster_path: Option<String>,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub vote_average: Option<f64>,
    #[serde(default)]
    pub belongs_to_collection: Option<CollectionRef>,
    #[serde(default)]
    pub release_dates: Option<ReleaseDates>,
    // ---- classification inputs ----
    #[serde(default)]
    pub genres: Vec<Genre>,
    #[serde(default)]
    pub original_language: Option<String>,
    #[serde(default)]
    pub production_countries: Vec<ProductionCountry>,
    #[serde(default)]
    pub keywords: MovieKeywords,
}

impl MovieDetail {
    /// Release date in the configured TMDB region (falls back to the primary release date).
    pub fn regional_release_date(&self, region: &str) -> Option<NaiveDate> {
        if let Some(rd) = &self.release_dates {
            for country in &rd.results {
                if country.iso_3166_1.eq_ignore_ascii_case(region) {
                    let pick = |prefer_theatrical: bool| -> Option<NaiveDate> {
                        country
                            .release_dates
                            .iter()
                            .filter(|e| {
                                !e.release_date.trim().is_empty()
                                    && (!prefer_theatrical
                                        || matches!(e.release_type, Some(2) | Some(3)))
                            })
                            .filter_map(|e| NaiveDate::parse_from_str(e.release_date.trim(), "%Y-%m-%d").ok())
                            .min()
                    };
                    if let Some(d) = pick(true) {
                        return Some(d);
                    }
                    if let Some(d) = pick(false) {
                        return Some(d);
                    }
                }
            }
        }
        parse_date(&self.release_date)
    }

    #[allow(dead_code)]
    pub fn year(&self, region: &str) -> Option<i32> {
        use chrono::Datelike;
        self.regional_release_date(region).map(|d| d.year())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionDetail {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub overview: String,
    #[serde(default)]
    pub poster_path: Option<String>,
    #[serde(default = "Vec::new")]
    pub parts: Vec<CollectionPart>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionPart {
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub original_title: String,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub poster_path: Option<String>,
    #[serde(default)]
    pub overview: Option<String>,
    #[serde(default)]
    pub vote_average: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct SeasonSummary {
    #[serde(default)]
    pub season_number: i32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub episode_count: Option<i32>,
    #[serde(default)]
    pub air_date: Option<String>,
    #[serde(default)]
    pub poster_path: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TvDetail {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub original_name: String,
    #[serde(default)]
    pub overview: String,
    #[serde(default)]
    pub poster_path: Option<String>,
    #[serde(default)]
    pub first_air_date: Option<String>,
    #[serde(default)]
    pub last_air_date: Option<String>,
    /// TMDB 剧集状态，如 Returning Series / Ended / Canceled / In Production / Planned。
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub vote_average: Option<f64>,
    #[serde(default = "Vec::new")]
    pub seasons: Vec<SeasonSummary>,
    // ---- classification inputs ----
    #[serde(default)]
    pub genres: Vec<Genre>,
    #[serde(default)]
    pub original_language: Option<String>,
    #[serde(default)]
    pub origin_country: Vec<String>,
    #[serde(default)]
    pub keywords: TvKeywords,
}

#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct Episode {
    pub id: i64,
    #[serde(default)]
    pub episode_number: i32,
    #[serde(default)]
    pub season_number: i32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub air_date: Option<String>,
    #[serde(default)]
    pub overview: Option<String>,
    #[serde(default)]
    pub still_path: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SeasonDetail {
    #[serde(default = "Vec::new")]
    pub episodes: Vec<Episode>,
}

#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct EpisodeGroupSummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub episode_count: i32,
    #[serde(default)]
    pub group_count: i32,
    #[serde(default, rename = "type")]
    pub r#type: i32,
}

#[derive(Debug, Deserialize)]
struct EpisodeGroupsResponse {
    #[serde(default = "Vec::new")]
    results: Vec<EpisodeGroupSummary>,
}

#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct EpisodeGroupDetail {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, rename = "type")]
    pub r#type: i32,
    #[serde(default = "Vec::new")]
    pub groups: Vec<EpisodeGroupSubgroup>,
}

#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct EpisodeGroupSubgroup {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub order: i32,
    #[serde(default = "Vec::new")]
    pub episodes: Vec<EpisodeGroupEpisode>,
}

#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct EpisodeGroupEpisode {
    pub id: i64,
    #[serde(default)]
    pub season_number: i32,
    #[serde(default)]
    pub episode_number: i32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub air_date: Option<String>,
    #[serde(default)]
    pub order: i32,
}
