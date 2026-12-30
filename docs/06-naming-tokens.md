# 命名模板与 Token 规范

## 1. 语法

- Token 写作 `{name}` 或 `{name:0N}`（`N` 为 1–4，数字型值左补零；如 `{season:02}` → `01`、`{episode:03}` → `007`）。
- 允许字面量文本、括号 `()[]{}` 与分隔符 ` - `、`.` 等；`{{` / `}}` 表示字面量花括号。
- **未知 token 或对当前模板不适用的 token 直接报错**（保存时校验 + 前端即时提示），不会静默吞掉。
- 渲染后清理：
  1. 连续空白折叠为单个空格；
  2. 删除空括号对 `()`、`[]`、`{}`（允许中间有空格）；
  3. 合并重复分隔符 ` - - ` → ` - `，去掉首尾悬挂的 ` - `；
  4. 目录名和文件名中的 `\ / : * ? " < > |` 都替换为空格、剔除控制字符，并再次折叠空白（避免目录模板向云盘路径注入 `/`、`..` 或控制字符）；
  5. 去除首尾空格与首尾 `.`，空结果报错；目录名最长 120 字符，文件名主体截断至 180 字符（保留扩展名）。

## 2. Token 目录

### 通用（目录模板与文件模板均可用）

| Token | 说明 | 示例 |
|---|---|---|
| `{title}` | 作品标题（TMDB zh-CN 本地化标题；合集子电影用电影标题） | `钢铁侠` |
| `{original_title}` | 原始标题 | `Iron Man` |
| `{year}` | 年份（电影取上映年，剧集取首播年） | `2008` |
| `{tmdbid}` | 电影 ID / 剧集 ID | `1726` |
| `{rating}` | TMDB 评分（保留 1 位小数） | `7.6` |
| `{collection}` | 合集名（仅合集内使用，否则为空） | `漫威电影合集` |
| `{collection_tmdbid}` | 合集 TMDB ID | `86311` |

### 文件模板额外可用

| Token | 说明 | 示例 |
|---|---|---|
| `{season}` | 季号（S00 起） | `1` / 配合 `:02` → `01` |
| `{episode}` | 集号 | `1` / `:02` → `01` |
| `{episode_title}` | 集标题（电影为空） | `试播集` |
| `{air_date}` | 播出/上映日期 `YYYY-MM-DD` | `2008-05-02` |
| `{resolution}` | 真实分辨率档位（ffprobe：按宽度 ≥3800→2160p、≥2500→1440p、≥1800→1080p、≥1200→720p、≥700→480p，其余 `{height}p`） | `1080p` |
| `{video_codec}` | 视频编码（ffprobe `codec_name` 按行业标准写法规范化：`AVC` `HEVC` `AV1` `VP9` `MPEG-2` `MPEG-4` `VC-1` `DivX` `XviD` `ProRes` …） | `HEVC` |
| `{audio_codec}` | 首条音轨编码（按行业标准写法规范化：`AAC` `AC-3` `E-AC-3` `DTS` `TrueHD` `FLAC` `Opus` `Vorbis` `MP3` `ALAC` `PCM` …） | `FLAC` |
| `{audio_channels}` | 首条音轨声道布局 | `5.1` |
| `{hdr}` | 动态范围：Dolby Vision → `DV`；PQ→`HDR10`；HLG→`HLG`；否则空 | `HDR10` |
| `{bitrate}` | 总码率（format.bit_rate，四舍五入到 kbps） | `8452kbps` |
| `{fps}` | 平均帧率（avg_frame_rate 有理数换算，最多 2 位小数） | `23.98` |
| `{duration}` | 时长（分钟，四舍五入） | `126` |
| `{group}` | 原文件名中的压制组 | `Sakurato` |

> 所有探测类 token 只来自 ffprobe 的真实输出，绝不根据文件名猜测；ffprobe 不可用/无对应流时该 token 为空（清理阶段去掉空括号）。
> 元数据大小写遵循行业标准：分辨率 `2160p`/`1080p`（小写 p）、声道 `7.1`/`5.1`、动态范围 `HDR10`/`HLG`/`DV`；编码名称使用标准大小写与连字符（见 `backend/src/media/probe.rs` 的 `normalize_video_codec` / `normalize_audio_codec`），旧版已存库的小写标签在渲染时也会自动规范。

## 3. 默认模板

| 设置键 | 默认值 |
|---|---|
| `movieFolder` | `{title} ({year}) [tmdb-{tmdbid}]` |
| `movieFile` | `{title} ({year}) - {resolution} {video_codec} {audio_codec} {hdr}` |
| `collectionFolder` | `{collection} [tmdb-{collection_tmdbid}]` |
| `collectionMovieFolder` | `{title} ({year}) [tmdb-{tmdbid}]` |
| `tvFolder` | `{title} ({year}) [tmdb-{tmdbid}]` |
| `seasonFolder` | `Season {season:02}` |
| `episodeFile` | `{title} - S{season:02}E{episode:02} - {episode_title} - {resolution} {video_codec} {audio_codec} {hdr}` |

扩展名保留原视频扩展名（小写）。

## 4. 作用域校验

- 目录模板（`movieFolder` / `collectionFolder` / `collectionMovieFolder` / `tvFolder` / `seasonFolder`）只允许「通用」token 与 `{season}`（`{season}` 通常只在 `seasonFolder` 使用，其余文件级 token 如 `{resolution}`、`{episode}` 等会被拒绝）。
- 文件模板允许全部 token。
- 校验错误示例：`unknown token {foo}`、`token {resolution} is not allowed in folder template`。

## 5. 代码位置与接口

- 引擎：`backend/src/media/naming.rs`（`validate_template` / `render_template` / `build_names`）。
- `GET /api/naming/tokens` → 全部 token 及说明、适用作用域。
- `POST /api/naming/preview` → 传入模板（或整套命名设置）+ 示例数据，返回渲染结果或错误。
- 命名设置在 `settings` 表 `naming` 键，`PUT /api/settings/naming` 保存前逐一校验。
