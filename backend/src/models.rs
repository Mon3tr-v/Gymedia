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
