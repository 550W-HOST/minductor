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

- 主包：`npm/minductor-mcp`（`@puqing-works/minductor-mcp`，MIT）；平台可选包：`@puqing-works/minductor-mcp-{linux-x64,linux-arm64,darwin-x64,darwin-arm64,win32-x64}`，各自包含 `bin/minductor[.exe]`、`bin/minductor-mcp[.exe]`、`bin/minductord[.exe]`、`share/minductor-mod.jar`（GPL-3.0）与许可证文本。
- **版本规则**：npm 包版本跟随所适配的 Mindustry 版本号（semver 补第三位）：当前适配 Mindustry `v160.9` → npm 版本 `160.9.4`，发布 tag `v160.9.4`；升级 Mindustry 时同步修改 `npm/minductor-mcp/package.json` 的 `version` 与全部 `optionalDependencies`，并更新 CI/release 的 `MINDUSTRY_VERSION`（CI 与 release workflow 会校验包版本前缀与 Mindustry 版本一致）。
- JS 启动器 `npm/minductor-mcp/bin/minductor-mcp.js` / `bin/minductor.js` 通过 `createRequire` 解析本平台 optional 包并 `spawn` 原生二进制；MCP 支持 `MINDUCTOR_MCP_BIN` 覆盖、`--print-mod-jar` 与 `--print-platform`；CLI 支持 `MINDUCTOR_CLI_BIN` 并自动将 `MINDUCTOR_MOD_JAR` 设为内置 jar。
- 版本同步：主包 `package.json` 的 `version` 必须与所有 `optionalDependencies` 精确版本一致；release workflow 会检查，并校验 `v<ver>` tag 与包版本一致（发版前同时更新两处）。
- 本地验证：`scripts/npm-pack.sh` 构建 release 二进制并调用 `npm/scripts/make-platform-package.mjs` 生成当前平台包，`npm pack` 产物输出到 `.minductor/artifacts/npm`（默认）；`scripts/npm-smoke.sh` 在 `.minductor/tmp/npm-smoke` 隔离安装两个 tarball 并验证 `--help`、`--print-mod-jar`、`--print-platform`，结束后清理临时目录。
- 发布：`.github/workflows/release.yml` 在 tag `v*` push 时构建 mod jar + 五平台 release 二进制（linux-arm64 用 `cross`）→ 生成平台包并 `npm pack` 主包 → 按平台包→主包顺序 `npm publish --access public`（已存在版本自动 skip），同时创建 GitHub Release 上传 tarball 与 mod jar；`workflow_dispatch` 可手动构建/可选 publish。首次发布前需在 npm 创建/加入 `@550w-host` scope（或改包名）并配置有权发布该 scope 的 token（`NPM_TOKEN` secret）；首次发布后运行 `scripts/npm-trust.sh`（或 `just npm-trust`）为 6 个包配置 GitHub Actions trusted publishing（`npm trust github <pkg> --file release.yml --repo 550W-HOST/minductor --allow-publish`），之后可移除 `NPM_TOKEN` secret，由 workflow 的 `id-token: write` + Node 24/npm OIDC 自动完成发布。注意：npm 对 bypass-2FA 的 granular token 禁止调用 trust API（403），首次发布后配置 trusted publisher 需要交互式 `npm login --registry https://registry.npmjs.org`（带 2FA OTP）后运行 `scripts/npm-trust.sh`，或在 npmjs.com 各包 Settings → Publishing access → Trusted Publisher 中填写 GitHub repo `550W-HOST/minductor`、workflow `release.yml` 并勾选 publish；配置完成后应删除 `NPM_TOKEN` secret 并吊销临时 token。license 采用分目录声明：`mod/` 为 GPL-3.0（见 `mod/LICENSE` / `LICENSE-GPL-3.0`），`crates/` 与 `npm/` 为 MIT（见 `LICENSE-MIT`），根 `LICENSE` 说明边界；npm 包内同时打包两份许可证与 `THIRD_PARTY_NOTICES.md`。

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
- 修改完成后至少执行：`cargo build --workspace`、`cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`，涉及 mod/工具/流式/TUI 时再执行 `scripts/integration.sh`（包含 32 项端到端检查，覆盖批量建造、蓝图生成、写动作、repair + repair_area（批量真实回血）/research/factory/clear queue、possess/release、payload pickup/drop（单位与建筑）、deconstruct_area、logic links、mlog、memory、schematic rotate/diff、game.set_rules、config schema、debug、事件 hub 多订阅/心跳/过滤、多 bridge 会话路由与热加载增删/刷新（真实 server + mock bridge）、MCP stdio + Streamable HTTP + 资源订阅推送、只读/限流/scoped token（profile/sessions/per-token rate）安全 daemon、TUI PTY 冒烟。集成测试同时使用隔离端口 47630/6568（主 server）、47631（主 daemon）、47640（MCP HTTP）、47641（安全 daemon）、47650（mock bridge））。GitHub Actions（`.github/workflows/ci.yml`）执行同样的 fmt/clippy/test + 隔离 integration；CI 可用 `JAVA_HOME`（setup-java Temurin 17）配合 `MINDUCTOR_TOOLCHAIN_HOME` 下的 server jar，脚本兼容本地 `tools/jdk-17` 布局。

## 环境变量完整参考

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
| `MINDUCTOR_ADVERTISE_HOST` | 写入 `bridge.json` 的 host（默认等于 `MINDUCTOR_BIND`）；Docker 沙盒用 `MINDUCTOR_BIND=0.0.0.0` + `MINDUCTOR_ADVERTISE_HOST=127.0.0.1` 让宿主机零配置发现 |
| `MINDUCTOR_GAME_PORT` | 可选 Mindustry 游戏端口（用于多实例/集成测试，如 6568） |
| `MINDUCTOR_ENABLE_DEBUG` | 设为 `1` 启用 mod 侧 `debug.give`/`debug.spawn_unit`/`debug.damage_building`/`debug.set_health`/`game.set_rules` 与 `schematic.place instant`（默认关闭） |
| `MINDUCTOR_MCP_TOKEN` | MCP Streamable HTTP 的 Bearer token（也可用 `--token`；未设置时仅允许 loopback） |
| `MINDUCTOR_INSTALL_DIR` | `scripts/install.sh` 的二进制安装目录（默认 `~/.local/bin`） |
| `MINDUCTOR_TOOLCHAIN_HOME` / `MINDUCTOR_INTEGRATION_DIR` | `scripts/integration.sh` 的工具链根目录 / 隔离运行目录（默认 `.minductor/integration`） |
