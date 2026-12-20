use axum::extract::{Request, State};
use axum::http::header::AUTHORIZATION;
use axum::middleware::Next;
use axum::response::Response;
use argon2::password_hash::rand_core::OsRng as PwOsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use chrono::Utc;
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::state::AppState;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub sub: i64,
    pub username: String,
    pub exp: usize,
    pub iat: usize,
}

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub id: i64,
    pub username: String,
}

pub async fn admin_count(pool: &PgPool) -> AppResult<i64> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM admins")
        .fetch_one(pool)
        .await?;
    Ok(count)
}

pub async fn create_admin(pool: &PgPool, username: &str, password: &str) -> AppResult<AuthUser> {
    let username = username.trim();
    if username.len() < 2 {
        return Err(AppError::bad("用户名至少 2 个字符"));
    }
    if password.len() < 6 {
        return Err(AppError::bad("密码至少 6 个字符"));
    }
    let count = admin_count(pool).await?;
    if count > 0 {
        return Err(AppError::conflict("管理员已初始化"));
    }
    let salt = SaltString::generate(&mut PwOsRng);
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| AppError::internal(format!("hash password failed: {e}")))?
        .to_string();
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO admins (username, password_hash) VALUES ($1, $2) RETURNING id",
    )
    .bind(username)
    .bind(&hash)
    .fetch_one(pool)
    .await?;
    Ok(AuthUser {
        id,
        username: username.to_string(),
    })
}

pub async fn verify_login(pool: &PgPool, username: &str, password: &str) -> AppResult<AuthUser> {
    let row: Option<(i64, String, String)> = sqlx::query_as(
        "SELECT id, username, password_hash FROM admins WHERE username = $1",
    )
    .bind(username.trim())
    .fetch_optional(pool)
    .await?;
    let Some((id, name, hash)) = row else {
        return Err(AppError::Unauthorized("用户名或密码错误".into()));
    };
    let parsed = PasswordHash::new(&hash)
        .map_err(|e| AppError::internal(format!("invalid password hash: {e}")))?;
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .map_err(|_| AppError::Unauthorized("用户名或密码错误".into()))?;
    Ok(AuthUser { id, username: name })
}

pub fn issue_token(secret: &str, user: &AuthUser) -> AppResult<String> {
    let now = Utc::now().timestamp() as usize;
    let claims = Claims {
        sub: user.id,
        username: user.username.clone(),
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
    if let Some(q) = req.uri().query() {
        for pair in q.split('&') {
            if let Some(v) = pair.strip_prefix("token=") {
                return urlencoding::decode(v).ok().map(|s| s.to_string());
            }
        }
    }
    None
}

/// Axum middleware: requires a valid admin JWT (header `Authorization: Bearer` or `?token=` for SSE).
pub async fn require_auth(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Result<Response, AppError> {
    let token = extract_token(&req)
        .ok_or_else(|| AppError::Unauthorized("未登录".into()))?;
    let user = verify_token(&state.config.jwt_secret, &token)
        .ok_or_else(|| AppError::Unauthorized("登录已失效，请重新登录".into()))?;
    req.extensions_mut().insert(user);
    Ok(next.run(req).await)
}
