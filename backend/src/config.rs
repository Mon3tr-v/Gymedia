use std::env;

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub database_url: String,
    pub redis_url: String,
    pub app_secret: String,
    pub jwt_secret: String,
    pub bind_addr: String,
    pub data_dir: String,
    pub emby_proxy_bind: String,
}

impl AppConfig {
    pub fn from_env() -> Self {
        let _ = dotenvy::dotenv();
        Self {
            database_url: env::var("DATABASE_URL")
                .unwrap_or_else(|_| "postgres://gymedia:gymedia@gymedia-db:5432/gymedia".into()),
            redis_url: env::var("REDIS_URL").unwrap_or_else(|_| "redis://gymedia-redis:6379".into()),
            app_secret: env::var("APP_SECRET").unwrap_or_else(|_| "gymedia-dev-app-secret-change-me".into()),
            jwt_secret: env::var("JWT_SECRET").unwrap_or_else(|_| "gymedia-dev-jwt-secret-change-me".into()),
            bind_addr: env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".into()),
            data_dir: env::var("DATA_DIR").unwrap_or_else(|_| "./data".into()),
            emby_proxy_bind: env::var("EMBY_PROXY_BIND").unwrap_or_else(|_| "0.0.0.0:8099".into()),
        }
    }
}
