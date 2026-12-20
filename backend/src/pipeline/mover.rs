use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;

use crate::error::{AppError, AppResult};
use crate::guangya::{CloudFile, GuangyaManager};

pub struct EnsuredPath {
    pub top_id: String,
    pub leaf_id: String,
}

/// 扫描内目录查找缓存：`(父目录 id, 名称小写) -> 目录 id`。
/// 仅在单次扫描中复用，避免每集重复列出分类目录 / 作品目录 / 季目录。
#[derive(Default)]
pub struct DirCache {
    map: Mutex<HashMap<(String, String), String>>,
}

impl DirCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn key(parent_id: &str, name: &str) -> (String, String) {
        (parent_id.to_string(), name.trim().to_lowercase())
    }

    fn get(&self, parent_id: &str, name: &str) -> Option<String> {
        let guard = self.map.lock().ok()?;
        guard.get(&Self::key(parent_id, name)).cloned()
    }

    fn put(&self, parent_id: &str, name: &str, id: &str) {
        if let Ok(mut guard) = self.map.lock() {
            if guard.len() >= 20_000 {
                guard.clear();
            }
            guard.insert(Self::key(parent_id, name), id.to_string());
        }
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.map.lock() {
            guard.clear();
        }
    }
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

async fn lookup_child_dir(
    g: &GuangyaManager,
    parent_id: &str,
    name: &str,
    cache: Option<&DirCache>,
) -> AppResult<Option<String>> {
    let clean = name.trim();
    if let Some(c) = cache {
        if let Some(id) = c.get(parent_id, clean) {
            return Ok(Some(id));
        }
    }
    let children = g.list_all(parent_id).await?;
    let found = children
        .iter()
        .find(|c| c.is_dir && c.file_name.eq_ignore_ascii_case(clean))
        .map(|c| c.file_id.clone());
    if let Some(c) = cache {
        for d in children.iter().filter(|x| x.is_dir) {
            c.put(parent_id, &d.file_name, &d.file_id);
        }
        if let Some(id) = &found {
            c.put(parent_id, clean, id);
        }
    }
    Ok(found)
}

/// Ensures every folder segment below `base_id` exists (creating missing ones, case-insensitive lookup).
/// Returns the id of the top-most segment folder (first segment) and the leaf folder.
pub async fn ensure_folder_path(
    g: &GuangyaManager,
    base_id: &str,
    segments: &[String],
) -> AppResult<EnsuredPath> {
    ensure_folder_path_cached(g, base_id, segments, None).await
}

pub async fn ensure_folder_path_cached(
    g: &GuangyaManager,
    base_id: &str,
    segments: &[String],
    cache: Option<&DirCache>,
) -> AppResult<EnsuredPath> {
    let mut current = base_id.to_string();
    let mut top: Option<String> = None;
    for seg in segments {
        let clean = seg.trim();
        if clean.is_empty() {
            return Err(AppError::internal("生成的目标目录名为空"));
        }
        let id = match lookup_child_dir(g, &current, clean, cache).await? {
            Some(id) => id,
            None => {
                let created = g.create_dir(&current, clean).await?.file_id;
                if let Some(c) = cache {
                    c.put(&current, clean, &created);
                }
                created
            }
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

/// Recursively removes empty folders under `root_id` in a single bottom-up traversal.
/// Ids in `protected` (root itself + the 5 flow dirs) are never removed.
/// Folders are deleted through the cloud recycle bin (never permanently).
pub async fn cleanup_empty_dirs(
    g: &GuangyaManager,
    root_id: &str,
    protected: &HashSet<String>,
) -> AppResult<usize> {
    let mut removed = 0usize;
    cleanup_dir_bottom_up(g, root_id, protected, 0, &mut removed).await;
    Ok(removed)
}

/// Returns `true` only when this directory was actually emptied and deleted (so the parent may become empty).
fn cleanup_dir_bottom_up<'a>(
    g: &'a GuangyaManager,
    dir_id: &'a str,
    protected: &'a HashSet<String>,
    depth: usize,
    removed: &'a mut usize,
) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
    Box::pin(async move {
        if depth > 64 {
            return false;
        }
        let children = match g.list_all(dir_id).await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("cleanup: list {dir_id} failed: {e}");
                return false;
            }
        };
        let mut empty = true;
        for c in children {
            if c.is_dir {
                if !cleanup_dir_bottom_up(g, &c.file_id, protected, depth + 1, removed).await {
                    empty = false;
                }
            } else {
                empty = false;
            }
        }
        if empty && depth > 0 && !protected.contains(dir_id) {
            if g.delete_files(&[dir_id.to_string()]).await.is_ok() {
                *removed += 1;
                return true;
            }
        }
        // root、受保护目录、非空目录或删除失败：对父目录来说仍然存在
        false
    })
}

/// Ensures the category folder (when non-empty) under a flow directory and returns its id.
/// With classification disabled (`category` empty) this is just the flow directory itself.
pub async fn ensure_category_parent(
    g: &GuangyaManager,
    flow_dir_id: &str,
    category: &str,
) -> AppResult<String> {
    ensure_category_parent_cached(g, flow_dir_id, category, None).await
}

pub async fn ensure_category_parent_cached(
    g: &GuangyaManager,
    flow_dir_id: &str,
    category: &str,
    cache: Option<&DirCache>,
) -> AppResult<String> {
    let c = category.trim();
    if c.is_empty() {
        return Ok(flow_dir_id.to_string());
    }
    Ok(ensure_folder_path_cached(g, flow_dir_id, &[c.to_string()], cache)
        .await?
        .leaf_id)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dir_cache_keys_are_case_insensitive_per_parent() {
        let cache = DirCache::new();
        cache.put("p1", "Movies", "d1");
        assert_eq!(cache.get("p1", "movies"), Some("d1".into()));
        assert_eq!(cache.get("p2", "movies"), None);
        cache.put("p1", " movies ", "d2");
        assert_eq!(cache.get("p1", "MOVIES"), Some("d2".into()));
        cache.clear();
        assert_eq!(cache.get("p1", "Movies"), None);
    }
}
