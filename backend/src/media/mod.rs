pub mod classify;
pub mod naming;
pub mod parser;
pub mod probe;
pub mod subtitle;

pub const VIDEO_EXTS: &[&str] = &[
    "mkv", "mp4", "avi", "mov", "wmv", "flv", "ts", "m2ts", "mts", "webm", "rmvb", "rm", "mpg",
    "mpeg", "m4v", "vob", "iso",
];

pub fn is_video_ext(ext: &str) -> bool {
    VIDEO_EXTS.contains(&ext.to_lowercase().as_str())
}

pub fn is_sample_name(file_name: &str) -> bool {
    let lower = file_name.to_lowercase();
    let stem = lower.rsplit_once('.').map(|(s, _)| s).unwrap_or(&lower);
    stem == "sample" || stem.ends_with(".sample") || stem.ends_with("-sample") || stem.ends_with(" sample")
        || stem.starts_with("sample.") || stem.starts_with("sample-") || stem.starts_with("sample ")
}
