# 媒体识别与流转流水线

## 1. 总览

```text
inbox（递归扫描，跳过 skip_dirs）
  │  发现视频文件 + 同名伴随文件（字幕/音轨/字体）+ 同级 Fonts 目录
  ▼
[1] 文件名解析：标题 / 年份 / 季集（SxxExx、1x02、第N集、[01]）/ 组名
  ▼
[2] TMDB 匹配（带代理）
  │   · 有季集特征 → 搜 tv；否则搜 movie
  │   · 标题相似度 + 年份加权；多候选或低于 min_match_score → failed/unmatched（保存候选）
  │   · 初始最高分 < 0.9 时补查候选的 TMDB alternative_titles + translations（多语言译名），
  │     用「主标题 / 原名 / 全部别名译名」取最高相似度重新打分（解决英文文件名 vs 仅返回中文本地化名+日文原名 → 0 分，
  │     如 GIRLS BAND CRY → 少女乐队的呐喊 / ガールズバンドクライ，别名含 Girls Band Cry 后得分 1.0）
  │   · 季标识别（文件名或父目录）：支持 `S2`/`S02`（如 `Komi-san S2 [13]`）、
  │     `Season 2`/`Season.02`/`Season_2`、`2nd Season`/`3rd Season`、`Second Season`/`Third Season`、
  │     `Season II`、`第2季`/`第2期`/`第2クール`/`[2期]`；季标只作为季号并从标题剥离，不残留在片名中；
  │     文件名没有显式季标时从父目录（含嵌套发布目录，如 `... Dandadan S2 [Ma10p_1080p]/Dandadan [13].mkv`、
  │     `... Show Season 2/Show [01].mkv`）继承季号；文件名已有显式季标时父目录不覆盖；
  │     文件名标题过短时补充父目录名作为片名查询（如 `... Komi-san wa, Komyushou Desu. S2 ...`）；
  │     所有查询合并取最高分；同名多候选（动画/真人共用原名）且分差在容差内时，热度明显更高的一方胜出
  │   · 剧集集号兼容：分季累计集号（如 S2 [13] → S2E01、S3 [48] → S3E01）自动减去此前正季集数；
  │     若 TMDB 只有单个正季而文件名标了 S2/S3（Komi-san S2 [13]），回退到唯一正季同集号
  │   · TMDB 搜索结果、别名/译名、详情（movie/tv/season/collection detail）都做进程内 30 分钟缓存
  │     （key 含类型/ID/语言；满时先清过期再淘汰最旧 10%，保存 TMDB 配置后清空缓存），逐集扫描/全部重试时同一作品只请求一次详情
  │   · 手动重匹配：failed 页填 TMDB ID / 选候选 → 从 failed 目录继续流转
  ▼
[3] 作品（work）与条目（work_item）同步
  │   · 单部电影 → kind=movie，1 个 item
  │   · 属于 TMDB 合集（belongs_to_collection）→ kind=collection，合集内每部电影 1 个 item
  │   · 剧集 → kind=tv，S00–Sxx 每集 1 个 item（含特别篇）；若 TMDB 存在 type=6 的「分季」episode group
  │     （优先名为 Seasons 的组，并校验其覆盖全部标准非特别篇剧集，否则回退原始季）：
  │     按子分组名解析季号（Season N / Specials / 第 N 季）、组内按 order 重排为本地 SxxExx 编号，
  │     同步时以分季结构为准，清理分季外且未绑定文件的旧条目
  │   · 条目已存在（重复文件）→ failed/duplicate（此时尚未探测）
  ▼
[4] ffprobe 远程探测（仅在解析、TMDB 匹配与重复检查都通过后执行）：
     ffprobe 请求本机 /internal/probe/{fileId}（仅容器内可见的 Range 代理）→
     代理把 Range 头转发到光鸭签名链接（签名链接进程内缓存 5 分钟，满时先清过期再淘汰最旧，失效时自动重取一次）→
     ffprobe 只读取头部/尾部等元数据（mp4 的 moov、mkv 的 cues 等），
     不下载完整视频、不落盘；超时由 probeTimeoutSecs 控制（-rw_timeout）
  │   失败 → failed/probe_failed
  ▼
[5] 分类：按「设置 → 分类规则」匹配分类目录（电影：genres/original_language/production_countries/keywords；剧集：genres/original_language/origin_country/keywords）
  │   · 规则按顺序先匹配先得；字段内逗号=任一命中，跨字段=同时满足，`-值`=排除；无条件规则为兜底
  │   · 已有作品（合集追加影片 / 剧集追加单集）沿用原 category；新作品写入分类名，未启用或无命中则无分类目录
  ▼
[6] 生成目标路径与文件名（命名模板 + 探测参数 + TMDB 元数据）
  │   重命名伴随文件：字幕语言后缀规范化；音轨/字体同名随行
  ▼
[7] 写入：确保云盘目录（流转目录/类型顶层目录/分类?/作品目录…）→ 移动视频与伴随文件 → 重命名
  │   · 光鸭客户端全局限速与重试：`GuangyaManager` 所有 API 请求共享一个最小间隔槽（默认 60ms ≈ 16.7 req/s，`GUANGYA_MIN_INTERVAL_MS` 可调），收到 127/429 时全局冷却 1s；`get_file_list`（最多 5 次）、`get_file_detail`、`get_task_status`（任务轮询内最多 4 次）、`get_res_download_url` 与原有写接口一样走指数退避（带抖动）+ 重试
  │   · 目录查找缓存 `(父目录, 名称小写) → 目录 id`：扫描使用独立实例；单条重匹配/重试、确认入库、状态同步移动、失败项归档（failed 子目录）复用 AppState 进程级共享实例（TTL 120s，目录移动/删除/清理后失效；满时先清过期再淘汰最早到期条目），避免每个任务/文件重新 list 分类/作品/季/失败目录
  │   · 云盘写操作全局串行闸门：服务端 `AppState.cloud_write_gate`（1 permit 公平队列）被扫描、单条重匹配/重试、「全部重试」、确认入库（单/批）、删除作品/失败项、忽略条目/整季、检查更新，以及秒传的建目录/云端复制/清理试跑目录和目录选择器新建目录等所有云盘写操作共享；落盘后的 DB 关键更新（work_items/media_files/works）在单个事务内提交，条目同步同样事务化；删除作品/失败项在云盘删除成功后对 DB 清理做事务 + 最多 3 次重试
  │   · 伴随字幕/音轨及 Fonts 目录字体批量 `move_files`（失败降级逐个文件，串行并留间隔），rename 仅名称变化时执行且严格串行（无并发，光鸭 API 对限流/网络抖动/5xx 自动指数退避重试），伴随记录一次多行 INSERT；仍失败则写 activity log(error) + `companion_failed` 告警并保持 `moved=false`，扫描结束自动补齐
  │   · 文件已在目标目录/名称已一致时跳过对应 move/rename
  │   失败 → 回滚，文件移入 failed/transfer_failed
  ▼
[8] 重算作品完整度
  │   完整 → 作品目录移到 staging/<类型顶层目录>/<分类?>/；不完整 → 移到 incomplete/<类型顶层目录>/<分类?>（分类目录为空则直接在类型顶层目录下）
  ▼
[9] 清理空目录（永不清理 root、5 个流转目录本身及 root 下其它用户目录）
      · 扫描：按需清理——只记录本次移出过文件的源目录，扫描结束沿快照父链逐层向上，每层最多 list 一次，非空立即停止；扫描进度按 300ms 节流写库/推送（结束/失败始终写入最终状态）
      · 单条重匹配/重试：仅沿该文件旧父目录向上清理本条父链（`cleanup_empty_ancestors_upward`：每层 list 一次、非空即停、保护目录不删、最多 64 层），不再全盘 DFS
      · 确认入库 / 作品位置状态同步 / 删除作品（有目录 ID）：移动或删除前记录旧父目录，完成后仅沿该父链向上清理（通常 2–4 次请求，不再每个作品全盘 DFS）
      · 全部重试 / 删除无目录信息的作品（退回路径）：只遍历 5 个流转目录（inbox/staging/incomplete/failed/library）内部空目录，不遍历 root 下其它用户目录（如 `/ready`）
      · 伴随文件补齐：按 `parent_id` 分组，每个目录只 list 一次后串行改名
```

## 2. 流转目录

| 目录 | 内容 |
|---|---|
| `root` | 云盘根目录（设置里选定），其下生成标准子目录 |
| `inbox` | 扫描入口；只读扫描 + 移出文件，不删除用户其它文件 |
| `staging` | 已识别、已重命名、完整度满足的作品（待用户二次确认） |
| `incomplete` | 作品存在缺失（合集缺电影 / 剧集缺集），或用户忽略后仍不完整 |
| `failed` | 无法处理：`unmatched` / `probe_failed` / `duplicate` / `transfer_failed` / `error` |
| `library` | 用户在「中转站」确认后移入的媒体库 |

- 不完整的**单部电影**（不属于合集）永远是完整的，直接进入 `staging`。
- 扫描过程中只对受影响目录按需清理（见 [9]）；单条重匹配/重试、确认入库、位置状态同步、删除有目录信息的作品都只沿旧父目录向上清理空目录；全部重试/无目录信息删除仅清理 5 个流转目录内部；**永不清理 `root`、5 个流转目录本身及 root 下其它用户目录（如 `/ready`）**。

## 3. 目标目录结构（默认模板）

```text
staging|incomplete|library/
├─ TV Shows/                                                 # 类型顶层目录（英文）：works.kind = tv
│  └─ 日韩剧集/                                               # 分类目录（空分类时省略此级）
│     └─ 绝命毒师 (2008) [tmdb-1396]/                              # 剧集目录
│        ├─ Season 00/
│        └─ Season 01/
│           └─ 绝命毒师 - S01E01 - 试播集 - 1080p AVC AAC.mkv
├─ Movies/                                                   # 类型顶层目录：works.kind = movie
│  └─ 华语电影/
│     └─ 钢铁侠 (2008) [tmdb-1726]/                                # 电影目录
│        └─ 钢铁侠 (2008) - 1080p AVC AAC HDR10.mkv
└─ Collections/                                              # 类型顶层目录：works.kind = collection
   └─ 华语电影/
      └─ 漫威电影合集 [tmdb-86311]/                                 # 系列（合集）目录
         └─ 钢铁侠 (2008) [tmdb-1726]/                             # 合集内各部电影目录
            └─ 钢铁侠 (2008) - 1080p AVC AAC.mkv
```

类型顶层目录按 `works.kind` 固定映射：`tv → TV Shows`、`movie → Movies`、`collection → Collections`；该层位于流转目录与分类目录之间（`staging/incomplete/library` 三个作品流转目录一致），`media_files.target_dir` 也记录包含类型顶层目录的相对路径。

默认分类规则：电影「纪录片 → 动画电影 → 演唱会（音乐 + concert 关键词）→ 华语电影 → 日韩电影 → 欧美电影 → 其他电影」；剧集「国漫 → 日漫 → 儿童（10762 且非动画）→ 欧美动漫 → 其他动漫 → 纪录片 → 国内综艺 → 国外综艺 → 华语剧集 → 日韩剧集 → 欧美剧集 → 其他剧集」。规则与顺序均可在「设置 → 分类规则」编辑或恢复默认；分类名同时作为目录名。

模板均可在「设置 → 命名模板」修改，详见 `06-naming-tokens.md`。

## 4. 伴随文件处理

- **伴随文件**：与视频同目录、主文件名（去掉扩展名）完全相同（大小写不敏感）的文件。
  - 字幕：`.ass .ssa .srt .sup .sub .idx .vtt`
  - 音轨：`.mka .flac .opus .aac .ac3 .eac3 .dts .thd .m4a .mp3 .wav`
  - 字体：`.ttf .otf .ttc .woff .woff2`
- **同级 Fonts 目录**：视频所在目录下若存在 `Fonts` / `fonts` 子目录，其中的字体文件随视频一起移动到目标作品/季目录的 `Fonts/` 下，保留原文件名。
- **不处理**：`.nfo`、海报/图片（`.jpg .jpeg .png .webp .bmp`）、`.txt`、`.url` 等一律不移动、不改名、不删除。
- 字幕/音轨重命名为「视频新主名 + `.语言标记` + 原扩展名」；无法识别语言标记时保留原主名后缀之外的部分（如 `.default` 丢弃，只保留规范化语言标签）；没有语言标签的字幕直接使用新主名。
- 规范化规则见 `05-subtitle-language.md`。
- **串行执行与失败处理**：伴随文件的 move（批失败后逐文件）与 rename 严格串行、无并发，每步之间留有短间隔；`guangya.rs` 的 `rename`/`move_files`/`create_dir`/`delete_files` 对限流（code 127/429）、网络错误、HTTP 5xx 做指数退避重试（rename 最多 5 次，其余 3–4 次）。仍失败时：记录 activity log（`level=error, category=place`）、同作品未读去重地插入 `companion_failed` 告警，`companion_files.moved=false`。
- **自动补齐**：每次扫描结束时执行 `repair_unmoved_companions`，按 `companion_files.moved=false` 记录在其父目录定位云盘文件，名称不一致则串行改名并置 `moved=true`；仍无法修复的保留失败计数并写告警。

## 5. 跳过目录（默认，可编辑）

`CDs, SPs, Scans, Extras, Bonus, OST, Menu, NCOP, NCED, PV, CM, Samples, Fonts, Subs, Storyboards`

- 大小写不敏感，支持 `*` 通配（如 `SP*`）。
- 扫描时不进入跳过目录；但它们作为「同级 Fonts 目录 / 同名伴随文件」被显式引用时仍会随视频一起移动。
- `sample` / `trailer` 开头的样例文件不视为正片（按文件名以 `sample` 结尾或包含 `.sample.` 判定）。

## 6. 失败码

| code | 含义 | 去向 |
|---|---|---|
| `probe_failed` | ffprobe 失败/超时/缺少 ffprobe | `failed/probe_failed` |
| `unmatched` | TMDB 无结果、低置信度或多候选 | `failed/unmatched` |
| `parse_failed` | 无法解析出有效标题 | `failed/unmatched` |
| `duplicate` | 作品内该条目已有文件 | `failed/duplicate` |
| `transfer_failed` | 移动/重命名/建目录失败 | `failed/transfer_failed`（写回原处失败时记录在库） |
| `error` | 其它内部错误 | `failed/error`（同上） |

失败文件保存最近一次候选列表（`media_files.candidates`），前端可手动指定 `movie/tv + tmdbId` 后重跑。

## 7. 手动重匹配（电影 / 剧集两套逻辑）

入口：① 「失败文件」页的手动匹配；② 「中转站 / 不完整 / 媒体库」作品详情中的文件列表（展示 `原始文件名 → 当前文件名`）点「重匹配」。

1. `POST /api/media/{id}/rematch { tmdbType, tmdbId, season?, episode? }`（立即返回后台任务 `{job}`，前端在右下角悬浮显示进度，完成后 SSE `job` 事件刷新列表）：
   - **电影**（`tmdbType=movie`）：直接使用 `tmdbId`（属于合集时自动归入合集）。
   - **剧集**（`tmdbType=tv`）：使用 `tmdbId + season + episode` 关联条目；参数缺失时回退到原始文件名解析出的季集，仍缺失返回 400。
2. 后端先调用 TMDB 校验该电影/剧集可获取（失败直接报错，不改动现有文件与作品）。
3. 解除该文件与旧作品的关联：`work_items.present=false`；若旧作品已无任何文件则删除作品记录（其云盘空目录由随后的清理步骤移除），否则重算旧作品完整度与位置；清空该文件的旧伴随文件记录。
4. 设置 `forced=true` 并写入新的 `tmdb_type/tmdb_id/season_number/episode_number`，然后复用**已保存的真实 ffprobe 结果**与**原始文件名解析结果**（不改用已被重命名的当前文件名）重新进入落盘流程：生成新名字 → 移动到新作品目录（剧集为 `<剧集目录>/Season XX/`）→ 伴随文件按新主名重新移动/重命名 → 沿旧父目录向上清理空目录 → 重算完整度。
5. 若新匹配仍失败（如剧集不存在该集），文件进入 `failed/…`，后台任务状态为 `failed` 并附带原因（`result.error`），可在失败页继续重试/重匹配。

## 8. 事件（SSE）

`GET /api/events?token=<JWT>` 持续推送：

| type | 说明 |
|---|---|
| `task` | 扫描任务进度（id、status、total、processed、succeeded、failed、message） |
| `job` | 通用后台操作任务（确认入库/删除/检查更新/重试/重匹配/忽略）进度与结果，payload 同 `Job` |
| `work` | 作品新增/状态变化/忽略变化 |
| `alert` | 新提醒（未播内容已播出/上映、发现新内容） |
| `notify` | 简短提示（用于前端 toast） |
| `log` | 活动日志（仪表盘实时流） |
| `resync` | 客户端消费过慢导致广播缓冲丢弃事件时发出 `{"skipped": n}`，前端重新加载当前页面与活动任务 |
