# Minductor

**让 AI agent 直接玩 Mindustry。**

Minductor 是一个 Mindustry 控制面：在游戏服务器里加载一个小 mod，再通过 MCP（Model Context Protocol）把地图、单位、建筑、工厂、Logic、Schematic 等能力提供给 Claude、Cursor、Codex 等支持 MCP 的 AI 客户端。

你可以直接用自然语言让 agent：

- 查看地图、核心位置、资源、建筑、单位、规则和科技树
- 让助手单位移动、采矿、建造、拆除、修复、研究、配置建筑
- 操作工厂计划（UnitFactory / UnitAssembler）和 Payload（拾取/放下单位或建筑）
- 指挥友方单位攻击、跟随、改变姿态
- 读写 mlog 处理器、memory cell/bank，检查链接
- 导入/导出/旋转/对比 `.msch` Schematic
- 渲染地图为 PNG / SVG / ASCII，订阅游戏事件
- 在工作站上用 TUI 实时查看和调试

> 本文档面向**使用者**。架构、协议和开发流程见 [DESIGN.md](DESIGN.md) 与 [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)。

## 你需要准备

- Mindustry **v160.8** 服务器（headless，需要 Java 17；桌面版可加载同一 mod）
- 一个支持 MCP 的 AI 客户端
- Node.js **18+**（推荐用 `npx` 安装 MCP 服务；不需要自己编译 Rust）

如果你要和 Minductor 开发/从源码运行，见文末“从源码运行”。

## 第一步：给 Mindustry 服务器安装 mod

先拿到 mod jar（任何平台通用）：

```bash
npx -y @550w-host/minductor-mcp --print-mod-jar
```

> 当前 npm 包还未正式发布到 registry；在发布前可以先用源码构建（见文末）获取 `minductor-mod.jar` 和二进制。

把输出的 `minductor-mod.jar` 复制到 Mindustry 服务器的 `mods/` 或 `config/mods/` 目录，然后重启服务器。服务器日志出现下面内容即加载成功：

```text
[minductor] mod ready (v0.1.0), session=...
```

默认 mod 会在服务器本机开启控制端口 `127.0.0.1:47600`。如果游戏服务器和 MCP/daemon 跑在同一台机器，不需要改任何端口设置。

> 服务器已有 mod 更新时，替换 `mods/minductor-mod.jar` 并重启即可。

## 第二步：配置 MCP 客户端

在 MCP 客户端配置里加入（推荐用 `npx`，无需手动安装）：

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

也可以全局安装：

```bash
npm install -g @550w-host/minductor-mcp
minductor-mcp --profile builder --mode hybrid
```

首次启动时，MCP 会自动拉起内置的 `minductord` daemon，并通过 discovery 找到游戏服务器里的 mod。

### 选择 profile

不同 profile 决定 agent 能看到哪些工具，越小越省上下文：

| Profile | 适合场景 |
| --- | --- |
| `core` | 只查询状态、波次、规则和事件 |
| `builder`（默认） | 建造、采集、修复、Schematic、地图渲染 |
| `commander` | 包含军事指挥能力 |
| `logic` | 专注 mlog 处理器、链接和 memory |
| `vision` | 只关注地图观察和渲染 |
| `full` | 除调试工具外全部能力 |
| `admin` | 全部能力 + 调试/规则修改（需服务端开启 debug） |

常用参数：

- `--mode search|hybrid|direct`：默认 `hybrid`（元工具 + 常用热工具）；`search` 最省上下文；`direct` 直接暴露该 profile 全部工具
- `--include` / `--exclude`：按分类或工具名过滤，如 `--include action,world` 或 `--exclude debug`
- `--read-only` / `--rate-limit 10/1`：限制写操作或限制调用频率
- `--session <id>`：同时连接多个游戏服务器时选择会话
- `--http --port 8765 --token <secret>`：改用 MCP Streamable HTTP 模式

## 第三步：开始对话

配置完成后，直接对 AI 说即可，例如：

- “看一下当前地图和核心位置，渲染成 PNG。”
- “在核心旁边造一个 sorter，并配置成输送 lead。”
- “检查一下我的 dagger 工厂计划，为什么没有在生产？”
- “把受损的建筑都修好。”
- “读取 5 号逻辑处理器的代码，帮我优化并校验。”
- “指挥所有单位进攻，设置姿态为 hold。”

Agent 会通过 `api_search` 查找工具，再调用 `api_describe` / `api_invoke` 执行。

MCP 还提供了几个资源供 AI 直接读取：

| 资源 | 内容 |
| --- | --- |
| `minductor://guide` | 使用指南和推荐工作流 |
| `minductor://tools` | 当前 profile 允许的工具索引 |
| `minductor://state` | 实时游戏状态 |
| `minductor://events` | 最近事件 |

## 远程服务器

如果游戏服务器在远端，推荐保持 mod 默认只监听 `127.0.0.1:47600`，用 SSH 隧道访问：

```bash
# 把远端的 discovery 文件复制到本地同路径（或指定 MINDUCTOR_DISCOVERY）
ssh user@host 'cat ~/.local/state/minductor/bridge.json' \
  > ~/.local/state/minductor/bridge.json

# 建立隧道，把本地 47600 转到远端 47600
ssh -L 47600:127.0.0.1:47600 user@host
```

然后照常配置 MCP 即可。如果服务器进程以别的用户运行，远端 discovery 可能在 `/root/.local/state/minductor/bridge.json` 或 `$XDG_RUNTIME_DIR/minductor/bridge.json`；也可以在启动服务器时显式设置 `MINDUCTOR_DISCOVERY=/path/to/bridge.json`。

### 只有游戏端口可暴露时

部分托管面板只允许开放一个端口。这时可以在启动 Mindustry 服务器前设置：

```bash
MINDUCTOR_MOUNT_GAME_PORT=1
```

启用后公共游戏端口会同时响应游戏协议和 HTTP 控制请求，discovery 的 `httpPort` 自动变成游戏端口，无需额外端口。该模式为**实验性**：

- 每个新 TCP 连接会先等待最多约 200ms 判断是 HTTP 还是游戏协议
- 游戏连接仍保留真实客户端 IP（原始 socket 直接交给游戏）；UDP 原生不变
- 依赖对 Mindustry v160.8 内部网络实现的反射，升级游戏版本需要回归
- 如果服务器能通过 SSH 隧道或额外端口访问，优先使用常规独立端口

## 常用 CLI 命令

如果全局安装了 npm 包，或从源码安装了 `minductor` CLI：

```bash
minductor status                      # daemon 和 mod 状态
minductor state                       # 当前游戏状态
minductor doctor                      # 环境诊断
minductor api search "build"          # 搜索工具
minductor api call world.get_tile --args '{"x":116,"y":73}'
minductor view render --format png --out map.png
minductor api watch                   # 监听事件流
minductor sessions                    # 查看多个已连接服务器
minductor tui                         # 终端调试控制台
minductor down                        # 停止 daemon
```

`minductor tui` 提供实时地图、单位/建筑详情、事件列表和工具调用面板，支持键盘和鼠标：

- 方向键 / WASD 移动光标，`+/-` 缩放
- `g` 跳到助手，`c` 跳到核心
- `:` 打开工具搜索/调用面板，`s` 导出地图，`?` 查看帮助，`q` 退出

## 安全与调试

- **默认只监听本机**，不要在不可信网络直接暴露控制端口。
- **只读模式**：启动 daemon 时加 `--read-only`（或设置 `MINDUCTOR_DAEMON_READ_ONLY=1`），写操作会返回 `read_only`。
- **限流**：`--rate-limit 10/1` 或 `MINDUCTOR_DAEMON_RATE_LIMIT=10/1`。
- **Scoped token**：`MINDUCTOR_DAEMON_TOKENS` / `MINDUCTOR_DAEMON_TOKENS_FILE` 可以为不同客户端分配不同 profile、session、只读或限流策略；详细格式见 [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)。
- **调试工具**（`debug.give`、`debug.spawn_unit`、`debug.set_health`、`game.set_rules` 等）：默认关闭；需要服务端设置 `MINDUCTOR_ENABLE_DEBUG=1`，客户端使用 `--profile admin`。请只在测试服务器开启。

## 主要能力

| 分类 | 能做什么 |
| --- | --- |
| 状态与地图 | 读取游戏状态、tile、区域、单位、建筑、规则、波次、科技树 |
| 助手动作 | 移动、建造、拆除、采矿、修复、研究、存取物品、配置建筑 |
| 工厂与 Payload | 设置/清空工厂计划、拾取/放下单位或建筑、批量拆除/修复区域 |
| 军事 | 攻击、跟随、指挥单位、设置姿态 |
| Logic | 读取/写入/校验 mlog、管理链接和 memory |
| Schematic | 解析、导出、旋转、对比、放置 `.msch` |
| 视图 | 渲染 PNG / SVG / ASCII 地图；桌面版支持抓帧（headless 返回 501） |
| 事件 | 轮询或流式订阅操作/游戏事件 |

完整工具列表和参数可以在 AI 客户端里用 `api_search` 查看，或调用 `minductor api search --help`。

## 常见问题

**Agent 提示找不到 mod / daemon 连不上？**

1. 确认服务器日志有 `[minductor] mod ready`
2. 确认 MCP/daemon 和游戏服务器在同一台机器；远程服务器检查 SSH 隧道和 discovery 路径
3. 运行 `minductor doctor` 查看诊断结果（源码安装时可用）

**`47600` 端口被占用？**

启动游戏服务器时设置 `MINDUCTOR_PORT=47601`（mod 会把新端口写入 discovery），daemon/MCP 重新读取 discovery 即可。

**客户端连上了但工具列表为空？**

检查 MCP 参数里的 `--profile`、`--include`、`--exclude`，或换用 `--profile builder`。

**服务器上有多个 Mindustry 实例？**

每个实例设置不同的 `MINDUCTOR_PORT` 和 discovery 路径（`MINDUCTOR_DISCOVERY`），然后用 `minductor sessions` 或 `--session` 选择。

## 从源码运行（开发者）

如果你要修改或本地开发：

```bash
scripts/bootstrap.sh          # 准备 JDK 17、Mindustry server jar 和 mod jar
source scripts/dev-env.sh     # 使用 .minductor/ 下的 discovery 和日志
scripts/start-server.sh       # 启动带 mod 的 headless 服务器
cargo build --workspace
./target/debug/minductor doctor
scripts/stop-server.sh
```

开发流程、测试、环境变量完整列表、单端口模式实现细节等见：

- [DESIGN.md](DESIGN.md) — 架构、协议与设计决策
- [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) — 开发流程、环境变量、测试、发布
- [CHANGELOG.md](CHANGELOG.md) — 版本变更记录

当前状态：65 个工具，headless 路径经过真实 Mindustry v160.8 端到端验证；桌面真实帧抓取在无显示环境未实测；OAuth/动态 token 未实现；npm 包发布流程已配置但尚未实际发布到 npm registry。
