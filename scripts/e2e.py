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
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import urllib.parse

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
    # Start a mock second mod bridge for multi-bridge session routing tests.
    mock_disc_path = os.environ.get("MINDUCTOR_MOCK_BRIDGE_DISCOVERY", "")
    mock_port = int(os.environ.get("MINDUCTOR_MOCK_BRIDGE_PORT", "47650"))
    MOCK_SESSION = "mock-session-0001"
    mock_server = None
    if mock_disc_path:
        class MockBridgeHandler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"
            def log_message(self, fmt, *args):
                pass
            def _send_json(self, obj):
                data = json.dumps(obj).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)
            def do_GET(self):
                parsed = urllib.parse.urlparse(self.path)
                path = parsed.path
                qs = urllib.parse.parse_qs(parsed.query)
                if path == "/v1/health":
                    self._send_json({
                        "ok": True, "protocolVersion": 1, "modVersion": "0.1.0-mock",
                        "sessionId": MOCK_SESSION, "pid": 999001, "mode": "headless",
                        "headless": True, "startedAt": 1000, "tick": 5, "inGame": True,
                        "paused": False, "gameVersion": "MockMap",
                    })
                    return
                if path == "/v1/state":
                    self._send_json({
                        "inGame": True, "headless": True, "paused": False, "tick": 5, "wave": 1,
                        "team": "sharded",
                        "map": {"name": "MockMap", "width": 64, "height": 64, "mode": "sandbox", "campaign": False},
                        "rules": {"infiniteResources": True, "waveTimer": False},
                        "counts": {"units": 0, "buildings": 0, "players": 0},
                        "core": None, "resources": {}, "assistant": None,
                    })
                    return
                if path == "/v1/stream":
                    self.send_response(200)
                    self.send_header("Content-Type", "application/x-ndjson")
                    self.send_header("Transfer-Encoding", "chunked")
                    self.end_headers()
                    def send_chunk(obj):
                        data = (json.dumps(obj) + "\n").encode()
                        self.wfile.write(f"{len(data):x}\r\n".encode() + data + b"\r\n")
                        self.wfile.flush()
                    try:
                        since = int(qs.get("since", ["0"])[0])
                        if since < 1:
                            send_chunk({
                                "seq": 1, "ts": int(time.time() * 1000), "tick": 5,
                                "type": "mock.ready", "data": {"mock": True},
                            })
                        while True:
                            time.sleep(1.0)
                            send_chunk({
                                "seq": 1, "ts": int(time.time() * 1000), "tick": 5,
                                "type": "heartbeat", "data": {},
                            })
                    except Exception:
                        return
                    return
                self.send_response(404)
                self.send_header("Content-Length", "0")
                self.end_headers()
        try:
            mock_server = ThreadingHTTPServer(("127.0.0.1", mock_port), MockBridgeHandler)
        except OSError as e:
            fail(f"could not start mock bridge on port {mock_port}: {e}")
        mock_server.daemon_threads = True
        threading.Thread(target=mock_server.serve_forever, daemon=True).start()
        os.makedirs(os.path.dirname(mock_disc_path), exist_ok=True)
        def write_mock_discovery():
            with open(mock_disc_path, "w", encoding="utf-8") as f:
                json.dump({
                    "protocolVersion": 1, "modVersion": "0.1.0-mock", "sessionId": MOCK_SESSION,
                    "token": "mock-token", "host": "127.0.0.1", "httpPort": mock_port,
                    "pid": 999001, "mode": "headless", "startedAt": 1000,
                }, f)
        write_mock_discovery()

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
    if not {"action.build_batch", "schematic.create"} <= builder:
        fail("builder profile missing layout tools")
    if "military.attack" not in commander or "military.attack" not in full:
        fail("commander/full profile missing military tools")
    if "schematic.info" not in builder or "schematic.place" not in builder:
        fail("builder profile missing schematic tools")
    if "logic.set_code" not in logic or "logic.set_code" not in full:
        fail("logic profile missing logic tools")
    if "debug.give" in full or "debug.give" not in admin:
        fail("full/admin debug boundary incorrect")
    if "debug.damage_building" in full or "debug.damage_building" not in admin:
        fail("full/admin debug boundary incorrect for debug.damage_building")
    if "game.set_rules" in full or "game.set_rules" not in admin:
        fail("full/admin debug boundary incorrect for game.set_rules")
    if "action.repair" not in builder or "action.research" not in builder or "action.set_factory_plan" not in builder:
        fail("builder profile missing new action tools")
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

    # 6a2. processor links get/set
    links0 = ok_tool("logic.get_links", {"id": proc_id})["data"]
    if "links" not in links0 or "linkMap" not in links0:
        fail(f"logic.get_links shape unexpected: {links0}")
    st, set_links = tool("logic.set_links", {"id": proc_id, "links": [{"x": sorter_pos[0], "y": sorter_pos[1]}]})
    if st != 200:
        fail(f"logic.set_links failed: {st} {set_links}")
    ld = set_links["data"]
    if len(ld.get("links", [])) != 1:
        fail(f"set_links result count wrong: {ld}")
    link = ld["links"][0]
    if not link.get("valid") or link.get("targetBlock") != "sorter" or not link.get("name"):
        fail(f"link target resolution wrong: {link}")
    if link.get("name") not in ld.get("linkMap", {}):
        fail(f"linkMap missing link name: {ld}")
    got_links = ok_tool("logic.get_links", {"id": proc_id})["data"]
    if len(got_links.get("links", [])) != 1 or got_links["links"][0]["name"] != link["name"]:
        fail(f"logic.get_links mismatch: {got_links}")
    gp = ok_tool("logic.get_processor", {"id": proc_id})["data"]
    if len(gp.get("linkList", [])) != 1 or link["name"] not in gp.get("linkMap", {}):
        fail(f"logic.get_processor links mismatch: {gp}")
    st, bad_links = tool("logic.set_links", {"id": proc_id, "links": [{"x": 0, "y": 0}]}, expect_ok=False)
    if st == 200:
        fail(f"invalid link target accepted: {bad_links}")
    st, clear_links = tool("logic.set_links", {"id": proc_id, "links": []})
    if st != 200 or len(clear_links["data"].get("links", [])) != 0:
        fail(f"clearing links failed: {st} {clear_links}")
    # restore a link for later code tests
    tool("logic.set_links", {"id": proc_id, "links": [{"x": sorter_pos[0], "y": sorter_pos[1], "name": "sorter1"}]})
    ok("logic.get_links/set_links + linkMap/target resolution")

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

    # 10a2. possession / release
    pre_state = ok_tool("game.get_state")["data"]
    home_id = pre_state["assistant"]["id"]
    st, sp = tool("debug.spawn_unit", {"type": "dagger", "team": "sharded", "x": cx - 3, "y": cy + 4, "count": 1})
    if st != 200:
        fail(f"spawn possess target failed: {st} {sp}")
    target_uid = sp["data"]["data"]["unitIds"][0]
    unit_before = ok_tool("entity.get_unit", {"id": target_uid})["data"]
    if "controller" not in unit_before:
        fail(f"unit missing controller field: {unit_before}")
    st, po = tool("action.possess", {"unitId": target_uid})
    if st != 200 or po["data"]["status"] != "done":
        fail(f"action.possess failed: {st} {po}")
    pdata = po["data"]["data"]
    if pdata.get("unitId") != target_uid or pdata.get("homeAssistantId") != home_id:
        fail(f"possess result unexpected: {pdata}")
    state_now = ok_tool("game.get_state")["data"]
    if state_now["assistant"]["id"] != target_uid or not state_now["assistant"].get("possessing"):
        fail(f"assistant did not switch to possessed unit: {state_now.get('assistant')}")
    if not state_now["assistant"].get("controller", "") == "AssistantController":
        # unit controller is only on entity.get_unit, assistant JSON has no controller
        pass
    possess_unit = ok_tool("entity.get_unit", {"id": target_uid})["data"]
    if possess_unit.get("controller") != "AssistantController":
        fail(f"possessed unit controller not AssistantController: {possess_unit}")
    # second possess while already possessing
    st, dup = tool("action.possess", {"unitId": target_uid}, expect_ok=False)
    if st != 409:
        fail(f"double possess should be 409: {st} {dup}")
    # release
    st, ro = tool("action.release", {})
    if st != 200 or ro["data"]["status"] != "done":
        fail(f"action.release failed: {st} {ro}")
    rdata = ro["data"]["data"]
    if rdata.get("restoredHome") is not True or rdata.get("assistantId") != home_id:
        fail(f"release did not restore home assistant: {rdata}")
    if rdata.get("restoredController") == "AssistantController" or not rdata.get("restoredController"):
        fail(f"release did not restore original controller: {rdata}")
    state_after = ok_tool("game.get_state")["data"]
    if state_after["assistant"]["id"] != home_id or state_after["assistant"].get("possessing"):
        fail(f"assistant not restored after release: {state_after.get('assistant')}")
    restored_unit = ok_tool("entity.get_unit", {"id": target_uid})["data"]
    if restored_unit.get("controller") == "AssistantController":
        fail(f"released unit still uses AssistantController: {restored_unit}")
    # error paths
    st, rel = tool("action.release", {}, expect_ok=False)
    if st != 409:
        fail(f"release without possession should be 409: {st} {rel}")
    st, selfp = tool("action.possess", {"unitId": home_id}, expect_ok=False)
    if st != 422 or selfp.get("error", {}).get("code") != "cannot_possess_self":
        fail(f"possess self should be 422 cannot_possess_self: {st} {selfp}")
    st, ep = tool("debug.spawn_unit", {"type": "dagger", "team": "crux", "x": cx - 14, "y": cy + 12, "count": 1})
    if st != 200:
        fail(f"spawn enemy for possess test failed: {st} {ep}")
    enemy_uid = ep["data"]["data"]["unitIds"][0]
    st, enemy_p = tool("action.possess", {"unitId": enemy_uid}, expect_ok=False)
    if st != 422 or enemy_p.get("error", {}).get("code") != "wrong_team":
        fail(f"possess enemy should be 422 wrong_team: {st} {enemy_p}")
    nc_uid = None
    nc_err = None
    for u in ok_tool("content.list", {"type": "units", "query": "", "limit": 500})["data"].get("items", []):
        if u.get("playerControllable") is False:
            st2, ncp2 = tool("debug.spawn_unit", {"type": u["name"], "team": "sharded", "x": cx - 10, "y": cy + 8, "count": 1}, expect_ok=False)
            if st2 == 200:
                nc_uid = ncp2["data"]["data"]["unitIds"][0]
                break
            nc_err = (u["name"], st2, ncp2)
    if nc_uid is None:
        fail(f"could not spawn a non-playerControllable unit: {nc_err}")
    st, ncp_res = tool("action.possess", {"unitId": nc_uid}, expect_ok=False)
    if st != 422 or ncp_res.get("error", {}).get("code") != "not_controllable":
        fail(f"possess non-controllable should be 422 not_controllable: {st} {ncp_res}")
    st, missing = tool("action.possess", {"unitId": 999999}, expect_ok=False)
    if st != 404:
        fail(f"possess missing unit should be 404: {st} {missing}")
    ok("action.possess/release (restore controller/home + error paths)")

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
    if "infiniteResources" not in rules or "mode" not in rules or "possessionAllowed" not in rules:
        fail(f"rules shape unexpected: {rules}")
    # game.set_rules (admin/debug)
    rules_before = ok_tool("game.get_rules")["data"]
    st, sr = tool("game.set_rules", {"waveSpacing": 1234.5, "unitMineSpeedMultiplier": 2.5})
    if st != 200:
        fail(f"game.set_rules failed: {st} {sr}")
    sr_data = sr["data"]
    if abs(float(sr_data.get("waveSpacing", 0)) - 1234.5) > 0.01 or abs(float(sr_data.get("unitMineSpeedMultiplier", 0)) - 2.5) > 0.01:
        fail(f"game.set_rules result mismatch: {sr_data}")
    live_rules = ok_tool("game.get_rules")["data"]
    if abs(float(live_rules.get("waveSpacing", 0)) - 1234.5) > 0.01 or abs(float(live_rules.get("unitMineSpeedMultiplier", 0)) - 2.5) > 0.01:
        fail(f"game.get_rules after set_rules mismatch: {live_rules}")
    st, bad_rule = tool("game.set_rules", {"noSuchRule": True}, expect_ok=False)
    if st != 400:
        fail(f"unknown rule should be 400: {st} {bad_rule}")
    st, bad_type = tool("game.set_rules", {"waveTimer": "yes"}, expect_ok=False)
    if st != 400:
        fail(f"wrong rule type should be 400: {st} {bad_type}")
    st, rr = tool("game.set_rules", {
        "waveSpacing": rules_before["waveSpacing"],
        "unitMineSpeedMultiplier": rules_before["unitMineSpeedMultiplier"],
    })
    if st != 200:
        fail(f"restore rules failed: {st} {rr}")
    restored_rules = ok_tool("game.get_rules")["data"]
    if abs(float(restored_rules["waveSpacing"]) - float(rules_before["waveSpacing"])) > 0.01:
        fail(f"rules restore mismatch: {restored_rules['waveSpacing']} vs {rules_before['waveSpacing']}")
    ok("content.tech_tree + game.get_waves + game.get_rules + game.set_rules")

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

    # schematic rotate/diff
    orig_info = ok_tool("schematic.info", {"base64": b64, "includeTiles": True})["data"]
    orig_rot = int(orig_info["tiles"][0].get("rotation", 0))
    st, rot_res = tool("schematic.rotate", {"base64": b64, "rotation": 1})
    if st != 200 or not rot_res.get("data", {}).get("base64"):
        fail(f"schematic.rotate failed: {st} {rot_res}")
    rot_b64 = rot_res["data"]["base64"]
    rot_info = ok_tool("schematic.info", {"base64": rot_b64, "includeTiles": True})["data"]
    exp_rot = (orig_rot + 1) % 4
    if int(rot_info["tiles"][0].get("rotation", -1)) != exp_rot:
        fail(f"rotated tile rotation mismatch: {rot_info['tiles']} expected {exp_rot}")
    st, diff = tool("schematic.diff", {"a": b64, "b": rot_b64})
    if st != 200:
        fail(f"schematic.diff failed: {st} {diff}")
    dd = diff["data"]
    if dd.get("same") or dd.get("counts", {}).get("changed", 0) < 1:
        fail(f"schematic.diff should detect rotation change: {dd}")
    ch = dd["changed"][0]
    if int(ch["a"].get("rotation", -1)) == int(ch["b"].get("rotation", -1)):
        fail(f"diff changed tile rotations identical: {ch}")
    st, diff_same = tool("schematic.diff", {"a": b64, "b": b64})
    if st != 200 or not diff_same["data"].get("same") or diff_same["data"]["counts"]["changed"] != 0:
        fail(f"schematic.diff identical should be same: {st} {diff_same}")
    st, bad_rot = tool("schematic.rotate", {"base64": b64, "rotation": 4}, expect_ok=False)
    if st == 200:
        fail(f"invalid rotation 4 accepted: {bad_rot}")
    st, bad_diff = tool("schematic.diff", {"a": "!!!not-base64!!!", "b": b64}, expect_ok=False)
    if st == 200:
        fail(f"invalid schematic diff accepted: {bad_diff}")
    ok("schematic.rotate + schematic.diff (changed/same/invalid)")

    # 10d. debug health + action.repair (native heal path)
    tile = ok_tool("world.get_tile", {"x": sorter_pos[0], "y": sorter_pos[1]})["data"]
    repair_bid = tile["building"]["id"]
    repair_max = float(tile["building"]["maxHealth"])
    st, dmg = tool("debug.damage_building", {"buildingId": repair_bid, "amount": 8})
    dmg_data = dmg.get("data", {}).get("data", {}) if isinstance(dmg, dict) else {}
    if st != 200 or float(dmg_data.get("health", repair_max)) >= repair_max:
        fail(f"debug.damage_building failed: {st} {dmg}")
    st, set_hp = tool("debug.set_health", {"buildingId": repair_bid, "health": 10})
    set_data = set_hp.get("data", {}).get("data", {}) if isinstance(set_hp, dict) else {}
    if st != 200 or abs(float(set_data.get("health", -1)) - 10.0) > 0.01:
        fail(f"debug.set_health failed: {st} {set_hp}")
    st, rep = tool("action.repair", {"buildingId": repair_bid, "timeoutTicks": 600})
    if st != 200:
        fail(f"action.repair failed: {st} {rep}")
    rep_res = poll_op(rep["data"], timeout=8.0)
    if rep_res.get("status") != "done" or not rep_res.get("data", {}).get("repaired"):
        fail(f"repair op did not finish: {rep_res}")
    if float(rep_res["data"]["health"]) < repair_max - 0.01:
        fail(f"repair did not restore full health: {rep_res}")
    tile = ok_tool("world.get_tile", {"x": sorter_pos[0], "y": sorter_pos[1]})["data"]
    if float(tile["building"]["health"]) < repair_max - 0.01:
        fail(f"repaired building health mismatch: {tile['building']}")
    # repair_area: damage sorter + logic processor, keep memory cell healthy as skipped full_health
    tool("debug.set_health", {"buildingId": repair_bid, "health": 10})
    proc_tile = ok_tool("world.get_tile", {"x": proc_pos[0], "y": proc_pos[1]})["data"]
    proc_bid = proc_tile["building"]["id"]
    proc_max = float(proc_tile["building"]["maxHealth"])
    st, pset = tool("debug.set_health", {"buildingId": proc_bid, "health": 40})
    if st != 200:
        fail(f"debug.set_health processor failed: {st} {pset}")
    st, ra = tool("action.repair_area", {"x": 109, "y": 73, "w": 5, "h": 1, "allowPartial": False, "timeoutTicks": 2400})
    if st != 200:
        fail(f"action.repair_area failed: {st} {ra}")
    rar = poll_op(ra["data"], timeout=18.0)
    if rar.get("status") != "done" or not rar.get("data", {}).get("repaired") or rar["data"].get("repairedCount") != 2:
        fail(f"repair_area op failed: {rar}")
    ra_targets = rar["data"].get("targets", [])
    if len(ra_targets) != 2 or any(t.get("status") != "done" for t in ra_targets):
        fail(f"repair_area targets wrong: {ra_targets}")
    if any(float(t.get("healthAfter", 0)) < float(t.get("healthMax", 0)) - 0.01 for t in ra_targets):
        fail(f"repair_area targets not full: {ra_targets}")
    if not any(sk.get("reason") == "full_health" for sk in rar["data"].get("skipped", [])):
        fail(f"repair_area missing full_health skipped: {rar['data'].get('skipped')}")
    st_tile = ok_tool("world.get_tile", {"x": sorter_pos[0], "y": sorter_pos[1]})["data"]
    pr_tile = ok_tool("world.get_tile", {"x": proc_pos[0], "y": proc_pos[1]})["data"]
    if float(st_tile["building"]["health"]) < repair_max - 0.01:
        fail(f"repair_area sorter health not full: {st_tile['building']}")
    if float(pr_tile["building"]["health"]) < proc_max - 0.01:
        fail(f"repair_area processor health not full: {pr_tile['building']}")
    st, ra_empty = tool("action.repair_area", {"x": 109, "y": 73, "w": 5, "h": 1})
    if st != 200 or ra_empty["data"]["status"] != "done":
        fail(f"repair_area no-damage area failed: {st} {ra_empty}")
    if ra_empty["data"]["data"].get("count") != 0 or ra_empty["data"]["data"].get("repairedCount") != 0:
        fail(f"repair_area no-damage should count 0: {ra_empty}")
    st, ra_big = tool("action.repair_area", {"x": 109, "y": 73, "w": 65, "h": 1}, expect_ok=False)
    if st != 422 or ra_big.get("error", {}).get("code") != "area_too_large":
        fail(f"repair_area large area should be 422 area_too_large: {st} {ra_big}")
    st, ra_oob = tool("action.repair_area", {"x": -1, "y": 0, "w": 2, "h": 2}, expect_ok=False)
    if st != 400 or ra_oob.get("error", {}).get("code") != "out_of_bounds":
        fail(f"repair_area out of bounds should be 400: {st} {ra_oob}")
    ok("action.repair_area (batch heal to full + skipped full_health + empty/error paths)")
    # enriched building info
    b = ok_tool("entity.get_building", {"id": repair_bid})["data"]
    for key in ("rotation", "dead", "configurable", "potentialEfficiency", "category"):
        if key not in b:
            fail(f"entity.get_building missing enriched field {key}: {b}")
    schema = ok_tool("entity.get_config_schema", {"buildingId": repair_bid})["data"]
    if schema.get("block") != "sorter" or not schema.get("acceptedTypes"):
        fail(f"entity.get_config_schema bad schema: {schema}")
    if "item" not in schema["acceptedTypes"] or "copper" not in schema.get("options", {}).get("items", []):
        fail(f"config schema missing item options: {schema}")
    if schema.get("currentConfig") != "lead":
        fail(f"config schema currentConfig wrong: {schema}")
    st, bad_schema = tool("entity.get_config_schema", {"block": "conveyor"}, expect_ok=False)
    if st != 422:
        fail(f"non-configurable block schema should be 422: {st} {bad_schema}")
    ok("debug.damage_building/set_health + action.repair + enriched building info + config schema")

    # 10e. tech research
    tech_all = ok_tool("content.tech_tree", {"query": "", "limit": 100})["data"]
    candidate = next((n for n in tech_all.get("nodes", [])
                      if not n.get("researched") and not n.get("alwaysUnlocked") and n.get("content")), None)
    if not candidate:
        candidate = next((n for n in tech_all.get("nodes", []) if not n.get("researched") and n.get("content")), None)
    if not candidate:
        fail(f"no un-researched tech node available: {len(tech_all.get('nodes', []))} nodes")
    target = candidate["content"]
    st, research = tool("action.research", {"name": target})
    if st != 200:
        fail(f"action.research failed: {st} {research}")
    rd = research["data"]
    if rd.get("status") != "done" or not rd.get("data", {}).get("researched"):
        fail(f"research result unexpected: {rd}")
    if not rd["data"].get("costWaived"):
        fail(f"sandbox research should waive cost: {rd['data']}")
    after = ok_tool("content.tech_tree", {"query": target, "limit": 10})["data"]
    node = next((n for n in after.get("nodes", []) if n.get("content") == target), None)
    if not node or not node.get("researched"):
        fail(f"tech tree did not record research for {target}: {node}")
    st, again = tool("action.research", {"name": target})
    if st != 200 or not again.get("data", {}).get("data", {}).get("alreadyResearched"):
        fail(f"repeat research should be idempotent: {st} {again}")
    st, bad = tool("action.research", {"name": "no-such-content-xyz"}, expect_ok=False)
    if st == 200:
        fail(f"unknown research content accepted: {bad}")
    ok(f"action.research + content.tech_tree researched state ({target})")

    # 10f. factory plan + queue state
    asst = ok_tool("game.get_state")["data"].get("assistant") or {}
    ax, ay = float(asst.get("x", cx)), float(asst.get("y", cy))
    scan_x, scan_y, scan_w, scan_h = cx - 16, cy - 8, 32, 20
    scan = ok_tool("world.query_area", {"x": scan_x, "y": scan_y, "w": scan_w, "h": scan_h, "tiles": True, "buildings": True, "units": True})["data"]
    blocked = set()
    for t in scan.get("tiles", []):
        fl = (t.get("floor") or "").lower()
        if t.get("block") not in ("air", "", None) or t.get("solid") or "water" in fl or "lava" in fl:
            blocked.add((t["x"], t["y"]))
    for b in scan.get("buildings", []):
        sz = int(b.get("size", 1))
        for dx in range(sz):
            for dy in range(sz):
                blocked.add((b["x"] + dx, b["y"] + dy))
    for u in scan.get("units", []):
        ux, uy = int(float(u.get("x", -999)) // 1), int(float(u.get("y", -999)) // 1)
        for dx in (-1, 0, 1):
            for dy in (-1, 0, 1):
                blocked.add((ux + dx, uy + dy))
    factory_origin = None
    candidates = []
    for oy in range(scan_y + 1, scan_y + scan_h - 3):
        for ox in range(scan_x + 1, scan_x + scan_w - 3):
            if abs(ox + 1 - ax) > 20 or abs(oy + 1 - ay) > 20:
                continue
            if all((ox + dx, oy + dy) not in blocked for dx in range(3) for dy in range(3)):
                candidates.append((ox, oy))
    for cand in candidates[:12]:
        st, attempt = tool("action.build", {"block": "ground-factory", "x": cand[0], "y": cand[1], "rotation": 0, "timeoutTicks": 900}, expect_ok=False)
        if st != 200:
            continue
        fres = poll_op(attempt["data"], timeout=12.0)
        if fres.get("status") == "done":
            factory_origin = cand
            break
    if not factory_origin:
        fail(f"ground-factory build failed in all {len(candidates)} candidate positions")
    ftile = ok_tool("world.get_tile", {"x": factory_origin[0], "y": factory_origin[1]})["data"]
    fbid = ftile["building"]["id"]
    fb = ok_tool("entity.get_building", {"id": fbid})["data"]
    fac = fb.get("factory") or {}
    if fac.get("type") != "unit_factory" or not fac.get("plans"):
        fail(f"factory state missing on get_building: {fb}")
    first_plan = fac["plans"][0]["unit"]
    st, sp = tool("action.set_factory_plan", {"buildingId": fbid, "unit": first_plan})
    if st != 200 or sp["data"]["status"] != "done":
        fail(f"action.set_factory_plan failed: {st} {sp}")
    fb2 = ok_tool("entity.get_building", {"id": fbid})["data"]
    if fb2.get("factory", {}).get("unit") != first_plan:
        fail(f"factory plan not applied: {fb2.get('factory')}")
    st, badp = tool("action.set_factory_plan", {"buildingId": fbid, "plan": 999}, expect_ok=False)
    if st == 200:
        fail(f"invalid factory plan accepted: {badp}")
    st, cq = tool("action.clear_factory_queue", {"buildingId": fbid})
    if st != 200 or cq["data"]["status"] != "done":
        fail(f"action.clear_factory_queue failed: {st} {cq}")
    cqd = cq["data"]["data"]
    if cqd.get("before", {}).get("unit") != first_plan or cqd.get("after", {}).get("currentPlan") != -1:
        fail(f"clear_factory_queue before/after wrong: {cqd}")
    fb3 = ok_tool("entity.get_building", {"id": fbid})["data"]
    if fb3.get("factory", {}).get("currentPlan") != -1 or fb3.get("factory", {}).get("unit"):
        fail(f"factory plan not cleared: {fb3.get('factory')}")
    st, badcq = tool("action.clear_factory_queue", {"buildingId": repair_bid}, expect_ok=False)
    if st != 422 or badcq.get("error", {}).get("code") != "not_factory":
        fail(f"clear_factory_queue non-factory should be 422 not_factory: {st} {badcq}")
    ok(f"entity.get_building factory state + action.set_factory_plan ({first_plan}) + clear_factory_queue")

    # 10g. payload pickup/drop (unit + building)
    st_now = ok_tool("game.get_state")["data"]
    asst_now = st_now.get("assistant") or {}
    if not asst_now.get("canCarryPayload") or float(asst_now.get("payloadCapacity", 0)) <= 0:
        fail(f"assistant lacks payload capability: {asst_now}")
    if asst_now.get("type") != "mega":
        fail(f"assistant must use vanilla mega type for vanilla-client compatibility, got: {asst_now.get('type')}")
    ax0, ay0 = float(asst_now.get("x", cx)), float(asst_now.get("y", cy))
    payload_drop = None
    for c in candidates:
        if not (factory_origin[0] <= c[0] <= factory_origin[0] + 2 and factory_origin[1] <= c[1] <= factory_origin[1] + 2):
            payload_drop = c
            break
    if payload_drop is None:
        fail("no free tile found for payload drop")
    # spawn a friendly dagger near the assistant and pick it up
    st, su = tool("debug.spawn_unit", {"type": "dagger", "team": "sharded", "x": int(round(ax0)) - 2, "y": int(round(ay0)) + 2, "count": 1})
    if st != 200:
        fail(f"spawn payload unit failed: {st} {su}")
    puid = su["data"]["data"]["unitIds"][0]
    st, pk = tool("action.pickup_payload", {"unitId": puid, "timeoutTicks": 900})
    if st != 200:
        fail(f"action.pickup_payload unit failed: {st} {pk}")
    pkr = poll_op(pk["data"], timeout=12.0)
    if pkr.get("status") != "done" or pkr.get("data", {}).get("picked") != "unit":
        fail(f"pickup unit op failed: {pkr}")
    pda = pkr["data"].get("payloadAfter", {})
    if pda.get("payloadCount", 0) < 1 or not any(pl.get("kind") == "unit" and pl.get("unitId") == puid for pl in pda.get("payloads", [])):
        fail(f"payloadAfter missing picked unit: {pkr['data']}")
    st, gone_u = tool("entity.get_unit", {"id": puid}, expect_ok=False)
    if st == 200:
        fail(f"picked-up unit should leave world: {gone_u}")
    st, dp = tool("action.drop_payload", {"x": payload_drop[0], "y": payload_drop[1], "timeoutTicks": 900})
    if st != 200:
        fail(f"action.drop_payload unit failed: {st} {dp}")
    dpr = poll_op(dp["data"], timeout=12.0)
    if dpr.get("status") != "done" or not dpr.get("data", {}).get("dropped") or dpr["data"].get("payloadCount") != 0:
        fail(f"drop unit op failed: {dpr}")
    units_after = ok_tool("entity.list_units", {"limit": 200})["data"].get("units", [])
    dropped_unit = next((u for u in units_after if u.get("type") == "dagger" and u.get("team") == "sharded"
                         and abs(float(u.get("x", -99)) - (payload_drop[0] + 0.5)) < 2.0
                         and abs(float(u.get("y", -99)) - (payload_drop[1] + 0.5)) < 2.0), None)
    if not dropped_unit:
        fail(f"dropped unit not found near {payload_drop}: {units_after}")
    # pickup sorter building, test invalid drop, then drop back at original tile
    sorter_tile = ok_tool("world.get_tile", {"x": sorter_pos[0], "y": sorter_pos[1]})["data"]
    sbid = sorter_tile["building"]["id"]
    st, bkp = tool("action.pickup_payload", {"buildingId": sbid, "timeoutTicks": 900})
    if st != 200:
        fail(f"pickup building failed: {st} {bkp}")
    bkpr = poll_op(bkp["data"], timeout=12.0)
    if bkpr.get("status") != "done" or bkpr.get("data", {}).get("picked") != "building":
        fail(f"pickup building op failed: {bkpr}")
    if not any(pl.get("kind") == "building" and pl.get("block") == "sorter" for pl in bkpr["data"].get("payloadAfter", {}).get("payloads", [])):
        fail(f"building payload missing: {bkpr['data']}")
    tile_air = ok_tool("world.get_tile", {"x": sorter_pos[0], "y": sorter_pos[1]})["data"]
    if tile_air.get("block") != "air":
        fail(f"picked building tile should be air: {tile_air}")
    st, bad_drop = tool("action.drop_payload", {"x": cx, "y": cy, "timeoutTicks": 300}, expect_ok=False)
    if st != 422 or bad_drop.get("error", {}).get("code") != "invalid_drop":
        fail(f"invalid building drop should be 422 invalid_drop: {st} {bad_drop}")
    st, bad_drop2 = tool("action.drop_payload", {"x": -1, "y": -1, "timeoutTicks": 300}, expect_ok=False)
    if st != 400 or bad_drop2.get("error", {}).get("code") != "out_of_bounds":
        fail(f"out-of-bounds drop should be 400 out_of_bounds: {st} {bad_drop2}")
    st, db = tool("action.drop_payload", {"x": sorter_pos[0], "y": sorter_pos[1], "rotation": 0, "timeoutTicks": 900})
    if st != 200:
        fail(f"drop building failed: {st} {db}")
    dbr = poll_op(db["data"], timeout=12.0)
    if dbr.get("status") != "done" or not dbr.get("data", {}).get("dropped"):
        fail(f"drop building op failed: {dbr}")
    restored = ok_tool("world.get_tile", {"x": sorter_pos[0], "y": sorter_pos[1]})["data"]
    if restored.get("block") != "sorter" or restored.get("building", {}).get("config") != "lead":
        area_dbg = ok_tool("world.query_area", {"x": sorter_pos[0] - 5, "y": sorter_pos[1] - 5, "w": 11, "h": 11})["data"]
        fail(f"dropped building mismatch: {restored} op={dbr} buildings={area_dbg.get('buildings')} assistant={ok_tool('game.get_state')['data'].get('assistant')}")
    # error paths
    st, empty_drop = tool("action.drop_payload", {}, expect_ok=False)
    if st != 422 or empty_drop.get("error", {}).get("code") != "no_payload":
        fail(f"drop without payload should be 422 no_payload: {st} {empty_drop}")
    sid_now = (ok_tool("game.get_state")["data"].get("assistant") or {}).get("id")
    st, self_pick = tool("action.pickup_payload", {"unitId": sid_now}, expect_ok=False)
    if st != 422 or self_pick.get("error", {}).get("code") != "cannot_pickup_self":
        fail(f"pickup self should be 422 cannot_pickup_self: {st} {self_pick}")
    st, ep2 = tool("debug.spawn_unit", {"type": "dagger", "team": "crux", "x": cx - 16, "y": cy + 12, "count": 1})
    if st != 200:
        fail(f"spawn enemy for payload test failed: {st} {ep2}")
    enemy_puid = ep2["data"]["data"]["unitIds"][0]
    st, enemy_pick = tool("action.pickup_payload", {"unitId": enemy_puid}, expect_ok=False)
    if st != 422 or enemy_pick.get("error", {}).get("code") != "cannot_pickup":
        fail(f"pickup enemy unit should be 422 cannot_pickup: {st} {enemy_pick}")
    st, missing_pick = tool("action.pickup_payload", {"unitId": 999999}, expect_ok=False)
    if st != 404:
        fail(f"pickup missing unit should be 404: {st} {missing_pick}")
    ok("action.pickup_payload/drop_payload (unit + building + invalid/no_payload/self/enemy errors)")

    # 10h. batch deconstruct_area
    ba = payload_drop
    ba2 = (payload_drop[0] + 1, payload_drop[1])
    belt = {"block": "conveyor", "x": 0, "y": 0, "count": 2, "dx": 1, "rotation": 1}
    layout = {"w": 3, "h": 1, "name": "new-layout", "blocks": [
        belt, {"block": "sorter", "x": 2, "y": 0, "config": "lead"},
    ]}
    encoded = ok_tool("schematic.create", layout)["data"]
    decoded = ok_tool("schematic.info", {"base64": encoded["base64"], "includeTiles": True})["data"]
    if (decoded["name"] != layout["name"] or decoded["tileCount"] != 3
            or decoded["tiles"][1]["x"] != 1 or decoded["tiles"][1]["rotation"] != 1
            or decoded["tiles"][2].get("config") != "lead"):
        fail(f"generated schematic roundtrip failed: {decoded}")
    for entries, code in [
        ([{"block": "silicon-smelter", "x": 0, "y": 0}, dict(belt, count=1, x=1)], "overlap"),
        ([dict(belt, dx=-1)], "out_of_bounds"),
        ([dict(belt, count=257)], "bad_request"),
        ([dict(belt, x=0.5)], "bad_request"),
    ]:
        st, err = tool("schematic.create", {"w": 3, "h": 2, "blocks": entries}, expect_ok=False)
        if st < 400 or err.get("error", {}).get("code") != code:
            fail(f"layout validation expected {code}: {st} {err}")
    ok("schematic.create (runs, config roundtrip, footprint and bounds checks)")

    row = dict(belt, x=ba[0], y=ba[1])
    st, err = tool("action.build_batch", {"blocks": [row, {"block": "conveyor", "x": cx, "y": cy}]}, expect_ok=False)
    if st != 422 or err.get("error", {}).get("code") != "invalid_placement":
        fail(f"invalid batch should fail before enqueue: {st} {err}")
    for bx, by in (ba, ba2):
        if ok_tool("world.get_tile", {"x": bx, "y": by})["data"]["block"] != "air":
            fail("invalid batch changed the world")
    # Freeze the build queue to check conflict detection and cancellation deterministically.
    ok_tool("game.pause")
    try:
        pending = ok_tool("action.build_batch", {"blocks": [row]})["data"]
        st, err = tool("action.build_batch", {"blocks": [row]}, expect_ok=False)
        if st != 409 or err.get("error", {}).get("code") != "queue_conflict":
            fail(f"overlapping queued plans should fail: {st} {err}")
        cancelled = ok_tool("action.cancel", {"opId": pending["opId"]})["data"]
        if cancelled["status"] != "cancelled":
            fail(f"batch cancellation failed: {cancelled}")
        op = ok_tool("action.build_batch", {"blocks": [row], "timeoutTicks": 600})["data"]
    finally:
        ok_tool("game.resume")
    br = poll_op(op, timeout=8.0)
    if br.get("status") != "done" or br["data"].get("tileCount") != 2:
        fail(f"batch build failed: {br}")
    for bx, by in (ba, ba2):
        if ok_tool("world.get_tile", {"x": bx, "y": by})["data"]["block"] != "conveyor":
            fail("missing batch conveyor")
    ok("action.build_batch (preflight rejection, single op and world verification)")
    st, da = tool("action.deconstruct_area", {"x": ba[0], "y": ba[1], "w": 2, "h": 1, "allowPartial": False, "timeoutTicks": 900})
    if st != 200:
        fail(f"action.deconstruct_area failed: {st} {da}")
    dar = poll_op(da["data"], timeout=12.0)
    if dar.get("status") != "done" or not dar.get("data", {}).get("deconstructed") or dar["data"].get("count") != 2:
        fail(f"deconstruct_area op failed: {dar}")
    for bx, by in (ba, ba2):
        tl = ok_tool("world.get_tile", {"x": bx, "y": by})["data"]
        if tl.get("block") != "air":
            fail(f"deconstruct_area target {(bx,by)} not cleared: {tl}")
    st, empty_da = tool("action.deconstruct_area", {"x": ba[0], "y": ba[1], "w": 3, "h": 3})
    if st != 200 or empty_da["data"]["data"].get("count") != 0:
        fail(f"deconstruct_area empty area should succeed with count 0: {st} {empty_da}")
    st, big_da = tool("action.deconstruct_area", {"x": ba[0], "y": ba[1], "w": 65, "h": 1}, expect_ok=False)
    if st != 422 or big_da.get("error", {}).get("code") != "area_too_large":
        fail(f"deconstruct_area large area should be 422 area_too_large: {st} {big_da}")
    st, oob_da = tool("action.deconstruct_area", {"x": -1, "y": 0, "w": 2, "h": 2}, expect_ok=False)
    if st != 400 or oob_da.get("error", {}).get("code") != "out_of_bounds":
        fail(f"deconstruct_area out of bounds should be 400: {st} {oob_da}")
    ok("action.deconstruct_area (batch queue/complete + empty + bounds errors)")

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
    st, frame = tool("view.get_frame", {"format": "png"}, expect_ok=False)
    if st != 501 or "headless" not in json.dumps(frame).lower():
        fail(f"headless view.get_frame should be 501 unsupported: {st} {frame}")
    ok("view.render_map png/svg/ascii + headless view.get_frame 501")

    # 12. events hub: batch, filters, multi-subscriber streams, heartbeat, tool
    st, res = http("GET", "/v1/events?since=0&timeoutMs=0&max=500")
    if st != 200 or not res.get("events") or not res.get("sessionId"):
        fail(f"events hub batch failed: {st} {res}")
    types = {e["type"] for e in res["events"]}
    if "world.load" not in types:
        fail(f"events missing world.load: {types}")
    if any(e.get("sessionId") != res["sessionId"] for e in res["events"][:5]):
        fail(f"hub events missing sessionId: {res['events'][:2]}")
    st, filt = http("GET", "/v1/events?since=0&timeoutMs=0&max=100&types=op.*")
    if st != 200 or not filt.get("events") or any(not e["type"].startswith("op.") for e in filt["events"]):
        fail(f"events hub type filter failed: {st} {filt}")
    stream_results = {}
    def fetch_stream(key, path):
        stream_results[key] = http("GET", path, timeout=10)
    threads = [
        threading.Thread(target=fetch_stream, args=("a", "/v1/stream?since=0&maxSeconds=1&heartbeatMs=500")),
        threading.Thread(target=fetch_stream, args=("b", "/v1/stream?since=0&types=op.*&maxSeconds=1&heartbeatMs=500")),
    ]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    for key in ("a", "b"):
        st, raw = stream_results.get(key, (0, ""))
        if st != 200 or '"type"' not in raw or "sessionId" not in raw:
            fail(f"event hub stream {key} failed: {st} {str(raw)[:200]}")
    st, raw_b = stream_results["b"]
    if '"block.built"' in raw_b:
        fail("stream type filter did not constrain events")
    st, hb = http("GET", "/v1/stream?since=-1&types=no.such.*&heartbeatMs=200&maxSeconds=1", timeout=10)
    if st != 200 or '"heartbeat"' not in hb or "sessionId" not in hb:
        fail(f"event hub heartbeat failed: {st} {str(hb)[:200]}")
    st, watch = tool("events.watch", {"since": 0, "types": "op.*", "timeoutMs": 0, "max": 5})
    if st != 200 or not watch.get("data", {}).get("sessionId") or watch["data"].get("count", 0) > 5:
        fail(f"events.watch via hub failed: {st} {watch}")
    st, health = http("GET", "/v1/health")
    ev_state = health.get("events", {})
    if not ev_state.get("upstreamConnected") or not ev_state.get("sessionId"):
        fail(f"health event hub status missing: {ev_state}")
    ok("events hub batch/filter + 2 concurrent streams + heartbeat + events.watch")

    # 12b. multi-bridge sessions
    if mock_disc_path:
        sessions = None
        mock_entry = None
        end = time.time() + 8
        while time.time() < end:
            st, res = http("GET", "/v1/sessions")
            if st == 200:
                sessions = res
                mock_entry = next((s for s in res.get("sessions", []) if s.get("sessionId") == MOCK_SESSION), None)
                if mock_entry and mock_entry.get("connected"):
                    break
            time.sleep(0.2)
        if not sessions or not mock_entry:
            fail(f"/v1/sessions missing mock bridge: {sessions}")
        if sessions.get("count", 0) < 2:
            fail(f"/v1/sessions expected >=2 sessions: {sessions}")
        if mock_entry.get("map") != "MockMap" or mock_entry.get("pid") != 999001 or mock_entry.get("mode") != "headless":
            fail(f"/v1/sessions mock metadata wrong: {mock_entry}")
        primary = next((s for s in sessions["sessions"] if s.get("primary")), None)
        if not primary or primary.get("map") != "Fortress" or not primary.get("connected"):
            fail(f"/v1/sessions primary metadata wrong: {primary}")
        if sessions.get("defaultSession") != primary.get("id"):
            fail(f"/v1/sessions defaultSession wrong: {sessions}")
        default_state = ok_tool("game.get_state")["data"]
        if default_state["map"]["name"] != "Fortress":
            fail(f"default session should route to Fortress: {default_state.get('map')}")
        st, routed = http("POST", "/v1/tools/call", {"name": "game.get_state", "args": {}, "session": MOCK_SESSION})
        if st != 200 or routed.get("data", {}).get("map", {}).get("name") != "MockMap":
            fail(f"session routing by sessionId failed: {st} {routed}")
        st, routed2 = http("POST", "/v1/tools/call", {"name": "game.get_state", "args": {}, "session": "mock-bridge"})
        if st != 200 or routed2.get("data", {}).get("map", {}).get("name") != "MockMap":
            fail(f"session routing by discovery stem failed: {st} {routed2}")
        st, unknown = http("POST", "/v1/tools/call", {"name": "session.ping", "args": {}, "session": "no-such-session"})
        if st != 404 or unknown.get("error", {}).get("code") != "session_not_found":
            fail(f"unknown session should be 404 session_not_found: {st} {unknown}")
        st, mock_events = http("GET", f"/v1/events?session={MOCK_SESSION}&since=0&timeoutMs=0&max=10")
        if st != 200 or not mock_events.get("events"):
            fail(f"mock session events missing: {st} {mock_events}")
        if mock_events["events"][0].get("type") != "mock.ready" or mock_events["events"][0].get("sessionId") != MOCK_SESSION:
            fail(f"mock session event/sessionId wrong: {mock_events['events'][0]}")
        st, mock_stream = http("GET", f"/v1/stream?session={MOCK_SESSION}&since=0&types=mock.*&maxSeconds=1", timeout=8)
        if st != 200 or "mock.ready" not in json.dumps(mock_stream):
            fail(f"mock session stream failed: {st} {str(mock_stream)[:200]}")
        # hot reload: removing discovery file removes session via periodic scan
        os.remove(mock_disc_path)
        removed = False
        end = time.time() + 5
        while time.time() < end:
            st, res = http("GET", "/v1/sessions")
            if st == 200 and not any(s.get("sessionId") == MOCK_SESSION for s in res.get("sessions", [])):
                removed = True
                break
            time.sleep(0.2)
        if not removed:
            fail("mock session was not removed after deleting discovery file")
        st, gone = http("POST", "/v1/tools/call", {"name": "game.get_state", "args": {}, "session": MOCK_SESSION})
        if st != 404:
            fail(f"removed session routing should be 404, got {st} {gone}")
        # recreate + manual refresh re-adds it and reconnects hub
        write_mock_discovery()
        st, refresh_res = http("POST", "/v1/sessions/refresh", {})
        if st != 200 or refresh_res.get("refresh", {}).get("count", 0) < 2:
            fail(f"POST /v1/sessions/refresh failed: {st} {refresh_res}")
        end = time.time() + 6
        readded = False
        while time.time() < end:
            st, res = http("GET", "/v1/sessions")
            if st == 200:
                me = next((s for s in res.get("sessions", []) if s.get("sessionId") == MOCK_SESSION), None)
                if me and me.get("connected"):
                    readded = True
                    break
            time.sleep(0.2)
        if not readded:
            fail("mock session was not re-added/connected after refresh")
        st, routed3 = http("POST", "/v1/tools/call", {"name": "game.get_state", "args": {}, "session": MOCK_SESSION})
        if st != 200 or routed3.get("data", {}).get("map", {}).get("name") != "MockMap":
            fail(f"re-added session routing failed: {st} {routed3}")
        ok("multi-bridge sessions (/v1/sessions + routing + hot reload add/remove/refresh)")

    # 13. CLI smoke
    bin_cli = os.path.join(REPO, "target/debug/minductor")
    env = os.environ.copy()
    out = subprocess.run([bin_cli, "doctor"], env=env, capture_output=True, text=True, timeout=20)
    if out.returncode != 0 or "FAIL" in out.stdout:
        fail(f"CLI doctor failed: {out.returncode} {out.stdout} {out.stderr}")
    out = subprocess.run([bin_cli, "api", "search", "mlog", "--limit", "5"], env=env, capture_output=True, text=True, timeout=20)
    if out.returncode != 0 or "logic.validate_mlog" not in out.stdout:
        fail(f"CLI search mlog failed: {out.returncode} {out.stdout} {out.stderr}")
    out = subprocess.run([bin_cli, "sessions"], env=env, capture_output=True, text=True, timeout=20)
    if out.returncode != 0 or "sessions:" not in out.stdout or "bridge" not in out.stdout:
        fail(f"CLI sessions failed: {out.returncode} {out.stdout} {out.stderr}")
    if mock_disc_path and "MockMap" not in out.stdout:
        fail(f"CLI sessions did not list mock bridge: {out.stdout}")
    ok("CLI doctor + api search + sessions")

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
    if not {"api_search", "api_describe", "api_invoke", "game_get_state", "action_build_batch", "schematic_create"} <= tool_names_mcp:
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

    # 14b. MCP Streamable HTTP transport (session management, SSE, auth, cleanup)
    mcp_port = int(os.environ.get("MINDUCTOR_MCP_HTTP_PORT", "47640"))
    mcp_token = "e2e-mcp-token"
    mcp_base = f"http://127.0.0.1:{mcp_port}"
    mcp_http_proc = subprocess.Popen(
        [
            bin_mcp, "--profile", "full", "--mode", "hybrid",
            "--http", "--bind", "127.0.0.1", "--port", str(mcp_port),
            "--token", mcp_token,
        ],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        ready = False
        end = time.time() + 8
        while time.time() < end:
            if mcp_http_proc.poll() is not None:
                break
            try:
                with urllib.request.urlopen(mcp_base + "/health", timeout=0.5) as r:
                    if r.status == 200:
                        ready = True
                        break
            except Exception:
                time.sleep(0.15)
        if not ready:
            err = ""
            try:
                if mcp_http_proc.poll() is not None:
                    err = mcp_http_proc.stderr.read()
            except Exception:
                pass
            fail(f"MCP HTTP server did not become ready: {err[:400]}")

        def mcp_http(method, path, body=None, headers=None, timeout=10):
            data = json.dumps(body).encode() if body is not None else None
            hdrs = {"Content-Type": "application/json"}
            if headers:
                hdrs.update(headers)
            req = urllib.request.Request(mcp_base + path, data=data, method=method, headers=hdrs)
            try:
                with urllib.request.urlopen(req, timeout=timeout) as resp:
                    return resp.status, dict(resp.headers), resp.read().decode()
            except urllib.error.HTTPError as e:
                return e.code, dict(e.headers), e.read().decode()

        auth = {"Authorization": "Bearer " + mcp_token}
        # auth required
        st, hdrs, raw = mcp_http("POST", "/mcp", {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}})
        if st != 401 or "bearer" not in hdrs.get("WWW-Authenticate", hdrs.get("www-authenticate", "")).lower():
            fail(f"MCP HTTP auth should reject unauthenticated initialize: {st} {hdrs} {raw[:200]}")
        # initialize -> session id
        st, hdrs, raw = mcp_http("POST", "/mcp", {
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-03-26", "clientInfo": {"name": "e2e-http", "version": "1"}},
        }, auth)
        if st != 200:
            fail(f"MCP HTTP initialize failed: {st} {raw[:300]}")
        sid = hdrs.get("Mcp-Session-Id") or hdrs.get("mcp-session-id")
        if not sid:
            fail(f"MCP HTTP initialize missing Mcp-Session-Id header: {hdrs}")
        init_obj = json.loads(raw)
        if init_obj.get("result", {}).get("serverInfo", {}).get("name") != "minductor":
            fail(f"MCP HTTP initialize result bad: {init_obj}")
        if init_obj.get("result", {}).get("protocolVersion") != "2025-03-26":
            fail(f"MCP HTTP protocolVersion not echoed: {init_obj}")
        sess_headers = dict(auth)
        sess_headers["Mcp-Session-Id"] = sid
        # notification accepted
        st, _, raw = mcp_http("POST", "/mcp", {"jsonrpc": "2.0", "method": "notifications/initialized"}, sess_headers)
        if st != 202 or raw.strip():
            fail(f"MCP HTTP initialized notification bad: {st} {raw[:100]}")
        # tools/list
        st, _, raw = mcp_http("POST", "/mcp", {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}, sess_headers)
        if st != 200:
            fail(f"MCP HTTP tools/list failed: {st} {raw[:300]}")
        tools_http = {t["name"] for t in json.loads(raw).get("result", {}).get("tools", [])}
        if not {"api_search", "api_invoke", "game_get_state"} <= tools_http:
            fail(f"MCP HTTP tools/list missing core tools: {sorted(tools_http)}")
        # tools/call game_get_state
        st, _, raw = mcp_http("POST", "/mcp", {
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {"name": "game_get_state", "arguments": {}},
        }, sess_headers)
        if st != 200 or "inGame" not in raw:
            fail(f"MCP HTTP tools/call game_get_state failed: {st} {raw[:300]}")
        # resources/read + prompts/get
        st, _, raw = mcp_http("POST", "/mcp", {
            "jsonrpc": "2.0", "id": 4, "method": "resources/read",
            "params": {"uri": "minductor://guide"},
        }, sess_headers)
        if st != 200 or "Minductor usage guide" not in raw:
            fail(f"MCP HTTP resources/read guide failed: {st} {raw[:300]}")
        st, _, raw = mcp_http("POST", "/mcp", {
            "jsonrpc": "2.0", "id": 5, "method": "prompts/get",
            "params": {"name": "mindustry_task", "arguments": {"goal": "Check HTTP MCP"}},
        }, sess_headers)
        if st != 200 or "Check HTTP MCP" not in raw:
            fail(f"MCP HTTP prompts/get failed: {st} {raw[:300]}")
        # SSE negotiated response
        sse_headers = dict(sess_headers)
        sse_headers["Accept"] = "text/event-stream"
        st, hdrs, raw = mcp_http("POST", "/mcp", {"jsonrpc": "2.0", "id": 6, "method": "tools/list", "params": {}}, sse_headers)
        ctype = hdrs.get("Content-Type", hdrs.get("content-type", ""))
        if st != 200 or "text/event-stream" not in ctype or "event: message" not in raw or "data: {" not in raw:
            fail(f"MCP HTTP SSE response bad: {st} {ctype} {raw[:300]}")
        sse_data = next((ln[5:] for ln in raw.splitlines() if ln.startswith("data:")), "")
        if "api_search" not in sse_data:
            fail(f"MCP HTTP SSE payload missing tools: {sse_data[:200]}")
        # missing session header
        st, _, raw = mcp_http("POST", "/mcp", {"jsonrpc": "2.0", "id": 7, "method": "tools/list", "params": {}}, auth)
        if st != 400:
            fail(f"MCP HTTP missing session should be 400, got {st} {raw[:200]}")
        # GET SSE stream (bounded)
        get_headers = dict(sess_headers)
        get_headers["Accept"] = "text/event-stream"
        st, hdrs, raw = mcp_http("GET", "/mcp?maxSeconds=1", headers=get_headers, timeout=5)
        ctype = hdrs.get("Content-Type", hdrs.get("content-type", ""))
        if st != 200 or "text/event-stream" not in ctype or ": connected" not in raw:
            fail(f"MCP HTTP GET SSE stream bad: {st} {ctype} {raw[:200]}")
        # resource subscriptions: GET SSE server-initiated notifications
        st, _, raw = mcp_http("POST", "/mcp", {
            "jsonrpc": "2.0", "id": 20, "method": "resources/subscribe",
            "params": {"uri": "minductor://events"},
        }, sess_headers)
        if st != 200 or '"result"' not in raw:
            fail(f"MCP HTTP resources/subscribe events failed: {st} {raw[:300]}")
        sub_state = {"lines": [], "ready": threading.Event(), "stop": False, "error": None}
        def sub_reader():
            hdrs = dict(sess_headers)
            hdrs["Accept"] = "text/event-stream"
            try:
                req = urllib.request.Request(mcp_base + "/mcp?maxSeconds=20", headers=hdrs, method="GET")
                with urllib.request.urlopen(req, timeout=25) as resp:
                    if resp.status == 200:
                        sub_state["ready"].set()
                    for rawline in resp:
                        line = rawline.decode(errors="replace").strip()
                        if line:
                            sub_state["lines"].append(line)
                        if sub_state["stop"]:
                            break
            except Exception as e:
                sub_state["error"] = str(e)
                sub_state["ready"].set()
        sub_thread = threading.Thread(target=sub_reader, daemon=True)
        sub_thread.start()
        if not sub_state["ready"].wait(3):
            fail(f"MCP HTTP subscription GET stream not ready: {sub_state}")
        time.sleep(0.5)
        def wait_sub(needle, timeout=4.0):
            end = time.time() + timeout
            while time.time() < end:
                if any(needle in ln for ln in list(sub_state["lines"])):
                    return True
                time.sleep(0.05)
            return False
        ok_tool("debug.give", {"item": "copper", "amount": 1})
        if not wait_sub("notifications/resources/updated", 4.0) or not wait_sub("minductor://events", 4.0):
            fail(f"MCP HTTP events subscription did not receive updated notification: {sub_state['lines'][-8:]}")
        if not wait_sub("notifications/message", 1.0):
            fail(f"MCP HTTP events subscription missing message notification: {sub_state['lines'][-8:]}")
        st, _, raw = mcp_http("POST", "/mcp", {
            "jsonrpc": "2.0", "id": 21, "method": "resources/subscribe",
            "params": {"uri": "minductor://state"},
        }, sess_headers)
        if st != 200:
            fail(f"MCP HTTP resources/subscribe state failed: {st} {raw[:200]}")
        if not wait_sub("minductor://state", 5.0):
            fail(f"MCP HTTP state subscription did not receive updated notification: {sub_state['lines'][-8:]}")
        st, _, raw = mcp_http("POST", "/mcp", {
            "jsonrpc": "2.0", "id": 22, "method": "resources/unsubscribe",
            "params": {"uri": "minductor://events"},
        }, sess_headers)
        if st != 200:
            fail(f"MCP HTTP resources/unsubscribe events failed: {st} {raw[:200]}")
        time.sleep(0.5)
        before_events = sum(1 for ln in list(sub_state["lines"]) if "minductor://events" in ln)
        ok_tool("debug.give", {"item": "copper", "amount": 1})
        time.sleep(1.0)
        after_events = sum(1 for ln in list(sub_state["lines"]) if "minductor://events" in ln)
        if after_events != before_events:
            fail(f"MCP HTTP events notifications continued after unsubscribe: {before_events}->{after_events}")
        mcp_http("POST", "/mcp", {
            "jsonrpc": "2.0", "id": 23, "method": "resources/unsubscribe",
            "params": {"uri": "minductor://state"},
        }, sess_headers)
        # DELETE session -> 204, then old session rejected 404
        st, _, raw = mcp_http("DELETE", "/mcp", headers=sess_headers)
        if st != 204:
            fail(f"MCP HTTP DELETE session failed: {st} {raw[:200]}")
        st, _, raw = mcp_http("POST", "/mcp", {"jsonrpc": "2.0", "id": 8, "method": "tools/list", "params": {}}, sess_headers)
        if st != 404:
            fail(f"MCP HTTP terminated session should be 404, got {st} {raw[:200]}")
        sub_state["stop"] = True
        sub_thread.join(timeout=3)
        if sub_thread.is_alive():
            fail(f"MCP HTTP subscription GET stream did not stop after session DELETE: {sub_state['error']}")
        ok("MCP Streamable HTTP (auth/session/tools/resources/prompts/SSE/subscriptions/DELETE)")
    finally:
        if mcp_http_proc.poll() is None:
            mcp_http_proc.terminate()
            try:
                mcp_http_proc.wait(timeout=4)
            except subprocess.TimeoutExpired:
                mcp_http_proc.kill()
                mcp_http_proc.wait(timeout=2)
        try:
            mcp_http_proc.stdout.close()
            mcp_http_proc.stderr.close()
        except Exception:
            pass

    # 14c. daemon security: read-only, rate limit, scoped tokens
    sec_port = int(os.environ.get("MINDUCTOR_SECURITY_DAEMON_PORT", "47641"))
    sec_disc = os.path.join(os.environ.get("MINDUCTOR_DEV_DIR", ".minductor/dev"), "run", "sec-daemon.json")
    if os.path.exists(sec_disc):
        os.remove(sec_disc)
    sec_env = env.copy()
    sec_bridges = env.get("MINDUCTOR_DISCOVERY", "")
    if mock_disc_path:
        sec_bridges += "," + mock_disc_path
    sec_env["MINDUCTOR_BRIDGES"] = sec_bridges
    sec_env["MINDUCTOR_DAEMON_TOKENS"] = json.dumps([
        {"token": "scoped-core", "profile": "core", "readOnly": True},
        {"token": "scoped-logic", "profile": "logic"},
        {"token": "scoped-limited", "profile": "core", "sessions": ["mock-session-0001"], "rateLimit": "1/2"},
    ])
    bin_daemon = os.path.join(REPO, "target/debug/minductord")
    sec_proc = subprocess.Popen(
        [bin_daemon, "--port", str(sec_port), "--discovery", sec_disc,
         "--read-only", "--rate-limit", "2/2"],
        env=sec_env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )
    try:
        sec_token = None
        end = time.time() + 8
        while time.time() < end:
            if sec_proc.poll() is not None:
                fail("security daemon exited early")
            if os.path.exists(sec_disc):
                try:
                    with open(sec_disc, "r", encoding="utf-8") as f:
                        sec_token = json.load(f).get("token")
                    if sec_token:
                        break
                except Exception:
                    pass
            time.sleep(0.15)
        if not sec_token:
            fail("security daemon discovery missing")
        sec_base = f"http://127.0.0.1:{sec_port}"

        def sec_http(method, path, body=None, token=sec_token, timeout=10):
            data = json.dumps(body).encode() if body is not None else None
            req = urllib.request.Request(
                sec_base + path, data=data, method=method,
                headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"},
            )
            try:
                with urllib.request.urlopen(req, timeout=timeout) as resp:
                    raw = resp.read().decode()
                    return resp.status, dict(resp.headers), (json.loads(raw) if raw else None)
            except urllib.error.HTTPError as e:
                raw = e.read().decode()
                try:
                    parsed = json.loads(raw)
                except json.JSONDecodeError:
                    parsed = raw
                return e.code, dict(e.headers), parsed

        st, _, health = sec_http("GET", "/v1/health")
        if st != 200 or not health.get("daemon", {}).get("readOnly") or not health.get("daemon", {}).get("rateLimit"):
            fail(f"security daemon health wrong: {st} {health}")
        # write/admin tools rejected by read-only before consuming rate quota
        st, _, ro = sec_http("POST", "/v1/tools/call", {"name": "action.stop", "args": {}})
        if st != 403 or ro.get("error", {}).get("code") != "read_only":
            fail(f"read-only should reject action.stop with 403 read_only: {st} {ro}")
        st, _, ro = sec_http("POST", "/v1/tools/call", {"name": "action.build_batch", "args": {"blocks": [row]}})
        if st != 403 or ro.get("error", {}).get("code") != "read_only":
            fail(f"read-only should reject action.build_batch: {st} {ro}")
        st, _, ro_admin = sec_http("POST", "/v1/tools/call", {"name": "game.set_rules", "args": {"waveSpacing": 1}})
        if st != 403 or ro_admin.get("error", {}).get("code") != "read_only":
            fail(f"read-only should reject admin tool: {st} {ro_admin}")
        # scoped token profile restriction on listing and calls
        st, _, scoped_tools = sec_http("GET", "/v1/tools", token="scoped-core")
        if st != 200:
            fail(f"scoped-core /v1/tools failed: {st} {scoped_tools}")
        scoped_names = {t["name"] for t in scoped_tools.get("tools", [])}
        if "game.get_state" not in scoped_names or "action.build" in scoped_names or "logic.list_processors" in scoped_names:
            fail(f"scoped-core tool list not restricted: {sorted(scoped_names)}")
        st, _, scoped_deny = sec_http("POST", "/v1/tools/call", {"name": "logic.list_processors", "args": {}}, token="scoped-core")
        if st != 403 or scoped_deny.get("error", {}).get("code") != "tool_not_allowed":
            fail(f"scoped token should deny out-of-profile tool: {st} {scoped_deny}")
        if "token scope" not in scoped_deny.get("error", {}).get("message", "").lower() or "profile" not in scoped_deny.get("error", {}).get("message", "").lower():
            fail(f"scoped token denial message should explain scope/profile: {scoped_deny}")
        st, _, ref_deny = sec_http("POST", "/v1/sessions/refresh", {}, token="scoped-core")
        if st != 403 or ref_deny.get("error", {}).get("code") != "forbidden":
            fail(f"scoped token session refresh should be 403 forbidden: {st} {ref_deny}")
        st, _, ref_ok = sec_http("POST", "/v1/sessions/refresh", {})
        if st != 200 or not ref_ok.get("ok"):
            fail(f"master session refresh failed: {st} {ref_ok}")
        st, _, unauth = sec_http("GET", "/v1/health", token="wrong-token")
        if st != 401:
            fail(f"invalid token should be 401: {st} {unauth}")
        # rate limit: 2 requests / 2 seconds on tool calls; health/events/sessions exempt
        st, _, p1 = sec_http("POST", "/v1/tools/call", {"name": "session.ping", "args": {}})
        if st != 200:
            fail(f"rate limit request 1 failed: {st} {p1}")
        st, _, p2 = sec_http("POST", "/v1/tools/call", {"name": "session.ping", "args": {}})
        if st != 200:
            fail(f"rate limit request 2 failed: {st} {p2}")
        st, hdrs, limited = sec_http("POST", "/v1/tools/call", {"name": "session.ping", "args": {}}, token="scoped-core")
        retry_after = hdrs.get("Retry-After") or hdrs.get("retry-after")
        if st != 429 or limited.get("error", {}).get("code") != "rate_limited" or not limited["error"].get("retryable") or not retry_after:
            fail(f"rate limit 3rd request should be 429 retryable + Retry-After: {st} {hdrs} {limited}")
        st, _, _ = sec_http("GET", "/v1/health")
        if st != 200:
            fail(f"health endpoint should not be rate limited: {st}")
        st, _, _ = sec_http("GET", "/v1/events?since=-1&timeoutMs=0&max=1")
        if st != 200:
            fail(f"events endpoint should not be rate limited: {st}")
        st, _, _ = sec_http("GET", "/v1/sessions")
        if st != 200:
            fail(f"sessions endpoint should not be rate limited: {st}")
        time.sleep(2.15)
        st, _, p_after = sec_http("POST", "/v1/tools/call", {"name": "session.ping", "args": {}}, token="scoped-logic")
        if st != 200:
            fail(f"rate limit should reset after window: {st} {p_after}")
        st, _, logic_deny = sec_http("POST", "/v1/tools/call", {"name": "logic.list_processors", "args": {}}, token="scoped-logic")
        if st not in (200, 429):
            fail(f"scoped-logic read tool unexpected status: {st} {logic_deny}")
        # per-token rate limit + session restriction
        time.sleep(2.15)
        st, _, lim_sessions = sec_http("GET", "/v1/sessions", token="scoped-limited")
        if st != 200 or lim_sessions.get("count") != 1:
            fail(f"scoped-limited sessions should only list its allowed mock session: {st} {lim_sessions}")
        only = lim_sessions.get("sessions", [{}])[0]
        if only.get("sessionId") != MOCK_SESSION:
            fail(f"scoped-limited session mismatch: {only}")
        st, _, deny_default = sec_http("POST", "/v1/tools/call", {"name": "game.get_state", "args": {}}, token="scoped-limited")
        if st != 403 or deny_default.get("error", {}).get("code") != "session_not_allowed":
            fail(f"scoped-limited default session should be denied: {st} {deny_default}")
        st, _, lim_ok = sec_http("POST", "/v1/tools/call", {"name": "game.get_state", "args": {}, "session": "mock-bridge"}, token="scoped-limited")
        if st != 200 or lim_ok.get("data", {}).get("map", {}).get("name") != "MockMap":
            fail(f"scoped-limited allowed session call failed: {st} {lim_ok}")
        st, hdrs2, lim_429 = sec_http("POST", "/v1/tools/call", {"name": "game.get_state", "args": {}, "session": MOCK_SESSION}, token="scoped-limited")
        retry2 = hdrs2.get("Retry-After") or hdrs2.get("retry-after")
        if st != 429 or lim_429.get("error", {}).get("code") != "rate_limited" or not retry2 or not lim_429["error"].get("retryable"):
            fail(f"per-token rate limit should return 429 + Retry-After: {st} {hdrs2} {lim_429}")
        st, _, lim_sessions2 = sec_http("GET", "/v1/sessions", token="scoped-limited")
        if st != 200 or lim_sessions2.get("count") != 1:
            fail(f"sessions listing should not be token-rate-limited: {st} {lim_sessions2}")
        time.sleep(2.15)
        st, _, lim_after = sec_http("POST", "/v1/tools/call", {"name": "game.get_state", "args": {}, "session": MOCK_SESSION}, token="scoped-limited")
        if st != 200 or lim_after.get("data", {}).get("map", {}).get("name") != "MockMap":
            fail(f"scoped-limited token rate should reset: {st} {lim_after}")
        ok("daemon read-only + rate limit (429/Retry-After) + scoped tokens (profile/sessions/token rate limit)")
    finally:
        if sec_proc.poll() is None:
            sec_proc.terminate()
            try:
                sec_proc.wait(timeout=4)
            except subprocess.TimeoutExpired:
                sec_proc.kill()
                sec_proc.wait(timeout=2)
        try:
            sec_proc.stdout.close()
            sec_proc.stderr.close()
        except Exception:
            pass
        if os.path.exists(sec_disc):
            try:
                os.remove(sec_disc)
            except OSError:
                pass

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

    if mock_server is not None:
        mock_server.shutdown()
        mock_server.server_close()
    print(f"E2E PASS ({len(PASS)} checks)")


if __name__ == "__main__":
    try:
        main()
    except AssertionError as e:
        print(f"E2E FAILED: {e}", file=sys.stderr)
        sys.exit(1)
