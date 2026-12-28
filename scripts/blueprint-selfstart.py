#!/usr/bin/env python3
"""Real headless simulation check for blueprints/impact-reactor-selfstart.

Places the committed blueprint from scratch on an isolated sandbox server,
feeds its external item ports from prefilled containers/unloaders, then
records impact-reactor warmup and power-graph telemetry until warmup reaches
1.0 and stays there for 10 seconds.

Run via scripts/blueprint-selfstart.sh (which starts its own headless stack).
"""
import json
import os
import re
import sys
import time
import urllib.error
import urllib.request

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
BLUEPRINT = os.path.join(REPO, "blueprints", "impact-reactor-selfstart.b64")
X, Y, W, H = 100, 80, 33, 15
SCAFFOLD_X, SCAFFOLD_Y, SCAFFOLD_W, SCAFFOLD_H = 100, 78, 25, 20
SIZES = {
    "impact-reactor": 4, "differential-generator": 3, "cryofluid-mixer": 2,
    "water-extractor": 2, "battery-large": 3, "power-node-large": 2,
    "container": 2,
}


def load_disc():
    bridge_path = os.environ.get("MINDUCTOR_BRIDGE_DISCOVERY", "")
    daemon_path = os.environ.get("MINDUCTOR_DAEMON_DISCOVERY", "")
    if not bridge_path or not daemon_path:
        raise SystemExit("set MINDUCTOR_BRIDGE_DISCOVERY and MINDUCTOR_DAEMON_DISCOVERY")
    with open(bridge_path, encoding="utf-8") as f:
        bridge = json.load(f)
    with open(daemon_path, encoding="utf-8") as f:
        daemon = json.load(f)
    return bridge, daemon


def bget(path):
    bridge, _ = load_disc()
    base = f"http://{bridge['host']}:{bridge['httpPort']}"
    req = urllib.request.Request(base + path, headers={"Authorization": "Bearer " + bridge["token"]})
    with urllib.request.urlopen(req, timeout=12) as resp:
        return json.loads(resp.read().decode())


def tool(name, args=None):
    _, daemon = load_disc()
    base = f"http://{daemon['host']}:{daemon['httpPort']}"
    req = urllib.request.Request(
        base + "/v1/tools/call",
        data=json.dumps({"name": name, "args": args or {}}).encode(),
        headers={"Authorization": "Bearer " + daemon["token"], "Content-Type": "application/json"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=40) as resp:
            return json.loads(resp.read().decode())
    except urllib.error.HTTPError as exc:
        body = exc.read().decode()
        try:
            return json.loads(body)
        except json.JSONDecodeError:
            return {"ok": False, "error": {"code": f"http_{exc.code}", "message": body}}


def op_result(resp, timeout=20.0):
    if not resp.get("ok"):
        raise RuntimeError(f"tool failed: {resp}")
    data = resp.get("data")
    if not isinstance(data, dict) or not data.get("opId"):
        return data
    op_id = data["opId"]
    end = time.time() + timeout
    last = data
    while time.time() < end:
        polled = tool("action.get", {"opId": op_id})
        last = polled.get("data", polled)
        if last.get("status") != "running":
            return last
        time.sleep(0.15)
    raise RuntimeError(f"operation {op_id} timed out: {last}")


def call(name, args=None, timeout=20.0):
    return op_result(tool(name, args or {}), timeout)


def area_buildings(x, y, w, h):
    return bget(f"/v1/area?x={x}&y={y}&w={w}&h={h}&tiles=false&buildings=true&units=false").get("buildings", [])


def place_layout(name, blocks, w, h, x, y):
    created = tool("schematic.create", {"name": name, "w": w, "h": h, "blocks": blocks})
    if not created.get("ok"):
        raise RuntimeError(f"schematic.create failed: {created}")
    result = call("schematic.place", {"base64": created["data"]["base64"], "x": x, "y": y, "instant": True}, timeout=25)
    if result.get("status") != "done":
        raise RuntimeError(f"schematic.place failed: {result}")


def fill_container(core_item, building_id, item, amount):
    left = amount
    while left > 0:
        n = min(60, left)
        call("action.withdraw", {"item": item, "amount": n})
        call("action.deposit", {"buildingId": building_id, "amount": n})
        left -= n


def fail(msg):
    print(f"FAIL {msg}", file=sys.stderr, flush=True)
    raise SystemExit(1)


def main():
    with open(BLUEPRINT, encoding="utf-8") as f:
        blueprint = f.read().strip()

    # 1. Supply scaffold: one container + unloader per external item port.
    # Ports are positioned directly outside the 33x15 blueprint footprint.
    scaffold = []
    def sadd(block, ax, ay):
        scaffold.append({"block": block, "x": ax - SCAFFOLD_X, "y": ay - SCAFFOLD_Y})
    sadd("container", 102, 78); sadd("unloader", 101, 79)  # blast-compound, bottom port
    for ux in (101, 106, 111, 117):  # titanium x3, pyratite x1, top ports
        sadd("unloader", ux, 95); sadd("container", ux + 1, 95)
    place_layout("supply-scaffold", scaffold, SCAFFOLD_W, SCAFFOLD_H, SCAFFOLD_X, SCAFFOLD_Y)

    buildings = area_buildings(SCAFFOLD_X, SCAFFOLD_Y, SCAFFOLD_W, SCAFFOLD_H)
    unloaders = [b for b in buildings if b["block"] == "unloader"]
    containers = [b for b in buildings if b["block"] == "container"]

    moved = call("action.move_to", {"x": 110, "y": 88, "tolerance": 1.0, "timeoutTicks": 1200}, timeout=35)
    if moved.get("status") != "done":
        fail(f"assistant move failed: {moved}")

    for b in unloaders:
        bx, by = round(b["x"]), round(b["y"])
        item = {
            (101, 79): "blast-compound", (101, 95): "titanium", (106, 95): "titanium",
            (111, 95): "titanium", (117, 95): "pyratite",
        }.get((bx, by))
        if item:
            configured = call("action.configure", {"buildingId": b["id"], "config": item})
            if configured.get("status") != "done":
                fail(f"configure unloader {bx},{by}: {configured}")

    for item, need in (("blast-compound", 560), ("titanium", 1400), ("pyratite", 560)):
        call("debug.give", {"item": item, "amount": need})
    for b in containers:
        bx, by = round(b["x"]), round(b["y"])
        if by < 90:
            item = "blast-compound"
        elif bx >= 117:
            item = "pyratite"
        else:
            item = "titanium"
        fill_container(item, b["id"], item, 240)
    print("scaffold filled (unpowered); placing blueprint now", flush=True)

    # 2. Place the committed blueprint (config/orientation/power-node links included).
    placed = call("schematic.place", {"base64": blueprint, "x": X, "y": Y, "instant": True}, timeout=25)
    if placed.get("status") != "done":
        fail(f"blueprint place failed: {placed}")

    t0 = time.time()
    first = area_buildings(X, Y, W, H)
    node = next((b for b in first if b["block"] == "power-node-large"), None)
    batt = next((b for b in first if b["block"] == "battery-large"), None)
    imp = next((b for b in first if b["block"] == "impact-reactor"), None)
    if not node or not batt or not imp:
        fail(f"missing core buildings after placement: {len(first)}")
    links = (node.get("power") or {}).get("links")
    if links != 14:
        fail(f"blueprint did not restore power-node links (expected 14, got {links})")
    print(f"T0 links={links} stored={(batt.get('power') or {}).get('stored')} warmup={imp.get('warmup')} status={imp.get('status')}", flush=True)

    # 3. Monitor from cold start until warmup is 1.0 and sustained for 10s.
    full_since = None
    max_net = -1e9
    for i in range(130):
        time.sleep(1.0)
        ts = time.time() - t0
        buildings = area_buildings(X, Y, W, H)
        imp = next(b for b in buildings if b["block"] == "impact-reactor")
        batt = next(b for b in buildings if b["block"] == "battery-large")
        mixers = [b for b in buildings if b["block"] == "cryofluid-mixer"]
        diffs = [b for b in buildings if b["block"] == "differential-generator"]
        power = batt.get("power") or {}
        warm = imp.get("warmup", 0.0)
        if i < 10 or i % 5 == 0 or warm >= 0.999:
            print(
                f"t={ts:5.1f} warm={warm:.3f} eff={imp.get('efficiency'):.2f} st={imp.get('status')} "
                f"prod={power.get('produced')} need={power.get('needed')} stored={power.get('stored')} "
                f"cap={power.get('capacity')} sat={power.get('satisfaction')} "
                f"impLiq={(imp.get('liquids') or {}).get('cryofluid')} "
                f"diff={[(d.get('efficiency'), d.get('status')) for d in diffs]} "
                f"mix={[(m.get('efficiency'), m.get('status')) for m in mixers]}",
                flush=True,
            )
        if warm >= 0.999 and imp.get("status") == "active" and (imp.get("efficiency") or 0) >= 0.999:
            if full_since is None:
                full_since = ts
                print(f"WARMUP FULL at t={ts:.1f}s", flush=True)
            elif ts - full_since >= 10.0:
                max_net = max(max_net, (power.get("produced") or 0) - (power.get("needed") or 0))
                if (power.get("satisfaction") or 0) >= 0.999 and max_net > 80:
                    if not all((d.get("efficiency") or 0) >= 0.999 and d.get("status") == "active" for d in diffs):
                        fail(f"differential generator not active: {diffs}")
                    if not all((m.get("efficiency") or 0) >= 0.999 and m.get("status") == "active" for m in mixers):
                        fail(f"cryofluid mixer not active: {mixers}")
                    print(f"PASS self-start: warmup=1.0 sustained >=10s, max_net={max_net:.1f}/s, battery_full={power.get('capacity') == 0}", flush=True)
                    return
        if ts > 125:
            break
    fail(f"self-start did not complete: warmup={imp.get('warmup')} status={imp.get('status')} power={power}")


if __name__ == "__main__":
    main()
