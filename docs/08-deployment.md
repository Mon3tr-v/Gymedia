# 部署与运行

## 数据目录与 STRM / Emby 反代端口

- 后端挂载 `./data:/data`（本地数据目录，设置项默认 `/data`），生成的 `.strm`、同步的字幕等位于 `./data/strm/<源目录名>/...`。
- 本地字体目录：Compose 将宿主机 `${FONT_DIR:-./fonts}` 只读映射到容器 `/fonts`（默认 `./fonts`；字体目录内的 `.ttf/.otf/.ttc/.otc/.woff/.woff2` 递归扫描），对应设置项「STRM 与播放 → 数据与访问 → 本地字体目录」（默认 `/fonts`，可修改为容器内其他路径或留空；也兼容 `<数据目录>/fonts`）。用于 ASS 字幕内嵌字体，首次使用时不会复制进 `strm`，只读取本地字体与云盘缓存。
- 给 Emby 挂载同一个宿主机 `./data`（建议也挂载为 `/data`，与默认路径映射一致；不同路径时在「设置 → STRM 与播放 → Emby 数据目录」填写 Emby 内路径）。
- 内置 Emby 反代监听后端容器 `8099`，Compose 映射宿主机 `${EMBY_PROXY_PORT:-8099}:8099`；客户端连接该端口（或用 Nginx 以 HTTPS 反代到它）即可触发 302。反代对 Emby API/Web 请求只做透传，登录鉴权由 Emby 自身负责；直链 302/中继只校验调用方请求自带的 Emby Token（不再用服务端 `Emby API Key` 为无 Token 请求查条目），该设置字段仅旧版兼容保留、可留空；请按需用防火墙/HTTPS 限制 8099 暴露范围。
- 前端 Nginx 已把 `/playgy/` 反代到后端公开播放网关；`baseUrl` 填 Emby 与播放器都能访问的地址（如 `http://<主机>:3000` 或 HTTPS 域名）。
- 可选环境变量：`EMBY_PROXY_PORT`（宿主机反代端口，默认 8099）；`GUANGYA_MIN_INTERVAL_MS`（光鸭 API 全局最小请求间隔毫秒，默认 `60` ≈ 16.7 req/s，并发扫描/重匹配/删除共享同一全局限速器，范围上限 5000，`0` 表示关闭）。

## 1. Docker Compose（推荐）

前置：Docker Engine 24+ 与 Docker Compose v2（或更新的 `docker compose`）。

```bash
cd gymedia
cp .env.example .env
# 生成两个不同的随机密钥（各执行一次），分别填入 .env 的 APP_SECRET / JWT_SECRET
openssl rand -hex 32
openssl rand -hex 32
# 按需修改 APP_PORT 后启动
docker compose up -d --build
```

启动后访问 `http://<服务器IP>:<APP_PORT>`（默认 `3000`）。

服务组成：

| 服务 | 镜像/构建 | 说明 |
|---|---|---|
| `db` | `postgres:18-alpine` | 数据卷 `pgdata` 挂载到 `/var/lib/postgresql` |
| `redis` | `redis:8-alpine` | AOF 持久化，数据卷 `redisdata` |
| `app` | 根目录 `Dockerfile`（唯一自建镜像，多阶段：node:22-alpine 构建前端 → rust:1-bookworm 构建后端 → alpine:3.20 提取 ffprobe → debian:bookworm-slim 运行） | 单容器内同时运行 nginx-light（80：前端静态 + `/api`、`/playgy` 反代到 `127.0.0.1:8080`，SSE 关闭缓冲）与 Rust 后端（8080 仅容器内监听，另监听 8099 作为 Emby 反代）；启动时自动执行 `backend/migrations`；release 构建启用 `lto = "thin"`、`strip = true`；ffprobe 仅复制 Alpine ffmpeg 的依赖闭包（约 108MB，通过 musl 加载器调用），不安装完整 ffmpeg；`docker/entrypoint.sh` 守护两个进程，任一退出容器即退出；apt/apk 默认使用 `mirrors.aliyun.com`（可用 `--build-arg APT_MIRROR=deb.debian.org` / `--build-arg APK_MIRROR=dl-cdn.alpinelinux.org` 改回官方源） |

对外端口：`APP_PORT`（默认 3000）→ 容器 `80`（前端页面、`/api`、`/playgy` 播放网关）；`EMBY_PROXY_PORT`（默认 8099）→ 容器 `8099`（Emby 反代，客户端连接此端口实现 302）。

从旧的双镜像（`gymedia-backend` + `gymedia-frontend`）升级：先执行 `docker compose down --remove-orphans` 移除旧容器，再 `docker compose up -d --build`（否则旧容器会占用 3000 / 8099 端口）。

环境变量（`.env`）：

| 变量 | 必填 | 说明 |
|---|---|---|
| `APP_SECRET` | 是 | 用于派生配置加密密钥（HKDF-SHA256，`enc:v2:` 密文），同时保留 `SHA-256(APP_SECRET)` 旧密钥用于兼容解密 `enc:v1:`；未单独设置 `PLAYGY_SECRET` 时也用于域分离派生 `/playgy` 播放签名密钥。用于加密数据库中的光鸭 token、TMDB Key、代理密码、Emby API Key。**更换后已保存的密文将无法解密**，且未设置 `PLAYGY_SECRET` 时旧 `/playgy` 播放签名也会失效（需重新同步 STRM） |
| `JWT_SECRET` | 是 | 管理员 JWT 签名密钥；**只更换它只会使现有管理员登录失效**，不影响已加密配置数据 |
| `PLAYGY_SECRET` | 否 | `/playgy` 播放签名专用密钥（≥32 字节随机串、不可与 `APP_SECRET` 相同）；留空时由 `APP_SECRET` 域分离派生。轮换它会使全部旧 `.strm` 播放 URL 立即失效（需重新同步 STRM 并刷新 Emby 媒体库），**不影响已加密配置与光鸭登录** |
| `PLAYGY_URL_TTL_SECS` | 否，默认 `2592000`（30 天） | `/playgy` 签名链接有效期（秒），范围 60 ~ 31622400；到期后旧 `.strm` 链接返回 403，需重新同步 STRM 并刷新 Emby 媒体库 |
| `APP_PORT` | 否，默认 `3000` | 应用对外端口（容器内 nginx 80：前端 + API + /playgy） |
| `FONT_DIR` | 否，默认 `./fonts` | 宿主机本地字体目录，只读映射到容器 `/fonts`（用于 ASS 字幕内嵌字体）；可写绝对路径如 `D:/Fonts` 或 `/mnt/fonts` |
| `GUANGYA_MIN_INTERVAL_MS` | 否，默认 `60` | 光鸭 API 全局最小请求间隔（毫秒）；所有读写接口共用全局限速槽，命中 127/429 时还会全局冷却 1s；调大可进一步降低限流风险，`0` 关闭 |
| `GUANGYA_DOWNLOAD_TIMEOUT_SECS` | 否，默认 `300` | 字幕/字体等有限文件下载的整体超时（秒，范围 30–3600）；视频流中继使用 60s 读空闲超时、不限制活跃流总时长；探测 Range 请求 120s 超时、Emby JSON 响应 60s 超时 |
| `POSTGRES_USER/PASSWORD/DB` | 否，默认 `gymedia` | 数据库凭据 |

`APP_SECRET` / `JWT_SECRET` 强校验（启动时、连接 PostgreSQL / Redis 之前执行，无生产绕过开关，本地开发同样必须显式设置安全值）：

- 缺失、空串或纯空白 -> 拒绝启动；
- UTF-8 字节长度 < 32 -> 拒绝启动（生成方式：`openssl rand -hex 32` 或等效 CSPRNG）；
- 命中已知弱值/占位符（不区分大小写，例如 `.env.example` 历史占位值），或包含 `change-me` / `changeme` / `please-change` / `replace-me` -> 拒绝启动；
- `APP_SECRET` 与 `JWT_SECRET` 相同 -> 拒绝启动（只需更换 `JWT_SECRET`，不会影响已加密数据，但现有管理员登录会失效）。
- `PLAYGY_SECRET` 为可选变量；留空表示使用 `APP_SECRET` 域分离派生，若填写则必须满足同样的 ≥32 字节/非占位值规则且不能与 `APP_SECRET` 相同。

错误信息会列出变量名、原因与生成示例，绝不打印密钥原文。

## 2. 首次使用流程

1. 打开页面 → 进入「初始化」，创建管理员用户名（≥2 字符）与密码（≥8 字符，首个管理员只能在这里创建；并发初始化由数据库表锁保证只有一个成功）。
2. 「设置 → 云盘账号」：用光鸭云盘 App 扫码登录，或使用手机号 + 短信验证码登录。
3. 「设置 → 目录配置」：选择云盘根目录 → 点击「在根目录生成默认标准目录」（自动创建 `inbox/staging/incomplete/failed/library` 并写入配置）；也可逐个自选目录。
4. 「设置 → TMDB 与代理」：填写 TMDB API Key（v3 Key 或 v4 读访问令牌），如在国内环境请启用代理（http/https/socks5，可选用户名密码），点击「保存并测试连接」。
5. 「设置 → 命名模板 / 扫描规则」：按需调整，命名模板页带实时预览与 token 校验。
6. 把待整理的文件上传到光鸭云盘的 `inbox` 目录，在「扫描 Inbox」页点击「开始扫描」。
7. 扫描完成后：
   - `staging`（中转站）：完整且已重命名的作品，人工确认后移入 `library`；
   - `incomplete`（不完整）：查看缺失项，可忽略缺失影片/单集/整季；
   - `failed`（失败文件）：重试或手动指定 TMDB ID。

## 3. 本地开发

依赖：Rust 1.85+、Node.js 20+、PostgreSQL 18、Redis 8、ffprobe（ffmpeg）。

#### Linux / macOS / Git Bash

```bash
# 1) 启动 Postgres 与 Redis（示例：本机 5432 / 6379）
# 2) 后端
cd backend
export APP_SECRET="$(openssl rand -hex 32)"
export JWT_SECRET="$(openssl rand -hex 32)"
export DATABASE_URL="postgres://gymedia:gymedia@127.0.0.1:5432/gymedia"
export REDIS_URL="redis://127.0.0.1:6379"
cargo run
# 3) 前端（Vite 开发服务器代理 /api 到 127.0.0.1:8080）
cd ../frontend
npm install
npm run dev
```

#### Windows PowerShell

```powershell
# 1) 启动 Postgres 与 Redis（示例：本机 5432 / 6379）
# 2) 后端
cd backend
function New-RandomHex([int]$Bytes = 32) {
    $buf = [byte[]]::new($Bytes)
    $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    $rng.GetBytes($buf)
    ($buf | ForEach-Object { $_.ToString('x2') }) -join ''
}
$env:APP_SECRET = New-RandomHex
$env:JWT_SECRET = New-RandomHex
$env:DATABASE_URL = "postgres://gymedia:gymedia@127.0.0.1:5432/gymedia"
$env:REDIS_URL = "redis://127.0.0.1:6379"
cargo run
# 3) 前端（Vite 开发服务器代理 /api 到 127.0.0.1:8080）
cd ..\frontend
npm install
npm run dev
```

#### Windows cmd

```bat
:: 1) 启动 Postgres 与 Redis（示例：本机 5432 / 6379）
:: 2) 后端（需可用 openssl；Git Bash / WSL 自带，.bat 脚本中 %s 需写成 %%s）
cd backend
for /f "delims=" %s in ('openssl rand -hex 32') do set APP_SECRET=%s
for /f "delims=" %s in ('openssl rand -hex 32') do set JWT_SECRET=%s
set DATABASE_URL=postgres://gymedia:gymedia@127.0.0.1:5432/gymedia
set REDIS_URL=redis://127.0.0.1:6379
cargo run
:: 3) 前端（Vite 开发服务器代理 /api 到 127.0.0.1:8080）
cd ..\frontend
npm install
npm run dev
```

测试与检查：

```bash
cd backend && cargo test            # 126 个单元测试：配置强校验/加密与迁移/解析/字幕语言/命名模板/fastlink 展开/清理保护等
cd backend && cargo check           # 0 warning
cd frontend && npm run build        # tsc --noEmit && vite build
```

GitHub Actions（`.github/workflows/docker.yml`）的 `test` job 会在推送/PR 时先运行 `cargo test`、`cargo check`、`npm ci && npm run build`，通过后才进行多架构镜像构建。

## 4. 运维注意

- **探测方式（Range）**：ffprobe 通过后端内置的 `/internal/probe/{fileId}` 代理读取光鸭签名链接，代理透传 HTTP `Range`，只取头部/尾部元数据（mp4 `moov`、mkv `cues` 等），**不会下载完整视频**、不占用本地磁盘；代理只监听容器内部 8080 端口（不在 `/api` 路径下，nginx 不反代）并校验进程随机 token，重启后 token 自动更换。
- **光鸭接口风控**：所有云盘接口均为逆向的 C 端接口，若光鸭改版可能失效；`device_id` 请勿随意更换（存于数据库）。
- **备份**：备份 `pgdata` 卷（或 `pg_dump`）与 `.env` 中的 `APP_SECRET`（两者缺一不可恢复加密配置）。
- **升级**：`docker compose up -d --build`；数据库迁移由后端启动时自动执行。升级前请同时备份 `pgdata` 与 `.env`。首次升级启动时（`sqlx` 迁移之后、光鸭管理器/监听启动之前）会自动扫描 `settings` 表，把 `tmdb` / `strm` / `guangya_session` 中的 `enc:v1:` 密文用旧密钥解密、以新派生密钥重新加密为 `enc:v2:` 并按行事务写回；已是 `enc:v2:` 或明文则跳过，无法解密的条目保持原样并记录不含密钥值的错误日志。**回滚旧镜像将无法读取 `enc:v2:` 密文**，如需回滚请恢复升级前的 `pgdata` 备份。
- **从无过期签名版本升级（B3）**：新版 `/playgy` URL 必须带 `exp` 且签名覆盖 `exp`；旧 `.strm`（无 `exp`）与旧播放 URL 会返回 403。升级后需在「STRM 与播放」执行一次「立即同步」重新生成全部 `.strm`，并刷新 Emby 媒体库（或等待实时监控重扫）。`/playgy` 现已启用进程级限速（默认 5 req/s、突发 20，超限 429）。
- **登录与会话安全**：登录失败按用户名限流（15 分钟内连续失败 5 次锁定 5 分钟，返回 429）；管理员注销（`POST /api/auth/logout`）或修改密码（`POST /api/auth/password`）会递增 `admins.token_version`，使所有已签发的旧 JWT 立即失效（升级后首次启动自动执行迁移 `0010_admin_token_version.sql`，已有登录态在未注销/改密前仍有效）。`?token=` 仅用于 `/api/events`（EventSource），其它 API 必须带 `Authorization` 头；后端不启用 CORS，请保持同源部署（通过 nginx / 反向代理反代 `/api`）。
- **Nginx 安全与缓存**：`docker/nginx.conf` 访问日志仅记录 `$uri`、不记录 query string（避免 `/api/events?token=<JWT>` 泄露到日志）；添加 CSP、X-Content-Type-Options、X-Frame-Options、Referrer-Policy、Permissions-Policy、HSTS 响应头；启用 gzip；带哈希的 `/assets/` 长缓存、`index.html` 不缓存；`/api/events` 单独关闭缓冲，`/api/miaochuan/parse|import` 关闭 `proxy_request_buffering` 以流式转发大文件上传。前端令牌仍保存在浏览器 `localStorage`（由 CSP 降低 XSS 风险）。
- **Emby 反代暴露面**：8099 为面向 Emby 客户端的独立反代端口，登录鉴权仍由 Emby 负责，Compose 默认映射到 `0.0.0.0`；如只在本机/内网使用，请通过防火墙限制或自行调整端口绑定（例如 `127.0.0.1:${EMBY_PROXY_PORT:-8099}:8099`），公网访问建议前置 HTTPS 反向代理并限制来源。
- **更换密钥影响**：更换 `APP_SECRET` 会使已保存的 `enc:v1:` / `enc:v2:` 密文无法解密，需重新填写 TMDB Key、代理密码、Emby API Key 并重新登录光鸭（未单独设置 `PLAYGY_SECRET` 时旧 `/playgy` 签名 URL 也会失效，需重新同步 STRM）；**只更换 `JWT_SECRET` 只会使现有管理员登录失效**，不会影响已加密配置数据；**只更换 `PLAYGY_SECRET` 只使旧 `/playgy` 播放 URL 失效**（重新同步 STRM + 刷新 Emby 媒体库即可），不影响已加密配置与登录态。
- **健康检查**：`GET /api/health` 返回 `{status:"ok", db:true, redis:true}`。
- **版本确认**：`GET /api/version` 返回当前镜像内嵌的 `gitSha`/`buildTime`（Docker 构建参数 `GIT_SHA`/`BUILD_TIME`，GitHub Actions 自动注入 `github.sha` 与 UTC 构建时间）以及启动时间、运行平台；前端侧边栏底部「版本 v0.1.0 · 提交缩写」徽标点击可查看完整信息。若接口返回 404 或徽标显示「旧镜像（无版本接口）」，说明容器仍在运行未包含版本接口的旧镜像，需重新 `docker load` 并重建容器。
- **打不开页面时**：compose 已将前端端口显式绑定到 IPv4（`0.0.0.0:${APP_PORT}:80`），在部分 Windows/Docker Desktop 环境下可避免 `localhost` 解析到 `::1` 卡住；若仍无法访问，请直接用 `http://127.0.0.1:<APP_PORT>`，并检查 `docker compose ps` 与 `docker compose logs frontend backend`。
- **镜像构建耗时**：首次构建 Rust release 依赖约需数分钟到十几分钟（取决于机器），后续改业务代码只重编应用层；前端镜像构建很快。构建/拉取基础镜像若受网络限制，可配置 Docker 镜像加速器或 `APT_MIRROR` 构建参数。手动 `docker build` 时可用 `--build-arg GIT_SHA=$(git rev-parse HEAD) --build-arg BUILD_TIME=$(date -u +%Y-%m-%dT%H:%M:%SZ)` 注入版本信息。
