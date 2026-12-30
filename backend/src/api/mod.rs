pub mod auth;
pub mod cloud;
pub mod events;
pub mod media;
pub mod ops;
pub mod probe;
pub mod settings;
pub mod strm;
pub mod works;

use axum::extract::{DefaultBodyLimit, State};
use axum::routing::{delete, get, post, put};
use axum::{middleware, Json, Router};
use serde_json::{json, Value};

use crate::auth::require_auth;
use crate::error::AppResult;
use crate::miaochuan;
use crate::state::AppState;

pub fn router(state: AppState) -> Router {
    let public = Router::new()
        .route("/api/health", get(health))
        .route("/api/version", get(version_info))
        .route("/api/auth/status", get(auth::status))
        .route("/api/auth/setup", post(auth::setup))
        .route("/api/auth/login", post(auth::login))
        .route("/api/public/image", get(media::public_image))
        // Internal only (not under /api, so nginx never proxies it): Range proxy used by ffprobe.
        .route("/internal/probe/{file_id}", get(probe::probe_stream))
        // Public HMAC-signed STRM playback gateway (302 → fresh cloud direct link).
        .route("/playgy/{file_id}/{size}/{filename}", get(strm::playgy).head(strm::playgy));

    let protected = Router::new()
        .route("/api/auth/me", get(auth::me))
        .route("/api/auth/logout", post(auth::logout))
        .route("/api/auth/password", post(auth::change_password))
        .route("/api/dashboard", get(media::dashboard))
        .route("/api/counts", get(media::counts))
        .route("/api/settings", get(settings::get_settings))
        .route("/api/settings/defaults", get(settings::settings_defaults))
        .route("/api/settings/directories", put(settings::put_directories))
        .route("/api/settings/tmdb", put(settings::put_tmdb))
        .route("/api/settings/tmdb/test", post(settings::test_tmdb))
        .route("/api/settings/scan", put(settings::put_scan))
        .route("/api/settings/naming", put(settings::put_naming))
        .route("/api/settings/classification", put(settings::put_classification))
        .route("/api/settings/classification/reset", post(settings::reset_classification))
        .route("/api/settings/strm", put(strm::put_strm))
        .route("/api/strm/sync", post(strm::strm_sync))
        .route("/api/strm/status", get(strm::strm_status))
        .route("/api/naming/tokens", get(settings::naming_tokens))
        .route("/api/naming/preview", post(settings::naming_preview))
        .route("/api/guangya/status", get(settings::guangya_status))
        .route("/api/guangya/login/sms/start", post(settings::guangya_sms_start))
        .route("/api/guangya/login/sms/complete", post(settings::guangya_sms_complete))
        .route("/api/guangya/login/qr/start", post(settings::guangya_qr_start))
        .route("/api/guangya/login/qr/poll", post(settings::guangya_qr_poll))
        .route("/api/guangya/logout", post(settings::guangya_logout))
        .route("/api/guangya/assets", get(settings::guangya_assets))
        .route("/api/cloud/dirs", get(cloud::list_dirs))
        .route("/api/cloud/mkdir", post(cloud::mkdir))
        .route("/api/cloud/default-dirs", post(cloud::create_default_dirs))
        .route("/api/scan/start", post(media::start_scan))
        .route("/api/tasks", get(media::list_tasks))
        .route("/api/tasks/{id}", get(media::get_task))
        .route("/api/media", get(media::list_media))
        .route("/api/tmdb/search", get(media::tmdb_search))
        .route("/api/media/{id}/rematch", post(media::rematch))
        .route("/api/jobs", get(ops::list_jobs))
        .route("/api/jobs/{id}", get(ops::get_job))
        .route("/api/media/retry-failed", post(media::retry_all_failed))
        .route("/api/media/{id}", delete(media::delete_media))
        .route("/api/media/{id}/retry", post(media::retry))
        .route("/api/alerts", get(media::list_alerts))
        .route("/api/alerts/read-all", post(media::read_all_alerts))
        .route("/api/alerts/{id}/read", post(media::read_alert))
        .route("/api/works", get(works::list_works))
        .route("/api/works/refresh", post(works::refresh_works))
        .route("/api/works/confirm", post(works::confirm_batch))
        .route("/api/works/{id}", get(works::get_work).delete(works::delete_work))
        .route("/api/works/{id}/confirm", post(works::confirm))
        .route("/api/works/{id}/items/{item_id}/ignore", post(works::ignore_item))
        .route("/api/works/{id}/seasons/{season}/ignore", post(works::ignore_season))
        .route("/api/events", get(events::sse))
        // 请求体由处理函数自行流式落到临时文件并限制 512MB（避免整包读入内存）
        .route(
            "/api/miaochuan/parse",
            post(miaochuan::parse_preview).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/miaochuan/import",
            post(miaochuan::start_import).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/miaochuan/export", post(miaochuan::start_export))
        .route("/api/miaochuan/jobs", get(miaochuan::list_jobs))
        .route(
            "/api/miaochuan/jobs/{id}",
            get(miaochuan::get_job).delete(miaochuan::delete_job),
        )
        .route("/api/miaochuan/jobs/{id}/items", get(miaochuan::list_items))
        .route("/api/miaochuan/jobs/{id}/pause", post(miaochuan::pause_job))
        .route("/api/miaochuan/jobs/{id}/resume", post(miaochuan::resume_job))
        .route("/api/miaochuan/jobs/{id}/cancel", post(miaochuan::cancel_job))
        .route("/api/miaochuan/jobs/{id}/cleanup-sample", post(miaochuan::cleanup_sample))
        .route("/api/miaochuan/jobs/{id}/export", get(miaochuan::download_export))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_auth));

    public.merge(protected).with_state(state)
}

async fn health(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let db_ok = sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&state.pool)
        .await
        .is_ok();
    let mut conn = state.redis.get_multiplexed_async_connection().await.ok();
    let redis_ok = match conn.as_mut() {
        Some(c) => redis::cmd("PING").query_async::<String>(c).await.is_ok(),
        None => false,
    };
    Ok(Json(json!({
        "status": if db_ok { "ok" } else { "degraded" },
        "db": db_ok,
        "redis": redis_ok,
        "time": chrono::Utc::now().to_rfc3339(),
    })))
}

/// 公开版本信息：前端用于确认当前运行镜像的 Git 提交与构建时间。
async fn version_info() -> Json<Value> {
    Json(crate::version::info())
}
