# 部署与运行

## 数据目录与 STRM / Emby 反代端口

- 后端挂载 `./data:/data`（本地数据目录，设置项默认 `/data`），生成的 `.strm`、同步的字幕等位于 `./data/strm/<源目录名>/...`。
- 本地字体目录：Compose 将宿主机 `${FONT_DIR:-./fonts}` 只读映射到容器 `/fonts`（默认 `./fonts`；字体目录内的 `.ttf/.otf/.ttc/.otc/.woff/.woff2` 递归扫描），对应设置项「STRM 与播放 → 数据与访问 → 本地字体目录」（默认 `/fonts`，可修改为容器内其他路径或留空；也兼容 `<数据目录>/fonts`）。用于 ASS 字幕内嵌字体，首次使用时不会复制进 `strm`，只读取本地字体与云盘缓存。
- 给 Emby 挂载同一个宿主机 `./data`（建议也挂载为 `/data`，与默认路径映射一致；不同路径时在「设置 → STRM 与播放 → Emby 数据目录」填写 Emby 内路径）。
- 内置 Emby 反代监听后端容器 `8099`，Compose 映射宿主机 `${EMBY_PROXY_PORT:-8099}:8099`；客户端连接该端口（或用 Nginx 以 HTTPS 反代到它）即可触发 302。
- 前端 Nginx 已把 `/playgy/` 反代到后端公开播放网关；`baseUrl` 填 Emby 与播放器都能访问的地址（如 `http://<主机>:3000` 或 HTTPS 域名）。
- 可选环境变量：`EMBY_PROXY_PORT`（宿主机反代端口，默认 8099）；`GUANGYA_MIN_INTERVAL_MS`（光鸭 API 全局最小请求间隔毫秒，默认 `60` ≈ 16.7 req/s，并发扫描/重匹配/删除共享同一全局限速器，范围上限 5000，`0` 表示关闭）。

## 1. Docker Compose（推荐）

前置：Docker Engine 24+ 与 Docker Compose v2（或更新的 `docker compose`）。

```bash
cd gymedia
cp .env.example .env
# 编辑 .env：至少把 APP_SECRET / JWT_SECRET 改成随机长串，按需修改 APP_PORT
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
| `APP_SECRET` | 是 | 派生 AES-256-GCM 密钥，用于加密数据库中的光鸭 token、TMDB Key、代理密码；**更换后已保存的密文将无法解密** |
| `JWT_SECRET` | 是 | 管理员 JWT 签名密钥 |
| `APP_PORT` | 否，默认 `3000` | 应用对外端口（容器内 nginx 80：前端 + API + /playgy） |
| `FONT_DIR` | 否，默认 `./fonts` | 宿主机本地字体目录，只读映射到容器 `/fonts`（用于 ASS 字幕内嵌字体）；可写绝对路径如 `D:/Fonts` 或 `/mnt/fonts` |
| `GUANGYA_MIN_INTERVAL_MS` | 否，默认 `60` | 光鸭 API 全局最小请求间隔（毫秒）；所有读写接口共用全局限速槽，命中 127/429 时还会全局冷却 1s；调大可进一步降低限流风险，`0` 关闭 |
| `POSTGRES_USER/PASSWORD/DB` | 否，默认 `gymedia` | 数据库凭据 |

## 2. 首次使用流程

1. 打开页面 → 进入「初始化」，创建管理员用户名与密码（首个管理员只能在这里创建）。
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

```bash
# 1) 启动 Postgres 与 Redis（示例：本机 5432 / 6379）
# 2) 后端
cd backend
set DATABASE_URL=postgres://gymedia:gymedia@127.0.0.1:5432/gymedia   # Windows cmd 示例，bash 用 export
set REDIS_URL=redis://127.0.0.1:6379
set APP_SECRET=dev-secret-change-me
set JWT_SECRET=dev-jwt-change-me
cargo run
# 3) 前端（Vite 开发服务器代理 /api 到 127.0.0.1:8080）
cd ../frontend
npm install
npm run dev
```

测试与检查：

```bash
cd backend && cargo test            # 12 个单元测试：解析/字幕语言/命名模板/ffprobe JSON 解析
cd backend && cargo check
cd frontend && npm run build        # tsc -b && vite build
```

## 4. 运维注意

- **探测方式（Range）**：ffprobe 通过后端内置的 `/internal/probe/{fileId}` 代理读取光鸭签名链接，代理透传 HTTP `Range`，只取头部/尾部元数据（mp4 `moov`、mkv `cues` 等），**不会下载完整视频**、不占用本地磁盘；代理只监听容器内部 8080 端口（不在 `/api` 路径下，nginx 不反代）并校验进程随机 token，重启后 token 自动更换。
- **光鸭接口风控**：所有云盘接口均为逆向的 C 端接口，若光鸭改版可能失效；`device_id` 请勿随意更换（存于数据库）。
- **备份**：备份 `pgdata` 卷（或 `pg_dump`）与 `.env` 中的 `APP_SECRET`（两者缺一不可恢复加密配置）。
- **升级**：`docker compose up -d --build`；数据库迁移由后端启动时自动执行。
- **健康检查**：`GET /api/health` 返回 `{status:"ok", db:true, redis:true}`。
- **版本确认**：`GET /api/version` 返回当前镜像内嵌的 `gitSha`/`buildTime`（Docker 构建参数 `GIT_SHA`/`BUILD_TIME`，GitHub Actions 自动注入 `github.sha` 与 UTC 构建时间）以及启动时间、运行平台；前端侧边栏底部「版本 v0.1.0 · 提交缩写」徽标点击可查看完整信息。若接口返回 404 或徽标显示「旧镜像（无版本接口）」，说明容器仍在运行未包含版本接口的旧镜像，需重新 `docker load` 并重建容器。
- **打不开页面时**：compose 已将前端端口显式绑定到 IPv4（`0.0.0.0:${APP_PORT}:80`），在部分 Windows/Docker Desktop 环境下可避免 `localhost` 解析到 `::1` 卡住；若仍无法访问，请直接用 `http://127.0.0.1:<APP_PORT>`，并检查 `docker compose ps` 与 `docker compose logs frontend backend`。
- **镜像构建耗时**：首次构建 Rust release 依赖约需数分钟到十几分钟（取决于机器），后续改业务代码只重编应用层；前端镜像构建很快。构建/拉取基础镜像若受网络限制，可配置 Docker 镜像加速器或 `APT_MIRROR` 构建参数。手动 `docker build` 时可用 `--build-arg GIT_SHA=$(git rev-parse HEAD) --build-arg BUILD_TIME=$(date -u +%Y-%m-%dT%H:%M:%SZ)` 注入版本信息。
