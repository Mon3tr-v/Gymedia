# 前端说明

## 1. 技术栈与结构

React 18 + Vite 5 + TypeScript + Tailwind CSS 3 + shadcn/ui 风格组件（Radix primitives + CVA）+ lucide-react 图标 + sonner toast + qrcode.react 二维码。

```text
frontend/src/
├─ main.tsx / App.tsx          # 入口、路由守卫（首次初始化 / 登录 / 应用）
├─ index.css                   # 设计令牌、aurora 渐变背景、玻璃拟态工具类
├─ lib/
│  ├─ api.ts                   # fetch 封装、token 存取、ApiError、401 事件、图片 URL
│  ├─ sse.ts                   # useAppEvents：EventSource + 3s 自动重连
│  ├─ auth.tsx                 # AuthContext
│  ├─ types.ts                 # 与后端对齐的 TS 类型
│  └─ utils.ts                 # cn / 字节与时间格式化 / 标签
├─ components/
│  ├─ AppShell.tsx             # 侧边栏 + 顶栏 + 计数徽标 + SSE 全局 toast/刷新（导航文案纯中文：仪表盘 / 收件箱 / 中转站 / 不完整 / 失败项 / 媒体库 / 秒传 / 设置）
│  │                           # 响应式：≥1024px 固定侧边栏；<1024px 顶栏汉堡按钮 + 左侧滑出抽屉（遮罩/Esc/路由切换自动关闭、锁定背景滚动），顶栏刷新按钮窄屏仅图标
│  ├─ Loading.tsx              # 全站统一加载态：居中旋转图标 + 「加载中…」（页面、弹窗、目录选择器、重匹配搜索复用）
│  ├─ DirectoryPicker.tsx      # 目录选择弹窗（面包屑、进入、上一级、新建文件夹、选择当前目录）
│  ├─ WorkCard.tsx             # 作品卡片（海报、完整度进度、缺失预览、提醒条）
│  ├─ WorkDetailDialog.tsx     # 作品详情弹窗：固定头部（海报/标题/徽标/简介/目录）+ 内部滚动主体（统计卡 + 文件/条目分段切换）+ 固定底部操作栏（关闭/确认入库）；条目页支持忽略单条目/整季，文件页展示「当前文件名 → 原始文件名」并提供重匹配
│  ├─ RematchDialog.tsx        # 手动重匹配弹窗：按片名/文件名关键词搜索 TMDB 候选（电影/剧集分开搜）或手填 TMDB ID；剧集需 TMDB ID + 季 + 集（特别篇季号 0）
│  ├─ Poster.tsx               # 海报（走后端图片代理，失败回退渐变图标）
│  ├─ settings/{Cloud,Dirs,Tmdb,Naming,Scan}Tab.tsx
│  └─ ui/                      # button/card/input/label/badge/dialog/select/switch/tabs 等
└─ pages/
   ├─ Setup.tsx / Login.tsx    # 首次创建管理员 / 登录
   ├─ Dashboard.tsx            # 统计卡、提醒、活动流、云盘存储、最近任务、快捷操作
   ├─ Scan.tsx                 # inbox 路径、开始扫描、实时进度条、历史任务
   ├─ Staging.tsx              # 中转站：多选、批量确认入库、详情弹窗
   ├─ Incomplete.tsx           # 不完整作品：提醒高亮、刷新 TMDB、处理缺失项
   ├─ Failed.tsx               # 失败项：原因、候选快捷选择、手动匹配弹窗、单条重试、全部重试（后台进度轮询）、删除（二次确认）
   ├─ DeleteConfirmDialog.tsx   # 通用删除二次确认弹窗：可选「同时删除云盘上的实际文件」（默认不勾选）
   ├─ Library.tsx              # 媒体库：搜索、查看详情
   ├─ Miaochuan.tsx            # 秒传：导入 JSON（预览/存放目录/抽样试跑/完整导入）、提取 JSON、任务记录与问题项
   └─ Settings.tsx             # 设置页：云盘账号 / 目录配置 / TMDB 与代理 / 命名模板 / 分类规则 / STRM 与播放 / 扫描规则
- **删除作品 / 失败项**：媒体库 / 中转站 / 不完整页的作品卡片底部以及失败项行均提供「删除」按钮；点击后弹出二次确认弹窗（`DeleteConfirmDialog`），弹窗文案保持简洁：说明「默认仅删除 Gymedia 记录，云盘文件保留」，可勾选「同时删除云盘上的作品目录与全部文件 / 文件及关联字幕」（提示「删除后不可恢复。」）后再点「确认删除」。删除成功后刷新列表；删除带云盘文件的作品会由后端后台触发 STRM 同步，自动清理本地 `.strm` 与 Emby 生成的 NFO/海报等残留元数据。
- **失败项页**：标题栏提供「全部重试」按钮：调用 `POST /api/media/retry-failed` 启动后台批量重试，期间按钮显示 `重试中 已处理/总数`（每 0.8s 轮询 `GET /api/media/retry-failed`，每 1.5s 静默刷新失败列表使已成功条目即时消失），并禁用单条重试/手动匹配；运行中重新打开页面会从状态接口恢复轮询。完成后按成功/仍失败数量 toast 提示；批量任务逐个处理，运行期间已被其它操作移出 `failed` 的条目自动跳过。
- **秒传页**：`/miaochuan` 独立入口。导入 Tab 选择秒传 JSON（调用 `/api/miaochuan/parse` 预览有效/跳过/大小/目录数/格式）、通过目录选择器指定存放目录，支持「抽样试跑」（均分抽样 N 个文件到 `秒传试跑-任务ID` 子目录）与「开始导入」；提取 Tab 选云盘目录调用反向导出。任务记录卡片展示进度条与成功/未命中/跳过/失败计数，运行中每 1.5s 轮询；展开任务可看问题项（路径 + 原因），支持暂停/继续/取消/清理试跑/下载导出 JSON/删除记录。
```

## 2. iOS 玻璃风设计

- 全屏 aurora 背景（蓝/靛/紫/粉/青径向渐变叠加，见 `index.css` 的 `body::before`）。
- 玻璃工具类：`.glass`（白 55% + `backdrop-blur-2xl` + 白边）、`.glass-strong`（弹窗/侧栏）、`.glass-soft`、`.glass-pill`、`.glass-field`，统一 `shadow-glass`。
- 圆角：卡片 `rounded-3xl`，控件 `rounded-2xl`，徽标/胶囊 `rounded-full`。
- 字体：优先 SF Pro / PingFang SC 系统字体栈；标题使用 `text-gradient`。
- 按钮：主操作 `variant="gradient"`（蓝→靛→紫），次操作 `outline` 玻璃按钮，带 `active:scale-[0.98]` 触感反馈。
- 动画：页面进入 `animate-fade-up`；弹窗 Radix `data-[state]` 缩放淡入；进度条 500ms 过渡。

## 3. 交互要点

- **SSE**：`AppShell` 订阅 `work/task/alert/notify` 更新侧栏计数与 toast；各页面按需订阅 `task`（扫描页实时进度与完成 toast）、`work`（中转站/不完整页静默刷新）。
- **首次初始化**：`App.tsx` 启动调用 `/api/auth/status`；`needsSetup=true` 只允许访问 `/setup`，否则未登录只允许 `/login`。登录/初始化成功后写入 `localStorage.gymedia_token`。
- **会话失效**：任意受保护请求返回 401 时派发 `gymedia:unauthorized` 事件 → 清空 token 并回到登录页。
- **目录弹窗**：所有目录配置行都通过 `DirectoryPicker` 选择；弹窗内可逐级浏览、上一级、点击面包屑跳转、新建文件夹（调用 `/api/cloud/mkdir`）、选择当前目录（禁止直接选择虚拟「云盘」根）。
- **STRM 与播放页**：单个设置卡片，页头「立即同步」（先保存当前设置再触发同步）与「保存」。分区：源目录（目录选择器添加云盘目录列表、可移除、计数）、同步内容（标题右侧「入库后自动同步」开关；字幕固定开启禁用、字体目录 / 外部音轨 / NFO 与图片三个开关，以及整行「ASS 内嵌字体」开关）、数据与访问（数据目录、外部访问地址、本地字体目录）、Emby 反代（Emby 地址、Emby API Key 密码框留空保持、Emby 数据目录、反代端口提示）、同步状态（运行中动画；完成后显示时间、视频/字幕/字体/音轨/其他、内嵌字幕/内嵌字体（>0 时）、写入/跳过/清理数量与前几条错误，运行中每 1.5s 轮询 `/api/strm/status`）。
- **分类规则页**：单卡片两分区「电影分类 / 剧集分类」—— 每条规则一张卡：序号、分类名（同时为目录名）、上移/下移/删除，四个条件输入（类型 ID / 原语言 / 制作国家或来源国家地区 / 关键词，等宽字体），条件全空时显示「兜底」徽标；分区底部「添加电影/剧集分类」，列表为空时显示「未启用」。页头「恢复默认」（调用 `POST /api/settings/classification/reset` 恢复内置默认并保存）与「保存」（`PUT /api/settings/classification`）。作品卡片与详情目录行会显示 `分类/作品目录`。
- **扫描规则页**：单卡片两段式 ——「跳过目录」分区用胶囊标签展示（内嵌虚线「添加目录」输入 + 圆形加号，回车/点击添加，计数徽标）；「匹配与探测」分区为 2×2 参数卡（最低 TMDB 匹配度带 0–1 滑块 + 数字输入联动、ffprobe 路径、探测超时带「秒」后缀、自动刷新间隔带「小时」后缀）；页头「恢复默认」+「保存」。
- **命名模板页**：左右两栏布局 —— 左侧 7 个模板输入框（聚焦即设为「当前模板」，下方显示后端实时预览结果/报错）；右侧为粘性 Token 面板，每行显示 `{token}` 与简短示例值（如 `{resolution}` → `2160p`），点击 token 追加到当前模板末尾，与当前模板作用域不匹配的 token 变淡并提示不可用。
- **失败文件页**：候选列表点击自动填入类型与 TMDB ID；提交后若仍失败会 toast 具体原因，成功则刷新列表。
- **作品详情文件列表与重匹配**：详情弹窗列出关联的每个视频文件，分别展示「原始文件名」与「当前文件名」、大小、当前 TMDB 类型/ID/季集；点「重匹配」打开 `RematchDialog`：
  - 顶部切换「电影 / 剧集」，搜索框默认填入原始文件名解析出的标题（如 `Another`），输入片名或文件名关键词后点「搜索」（或回车）调用 `GET /api/tmdb/search`，候选列表展示海报、标题、年份、原始标题、简介、TMDB ID 与匹配度，点击候选即自动填入 TMDB ID 并高亮「已选」；切换类型会清空旧候选。
  - TMDB ID 仍可手动输入/修改；剧集需再填季号与集号（特别篇季号 0）。重匹配成功后详情弹窗关闭并刷新作品列表（旧作品可能已被替换或删除）。

## 4. 构建

```bash
cd frontend
npm install
npm run dev      # 开发：http://localhost:5173，/api 代理到 127.0.0.1:8080
npm run build    # 产物 dist/，由根目录 Dockerfile 多阶段构建进单镜像内的 nginx
```
