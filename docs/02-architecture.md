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
| `main.rs` | 读取环境变量、连接 PostgreSQL 并执行 `sqlx::migrate!`、初始化 Redis 订阅、光鸭管理器、路由与定时任务 |
| `config.rs` | `DATABASE_URL` / `REDIS_URL` / `APP_SECRET` / `JWT_SECRET` / `BIND_ADDR` / `DATA_DIR` |
| `state.rs` | `AppState`：pg 连接池、Redis 客户端、配置、加密密钥、事件总线、`GuangyaManager` |
| `error.rs` | `AppError` → 统一 JSON 错误体 `{ "error": { "code", "message" } }` |
| `auth.rs` | 首次初始化管理员（bcrypt 风格的 Argon2id 哈希）、登录校验、JWT 签发/校验、鉴权中间件（Header 或 `?token=`） |
| `crypto.rs` | 由 `APP_SECRET` 派生 AES-256-GCM 密钥，加密写入数据库的敏感字段（`enc:v1:` 前缀） |
| `bus.rs` | Redis `PUBLISH gymedia:events` + 订阅转发到进程内 broadcast；活动日志写入与推送 |
| `settings.rs` | 设置结构、默认值、读取/脱敏/保存（`settings` 表键值 JSONB） |
| `guangya.rs` | 光鸭云盘客户端（见下） |
| `tmdb.rs` | TMDB 客户端：搜索电影/剧集、详情、合集、季集、图片；按配置构造带代理的 reqwest Client |
| `media/parser.rs` | 文件名 → 标题、年份、季/集（含范围）、类型提示、压制组 |
| `media/subtitle.rs` | 伴随文件分类（字幕/音轨/字体）与语言后缀规范化 |
| `media/probe.rs` | 解析 ffprobe JSON → 分辨率/编码/HDR/码率/帧率/声道等；`probe_source` 支持本地路径或 HTTP URL（带 `-rw_timeout`）；仅在匹配与去重通过后执行 |
| `api/probe.rs` | 仅容器内访问的 Range 探测代理：`/internal/probe/{fileId}?token=...`，校验进程随机 `probe_token`，把 `Range` 头转发到光鸭签名下载链接并流式回传（206/200 及 Content-Range 等头）；不在 `/api` 下，nginx 不反代，对外不可见 |
| `media/naming.rs` | `{token}` 模板校验、渲染、清理与文件名安全化 |
| `pipeline/mover.rs` | 云盘目录查找/确保存在（可选扫描内缓存 `DirCache`）、文件夹移动合并、空目录单次 DFS 清理（保护 root 与 5 个流转目录） |
| `pipeline/works.rs` | 作品元数据 upsert、条目同步、完整度计算、流转状态同步、确认入库、忽略、提醒 |
| `pipeline/mod.rs` | 扫描任务生命周期、inbox 递归发现、单文件处理（探测→解析→匹配→落盘）、失败处理、手动重匹配 |
| `jobs.rs` | 启动时把残留 running 任务标记失败；按 `refreshHours` 定时刷新未播内容 |
| `ops.rs` | 通用后台操作管理（`OperationManager` + `JobView`）：内存保留最近 40 条任务，支持同键运行中去重、进度/阶段更新、结束汇总；每次变更经 SSE `job` 事件推送，供前端右下角悬浮进度展示 |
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
2. 通过 Redis `PUBLISH gymedia:events` 发布信封 `{type, payload, ts}`（Redis 不可用时降级为本地广播）。
3. 每个后端实例的订阅协程收到后写入进程内 `broadcast` 通道。
4. `GET /api/events?token=<JWT>` 以 SSE（`data: <json>`）持续输出，15s keepalive；前端 `EventSource` 3s 自动重连。

事件类型：`task`（扫描任务快照）、`job`（通用后台操作任务进度/完成）、`work`（作品状态变更）、`alert`（新提醒）、`log`（活动日志）、`guangya`（登录态变更）。

## 5. 任务模型

- 单实例后端（compose 默认 1 副本）。扫描任务写入 `tasks` 表并 `tokio::spawn` 执行；同一时间只允许一个 `running` 扫描（冲突返回 409）。
- 启动时 `jobs::recover_stale_tasks` 将残留 `running` 任务标记为失败（“服务重启，任务中断”）。
- 每个文件处理独立捕获失败，不中断整次扫描；进度通过 `task` 事件与数据库实时更新。
- 通用后台操作任务（`ops::OperationManager`，内存态）：确认入库（单/批）、删除作品/失败项、检查更新、单条重试/重匹配、全部重试、忽略条目/整季，接口立即返回 `{job}`，后台 `tokio::spawn` 执行并持续更新进度；前端 `JobsProvider` 通过 SSE `job` 事件 + `/api/jobs?active=true` 恢复 + 2s 轮询兜底，底部右侧悬浮展示进度，列表页按任务事件与乐观更新即时响应。同键运行中任务自动复用，避免重复提交。

## 6. 安全设计

| 项 | 方案 |
|---|---|
| 管理员 | 首次访问 `/api/auth/status` 返回 `needsSetup=true`，只能通过 `/api/auth/setup` 创建第一个管理员；之后该接口 409 |
| 登录态 | JWT HS256，7 天有效；除公开接口外全部经 `require_auth` 中间件；SSE 通过 `?token=` 鉴权 |
| 敏感配置 | TMDB API Key、代理密码、光鸭 access/refresh token 在落库前用 `APP_SECRET` 派生的 AES-256-GCM 密钥加密；`GET /api/settings` 只返回掩码与 `hasXxx` 标记，留空提交表示保持原值 |
| 图片代理 | `/api/public/image` 为公开接口（`<img>` 无法带 Authorization），严格校验 `path` 仅匹配 `/<文件名>.(jpg\|jpeg\|png\|webp\|svg)`（禁止 `..`）且 `size` 在固定白名单内 |
| 云盘操作 | 只移动/重命名/建目录/删除空目录（进入回收站），不永久删除非空内容 |
| 探测代理 | `/internal/probe/{fileId}` 不在 `/api` 下（nginx 只反代 `/api/`，外部不可达），并校验每次启动随机生成的 `probe_token`；只转发已登录光鸭账号的签名下载链接 |

## 7. 数据流：一次扫描

见 `05-media-pipeline.md`；完整度规则见 `07-completeness.md`。
