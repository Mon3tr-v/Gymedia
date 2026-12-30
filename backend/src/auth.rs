use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::http::header::AUTHORIZATION;
use axum::middleware::Next;
use axum::response::Response;
use argon2::password_hash::rand_core::OsRng as PwOsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use chrono::Utc;
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::state::AppState;

pub const MIN_PASSWORD_CHARS: usize = 8;
const MAX_LOGIN_FAILURES: u32 = 5;
const LOGIN_LOCK_DURATION: Duration = Duration::from_secs(300);
const LOGIN_FAILURE_WINDOW: Duration = Duration::from_secs(900);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub sub: i64,
    pub username: String,
    /// Admin token version; password change / logout increments it to revoke old tokens.
    #[serde(default)]
    pub ver: i32,
    pub exp: usize,
    pub iat: usize,
}

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub id: i64,
    pub username: String,
    pub token_version: i32,
}

pub async fn admin_count(pool: &PgPool) -> AppResult<i64> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM admins")
        .fetch_one(pool)
        .await?;
    Ok(count)
}

fn validate_password(password: &str) -> AppResult<()> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(AppError::bad(format!(
            "密码至少 {MIN_PASSWORD_CHARS} 个字符"
        )));
    }
    Ok(())
}

pub async fn create_admin(pool: &PgPool, username: &str, password: &str) -> AppResult<AuthUser> {
    let username = username.trim();
    if username.chars().count() < 2 {
        return Err(AppError::bad("用户名至少 2 个字符"));
    }
    validate_password(password)?;
    let salt = SaltString::generate(&mut PwOsRng);
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| AppError::internal(format!("hash password failed: {e}")))?
        .to_string();
    // 用表级排他锁把「检查是否已有管理员 + 插入」做成原子操作，避免并发 setup 竞态。
    let mut tx = pool.begin().await?;
    sqlx::query("LOCK TABLE admins IN EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM admins")
        .fetch_one(&mut *tx)
        .await?;
    if count > 0 {
        return Err(AppError::conflict("管理员已初始化"));
    }
    let (id, token_version): (i64, i32) = sqlx::query_as(
        "INSERT INTO admins (username, password_hash) VALUES ($1, $2) RETURNING id, token_version",
    )
    .bind(username)
    .bind(&hash)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(AuthUser {
        id,
        username: username.to_string(),
        token_version,
    })
}

pub async fn verify_login(pool: &PgPool, username: &str, password: &str) -> AppResult<AuthUser> {
    let row: Option<(i64, String, String, i32)> = sqlx::query_as(
        "SELECT id, username, password_hash, token_version FROM admins WHERE username = $1",
    )
    .bind(username.trim())
    .fetch_optional(pool)
    .await?;
    let Some((id, name, hash, token_version)) = row else {
        return Err(AppError::Unauthorized("用户名或密码错误".into()));
    };
    let parsed = PasswordHash::new(&hash)
        .map_err(|e| AppError::internal(format!("invalid password hash: {e}")))?;
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .map_err(|_| AppError::Unauthorized("用户名或密码错误".into()))?;
    Ok(AuthUser {
        id,
        username: name,
        token_version,
    })
}

pub async fn change_password(
    pool: &PgPool,
    user_id: i64,
    current_password: &str,
    new_password: &str,
) -> AppResult<AuthUser> {
    validate_password(new_password)?;
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT username, password_hash FROM admins WHERE id = $1")
            .bind(user_id)
            .fetch_optional(pool)
            .await?;
    let Some((username, hash)) = row else {
        return Err(AppError::not_found("管理员不存在"));
    };
    let parsed = PasswordHash::new(&hash)
        .map_err(|e| AppError::internal(format!("invalid password hash: {e}")))?;
    Argon2::default()
        .verify_password(current_password.as_bytes(), &parsed)
        .map_err(|_| AppError::bad("当前密码错误"))?;
    let salt = SaltString::generate(&mut PwOsRng);
    let new_hash = Argon2::default()
        .hash_password(new_password.as_bytes(), &salt)
        .map_err(|e| AppError::internal(format!("hash password failed: {e}")))?
        .to_string();
    let token_version: i32 = sqlx::query_scalar(
        "UPDATE admins SET password_hash = $1, token_version = token_version + 1 WHERE id = $2 RETURNING token_version",
    )
    .bind(&new_hash)
    .bind(user_id)
    .fetch_one(pool)
    .await?;
    Ok(AuthUser {
        id: user_id,
        username,
        token_version,
    })
}

/// 注销当前管理员的所有已签发 JWT（单管理员场景；含其它设备上的会话）。
pub async fn revoke_all_tokens(pool: &PgPool, user_id: i64) -> AppResult<()> {
    sqlx::query("UPDATE admins SET token_version = token_version + 1 WHERE id = $1")
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

#[derive(Clone)]
struct LoginFailure {
    failures: u32,
    last_failure: Instant,
    locked_until: Option<Instant>,
}

static LOGIN_FAILURES: Lazy<Mutex<HashMap<String, LoginFailure>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

fn login_key(username: &str) -> String {
    username.trim().to_lowercase()
}

/// 登录防爆破：同一用户名连续失败 5 次后锁定 5 分钟。
pub fn ensure_login_allowed(username: &str) -> AppResult<()> {
    let key = login_key(username);
    let mut guard = LOGIN_FAILURES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(st) = guard.get(&key) {
        if let Some(until) = st.locked_until {
            if until > Instant::now() {
                return Err(AppError::too_many("登录失败次数过多，请稍后再试"));
            }
        }
    }
    // 防止大量随机用户名导致内存增长
    if guard.len() > 2048 {
        let now = Instant::now();
        guard.retain(|_, st| {
            now.saturating_duration_since(st.last_failure) < LOGIN_FAILURE_WINDOW
                || st.locked_until.map(|u| u > now).unwrap_or(false)
        });
    }
    Ok(())
}

pub fn record_login_failure(username: &str) {
    let key = login_key(username);
    let mut guard = LOGIN_FAILURES.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let st = guard.entry(key).or_insert(LoginFailure {
        failures: 0,
        last_failure: now,
        locked_until: None,
    });
    if now.saturating_duration_since(st.last_failure) >= LOGIN_FAILURE_WINDOW {
        st.failures = 0;
        st.locked_until = None;
    }
    st.failures += 1;
    st.last_failure = now;
    if st.failures >= MAX_LOGIN_FAILURES {
        st.locked_until = Some(now + LOGIN_LOCK_DURATION);
        st.failures = 0;
    }
}

pub fn clear_login_failures(username: &str) {
    LOGIN_FAILURES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&login_key(username));
}

pub fn issue_token(secret: &str, user: &AuthUser) -> AppResult<String> {
    let now = Utc::now().timestamp() as usize;
    let claims = Claims {
        sub: user.id,
        username: user.username.clone(),
        ver: user.token_version,
        iat: now,
        exp: now + 7 * 24 * 3600,
    };
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| AppError::internal(format!("jwt encode failed: {e}")))
}

pub fn verify_token(secret: &str, token: &str) -> Option<AuthUser> {
    let data = decode::<Claims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &Validation::default(),
    )
    .ok()?;
    Some(AuthUser {
        id: data.claims.sub,
        username: data.claims.username,
        token_version: data.claims.ver,
    })
}

fn extract_token(req: &Request) -> Option<String> {
    if let Some(value) = req.headers().get(AUTHORIZATION) {
        if let Ok(s) = value.to_str() {
            if let Some(rest) = s.strip_prefix("Bearer ") {
                return Some(rest.trim().to_string());
            }
        }
    }
    // `?token=` 仅用于无法设置 Authorization 头的 SSE（EventSource）；其它接口一律要求 Header。
    if req.uri().path() == "/api/events" {
        if let Some(q) = req.uri().query() {
            for pair in q.split('&') {
                if let Some(v) = pair.strip_prefix("token=") {
                    return urlencoding::decode(v).ok().map(|s| s.to_string());
                }
            }
        }
    }
    None
}

/// Axum middleware: requires a valid admin JWT (`Authorization: Bearer`; `?token=` only for `/api/events`)
/// and checks the admin `token_version` so password change / logout can revoke old tokens.
pub async fn require_auth(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Result<Response, AppError> {
    let token = extract_token(&req)
        .ok_or_else(|| AppError::Unauthorized("未登录".into()))?;
    let user = verify_token(&state.config.jwt_secret, &token)
        .ok_or_else(|| AppError::Unauthorized("登录已失效，请重新登录".into()))?;
    let current_version: Option<i32> =
        sqlx::query_scalar("SELECT token_version FROM admins WHERE id = $1")
            .bind(user.id)
            .fetch_optional(&state.pool)
            .await?;
    match current_version {
        Some(v) if v == user.token_version => {}
        _ => return Err(AppError::Unauthorized("登录已失效，请重新登录".into())),
    }
    req.extensions_mut().insert(user);
    Ok(next.run(req).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_rate_limiter_locks_after_repeated_failures() {
        let user = "unit-test-rate-limit-user";
        clear_login_failures(user);
        assert!(ensure_login_allowed(user).is_ok());
        for _ in 0..MAX_LOGIN_FAILURES {
            record_login_failure(user);
        }
        let err = ensure_login_allowed(user).unwrap_err();
        assert!(matches!(err, AppError::TooManyRequests(_)));
        clear_login_failures(user);
        assert!(ensure_login_allowed(user).is_ok());
    }

    #[test]
    fn password_policy_requires_min_length() {
        assert!(validate_password("short").is_err());
        assert!(validate_password("12345678").is_ok());
        assert!(validate_password("八个字符的密码啊").is_ok());
    }

    #[test]
    fn query_token_only_allowed_for_sse_endpoint() {
        let req = axum::http::Request::builder()
            .uri("/api/works?token=abc")
            .body(axum::body::Body::empty())
            .unwrap();
        assert!(extract_token(&req).is_none());

        let req = axum::http::Request::builder()
            .uri("/api/events?token=abc")
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(extract_token(&req).as_deref(), Some("abc"));

        let req = axum::http::Request::builder()
            .uri("/api/works")
            .header(AUTHORIZATION, "Bearer xyz")
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(extract_token(&req).as_deref(), Some("xyz"));
    }
}
