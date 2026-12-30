use axum::extract::{Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::settings::{self, DirRef, Directories, FlowDir};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListDirsQuery {
    pub parent_id: Option<String>,
}

pub async fn list_dirs(
    State(state): State<AppState>,
    Query(q): Query<ListDirsQuery>,
) -> AppResult<Json<Value>> {
    if !state.guangya.is_logged_in().await {
        return Err(AppError::bad("光鸭云盘尚未登录，请先到「设置 → 云盘账号」登录"));
    }
    let parent = q.parent_id.unwrap_or_default();
    let children = state
        .guangya
        .list_all(&parent)
        .await
        .map_err(|e| AppError::upstream(format!("读取云盘目录失败：{e}")))?;
    let mut dirs: Vec<Value> = children
        .into_iter()
        .filter(|c| c.is_dir)
        .map(|c| json!({ "id": c.file_id, "name": c.file_name, "parentId": c.parent_id }))
        .collect();
    dirs.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
    });
    Ok(Json(json!({ "parentId": parent, "dirs": dirs })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MkdirReq {
    pub parent_id: String,
    pub name: String,
}

pub async fn mkdir(
    State(state): State<AppState>,
    Json(req): Json<MkdirReq>,
) -> AppResult<Json<Value>> {
    if !state.guangya.is_logged_in().await {
        return Err(AppError::bad("光鸭云盘尚未登录"));
    }
    let name = req.name.trim();
    if name.is_empty() {
        return Err(AppError::bad("目录名不能为空"));
    }
    if name.contains('/') || name.contains('\\') || name == "." || name == ".." {
        return Err(AppError::bad("目录名不能包含 / 或 \\"));
    }
    if name.chars().count() > 100 {
        return Err(AppError::bad("目录名过长"));
    }
    let _permit = state
        .cloud_write_gate
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| AppError::internal("云盘写操作闸门已关闭"))?;
    let d = state
        .guangya
        .create_dir(req.parent_id.trim(), name)
        .await
        .map_err(|e| AppError::upstream(format!("新建目录失败：{e}")))?;
    Ok(Json(json!({
        "id": d.file_id,
        "name": if d.file_name.is_empty() { name.to_string() } else { d.file_name },
        "parentId": if d.parent_id.is_empty() { req.parent_id.clone() } else { d.parent_id.clone() },
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DefaultDirsReq {
    pub root: DirRef,
}

/// Creates the 5 standard flow folders under the chosen root (reusing existing ones) and saves config.
pub async fn create_default_dirs(
    State(state): State<AppState>,
    Json(req): Json<DefaultDirsReq>,
) -> AppResult<Json<Value>> {
    if !state.guangya.is_logged_in().await {
        return Err(AppError::bad("光鸭云盘尚未登录"));
    }
    let root = req.root;
    if root.id.trim().is_empty() {
        return Err(AppError::bad("请先选择云盘根目录"));
    }
    let root_name = if root.name.trim().is_empty() {
        "根目录".to_string()
    } else {
        root.name.trim().to_string()
    };
    let root_path = if root.path.trim().is_empty() {
        format!("/{root_name}")
    } else {
        let p = root.path.trim().trim_end_matches('/').to_string();
        if p.is_empty() { "/".to_string() } else { p }
    };
    let _gate = state
        .cloud_write_gate
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| AppError::internal("云盘写操作闸门已关闭"))?;
    let existing = state
        .guangya
        .list_all(&root.id)
        .await
        .map_err(|e| AppError::upstream(format!("读取根目录失败：{e}")))?;
    let mut dirs = Directories::default();
    dirs.root = Some(DirRef {
        id: root.id.clone(),
        name: root_name.clone(),
        path: root_path.clone(),
    });
    for flow in FlowDir::ALL {
        let name = flow.dir_name();
        let id = if let Some(found) = existing
            .iter()
            .find(|c| c.is_dir && c.file_name.eq_ignore_ascii_case(name))
        {
            found.file_id.clone()
        } else {
            state
                .guangya
                .create_dir(&root.id, name)
                .await
                .map_err(|e| AppError::upstream(format!("创建目录 {name} 失败：{e}")))?
                .file_id
        };
        let path = format!("{}/{}", root_path.trim_end_matches('/'), name);
        dirs.set(
            flow,
            Some(DirRef {
                id,
                name: name.to_string(),
                path,
            }),
        );
    }
    settings::save_directories(&state.pool, &dirs).await?;
    crate::bus::log_activity(
        &state,
        "info",
        "cloud",
        &format!("已在 {} 下生成默认标准目录", root_path),
        None,
    )
    .await;
    Ok(Json(json!({ "directories": dirs })))
}
