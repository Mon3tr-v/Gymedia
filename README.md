# Gymedia · 光鸭云盘媒体识别整理工具

扫描光鸭云盘中的影视文件，解析文件名、用 ffprobe 真实探测媒体参数、通过 TMDB 匹配元数据，按自定义命名 token 模板重命名，并根据 TMDB 清单判断系列电影（合集）与剧集是否完整，自动流转到 中转站 / 不完整 / 失败 / 媒体库 目录。

> 光鸭云盘没有官方开放 API，本项目使用的客户端（`backend/src/guangya.rs`）参考社区实现重写自其 C 端逆向接口，接口改版可能导致失效。

## 功能

- 云盘账号：光鸭云盘 **扫码登录 + 短信验证码登录**（不做手动 token），token 加密存储并自动刷新
- 目录体系：`root` 下规划 `inbox / staging / incomplete / failed / library` 5 个流转目录，可视化配置目录、弹窗内浏览/新建目录、一键生成默认标准目录
- JSON 秒传：在「秒传」页导入秒传 JSON（支持原生光鸭 JSON（gcid + fileId/parentId + sourceGuangya，同账号走 `copy_file` 云端直连整夹复制，失败回退逐文件秒传）以及 32 位 hex MD5 / Base62 etag 的传统 JSON，不下载/上传文件内容），支持选择存放目录、先抽样试跑（独立试跑子目录，可一键清理）、暂停/继续/取消与问题明细；也支持反向从云盘目录提取原生光鸭格式 JSON（直接读取列表 gcid/fileId/parentId，导出下载，可被光鸭秒传插件识别）
- STRM 与 302 直链：可选择多个云盘源目录镜像生成本地 `.strm`（同步字幕，可选字体/音轨/NFO 图片），内置 Emby 反代端口（HTTP/WebSocket 透传，STRM 媒体直接 302 光鸭 CDN 直链、浏览器回退中继），播放流量不经过服务器
- 媒体流水线：递归扫描 inbox（跳过 CDs、SPs 等压制组目录）→ ffprobe 经内置 Range 代理按需读取云端元数据（不下载完整文件）→ 文件名解析 → TMDB 匹配（含代理：http/https/socks5，可选认证）→ 按可编辑的分类规则（电影/剧集）生成分类目录 → 模板命名 → 移动/重命名 → 清理空目录（不清理流转目录本身）
- 伴随文件：同主名字幕/音轨/字体与同级 Fonts 目录随视频处理；字幕/音轨语言后缀规范化为 `.chs` `.cht` `.jpn.chs` `.jpn.cht` `.chs.eng` 等；nfo、海报等不处理
- 完整度：系列电影按 TMDB 合集、剧集按 S00–Sxx 已播出集数判定；未播出/未上映不计缺失但播出/上映后前端提醒；TMDB 缺失单集日期时按完结状态/历史季回退为已播出，避免老剧缺集被误判为完整；支持手动忽略单部电影、单集、整季
- 人工确认：中转站作品二次确认后移入媒体库；失败文件可重试或手动指定 TMDB ID
- 命名模板：`{token}` 语法（支持 `:02` 补零）、未知 token 报错、实时预览；分辨率/视频编码/音频编码/HDR/码率/帧率全部来自 ffprobe 真实探测
- 实时：Redis Pub/Sub → SSE 推送扫描进度、作品变化、提醒、活动日志
- 前端：React + Vite + TypeScript + Tailwind + shadcn/ui 风格组件，iOS 玻璃拟态风格

## 快速开始（Docker Compose）

```bash
cp .env.example .env
# 生成两个不同的随机密钥（各执行一次），分别填入 .env 的 APP_SECRET / JWT_SECRET（必填）
openssl rand -hex 32
openssl rand -hex 32
docker compose up -d --build
```

> `APP_SECRET` / `JWT_SECRET` 会在启动时强校验：缺失、空白、不足 32 字节、占位/弱值（含 `change-me`、`changeme`、`please-change`、`replace-me`）或两者相同都会拒绝启动。新配置密文使用 HKDF-SHA256 派生的 `enc:v2:` 格式，旧 `enc:v1:` 密文可兼容读取并在启动时自动迁移；仅更换 `JWT_SECRET` 只影响管理员登录，更换 `APP_SECRET` 会使已保存的加密配置失效。`/playgy` 播放链接默认 30 天过期（`PLAYGY_URL_TTL_SECS` 可调），可用独立 `PLAYGY_SECRET` 轮换播放签名密钥；旧版无过期时间的 STRM 链接升级后需重新同步 STRM 并刷新 Emby 媒体库。

访问 `http://<主机>:3000` → 首次进入创建管理员 → 在「设置」中完成 光鸭登录 → 目录配置（选 root 后一键生成标准目录）→ TMDB 与代理 → 开始扫描。

详细步骤见 [docs/08-deployment.md](docs/08-deployment.md)。

## 技术栈

Rust（axum / sqlx / reqwest / redis）· PostgreSQL 18 · Redis 8 · React 18 · Vite · Tailwind CSS · shadcn/ui 风格组件 · Docker

## 目录结构

```text
backend/    Rust 后端（src/api, src/pipeline, src/media, guangya.rs, tmdb.rs ...）
frontend/   React 前端（src/pages, src/components, src/components/ui, src/components/settings）
docs/       开发文档（入口 docs/README.md）
docker/     nginx 配置
docker-compose.yml / .env.example
.tmp/       参考实现（已忽略，不参与构建）
```

完整规划与文档索引见 [docs/01-directory-plan.md](docs/01-directory-plan.md) 与 [docs/README.md](docs/README.md)。

## 开发与验证

```bash
cd backend && cargo test && cargo check
cd frontend && npm install && npm run build
docker compose --env-file .env.example config -q
```
