<div align="center">

# Minductor

**让 AI Agent 真正玩、建造和编程 Mindustry 的上下文高效 MCP 控制面。**

[![npm](https://img.shields.io/npm/v/@puqing-works/minductor-mcp)](https://www.npmjs.com/package/@puqing-works/minductor-mcp)
[![Mindustry](https://img.shields.io/badge/Mindustry-v160.9-orange)](#环境要求)
[![License](https://img.shields.io/badge/License-MIT%20%2F%20GPL--3.0-blue)](#-许可证)

[快速开始（Docker）](#-60-秒快速开始) · [能力概览](#-agent-能做什么) · [架构](DESIGN.md) · [English](README.md)

<img src="docs/assets/demo-hero.svg" alt="Minductor: AI agent building a production line in Mindustry via MCP" width="880" />

</div>

## 为什么是 Minductor？

大多数游戏 Agent 桥接方案会把几十个原始 API 一股脑塞进 LLM 上下文，让模型逐格操作。Minductor 把工作拆成轻量 **Java 服务端 mod** 和 **Rust daemon / MCP / 渲染器**：

- **上下文友好的 MCP（67 个工具，零提示词膨胀）**：渐进式工具发现（`api_search` → `api_describe` → `api_invoke`）+ 按角色划分的 `--profile`（`builder`、`commander`、`logic`、`vision` 等）。
- **批量建造优先**：一次调用排队最多 256 个方块（`action.build_batch`），支持 `count` / `dx` / `dy` 游程编码、占地/成本预检与异步 `opId` 追踪。
- **完整 Mindustry 深度**：不止移动和采矿——读写/校验 `mlog` 处理器、操作 memory bank、创建/解析/旋转/对比 `.msch` 蓝图、指挥军事单位。
- **内置视觉与 TUI**：渲染 PNG / SVG / ASCII 地图给多模态模型，用 `minductor tui` 实时查看状态、事件和工具调用。
- **兼容原版客户端**：助手使用原版 Mega 单位类型，没装 mod 的玩家也能进服围观 AI 施工。

## 环境要求

- Mindustry **v160.9** 服务器（headless，Java 17）——或直接用下面的 Docker 沙盒
- Node.js **18+**（运行 npm 版 MCP/CLI，无需自己编译 Rust）
- 支持 MCP 的 AI 客户端（Claude Code、Claude Desktop、Cursor、Codex 等）

---

## ⚡ 60 秒快速开始

### 方案 A：零配置 Docker 沙盒（推荐）

一键启动已安装 `minductor-mod.jar` 的 headless Mindustry `v160.9` 服务器，并开放 `6567` 端口，方便用桌面客户端进服围观 AI：

```bash
git clone https://github.com/550W-HOST/minductor.git
cd minductor && docker compose up -d --build
```

容器会自动 `host fortress sandbox`，把 mod bridge 暴露在 `127.0.0.1:47600`，并将 discovery 写到宿主机的 `~/.local/state/minductor/bridge.json`（下面的 MCP 客户端配置无需额外环境变量）。打开 Mindustry 客户端连接 `localhost:6567` 即可观战；`docker compose logs -f` 看日志，`docker compose down` 停止。

然后在 MCP 客户端（Claude Code、Cursor、Codex 等）配置：

```json
{
  "mcpServers": {
    "minductor": {
      "command": "npx",
      "args": ["-y", "@puqing-works/minductor-mcp", "--profile", "builder", "--mode", "hybrid"]
    }
  }
}
```

### 方案 B：已有 Mindustry 服务器

<details>
<summary>在已有的 v160.9 服务器手动安装 mod（需要 Java 17 + Node.js 18+）</summary>

1. 打印 npm 包自带的 mod jar 路径，复制 `minductor-mod.jar` 到服务器的 `mods/`（或 `config/mods/`）：

   ```bash
   npx -y @puqing-works/minductor-mcp --print-mod-jar
   ```

2. 重启服务器，日志出现 `[minductor] mod ready` 即成功（默认监听 `127.0.0.1:47600`）。
3. 使用上面的 MCP JSON 配置；远程服务器见 [docs/REMOTE.md](docs/REMOTE.md)。

</details>

### 💬 先试试这些指令

| 场景 | 示例指令 |
| --- | --- |
| 观察与渲染 | “找到核心，定位最近的铜矿和铅矿，并把这片区域渲染成 PNG。” |
| 批量建造 | “在核心旁边建一条带铅分拣器的传送带，并确认它已经在输送。” |
| 工厂排障 | “检查 dagger 工厂为什么没在生产，并修复瓶颈。” |
| mlog 编程 | “读取 5 号逻辑处理器，解释它的作用并优化限电逻辑。” |
| 蓝图 | “创建一份紧凑的 9×1 铅分拣蓝图，导出为 .msch 并放在核心南边。” |

---

## 🛠 Agent 能做什么

| 领域 | 能力 |
| --- | --- |
| 世界与状态 | 地图 tile/区域、核心资源、建筑、单位、规则、波次、科技树 |
| 建造与蓝图 | 移动、采矿、修复、研究、`action.build_batch`、`.msch` 创建/解析/旋转/对比/放置 |
| 工厂与 Payload | UnitFactory/UnitAssembler 计划、拾取/放下单位与建筑、区域修复/拆除 |
| 军事 | 小队指挥、攻击/跟随目标、单位姿态 |
| 逻辑（mlog） | 读写/校验处理器代码、管理链接、读写 memory cell/bank |
| 观察与调试 | PNG / SVG / ASCII 渲染、事件流、交互式终端 `minductor tui` |

### Profile 与上下文模式

用 `--profile` 匹配任务（默认 `builder`），用 `--mode search|hybrid|direct` 调整工具暴露方式：

| Profile | 适用场景 |
| --- | --- |
| `core` / `vision` | 只读状态与事件 / 只看地图渲染 |
| `builder`（默认） | 建造、采矿、修复、蓝图、渲染 |
| `commander` | `builder` + 军事指挥 |
| `logic` | mlog 处理器、链接与内存 |
| `full` / `admin` | 全部游戏工具 / 额外调试与规则工具（需 `MINDUCTOR_ENABLE_DEBUG=1`） |

完整工具列表以及 `build_batch` / `schematic.create` 示例见 [docs/TOOLS.md](docs/TOOLS.md)。

---

## 🖥 CLI 与终端 TUI

npm 全局安装（`npm i -g @puqing-works/minductor-mcp`）后即可在终端检查、渲染或调试：

```bash
minductor tui                                  # 交互式地图、实时事件与工具面板
minductor status                               # daemon 与 mod 状态
minductor doctor                               # 环境与 bridge 诊断
minductor view render --format png --out map.png
minductor api search "schematic"               # 搜索全部 67 个工具
minductor api call world.get_tile --args '{"x":116,"y":73}'
minductor sessions                             # 查看多个已连接服务器
```

`minductor tui` 支持键盘与鼠标：方向键/WASD 移动光标、`+/-` 缩放、`g`/`c` 跳到助手/核心、`:` 打开工具搜索调用面板、`s` 导出地图、`?` 帮助、`q` 退出。

> `minductor doctor` 会把本地工具链检查（`jdk17`、`server-jar`、`mod-jar`）与在线服务检查（`mod-health`、`daemon-health`）分开报告。只用 npm 包连接 Docker/远程服务器时，工具链检查失败是正常的；详见 [docs/FAQ.md](docs/FAQ.md)。

---

## 🔒 安全、远程服务器与高级用法

默认情况下 mod 只监听 loopback（`127.0.0.1:47600`），并关闭全部 `debug.*` 工具；支持 `--read-only`、`--rate-limit 10/1` 和 scoped 多会话 token（`MINDUCTOR_DAEMON_TOKENS`）。

- 远程服务器 / SSH 隧道 / 单端口实验模式 → [docs/REMOTE.md](docs/REMOTE.md)
- 批量建造与 `.msch` JSON 示例 → [docs/TOOLS.md](docs/TOOLS.md)
- 常见问题与排障 → [docs/FAQ.md](docs/FAQ.md)
- 架构、协议与源码构建 → [DESIGN.md](DESIGN.md) · [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)
- 变更记录 → [CHANGELOG.md](CHANGELOG.md)

---

## 📄 许可证

Minductor 采用分目录许可证：

- **`mod/`**（Mindustry Java mod）：**GPL-3.0**——它直接链接并反射调用 GPL-3.0 的 Mindustry。见 [mod/LICENSE](mod/LICENSE) / [LICENSE-GPL-3.0](LICENSE-GPL-3.0)。
- **`crates/`、`npm/`、`docs/`、`scripts/`**（Rust daemon、CLI、MCP server、渲染器及工具脚本）：**MIT**——独立 OS 进程，仅通过文档化的 loopback HTTP/JSON 协议与 mod 通信。见 [LICENSE-MIT](LICENSE-MIT)。
- 完整边界见 [LICENSE](LICENSE) 与 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)；npm 包会在 `minductor-mod.jar` 旁附带两份许可证文本与源码地址。

当前状态：67 个工具，headless 路径已针对真实 Mindustry v160.9 端到端验证（32 项 e2e + 单端口 smoke）；桌面真实帧抓取在无显示环境未实测；OAuth 与动态 scoped token 未实现。npm 包：`@puqing-works/minductor-mcp@160.9.4`。
