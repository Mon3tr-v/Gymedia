use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;

use crate::error::{AppError, AppResult};
use crate::guangya::{CloudFile, GuangyaManager};

pub struct EnsuredPath {
    pub top_id: String,
    pub leaf_id: String,
}

pub async fn find_child_dir(
    g: &GuangyaManager,
    parent_id: &str,
    name: &str,
) -> AppResult<Option<CloudFile>> {
    let children = g.list_all(parent_id).await?;
    Ok(children
        .into_iter()
        .find(|c| c.is_dir && c.file_name.eq_ignore_ascii_case(name.trim())))
}

/// Ensures every folder segment below `base_id` exists (creating missing ones, case-insensitive lookup).
/// Returns the id of the top-most segment folder (first segment) and the leaf folder.
pub async fn ensure_folder_path(
    g: &GuangyaManager,
    base_id: &str,
    segments: &[String],
) -> AppResult<EnsuredPath> {
    let mut current = base_id.to_string();
    let mut top: Option<String> = None;
    for seg in segments {
        let clean = seg.trim();
        if clean.is_empty() {
            return Err(AppError::internal("生成的目标目录名为空"));
        }
        let child = find_child_dir(g, &current, clean).await?;
        let id = match child {
            Some(c) => c.file_id,
            None => g.create_dir(&current, clean).await?.file_id,
        };
        if top.is_none() {
            top = Some(id.clone());
        }
        current = id;
    }
    let top_id = top.unwrap_or_else(|| base_id.to_string());
    Ok(EnsuredPath {
        top_id,
        leaf_id: current,
    })
}

fn move_folder_merge_inner<'a>(
    g: &'a GuangyaManager,
    folder_id: &'a str,
    folder_name: &'a str,
    target_parent_id: &'a str,
) -> Pin<Box<dyn Future<Output = AppResult<String>> + Send + 'a>> {
    Box::pin(async move {
        if folder_id == target_parent_id {
            return Ok(folder_id.to_string());
        }
        if let Some(existing) = find_child_dir(g, target_parent_id, folder_name).await? {
            if existing.file_id == folder_id {
                return Ok(existing.file_id);
            }
            // Same-name folder already exists in target: merge children recursively.
            let children = g.list_all(folder_id).await?;
            for child in &children {
                if child.is_dir {
                    move_folder_merge_inner(g, &child.file_id, &child.file_name, &existing.file_id)
                        .await?;
                } else {
                    g.move_files(&[child.file_id.clone()], &existing.file_id)
                        .await?;
                }
            }
            let left = g.list_all(folder_id).await?;
            if left.is_empty() {
                let _ = g.delete_files(&[folder_id.to_string()]).await;
            }
            Ok(existing.file_id)
        } else {
            g.move_files(&[folder_id.to_string()], target_parent_id)
                .await?;
            Ok(folder_id.to_string())
        }
    })
}

/// Moves a cloud folder into `target_parent_id`. If a folder with the same name exists there,
/// its contents are merged into the existing folder and the (now empty) source folder is removed.
/// Returns the folder id at the destination.
pub async fn move_folder_merge(
    g: &GuangyaManager,
    folder_id: &str,
    folder_name: &str,
    target_parent_id: &str,
) -> AppResult<String> {
    move_folder_merge_inner(g, folder_id, folder_name, target_parent_id).await
}

/// Recursively removes empty folders under `root_id` (deepest first).
/// Ids in `protected` (root itself + the 5 flow dirs) are never removed.
/// Folders are deleted through the cloud recycle bin (never permanently).
pub async fn cleanup_empty_dirs(
    g: &GuangyaManager,
    root_id: &str,
    protected: &HashSet<String>,
) -> AppResult<usize> {
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();
    let mut dirs: Vec<(String, usize)> = Vec::new();
    queue.push_back((root_id.to_string(), 0));
    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(root_id.to_string());
    while let Some((id, depth)) = queue.pop_front() {
        if depth > 64 {
            continue;
        }
        let children = match g.list_all(&id).await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("cleanup: list {id} failed: {e}");
                continue;
            }
        };
        for c in children {
            if c.is_dir && visited.insert(c.file_id.clone()) {
                dirs.push((c.file_id.clone(), depth + 1));
                queue.push_back((c.file_id, depth + 1));
            }
        }
    }
    dirs.sort_by(|a, b| b.1.cmp(&a.1));
    let mut removed = 0usize;
    for (id, _) in dirs {
        if protected.contains(&id) {
            continue;
        }
        let children = match g.list_all(&id).await {
            Ok(c) => c,
            Err(_) => continue,
        };
        if children.is_empty() && g.delete_files(&[id.clone()]).await.is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

/// Ensures the category folder (when non-empty) under a flow directory and returns its id.
/// With classification disabled (`category` empty) this is just the flow directory itself.
pub async fn ensure_category_parent(
    g: &GuangyaManager,
    flow_dir_id: &str,
    category: &str,
) -> AppResult<String> {
    let c = category.trim();
    if c.is_empty() {
        return Ok(flow_dir_id.to_string());
    }
    Ok(ensure_folder_path(g, flow_dir_id, &[c.to_string()]).await?.leaf_id)
}

/// Ensures `<flow>/<category?>/<folder_name>` and returns the id of the work folder itself.
pub async fn ensure_work_folder(
    g: &GuangyaManager,
    flow_dir_id: &str,
    category: &str,
    folder_name: &str,
) -> AppResult<String> {
    let parent = ensure_category_parent(g, flow_dir_id, category).await?;
    Ok(ensure_folder_path(g, &parent, &[folder_name.to_string()]).await?.top_id)
}
