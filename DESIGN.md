# Minductor 设计文档

本文档描述 Minductor MVP 的分层协议、工具模型、过滤语义、事件与操作模型、渲染、MCP 适配以及安全与演进路线。实现细节以源码为准：

- 游戏内桥接：`mod/src/minductor/{GameBridge,BridgeServer}.java`
- 共享类型与发现：`crates/protocol/src/lib.rs`
- 客户端与自动拉起：`crates/client/src/lib.rs`
- daemon：`crates/daemon/src/lib.rs`
- 渲染：`crates/render/src/lib.rs`
- CLI / MCP：`crates/cli/src/main.rs`、`crates/mcp/src/lib.rs`

## 1. 总体分层

```
MCP clients / CLI
      │  (HTTP loopback + bearer, JSON / NDJSON)
      ▼
minductord (tool registry + rendering + proxy)
      │  (HTTP loopback + bearer, JSON / NDJSON)
      ▼
Mindustry mod (game thread dispatcher + HTTP bridge)
```

每层职责：

1. **mod（Java）**：唯一能安全访问游戏状态的地方。所有查询与写动作都被投递到游戏线程（`GameBridge.call`），HTTP 线程只负责鉴权、解析、等待结果与流式输出。维护事件环形缓冲、操作表、discovery 文件。
2. **daemon（Rust）**：面向 agent 的高层能力层。维护 canonical 工具注册表、关键词搜索、profile/include/exclude 权限过滤、参数校验与工具结果包装、`view.render_map` 渲染、daemon 事件 hub（单上游 + ring buffer + 多订阅 fan-out），以及桌面帧 `view.get_frame` 解析。daemon 不持久化游戏状态，可随时重启。
3. **client（Rust）**：访问 mod 与 daemon 的强类型 HTTP 客户端，包含 `ensure_daemon` 自动拉起逻辑。
4. **CLI / MCP**：两种消费入口。CLI 面向人类/脚本，MCP 面向 agent 上下文。

## 2. Discovery 与认证

### 2.1 运行时目录与 discovery

协议实现遵循环境变量优先：

- mod：`MINDUCTOR_DISCOVERY`，否则 `$XDG_RUNTIME_DIR/minductor/bridge.json`，否则 `$XDG_STATE_HOME/minductor/bridge.json` 或 `~/.local/state/minductor/bridge.json`（不再回退 `/tmp`）。
- daemon：`MINDUCTOR_DAEMON_DISCOVERY`，否则 runtime 目录 `daemon.json`。
- `runtime_dir()` 依次使用 `XDG_RUNTIME_DIR/minductor`、`XDG_STATE_HOME/minductor`、`~/.local/state/minductor`。
- 开发期脚本通过 `scripts/dev-env.sh` 把 discovery/log 指到项目内 `.minductor/run` 与 `.minductor/logs`，约定见 `docs/DEVELOPMENT.md`。

discovery 文件内容（camelCase JSON）：

- `bridge.json`：`protocolVersion, modVersion, sessionId, token, host, httpPort, pid, mode, startedAt`
- `daemon.json`：`protocolVersion, version, pid, host, httpPort, token, startedAt`

写入方式：父目录 `0700`，先写同目录临时文件并设置 `0600`，再 `rename` 原子替换；退出时仅当文件仍属于当前进程（pid/token 或 sessionId 匹配）才删除，避免误删后来者。

### 2.2 认证与绑定

所有 `/v1` 端点要求 `Authorization: Bearer <token>`。token 由进程生成（mod 使用 SecureRandom，daemon 优先 `MINDUCTOR_DAEMON_TOKEN` 否则 `/dev/urandom` 32 字节 hex；mod 支持 `MINDUCTOR_TOKEN` 覆盖）。默认仅绑定 `127.0.0.1`，不启用 TLS（loopback 场景）；跨主机部署不在当前安全模型内。

## 3. mod HTTP API

Base URL：`http://{host}:{httpPort}`。错误响应：`{"error":{"code","message"}}`。

### 3.1 查询

| 端点 | 说明 |
| --- | --- |
| `GET /v1/health` | 协议/mod 版本、sessionId、pid、mode、headless、startedAt、tick、inGame、paused、gameVersion |
| `GET /v1/capabilities` | protocolVersion、modVersion、headless、actions 列表、endpoints 列表 |
| `GET /v1/state` | 游戏状态：inGame/paused/gameOver/tick/wave/waveTime/team/map{rules}/counts/core/resources/assistant |
| `GET /v1/tile?x=&y=` | 单个 tile：x,y,floor,overlay,block,solid,drop?,building? |
| `GET /v1/area?x=&y=&w=&h=&tiles=&buildings=&units=` | 区域快照：x,y,w,h,mapWidth,mapHeight,tiles[],buildings[],units[]（带 truncated 标志） |
| `GET /v1/content?type=blocks\|items\|liquids\|units&query=&limit=&offset=` | 内容目录检索，返回 total/offset/limit/count/truncated/items |
| `GET /v1/content/{type}/{name}` | 内容详情（block 额外含 requirements/尺寸/能力标志等） |
| `GET /v1/units?team=&limit=&offset=` | 存活单位分页 |
| `GET /v1/units/{id}` | 单个单位 |
| `GET /v1/buildings?team=&limit=&offset=` | 建筑分页（遍历 TeamData，包含刚建造的 sorter/conveyor 等全部建筑） |
| `GET /v1/buildings/{id}` | 单个建筑 |
| `GET /v1/logic/processors` | 逻辑处理器列表（id/block/坐标/team/codeLength/instructions/links/tag） |
| `GET /v1/logic/processors/{id}` | 处理器详情：code、linkList、variables（最多 128 个运行时 LVar） |
| `POST /v1/logic/processors/{id}/code` | `{code}`：先用 LAssembler 解析/组装校验（拒绝 InvalidStatement），再 `updateCode` 写入 |
| `POST /v1/logic/validate` | `{code, privileged?}`：仅编译校验，返回 `{valid, instructions}` 或 `{valid:false, code, error}` |
| `GET /v1/logic/memories` | memory cell/bank 列表（id/block/team/坐标/capacity） |
| `GET /v1/logic/memories/{id}` | 读取 memory cell/bank：capacity、numbers[]、objects[] |
| `POST /v1/logic/memories/{id}/write` | `{index, value}`：写入有限数值并清空对应 object 槽位 |
| `POST /v1/schematics/info` | `{base64, includeTiles?}`：解码 `.msch`，返回名称/尺寸/需求/标签/可选 tile 列表 |
| `POST /v1/schematics/create` | `{w,h,blocks,name?,description?}` 使用局部坐标生成 base64 蓝图，不修改地图。边长 1–128 格，最多 128 种建筑 |
| `POST /v1/schematics/export` | `{x,y,w,h,name?,description?}`：导出区域建筑为 base64 schematic |
| `GET /v1/tech?query=&limit=&offset=` | 科技树节点查询（content/需求/目标/children/parent/planet/unlocked） |
| `GET /v1/waves` | 波次状态与 `Rules.spawns` 的 SpawnGroup 列表 |
| `GET /v1/rules` | 规则快照（波次/单位上限/速度/模式/队伍/paused 等） |
| `GET /v1/logic/processors/{id}/links` | 处理器链接列表：`links[{index,name,x,y,valid,targetId?,targetBlock?,targetTeam?,targetType?}]` 与 `linkMap{name:index}` |
| `POST /v1/logic/processors/{id}/links` | `{links:[{x,y,name?}]}`：校验目标建筑/范围/重名，替换 links、重建 linkMap 并 `updateLinks()` |
| `GET /v1/tech` | 科技树节点（新增 `researched` 显式研究状态、`alwaysUnlocked`、`unlocked` 等） |
| `GET /v1/frame?format=png\|jpeg\|rgba&width=&height=` | 桌面 mod framebuffer 抓帧（headless 返回 501 unsupported）；返回 format/mimeType/data(base64)/bytes/width/height/sourceWidth/sourceHeight |
| `GET /v1/config/schema?buildingId=&x=&y=&block=` | 可配置方块 schema：acceptedTypes（item/liquid/block/unit/integer/boolean/string）、可用 options、currentConfig（供 action.configure 安全选择值） |
| `POST /v1/schematics/rotate` | `{base64, rotation(0..3)}` → `Schematics.rotate` 后重新编码，返回 base64 + 完整 info/tiles |

约束：area 的 `w,h > 0` 且必须在地图内，`w*h <= 32768`（`MAX_AREA_TILES`）；tile 越界返回 404；游戏线程等待超时返回 503 `game_timeout`。

### 3.2 动作

`POST /v1/actions` 接收平铺 JSON `{kind, ...args}`，返回 op JSON。支持的 kind：

- `move_to {x, y, tolerance?, timeoutTicks?}`：坐标为 tile 单位浮点数；会取消先前运行中的 move_to/attack/follow（`superseded`）。
- `stop`：停止控制器、清除 mining/攻击/跟随、取消运行中的 move_to/follow/attack/mine。
- `mine {x, y, untilAmount?, timeoutTicks?}`：整数 tile 坐标，校验可采掘/范围。
- `build {block, x, y, rotation?, config?, timeoutTicks?}`：校验合法放置、范围、可建造、资源/解锁；创建 BuildPlan。
- `build_batch {blocks,timeoutTicks?}` 使用世界坐标。每项为 `{block,x,y,rotation?,config?,count?,dx?,dy?}`，从锚点起按步长重复，展开后整批最多 256 个建筑。先检查占地、队列冲突、放置条件、距离、解锁状态和合计材料，全部通过后才入队。返回一个 opId。超时默认为 2400 tick，设为 0 可关闭。取消、超时或丢单会移除本次任务剩余的计划，已施工部分保留。
- `deconstruct {x, y, timeoutTicks?}`：校验可拆除，定位建筑 origin。
- `attack {unitId?|buildingId?|x,y, timeoutTicks?}`：拒绝攻击己方单位/建筑；目标被摧毁时 op done，位置攻击在 timeout 后 done，其他超时 failed（`timeout`）。
- `follow {unitId, distance?, timeoutTicks?}`：跟随目标直到取消/目标消失（`target_gone`）或超时；0 表示无超时。
- `configure {buildingId?|x,y, config}`：要求 configurable 且距离在 buildRange+2 tiles 内；config 可为 item/liquid/block 名、数字、布尔或字符串；调用 `building.configured(assistant, value)`。
- `withdraw {item, amount?, buildingId?|x,y?}`（默认 team core）：检查库存/助手 item 容量（单物品类型），从建筑移除并写入 `assistant.stack`。
- `deposit {amount?, buildingId?|x,y?}`（默认 team core）：检查携带量与目标容量，写入 `building.items` 并更新 `assistant.stack`。
- `command_units {command, x?, y?, unitIds?, team?}`：操纵 team 单位（默认排除 assistant/player，可指定 unitIds/team）；命令 move/stop/repair/rebuild/mine/assist，转换为 `CommandAI` 并通过 `UnitCommand`/`commandPosition` 下发。
- `set_stance {stance, unitIds?, team?}`：holdPosition/stop/holdFire/pursueTarget/patrol/ram/boost/mineAuto，通过 `CommandAI.setStance` 应用。
- `respawn {coreId?}`：移除旧 assistant 并在指定/默认 core（需 allowSpawn）生成新 body；相关运动/战斗/mine op 标记 `assistant_respawned`。
- `give {item, amount?}`、`spawn_unit {type?, team?, x?, y?, count?}`：仅当服务器环境变量 `MINDUCTOR_ENABLE_DEBUG=1` 时允许；单位生成使用 AIController，默认 crux dagger。
- `repair {buildingId?|x,y, timeoutTicks?}`：同队受损建筑修复；assistant 移动到 `buildRange` 内并调用原生 `Building.heal()`，以 `buildSpeed * buildSpeedMultiplier * rules.buildSpeed(team)` 计算速率，直到回满/超时/取消；已满血立即返回 `alreadyFull`。
- `research {name}`：查找内容与 TechNode，校验父节点前置（campaign 下要求已解锁/已研究，sandbox 下内容视为可用），按 `node.requirements`/`content.researchRequirements()` 计算成本；campaign 且非 infiniteResources 时从 core 扣除资源，sandbox/infiniteResources 时 `costWaived=true`；调用 `UnlockableContent.unlock()`、加入 `rules.researched`，并触发 `tech.researched` 事件；重复调用返回 `alreadyResearched`。
- `set_factory_plan {buildingId?|x,y, plan?|tier?|unit?}`：为 `UnitFactory`/`UnitAssembler` 选择生产计划（index/tier 或 unit 名）；Reconstructor 返回 `not_plan_configurable`（升级由 payload 单位决定）。
- `clear_factory_queue {buildingId?|x,y}`：校验同队/交互范围/建筑类型；UnitFactory 置 `currentPlan=-1`，UnitAssembler 清空 payload 队列与 progress；返回 `{before,after,cleared,factory}` 并触发 `factory.queue_cleared`；Reconstructor 返回 422 `not_supported`，其它建筑 422 `not_factory`。
- `pickup_payload {unitId?|buildingId?|x,y, timeoutTicks?}` / `drop_payload {x?,y?,rotation?,timeoutTicks?}`：assistant 直接使用原版 `mega` 单位类型（内置 `PayloadUnit`，`payloadCapacity=256`、`pickupUnits=true`、`allowedInPayloads=true`），既具备原生 payload 能力又不会向未装 mod 的客户端同步未知自定义单位类型；旧版隐藏自定义类型 `minductor-alpha` 仅保留注册用于旧存档类型 id 解析，世界加载时自动移除旧助手实体。pickup 校验 `instanceof Payloadc`/容量/同队/`playerControllable`-无关的乘员条件（unit AI + allowedInPayloads + pickupUnits；building canPickup/allowedInPayloads），移动至交互范围后调用原生 `Payloadc.pickup(unit/building)`；不接受自己（`cannot_pickup_self`）、异队/超容/不可拾取（`cannot_pickup`）、缺失目标（404）。drop 取最近 payload，校验地图边界/`Build.validPlace`（建筑，含旋转/不重叠）或 `Unit.canPass`（单位，含落点 tile），移动至精确落点（`World.toTile` 是 round，因此目标像素 = tile*tilesize + block.offset / 对单位 tile*tilesize）后调用原生 `dropLastPayload()`，失败返回 422 `invalid_drop`/`out_of_bounds`。op 返回 `payloadBefore/payloadAfter`（canCarry/payloadCapacity/payloadUsed/payloadCount/payloads[]），触发 `payload.picked`/`payload.dropped` 事件；timeout/cancel 可用。
- `deconstruct_area {x,y,w,h,allowPartial?,timeoutTicks?}`：区域限制 64x64/4096 tiles、最多 64 个建筑 origin；逐建筑 `Build.validBreak` + 已排队检查；`allowPartial=false` 遇无效目标 422 `invalid_target`，true 时跳过并列出 `skipped[{x,y,block,reason}]`；空区域立即 done count=0；op 返回逐项 `targets[{x,y,block,status}]`、`pending/skipped`，支持 timeout/取消（同类 op 清理 BuildPlan）。
- `repair_area {x,y,w,h,allowPartial?,timeoutTicks?}`：与 deconstruct_area 相同区域限制（64x64/4096 tiles、最多 64 个建筑 origin）；仅收集受损的同队建筑，健康建筑记入 `skipped`（`reason=full_health`），异队/无效建筑分别以 `wrong_team`/`invalid_building` 记入 skipped；`allowPartial=false` 仅对非 `full_health` 的 skipped 返回 422 `invalid_target`（健康建筑不阻塞）；无受损目标立即 done `count=0/repairedCount=0`；op 内逐个目标移动至交互范围并调用原生 `Building.heal(rate*delta)`（与 action.repair 同速率公式），完成后返回 `targets[{buildingId,x,y,block,healthBefore,healthMax,healthAfter,status}]`、`skipped`、`repairedCount`；触发 `repair.area.finished`，支持 timeout/cancel 且取消/超时保留已修复结果。
- `possess {unitId}`：校验 `rules.possessionAllowed`、同队、非自身、非玩家控制、`unit.type.playerControllable`；取消当前 assistant 活跃 op，保存原 assistant body/`AssistantController` 与目标原 controller，将 `assistant` 切换到目标并挂新 `AssistantController`；数据返回 `unitId/type/homeAssistantId/previousController`。
- `release`：取消活跃 op，恢复被附身单位原 controller/AI（或 resetController），恢复停靠的 home body 与其 controller（若 home 丢失则在 core 重新生成），返回 `assistantId/restoredController/restoredHome`；未附身返回 409 `not_possessing`。
- `damage_building {buildingId?|x,y, amount?}` / `set_health {buildingId?|x,y, health}`：仅 `MINDUCTOR_ENABLE_DEBUG=1`，用于修复测试。
- `set_rules {field...}`：仅 `MINDUCTOR_ENABLE_DEBUG=1`；白名单布尔（infiniteResources/waveTimer/waves/waveSending/airUseSpawns/wavesSpawnAtCores/attackMode/randomWaveAI/unitCapVariable/hideSpawns/disableUnitCap/possessionAllowed）、整数（unitCap 1..10000、winWave 0..100000）与数值（waveSpacing/initialWaveSpacing 0..100000；*Multiplier 0..100）；先整体校验再原子应用，未知字段/类型错误返回 400；触发 `rules.updated` 事件并返回 `{changed, rules}`（rules 与 `game.get_rules` 结构一致）。
- `schematic_place {base64, x, y, rotation?, instant?, timeoutTicks?}`：x,y 为 schematic 左上角（内部换算 Mindustry 中心坐标）；默认转 BuildPlan 队列并追踪目标；`instant=true` 需 `MINDUCTOR_ENABLE_DEBUG=1`，直接 `Schematics.place`。
- `pause` / `resume` / `start_wave`：立即完成。

`GET /v1/actions`、`GET /v1/actions/{id}`、`POST /v1/actions/{id}/cancel` 用于列表、轮询、取消。错误状态码：400 参数类、404 不存在、409/422 游戏规则/状态类、503 游戏线程超时。

### 3.3 事件与流

事件信封固定：

```json
{"seq": 1, "ts": 1797871688199, "tick": 1200, "type": "world.load", "data": {...}}
```

`seq` 单调递增，环形缓冲容量 2048（`MAX_EVENTS`），`oldestSeq` 可检测丢失。

- `GET /v1/events?since=&types=&timeoutMs=&max=`（`timeoutMs` clamp 到 30000，`max` clamp 1..500）：
  - `since < 0`：从当前最新游标开始（只看之后的事件）；
  - `since >= 0`：从该 seq 之后开始；`gap = oldestSeq > 0 && cursor < oldestSeq-1`；
  - 可长轮询至 `timeoutMs` 或凑够事件；返回 `latestSeq, oldestSeq, since, gap, count, more, events`。
- `GET /v1/stream?since=&types=&heartbeatMs=&maxSeconds=`：`application/x-ndjson`，每行一个事件信封；心跳类型 `heartbeat`；游标缺口先发 `stream.gap` 并跳到 `oldestSeq-1`；`maxSeconds=0` 表示无限；客户端断开时 Java 侧写异常即退出。
- 类型过滤：逗号分隔，支持 `*` 与后缀通配 `op.*`。

事件种类包括：`world.load`、`wave.start`、`block.built`、`block.broken`、`block.destroyed`、`unit.spawn`、`unit.destroy`、`core.change`、`game.over`、`assistant.spawn`、`op.created`、`op.progress`、`op.done`/`op.failed`/`op.cancelled`、`stream.gap`、`heartbeat`。

## 4. Op 模型

写操作采用异步操作记录（最多保留 512 条，`MAX_OPS`）：

```
{opId, kind, status, progress, createdAt, updatedAt, createdTick,
 code?, message?, data?}
```

- 创建时写 `op.created`，进度按 15% 步进触发 `op.progress`（节流），终态触发 `op.<status>`。
- 状态：`running` / `done` / `failed` / `cancelled`。
- 超时通过 `timeoutTicks` 控制（0 可禁用），失败时带 `code`（如 `timeout`、`assistant_lost`、`build_dropped`、`target_gone`、`out_of_bounds`）与 `message`。
- 取消会清理对应的 BuildPlan / mine / controller 状态。
- 幂等性：写操作不是严格幂等的；agent 应通过 `action.get` 或事件确认终态，避免重复下发 build/deconstruct。

## 5. Daemon API

所有 `/v1` 需要 Bearer token。错误响应统一为：

```json
{"ok": false, "error": {"code": "...", "category": "input|rule|game|transport|internal|auth", "message": "...", "retryable": false}}
```

成功工具响应是 `ToolResult`：

```json
{"ok": true, "text": "简洁摘要", "data": {...}, "image": {"mimeType":"image/png","data":"...","width":640,"height":480}}
```

`text` 给人类/MCP 模型读，`data` 给程序用，`image` 仅图片类工具使用。

### 5.1 路由

| 路由 | 说明 |
| --- | --- |
| `GET /v1/health` | daemon `{pid,version,uptimeSeconds,readOnly,rateLimit}`、默认 bridge 探测结果与事件 hub 状态、`sessions` 数量 |
| `GET /v1/sessions` | 多 bridge 会话列表：`{ok,count,defaultSession,sessions:[{id,sessionId,primary,discovery,connected,pid,mode,modVersion,map,inGame,paused,tick,hub}]}`（不暴露 token） |
| `GET /v1/tools?profile=&include=&exclude=` | 过滤后的工具列表 `{ok,count,profile?,tools:[ToolSpec]}` |
| `GET /v1/tools/search?q=&category=&limit=&profile=&include=&exclude=` | 不区分大小写关键词搜索，返回按 score 排序的 `ToolSearchHit[]` |
| `GET /v1/tools/{name}` | 工具详情 `{ok,tool}`；支持下划线转点号回退 |
| `POST /v1/tools/call` | body `ToolCallRequest{name,args,profile?,include?,exclude?,session?}`，返回 ToolResult 或错误；`session` 路由到对应 bridge，缺失/未知返回 404 `session_not_found` |
| `GET /v1/events?session=` | 从对应 bridge 的事件 hub 批量读取（默认主会话） |
| `GET /v1/stream?session=` | 对应 bridge 事件的 NDJSON 流（每 bridge 独立 hub，订阅者独立游标） |

错误状态映射：

- 400：JSON/参数错误、未知 profile、无效 input；
- 403 `tool_not_allowed`：profile/include/exclude 过滤拒绝；
- 404 `tool_not_found`：未知工具；
- 409/422：mod 返回的游戏状态/规则错误；
- 503：mod discovery/transport 不可用或 mod 返回 503；
- 500：内部/渲染失败；501：`view.get_frame` unsupported。

### 5.2 ToolSpec 与搜索

`ToolSpec = {name, category, summary, description, risk(read|write|admin), inputSchema, examples[]}`。

- 名称规范：`<category>.<action>`，全部小写下划线词（如 `world.query_area`、`view.render_map`）。
- `inputSchema` 是自制 JSON Schema 对象（`type/properties/required/additionalProperties`），供 MCP 客户端与 `api_describe` 使用。
- 搜索评分对 `name / category / summary / description` 及点号分段匹配：精确/包含、分类命中、摘要命中、描述命中及多 token 覆盖率加权，结果按 score 降序、名称升序稳定排序。

### 5.3 Profiles 与过滤语义

profile 定义允许的分类集合：

- `core` = session, game, events
- `builder` = core + world, entity, content, action, schematic, view
- `commander` = core + world, entity, content, action, military, schematic, view
- `logic` = core + world, content, logic, schematic
- `vision` = core + world, view
- `full` = session, game, world, entity, content, action, military, events, view, logic, schematic
- `admin` = full + debug

过滤公式：

```
allowed(tool) = profile_allows(category)
             AND (include empty OR any include pattern matches tool)
             AND NOT any exclude pattern matches tool)
```

- 未指定 profile = 不限制 profile；指定未知 profile = 400。
- include/exclude 支持逗号分隔字符串，匹配：精确工具名、分类名、`*`、`前缀.*`。
- `/v1/tools/call` 携带 `profile/include/exclude` 时独立执行同样过滤，不能通过调用绕过工具列表过滤（403 `tool_not_allowed`）。

### 5.4 工具清单

| 工具 | 分类 | risk | 关键参数/返回 |
| --- | --- | --- | --- |
| `session.ping` | session | read | daemon pid/version |
| `game.get_state` | game | read | mod `/v1/state` |
| `game.pause` / `game.resume` / `game.start_wave` | game | write | 立即动作 op |
| `game.get_waves` | game | read | 波次状态 + spawn groups |
| `game.get_rules` | game | read | 规则快照 |
| `world.get_tile` | world | read | `{x,y}` → tile |
| `world.query_area` | world | read | `{x,y,w,h,tiles?,buildings?,units?}` → area |
| `entity.list_units` | entity | read | `{team?,limit?,offset?}` |
| `entity.get_unit` | entity | read | `{id}` |
| `entity.list_buildings` | entity | read | `{team?,limit?,offset?}` |
| `entity.get_building` | entity | read | `{id}` → 含 rotation/dead/status/configurable/category、`power{status,links,stored,capacity,produced,needed,satisfaction}`、impact-reactor `warmup` 与工厂 `factory`（plan/plans/progress/queue） |
| `entity.get_config_schema` | entity | read | `{buildingId?\|x,y?,block?}` → acceptedTypes/options/currentConfig |
| `content.list` | content | read | `{type?,query?,limit?,offset?}` |
| `content.get` | content | read | `{type,name}` |
| `content.tech_tree` | content | read | `{query?,limit?,offset?}` |
| `action.move_to` | action | write | `{x,y,tolerance?,timeoutTicks?}` |
| `action.build` | action | write | `{block,x,y,rotation?,config?,timeoutTicks?}` |
| `action.build_batch` | action | write | `{blocks,timeoutTicks?}` |
| `action.deconstruct` | action | write | `{x,y,timeoutTicks?}` |
| `action.mine` | action | write | `{x,y,untilAmount?,timeoutTicks?}` |
| `action.stop` | action | write | 停止助手 |
| `action.configure` | action | write | `{buildingId?\|x,y, config}` |
| `action.withdraw` | action | write | `{item, amount?, buildingId?\|x,y?}` |
| `action.deposit` | action | write | `{amount?, buildingId?\|x,y?}` |
| `action.respawn` | action | write | `{coreId?}` |
| `action.repair` | action | write | `{buildingId?\|x,y, timeoutTicks?}` → 原生 heal 至满血/超时/取消 |
| `action.research` | action | write | `{name}` → 校验前置/扣费/解锁，返回 researched/costWaived/deducted |
| `action.set_factory_plan` | action | write | `{buildingId?\|x,y, plan?\|tier?\|unit?}` → UnitFactory/UnitAssembler 计划 |
| `action.clear_factory_queue` | action | write | `{buildingId?\|x,y}` → 清空 UnitFactory/UnitAssembler 队列并返回 before/after |
| `action.pickup_payload` | action | write | `{unitId?\|buildingId?\|x,y, timeoutTicks?}` → 原生 Payloadc 拾取单位/建筑并校验容量/范围 |
| `action.drop_payload` | action | write | `{x?,y?,rotation?,timeoutTicks?}` → 校验落点后原生 dropLastPayload，返回 before/after |
| `action.deconstruct_area` | action | write | `{x,y,w,h,allowPartial?,timeoutTicks?}` → 区域批量拆除（≤64 targets，逐项结果/skipped） |
| `action.repair_area` | action | write | `{x,y,w,h,allowPartial?,timeoutTicks?}` → 区域批量修复己方受损建筑（≤64 targets，真实回血+逐项 healthBefore/After） |
| `action.possess` | action | write | `{unitId}` → 附身同队可操控单位（rules.possessionAllowed），保存 home body/原 controller |
| `action.release` | action | write | `{}` → 恢复原 controller/AI + 恢复或重生 assistant body |
| `action.get` | action | read | `{opId\|op_id}` |
| `action.cancel` | action | write | `{opId\|op_id}` |
| `action.list` | action | read | 最近操作 |
| `military.attack` | military | write | `{unitId?\|buildingId?\|x,y, timeoutTicks?}` |
| `military.follow` | military | write | `{unitId, distance?, timeoutTicks?}` |
| `military.command_units` | military | write | `{command, x?,y?,unitIds?,team?}` |
| `military.set_stance` | military | write | `{stance, unitIds?,team?}` |
| `logic.list_processors` | logic | read | 处理器列表 |
| `logic.get_processor` | logic | read | `{id}` → code/links/variables |
| `logic.set_code` | logic | write | `{id, code}` |
| `logic.get_links` | logic | read | `{id}` → links（含目标建筑解析）+ linkMap |
| `logic.set_links` | logic | write | `{id, links:[{x,y,name?}]}` → 校验范围/重名并重建 linkMap/executor links |
| `logic.validate_mlog` | logic | read | `{code, privileged?}` |
| `logic.list_memories` | logic | read | memory cell/bank 列表 |
| `logic.read_memory` | logic | read | `{id}` → capacity/numbers/objects |
| `logic.write_memory` | logic | write | `{id,index,value}` |
| `schematic.info` | schematic | read | `{base64,includeTiles?}` |
| `schematic.create` | schematic | read | `{w,h,blocks,name?,description?}` |
| `schematic.export` | schematic | read | `{x,y,w,h,name?,description?}` → 保留 rotation/config；按 schematicPriority 排序（电力节点最后）以在 instant 放置时恢复 Point2[] 连线 |
| `schematic.rotate` | schematic | read | `{base64, rotation 0..3}` → 旋转后 base64 + info/tiles |
| `schematic.diff` | schematic | read | `{a, b}` → added/missing/changed(block/rotation/config)+dimensions/counts |
| `schematic.place` | schematic | write | `{base64,x,y,rotation?,instant?,timeoutTicks?}` |
| `debug.give` | debug | admin | `{item, amount?}`（需 MINDUCTOR_ENABLE_DEBUG=1） |
| `debug.spawn_unit` | debug | admin | `{type?,team?,x?,y?,count?}`（需 MINDUCTOR_ENABLE_DEBUG=1） |
| `debug.damage_building` | debug | admin | `{buildingId?\|x,y, amount?}`（需 MINDUCTOR_ENABLE_DEBUG=1） |
| `debug.set_health` | debug | admin | `{buildingId?\|x,y, health}`（需 MINDUCTOR_ENABLE_DEBUG=1） |
| `game.set_rules` | debug | admin | 白名单规则字段（需 MINDUCTOR_ENABLE_DEBUG=1 且 admin profile）→ 更新后的 rules 快照 |
| `events.watch` | events | read | `since?,types?(string\|array),timeoutMs?,max?` |
| `view.render_map` | view | read | `x?,y?,w?,h?,scale?,format?,grid?,highlightAssistant?` |
| `view.get_frame` | view | read | `format?=png\|jpeg\|rgba,width?,height?`（桌面抓帧；headless 501 unsupported） |
| `view.get_frame` | view | read | 501 unsupported（headless） |

`view.render_map` 细节：先调用 `game.get_state` 获取地图尺寸与 assistant/core 中心；默认 `w=40,h=30`，中心对齐后 clamp 到地图范围与 400 上限；调用 mod `/v1/area` 获取 tiles/buildings/units，反序列化为 `AreaSnapshot` 后渲染：

- `png`：`ToolResult.image {mimeType:"image/png", data: base64, width, height}`，`data` 含 `x,y,w,h,scale,format,width,height,bytes`；
- `svg`：`data.svg` 为自包含 SVG；
- `ascii`：`data.ascii` 与 `text` 均为 ASCII 图；
- 未知 format → 400；渲染校验失败 → 400。

### 5.4.1 安全与限流（daemon）

- **只读模式**：`--read-only` / `MINDUCTOR_DAEMON_READ_ONLY=1`。所有 risk 为 `write` 或 `admin` 的工具调用在 spec 解析后立即返回 403 `{"error":{"code":"read_only","category":"rule","retryable":false}}`（在配额消耗前）；`/v1/tools` 响应带 `readOnly`，`/v1/health` 的 `daemon.readOnly` 暴露状态。CLI `daemon/up`、MCP `--read-only` 可透传/校验。
- **速率限制**：`MINDUCTOR_DAEMON_RATE_LIMIT=<requests>/<seconds>` 或 `--rate-limit`。滑动窗口限流仅作用于通过只读/权限检查后的 `/v1/tools/call`；超限返回 429 + header `Retry-After: <seconds>` + `{"ok":false,"error":{"code":"rate_limited","category":"rule","message":"...","retryable":true}}`；`/v1/health`、`/v1/sessions`、`/v1/events`、`/v1/stream`、`/v1/tools` 列表/搜索不受限。`RateLimiter` 使用可注入时钟做单元测试。
- **scoped token**：可选 `MINDUCTOR_DAEMON_TOKENS` JSON 或 `MINDUCTOR_DAEMON_TOKENS_FILE`：
  ```json
  [{"token":"tok-ro","profile":"builder","include":["game.*"],"exclude":["action.*"],"readOnly":true,
    "rateLimit":"1/2","sessions":["mock-session-0001","mock-bridge"]}]
  ```
  每项映射到独立 `TokenScope{is_master:false, profile,include,exclude,read_only, rate_limit, sessions}`；discovery 中主 token 始终 `is_master=true` 完整权限（向后兼容），只有主 token 可调用 `POST /v1/sessions/refresh`。认证中间件按 token 解析 scope 并注入请求扩展；工具列出/搜索/描述/调用同时应用 token scope 与请求自带 profile/include/exclude 的交集，scoped `readOnly` 等同全局只读；权限拒绝消息携带 scope/filter 描述（profile/include/exclude）便于排查。`rateLimit` 为每 token 独立滑动窗口（在全局限流之前检查，返回 429 + Retry-After）；`sessions` 限制可路由/可见的会话（`/v1/sessions` 已按 scope 过滤，`/v1/tools/call`、`/v1/events`、`/v1/stream` 对未授权会话返回 403 `session_not_allowed`，且该检查在限流计数之前）。非法/重复 token、未知 profile 或非法 rateLimit 在 daemon 启动时报错。
- **错误类别**：`input/rule/game/transport/internal/auth`；限流、只读、session_not_allowed、forbidden 均为 `rule` 类，便于 agent 区分参数/游戏/策略错误。

### 5.5 事件 hub（daemon）

daemon 支持多 bridge：默认路径来自 `MINDUCTOR_DISCOVERY`，或通过 `MINDUCTOR_BRIDGES`（逗号分隔文件） / `MINDUCTOR_BRIDGES_DIR`（扫描 `*.json`）配置多个 discovery。每个 bridge 拥有独立的 `EventHub` 与上游任务 `run_upstream_for_path`；主会话（列表第一项）保持所有旧接口默认行为。

- 会话解析：`session` 参数可为 discovery 中的 `sessionId`、discovery 文件 stem（如 `mock-bridge`）或 `default`；`ToolCallRequest.session`、`/v1/events?session=`、`/v1/stream?session=` 均按此路由。工具 dispatch 通过 tokio task-local `CURRENT_MOD` 注入对应 `ModClient`，因此所有查询/动作/渲染工具自动作用在选定 bridge 上；`events.watch` 使用对应 bridge 的 hub。`GET /v1/sessions` 实时读取每个 discovery + 1.2s 超时 health 探测，返回 sessionId/pid/mode/map/connected/hub 状态（scoped token 仅看到允许的会话，并返回 `tokenSessions`）。
- **热加载**：`BridgeRegistry` 保留显式路径列表与可选的 `MINDUCTOR_BRIDGES_DIR`；后台任务按 `MINDUCTOR_BRIDGE_REFRESH_MS`（默认 1000ms）周期扫描存在的显式文件与/或目录下 `*.json`，底层的 `refresh()` 也在启动时与 `POST /v1/sessions/refresh`（仅主 token）同步调用：
  - 新出现的路径创建 `BridgeEntry`（新 EventHub + 上游任务）并加入路由/`/v1/sessions`；
  - 消失的路径中止上游任务、调用 `hub.mark_removed()`（活动 SSE 流终止、状态标记 removed）并从 entries 移除（路由返回 404 `session_not_found`）；
  - 已存在路径 mtime 变化时中止旧上游任务、标记 upstream 重连并在同一 hub 上重启 `run_upstream_for_path`（同 session 续传，session 变化由 hub 重置/发 gap）；
  - 主路径优先保持 primary 标记，主路径移除后自动回退到首个可用会话；无任何会话时 health 返回 connected=false，工具调用返回 503 `no_bridge`。
- 单上游任务 `run_upstream_for_path` 持续连接 mod `/v1/stream?since=...`，把事件写入内存 ring（容量 4096）。`/v1/events`、`/v1/stream`、`events.watch` 工具全部从对应 hub 读取：

- **游标/回放**：`since<0` 从当前 `latestSeq` 之后开始；`since>=0` 从该 seq 之后开始；`since=0` 可回放 ring 内最旧到最新事件。`gap` 在 `oldestSeq > 0 && cursor < oldestSeq-1` 时为 true。
- **多订阅 fan-out**：每个 `/v1/stream` 订阅者有独立任务、游标与有界 channel；客户端断开时任务结束。慢客户端只在自身 channel 上阻塞，不影响上游 mod 流或其它客户端；若落后 ring，会先收到 `stream.gap`（`reason: buffer_overflow`）并跳到 `oldestSeq-1`。
- **session 感知**：hub 从 bridge discovery 的 `sessionId` 识别 mod 会话。会话变化时清空 ring、seq 归零并递增 `sessionGeneration`；已有订阅者下一次唤醒会收到 `stream.gap`（`reason: session_changed`、`previousSessionId`、新 `sessionId`），随后从新会话 seq 从头续传。事件、心跳、gap、批量响应均带 `sessionId`。
- **重连/退避**：上游异常断开后按 500ms→5s 指数退避重连；同会话从 hub `latestSeq` 续传（mod ring 会补发遗漏或 gap），新会话从 0 开始。
- **心跳/过滤**：每个订阅者独立按 `heartbeatMs` 产生 `heartbeat`；`types` 支持逗号分隔和 `.*` 后缀通配。
- **可观测性**：`GET /v1/health` 的 `events` 字段返回 `sessionId/sessionGeneration/latestSeq/oldestSeq/buffered/upstreamConnected/upstreamError`。
- `events.watch` 工具与 HTTP `/v1/events` 共用 `EventHub::batch`（长轮询 `timeoutMs`、类型过滤、max/more）。

## 6. 示意渲染

`crates/render` 提供稳定公开 API：`AreaSnapshot/TileInfo/BuildingInfo/UnitInfo`、`RenderFormat`、`RenderOptions`、`RenderError`、`dimensions()`、`render_png/svg/ascii()`。

### 6.1 坐标与校验

- tile 坐标为绝对坐标；viewport 为 `x..x+w` / `y..y+h`；像素原点左上。
- tile `(x,y)` 对应像素 `((x-area.x)*scale, (y-area.y)*scale)`；单位使用 tile 浮点坐标。
- 校验：`w/h > 0`；`w,h <= 400`；`scale` clamp 4..32；像素宽高 `<= 1600`，否则 `Invalid`。
- 空数据/缺字段/NaN/越界安全忽略，不 panic。

### 6.2 色彩与图元

- 地形按 floor 名子串确定性配色（水蓝、沙黄、草绿、雪/冰浅色、石/玄武岩灰、土灰棕、熔岩橙红、space 近黑等），未知名称用 FNV-1a hash 生成稳定 RGB。
- 矿石：`overlay` 非空且非 air，或存在 `drop` 时按矿石名配色（copper orange、lead purple-gray、titanium cyan/blue、thorium magenta、coal dark、scrap gray、beryllium green、tungsten teal、crystal violet，其余 hash），在 tile 内绘制确定性斑点。
- 静态块：tile.block 非空/air/construct 且未被任何建筑 footprint 覆盖时，绘制深色块 + 边框 + 斜线。
- 建筑：按 origin + size 生成 footprint，size 降序绘制；填充为队伍色与 block hash 混色，边框队伍色，core 更亮并有双层边框，disabled 变暗，受损画顶部血条。
- 单位：跳过 dead；队伍色圆（flying 用三角）；assistant 在 `highlight_assistant` 时加亮黄环 + 白点；受损画小血条；`scale >= 4` 至少 2px 半径。
- PNG：`#101418` 不透明深色背景，`image::RgbaImage` 编码为 PNG（确定性）。
- SVG：合法自包含 `<svg>`，`viewBox="0 0 width height"`，等价 tile/建筑/单位图元，建筑/单位带 `<title>` tooltip（type/id/team/坐标/血量等），XML 转义，无外部资源。
- ASCII：w 列 h 行：水 `~`、矿 `*`、墙/静态块 `#`、core `C`、其他建筑 `B`、assistant `@`、其他友方 `u`、敌方 `e`（非 sharded 近似）、地面 `.`；行用 `\n` 连接；assistant 覆盖优先级最高。

### 6.3 桌面真实帧（view.get_frame）

- headless 路径：mod `frameJson()` 检查 `Vars.headless || Core.graphics == null` 直接返回 501 `unsupported`，daemon 将 501 映射为 `ToolError::unsupported`，不尝试 GL。
- 桌面路径（代码已实现，编译验证；无 DISPLAY 环境未实测）：mod `GET /v1/frame` 在游戏线程调用 `ScreenUtils.getFrameBufferPixmap(0,0,fw,fh)` 捕获当前 framebuffer，按请求 `width/height` 用 `Pixmap.draw` 缩放（clamp 1..4096、总像素 ≤16M），`flipY()` 转为左上原点；`png` 用 `PixmapIO.writePngBytes`，`jpeg` 用 `BufferedImage`+`ImageIO`，`rgba` 返回原始像素数组；结果以 base64 + `mimeType/width/height/bytes/sourceWidth/sourceHeight` 返回。
- daemon `view.get_frame` 调用 `ModClient::frame(format,width,height)`；PNG/JPEG 构造 `ToolResult.image`，raw RGBA 只返回 `data`。`frame_result_from_mod` 有单元测试覆盖 PNG image 构造、raw RGBA 与缺字段错误。需求分辨率为输出缩放而非裁剪。

## 7. 客户端与自动拉起

`ModClient` / `DaemonClient` 从 discovery 读取 base URL + token：

- 连接超时 ~2s，普通请求总超时 35s/40s，流式请求使用独立无总超时的 client。
- 错误枚举：`Discovery`、`Io`、`Http(reqwest)`、`Api{status,code,category,message,retryable}`、`Parse`，实现 `Display + Error`。
- `open_stream` 返回 `reqwest::Response`，调用方通过 `bytes_stream()` 消费 NDJSON。

`ensure_daemon()`：先读 daemon discovery 并探测 `/v1/health`；失败则按 `MINDUCTOR_DAEMON_BIN` → 当前可执行文件同目录 `minductord` → `PATH` 查找二进制，以 stdin=null、stdout/stderr 追加到 `daemon_log_path()` 方式拉起，每 200ms 轮询 discovery + health，最多 ~8s；进程提前退出或超时会返回包含日志路径的清晰错误。

## 8. MCP 适配（stdio + Streamable HTTP）

`crates/mcp` 自实现最小 JSON-RPC 2.0 协议层，不引入外部 MCP 框架；同一 `Server`/`handle_message` 同时服务 stdio 与 Streamable HTTP，profile/include/exclude/mode 过滤完全复用。

### 8.1 Streamable HTTP 传输

`minductor mcp --http [--bind 127.0.0.1] [--port 8765] [--token ...]`（独立二进制 `minductor-mcp --http ...` 同理）：

- **POST /mcp**：解析单个 JSON-RPC 对象。`initialize` 创建会话并返回 `Mcp-Session-Id` 响应头；后续请求必须携带该头（缺失 400，未知/已终止 404）。通知（`notifications/initialized`）返回 202 无 body。响应内容协商：默认 `application/json`；`Accept` 仅含 `text/event-stream` 或 `?stream=1` 时返回 `text/event-stream`（`event: message\ndata: {...}\n\n`）。JSON-RPC/工具错误按协议返回（工具错误为 result.isError）。
- **GET /mcp**：校验会话后返回 SSE 流（`: connected` / `: keepalive` + 服务端主动推送的 `event: message` 通知），`?maxSeconds=N` 限制时长，客户端断开即结束。
- **DELETE /mcp**：关闭并移除会话（中止订阅任务、清理监听），返回 204；再使用旧会话返回 404。
- **资源订阅（HTTP 会话）**：`initialize` 在 HTTP 下返回 `capabilities.resources.subscribe=true`；`resources/subscribe` / `resources/unsubscribe` 支持 `minductor://events` 与 `minductor://state`，并校验对应工具（`events.watch` / `game.get_state`）在当前 profile/include/exclude 下允许，否则返回 -32003。
  - events 后台任务连接 daemon `/v1/stream`（since=-1，断线退避重连并按最后 seq 续传），每个事件发送 `notifications/resources/updated {uri}` 与 `notifications/message`（logger `minductor.events`，data 含 uri/seq/tick/type/summary 截断）；
  - state 后台任务每秒调用 `game.get_state`，与上一指纹比较，变化时发送更新与 `minductor.state` 摘要；
  - 每会话广播 channel 容量 128；慢客户端 Lagged 时收到 `notifications/resources/updated`（`reason:"lagged", skipped:N`）提示重读资源，不阻塞其它会话/上游；unsubscribe 立即 abort 任务；DELETE 会话 close 会发送 `notifications/minductor/session_closed`、中止任务并使 GET SSE 结束；2 小时空闲会话在新建会话时清理。
  - stdio 模式不提供主动订阅（`resources/subscribe` 返回 -32601）。
- **鉴权**：`--token` 或 `MINDUCTOR_MCP_TOKEN` 设置后要求 `Authorization: Bearer <token>`（失败 401 + `WWW-Authenticate: Bearer`）；无 token 时仅允许 loopback bind，非 loopback 启动直接拒绝；`GET /health` 用于就绪检查。
- 会话表内存存储（最近使用时间，2 小时空闲清理），支持 initialize/tools/resources/prompts/ping 全部方法。

### 8.2 stdio 适配

`run_stdio` 保持换行分隔 JSON-RPC 2.0，不引入外部 MCP 框架：

- 启动时 `ensure_daemon()` 并按 `--profile/--include/--exclude` 拉取工具列表缓存；运行时调用仍携带同样过滤参数由 daemon 强制校验。
- 名称映射：canonical 点号 → MCP 暴露下划线；`api_*` 的 name 参数接受点号与下划线两种形式。
- 模式：`search` 仅元工具；`hybrid` 元工具 + hot tools（仅在 profile 允许时暴露）；`direct` 元工具 + 全部允许工具。
- JSON-RPC 方法：
  - `initialize`：回显客户端 `params.protocolVersion` 或 `"2024-11-05"`；返回 `capabilities{tools:{listChanged:false},resources:{subscribe:false,listChanged:false},prompts:{listChanged:false}}`、`serverInfo{name,version:"0.1.0"}`、`instructions`（搜索优先用法）。
  - 通知（无 `id`，如 `notifications/initialized`）静默忽略；`ping -> {}`；`tools/list`；`tools/call -> {content:[...], isError}`。
  - 工具执行错误以 `isError:true` 的 text content 返回，**不**转为 JSON-RPC error；未知方法返回 `-32601`；JSON 解析失败 `-32700`。
- 结果 content 文本包含 `result.text` + `data` 的紧凑 JSON（有 data 时）；存在 image 时追加 `{type:"image",data,mimeType}`。
- stdout 只输出协议 JSON，所有日志写 stderr。
- 资源：`minductor://guide`（使用指南 markdown）、`minductor://tools`（当前允许工具索引 JSON）、`minductor://state`（实时 `game.get_state`）、`minductor://events`（`events.watch since=0 max=50`）；`resources/read` 对 live 资源按当前 profile/include/exclude 调用 daemon 工具并在不允许时返回错误。
- Prompt：`prompts/list` 提供 `mindustry_task`（参数 `goal`），`prompts/get` 返回带搜索优先流程与当前 profile/mode 的 user message。

## 8.2 单端口复用（HTTP 挂载到游戏端口）

- 动机：部分 hosting 面板只开放一个公网端口（如游戏的 30601），希望同时提供 minductor HTTP bridge。
- 实现：`MINDUCTOR_MOUNT_GAME_PORT=1` 时，mod 在 `init()`（Mindustry 绑定端口之前）启动 127.0.0.1 临时端口上的 `BridgeServer`，通过反射将 `ArcNetProvider.server` 替换为 `MuxServer`（复制原 server 的 serializer/buffer 配置、multicast、discoveryHandler、listeners、connectFilter）：
  - 游戏端口仍由原 ArcNet 配置直接绑定（TCP+UDP 均为公共端口，UDP 完全原生无代理）；
  - `MuxServer.bind` 取消 selector 上的 OP_ACCEPT key，改用独立 accept 线程在公共端口接收连接；
  - 每个新 TCP 连接分类线程最多等待约 200ms 观察首个 HTTP 方法前缀：HTTP 匹配则设置 blocking 并通过 loopback 转发到内部 HTTP bridge（只影响 HTTP 客户端）；若 200ms 内无数据（游戏客户端在收到 RegisterTCP 前不会发送应用数据）或首字节不是 HTTP，则将**原始 SocketChannel 原样**通过反射调用 `arc.net.Server.acceptOperation(channel)` 交回 ArcNet（在服务器 update 线程 drain 队列执行），因此游戏连接保留真实客户端源 IP/端口和 socket，无任何中转；
  - 启动完成后重写 discovery，`httpPort` 指向公共游戏端口（`MINDUCTOR_BIND` 作为 host 字段），daemon/MCP 无需修改即可连接。
- 限制：依赖对 `ArcNetProvider.server`、`arc.net.Server` 私有字段和 `acceptOperation` 的反射，版本敏感；TCP 首包分类使游戏连接握手最多增加约 200ms（HTTP 立即识别）；若客户端在游戏握手前发送非 HTTP 数据会被关闭；HTTP 仍走 loopback 代理但不影响游戏 IP；HTTP 仍需 discovery token 鉴权。
- 验证：`scripts/mount-smoke.sh`（端口复用 HTTP health + 游戏 RegisterTCP 首包 + daemon `game.get_state`）以及 `MINDUCTOR_MOUNT_GAME_PORT=1` 下完整 e2e 30 项通过；额外从 `127.0.0.2` 建立游戏 TCP 连接验证服务端观察到的源 IP 为 `127.0.0.2`（真实透传）；默认独立端口路径继续由常规 e2e 覆盖。

## 8.3 桌面真实帧尝试记录

- Payload 限制：`action.drop_payload` 固定丢弃 payload 序列最后一个（原生 `dropLastPayload`），返回 `payloadAfter/payloadsAfter` 剩余列表；未提供任意 `index` 选择，也未针对 ground payload source（如 PayloadSource 特殊交互）实现单独动作，按原生 Payloadc 通用入口处理可拾取建筑/单位。
- 当前 CI/开发机无 `Xvfb`/`xvfb-run`，工具链只有 `server-release.jar`（无桌面 Mindustry jar），故未能进行桌面 GL/framebuffer 实测；headless 下 `view.get_frame` 仍固定 501，桌面代码路径（`/v1/frame` + ScreenUtils/Pixmap + daemon 解析）保持编译与单测通过。在有 DISPLAY/Xvfb 与桌面 jar 的环境可按 mod `GET /v1/frame?format=png` 与 `minductor api call view.get_frame` 验证。

## 9. TUI 调试控制台

`minductor tui [--refresh-ms 100..5000] [--width N] [--height N]` 基于 ratatui + crossterm，代码位于 `crates/cli/src/tui/{mod.rs,core.rs,ui.rs}`，仅依赖 daemon HTTP/Tool API，不直接访问 mod。

- **布局**：Header（daemon/mod 状态、地图/模式/wave/tick/team、paused、assistant 与资源摘要）+ 地图面板 + Sidebar（`Details`/`Actions`/`Events`/`Tools`/`Help`）+ Footer（快捷键、stream 状态、tools/ops/events 计数）；窄屏自动纵向堆叠。
- **地图**：由 `game.get_state` + `world.query_area` 周期刷新；地形配色、矿点、静态墙、建筑分类符号与队伍色、core 双层高亮、单位 `@●◆`、光标反显、图例；支持光标推边平移与视口缩放。
- **异步事件循环**：输入线程 + refresh worker（单飞+待刷新；请求超时）+ 事件流后台任务（`/v1/stream`，since 游标、指数退避重连）+ 写操作/工具调用/渲染后台任务；写操作结果通过 Toast/Output 浮层展示，不会阻塞 UI 渲染。
- **交互**：方向键/WASD 移动光标、`+/-`/PgUp/PgDn 缩放、`g`/`c` 居中 assistant/core、Tab/Shift-Tab/1..5 切面板、`j/k` 列表滚动、`:`/`/` 工具搜索面板（实时评分过滤、预填/编辑 JSON 参数、调用并显示结果）、`m/b/x/i` 快捷动作、`p` 暂停恢复、`n` 起波确认、`s` 调用 `view.render_map` 保存 PNG/SVG/ASCII 到 `.minductor/artifacts/`、`?` Help、`q`/Ctrl-C 退出。
- **鼠标**：地图左键点击选格、地图滚轮缩放、点击 Sidebar tabs 切面板、Sidebar/浮层滚轮滚动；进入/退出终端时正确启用/禁用 mouse capture；布局计算与 hit-test 共用同一几何函数。
- **健壮性**：终端 Drop/panic hook 恢复 alternate screen/raw mode；非 TTY 报错非零退出；终端尺寸变化与小屏不 panic；单元测试使用 ratatui `TestBackend` 覆盖布局/配色/文本输入/事件过滤/光标平移缩放/panel 流程/鼠标点击与滚轮 12 项，`scripts/e2e.py` 通过 PTY 做真实启动与 `q` 退出冒烟。

## 10. 安全模型

- 默认只监听 loopback；token 随机生成、文件权限 `0600`、父目录 `0700`；所有端点强制 Bearer 鉴权。
- profile/include/exclude 是权限边界而非仅 UI 提示：列表/搜索/描述/调用都会校验；写工具标注 `risk=write`，`admin` 保留给危险/调试操作；`debug.*` 额外要求 mod 侧 `MINDUCTOR_ENABLE_DEBUG=1`，默认拒绝并返回 403 `debug_disabled`。
- daemon 只读模式、工具调用滑动窗口限流（429 + Retry-After）、scoped token（profile/include/exclude/readOnly）与主 token 兼容；健康检查/事件流不受限流影响。
- daemon 不执行任意游戏代码，只转发白名单动作；mod 对坐标、范围、资源、解锁、放置合法性做游戏侧校验；`game.set_rules` 仅 admin/debug 且白名单字段校验。
- 风险点与缓解：loopback 上的其他本机进程若可读 discovery 即可获得 token，因此依赖用户目录权限；跨节点/多租户部署仍需网关鉴权、TLS 与配额策略（当前未实现）。

## 11. 路线图

- **桌面真实帧**：桌面 mod `/v1/frame` 与 daemon `view.get_frame` 代码路径已完成编译验证，待有 DISPLAY/GL 的桌面机器实测；headless 保持 501。
- **流式进阶**：状态/区域增量订阅（delta）、MCP HTTP 会话持久化/多节点；多 bridge 路由与每 bridge 独立 hub 已实现（静态发现路径）。
- **更多动作**：工厂队列插入/取消、payload/物流细粒度操作；`possess/release`、白名单 `game.set_rules`（debug/admin）、schematic 旋转/差异已实现。
- **蓝图进阶**：schematic 旋转/差异对比/成本校验/批量放置策略与结构搜索。
- **mlog 进阶**：display/links 可视化、代码模板、跳转/指令级严格校验与调试器。
- **工程化**：CI 已覆盖 fmt/clippy/test/隔离 e2e（`.github/workflows/ci.yml`）；后续可加发布包/校验和、许可证确认。
