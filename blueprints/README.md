# Impact reactor self-start blueprint

Files:

- `impact-reactor-selfstart.msch` — Mindustry binary schematic (put it in your Mindustry `schematics/` folder).
- `impact-reactor-selfstart.b64` — same schematic as base64 text for clipboard import or `schematic.place`.

Layout: **33 × 15**, 209 blocks, 14 power-node links, all block rotations and configs included.

## What is in it

- 1 × impact reactor
- 2 × differential generator (pyratite + cryofluid startup/buffer power)
- 120 × solar panel + 1 × large battery (~50k capacity) for bootstrap power
- 3 × cryofluid mixer + 6 × water extractor + `liquid-router` liquid bus
- Item belts/routers for external fuel inputs; no water pipes or power cables need to be attached

## External inputs

Coordinates are local schematic tiles (`x` right, `y` up from bottom edge, `y=14` is the top edge).
Each port is a conveyor pointing into the blueprint; connect a matching belt at the outer side.

| Item | Ports (local x,y) | Notes |
| --- | --- | --- |
| titanium | top edge (1,14), (6,14), (11,14) | one belt per cryofluid mixer |
| pyratite | top edge (17,14) | internal routers split to both differential generators |
| blast-compound | bottom edge (1,0) | directly feeds the impact reactor |

No external water or power is required to start the blueprint. Once running, link your own grid to the built-in large power node to draw the surplus power.

## Verified cold start (real headless simulation)

`scripts/blueprint-selfstart.sh` starts an isolated Mindustry v160.9 sandbox headless server,
places the committed blueprint from `blueprints/impact-reactor-selfstart.b64`, feeds the item
ports from prefilled 240-item containers (no refill during the run), and reads real game state
from the mod bridge every second. It is not an arithmetic estimate.

Measured in the isolated run on 2026-12-28:

- Blueprint placed with battery stored ≈0 (solar had just begun charging), impact reactor `warmup=0`, `status=noInput`; restored 14/14 power-node links.
- Early startup drained the tiny solar charge to 0 and grid satisfaction dipped to 0.39 for a few seconds while the mixers/cryofluid loop primed; the two differential generators then came online and satisfaction returned to 1.0.
- Reactor reached `efficiency=1.00`, `status=active`; `warmup` rose continuously from 0 to **1.000 at t=97.6 s**.
- Warmup stayed at 1.000 for >10 s with all 3 mixers and both differential generators `active` at `efficiency=1.00`, grid `satisfaction=1.0`, battery full at 50,000, and measured surplus `produced - needed = 138.5 /s` (peak observed 184 /s produced vs ~36–38 /s needed).
- 240 items per input container lasted the entire ~108 s run without refill.

Re-run it with:

```bash
just blueprint-sim
# or: bash scripts/blueprint-selfstart.sh
```

The simulation uses isolated ports `47670` (bridge), `47671` (daemon), `6581` (game) so the
shared dev server is untouched.
