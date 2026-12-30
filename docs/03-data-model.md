# 数据模型

数据库：PostgreSQL 18，迁移文件 `backend/migrations/0001_init.sql`（基础表）、`0002_original_name.sql`（`media_files.original_name` 及历史数据回填）、`0003_classification.sql`（`works.category`）、`0004_strm.sql`（`strm_files` STRM 索引表）、`0005_miaochuan.sql`（`miaochuan_jobs` / `miaochuan_items` / `miaochuan_dirs` JSON 秒传任务表）、`0006_miaochuan_scale.sql`（待处理/问题项部分索引）、`0007_miaochuan_native.sql`（`miaochuan_items.gcid/source_file_id/source_parent_id`）、`0008_strm_embed_fonts.sql`（`strm_files.processed`）、`0009_scan_unique_running.sql`（同一时刻仅允许一个 running 扫描任务的部分唯一索引）、`0010_admin_token_version.sql`（管理员 `token_version`，用于注销/改密后撤销旧 JWT），服务启动时自动执行。

## 1. 表结构

### admins
| 列 | 类型 | 说明 |
|---|---|---|
| id | BIGSERIAL PK | |
| username | TEXT UNIQUE | 管理员用户名 |
| password_hash | TEXT | Argon2 哈希 |
| token_version | INTEGER NOT NULL DEFAULT 0 | 管理员 JWT 版本；修改密码或注销时 +1，旧 token 立即失效 |
| created_at | TIMESTAMPTZ | |

### settings
键值 JSONB 存储，行级 upsert。

| key | JSON 结构 | 说明 |
|---|---|---|
| `tmdb` | `TmdbSettings`（`apiKey` 与 `proxy.password` 为 `enc:v2:` 密文；旧 `enc:v1:` 启动时自动迁移） | TMDB Key、语言、地区、代理 |
| `scan` | `ScanSettings` | 跳过目录、最低匹配度、ffprobe 路径、探测超时、刷新小时数 |
| `directories` | `Directories` | `root/inbox/staging/incomplete/failed/library`，每项 `{id,name,path}` |
| `naming` | `NamingSettings` | 7 个命名模板（camelCase 键） |
| `classification` | `ClassificationSettings`（`{movie:[CategoryRule], tv:[CategoryRule]}`） | 电影/剧集分类规则（有序）；缺省即内置默认规则。`CategoryRule = {name, genreIds, originalLanguage, productionCountries, originCountry, keywords}`，空条件字符串表示不限制，全为空即兜底 |
| `strm` | `StrmSettings`（`embyApiKey` 为 `enc:v2:` 密文；旧 `enc:v1:` 启动时自动迁移） | STRM 配置：`dataDir`（默认 `/data`，输出到 `<dataDir>/strm`）、`baseUrl`（外部访问地址）、`sources:[{id,name,path}]`（云盘源目录）、`syncSubtitles`（固定 true）、`syncFonts/syncAudio/syncExtras`、`embedAssFonts`（ASS 字幕内嵌字体，默认 false）、`localFontDir`（本地字体目录，容器内绝对路径，默认 `/fonts`，留空不启用）、`embyUrl`、`embyDataDir`、`embyApiKey`（旧版兼容字段，反代直链校验收敛为客户端自带 Emby Token 后不再参与鉴权，可留空） |
| `strm_status` | `{ok, finishedAt, message, stats}` | 最近一次 STRM 同步结果（进行中状态由进程内原子标记提供） |
| `guangya_session` | `GuangyaSession`（tokens 为 `enc:v2:` 密文；旧 `enc:v1:` 启动时自动迁移） | 光鸭登录会话、用户信息、过期时间 |
| `device_id` | `"<32位hex>"` | 光鸭设备 ID |

### strm_files（STRM 与伴随文件索引）
| 列 | 类型 | 说明 |
|---|---|---|
| id | BIGSERIAL PK | |
| source_id | TEXT | 云盘源目录 ID（`strm.sources[].id`） |
| rel_path | TEXT | 源目录内相对路径（`唯一 (source_id, rel_path)`） |
| local_path | TEXT UNIQUE | 本地绝对路径（`<dataDir>/strm/<源目录名>/<rel_path>`） |
| cloud_file_id / cloud_name | TEXT | 对应光鸭文件 ID 与原始文件名 |
| kind | TEXT | `video`（.strm）/ `subtitle` / `font` / `audio` / `extra` |
| size / utime | BIGINT | 云盘文件大小与修改时间（判断是否需要重新下载） |
| content | TEXT | 仅 video：期望的 `.strm` 内容（变化时重写） |
| processed | INTEGER | 0 = 本地为原始下载；1 = 已按当前设置处理（如 ASS 已内嵌字体，跳过重复下载/处理） |
| updated_at | TIMESTAMPTZ | |

### miaochuan_jobs / miaochuan_items / miaochuan_dirs（JSON 秒传）
| 表 | 说明 |
|---|---|
| `miaochuan_jobs` | 导入/导出任务：`kind`(import/export)、`status`(pending/running/paused/completed/canceled/failed)、`sample`、`target_dir_id/path`、`total_files/total_bytes/processed/success_count/miss_count/skip_count/fail_count`、`options`(目标目录名、抽样试跑目录 ID/清理标记)、`result`(导出结果摘要)、`message`、时间戳 |
| `miaochuan_items` | 导入任务明细：`job_id`、`seq`、`rel_path`、`dir_path`、`file_name`、`size`、`md5`（已解码的 32 位 hex，原生光鸭 GCID 条目为空）、`etag_raw`、`status`(pending/ok/miss/forbidden/skipped/dir_failed/failed)、`error`、`cloud_file_id`、`gcid`（40 位十六进制大写，原生光鸭格式）、`source_file_id` / `source_parent_id`（原生光鸭源文件/目录 ID，用于 `copy_file` 云端直连复制） |
| `miaochuan_dirs` | 任务内已创建云盘目录缓存（`job_id + rel_dir` → `dir_id`），用于断点续跑避免重复建目录 |

### works（作品）
| 列 | 类型 | 说明 |
|---|---|---|
| id | BIGSERIAL PK | |
| kind | TEXT | `movie` / `collection` / `tv` |
| tmdb_id | BIGINT | 电影 ID / 合集 ID / 剧集 ID；`UNIQUE(kind, tmdb_id)` |
| title / original_title | TEXT | 标题（zh-CN）与原始标题 |
| year | INT | 年份 |
| poster_path / overview | TEXT | TMDB 海报路径与简介 |
| folder_name | TEXT | 作品目录名（相对 `<流转目录>/<类型顶层目录>/<分类?>/`） |
| folder_id | TEXT | 作品自身目录的云盘 ID（状态/分类变化时移动该目录） |
| category | TEXT | 分类目录名（`<流转目录>/<类型顶层目录>/<分类>/<folder_name>`）；空字符串表示未启用分类或未命中 |
| status | TEXT | `incomplete` / `staged` / `library` |
| needs_attention | BOOLEAN | 定时刷新发现“未播→已播/新内容”时置 true |
| attention_note | TEXT | 提醒摘要 |
| created_at / updated_at | TIMESTAMPTZ | |

### work_items（作品条目）
| 列 | 类型 | 说明 |
|---|---|---|
| id | BIGSERIAL PK | |
| work_id | BIGINT FK→works ON DELETE CASCADE | |
| kind | TEXT | `movie`（单部电影或合集里的某部）/ `episode` |
| tmdb_id | BIGINT | 电影 ID / 集 ID |
| season_number / episode_number | INT | 仅剧集（S00 特别篇为 0）；TMDB 有可用分季组时按分季组的季号与组内 1..N 本地集号存储 |
| title | TEXT | 电影标题 / 集标题 |
| air_date | DATE | 上映/播出日期（地区化） |
| released | BOOLEAN | 是否已上映/已播出（未播/未上映不计缺失） |
| ignored | BOOLEAN | 用户手动忽略 |
| present | BOOLEAN | 已有对应文件 |
| media_file_id | BIGINT | 对应 `media_files.id`（不设外键避免循环） |

唯一索引：`(work_id, tmdb_id) WHERE kind='movie'`、`(work_id, season_number, episode_number) WHERE kind='episode'`。

### media_files（处理的视频文件）
| 列 | 类型 | 说明 |
|---|---|---|
| id | BIGSERIAL PK | |
| cloud_file_id | TEXT UNIQUE | 光鸭 fileId（重命名/移动后不变） |
| parent_id / name / ext / size | | 当前云盘位置与文件名（匹配成功后 `name` 会被重命名后的名字覆盖） |
| original_name | TEXT | **原始文件名**（扫描发现时记录，重命名/重匹配后保持不变，用于界面展示与重匹配时复用原始解析结果） |
| cloud_path | TEXT | 展示用原路径 |
| status | TEXT | `pending` / `probing` / `failed` / `incomplete` / `staged` / `library` |
| failure_code / failure_reason | TEXT | 失败码与原因 |
| parsed / probe | JSONB | 解析结果 / ffprobe 结果 |
| candidates | JSONB | 最近一次 TMDB 候选列表（便于手动匹配） |
| tmdb_type / tmdb_id | | 匹配结果（`movie`/`tv` + ID） |
| forced | BOOLEAN | 是否来自手动指定 |
| work_id / work_item_id | BIGINT | 所属作品与条目 |
| season_number / episode_number / episode_end | INT | 季集与多集范围（E01-E02） |
| renamed_name / target_dir | TEXT | 重命名后的文件名 / 目标相对目录（含类型顶层目录，如 `TV Shows/日漫/<作品>/Season 01`、`Movies/动画电影/<作品>`、`Collections/动画电影/<系列>/<电影>`） |

### companion_files（伴随文件）
记录与视频同主名的字幕/音轨/字体（以及 Fonts 目录内字体）的处理结果：`media_file_id`、`cloud_file_id`、`parent_id`、`original_name`、`role(subtitle|audio|font)`、`lang_tags`（如 `jpn.chs`）、`target_name`、`moved`。`moved=false` 表示移动/改名未全部完成：扫描结束的自动补齐会按记录重新定位云盘文件并串行改名后置为 `true`，无法修复时保持 `false` 并写告警。

### tasks
扫描任务：`kind='scan'`、`status(running|success|failed)`、`total/processed/succeeded/failed`、`message`、`started_at/finished_at`。

### activity_logs
`level(info|warn|error)`、`category(scan|place|work|library|failed|cloud)`、`message`、`meta` JSONB、`created_at`。

### alerts
`kind='work_update'`（TMDB 新播出/新上映）或 `kind='companion_failed'`（伴随文件移动/改名失败）、`work_id`、`title`、`message`、`read`、`created_at`。

## 2. 状态流转

```text
media_files.status: pending → probing → (failed) | incomplete | staged → library
works.status:       incomplete ⇄ staged → library（library 不再回退）
```

- 重启恢复：`tasks` 中残留 `running` 的扫描任务记为 `failed`；`media_files` 中残留 `pending/probing` 的文件会解除 `work_items.present/media_file_id` 引用并标记为 `failed/error`（原因“服务重启，任务中断，请重试或重新匹配”），对应的零文件非 `library` 空作品被清理。
- 事务与并发：云盘写操作（扫描、重匹配/重试、确认入库、删除、忽略、检查更新）由进程级 `cloud_write_gate`（Semaphore 1）串行；落盘/确认/状态同步/条目同步的关键 DB 写入在事务内提交。`tasks` 有部分唯一索引 `tasks_one_running_scan_uniq` 保证同一时刻最多一个 running 扫描任务；`settings` 中已存在但无法解析的 JSON 返回错误而非静默回退默认值。

## 3. 设置默认值

- `scan.skipDirs`：`CDs, SPs, Scans, Extras, Bonus, OST, Menu, NCOP, NCED, PV, CM, Samples, Fonts, Subs, Storyboards`
- `scan.minMatchScore`：0.72；`scan.ffprobePath`：`ffprobe`；`scan.probeTimeoutSecs`：90；`scan.refreshHours`：6
- `tmdb.language`：`zh-CN`；`tmdb.region`：`CN`；`tmdb.proxy`：关闭，默认 `http://127.0.0.1:7890`
- `naming`：见 `06-naming-tokens.md` 第 3 节
