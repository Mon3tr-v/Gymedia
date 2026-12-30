use axum::extract::State;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::crypto::mask_secret;
use crate::error::{AppError, AppResult};
use crate::guangya::session_summary;
use crate::media::classify::{self, ClassificationSettings};
use crate::media::naming::{self, NameContext, Scope, TOKENS};
use crate::media::probe::MediaProbe;
use crate::settings::{self, Directories, GuangyaSession, NamingSettings, ProxySettings, ScanSettings, TmdbSettings};
use crate::state::AppState;
use crate::tmdb::TmdbClient;

fn tmdb_view(t: &TmdbSettings) -> Value {
    json!({
        "hasApiKey": !t.api_key.is_empty(),
        "apiKeyMasked": mask_secret(&t.api_key),
        "language": t.language,
        "region": t.region,
        "proxy": {
            "enabled": t.proxy.enabled,
            "scheme": t.proxy.scheme,
            "host": t.proxy.host,
            "port": t.proxy.port,
            "username": t.proxy.username,
            "hasPassword": !t.proxy.password.is_empty(),
            "password": "",
        }
    })
}

async fn guangya_view(state: &AppState) -> Value {
    let session = state.guangya.session().await;
    let mut v = session_summary(&session);
    v["deviceId"] = json!(state.guangya.device_id);
    v
}

pub async fn get_settings(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let s = settings::load_settings(&state.pool, &state.crypto_keys).await?;
    let guangya = guangya_view(&state).await;
    Ok(Json(json!({
        "directories": s.directories,
        "naming": s.naming,
        "scan": s.scan,
        "classification": s.classification,
        "strm": crate::api::strm::strm_view(&s.strm),
        "tmdb": tmdb_view(&s.tmdb),
        "guangya": guangya,
    })))
}

pub async fn put_directories(
    State(state): State<AppState>,
    Json(dirs): Json<Directories>,
) -> AppResult<Json<Value>> {
    settings::save_directories(&state.pool, &dirs).await?;
    Ok(Json(json!({ "directories": dirs })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyPayload {
    pub enabled: bool,
    #[serde(default)]
    pub scheme: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub username: String,
    pub password: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TmdbPayload {
    pub api_key: Option<String>,
    pub language: Option<String>,
    pub region: Option<String>,
    pub proxy: Option<ProxyPayload>,
}

pub async fn put_tmdb(
    State(state): State<AppState>,
    Json(p): Json<TmdbPayload>,
) -> AppResult<Json<Value>> {
    let mut t = settings::load_tmdb(&state.pool, &state.crypto_keys).await?;
    if let Some(k) = p.api_key.as_deref() {
        let k = k.trim();
        if !k.is_empty() {
            t.api_key = k.to_string();
        }
    }
    if let Some(lang) = p.language.as_deref() {
        let lang = lang.trim();
        if lang.is_empty() {
            return Err(AppError::bad("TMDB 语言不能为空"));
        }
        t.language = lang.to_string();
    }
    if let Some(region) = p.region.as_deref() {
        let region = region.trim();
        if region.is_empty() {
            return Err(AppError::bad("TMDB 地区不能为空"));
        }
        t.region = region.to_uppercase();
    }
    if let Some(pr) = p.proxy {
        let scheme = pr.scheme.trim().to_lowercase();
        let scheme = if scheme.is_empty() { "http".to_string() } else { scheme };
        if !matches!(scheme.as_str(), "http" | "https" | "socks5") {
            return Err(AppError::bad("代理协议仅支持 http / https / socks5"));
        }
        if pr.enabled && (pr.host.trim().is_empty() || pr.port == 0) {
            return Err(AppError::bad("已启用代理，请填写代理主机和端口"));
        }
        let old_password = t.proxy.password.clone();
        t.proxy = ProxySettings {
            enabled: pr.enabled,
            scheme,
            host: pr.host.trim().to_string(),
            port: pr.port,
            username: pr.username.trim().to_string(),
            password: match pr.password {
                Some(pw) if !pw.is_empty() => pw,
                _ => old_password,
            },
        };
    }
    settings::save_tmdb(&state.pool, &state.crypto_keys, &t).await?;
    crate::tmdb::clear_cache();
    super::media::clear_public_image_client_cache();
    Ok(Json(json!({ "tmdb": tmdb_view(&t) })))
}

pub async fn test_tmdb(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let t = settings::load_tmdb(&state.pool, &state.crypto_keys).await?;
    let client = match TmdbClient::new(&t) {
        Ok(c) => c,
        Err(e) => return Ok(Json(json!({ "ok": false, "message": e.to_string() }))),
    };
    match client.test().await {
        Ok(()) => Ok(Json(json!({ "ok": true, "message": "TMDB 连接成功" }))),
        Err(e) => Ok(Json(json!({ "ok": false, "message": e.to_string() }))),
    }
}

/// Built-in defaults for settings pages ("恢复默认" buttons), single source of truth on the backend.
pub async fn settings_defaults() -> Json<Value> {
    Json(json!({
        "naming": NamingSettings::default(),
        "scan": ScanSettings::default(),
    }))
}

pub async fn put_scan(
    State(state): State<AppState>,
    Json(mut scan): Json<ScanSettings>,
) -> AppResult<Json<Value>> {
    if !(0.0..=1.0).contains(&scan.min_match_score) {
        return Err(AppError::bad("最低匹配度需在 0 到 1 之间"));
    }
    scan.skip_dirs = scan
        .skip_dirs
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if scan.ffprobe_path.trim().is_empty() {
        scan.ffprobe_path = "ffprobe".into();
    }
    scan.probe_timeout_secs = scan.probe_timeout_secs.clamp(10, 600);
    scan.refresh_hours = scan.refresh_hours.clamp(1, 168);
    settings::save_scan(&state.pool, &scan).await?;
    Ok(Json(json!({ "scan": scan })))
}

fn validate_naming(naming: &NamingSettings) -> Vec<String> {
    let mut errs = Vec::new();
    let folders: [(&str, &str); 5] = [
        ("movieFolder", &naming.movie_folder),
        ("collectionFolder", &naming.collection_folder),
        ("collectionMovieFolder", &naming.collection_movie_folder),
        ("tvFolder", &naming.tv_folder),
        ("seasonFolder", &naming.season_folder),
    ];
    for (label, tpl) in folders {
        if let Err(e) = naming::validate_template(tpl, Scope::Folder) {
            errs.push(format!("{label}: {e}"));
        }
    }
    let files: [(&str, &str); 2] = [
        ("movieFile", &naming.movie_file),
        ("episodeFile", &naming.episode_file),
    ];
    for (label, tpl) in files {
        if let Err(e) = naming::validate_template(tpl, Scope::File) {
            errs.push(format!("{label}: {e}"));
        }
    }
    errs
}

pub async fn put_naming(
    State(state): State<AppState>,
    Json(naming): Json<NamingSettings>,
) -> AppResult<Json<Value>> {
    let errs = validate_naming(&naming);
    if !errs.is_empty() {
        return Err(AppError::bad(format!("命名模板校验失败：{}", errs.join("；"))));
    }
    settings::save_naming(&state.pool, &naming).await?;
    Ok(Json(json!({ "naming": naming })))
}

pub async fn put_classification(
    State(state): State<AppState>,
    Json(cfg): Json<ClassificationSettings>,
) -> AppResult<Json<Value>> {
    let normalized = classify::validate_and_normalize(&cfg)?;
    settings::save_classification(&state.pool, &normalized).await?;
    Ok(Json(json!({ "classification": normalized })))
}

/// Restores the built-in default classification rules (movies + tv) and saves them.
pub async fn reset_classification(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let defaults = classify::default_classification();
    settings::save_classification(&state.pool, &defaults).await?;
    Ok(Json(json!({ "classification": defaults })))
}

pub async fn naming_tokens() -> Json<Value> {
    Json(json!({ "tokens": TOKENS, "defaults": NamingSettings::default() }))
}

fn sample_ctx() -> NameContext {
    NameContext {
        title: "钢铁侠".into(),
        original_title: "Iron Man".into(),
        year: Some(2008),
        tmdbid: Some(1726),
        rating: Some(7.6),
        collection: Some("漫威电影合集".into()),
        collection_tmdbid: Some(86311),
        season: Some(1),
        episode: Some(2),
        episode_title: Some("试播集".into()),
        air_date: Some("2008-05-02".into()),
        probe: Some(MediaProbe {
            resolution: Some("1080p".into()),
            video_codec: Some("AVC".into()),
            audio_codec: Some("AAC".into()),
            audio_channels: Some("5.1".into()),
            hdr: Some("HDR10".into()),
            bitrate_kbps: Some(8452),
            fps: Some(23.98),
            duration_secs: Some(7560.0),
            ..Default::default()
        }),
        group: Some("GROUP".into()),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewReq {
    pub naming: Option<NamingSettings>,
}

pub async fn naming_preview(
    State(state): State<AppState>,
    Json(req): Json<PreviewReq>,
) -> AppResult<Json<Value>> {
    let naming = match req.naming {
        Some(n) => n,
        None => settings::load_naming(&state.pool).await?,
    };
    let ctx = sample_ctx();
    let mut results = serde_json::Map::new();
    let render_one = |key: &str, tpl: String, scope: Scope, ctx: &NameContext, filename: bool| -> (String, Value) {
        let r = if filename {
            naming::render_filename(&tpl, scope, ctx)
        } else {
            naming::render(&tpl, scope, ctx)
        };
        let v = match r {
            Ok(s) if s.trim().is_empty() => json!({ "ok": false, "error": "渲染结果为空" }),
            Ok(s) => json!({ "ok": true, "value": s }),
            Err(e) => json!({ "ok": false, "error": e }),
        };
        (key.to_string(), v)
    };
    let pairs = [
        render_one("movieFolder", naming.movie_folder.clone(), Scope::Folder, &ctx, false),
        render_one("movieFile", naming.movie_file.clone(), Scope::File, &ctx, true),
        render_one("collectionFolder", naming.collection_folder.clone(), Scope::Folder, &ctx, false),
        render_one("collectionMovieFolder", naming.collection_movie_folder.clone(), Scope::Folder, &ctx, false),
        render_one("tvFolder", naming.tv_folder.clone(), Scope::Folder, &ctx, false),
        render_one("seasonFolder", naming.season_folder.clone(), Scope::Folder, &ctx, false),
        render_one("episodeFile", naming.episode_file.clone(), Scope::File, &ctx, true),
    ];
    for (k, v) in pairs {
        results.insert(k, v);
    }
    Ok(Json(json!({
        "results": results,
        "sample": {
            "title": ctx.title,
            "year": ctx.year,
            "tmdbid": ctx.tmdbid,
            "season": ctx.season,
            "episode": ctx.episode,
        }
    })))
}

// ---------- Guangya ----------

pub async fn guangya_status(State(state): State<AppState>) -> AppResult<Json<Value>> {
    Ok(Json(guangya_view(&state).await))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmsStartReq {
    pub phone: String,
}

pub async fn guangya_sms_start(
    State(state): State<AppState>,
    Json(req): Json<SmsStartReq>,
) -> AppResult<Json<Value>> {
    let phone = req.phone.trim();
    if phone.is_empty() {
        return Err(AppError::bad("请输入手机号（含国际区号，例如 +86 13800138000）"));
    }
    let v = state.guangya.sms_start(phone).await?;
    Ok(Json(v))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmsCompleteReq {
    pub phone: String,
    pub code: String,
    pub verification_id: String,
    pub captcha_token: String,
}

pub async fn guangya_sms_complete(
    State(state): State<AppState>,
    Json(req): Json<SmsCompleteReq>,
) -> AppResult<Json<Value>> {
    if req.code.trim().is_empty() {
        return Err(AppError::bad("请输入短信验证码"));
    }
    let _ = state
        .guangya
        .sms_complete(
            req.phone.trim(),
            req.code.trim(),
            &req.verification_id,
            &req.captcha_token,
        )
        .await?;
    let view = guangya_view(&state).await;
    crate::bus::publish(&state, "guangya", view.clone()).await;
    Ok(Json(view))
}

pub async fn guangya_qr_start(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let v = state.guangya.qr_start().await?;
    Ok(Json(v))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QrPollReq {
    pub device_code: String,
}

pub async fn guangya_qr_poll(
    State(state): State<AppState>,
    Json(req): Json<QrPollReq>,
) -> AppResult<Json<Value>> {
    if req.device_code.trim().is_empty() {
        return Err(AppError::bad("缺少 deviceCode"));
    }
    let mut v = state.guangya.qr_poll(req.device_code.trim()).await?;
    if v["status"] == "success" {
        let view = guangya_view(&state).await;
        crate::bus::publish(&state, "guangya", view.clone()).await;
        v["session"] = view;
    }
    Ok(Json(v))
}

pub async fn guangya_logout(State(state): State<AppState>) -> AppResult<Json<Value>> {
    state.guangya.logout().await?;
    let view = guangya_view(&state).await;
    crate::bus::publish(&state, "guangya", view.clone()).await;
    Ok(Json(view))
}

pub async fn guangya_assets(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let data = state.guangya.assets().await?;
    Ok(Json(json!({
        "totalSpaceSize": data["totalSpaceSize"].as_i64().unwrap_or(0),
        "usedSpaceSize": data["usedSpaceSize"].as_i64().unwrap_or(0),
    })))
}

pub fn _session_type_hint(_: &GuangyaSession) {}
