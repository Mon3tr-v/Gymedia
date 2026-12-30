use axum::extract::State;
use axum::http::HeaderMap;
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::{self, AuthUser};
use crate::error::{AppError, AppResult};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct SetupReq {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub struct LoginReq {
    pub username: String,
    pub password: String,
}

fn token_from_headers(headers: &HeaderMap) -> Option<String> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(|s| s.trim().to_string())
}

pub async fn status(State(state): State<AppState>, headers: HeaderMap) -> AppResult<Json<Value>> {
    let count = auth::admin_count(&state.pool).await?;
    let authenticated = match token_from_headers(&headers)
        .and_then(|t| auth::verify_token(&state.config.jwt_secret, &t))
    {
        Some(user) => {
            let current_version: Option<i32> =
                sqlx::query_scalar("SELECT token_version FROM admins WHERE id = $1")
                    .bind(user.id)
                    .fetch_optional(&state.pool)
                    .await?;
            current_version == Some(user.token_version)
        }
        None => false,
    };
    Ok(Json(json!({
        "needsSetup": count == 0,
        "authenticated": authenticated,
    })))
}

pub async fn setup(
    State(state): State<AppState>,
    Json(req): Json<SetupReq>,
) -> AppResult<Json<Value>> {
    let user = auth::create_admin(&state.pool, &req.username, &req.password).await?;
    let token = auth::issue_token(&state.config.jwt_secret, &user)?;
    tracing::info!("admin initialized: {}", user.username);
    Ok(Json(json!({
        "token": token,
        "user": { "id": user.id, "username": user.username },
    })))
}

pub async fn login(
    State(state): State<AppState>,
    Json(req): Json<LoginReq>,
) -> AppResult<Json<Value>> {
    if req.username.trim().is_empty() || req.password.is_empty() {
        return Err(AppError::bad("请输入用户名和密码"));
    }
    auth::ensure_login_allowed(&req.username)?;
    let user = match auth::verify_login(&state.pool, &req.username, &req.password).await {
        Ok(u) => {
            auth::clear_login_failures(&req.username);
            u
        }
        Err(e) => {
            if matches!(e, AppError::Unauthorized(_)) {
                auth::record_login_failure(&req.username);
            }
            return Err(e);
        }
    };
    let token = auth::issue_token(&state.config.jwt_secret, &user)?;
    Ok(Json(json!({
        "token": token,
        "user": { "id": user.id, "username": user.username },
    })))
}

pub async fn me(Extension(user): Extension<AuthUser>) -> Json<Value> {
    Json(json!({ "id": user.id, "username": user.username }))
}

pub async fn logout(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> AppResult<Json<Value>> {
    auth::revoke_all_tokens(&state.pool, user.id).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangePasswordReq {
    pub current_password: String,
    pub new_password: String,
}

pub async fn change_password(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Json(req): Json<ChangePasswordReq>,
) -> AppResult<Json<Value>> {
    let updated = auth::change_password(
        &state.pool,
        user.id,
        &req.current_password,
        &req.new_password,
    )
    .await?;
    let token = auth::issue_token(&state.config.jwt_secret, &updated)?;
    Ok(Json(json!({
        "ok": true,
        "token": token,
        "user": { "id": updated.id, "username": updated.username },
    })))
}
