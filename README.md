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
│  - 查询: health/capabilities/state/tile/area/content/units/buildings       │
│  - 动作: move_to/stop/mine/build/deconstruct/pause/resume/start_wave       │
│  - 事件环 + NDJSON 流                                                      │
└───────────────┬────────────────────────────────────────────────────────────┘
                │ loopback HTTP + Bearer token (discovery: bridge.json)
                ▼
┌──────────────────────────── minductord (Rust) ─────────────────────────────┐
│  crates/daemon: 工具注册表、profile/include/exclude 过滤、搜索评分、        │
│                 /v1/tools/call 调度、events/stream 代理、view.render_map    │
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

可通过环境变量指定地图/模式/端口：`MINDUCTOR_MAP`（默认 `fortress`）、`MINDUCTOR_MODE`（默认 `sandbox`）、`MINDUCTOR_PORT`（默认 `47600`）、`MINDUCTOR_BIND`、`MINDUCTOR_DISCOVERY`。开发期脚本默认使用项目内状态目录 `.minductor/`（已 gitignore）：

- discovery：`.minductor/run/bridge.json`、`.minductor/run/daemon.json`
- 日志：`.minductor/logs/server.log`、`.minductor/logs/daemon.log`
- 进程 pid：`.minductor/run/server.pid`

脚本使用 pid 文件防重复启动，并等待 bridge discovery + health 成功。完整约定见 [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)。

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
minductor down               # 向 daemon discovery 中的 pid 发送 SIGTERM
```

`minductor api call` 支持 `--args JSON`、`--args-file PATH`、`--json`、`--out PATH`；`--out` 遇到 PNG 结果会写二进制文件，否则写文本 + 数据摘要。

### 5. MCP stdio server 配置

CLI 提供子命令 `minductor mcp`，也提供独立二进制 `minductor-mcp`。典型 MCP 客户端配置：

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

模式语义：

| 模式 | 暴露的工具 |
| --- | --- |
| `search` | 仅 `api_search` / `api_describe` / `api_invoke` |
| `hybrid` | 元工具 + hot tools：`game_get_state`、`world_get_tile`、`world_query_area`、`action_get`、`action_move_to`、`action_build`、`events_watch`、`view_render_map`（若被 profile 允许） |
| `direct` | 元工具 + profile 过滤后的全部工具（工具名中的 `.` 转为 `_`） |

MCP 中 `api_*` 的 `name` 参数同时接受点号与下划线形式（例如 `action.build` / `action_build`）。

## 工具命名空间

工具 canonical 名使用点号（`category.action`），分类与 profile 对应关系如下：

| 分类 | 工具 | 说明 |
| --- | --- | --- |
| `session` | `session.ping` | daemon 存活/版本 |
| `game` | `game.get_state`, `game.pause`, `game.resume`, `game.start_wave` | 游戏状态与基础控制 |
| `world` | `world.get_tile`, `world.query_area` | tile/区域快照 |
| `entity` | `entity.list_units`, `entity.get_unit`, `entity.list_buildings`, `entity.get_building` | 单位/建筑实体 |
| `content` | `content.list`, `content.get` | 方块/物品/液体/单位目录 |
| `action` | `action.move_to`, `action.build`, `action.deconstruct`, `action.mine`, `action.stop`, `action.get`, `action.cancel`, `action.list` | 助手操作队列 |
| `events` | `events.watch` | 事件批量拉取（支持游标与类型过滤） |
| `view` | `view.render_map`, `view.get_frame` | 示意渲染；真实桌面帧当前返回 unsupported |

Profile：

- `core` = `session`, `game`, `events`
- `builder` = core + `world`, `entity`, `content`, `action`, `view`
- `commander` 暂同 `builder`
- `logic` = core + `world`, `content`, `logic`, `schematic`（后两类为未来扩展保留）
- `vision` = core + `world`, `view`
- `full` / `admin` = 全部
- 未指定 profile 时不过滤（全部工具）；未知 profile 返回 400。

`include` / `exclude` 可匹配分类名、精确工具名或 `前缀.*`；过滤在 `/v1/tools` 与 `/v1/tools/call` 都会执行，拒绝返回 403 `tool_not_allowed`。

## 流式事件

mod 维护环形事件缓冲（带单调递增 `seq`）。事件信封：

```json
{"seq":42,"ts":1797871722528,"tick":2131,"type":"op.progress","data":{"opId":"op-1","kind":"move_to","progress":0.5}}
```

- `GET /v1/events?since=&types=&timeoutMs=&max=`：批量拉取；`since=-1` 表示从最新开始，`since=0` 从最旧开始；响应含 `latestSeq` / `oldestSeq` / `gap` / `more`。
- `GET /v1/stream?since=&types=&heartbeatMs=&maxSeconds=`：NDJSON 长连接，支持 `type`、`op.*` 通配和 `heartbeat`；游标落后过多时先发 `stream.gap`。
- daemon 的 `/v1/events` 与 `/v1/stream` 直接代理 mod，客户端断开流即停止上游连接。
- CLI：`minductor api watch [--types] [--since] [--json]`（额外提供 `--max-seconds` / `--heartbeat-ms` 便于测试）。

动作采用 **op 模型**：写操作立即返回 `{opId, kind, status, progress, data}`（多数为 `running`/`done`），之后通过 `action.get` 轮询或监听 `op.*` 事件。状态一般有 `running` / `done` / `failed` / `cancelled`。

## 画面渲染

`view.render_map` 从 mod 拉取 `AreaSnapshot` 后用 `crates/render` 本地渲染：

- `png`：Rust `image` 编码，深色背景，作为 MCP image content 返回（base64）；`data` 含 `x,y,w,h,scale,format,width,height,bytes`。
- `svg`：自包含 SVG 字符串（`data.svg`），建筑/单位带 `<title>` tooltip。
- `ascii`：每 tile 一字符（`~` 水、`*` 矿、`#` 墙/静态块、`C` core 建筑、`B` 其他建筑、`@` 助手、`u` 友方单位、`e` 敌方单位、`.` 地面），`text` 直接包含 ASCII 图。

默认视口 40x30，以助手（其次 core，其次地图中心）居中，越界自动 clamp；`scale` 会 clamp 到 4..32；面积超过 400x400 或像素超过 1600 会返回参数错误。`view.get_frame` 当前在 headless 模式下返回 `unsupported`（真实帧需要桌面 mod）。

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
| `MINDUCTOR_DEV_DIR` | 开发期状态目录（默认 `./.minductor`） |
| `MINDUCTOR_JAVA_HOME` / `MINDUCTOR_SERVER_JAR` / `MINDUCTOR_MOD_JAR` | 构建/启动脚本使用的工具链路径 |
| `MINDUCTOR_MAP` / `MINDUCTOR_MODE` / `MINDUCTOR_PORT` / `MINDUCTOR_BIND` | `start-server.sh` 的服务器参数 |

## 当前状态与 Roadmap

当前 MVP 已完成：

- Java 17 mod（真实 Mindustry v160.8 headless 验证）：HTTP 查询/动作/事件流/discovery；
- Rust daemon：工具注册/搜索/profile/include/exclude/调用/事件与流代理/示意渲染；
- Rust CLI：daemon/status/doctor/api/state/view/mcp/up/down；
- MCP stdio server：search/hybrid/direct 三种模式，JSON-RPC 2.0；
- 脚本：bootstrap / start-server / stop-server / smoke；
- 渲染：确定性 PNG/SVG/ASCII 与单元测试。

后续方向：mlog 蓝图解析、schematic 处理、桌面 mod 真实帧、Streamable HTTP 传输、多会话/多客户端管理、更多逻辑控制工具与操作编排器。

## 开发与测试

开发流程约定（**不要往 `/tmp` 写项目临时文件**，所有开发期状态放 `.minductor/`）见 [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)。

```bash
source scripts/dev-env.sh    # 设置 .minductor/ 下的 discovery / log / daemon 路径
cargo build --workspace
cargo test --workspace
scripts/start-server.sh
scripts/smoke.sh
scripts/stop-server.sh
```

也可以使用 `just`：`just bootstrap` / `just build` / `just test` / `just start` / `just stop` / `just smoke` / `just env` / `just clean-dev`。

仓库中 `mod/` 为游戏内桥接层，通常不需要修改；所有 daemon/CLI/MCP 行为以 `mod/src/minductor/GameBridge.java` 与 `BridgeServer.java` 的端点与字段为准。
