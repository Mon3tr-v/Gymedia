use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::error::{AppError, AppResult};
use crate::guangya::{CloudFile, GuangyaManager};

pub struct EnsuredPath {
    pub top_id: String,
    pub leaf_id: String,
}

const DEFAULT_DIR_CACHE_TTL: Duration = Duration::from_secs(120);

#[derive(Clone)]
struct CachedDir {
    id: String,
    expires_at: Instant,
}

/// 目录查找缓存：`(父目录 id, 名称小写) -> 目录 id`。
/// 扫描使用独立实例；单条重匹配/重试共享 AppState 中的进程级实例（带 TTL 与显式失效），
/// 避免每个任务重新列出分类目录 / 作品目录 / 季目录。
pub struct DirCache {
    map: Mutex<HashMap<(String, String), CachedDir>>,
    ttl: Duration,
}

impl Default for DirCache {
    fn default() -> Self {
        Self::new()
    }
}

impl DirCache {
    pub fn new() -> Self {
        Self::with_ttl(DEFAULT_DIR_CACHE_TTL)
    }

    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
            ttl,
        }
    }

    fn key(parent_id: &str, name: &str) -> (String, String) {
        (parent_id.to_string(), name.trim().to_lowercase())
    }

    fn get(&self, parent_id: &str, name: &str) -> Option<String> {
        let key = Self::key(parent_id, name);
        let mut guard = self.map.lock().ok()?;
        match guard.get(&key) {
            Some(entry) if entry.expires_at > Instant::now() => Some(entry.id.clone()),
            Some(_) => {
                guard.remove(&key);
                None
            }
            None => None,
        }
    }

    fn put(&self, parent_id: &str, name: &str, id: &str) {
        if let Ok(mut guard) = self.map.lock() {
            if guard.len() >= 20_000 {
                guard.clear();
            }
            guard.insert(
                Self::key(parent_id, name),
                CachedDir {
                    id: id.to_string(),
                    expires_at: Instant::now() + self.ttl,
                },
            );
        }
    }

    /// 目录被移动/删除后移除其缓存映射，防止后续任务拿到失效目录 id。
    pub fn invalidate_id(&self, id: &str) {
        if id.trim().is_empty() {
            return;
        }
        if let Ok(mut guard) = self.map.lock() {
            guard.retain(|_, v| v.id != id);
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

/// 沿单条父链向上清理空目录（用于单文件重匹配/重试收尾）：
/// 从 `start_id` 开始，每层仅 list 一次，非空立即停止，受保护目录不删。
/// 相比全盘 `cleanup_empty_dirs`，常规只需几次 API 调用。
pub async fn cleanup_empty_ancestors_upward(
    g: &GuangyaManager,
    start_id: &str,
    protected: &HashSet<String>,
) -> usize {
    let mut removed = 0usize;
    let mut dir_id = start_id.to_string();
    for _ in 0..64 {
        if dir_id.is_empty() || protected.contains(&dir_id) {
            break;
        }
        // 删除前先取父目录，否则删除后查不到父链
        let parent = match g.parent_id_of(&dir_id).await {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!("cleanup upward: parent of {dir_id} failed: {e}");
                break;
            }
        };
        let children = match g.list_all(&dir_id).await {
            Ok(c) => c,
            Err(_) => break,
        };
        if !children.is_empty() {
            break;
        }
        if g.delete_files(&[dir_id.clone()]).await.is_err() {
            break;
        }
        removed += 1;
        match parent {
            Some(p) if p != dir_id => dir_id = p,
            _ => break,
        }
    }
    removed
}

/// Recursively removes empty folders under each root in `root_ids` in bottom-up traversals.
/// Ids in `protected` (root itself + the 5 flow dirs) are never removed.
/// Folders are deleted through the cloud recycle bin (never permanently).
/// 只遍历传入的流转目录（staging/incomplete/failed/library/inbox），不会触碰云盘根目录下
/// 其它用户目录（如 `/ready`），避免全根遍历带来的上千次请求与潜在误删。
pub async fn cleanup_empty_dirs(
    g: &GuangyaManager,
    root_ids: &[String],
    protected: &HashSet<String>,
) -> AppResult<usize> {
    let mut removed = 0usize;
    for root_id in root_ids {
        if root_id.trim().is_empty() {
            continue;
        }
        // 传入的根（流转目录）受保护不会被删除，但会清理其内部空目录
        cleanup_dir_bottom_up(g, root_id, protected, 0, &mut removed).await;
    }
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
/// 传入共享 `DirCache` 时复用分类目录查找结果，避免每个作品都重新列目录。
pub async fn ensure_work_folder(
    g: &GuangyaManager,
    flow_dir_id: &str,
    category: &str,
    folder_name: &str,
    cache: Option<&DirCache>,
) -> AppResult<String> {
    let parent = ensure_category_parent_cached(g, flow_dir_id, category, cache).await?;
    Ok(ensure_folder_path_cached(g, &parent, &[folder_name.to_string()], cache)
        .await?
        .top_id)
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

        // 失效指定目录 id
        cache.put("p1", "Movies", "d1");
        cache.put("p2", "Movies", "d2");
        cache.invalidate_id("d1");
        assert_eq!(cache.get("p1", "Movies"), None);
        assert_eq!(cache.get("p2", "Movies"), Some("d2".into()));
    }

    #[tokio::test]
    async fn dir_cache_entries_expire_after_ttl() {
        let cache = DirCache::with_ttl(Duration::from_millis(30));
        cache.put("p1", "Season 1", "s1");
        assert_eq!(cache.get("p1", "season 1"), Some("s1".into()));
        tokio::time::sleep(Duration::from_millis(45)).await;
        assert_eq!(cache.get("p1", "Season 1"), None);
        // 过期后重新 put 可恢复
        cache.put("p1", "Season 1", "s2");
        assert_eq!(cache.get("p1", "Season 1"), Some("s2".into()));
    }
}
