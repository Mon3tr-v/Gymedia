# 字幕 / 音轨语言后缀规范化

只处理**伴随文件**（与视频同主名）以及共享同一主名的字幕/音轨文件。目标：把五花八门的语言标记统一为小写、点分隔的规范标签，接在重命名后的视频主名之后。

## 1. 规范格式

```text
<新视频主名>.<lang1>[.<lang2>...] <原扩展名>
例：
  钢铁侠 (2008) [1726] - 1080p h264 aac.chs.ass
  钢铁侠 (2008) [1726] - 1080p h264 aac.cht.ass
  绝命毒师 - S01E01 - 试播集 [1080p h264 aac].jpn.chs.ass
```

- 语言标签：`chs`（简体中文）、`cht`（繁体中文）、`jpn`（日语）、`eng`（英语）、`kor`（韩语）等小写 ISO639-2/B 风格代码。
- 多个标签保留原顺序（如双语 `chs.eng`、简繁 `chs.cht`、双语日字 `jpn.chs`）。
- 已知的修饰词（`sdh`、`forced`、`default` 等）不进入规范名，直接丢弃；无法识别的尾段也丢弃，最终只保留已识别的语言标签。

## 2. 单语言映射表（大小写不敏感）

| 规范标签 | 可识别的写法（以 `.` `_` `-` 空格等分隔的尾段） |
|---|---|
| `chs` | `sc` `chs` `zh-cn` `zh-hans` `zh-sg` `zh` `gb` `简` `简体` `简中` `简体中文` `hans` `cn` `zho-chs` `chn` `chs&chs` |
| `cht` | `tc` `cht` `zh-tw` `zh-hk` `zh-hant` `zh-mo` `big5` `繁` `繁体` `繁中` `繁體` `繁體中文` `hant` `tw` `hk` `zho-cht` |
| `jpn` | `jp` `jpn` `ja` `jap` `日` `日语` `日文` |
| `eng` | `en` `eng` `english` `英` `英语` `英文` |
| `kor` | `ko` `kor` `kr` `韩` `韩语` `韩文` |
| `fre` | `fr` `fre` `fra` `法语` |
| `ger` | `de` `ger` `deu` `德语` |
| `spa` | `es` `spa` `西语` `西班牙语` |
| `rus` | `ru` `rus` `俄语` |
| `por` | `pt` `por` `葡语` |
| `ita` | `it` `ita` `意语` |
| `tha` | `th` `tha` `泰语` |
| `vie` | `vi` `vie` `越语` |

## 3. 组合 / 双语规则

1. **词内连写**（大小写不敏感，按顺序匹配）：
   - `jptc` / `jpsc` → `jpn.cht` / `jpn.chs`（用户明确要求）
   - `zh-cn` `zh-tw` 等已在上表；`cht&chs` 拆成两段
   - `chs&eng` `chs_eng` `chs.eng` `chs-eng` `简英` `简英双语` `中英` `中英双字` `双语` `chseng` → `chs.eng`
   - `cht&eng` `cht_eng` `繁英` → `cht.eng`
   - `chs&cht` `chs_cht` `简繁` `简繁双语` `chs&chs`→`chs`、`chs.cht`
   - `jpn&chs` `jpn_chs` `jpchs` `简日` `日简` → `jpn.chs`；`jpn&cht` `jpn_cht` `jpcht` `繁日` `日繁` → `jpn.cht`
   - `eng&chs` → `eng.chs`（保持原顺序）
2. **多段拆分**：尾段先按 `.` `_` `-` 空格 `&` `+` `,` `，` `、` 拆成词，每个词查单语言表或组合表；命中则依次收集，去重保持顺序。
3. **顺序**：主语言在前；`chs` 与 `cht` 同时出现时按输入顺序（`chs.cht`）；`jpn` + 中文字幕时 `jpn` 在前（`jpn.chs`）。
4. 仅识别**文件名尾段**：从右向左剥离「可识别为语言标签」的词，直到遇到不属于语言集合的词（例如 `1080p`、片名）。若一个都没识别到 → 该伴随文件不加语言标签。

## 4. 示例

| 原文件 | 规范化后尾段 |
|---|---|
| `Movie.2020.1080p.BluRay.chs.ass` | `.chs` |
| `Movie.2020.1080p.BluRay.sc.ass` | `.chs` |
| `Movie.2020.1080p.BluRay.tc.ass` | `.cht` |
| `Movie.2020.1080p.BluRay.CHS_ENG.ass` | `.chs.eng` |
| `Movie.2020.1080p.BluRay.简英双语.ass` | `.chs.eng` |
| `Movie.2020.1080p.BluRay.jpsc.ass` | `.jpn.chs` |
| `Movie.2020.1080p.BluRay.jptc.ass` | `.jpn.cht` |
| `Movie.2020.1080p.BluRay.简日.ass` | `.jpn.chs` |
| `Movie.2020.1080p.BluRay.繁日.ass` | `.jpn.cht` |
| `Movie.2020.1080p.BluRay.jpn.chs.ass` | `.jpn.chs` |
| `Movie.2020.1080p.BluRay.chs&eng&sdh.ass` | `.chs.eng` |
| `Movie.2020.1080p.BluRay.default.ass` | （无标签，仅改主名） |

## 5. 代码位置

`backend/src/media/subtitle.rs`：`normalize_language_suffix(tail: &str) -> Option<String>` 与 `classify_companion(file_name, video_stem) -> Option<CompanionInfo>`。
