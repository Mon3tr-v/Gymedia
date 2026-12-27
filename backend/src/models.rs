use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct WorkRow {
    pub id: i64,
    pub kind: String,
    pub tmdb_id: i64,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub poster_path: Option<String>,
    pub overview: Option<String>,
    pub folder_name: String,
    pub folder_id: Option<String>,
    pub category: String,
    pub status: String,
    pub needs_attention: bool,
    pub attention_note: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct WorkItemRow {
    pub id: i64,
    pub work_id: i64,
    pub kind: String,
    pub tmdb_id: Option<i64>,
    pub season_number: Option<i32>,
    pub episode_number: Option<i32>,
    pub title: String,
    pub air_date: Option<chrono::NaiveDate>,
    pub released: bool,
    pub ignored: bool,
    pub present: bool,
    pub media_file_id: Option<i64>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct MediaFileRow {
    pub id: i64,
    pub cloud_file_id: String,
    pub parent_id: String,
    pub name: String,
    pub original_name: Option<String>,
    pub ext: Option<String>,
    pub size: i64,
    pub cloud_path: Option<String>,
    pub status: String,
    pub failure_code: Option<String>,
    pub failure_reason: Option<String>,
    pub parsed: Option<serde_json::Value>,
    pub probe: Option<serde_json::Value>,
    pub candidates: Option<serde_json::Value>,
    pub tmdb_type: Option<String>,
    pub tmdb_id: Option<i64>,
    pub forced: bool,
    pub work_id: Option<i64>,
    pub work_item_id: Option<i64>,
    pub season_number: Option<i32>,
    pub episode_number: Option<i32>,
    pub episode_end: Option<i32>,
    pub renamed_name: Option<String>,
    pub target_dir: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct CompanionRow {
    pub id: i64,
    pub media_file_id: i64,
    pub cloud_file_id: String,
    pub parent_id: String,
    pub original_name: String,
    pub role: String,
    pub lang_tags: Option<String>,
    pub target_name: String,
    pub moved: bool,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct TaskRow {
    pub id: i64,
    pub kind: String,
    pub status: String,
    pub total: i32,
    pub processed: i32,
    pub succeeded: i32,
    pub failed: i32,
    pub message: Option<String>,
    pub started_at: chrono::DateTime<chrono::Utc>,
    pub finished_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ActivityLogRow {
    pub id: i64,
    pub level: String,
    pub category: String,
    pub message: String,
    pub meta: Option<serde_json::Value>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct AlertRow {
    pub id: i64,
    pub kind: String,
    pub work_id: Option<i64>,
    pub title: String,
    pub message: String,
    pub read: bool,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// 媒体类型顶层目录名（英文）：位于 staging/incomplete/library 下，分类/作品目录之上。
/// 剧集 → `TV Shows`，电影 → `Movies`，系列合集 → `Collections`。
pub fn kind_root_dir(kind: &str) -> &'static str {
    match kind {
        "tv" => "TV Shows",
        "movie" => "Movies",
        "collection" => "Collections",
        _ => "Other",
    }
}

/// 媒体文件相对所属流转目录的目录路径：`<类型顶层目录>/<分类?>/<作品目录...>`。
pub fn relative_target_dir(kind: &str, category: &str, segments: &[String]) -> String {
    let mut parts: Vec<&str> = vec![kind_root_dir(kind)];
    let c = category.trim();
    if !c.is_empty() {
        parts.push(c);
    }
    for seg in segments {
        parts.push(seg.as_str());
    }
    parts.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_root_dirs_are_english() {
        assert_eq!(kind_root_dir("tv"), "TV Shows");
        assert_eq!(kind_root_dir("movie"), "Movies");
        assert_eq!(kind_root_dir("collection"), "Collections");
        assert_eq!(kind_root_dir("unknown"), "Other");
    }

    #[test]
    fn relative_target_dir_includes_type_then_optional_category() {
        let segs_tv = vec![
            "胆大党 (2024) [240411]".to_string(),
            "Season 01".to_string(),
        ];
        assert_eq!(
            relative_target_dir("tv", "日漫", &segs_tv),
            "TV Shows/日漫/胆大党 (2024) [240411]/Season 01"
        );
        assert_eq!(
            relative_target_dir("tv", "  ", &segs_tv),
            "TV Shows/胆大党 (2024) [240411]/Season 01"
        );
        let segs_movie = vec!["维珍朋克：发条女孩 (2025) [1360829]".to_string()];
        assert_eq!(
            relative_target_dir("movie", "动画电影", &segs_movie),
            "Movies/动画电影/维珍朋克：发条女孩 (2025) [1360829]"
        );
        let segs_col = vec![
            "名侦探柯南剧场版（系列） [39199]".to_string(),
            "名侦探柯南：唐红的恋歌 (2017) [438058]".to_string(),
        ];
        assert_eq!(
            relative_target_dir("collection", "动画电影", &segs_col),
            "Collections/动画电影/名侦探柯南剧场版（系列） [39199]/名侦探柯南：唐红的恋歌 (2017) [438058]"
        );
    }
}
