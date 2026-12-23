package minductor;

import arc.math.geom.Point2;
import arc.struct.IntSet;
import arc.struct.Seq;
import arc.util.serialization.Jval;
import mindustry.Vars;
import mindustry.entities.units.BuildPlan;
import mindustry.world.Block;

/** Decode a bounded layout on the game thread, without changing the world or queue. */
final class BuildLayout {
    private static final int MAX_PLANS = 256;
    private final IntSet occupied = new IntSet();
    final Seq<BuildPlan> plans = new Seq<>();

    static int integer(Jval entry, String key) throws ApiException {
        Jval value = entry.get(key);
        if (value == null || !value.isNumber() || value.asDouble() != value.asInt()) {
            throw new ApiException(400, "bad_request", "Expected an integer for " + key);
        }
        return value.asInt();
    }

    static int optional(Jval entry, String key, int fallback) throws ApiException {
        return entry.has(key) ? integer(entry, key) : fallback;
    }

    BuildLayout(Jval request, int width, int height) throws ApiException {
        Jval blocks = request.get("blocks");
        if (blocks == null || !blocks.isArray() || blocks.asArray().size == 0) {
            throw new ApiException(400, "bad_request", "Expected a non-empty blocks array");
        }
        for (Jval entry : blocks.asArray()) {
            if (!entry.isObject() || !entry.has("block") || !entry.get("block").isString()) {
                throw new ApiException(400, "bad_request", "Each entry needs a block name");
            }
            String name = entry.get("block").asString();
            Block block = Vars.content.block(name);
            if (block == null || !block.canBeBuilt()) {
                throw new ApiException(422, "invalid_block", "Unknown or unbuildable block: " + name);
            }
            int x = integer(entry, "x"), y = integer(entry, "y");
            int rotation = optional(entry, "rotation", 0);
            int count = optional(entry, "count", 1);
            int dx = optional(entry, "dx", 0), dy = optional(entry, "dy", 0);
            if (rotation < 0 || rotation > 3 || count < 1 || count > MAX_PLANS - plans.size) {
                throw new ApiException(400, "bad_request", "Expected rotation 0..3 and 1..256 blocks after expansion");
            }
            Jval config = entry.get("config");
            if (config != null && (config.isObject() || config.isArray())) {
                throw new ApiException(400, "bad_request", "Expected a scalar block config");
            }
            if (config != null && config.isNumber()) integer(entry, "config");
            Object resolved = GameBridge.resolveConfig(config);
            for (int i = 0; i < count; i++) {
                long tx = x + (long) i * dx, ty = y + (long) i * dy;
                int offset = -(block.size - 1) / 2;
                if (tx + offset < 0 || ty + offset < 0 || tx + offset + block.size > width
                        || ty + offset + block.size > height) {
                    throw new ApiException(400, "out_of_bounds", name + " outside layout at " + tx + "," + ty);
                }
                checkFootprint((int) tx, (int) ty, block.size, true);
                plans.add(new BuildPlan((int) tx, (int) ty, rotation, block, resolved));
            }
        }
    }

    void checkQueued(BuildPlan queued) throws ApiException {
        checkFootprint(queued.x, queued.y, queued.block == null ? 1 : queued.block.size, false);
    }

    private void checkFootprint(int x, int y, int size, boolean reserve) throws ApiException {
        int offset = -(size - 1) / 2;
        for (int i = 0; i < size; i++) {
            for (int j = 0; j < size; j++) {
                int tile = Point2.pack(x + offset + i, y + offset + j);
                if (reserve && !occupied.add(tile)) {
                    throw new ApiException(422, "overlap", "Overlapping block at " + x + "," + y);
                }
                if (!reserve && occupied.contains(tile)) {
                    throw new ApiException(409, "queue_conflict", "Already queued at " + x + "," + y);
                }
            }
        }
    }
}
