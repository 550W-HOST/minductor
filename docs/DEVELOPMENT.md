# 开发流程约定

本项目的开发流程目标是：**状态可预测、路径固定、尽量不使用 `/tmp`**。

## 目录约定

| 路径 | 用途 | 是否提交 |
| --- | --- | --- |
| `mod/`、`crates/`、`scripts/`、`docs/` | 源码、脚本与文档 | 是 |
| `target/` | Cargo 构建产物 | 否 |
| `mod/build/` | mod 编译产物 | 否 |
| `.minductor/` | 本项目**开发期**的全部运行时状态 | 否（gitignore） |
| `$MINDUCTOR_HOME`（默认 `~/.local/share/minductor`） | 用户级工具链/缓存（JDK 17、`server-release.jar`、Mindustry runtime 数据） | 外部目录，不提交 |

`.minductor/` 内部结构（由 `scripts/dev-env.sh` 自动创建并使用）：

```text
.minductor/
├── run/          # bridge.json / daemon.json / server.pid
├── logs/         # server.log / daemon.log
├── tmp/          # 临时调试文件、一次性输出
├── artifacts/    # 渲染图、截图、测试输出等
└── smoke/        # scripts/smoke.sh 的隔离运行目录（每次清理）
```

**不要在 `/tmp` 下创建项目脚本、交接文件、测试 discovery 或调试产物**；一次性文件放 `.minductor/tmp/`，可复用的放 `docs/`、`scripts/` 或 `.minductor/artifacts/`。需要全新环境时执行 `just clean-dev`（或 `rm -rf .minductor`）。

## 标准流程

```bash
# 1. 首次准备（幂等）：JDK 17 + server-release.jar + mod jar
./scripts/bootstrap.sh

# 2. 激活开发环境（设置 discovery/log/daemon 二进制路径）
source scripts/dev-env.sh

# 3. 启动/查看/停止带 mod 的 headless 服务器
./scripts/start-server.sh
./target/debug/minductor status
./target/debug/minductor doctor
./scripts/stop-server.sh

# 4. 构建与测试
cargo build --workspace
cargo test --workspace
./scripts/smoke.sh
./scripts/integration.sh   # 隔离端口(47630/6568)与独立 server/daemon 的完整端到端
minductor tui              # 交互调试控制台
```

如果安装了 `just`，可以用等价入口：

```bash
just bootstrap   # 准备环境
just build       # cargo build --workspace
just test        # cargo test --workspace
just fmt         # cargo fmt --all -- --check
just clippy      # cargo clippy --workspace --all-targets -- -D warnings
just ci          # 本地完整 CI gate: fmt + clippy + test + integration
just start       # 启动 headless server
just stop        # 停止 headless server
just smoke       # 端到端冒烟（需要 server 已启动）
just integration # 隔离端口的完整端到端（自动启停 server/daemon，含单端口挂载 smoke）
just mount-smoke # 仅运行单端口挂载模式 smoke（游戏端口同时承载 HTTP + 游戏协议）
just install     # 构建 release 并安装二进制到 ~/.local/bin（可用 MINDUCTOR_INSTALL_DIR 覆盖）
just npm-pack    # 打包当前平台的 npm MCP 包到 .minductor/artifacts/npm
just npm-smoke   # 隔离安装本地 npm tarball 并冒烟测试启动器
just env         # 打印 source scripts/dev-env.sh
just clean-dev   # 清理 .minductor/
```

## npm 打包与发布

- 主包：`npm/minductor-mcp`（`@550w-host/minductor-mcp`）；平台可选包：`@550w-host/minductor-mcp-{linux-x64,linux-arm64,darwin-x64,darwin-arm64,win32-x64}`，各自包含 `bin/minductor-mcp[.exe]`、`bin/minductord[.exe]` 与 `share/minductor-mod.jar`。
- JS 启动器 `npm/minductor-mcp/bin/minductor-mcp.js` 通过 `createRequire` 解析本平台 optional 包并 `spawn` 原生二进制；支持 `MINDUCTOR_MCP_BIN` 覆盖、`--print-mod-jar` 与 `--print-platform`。
- 版本同步：主包 `package.json` 的 `version` 必须与所有 `optionalDependencies` 精确版本一致；release workflow 会检查，并校验 `v<ver>` tag 与包版本一致（发版前同时更新两处）。
- 本地验证：`scripts/npm-pack.sh` 构建 release 二进制并调用 `npm/scripts/make-platform-package.mjs` 生成当前平台包，`npm pack` 产物输出到 `.minductor/artifacts/npm`（默认）；`scripts/npm-smoke.sh` 在 `.minductor/tmp/npm-smoke` 隔离安装两个 tarball 并验证 `--help`、`--print-mod-jar`、`--print-platform`，结束后清理临时目录。
- 发布：`.github/workflows/release.yml` 在 tag `v*` push 时构建 mod jar + 五平台 release 二进制（linux-arm64 用 `cross`）→ 生成平台包并 `npm pack` 主包 → 用 `NPM_TOKEN` secret 按平台包→主包顺序 `npm publish --access public`，同时创建 GitHub Release 上传 tarball 与 mod jar；`workflow_dispatch` 可手动构建/可选 publish。首次发布前需在 npm 创建/加入 `@550w-host` scope（或改包名）并配置有权发布该 scope 的 token；license 字段尚未声明（待项目 LICENSE 决定后补充，避免无许可发布）。

## Discovery 与运行时默认值

`source scripts/dev-env.sh` 后，开发期 discovery 固定为：

- mod bridge：`./.minductor/run/bridge.json`
- daemon：`./.minductor/run/daemon.json`
- daemon 日志：`./.minductor/logs/daemon.log`

不带 `dev-env.sh` 时，程序自身遵循 XDG 约定（不再回退到 `/tmp`）：

1. 显式环境变量 `MINDUCTOR_DISCOVERY` / `MINDUCTOR_DAEMON_DISCOVERY`；
2. `$XDG_RUNTIME_DIR/minductor/`（若设置）；
3. `$XDG_STATE_HOME/minductor/`，否则 `~/.local/state/minductor/`。

## 开发与测试纪律

- 启动/停止服务器一律用 `scripts/start-server.sh` / `scripts/stop-server.sh`，通过 `.minductor/run/server.pid` 防重复与安全停止；不要 `pkill` 模糊匹配。
- 集成测试若需要独立 daemon，使用 `.minductor/tmp/` 或 `.minductor/smoke/` 下的 discovery/日志，端口避开 `47600`/`47610`；测试结束停止自己启动的进程并清理临时目录。
- `scripts/integration.sh` 末尾会运行 `scripts/mount-smoke.sh`（隔离 `.minductor/mount-smoke/`，默认游戏/挂载端口 6572、daemon 47634），验证 `MINDUCTOR_MOUNT_GAME_PORT=1` 下游戏端口同时响应 HTTP health/daemon 工具调用和游戏 TCP 首包；该脚本也可单独通过 `just mount-smoke` 运行。
- 写操作测试在 sandbox 地图或独立 server 实例上进行，避免破坏共享的调试服务器状态。
- 渲染/导出产物默认写入 `.minductor/artifacts/`。
- 构建下载的临时文件放在目标目录旁边（如 `$MINDUCTOR_HOME/tmp/`），不使用 `/tmp`。
- 任务交接与协作使用 Zeron 项目 `minductor` 中的项目会话（通过 `send_message` 发送交接说明），避免在 `/tmp` 留存交接文件。
- 修改完成后至少执行：`cargo build --workspace`、`cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`，涉及 mod/工具/流式/TUI 时再执行 `scripts/integration.sh`（包含 30 项端到端检查：写动作、repair + repair_area（批量真实回血）/research/factory/clear queue、possess/release、payload pickup/drop（单位与建筑）、deconstruct_area、logic links、mlog、memory、schematic rotate/diff、game.set_rules、config schema、debug、事件 hub 多订阅/心跳/过滤、多 bridge 会话路由与热加载增删/刷新（真实 server + mock bridge）、MCP stdio + Streamable HTTP + 资源订阅推送、只读/限流/scoped token（profile/sessions/per-token rate）安全 daemon、TUI PTY 冒烟。集成测试同时使用隔离端口 47630/6568（主 server）、47631（主 daemon）、47640（MCP HTTP）、47641（安全 daemon）、47650（mock bridge））。GitHub Actions（`.github/workflows/ci.yml`）执行同样的 fmt/clippy/test + 隔离 integration；CI 可用 `JAVA_HOME`（setup-java Temurin 17）配合 `MINDUCTOR_TOOLCHAIN_HOME` 下的 server jar，脚本兼容本地 `tools/jdk-17` 布局。
