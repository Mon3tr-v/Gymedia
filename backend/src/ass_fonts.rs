//! ASS 字幕字体子集化与内嵌（STRM 同步阶段可选开启）。
//!
//! 流程：
//! 1. 解析 ASS/SSA 的样式与对话事件，按 (`Fontname`, 粗体, 斜体) 汇总实际用到的字符集；
//! 2. 从字体库（云盘源目录下的 `Fonts` 目录 + 本地 `<数据目录>/fonts`）按文件名/字体信息匹配字体；
//!    - 云盘字体首次使用时下载到 `<数据目录>/.gymedia/font-cache/` 缓存；
//! 3. 用 allsorts 做字形子集化（保留 `name` 表，OpenType/TTF/CFF/TTC 均支持）；
//! 4. 按 SSA/ASS `[Fonts]` 规范 UUEncode 后写入 `fontname:<字体名>[_B][I]0.ttf` 条目，插入到 `[Events]` 之前。
//!
//! 仅在 STRM 同步本地副本上修改字幕，不回写云盘；播放器是否支持 ASS 内嵌字体取决于客户端。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use allsorts::binary::read::ReadScope;
use allsorts::font::{Font, MatchingPresentation};
use allsorts::font_data::FontData;
use allsorts::subset::{subset, CmapTarget, SubsetProfile};
use allsorts::tables::FontTableProvider;
use allsorts::tag;

use crate::state::AppState;

const FONT_EXTS: &[&str] = &["ttf", "otf", "ttc", "otc", "woff", "woff2"];
const ASS_SUB_EXTS: &[&str] = &["ass", "ssa"];

pub fn is_ass_subtitle(name_or_path: &str) -> bool {
    let ext = name_or_path
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    ASS_SUB_EXTS.contains(&ext.as_str())
}

// ---------- Font library ----------

#[derive(Clone, Debug)]
pub struct CloudFontAsset {
    pub file_id: String,
    pub file_name: String,
    pub size: i64,
}

#[derive(Clone, Debug)]
enum AssetKind {
    Local(PathBuf),
    Cloud(CloudFontAsset),
}

#[derive(Clone, Debug)]
struct FontAsset {
    file_name: String,
    ext: String,
    kind: AssetKind,
}

#[derive(Clone, Debug)]
struct ResolvedFont {
    path: PathBuf,
    face_index: usize,
}

#[derive(Clone, Debug, Default)]
struct FaceMeta {
    names: Vec<String>,
    weight: u16,
    italic: bool,
    fs_type: u16,
}

impl FaceMeta {
    fn embeddable(&self) -> bool {
        // OS/2 fsType: 0x0002 受限许可、0x0100 禁止子集化、0x0200 仅位图嵌入
        self.fs_type & 0x0302 == 0
    }
}

#[derive(Default)]
pub struct FontLibrary {
    cache_dir: PathBuf,
    local_roots: Vec<PathBuf>,
    assets: Vec<FontAsset>,
    by_key: HashMap<String, Vec<usize>>,
    metas: HashMap<usize, Vec<FaceMeta>>,
    chosen: HashMap<(String, bool, bool), ResolvedFont>,
}

impl FontLibrary {
    /// `local_font_dir` 为设置里的本地字体目录（容器内绝对路径，可为空）；
    /// 另外兼容 `<dataDir>/fonts`（或 `Fonts`）作为本地字体回退来源。
    pub fn new(data_dir: &Path, local_font_dir: Option<&Path>) -> Self {
        let cache_dir = data_dir.join(".gymedia").join("font-cache");
        let mut local_roots: Vec<PathBuf> = Vec::new();
        let mut add_root = |p: &Path| {
            if !p.is_dir() {
                return;
            }
            // Windows 大小写不敏感或重复路径映射到同一目录时去重
            let canon = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
            if !local_roots.iter().any(|r: &PathBuf| r == &canon) {
                local_roots.push(canon);
            }
        };
        if let Some(dir) = local_font_dir.filter(|d| !d.as_os_str().is_empty()) {
            add_root(dir);
        }
        for name in ["fonts", "Fonts"] {
            add_root(&data_dir.join(name));
        }
        Self {
            cache_dir,
            local_roots,
            ..Default::default()
        }
    }

    /// 扫描本地 `<数据目录>/fonts`（递归，忽略隐藏目录）。
    pub fn scan_local(&mut self) -> Result<usize, String> {
        let roots = self.local_roots.clone();
        let mut added = 0usize;
        for root in roots {
            let mut stack = vec![root];
            while let Some(dir) = stack.pop() {
                let rd = std::fs::read_dir(&dir)
                    .map_err(|e| format!("读取字体目录 {} 失败：{e}", dir.display()))?;
                for entry in rd.flatten() {
                    let path = entry.path();
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    if ft.is_dir() {
                        let hidden = entry.file_name().to_string_lossy().starts_with('.');
                        if !hidden {
                            stack.push(path);
                        }
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().to_string();
                    let ext = name
                        .rsplit_once('.')
                        .map(|(_, e)| e.to_ascii_lowercase())
                        .unwrap_or_default();
                    if !FONT_EXTS.contains(&ext.as_str()) {
                        continue;
                    }
                    let idx = self.assets.len();
                    let asset = FontAsset {
                        file_name: name,
                        ext,
                        kind: AssetKind::Local(path),
                    };
                    self.assets.push(asset);
                    self.index_asset(idx);
                    added += 1;
                }
            }
        }
        Ok(added)
    }

    pub fn add_cloud_fonts(&mut self, fonts: Vec<CloudFontAsset>) {
        for f in fonts {
            if f.file_id.trim().is_empty() || f.file_name.trim().is_empty() {
                continue;
            }
            let ext = f
                .file_name
                .rsplit_once('.')
                .map(|(_, e)| e.to_ascii_lowercase())
                .unwrap_or_else(|| "ttf".to_string());
            if !FONT_EXTS.contains(&ext.as_str()) {
                continue;
            }
            let duplicate = self.assets.iter().any(|a| match &a.kind {
                AssetKind::Cloud(c) => c.file_id == f.file_id,
                _ => false,
            });
            if duplicate {
                continue;
            }
            let idx = self.assets.len();
            let asset = FontAsset {
                file_name: f.file_name.clone(),
                ext,
                kind: AssetKind::Cloud(f),
            };
            self.assets.push(asset);
            self.index_asset(idx);
        }
    }

    fn index_asset(&mut self, idx: usize) {
        let stem = self.assets[idx]
            .file_name
            .rsplit_once('.')
            .map(|(s, _)| s)
            .unwrap_or(&self.assets[idx].file_name)
            .to_string();
        let key = compact_font_name(&stem);
        if key.is_empty() {
            return;
        }
        self.by_key.entry(key).or_default().push(idx);
    }

    async fn ensure_asset(
        &self,
        state: Option<&AppState>,
        asset: &FontAsset,
    ) -> Result<PathBuf, String> {
        match &asset.kind {
            AssetKind::Local(path) => Ok(path.clone()),
            AssetKind::Cloud(c) => {
                let safe_id: String = c
                    .file_id
                    .chars()
                    .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_')
                    .collect();
                let safe_id = if safe_id.is_empty() {
                    format!("{:x}", md5_like(&c.file_id))
                } else {
                    safe_id
                };
                let path = self.cache_dir.join(format!("{safe_id}.{}", asset.ext));
                let valid = match tokio::fs::metadata(&path).await {
                    Ok(m) => {
                        if c.size > 0 {
                            m.len() == c.size as u64
                        } else {
                            m.len() > 0
                        }
                    }
                    Err(_) => false,
                };
                if !valid {
                    let state = state.ok_or_else(|| "云盘字体需要下载，但缺少运行状态".to_string())?;
                    crate::strm::download_cloud_file(state, &c.file_id, &path)
                        .await
                        .map_err(|e| format!("下载字体 {} 失败：{e}", c.file_name))?;
                }
                Ok(path)
            }
        }
    }

    async fn resolve(
        &mut self,
        state: Option<&AppState>,
        name: &str,
        bold: bool,
        italic: bool,
    ) -> Result<ResolvedFont, ResolveError> {
        let cache_key = (name.to_string(), bold, italic);
        if let Some(r) = self.chosen.get(&cache_key) {
            return Ok(r.clone());
        }
        let keys = candidate_keys(name, bold, italic);
        let mut candidate_idx: Vec<usize> = Vec::new();
        for k in keys {
            if let Some(list) = self.by_key.get(&k) {
                for &idx in list {
                    if !candidate_idx.contains(&idx) {
                        candidate_idx.push(idx);
                    }
                }
            }
        }

        let req_compact = compact_font_name(name);
        let req_weight: i32 = if bold { 700 } else { 400 };
        let mut best: Option<(i32, bool, ResolvedFont)> = None;
        let mut last_error: Option<String> = None;

        for idx in candidate_idx {
            let asset = self.assets[idx].clone();
            let path = match self.ensure_asset(state, &asset).await {
                Ok(p) => p,
                Err(e) => {
                    last_error = Some(e);
                    continue;
                }
            };
            let metas = if let Some(m) = self.metas.get(&idx) {
                m.clone()
            } else {
                match parse_face_metas(&path) {
                    Ok(m) => {
                        self.metas.insert(idx, m.clone());
                        m
                    }
                    Err(e) => {
                        last_error = Some(format!("解析字体 {} 失败：{e}", asset.file_name));
                        continue;
                    }
                }
            };
            for (face_index, meta) in metas.iter().enumerate() {
                if !meta.embeddable() {
                    continue;
                }
                let (score, name_hit) =
                    score_face(meta, &req_compact, req_weight, bold, italic);
                if best
                    .as_ref()
                    .map(|(s, _, _)| score > *s)
                    .unwrap_or(true)
                {
                    best = Some((
                        score,
                        name_hit,
                        ResolvedFont {
                            path: path.clone(),
                            face_index,
                        },
                    ));
                }
            }
            if let Some((score, hit, _)) = &best {
                if *score >= 130 && *hit {
                    break;
                }
            }
        }

        // 文件名与 ASS 字体名不一致时（如本地字体 "A-OTF Maru Folk Pro B" → 文件 A-OTF-MaruFoPro-Bold.otf），
        // 回退解析本地字体内部 name 表精确匹配；大目录按文件名相似度挑选候选，避免全量读取。
        let need_local_fallback = best.as_ref().map(|(_, hit, _)| !*hit).unwrap_or(true);
        if need_local_fallback && !req_compact.is_empty() {
            let local_indices: Vec<usize> = self
                .assets
                .iter()
                .enumerate()
                .filter(|(_, a)| matches!(a.kind, AssetKind::Local(_)))
                .map(|(i, _)| i)
                .collect();
            let mut to_parse: Vec<(usize, f32)> = Vec::new();
            for &idx in &local_indices {
                if let Some(metas) = self.metas.get(&idx).cloned() {
                    if let Some(found) = Self::match_local_metas(
                        &metas,
                        &req_compact,
                        req_weight,
                        bold,
                        italic,
                        &path_of_local(&self.assets[idx]),
                    ) {
                        if best
                            .as_ref()
                            .map(|(s, _, _)| found.0 > *s)
                            .unwrap_or(true)
                        {
                            best = Some(found);
                        }
                    }
                } else {
                    let stem = self.assets[idx]
                        .file_name
                        .rsplit_once('.')
                        .map(|(s, _)| s)
                        .unwrap_or(&self.assets[idx].file_name);
                    let sim = bigram_dice(&req_compact, &compact_font_name(stem));
                    to_parse.push((idx, sim));
                }
            }
            if best.as_ref().map(|(_, hit, _)| !*hit).unwrap_or(true) {
                if local_indices.len() <= 32 {
                    // 小字体目录直接检查全部未解析的本地字体
                } else {
                    to_parse.sort_by(|a, b| b.1.total_cmp(&a.1));
                    to_parse.retain(|(_, sim)| *sim >= 0.25);
                    to_parse.truncate(12);
                }
                for (idx, _) in to_parse {
                    let path = match &self.assets[idx].kind {
                        AssetKind::Local(p) => p.clone(),
                        _ => continue,
                    };
                    let metas = match parse_face_metas(&path) {
                        Ok(m) => {
                            self.metas.insert(idx, m.clone());
                            m
                        }
                        Err(_) => continue,
                    };
                    if let Some(found) = Self::match_local_metas(
                        &metas,
                        &req_compact,
                        req_weight,
                        bold,
                        italic,
                        &path,
                    ) {
                        if best
                            .as_ref()
                            .map(|(s, _, _)| found.0 > *s)
                            .unwrap_or(true)
                        {
                            best = Some(found);
                        }
                        if let Some((score, hit, _)) = &best {
                            if *score >= 130 && *hit {
                                break;
                            }
                        }
                    }
                }
            }
        }

        match best {
            Some((_, _, resolved)) => {
                self.chosen.insert(cache_key, resolved.clone());
                Ok(resolved)
            }
            None => Err(match last_error {
                Some(e) => ResolveError::Failed(e),
                None => ResolveError::NotFound,
            }),
        }
    }

    fn match_local_metas(
        metas: &[FaceMeta],
        req_compact: &str,
        req_weight: i32,
        bold: bool,
        italic: bool,
        path: &Path,
    ) -> Option<(i32, bool, ResolvedFont)> {
        let mut best: Option<(i32, bool, ResolvedFont)> = None;
        for (face_index, meta) in metas.iter().enumerate() {
            if !meta.embeddable() || meta.names.is_empty() {
                continue;
            }
            let (score, name_hit) = score_face(meta, req_compact, req_weight, bold, italic);
            if !name_hit {
                continue;
            }
            if best
                .as_ref()
                .map(|(s, _, _)| score > *s)
                .unwrap_or(true)
            {
                best = Some((
                    score,
                    true,
                    ResolvedFont {
                        path: path.to_path_buf(),
                        face_index,
                    },
                ));
            }
        }
        best
    }
}

fn path_of_local(asset: &FontAsset) -> PathBuf {
    match &asset.kind {
        AssetKind::Local(p) => p.clone(),
        AssetKind::Cloud(_) => PathBuf::new(),
    }
}

fn score_face(
    meta: &FaceMeta,
    req_compact: &str,
    req_weight: i32,
    bold: bool,
    italic: bool,
) -> (i32, bool) {
    let name_hit = meta
        .names
        .iter()
        .any(|n| compact_font_name(n) == req_compact);
    let italic_hit = meta.italic == italic;
    let weight_hit = if bold {
        meta.weight >= 600
    } else {
        meta.weight <= 500
    };
    let dist = (i32::from(meta.weight) - req_weight).abs();
    let score = (if name_hit { 100 } else { 0 })
        + (if italic_hit { 20 } else { 0 })
        + (if weight_hit { 10 } else { 0 })
        + (20 - (dist / 25).min(20));
    (score, name_hit)
}

fn bigram_dice(a: &str, b: &str) -> f32 {
    if a == b {
        return 1.0;
    }
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    if ac.len() < 2 || bc.len() < 2 {
        return 0.0;
    }
    let mut map: HashMap<(char, char), i32> = HashMap::new();
    for w in ac.windows(2) {
        *map.entry((w[0], w[1])).or_insert(0) += 1;
    }
    let mut inter = 0i32;
    for w in bc.windows(2) {
        let key = (w[0], w[1]);
        if let Some(c) = map.get_mut(&key) {
            if *c > 0 {
                *c -= 1;
                inter += 1;
            }
        }
    }
    let total = (ac.len() - 1 + bc.len() - 1) as f32;
    (2.0 * inter as f32) / total
}

enum ResolveError {
    NotFound,
    Failed(String),
}

fn candidate_keys(name: &str, bold: bool, italic: bool) -> Vec<String> {
    let base = compact_font_name(name);
    if base.is_empty() {
        return Vec::new();
    }
    let suffixes: &[&str] = match (bold, italic) {
        (false, false) => &["", "regular", "normal", "book", "r"],
        (true, false) => &[
            "bold", "bd", "b", "semibold", "demibold", "heavy", "black", "boldregular", "",
        ],
        (false, true) => &["italic", "oblique", "i", "ital", "italicregular", ""],
        (true, true) => &[
            "bolditalic",
            "boldoblique",
            "bi",
            "boldi",
            "bditalic",
            "boldital",
            "",
            "bold",
            "italic",
        ],
    };
    let mut keys = Vec::with_capacity(suffixes.len());
    for s in suffixes {
        let k = format!("{base}{s}");
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    keys
}

fn compact_font_name(s: &str) -> String {
    s.trim()
        .trim_start_matches('@')
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_' && *c != '.')
        .collect()
}

fn md5_like(s: &str) -> u64 {
    // 仅用于生成安全缓存文件名；非加密用途。
    let mut h: u64 = 1469598103934665603;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(1099511628211);
    }
    h
}

// ---------- Font metadata / subsetting ----------

fn parse_face_metas(path: &Path) -> Result<Vec<FaceMeta>, String> {
    let data = std::fs::read(path).map_err(|e| format!("读取字体失败：{e}"))?;
    let scope = ReadScope::new(&data);
    let font_data = scope
        .read::<FontData<'_>>()
        .map_err(|e| format!("解析字体失败：{e}"))?;
    let face_count = match &font_data {
        FontData::OpenType(f) => match &f.data {
            allsorts::tables::OpenTypeData::Single(_) => 1,
            allsorts::tables::OpenTypeData::Collection(ttc) => ttc.offset_tables.len(),
        },
        _ => 1,
    };
    let mut metas = Vec::new();
    for index in 0..face_count {
        let provider = match font_data.table_provider(index) {
            Ok(p) => p,
            Err(_) => break,
        };
        let name_data = provider
            .read_table_data(tag::NAME)
            .map_err(|e| format!("读取 name 表失败：{e}"))?;
        let names = parse_name_table(&name_data);
        let os2 = provider.read_table_data(tag::OS_2).unwrap_or_default();
        let head = provider.read_table_data(tag::HEAD).unwrap_or_default();
        let weight = if os2.len() >= 6 {
            u16::from_be_bytes([os2[4], os2[5]]).clamp(1, 1000)
        } else {
            400
        };
        let fs_type = if os2.len() >= 10 {
            u16::from_be_bytes([os2[8], os2[9]])
        } else {
            0
        };
        let fs_selection = if os2.len() >= 64 {
            u16::from_be_bytes([os2[62], os2[63]])
        } else {
            0
        };
        let mac_style = if head.len() >= 46 {
            u16::from_be_bytes([head[44], head[45]])
        } else {
            0
        };
        let italic = fs_selection & 0x0001 != 0
            || mac_style & 0x0002 != 0
            || names.iter().any(|n| {
                let l = n.to_lowercase();
                l.contains("italic") || l.contains("oblique")
            });
        metas.push(FaceMeta {
            names,
            weight,
            italic,
            fs_type,
        });
    }
    if metas.is_empty() {
        return Err("字体中没有可用 face".to_string());
    }
    Ok(metas)
}

fn parse_name_table(data: &[u8]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if data.len() < 6 {
        return out;
    }
    let count = usize::from(u16::from_be_bytes([data[2], data[3]]));
    let string_offset = usize::from(u16::from_be_bytes([data[4], data[5]]));
    for i in 0..count {
        let rec = 6 + i * 12;
        if rec + 12 > data.len() {
            break;
        }
        let platform = u16::from_be_bytes([data[rec], data[rec + 1]]);
        let name_id = u16::from_be_bytes([data[rec + 6], data[rec + 7]]);
        let len = usize::from(u16::from_be_bytes([data[rec + 8], data[rec + 9]]));
        let off = usize::from(u16::from_be_bytes([data[rec + 10], data[rec + 11]]));
        if !matches!(name_id, 1 | 2 | 4 | 6 | 16 | 17) {
            continue;
        }
        let start = string_offset.saturating_add(off);
        let Some(bytes) = data.get(start..start.saturating_add(len)) else {
            continue;
        };
        let text = if platform == 0 || platform == 3 {
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&units)
        } else if platform == 1 {
            bytes.iter().map(|&b| b as char).collect()
        } else {
            continue;
        };
        let text = text.trim_matches('\0').trim().to_string();
        if !text.is_empty() && !out.iter().any(|x| x == &text) {
            out.push(text);
        }
    }
    out
}

fn subset_font_data(
    data: &[u8],
    face_index: usize,
    chars: &BTreeSet<char>,
) -> Result<Vec<u8>, String> {
    let scope = ReadScope::new(data);
    let font_data = scope
        .read::<FontData<'_>>()
        .map_err(|e| format!("解析字体失败：{e}"))?;
    let provider = font_data
        .table_provider(face_index)
        .map_err(|e| format!("读取字体 face 失败：{e}"))?;
    let mut font = Font::new(provider).map_err(|e| format!("初始化字体失败：{e}"))?;
    let mut glyph_ids: Vec<u16> = vec![0];
    let mut seen = BTreeSet::new();
    for &ch in chars {
        if ch == '\r' || ch == '\n' {
            continue;
        }
        let (gid, _) = font.lookup_glyph_index(ch, MatchingPresentation::NotRequired, None);
        if gid != 0 && seen.insert(gid) {
            glyph_ids.push(gid);
        }
    }
    glyph_ids[1..].sort_unstable();
    subset(
        &font.font_table_provider,
        &glyph_ids,
        &SubsetProfile::Minimal,
        CmapTarget::Unicode,
    )
    .map_err(|e| format!("字体子集化失败：{e}"))
}

// ---------- ASS parsing ----------

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct FontKey {
    name: String,
    bold: bool,
    italic: bool,
}

#[derive(Clone, Debug)]
struct AssStyle {
    font: String,
    bold: bool,
    italic: bool,
}

impl AssStyle {
    fn key(&self) -> FontKey {
        FontKey {
            name: self.font.clone(),
            bold: self.bold,
            italic: self.italic,
        }
    }
}

struct DecodedAss {
    text: String,
    had_bom: bool,
}

fn decode_ass(raw: &[u8]) -> Option<DecodedAss> {
    if raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
        let text = std::str::from_utf8(&raw[3..]).ok()?.to_string();
        return Some(DecodedAss {
            text,
            had_bom: true,
        });
    }
    if raw.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = raw[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return Some(DecodedAss {
            text: String::from_utf16_lossy(&units),
            had_bom: true,
        });
    }
    if raw.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = raw[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return Some(DecodedAss {
            text: String::from_utf16_lossy(&units),
            had_bom: true,
        });
    }
    let text = std::str::from_utf8(raw).ok()?.to_string();
    Some(DecodedAss {
        text,
        had_bom: false,
    })
}

fn split_ass_lines(text: &str) -> (Vec<String>, bool, bool) {
    let crlf = text.contains("\r\n");
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect();
    let trailing = lines.last().map(|l| l.is_empty()).unwrap_or(false);
    if trailing {
        lines.pop();
    }
    (lines, crlf, trailing)
}

fn section_name(line: &str) -> Option<String> {
    let t = line.trim();
    if t.starts_with('[') && t.ends_with(']') && t.len() >= 2 {
        Some(t[1..t.len() - 1].trim().to_ascii_lowercase())
    } else {
        None
    }
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes()) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn find_section(lines: &[String], name: &str) -> Option<(usize, usize)> {
    let mut start = None;
    for (i, line) in lines.iter().enumerate() {
        if let Some(sec) = section_name(line) {
            if let Some(s) = start {
                return Some((s, i));
            }
            if sec == name {
                start = Some(i);
            }
        }
    }
    start.map(|s| (s, lines.len()))
}

fn truthy_ass_flag(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty() && t.chars().any(|c| c != '0' && !c.is_whitespace())
}

fn find_col(cols: &[&str], name: &str) -> Option<usize> {
    cols.iter().position(|c| c.eq_ignore_ascii_case(name))
}

struct AssAnalysis {
    usages: BTreeMap<FontKey, BTreeSet<char>>,
    fonts_block_nonempty: bool,
}

fn analyze_ass(lines: &[String]) -> Result<AssAnalysis, String> {
    let fonts_range = find_section(lines, "fonts");
    let fonts_block_nonempty = fonts_range
        .map(|(s, e)| lines[s + 1..e].iter().any(|l| !l.trim().is_empty()))
        .unwrap_or(false);

    let mut styles: HashMap<String, AssStyle> = HashMap::new();
    let mut style_order: Vec<String> = Vec::new();
    let mut in_style_section = false;
    let mut style_name_idx = None;
    let mut style_font_idx = None;
    let mut style_bold_idx = None;
    let mut style_italic_idx = None;

    // 第一遍：收集样式
    for line in lines.iter() {
        if let Some(sec) = section_name(line) {
            in_style_section = sec == "v4+ styles" || sec == "v4 styles";
            continue;
        }
        if !in_style_section {
            continue;
        }
        let t = line.trim();
        if let Some(rest) = strip_prefix_ci(t, "format:") {
            let cols: Vec<&str> = rest.split(',').map(|c| c.trim()).collect();
            style_name_idx = find_col(&cols, "Name");
            style_font_idx = find_col(&cols, "Fontname");
            style_bold_idx = find_col(&cols, "Bold");
            style_italic_idx = find_col(&cols, "Italic");
        } else if let Some(payload) = strip_prefix_ci(t, "style:") {
            let (Some(ni), Some(fi)) = (style_name_idx, style_font_idx) else {
                continue;
            };
            let full: Vec<&str> = payload.split(',').collect();
            let Some(name) = full.get(ni) else {
                continue;
            };
            let Some(font) = full.get(fi) else {
                continue;
            };
            let name = name.trim().trim_matches('*').trim().to_string();
            let font = font.trim().trim_start_matches('@').trim().to_string();
            if name.is_empty() || font.is_empty() {
                continue;
            }
            let bold = style_bold_idx
                .and_then(|i| full.get(i))
                .map(|v| truthy_ass_flag(v))
                .unwrap_or(false);
            let italic = style_italic_idx
                .and_then(|i| full.get(i))
                .map(|v| truthy_ass_flag(v))
                .unwrap_or(false);
            if !styles.contains_key(&name) {
                style_order.push(name.clone());
                styles.insert(name, AssStyle { font, bold, italic });
            }
        }
    }
    let default_style = style_order
        .first()
        .and_then(|n| styles.get(n))
        .cloned();

    // 第二遍：收集 [Events] 对话文本用到的字体与字符
    let mut usages: BTreeMap<FontKey, BTreeSet<char>> = BTreeMap::new();
    let mut in_events = false;
    let mut event_style_idx = None;
    let mut event_text_idx = None;
    let mut event_col_count = 0usize;
    for line in lines.iter() {
        if let Some(sec) = section_name(line) {
            in_events = sec == "events";
            event_style_idx = None;
            event_text_idx = None;
            event_col_count = 0;
            continue;
        }
        if !in_events {
            continue;
        }
        let t = line.trim();
        if let Some(rest) = strip_prefix_ci(t, "format:") {
            let cols: Vec<&str> = rest.split(',').map(|c| c.trim()).collect();
            event_col_count = cols.len();
            event_style_idx = find_col(&cols, "Style");
            event_text_idx = find_col(&cols, "Text");
            continue;
        }
        let Some(payload) = t.strip_prefix("Dialogue:") else {
            continue;
        };
        let (Some(si), Some(ti)) = (event_style_idx, event_text_idx) else {
            continue;
        };
        if tip_style_invalid(si, ti, event_col_count) {
            continue;
        }
        let parts: Vec<&str> = payload.splitn(ti + 1, ',').collect();
        if parts.len() <= ti {
            continue;
        }
        let style_name = parts[si].trim().trim_matches('*').trim();
        let line_default = styles
            .get(style_name)
            .cloned()
            .or_else(|| default_style.clone());
        let Some(line_default) = line_default else {
            continue;
        };
        let text = parts[ti];
        let mut cur = line_default.clone();
        let mut draw = false;
        scan_dialogue_text(
            text,
            &line_default,
            &styles,
            &mut cur,
            &mut draw,
            &mut usages,
        );
    }

    Ok(AssAnalysis {
        usages,
        fonts_block_nonempty,
    })
}

fn tip_style_invalid(si: usize, ti: usize, cols: usize) -> bool {
    si >= ti || ti >= cols || cols == 0
}

fn add_char(usages: &mut BTreeMap<FontKey, BTreeSet<char>>, style: &AssStyle, ch: char) {
    if ch == '\r' || ch == '\n' || ch.is_control() {
        return;
    }
    usages.entry(style.key()).or_default().insert(ch);
}

fn scan_dialogue_text(
    text: &str,
    default: &AssStyle,
    styles: &HashMap<String, AssStyle>,
    cur: &mut AssStyle,
    draw: &mut bool,
    usages: &mut BTreeMap<FontKey, BTreeSet<char>>,
) {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let mut i = 0usize;
    while i < len {
        let c = chars[i];
        if c == '\\' {
            if i + 1 < len {
                let n = chars[i + 1];
                if n == 'N' || n == 'n' || n == 'h' {
                    i += 2;
                    continue;
                }
                if *draw {
                    i += 2;
                    continue;
                }
                add_char(usages, cur, n);
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if c == '{' {
            let mut j = i + 1;
            while j < len && chars[j] != '}' {
                j += 1;
            }
            let inner: String = chars[i + 1..j.min(len)].iter().collect();
            parse_override_block(&inner, default, styles, cur, draw);
            i = if j < len { j + 1 } else { len };
            continue;
        }
        if !*draw {
            add_char(usages, cur, c);
        }
        i += 1;
    }
}

fn parse_override_block(
    inner: &str,
    default: &AssStyle,
    styles: &HashMap<String, AssStyle>,
    cur: &mut AssStyle,
    draw: &mut bool,
) {
    let cs: Vec<char> = inner.chars().collect();
    let len = cs.len();
    let mut idx = 0usize;
    while idx < len {
        if cs[idx] != '\\' {
            idx += 1;
            continue;
        }
        let start = idx + 1;
        let mut j = start;
        let mut depth = 0i32;
        while j < len {
            let ch = cs[j];
            if ch == '(' {
                depth += 1;
            } else if ch == ')' {
                if depth > 0 {
                    depth -= 1;
                }
            } else if ch == '\\' && depth == 0 {
                break;
            }
            j += 1;
        }
        let tag: String = cs[start..j].iter().collect();
        apply_tag(tag.trim(), default, styles, cur, draw);
        idx = j;
    }
}

fn apply_tag(
    tag: &str,
    default: &AssStyle,
    styles: &HashMap<String, AssStyle>,
    cur: &mut AssStyle,
    draw: &mut bool,
) {
    if tag.is_empty() || tag.starts_with("rnd") {
        return;
    }
    if let Some(rest) = tag.strip_prefix('r') {
        let st = rest.trim().trim_matches('*').trim();
        *cur = if st.is_empty() {
            default.clone()
        } else {
            styles.get(st).cloned().unwrap_or_else(|| default.clone())
        };
    } else if let Some(rest) = tag.strip_prefix("fn") {
        let name = rest.trim().trim_start_matches('@').trim();
        if name.is_empty() {
            cur.font = default.font.clone();
        } else {
            cur.font = name.to_string();
        }
    } else if let Some(rest) = tag.strip_prefix('b') {
        if rest.is_empty() {
            cur.bold = default.bold;
        } else if rest.chars().all(|c| c.is_ascii_digit()) {
            let n: u32 = rest.parse().unwrap_or(0);
            cur.bold = n != 0;
        }
    } else if let Some(rest) = tag.strip_prefix('i') {
        if rest.is_empty() {
            cur.italic = default.italic;
        } else if rest.chars().all(|c| c.is_ascii_digit()) {
            cur.italic = rest.parse::<u32>().map(|n| n != 0).unwrap_or(false);
        }
    } else if let Some(rest) = tag.strip_prefix('p') {
        if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
            *draw = rest.parse::<u32>().map(|n| n > 0).unwrap_or(false);
        }
    }
}

// ---------- UUEncode ----------

fn uuencode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len() / 3 * 4 + data.len() / 60 + 16);
    let mut line = String::with_capacity(84);
    for chunk in data.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let packed = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        let count = match chunk.len() {
            1 => 2,
            2 => 3,
            _ => 4,
        };
        for k in 0..count {
            let shift = 18 - 6 * k;
            let v = ((packed >> shift) & 0x3F) as u8 + 33;
            line.push(v as char);
        }
        if line.len() >= 80 {
            out.push_str(&line);
            out.push('\n');
            line.clear();
        }
    }
    if !line.is_empty() {
        out.push_str(&line);
        out.push('\n');
    }
    out
}

// ---------- Embedding ----------

pub struct EmbedOutcome {
    pub bytes: Vec<u8>,
    pub changed: bool,
    /// 是否视为处理完成（可标记 processed=1 跳过后续重复处理）
    pub handled: bool,
    pub embedded_fonts: usize,
    pub missing_fonts: Vec<String>,
    pub errors: Vec<String>,
}

fn unchanged(raw: &[u8], handled: bool) -> EmbedOutcome {
    EmbedOutcome {
        bytes: raw.to_vec(),
        changed: false,
        handled,
        embedded_fonts: 0,
        missing_fonts: Vec::new(),
        errors: Vec::new(),
    }
}

/// 对单个 ASS/SSA 字幕文件做字体子集化并内嵌到 `[Fonts]` 段。
pub async fn embed_ass_subtitle(
    state: &AppState,
    lib: &mut FontLibrary,
    raw: &[u8],
) -> EmbedOutcome {
    embed_ass_subtitle_inner(Some(state), lib, raw).await
}

async fn embed_ass_subtitle_inner(
    state: Option<&AppState>,
    lib: &mut FontLibrary,
    raw: &[u8],
) -> EmbedOutcome {
    let Some(decoded) = decode_ass(raw) else {
        let mut out = unchanged(raw, true);
        out.errors
            .push("字幕编码无法识别（仅支持 UTF-8 / UTF-16）".to_string());
        return out;
    };
    let (mut lines, crlf, trailing) = split_ass_lines(&decoded.text);
    let analysis = match analyze_ass(&lines) {
        Ok(a) => a,
        Err(e) => {
            let mut out = unchanged(raw, true);
            out.errors.push(e);
            return out;
        }
    };
    if analysis.fonts_block_nonempty {
        // 已有内嵌字体：保持原样
        return unchanged(raw, true);
    }
    if analysis.usages.is_empty() {
        return unchanged(raw, true);
    }

    struct EmbedEntry {
        label: String,
        encoded: String,
    }
    let mut embeds: Vec<EmbedEntry> = Vec::new();
    let mut missing: BTreeSet<String> = BTreeSet::new();
    let mut errors: Vec<String> = Vec::new();

    for (key, chars) in &analysis.usages {
        if chars.is_empty() {
            continue;
        }
        let resolved = match lib.resolve(state, &key.name, key.bold, key.italic).await {
            Ok(r) => r,
            Err(ResolveError::NotFound) => {
                missing.insert(key.name.clone());
                continue;
            }
            Err(ResolveError::Failed(e)) => {
                errors.push(format!("字体「{}」{}", key.name, e));
                continue;
            }
        };
        let data = match tokio::fs::read(&resolved.path).await {
            Ok(d) => d,
            Err(e) => {
                errors.push(format!("读取字体「{}」缓存失败：{e}", key.name));
                continue;
            }
        };
        let chars_clone = chars.clone();
        let face_index = resolved.face_index;
        let subset_res = tokio::task::spawn_blocking(move || {
            subset_font_data(&data, face_index, &chars_clone)
        })
        .await;
        let subset_bytes = match subset_res {
            Ok(Ok(b)) if !b.is_empty() => b,
            Ok(Ok(_)) => {
                errors.push(format!("字体「{}」子集化结果为空", key.name));
                continue;
            }
            Ok(Err(e)) => {
                errors.push(format!("字体「{}」{e}", key.name));
                continue;
            }
            Err(e) => {
                errors.push(format!("字体「{}」子集化任务异常：{e}", key.name));
                continue;
            }
        };
        let label = format!(
            "{}_{}{}0.ttf",
            key.name,
            if key.bold { "B" } else { "" },
            if key.italic { "I" } else { "" }
        );
        embeds.push(EmbedEntry {
            label,
            encoded: uuencode(&subset_bytes),
        });
    }

    let handled = missing.is_empty() && errors.is_empty();
    if embeds.is_empty() {
        let mut out = unchanged(raw, handled);
        out.missing_fonts = missing.into_iter().collect();
        out.errors = errors;
        return out;
    }

    // 移除空的 [Fonts] 段（若有），再在 [Events] 前插入内嵌字体块
    if let Some((s, e)) = find_section(&lines, "fonts") {
        lines.drain(s..e);
    }
    let Some(events_idx) = lines
        .iter()
        .position(|l| l.trim().eq_ignore_ascii_case("[events]"))
    else {
        let mut out = unchanged(raw, true);
        out.errors.push("未找到 [Events] 段".to_string());
        return out;
    };
    let mut block: Vec<String> = Vec::with_capacity(1 + embeds.len() * 4);
    block.push("[Fonts]".to_string());
    for e in &embeds {
        block.push(format!("fontname:{}", e.label));
        for l in e.encoded.lines() {
            block.push(l.to_string());
        }
    }
    lines.splice(events_idx..events_idx, block);

    let nl = if crlf { "\r\n" } else { "\n" };
    let mut text = lines.join(nl);
    if trailing {
        text.push_str(nl);
    }
    let mut bytes = Vec::with_capacity(text.len() + 3);
    if decoded.had_bom {
        bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    }
    bytes.extend_from_slice(text.as_bytes());

    EmbedOutcome {
        bytes,
        changed: true,
        handled,
        embedded_fonts: embeds.len(),
        missing_fonts: missing.into_iter().collect(),
        errors,
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn uudecode(text: &str) -> Vec<u8> {
        let mut vals = Vec::new();
        for line in text.lines() {
            assert!(line.len() <= 80, "line too long: {}", line.len());
            for ch in line.bytes() {
                assert!((33..=96).contains(&ch), "invalid uu char {ch}");
                vals.push(ch - 33);
            }
        }
        let mut out = Vec::new();
        for chunk in vals.chunks(4) {
            if chunk.len() < 2 {
                break;
            }
            let mut buf = [0u8; 3];
            let mut count = 0usize;
            for (k, &v) in chunk.iter().enumerate().take(4) {
                for bit in 0..6 {
                    let idx = k * 6 + bit;
                    if (v >> (5 - bit)) & 1 == 1 {
                        let byte_i = idx / 8;
                        if byte_i < 3 {
                            buf[byte_i] |= 1 << (7 - (idx % 8));
                        }
                    }
                }
            }
            count += match chunk.len() {
                2 => 1,
                3 => 2,
                _ => 3,
            };
            out.extend_from_slice(&buf[..count]);
        }
        out
    }

    #[test]
    fn uuencode_roundtrip_and_format() {
        let data: Vec<u8> = (0..=255u8).cycle().take(1000).collect();
        let enc = uuencode(&data);
        for line in enc.lines() {
            assert!(line.len() <= 80);
            assert!(line.bytes().all(|b| (33..=96).contains(&b)));
        }
        assert_eq!(uudecode(&enc), data);

        let small = uuencode(b"Cat");
        assert_eq!(uudecode(&small), b"Cat");
        assert_eq!(uuencode(&[]), "");
        assert_eq!(uuencode(&[0, 0, 0]), "!!!!\n");
    }

    #[test]
    fn analyze_ass_collects_fonts_chars_and_overrides() {
        let ass = r#"
[Script Info]
ScriptType: v4.00+

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,黑体,65,&H00FFFFFF,&H000000FF,&H00DD5E15,&H00000000,0,0,0,0,100,100,2,0,1,2,2,2,10,10,40,1
Style: Alt,楷体,65,&H00FFFFFF,&H000000FF,&H00DD5E15,&H00000000,-1,1,0,0,100,100,2,0,1,2,2,2,10,10,40,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,你好{\fn宋体\b1}世界{\r}和平{\i1\fn@Arial}Abc{\rAlt}字体{\r}结束
Dialogue: 0,0:00:05.00,0:00:10.00,Unknown,,0,0,0,,未知样式文本{\p1}m 0 0 l 10 10{\p0}完成
Comment: 0,0:00:10.00,0:00:12.00,Alt,,0,0,0,,注释不计入
"#;
        let lines: Vec<String> = ass.lines().map(|s| s.to_string()).collect();
        let a = analyze_ass(&lines).unwrap();
        let key = |name: &str, bold: bool, italic: bool| FontKey {
            name: name.to_string(),
            bold,
            italic,
        };
        assert_eq!(
            a.usages[&key("黑体", false, false)],
            "你好和平结束未知样式文本完成".chars().collect()
        );
        assert_eq!(a.usages[&key("宋体", true, false)], "世界".chars().collect());
        assert_eq!(a.usages[&key("Arial", false, true)], "Abc".chars().collect());
        assert_eq!(a.usages[&key("楷体", true, true)], "字体".chars().collect());
        // 未知样式回退到第一个样式；绘图模式文本不收集
        assert_eq!(a.usages[&key("黑体", false, false)].contains(&'完'), true);
        assert!(!a.usages[&key("黑体", false, false)].contains(&'l'));
        assert!(!a.fonts_block_nonempty);
    }

    #[test]
    fn analyze_detects_existing_fonts_block() {
        let ass = "[Fonts]\nfontname:foo_0.ttf\n!!!!\n[Events]\n";
        let lines: Vec<String> = ass.lines().map(|s| s.to_string()).collect();
        let a = analyze_ass(&lines).unwrap();
        assert!(a.fonts_block_nonempty);
        let empty = "[Fonts]\n\n[Events]\n";
        let lines: Vec<String> = empty.lines().map(|s| s.to_string()).collect();
        let a = analyze_ass(&lines).unwrap();
        assert!(!a.fonts_block_nonempty);
    }

    fn test_font() -> Option<(PathBuf, &'static str)> {
        if let Ok(p) = std::env::var("GYMEDIA_TEST_FONT") {
            let name = std::env::var("GYMEDIA_TEST_FONT_NAME").unwrap_or_else(|_| "SimHei".into());
            let path = PathBuf::from(p);
            if path.is_file() {
                return Some((path, Box::leak(name.into_boxed_str())));
            }
        }
        for (p, name) in [
            ("C:/Windows/Fonts/simhei.ttf", "SimHei"),
            ("C:/Windows/Fonts/Deng.ttf", "DengXian"),
        ] {
            let path = PathBuf::from(p);
            if path.is_file() {
                return Some((path, name));
            }
        }
        None
    }

    #[tokio::test]
    async fn embed_ass_fonts_into_local_subtitle() {
        let Some((font_path, font_name)) = test_font() else {
            eprintln!("skip: no test font available");
            return;
        };
        let root = std::env::temp_dir().join(format!(
            "gymedia-ass-fonts-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let fonts_dir = root.join("fonts");
        std::fs::create_dir_all(&fonts_dir).unwrap();
        std::fs::copy(&font_path, fonts_dir.join(format!("{font_name}.ttf"))).unwrap();

        let ass = format!(
            "[Script Info]\nScriptType: v4.00+\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,{font_name},65,&H00FFFFFF,&H000000FF,&H00DD5E15,&H00000000,0,0,0,0,100,100,2,0,1,2,2,2,10,10,40,1\nStyle: Bold,{font_name},65,&H00FFFFFF,&H000000FF,&H00DD5E15,&H00000000,-1,0,0,0,100,100,2,0,1,2,2,2,10,10,40,1\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,测试字幕{{\\b1}}加粗文字{{\\b0}}完成\n"
        );
        let raw = ass.as_bytes();
        let mut lib = FontLibrary::new(&root, None);
        assert_eq!(lib.scan_local().unwrap(), 1);
        let out = embed_ass_subtitle_inner(None, &mut lib, raw).await;
        assert!(out.changed, "errors: {:?} missing: {:?}", out.errors, out.missing_fonts);
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        assert!(out.missing_fonts.is_empty(), "{:?}", out.missing_fonts);
        assert_eq!(out.embedded_fonts, 2);
        let text = String::from_utf8(out.bytes.clone()).unwrap();
        let lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
        let a = analyze_ass(&lines).unwrap();
        assert!(a.fonts_block_nonempty);
        assert!(text.contains(&format!("fontname:{font_name}_0.ttf")));
        assert!(text.contains(&format!("fontname:{font_name}_B0.ttf")));
        let events_idx = lines.iter().position(|l| l == "[Events]").unwrap();
        let fonts_idx = lines.iter().position(|l| l == "[Fonts]").unwrap();
        assert!(fonts_idx < events_idx);

        // 取第一段字体数据并校验能解析回字体
        let enc_lines: Vec<&str> = lines[fonts_idx + 2..]
            .iter()
            .take_while(|l| !l.starts_with("fontname:"))
            .map(|s| s.as_str())
            .collect();
        let sub_bytes = uudecode(&enc_lines.join("\n"));
        assert!(sub_bytes.len() < std::fs::metadata(&font_path).unwrap().len() as usize);
        let sub_path = root.join("subset.out");
        std::fs::write(&sub_path, &sub_bytes).unwrap();
        let metas = parse_face_metas(&sub_path).unwrap();
        assert!(metas.iter().any(|m| !m.names.is_empty()));

        // 再次调用应识别为已有内嵌字体并保持原样
        let out2 = embed_ass_subtitle_inner(None, &mut lib, &out.bytes).await;
        assert!(!out2.changed);
        assert!(out2.handled);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn local_font_dir_setting_scans_external_directory() {
        let root = std::env::temp_dir().join(format!(
            "gymedia-ass-fonts-ext-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let data_dir = root.join("data");
        let ext_fonts = root.join("host-fonts");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&ext_fonts).unwrap();
        std::fs::write(ext_fonts.join("MyCustomFont.ttf"), b"placeholder").unwrap();
        let mut lib = FontLibrary::new(&data_dir, Some(&ext_fonts));
        // 即使 dataDir/fonts 不存在，也应扫描配置的绝对路径目录
        assert_eq!(lib.scan_local().unwrap(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn embed_missing_font_keeps_original_and_retries() {
        let root = std::env::temp_dir().join(format!(
            "gymedia-ass-fonts-missing-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("fonts")).unwrap();
        let mut lib = FontLibrary::new(&root, None);
        lib.scan_local().unwrap();
        let raw = b"[V4+ Styles]\nFormat: Name, Fontname, Bold, Italic\nStyle: Default,DefinitelyMissingFont,0,0\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,hello\n";
        let out = embed_ass_subtitle_inner(None, &mut lib, raw).await;
        assert!(!out.changed);
        assert!(!out.handled);
        assert_eq!(out.bytes, raw);
        assert_eq!(out.missing_fonts, vec!["DefinitelyMissingFont".to_string()]);
        let _ = std::fs::remove_dir_all(&root);
    }
    #[tokio::test]
    async fn local_metadata_fallback_matches_internal_font_name() {
        let Some((font_path, font_name)) = test_font() else {
            eprintln!("skip: no test font available");
            return;
        };
        let root = std::env::temp_dir().join(format!(
            "gymedia-ass-fonts-fallback-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let fonts_dir = root.join("fonts");
        std::fs::create_dir_all(&fonts_dir).unwrap();
        // 文件名与 ASS 字体名完全不同，只能通过字体内部 name 表匹配
        std::fs::copy(&font_path, fonts_dir.join("unrelated-file-name.ttf")).unwrap();
        let ass = format!(
            "[V4+ Styles]\nFormat: Name, Fontname, Bold, Italic\nStyle: Default,{font_name},0,0\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,测试\n"
        );
        let mut lib = FontLibrary::new(&root, None);
        assert_eq!(lib.scan_local().unwrap(), 1);
        let out = embed_ass_subtitle_inner(None, &mut lib, ass.as_bytes()).await;
        assert!(out.changed);
        assert!(out.handled);
        assert_eq!(out.embedded_fonts, 1);
        assert!(out.missing_fonts.is_empty(), "{:?}", out.missing_fonts);
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        let text = String::from_utf8(out.bytes).unwrap();
        assert!(text.contains(&format!("fontname:{font_name}_0.ttf")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn bigram_similarity_ranks_abbreviated_names() {
        assert!(bigram_dice("aotfmarufolkprob", "aotfmarufoprobold") > 0.6);
        assert!(bigram_dice("aotfreiminpr6nb", "aotfreimpr6nbold") > 0.6);
        assert!(bigram_dice("simhei", "simhei") == 1.0);
        assert!(bigram_dice("simhei", "fzzhenghei") < 0.5);
    }

}

