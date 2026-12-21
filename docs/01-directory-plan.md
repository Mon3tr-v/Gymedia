# Gymedia 目录规划

> 采用你确认的扁平 `backend/` + `frontend/` + `docs/` + `docker/` 结构。`.tmp/` 是参考代码（光鸭客户端/OpenList 驱动），已被 `.gitignore` 忽略，不参与构建。

```text
gymedia/
├─ backend/                        # Rust 后端（axum + sqlx + reqwest）
│  ├─ Cargo.toml
│  ├─ migrations/
│  │  └─ 0001_init.sql             # 全部表结构与索引
│  └─ src/
│     ├─ main.rs                   # 启动：配置→DB 迁移→事件订阅→路由→后台任务
│     ├─ config.rs                 # 环境变量（DATABASE_URL / REDIS_URL / APP_SECRET / JWT_SECRET / BIND_ADDR）
│     ├─ state.rs                  # AppState（pg 池、Redis、事件总线、光鸭管理器、HTTP 客户端）
│     ├─ error.rs                  # AppError → 统一 JSON 错误体
│     ├─ auth.rs                   # 首次初始化管理员、登录、JWT 中间件（SSE 支持 query token）
│     ├─ crypto.rs                 # AES-256-GCM：加密存储 token / API Key / 代理密码
│     ├─ bus.rs                    # Redis Pub/Sub 事件 → 进程内广播 → SSE
│     ├─ settings.rs               # 设置结构、默认值、脱敏读取、持久化
│     ├─ guangya.rs                # 光鸭云盘客户端（短信/扫码登录、刷新、列目录/移动/重命名/建目录/下载/任务轮询）
│     ├─ tmdb.rs                   # TMDB 客户端（v3 key / v4 token、HTTP/SOCKS5 代理、搜索/详情/合集/季集）
│     ├─ media/
│     │  ├─ mod.rs
│     │  ├─ classify.rs            # 分类规则：默认规则、匹配引擎（AND/OR/负向排除）、校验规范化
│     │  ├─ parser.rs              # 文件名解析：标题、年份、SxxExx、组名、动漫 [01] 编号
│  ├─ strm.rs                      # STRM：/playgy HMAC 签名、云盘源目录镜像同步（.strm + 字幕/字体/音轨/图片）、同步状态
│  ├─ ass_fonts.rs                 # ASS 字幕字体子集化与内嵌（[Fonts] UUEncode，云盘 Fonts / 本地 fonts 字体库，allsorts 纯 Rust 子集化）
│  ├─ miaochuan.rs                 # JSON 秒传：Base62 etag 解析、导入任务（抽样试跑/暂停继续/清理）、反向提取 JSON 导出
│  ├─ emby_proxy.rs                # 内置 Emby 反代：HTTP/WebSocket 透传，STRM 媒体系 302 直链 / 浏览器 Range 中继
│     │  ├─ subtitle.rs            # 伴随文件（字幕/音轨/字体）识别与语言后缀规范化
│     │  ├─ probe.rs               # ffprobe 经内置 Range 代理远程探测 → 真实媒体参数
│     │  └─ naming.rs              # {token} 模板校验/渲染/清理 + 目录与文件名生成
│     ├─ pipeline/
│     │  ├─ mod.rs                 # 扫描任务编排（发现→解析→匹配→去重→探测→落盘→按需清理空目录）
│     │  ├─ works.rs               # 作品与条目的创建/同步、完整度重算、忽略、流转状态机
│     │  └─ mover.rs               # 云盘 mkdir/ensure_dirs、移动合并、扫描内目录缓存、单次 DFS/按需空目录清理（不清理流转目录本身）
│     ├─ jobs.rs                   # 定时刷新未播/未上映内容并生成提醒；启动时恢复残留 running 扫描任务
│     ├─ ops.rs                    # 通用后台操作任务注册表（JobView/OperationManager）：进度更新、去重、SSE job 事件
│     └─ api/
│        ├─ mod.rs                 # 路由表与鉴权分层
│        ├─ auth.rs                # /api/auth/*
│        ├─ settings.rs            # /api/settings/*、/api/guangya/*、/api/naming/*
│        ├─ cloud.rs               # /api/cloud/*（目录选择器、新建目录、生成标准目录）
│        ├─ media.rs               # /api/dashboard、/api/scan、/api/tasks、/api/media、/api/alerts、TMDB 图片代理
│        ├─ probe.rs               # 仅容器内可见的 /internal/probe/{fileId} Range 转发代理（ffprobe 专用）
│        ├─ miaochuan.rs           # /api/miaochuan/*（JSON 解析预览、导入/导出任务、暂停/继续/取消、失败明细、下载导出）
│        ├─ works.rs               # /api/works/*（中转站、不完整、媒体库、忽略、确认入库、刷新；全部提交为后台任务）
│        ├─ ops.rs                 # /api/jobs、/api/jobs/{id}（后台任务列表与详情）
│        └─ events.rs              # /api/events（SSE）
├─ frontend/                       # React + Vite + TypeScript + Tailwind + shadcn/ui 风格组件
│  ├─ package.json / vite.config.ts / tsconfig.json / tsconfig.node.json
│  ├─ tailwind.config.ts / postcss.config.js / index.html / components.json
│  └─ src/
│     ├─ main.tsx / App.tsx / index.css     # 路由、iOS 玻璃风设计令牌
│     ├─ lib/{api.ts,sse.ts,jobs.tsx,utils.ts}   # jobs.tsx：全局后台任务上下文（SSE job + 轮询兜底 + 完成 toast）
│     ├─ components/ui/*.tsx                # button/card/input/dialog/select/switch/tabs/... (shadcn 风格)
│     ├─ components/                        # AppShell、JobsDock（右下角悬浮进度）、DirectoryPicker、Poster、WorkCard、WorkDetailDialog、RematchDialog 等
│     └─ pages/                             # Setup/Login/Dashboard/Scan/Staging/Incomplete/Failed/Library/Settings
├─ docs/                           # 开发文档（本目录）
├─ Dockerfile                      # 单一应用镜像（多阶段）：前端静态产物 + Rust 后端 + ffprobe + nginx-light
├─ docker/
│  ├─ nginx.conf                   # 完整 nginx 配置：静态托管 + /api、/playgy 反代到 127.0.0.1:8080 + SSE 关闭缓冲
│  └─ entrypoint.sh                # 同一容器内同时启动 nginx 与后端，任一退出即整体退出
├─ docker-compose.yml              # postgres:18-alpine + redis:8-alpine + app（唯一的自建镜像）
├─ .env.example
├─ .gitignore
├─ README.md
└─ .tmp/                           # 参考代码（忽略）
```

## 命名约定

- Rust 模块：`snake_case`；数据库表/列：`snake_case`；API JSON：`camelCase`（`#[serde(rename_all = "camelCase")]`）。
- 流转目录固定名：`inbox`、`staging`、`incomplete`、`failed`、`library`（位于用户选定的云盘 `root` 之下）。
- 失败子目录按原因分：`failed/unmatched`、`failed/probe_failed`、`failed/duplicate`、`failed/transfer_failed`、`failed/error`。
- 文档编号与主题一一对应，代码改动必须同步对应文档。
