use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};

/// 欧美国家/地区 ISO 3166-1 代码表（电影用 production_countries，剧集用 origin_country）。
pub const WESTERN_COUNTRIES: &str = "US,GB,CA,AU,NZ,IE,FR,DE,ES,IT,NL,BE,CH,AT,SE,NO,DK,FI,IS,PL,CZ,SK,HU,RO,BG,GR,RU,UA,PT,LU,EE,LV,LT,RS,HR,SI,BA,ME,MK,AL,BY,MD,GE,AM,AZ,CY,MT,TR,IL";

/// 一条分类规则：`name` 同时是目录名；条件字段全部为空表示兜底（命中所有剩余条目）。
/// 字段内逗号分隔 = 任一命中（OR）；跨字段 = 同时满足（AND）；`-值` 表示排除。
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CategoryRule {
    pub name: String,
    pub genre_ids: String,
    pub original_language: String,
    pub production_countries: String,
    pub origin_country: String,
    pub keywords: String,
}

impl CategoryRule {
    #[allow(dead_code)]
    pub fn is_catch_all(&self) -> bool {
        self.genre_ids.trim().is_empty()
            && self.original_language.trim().is_empty()
            && self.production_countries.trim().is_empty()
            && self.origin_country.trim().is_empty()
            && self.keywords.trim().is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ClassificationSettings {
    pub movie: Vec<CategoryRule>,
    pub tv: Vec<CategoryRule>,
}

impl Default for ClassificationSettings {
    fn default() -> Self {
        default_classification()
    }
}

fn rule(name: &str) -> CategoryRule {
    CategoryRule {
        name: name.to_string(),
        ..Default::default()
    }
}

/// 默认分类规则（电影 7 条 / 剧集 12 条）。
pub fn default_classification() -> ClassificationSettings {
    let movie = vec![
        CategoryRule { genre_ids: "99,-10402".into(), ..rule("纪录片") },
        CategoryRule { genre_ids: "16".into(), ..rule("动画电影") },
        CategoryRule {
            genre_ids: "10402,-16".into(),
            keywords: "concert film,concert,rock concert,concert tour".into(),
            ..rule("演唱会")
        },
        CategoryRule { original_language: "zh,cn,bo,za".into(), ..rule("华语电影") },
        CategoryRule { original_language: "ja,ko".into(), ..rule("日韩电影") },
        CategoryRule { production_countries: WESTERN_COUNTRIES.into(), ..rule("欧美电影") },
        rule("其他电影"),
    ];
    let tv = vec![
        CategoryRule { genre_ids: "16".into(), origin_country: "CN,TW,HK".into(), ..rule("国漫") },
        CategoryRule { genre_ids: "16".into(), origin_country: "JP".into(), ..rule("日漫") },
        CategoryRule { genre_ids: "10762,-16".into(), ..rule("儿童") },
        CategoryRule {
            genre_ids: "16".into(),
            origin_country: WESTERN_COUNTRIES.into(),
            ..rule("欧美动漫")
        },
        CategoryRule { genre_ids: "16".into(), ..rule("其他动漫") },
        CategoryRule { genre_ids: "99".into(), ..rule("纪录片") },
        CategoryRule {
            genre_ids: "10764,10767".into(),
            origin_country: "CN,HK,TW,MO,SG".into(),
            ..rule("国内综艺")
        },
        CategoryRule { genre_ids: "10764,10767".into(), ..rule("国外综艺") },
        CategoryRule { origin_country: "CN,TW,HK,SG,MO".into(), ..rule("华语剧集") },
        CategoryRule { origin_country: "JP,KR,KP".into(), ..rule("日韩剧集") },
        CategoryRule { origin_country: WESTERN_COUNTRIES.into(), ..rule("欧美剧集") },
        rule("其他剧集"),
    ];
    ClassificationSettings { movie, tv }
}

/// TMDB 详情中与分类相关的字段。`keywords` 同时包含小写关键词名与关键词 ID 字符串。
#[derive(Debug, Clone, Default)]
pub struct ClassifyInput {
    pub genres: Vec<i64>,
    pub original_language: Option<String>,
    pub production_countries: Vec<String>,
    pub origin_country: Vec<String>,
    pub keywords: Vec<String>,
}

/// 按顺序匹配第一条命中的规则，返回分类名；规则为空（未启用）或无命中返回 None。
pub fn classify(rules: &[CategoryRule], input: &ClassifyInput) -> Option<String> {
    for rule in rules {
        let name = rule.name.trim();
        if name.is_empty() {
            continue;
        }
        if rule_matches(rule, input) {
            return Some(name.to_string());
        }
    }
    None
}

fn rule_matches(rule: &CategoryRule, input: &ClassifyInput) -> bool {
    if !genre_field_ok(&rule.genre_ids, &input.genres) {
        return false;
    }
    let langs: Vec<String> = input.original_language.iter().cloned().collect();
    if !text_field_ok(&rule.original_language, &langs) {
        return false;
    }
    if !text_field_ok(&rule.production_countries, &input.production_countries) {
        return false;
    }
    if !text_field_ok(&rule.origin_country, &input.origin_country) {
        return false;
    }
    if !text_field_ok(&rule.keywords, &input.keywords) {
        return false;
    }
    true
}

/// Splits "99,-10402, 16" into positives ["99","16"] and negatives ["10402"].
fn parse_terms(raw: &str) -> (Vec<String>, Vec<String>) {
    let mut pos = Vec::new();
    let mut neg = Vec::new();
    for part in raw.split(',') {
        let t = part.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(rest) = t.strip_prefix('-') {
            let rest = rest.trim();
            if !rest.is_empty() {
                neg.push(rest.to_string());
            }
        } else {
            pos.push(t.to_string());
        }
    }
    (pos, neg)
}

fn genre_field_ok(raw: &str, genres: &[i64]) -> bool {
    let (pos, neg) = parse_terms(raw);
    if pos.is_empty() && neg.is_empty() {
        return true;
    }
    let set: HashSet<i64> = genres.iter().copied().collect();
    if neg.iter().filter_map(|t| t.parse::<i64>().ok()).any(|v| set.contains(&v)) {
        return false;
    }
    if pos.is_empty() {
        return true;
    }
    pos.iter().filter_map(|t| t.parse::<i64>().ok()).any(|v| set.contains(&v))
}

fn text_field_ok(raw: &str, values: &[String]) -> bool {
    let (pos, neg) = parse_terms(raw);
    if pos.is_empty() && neg.is_empty() {
        return true;
    }
    let vals: HashSet<String> = values
        .iter()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if neg.iter().any(|t| vals.contains(&t.to_lowercase())) {
        return false;
    }
    if pos.is_empty() {
        return true;
    }
    pos.iter().any(|t| vals.contains(&t.to_lowercase()))
}

// ---------- Validation / normalize (used by PUT /api/settings/classification) ----------

fn bad_name_char(c: char) -> bool {
    c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
}

fn normalize_genre_ids(raw: &str, label: &str) -> AppResult<String> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let t = part.trim();
        if t.is_empty() {
            continue;
        }
        let (sign, digits) = match t.strip_prefix('-') {
            Some(rest) => ("-", rest.trim()),
            None => ("", t),
        };
        match digits.parse::<i64>() {
            Ok(v) if v > 0 => out.push(format!("{sign}{v}")),
            _ => {
                return Err(AppError::bad(format!(
                    "{label}：类型 ID「{t}」无效，应为逗号分隔的数字，负号表示排除（如 99,-10402）"
                )))
            }
        }
    }
    Ok(out.join(","))
}

fn normalize_code_list(raw: &str, label: &str, field: &str, upper: bool) -> AppResult<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for part in raw.split(',') {
        let t = part.trim();
        if t.is_empty() {
            continue;
        }
        if !t.chars().all(|c| c.is_ascii_alphabetic()) || !(2..=3).contains(&t.len()) {
            return Err(AppError::bad(format!("{label}：{field}「{t}」无效，应为 2–3 位字母代码")));
        }
        let v = if upper { t.to_uppercase() } else { t.to_lowercase() };
        if seen.insert(v.clone()) {
            out.push(v);
        }
    }
    Ok(out.join(","))
}

fn normalize_keywords(raw: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for part in raw.split(',') {
        let v = part.trim().to_lowercase();
        if !v.is_empty() && seen.insert(v.clone()) {
            out.push(v);
        }
    }
    out.join(",")
}

fn normalize_rules(rules: &[CategoryRule], kind_label: &str) -> AppResult<Vec<CategoryRule>> {
    if rules.len() > 200 {
        return Err(AppError::bad(format!("{kind_label}分类数量过多（最多 200 条）")));
    }
    let mut out = Vec::with_capacity(rules.len());
    let mut seen: HashSet<String> = HashSet::new();
    for (idx, r) in rules.iter().enumerate() {
        let name = r.name.trim().to_string();
        let label = format!("{kind_label}第 {} 条分类", idx + 1);
        if name.is_empty() {
            return Err(AppError::bad(format!("{label}：分类名不能为空")));
        }
        if name.chars().count() > 80 {
            return Err(AppError::bad(format!("{label}：分类名过长（最多 80 字）")));
        }
        if name == "." || name == ".." || name.ends_with('.') || name.chars().any(bad_name_char) {
            return Err(AppError::bad(format!(
                "{label}：分类名「{name}」包含非法字符（不能含 / \\ : * ? \" < > | 或以 . 结尾）"
            )));
        }
        let key = name.to_lowercase();
        if !seen.insert(key) {
            return Err(AppError::bad(format!("{kind_label}分类名「{name}」重复，分类名同时也是目录名，不能重复")));
        }
        let genre_label = format!("{kind_label}分类「{name}」");
        let original_language = normalize_code_list(&r.original_language, &genre_label, "原语言", false)?;
        let production_countries = normalize_code_list(&r.production_countries, &genre_label, "制作国家", true)?;
        let origin_country = normalize_code_list(&r.origin_country, &genre_label, "来源国家/地区", true)?;
        out.push(CategoryRule {
            name,
            genre_ids: normalize_genre_ids(&r.genre_ids, &genre_label)?,
            original_language,
            production_countries,
            origin_country,
            keywords: normalize_keywords(&r.keywords),
        });
    }
    Ok(out)
}

pub fn validate_and_normalize(cfg: &ClassificationSettings) -> AppResult<ClassificationSettings> {
    Ok(ClassificationSettings {
        movie: normalize_rules(&cfg.movie, "电影")?,
        tv: normalize_rules(&cfg.tv, "剧集")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input_movie(
        genres: &[i64],
        lang: &str,
        countries: &[&str],
        keywords: &[&str],
    ) -> ClassifyInput {
        ClassifyInput {
            genres: genres.to_vec(),
            original_language: Some(lang.to_string()),
            production_countries: countries.iter().map(|s| s.to_string()).collect(),
            origin_country: vec![],
            keywords: keywords.iter().map(|s| s.to_lowercase()).collect(),
        }
    }

    fn input_tv(genres: &[i64], countries: &[&str], lang: &str) -> ClassifyInput {
        ClassifyInput {
            genres: genres.to_vec(),
            original_language: Some(lang.to_string()),
            production_countries: vec![],
            origin_country: countries.iter().map(|s| s.to_string()).collect(),
            keywords: vec![],
        }
    }

    #[test]
    fn default_movie_rules() {
        let rules = default_classification().movie;
        let cls = |i: &ClassifyInput| classify(&rules, i).unwrap_or_default();

        // 波西米亚狂想曲：音乐+剧情，无 concert 关键词 → 欧美电影（不进演唱会）
        assert_eq!(
            cls(&input_movie(&[10402, 18], "en", &["US", "GB"], &["biography", "rock band"])),
            "欧美电影"
        );
        // 时代巡回演唱会：音乐 + concert film 关键词 → 演唱会
        assert_eq!(
            cls(&input_movie(&[10402], "en", &["US"], &["concert film", "live performance"])),
            "演唱会"
        );
        // 哪吒：中文动画 → 动画电影（排在华语电影前）
        assert_eq!(cls(&input_movie(&[16, 35, 14], "zh", &["CN"], &[])), "动画电影");
        // 无间道：粤语 cn → 华语电影
        assert_eq!(cls(&input_movie(&[18, 53, 80], "cn", &["HK"], &[])), "华语电影");
        // 千与千寻：日语动画 → 动画电影
        assert_eq!(cls(&input_movie(&[16, 14], "ja", &["JP"], &[])), "动画电影");
        // 普通日本电影 → 日韩电影
        assert_eq!(cls(&input_movie(&[18], "ja", &["JP"], &[])), "日韩电影");
        // 普通美国电影 → 欧美电影
        assert_eq!(cls(&input_movie(&[28], "en", &["US"], &[])), "欧美电影");
        // 普通英国/卢森堡/土耳其合拍 → 欧美电影（补齐国家生效）
        assert_eq!(cls(&input_movie(&[18], "en", &["LU", "TR"], &[])), "欧美电影");
        // 纪录片（含音乐纪录片被排除出纪录片）
        assert_eq!(cls(&input_movie(&[99], "en", &["US"], &[])), "纪录片");
        assert_eq!(cls(&input_movie(&[99, 10402], "en", &["US"], &["singer"])), "欧美电影");
        // 印度电影 → 其他电影（兜底）
        assert_eq!(cls(&input_movie(&[18], "hi", &["IN"], &[])), "其他电影");
    }

    #[test]
    fn default_tv_rules() {
        let rules = default_classification().tv;
        let cls = |i: &ClassifyInput| classify(&rules, i).unwrap_or_default();

        // 国漫 / 日漫
        assert_eq!(cls(&input_tv(&[16, 10759], &["CN"], "zh")), "国漫");
        assert_eq!(cls(&input_tv(&[16], &["JP"], "ja")), "日漫");
        // 儿童节目（不含动画）：芝麻街 10762+35 美国 → 儿童
        assert_eq!(cls(&input_tv(&[10762, 35], &["US"], "en")), "儿童");
        // 欧美儿童动画（16+10762，AU）→ 欧美动漫（不被儿童截走）
        assert_eq!(cls(&input_tv(&[16, 10762], &["AU"], "en")), "欧美动漫");
        // 日本儿童动画 → 日漫
        assert_eq!(cls(&input_tv(&[16, 10762], &["JP"], "ja")), "日漫");
        // 韩国动画 → 其他动漫（不在欧美清单）
        assert_eq!(cls(&input_tv(&[16], &["KR"], "ko")), "其他动漫");
        // 纪录片
        assert_eq!(cls(&input_tv(&[99], &["GB"], "en")), "纪录片");
        // 综艺
        assert_eq!(cls(&input_tv(&[10764], &["CN"], "zh")), "国内综艺");
        assert_eq!(cls(&input_tv(&[10767], &["US"], "en")), "国外综艺");
        // 剧集
        assert_eq!(cls(&input_tv(&[18], &["HK"], "cn")), "华语剧集");
        assert_eq!(cls(&input_tv(&[18], &["KR"], "ko")), "日韩剧集");
        assert_eq!(cls(&input_tv(&[18], &["TR"], "tr")), "欧美剧集");
        assert_eq!(cls(&input_tv(&[18], &["BR"], "pt")), "其他剧集");
    }

    #[test]
    fn negative_terms_and_validation() {
        let rules = vec![CategoryRule {
            genre_ids: "99,-10402".into(),
            ..rule("纪录片")
        }];
        let doc = ClassifyInput { genres: vec![99], ..Default::default() };
        let music_doc = ClassifyInput { genres: vec![99, 10402], ..Default::default() };
        assert_eq!(classify(&rules, &doc).as_deref(), Some("纪录片"));
        assert_eq!(classify(&rules, &music_doc), None);

        // 仅负向条件：只排除
        let only_neg = vec![CategoryRule { genre_ids: "-16".into(), ..rule("非动画") }];
        assert_eq!(classify(&only_neg, &doc).as_deref(), Some("非动画"));
        let anim = ClassifyInput { genres: vec![16], ..Default::default() };
        assert_eq!(classify(&only_neg, &anim), None);

        // 校验：空名/重复/非法字符/非法 genre
        let mut bad = default_classification();
        bad.movie[0].name = "".into();
        assert!(validate_and_normalize(&bad).is_err());
        let mut dup = default_classification();
        dup.tv.push(rule("国漫"));
        assert!(validate_and_normalize(&dup).is_err());
        let mut illegal = default_classification();
        illegal.movie.push(rule("a/b"));
        assert!(validate_and_normalize(&illegal).is_err());
        let mut bad_genre = default_classification();
        bad_genre.movie[0].genre_ids = "99,-abc".into();
        assert!(validate_and_normalize(&bad_genre).is_err());

        // 规范化：语言小写、国家大写、关键词小写去重
        let cfg = ClassificationSettings {
            movie: vec![CategoryRule {
                name: " 华语电影 ".into(),
                original_language: "ZH, cn".into(),
                production_countries: "cn,hk".into(),
                ..Default::default()
            }],
            tv: vec![],
        };
        let norm = validate_and_normalize(&cfg).unwrap();
        assert_eq!(norm.movie[0].name, "华语电影");
        assert_eq!(norm.movie[0].original_language, "zh,cn");
        assert_eq!(norm.movie[0].production_countries, "CN,HK");
    }
}
