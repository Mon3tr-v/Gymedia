# 完整度规则与状态机

## 1. 作品（work）类型

| kind | 来源 | 条目（work_item） |
|---|---|---|
| `movie` | 不属于任何 TMDB 合集的单部电影 | 1 条 `kind=movie` |
| `collection` | 电影详情 `belongs_to_collection` 非空；合集来自 TMDB `/collection/{id}` 的 `parts` | 合集中每部电影 1 条 `kind=movie`（`tmdb_id` = 电影 ID） |
| `tv` | 优先使用 TMDB 可用分季组（`/tv/{id}/episode_groups` 中 `type=6` 的组，优先 `Seasons`）：子分组名→季号（Specials/特别篇=0、Season N/第 N 季=N），组内按 `order` 连续编号 1..N；分季组需覆盖全部标准非特别篇集，否则回退剧集详情 `seasons` 下每一季的每一集（**包含 S00 特别篇**） | 每集 1 条 `kind=episode`（分季时 `season_number`/`episode_number` 为分组后的本地编号，`tmdb_id` 仍为集 ID；分季外且未绑定文件的旧条目会在同步时清理） |

## 2. 关键属性

- `released`：是否已上映/已播出。
  - 电影：按所选 TMDB 地区（默认 `CN`，可配）的 release_dates 取最早上映日；无地区数据回退 `release_date`；仍为空按未上映处理（不计缺失）。
  - 剧集：有明确 `air_date` 时按 `air_date <= 今天` 判定；`air_date` 为空时按剧集状态回退，避免 TMDB 旧剧缺失单集日期导致缺集被误判为「未播出」：
    - 已完结（`Ended`）/已取消（`Canceled`）且最后播出日（或首播日）不晚于今天：按已播出处理；
    - 连载中（如 `Returning Series`）：仅非最新一季且该季开播日不晚于今天的历史季按已播出处理；最新一季及特别篇的未知日期仍按未播出处理，避免把未定档新集误计为缺失；
    - 其余（未开播、未定档最新季、特别篇）按未播出处理（不计缺失）。
- `ignored`：用户手动忽略（缺失条目可忽略；忽略季 = 批量忽略该季所有缺失条目）。
- `present`：是否已有关联的媒体文件。

## 3. 完整度公式

```text
required  = { item | released == true  &&  ignored == false }
missing   = required - { item | present == true }
complete  = missing 为空
```

- **未播出/未上映（`released=false`）的条目不计入缺失**，但前端会展示「未播 N 项」。
- 用户对 `missing` 中的条目点忽略后（`ignored=true`），若 `missing` 变空 → 立即重新判定。

## 4. 状态机

```text
                     完整                  用户确认
  [处理文件] ──► incomplete ──────► staged ──────► library
                   ▲   │                │
        新文件/新内容│   │忽略缺失项后完整   │（library 不再回退）
                   │   ▼                │
                   └─ staged ◄──────────┘
                      │  刷新发现新已播缺失项
                      └──────► incomplete
```

- 文件落盘时根据完整度直接写入 `incomplete` 或 `staging` 目录，并记录作品顶层目录的云盘 `folder_id`。
- 非 `library` 作品每次完整度变化（忽略/取消忽略、刷新同步）都会调用 `sync_work_location`：完整 → `staged`，不完整 → `incomplete`，状态变化时在 `<流转目录>/<类型顶层目录>/<分类?>/` 之间移动作品顶层文件夹；目标目录若已有同名文件夹则合并移动子项。归位落盘过程中（如补齐最后一个缺失集）作品状态发生变化时，也会同步更新该作品下所有已有媒体文件的状态，避免混合残留旧状态。
- `library` 作品不再参与自动流转，也不会被刷新任务改动。
- 合并/移动完成后仅沿旧父目录向上局部清理空目录（不清理流转目录本身，也不遍历 root 下其它目录）。

## 5. 未播内容提醒

定时任务（启动后 30 秒首次执行，之后每 `refreshHours` 小时，默认 6h）以及 `POST /api/works/refresh` 手动触发，范围：所有非 `library` 作品。

1. 对每个作品重新拉取 TMDB：
   - 剧集：重新获取全部季（含新季）及每季集列表，补齐新增条目，更新 `air_date / released`（明确播出日期到达当天的条目翻为已播出；缺失日期按上文完结/历史季回退规则静默修正，不触发“已播出”提醒）；
   - 合集：重新获取 `parts`，补齐新增电影，按地区判断是否已上映；
   - 单部电影：重新判断是否已上映；
2. 任何有明确播出/上映日期且 `released: false → true` 的条目、或新增条目 → 写 `alerts` 表并置 `works.needs_attention = true`，SSE 推送 `alert`；
3. 随后执行 `sync_work_location`：若新增的已播条目尚未入库，原本 `staged` 的作品会退回 `incomplete`；`library` 作品不受影响；
4. 前端仪表盘与导航铃铛显示未读提醒；「不完整」页对应作品高亮，提示重新扫描或忽略相应条目。

## 6. 用户操作

- 忽略/取消忽略单条目：`POST /api/works/{id}/items/{itemId}/ignore { ignored }`
- 忽略/取消忽略某季全部缺失集：`POST /api/works/{id}/seasons/{season}/ignore { ignored }`
- 中转站确认入库：`POST /api/works/{id}/confirm`、`POST /api/works/confirm`（批量）；开启「入库后自动同步」时，每个作品入库成功后立即进入按作品增量 STRM 队列（后台串行生成该作品 STRM，不做全量扫描），批量确认不再等整批结束后统一全量同步
- 手动刷新：`POST /api/works/refresh`

## 7. 代码位置

`backend/src/pipeline/works.rs`（`evaluate_work`、`set_item_ignored`、`set_season_ignored`、`confirm_work`、`sync_work_from_tmdb`）。
