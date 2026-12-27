use chrono::{Datelike, Utc};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ParsedMedia {
    pub raw: String,
    pub title: String,
    pub title_queries: Vec<String>,
    pub year: Option<i32>,
    pub season: Option<i32>,
    /// 季号是否来自文件名/目录中的显式标记（Season 2 / S2 / 第2季 / 2nd Season 等）。
    /// false 表示仅因检测到集号而默认成 S01，可被父目录季标覆盖。
    #[serde(default)]
    pub season_explicit: bool,
    pub episode: Option<i32>,
    pub episode_end: Option<i32>,
    /// "tv" when episode info was detected, otherwise "movie".
    pub kind_hint: String,
    pub group: Option<String>,
}

static RE_LEAD_BRACKET: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\s*\[([^\]]+)\]\s*").unwrap());
static RE_S_EP: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)s(\d{1,2})[\s._-]*e(\d{1,3})(?:(?:[-~]|[\s._-]*e)[\s._-]*e?(\d{1,3}))?").unwrap()
});
static RE_X_EP: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)(?:^|[^\d])(\d{1,2})x(\d{2,3})(?:[^\d]|$)").unwrap());
static RE_CN_SEASON: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"第\s*(\d{1,2})\s*(?:季|期|クール)").unwrap());
static RE_BRACKET_CN_SEASON: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[\[\(（【]\s*(\d{1,2})\s*(?:期|クール)\s*[\]\)）】]").unwrap());
static RE_CN_EP: Lazy<Regex> = Lazy::new(|| Regex::new(r"第\s*(\d{1,4})\s*([集话話期])").unwrap());
static RE_EP_ONLY: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])ep?[\s._-]?(\d{1,3})(?:[^a-z0-9]|$)").unwrap());
/// 独立季标（不带集号），如 `Komi-san S2 [13]`、`Show.S2.01`、`Show S1 [Ma10p_1080p]`
static RE_STANDALONE_SEASON: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:^|[\s._\-\[\(（【])s(\d{1,2})(?:v\d+)?(?:$|[\s._\-\]\)）】\[])").unwrap()
});
/// 英文季标：`Season 2` / `Season.02` / `Season_2` / `Season: 2` / `Season 2: Part 1`
static RE_SEASON_WORD: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:^|[\s._\-\[\(（【])season[\s._\-:]*(\d{1,2})(?:[\s._\-:]*(?:part|cour|pt)[\s._\-]*\d{1,2})?(?:$|[\s._\-\]\)）】\[])")
        .unwrap()
});
/// 序数季标：`2nd Season` / `3rd Season` / `1st Season`
static RE_SEASON_ORDINAL: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:^|[\s._\-\[\(（【])(\d{1,2})(?:st|nd|rd|th)[\s._\-]*season(?:$|[\s._\-\]\)）】\[])").unwrap()
});
/// 英文数词季标：`Second Season` / `Third Season`
static RE_SEASON_WORD_ORD: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:^|[\s._\-\[\(（【])(first|second|third|fourth|fifth|sixth|seventh|eighth|ninth|tenth)[\s._\-]*season(?:$|[\s._\-\]\)）】\[])").unwrap()
});
/// 罗马数字季标：`Season II`
static RE_SEASON_ROMAN: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:^|[\s._\-\[\(（【])season[\s._\-]*([ivx]{1,4})(?:$|[\s._\-\]\)）】\[])").unwrap()
});
static RE_BRACKET_NUM: Lazy<Regex> = Lazy::new(|| Regex::new(r"\[(\d{1,3})(?:v\d)?\]").unwrap());
static RE_BRACKETS: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\[[^\]]*\]|\([^)]*\)|（[^）]*）|【[^】]*】|\{[^}]*\}").unwrap()
});
static RE_YEAR: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?:19|20)\d{2}").unwrap());
static RE_GROUP_SUFFIX: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[-@]\s*([A-Za-z0-9][A-Za-z0-9@._]*)\s*$").unwrap());
static RE_TECH: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)(?:^|[\s._\-\[\(])(2160p|1080p|1080i|720p|576p|480p|4k|uhd|bluray|blu-ray|bdrip|brrip|web-dl|webdl|webrip|web|hdrip|dvdrip|hdtv|remux|x264|x265|h264|h265|hevc|avc|av1|xvid|divx|10bit|8bit|hdr10\+?|hdr|dolby|atmos|dts-hd|dtshd|dts|truehd|eac3|ac3|aac|flac|opus|lpcm|mp3|ddp|dd5|dd2|5\.1|7\.1|2\.0|proper|repack|internal|complete|multi|subs?|dual)",
    )
    .unwrap()
});

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF | 0x3040..=0x30FF | 0xAC00..=0xD7AF)
}

fn has_cjk(s: &str) -> bool {
    s.chars().any(is_cjk)
}

fn has_latin(s: &str) -> bool {
    s.chars().any(|c| c.is_ascii_alphabetic())
}

fn collapse_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse_bracket_episode(work: &str) -> Option<i32> {
    for cap in RE_BRACKET_NUM.captures_iter(work) {
        if let Ok(n) = cap[1].parse::<i32>() {
            if matches!(n, 264 | 265 | 480 | 576 | 720 | 1080 | 2048 | 2160 | 3840) {
                continue;
            }
            if n > 0 {
                return Some(n);
            }
        }
    }
    None
}

fn plausible_year(y: i32) -> bool {
    let max = Utc::now().year() + 2;
    (1900..=max).contains(&y)
}

/// Find a year in `work`; prefers years inside brackets/parens, otherwise the last plausible one.
fn find_year(work: &str) -> Option<(i32, usize, usize)> {
    let bytes = work.as_bytes();
    let mut all: Vec<(i32, usize, usize, bool)> = Vec::new();
    for m in RE_YEAR.find_iter(work) {
        let start = m.start();
        let end = m.end();
        let before_digit = start > 0 && bytes[start - 1].is_ascii_digit();
        let after_digit = end < bytes.len() && bytes[end].is_ascii_digit();
        if before_digit || after_digit {
            continue;
        }
        if let Ok(y) = m.as_str().parse::<i32>() {
            if !plausible_year(y) {
                continue;
            }
            // inside brackets/parens?
            let prefix = &work[..start];
            let last_open = prefix.rfind(['(', '[', '（', '【']);
            let last_close = prefix.rfind([')', ']', '）', '】']);
            let inside = match (last_open, last_close) {
                (Some(o), Some(c)) => o > c,
                (Some(_), None) => true,
                _ => false,
            };
            all.push((y, start, end, inside));
        }
    }
    if let Some(&(y, s, e, _)) = all.iter().find(|(_, _, _, inside)| *inside) {
        return Some((y, s, e));
    }
    all.last().map(|&(y, s, e, _)| (y, s, e))
}

fn strip_group_suffix(work: &str) -> (String, Option<String>) {
    // "Title.2020.1080p.BluRay.x264-GROUP" or "Title.2020-GROUP"
    let normalized = work.replace(['.', '_'], " ");
    if let Some(cap) = RE_GROUP_SUFFIX.captures(work) {
        let g = cap[1].trim().to_string();
        let lower = g.to_lowercase();
        let technical = RE_TECH.is_match(&format!(" {lower}"));
        let start = cap.get(0).unwrap().start();
        // `Komi-san` / `Spider-Man` 这类连字符片名：前缀为单个词（无空格且无数字）时不当成发布组后缀
        let hyphen_title = work[start..].starts_with('-')
            && !work[..start].chars().any(|c| c.is_whitespace() || c.is_ascii_digit());
        if !technical && !hyphen_title && g.len() <= 32 {
            let mut cut = work[..start].trim_end_matches(['.', '_', ' ', '-']).to_string();
            if cut.is_empty() {
                cut = normalized;
            }
            return (cut, Some(g));
        }
    }
    (work.to_string(), None)
}

/// 从目录名提取补充片名查询（文件名标题很短/被缩写时使用，如
/// `[Nekomoe kissaten&VCB-Studio] Komi-san wa, Komyushou Desu. S2 [Ma10p_1080p]`）。
pub fn folder_title_queries(folder_name: &str) -> Vec<String> {
    let name = folder_name.trim();
    if name.is_empty() {
        return Vec::new();
    }
    let parsed = parse_filename(name);
    let title = parsed.title.trim();
    if title.chars().count() < 2 {
        return Vec::new();
    }
    let low = title.to_lowercase();
    let generic = [
        "season", "seasons", "specials", "special", "extra", "extras", "sp", "sps", "cd", "cds",
        "scans", "fonts", "subs", "bonus", "menu", "ncop", "nced", "pv", "cm", "inbox", "staging",
        "library", "failed", "incomplete",
    ];
    if generic.contains(&low.as_str()) || low.starts_with("season ") || low.starts_with("season.") {
        return Vec::new();
    }
    parsed
        .title_queries
        .into_iter()
        .filter(|q| q.chars().count() >= 2)
        .collect()
}

/// 中文集号：优先 `第N集/话/話`；只有 `第N期` 时才按集处理（`第2期` 优先视为季号）。
fn cn_episode(text: &str) -> Option<i32> {
    let mut fallback: Option<i32> = None;
    for c in RE_CN_EP.captures_iter(text) {
        let Ok(n) = c[1].parse::<i32>() else { continue };
        if &c[2] == "期" {
            if fallback.is_none() {
                fallback = Some(n);
            }
        } else {
            return Some(n);
        }
    }
    fallback
}

fn roman_to_i32(raw: &str) -> Option<i32> {
    let mut total = 0i32;
    let mut prev = 0i32;
    for ch in raw.to_ascii_uppercase().chars().rev() {
        let v = match ch {
            'I' => 1,
            'V' => 5,
            'X' => 10,
            _ => return None,
        };
        if v < prev {
            total -= v;
        } else {
            total += v;
            prev = v;
        }
    }
    (1..=99).contains(&total).then_some(total)
}

fn word_ordinal_to_i32(word: &str) -> Option<i32> {
    match word.to_ascii_lowercase().as_str() {
        "first" => Some(1),
        "second" => Some(2),
        "third" => Some(3),
        "fourth" => Some(4),
        "fifth" => Some(5),
        "sixth" => Some(6),
        "seventh" => Some(7),
        "eighth" => Some(8),
        "ninth" => Some(9),
        "tenth" => Some(10),
        _ => None,
    }
}

/// 从文本（文件名或目录名）检测显式季号标记，返回 0..=99 的季号。
/// 支持：Season 2 / Season.02 / S2 / S02 / 2nd Season / Second Season / Season II /
/// 第2季 / 第2期 / 第2クール / [2期]。
pub fn season_marker_in(text: &str) -> Option<i32> {
    let valid = |n: i32| (0..=99).contains(&n);
    if let Some(c) = RE_SEASON_WORD.captures(text) {
        if let Ok(n) = c[1].parse::<i32>() {
            if valid(n) {
                return Some(n);
            }
        }
    }
    if let Some(c) = RE_SEASON_ORDINAL.captures(text) {
        if let Ok(n) = c[1].parse::<i32>() {
            if valid(n) {
                return Some(n);
            }
        }
    }
    if let Some(c) = RE_SEASON_WORD_ORD.captures(text) {
        if let Some(n) = word_ordinal_to_i32(&c[1]) {
            return Some(n);
        }
    }
    if let Some(c) = RE_SEASON_ROMAN.captures(text) {
        if let Some(n) = roman_to_i32(&c[1]) {
            return Some(n);
        }
    }
    if let Some(c) = RE_CN_SEASON.captures(text) {
        if let Ok(n) = c[1].parse::<i32>() {
            if valid(n) {
                return Some(n);
            }
        }
    }
    if let Some(c) = RE_BRACKET_CN_SEASON.captures(text) {
        if let Ok(n) = c[1].parse::<i32>() {
            if valid(n) {
                return Some(n);
            }
        }
    }
    if let Some(c) = RE_STANDALONE_SEASON.captures(text) {
        if let Ok(n) = c[1].parse::<i32>() {
            if valid(n) {
                return Some(n);
            }
        }
    }
    None
}

/// 从路径中的目录名继承季号（由近及远；仅当文件名没有显式季标时使用）。
pub fn season_from_path(path: &str) -> Option<i32> {
    path.split(['/', '\\'])
        .filter(|seg| !seg.trim().is_empty())
        .rev()
        .find_map(season_marker_in)
}

pub fn parse_filename(stem: &str) -> ParsedMedia {
    let raw = stem.trim().to_string();
    let mut out = ParsedMedia {
        raw: raw.clone(),
        kind_hint: "movie".into(),
        ..Default::default()
    };
    if raw.is_empty() {
        return out;
    }

    let mut work = raw.clone();
    if let Some(cap) = RE_LEAD_BRACKET.captures(&work) {
        let g = cap[1].trim().to_string();
        // Skip when the first bracket is clearly an episode/tech tag.
        let lower = g.to_lowercase();
        let is_tag = RE_TECH.is_match(&format!(" {lower}"))
            || lower == "sub"
            || lower == "ass"
            || lower == "chs"
            || lower == "cht";
        if !is_tag && !lower.chars().all(|c| c.is_ascii_digit()) && !g.is_empty() {
            out.group = Some(g);
            work = work[cap.get(0).unwrap().end()..].to_string();
        }
    }

    // ---------- season / episode ----------
    let detected_season: Option<i32> = season_marker_in(&work);
    let mut detect_removals: Vec<(usize, usize)> = Vec::new();
    if let Some(cap) = RE_S_EP.captures(&work) {
        out.season = cap[1].parse().ok();
        out.season_explicit = out.season.is_some();
        out.episode = cap[2].parse().ok();
        if let Some(end) = cap.get(3) {
            out.episode_end = end.as_str().parse().ok();
        }
        let whole = cap.get(0).unwrap();
        detect_removals.push((whole.start(), whole.end()));
    } else if let Some(cap) = RE_X_EP.captures(&work) {
        out.season = cap[1].parse().ok();
        out.season_explicit = out.season.is_some();
        out.episode = cap[2].parse().ok();
        let s = cap.get(1).unwrap().start();
        let e = cap.get(2).unwrap().end();
        detect_removals.push((s, e));
    } else {
        let cn_ep = cn_episode(&work);
        let episode = if cn_ep.is_some() {
            cn_ep
        } else if let Some(cap) = RE_EP_ONLY.captures(&work) {
            cap[1].parse().ok()
        } else {
            parse_bracket_episode(&work)
        };
        if episode.is_some() {
            if let Some(season) = detected_season {
                out.season = Some(season);
                out.season_explicit = true;
            } else {
                out.season = Some(1);
            }
            out.episode = episode;
        } else if let Some(season) = detected_season {
            out.season = Some(season);
            out.season_explicit = true;
        }
    }
    if out.episode.is_some() {
        out.kind_hint = "tv".into();
        if out.season.is_none() {
            out.season = Some(1);
        }
        // sanity: episode 0 in S00 is valid; cap absurd
        if let Some(ep) = out.episode {
            if ep > 2000 {
                out.episode = None;
                out.episode_end = None;
                out.kind_hint = "movie".into();
            }
        }
        if let (Some(a), Some(b)) = (out.episode, out.episode_end) {
            if b <= a || b - a > 20 {
                out.episode_end = None;
            }
        }
    }

    // ---------- year ----------
    let year_info = find_year(&work);
    if let Some((y, _, _)) = year_info {
        out.year = Some(y);
    }

    // ---------- title ----------
    let mut title_src = work.clone();
    // remove episode/season patterns from the title source
    title_src = RE_S_EP.replace_all(&title_src, " ").to_string();
    title_src = RE_SEASON_ORDINAL.replace_all(&title_src, " ").to_string();
    title_src = RE_SEASON_WORD_ORD.replace_all(&title_src, " ").to_string();
    title_src = RE_SEASON_WORD.replace_all(&title_src, " ").to_string();
    title_src = RE_SEASON_ROMAN.replace_all(&title_src, " ").to_string();
    title_src = RE_STANDALONE_SEASON.replace_all(&title_src, " ").to_string();
    title_src = RE_CN_SEASON.replace_all(&title_src, " ").to_string();
    title_src = RE_BRACKET_CN_SEASON.replace_all(&title_src, " ").to_string();
    title_src = RE_CN_EP.replace_all(&title_src, " ").to_string();
    title_src = RE_EP_ONLY.replace_all(&title_src, " ").to_string();
    // remove bracketed tags
    title_src = RE_BRACKETS.replace_all(&title_src, " ").to_string();
    // normalize separators
    let normalized = title_src.replace(['.', '_'], " ");
    // cut at first technical keyword
    let cut_at = RE_TECH
        .captures_iter(&normalized)
        .filter_map(|c| c.get(1).map(|m| m.start()))
        .min();
    let mut title_part = match cut_at {
        Some(pos) => normalized[..pos].to_string(),
        None => normalized.clone(),
    };
    // strip group suffix from the title part as well
    let (stripped, suf_group) = strip_group_suffix(&title_part);
    if out.group.is_none() {
        if let Some(g) = suf_group {
            out.group = Some(g);
        }
    }
    title_part = stripped;
    // remove the chosen year (last occurrence)
    if let Some((y, _, _)) = year_info {
        let ys = y.to_string();
        if let Some(idx) = title_part.rfind(&ys) {
            // ensure boundaries around year are not digits
            let bytes = title_part.as_bytes();
            let before_ok = idx == 0 || !bytes[idx - 1].is_ascii_digit();
            let after = idx + ys.len();
            let after_ok = after >= bytes.len() || !bytes[after].is_ascii_digit();
            if before_ok && after_ok {
                title_part.replace_range(idx..after, " ");
            }
        }
    }
    let title = collapse_spaces(
        title_part
            .trim_matches(|c: char| c.is_whitespace() || "-_~·|,，、".contains(c))
            .to_string()
            .as_str(),
    );
    out.title = title;
    if out.group.is_none() {
        let (_, g2) = strip_group_suffix(&work);
        out.group = g2;
    }

    // ---------- search queries ----------
    let mut queries: Vec<String> = Vec::new();
    let t = out.title.trim();
    if !t.is_empty() {
        queries.push(t.to_string());
        if has_cjk(t) && has_latin(t) {
            // split into CJK segments and latin segments
            let mut cjk_buf = String::new();
            let mut latin_buf = String::new();
            let mut cur_is_cjk: Option<bool> = None;
            for ch in t.chars() {
                let cls = if is_cjk(ch) {
                    Some(true)
                } else if ch.is_ascii_alphanumeric() {
                    Some(false)
                } else {
                    None
                };
                match cls {
                    Some(is_c) => {
                        if let Some(prev) = cur_is_cjk {
                            if prev != is_c {
                                push_segment(&mut queries, &cjk_buf, true);
                                cjk_buf.clear();
                                // move latin buf? we flush both later separately
                            }
                        }
                        cur_is_cjk = Some(is_c);
                        if is_c {
                            cjk_buf.push(ch);
                        } else {
                            latin_buf.push(ch);
                        }
                    }
                    None => {
                        cjk_buf.push(' ');
                        latin_buf.push(' ');
                    }
                }
            }
            push_segment(&mut queries, &cjk_buf, true);
            push_segment(&mut queries, &latin_buf, false);
        }
    }
    queries.dedup();
    out.title_queries = queries;
    out
}

fn push_segment(queries: &mut Vec<String>, seg: &str, _is_cjk: bool) {
    let s = collapse_spaces(seg);
    if s.chars().count() >= 1 && !queries.iter().any(|q| q == &s) {
        queries.push(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movie_with_tech() {
        let p = parse_filename("钢铁侠.Iron.Man.2008.1080p.BluRay.x264-GROUP");
        assert_eq!(p.kind_hint, "movie");
        assert_eq!(p.year, Some(2008));
        assert_eq!(p.title, "钢铁侠 Iron Man");
        assert_eq!(p.group.as_deref(), Some("GROUP"));
        assert!(p.title_queries.contains(&"钢铁侠".to_string()));
        assert!(p.title_queries.contains(&"Iron Man".to_string()));
    }

    #[test]
    fn tv_episode() {
        let p = parse_filename("Breaking.Bad.S01E01.1080p.WEB-DL.x264-GROUP");
        assert_eq!(p.kind_hint, "tv");
        assert_eq!(p.season, Some(1));
        assert_eq!(p.episode, Some(1));
        assert_eq!(p.title, "Breaking Bad");
    }

    #[test]
    fn anime_bracket() {
        let p = parse_filename("[Sakurato] Spy x Family [01][1080p][HEVC][CHS]");
        assert_eq!(p.kind_hint, "tv");
        assert_eq!(p.season, Some(1));
        assert_eq!(p.episode, Some(1));
        assert_eq!(p.title, "Spy x Family");
        assert_eq!(p.group.as_deref(), Some("Sakurato"));
    }

    #[test]
    fn chinese_episode() {
        let p = parse_filename("庆余年 第2季 第05集");
        assert_eq!(p.kind_hint, "tv");
        assert_eq!(p.season, Some(2));
        assert_eq!(p.episode, Some(5));
        assert!(p.title.contains("庆余年"));
    }

    #[test]
    fn year_in_title() {
        let p = parse_filename("Blade.Runner.2049.2017.2160p.UHD.BluRay.x265.HDR.mkv".trim_end_matches(".mkv"));
        assert_eq!(p.year, Some(2017));
        assert_eq!(p.title, "Blade Runner 2049");
    }

    #[test]
    fn standalone_season_marker_removed_from_title() {
        let p = parse_filename(
            "[Nekomoe kissaten&VCB-Studio] Komi-san S2 [13][Ma10p_1080p][x265_flac_aac]",
        );
        assert_eq!(p.kind_hint, "tv");
        assert_eq!(p.season, Some(2));
        assert_eq!(p.episode, Some(13));
        assert_eq!(p.title, "Komi-san");
        assert_eq!(p.group.as_deref(), Some("Nekomoe kissaten&VCB-Studio"));

        let p1 = parse_filename("[VCB-Studio] Some Show S1 [01][Ma10p_1080p]");
        assert_eq!(p1.season, Some(1));
        assert_eq!(p1.episode, Some(1));
        assert_eq!(p1.title, "Some Show");
    }

    #[test]
    fn season_word_and_notation_variants() {
        let cases = [
            ("[VCB-Studio] Tate no Yuusha no Nariagari Season 2 [01][Ma10p_1080p]", 2, 1),
            ("[VCB-Studio] Some Show Season.02 [05][Ma10p_1080p]", 2, 5),
            ("[VCB-Studio] Some Show Season 2: Part 1 [03][Ma10p_1080p]", 2, 3),
            ("Show_Name_Season_3 [07][1080p]", 3, 7),
            ("[Group] Show S02 [12][Ma10p_1080p]", 2, 12),
            ("[Group] Show 2nd Season [03][1080p]", 2, 3),
            ("[Group] Show 3rd Season [04][1080p]", 3, 4),
            ("[Group] Show Second Season [06][1080p]", 2, 6),
            ("[Group] Show Fourth Season [08][1080p]", 4, 8),
            ("[Group] Show Season II [09][1080p]", 2, 9),
            ("某动画 第2期 第05话", 2, 5),
            ("某动画 第3季 第07集", 3, 7),
            ("[Group] 某动画 [2期] [11][1080p]", 2, 11),
        ];
        for (name, want_season, want_ep) in cases {
            let p = parse_filename(name);
            assert_eq!(p.kind_hint, "tv", "{name}");
            assert_eq!(p.season, Some(want_season), "{name} season");
            assert_eq!(p.episode, Some(want_ep), "{name} ep");
            assert!(p.season_explicit, "{name} explicit");
            assert!(
                !p.title.to_ascii_lowercase().contains("season"),
                "{name} title={}",
                p.title
            );
            assert!(!p.title.contains("第2期") && !p.title.contains("第3季"), "{name} title={}", p.title);
        }
        let p = parse_filename("[VCB-Studio] Tate no Yuusha no Nariagari Season 2 [01][Ma10p_1080p]");
        assert_eq!(p.title, "Tate no Yuusha no Nariagari");
        let p = parse_filename("[Group] Show S02 [12][Ma10p_1080p]");
        assert_eq!(p.title, "Show");
    }

    #[test]
    fn season_marker_in_and_season_from_path() {
        assert_eq!(season_marker_in("Show Season 2 [Ma10p]"), Some(2));
        assert_eq!(season_marker_in("[VCB-Studio] Dandadan S2 [Ma10p_1080p]"), Some(2));
        assert_eq!(season_marker_in("[2期] 某动画"), Some(2));
        assert_eq!(season_marker_in("Season 00"), Some(0));
        assert_eq!(season_marker_in("Season 01"), Some(1));
        assert_eq!(season_marker_in("Some Show"), None);
        assert_eq!(
            season_from_path("/inbox/[VCB-Studio] Tate no Yuusha no Nariagari Season 2 [Ma10p_1080p]"),
            Some(2)
        );
        assert_eq!(
            season_from_path("/inbox/[Nekomoe kissaten&VCB-Studio] Dandadan S2 [Ma10p_1080p]"),
            Some(2)
        );
        assert_eq!(season_from_path("/inbox/Some Show"), None);
        // 普通季无显式标记时不应把默认 S01 视为显式；可被目录 S2 覆盖
        let p = parse_filename("[Nekomoe kissaten&VCB-Studio] Dandadan [13][Ma10p_1080p]");
        assert_eq!(p.season, Some(1));
        assert!(!p.season_explicit);
    }

    #[test]
    fn folder_title_queries_extracts_full_release_title() {
        let qs = folder_title_queries(
            "[Nekomoe kissaten&VCB-Studio] Komi-san wa, Komyushou Desu. S2 [Ma10p_1080p]",
        );
        assert!(qs.iter().any(|q| q == "Komi-san wa, Komyushou Desu"), "{qs:?}");
        assert!(folder_title_queries("Season 01").is_empty());
        assert!(folder_title_queries("Season 2").is_empty());
        assert!(folder_title_queries("SPs").is_empty());
    }
}
