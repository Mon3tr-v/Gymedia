use once_cell::sync::Lazy;
use regex::Regex;
use serde::Serialize;

use crate::media::probe::{normalize_audio_codec, normalize_video_codec, MediaProbe};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Folder,
    File,
}

impl Scope {
    fn as_str(&self) -> &'static str {
        match self {
            Scope::Folder => "folder",
            Scope::File => "file",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TokenInfo {
    pub name: &'static str,
    /// 简短示例值（如 resolution → 2160p），用于前端 token 面板的预览
    pub example: &'static str,
    pub description: &'static str,
    pub scopes: &'static [&'static str],
}

const BOTH: &[&str] = &["folder", "file"];
const FILE_ONLY: &[&str] = &["file"];

pub const TOKENS: &[TokenInfo] = &[
    TokenInfo { name: "title", example: "钢铁侠", description: "作品标题（TMDB zh-CN 本地化标题）", scopes: BOTH },
    TokenInfo { name: "original_title", example: "Iron Man", description: "原始标题", scopes: BOTH },
    TokenInfo { name: "year", example: "2008", description: "年份（电影上映年 / 剧集首播年）", scopes: BOTH },
    TokenInfo { name: "tmdbid", example: "1726", description: "TMDB ID（电影 ID / 剧集 ID）", scopes: BOTH },
    TokenInfo { name: "rating", example: "7.6", description: "TMDB 评分（1 位小数）", scopes: BOTH },
    TokenInfo { name: "collection", example: "漫威电影合集", description: "所属合集名（非合集为空）", scopes: BOTH },
    TokenInfo { name: "collection_tmdbid", example: "86311", description: "所属合集 TMDB ID", scopes: BOTH },
    TokenInfo { name: "season", example: "01", description: "季号（目录模板仅 Season 目录可用）", scopes: BOTH },
    TokenInfo { name: "episode", example: "02", description: "集号（ffprobe 之外来自 TMDB 季集匹配）", scopes: FILE_ONLY },
    TokenInfo { name: "episode_title", example: "试播集", description: "集标题（电影为空）", scopes: FILE_ONLY },
    TokenInfo { name: "air_date", example: "2008-05-02", description: "播出 / 上映日期 YYYY-MM-DD", scopes: FILE_ONLY },
    TokenInfo { name: "resolution", example: "2160p", description: "真实分辨率档位（ffprobe）", scopes: FILE_ONLY },
    TokenInfo { name: "video_codec", example: "HEVC", description: "视频编码（ffprobe；标准写法如 AVC / HEVC / AV1）", scopes: FILE_ONLY },
    TokenInfo { name: "audio_codec", example: "FLAC", description: "首条音轨编码（ffprobe；标准写法如 AAC / FLAC / E-AC-3）", scopes: FILE_ONLY },
    TokenInfo { name: "audio_channels", example: "7.1", description: "首条音轨声道（ffprobe）", scopes: FILE_ONLY },
    TokenInfo { name: "hdr", example: "HDR10", description: "动态范围 HDR10 / HLG / DV（ffprobe）", scopes: FILE_ONLY },
    TokenInfo { name: "bitrate", example: "8452kbps", description: "总码率（ffprobe format.bit_rate）", scopes: FILE_ONLY },
    TokenInfo { name: "fps", example: "23.98", description: "平均帧率（ffprobe avg_frame_rate）", scopes: FILE_ONLY },
    TokenInfo { name: "duration", example: "126", description: "时长分钟（ffprobe）", scopes: FILE_ONLY },
    TokenInfo { name: "group", example: "VCB-Studio", description: "原文件名中的压制组", scopes: FILE_ONLY },
];

const NUMERIC_TOKENS: &[&str] = &["year", "tmdbid", "collection_tmdbid", "season", "episode"];

#[derive(Debug, Clone, Default)]
pub struct NameContext {
    pub title: String,
    pub original_title: String,
    pub year: Option<i32>,
    pub tmdbid: Option<i64>,
    pub rating: Option<f64>,
    pub collection: Option<String>,
    pub collection_tmdbid: Option<i64>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub episode_title: Option<String>,
    pub air_date: Option<String>,
    pub probe: Option<MediaProbe>,
    pub group: Option<String>,
}

fn token_value(name: &str, ctx: &NameContext) -> Option<String> {
    let fmt_fps = |f: f64| -> String {
        if (f - f.round()).abs() < 0.005 {
            format!("{:.0}", f)
        } else {
            format!("{:.2}", f)
        }
    };
    let v = match name {
        "title" => ctx.title.clone(),
        "original_title" => ctx.original_title.clone(),
        "year" => ctx.year.map(|y| y.to_string()).unwrap_or_default(),
        "tmdbid" => ctx.tmdbid.map(|v| v.to_string()).unwrap_or_default(),
        "rating" => ctx.rating.map(|r| format!("{r:.1}")).unwrap_or_default(),
        "collection" => ctx.collection.clone().unwrap_or_default(),
        "collection_tmdbid" => ctx
            .collection_tmdbid
            .map(|v| v.to_string())
            .unwrap_or_default(),
        "season" => ctx.season.map(|v| v.to_string()).unwrap_or_default(),
        "episode" => ctx.episode.map(|v| v.to_string()).unwrap_or_default(),
        "episode_title" => ctx.episode_title.clone().unwrap_or_default(),
        "air_date" => ctx.air_date.clone().unwrap_or_default(),
        "resolution" => ctx
            .probe
            .as_ref()
            .and_then(|p| p.resolution.clone())
            .unwrap_or_default(),
        "video_codec" => ctx
            .probe
            .as_ref()
            .and_then(|p| p.video_codec.as_deref())
            .map(normalize_video_codec)
            .unwrap_or_default(),
        "audio_codec" => ctx
            .probe
            .as_ref()
            .and_then(|p| p.audio_codec.as_deref())
            .map(normalize_audio_codec)
            .unwrap_or_default(),
        "audio_channels" => ctx
            .probe
            .as_ref()
            .and_then(|p| p.audio_channels.clone())
            .unwrap_or_default(),
        "hdr" => ctx
            .probe
            .as_ref()
            .and_then(|p| p.hdr.clone())
            .unwrap_or_default(),
        "bitrate" => ctx
            .probe
            .as_ref()
            .and_then(|p| p.bitrate_kbps)
            .map(|k| format!("{k}kbps"))
            .unwrap_or_default(),
        "fps" => ctx.probe.as_ref().and_then(|p| p.fps).map(fmt_fps).unwrap_or_default(),
        "duration" => ctx
            .probe
            .as_ref()
            .and_then(|p| p.duration_secs)
            .map(|s| format!("{:.0}", (s / 60.0).round()))
            .unwrap_or_default(),
        "group" => ctx.group.clone().unwrap_or_default(),
        _ => return None,
    };
    Some(v)
}

struct ParsedToken<'a> {
    name: &'a str,
    pad: Option<usize>,
}

enum Segment<'a> {
    Literal(char),
    Token(ParsedToken<'a>),
}

fn parse_template<'a>(template: &'a str, scope: Scope) -> Result<Vec<Segment<'a>>, String> {
    let mut out: Vec<Segment<'a>> = Vec::new();
    let chars: Vec<(usize, char)> = template.char_indices().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let (_, ch) = chars[i];
        if ch == '{' {
            if i + 1 < chars.len() && chars[i + 1].1 == '{' {
                out.push(Segment::Literal('{'));
                i += 2;
                continue;
            }
            // find closing '}'
            let mut j = i + 1;
            while j < chars.len() && chars[j].1 != '}' {
                j += 1;
            }
            if j >= chars.len() {
                return Err(format!("模板中存在未闭合的 '{{'（位置 {}）", chars[i].0));
            }
            let start_byte = chars[i].0 + 1;
            let end_byte = chars[j].0;
            let inner = &template[start_byte..end_byte];
            let (name, fmt) = match inner.split_once(':') {
                Some((n, f)) => (n.trim(), Some(f.trim())),
                None => (inner.trim(), None),
            };
            let info = TOKENS
                .iter()
                .find(|t| t.name == name)
                .ok_or_else(|| format!("未知 token {{{name}}}"))?;
            if !info.scopes.contains(&scope.as_str()) {
                return Err(format!(
                    "token {{{name}}} 不能用于{}模板",
                    if scope == Scope::Folder { "目录" } else { "文件" }
                ));
            }
            let mut pad = None;
            if let Some(f) = fmt {
                if f.is_empty() || !f.chars().all(|c| c.is_ascii_digit()) {
                    return Err(format!(
                        "token {{{name}}} 的格式修饰无效：'{f}'（仅支持 :0N 补零，如 :02）"
                    ));
                }
                if !NUMERIC_TOKENS.contains(&name) {
                    return Err(format!("token {{{name}}} 是文本类型，不支持格式修饰"));
                }
                let width: usize = f
                    .parse()
                    .map_err(|_| format!("token {{{name}}} 的补零宽度无效"))?;
                if !(1..=4).contains(&width) {
                    return Err(format!("token {{{name}}} 的补零宽度需在 1–4 之间"));
                }
                pad = Some(width);
            }
            out.push(Segment::Token(ParsedToken { name, pad }));
            i = j + 1;
        } else if ch == '}' {
            if i + 1 < chars.len() && chars[i + 1].1 == '}' {
                out.push(Segment::Literal('}'));
                i += 2;
            } else {
                return Err(format!("模板中存在孤立的 '}}'（位置 {}），字面量请写 '}}}}'", chars[i].0));
            }
        } else {
            out.push(Segment::Literal(ch));
            i += 1;
        }
    }
    Ok(out)
}

pub fn validate_template(template: &str, scope: Scope) -> Result<(), String> {
    if template.trim().is_empty() {
        return Err("模板不能为空".into());
    }
    parse_template(template, scope).map(|_| ())
}

pub fn render(template: &str, scope: Scope, ctx: &NameContext) -> Result<String, String> {
    let segments = parse_template(template, scope)?;
    let mut raw = String::new();
    for seg in segments {
        match seg {
            Segment::Literal(c) => raw.push(c),
            Segment::Token(tok) => {
                let mut val = token_value(tok.name, ctx).unwrap_or_default();
                if let Some(width) = tok.pad {
                    if let Ok(n) = val.parse::<i64>() {
                        val = format!("{n:0width$}");
                    }
                }
                raw.push_str(&val);
            }
        }
    }
    Ok(cleanup(&raw, false))
}

pub fn render_filename(template: &str, scope: Scope, ctx: &NameContext) -> Result<String, String> {
    let segments = parse_template(template, scope)?;
    let mut raw = String::new();
    for seg in segments {
        match seg {
            Segment::Literal(c) => raw.push(c),
            Segment::Token(tok) => {
                let mut val = token_value(tok.name, ctx).unwrap_or_default();
                if let Some(width) = tok.pad {
                    if let Ok(n) = val.parse::<i64>() {
                        val = format!("{n:0width$}");
                    }
                }
                raw.push_str(&val);
            }
        }
    }
    Ok(cleanup(&raw, true))
}

static RE_EMPTY_BRACKETS: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\(\s*\)|\[\s*\]|\{\s*\}|（\s*）|【\s*】").unwrap());
static RE_MULTI_DASH: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?:\s*-\s*){2,}").unwrap());
static RE_WS: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s+").unwrap());
static RE_SPACE_BEFORE_CLOSE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s+([\)\]\}）】])").unwrap());
static RE_SPACE_AFTER_OPEN: Lazy<Regex> = Lazy::new(|| Regex::new(r"([\(\[\{（【])\s+").unwrap());

/// Cleans a rendered template result: collapses spaces, drops empty brackets, dangling separators
/// and characters that are invalid on common filesystems. Applies to both folder names and filenames
/// (folder templates could otherwise inject `/`, `..`, control chars etc. into cloud directory names).
pub fn cleanup(raw: &str, is_filename: bool) -> String {
    let mut s = raw.to_string();
    s = RE_WS.replace_all(&s, " ").to_string();
    for _ in 0..4 {
        let next = RE_EMPTY_BRACKETS.replace_all(&s, "").to_string();
        if next == s {
            break;
        }
        s = next;
    }
    s = RE_SPACE_BEFORE_CLOSE.replace_all(&s, "$1").to_string();
    s = RE_SPACE_AFTER_OPEN.replace_all(&s, "$1").to_string();
    s = s.trim().to_string();
    s = RE_MULTI_DASH.replace_all(&s, " - ").to_string();
    let mut cleaned = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            cleaned.push(' ');
        } else if (ch as u32) < 0x20 {
            // drop control characters
        } else {
            cleaned.push(ch);
        }
    }
    s = RE_WS.replace_all(&cleaned, " ").to_string();
    // collapse "  -  [ ]" leftovers and trim dangling separators
    s = s.trim().to_string();
    loop {
        let before = s.clone();
        s = s.trim_matches(|c: char| c.is_whitespace() || c == '-' || c == '|' || c == '·').to_string();
        s = s.trim_end_matches(['.', ',', '，', '、']).to_string();
        s = s.trim_start_matches(['.', ',', '，', '、']).to_string();
        if s == before {
            break;
        }
    }
    s = RE_WS.replace_all(&s, " ").trim().to_string();
    let max_len = if is_filename { 180 } else { 120 };
    let chars: Vec<char> = s.chars().collect();
    if chars.len() > max_len {
        let truncated: String = chars.into_iter().take(max_len).collect();
        s = truncated
            .trim_end_matches(|c: char| c.is_whitespace() || c == '-' || c == '.')
            .to_string();
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_ctx() -> NameContext {
        NameContext {
            title: "钢铁侠".into(),
            original_title: "Iron Man".into(),
            year: Some(2008),
            tmdbid: Some(1726),
            rating: Some(7.6),
            collection: Some("漫威电影合集".into()),
            collection_tmdbid: Some(86311),
            season: Some(1),
            episode: Some(2),
            episode_title: Some("试播集".into()),
            air_date: Some("2008-05-02".into()),
            probe: Some(MediaProbe {
                resolution: Some("1080p".into()),
                video_codec: Some("AVC".into()),
                audio_codec: Some("AAC".into()),
                hdr: None,
                bitrate_kbps: Some(8452),
                fps: Some(23.98),
                duration_secs: Some(7560.0),
                ..Default::default()
            }),
            group: Some("GROUP".into()),
        }
    }

    #[test]
    fn render_movie_folder() {
        let ctx = sample_ctx();
        assert_eq!(render("{title} ({year}) [tmdb-{tmdbid}]", Scope::Folder, &ctx).unwrap(), "钢铁侠 (2008) [tmdb-1726]");
    }

    #[test]
    fn render_movie_file_cleans_empty() {
        let ctx = sample_ctx();
        let s = render_filename(
            "{title} ({year}) - {resolution} {video_codec} {audio_codec} {hdr}",
            Scope::File,
            &ctx,
        )
        .unwrap();
        assert_eq!(s, "钢铁侠 (2008) - 1080p AVC AAC");
    }

    #[test]
    fn render_episode_padding() {
        let ctx = sample_ctx();
        let s = render_filename(
            "{title} - S{season:02}E{episode:02} - {episode_title} - {resolution} {video_codec} {audio_codec} {hdr}",
            Scope::File,
            &ctx,
        )
        .unwrap();
        assert_eq!(s, "钢铁侠 - S01E02 - 试播集 - 1080p AVC AAC");
    }

    #[test]
    fn codec_tokens_normalize_legacy_labels() {
        let mut ctx = sample_ctx();
        let probe = ctx.probe.as_mut().unwrap();
        probe.video_codec = Some("hevc".into());
        probe.audio_codec = Some("flac".into());
        probe.audio_channels = Some("5.1".into());
        let s = render(
            "{resolution} {video_codec} {audio_codec} {audio_channels}",
            Scope::File,
            &ctx,
        )
        .unwrap();
        assert_eq!(s, "1080p HEVC FLAC 5.1");
    }

    #[test]
    fn rejects_unknown_and_bad_scope() {
        assert!(validate_template("{title} {foo}", Scope::File).is_err());
        assert!(validate_template("{resolution}", Scope::Folder).is_err());
        assert!(validate_template("{title} {season:02}", Scope::Folder).is_ok());
        assert!(validate_template("{title} {title:02}", Scope::File).is_err());
        assert!(validate_template("{title", Scope::File).is_err());
    }

    #[test]
    fn folder_names_sanitize_path_separators_and_illegal_chars() {
        let mut ctx = sample_ctx();
        ctx.title = "A/B\\C:D*E?F\"G<H>I|J".into();
        let folder = render("{title}", Scope::Folder, &ctx).unwrap();
        for ch in ['/', '\\', ':', '*', '?', '"', '<', '>', '|'] {
            assert!(!folder.contains(ch), "folder {folder:?} still contains {ch:?}");
        }
        assert_eq!(folder, "A B C D E F G H I J");

        ctx.title = "../..".into();
        assert_eq!(render("{title}", Scope::Folder, &ctx).unwrap(), "");

        ctx.title = "长".repeat(200);
        assert_eq!(render("{title}", Scope::Folder, &ctx).unwrap().chars().count(), 120);
    }
}
