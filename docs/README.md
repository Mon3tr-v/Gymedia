# Gymedia 开发文档

光鸭云盘媒体识别整理工具 —— Rust + React + PostgreSQL 18 + Redis 8 + Docker。

| 文档 | 内容 |
|---|---|
| [01-directory-plan.md](./01-directory-plan.md) | 仓库目录规划与命名约定 |
| [02-architecture.md](./02-architecture.md) | 系统架构、后端模块、光鸭客户端实现、SSE 事件总线、安全设计 |
| [03-data-model.md](./03-data-model.md) | 数据库表结构、settings 键、默认值 |
| [04-api.md](./04-api.md) | 全部 HTTP API 与 SSE 事件格式 |
| [05-media-pipeline.md](./05-media-pipeline.md) | 扫描→探测→识别→匹配→重命名→流转流水线、伴随文件、失败码、手动重匹配 |
| [05-subtitle-language.md](./05-subtitle-language.md) | 字幕/音轨语言后缀规范化规则与映射表 |
| [06-naming-tokens.md](./06-naming-tokens.md) | 命名模板语法、token 目录、默认模板、作用域校验 |
| [07-completeness.md](./07-completeness.md) | 完整度公式、状态机、忽略操作、未播内容提醒 |
| [08-deployment.md](./08-deployment.md) | Docker Compose 部署、首次使用流程、本地开发、运维 |
| [09-frontend.md](./09-frontend.md) | 前端结构、iOS 玻璃风设计系统、交互要点 |

> 约定：代码变更时同步更新本目录对应文档（目录规划、API、数据模型、规则说明）。
