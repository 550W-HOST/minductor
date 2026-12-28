# Tools, profiles and batch layouts

Minductor exposes **67 tools** through the daemon. MCP clients usually discover them progressively with `api_search` → `api_describe` → `api_invoke`; `--mode direct` exposes all tools in the chosen profile as underscored names.

## Profiles

| Profile | Categories |
| --- | --- |
| `core` | `session`, `game`, `events` |
| `vision` | `core` + `world`, `view` |
| `builder` (default) | `core` + `world`, `entity`, `content`, `action`, `schematic`, `view` |
| `commander` | `builder` + `military` |
| `logic` | `core` + `world`, `content`, `logic`, `schematic` |
| `full` | everything except `debug` |
| `admin` | `full` + `debug` (`debug.*`, `game.set_rules`, instant schematic placement; requires `MINDUCTOR_ENABLE_DEBUG=1`) |

## Batch building: `action.build_batch`

Queue up to 256 blocks as one operation:

```json
{
  "blocks": [
    {"block": "conveyor", "x": 100, "y": 70, "count": 8, "dx": 1},
    {"block": "sorter", "x": 108, "y": 70, "config": "lead"}
  ],
  "timeoutTicks": 2400
}
```

- Coordinates are world tile anchors; each entry accepts `rotation` (0–3), scalar `config`, and a run of `count` copies spaced by `dx` / `dy` tiles.
- Preflight checks footprint overlap, existing queued plans, placement, assistant build range, campaign unlocks and total material cost before adding any plan.
- Returns one `opId`; track with `action.get` or `events.watch`. `timeoutTicks: 0` disables timeout.
- Cancellation, timeout and failed plans remove only pending plans owned by that operation.

## Blueprint creation: `schematic.create`

Encode the same layout format as a base64 `.msch` without touching the world:

```json
{
  "name": "Lead line",
  "w": 9,
  "h": 1,
  "blocks": [
    {"block": "conveyor", "x": 0, "y": 0, "count": 8, "dx": 1},
    {"block": "sorter", "x": 8, "y": 0, "config": "lead"}
  ]
}
```

Dimensions are 1–128 tiles per axis, up to 128 distinct block types. Creation checks geometry only (not terrain/resources/unlocks) and returns base64 plus metadata for `schematic.info`, `schematic.rotate`, `schematic.diff` or `schematic.place`.

`schematic.export` captures each building's rotation and config (scalar configs such as sorter/unloader items, and power-node `Point2[]` link presets). Exported tiles are ordered with higher `schematicPriority` first so power nodes are emitted last; instant `schematic.place` therefore resolves their link configs against the already-placed targets. `schematic.create` accepts scalar configs only — configure link arrays in-world and export when a blueprint needs preset power links.

Building JSON returned by `world.query_area` / `entity.get_building` / `entity.list_buildings` includes `power: {status, links, stored, capacity, produced, needed, satisfaction}` for powered buildings and `warmup` (0–1) for impact reactors.

## Capability overview

| Category | Tools |
| --- | --- |
| `session` | `session.ping` |
| `game` | `game.get_state`, `game.pause`, `game.resume`, `game.start_wave`, `game.get_waves`, `game.get_rules`, `game.set_rules`* |
| `world` | `world.get_tile`, `world.query_area` |
| `entity` | `entity.list_units`, `entity.get_unit`, `entity.list_buildings`, `entity.get_building`, `entity.get_config_schema` |
| `content` | `content.list`, `content.get`, `content.tech_tree` |
| `action` | `action.move_to`, `action.build`, `action.build_batch`, `action.deconstruct`, `action.deconstruct_area`, `action.mine`, `action.stop`, `action.configure`, `action.withdraw`, `action.deposit`, `action.respawn`, `action.repair`, `action.repair_area`, `action.research`, `action.set_factory_plan`, `action.clear_factory_queue`, `action.pickup_payload`, `action.drop_payload`, `action.possess`, `action.release`, `action.get`, `action.cancel`, `action.list` |
| `military` | `military.attack`, `military.follow`, `military.command_units`, `military.set_stance` |
| `logic` | `logic.list_processors`, `logic.get_processor`, `logic.set_code`, `logic.validate_mlog`, `logic.get_links`, `logic.set_links`, `logic.list_memories`, `logic.read_memory`, `logic.write_memory` |
| `schematic` | `schematic.info`, `schematic.create`, `schematic.export`, `schematic.rotate`, `schematic.diff`, `schematic.place` |
| `events` | `events.watch` |
| `view` | `view.render_map`, `view.get_frame` |
| `debug`* | `debug.give`, `debug.spawn_unit`, `debug.damage_building`, `debug.set_health` |

\* Requires `MINDUCTOR_ENABLE_DEBUG=1` on the server and the `admin` profile.

Write actions return an operation (`{opId, kind, status, progress, data}`) that can be polled with `action.get` or watched through events. Read-only daemons reject write/admin tools with `403 read_only`.
