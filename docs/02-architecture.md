# 系统架构

## 1. 组件图

```text
┌────────────────────────────┐
│ 浏览器（React SPA，玻璃风） │
└─────────────┬──────────────┘
              │ HTTP / SSE (/api/*)
┌─────────────▼──────────────┐
│ nginx（frontend 容器）      │  静态资源 + /api 反代（SSE 关闭 proxy_buffering）
└─────────────┬──────────────┘
              │
┌─────────────▼─────────────────────────────────────────────┐
│ Rust 后端（axum，backend 容器）                             │
│  ├─ api/*        路由、JWT 中间件、SSE                        │
│  ├─ pipeline/*   扫描编排、作品/条目同步、流转、空目录清理        │
│  ├─ media/*      文件名解析、字幕语言规范化、ffprobe、命名模板     │
│  ├─ guangya.rs   光鸭云盘客户端（短信/扫码登录、token 刷新、文件操作）│
│  ├─ tmdb.rs      TMDB 客户端（v3/v4、HTTP/HTTPS/SOCKS5 代理）    │
│  └─ jobs.rs      定时刷新未播内容 → 提醒                        │
└───────┬───────────────┬───────────────┬───────────────┬────┘
        │               │               │               │
   PostgreSQL 18     Redis 8       光鸭云盘 API       TMDB API（经代理）
   （业务数据/设置）  （事件 Pub/Sub）  account/api.*     api.themoviedb.org
                                          │
                                     ffprobe → 本机 /internal/probe/{fileId}（Range 转发到光鸭签名链接，按需读取元数据，不下载完整文件）
```

## 2. 后端模块

| 文件 | 职责 |
|---|---|
| `main.rs` | 读取并强校验环境变量（失败即在连接 DB 前退出）、连接 PostgreSQL 并执行 `sqlx::migrate!`、一次性迁移 `enc:v1:` -> `enc:v2:` 配置密文、初始化 Redis 订阅、光鸭管理器、路由与定时任务 |
| `config.rs` | `DATABASE_URL` / `REDIS_URL` / `APP_SECRET` / `JWT_SECRET` / `PLAYGY_SECRET` / `BIND_ADDR` / `EMBY_PROXY_BIND`；对 `APP_SECRET` / `JWT_SECRET` 强校验（缺失/空白/不足 32 字节/占位弱值/两值相同均拒绝启动），`PLAYGY_SECRET` 可选且填写时同样校验 |
| `state.rs` | `AppState`：pg 连接池、Redis 客户端、配置、用途分离的 `CryptoKeys`（v2 配置密钥 + 旧版 v1 兼容密钥 + 独立 `/playgy` 播放签名密钥）、`/playgy` 限速器、事件总线、`GuangyaManager` |
| `error.rs` | `AppError` → 统一 JSON 错误体 `{ "error": { "code", "message" } }`；`TooManyRequests` 对应 429；数据库/JSON/IO 等内部错误只记录详细日志，客户端返回通用中文消息 |
| `auth.rs` | 首次初始化管理员（事务 + 表锁保证并发安全；Argon2id 哈希；用户名 ≥2 字符、密码 ≥8 字符）、登录校验与防爆破（同一用户名 15 分钟内连续失败 5 次锁定 5 分钟，返回 429）、JWT 签发/校验（claims 含 `ver`，对应 `admins.token_version`，修改密码/注销会递增使旧 token 失效）、鉴权中间件（Header；`?token=` 仅允许 `/api/events`） |
| `crypto.rs` | 用途分离密钥：`HKDF-SHA256(APP_SECRET, salt="gymedia-settings-v2", info="gymedia-settings-enc-v2")` 用于 AES-256-GCM 配置加密（新写入统一 `enc:v2:`）；`SHA-256(APP_SECRET)` 作为旧密钥兼容解密 `enc:v1:`；`HKDF-SHA256(PLAYGY_SECRET 或 APP_SECRET, salt="gymedia-play-signing-v2", info="gymedia-strm-play-v2")` 作为独立 `/playgy` 播放签名密钥；加解密失败返回明确错误而非空串 |
| `bus.rs` | Redis `PUBLISH gymedia:events`（复用单条 multiplexed 发布连接，失败自动重建并降级本地广播）+ 订阅转发到进程内 broadcast（容量 4096，订阅者落后时发出 `resync` 事件）；活动日志写入与推送 |
| `settings.rs` | 设置结构、默认值、读取/脱敏/保存（`settings` 表键值 JSONB） |
| `guangya.rs` | 光鸭云盘客户端（见下） |
| `tmdb.rs` | TMDB 客户端：搜索电影/剧集、详情、合集、季集、图片；按配置构造带代理的 reqwest Client；进程内 30 分钟缓存（满时先清过期再淘汰最旧 10% 条目；保存 TMDB 配置后清空缓存）；图片代理响应上限 10MB（流式累计校验） |
| `media/parser.rs` | 文件名 → 标题、年份、季/集（含范围）、类型提示、压制组 |
| `media/subtitle.rs` | 伴随文件分类（字幕/音轨/字体）与语言后缀规范化 |
| `media/probe.rs` | 解析 ffprobe JSON → 分辨率/编码/HDR/码率/帧率/声道等；`probe_source` 支持本地路径或 HTTP URL（带 `-rw_timeout`）；仅在匹配与去重通过后执行 |
| `api/probe.rs` | 仅容器内访问的 Range 探测代理：`/internal/probe/{fileId}?token=...`，校验进程随机 `probe_token`，把 `Range` 头转发到光鸭签名下载链接并流式回传（206/200 及 Content-Range 等头）；不在 `/api` 下，nginx 不反代，对外不可见 |
| `media/naming.rs` | `{token}` 模板校验、渲染、清理与安全化：目录名与文件名统一替换 `\ / : * ? " < > |` 为空格并剔除控制字符、去除首尾 `.`/悬挂分隔符（目录名最长 120 字符，文件名主体最长 180 字符） |
| `pipeline/mover.rs` | 云盘目录查找/确保存在（可选扫描内缓存 `DirCache`）、文件夹移动合并、空目录单次 DFS 清理（保护 root 与 5 个流转目录） |
| `pipeline/works.rs` | 作品元数据 upsert、条目同步、完整度计算、流转状态同步、确认入库、忽略、提醒 |
| `pipeline/mod.rs` | 扫描任务生命周期、inbox 递归发现、单文件处理（探测→解析→匹配→落盘）、失败处理、手动重匹配；扫描进度写库/SSE 事件按 300ms 节流（结束/错误路径始终写入最终状态） |
| `jobs.rs` | 启动时把残留 running 任务标记失败，并把残留 `pending/probing` 的 `media_files` 回滚条目引用后标记为 `failed/error`（失败页可重试/重新匹配，清理零文件空作品）；按 `refreshHours` 定时刷新未播内容 |
| `ops.rs` | 通用后台操作管理（`OperationManager` + `JobView`）：内存保留最近 40 条任务，支持同键运行中去重、进度/阶段更新、结束汇总；若 40 条全部仍在运行则拒绝新建（409）；每次变更经 SSE `job` 事件推送，供前端右下角悬浮进度展示 |
| `api/*` | 路由与处理器（详见 `04-api.md`） |

## 3. 光鸭云盘客户端（Rust 重写自 guangyaclient / OpenList 驱动）

- 账号域：`https://account.guangyapan.com`；业务域：`https://api.guangyapan.com`。
- 请求头：
  - 账号接口带 `x-client-id: aMe-8VSlkrbQXpUR`、`x-device-id`、`x-device-sign: wdi10.<device_id><随机>` 等；
  - 业务接口带 `Authorization: Bearer <access_token>`、`did: <device_id>`、`dt: 4`、随机 `traceparent`。
- 设备 ID：首次启动生成 32 位十六进制随机串，存入 `settings.device_id`，重启保持不变。
- 登录：
  - 短信两段式：`/v1/shield/captcha/init` → `/v1/auth/verification`（返回 `verification_id`）→ `/v1/auth/verification/verify` → `/v1/auth/signin`；
  - 扫码：`/v1/auth/device/code`（返回 `device_code` / `user_code` / `verification_uri_complete`）→ 轮询 `/v1/auth/token`（`grant_type=urn:ietf:params:oauth:grant-type:device_code`，`authorization_pending` 表示等待）。
  - 不做手动 token 填写。
- 令牌：`access_token` / `refresh_token` 用 AES-256-GCM 加密存于 `settings.guangya_session`；距过期 < 60s 主动刷新；业务接口 401/403 或业务码 401 时强制刷新并重试一次（互斥锁 + 强制刷新，避免并发重复刷新）。
- 文件操作：分页列目录（`pageSize=100` 循环到取完）、建目录、重命名、移动、删除（移入回收站）、获取签名下载链接、任务状态轮询（status `2` 成功，`-1/3` 失败）。
- 所有移动/删除类调用后等待异步任务结束。

## 4. 事件总线（SSE）

1. 业务代码调用 `bus::publish(state, type, payload)`。
2. 通过 Redis `PUBLISH gymedia:events` 发布信封 `{type, payload, ts}`（复用一条 multiplexed 连接，Redis 不可用时降级为本地广播）。
3. 每个后端实例的订阅协程收到后写入进程内 `broadcast` 通道（容量 4096）。
4. `GET /api/events?token=<JWT>` 以 SSE（`data: <json>`）持续输出，15s keepalive；前端全站共享**单个** `EventSource`（引用计数管理），断线自动退避重连并先校验 `/api/auth/me`（401 触发统一登出），重连成功后补发本地合成的 `resync` 事件；若客户端消费过慢导致 broadcast `Lagged`，服务端发送合成事件 `{"type":"resync","payload":{"skipped":n}}`，前端各页面收到后重新加载当前数据。

事件类型：`task`（扫描任务快照）、`job`（通用后台操作任务进度/完成）、`work`（作品状态变更）、`alert`（新提醒）、`log`（活动日志）、`guangya`（登录态变更）、`resync`（SSE 落后时的状态重同步）。

## 5. 任务模型

- 单实例后端（compose 默认 1 副本）。扫描任务写入 `tasks` 表并 `tokio::spawn` 执行；同一时间只允许一个 `running` 扫描（冲突返回 409）。
- 启动时 `jobs::recover_stale_tasks` 将残留 `running` 任务标记为失败（“服务重启，任务中断”）。
- 每个文件处理独立捕获失败，不中断整次扫描；进度按 300ms 节流写入 `tasks` 并通过 `task` 事件推送，避免大量小文件时产生数据库/SSE 风暴，任务结束与失败路径始终写入最终状态。
- 通用后台操作任务（`ops::OperationManager`，内存态）：确认入库（单/批）、删除作品/失败项、检查更新、单条重试/重匹配、全部重试、忽略条目/整季，接口立即返回 `{job}`，后台 `tokio::spawn` 执行并持续更新进度；前端 `JobsProvider` 通过 SSE `job` 事件 + `/api/jobs?active=true` 恢复 + 2s 轮询兜底，底部右侧悬浮展示进度，列表页按任务事件与乐观更新即时响应。同键运行中任务自动复用（批量确认按去重排序后的作品 ID 集合作为幂等键），避免重复提交；内存最多 40 条任务，若全部运行中则拒绝新建。
- 扫描性能：开始扫描前一次批量查询已存在的 `media_files`（`cloud_file_id = ANY($1)`），进度更新使用 `UPDATE tasks ... RETURNING *` 直接发布任务快照并按 300ms 节流，避免逐文件重复查询与事件风暴；批量检查更新/全部刷新复用同一份设置与 TMDB Client。删除作品/失败项在云盘删除成功后以事务 + 短暂重试清理 DB（跨系统无法真正两阶段提交，仍属尽力而为）。

## 6. 安全设计

| 项 | 方案 |
|---|---|
| 管理员 | 首次访问 `/api/auth/status` 返回 `needsSetup=true`，只能通过 `/api/auth/setup` 创建第一个管理员（事务 + `LOCK TABLE admins IN EXCLUSIVE MODE` 原子检查并插入）；用户名 ≥2 字符、密码 ≥8 字符；之后该接口 409 |
| 登录态 | JWT HS256，7 天有效，claims 含 `ver` 并与 `admins.token_version` 比对；除公开接口外全部经 `require_auth` 中间件。登录失败按用户名计数（15 分钟内连续失败 5 次锁定 5 分钟，返回 429）；`POST /api/auth/logout` 与修改密码 `POST /api/auth/password` 都会递增 `token_version` 使所有旧 token 失效（修改密码返回新 token）。`?token=` 仅允许 `/api/events`（EventSource 无法设置 Header），其它接口必须使用 `Authorization: Bearer` |
| 跨域策略 | 后端不启用 CORS，仅按同源部署设计（nginx / Vite 开发代理反代 `/api`）；跨域站点无法携带凭据调用 API |
| 错误信息 | 内部错误（DB/IO/JSON/anyhow）详细原因仅写服务端日志，响应仅返回通用中文消息；光鸭业务错误码优先按 `(code N)` 结构化解析（127/429 限流、143/149 文件不存在） |
| 敏感配置 | TMDB API Key、代理密码、Emby API Key、光鸭 access/refresh token 在落库前用 `APP_SECRET` 经 HKDF-SHA256 派生的用途分离密钥做 AES-256-GCM 加密（`enc:v2:`）；启动时自动把旧 `enc:v1:` 密文按行事务迁移为 `enc:v2:`，`enc:v1:` 继续用旧 `SHA-256(APP_SECRET)` 密钥兼容解密；解密失败显式报错并记日志（不回退为空串/未配置）；`GET /api/settings` 只返回掩码与 `hasXxx` 标记，留空提交表示保持原值 |
| 图片代理 | `/api/public/image` 为公开接口（`<img>` 无法带 Authorization），严格校验 `path` 仅匹配 `/<文件名>.(jpg\|jpeg\|png\|webp\|svg)`（禁止 `..`）且 `size` 在固定白名单内；响应流式累计上限 10MB；TMDB 客户端配置缓存 30 秒 |
| 云盘操作 | 只移动/重命名/建目录/删除空目录（进入回收站），不永久删除非空内容 |
| 探测代理 | `/internal/probe/{fileId}` 不在 `/api` 下（nginx 只反代 `/api/`，外部不可达），并校验每次启动随机生成的 `probe_token`；只转发已登录光鸭账号的签名下载链接 |
| Emby 反代 | 8099 端口对 Emby API/Web/WS 做透传（登录鉴权由 Emby 自身负责）；WebSocket 限制单消息 4MB / 帧 1MB、空闲 300 秒断开；STRM 直链 302/中继只接受携带调用方自己 Emby Token 且经 Emby 查询到条目的请求（Token 支持 `X-Emby-Token`/`X-MediaBrowser-Token`/`X-Emby-Authorization`/`api_key`），不再用服务端 `embyApiKey` 为无 Token 请求兜底；缓存按 `(itemId, Token 指纹)` 隔离（最多 4096 条，满时先清过期再淘汰最旧）；读取本地 `.strm` 仅限 `<dataDir>/strm/` 内且拒绝 `..` 越界；独立 `/playgy/{...}?exp=&sig=` 由带过期时间的 HMAC + 限速保护 |
| 播放网关 | `/playgy` 签名绑定 `file_id + size + exp`（默认 30 天，可配），缺失/过期/篡改 403；进程级令牌桶限速（默认 5 req/s、突发 20）超限 429；签名密钥来自独立 `PLAYGY_SECRET`（可轮换，不影响配置加密），未设置时由 `APP_SECRET` 域分离派生 |

## 7. 数据流：一次扫描

见 `05-media-pipeline.md`；完整度规则见 `07-completeness.md`。
