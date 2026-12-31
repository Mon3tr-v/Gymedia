mod api;
mod ass_fonts;
mod auth;
mod bus;
mod config;
mod crypto;
mod emby_proxy;
mod error;
mod guangya;
mod jobs;
mod media;
mod miaochuan;
mod models;
mod ops;
mod pipeline;
mod settings;
mod state;
mod strm;
mod tmdb;
mod version;

use std::sync::Arc;

use tower_http::trace::TraceLayer;

#[tokio::main]
async fn main() {
    version::mark_started();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,sqlx=warn,hyper=warn,reqwest=warn".into()),
        )
        .init();

    let cfg = match config::AppConfig::from_env() {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(12)
        .connect(&cfg.database_url)
        .await
        .expect("failed to connect to PostgreSQL");
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("failed to run database migrations");

    let keys =
        crypto::CryptoKeys::derive_with_play_secret(&cfg.app_secret, cfg.playgy_secret.as_deref());
    if let Err(e) = settings::migrate_settings_secrets(&pool, &keys).await {
        tracing::error!("failed to migrate settings secrets to enc:v2: {e}");
    }

    let redis = redis::Client::open(cfg.redis_url.clone()).expect("invalid REDIS_URL");
    let device_id = settings::get_or_create_device_id(&pool)
        .await
        .expect("failed to load device id");
    let guangya = guangya::GuangyaManager::new(pool.clone(), keys.clone(), device_id)
        .await
        .expect("failed to init guangya manager");
    let bus = bus::EventBus::new();
    bus::spawn_subscriber(redis.clone(), bus.clone());

    // Bind first so the ffprobe Range proxy can point at the actual local port.
    let listener = tokio::net::TcpListener::bind(&cfg.bind_addr)
        .await
        .expect("failed to bind TCP listener");
    let local_port = listener.local_addr().expect("listener local addr").port();

    let (strm_work_tx, strm_work_rx) = tokio::sync::mpsc::unbounded_channel();
    let state = state::AppState {
        pool,
        redis,
        config: Arc::new(cfg.clone()),
        crypto_keys: Arc::new(keys),
        bus,
        guangya,
        probe_token: uuid::Uuid::new_v4().simple().to_string(),
        probe_base_url: format!("http://127.0.0.1:{local_port}"),
        strm_running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        strm_op_lock: Arc::new(tokio::sync::Mutex::new(())),
        strm_work_tx,
        strm_work_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        miaochuan: Arc::new(miaochuan::MiaochuanRuntime::default()),
        ops: Arc::new(ops::OperationManager::new()),
        dir_cache: Arc::new(pipeline::mover::DirCache::new()),
        cloud_write_gate: Arc::new(tokio::sync::Semaphore::new(1)),
        play_rate: Arc::new(strm::PlayRateLimiter::default()),
    };
    strm::spawn_work_sync_worker(state.clone(), strm_work_rx);

    // Built-in Emby reverse proxy (302 direct playback) on its own port.
    {
        let proxy_state = emby_proxy::ProxyState::new(state.clone());
        let proxy_bind = cfg.emby_proxy_bind.clone();
        tokio::spawn(async move {
            if let Err(e) = emby_proxy::serve(proxy_state, &proxy_bind).await {
                tracing::error!("emby reverse proxy failed to start on {proxy_bind}: {e}");
            }
        });
    }

    jobs::recover_stale_tasks(&state).await;
    if let Err(e) = jobs::recover_interrupted_media(&state).await {
        tracing::error!("failed to recover interrupted media files: {e}");
    }
    miaochuan::recover_stale(&state.pool).await;
    miaochuan::spawn_pending_upload_reaper();
    jobs::spawn_scheduler(state.clone());

    // 仅同源部署（nginx / Vite 开发代理），不启用跨域 CORS；避免任意网站携带 token 调用 API。
    let app = api::router(state.clone()).layer(TraceLayer::new_for_http());

    tracing::info!("gymedia backend listening on {}", cfg.bind_addr);
    axum::serve(listener, app).await.expect("server error");
}
