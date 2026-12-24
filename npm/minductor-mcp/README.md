# @puqing-works/minductor-mcp

MCP server for **Minductor**, the Mindustry agent control plane. This package
bundles the `minductor-mcp` MCP server, its sibling `minductord` daemon, the
`minductor` CLI/TUI, and `minductor-mod.jar` for your platform via optional
native packages:

| Platform | Optional package |
| --- | --- |
| Linux x64 | `@puqing-works/minductor-mcp-linux-x64` |
| Linux arm64 | `@puqing-works/minductor-mcp-linux-arm64` |
| macOS x64 | `@puqing-works/minductor-mcp-darwin-x64` |
| macOS arm64 | `@puqing-works/minductor-mcp-darwin-arm64` |
| Windows x64 | `@puqing-works/minductor-mcp-win32-x64` |

## MCP client configuration (stdio)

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

Or install globally:

```bash
npm install -g @puqing-works/minductor-mcp
minductor-mcp --profile builder --mode hybrid
# CLI / TUI are installed too
minductor status
minductor tui


Useful flags:

- `--profile core|builder|commander|logic|vision|full|admin` (default `builder`)
- `--mode search|hybrid|direct` (default `hybrid`)
- `--include` / `--exclude` (comma-separated categories or tool names)
- `--session <id>` (multi-bridge session routing)
- `--read-only` / `--rate-limit <requests>/<seconds>`
- `--http --bind 127.0.0.1 --port 8765 --token <secret>` (Streamable HTTP mode)

The launcher automatically spawns the bundled `minductord` daemon when no
healthy daemon is already running. Discovery defaults to
`~/.local/share/minductor/run/daemon.json` (override with
`MINDUCTOR_DAEMON_DISCOVERY`). Set `MINDUCTOR_MCP_BIN` to run a custom
`minductor-mcp` binary instead of the bundled platform binary.

## Mod jar helper

Print the path of the bundled Mindustry mod jar:

```bash
npx -y @puqing-works/minductor-mcp --print-mod-jar
```

Copy it into your Mindustry server `mods/` directory (for example
`config/mods/minductor-mod.jar` in a server runtime directory), then start the
server with `MINDUCTOR_ENABLE_DEBUG=1` if debug actions are needed.

Note: the npm package ships the external agent control plane; the Mindustry
game/server still requires Java 17 and its own server jar.

## Docker sandbox

From a repository checkout, `docker compose up -d --build` starts a headless
Mindustry v160.9 sandbox with the mod installed and discovery written to the
host's `~/.local/state/minductor/bridge.json` (game port `6567`, bridge port
`47600`).

## License

- Rust binaries and Node launchers in this package: **MIT** (`LICENSE-MIT`).
- Bundled `share/minductor-mod.jar`: **GPL-3.0** (`share/LICENSE-GPL-3.0`),
  source at https://github.com/550W-HOST/minductor (`mod/`).
- See `THIRD_PARTY_NOTICES.md` and the main package `LICENSE` for details.
