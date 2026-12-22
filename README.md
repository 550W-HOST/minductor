# Minductor

Minductor 是给 Mindustry（开源塔防/自动化 RTS，Java/libGDX）用的 **agent 控制面**：在游戏内运行一个薄 Java mod，通过 loopback HTTP 暴露世界查询、操作队列、事件流；外部 Rust daemon 做工具注册、搜索、过滤、编排与示意渲染；Rust CLI 与 MCP stdio server 把这些能力提供给人类和 AI agent。

核心原则：

- **搜索优先**：MCP 默认提供 `api_search` / `api_describe` / `api_invoke` 元工具，避免把大量工具一次性塞进上下文。
- **薄桥接**：游戏内 mod 只负责游戏线程上的状态查询与动作执行，不承载复杂的 agent 逻辑。
- **headless 可用**：地图示意渲染（PNG/SVG/ASCII）完全由 Rust 生成，不依赖桌面游戏或游戏素材。
- **可组合**：mod HTTP API、daemon 工具 API、CLI、MCP 分层清晰，用户可通过启动参数选择 profile 与暴露模式。

## 架构

```
┌──────────────────────────── Mindustry (Java 17) ───────────────────────────┐
│  mod/src/minductor (GameBridge + BridgeServer)                            │
│  - 游戏线程上的 Callable 调度                                              │
│  - 查询: health/capabilities/state/tile/area/content/units/buildings/...   │
│  - 动作: move/build/deconstruct/mine/repair/repair_area/research/factory/configure...  │
│  - 事件环 + NDJSON 流；桌面 mod 可选 framebuffer 抓帧 (/v1/frame)          │
└───────────────┬────────────────────────────────────────────────────────────┘
                │ loopback HTTP + Bearer token (discovery: bridge.json)
                ▼
┌──────────────────────────── minductord (Rust) ─────────────────────────────┐
│  crates/daemon: 工具注册表/profile/include/exclude 过滤、搜索评分、        │
│                 /v1/tools/call 调度、事件 hub(ring+多订阅 fan-out)、        │
│                 view.render_map / view.get_frame、示意渲染                  │
│  crates/render: 确定性 PNG/SVG/ASCII 示意渲染                              │
│  crates/client: ModClient / DaemonClient / ensure_daemon                   │
└───────────────┬────────────────────────────────────────────────────────────┘
                │ loopback HTTP + Bearer token (discovery: daemon.json)
        ┌───────┴────────┐
        ▼                ▼
┌──────────────┐  ┌──────────────────────────────┐
│ minductor CLI│  │ minductor-mcp (MCP stdio)     │
│ status/doctor│  │ search-first meta tools +    │
│ api/view/... │  │ hybrid hot tools / direct    │
└──────────────┘  └──────────────────────────────┘
```

## 快速开始

### 1. 准备环境（JDK 17、Mindustry server jar、mod jar）

```bash
scripts/bootstrap.sh
```

脚本会管理 `$MINDUCTOR_HOME`（默认 `~/.local/share/minductor`）：

- 缺失时下载 Adoptium JDK 17 到 `tools/jdk-17`；
- 确保 Mindustry server `v160.8` 的 `server-release.jar` 位于 `mindustry/v160.8/` 并校验 sha256；
- 调用 `mod/build.sh` 生成 `mod/build/minductor-mod.jar`。

### 2. 启动带 mod 的 headless 服务器

```bash
scripts/start-server.sh
scripts/stop-server.sh
```

可通过环境变量指定地图/模式/端口：`MINDUCTOR_MAP`（默认 `fortress`）、`MINDUCTOR_MODE`（默认 `sandbox`）、`MINDUCTOR_PORT`（默认 `47600`）、`MINDUCTOR_BIND`、`MINDUCTOR_DISCOVERY`；如需只暴露一个公网端口，可设置 `MINDUCTOR_MOUNT_GAME_PORT=1` 把 HTTP bridge 复用到游戏端口（见下文“单端口模式”）。开发期脚本默认使用项目内状态目录 `.minductor/`（已 gitignore）：

- discovery：`.minductor/run/bridge.json`、`.minductor/run/daemon.json`
- 日志：`.minductor/logs/server.log`、`.minductor/logs/daemon.log`
- 进程 pid：`.minductor/run/server.pid`

脚本使用 pid 文件防重复启动，并等待 bridge discovery + health 成功。若需要同时运行多个测试服务器，可用 `MINDUCTOR_PORT`（桥接 HTTP 端口）与 `MINDUCTOR_GAME_PORT`（Mindustry 游戏端口，默认 6567）错开，例如集成测试使用 47630/6568。完整约定见 [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)。

#### 单端口模式（HTTP 挂载到游戏端口）

如果服务器/面板只允许暴露一个端口，可启用实验性单端口复用：

```bash
MINDUCTOR_MOUNT_GAME_PORT=1 MINDUCTOR_GAME_PORT=30601 scripts/start-server.sh
```

启用后：

- 游戏服务器仍直接绑定公共端口（TCP+UDP），不改内部端口；
- mod 在 `ArcNetProvider.server` 上安装 `MuxServer` 拦截 TCP accept：对每个新连接嗅探首个 HTTP 方法前缀（`GET `、`POST ` 等）；HTTP 连接转发到 mod 的 loopback 内部 HTTP bridge，其他连接**原样交回 ArcNet 现有 accept 逻辑**，因此游戏连接保持真实客户端源 IP 和原生 UDP 端点；
- discovery 的 `httpPort` 自动写成公共游戏端口，daemon/MCP 仍按通常方式连接即可，同时玩家仍可通过同一端口加入游戏；
- 默认关闭（不设置时仍是游戏端口 + 独立 `MINDUCTOR_PORT`）。

限制/注意：依赖对 `ArcNetProvider.server` 与 `arc.net.Server` 私有字段/方法的反射（已针对 v160.8 验证，升级游戏版本需回归）；TCP 首包识别需要最多约 200ms 等待游戏客户端首包（HTTP 客户端立即识别；游戏客户端在收到 RegisterTCP 之前不会发数据，等待后原 socket 直接交给 ArcNet，源 IP 透传）；若客户端在游戏握手前发送非 HTTP 数据会被关闭；HTTP 仍需 discovery token 鉴权。已验证 `scripts/mount-smoke.sh`（HTTP health + 游戏 RegisterTCP 首包 + daemon 工具调用）、从 `127.0.0.2` 连入时游戏侧观察到原来源 IP，以及挂载模式下的完整 30 项 e2e。

### 3. 构建 Rust 工作区

```bash
cargo build --workspace
# 或直接运行
cargo run --bin minductor -- status
```

### 4. CLI 基本用法

```bash
source scripts/dev-env.sh                               # 开发期统一使用 .minductor/ 下的 discovery/log
# 或手动指定：export MINDUCTOR_DISCOVERY=/path/to/bridge.json

minductor up                 # 自动拉起 daemon 并提示 mod 状态
minductor status             # daemon + mod 健康状态
minductor doctor             # JDK/jar/bridge/daemon 诊断 (PASS/FAIL)
minductor state              # 快捷调用 game.get_state
minductor api search build
minductor api describe action.build
minductor api call game.get_state
minductor api call world.get_tile --args '{"x":116,"y":73}'
minductor api call view.render_map --args '{"format":"ascii","w":20,"h":12}'
minductor api watch --since -1 --types 'op.*,block.*'
minductor view render --format png --w 40 --h 30 --scale 8 --out map.png
minductor sessions           # 列出多 bridge 会话 (/v1/sessions)
minductor sessions --refresh # 手动触发 POST /v1/sessions/refresh 并列出
minductor state --session <sessionId|bridge-stem>
minductor api call game.get_state --session mock-bridge
minductor api watch --session <id> --since 0
minductor view render --session <id> --format png --out map.png
minductor daemon --read-only --rate-limit 5/1   # 前台 daemon：只读 + 限流
minductor up --read-only --rate-limit 5/1       # 拉起只读/限流 daemon
minductor down               # 向 daemon discovery 中的 pid 发送 SIGTERM
```

`minductor api call` 支持 `--args JSON`、`--args-file PATH`、`--json`、`--out PATH`；`--out` 遇到 PNG 结果会写二进制文件，否则写文本 + 数据摘要。

### 5. TUI 调试控制台（人类调试/测试）

```bash
minductor tui                    # 默认 400ms 刷新、36x22 视口
minductor tui --refresh-ms 250 --width 44 --height 24
```

TUI 面向人类调试与测试：实时显示 daemon/mod 状态、header 摘要与彩色示意地图（地形/矿/墙/建筑/单位/assistant 高亮/光标），右侧可切换 `Details` / `Actions` / `Events` / `Tools` / `Help` 面板。支持键盘与鼠标：
- 键盘：方向键/WASD 移动光标并推边平移、`+/-`/PgUp/PgDn 缩放、`g`/`c` 定位 assistant/core、`:`/`/` 打开工具搜索与参数编辑调用面板、`m`（move_to）、`b`（build）、`x`（deconstruct）、`i`（mine）、`p`（暂停/恢复）、`n`（start_wave）、`s`（渲染 PNG/SVG/ASCII 到 `.minductor/artifacts/`）、`?` 帮助、`q` 退出。
- 鼠标：地图左键点击选格、地图滚轮缩放、点击 Sidebar 顶部 tabs 切换面板、Sidebar / 浮层滚轮滚动列表或 Help/Output。
工具面板会显示所有 profile 允许的 daemon 工具（含 `logic.*`/`military.*`/`schematic.*`/`debug.*` 等），可直接在界面中搜索结果、补全 JSON 参数并调用。

非 TTY 环境会明确报错并非零退出；终端尺寸变化、窄屏布局和异常退出都做了恢复/保护。渲染结果默认落在 `.minductor/artifacts/`，不写 `/tmp`。

### 6. MCP stdio server 配置

CLI 提供子命令 `minductor mcp`，也提供独立二进制 `minductor-mcp`。也可以通过 npm 免手动编译安装 MCP server（自动按平台安装 `minductor-mcp`、`minductord` 与 `minductor-mod.jar`）：

```bash
# 直接作为 MCP 客户端 command（推荐）
npx -y @550w-host/minductor-mcp --profile builder --mode hybrid

# 或全局安装
npm install -g @550w-host/minductor-mcp
minductor-mcp --profile builder --mode hybrid
```

npx / 全局安装的 MCP 客户端配置：

```json
{
  "mcpServers": {
    "minductor": {
      "command": "npx",
      "args": ["-y", "@550w-host/minductor-mcp", "--profile", "builder", "--mode", "hybrid"]
    }
  }
}
```

支持平台 optional 原生包：`linux-x64`、`linux-arm64`、`darwin-x64`、`darwin-arm64`、`win32-x64`。npm 包启动器会自动查找同包 `minductord` 并在需要时拉起 daemon；`node .../bin/minductor-mcp.js --print-mod-jar` 输出内置 mod jar 路径（供复制到 Mindustry server 的 `mods/` 目录）。本地打包/冒烟脚本：`scripts/npm-pack.sh && scripts/npm-smoke.sh`；发布由 `.github/workflows/release.yml` 在 `v*` tag 或手动 `publish=true` 时构建五平台原生包 + 发布 npm + GitHub Release（需配置 `NPM_TOKEN` secret 与 npm `@550w-host` scope 权限）。

从源码安装的典型 MCP 客户端配置：

```json
{
  "mcpServers": {
    "minductor": {
      "command": "minductor",
      "args": ["mcp", "--profile", "builder", "--mode", "hybrid"]
    }
  }
}
```

常用参数（都是 clap 选项，可由用户按需切换）：

- `--profile core|builder|commander|logic|vision|full|admin`（默认 `builder`）
- `--include category 或 tool.name（逗号分隔）`
- `--exclude category 或 tool.name（逗号分隔）`
- `--mode search|hybrid|direct`（默认 `hybrid`）
- `--name`：MCP serverInfo.name（默认 `minductor`）
- `--http`：改用 **Streamable HTTP** 传输（默认 stdio 完全兼容），可配 `--bind`（默认 `127.0.0.1`）、`--port`（默认 `8765`）、`--token`（或环境变量 `MINDUCTOR_MCP_TOKEN`）
- `--session <id>`：多 bridge 路由到指定会话（sessionId 或 discovery 文件名 stem；默认主会话）
- `--read-only` / `--rate-limit <requests>/<seconds>`：拉起 daemon 时透传 `MINDUCTOR_DAEMON_READ_ONLY=1` / `MINDUCTOR_DAEMON_RATE_LIMIT`，并校验已运行 daemon 的安全配置一致

模式语义：

| 模式 | 暴露的工具 |
| --- | --- |
| `search` | 仅 `api_search` / `api_describe` / `api_invoke` |
| `hybrid` | 元工具 + hot tools：`game_get_state`、`world_get_tile`、`world_query_area`、`action_get`、`action_move_to`、`action_build`、`events_watch`、`view_render_map`（若被 profile 允许） |
| `direct` | 元工具 + profile 过滤后的全部工具（工具名中的 `.` 转为 `_`） |

MCP 中 `api_*` 的 `name` 参数同时接受点号与下划线形式（例如 `action.build` / `action_build`）。

**Streamable HTTP 模式**（最小可用 MCP 规范实现）：

```bash
minductor mcp --http --bind 127.0.0.1 --port 8765 --token my-secret --profile builder --mode hybrid
# 或独立二进制：minductor-mcp --http --port 8765 --token my-secret
```

- 端点：`POST /mcp`（JSON-RPC 请求；`Accept: application/json` 返回 JSON，`Accept: text/event-stream` 或 `?stream=1` 返回 SSE `event: message` 流）、`GET /mcp`（SSE 流：keepalive + 服务端主动通知，可选 `?maxSeconds=N` 便于测试/自动断开）、`DELETE /mcp`（终止会话）、`GET /health`（就绪检查）。
- 会话：`initialize` 响应返回 `Mcp-Session-Id` 头；后续请求需携带该头，缺失返回 400，未知/已终止会话返回 404；通知（`notifications/initialized`）返回 202。
- 鉴权：设置 `--token` / `MINDUCTOR_MCP_TOKEN` 时要求 `Authorization: Bearer <token>`，失败返回 401 + `WWW-Authenticate: Bearer`；未设置 token 仅允许 loopback 绑定（非 loopback 无 token 会拒绝启动）。
- profile/include/exclude/mode 过滤与 stdio 完全一致；支持 initialize/tools/list/tools/call/resources/list|read/subscribe|unsubscribe/prompts/list|get/ping。
- **资源订阅（HTTP 会话）**：`initialize` 在 HTTP 下宣告 `capabilities.resources.subscribe=true`；`resources/subscribe` 支持 `minductor://events` 与 `minductor://state`（受当前 profile/include/exclude 工具权限约束）：
  - 订阅 events 时后台消费 daemon `/v1/stream`，每个新事件向该会话 `GET /mcp` SSE 推送 `notifications/resources/updated {uri}` 和 `notifications/message` 摘要（logger `minductor.events`，含 seq/tick/type/summary）；断线指数退避重连。
  - 订阅 state 时每秒轮询 `game.get_state` 并做变化检测，变化时推送 `notifications/resources/updated` 与 `notifications/message`（logger `minductor.state`）。
  - 每个会话独立广播队列（容量 128）；慢客户端落后时收到 `notifications/resources/updated`（`reason:"lagged", skipped:N`）提示重新读取资源，不阻塞上游/其他会话；`resources/unsubscribe` 立即中止后台任务；`DELETE /mcp` 关闭会话并中止所有订阅任务/结束 SSE。
  - stdio 模式不支持服务端主动资源订阅（`resources/subscribe` 返回 `-32601` 并提示需要 Streamable HTTP）。

此外 MCP 提供资源与 prompt，便于 agent 直接获取上下文：

| 资源 URI | 内容 |
| --- | --- |
| `minductor://guide` | 使用指南（搜索流程、坐标、op、事件、渲染、mlog、schematic、profile 等） |
| `minductor://tools` | 当前 profile/include/exclude 允许的工具索引 |
| `minductor://state` | 实时 `game.get_state` 快照 |
| `minductor://events` | 最近 50 条事件（心跳/游标） |
| prompt `mindustry_task` | 接收 `goal` 参数，生成搜索优先的任务提示 |

## 工具命名空间

工具 canonical 名使用点号（`category.action`），分类与 profile 对应关系如下：

| 分类 | 工具 | 说明 |
| --- | --- | --- |
| `session` | `session.ping` | daemon 存活/版本 |
| `game` | `game.get_state`, `game.pause`, `game.resume`, `game.start_wave`, `game.get_waves`, `game.get_rules` | 游戏状态、波次/出生组、规则与基础控制 |
| `world` | `world.get_tile`, `world.query_area` | tile/区域快照 |
| `entity` | `entity.list_units`, `entity.get_unit`, `entity.list_buildings`, `entity.get_building`, `entity.get_config_schema` | 单位/建筑实体与可配置方块 schema/选项 |
| `content` | `content.list`, `content.get`, `content.tech_tree` | 方块/物品/液体/单位目录与科技树 |
| `action` | `action.move_to`, `action.build`, `action.deconstruct`, `action.deconstruct_area`, `action.mine`, `action.stop`, `action.configure`, `action.withdraw`, `action.deposit`, `action.respawn`, `action.repair`, `action.repair_area`, `action.research`, `action.set_factory_plan`, `action.clear_factory_queue`, `action.pickup_payload`, `action.drop_payload`, `action.possess`, `action.release`, `action.get`, `action.cancel`, `action.list` | 助手/建筑/经济/研究/工厂计划/附身/Payload/区域操作队列 |
| `military` | `military.attack`, `military.follow`, `military.command_units`, `military.set_stance` | 战斗、跟随与团队单位指挥 |
| `logic` | `logic.list_processors`, `logic.get_processor`, `logic.set_code`, `logic.validate_mlog`, `logic.get_links`, `logic.set_links`, `logic.list_memories`, `logic.read_memory`, `logic.write_memory` | Mindustry Logic (mlog) 处理器、链接与 memory cell/bank |
| `schematic` | `schematic.info`, `schematic.export`, `schematic.rotate`, `schematic.diff`, `schematic.place` | `.msch` 解析、区域导出、四向旋转、tile 级差异对比、队列/即时放置 |
| `events` | `events.watch` | 事件批量拉取（支持游标与类型过滤） |
| `view` | `view.render_map`, `view.get_frame` | 示意渲染；`view.get_frame` 在桌面 mod 抓取 framebuffer（PNG/JPEG/RGBA），headless 返回 501 unsupported |
| `debug` | `debug.give`, `debug.spawn_unit`, `debug.damage_building`, `debug.set_health`, `game.set_rules` | 调试/测试/admin 辅助（需服务端 `MINDUCTOR_ENABLE_DEBUG=1` 且属 admin profile；`game.set_rules` 更新白名单规则并返回 rules 快照） |

Profile：

- `core` = `session`, `game`, `events`
- `builder` = core + `world`, `entity`, `content`, `action`, `schematic`, `view`
- `commander` = core + `world`, `entity`, `content`, `action`, `military`, `schematic`, `view`
- `logic` = core + `world`, `content`, `logic`, `schematic`
- `vision` = core + `world`, `view`
- `full` = 除 `debug` 外的全部工具
- `admin` = `full` + `debug`
- 未指定 profile 时不过滤（全部工具）；未知 profile 返回 400。

当前共 65 个工具；`debug` 类动作在 mod 侧默认关闭，只有启动服务器时设置 `MINDUCTOR_ENABLE_DEBUG=1` 才允许执行（工具仍可列出，调用返回 403 `debug_disabled`）。

`include` / `exclude` 可匹配分类名、精确工具名或 `前缀.*`；过滤在 `/v1/tools` 与 `/v1/tools/call` 都会执行，拒绝返回 403 `tool_not_allowed`。

## 流式事件

mod 维护环形事件缓冲（带单调递增 `seq`）。事件信封：

```json
{"seq":42,"ts":1797871722528,"tick":2131,"type":"op.progress","data":{"opId":"op-1","kind":"move_to","progress":0.5}}
```

- `GET /v1/events?since=&types=&timeoutMs=&max=`：批量拉取；`since=-1` 表示从最新开始，`since=0` 从最旧开始；响应含 `latestSeq` / `oldestSeq` / `gap` / `more`。
- `GET /v1/stream?since=&types=&heartbeatMs=&maxSeconds=`：NDJSON 长连接，支持 `type`、`op.*` 通配和 `heartbeat`；游标落后过多时先发 `stream.gap`。
- daemon 维护**事件 hub**：一个上游任务持续消费 mod `/v1/stream`，daemon 内存保留 ring buffer（4096 条）并对 `/v1/events`、`/v1/stream`、`events.watch` 提供多订阅者 fan-out。每个流订阅者维护自己的游标；慢客户端不会阻塞上游或其它客户端，落后 ring 时收到 `stream.gap`（`reason: buffer_overflow`）并跳到最旧事件。
- Hub 感知 `sessionId`（从 bridge discovery / mod health 获取）：mod 会话变化时清空 ring、seq 重置，流订阅者收到 `stream.gap`（`reason: session_changed`、新 `sessionId`），所有事件/心跳/响应均带 `sessionId`；`/v1/health` 的 `events` 字段提供 hub 状态（`sessionId/latestSeq/oldestSeq/buffered/upstreamConnected/upstreamError`）。
- 事件 `types` 过滤、`since` 游标/回放、`heartbeatMs`、`maxSeconds` 语义与 mod 兼容；连接断开自动退避重连并按最新游标续传。
- CLI：`minductor api watch [--types] [--since] [--json]`（额外提供 `--max-seconds` / `--heartbeat-ms` 便于测试）。

动作采用 **op 模型**：写操作立即返回 `{opId, kind, status, progress, data}`（多数为 `running`/`done`），之后通过 `action.get` 轮询或监听 `op.*` 事件。状态一般有 `running` / `done` / `failed` / `cancelled`。

## 画面渲染

`view.render_map` 从 mod 拉取 `AreaSnapshot` 后用 `crates/render` 本地渲染：

- `png`：Rust `image` 编码，深色背景，作为 MCP image content 返回（base64）；`data` 含 `x,y,w,h,scale,format,width,height,bytes`。
- `svg`：自包含 SVG 字符串（`data.svg`），建筑/单位带 `<title>` tooltip。
- `ascii`：每 tile 一字符（`~` 水、`*` 矿、`#` 墙/静态块、`C` core 建筑、`B` 其他建筑、`@` 助手、`u` 友方单位、`e` 敌方单位、`.` 地面），`text` 直接包含 ASCII 图。

默认视口 40x30，以助手（其次 core，其次地图中心）居中，越界自动 clamp；`scale` 会 clamp 到 4..32；面积超过 400x400 或像素超过 1600 会返回参数错误。

`view.get_frame` 用于桌面真实帧：桌面 mod 暴露 `GET /v1/frame?format=png|jpeg|rgba&width=&height=`（libGDX `ScreenUtils.getFrameBufferPixmap` + `PixmapIO`/ImageIO，支持缩放与 PNG/JPEG/base64 raw RGBA），daemon 解析并返回 `ToolResult.image`（PNG/JPEG）或 `data`（raw RGBA）。headless 服务器不进入 GL 路径，保持返回 501 `unsupported`；当前环境无 DISPLAY，桌面路径已完成编译验证与 daemon 解析单测，但桌面真机抓帧未实测。

## 环境变量

| 变量 | 作用 |
| --- | --- |
| `MINDUCTOR_HOME` | 安装/运行时根目录（默认 `~/.local/share/minductor`） |
| `MINDUCTOR_DISCOVERY` | mod bridge discovery 文件路径（默认 `$XDG_RUNTIME_DIR/minductor/bridge.json`，否则 `$XDG_STATE_HOME/minductor/bridge.json` / `~/.local/state/minductor/bridge.json`；开发脚本默认 `.minductor/run/bridge.json`） |
| `MINDUCTOR_DAEMON_DISCOVERY` | daemon discovery 文件路径（默认同目录 `daemon.json`） |
| `MINDUCTOR_DAEMON_BIND` / `MINDUCTOR_DAEMON_PORT` | daemon 监听地址/端口（默认 `127.0.0.1:47610`） |
| `MINDUCTOR_DAEMON_TOKEN` | 覆盖 daemon bearer token（默认随机 32 字节 hex） |
| `MINDUCTOR_DAEMON_BIN` | `ensure_daemon` 启动时使用的 `minductord` 路径 |
| `MINDUCTOR_DAEMON_LOG` | daemon 日志（默认 runtime 目录 `daemon.log`；开发脚本默认 `.minductor/logs/daemon.log`） |
| `MINDUCTOR_DAEMON_READ_ONLY` | 设为 `1` 启动只读 daemon：所有 risk 为 `write`/`admin` 的工具调用返回 403 `read_only`（也可用 `minductord --read-only` / `minductor daemon --read-only` / `minductor up --read-only`） |
| `MINDUCTOR_DAEMON_RATE_LIMIT` | 工具调用限流 `<requests>/<seconds>`（如 `10/1`）；超限返回 429 + `retryable:true` + `Retry-After`，健康检查/事件/流/会话接口不受限（也可用 `--rate-limit`） |
| `MINDUCTOR_DAEMON_TOKENS` / `MINDUCTOR_DAEMON_TOKENS_FILE` | 可选 scoped token 配置（JSON 数组，每项 `{token, profile?, include?, exclude?, readOnly?, rateLimit?, sessions?}`）；`rateLimit` 为 per-token `<requests>/<seconds>`，`sessions` 限定可访问的 sessionId/discovery stem（`*` 通配）；discovery 里的主 token 保持完整权限（含 `POST /v1/sessions/refresh`），向后兼容 |
| `MINDUCTOR_BRIDGES` / `MINDUCTOR_BRIDGES_DIR` | 多 bridge discovery 路径列表（逗号分隔）或扫描 `*.json` 的目录；默认仍是单个 `MINDUCTOR_DISCOVERY`（向后兼容）；支持热加载：周期扫描路径文件增删/mtime 变化自动增删/重连会话，新增 `POST /v1/sessions/refresh` 与 `minductor sessions --refresh` 手动刷新 |
| `MINDUCTOR_BRIDGE_REFRESH_MS` | 多 bridge 热扫描周期（默认 1000ms，clamp 200..60000） |
| `MINDUCTOR_DEV_DIR` | 开发期状态目录（默认 `./.minductor`） |
| `MINDUCTOR_JAVA_HOME` / `MINDUCTOR_SERVER_JAR` / `MINDUCTOR_MOD_JAR` | 构建/启动脚本使用的工具链路径 |
| `MINDUCTOR_MCP_BIN` | npm 启动器跳过平台原生包，直接执行指定的 `minductor-mcp` 二进制 |
| `MINDUCTOR_MAP` / `MINDUCTOR_MODE` / `MINDUCTOR_PORT` / `MINDUCTOR_BIND` | `start-server.sh` 的服务器参数 |
| `MINDUCTOR_MOUNT_GAME_PORT` | 设为 `1` 时启用实验性单端口复用：HTTP bridge 挂载到游戏端口（忽略 `MINDUCTOR_PORT`，仍使用 `MINDUCTOR_BIND` 作为 discovery host 提示）；默认关闭 |
| `MINDUCTOR_GAME_PORT` | 可选 Mindustry 游戏端口（用于多实例/集成测试，如 6568） |
| `MINDUCTOR_ENABLE_DEBUG` | 设为 `1` 启用 mod 侧 `debug.give`/`debug.spawn_unit`/`debug.damage_building`/`debug.set_health`/`game.set_rules` 与 `schematic.place instant`（默认关闭） |
| `MINDUCTOR_MCP_TOKEN` | MCP Streamable HTTP 的 Bearer token（也可用 `--token`；未设置时仅允许 loopback） |
| `MINDUCTOR_INSTALL_DIR` | `scripts/install.sh` 的二进制安装目录（默认 `~/.local/bin`） |
| `MINDUCTOR_TOOLCHAIN_HOME` / `MINDUCTOR_INTEGRATION_DIR` | `scripts/integration.sh` 的工具链根目录 / 隔离运行目录（默认 `.minductor/integration`） |

## 当前状态与 Roadmap

当前已完成：

- Java 17 mod（真实 Mindustry v160.8 headless 验证）：HTTP 查询、动作队列（移动/建造/拆除/采矿/攻击/跟随/配置/存取/指挥/复活/修复/研究/工厂计划/放置 schematic）、事件流、mlog 校验/加载、memory cell 读写、科技树/波次/规则查询、debug 动作（give/spawn_unit/damage_building/set_health）、桌面 framebuffer 抓帧代码路径与 discovery；
- Rust daemon：**65 个工具**注册/搜索/profile/include/exclude、daemon 事件 hub（ring buffer + 多订阅 fan-out + sessionId/重连/游标/回放/心跳）、示意渲染、`view.get_frame` 桌面帧解析、schematic 旋转/差异、白名单 `game.set_rules`、只读模式/限流/scoped token（per-token 限流 + session 限制）、多 bridge 会话路由与热加载（`/v1/sessions` + `/v1/sessions/refresh` + 每 bridge 独立事件 hub）；
- Rust CLI：daemon/status/doctor/api/state/view/mcp/up/down/sessions + `--session`/`--read-only`/`--rate-limit` + **TUI 调试控制台（键盘 + 鼠标）**；
- MCP server：stdio 与 **Streamable HTTP** 双传输、search/hybrid/direct 三种模式、JSON-RPC 2.0、会话/SSE/Bearer 鉴权、HTTP 资源订阅主动推送（events/state）、资源（guide/tools/state/events）与 `mindustry_task` prompt；
- 脚本：bootstrap / start-server / stop-server / smoke / **integration（隔离端到端）** / install（release 安装）；`.github/workflows/ci.yml`；
- 渲染：确定性 PNG/SVG/ASCII 与单元测试；
- 单端口复用：`MINDUCTOR_MOUNT_GAME_PORT=1` 启用实验性 `MuxServer`（直接绑定公共游戏端口，TCP 首包分流 HTTP 到 loopback bridge、其余连接原样交回 ArcNet 保留真实源 IP；UDP 原生不改），通过私有字段/方法反射替换 `ArcNetProvider.server`；`scripts/mount-smoke.sh` + 挂载模式下完整 30 项 e2e 验证。
- npm 分发：`npm/minductor-mcp`（`@550w-host/minductor-mcp`，Node >=18 启动器 shim + 平台 optionalDependencies `@550w-host/minductor-mcp-<platform>`，内置 `minductor-mcp`、`minductord` 与 mod jar）；`scripts/npm-pack.sh`、`scripts/npm-smoke.sh` 本地打包/隔离冒烟；`.github/workflows/release.yml` 多平台构建（cross 处理 linux-arm64）并发布 npm + GitHub Release。
- 测试：Rust 单元测试（daemon hub/frame/schematic diff/rate-limiter/scoped-token/bridge-refresh + MCP HTTP/subscriptions + render + TUI）+ `scripts/integration.sh` 真实游戏端到端 30 项（写动作、repair + repair_area（批量真实回血）/research/factory/clear queue/possess、payload pickup/drop（unit+building）、deconstruct_area、logic links、schematic rotate/diff、game.set_rules、config schema、事件 hub 多订阅/心跳、多 bridge 会话路由与热加载增删刷新、MCP stdio + Streamable HTTP + 资源订阅、只读/限流/scoped token（profile/sessions/per-token rate）安全 daemon、TUI PTY）。

后续方向：桌面真机帧捕获验证（当前环境缺 Xvfb/桌面 jar 未实测）、更多工厂/物流队列操作、状态增量订阅、动作编排器、OAuth/配额与跨节点多会话。

## 开发与测试

开发流程约定（**不要往 `/tmp` 写项目临时文件**，所有开发期状态放 `.minductor/`）见 [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)。

```bash
source scripts/dev-env.sh    # 设置 .minductor/ 下的 discovery / log / daemon 路径
cargo build --workspace
cargo test --workspace
scripts/start-server.sh
scripts/smoke.sh
minductor tui                # 人类交互调试
scripts/stop-server.sh
scripts/integration.sh       # 隔离端口(47630/6568) + 独立 server/daemon 完整端到端
```

也可以使用 `just`：`just bootstrap` / `just build` / `just fmt` / `just clippy` / `just test` / `just start` / `just stop` / `just smoke` / `just integration` / `just ci` / `just install` / `just env` / `just clean-dev`。

仓库中 `mod/` 为游戏内桥接层，通常不需要修改；所有 daemon/CLI/MCP 行为以 `mod/src/minductor/GameBridge.java` 与 `BridgeServer.java` 的端点与字段为准。
