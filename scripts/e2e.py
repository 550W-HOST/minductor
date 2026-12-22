#!/usr/bin/env python3
"""End-to-end integration checks for the isolated minductor test stack.

Run via scripts/integration.sh. Uses only the Python standard library.
"""
import base64
import json
import os
import pty
import select
import shutil
import struct
import subprocess
import sys
import termios
import time
import urllib.error
import urllib.request
import fcntl

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
DAEMON_DISC = os.environ.get("MINDUCTOR_DAEMON_DISCOVERY", "")
if not DAEMON_DISC or not os.path.exists(DAEMON_DISC):
    print("e2e: daemon discovery missing (run via scripts/integration.sh)", file=sys.stderr)
    sys.exit(2)
with open(DAEMON_DISC, "r", encoding="utf-8") as f:
    DISC = json.load(f)
BASE = f"http://{DISC['host']}:{DISC['httpPort']}"
TOKEN = DISC["token"]
PASS = []


def ok(msg):
    PASS.append(msg)
    print(f"PASS {msg}", flush=True)


def fail(msg):
    print(f"FAIL {msg}", file=sys.stderr, flush=True)
    raise AssertionError(msg)


def http(method, path, body=None, timeout=35):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(
        BASE + path,
        data=data,
        method=method,
        headers={
            "Authorization": "Bearer " + TOKEN,
            "Content-Type": "application/json",
        },
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            raw = resp.read().decode()
            try:
                return resp.status, json.loads(raw)
            except json.JSONDecodeError:
                return resp.status, raw
    except urllib.error.HTTPError as e:
        raw = e.read().decode()
        try:
            return e.code, json.loads(raw)
        except json.JSONDecodeError:
            return e.code, raw


def tool(name, args=None, expect_ok=True):
    st, res = http("POST", "/v1/tools/call", {"name": name, "args": args or {}})
    if expect_ok and st != 200:
        fail(f"tool {name} failed: HTTP {st} {res}")
    if expect_ok and not isinstance(res, dict):
        fail(f"tool {name} returned non-object: {res!r}")
    return st, res


def ok_tool(name, args=None):
    st, res = tool(name, args)
    if not res.get("ok"):
        fail(f"tool {name} result not ok: {res}")
    return res


def poll_op(op, timeout=6.0):
    op_id = op.get("opId")
    if not op_id:
        fail(f"missing opId in {op}")
    end = time.time() + timeout
    last = op
    while time.time() < end:
        _, res = tool("action.get", {"opId": op_id})
        last = res.get("data", {})
        status = last.get("status")
        if status != "running":
            return last
        time.sleep(0.15)
    fail(f"operation {op_id} still {last.get('status')} after {timeout}s")


def main():
    # 1. daemon health / mod connectivity
    st, health = http("GET", "/v1/health")
    if st != 200 or not health.get("ok"):
        fail(f"daemon health: {st} {health}")
    if not health.get("mod", {}).get("connected"):
        fail(f"mod not connected: {health}")
    ok("daemon health + mod connected")

    # 2. profiles and filtering
    def tool_names(query=""):
        st, res = http("GET", "/v1/tools" + (("?" + query) if query else ""))
        if st != 200:
            fail(f"/v1/tools?{query} -> {st} {res}")
        return {t["name"] for t in res["tools"]}

    builder = tool_names("profile=builder")
    commander = tool_names("profile=commander")
    logic = tool_names("profile=logic")
    full = tool_names("profile=full")
    admin = tool_names("profile=admin")
    if "action.build" not in builder or "military.attack" in builder:
        fail("builder profile boundary incorrect")
    if "military.attack" not in commander or "military.attack" not in full:
        fail("commander/full profile missing military tools")
    if "schematic.info" not in builder or "schematic.place" not in builder:
        fail("builder profile missing schematic tools")
    if "logic.set_code" not in logic or "logic.set_code" not in full:
        fail("logic profile missing logic tools")
    if "debug.give" in full or "debug.give" not in admin:
        fail("full/admin debug boundary incorrect")
    st, res = http("POST", "/v1/tools/call", {"name": "military.attack", "args": {"x": 100, "y": 73}, "profile": "builder"})
    if st != 403:
        fail(f"builder profile should reject military.attack, got {st} {res}")
    st, res = http("GET", "/v1/tools?profile=commander&include=military.*")
    if st != 200 or not res.get("tools") or any(not t["name"].startswith("military.") for t in res["tools"]):
        fail(f"include filter failed: {st} {res}")
    ok("profiles / include / exclude filtering")

    # 3. state + content + tile
    state = ok_tool("game.get_state")["data"]
    if not state.get("inGame"):
        fail("game is not in game")
    core = state.get("core") or {}
    cx, cy = int(core.get("x", 116)), int(core.get("y", 73))
    ok(f"game state: map={state.get('map', {}).get('name')} core=({cx},{cy})")

    # 4. mlog validation
    r = ok_tool("logic.validate_mlog", {"code": 'print "hello"\nend'})["data"]
    if not r.get("valid") or r.get("instructions", 0) < 1:
        fail(f"valid mlog rejected: {r}")
    r = ok_tool("logic.validate_mlog", {"code": "this is not valid mlog ???"})["data"]
    if r.get("valid"):
        fail(f"invalid mlog accepted: {r}")
    ok("mlog validate (valid + invalid)")

    # 5. build logic processor and sorter
    proc_pos = (cx - 4, cy)
    sorter_pos = (cx - 6, cy)
    op = ok_tool("action.build", {"block": "logic-processor", "x": proc_pos[0], "y": proc_pos[1], "rotation": 0, "timeoutTicks": 300})["data"]
    res = poll_op(op)
    if res.get("status") != "done":
        fail(f"logic-processor build failed: {res}")
    op = ok_tool("action.build", {"block": "sorter", "x": sorter_pos[0], "y": sorter_pos[1], "rotation": 0, "timeoutTicks": 300})["data"]
    res = poll_op(op)
    if res.get("status") != "done":
        fail(f"sorter build failed: {res}")
    ok("build logic-processor + sorter")

    # 6. logic processor tools
    proc_list = ok_tool("logic.list_processors")["data"]
    if not proc_list.get("processors"):
        fail(f"no processors listed: {proc_list}")
    proc_id = proc_list["processors"][0]["id"]
    code = 'print "hello"\nend'
    set_res = ok_tool("logic.set_code", {"id": proc_id, "code": code})["data"]
    if set_res.get("instructions", 0) < 1:
        fail(f"set_code result bad: {set_res}")
    got = ok_tool("logic.get_processor", {"id": proc_id})["data"]
    if got.get("code") != code or not got.get("variables"):
        fail(f"processor readback mismatch: {got}")
    st, err = tool("logic.set_code", {"id": proc_id, "code": "not valid mlog ???"}, expect_ok=False)
    if st == 200:
        fail("invalid mlog set_code unexpectedly succeeded")
    ok("logic.list/get/set_code")

    # 6b. memory cell tools
    mem_pos = (cx - 7, cy)
    op = ok_tool("action.build", {"block": "memory-cell", "x": mem_pos[0], "y": mem_pos[1], "rotation": 0, "timeoutTicks": 300})["data"]
    res = poll_op(op)
    if res.get("status") != "done":
        fail(f"memory-cell build failed: {res}")
    mems = ok_tool("logic.list_memories")["data"]
    mem = next((m for m in mems.get("memories", []) if m.get("x") == mem_pos[0] and m.get("y") == mem_pos[1]), None)
    if not mem:
        fail(f"memory cell missing from list: {mems}")
    mem_id = mem["id"]
    st, res = tool("logic.write_memory", {"id": mem_id, "index": 3, "value": 42.5})
    if st != 200:
        fail(f"write memory failed: {st} {res}")
    vals = ok_tool("logic.read_memory", {"id": mem_id})["data"]
    if abs(float(vals["numbers"][3]) - 42.5) > 1e-9:
        fail(f"memory readback mismatch: index3={vals['numbers'][3]}")
    st, res = tool("logic.write_memory", {"id": mem_id, "index": 9999, "value": 1}, expect_ok=False)
    if st == 200:
        fail("out-of-range memory write unexpectedly succeeded")
    ok("logic.list_memories + read/write_memory")

    # 7. configure sorter + verify area includes it
    st, res = tool("action.configure", {"x": sorter_pos[0], "y": sorter_pos[1], "config": "copper"})
    if st != 200:
        fail(f"configure by x,y failed: {st} {res}")
    tile = ok_tool("world.get_tile", {"x": sorter_pos[0], "y": sorter_pos[1]})["data"]
    if tile.get("building", {}).get("config") != "copper":
        fail(f"sorter config not applied: {tile}")
    area = ok_tool("world.query_area", {"x": sorter_pos[0] - 3, "y": sorter_pos[1] - 3, "w": 12, "h": 12})["data"]
    ids = {b["id"] for b in area.get("buildings", [])}
    bid = tile["building"]["id"]
    if bid not in ids:
        fail(f"area query missing sorter building {bid}: {sorted(ids)}")
    st, res = tool("action.configure", {"buildingId": bid, "config": "lead"})
    if st != 200:
        fail(f"configure by buildingId failed: {st} {res}")
    tile = ok_tool("world.get_tile", {"x": sorter_pos[0], "y": sorter_pos[1]})["data"]
    if tile.get("building", {}).get("config") != "lead":
        fail(f"sorter config by id not applied: {tile}")
    ok("configure building by tile/id + area building list")

    # 8. debug give / withdraw / deposit
    st, res = tool("debug.give", {"item": "lead", "amount": 25})
    if st != 200:
        fail(f"debug.give failed: {st} {res}")
    st, res = tool("action.withdraw", {"item": "copper", "amount": 5})
    if st != 200:
        fail(f"withdraw failed: {st} {res}")
    state = ok_tool("game.get_state")["data"]
    if state.get("assistant", {}).get("stack", {}).get("amount") != 5:
        fail(f"assistant stack after withdraw: {state.get('assistant')}")
    st, res = tool("action.deposit", {"amount": 2})
    if st != 200:
        fail(f"deposit failed: {st} {res}")
    state = ok_tool("game.get_state")["data"]
    if state.get("assistant", {}).get("stack", {}).get("amount") != 3:
        fail(f"assistant stack after deposit: {state.get('assistant')}")
    ok("debug.give + withdraw + deposit")

    # 9. spawn units + military tools
    st, res = tool("debug.spawn_unit", {"type": "dagger", "team": "sharded", "x": cx - 8, "y": cy, "count": 2})
    if st != 200:
        fail(f"spawn ally failed: {st} {res}")
    st, res = tool("debug.spawn_unit", {"type": "dagger", "team": "crux", "x": cx - 16, "y": cy, "count": 1})
    if st != 200:
        fail(f"spawn enemy failed: {st} {res}")
    units = ok_tool("entity.list_units", {"limit": 50})["data"]["units"]
    ally = [u for u in units if u["team"] == "sharded" and not u.get("assistant")]
    enemy = [u for u in units if u["team"] == "crux"]
    if not ally or not enemy:
        fail(f"spawned units missing: {units}")
    aid, eid = ally[0]["id"], enemy[0]["id"]
    before = ok_tool("entity.get_unit", {"id": aid})["data"]
    st, res = tool("military.command_units", {"command": "move", "x": cx - 11, "y": cy, "unitIds": [aid]})
    if st != 200:
        fail(f"command_units move failed: {st} {res}")
    moved = False
    end = time.time() + 5
    while time.time() < end:
        after = ok_tool("entity.get_unit", {"id": aid})["data"]
        if abs(after["x"] - before["x"]) > 1.0:
            moved = True
            break
        time.sleep(0.2)
    if not moved:
        fail("ally unit did not move after command_units move")
    st, res = tool("military.set_stance", {"stance": "holdPosition", "unitIds": [aid]})
    if st != 200:
        fail(f"set_stance failed: {st} {res}")
    st, res = tool("military.follow", {"unitId": eid})
    if st != 200:
        fail(f"follow failed: {st} {res}")
    follow_op = res["data"]
    st, res = tool("military.attack", {"unitId": eid, "timeoutTicks": 900})
    if st != 200:
        fail(f"attack failed: {st} {res}")
    attack_res = poll_op(res["data"], timeout=8.0)
    # follow was superseded by attack; attack should complete when enemy dies
    follow_res = poll_op(follow_op, timeout=2.0)
    if follow_res.get("status") not in ("cancelled", "done", "failed"):
        fail(f"follow op unexpected status: {follow_res}")
    if attack_res.get("status") not in ("done", "failed"):
        fail(f"attack op unexpected: {attack_res}")
    st, gone = tool("entity.get_unit", {"id": eid}, expect_ok=False)
    if st == 200:
        fail(f"enemy unit should be gone after attack: {gone}")
    ok("spawn units + command_units + set_stance + follow + attack")

    # 10. respawn assistant
    st, res = tool("action.respawn", {})
    if st != 200:
        fail(f"respawn failed: {st} {res}")
    resp = res["data"]
    if resp.get("status") != "done" or not resp.get("data", {}).get("id"):
        fail(f"respawn result unexpected: {resp}")
    ok("action.respawn")

    # 10b. tech tree / waves / rules
    tech = ok_tool("content.tech_tree", {"query": "conveyor", "limit": 5})["data"]
    if tech.get("total", 0) < 1 or not tech.get("nodes"):
        fail(f"tech tree query returned nothing: {tech}")
    node = tech["nodes"][0]
    if node.get("content") != "conveyor" or not isinstance(node.get("objectives"), list):
        fail(f"tech tree node shape unexpected: {node}")
    waves = ok_tool("game.get_waves")["data"]
    if "wave" not in waves or not isinstance(waves.get("spawns"), list):
        fail(f"waves shape unexpected: {waves}")
    rules = ok_tool("game.get_rules")["data"]
    if "infiniteResources" not in rules or "mode" not in rules:
        fail(f"rules shape unexpected: {rules}")
    ok("content.tech_tree + game.get_waves + game.get_rules")

    # 10c. schematic export/info/place (single sorter roundtrip)
    st, exp = tool("schematic.export", {"x": sorter_pos[0], "y": sorter_pos[1], "w": 1, "h": 1, "name": "e2e-sorter", "description": "roundtrip"})
    if st != 200 or not exp.get("data", {}).get("base64"):
        fail(f"schematic.export failed: {st} {exp}")
    b64 = exp["data"]["base64"]
    if exp["data"].get("tileCount") != 1:
        fail(f"schematic.export expected 1 tile: {exp['data']}")
    info = ok_tool("schematic.info", {"base64": b64, "includeTiles": True})["data"]
    if info.get("tileCount") != 1 or info.get("tiles", [{}])[0].get("block") != "sorter":
        fail(f"schematic.info mismatch: {info}")
    if info["tiles"][0].get("config") != "lead":
        fail(f"schematic.info did not preserve config: {info['tiles']}")
    st, err = tool("schematic.info", {"base64": "!!!not-base64!!!"}, expect_ok=False)
    if st == 200:
        fail("invalid schematic base64 accepted")
    st, op = tool("action.deconstruct", {"x": sorter_pos[0], "y": sorter_pos[1], "timeoutTicks": 300})
    if st != 200:
        fail(f"deconstruct sorter before schematic place failed: {st} {op}")
    res = poll_op(op["data"])
    if res.get("status") != "done":
        fail(f"deconstruct sorter failed: {res}")
    st, res = tool("schematic.place", {"base64": b64, "x": sorter_pos[0], "y": sorter_pos[1], "timeoutTicks": 600})
    if st != 200:
        fail(f"schematic.place failed: {st} {res}")
    placed = poll_op(res["data"])
    if placed.get("status") != "done":
        fail(f"schematic.place op failed: {placed}")
    tile = ok_tool("world.get_tile", {"x": sorter_pos[0], "y": sorter_pos[1]})["data"]
    if tile.get("block") != "sorter" or tile.get("building", {}).get("config") != "lead":
        fail(f"schematic roundtrip tile mismatch: {tile}")
    ok("schematic.export/info/place roundtrip")

    # 11. view.render_map png/svg/ascii
    st, res = tool("view.render_map", {"x": cx - 8, "y": cy - 6, "w": 24, "h": 16, "format": "png"})
    if st != 200:
        fail(f"render png failed: {st} {res}")
    image = res["image"]
    raw = base64.b64decode(image["data"])
    if raw[:8] != b"\x89PNG\r\n\x1a\n":
        fail("render png did not return PNG bytes")
    art_dir = os.environ.get("MINDUCTOR_INTEGRATION_ARTIFACTS")
    if art_dir:
        os.makedirs(art_dir, exist_ok=True)
        with open(os.path.join(art_dir, "e2e-map.png"), "wb") as f:
            f.write(raw)
    st, res = tool("view.render_map", {"format": "ascii", "w": 20, "h": 12})
    if st != 200 or not res.get("data", {}).get("ascii"):
        fail(f"render ascii failed: {st} {res}")
    st, res = tool("view.render_map", {"format": "svg", "w": 16, "h": 10})
    if st != 200 or "<svg" not in res.get("data", {}).get("svg", ""):
        fail(f"render svg failed: {st} {res}")
    ok("view.render_map png/svg/ascii")

    # 12. events batch + stream
    st, res = http("GET", "/v1/events?since=0&timeoutMs=0&max=200")
    if st != 200 or not res.get("events"):
        fail(f"events batch failed: {st} {res}")
    types = {e["type"] for e in res["events"]}
    if "world.load" not in types:
        fail(f"events missing world.load: {types}")
    st, raw = http("GET", "/v1/stream?since=0&maxSeconds=1&heartbeatMs=500", timeout=10)
    if st != 200 or '"type"' not in raw:
        fail(f"event stream failed: {st} {str(raw)[:200]}")
    ok("events batch + NDJSON stream")

    # 13. CLI smoke
    bin_cli = os.path.join(REPO, "target/debug/minductor")
    env = os.environ.copy()
    out = subprocess.run([bin_cli, "doctor"], env=env, capture_output=True, text=True, timeout=20)
    if out.returncode != 0 or "FAIL" in out.stdout:
        fail(f"CLI doctor failed: {out.returncode} {out.stdout} {out.stderr}")
    out = subprocess.run([bin_cli, "api", "search", "mlog", "--limit", "5"], env=env, capture_output=True, text=True, timeout=20)
    if out.returncode != 0 or "logic.validate_mlog" not in out.stdout:
        fail(f"CLI search mlog failed: {out.returncode} {out.stdout} {out.stderr}")
    ok("CLI doctor + api search")

    # 14. MCP stdio smoke
    bin_mcp = os.path.join(REPO, "target/debug/minductor-mcp")
    msgs = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05", "clientInfo": {"name": "e2e", "version": "1"}}},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
        {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "api_search", "arguments": {"query": "mlog"}}},
        {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "api_invoke", "arguments": {"name": "logic.validate_mlog", "args": {"code": "print \"hi\"\nend"}}}},
        {"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "game_get_state", "arguments": {}}},
        {"jsonrpc": "2.0", "id": 6, "method": "resources/list", "params": {}},
        {"jsonrpc": "2.0", "id": 7, "method": "resources/read", "params": {"uri": "minductor://guide"}},
        {"jsonrpc": "2.0", "id": 8, "method": "resources/read", "params": {"uri": "minductor://state"}},
        {"jsonrpc": "2.0", "id": 9, "method": "resources/read", "params": {"uri": "minductor://tools"}},
        {"jsonrpc": "2.0", "id": 10, "method": "prompts/list", "params": {}},
        {"jsonrpc": "2.0", "id": 11, "method": "prompts/get", "params": {"name": "mindustry_task", "arguments": {"goal": "Inspect the core"}}},
    ]
    payload = "\n".join(json.dumps(m) for m in msgs) + "\n"
    proc = subprocess.run(
        [bin_mcp, "--profile", "full", "--mode", "hybrid"],
        input=payload,
        env=env,
        capture_output=True,
        text=True,
        timeout=20,
    )
    if proc.returncode != 0:
        fail(f"MCP exited {proc.returncode}: {proc.stderr}")
    responses = {}
    for line in proc.stdout.splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        if "id" in obj:
            responses[obj["id"]] = obj
    if responses.get(1, {}).get("result", {}).get("serverInfo", {}).get("name") != "minductor":
        fail(f"MCP initialize bad: {responses.get(1)}")
    tool_names_mcp = {t["name"] for t in responses.get(2, {}).get("result", {}).get("tools", [])}
    if not {"api_search", "api_describe", "api_invoke", "game_get_state"} <= tool_names_mcp:
        fail(f"MCP tools/list missing core tools: {sorted(tool_names_mcp)}")
    text3 = json.dumps(responses.get(3))
    if "logic.validate_mlog" not in text3:
        fail(f"MCP api_search mlog missing expected tool: {text3[:300]}")
    text4 = json.dumps(responses.get(4))
    if "mlog valid" not in text4:
        fail(f"MCP api_invoke mlog failed: {text4[:300]}")
    if "isError" in responses.get(5, {}).get("result", {}) and responses[5]["result"]["isError"]:
        fail(f"MCP game_get_state failed: {responses.get(5)}")
    res_names = {r.get("uri") for r in responses.get(6, {}).get("result", {}).get("resources", [])}
    if not {"minductor://guide", "minductor://state", "minductor://events", "minductor://tools"} <= res_names:
        fail(f"MCP resources/list incomplete: {res_names}")
    if "Minductor usage guide" not in json.dumps(responses.get(7)):
        fail(f"MCP guide resource bad: {responses.get(7)}")
    if "inGame" not in json.dumps(responses.get(8)):
        fail(f"MCP state resource bad: {responses.get(8)}")
    if "schematic" not in json.dumps(responses.get(9)):
        fail(f"MCP tools resource bad: {responses.get(9)}")
    prompts = responses.get(10, {}).get("result", {}).get("prompts", [])
    if not prompts or prompts[0].get("name") != "mindustry_task":
        fail(f"MCP prompts/list bad: {responses.get(10)}")
    if "Inspect the core" not in json.dumps(responses.get(11)):
        fail(f"MCP prompts/get bad: {responses.get(11)}")
    ok("MCP stdio initialize/tools/list/api_search/api_invoke + resources/prompts")

    # 15. TUI PTY smoke
    env_tui = os.environ.copy()
    env_tui.setdefault("TERM", "xterm-256color")
    master, slave = pty.openpty()
    try:
        winsize = struct.pack("HHHH", 36, 110, 0, 0)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, winsize)
        proc = subprocess.Popen(
            [bin_cli, "tui", "--refresh-ms", "200", "--width", "28", "--height", "16"],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            env=env_tui,
            close_fds=True,
        )
        os.close(slave)
        slave = -1
        buf = b""
        end = time.time() + 6
        while time.time() < end and b"MINDUCTOR TUI" not in buf:
            r, _, _ = select.select([master], [], [], 0.2)
            if r:
                try:
                    chunk = os.read(master, 65536)
                except OSError:
                    break
                if not chunk:
                    break
                buf += chunk
        if b"MINDUCTOR TUI" not in buf:
            fail(f"TUI did not render header: {buf[:300]!r}")
        time.sleep(0.4)
        os.write(master, b"q")
        end = time.time() + 5
        while time.time() < end and proc.poll() is None:
            r, _, _ = select.select([master], [], [], 0.1)
            if r:
                try:
                    os.read(master, 65536)
                except OSError:
                    break
        if proc.poll() is None:
            proc.kill()
            fail("TUI did not exit on q")
        if proc.returncode != 0:
            fail(f"TUI exit code {proc.returncode}")
        # save plain-text snapshot artifact if configured
        art_dir = os.environ.get("MINDUCTOR_INTEGRATION_ARTIFACTS")
        if art_dir:
            os.makedirs(art_dir, exist_ok=True)
            with open(os.path.join(art_dir, "tui-e2e-snapshot.txt"), "wb") as f:
                f.write(buf)
        ok("TUI PTY smoke (render + q exit)")
    finally:
        try:
            if slave != -1:
                os.close(slave)
        except OSError:
            pass
        try:
            os.close(master)
        except OSError:
            pass
        if proc.poll() is None:
            proc.kill()

    print(f"E2E PASS ({len(PASS)} checks)")


if __name__ == "__main__":
    try:
        main()
    except AssertionError as e:
        print(f"E2E FAILED: {e}", file=sys.stderr)
        sys.exit(1)
