use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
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
    let authenticated = token_from_headers(&headers)
        .and_then(|t| auth::verify_token(&state.config.jwt_secret, &t))
        .is_some();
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
    let user = auth::verify_login(&state.pool, &req.username, &req.password).await?;
    let token = auth::issue_token(&state.config.jwt_secret, &user)?;
    Ok(Json(json!({
        "token": token,
        "user": { "id": user.id, "username": user.username },
    })))
}

pub async fn me(user: axum::Extension<AuthUser>) -> Json<Value> {
    Json(json!({ "id": user.id, "username": user.username }))
}
