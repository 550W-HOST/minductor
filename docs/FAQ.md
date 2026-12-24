# FAQ and troubleshooting

**The agent says it cannot find the mod / daemon cannot connect.**

1. Check server logs for `[minductor] mod ready`.
2. Confirm the bridge and MCP/daemon see the same discovery file. Default paths: `$XDG_RUNTIME_DIR/minductor/bridge.json` or `~/.local/state/minductor/bridge.json` (clients fall back to the state path if the runtime file is missing). Set `MINDUCTOR_DISCOVERY` to point at a specific file.
3. For remote servers follow [REMOTE.md](REMOTE.md). For Docker use `docker compose logs -f` and verify `${HOME}/.local/state/minductor/bridge.json` exists on the host.
4. A `401 Unauthorized` from `/v1/health` means the bearer token changed or you are using a different server instance; copy the new `bridge.json` or set `MINDUCTOR_TOKEN` on the server and restart.

**`minductor doctor` reports FAIL for `jdk17`, `server-jar` or `mod-jar`.**

Those checks inspect the local source-toolchain layout (`MINDUCTOR_HOME`, `MINDUCTOR_JAVA_HOME`, `MINDUCTOR_SERVER_JAR`, `MINDUCTOR_MOD_JAR`). If you only installed the npm package and connect to a Docker/remote/existing server, those three toolchain checks are expected to fail while `mod-health` and `daemon-health` matter. Build from source (`scripts/bootstrap.sh`) or set `MINDUCTOR_JAVA_HOME` / `MINDUCTOR_SERVER_JAR` / `MINDUCTOR_MOD_JAR` when you want all checks to pass. The npm `minductor` CLI launcher already sets `MINDUCTOR_MOD_JAR` to the bundled jar when available.

**Port `47600` is already in use.**

Set `MINDUCTOR_PORT=47601` on the game server so the mod writes the new `httpPort` into discovery; restart the daemon/MCP client. If using Docker, stop the other process using `47600` or edit the published port and rerun with a matching discovery path.

**Connected but the tool list is empty.**

Check `--profile`, `--include` and `--exclude` in the MCP config; try `--profile builder`. Debug tools additionally require `MINDUCTOR_ENABLE_DEBUG=1` on the server and `--profile admin`.

**Vanilla Mindustry clients crashed on join (`PayloadUnit.clipSize`, `this.type is null`).**

That was caused by an older mod version spawning a custom hidden unit type that unmodded clients did not know. Versions `160.9.1+` use the vanilla Mega unit type (and keep the legacy type only for old-save ID resolution); update `mods/minductor-mod.jar` and restart the server.

**The server log shows repeated `assistant spawned` lines.**

Versions before `160.9.2` could hit vanilla Mega unit-cap death every tick in survival maps. Update to the latest mod jar; assistant respawns now skip the cap-death branch during `add()` and use exponential retry backoff with throttled warnings.

**`MINDUCTOR_MOUNT_GAME_PORT=1` game connection waits ~200ms.**

Only new TCP connections are classified once for up to 200ms; after classification the original socket goes directly to ArcNet, so gameplay traffic has no proxy overhead. HTTP is classified as soon as request bytes arrive. See limitations in [REMOTE.md](REMOTE.md).

**Docker sandbox: AI does not act / I cannot join `localhost:6567`.**

Check `docker compose ps`, `docker compose logs -f mindustry-sandbox`, and that `6567/tcp` + `6567/udp` and `127.0.0.1:47600` are not already used on the host (stop a local server or override `MINDUCTOR_SANDBOX_GAME_PORT`; if you change HTTP port you must rewrite discovery `httpPort` accordingly). The entrypoint automatically runs `host fortress sandbox`; override with `MINDUCTOR_SANDBOX_MAP` / `MINDUCTOR_SANDBOX_MODE`.

**Which license applies?**

`mod/` is GPL-3.0 (Mindustry compatibility); `crates/`, `npm/` and standalone tooling are MIT. See [LICENSE](../LICENSE), [LICENSE-MIT](../LICENSE-MIT) and [LICENSE-GPL-3.0](../LICENSE-GPL-3.0). npm packages include the GPL text and source link with `minductor-mod.jar`.
