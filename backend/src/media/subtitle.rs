use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompanionRole {
    Subtitle,
    Audio,
    Font,
}

impl CompanionRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            CompanionRole::Subtitle => "subtitle",
            CompanionRole::Audio => "audio",
            CompanionRole::Font => "font",
        }
    }
}

pub const SUBTITLE_EXTS: &[&str] = &["ass", "ssa", "srt", "sup", "sub", "idx", "vtt"];
pub const AUDIO_EXTS: &[&str] = &["mka", "flac", "opus", "aac", "ac3", "eac3", "dts", "thd", "m4a", "mp3", "wav"];
pub const FONT_EXTS: &[&str] = &["ttf", "otf", "ttc", "woff", "woff2"];

pub fn ext_of(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, e)| e.trim().to_lowercase())
        .unwrap_or_default()
}

pub fn stem_of(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((s, _)) => s,
        None => name,
    }
}

/// Returns the companion role for an extension, if it is a handled companion type.
pub fn role_for_ext(ext: &str) -> Option<CompanionRole> {
    let e = ext.to_lowercase();
    if SUBTITLE_EXTS.contains(&e.as_str()) {
        Some(CompanionRole::Subtitle)
    } else if AUDIO_EXTS.contains(&e.as_str()) {
        Some(CompanionRole::Audio)
    } else if FONT_EXTS.contains(&e.as_str()) {
        Some(CompanionRole::Font)
    } else {
        None
    }
}

#[derive(Debug, Clone)]
pub struct CompanionInfo {
    pub role: CompanionRole,
    /// Normalized language tags joined with '.' (e.g. "chs", "jpn.chs"), None if nothing recognized.
    pub lang_tags: Option<String>,
}

static SINGLE_MAP: Lazy<HashMap<&'static str, &'static str>> = Lazy::new(|| {
    let mut m = HashMap::new();
    let chs = [
        "sc", "chs", "zh-cn", "zh-hans", "zh-sg", "zh", "gb", "简", "简体", "简中", "简体中文",
        "hans", "cn", "zho-chs", "chn", "简中字", "简体中字", "chs&chs",
    ];
    for k in chs {
        m.insert(k, "chs");
    }
    let cht = [
        "tc", "cht", "zh-tw", "zh-hk", "zh-hant", "zh-mo", "big5", "繁", "繁体", "繁中", "繁體",
        "繁體中文", "繁体中文", "hant", "tw", "hk", "zho-cht", "繁中字", "繁體中字",
    ];
    for k in cht {
        m.insert(k, "cht");
    }
    let jpn = ["jp", "jpn", "ja", "jap", "日", "日语", "日文", "日語"];
    for k in jpn {
        m.insert(k, "jpn");
    }
    let eng = ["en", "eng", "english", "英", "英语", "英文", "英語"];
    for k in eng {
        m.insert(k, "eng");
    }
    let kor = ["ko", "kor", "kr", "韩", "韩语", "韩文", "韓", "韓語", "韓文"];
    for k in kor {
        m.insert(k, "kor");
    }
    let others: &[(&str, &[&str])] = &[
        ("fre", &["fr", "fre", "fra", "法语", "法文"]),
        ("ger", &["de", "ger", "deu", "德语", "德文"]),
        ("spa", &["es", "spa", "西语", "西班牙语"]),
        ("rus", &["ru", "rus", "俄语", "俄文"]),
        ("por", &["pt", "por", "葡语", "葡萄牙语"]),
        ("ita", &["it", "ita", "意语", "意大利语"]),
        ("tha", &["th", "tha", "泰语"]),
        ("vie", &["vi", "vie", "越语", "越南语"]),
        ("ara", &["ar", "ara", "阿语", "阿拉伯语"]),
    ];
    for (canon, keys) in others {
        for k in *keys {
            m.insert(k, canon);
        }
    }
    m
});

/// Multi-language tokens (written as one token, possibly joined by `-`, `_`, `&` handled by caller).
static COMBINED_MAP: Lazy<HashMap<&'static str, Vec<&'static str>>> = Lazy::new(|| {
    let mut m: HashMap<&'static str, Vec<&'static str>> = HashMap::new();
    let entries: &[(&str, &[&str])] = &[
        ("jpsc", &["jpn", "chs"]),
        ("jptc", &["jpn", "cht"]),
        ("jpchs", &["jpn", "chs"]),
        ("jpcht", &["jpn", "cht"]),
        ("jpnchs", &["jpn", "chs"]),
        ("jpncht", &["jpn", "cht"]),
        ("jpnsc", &["jpn", "chs"]),
        ("jpntc", &["jpn", "cht"]),
        ("jp-sc", &["jpn", "chs"]),
        ("jp-tc", &["jpn", "cht"]),
        ("chseng", &["chs", "eng"]),
        ("chteng", &["cht", "eng"]),
        ("engchs", &["eng", "chs"]),
        ("简英", &["chs", "eng"]),
        ("简英双语", &["chs", "eng"]),
        ("简英双字", &["chs", "eng"]),
        ("简英字幕", &["chs", "eng"]),
        ("繁英", &["cht", "eng"]),
        ("繁英双语", &["cht", "eng"]),
        ("中英", &["chs", "eng"]),
        ("中英双字", &["chs", "eng"]),
        ("中英双语", &["chs", "eng"]),
        ("中英字幕", &["chs", "eng"]),
        ("中英文字幕", &["chs", "eng"]),
        ("简繁", &["chs", "cht"]),
        ("简繁双语", &["chs", "cht"]),
        ("简繁字幕", &["chs", "cht"]),
        ("简繁中字", &["chs", "cht"]),
        ("简繁双字", &["chs", "cht"]),
        ("chs_cht", &["chs", "cht"]),
        ("cht_chs", &["cht", "chs"]),
        ("日简", &["jpn", "chs"]),
        ("日繁", &["jpn", "cht"]),
        ("简日", &["jpn", "chs"]),
        ("繁日", &["jpn", "cht"]),
    ];
    for (k, v) in entries {
        m.insert(k, v.to_vec());
    }
    m
});

fn is_ignored_token(tok: &str) -> bool {
    matches!(
        tok,
        "sdh" | "forced" | "default" | "defaults" | "bilingual" | "dual" | "双语" | "双字"
            | "sub" | "subs" | "subtitle" | "subtitles" | "full" | "ass" | "srt" | "commentary"
            | "cc" | "hi"
    )
}

fn map_token(tok: &str) -> Option<Vec<String>> {
    if tok.is_empty() {
        return None;
    }
    if let Some(canon) = SINGLE_MAP.get(tok) {
        return Some(vec![canon.to_string()]);
    }
    if let Some(list) = COMBINED_MAP.get(tok) {
        return Some(list.iter().map(|s| s.to_string()).collect());
    }
    if tok.contains('-') {
        let parts: Vec<&str> = tok.split('-').filter(|p| !p.is_empty()).collect();
        if parts.len() >= 2 {
            let mut out: Vec<String> = Vec::new();
            for p in parts {
                let mapped = map_token(p)?;
                out.extend(mapped);
            }
            return Some(out);
        }
    }
    None
}

/// Normalize a language suffix (the part of a companion filename after the video stem).
/// Returns dot-joined canonical tags like `chs`, `cht`, `jpn.chs`, `chs.eng` or `None`.
pub fn normalize_language_suffix(tail: &str) -> Option<String> {
    let mut s = tail.trim().to_lowercase();
    if s.is_empty() {
        return None;
    }
    // Normalize separators: & + , ， 、 _ and whitespace become '.'
    for ch in ['&', '+', ',', '，', '、', '_', '／', '/'] {
        s = s.replace(ch, ".");
    }
    let s = collapse_ws_to_dot(&s);
    let tokens: Vec<&str> = s.split('.').filter(|t| !t.is_empty()).collect();
    if tokens.is_empty() {
        return None;
    }
    let mut chunks: Vec<Vec<String>> = Vec::new();
    for tok in tokens.iter().rev() {
        let t = tok.trim_matches('-');
        if let Some(langs) = map_token(t) {
            chunks.push(langs);
        } else if is_ignored_token(t) {
            continue;
        } else {
            break;
        }
    }
    if chunks.is_empty() {
        return None;
    }
    chunks.reverse();
    let mut out: Vec<String> = Vec::new();
    for chunk in chunks {
        for lang in chunk {
            if !out.contains(&lang) {
                out.push(lang);
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out.join("."))
    }
}

fn collapse_ws_to_dot(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_dot = false;
    for ch in s.chars() {
        if ch.is_whitespace() || ch == '.' {
            if !last_dot {
                out.push('.');
                last_dot = true;
            }
        } else {
            out.push(ch);
            last_dot = false;
        }
    }
    out
}

/// Classify a sibling file as a companion of `video_stem` (same stem or `<video_stem><sep><tail>`).
pub fn classify_companion(file_name: &str, video_stem: &str) -> Option<CompanionInfo> {
    let ext = ext_of(file_name);
    let role = role_for_ext(&ext)?;
    let fstem = stem_of(file_name);
    let f_lower = fstem.to_lowercase();
    let v_lower = video_stem.to_lowercase();
    if f_lower == v_lower {
        return Some(CompanionInfo {
            role,
            lang_tags: None,
        });
    }
    if !f_lower.starts_with(&v_lower) {
        return None;
    }
    // 不能在原串上直接用 `v_lower.len()` 切片：`to_lowercase()` 可能改变字节长度
    // （如 İ 2→3 字节、U+212A Kelvin 3→1 字节），会落到非字符边界导致 panic。
    // 这里按原始字符边界逐步累加小写结果，找到前缀结束位置后再切片。
    let mut lowered = String::new();
    let mut rest_start = None;
    for (idx, ch) in fstem.char_indices() {
        if lowered == v_lower {
            rest_start = Some(idx);
            break;
        }
        lowered.extend(ch.to_lowercase());
        if !v_lower.starts_with(&lowered) {
            return None;
        }
    }
    if rest_start.is_none() && lowered == v_lower {
        rest_start = Some(fstem.len());
    }
    let rest_orig = &fstem[rest_start?..];
    let first = rest_orig.chars().next()?;
    if matches!(first, '.' | '_' | '-' | ' ') {
        let tail = rest_orig.trim_start_matches(['.', '_', '-', ' ']);
        let lang = if matches!(role, CompanionRole::Font) {
            None
        } else {
            normalize_language_suffix(tail)
        };
        return Some(CompanionInfo {
            role,
            lang_tags: lang,
        });
    }
    None
}

pub fn is_fonts_dir(name: &str) -> bool {
    matches!(name.trim().to_lowercase().as_str(), "fonts" | "font")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lang_suffixes() {
        assert_eq!(normalize_language_suffix("sc").as_deref(), Some("chs"));
        assert_eq!(normalize_language_suffix("tc").as_deref(), Some("cht"));
        assert_eq!(normalize_language_suffix("CHS_ENG").as_deref(), Some("chs.eng"));
        assert_eq!(normalize_language_suffix("jpsc").as_deref(), Some("jpn.chs"));
        assert_eq!(normalize_language_suffix("jptc").as_deref(), Some("jpn.cht"));
        assert_eq!(normalize_language_suffix("jpn.chs").as_deref(), Some("jpn.chs"));
        assert_eq!(normalize_language_suffix("zh-tw").as_deref(), Some("cht"));
        assert_eq!(normalize_language_suffix("zh-cn").as_deref(), Some("chs"));
        assert_eq!(normalize_language_suffix("简英双语").as_deref(), Some("chs.eng"));
        assert_eq!(normalize_language_suffix("简繁双语").as_deref(), Some("chs.cht"));
        assert_eq!(normalize_language_suffix("chs&eng&sdh").as_deref(), Some("chs.eng"));
        assert_eq!(normalize_language_suffix("default").as_deref(), None);
        assert_eq!(normalize_language_suffix("chs-eng").as_deref(), Some("chs.eng"));
        assert_eq!(normalize_language_suffix("简日").as_deref(), Some("jpn.chs"));
        assert_eq!(normalize_language_suffix("繁日").as_deref(), Some("jpn.cht"));
        assert_eq!(normalize_language_suffix("日简").as_deref(), Some("jpn.chs"));
        assert_eq!(normalize_language_suffix("日繁").as_deref(), Some("jpn.cht"));
    }

    #[test]
    fn companion_classify() {
        let c = classify_companion("Movie.2020.1080p.chs.ass", "Movie.2020.1080p").unwrap();
        assert_eq!(c.role, CompanionRole::Subtitle);
        assert_eq!(c.lang_tags.as_deref(), Some("chs"));
        let c2 = classify_companion("Movie.2020.1080p.ass", "Movie.2020.1080p").unwrap();
        assert_eq!(c2.lang_tags, None);
        assert!(classify_companion("Other.chs.ass", "Movie.2020.1080p").is_none());
        assert!(classify_companion("Movie.2020.1080p.nfo", "Movie.2020.1080p").is_none());
    }

    #[test]
    fn companion_classify_handles_unicode_case_mapping_byte_length_changes() {
        // U+212A KELVIN SIGN 小写后是 1 字节 k（3→1 字节）；旧实现会在 1 字节处切开原串导致 panic。
        let c = classify_companion("k.chs.ass", "\u{212A}").unwrap();
        assert_eq!(c.role, CompanionRole::Subtitle);
        assert_eq!(c.lang_tags.as_deref(), Some("chs"));

        // U+0130 LATIN CAPITAL LETTER I WITH DOT ABOVE 小写后长度变化（2→3 字节）。
        let c = classify_companion("\u{0130}.chs.ass", "\u{0130}").unwrap();
        assert_eq!(c.lang_tags.as_deref(), Some("chs"));

        // 无法在字符边界对齐的前缀匹配应安全返回 None，而不是 panic。
        assert!(classify_companion("i.chs.ass", "\u{0130}").is_none());
        assert!(classify_companion("ab.chs.ass", "a").is_none());
    }
}
