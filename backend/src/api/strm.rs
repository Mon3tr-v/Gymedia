use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::settings::{self, StrmSettings, StrmSource};
use crate::state::AppState;
use crate::{crypto::mask_secret, strm};

pub fn strm_view(s: &StrmSettings) -> Value {
    let data_dir = s.data_dir.trim_end_matches('/');
    let proxy_port = std::env::var("EMBY_PROXY_BIND")
        .unwrap_or_else(|_| "0.0.0.0:8099".into())
        .rsplit(':')
        .next()
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(8099);
    json!({
        "dataDir": s.data_dir,
        "strmRoot": format!("{data_dir}/strm"),
        "baseUrl": s.base_url,
        "sources": s.sources,
        "syncSubtitles": true,
        "syncFonts": s.sync_fonts,
        "syncAudio": s.sync_audio,
        "syncExtras": s.sync_extras,
        "embedAssFonts": s.embed_ass_fonts,
        "localFontDir": s.local_font_dir,
        "autoSyncLibrary": s.auto_sync_library,
        "embyUrl": s.emby_url,
        "embyDataDir": s.emby_data_dir,
        "hasEmbyApiKey": !s.emby_api_key.is_empty(),
        "embyApiKeyMasked": mask_secret(&s.emby_api_key),
        "embyProxyPort": proxy_port,
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StrmPayload {
    pub data_dir: String,
    pub base_url: String,
    pub sources: Vec<StrmSource>,
    pub sync_fonts: bool,
    pub sync_audio: bool,
    pub sync_extras: bool,
    pub embed_ass_fonts: Option<bool>,
    pub local_font_dir: Option<String>,
    pub auto_sync_library: Option<bool>,
    pub emby_url: String,
    pub emby_data_dir: String,
    pub emby_api_key: Option<String>,
}

pub async fn put_strm(
    State(state): State<AppState>,
    Json(payload): Json<StrmPayload>,
) -> AppResult<Json<Value>> {
    let existing = settings::load_strm(&state.pool, &state.crypto_keys).await?;
    let api_key = match payload.emby_api_key {
        Some(v) if !v.trim().is_empty() => v.trim().to_string(),
        _ => existing.emby_api_key.clone(),
    };
    let candidate = StrmSettings {
        data_dir: payload.data_dir,
        base_url: payload.base_url,
        sources: payload.sources,
        sync_subtitles: true,
        sync_fonts: payload.sync_fonts,
        sync_audio: payload.sync_audio,
        sync_extras: payload.sync_extras,
        embed_ass_fonts: payload.embed_ass_fonts.unwrap_or(existing.embed_ass_fonts),
        local_font_dir: payload
            .local_font_dir
            .unwrap_or_else(|| existing.local_font_dir.clone()),
        auto_sync_library: payload.auto_sync_library.unwrap_or(existing.auto_sync_library),
        emby_url: payload.emby_url,
        emby_data_dir: payload.emby_data_dir,
        emby_api_key: api_key,
    };
    let normalized = settings::normalize_strm_settings(&candidate)?;
    settings::save_strm(&state.pool, &state.crypto_keys, &normalized).await?;
    Ok(Json(json!({ "strm": strm_view(&normalized) })))
}

pub async fn strm_sync(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let cfg = settings::load_strm(&state.pool, &state.crypto_keys).await?;
    if !cfg.sources.is_empty() && cfg.base_url.trim().is_empty() {
        return Err(AppError::bad("请先填写外部访问地址再同步 STRM"));
    }
    let started = strm::spawn_sync(state.clone());
    Ok(Json(json!({ "started": started })))
}

pub async fn strm_status(State(state): State<AppState>) -> Json<Value> {
    Json(strm::status(&state).await)
}

#[derive(Debug, Deserialize)]
pub struct PlayQuery {
    pub sig: Option<String>,
    pub exp: Option<String>,
}

/// Public playback gateway: verifies HMAC + expiry and answers 302 with a fresh Guangya signed CDN URL.
pub async fn playgy(
    State(state): State<AppState>,
    Path((file_id, size, _filename)): Path<(String, i64, String)>,
    Query(q): Query<PlayQuery>,
) -> Response {
    let exp = q.exp.as_deref().and_then(|v| v.trim().parse::<i64>().ok());
    strm::playgy_response(&state, &file_id, size, q.sig.as_deref().unwrap_or(""), exp).await
}
