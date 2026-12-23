# JSON 秒传（光鸭）

「秒传」页（侧边栏独立入口 `/miaochuan`）用于光鸭云盘的秒传 JSON 导入与反向提取（导出）：支持**原生光鸭格式 JSON**（`gcid + fileId + parentId + sourceGuangya`，同账号导入优先走 `copy_file` 云端直连整夹复制）以及传统 MD5 秒传 JSON（123/夸克/光鸭工具导出，逐文件 `get_res_center_token`）。反向「提取 JSON」也输出原生光鸭格式。

## 1. 秒传 JSON 格式

### 1.1 原生光鸭格式（光鸭秒传插件导出 / Gymedia 导出）

```json
{
  "scriptVersion": "1.1.6",
  "scriptAuthor": "Gymedia",
  "totalFilesCount": 16,
  "totalSize": 144804852865,
  "formattedTotalSize": "134.86 GB",
  "sourceTag": "guangya",
  "files": [
    {
      "size": "10859601827",
      "path": "/演唱会/国产演唱会/2024/“湾区升明月”… (2024) {tmdb-1360427}/xxx.mkv",
      "gcid": "3F4494A751021B8570BB706185E4A407AACEC485",
      "fileId": "1970880288072986662",
      "cid": "",
      "parentId": "1970968895571955796",
      "downloadUrl": "",
      "sourceGuangya": true
    }
  ]
}
```

- `gcid`：40 位十六进制（大小写均可，统一转大写保存）；无 `etag/md5` 时凭 gcid 视为有效条目；
- `sourceGuangya: true`（或行/顶层 `sourceTag/source: "guangya"`）且 `fileId`、`parentId` 均为 15–25 位数字 → 标记为**可云端复制**条目（存 `source_file_id` / `source_parent_id`）；
- `path` 可带前导 `/`（自动去掉空段）；`size` 可为字符串或数字；`cid`、`downloadUrl` 当前仅忽略（秒传回退时按 gcid 候选尝试）；
- 其他工具导出的 `gcid`（无源 ID）同样可导入，走普通秒传的 gcid 候选。

### 1.2 MD5 秒传格式（123/夸克等）

```json
{
  "scriptVersion": "1.0.1",
  "exportVersion": "1.0",
  "usesBase62EtagsInExport": true,
  "commonPath": "欧美剧130.31T/",
  "totalFilesCount": 53590,
  "totalSize": 142214693846458,
  "formattedTotalSize": "129.34 TB",
  "files": [
    { "path": "剧集 (2023)/Season 1/S01E01.mkv", "size": "3641228729", "etag": "CWzuPUEKnzoaIaafriFhC" }
  ]
}
```

解析规则（`backend/src/miaochuan.rs`）：

- `files[].etag` / `md5` / `hash` 任一字段（原生光鸭也可带）；
- `usesBase62EtagsInExport: true` 时按 Base62 解码为 32 位 hex MD5：字母表 `0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ`，大整数编码、前导零省略（长度 19–22 位都合法），解码后左侧补零到 32 位；
- 也兼容 32 位 hex MD5（大小写均可）与 Base64 编码的 16 字节 MD5；
- `size` 可为数字或字符串；负数/缺失视为无效；
- `path` 相对所选存放目录；若**所有** path 都以 `commonPath/` 开头则自动去掉该前缀（避免多套一层目录）；
- 去重：重复 path 只保留第一条，其余计入“跳过”并在问题项中显示原因；`..`、控制字符等非法路径跳过；
- 仅有 `gcid`（无 MD5）的条目也计入有效；gcid 格式非法（非 40 位十六进制）且无其他有效哈希时跳过并给出原因。

## 2. 导入流程

1. `POST /api/miaochuan/parse`：上传 JSON 原文做预览（有效/跳过数量、大小、目录数、etag 格式、commonPath、跳过样例），不改动云盘。
2. 选择存放目录（目录选择器，云盘任意目录）。
3. `POST /api/miaochuan/import?...`：先建 `miaochuan_jobs` 并**立即返回 `{job}`**，完整导入的 JSON 落盘临时文件、流式解析与 `miaochuan_items` 分批入库都在独立后台任务里执行，不再占用 HTTP 请求生命周期（页面刷新/断开不会把任务永久留在 `pending`；解析阶段即占用运行槽，可通过取消终止并显示 `已读取 N/总数` 进度；服务启动时清理遗留的 `upload-*.json` 临时文件）。解析完成后再继续后续秒传/复制阶段（同一时刻只允许一个秒传/提取任务）：
   - **抽样试跑**（`sample=true`）：从有效条目中**均匀抽样** N 个（默认 20，最大 200；流式解析 + 蓄水池抽样，不在内存保留全量条目），在目标目录下自动创建 `秒传试跑-<任务ID>` 子目录并导入其中；完成后可点「清理试跑」调用 `cleanup-sample` 删除该目录。用于低风险验证接口可用性与库存命中率。
   - **跳过已存在同名条目（避免重复保存）**：每个任务首次访问某个目标目录时，通过 `get_file_list`（独立限流桶 `get_file_list`，分页拉取，按目录 ID 缓存、同目录只列一次）读取已有文件名与目录名。逐文件秒传前先检查目标目录是否已有同名文件，有则直接跳过（`skipped`，原因「目标目录已存在同名文件，已跳过」），不会调用秒传令牌，也不会被云端自动改名成「名称 (1)」；同一任务内同名文件也会先占位去重。读取目录列表失败时该条记 `failed`（「读取目标目录文件列表失败，未执行秒传」）而不是盲目上传，避免产生重复副本。重复导入同一个 JSON 时已有文件全部计入「跳过」。
   - **原生光鸭云端复制快路径**（先执行）：若目标父目录已存在同名目录/文件（即之前导入过），该源单元不使用整夹复制，而是清空源 ID 回退到逐文件秒传阶段（已有文件逐个跳过、缺失文件补传），防止 `copy_file` 复制出「名称 (1)」重复目录/文件。对可云端复制条目（有 `source_file_id/source_parent_id`）按目标父路径分组构建复制计划——有目录层级的按源文件夹 `parentId` 整夹复制，被上层文件夹覆盖的下层目录并入上层单元；无目录层级的按源 `fileId` 复制到根目录；同源映射多处或不同源映射同一路径的条目回退秒传。按目标父目录懒建好目录后调 `POST /userres/v1/file/copy_file { fileIds: [...], parentId }`（单批最多 200 个源 ID、最多 12 个复制任务并发），轮询 `POST /userres/v1/get_task_status { taskId }`（status 2=完成、3=失败，detail.code≠0 失败；默认超时 300 秒，可用 `MIAOCHUAN_COPY_TIMEOUT_SECS` 调整）。成功整组标记 `ok`；失败/冲突条目的源 ID 清空后进入普通秒传阶段回退。复制阶段暂停/取消时不再派发新任务，未派发行的源 ID 保留，恢复后继续走复制。`copy_file` 与 `get_task_status` 各自独立限流桶（同样遇 127 冷却降速）。
   - **普通秒传（MD5 / GCID）**：对剩余待处理条目逐文件处理（MD5 条目用 `{capacity: 2, name, parentId, res: {md5, fileSize}}`；只有 gcid 的条目按插件候选顺序尝试 `res:{gcid, md5: gcid 前 32 位, fileSize}` 与 `res:{gcid, fileSize}`，命中 `code=156` 即成功）。限流/重试/批量删除逻辑同下。
   - **完整导入**：请求体流式落盘为临时 JSON 文件（不整包读入内存），后台线程用 `serde_json` 流式逐条解析 `files[]`（先扫顶层元数据/条数、再逐条处理；`commonPath` 非空时额外扫一遍做前缀判定），解析出的条目每 5,000 条分批 `INSERT ... SELECT * FROM UNNEST(...)` 写入 `miaochuan_items`（约 96 万条时内存只在条目去重哈希与单批数组上有占用），不再构造全量 `Value` 树。按每个条目的父路径懒创建云盘目录（`file/create_dir`，`failIfNameExist: true`，`code=0` 新建 / `code=159` 已存在均复用；目录 ID 缓存于 `miaochuan_dirs` 支持续跑）。目录解析并发安全：同一目录只会创建一次（内存 OnceCell 去重），不同目录可并发创建。
   - **并发与分接口限流**：导入采用滑动并发（默认保持 24 个在途请求，环境变量 `MIAOCHUAN_CONCURRENCY` 可在 1–32 间覆盖；任一请求完成立即补位）。按光鸭限流实测（限流按接口路径独立计数）改为**分接口桶**：`create_dir`、`get_res_center_token`、`delete_upload_task` 各自独立按间隔均匀放行，互不占用配额（默认每 45ms 一个槽位 ≈ 22 req/s，环境变量 `MIAOCHUAN_MIN_INTERVAL_MS` 可调，范围 5–500）；调用光鸭秒传令牌接口 `{capacity: 2, name, parentId, res: {md5, fileSize}}`（**capacity 必须为 2**，capacity=1 返回 `code=112 参数错误`；接口依次尝试 `/userres/v1/get_res_center_token` 与 `/nd.bizuserres.s/v1/get_res_center_token`）。若某接口收到限流响应 `code=127 / 操作过于频繁` 或 **HTTP 429**（官方开放文档：接口按 IP 限流，返回 HTTP 429，或 HTTP 200 且 `code=127`），只冷却该接口桶并按连续命中次数指数退避（1.05s → 2.1s → 4.2s → 8s，成功即清零），同时把该桶间隔 ×1.25（上限约 3 倍初始间隔，连续成功 100 次逐步恢复 2ms），最多重试 8 次，不影响其它接口也不把文件判为失败（日志打印 `miaochuan token/create_dir/copy_file/get_file_list rate limited`）。
  官方开放平台文档（https://app.guangyapan.com/pan/docs/open-api 第 10 节）规定的 `/openapi` 限制为 IP 维度：`get_file_list` / `get_task_status` 5 次/秒/IP，`get_file_detail` / `create_dir` / `rename` / `move_file` / `get_res_center_token` / `delete_upload_task` 等 2 次/秒/IP，并要求调用方做好请求限速、重试控制、指数退避、并发控制。本模块走的是 C 端 `/userres` 接口（实测同接口约 20 次/秒，默认 45ms），因此默认不套用 `/openapi` 的 2 次/秒；若未来改用官方 `/openapi` 端点，应把 `MIAOCHUAN_MIN_INTERVAL_MS` 设为 ≥500（列表/任务状态 ≥200）。
   - `code=156` / msg 含「秒传成功 / 上传已完成」→ 成功；`code=166` 或 msg 含「违禁」→ 跳过（`forbidden`）；否则返回 `taskId`（未命中库存）→ taskId 进入队列，**每攒满 50 个合并一次** `delete_upload_task { taskIds: [...] }` 清理（任务暂停/取消/结束时清空剩余队列），记为 `miss`；网络/HTTP 错误重试 5 次后记 `failed`。
   - 目录创建返回 `code=166`（如「名称不可用，请更换后重试」等云端命名限制）时，该目录下所有文件记为 `dir_failed` 并在问题项展示原因，不会中断整个任务。
   - **批量落库**：处理结果先在内存缓冲，攒够 32 条或距上次落库约 400ms 时用单条 `UPDATE ... FROM UNNEST(...)` 批量写回 `miaochuan_items`，同时更新任务计数（前端轮询运行中 1.5s 一次），展开任务可查看问题项（未命中/跳过/违禁/失败原因）。
   - 暂停：停止派发新文件，等待在途请求（最多 24 个）完成并落库后置为 `paused`；继续从剩余 `pending` 条目恢复，已建目录缓存复用；取消：置为 `canceled`（已秒传成功的文件保留在云盘）；服务重启会把 `running` 的导入任务自动置为 `paused` 可继续。
4. 导入仅创建云盘文件/目录（云端直连复制或秒传），不写 `works/media_files`。对大批量影视包，建议导入到指定目录后直接加为「设置 → STRM 与播放」的源目录，走 STRM + Emby 302 播放链路。

## 3. 反向提取 JSON（导出原生光鸭格式）

1. 在「提取 JSON」Tab 选择云盘目录，`POST /api/miaochuan/export` 创建导出任务。
2. 后台递归列举目录（`get_file_list` 分页，单页已含 `gcid`/`fileId`/`parentId`/`parentId`），直接以列表返回的 `gcid`（40 位十六进制，统一大写）生成条目，**默认无需逐文件调用详情接口**；极少数列表缺少 `gcid` 的文件再回退 `file/get_file_detail` 读取 `fileInfo.gcid`（4 并发），仍取不到则跳过并给出样例。
3. 输出 `<dataDir>/exports/miaochuan-export-<任务ID>.json`，格式与光鸭秒传插件 v1.1.6 导出兼容：
   - 顶层：`{scriptVersion:"1.1.6", scriptAuthor:"Gymedia", totalFilesCount, totalSize, formattedTotalSize, files, sourceTag:"guangya"}`；
   - 条目：`{size:"...", path:"/<所选目录名>/<相对路径>", gcid:"<40位hex大写>", fileId, cid:"", parentId, downloadUrl:"", sourceGuangya:true}`；`path` 带前导 `/` 并包含所选目录名（与插件导出路径约定一致）；
   - 导出的 JSON 可直接被光鸭秒传插件识别，也可导回 Gymedia 走同账号 `copy_file` 云端直连复制快路径。
4. `GET /api/miaochuan/jobs/{id}/export` 下载（`Content-Disposition` 附件名 `<目录名>_秒传.json`）；前端任务卡片提供「下载 JSON」。
5. 注意：导出仍需列举目录（大目录会较慢）；不要在导出过程中重复点击。

## 4. 其他约定

- JSON 上传上限 512MB（nginx `client_max_body_size 512m`；后端路由 `DefaultBodyLimit::disable()`，由处理函数流式写入临时文件并校验 512MB 上限；临时目录可用 `MIAOCHUAN_TMP_DIR` 指定，默认容器内 `/data/tmp`，本地回退系统临时目录），解析上限 200 万条（`MAX_FILES`）。173MB / 95.9 万条的「影视库-去重整理.json」可直接预览；该规模走逐文件秒传受令牌接口约 22–24 次/秒上限约束，预计 11–13 小时。
- 数据库索引（迁移 `0006_miaochuan_scale.sql`）：`miaochuan_items (job_id, seq) WHERE status='pending'` 供待处理队列查询、`(job_id, seq) WHERE status NOT IN ('pending','ok')` 供问题项列表查询，避免百万级条目下全索引扫描。
- 迁移 `0007_miaochuan_native.sql`：`miaochuan_items` 增加 `gcid`、`source_file_id`、`source_parent_id`（历史条目为空字符串）；云端复制失败/冲突时会清空该行两个源 ID 回退普通秒传。复制任务默认超时 300 秒，可用环境变量 `MIAOCHUAN_COPY_TIMEOUT_SECS` 调整（10–3600）。
- 导出文件不随任务删除而删除（`<dataDir>/exports` 下保留，可手动清理）。
- 接口为逆向 C 端：若光鸭调整参数/路径（社区反馈后续可能将 `get_res_center_token` 迁至 v2 并增加 `Smid` 等请求头），只需在 `src/miaochuan.rs` 顶部常量与 `flash_upload_one` 中补充/调整。
- 库存命中率取决于光鸭服务端是否已有相同 MD5；未命中的条目不会回退上传（JSON 秒传没有本地文件），可导出问题项后稍后重试或寻找其他来源。
