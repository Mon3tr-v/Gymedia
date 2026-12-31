# API 文档

- 所有响应为 JSON（除 SSE 与图片代理）；JSON 字段统一 camelCase。
- 错误格式：`{ "error": { "code": "bad_request|unauthorized|not_found|conflict|too_many_requests|upstream_error|internal_error", "message": "..." } }` + 对应 HTTP 状态码。
- 除「公开接口」外均需 `Authorization: Bearer <JWT>`；`?token=<JWT>` 仅允许用于 `GET /api/events`（EventSource 无法设置请求头）。
- 仅支持同源访问（nginx / Vite 开发代理反代 `/api`）；后端不启用 CORS。

## 1. 公开接口

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/health` | `{status, db, redis, time}` |
| GET | `/api/version` | 版本/构建信息 `{name, version, gitSha, gitShaShort, buildTime, startedAt, uptimeSeconds, arch, os}`；`gitSha`/`buildTime` 由镜像构建参数注入，本地开发为 `unknown`；前端侧边栏版本徽标与弹窗使用它确认镜像是否已更新 |
| GET | `/api/auth/status` | `{needsSetup, authenticated}`（根据请求头 token 及 `admins.token_version` 判断） |
| POST | `/api/auth/setup` | body `{username, password}`；仅当无管理员时可用，并发安全（表锁事务）；用户名 ≥2 字符、密码 ≥8 字符；返回 `{token, user}` |
| POST | `/api/auth/login` | body `{username, password}`；返回 `{token, user}`；同一用户名 15 分钟内连续失败 5 次后锁定 5 分钟，锁定期间返回 429 `too_many_requests` |
| GET | `/api/public/image?size=w342&path=/xxx.jpg` | TMDB 图片代理（走已配置的 TMDB 代理），`size ∈ w92,w154,w185,w300,w342,w500,w780,original`；响应大小上限 10MB，客户端配置缓存 30 秒 |

## 2. 账号

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/auth/me` | 当前管理员 `{id, username}` |
| POST | `/api/auth/logout` | 注销：递增当前管理员 `token_version`，使所有已签发 token（含其它设备）立即失效；返回 `{ok:true}` |
| POST | `/api/auth/password` | body `{currentPassword, newPassword}`；校验当前密码，新密码 ≥8 字符；更新密码并递增 `token_version`（旧 token 失效），返回 `{ok:true, token, user}`（新 token） |

## 3. 设置与命名

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/settings` | `{directories, naming, scan, classification, strm, tmdb: {hasApiKey, apiKeyMasked, language, region, proxy:{enabled, scheme, host, port, username, hasPassword, password:""}}, guangya}`；`strm` 为视图：`{dataDir, strmRoot, baseUrl, sources, syncSubtitles: true, syncFonts, syncAudio, syncExtras, embedAssFonts, localFontDir, autoSyncLibrary, embyUrl, embyDataDir, hasEmbyApiKey, embyApiKeyMasked, embyProxyPort}` |
| GET | `/api/settings/defaults` | 内置默认设置 `{naming, scan}`（供设置页「恢复默认」使用，前后端单一来源） |
| PUT | `/api/settings/directories` | body 为 `Directories`；返回 `{directories}` |
| PUT | `/api/settings/tmdb` | body `{apiKey?, language?, region?, proxy?:{enabled, scheme, host, port, username, password?}}`；`apiKey`/`password` 为空保持原值；返回 `{tmdb}` |
| POST | `/api/settings/tmdb/test` | 用当前配置请求 TMDB `/configuration`；返回 `{ok, message}` |
| PUT | `/api/settings/scan` | body 为 `ScanSettings`（数值会 clamp）；返回 `{scan}` |
| PUT | `/api/settings/naming` | body 为 `NamingSettings`；任一模板校验失败返回 400 及详细原因；返回 `{naming}` |
| PUT | `/api/settings/classification` | body 为 `ClassificationSettings`（`{movie:[CategoryRule], tv:[CategoryRule]}`，有序，数组为空表示该类目不启用分类）。校验并规范化后保存：分类名非空/不重复/不含非法路径字符；`genreIds` 为逗号分隔数字（`-值` 表示排除）；`originalLanguage` 2–3 位字母转小写；`productionCountries`/`originCountry` 2–3 位字母转大写；`keywords` 小写去重。返回规范化后的 `{classification}` |
| POST | `/api/settings/classification/reset` | 恢复内置默认分类规则（电影 7 条、剧集 12 条）并保存；返回 `{classification}` |
| PUT | `/api/settings/strm` | body `{dataDir, baseUrl, sources:[{id,name,path}], syncFonts, syncAudio, syncExtras, embedAssFonts?, localFontDir?, autoSyncLibrary?, embyUrl, embyDataDir, embyApiKey?}`；`dataDir/embyDataDir` 需为绝对路径，`baseUrl/embyUrl` 需 http(s)，源目录名唯一且不含非法路径字符，字幕同步固定开启；`embedAssFonts` / `localFontDir` / `autoSyncLibrary` 缺省保持原值（分别默认 `false` / `/fonts` / `true`）；`localFontDir` 可留空表示不启用，非空需为 Unix `/...` 或 Windows 盘符绝对路径、不含 `..` 且不能为根目录；`embyApiKey` 为空/缺省保持原值（旧版兼容字段，可留空；Emby 反代直链校验已改用客户端请求自带的 Emby Token，不再使用此 Key）；返回 `{strm: 视图}` |
| POST | `/api/strm/sync` | 启动后台**全量** STRM 同步（手动/修复/清理场景使用；会先校验配置：已配置源目录时 `baseUrl` 不能为空，否则 400）；返回 `{started: bool}`（已有全量或入库后按作品增量同步进行中时 `started:false`） |
| GET | `/api/strm/status` | `{running, last}`；`running` 包含全量同步与排队/处理中的入库按作品增量同步；`last` 为最近一次同步结果 `{ok, finishedAt, message, workId?, stats:{sources,videos,subtitles,fonts,audio,extras,written,skipped,removed,embeddedSubtitles,embeddedFonts,errorCount,errors[]}}` |
| GET/HEAD | `/playgy/{file_id}/{size}/{filename}?exp=<unix_ts>&sig=` | **公开接口（非 /api）**：校验 HMAC 签名（覆盖 `file_id\nsize\nexp`）与 `exp` 未过期，并通过进程级限速后实时调用光鸭 `get_res_download_url` 返回 `302 Location: <光鸭 CDN 签名直链>`（`Cache-Control: no-store`）；签名错误/缺少或过期 `exp` 403、参数非法 400、触发限速 429（`Retry-After: 1`）、取链失败 502。`.strm` 文件内容即此 URL；KEY 为 `PLAYGY_SECRET`（或由 `APP_SECRET` 域分离派生），默认有效期 30 天（`PLAYGY_URL_TTL_SECS`）；需由 nginx 将 `/playgy/` 反代到后端 |
| POST | `/api/miaochuan/parse` | 请求体为秒传 JSON 原文（`Content-Type: application/json`，上限 512MB，流式落盘解析）；校验并解析返回 `{uploadId, validFiles, skippedFiles, totalFiles, totalBytes, formattedSize, dirCount, usesBase62Etags, gcidFiles, copyEligibleFiles, commonPath, declaredFiles, declaredSize, skippedSamples[]}`（不改动云盘）。`uploadId` 对应暂存的临时文件（TTL 15 分钟，最多 4 个，后台每分钟定时清理并在下次上传时惰性清理），后续 import 可直接复用避免重复上传。支持 MD5/Base62 etag 与传统 JSON，也支持原生光鸭格式（gcid + fileId + parentId + sourceGuangya），以及光鸭 fastlink 分享包装（`format:"guangya-fastlink"` + `link:"GYFLCPV2$d<base64url(raw deflate)>"`，自动解压出文件名行与标准 `files` JSON，解压上限 1GB） |
| POST | `/api/miaochuan/import?targetDirId=&targetDirName=&targetDirPath=&sample=&sampleCount=&uploadId=` | 请求体为秒传 JSON 原文（上限 512MB，同样支持 fastlink 包装自动解压）；传入 `uploadId` 时可不带请求体，直接复用 parse 暂存的上传文件（过期返回 400，需重新上传）；创建导入任务并**立即返回 `{job}`**（同一时刻只允许一个任务，否则 409）。完整导入的流式解析与分批入库在独立后台任务中执行（进度写入 `totalFiles/processed/message`，解析阶段也占运行槽可取消），客户端刷新/断开不会中断任务；解析完成后再继续秒传/复制处理。原生光鸭可复制条目先走 `copy_file` 云端直连复制（≤200 源 ID/批、12 并发、`get_task_status` 轮询，失败回退秒传）；`sample=true` 时蓄水池均匀抽样 N 个（默认 20，最大 200）写入 `秒传试跑-<任务ID>` 子目录；完整导入按 path 创建子目录，跳过重复/非法条目并记入失败明细 |
| POST | `/api/miaochuan/export` | body `{dirId, dirName, dirPath}`；创建反向提取 JSON 后台任务，递归列举目录（直接使用列表返回的 gcid/fileId/parentId，缺失 gcid 才回退详情接口），输出**原生光鸭格式 JSON**（`sourceTag:"guangya"`、条目含 `gcid/fileId/parentId/sourceGuangya`、path 带前导 `/` 与所选目录名前缀）到 `<dataDir>/exports/miaochuan-export-<jobId>.json`；返回 `{job}` |
| GET | `/api/miaochuan/jobs` | 最近 50 个任务：`{jobs:[JobRow], activeJobId}` |
| GET | `/api/miaochuan/jobs/{id}` | 任务详情：`{job, activeJobId}` |
| DELETE | `/api/miaochuan/jobs/{id}` | 删除任务记录（运行中返回 409；不删除云盘文件） |
| GET | `/api/miaochuan/jobs/{id}/items?status=&page=&pageSize=` | 任务明细分页（`page` 从 1 开始，默认 1；`status=problem` 返回除 pending/ok 外的问题项；`all` 或不传为全部；最大 pageSize 200） |
| POST | `/api/miaochuan/jobs/{id}/pause` | 请求暂停导入任务（当前文件处理完后置为 paused，可继续） |
| POST | `/api/miaochuan/jobs/{id}/resume` | 继续 paused/canceled/failed 的导入任务（仅处理剩余 pending 条目） |
| POST | `/api/miaochuan/jobs/{id}/cancel` | 取消任务（导入剩余项保留；导出立即终止） |
| POST | `/api/miaochuan/jobs/{id}/cleanup-sample` | 删除抽样试跑任务在云盘上的 `秒传试跑-<任务ID>` 目录（仅试跑任务、非运行中） |
| GET | `/api/miaochuan/jobs/{id}/export` | 下载导出完成的秒传 JSON（`Content-Disposition: attachment; filename*=UTF-8''...`） |
| GET | `/api/naming/tokens` | `{tokens:[{name, example, description, scopes}], defaults}`；`example` 为该 token 的简短示例值（如 `resolution` → `2160p`），`defaults` 为后端默认 `NamingSettings`（前端「恢复默认」直接使用，避免前后端双份硬编码） |
| POST | `/api/naming/preview` | body `{naming?}`（缺省用已保存配置）；返回 `{results:{movieFolder:{ok,value|error}, ...}, sample}` |

## 4. 光鸭云盘

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/guangya/status` | `{loggedIn, expiresAt, loggedInAt, user, nickname, deviceId}` |
| POST | `/api/guangya/login/sms/start` | body `{phone}`（含国际区号）；执行 captcha init + 发送验证码；返回 `{verificationId, captchaToken}` |
| POST | `/api/guangya/login/sms/complete` | body `{phone, code, verificationId, captchaToken}`；verify + signin 并保存会话；返回会话视图 |
| POST | `/api/guangya/login/qr/start` | 获取设备码；返回 `{deviceCode, userCode, verificationUri, verificationUriComplete, interval, expiresIn}` |
| POST | `/api/guangya/login/qr/poll` | body `{deviceCode}`；返回 `{status: pending|success|expired|denied|error, message?}`，成功时附 `session` |
| POST | `/api/guangya/logout` | 清除会话 |
| GET | `/api/guangya/assets` | `{totalSpaceSize, usedSpaceSize}` |

## 5. 云盘目录（目录选择器）

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/cloud/dirs?parentId=` | 列出子目录 `{parentId, dirs:[{id,name,parentId}]}`；`parentId` 为空表示云盘根（所有 query/body 参数统一 camelCase） |
| POST | `/api/cloud/mkdir` | body `{parentId, name}` → `{id, name, parentId}` |
| POST | `/api/cloud/default-dirs` | body `{root:{id,name,path}}`；在 root 下查找/创建 `inbox/staging/incomplete/failed/library` 并保存为目录配置；返回 `{directories}` |

## 6. 仪表盘、扫描、失败文件、提醒

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/dashboard` | `{stats:{staged,incomplete,library,failed,needsAttention}, alertsUnread, alerts[≤6], logs[≤14], activeTask, lastTask, storage, guangya}`；`storage` 来自光鸭容量接口，进程内缓存 60 秒（登录/会话变化时失效） |
| GET | `/api/counts` | 轻量计数 `{stats:{staged,incomplete,library,failed}}`，供侧边栏徽标刷新（避免每次 SSE 事件都拉取完整 dashboard） |
| POST | `/api/scan/start` | 启动扫描（已有 running 时 409）；返回 `{task}` |
| GET | `/api/tasks?limit=15` | `{tasks:[TaskRow]}` |
| GET | `/api/tasks/{id}` | `{task}` |
| GET | `/api/jobs?active=&limit=30` | 通用后台操作任务列表（新→旧，内存保留最近 40 条；若 40 条全部仍在运行，新建任务返回 409）；`active=true` 仅返回运行中任务，`limit` 默认 30、上限 100；返回 `{jobs:[Job]}`，`Job = {id, kind, title, status, total, processed, succeeded, failed, current, message, createdAt, startedAt, finishedAt, result, meta}`，`status` 为 `running/success/failed/partial`，`kind` 取值 `confirm_work / confirm_works / delete_work / refresh_works / retry_media / rematch_media / delete_media / retry_all_failed / ignore_item / ignore_season` |
| GET | `/api/jobs/{id}` | 查询单个后台任务 `{job}`；不存在 404 |
| GET | `/api/media?status=failed&page=1&pageSize=20` | `status` 默认 `failed`，可传 `all`；返回 `{items:[MediaFile], total, page, pageSize}` |
| GET | `/api/tmdb/search?type=movie\|tv&query=关键词&year=` | 受保护的 TMDB 关键词搜索（供重匹配弹窗使用，走已配置的 TMDB Key 与代理）；`type` 默认 `movie`，`year` 可选；返回 `{results:[Candidate]}`，按「标题相似度 + 年份」排序（≤8 条），`Candidate = {tmdbType, tmdbId, title, originalTitle, year, overview, posterPath, score}`；评分除主标题与原名外，最高分低于 0.9 时还会补查 TMDB 别名（alternative_titles）与多语言译名（translations）重新打分；空关键词返回 400 |
| POST | `/api/media/{id}/rematch` | body `{tmdbType:"movie"\|"tv", tmdbId, season?, episode?}`；手动强制重匹配：**对失败文件与已归位文件（incomplete/staged/library）都可用**。接口立即校验基础参数（类型/ID，非法 400）并创建后台任务返回 `{job}`（同一文件已有运行中的重匹配任务时复用该任务）；所有单条重匹配/重试/全部重试共享服务端全局串行闸门，同一时刻只执行一个任务，其余排队（任务消息显示「排队中」）。后台流程：校验 TMDB 实体可获取 → 解除与旧作品的关联（旧作品无剩余文件时删除，空目录随后清理）并清空旧伴随文件记录 → 复用已保存的真实探测结果与原始文件名解析结果重新命名、移动、重新判定完整度 → 沿旧父目录向上局部清理空目录。任务 `result` 含 `{mediaId, status, name, renamedName, error}`；若新匹配仍失败（`status=failed`），任务状态为 `failed`，文件位于 failed 目录 |
| POST | `/api/media/{id}/retry` | 重试**失败**文件（仅 `status=failed`，否则 400）：立即创建后台任务返回 `{job}`（同一文件已有运行中的重试任务时复用）；保留之前的强制匹配选择（如 `forced=true` 则沿用上次 TMDB 类型/ID/季集），否则重新解析与搜索；完成后沿旧父目录向上局部清理空目录，`result` 含 `mediaId/status/name/renamedName/error` |
| DELETE | `/api/media/{id}?deleteFiles=true\|false` | 删除**失败项**记录：仅 `status=failed` 否则立即 400；立即创建后台任务返回 `{job}`。后台清理该媒体文件记录与伴随文件记录；`deleteFiles=true` 时先逐个删除云盘上的失败文件及关联伴随文件（云端已不存在视为成功，其他失败中止且不删记录），`result` 为 `{ok, mediaId, deleteFiles, cloudTargets}` |
| POST | `/api/media/retry-failed` | 启动失败项「全部重试」后台任务：按当前 `status=failed` 快照逐个重试（保留强制匹配选择，否则重新解析并搜索 TMDB）；同一时刻只允许一个任务（运行中再次调用返回已有 `{job}`），没有失败项返回 400；立即返回 `{job}`，完成后清理空目录 |
| GET | `/api/alerts?unreadOnly=false` | `{alerts, unread}` |
| POST | `/api/alerts/{id}/read` | 标记已读 |
| POST | `/api/alerts/read-all` | 全部已读 |

## 7. 作品（中转站 / 不完整 / 媒体库）

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/works?status=staged&kind=&q=&page=1&pageSize=50` | 分页列表（`page` 默认 1，`pageSize` 默认 60、范围 1–200），返回 `{items, total, page, pageSize}`；每项为作品字段 + `stats` + `missingPreview`；`status` 缺省或 `all` 表示不过滤；当前页条目通过单次批量查询加载（无 N+1） |
| GET | `/api/works/{id}` | 作品详情：作品字段（含 `category` 分类目录名）+ `stats` + `items[]` + `files[]`（关联媒体文件：`originalName` 原始文件名、`renamedName`/`name` 当前文件名、`tmdbType/tmdbId/seasonNumber/episodeNumber`、大小等，用于展示与重匹配） |
| DELETE | `/api/works/{id}?deleteFiles=true\|false` | 删除作品记录（后台任务，立即返回 `{job}`）：后台删除作品、work_items、媒体文件映射、伴随文件记录（提醒随作品级联删除）；`deleteFiles=true` 时先删除云盘上的作品目录（无目录 ID 时删除各媒体/伴随云文件；云端 143/149 不存在视为已清理，其他错误中止且不删记录），云盘删除成功后以事务 + 最多 3 次重试清理 DB；删除后有目录信息时仅沿旧父目录向上局部清理空目录（无目录信息时仅清理 5 个流转目录内部），并后台触发一次 STRM 同步（清理本地 .strm 及 NFO/图片等元数据）。任务 `result` 为 `{ok, workId, deleteFiles, mediaRecords, cloudTargets, strmSyncStarted}` |
| POST | `/api/works/{id}/confirm` | 中转站确认入库（仅 `staged` 可确认，否则立即 409）；立即创建后台任务返回 `{job}`（同作品已有运行中任务时复用）。后台把作品目录移入媒体库、更新状态，并沿旧父目录向上局部清理空目录；入库成功后若开启 `strm.autoSyncLibrary` 且配置了源目录与外部访问地址，立即把该作品加入按作品增量 STRM 队列（仅读取该作品云盘目录生成 `.strm`/字幕等，不扫描整个源目录）；任务 `result = {workId, title, strmQueued}` |
| POST | `/api/works/confirm` | body `{ids:[]}` 批量确认入库；立即创建后台任务返回 `{job}`（总数为去重后的作品数，逐作品串行执行；同一组作品 ID 的运行中任务按排序后的 ID 集合去重复用）。每个作品移入媒体库并沿旧父目录局部清理空目录；**每个作品入库成功后立即单独加入按作品增量 STRM 队列**（不等整批结束、不做全量扫描），队列由后台 worker 串行处理。完成时 `result = {succeeded:[{id,title}], failed:[{id,title,message}], strmQueued}`，部分失败时任务状态 `partial` |
| POST | `/api/works/{id}/items/{itemId}/ignore` | body `{ignored: bool}`；切换单条目忽略并重算完整度，立即返回后台任务 `{job}`（`meta={workId,itemId,ignored}`）；后台完成状态同步与可能的位置移动 |
| POST | `/api/works/{id}/seasons/{season}/ignore` | body `{ignored: bool}`；批量忽略/取消忽略该季所有**缺失**集，立即返回后台任务 `{job}`（`meta={workId,season,ignored}`） |
| POST | `/api/works/refresh` | 手动触发全部非 library 作品的 TMDB 同步（后台任务，立即返回 `{job}`；全局同键任务复用）；后台逐个检查并更新条目/提醒/位置，完成时 `result = {checked, changed, failed}` |

## 8. SSE

`GET /api/events?token=<JWT>` → `text/event-stream`，每条 `data:` 为：

```json
{ "type": "task|job|work|alert|log|guangya|notify|resync", "payload": { ... }, "ts": 1765880000000 }
```

- `resync`：服务端进程内广播缓冲（容量 4096）在客户端消费过慢发生 `Lagged` 时发出 `{"skipped": n}`；前端在 SSE 断线重连成功后也会收到本地合成的 `{"reconnect": true}`，各页面收到后重新加载当前数据与活动任务；
- `task` 的 payload 同 `TaskRow`；
- `job` 的 payload 同 `Job`（通用后台任务）：创建、每次进度更新与结束时推送；前端右下角悬浮进度与各页面列表刷新据此驱动；
- `work` 的 payload：`{id, kind, title, status, needsAttention, stats}`；
- `alert` 的 payload：`{id, kind, workId, title, message}`；
- `log` 的 payload：`{level, category, message, meta, ts}`；
- `guangya` 的 payload：同 `/api/guangya/status`。
