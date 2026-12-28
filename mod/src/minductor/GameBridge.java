package minductor;

import arc.Core;
import arc.Events;
import arc.math.geom.Vec2;
import arc.struct.ObjectMap;
import arc.struct.Seq;
import arc.struct.StringMap;
import arc.graphics.Pixmap;
import arc.graphics.PixmapIO;
import arc.util.Log;
import arc.util.ScreenUtils;
import arc.util.Time;
import arc.util.serialization.Jval;

import mindustry.Vars;
import mindustry.ai.UnitCommand;
import mindustry.ai.UnitStance;
import mindustry.ai.types.CommandAI;
import mindustry.content.Blocks;
import mindustry.content.TechTree;
import mindustry.entities.units.AIController;
import mindustry.core.GameState;
import mindustry.ctype.ContentType;
import mindustry.ctype.UnlockableContent;
import mindustry.entities.units.BuildPlan;
import mindustry.game.EventType;
import mindustry.game.Objectives;
import mindustry.game.Schematic;
import mindustry.game.Schematics;
import mindustry.game.SpawnGroup;
import mindustry.game.Team;
import mindustry.game.Teams;
import mindustry.gen.Building;
import mindustry.gen.Groups;
import mindustry.gen.Payloadc;
import mindustry.gen.Unit;
import mindustry.logic.LAssembler;
import mindustry.logic.LExecutor;
import mindustry.logic.LStatement;
import mindustry.logic.LVar;
import mindustry.type.Item;
import mindustry.type.ItemSeq;
import mindustry.type.ItemStack;
import mindustry.type.Liquid;
import mindustry.type.UnitType;
import mindustry.world.Block;
import mindustry.world.Build;
import mindustry.world.Tile;
import mindustry.world.blocks.logic.LogicBlock;
import mindustry.world.blocks.logic.MemoryBlock;
import mindustry.world.blocks.storage.CoreBlock;
import mindustry.world.blocks.payloads.BuildPayload;
import mindustry.world.blocks.payloads.Payload;
import mindustry.world.blocks.payloads.UnitPayload;
import mindustry.world.blocks.storage.CoreBlock.CoreBuild;
import mindustry.world.blocks.units.Reconstructor;
import mindustry.world.blocks.units.UnitAssembler;
import mindustry.world.blocks.units.UnitFactory;
import mindustry.world.modules.ItemModule;
import mindustry.world.modules.LiquidModule;

import java.awt.image.BufferedImage;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.lang.reflect.Field;
import java.lang.reflect.Modifier;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.nio.file.StandardCopyOption;
import java.nio.file.attribute.PosixFilePermissions;
import java.security.SecureRandom;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashSet;
import java.util.IdentityHashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.Base64;
import java.util.UUID;
import java.util.concurrent.Callable;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;
import java.util.concurrent.atomic.AtomicLong;
import javax.imageio.ImageIO;

/**
 * In-game bridge: commands/queries/events exposed over a loopback HTTP API.
 * All game state access runs on the game thread via {@link #call(Callable)}.
 */
public final class GameBridge {
    public static final String MOD_VERSION = "0.1.0";
    public static final int PROTOCOL_VERSION = 1;
    private static final long ASSISTANT_FLAG = 0x4d494e4455L;
    private static final int MAX_EVENTS = 2048;
    private static final int MAX_OPS = 512;
    private static final int MAX_AREA_TILES = 32768;

    private final String sessionId = UUID.randomUUID().toString();
    private final String token;
    private final long startedAt = System.currentTimeMillis();

    private UnitType assistantType;
    private Unit assistant;
    private AssistantController controller;
    private long assistantSpawnTick = -1;
    private int assistantSpawnFailures = 0;
    private long assistantRetryAtTick = -1;

    // Possession bookkeeping: assistant points at the possessed unit while
    // possessing is true; the original assistant body/controller are parked.
    private boolean possessing = false;
    private Unit homeAssistant;
    private AssistantController homeController;
    private Unit possessedUnit;
    private mindustry.entities.units.UnitController possessedOriginalController;

    private final Object eventLock = new Object();
    private final ArrayList<Event> events = new ArrayList<>();
    private long eventSeq = 0;
    private long oldestEventSeq = 0;
    private volatile long lastTick = -1;

    private final Map<String, Op> ops = Collections.synchronizedMap(new LinkedHashMap<>());
    private final AtomicLong opSeq = new AtomicLong();
    // Scratch index shared by layout operations on the same game tick.
    private final Set<BuildPlan> pendingBuilds = Collections.newSetFromMap(new IdentityHashMap<>());

    private volatile boolean httpRunning = false;
    private Path discoveryFile;
    private HttpCall httpCall; // server lifecycle handle, set by MinductorMod

    public interface HttpCall {
        void stop();
    }

    public GameBridge() {
        String configured = System.getenv("MINDUCTOR_TOKEN");
        this.token = (configured != null && !configured.isEmpty()) ? configured : randomToken();
    }

    public String sessionId() {
        return sessionId;
    }

    public String token() {
        return token;
    }

    public long startedAt() {
        return startedAt;
    }

    public boolean isHttpRunning() {
        return httpRunning;
    }

    public void setHttpRunning(boolean running) {
        this.httpRunning = running;
    }

    public void setHttpCall(HttpCall call) {
        this.httpCall = call;
    }

    public boolean authorize(String header) {
        if (header == null) return false;
        String expected = "Bearer " + token;
        return constantTimeEquals(header.trim(), expected);
    }

    private static boolean constantTimeEquals(String a, String b) {
        byte[] x = a.getBytes(StandardCharsets.UTF_8);
        byte[] y = b.getBytes(StandardCharsets.UTF_8);
        int diff = x.length ^ y.length;
        int len = Math.min(x.length, y.length);
        for (int i = 0; i < len; i++) diff |= x[i] ^ y[i];
        return diff == 0;
    }

    private static String randomToken() {
        byte[] bytes = new byte[32];
        new SecureRandom().nextBytes(bytes);
        StringBuilder builder = new StringBuilder(64);
        for (byte b : bytes) builder.append(String.format("%02x", b));
        return builder.toString();
    }

    // ------------------------------------------------------------------
    // Mod lifecycle
    // ------------------------------------------------------------------

    private UnitType legacyAgentType;

    /**
     * Registers the old custom "minductor-alpha" unit type only so saves created by older
     * mod versions still resolve their unit type IDs on load. The live assistant now uses the
     * vanilla Mega unit type so unmodded Mindustry clients can render it without crashing on
     * unknown custom unit content.
     */
    private UnitType registerLegacyAgentType() {
        if (legacyAgentType != null) return legacyAgentType;
        UnitType base = Vars.content.unit("alpha");
        if (base == null) return null;
        try {
            UnitType type = new UnitType("minductor-alpha");
            for (Field field : UnitType.class.getFields()) {
                if (Modifier.isStatic(field.getModifiers())) continue;
                String name = field.getName();
                if (name.equals("name") || name.equals("id") || name.equals("minfo")
                        || name.equals("constructor") || name.equals("localizedName")
                        || name.equals("description") || name.equals("details")) continue;
                try {
                    field.set(type, field.get(base));
                } catch (Throwable ignored) {
                }
            }
            type.playerControllable = false;
            type.useUnitCap = false;
            type.alwaysUnlocked = true;
            type.hidden = true;
            type.constructor = mindustry.gen.PayloadUnit::create;
            type.payloadCapacity = 1024f;
            type.pickupUnits = true;
            type.allowedInPayloads = true;
            if (type.id < 0) type.id = base.id;
            type.localizedName = "Minductor Agent";
            legacyAgentType = type;
            Log.info("[minductor] registered legacy assistant type: " + type.name + " id=" + type.id);
            return type;
        } catch (Throwable error) {
            Log.err("[minductor] failed to register legacy assistant type", error);
            return null;
        }
    }

    /** Called from Mod#loadContent before content is finalized (hidden mods skip this). */
    public void loadContent() {
        registerLegacyAgentType();
    }

    /** The assistant uses the vanilla Mega (PayloadUnit) so vanilla clients can render it. */
    private UnitType ensureAgentType() {
        UnitType mega = Vars.content.unit("mega");
        if (mega != null && mega.payloadCapacity > 0f) {
            assistantType = mega;
            return mega;
        }
        UnitType alpha = Vars.content.unit("alpha");
        assistantType = alpha;
        return alpha;
    }

    /** Called from Mod#init after content is initialized. */
    public void init() {
        registerLegacyAgentType();
        ensureAgentType();
        Events.run(EventType.Trigger.update, this::update);
        Events.on(EventType.WorldLoadEvent.class, event -> {
            resetWorld();
            addEvent("world.load", Jval.newObject()
                    .put("map", mapName())
                    .put("width", Vars.world.width())
                    .put("height", Vars.world.height()));
        });
        Events.on(EventType.WaveEvent.class, event -> addEvent("wave.start", Jval.newObject()
                .put("wave", Vars.state.wave)
                .put("tick", (long) Vars.state.tick)));
        Events.on(EventType.BlockBuildEndEvent.class, event -> {
            if (event == null || event.tile == null) return;
            Jval data = Jval.newObject()
                    .put("x", (int) event.tile.x)
                    .put("y", (int) event.tile.y)
                    .put("block", event.tile.block() == null ? "" : event.tile.block().name)
                    .put("team", event.team == null ? "" : event.team.name)
                    .put("breaking", event.breaking);
            if (event.unit != null) data.put("unitId", event.unit.id);
            addEvent(event.breaking ? "block.broken" : "block.built", data);
        });
        Events.on(EventType.BlockDestroyEvent.class, event -> {
            if (event == null || event.tile == null) return;
            addEvent("block.destroyed", Jval.newObject()
                    .put("x", (int) event.tile.x)
                    .put("y", (int) event.tile.y)
                    .put("block", event.tile.block() == null ? "" : event.tile.block().name));
        });
        Events.on(EventType.UnitDestroyEvent.class, event -> {
            if (event == null || event.unit == null) return;
            Unit unit = event.unit;
            addEvent("unit.destroy", Jval.newObject()
                    .put("id", unit.id)
                    .put("type", unit.type == null ? "" : unit.type.name)
                    .put("team", unit.team == null ? "" : unit.team.name)
                    .put("x", tile(unit.x))
                    .put("y", tile(unit.y)));
        });
        Events.on(EventType.UnitSpawnEvent.class, event -> {
            if (event == null || event.unit == null) return;
            Unit unit = event.unit;
            addEvent("unit.spawn", Jval.newObject()
                    .put("id", unit.id)
                    .put("type", unit.type == null ? "" : unit.type.name)
                    .put("team", unit.team == null ? "" : unit.team.name)
                    .put("x", tile(unit.x))
                    .put("y", tile(unit.y)));
        });
        Events.on(EventType.CoreChangeEvent.class, event -> {
            if (event == null || event.core == null) return;
            addEvent("core.change", buildingJson(event.core));
        });
        Events.on(EventType.GameOverEvent.class, event -> addEvent("game.over", Jval.newObject()
                .put("winner", event.winner == null ? "" : event.winner.name)));
    }

    public void writeDiscovery(int port, String host) throws IOException {
        String override = System.getenv("MINDUCTOR_DISCOVERY");
        Path path;
        if (override != null && !override.isEmpty()) {
            path = Paths.get(override);
        } else {
            String runtime = System.getenv("XDG_RUNTIME_DIR");
            if (runtime != null && !runtime.isEmpty()) {
                path = Paths.get(runtime, "minductor", "bridge.json");
            } else {
                String stateHome = System.getenv("XDG_STATE_HOME");
                Path stateDir;
                if (stateHome != null && !stateHome.isEmpty()) {
                    stateDir = Paths.get(stateHome, "minductor");
                } else {
                    stateDir = Paths.get(System.getProperty("user.home", "."), ".local", "state", "minductor");
                }
                path = stateDir.resolve("bridge.json");
            }
        }
        Path parent = path.toAbsolutePath().getParent();
        if (parent != null) {
            Files.createDirectories(parent);
            try {
                Files.setPosixFilePermissions(parent, PosixFilePermissions.fromString("rwx------"));
            } catch (Throwable ignored) {
            }
        }
        discoveryFile = path;
        Jval info = Jval.newObject()
                .put("protocolVersion", PROTOCOL_VERSION)
                .put("modVersion", MOD_VERSION)
                .put("sessionId", sessionId)
                .put("token", token)
                .put("host", host)
                .put("httpPort", port)
                .put("pid", ProcessHandle.current().pid())
                .put("mode", Vars.headless ? "headless" : "desktop")
                .put("startedAt", startedAt);
        Path temp = path.resolveSibling(path.getFileName().toString() + ".tmp");
        Files.writeString(temp, info.toString(Jval.Jformat.plain), StandardCharsets.UTF_8);
        try {
            Files.setPosixFilePermissions(temp, PosixFilePermissions.fromString("rw-------"));
        } catch (Throwable ignored) {
        }
        try {
            Files.move(temp, path, StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
        } catch (IOException atomicUnsupported) {
            Files.move(temp, path, StandardCopyOption.REPLACE_EXISTING);
        }
        Log.info("[minductor] bridge listening on " + host + ":" + port + " discovery=" + path.toAbsolutePath());
    }

    public void shutdown() {
        HttpCall call = httpCall;
        if (call != null) {
            try {
                call.stop();
            } catch (Throwable ignored) {
            }
        }
        httpRunning = false;
        Path path = discoveryFile;
        if (path != null) {
            try {
                if (Files.exists(path)) {
                    String content = Files.readString(path, StandardCharsets.UTF_8);
                    if (content.contains(sessionId)) Files.deleteIfExists(path);
                }
            } catch (Throwable ignored) {
            }
        }
    }

    private void removeLegacyAssistantUnits() {
        UnitType legacy = legacyAgentType;
        if (legacy == null) legacy = Vars.content.unit("minductor-alpha");
        if (legacy == null) return;
        Seq<Unit> stale = new Seq<>();
        for (Unit unit : Groups.unit) {
            if (unit != null && unit.type == legacy) stale.add(unit);
        }
        for (Unit unit : stale) {
            try {
                if (unit.isValid()) unit.remove();
            } catch (Throwable error) {
                Log.warn("[minductor] failed to remove legacy assistant unit: " + error.getMessage());
            }
        }
    }

    private void resetWorld() {
        removeLegacyAssistantUnits();
        assistant = null;
        controller = null;
        possessing = false;
        homeAssistant = null;
        homeController = null;
        possessedUnit = null;
        possessedOriginalController = null;
        lastTick = -1;
        for (Op op : snapshotOps()) {
            if (isActive(op)) {
                finishOp(op, "cancelled", "world_reset", "World was reloaded or reset", null);
            }
        }
    }

    private void update() {
        lastTick = (long) Vars.state.tick;
        if (!Vars.state.isGame()) return;
        ensureAssistant();
        updateOps();
    }

    private void ensureAssistant() {
        if (!Vars.state.isGame()) return;
        if (possessing) {
            if (assistant != null && !assistant.dead && assistant.isValid()) return;
            // The possessed body was lost; restore its controller if possible
            // and fall back to the parked home body (or spawn a new assistant).
            restorePossessedTargetController();
            possessing = false;
            cancelOps(new String[]{"move_to", "attack", "follow", "mine", "build", "deconstruct",
                    "repair", "schematic_place", "build_batch"}, "assistant_lost", "Possessed unit was lost");
            if (restoreHomeAssistant()) return;
        }
        long nowTick = (long) Vars.state.tick;
        boolean invalid = assistant != null && (assistant.dead || !assistant.isValid());
        if (assistant != null && !invalid) return;
        if (invalid) {
            if (assistantSpawnTick >= 0 && nowTick - assistantSpawnTick <= 40) {
                recordAssistantSpawnFailure(nowTick, "assistant disappeared right after spawn");
            }
            assistant = null;
            controller = null;
        }
        if (assistantRetryAtTick > nowTick) return;
        Team team = Vars.state.rules.defaultTeam;
        if (team == null) team = Team.sharded;
        CoreBuild core = team.core();
        if (core == null) return;
        try {
            Unit spawned = spawnAssistantAt(core);
            if (spawned == null || spawned.dead || !spawned.isValid()) {
                recordAssistantSpawnFailure(nowTick, "assistant spawn was rejected");
            } else {
                assistantSpawnFailures = 0;
                assistantRetryAtTick = -1;
                assistantSpawnTick = nowTick;
            }
        } catch (Throwable error) {
            recordAssistantSpawnFailure(nowTick, "spawn exception: " + error.getMessage());
        }
    }

    private void recordAssistantSpawnFailure(long nowTick, String reason) {
        assistantSpawnFailures++;
        long delay = Math.min(1200L, 40L << Math.min(5, assistantSpawnFailures - 1));
        assistantRetryAtTick = nowTick + delay;
        if (assistantSpawnFailures <= 3 || assistantSpawnFailures % 25 == 0) {
            Log.warn("[minductor] " + reason + " (failures=" + assistantSpawnFailures
                    + "); retry in " + delay + " ticks");
        }
    }

    private Unit spawnAssistantAt(CoreBuild core) {
        if (core == null) return null;
        Team team = core.team;
        UnitType type = ensureAgentType();
        if (type == null && core.block instanceof CoreBlock) {
            type = ((CoreBlock) core.block).unitType;
        }
        if (type == null) return null;
        Unit unit = type.create(team);
        unit.x = core.x;
        unit.y = core.y;
        unit.health = type.health;
        unit.maxHealth = type.health;
        unit.spawnedByCore(false);
        unit.flag(ASSISTANT_FLAG);
        AssistantController next = new AssistantController(unit);
        unit.controller(next);
        boolean oldIgnoreCap = team.ignoreUnitCap;
        team.ignoreUnitCap = true;
        // Skip PayloadUnit.add()'s unit-cap death check regardless of map unitCap rules,
        // then restore spawnedByCore=false so PayloadUnit.update() does not auto-despawn it.
        unit.spawnedByCore(true);
        try {
            unit.add();
        } finally {
            unit.spawnedByCore(false);
            team.ignoreUnitCap = oldIgnoreCap;
        }
        if (unit.dead || !unit.isValid()) {
            return null;
        }
        assistant = unit;
        controller = next;
        assistantSpawnTick = (long) Vars.state.tick;
        Log.info("[minductor] assistant spawned: id=" + unit.id + " type=" + type.name
                + " team=" + team.name + " at=" + tile(unit.x) + "," + tile(unit.y));
        addEvent("assistant.spawn", Jval.newObject()
                .put("id", unit.id)
                .put("type", type.name)
                .put("team", team.name)
                .put("x", tile(unit.x))
                .put("y", tile(unit.y)));
        return unit;
    }

    // ------------------------------------------------------------------
    // Game-thread dispatch
    // ------------------------------------------------------------------

    public <T> T call(Callable<T> task) throws ApiException {
        CompletableFuture<T> future = new CompletableFuture<>();
        Core.app.post(() -> {
            try {
                future.complete(task.call());
            } catch (Throwable error) {
                future.completeExceptionally(error);
            }
        });
        try {
            return future.get(15, TimeUnit.SECONDS);
        } catch (TimeoutException timeout) {
            throw new ApiException(503, "game_timeout", "Timed out waiting for the game thread");
        } catch (InterruptedException interrupted) {
            Thread.currentThread().interrupt();
            throw new ApiException(503, "interrupted", "Interrupted while waiting for the game thread");
        } catch (ExecutionException failure) {
            Throwable cause = failure.getCause();
            if (cause instanceof ApiException) throw (ApiException) cause;
            if (cause instanceof RuntimeException) {
                throw new ApiException(500, "game_error", cause.getMessage() == null
                        ? cause.getClass().getSimpleName() : cause.getMessage());
            }
            throw new ApiException(500, "game_error", String.valueOf(cause));
        }
    }

    // ------------------------------------------------------------------
    // Queries
    // ------------------------------------------------------------------

    private static float tile(float pixels) {
        return pixels / (float) Vars.tilesize;
    }

    private static String mapName() {
        try {
            return Vars.state.map == null ? "" : Vars.state.map.name();
        } catch (Throwable ignored) {
            return "";
        }
    }

    private static boolean inBounds(int x, int y) {
        return x >= 0 && y >= 0 && x < Vars.world.width() && y < Vars.world.height();
    }

    private static CoreBuild teamCore(Team team) {
        if (team == null) return null;
        try {
            return team.core();
        } catch (Throwable ignored) {
            return null;
        }
    }

    private static Jval itemsJson(ItemModule items) {
        Jval out = Jval.newObject();
        if (items == null) return out;
        for (Item item : Vars.content.items()) {
            int amount = items.get(item);
            if (amount != 0) out.put(item.name, amount);
        }
        return out;
    }

    private static Jval liquidsJson(LiquidModule liquids) {
        Jval out = Jval.newObject();
        if (liquids == null) return out;
        for (Liquid liquid : Vars.content.liquids()) {
            float amount = liquids.get(liquid);
            if (amount > 0f) out.put(liquid.name, round2(amount));
        }
        return out;
    }

    private static float round2(float value) {
        return Math.round(value * 100f) / 100f;
    }

    private static String colorHex(arc.graphics.Color color) {
        if (color == null) return "";
        return String.format("%08x", color.rgba());
    }

    private static Jval stackJson(ItemStack stack) {
        if (stack == null || stack.item == null) return null;
        return Jval.newObject().put("item", stack.item.name).put("amount", stack.amount);
    }

    private Jval coreJson(CoreBuild core) {
        if (core == null) return null;
        Jval out = buildingJson(core);
        out.put("itemCapacity", core.storageCapacity);
        out.put("items", itemsJson(core.items));
        return out;
    }

    private Jval assistantJson() {
        if (assistant == null) return null;
        Unit unit = assistant;
        Jval out = unitJson(unit, true);
        out.put("buildRange", round2(unit.type.buildRange / (float) Vars.tilesize));
        out.put("mineRange", round2(unit.type.mineRange / (float) Vars.tilesize));
        out.put("itemCapacity", unit.type.itemCapacity);
        out.put("flying", unit.type.flying);
        out.put("canBuild", unit.type.buildSpeed > 0f);
        out.put("possessing", possessing);
        if (possessing && homeAssistant != null) out.put("homeAssistantId", homeAssistant.id);
        Jval payloadState = payloadStateJson(unit);
        for (String key : payloadState.asObject().keys()) out.put(key, payloadState.get(key));
        Vec2 target = controller == null ? null : controller.target();
        if (target != null) {
            out.put("moveTarget", Jval.newObject()
                    .put("x", round2(tile(target.x)))
                    .put("y", round2(tile(target.y))));
        }
        return out;
    }

    private Jval unitJson(Unit unit, boolean includeAssistantFlag) {
        if (unit == null) return null;
        Jval out = Jval.newObject()
                .put("id", unit.id)
                .put("type", unit.type == null ? "" : unit.type.name)
                .put("team", unit.team == null ? "" : unit.team.name)
                .put("x", round2(tile(unit.x)))
                .put("y", round2(tile(unit.y)))
                .put("health", round2(unit.health))
                .put("maxHealth", round2(unit.maxHealth))
                .put("dead", unit.dead)
                .put("flying", unit.type != null && unit.type.flying)
                .put("controller", unit.controller() == null ? ""
                        : unit.controller().getClass().getSimpleName());
        if (includeAssistantFlag) {
            out.put("isAI", unit.isAI())
                    .put("isPlayer", unit.isPlayer())
                    .put("assistant", unit == assistant);
        }
        Jval stack = stackJson(unit.stack);
        if (stack != null) out.put("stack", stack);
        return out;
    }

    private static Jval factoryJson(Building building) {
        try {
            if (building instanceof UnitFactory.UnitFactoryBuild) {
                UnitFactory.UnitFactoryBuild f = (UnitFactory.UnitFactoryBuild) building;
                UnitFactory block = f.block instanceof UnitFactory ? (UnitFactory) f.block : null;
                Jval plans = Jval.newArray();
                if (block != null && block.plans != null) {
                    for (UnitFactory.UnitPlan plan : block.plans) {
                        if (plan == null || plan.unit == null) continue;
                        plans.add(Jval.newObject()
                                .put("unit", plan.unit.name)
                                .put("time", round2(plan.time))
                                .put("requirements", stacksJson(plan.requirements)));
                    }
                }
                Jval out = Jval.newObject()
                        .put("type", "unit_factory")
                        .put("currentPlan", f.currentPlan)
                        .put("progress", round2(f.fraction()))
                        .put("plans", plans);
                if (block != null && f.currentPlan >= 0 && f.currentPlan < block.plans.size) {
                    UnitFactory.UnitPlan current = block.plans.get(f.currentPlan);
                    if (current != null && current.unit != null) out.put("unit", current.unit.name);
                }
                return out;
            }
            if (building instanceof Reconstructor.ReconstructorBuild) {
                Reconstructor.ReconstructorBuild f = (Reconstructor.ReconstructorBuild) building;
                UnitType target = null;
                try { target = f.unit(); } catch (Throwable ignored) {}
                Jval out = Jval.newObject()
                        .put("type", "reconstructor")
                        .put("constructing", f.constructing())
                        .put("progress", round2(f.fraction()));
                if (target != null) out.put("unit", target.name);
                return out;
            }
            if (building instanceof UnitAssembler.UnitAssemblerBuild) {
                UnitAssembler.UnitAssemblerBuild f = (UnitAssembler.UnitAssemblerBuild) building;
                UnitAssembler block = f.block instanceof UnitAssembler ? (UnitAssembler) f.block : null;
                Jval plans = Jval.newArray();
                if (block != null && block.plans != null) {
                    for (UnitAssembler.AssemblerUnitPlan plan : block.plans) {
                        if (plan == null || plan.unit == null) continue;
                        plans.add(Jval.newObject()
                                .put("unit", plan.unit.name)
                                .put("time", round2(plan.time))
                                .put("requirements", stacksJson(plan.itemReq)));
                    }
                }
                Jval out = Jval.newObject()
                        .put("type", "unit_assembler")
                        .put("currentTier", f.currentTier)
                        .put("progress", round2(f.progress))
                        .put("plans", plans);
                UnitType current = null;
                try { current = f.unit(); } catch (Throwable ignored) {}
                if (current != null) out.put("unit", current.name);
                return out;
            }
        } catch (Throwable ignored) {
        }
        return null;
    }

    private Jval buildingJson(Building building) {
        if (building == null) return null;
        Jval out = Jval.newObject()
                .put("id", building.id)
                .put("block", building.block == null ? "" : building.block.name)
                .put("team", building.team == null ? "" : building.team.name)
                .put("x", building.tileX())
                .put("y", building.tileY())
                .put("size", building.block == null ? 0 : building.block.size)
                .put("rotation", building.rotation)
                .put("health", round2(building.health))
                .put("maxHealth", round2(building.maxHealth))
                .put("enabled", building.enabled)
                .put("dead", building.dead)
                .put("efficiency", round2(building.efficiency))
                .put("potentialEfficiency", round2(building.potentialEfficiency))
                .put("optionalEfficiency", round2(building.optionalEfficiency))
                .put("configurable", building.block != null && building.block.configurable)
                .put("category", building.block == null || building.block.category == null
                        ? "" : building.block.category.name());
        try {
            Object config = building.config();
            if (config != null) out.put("config", String.valueOf(config));
        } catch (Throwable ignored) {
        }
        try {
            Object status = building.status();
            if (status != null) out.put("status", String.valueOf(status));
        } catch (Throwable ignored) {
        }
        if (building.power != null) {
            try {
                Jval power = Jval.newObject()
                        .put("status", round2(building.power.status))
                        .put("links", building.power.links == null ? 0 : building.power.links.size);
                mindustry.world.blocks.power.PowerGraph graph = building.power.graph;
                if (graph != null) {
                    power.put("stored", round2(graph.getBatteryStored()))
                            .put("capacity", round2(graph.getBatteryCapacity()))
                            .put("produced", round2(graph.getLastPowerProduced()))
                            .put("needed", round2(graph.getLastPowerNeeded()))
                            .put("satisfaction", round2(graph.getSatisfaction()));
                }
                out.put("power", power);
            } catch (Throwable ignored) {
            }
        }
        try {
            if (building instanceof mindustry.world.blocks.power.ImpactReactor.ImpactReactorBuild) {
                out.put("warmup", round2(
                        ((mindustry.world.blocks.power.ImpactReactor.ImpactReactorBuild) building).warmup()));
            }
        } catch (Throwable ignored) {
        }
        Jval items = itemsJson(building.items);
        if (items.asObject().size > 0) out.put("items", items);
        Jval liquids = liquidsJson(building.liquids);
        if (liquids.asObject().size > 0) out.put("liquids", liquids);
        Jval factory = factoryJson(building);
        if (factory != null) out.put("factory", factory);
        return out;
    }

    public Jval stateJson() throws ApiException {
        return call(() -> {
            if (!Vars.state.isGame()) {
                return Jval.newObject()
                        .put("inGame", false)
                        .put("headless", Vars.headless)
                        .put("tick", lastTick);
            }
            ensureAssistant();
            Team team = Vars.state.rules.defaultTeam;
            if (team == null) team = Team.sharded;
            CoreBuild core = teamCore(team);
            Jval out = Jval.newObject()
                    .put("inGame", true)
                    .put("headless", Vars.headless)
                    .put("paused", Vars.state.isPaused())
                    .put("gameOver", Vars.state.gameOver)
                    .put("tick", (long) Vars.state.tick)
                    .put("wave", Vars.state.wave)
                    .put("waveTime", round2(Vars.state.wavetime))
                    .put("team", team.name)
                    .put("map", Jval.newObject()
                            .put("name", mapName())
                            .put("width", Vars.world.width())
                            .put("height", Vars.world.height())
                            .put("mode", Vars.state.rules.mode() == null ? "" : Vars.state.rules.mode().name())
                            .put("campaign", Vars.state.isCampaign()))
                    .put("rules", Jval.newObject()
                            .put("infiniteResources", Vars.state.rules.infiniteResources)
                            .put("waveTimer", Vars.state.rules.waveTimer))
                    .put("counts", Jval.newObject()
                            .put("units", Groups.unit.size())
                            .put("buildings", Groups.build.size())
                            .put("players", Groups.player.size()));
            if (core != null) {
                out.put("core", coreJson(core));
                out.put("resources", itemsJson(core.items));
            } else {
                out.put("core", Jval.read("null"));
                out.put("resources", Jval.newObject());
            }
            Jval assistantValue = assistantJson();
            if (assistantValue != null) out.put("assistant", assistantValue);
            else out.put("assistant", Jval.read("null"));
            return out;
        });
    }

    public Jval healthJson() {
        Jval out = Jval.newObject()
                .put("ok", true)
                .put("protocolVersion", PROTOCOL_VERSION)
                .put("modVersion", MOD_VERSION)
                .put("sessionId", sessionId)
                .put("pid", ProcessHandle.current().pid())
                .put("mode", Vars.headless ? "headless" : "desktop")
                .put("headless", Vars.headless)
                .put("startedAt", startedAt)
                .put("tick", lastTick);
        try {
            out.put("inGame", Vars.state.isGame());
            out.put("paused", Vars.state.isPaused());
            out.put("gameVersion", Vars.state.isGame() ? mapName() : "");
        } catch (Throwable ignored) {
        }
        return out;
    }

    public Jval capabilitiesJson() {
        Jval actions = Jval.newArray();
        for (String kind : new String[]{"move_to", "stop", "mine", "build", "build_batch", "deconstruct",
                "pause", "resume", "start_wave", "attack", "follow", "configure",
                "withdraw", "deposit", "command_units", "set_stance", "respawn",
                "schematic_place", "repair", "research", "set_factory_plan",
                "clear_factory_queue", "possess", "release", "pickup_payload", "drop_payload",
                "deconstruct_area", "repair_area"}) {
            actions.add(kind);
        }
        if (debugEnabled()) {
            actions.add("give");
            actions.add("spawn_unit");
            actions.add("damage_building");
            actions.add("set_health");
            actions.add("set_rules");
        }
        Jval endpoints = Jval.newArray();
        for (String endpoint : new String[]{"/v1/health", "/v1/capabilities", "/v1/state",
                "/v1/tile", "/v1/area", "/v1/content", "/v1/units", "/v1/buildings",
                "/v1/actions", "/v1/events", "/v1/stream", "/v1/logic/processors",
                "/v1/logic/validate", "/v1/logic/memories", "/v1/schematics/info",
                "/v1/schematics/create", "/v1/schematics/export", "/v1/tech", "/v1/waves", "/v1/rules", "/v1/frame",
                "/v1/config/schema"}) {
            endpoints.add(endpoint);
        }
        return Jval.newObject()
                .put("protocolVersion", PROTOCOL_VERSION)
                .put("modVersion", MOD_VERSION)
                .put("headless", Vars.headless)
                .put("debugEnabled", debugEnabled())
                .put("actions", actions)
                .put("endpoints", endpoints);
    }

    public Jval tileJson(int x, int y) throws ApiException {
        return call(() -> {
            if (!inBounds(x, y)) throw new ApiException(404, "out_of_bounds", "Tile is outside the map");
            Tile tile = Vars.world.tile(x, y);
            if (tile == null) throw new ApiException(404, "tile_not_found", "Tile not found");
            return tileTerrainJson(tile, true);
        });
    }

    private Jval tileTerrainJson(Tile tile, boolean includeBuilding) {
        Jval out = Jval.newObject()
                .put("x", (int) tile.x)
                .put("y", (int) tile.y)
                .put("floor", tile.floor() == null ? "" : tile.floor().name)
                .put("overlay", tile.overlay() == null ? "" : tile.overlay().name)
                .put("block", tile.block() == null ? "" : tile.block().name)
                .put("solid", tile.solid());
        Item drop = tile.drop();
        if (drop != null) out.put("drop", drop.name);
        if (includeBuilding && tile.build != null) out.put("building", buildingJson(tile.build));
        return out;
    }

    public Jval areaJson(int x, int y, int w, int h, boolean includeTiles,
                         boolean includeBuildings, boolean includeUnits) throws ApiException {
        return call(() -> {
            int mapW = Vars.world.width();
            int mapH = Vars.world.height();
            if (w <= 0 || h <= 0) throw new ApiException(400, "bad_request", "w and h must be positive");
            if (x < 0 || y < 0 || x + w > mapW || y + h > mapH) {
                throw new ApiException(400, "out_of_bounds", "Area is outside the map bounds");
            }
            if (w * h > MAX_AREA_TILES) {
                throw new ApiException(400, "area_too_large",
                        "Requested area " + (w * h) + " exceeds limit " + MAX_AREA_TILES);
            }
            Jval out = Jval.newObject()
                    .put("x", x).put("y", y).put("w", w).put("h", h)
                    .put("mapWidth", mapW).put("mapHeight", mapH);
            if (includeTiles) {
                Jval tiles = Jval.newArray();
                for (int ty = y; ty < y + h; ty++) {
                    for (int tx = x; tx < x + w; tx++) {
                        Tile tile = Vars.world.tile(tx, ty);
                        if (tile != null) tiles.add(tileTerrainJson(tile, false));
                    }
                }
                out.put("tiles", tiles);
            }
            if (includeBuildings) {
                Jval buildings = Jval.newArray();
                int count = 0;
                boolean truncated = false;
                for (Building building : allBuildings()) {
                    int bx = building.tileX();
                    int by = building.tileY();
                    if (bx >= x && by >= y && bx < x + w && by < y + h) {
                        if (count >= 1000) {
                            truncated = true;
                            break;
                        }
                        buildings.add(buildingJson(building));
                        count++;
                    }
                }
                out.put("buildings", buildings);
                out.put("buildingsTruncated", truncated);
            }
            if (includeUnits) {
                Jval units = Jval.newArray();
                int count = 0;
                boolean truncated = false;
                for (Unit unit : Groups.unit) {
                    if (unit.dead) continue;
                    float ux = tile(unit.x);
                    float uy = tile(unit.y);
                    if (ux >= x && uy >= y && ux <= x + w && uy <= y + h) {
                        if (count >= 1000) {
                            truncated = true;
                            break;
                        }
                        units.add(unitJson(unit, true));
                        count++;
                    }
                }
                out.put("units", units);
                out.put("unitsTruncated", truncated);
            }
            return out;
        });
    }

    public Jval unitsJson(String teamName, int limit, int offset) throws ApiException {
        return call(() -> {
            Team filterTeam = null;
            if (teamName != null && !teamName.isEmpty()) {
                for (Team candidate : Team.baseTeams) {
                    if (candidate.name.equalsIgnoreCase(teamName)) {
                        filterTeam = candidate;
                        break;
                    }
                }
                if (filterTeam == null) {
                    throw new ApiException(400, "bad_request", "Unknown team: " + teamName);
                }
            }
            List<Jval> all = new ArrayList<>();
            for (Unit unit : Groups.unit) {
                if (unit.dead) continue;
                if (filterTeam != null && unit.team != filterTeam) continue;
                all.add(unitJson(unit, true));
            }
            int from = Math.max(0, Math.min(offset, all.size()));
            int max = Math.max(1, Math.min(limit, 500));
            int to = Math.min(all.size(), from + max);
            Jval items = Jval.newArray();
            for (int i = from; i < to; i++) items.add(all.get(i));
            return Jval.newObject()
                    .put("total", all.size())
                    .put("offset", from)
                    .put("limit", max)
                    .put("count", to - from)
                    .put("truncated", to < all.size())
                    .put("units", items);
        });
    }

    public Jval unitJsonById(int id) throws ApiException {
        return call(() -> {
            Unit unit = findUnitById(id);
            if (unit == null || unit.dead) throw new ApiException(404, "unit_not_found", "Unit not found");
            return unitJson(unit, true);
        });
    }

    public Jval buildingsJson(String teamName, int limit, int offset) throws ApiException {
        return call(() -> {
            Team filterTeam = null;
            if (teamName != null && !teamName.isEmpty()) {
                for (Team candidate : Team.baseTeams) {
                    if (candidate.name.equalsIgnoreCase(teamName)) {
                        filterTeam = candidate;
                        break;
                    }
                }
                if (filterTeam == null) {
                    throw new ApiException(400, "bad_request", "Unknown team: " + teamName);
                }
            }
            List<Jval> all = new ArrayList<>();
            for (Building building : allBuildings()) {
                if (filterTeam != null && building.team != filterTeam) continue;
                all.add(buildingJson(building));
            }
            int from = Math.max(0, Math.min(offset, all.size()));
            int max = Math.max(1, Math.min(limit, 500));
            int to = Math.min(all.size(), from + max);
            Jval items = Jval.newArray();
            for (int i = from; i < to; i++) items.add(all.get(i));
            return Jval.newObject()
                    .put("total", all.size())
                    .put("offset", from)
                    .put("limit", max)
                    .put("count", to - from)
                    .put("truncated", to < all.size())
                    .put("buildings", items);
        });
    }

    public Jval buildingJsonById(int id) throws ApiException {
        return call(() -> {
            Building building = findBuildingById(id);
            if (building == null) throw new ApiException(404, "building_not_found", "Building not found");
            return buildingJson(building);
        });
    }

    // ------------------------------------------------------------------
    // Content catalog
    // ------------------------------------------------------------------

    public Jval contentList(String type, String query, int limit, int offset) throws ApiException {
        return call(() -> {
            String normalized = type == null ? "blocks" : type.toLowerCase();
            UnlockableContent[] list;
            switch (normalized) {
                case "blocks":
                case "block":
                    list = Vars.content.blocks().toArray(Block.class);
                    normalized = "blocks";
                    break;
                case "items":
                case "item":
                    list = Vars.content.items().toArray(Item.class);
                    normalized = "items";
                    break;
                case "liquids":
                case "liquid":
                    list = Vars.content.liquids().toArray(Liquid.class);
                    normalized = "liquids";
                    break;
                case "units":
                case "unit":
                    list = Vars.content.units().toArray(UnitType.class);
                    normalized = "units";
                    break;
                default:
                    throw new ApiException(400, "bad_request", "type must be blocks, items, liquids or units");
            }
            String needle = query == null ? "" : query.toLowerCase();
            List<UnlockableContent> matched = new ArrayList<>();
            for (UnlockableContent content : list) {
                if (content == null) continue;
                if (!needle.isEmpty()) {
                    String name = content.name == null ? "" : content.name.toLowerCase();
                    String localized = content.localizedName == null ? "" : content.localizedName.toLowerCase();
                    if (!name.contains(needle) && !localized.contains(needle)) continue;
                }
                matched.add(content);
            }
            int from = Math.max(0, Math.min(offset, matched.size()));
            int max = Math.max(1, Math.min(limit, 500));
            int to = Math.min(matched.size(), from + max);
            Jval items = Jval.newArray();
            for (int i = from; i < to; i++) items.add(contentJson(matched.get(i), false));
            return Jval.newObject()
                    .put("type", normalized)
                    .put("total", matched.size())
                    .put("offset", from)
                    .put("limit", max)
                    .put("count", to - from)
                    .put("truncated", to < matched.size())
                    .put("items", items);
        });
    }

    public Jval contentGet(String type, String name) throws ApiException {
        return call(() -> {
            UnlockableContent content = findContent(type, name);
            if (content == null) throw new ApiException(404, "content_not_found", "Content not found: " + name);
            return contentJson(content, true);
        });
    }

    private static UnlockableContent findContent(String type, String name) {
        if (type == null || name == null) return null;
        switch (type.toLowerCase()) {
            case "blocks":
            case "block":
                return Vars.content.block(name);
            case "items":
            case "item":
                return Vars.content.item(name);
            case "liquids":
            case "liquid":
                return Vars.content.liquid(name);
            case "units":
            case "unit":
                return Vars.content.unit(name);
            default:
                return null;
        }
    }

    private Jval contentJson(UnlockableContent content, boolean detail) {
        Jval out = Jval.newObject()
                .put("name", content.name)
                .put("localizedName", content.localizedName == null ? "" : content.localizedName);
        if (content instanceof Block) {
            Block block = (Block) content;
            out.put("kind", "block")
                    .put("size", block.size)
                    .put("health", block.health)
                    .put("itemCapacity", block.itemCapacity)
                    .put("liquidCapacity", round2(block.liquidCapacity))
                    .put("buildTime", round2(block.buildTime))
                    .put("category", block.category == null ? "" : block.category.name())
                    .put("hasItems", block.hasItems)
                    .put("hasLiquids", block.hasLiquids)
                    .put("hasPower", block.hasPower)
                    .put("consumesPower", block.consumesPower)
                    .put("outputsPower", block.outputsPower)
                    .put("configurable", block.configurable);
            if (detail) {
                Jval requirements = Jval.newArray();
                if (block.requirements != null) {
                    for (ItemStack stack : block.requirements) {
                        if (stack == null || stack.item == null) continue;
                        requirements.add(Jval.newObject()
                                .put("item", stack.item.name)
                                .put("amount", stack.amount));
                    }
                }
                out.put("requirements", requirements);
            }
        } else if (content instanceof Item) {
            Item item = (Item) content;
            out.put("kind", "item")
                    .put("color", colorHex(item.color))
                    .put("hardness", item.hardness)
                    .put("explosiveness", item.explosiveness)
                    .put("flammability", item.flammability)
                    .put("radioactivity", item.radioactivity);
        } else if (content instanceof Liquid) {
            Liquid liquid = (Liquid) content;
            out.put("kind", "liquid")
                    .put("color", colorHex(liquid.color))
                    .put("gas", liquid.gas)
                    .put("viscosity", liquid.viscosity)
                    .put("temperature", liquid.temperature)
                    .put("flammability", liquid.flammability)
                    .put("heatCapacity", liquid.heatCapacity);
        } else if (content instanceof UnitType) {
            UnitType unit = (UnitType) content;
            out.put("kind", "unit")
                    .put("health", round2(unit.health))
                    .put("speed", round2(unit.speed))
                    .put("flying", unit.flying)
                    .put("buildSpeed", round2(unit.buildSpeed))
                    .put("buildRange", round2(unit.buildRange / (float) Vars.tilesize))
                    .put("mineTier", unit.mineTier)
                    .put("mineSpeed", round2(unit.mineSpeed))
                    .put("itemCapacity", unit.itemCapacity)
                    .put("playerControllable", unit.playerControllable);
        }
        return out;
    }

    private static MemoryBlock.MemoryBuild findMemoryBuild(int id) throws ApiException {
        Building building = findBuildingById(id);
        if (!(building instanceof MemoryBlock.MemoryBuild)) {
            throw new ApiException(404, "memory_not_found", "Memory building not found: " + id);
        }
        return (MemoryBlock.MemoryBuild) building;
    }

    public Jval logicMemoriesJson() throws ApiException {
        return call(() -> {
            Jval memories = Jval.newArray();
            int total = 0;
            for (Building building : allBuildings()) {
                if (!(building instanceof MemoryBlock.MemoryBuild)) continue;
                total++;
                if (memories.asArray().size >= 500) continue;
                MemoryBlock block = building.block instanceof MemoryBlock ? (MemoryBlock) building.block : null;
                memories.add(Jval.newObject()
                        .put("id", building.id)
                        .put("block", building.block == null ? "" : building.block.name)
                        .put("team", building.team == null ? "" : building.team.name)
                        .put("x", building.tileX())
                        .put("y", building.tileY())
                        .put("capacity", block == null ? 0 : block.memoryCapacity));
            }
            return Jval.newObject()
                    .put("total", total)
                    .put("count", memories.asArray().size)
                    .put("truncated", total > memories.asArray().size)
                    .put("memories", memories);
        });
    }

    public Jval logicMemoryJson(int id) throws ApiException {
        return call(() -> {
            MemoryBlock.MemoryBuild memory = findMemoryBuild(id);
            int capacity = memory.block instanceof MemoryBlock ? ((MemoryBlock) memory.block).memoryCapacity : 0;
            double[] numbers = null;
            Object[] objects = null;
            try {
                Field numberField = MemoryBlock.MemoryBuild.class.getDeclaredField("numberMemory");
                numberField.setAccessible(true);
                numbers = (double[]) numberField.get(memory);
                Field objectField = MemoryBlock.MemoryBuild.class.getDeclaredField("objectMemory");
                objectField.setAccessible(true);
                objects = (Object[]) objectField.get(memory);
            } catch (Throwable error) {
                throw new ApiException(500, "memory_read_failed", "Failed to access memory arrays: " + error.getMessage());
            }
            Jval numberArray = Jval.newArray();
            Jval objectArray = Jval.newArray();
            for (int i = 0; i < capacity; i++) {
                double value = numbers != null && i < numbers.length ? numbers[i] : 0;
                if (Double.isNaN(value) || Double.isInfinite(value)) value = 0;
                numberArray.add(value);
                Object obj = objects != null && i < objects.length ? objects[i] : null;
                if (obj == null) objectArray.add(Jval.read("null"));
                else objectArray.add(String.valueOf(obj));
            }
            return Jval.newObject()
                    .put("id", id)
                    .put("block", memory.block == null ? "" : memory.block.name)
                    .put("team", memory.team == null ? "" : memory.team.name)
                    .put("x", memory.tileX())
                    .put("y", memory.tileY())
                    .put("capacity", capacity)
                    .put("numbers", numberArray)
                    .put("objects", objectArray);
        });
    }

    public Jval logicWriteMemory(int id, int index, double value) throws ApiException {
        return call(() -> {
            MemoryBlock.MemoryBuild memory = findMemoryBuild(id);
            int capacity = memory.block instanceof MemoryBlock ? ((MemoryBlock) memory.block).memoryCapacity : 0;
            if (index < 0 || index >= capacity) {
                throw new ApiException(400, "out_of_bounds", "Memory index " + index + " outside 0.." + (capacity - 1));
            }
            if (Double.isNaN(value) || Double.isInfinite(value)) {
                throw new ApiException(400, "bad_request", "Memory value must be a finite number");
            }
            try {
                Field numberField = MemoryBlock.MemoryBuild.class.getDeclaredField("numberMemory");
                numberField.setAccessible(true);
                double[] numbers = (double[]) numberField.get(memory);
                if (numbers == null || index >= numbers.length) {
                    throw new ApiException(422, "memory_not_writable", "Memory array is not available or too small");
                }
                numbers[index] = value;
                Field objectField = MemoryBlock.MemoryBuild.class.getDeclaredField("objectMemory");
                objectField.setAccessible(true);
                Object[] objects = (Object[]) objectField.get(memory);
                if (objects != null && index < objects.length) objects[index] = null;
            } catch (ApiException error) {
                throw error;
            } catch (Throwable error) {
                throw new ApiException(500, "memory_write_failed", "Failed to write memory: " + error.getMessage());
            }
            return Jval.newObject()
                    .put("id", id)
                    .put("index", index)
                    .put("value", value);
        });
    }

    // ------------------------------------------------------------------
    // Schematics, tech tree, waves, rules
    // ------------------------------------------------------------------

    private static Jval stacksJson(ItemStack[] stacks) {
        Jval arr = Jval.newArray();
        if (stacks != null) {
            for (ItemStack stack : stacks) {
                if (stack == null || stack.item == null) continue;
                arr.add(Jval.newObject().put("item", stack.item.name).put("amount", stack.amount));
            }
        }
        return arr;
    }

    private static Schematic parseSchematic(String base64) throws ApiException {
        if (base64 == null || base64.trim().isEmpty()) {
            throw new ApiException(400, "bad_request", "Missing schematic base64 string");
        }
        try {
            Schematic schematic = Schematics.readBase64(base64.trim());
            if (schematic == null) {
                throw new ApiException(422, "invalid_schematic", "Schematic data could not be decoded");
            }
            return schematic;
        } catch (ApiException error) {
            throw error;
        } catch (Throwable error) {
            throw new ApiException(422, "invalid_schematic",
                    "Failed to parse schematic: " + error.getClass().getSimpleName() + ": " + error.getMessage());
        }
    }

    private static String safeName(Schematic schematic) {
        try {
            String name = schematic.name();
            return name == null ? "" : name;
        } catch (Throwable ignored) {
            return "";
        }
    }

    private static String safeDescription(Schematic schematic) {
        try {
            String desc = schematic.description();
            return desc == null ? "" : desc;
        } catch (Throwable ignored) {
            return "";
        }
    }

    private static Jval schematicJson(Schematic schematic, boolean includeTiles) {
        Jval tags = Jval.newObject();
        if (schematic.tags != null) {
            for (String key : schematic.tags.keys()) {
                String value = schematic.tags.get(key);
                if (key != null) tags.put(key, value == null ? "" : value);
            }
        }
        Jval labels = Jval.newArray();
        if (schematic.labels != null) {
            for (String label : schematic.labels) {
                if (label != null) labels.add(label);
            }
        }
        Jval out = Jval.newObject()
                .put("name", safeName(schematic))
                .put("description", safeDescription(schematic))
                .put("width", schematic.width)
                .put("height", schematic.height)
                .put("tileCount", schematic.tiles == null ? 0 : schematic.tiles.size)
                .put("hasCore", schematic.hasCore())
                .put("powerProduction", round2(schematic.powerProduction()))
                .put("powerConsumption", round2(schematic.powerConsumption()))
                .put("requirements", requirementsJson(schematic.requirements()))
                .put("labels", labels)
                .put("tags", tags);
        if (includeTiles && schematic.tiles != null) {
            Jval tiles = Jval.newArray();
            for (Schematic.Stile tile : schematic.tiles) {
                if (tile == null || tile.block == null) continue;
                Jval item = Jval.newObject()
                        .put("block", tile.block.name)
                        .put("x", tile.x)
                        .put("y", tile.y)
                        .put("rotation", tile.rotation & 3);
                if (tile.config != null) item.put("config", String.valueOf(tile.config));
                tiles.add(item);
            }
            out.put("tiles", tiles);
        }
        return out;
    }

    private static Jval requirementsJson(ItemSeq seq) {
        Jval arr = Jval.newArray();
        if (seq != null) {
            for (ItemStack stack : seq.toArray()) {
                if (stack == null || stack.item == null) continue;
                arr.add(Jval.newObject().put("item", stack.item.name).put("amount", stack.amount));
            }
        }
        return arr;
    }

    public Jval schematicInfo(String base64, boolean includeTiles) throws ApiException {
        return call(() -> schematicJson(parseSchematic(base64), includeTiles));
    }

    public Jval schematicRotate(String base64, int rotation) throws ApiException {
        if (rotation < 0 || rotation > 3) {
            throw new ApiException(400, "bad_request", "rotation must be 0..3 quarter turns");
        }
        return call(() -> {
            Schematic original = parseSchematic(base64);
            Schematic rotated;
            try {
                rotated = Schematics.rotate(original, rotation);
            } catch (Throwable error) {
                throw new ApiException(500, "rotate_failed",
                        "Failed to rotate schematic: " + error.getClass().getSimpleName() + ": " + error.getMessage());
            }
            if (rotated == null) rotated = original;
            String encoded;
            try {
                Schematics writer = Vars.schematics != null ? Vars.schematics : new Schematics();
                encoded = writer.writeBase64(rotated);
            } catch (Throwable error) {
                throw new ApiException(500, "rotate_failed", "Failed to encode rotated schematic: " + error.getMessage());
            }
            return schematicJson(rotated, true)
                    .put("base64", encoded)
                    .put("rotation", rotation)
                    .put("sourceWidth", original.width)
                    .put("sourceHeight", original.height);
        });
    }

    public Jval schematicExport(int x, int y, int w, int h, String name, String description) throws ApiException {
        return call(() -> {
            int mapW = Vars.world.width();
            int mapH = Vars.world.height();
            if (w <= 0 || h <= 0 || w > 160 || h > 160) {
                throw new ApiException(400, "bad_request", "Schematic export area must be between 1x1 and 160x160");
            }
            if (x < 0 || y < 0 || x + w > mapW || y + h > mapH) {
                throw new ApiException(400, "out_of_bounds", "Area is outside the map bounds");
            }
            Seq<Schematic.Stile> stiles = new Seq<>();
            for (int ty = y; ty < y + h; ty++) {
                for (int tx = x; tx < x + w; tx++) {
                    Tile tile = Vars.world.tile(tx, ty);
                    if (tile == null || tile.build == null) continue;
                    Building building = tile.build;
                    if (building.block == null) continue;
                    if (building.tileX() != tx || building.tileY() != ty) continue;
                    Object config = null;
                    try {
                        config = building.config();
                    } catch (Throwable ignored) {
                    }
                    stiles.add(new Schematic.Stile(building.block, tx - x, ty - y, config,
                            (byte) (building.rotation & 3)));
                }
            }
            if (stiles.size == 0) {
                throw new ApiException(422, "no_buildings", "No buildings found inside the export area");
            }
            // Instant placement builds tiles in schematic order. Power nodes carry Point2[]
            // link configs, so emit lower schematicPriority blocks (power nodes = -10) last
            // to let their links resolve against already-placed targets.
            stiles.sort((a, b) -> Integer.compare(b.block.schematicPriority, a.block.schematicPriority));
            return encodeSchematic(stiles, w, h, name, description, true);
        });
    }

    public Jval schematicCreate(Jval request) throws ApiException {
        return call(() -> {
            int w = BuildLayout.integer(request, "w"), h = BuildLayout.integer(request, "h");
            if (w < 1 || h < 1 || w > 128 || h > 128) {
                throw new ApiException(400, "bad_request", "Expected schematic dimensions 1..128");
            }
            BuildLayout layout = new BuildLayout(request, w, h);
            // The schematic reader uses signed bytes for block dictionary indices.
            Set<Block> types = new HashSet<>();
            Seq<Schematic.Stile> stiles = new Seq<>();
            for (BuildPlan plan : layout.plans) {
                if (types.add(plan.block) && types.size() > 128) {
                    throw new ApiException(422, "too_many_types", "At most 128 distinct block types");
                }
                stiles.add(new Schematic.Stile(plan.block, plan.x, plan.y, plan.config, (byte) plan.rotation));
            }
            return encodeSchematic(stiles, w, h, request.getString("name", ""),
                    request.getString("description", ""), false);
        });
    }

    private Jval encodeSchematic(Seq<Schematic.Stile> stiles, int w, int h, String name,
                                 String description, boolean includeTiles) throws ApiException {
        StringMap tags = new StringMap();
        if (name != null && !name.isEmpty()) tags.put("name", name);
        if (description != null && !description.isEmpty()) tags.put("description", description);
        Schematic schematic = new Schematic(stiles, tags, w, h);
        String base64;
        try {
            Schematics writer = Vars.schematics != null ? Vars.schematics : new Schematics();
            base64 = writer.writeBase64(schematic);
        } catch (Throwable error) {
            throw new ApiException(500, "export_failed",
                    "Failed to encode schematic: " + error.getClass().getSimpleName() + ": " + error.getMessage());
        }
        return schematicJson(schematic, includeTiles).put("base64", base64);
    }

    private Jval createSchematicPlace(Jval request) throws Exception {
        requireGame();
        String base64 = string(request, "base64");
        int x = integer(request, "x");
        int y = integer(request, "y");
        int rotation = request.has("rotation") ? request.getInt("rotation", 0) : 0;
        rotation = ((rotation % 4) + 4) % 4;
        boolean instant = request.has("instant") && request.getBool("instant", false);
        Schematic schematic = parseSchematic(base64);
        if (rotation != 0) {
            Schematic rotated = Schematics.rotate(schematic, rotation);
            if (rotated != null) schematic = rotated;
        }
        if (x < 0 || y < 0 || x + schematic.width > Vars.world.width() || y + schematic.height > Vars.world.height()) {
            throw new ApiException(400, "out_of_bounds", "Schematic placement is outside the map bounds");
        }
        Team team = assistant != null && assistant.team != null ? assistant.team : Vars.state.rules.defaultTeam;
        // Mindustry's Schematics place/toPlans APIs take the schematic center tile;
        // our public API treats x,y as the top-left corner.
        int centerX = x + schematic.width / 2;
        int centerY = y + schematic.height / 2;
        if (instant) {
            requireDebug();
            try {
                Schematics.place(schematic, centerX, centerY, team);
            } catch (Throwable error) {
                throw new ApiException(422, "place_failed",
                        "Failed to place schematic: " + error.getClass().getSimpleName() + ": " + error.getMessage());
            }
            return finishDone("schematic_place", request, Jval.newObject()
                    .put("x", x).put("y", y)
                    .put("width", schematic.width).put("height", schematic.height)
                    .put("tileCount", schematic.tiles == null ? 0 : schematic.tiles.size)
                    .put("instant", true).put("built", true)
                    .put("name", safeName(schematic)));
        }
        requireAssistant();
        Seq<BuildPlan> plans;
        try {
            Schematics schematics = Vars.schematics != null ? Vars.schematics : new Schematics();
            plans = schematics.toPlans(schematic, centerX, centerY);
        } catch (Throwable error) {
            throw new ApiException(422, "invalid_schematic",
                    "Failed to convert schematic to build plans: " + error.getMessage());
        }
        if (plans == null || plans.size == 0) {
            throw new ApiException(422, "empty_schematic", "Schematic contains no placeable blocks");
        }
        for (BuildPlan plan : plans) {
            if (!inBounds(plan.x, plan.y)) {
                throw new ApiException(400, "out_of_bounds", "Schematic block is outside the map at " + plan.x + "," + plan.y);
            }
        }
        int timeout = Math.max(0, Math.min(14400, request.getInt("timeoutTicks", 2400)));
        return queuePlans("schematic_place", request, plans, timeout, Jval.newObject()
                .put("x", x).put("y", y)
                .put("width", schematic.width).put("height", schematic.height)
                .put("name", safeName(schematic)));
    }

    private Jval createBuildBatch(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        int timeout = BuildLayout.optional(request, "timeoutTicks", 2400);
        if (timeout < 0 || timeout > 14400) {
            throw new ApiException(400, "bad_request", "Expected timeoutTicks in 0..14400");
        }
        BuildLayout layout = new BuildLayout(request, Vars.world.width(), Vars.world.height());
        for (BuildPlan queued : assistant.plans()) layout.checkQueued(queued);
        Team team = assistant.team;
        ItemSeq cost = new ItemSeq();
        for (BuildPlan plan : layout.plans) {
            validateBuild(plan.block, plan.x, plan.y, plan.rotation);
            for (ItemStack stack : plan.block.requirements) {
                cost.add(stack.item, Math.round(stack.amount * Vars.state.rules.buildCostMultiplier));
            }
        }
        CoreBuild core = teamCore(team);
        if (!Vars.state.rules.infiniteResources && !team.rules().infiniteResources && cost.total > 0
                && (core == null || core.items == null || !core.items.has(cost))) {
            throw new ApiException(422, "insufficient_resources", "Not enough core resources for the entire batch");
        }
        return queuePlans("build_batch", request, layout.plans, timeout, Jval.newObject());
    }

    private Jval queuePlans(String kind, Jval request, Seq<BuildPlan> plans, int timeout, Jval data) {
        assistant.updateBuilding(true);
        for (BuildPlan plan : plans) assistant.addBuild(plan);
        Op op = newOp(kind, request);
        op.builder = assistant;
        op.buildPlans = plans;
        op.timeoutTick = timeout > 0 ? currentTick() + timeout : 0;
        op.data = data.put("tileCount", plans.size).put("queued", true).put("built", false);
        return op.toJson();
    }

    private void removePendingPlans(Op op) {
        if (op.builder == null || op.buildPlans == null) return;
        // A newer order at the same coordinate belongs to a different operation.
        for (BuildPlan plan : op.buildPlans) op.builder.plans().remove(plan, true);
    }

    private void updateBuildPlans(Op op, long tick) {
        boolean batch = "build_batch".equals(op.kind);
        int complete = 0;
        for (BuildPlan plan : op.buildPlans) {
            Tile tile = Vars.world.tile(plan.x, plan.y);
            if (tile != null && tile.build != null && tile.build.block == plan.block
                    && tile.build.team == op.builder.team && tile.build.tile == tile
                    && (!plan.block.rotate || tile.build.rotation == plan.rotation)) {
                complete++;
            } else if (op.builder != assistant || !pendingBuilds.contains(plan)) {
                removePendingPlans(op);
                finishOp(op, "failed", batch ? "build_dropped" : "schematic_dropped",
                        "Dropped build plan at " + plan.x + "," + plan.y, op.data);
                return;
            }
        }
        if (complete == op.buildPlans.size) {
            Jval result = Jval.newObject().put("tileCount", complete).put("built", true);
            if (!batch) result.put("x", op.data.getInt("x", 0)).put("y", op.data.getInt("y", 0));
            finishOp(op, "done", null, null, result);
        } else if (op.timeoutTick > 0 && tick >= op.timeoutTick) {
            removePendingPlans(op);
            finishOp(op, "failed", "timeout", "Construction did not finish in time", op.data);
        } else {
            emitProgress(op, (float) complete / op.buildPlans.size);
        }
    }

    public Jval techTreeJson(String query, int limit, int offset) throws ApiException {
        return call(() -> {
            String needle = query == null ? "" : query.toLowerCase();
            List<TechTree.TechNode> matched = new ArrayList<>();
            if (TechTree.all != null) {
                for (TechTree.TechNode node : TechTree.all) {
                    if (node == null || node.content == null) continue;
                    if (!needle.isEmpty()) {
                        String name = node.content.name == null ? "" : node.content.name.toLowerCase();
                        String nodeName = node.name == null ? "" : node.name.toLowerCase();
                        String localized = node.content.localizedName == null ? "" : node.content.localizedName.toLowerCase();
                        if (!name.contains(needle) && !nodeName.contains(needle) && !localized.contains(needle)) continue;
                    }
                    matched.add(node);
                }
            }
            int from = Math.max(0, Math.min(offset, matched.size()));
            int max = Math.max(1, Math.min(limit <= 0 ? 100 : limit, 500));
            int to = Math.min(matched.size(), from + max);
            Jval nodes = Jval.newArray();
            for (int i = from; i < to; i++) {
                TechTree.TechNode node = matched.get(i);
                UnlockableContent content = node.content;
                Jval item = Jval.newObject()
                        .put("content", content.name)
                        .put("localizedName", content.localizedName == null ? "" : content.localizedName)
                        .put("kind", content.getContentType() == null ? "" : content.getContentType().name())
                        .put("name", node.name == null ? "" : node.name)
                        .put("depth", node.depth)
                        .put("requiresUnlock", node.requiresUnlock)
                        .put("alwaysUnlocked", content.alwaysUnlocked)
                        .put("unlocked", content.unlockedNowHost())
                        .put("researched", isExplicitlyResearched(content))
                        .put("requirements", stacksJson(node.requirements));
                if (node.planet != null) item.put("planet", node.planet.name);
                if (node.parent != null && node.parent.content != null) {
                    item.put("parent", node.parent.content.name);
                }
                Jval children = Jval.newArray();
                if (node.children != null) {
                    for (TechTree.TechNode child : node.children) {
                        if (child != null && child.content != null) children.add(child.content.name);
                    }
                }
                item.put("children", children);
                Jval objectives = Jval.newArray();
                if (node.objectives != null) {
                    for (Objectives.Objective objective : node.objectives) {
                        if (objective == null) continue;
                        objectives.add(objectiveJson(objective));
                    }
                }
                item.put("objectives", objectives);
                nodes.add(item);
            }
            return Jval.newObject()
                    .put("total", matched.size())
                    .put("offset", from)
                    .put("limit", max)
                    .put("count", to - from)
                    .put("truncated", to < matched.size())
                    .put("nodes", nodes);
        });
    }

    private static Jval objectiveJson(Objectives.Objective objective) {
        Jval out = Jval.newObject()
                .put("type", objective.getClass().getSimpleName());
        if (objective instanceof Objectives.Research || objective instanceof Objectives.Produce) {
            UnlockableContent content = null;
            if (objective instanceof Objectives.Research) content = ((Objectives.Research) objective).content;
            else if (objective instanceof Objectives.Produce) content = ((Objectives.Produce) objective).content;
            if (content != null) {
                out.put("content", content.name)
                        .put("localizedName", content.localizedName == null ? "" : content.localizedName);
            }
        } else if (objective instanceof Objectives.OnSector || objective instanceof Objectives.SectorComplete) {
            mindustry.type.SectorPreset preset = objective instanceof Objectives.OnSector
                    ? ((Objectives.OnSector) objective).preset
                    : ((Objectives.SectorComplete) objective).preset;
            if (preset != null) out.put("preset", preset.name);
        } else if (objective instanceof Objectives.OnPlanet) {
            mindustry.type.Planet planet = ((Objectives.OnPlanet) objective).planet;
            if (planet != null) out.put("planet", planet.name);
        }
        try {
            String display = objective.display();
            if (display != null && !display.contains("???")) out.put("display", display);
        } catch (Throwable ignored) {
        }
        return out;
    }

    private static Jval spawnGroupJson(SpawnGroup group) {
        Jval out = Jval.newObject()
                .put("type", group.type == null ? "" : group.type.name)
                .put("begin", group.begin)
                .put("end", group.end)
                .put("spacing", group.spacing)
                .put("max", group.max)
                .put("unitAmount", group.unitAmount)
                .put("unitScaling", group.unitScaling)
                .put("spawn", group.spawn)
                .put("shields", group.shields)
                .put("shieldScaling", group.shieldScaling);
        if (group.team != null) out.put("team", group.team.name);
        if (group.effect != null) out.put("effect", group.effect.name);
        if (group.items != null && group.items.item != null) {
            out.put("items", Jval.newObject().put("item", group.items.item.name).put("amount", group.items.amount));
        }
        if (group.payloads != null && group.payloads.size > 0) {
            Jval payloads = Jval.newArray();
            for (UnitType payload : group.payloads) {
                if (payload != null) payloads.add(payload.name);
            }
            out.put("payloads", payloads);
        }
        return out;
    }

    public Jval wavesJson() throws ApiException {
        return call(() -> {
            Jval spawns = Jval.newArray();
            if (Vars.state.rules.spawns != null) {
                for (SpawnGroup group : Vars.state.rules.spawns) {
                    if (group != null) spawns.add(spawnGroupJson(group));
                }
            }
            Jval out = Jval.newObject()
                    .put("wave", Vars.state.wave)
                    .put("waveTime", round2(Vars.state.wavetime))
                    .put("waveTimer", Vars.state.rules.waveTimer)
                    .put("waves", Vars.state.rules.waves)
                    .put("waveSpacing", Vars.state.rules.waveSpacing)
                    .put("initialWaveSpacing", Vars.state.rules.initialWaveSpacing)
                    .put("winWave", Vars.state.rules.winWave)
                    .put("attackMode", Vars.state.rules.attackMode)
                    .put("waveTeam", Vars.state.rules.waveTeam == null ? "" : Vars.state.rules.waveTeam.name)
                    .put("mode", Vars.state.rules.mode() == null ? "" : Vars.state.rules.mode().name())
                    .put("spawns", spawns);
            return out;
        });
    }

    private Jval rulesSnapshot() {
        mindustry.game.Rules rules = Vars.state.rules;
        return Jval.newObject()
                .put("infiniteResources", rules.infiniteResources)
                .put("waveTimer", rules.waveTimer)
                .put("waves", rules.waves)
                .put("waveSending", rules.waveSending)
                .put("airUseSpawns", rules.airUseSpawns)
                .put("wavesSpawnAtCores", rules.wavesSpawnAtCores)
                .put("attackMode", rules.attackMode)
                .put("randomWaveAI", rules.randomWaveAI)
                .put("unitCapVariable", rules.unitCapVariable)
                .put("hideSpawns", rules.hideSpawns)
                .put("waveSpacing", round2(rules.waveSpacing))
                .put("initialWaveSpacing", round2(rules.initialWaveSpacing))
                .put("winWave", rules.winWave)
                .put("unitCap", rules.unitCap)
                .put("disableUnitCap", rules.disableUnitCap)
                .put("buildCostMultiplier", round2(rules.buildCostMultiplier))
                .put("unitBuildSpeedMultiplier", round2(rules.unitBuildSpeedMultiplier))
                .put("unitMineSpeedMultiplier", round2(rules.unitMineSpeedMultiplier))
                .put("possessionAllowed", rules.possessionAllowed)
                .put("logicUnitControl", rules.logicUnitControl)
                .put("mode", rules.mode() == null ? "" : rules.mode().name())
                .put("defaultTeam", rules.defaultTeam == null ? "" : rules.defaultTeam.name)
                .put("waveTeam", rules.waveTeam == null ? "" : rules.waveTeam.name)
                .put("paused", Vars.state.isPaused());
    }

    public Jval rulesJson() throws ApiException {
        return call(() -> rulesSnapshot());
    }

    // ------------------------------------------------------------------
    // Logic / mlog
    // ------------------------------------------------------------------

    private static List<Building> allBuildings() {
        List<Building> result = new ArrayList<>();
        try {
            if (Vars.state != null && Vars.state.teams != null && Team.all != null) {
                for (Team team : Team.all) {
                    if (team == null) continue;
                    Teams.TeamData data = Vars.state.teams.getOrNull(team);
                    if (data == null || data.buildings == null) continue;
                    for (Building building : data.buildings) {
                        if (building != null) result.add(building);
                    }
                }
            }
        } catch (Throwable ignored) {
        }
        if (result.isEmpty()) {
            for (Building building : Groups.build) {
                if (building != null) result.add(building);
            }
        }
        return result;
    }

    private static Building findBuildingById(int id) {
        for (Building building : allBuildings()) {
            if (building != null && building.id == id) return building;
        }
        return null;
    }

    private static Unit findUnitById(int id) {
        for (Unit unit : Groups.unit) {
            if (unit != null && unit.id == id) return unit;
        }
        return null;
    }

    private static LogicBlock.LogicBuild findLogicBuild(int id) throws ApiException {
        Building building = findBuildingById(id);
        if (!(building instanceof LogicBlock.LogicBuild)) {
            throw new ApiException(404, "processor_not_found", "Logic processor not found: " + id);
        }
        return (LogicBlock.LogicBuild) building;
    }

    private Jval processorJson(LogicBlock.LogicBuild build) {
        Jval out = Jval.newObject()
                .put("id", build.id)
                .put("block", build.block == null ? "" : build.block.name)
                .put("team", build.team == null ? "" : build.team.name)
                .put("x", build.tileX())
                .put("y", build.tileY())
                .put("codeLength", build.code == null ? 0 : build.code.length())
                .put("tag", build.tag == null ? "" : build.tag);
        int instructions = 0;
        if (build.executor != null && build.executor.instructions != null) {
            instructions = build.executor.instructions.length;
        }
        out.put("instructions", instructions);
        int links = build.links == null ? 0 : build.links.size;
        out.put("links", links);
        return out;
    }

    private static Jval linkJson(LogicBlock.LogicBuild build, int index, LogicBlock.LogicLink link) {
        Jval item = Jval.newObject()
                .put("index", index)
                .put("name", link.name == null ? "" : link.name)
                .put("x", link.x)
                .put("y", link.y)
                .put("valid", link.valid);
        try {
            Building target = Vars.world.build(link.x, link.y);
            if (target != null) {
                item.put("targetId", target.id)
                        .put("targetBlock", target.block == null ? "" : target.block.name)
                        .put("targetTeam", target.team == null ? "" : target.team.name)
                        .put("targetType", target instanceof LogicBlock.LogicBuild ? "processor"
                                : target.block != null && target.block.hasItems ? "item"
                                : target.block != null && target.block.hasLiquids ? "liquid" : "building");
            }
        } catch (Throwable ignored) {
        }
        return item;
    }

    private static Jval linksArrayJson(LogicBlock.LogicBuild build) {
        Jval arr = Jval.newArray();
        if (build.links != null) {
            int idx = 0;
            for (LogicBlock.LogicLink link : build.links) {
                if (link == null) continue;
                arr.add(linkJson(build, idx++, link));
            }
        }
        return arr;
    }

    private static Jval linkMapJson(LogicBlock.LogicBuild build) {
        Jval map = Jval.newObject();
        try {
            if (build.linkMap != null) {
                for (arc.struct.ObjectIntMap.Entry<String> entry : build.linkMap) {
                    if (entry != null && entry.key != null) map.put(entry.key, entry.value);
                }
            } else if (build.links != null) {
                int idx = 0;
                for (LogicBlock.LogicLink link : build.links) {
                    if (link == null) continue;
                    if (link.name != null) map.put(link.name, idx);
                    idx++;
                }
            }
        } catch (Throwable ignored) {
        }
        return map;
    }

    private static Jval linksResultJson(LogicBlock.LogicBuild build) {
        return Jval.newObject()
                .put("id", build.id)
                .put("block", build.block == null ? "" : build.block.name)
                .put("team", build.team == null ? "" : build.team.name)
                .put("x", build.tileX())
                .put("y", build.tileY())
                .put("rangeTiles", round2(build.range() / (float) Vars.tilesize))
                .put("links", linksArrayJson(build))
                .put("linkList", linksArrayJson(build))
                .put("linkMap", linkMapJson(build));
    }

    public Jval logicLinksJson(int id) throws ApiException {
        return call(() -> linksResultJson(findLogicBuild(id)));
    }

    public Jval logicSetLinks(int id, Jval linksValue) throws ApiException {
        return call(() -> {
            LogicBlock.LogicBuild build = findLogicBuild(id);
            if (linksValue == null || !linksValue.isArray()) {
                throw new ApiException(400, "bad_request", "links must be an array");
            }
            if (linksValue.asArray().size > 128) {
                throw new ApiException(400, "bad_request", "Too many links (max 128)");
            }
            List<LogicBlock.LogicLink> next = new ArrayList<>();
            Set<String> names = new HashSet<>();
            for (Jval item : linksValue.asArray()) {
                if (item == null || !item.isObject()) {
                    throw new ApiException(400, "bad_request", "Each link must be an object with x,y");
                }
                int x = item.getInt("x", -1);
                int y = item.getInt("y", -1);
                if (!inBounds(x, y)) {
                    throw new ApiException(400, "out_of_bounds", "Link target (" + x + "," + y + ") is outside the map");
                }
                Building target = Vars.world.build(x, y);
                if (target == null) {
                    throw new ApiException(404, "link_target_not_found", "No building at link target " + x + "," + y);
                }
                if (target == build) {
                    throw new ApiException(422, "link_self", "Processor cannot link to itself");
                }
                float distance = (float) Math.hypot(target.x() - build.x(), target.y() - build.y());
                if (distance > build.range() + 0.5f) {
                    throw new ApiException(422, "out_of_range",
                            "Link target (" + x + "," + y + ") is outside processor range");
                }
                String name = item.has("name") && !item.isNull() ? item.getString("name", "") : "";
                if (name.isEmpty()) {
                    String base = LogicBlock.getLinkName(target.block);
                    int n = 1;
                    do {
                        name = base + n;
                        n++;
                    } while (names.contains(name));
                } else {
                    if (names.contains(name)) {
                        throw new ApiException(400, "duplicate_link_name", "Duplicate link name: " + name);
                    }
                }
                names.add(name);
                next.add(new LogicBlock.LogicLink(x, y, name, true));
            }
            build.links.clear();
            for (LogicBlock.LogicLink link : next) build.links.add(link);
            arc.struct.ObjectIntMap<String> map = new arc.struct.ObjectIntMap<>();
            for (int i = 0; i < build.links.size; i++) {
                LogicBlock.LogicLink link = build.links.get(i);
                if (link != null && link.name != null) map.put(link.name, i);
            }
            build.linkMap = map;
            build.updateLinks();
            return linksResultJson(build);
        });
    }

    public Jval logicProcessorsJson() throws ApiException {
        return call(() -> {
            Jval processors = Jval.newArray();
            int total = 0;
            for (Building building : allBuildings()) {
                if (!(building instanceof LogicBlock.LogicBuild)) continue;
                total++;
                if (processors.asArray().size >= 500) continue;
                processors.add(processorJson((LogicBlock.LogicBuild) building));
            }
            return Jval.newObject()
                    .put("total", total)
                    .put("count", processors.asArray().size)
                    .put("truncated", total > processors.asArray().size)
                    .put("processors", processors);
        });
    }

    public Jval logicProcessorJson(int id) throws ApiException {
        return call(() -> {
            LogicBlock.LogicBuild build = findLogicBuild(id);
            Jval out = processorJson(build);
            out.put("code", build.code == null ? "" : build.code);
            Jval linkArray = linksArrayJson(build);
            out.put("linkList", linkArray);
            out.put("linkMap", linkMapJson(build));
            Jval variables = Jval.newArray();
            if (build.executor != null && build.executor.vars != null) {
                int limit = Math.min(build.executor.vars.length, 128);
                for (int i = 0; i < limit; i++) {
                    LVar var = build.executor.vars[i];
                    if (var == null) continue;
                    Jval value = Jval.newObject()
                            .put("name", var.name == null ? "" : var.name)
                            .put("constant", var.constant)
                            .put("isObj", var.isobj);
                    if (var.isobj) {
                        value.put("value", var.objval == null ? "" : String.valueOf(var.objval));
                    } else if (!Double.isNaN(var.numval) && !Double.isInfinite(var.numval)) {
                        value.put("value", var.numval);
                    }
                    variables.add(value);
                }
            }
            out.put("variables", variables);
            return out;
        });
    }

    private static LAssembler compileMlog(String code, boolean privileged) throws ApiException {
        try {
            Seq<LStatement> statements = LAssembler.read(code, privileged);
            for (LStatement statement : statements) {
                if (statement == null) continue;
                if ("InvalidStatement".equals(statement.getClass().getSimpleName())) {
                    throw new ApiException(422, "compile_error",
                            "Invalid mlog statement (unrecognized or malformed line; use 'wait 0' for a no-op)");
                }
            }
            return LAssembler.assemble(code, privileged);
        } catch (ApiException error) {
            throw error;
        } catch (Throwable error) {
            throw new ApiException(422, "compile_error",
                    "mlog compile failed: " + error.getClass().getSimpleName() + ": " + String.valueOf(error.getMessage()));
        }
    }

    public Jval logicSetCode(int id, String code) throws ApiException {
        return call(() -> {
            LogicBlock.LogicBuild build = findLogicBuild(id);
            compileMlog(code, false);
            try {
                build.updateCode(code);
            } catch (Throwable error) {
                throw new ApiException(422, "compile_error", "Failed to update processor code: " + String.valueOf(error.getMessage()));
            }
            int instructions = 0;
            if (build.executor != null && build.executor.instructions != null) {
                instructions = build.executor.instructions.length;
            }
            return Jval.newObject()
                    .put("ok", true)
                    .put("id", id)
                    .put("code", code)
                    .put("codeLength", code.length())
                    .put("instructions", instructions);
        });
    }

    public Jval logicValidateJson(String code, boolean privileged) throws ApiException {
        return call(() -> {
            try {
                LAssembler assembler = compileMlog(code, privileged);
                int instructions = assembler.instructions == null ? 0 : assembler.instructions.length;
                return Jval.newObject()
                        .put("valid", true)
                        .put("instructions", instructions)
                        .put("privileged", privileged);
            } catch (ApiException error) {
                return Jval.newObject()
                        .put("valid", false)
                        .put("privileged", privileged)
                        .put("code", error.code)
                        .put("error", error.getMessage());
            }
        });
    }

    // ------------------------------------------------------------------
    // Desktop framebuffer capture
    // ------------------------------------------------------------------

    private static byte[] encodeJpeg(Pixmap pixmap) throws IOException {
        int w = pixmap.width;
        int h = pixmap.height;
        byte[] raw = new byte[w * h * 4];
        ByteBuffer buffer = pixmap.getPixels();
        buffer.position(0);
        buffer.get(raw);
        BufferedImage image = new BufferedImage(w, h, BufferedImage.TYPE_INT_RGB);
        int[] rgb = new int[w * h];
        for (int i = 0; i < w * h; i++) {
            int r = raw[i * 4] & 0xff;
            int g = raw[i * 4 + 1] & 0xff;
            int b = raw[i * 4 + 2] & 0xff;
            rgb[i] = (r << 16) | (g << 8) | b;
        }
        image.setRGB(0, 0, w, h, rgb, 0, w);
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        if (!ImageIO.write(image, "jpg", out)) {
            throw new IOException("No JPEG encoder available");
        }
        return out.toByteArray();
    }

    /**
     * Captures the desktop framebuffer via libGDX ScreenUtils/Pixmap.
     * Headless servers return 501 unsupported; desktop capture requires a live
     * GL context and is therefore only attempted on the desktop mod path.
     */
    public Jval frameJson(String format, int width, int height) throws ApiException {
        if (Vars.headless || arc.Core.graphics == null) {
            throw new ApiException(501, "unsupported",
                    "view.get_frame requires the desktop Mindustry mod with a GL framebuffer; this bridge is headless");
        }
        String fmt = format == null || format.isEmpty() ? "png" : format.toLowerCase();
        if (!fmt.equals("png") && !fmt.equals("jpeg") && !fmt.equals("jpg") && !fmt.equals("rgba") && !fmt.equals("raw")) {
            throw new ApiException(400, "bad_request", "format must be png, jpeg or rgba");
        }
        final String finalFormat = fmt;
        return call(() -> {
            try {
                int fw = arc.Core.graphics.getWidth();
                int fh = arc.Core.graphics.getHeight();
                if (fw <= 0 || fh <= 0) {
                    throw new ApiException(503, "frame_unavailable", "Framebuffer size is unavailable");
                }
                int rw = width > 0 ? width : fw;
                int rh = height > 0 ? height : fh;
                rw = Math.max(1, Math.min(4096, rw));
                rh = Math.max(1, Math.min(4096, rh));
                if ((long) rw * (long) rh > 16_000_000L) {
                    throw new ApiException(400, "bad_request", "Requested frame resolution is too large");
                }
                Pixmap captured = ScreenUtils.getFrameBufferPixmap(0, 0, fw, fh);
                Pixmap scaled = null;
                try {
                    Pixmap source = captured;
                    if (rw != fw || rh != fh) {
                        scaled = new Pixmap(rw, rh);
                        scaled.draw(captured, 0, 0, fw, fh, 0, 0, rw, rh);
                        source = scaled;
                    }
                    Pixmap flipped = source.flipY();
                    byte[] bytes;
                    String mime;
                    if (finalFormat.equals("rgba") || finalFormat.equals("raw")) {
                        bytes = new byte[rw * rh * 4];
                        ByteBuffer buffer = flipped.getPixels();
                        buffer.position(0);
                        buffer.get(bytes);
                        mime = "application/octet-stream";
                    } else if (finalFormat.equals("png")) {
                        bytes = PixmapIO.writePngBytes(flipped);
                        mime = "image/png";
                    } else {
                        bytes = encodeJpeg(flipped);
                        mime = "image/jpeg";
                    }
                    String encoded = Base64.getEncoder().encodeToString(bytes);
                    return Jval.newObject()
                            .put("format", finalFormat)
                            .put("mimeType", mime)
                            .put("encoding", "base64")
                            .put("data", encoded)
                            .put("bytes", bytes.length)
                            .put("width", rw)
                            .put("height", rh)
                            .put("sourceWidth", fw)
                            .put("sourceHeight", fh)
                            .put("desktop", true)
                            .put("headless", false);
                } finally {
                    captured.dispose();
                    if (scaled != null) scaled.dispose();
                }
            } catch (ApiException error) {
                throw error;
            } catch (Throwable error) {
                throw new ApiException(503, "frame_capture_failed",
                        "Desktop framebuffer capture failed: " + error.getMessage());
            }
        });
    }

    public Jval configSchemaJson(int buildingId, int x, int y, String blockName) throws ApiException {
        return call(() -> {
            Building building = null;
            Block block = null;
            Object current = null;
            if (buildingId >= 0) {
                building = findBuildingById(buildingId);
                if (building == null) throw new ApiException(404, "building_not_found", "Building not found: " + buildingId);
            } else if (x >= 0 && y >= 0) {
                if (!inBounds(x, y)) throw new ApiException(400, "out_of_bounds", "Tile is outside the map");
                Tile tile = Vars.world.tile(x, y);
                building = tile == null ? null : tile.build;
                if (building == null) throw new ApiException(404, "building_not_found", "No building at " + x + "," + y);
            }
            if (building != null) {
                block = building.block;
                try { current = building.config(); } catch (Throwable ignored) {}
            } else if (blockName != null && !blockName.isEmpty()) {
                block = Vars.content.block(blockName);
                if (block == null) throw new ApiException(404, "block_not_found", "Unknown block: " + blockName);
            } else {
                throw new ApiException(400, "bad_request", "Provide buildingId, x/y or block");
            }
            if (block == null || !block.configurable) {
                throw new ApiException(422, "not_configurable",
                        "Block is not configurable: " + (block == null ? "unknown" : block.name));
            }
            Jval accepted = Jval.newArray();
            Jval options = Jval.newObject();
            boolean acceptsItem = block.configurations != null && block.configurations.containsKey(Item.class);
            boolean acceptsLiquid = block.configurations != null && block.configurations.containsKey(Liquid.class);
            boolean acceptsBlock = block.configurations != null && block.configurations.containsKey(Block.class);
            boolean acceptsUnit = block.configurations != null && block.configurations.containsKey(UnitType.class);
            boolean acceptsInteger = block.configurations != null && block.configurations.containsKey(Integer.class);
            boolean acceptsBoolean = block.configurations != null && block.configurations.containsKey(Boolean.class);
            boolean acceptsString = block.configurations != null && block.configurations.containsKey(String.class);
            if (acceptsItem) {
                accepted.add("item");
                Jval arr = Jval.newArray();
                for (Item item : Vars.content.items()) if (item != null) arr.add(item.name);
                options.put("items", arr);
            }
            if (acceptsLiquid) {
                accepted.add("liquid");
                Jval arr = Jval.newArray();
                for (Liquid liquid : Vars.content.liquids()) if (liquid != null) arr.add(liquid.name);
                options.put("liquids", arr);
            }
            if (acceptsBlock) {
                accepted.add("block");
                Jval arr = Jval.newArray();
                for (Block b : Vars.content.blocks()) if (b != null) arr.add(b.name);
                options.put("blocks", arr);
            }
            if (acceptsUnit) {
                accepted.add("unit");
                Jval arr = Jval.newArray();
                for (UnitType u : Vars.content.units()) if (u != null) arr.add(u.name);
                options.put("units", arr);
            }
            if (acceptsInteger) accepted.add("integer");
            if (acceptsBoolean) {
                accepted.add("boolean");
                options.put("booleans", Jval.newArray().add(true).add(false));
            }
            if (acceptsString) accepted.add("string");
            Jval out = Jval.newObject()
                    .put("block", block.name)
                    .put("localizedName", block.localizedName == null ? "" : block.localizedName)
                    .put("configurable", true)
                    .put("acceptedTypes", accepted)
                    .put("options", options)
                    .put("hint", "Pass one of these values (item/liquid/block/unit name, number, boolean or string) as config to action.configure");
            if (building != null) {
                out.put("buildingId", building.id)
                        .put("x", building.tileX())
                        .put("y", building.tileY())
                        .put("team", building.team == null ? "" : building.team.name);
                if (current != null) out.put("currentConfig", String.valueOf(current));
            }
            return out;
        });
    }

    // ------------------------------------------------------------------
    // Actions / operations
    // ------------------------------------------------------------------

    private static final class Op {
        final String id;
        final String kind;
        volatile String status = "running";
        volatile float progress = 0f;
        volatile String errorCode;
        volatile String errorMessage;
        volatile Jval data;
        volatile Jval args;
        final long createdAt = System.currentTimeMillis();
        volatile long updatedAt = createdAt;
        final long createdTick = currentTick();
        volatile long timeoutTick = 0;
        volatile float lastEmittedProgress = 0f;

        // move
        volatile float targetX;
        volatile float targetY;
        volatile float tolerance;
        volatile float startDistance;
        // build / deconstruct
        volatile Block buildBlock;
        volatile int buildX;
        volatile int buildY;
        volatile Jval targets;
        Seq<BuildPlan> buildPlans;
        Unit builder;
        // mine
        volatile Tile mineTile;
        volatile Item mineItem;
        volatile int mineStartAmount;
        volatile int mineTargetAmount;
        // attack / follow
        volatile String attackTargetKind;
        volatile Unit targetUnit;
        volatile Building targetBuilding;
        volatile float attackX;
        volatile float attackY;
        volatile long attackStartedTick;
        // repair
        volatile Building repairBuilding;
        volatile float repairStartHealth;
        volatile boolean repairArrived;
        // area repair
        volatile int repairAreaIndex = -1;
        // payload pickup/drop
        volatile String payloadKind;
        volatile Unit payloadUnitTarget;
        volatile Building payloadBuildingTarget;
        volatile float payloadDropX;
        volatile float payloadDropY;
        volatile int payloadTileX;
        volatile int payloadTileY;
        volatile int payloadRotation;
        volatile boolean payloadArrived;

        Op(String id, String kind) {
            this.id = id;
            this.kind = kind;
        }

        Jval toJson() {
            Jval out = Jval.newObject()
                    .put("opId", id)
                    .put("kind", kind)
                    .put("status", status)
                    .put("progress", round2(progress))
                    .put("createdAt", createdAt)
                    .put("updatedAt", updatedAt)
                    .put("createdTick", createdTick);
            if (errorCode != null) out.put("code", errorCode);
            if (errorMessage != null) out.put("message", errorMessage);
            if (data != null) out.put("data", data);
            return out;
        }
    }

    private static long currentTick() {
        try {
            return (long) Vars.state.tick;
        } catch (Throwable ignored) {
            return -1;
        }
    }

    private List<Op> snapshotOps() {
        synchronized (ops) {
            return new ArrayList<>(ops.values());
        }
    }

    private static boolean isActive(Op op) {
        return "running".equals(op.status) || "queued".equals(op.status);
    }

    public Jval actionsList() {
        Jval array = Jval.newArray();
        for (Op op : snapshotOps()) array.add(op.toJson());
        return Jval.newObject().put("count", array.asArray().size).put("actions", array);
    }

    public Jval actionGet(String id) throws ApiException {
        Op op = ops.get(id);
        if (op == null) throw new ApiException(404, "op_not_found", "Operation not found: " + id);
        return op.toJson();
    }

    public Jval actionCancel(String id) throws ApiException {
        return call(() -> {
            Op op = ops.get(id);
            if (op == null) throw new ApiException(404, "op_not_found", "Operation not found: " + id);
            if (!isActive(op)) throw new ApiException(409, "op_not_running", "Operation is not running");
            stopOpWork(op);
            finishOp(op, "cancelled", "cancelled", "Cancelled by client", op.data);
            return op.toJson();
        });
    }

    public Jval actionCreate(Jval request) throws ApiException {
        return call(() -> createActionOnGameThread(request));
    }

    private Jval createActionOnGameThread(Jval request) throws Exception {
        if (request == null || !request.isObject()) {
            throw new ApiException(400, "bad_request", "Request body must be a JSON object");
        }
        String kind = request.getString("kind", "");
        if (kind.isEmpty()) throw new ApiException(400, "bad_request", "Missing action kind");
        switch (kind) {
            case "pause":
                requireGame();
                Vars.state.set(GameState.State.paused);
                return finishImmediate("pause", "paused", Jval.newObject().put("paused", true));
            case "resume":
                requireGame();
                Vars.state.set(GameState.State.playing);
                return finishImmediate("resume", "resumed", Jval.newObject().put("paused", false));
            case "start_wave":
                requireGame();
                int nextWave = Vars.state.wave;
                Vars.logic.runWave();
                return finishImmediate("start_wave", "started", Jval.newObject().put("wave", nextWave));
            case "move_to":
                return createMove(request);
            case "stop":
                return createStop();
            case "build":
                return createBuild(request);
            case "build_batch":
                return createBuildBatch(request);
            case "deconstruct":
                return createDeconstruct(request);
            case "mine":
                return createMine(request);
            case "attack":
                return createAttack(request);
            case "follow":
                return createFollow(request);
            case "configure":
                return createConfigure(request);
            case "withdraw":
                return createWithdraw(request);
            case "deposit":
                return createDeposit(request);
            case "command_units":
                return createCommandUnits(request);
            case "set_stance":
                return createSetStance(request);
            case "respawn":
                return createRespawn(request);
            case "give":
                return createGive(request);
            case "spawn_unit":
                return createSpawnUnit(request);
            case "repair":
                return createRepair(request);
            case "research":
                return createResearch(request);
            case "set_factory_plan":
                return createSetFactoryPlan(request);
            case "clear_factory_queue":
                return createClearFactoryQueue(request);
            case "pickup_payload":
                return createPickupPayload(request);
            case "drop_payload":
                return createDropPayload(request);
            case "deconstruct_area":
                return createDeconstructArea(request);
            case "repair_area":
                return createRepairArea(request);
            case "possess":
                return createPossess(request);
            case "release":
                return createRelease(request);
            case "damage_building":
                return createDebugDamageBuilding(request);
            case "set_health":
                return createDebugSetHealth(request);
            case "set_rules":
                return createSetRules(request);
            case "schematic_place":
                return createSchematicPlace(request);
            default:
                throw new ApiException(400, "unknown_action", "Unknown action kind: " + kind);
        }
    }

    public static boolean debugEnabled() {
        String value = System.getenv("MINDUCTOR_ENABLE_DEBUG");
        return value != null && (value.equals("1") || value.equalsIgnoreCase("true"));
    }

    private static void requireDebug() throws ApiException {
        if (!debugEnabled()) {
            throw new ApiException(403, "debug_disabled",
                    "Debug actions are disabled; set MINDUCTOR_ENABLE_DEBUG=1 when starting the server");
        }
    }

    private void requireGame() throws ApiException {
        if (!Vars.state.isGame()) throw new ApiException(409, "no_game", "No game is currently running");
    }

    private void requireAssistant() throws ApiException {
        ensureAssistant();
        if (assistant == null || assistant.dead || !assistant.isValid()) {
            throw new ApiException(409, "no_assistant", "Assistant is not available (is a game with a core running?)");
        }
    }

    private static float number(Jval request, String field) throws ApiException {
        Jval value = request.get(field);
        if (value == null || !value.isNumber()) {
            throw new ApiException(400, "bad_request", "Missing numeric field: " + field);
        }
        return value.asFloat();
    }

    private static int integer(Jval request, String field) throws ApiException {
        Jval value = request.get(field);
        if (value == null || !value.isNumber()) {
            throw new ApiException(400, "bad_request", "Missing numeric field: " + field);
        }
        return value.asInt();
    }

    private static String string(Jval request, String field) throws ApiException {
        Jval value = request.get(field);
        if (value == null || value.isNull()) {
            throw new ApiException(400, "bad_request", "Missing field: " + field);
        }
        return value.asString();
    }

    private Op newOp(String kind, Jval request) {
        String id = "op-" + opSeq.incrementAndGet();
        Op op = new Op(id, kind);
        op.args = request;
        synchronized (ops) {
            ops.put(id, op);
            while (ops.size() > MAX_OPS) {
                String oldest = ops.keySet().iterator().next();
                ops.remove(oldest);
            }
        }
        addEvent("op.created", Jval.newObject()
                .put("opId", id)
                .put("kind", kind)
                .put("args", request == null ? Jval.newObject() : request));
        return op;
    }

    private Jval finishImmediate(String kind, String eventType, Jval data) {
        Jval request = Jval.newObject().put("kind", kind);
        Op op = newOp(kind, request);
        op.data = data;
        finishOp(op, "done", null, null, data);
        return op.toJson();
    }

    private Jval createMove(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        float x = number(request, "x");
        float y = number(request, "y");
        if (x < 0 || y < 0 || x > Vars.world.width() || y > Vars.world.height()) {
            throw new ApiException(400, "out_of_bounds", "Target is outside the map");
        }
        float tolerance = request.has("tolerance") ? request.getFloat("tolerance", 0.75f) : 0.75f;
        if (tolerance <= 0f) tolerance = 0.75f;
        int timeoutTicks = request.has("timeoutTicks")
                ? Math.max(0, Math.min(7200, request.getInt("timeoutTicks", 600))) : 600;
        cancelOps(new String[]{"move_to", "attack", "follow", "repair", "repair_area", "pickup_payload", "drop_payload"}, "superseded", "Superseded by a newer move_to");
        controller.setTarget(x * Vars.tilesize, y * Vars.tilesize);
        Op op = newOp("move_to", request);
        op.targetX = x;
        op.targetY = y;
        op.tolerance = tolerance;
        op.startDistance = (float) Math.hypot(assistant.x - x * Vars.tilesize, assistant.y - y * Vars.tilesize);
        op.timeoutTick = timeoutTicks > 0 ? currentTick() + timeoutTicks : 0;
        op.data = Jval.newObject().put("x", x).put("y", y).put("tolerance", tolerance);
        return op.toJson();
    }

    private Jval createStop() throws ApiException {
        requireGame();
        if (controller != null) controller.stop();
        if (assistant != null) {
            assistant.mineTile(null);
            assistant.mineTimer(0f);
        }
        cancelOps(new String[]{"move_to", "follow", "attack", "mine", "repair", "repair_area", "pickup_payload", "drop_payload"}, "stopped", "Cancelled by stop");
        return finishImmediate("stop", "stopped", Jval.newObject());
    }

    private void cancelOps(String[] kinds, String code, String message) {
        outer:
        for (Op other : snapshotOps()) {
            if (!isActive(other)) continue;
            for (String kind : kinds) {
                if (kind.equals(other.kind)) {
                    stopOpWork(other);
                    finishOp(other, "cancelled", code, message, other.data);
                    continue outer;
                }
            }
        }
    }

    private Jval finishDone(String kind, Jval request, Jval data) {
        Op op = newOp(kind, request == null ? Jval.newObject() : request);
        op.data = data;
        finishOp(op, "done", null, null, data);
        return op.toJson();
    }

    private Building resolveBuilding(Jval request, boolean defaultCore) throws ApiException {
        if (request.has("buildingId")) {
            int id = request.getInt("buildingId", -1);
            Building building = findBuildingById(id);
            if (building == null) throw new ApiException(404, "building_not_found", "Building not found: " + id);
            return building;
        }
        if (request.has("x") && request.has("y")) {
            int x = request.getInt("x", -1);
            int y = request.getInt("y", -1);
            if (!inBounds(x, y)) throw new ApiException(400, "out_of_bounds", "Tile is outside the map");
            Tile target = Vars.world.tile(x, y);
            if (target == null || target.build == null) {
                throw new ApiException(404, "building_not_found", "No building at " + x + "," + y);
            }
            return target.build;
        }
        if (defaultCore) {
            Team team = assistant != null && assistant.team != null ? assistant.team : Vars.state.rules.defaultTeam;
            Building core = teamCore(team);
            if (core == null) throw new ApiException(409, "no_core", "No team core available");
            return core;
        }
        throw new ApiException(400, "bad_request", "Provide buildingId or x,y");
    }

    private List<Unit> selectTeamUnits(Jval request) throws ApiException {
        Team team = assistant != null && assistant.team != null ? assistant.team : Vars.state.rules.defaultTeam;
        if (team == null) team = Team.sharded;
        if (request.has("team")) {
            String requested = request.getString("team", "");
            Team found = null;
            for (Team candidate : Team.baseTeams) {
                if (candidate.name.equalsIgnoreCase(requested)) {
                    found = candidate;
                    break;
                }
            }
            if (found == null) throw new ApiException(400, "bad_request", "Unknown team: " + requested);
            team = found;
        }
        List<Unit> result = new ArrayList<>();
        if (request.has("unitIds") && request.get("unitIds") != null && request.get("unitIds").isArray()) {
            for (Jval value : request.get("unitIds").asArray()) {
                int id = value.asInt();
                Unit unit = findUnitById(id);
                if (unit == null || unit.dead) {
                    throw new ApiException(404, "unit_not_found", "Unit not found: " + id);
                }
                if (unit == assistant) continue;
                if (unit.team != team) {
                    throw new ApiException(422, "wrong_team", "Unit " + unit.id + " is not on team " + team.name);
                }
                result.add(unit);
            }
        } else {
            for (Unit unit : Groups.unit) {
                if (unit.dead || unit == assistant) continue;
                if (unit.team != team) continue;
                if (unit.isPlayer()) continue;
                result.add(unit);
            }
        }
        return result;
    }

    private static CommandAI ensureCommandAI(Unit unit) {
        if (unit.controller() instanceof CommandAI) return (CommandAI) unit.controller();
        CommandAI ai = new CommandAI();
        ai.unit(unit);
        unit.controller(ai);
        return ai;
    }

    private static UnitCommand commandByName(String raw) throws ApiException {
        String name = raw == null ? "" : raw.toLowerCase().replace("_", "").replace("-", "");
        switch (name) {
            case "move": return UnitCommand.moveCommand;
            case "repair": return UnitCommand.repairCommand;
            case "rebuild": return UnitCommand.rebuildCommand;
            case "mine": return UnitCommand.mineCommand;
            case "assist": return UnitCommand.assistCommand;
            case "stop": return null;
            default: throw new ApiException(400, "bad_request", "Unknown command: " + raw);
        }
    }

    private static UnitStance stanceByName(String raw) throws ApiException {
        String name = raw == null ? "" : raw.toLowerCase().replace("_", "").replace("-", "");
        switch (name) {
            case "holdposition": return UnitStance.holdPosition;
            case "stop": return UnitStance.stop;
            case "holdfire": return UnitStance.holdFire;
            case "pursuetarget": return UnitStance.pursueTarget;
            case "patrol": return UnitStance.patrol;
            case "ram": return UnitStance.ram;
            case "boost": return UnitStance.boost;
            case "mineauto": return UnitStance.mineAuto;
            default: throw new ApiException(400, "bad_request", "Unknown stance: " + raw);
        }
    }

    private Jval createAttack(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        cancelOps(new String[]{"move_to", "attack", "follow", "repair", "repair_area", "pickup_payload", "drop_payload"}, "superseded", "Superseded by a new attack");
        Op op = newOp("attack", request);
        int timeoutTicks = request.has("timeoutTicks")
                ? Math.max(0, Math.min(7200, request.getInt("timeoutTicks", 1200))) : 1200;
        op.timeoutTick = timeoutTicks > 0 ? currentTick() + timeoutTicks : 0;
        op.attackStartedTick = currentTick();
        if (request.has("unitId")) {
            int id = request.getInt("unitId", -1);
            Unit target = findUnitById(id);
            if (target == null || target.dead) throw new ApiException(404, "unit_not_found", "Unit not found: " + id);
            if (target == assistant) throw new ApiException(422, "bad_target", "Cannot attack the assistant itself");
            if (target.team == assistant.team) throw new ApiException(422, "wrong_team", "Refusing to attack a friendly unit");
            controller.attackUnit(target);
            op.attackTargetKind = "unit";
            op.targetUnit = target;
            op.data = Jval.newObject().put("target", "unit").put("unitId", target.id)
                    .put("x", round2(tile(target.x))).put("y", round2(tile(target.y)));
        } else if (request.has("buildingId")) {
            int id = request.getInt("buildingId", -1);
            Building target = findBuildingById(id);
            if (target == null || target.health <= 0f) {
                throw new ApiException(404, "building_not_found", "Building not found: " + id);
            }
            if (target.team == assistant.team) {
                throw new ApiException(422, "wrong_team", "Refusing to attack a friendly building");
            }
            controller.attackBuilding(target);
            op.attackTargetKind = "building";
            op.targetBuilding = target;
            op.data = Jval.newObject().put("target", "building").put("buildingId", target.id)
                    .put("x", target.tileX()).put("y", target.tileY())
                    .put("block", target.block == null ? "" : target.block.name);
        } else {
            float x = number(request, "x");
            float y = number(request, "y");
            if (x < 0 || y < 0 || x > Vars.world.width() || y > Vars.world.height()) {
                throw new ApiException(400, "out_of_bounds", "Target is outside the map");
            }
            controller.attackPosition(x * Vars.tilesize, y * Vars.tilesize);
            op.attackTargetKind = "position";
            op.attackX = x;
            op.attackY = y;
            op.data = Jval.newObject().put("target", "position").put("x", x).put("y", y);
        }
        return op.toJson();
    }

    private Jval createFollow(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        int id = integer(request, "unitId");
        Unit target = findUnitById(id);
        if (target == null || target.dead) throw new ApiException(404, "unit_not_found", "Unit not found: " + id);
        if (target == assistant) throw new ApiException(422, "bad_target", "Cannot follow the assistant itself");
        float distance = request.has("distance") ? request.getFloat("distance", 3f) : 3f;
        distance = Math.max(0.5f, Math.min(40f, distance));
        cancelOps(new String[]{"move_to", "attack", "follow", "repair", "repair_area", "pickup_payload", "drop_payload"}, "superseded", "Superseded by a new follow");
        controller.follow(target, distance * Vars.tilesize);
        Op op = newOp("follow", request);
        op.targetUnit = target;
        int timeoutTicks = request.has("timeoutTicks")
                ? Math.max(0, Math.min(7200, request.getInt("timeoutTicks", 0))) : 0;
        op.timeoutTick = timeoutTicks > 0 ? currentTick() + timeoutTicks : 0;
        op.data = Jval.newObject().put("unitId", target.id).put("distance", distance);
        return op.toJson();
    }

    private Object resolveConfigValue(Jval value) {
        return resolveConfig(value);
    }

    private Jval createConfigure(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        Building building = resolveBuilding(request, false);
        if (building.team != assistant.team) {
            throw new ApiException(422, "wrong_team", "Cannot configure another team's building");
        }
        if (building.block == null || !building.block.configurable) {
            throw new ApiException(422, "not_configurable", "Building is not configurable");
        }
        float distance = (float) Math.hypot(building.x() - assistant.x, building.y() - assistant.y);
        if (distance > assistant.type.buildRange + Vars.tilesize * 2f) {
            throw new ApiException(422, "out_of_range", "Building is outside interaction range");
        }
        Jval config = request.get("config");
        if (config == null || config.isNull()) throw new ApiException(400, "bad_request", "Missing field: config");
        Object value = resolveConfigValue(config);
        try {
            building.configured(assistant, value);
        } catch (Throwable error) {
            throw new ApiException(422, "config_failed", "Failed to configure building: " + error.getMessage());
        }
        Jval data = Jval.newObject()
                .put("buildingId", building.id)
                .put("block", building.block.name)
                .put("config", String.valueOf(building.config()));
        return finishDone("configure", request, data);
    }

    private Jval createWithdraw(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        String itemName = string(request, "item");
        Item item = Vars.content.item(itemName);
        if (item == null) throw new ApiException(404, "item_not_found", "Unknown item: " + itemName);
        int amount = request.has("amount") ? request.getInt("amount", 1) : 1;
        if (amount <= 0) throw new ApiException(400, "bad_request", "amount must be positive");
        Building source = resolveBuilding(request, true);
        if (source.team != assistant.team) {
            throw new ApiException(422, "wrong_team", "Cannot withdraw from another team's building");
        }
        if (source.items == null) throw new ApiException(422, "no_items", "Building has no item storage");
        int available = source.items.get(item);
        if (available < amount) {
            throw new ApiException(422, "insufficient_items", "Building has only " + available + " " + itemName);
        }
        int current = 0;
        if (assistant.stack != null && assistant.stack.amount > 0) {
            if (assistant.stack.item != item) {
                throw new ApiException(409, "holding_other_item",
                        "Assistant is holding " + (assistant.stack.item == null ? "?" : assistant.stack.item.name));
            }
            current = assistant.stack.amount;
        }
        int capacity = Math.max(0, assistant.type.itemCapacity);
        if (current + amount > capacity) {
            throw new ApiException(422, "insufficient_capacity",
                    "Assistant capacity is " + capacity + ", currently holding " + current);
        }
        source.items.remove(item, amount);
        assistant.stack = new ItemStack(item, current + amount);
        Jval data = Jval.newObject()
                .put("item", item.name)
                .put("amount", amount)
                .put("buildingId", source.id)
                .put("assistantAmount", current + amount);
        return finishDone("withdraw", request, data);
    }

    private Jval createDeposit(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        if (assistant.stack == null || assistant.stack.item == null || assistant.stack.amount <= 0) {
            throw new ApiException(422, "empty_hand", "Assistant is not carrying any items");
        }
        Item item = assistant.stack.item;
        int carried = assistant.stack.amount;
        int amount = request.has("amount") ? request.getInt("amount", carried) : carried;
        if (amount <= 0) throw new ApiException(400, "bad_request", "amount must be positive");
        if (amount > carried) {
            throw new ApiException(422, "insufficient_items", "Assistant only carries " + carried + " " + item.name);
        }
        Building target = resolveBuilding(request, true);
        if (target.team != assistant.team) {
            throw new ApiException(422, "wrong_team", "Cannot deposit into another team's building");
        }
        if (target.items == null) throw new ApiException(422, "not_accepting_items", "Building does not accept items");
        int capacity = target instanceof CoreBuild
                ? ((CoreBuild) target).storageCapacity
                : (target.block == null ? 0 : target.block.itemCapacity);
        if (capacity <= 0) throw new ApiException(422, "not_accepting_items", "Building does not accept items");
        int total = target.items.total();
        if (total + amount > capacity) {
            throw new ApiException(422, "insufficient_capacity",
                    "Building capacity is " + capacity + ", currently storing " + total);
        }
        target.items.add(item, amount);
        int remaining = carried - amount;
        assistant.stack = new ItemStack(item, remaining);
        Jval data = Jval.newObject()
                .put("item", item.name)
                .put("amount", amount)
                .put("buildingId", target.id)
                .put("assistantAmount", remaining);
        return finishDone("deposit", request, data);
    }

    private Jval createCommandUnits(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        String commandName = string(request, "command");
        UnitCommand command = commandByName(commandName);
        List<Unit> units = selectTeamUnits(request);
        if (units.isEmpty()) throw new ApiException(404, "no_units", "No commandable units found");
        boolean hasPosition = request.has("x") && request.has("y");
        float x = hasPosition ? request.getFloat("x", 0f) : 0f;
        float y = hasPosition ? request.getFloat("y", 0f) : 0f;
        if (hasPosition && (x < 0 || y < 0 || x > Vars.world.width() || y > Vars.world.height())) {
            throw new ApiException(400, "out_of_bounds", "Target is outside the map");
        }
        Jval ids = Jval.newArray();
        for (Unit unit : units) {
            CommandAI ai = ensureCommandAI(unit);
            ai.clearCommands();
            if (command != null) {
                ai.command(command);
                if (hasPosition) ai.commandPosition(new Vec2(x * Vars.tilesize, y * Vars.tilesize));
            } else {
                unit.moveAt(new Vec2());
                if (unit.vel() != null) unit.vel().setZero();
            }
            ids.add(unit.id);
        }
        Jval data = Jval.newObject()
                .put("command", commandName)
                .put("count", units.size())
                .put("unitIds", ids);
        if (hasPosition) data.put("x", x).put("y", y);
        return finishDone("command_units", request, data);
    }

    private Jval createSetStance(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        UnitStance stance = stanceByName(string(request, "stance"));
        List<Unit> units = selectTeamUnits(request);
        if (units.isEmpty()) throw new ApiException(404, "no_units", "No commandable units found");
        Jval ids = Jval.newArray();
        for (Unit unit : units) {
            CommandAI ai = ensureCommandAI(unit);
            ai.setStance(stance);
            ids.add(unit.id);
        }
        Jval data = Jval.newObject()
                .put("stance", stance.name)
                .put("count", units.size())
                .put("unitIds", ids);
        return finishDone("set_stance", request, data);
    }

    private Jval createRespawn(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        Team team = assistant.team;
        CoreBuild core;
        if (request.has("coreId")) {
            int coreId = request.getInt("coreId", -1);
            core = null;
            for (CoreBuild candidate : team.cores()) {
                if (candidate.id == coreId) {
                    core = candidate;
                    break;
                }
            }
            if (core == null) throw new ApiException(404, "core_not_found", "Core not found: " + coreId);
        } else {
            core = team.core();
        }
        if (core == null) throw new ApiException(409, "no_core", "No core available for respawn");
        if (core.block instanceof CoreBlock && !((CoreBlock) core.block).allowSpawn) {
            throw new ApiException(422, "spawn_not_allowed", "Core does not allow respawning");
        }
        if (possessing) {
            restorePossessedTargetController();
            possessing = false;
            assistant = homeAssistant;
            controller = homeController;
            homeAssistant = null;
            homeController = null;
            possessedUnit = null;
            possessedOriginalController = null;
        }
        Unit old = assistant;
        if (controller != null) controller.stop();
        assistant = null;
        controller = null;
        if (old != null && old.isValid()) old.remove();
        cancelOps(new String[]{"move_to", "follow", "attack", "mine", "repair", "build_batch", "schematic_place"}, "assistant_respawned",
                "Assistant respawned");
        Unit next = spawnAssistantAt(core);
        if (next == null) throw new ApiException(500, "respawn_failed", "Failed to spawn assistant");
        Jval data = Jval.newObject()
                .put("id", next.id)
                .put("type", next.type == null ? "" : next.type.name)
                .put("x", round2(tile(next.x)))
                .put("y", round2(tile(next.y)))
                .put("coreId", core.id);
        return finishDone("respawn", request, data);
    }

    private Jval createGive(Jval request) throws ApiException {
        requireGame();
        requireDebug();
        String itemName = string(request, "item");
        Item item = Vars.content.item(itemName);
        if (item == null) throw new ApiException(404, "item_not_found", "Unknown item: " + itemName);
        int amount = request.has("amount") ? request.getInt("amount", 1) : 1;
        if (amount <= 0 || amount > 1000000) {
            throw new ApiException(400, "bad_request", "amount must be between 1 and 1000000");
        }
        Team team = assistant != null && assistant.team != null ? assistant.team : Vars.state.rules.defaultTeam;
        CoreBuild core = teamCore(team);
        if (core == null) throw new ApiException(409, "no_core", "No team core available");
        core.items.add(item, amount);
        Jval data = Jval.newObject()
                .put("item", item.name)
                .put("amount", amount)
                .put("total", core.items.get(item))
                .put("buildingId", core.id);
        return finishDone("give", request, data);
    }

    private Jval createSpawnUnit(Jval request) throws ApiException {
        requireGame();
        requireDebug();
        String typeName = request.has("type") ? request.getString("type", "dagger") : "dagger";
        UnitType type = Vars.content.unit(typeName);
        if (type == null) throw new ApiException(404, "unit_type_not_found", "Unknown unit type: " + typeName);
        String teamName = request.has("team") ? request.getString("team", "crux") : "crux";
        Team team = null;
        for (Team candidate : Team.baseTeams) {
            if (candidate.name.equalsIgnoreCase(teamName)) {
                team = candidate;
                break;
            }
        }
        if (team == null) throw new ApiException(400, "bad_request", "Unknown team: " + teamName);
        int count = request.has("count") ? Math.max(1, Math.min(20, request.getInt("count", 1))) : 1;
        float centerX;
        float centerY;
        Team ownTeam = assistant != null && assistant.team != null ? assistant.team : Vars.state.rules.defaultTeam;
        CoreBuild core = teamCore(ownTeam);
        if (request.has("x") && request.has("y")) {
            centerX = request.getFloat("x", 0f) * Vars.tilesize;
            centerY = request.getFloat("y", 0f) * Vars.tilesize;
        } else if (assistant != null) {
            centerX = assistant.x + 6f * Vars.tilesize;
            centerY = assistant.y;
        } else if (core != null) {
            centerX = core.x + 6f * Vars.tilesize;
            centerY = core.y;
        } else {
            throw new ApiException(409, "no_position", "No assistant or core to spawn near; specify x,y");
        }
        Jval ids = Jval.newArray();
        boolean oldIgnoreCap = team.ignoreUnitCap;
        team.ignoreUnitCap = true;
        try {
            for (int i = 0; i < count; i++) {
                Unit unit = type.create(team);
                unit.x = centerX + (i % 5) * Vars.tilesize * 1.5f;
                unit.y = centerY + (i / 5) * Vars.tilesize * 1.5f;
                unit.health = type.health;
                unit.maxHealth = type.health;
                unit.spawnedByCore(false);
                AIController ai = new AIController();
                ai.unit(unit);
                unit.controller(ai);
                unit.add();
                ids.add(unit.id);
            }
        } finally {
            team.ignoreUnitCap = oldIgnoreCap;
        }
        Jval data = Jval.newObject()
                .put("type", type.name)
                .put("team", team.name)
                .put("count", count)
                .put("unitIds", ids)
                .put("x", round2(tile(centerX)))
                .put("y", round2(tile(centerY)));
        return finishDone("spawn_unit", request, data);
    }

    private static boolean isExplicitlyResearched(UnlockableContent content) {
        if (content == null) return false;
        try {
            if (content.alwaysUnlocked) return true;
            if (content.unlocked()) return true;
        } catch (Throwable ignored) {
        }
        try {
            return Vars.state.rules.researched != null && Vars.state.rules.researched.contains(content);
        } catch (Throwable ignored) {
            return false;
        }
    }

    private static UnlockableContent findAnyContent(String name) {
        if (name == null || name.isEmpty()) return null;
        UnlockableContent content = Vars.content.block(name);
        if (content != null) return content;
        content = Vars.content.item(name);
        if (content != null) return content;
        content = Vars.content.liquid(name);
        if (content != null) return content;
        return Vars.content.unit(name);
    }

    private void restorePossessedTargetController() {
        Unit target = possessedUnit;
        mindustry.entities.units.UnitController original = possessedOriginalController;
        if (target != null && !target.dead && target.isValid()) {
            try {
                target.mineTile(null);
                if (original != null) {
                    original.unit(target);
                    target.controller(original);
                } else {
                    target.resetController();
                }
            } catch (Throwable ignored) {
            }
        }
        possessedUnit = null;
        possessedOriginalController = null;
    }

    private boolean restoreHomeAssistant() {
        Unit home = homeAssistant;
        AssistantController saved = homeController;
        homeAssistant = null;
        homeController = null;
        if (home != null && !home.dead && home.isValid()) {
            AssistantController hc = saved != null ? saved : new AssistantController(home);
            hc.unit(home);
            hc.stop();
            home.controller(hc);
            assistant = home;
            controller = hc;
            return true;
        }
        return false;
    }

    private Jval createPossess(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        if (!Vars.state.rules.possessionAllowed) {
            throw new ApiException(422, "possession_disabled",
                    "Unit possession is disabled by the current game rules (possessionAllowed=false)");
        }
        if (possessing) {
            throw new ApiException(409, "already_possessing",
                    "Assistant is already possessing a unit; release it first");
        }
        int id = integer(request, "unitId");
        Unit target = findUnitById(id);
        if (target == null || target.dead || !target.isValid()) {
            throw new ApiException(404, "unit_not_found", "Unit not found: " + id);
        }
        if (target == assistant) {
            throw new ApiException(422, "cannot_possess_self", "Assistant cannot possess itself");
        }
        if (target.team != assistant.team) {
            throw new ApiException(422, "wrong_team", "Cannot possess another team's unit");
        }
        if (target.isPlayer()) {
            throw new ApiException(422, "already_player_controlled",
                    "Target unit is already controlled by a player");
        }
        if (target.type == null || !target.type.playerControllable) {
            throw new ApiException(422, "not_controllable",
                    "Unit type is not playerControllable: "
                            + (target.type == null ? "unknown" : target.type.name));
        }
        cancelOps(new String[]{"move_to", "attack", "follow", "mine", "build", "deconstruct",
                "repair", "schematic_place", "build_batch"}, "possessed", "Assistant possessed another unit");
        if (controller != null) controller.stop();
        if (assistant != null) {
            assistant.mineTile(null);
            assistant.mineTimer(0f);
        }
        Unit oldAssistant = assistant;
        AssistantController oldController = controller;
        mindustry.entities.units.UnitController previous = target.controller();
        AssistantController nextController = new AssistantController(target);
        nextController.stop();
        target.controller(nextController);
        homeAssistant = oldAssistant;
        homeController = oldController;
        possessedUnit = target;
        possessedOriginalController = previous;
        possessing = true;
        assistant = target;
        controller = nextController;
        Jval data = Jval.newObject()
                .put("unitId", target.id)
                .put("type", target.type.name)
                .put("team", target.team == null ? "" : target.team.name)
                .put("x", round2(tile(target.x)))
                .put("y", round2(tile(target.y)))
                .put("health", round2(target.health))
                .put("maxHealth", round2(target.maxHealth))
                .put("previousController", previous == null ? "" : previous.getClass().getSimpleName())
                .put("homeAssistantId", oldAssistant == null ? -1 : oldAssistant.id);
        addEvent("assistant.possess", Jval.newObject()
                .put("unitId", target.id)
                .put("type", target.type.name)
                .put("homeAssistantId", oldAssistant == null ? -1 : oldAssistant.id));
        return finishDone("possess", request, data);
    }

    private Jval createRelease(Jval request) throws ApiException {
        requireGame();
        if (!possessing) {
            throw new ApiException(409, "not_possessing", "Assistant is not currently possessing a unit");
        }
        cancelOps(new String[]{"move_to", "attack", "follow", "mine", "build", "deconstruct",
                "repair", "schematic_place", "build_batch"}, "released", "Possessed unit was released");
        Unit target = assistant;
        if (controller != null) controller.stop();
        int targetId = target == null ? -1 : target.id;
        String targetType = target == null || target.type == null ? "" : target.type.name;
        String restoredController = "";
        String previousController = possessedOriginalController == null
                ? "" : possessedOriginalController.getClass().getSimpleName();
        restorePossessedTargetController();
        if (target != null && !target.dead && target.isValid() && target.controller() != null) {
            restoredController = target.controller().getClass().getSimpleName();
        }
        possessing = false;
        assistant = null;
        controller = null;
        boolean restoredHome = restoreHomeAssistant();
        if (!restoredHome) {
            Team team = target != null && target.team != null ? target.team : Vars.state.rules.defaultTeam;
            if (team == null) team = Team.sharded;
            CoreBuild core = team.core();
            if (core == null) throw new ApiException(409, "no_core", "No core available to respawn assistant");
            Unit next = spawnAssistantAt(core);
            if (next == null) throw new ApiException(500, "release_failed", "Failed to respawn assistant");
        }
        if (assistant == null || controller == null) {
            throw new ApiException(500, "release_failed", "No assistant body available after release");
        }
        controller.stop();
        Jval data = Jval.newObject()
                .put("unitId", targetId)
                .put("type", targetType)
                .put("previousController", previousController)
                .put("restoredController", restoredController)
                .put("restoredHome", restoredHome)
                .put("assistantId", assistant.id)
                .put("assistantType", assistant.type == null ? "" : assistant.type.name)
                .put("assistantX", round2(tile(assistant.x)))
                .put("assistantY", round2(tile(assistant.y)))
                .put("team", assistant.team == null ? "" : assistant.team.name);
        addEvent("assistant.release", Jval.newObject()
                .put("unitId", targetId)
                .put("assistantId", assistant.id)
                .put("restoredHome", restoredHome));
        return finishDone("release", request, data);
    }

    private Jval createRepair(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        Building target = resolveBuilding(request, false);
        if (target == null || target.dead || !target.isValid() || target.health <= 0f) {
            throw new ApiException(404, "building_not_found", "Building not found or destroyed");
        }
        if (target.team != assistant.team) {
            throw new ApiException(422, "wrong_team", "Cannot repair another team's building");
        }
        if (!assistant.canBuild()) {
            throw new ApiException(422, "cannot_build", "Assistant unit cannot build/repair");
        }
        if (target.health >= target.maxHealth - 0.001f) {
            Jval data = Jval.newObject()
                    .put("buildingId", target.id)
                    .put("block", target.block == null ? "" : target.block.name)
                    .put("x", target.tileX())
                    .put("y", target.tileY())
                    .put("health", round2(target.health))
                    .put("maxHealth", round2(target.maxHealth))
                    .put("alreadyFull", true);
            return finishDone("repair", request, data);
        }
        cancelOps(new String[]{"repair", "repair_area", "move_to", "attack", "follow", "pickup_payload", "drop_payload"}, "superseded",
                "Superseded by a new repair");
        if (controller != null) controller.stop();
        controller.setTarget(target.x(), target.y());
        Op op = newOp("repair", request);
        op.repairBuilding = target;
        op.repairStartHealth = target.health;
        op.repairArrived = false;
        int timeoutTicks = request.has("timeoutTicks")
                ? Math.max(0, Math.min(7200, request.getInt("timeoutTicks", 1200))) : 1200;
        op.timeoutTick = timeoutTicks > 0 ? currentTick() + timeoutTicks : 0;
        op.data = Jval.newObject()
                .put("buildingId", target.id)
                .put("block", target.block == null ? "" : target.block.name)
                .put("x", target.tileX())
                .put("y", target.tileY())
                .put("startHealth", round2(target.health))
                .put("maxHealth", round2(target.maxHealth));
        return op.toJson();
    }

    private void updateRepair(Op op, long tick) {
        if (assistant == null || assistant.dead || !assistant.isValid()) {
            finishOp(op, "failed", "assistant_lost", "Assistant is no longer available", op.data);
            return;
        }
        Building target = op.repairBuilding;
        if (target == null || target.dead || !target.isValid() || target.health <= 0f) {
            if (controller != null) controller.stop();
            finishOp(op, "failed", "target_gone", "Repair target is no longer available", op.data);
            return;
        }
        if (target.health >= target.maxHealth - 0.001f) {
            if (controller != null) controller.stop();
            finishOp(op, "done", null, null, Jval.newObject()
                    .put("buildingId", target.id)
                    .put("block", target.block == null ? "" : target.block.name)
                    .put("x", target.tileX())
                    .put("y", target.tileY())
                    .put("startHealth", round2(op.repairStartHealth))
                    .put("health", round2(target.health))
                    .put("maxHealth", round2(target.maxHealth))
                    .put("healed", round2(target.health - op.repairStartHealth))
                    .put("repaired", true));
            return;
        }
        if (op.timeoutTick > 0 && tick >= op.timeoutTick) {
            if (controller != null) controller.stop();
            finishOp(op, "failed", "timeout", "Repair did not finish in time", Jval.newObject()
                    .put("buildingId", target.id)
                    .put("x", target.tileX())
                    .put("y", target.tileY())
                    .put("health", round2(target.health))
                    .put("maxHealth", round2(target.maxHealth)));
            return;
        }
        float distance = (float) Math.hypot(target.x() - assistant.x, target.y() - assistant.y);
        float range = Math.max(Vars.tilesize * 2f, assistant.type.buildRange * 0.85f);
        if (!op.repairArrived) {
            if (distance <= range) {
                if (controller != null) controller.stop();
                op.repairArrived = true;
            } else {
                if (controller != null) controller.setTarget(target.x(), target.y());
            }
        }
        if (distance <= range + Vars.tilesize) {
            float rate = 120f * Math.max(0.1f, assistant.type.buildSpeed)
                    * Math.max(0.1f, assistant.buildSpeedMultiplier)
                    * Vars.state.rules.buildSpeed(assistant.team);
            target.heal(rate * Time.delta);
            float progress = (target.health - op.repairStartHealth)
                    / Math.max(1f, target.maxHealth - op.repairStartHealth);
            emitProgress(op, Math.max(0f, Math.min(0.99f, progress)));
            if (target.health >= target.maxHealth - 0.001f) {
                if (controller != null) controller.stop();
                finishOp(op, "done", null, null, Jval.newObject()
                        .put("buildingId", target.id)
                        .put("block", target.block == null ? "" : target.block.name)
                        .put("x", target.tileX())
                        .put("y", target.tileY())
                        .put("startHealth", round2(op.repairStartHealth))
                        .put("health", round2(target.health))
                        .put("maxHealth", round2(target.maxHealth))
                        .put("healed", round2(target.health - op.repairStartHealth))
                        .put("repaired", true));
            }
        }
    }

    private Jval createResearch(Jval request) throws ApiException {
        requireGame();
        String name = request.has("name") ? request.getString("name", "")
                : (request.has("content") ? request.getString("content", "") : "");
        if (name.isEmpty()) throw new ApiException(400, "bad_request", "Missing field: name");
        UnlockableContent content = findAnyContent(name);
        if (content == null) {
            throw new ApiException(404, "content_not_found", "Unknown content: " + name);
        }
        TechTree.TechNode node = null;
        if (TechTree.all != null) {
            for (TechTree.TechNode candidate : TechTree.all) {
                if (candidate != null && candidate.content == content) {
                    node = candidate;
                    break;
                }
            }
        }
        if (node == null) node = content.techNode;
        boolean campaign = Vars.state.isCampaign();
        boolean infinite = Vars.state.rules.infiniteResources
                || (assistant != null && assistant.team != null && assistant.team.rules().infiniteResources);
        boolean already = isExplicitlyResearched(content);
        Jval base = Jval.newObject()
                .put("content", content.name)
                .put("kind", content.getContentType() == null ? "" : content.getContentType().name())
                .put("name", node == null || node.name == null ? content.name : node.name)
                .put("campaign", campaign)
                .put("sandbox", !campaign)
                .put("infiniteResources", infinite)
                .put("unlocked", content.unlockedNowHost());
        if (already) {
            base.put("alreadyResearched", true).put("researched", true)
                    .put("costWaived", true).put("deducted", Jval.newArray());
            return finishDone("research", request, base);
        }
        if (node != null && node.parent != null && node.parent.content != null) {
            UnlockableContent parent = node.parent.content;
            if (!parent.unlockedNowHost() && !isExplicitlyResearched(parent)) {
                throw new ApiException(422, "prerequisite_locked",
                        "Requires prerequisite research first: " + parent.name);
            }
        }
        ItemStack[] costs = node != null && node.requirements != null && node.requirements.length > 0
                ? node.requirements : content.researchRequirements();
        Jval required = stacksJson(costs);
        Jval deducted = Jval.newArray();
        boolean waived = !campaign || infinite;
        if (!waived && costs != null && costs.length > 0) {
            Team team = assistant != null && assistant.team != null
                    ? assistant.team : Vars.state.rules.defaultTeam;
            CoreBuild core = teamCore(team);
            if (core == null) throw new ApiException(409, "no_core", "No team core available for research cost");
            if (core.items == null) throw new ApiException(409, "no_core_items", "Core has no item storage");
            for (ItemStack stack : costs) {
                if (stack == null || stack.item == null || stack.amount <= 0) continue;
                int have = core.items.get(stack.item);
                if (have < stack.amount) {
                    throw new ApiException(422, "insufficient_resources",
                            "Research requires " + stack.amount + " " + stack.item.name
                                    + " but core has " + have);
                }
            }
            for (ItemStack stack : costs) {
                if (stack == null || stack.item == null || stack.amount <= 0) continue;
                core.items.remove(stack.item, stack.amount);
                deducted.add(Jval.newObject().put("item", stack.item.name).put("amount", stack.amount));
            }
        }
        try {
            content.unlock();
        } catch (Throwable ignored) {
            content.quietUnlock();
        }
        try {
            if (Vars.state.rules.researched != null) Vars.state.rules.researched.add(content);
        } catch (Throwable ignored) {
        }
        if (node != null && node.finishedRequirements != null) {
            for (ItemStack stack : node.finishedRequirements) {
                if (stack != null) stack.amount = 0;
            }
        }
        base.put("alreadyResearched", false)
                .put("researched", isExplicitlyResearched(content))
                .put("unlocked", content.unlockedNowHost())
                .put("costWaived", waived)
                .put("required", required)
                .put("deducted", deducted);
        addEvent("tech.researched", Jval.newObject()
                .put("content", content.name)
                .put("sandbox", !campaign)
                .put("costWaived", waived));
        return finishDone("research", request, base);
    }

    private Jval createSetFactoryPlan(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        Building building = resolveBuilding(request, false);
        if (building.team != assistant.team) {
            throw new ApiException(422, "wrong_team", "Cannot configure another team's factory");
        }
        float distance = (float) Math.hypot(building.x() - assistant.x, building.y() - assistant.y);
        if (distance > assistant.type.buildRange + Vars.tilesize * 2f) {
            throw new ApiException(422, "out_of_range", "Factory is outside interaction range");
        }
        String unitName = request.has("unit") ? request.getString("unit", "") : "";
        if (building instanceof UnitFactory.UnitFactoryBuild) {
            UnitFactory.UnitFactoryBuild f = (UnitFactory.UnitFactoryBuild) building;
            UnitFactory block = (UnitFactory) building.block;
            int index = -1;
            if (request.has("plan")) index = request.getInt("plan", -1);
            else if (request.has("tier")) index = request.getInt("tier", -1);
            else if (!unitName.isEmpty()) {
                for (int i = 0; i < block.plans.size; i++) {
                    UnitFactory.UnitPlan p = block.plans.get(i);
                    if (p != null && p.unit != null && p.unit.name.equalsIgnoreCase(unitName)) {
                        index = i;
                        break;
                    }
                }
                if (index < 0) {
                    throw new ApiException(404, "unit_plan_not_found", "No unit plan named: " + unitName);
                }
            } else {
                throw new ApiException(400, "bad_request", "Provide plan, tier or unit");
            }
            if (index < 0 || index >= block.plans.size) {
                throw new ApiException(400, "bad_request", "Plan index out of range");
            }
            UnitFactory.UnitPlan plan = block.plans.get(index);
            unitName = plan == null || plan.unit == null ? "" : plan.unit.name;
            f.currentPlan = index;
            f.noSleep();
            Jval data = Jval.newObject()
                    .put("buildingId", building.id)
                    .put("block", building.block.name)
                    .put("type", "unit_factory")
                    .put("planIndex", index)
                    .put("unit", unitName)
                    .put("plans", factoryJson(building).get("plans"));
            addEvent("factory.plan", data);
            return finishDone("set_factory_plan", request, data);
        }
        if (building instanceof UnitAssembler.UnitAssemblerBuild) {
            UnitAssembler.UnitAssemblerBuild f = (UnitAssembler.UnitAssemblerBuild) building;
            UnitAssembler block = (UnitAssembler) building.block;
            int index = -1;
            if (request.has("plan")) index = request.getInt("plan", -1);
            else if (request.has("tier")) index = request.getInt("tier", -1);
            else if (!unitName.isEmpty()) {
                for (int i = 0; i < block.plans.size; i++) {
                    UnitAssembler.AssemblerUnitPlan p = block.plans.get(i);
                    if (p != null && p.unit != null && p.unit.name.equalsIgnoreCase(unitName)) {
                        index = i;
                        break;
                    }
                }
                if (index < 0) {
                    throw new ApiException(404, "unit_plan_not_found", "No unit plan named: " + unitName);
                }
            } else {
                throw new ApiException(400, "bad_request", "Provide plan, tier or unit");
            }
            if (index < 0 || index >= block.plans.size) {
                throw new ApiException(400, "bad_request", "Plan index out of range");
            }
            UnitAssembler.AssemblerUnitPlan plan = block.plans.get(index);
            unitName = plan == null || plan.unit == null ? "" : plan.unit.name;
            f.currentTier = index;
            f.noSleep();
            Jval data = Jval.newObject()
                    .put("buildingId", building.id)
                    .put("block", building.block.name)
                    .put("type", "unit_assembler")
                    .put("planIndex", index)
                    .put("currentTier", f.currentTier)
                    .put("unit", unitName)
                    .put("plans", factoryJson(building).get("plans"));
            addEvent("factory.plan", data);
            return finishDone("set_factory_plan", request, data);
        }
        if (building instanceof Reconstructor.ReconstructorBuild) {
            throw new ApiException(422, "not_plan_configurable",
                    "Reconstructor upgrade is derived from its payload unit; insert a unit payload instead");
        }
        throw new ApiException(422, "not_factory", "Building is not a unit factory/assembler/reconstructor");
    }

    private static final Set<String> RULE_BOOLEANS = new HashSet<>(Arrays.asList(
            "infiniteResources", "waveTimer", "waves", "waveSending", "airUseSpawns",
            "wavesSpawnAtCores", "attackMode", "randomWaveAI", "unitCapVariable",
            "hideSpawns", "disableUnitCap", "possessionAllowed"));
    private static final Set<String> RULE_INTS = new HashSet<>(Arrays.asList("unitCap", "winWave"));
    private static final Set<String> RULE_FLOATS = new HashSet<>(Arrays.asList(
            "waveSpacing", "initialWaveSpacing", "buildCostMultiplier",
            "unitBuildSpeedMultiplier", "unitMineSpeedMultiplier"));

    private Jval createSetRules(Jval request) throws ApiException {
        requireGame();
        requireDebug();
        if (request == null || !request.isObject()) {
            throw new ApiException(400, "bad_request", "Request body must be an object");
        }
        Map<String, Boolean> booleans = new LinkedHashMap<>();
        Map<String, Integer> ints = new LinkedHashMap<>();
        Map<String, Float> floats = new LinkedHashMap<>();
        Jval changed = Jval.newObject();
        for (String key : request.asObject().keys()) {
            if ("kind".equals(key)) continue;
            Jval value = request.get(key);
            if (RULE_BOOLEANS.contains(key)) {
                if (value == null || !value.isBoolean()) {
                    throw new ApiException(400, "invalid_rule_value", "Rule '" + key + "' must be boolean");
                }
                booleans.put(key, value.asBool());
                changed.put(key, value.asBool());
            } else if (RULE_INTS.contains(key)) {
                if (value == null || !value.isNumber()) {
                    throw new ApiException(400, "invalid_rule_value", "Rule '" + key + "' must be an integer");
                }
                int v = value.asInt();
                if ("unitCap".equals(key) && (v < 1 || v > 10000)) {
                    throw new ApiException(400, "invalid_rule_value", "unitCap must be between 1 and 10000");
                }
                if ("winWave".equals(key) && (v < 0 || v > 100000)) {
                    throw new ApiException(400, "invalid_rule_value", "winWave must be between 0 and 100000");
                }
                ints.put(key, v);
                changed.put(key, v);
            } else if (RULE_FLOATS.contains(key)) {
                if (value == null || !value.isNumber()) {
                    throw new ApiException(400, "invalid_rule_value", "Rule '" + key + "' must be a number");
                }
                float v = value.asFloat();
                if (!Float.isFinite(v) || v < 0f || v > 100000f) {
                    throw new ApiException(400, "invalid_rule_value",
                            "Rule '" + key + "' must be a finite number between 0 and 100000");
                }
                if (key.endsWith("Multiplier") && v > 100f) {
                    throw new ApiException(400, "invalid_rule_value", key + " must be between 0 and 100");
                }
                floats.put(key, v);
                changed.put(key, round2(v));
            } else {
                throw new ApiException(400, "unknown_rule", "Unknown or non-writable rule: " + key);
            }
        }
        if (booleans.isEmpty() && ints.isEmpty() && floats.isEmpty()) {
            throw new ApiException(400, "bad_request", "No writable rule fields provided");
        }
        mindustry.game.Rules rules = Vars.state.rules;
        for (Map.Entry<String, Boolean> e : booleans.entrySet()) {
            switch (e.getKey()) {
                case "infiniteResources": rules.infiniteResources = e.getValue(); break;
                case "waveTimer": rules.waveTimer = e.getValue(); break;
                case "waves": rules.waves = e.getValue(); break;
                case "waveSending": rules.waveSending = e.getValue(); break;
                case "airUseSpawns": rules.airUseSpawns = e.getValue(); break;
                case "wavesSpawnAtCores": rules.wavesSpawnAtCores = e.getValue(); break;
                case "attackMode": rules.attackMode = e.getValue(); break;
                case "randomWaveAI": rules.randomWaveAI = e.getValue(); break;
                case "unitCapVariable": rules.unitCapVariable = e.getValue(); break;
                case "hideSpawns": rules.hideSpawns = e.getValue(); break;
                case "disableUnitCap": rules.disableUnitCap = e.getValue(); break;
                case "possessionAllowed": rules.possessionAllowed = e.getValue(); break;
                default: break;
            }
        }
        for (Map.Entry<String, Integer> e : ints.entrySet()) {
            switch (e.getKey()) {
                case "unitCap": rules.unitCap = e.getValue(); break;
                case "winWave": rules.winWave = e.getValue(); break;
                default: break;
            }
        }
        for (Map.Entry<String, Float> e : floats.entrySet()) {
            switch (e.getKey()) {
                case "waveSpacing": rules.waveSpacing = e.getValue(); break;
                case "initialWaveSpacing": rules.initialWaveSpacing = e.getValue(); break;
                case "buildCostMultiplier": rules.buildCostMultiplier = e.getValue(); break;
                case "unitBuildSpeedMultiplier": rules.unitBuildSpeedMultiplier = e.getValue(); break;
                case "unitMineSpeedMultiplier": rules.unitMineSpeedMultiplier = e.getValue(); break;
                default: break;
            }
        }
        addEvent("rules.updated", changed);
        Jval data = Jval.newObject()
                .put("changed", changed)
                .put("rules", rulesSnapshot());
        return finishDone("set_rules", request, data);
    }

    private Jval createClearFactoryQueue(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        Building building = resolveBuilding(request, false);
        if (building.team != assistant.team) {
            throw new ApiException(422, "wrong_team", "Cannot configure another team's factory");
        }
        float distance = (float) Math.hypot(building.x() - assistant.x, building.y() - assistant.y);
        if (distance > assistant.type.buildRange + Vars.tilesize * 2f) {
            throw new ApiException(422, "out_of_range", "Factory is outside interaction range");
        }
        if (building instanceof UnitFactory.UnitFactoryBuild) {
            UnitFactory.UnitFactoryBuild f = (UnitFactory.UnitFactoryBuild) building;
            UnitFactory block = (UnitFactory) building.block;
            Jval before = Jval.newObject().put("currentPlan", f.currentPlan).put("unit", "");
            if (f.currentPlan >= 0 && f.currentPlan < block.plans.size) {
                UnitFactory.UnitPlan p = block.plans.get(f.currentPlan);
                if (p != null && p.unit != null) before.put("unit", p.unit.name);
            }
            f.currentPlan = -1;
            f.noSleep();
            Jval after = Jval.newObject().put("currentPlan", f.currentPlan).put("unit", "");
            Jval data = Jval.newObject()
                    .put("buildingId", building.id)
                    .put("block", building.block.name)
                    .put("type", "unit_factory")
                    .put("before", before)
                    .put("after", after)
                    .put("cleared", true)
                    .put("factory", factoryJson(building));
            addEvent("factory.queue_cleared", data);
            return finishDone("clear_factory_queue", request, data);
        }
        if (building instanceof UnitAssembler.UnitAssemblerBuild) {
            UnitAssembler.UnitAssemblerBuild f = (UnitAssembler.UnitAssemblerBuild) building;
            int beforeBlocks = f.blocks == null ? 0 : f.blocks.total();
            float beforeProgress = f.progress;
            if (f.blocks != null) f.blocks.clear();
            f.progress = 0f;
            f.droneProgress = 0f;
            f.noSleep();
            Jval data = Jval.newObject()
                    .put("buildingId", building.id)
                    .put("block", building.block.name)
                    .put("type", "unit_assembler")
                    .put("before", Jval.newObject().put("payloads", beforeBlocks).put("progress", round2(beforeProgress)))
                    .put("after", Jval.newObject().put("payloads", 0).put("progress", 0))
                    .put("cleared", true);
            addEvent("factory.queue_cleared", data);
            return finishDone("clear_factory_queue", request, data);
        }
        if (building instanceof Reconstructor.ReconstructorBuild) {
            throw new ApiException(422, "not_supported",
                    "Reconstructor has no production queue; upgrades follow the payload unit");
        }
        throw new ApiException(422, "not_factory", "Building is not a unit factory/assembler/reconstructor");
    }

    private Jval createDebugDamageBuilding(Jval request) throws ApiException {
        requireGame();
        requireDebug();
        Building building = resolveBuilding(request, false);
        float amount = request.has("amount") ? request.getFloat("amount", 1f)
                : (request.has("damage") ? request.getFloat("damage", 1f) : 1f);
        if (!Float.isFinite(amount) || amount <= 0f) {
            throw new ApiException(400, "bad_request", "damage amount must be a positive finite number");
        }
        float before = building.health;
        building.damage(amount);
        Jval data = Jval.newObject()
                .put("buildingId", building.id)
                .put("block", building.block == null ? "" : building.block.name)
                .put("x", building.tileX())
                .put("y", building.tileY())
                .put("damage", round2(amount))
                .put("healthBefore", round2(before))
                .put("health", round2(building.health))
                .put("maxHealth", round2(building.maxHealth))
                .put("destroyed", building.dead || building.health <= 0f);
        return finishDone("damage_building", request, data);
    }

    private Jval createDebugSetHealth(Jval request) throws ApiException {
        requireGame();
        requireDebug();
        Building building = resolveBuilding(request, false);
        if (!request.has("health")) throw new ApiException(400, "bad_request", "Missing field: health");
        float value = request.getFloat("health", building.health);
        if (!Float.isFinite(value) || value <= 0f || value > building.maxHealth) {
            throw new ApiException(400, "bad_request",
                    "health must be > 0 and <= maxHealth (" + building.maxHealth + ")");
        }
        building.health = value;
        building.healthChanged();
        Jval data = Jval.newObject()
                .put("buildingId", building.id)
                .put("block", building.block == null ? "" : building.block.name)
                .put("x", building.tileX())
                .put("y", building.tileY())
                .put("health", round2(building.health))
                .put("maxHealth", round2(building.maxHealth));
        return finishDone("set_health", request, data);
    }

    private static Jval payloadsJson(Unit unit) {
        Jval arr = Jval.newArray();
        if (!(unit instanceof Payloadc)) return arr;
        Payloadc pc = (Payloadc) unit;
        if (pc.payloads() == null) return arr;
        for (Payload payload : pc.payloads()) {
            if (payload == null) continue;
            Jval item = Jval.newObject()
                    .put("kind", payload instanceof UnitPayload ? "unit"
                            : payload instanceof BuildPayload ? "building" : "payload")
                    .put("size", round2(payload.size()))
                    .put("content", payload.content() == null ? "" : payload.content().name);
            if (payload instanceof UnitPayload) {
                Unit carried = ((UnitPayload) payload).unit;
                if (carried != null) {
                    item.put("unitId", carried.id)
                            .put("type", carried.type == null ? "" : carried.type.name)
                            .put("team", carried.team == null ? "" : carried.team.name)
                            .put("health", round2(carried.health))
                            .put("maxHealth", round2(carried.maxHealth));
                }
            } else if (payload instanceof BuildPayload) {
                Building carried = ((BuildPayload) payload).build;
                if (carried != null) {
                    item.put("buildingId", carried.id)
                            .put("block", carried.block == null ? "" : carried.block.name)
                            .put("team", carried.team == null ? "" : carried.team.name)
                            .put("rotation", carried.rotation)
                            .put("health", round2(carried.health))
                            .put("maxHealth", round2(carried.maxHealth));
                    try {
                        Object cfg = carried.config();
                        if (cfg != null) item.put("config", String.valueOf(cfg));
                    } catch (Throwable ignored) {}
                }
            }
            arr.add(item);
        }
        return arr;
    }

    private static Jval payloadStateJson(Unit unit) {
        boolean canCarry = unit instanceof Payloadc;
        Jval out = Jval.newObject().put("canCarryPayload", canCarry);
        if (canCarry) {
            Payloadc pc = (Payloadc) unit;
            out.put("payloadCapacity", round2(unit.type == null ? 0f : unit.type.payloadCapacity))
                    .put("payloadUsed", round2(pc.payloadUsed()))
                    .put("payloadCount", pc.payloads() == null ? 0 : pc.payloads().size)
                    .put("payloads", payloadsJson(unit));
        } else {
            out.put("payloadCapacity", 0).put("payloadUsed", 0).put("payloadCount", 0)
                    .put("payloads", Jval.newArray());
        }
        return out;
    }

    private static String pickupFailureReason(Unit assistant, Payloadc pc, Unit targetUnit, Building targetBuilding) {
        if (assistant.type == null || assistant.type.payloadCapacity <= 0f) {
            return "Assistant has no payload capacity";
        }
        if (targetUnit != null) {
            if (targetUnit.team != assistant.team) return "Target unit belongs to another team";
            if (!assistant.type.pickupUnits) return "Assistant unit type cannot pick up units (pickupUnits=false)";
            if (!targetUnit.isAI()) return "Target unit is not AI-controlled";
            if (targetUnit.type == null || !targetUnit.type.allowedInPayloads) {
                return "Target unit type is not allowed in payloads";
            }
            float need = pc.payloadUsed() + targetUnit.hitSize * targetUnit.hitSize;
            if (need > assistant.type.payloadCapacity + 0.001f) {
                return "Insufficient payload capacity: need " + round2(need)
                        + " available " + round2(assistant.type.payloadCapacity - pc.payloadUsed());
            }
            return "canPickup(unit) returned false";
        }
        if (targetBuilding != null) {
            if (targetBuilding.team != assistant.team) return "Target building belongs to another team";
            if (targetBuilding.block == null || !targetBuilding.canPickup()) {
                return "Target building block cannot be picked up (allowedInPayloads=false)";
            }
            float size = targetBuilding.block.size * (float) Vars.tilesize;
            float need = pc.payloadUsed() + size * size;
            if (need > assistant.type.payloadCapacity + 0.001f) {
                return "Insufficient payload capacity: need " + round2(need)
                        + " available " + round2(assistant.type.payloadCapacity - pc.payloadUsed());
            }
            return "canPickup(building) returned false";
        }
        return "invalid target";
    }

    private Jval createPickupPayload(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        if (!(assistant instanceof Payloadc)) {
            throw new ApiException(422, "no_payload_capability",
                    "Assistant unit does not implement Payloadc");
        }
        Payloadc pc = (Payloadc) assistant;
        if (assistant.type == null || assistant.type.payloadCapacity <= 0f) {
            throw new ApiException(422, "no_payload_capability",
                    "Assistant unit type has no payload capacity");
        }
        Unit targetUnit = null;
        Building targetBuilding = null;
        String kind;
        if (request.has("unitId")) {
            int id = integer(request, "unitId");
            targetUnit = findUnitById(id);
            if (targetUnit == null || targetUnit.dead || !targetUnit.isValid()) {
                throw new ApiException(404, "unit_not_found", "Unit not found: " + id);
            }
            if (targetUnit == assistant) {
                throw new ApiException(422, "cannot_pickup_self", "Assistant cannot pick up itself");
            }
            kind = "unit";
        } else if (request.has("buildingId") || (request.has("x") && request.has("y"))) {
            targetBuilding = resolveBuilding(request, false);
            kind = "building";
        } else {
            throw new ApiException(400, "bad_request", "Provide unitId, buildingId or x,y");
        }
        boolean canPickup = targetUnit != null ? pc.canPickup(targetUnit) : pc.canPickup(targetBuilding);
        if (!canPickup) {
            throw new ApiException(422, "cannot_pickup",
                    pickupFailureReason(assistant, pc, targetUnit, targetBuilding));
        }
        cancelOps(new String[]{"pickup_payload", "drop_payload", "move_to", "attack", "follow", "repair"},
                "superseded", "Superseded by a new pickup_payload");
        if (controller != null) controller.stop();
        float tx = targetUnit != null ? targetUnit.x : targetBuilding.x();
        float ty = targetUnit != null ? targetUnit.y : targetBuilding.y();
        controller.setTarget(tx, ty);
        Op op = newOp("pickup_payload", request);
        op.payloadKind = kind;
        op.payloadUnitTarget = targetUnit;
        op.payloadBuildingTarget = targetBuilding;
        op.payloadArrived = false;
        int timeoutTicks = request.has("timeoutTicks")
                ? Math.max(0, Math.min(7200, request.getInt("timeoutTicks", 600))) : 600;
        op.timeoutTick = timeoutTicks > 0 ? currentTick() + timeoutTicks : 0;
        Jval data = Jval.newObject()
                .put("target", kind)
                .put("x", round2(tile(tx)))
                .put("y", round2(tile(ty)))
                .put("payloadBefore", payloadStateJson(assistant));
        if (targetUnit != null) {
            data.put("unitId", targetUnit.id)
                    .put("type", targetUnit.type == null ? "" : targetUnit.type.name)
                    .put("team", targetUnit.team == null ? "" : targetUnit.team.name);
        } else {
            data.put("buildingId", targetBuilding.id)
                    .put("block", targetBuilding.block == null ? "" : targetBuilding.block.name)
                    .put("tileX", targetBuilding.tileX())
                    .put("tileY", targetBuilding.tileY());
        }
        op.data = data;
        return op.toJson();
    }

    private void updatePickupPayload(Op op, long tick) {
        if (assistant == null || assistant.dead || !assistant.isValid()) {
            finishOp(op, "failed", "assistant_lost", "Assistant is no longer available", op.data);
            return;
        }
        if (!(assistant instanceof Payloadc)) {
            finishOp(op, "failed", "no_payload_capability", "Assistant cannot carry payloads", op.data);
            return;
        }
        Payloadc pc = (Payloadc) assistant;
        if (op.timeoutTick > 0 && tick >= op.timeoutTick) {
            if (controller != null) controller.stop();
            finishOp(op, "failed", "timeout", "Payload pickup did not finish in time", op.data);
            return;
        }
        if ("unit".equals(op.payloadKind)) {
            Unit target = op.payloadUnitTarget;
            if (target == null || target.dead || !target.isValid() || !target.isAdded()) {
                if (controller != null) controller.stop();
                finishOp(op, "failed", "target_gone", "Payload target unit is no longer available", op.data);
                return;
            }
            if (!pc.canPickup(target)) {
                if (controller != null) controller.stop();
                finishOp(op, "failed", "cannot_pickup", pickupFailureReason(assistant, pc, target, null), op.data);
                return;
            }
            float range = Math.max(Vars.tilesize * 2.5f, target.hitSize + Vars.tilesize);
            float distance = (float) Math.hypot(target.x - assistant.x, target.y - assistant.y);
            if (!op.payloadArrived) {
                if (distance <= range) {
                    if (controller != null) controller.stop();
                    op.payloadArrived = true;
                } else {
                    if (controller != null) controller.setTarget(target.x, target.y);
                }
            }
            if (distance <= range + Vars.tilesize) {
                Jval before = payloadStateJson(assistant);
                int targetId = target.id;
                String targetType = target.type == null ? "" : target.type.name;
                try {
                    pc.pickup(target);
                } catch (Throwable error) {
                    if (controller != null) controller.stop();
                    finishOp(op, "failed", "pickup_failed", "Native unit pickup failed: " + error.getMessage(), op.data);
                    return;
                }
                if (controller != null) controller.stop();
                Jval after = payloadStateJson(assistant);
                Jval data = Jval.newObject()
                        .put("picked", "unit")
                        .put("unitId", targetId)
                        .put("type", targetType)
                        .put("payloadBefore", before)
                        .put("payloadAfter", after)
                        .put("payloadUsedAfter", after.get("payloadUsed"))
                        .put("payloadCount", after.get("payloadCount"));
                addEvent("payload.picked", Jval.newObject()
                        .put("kind", "unit").put("unitId", targetId).put("type", targetType));
                finishOp(op, "done", null, null, data);
            }
            return;
        }
        if ("building".equals(op.payloadKind)) {
            Building target = op.payloadBuildingTarget;
            if (target == null || target.dead || !target.isValid() || target.tile == null
                    || target.tile.build != target) {
                if (controller != null) controller.stop();
                finishOp(op, "failed", "target_gone", "Payload target building is no longer available", op.data);
                return;
            }
            if (!pc.canPickup(target)) {
                if (controller != null) controller.stop();
                finishOp(op, "failed", "cannot_pickup", pickupFailureReason(assistant, pc, null, target), op.data);
                return;
            }
            int size = target.block == null ? 1 : target.block.size;
            float range = Math.max(Vars.tilesize * 3f, size * (float) Vars.tilesize);
            float distance = (float) Math.hypot(target.x() - assistant.x, target.y() - assistant.y);
            if (!op.payloadArrived) {
                if (distance <= range) {
                    if (controller != null) controller.stop();
                    op.payloadArrived = true;
                } else {
                    if (controller != null) controller.setTarget(target.x(), target.y());
                }
            }
            if (distance <= range + Vars.tilesize) {
                Jval before = payloadStateJson(assistant);
                int targetId = target.id;
                String blockName = target.block == null ? "" : target.block.name;
                int tileX = target.tileX();
                int tileY = target.tileY();
                try {
                    pc.pickup(target);
                } catch (Throwable error) {
                    if (controller != null) controller.stop();
                    finishOp(op, "failed", "pickup_failed", "Native building pickup failed: " + error.getMessage(), op.data);
                    return;
                }
                if (controller != null) controller.stop();
                Jval after = payloadStateJson(assistant);
                Jval data = Jval.newObject()
                        .put("picked", "building")
                        .put("buildingId", targetId)
                        .put("block", blockName)
                        .put("x", tileX)
                        .put("y", tileY)
                        .put("payloadBefore", before)
                        .put("payloadAfter", after)
                        .put("payloadUsedAfter", after.get("payloadUsed"))
                        .put("payloadCount", after.get("payloadCount"));
                addEvent("payload.picked", Jval.newObject()
                        .put("kind", "building").put("buildingId", targetId).put("block", blockName));
                finishOp(op, "done", null, null, data);
            }
        }
    }

    private Jval createDropPayload(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        if (!(assistant instanceof Payloadc)) {
            throw new ApiException(422, "no_payload_capability",
                    "Assistant unit does not implement Payloadc");
        }
        Payloadc pc = (Payloadc) assistant;
        if (!pc.hasPayload() || pc.payloads() == null || pc.payloads().isEmpty()) {
            throw new ApiException(422, "no_payload", "Assistant is not carrying any payload");
        }
        Payload payload = pc.payloads().peek();
        if (payload == null) throw new ApiException(422, "no_payload", "Assistant payload is empty");
        int rotation = 0;
        int tileX;
        int tileY;
        float dropPxX;
        float dropPxY;
        String kind;
        Jval targetData;
        if (payload instanceof BuildPayload) {
            BuildPayload bp = (BuildPayload) payload;
            Block block = bp.block();
            if (block == null) throw new ApiException(422, "unsupported_payload", "Build payload has no block");
            kind = "building";
            rotation = request.has("rotation") ? request.getInt("rotation", 0) : 0;
            rotation = ((rotation % 4) + 4) % 4;
            if (request.has("x") && request.has("y")) {
                tileX = request.getInt("x", -1);
                tileY = request.getInt("y", -1);
            } else {
                tileX = mindustry.core.World.toTile(assistant.x - block.offset);
                tileY = mindustry.core.World.toTile(assistant.y - block.offset);
            }
            if (tileX < 0 || tileY < 0 || tileX + block.size > Vars.world.width()
                    || tileY + block.size > Vars.world.height()) {
                throw new ApiException(400, "out_of_bounds", "Drop position is outside the map");
            }
            if (!Build.validPlace(block, assistant.team, tileX, tileY, rotation, false)) {
                throw new ApiException(422, "invalid_drop",
                        "Cannot place " + block.name + " at " + tileX + "," + tileY
                                + " (occupied, blocked terrain or invalid placement)");
            }
            // Native dropBlock computes World.toTile(assistant.x - block.offset)
            // using rounding, so target x = tileX * tilesize + block.offset.
            dropPxX = tileX * (float) Vars.tilesize + block.offset;
            dropPxY = tileY * (float) Vars.tilesize + block.offset;
            targetData = Jval.newObject().put("target", "building").put("block", block.name)
                    .put("x", tileX).put("y", tileY).put("rotation", rotation);
        } else if (payload instanceof UnitPayload) {
            UnitPayload up = (UnitPayload) payload;
            Unit carried = up.unit;
            if (carried == null || carried.dead) {
                throw new ApiException(422, "unsupported_payload", "Unit payload is empty or dead");
            }
            kind = "unit";
            if (request.has("x") && request.has("y")) {
                tileX = request.getInt("x", -1);
                tileY = request.getInt("y", -1);
            } else {
                tileX = (int) Math.floor(tile(assistant.x));
                tileY = (int) Math.floor(tile(assistant.y));
            }
            if (!inBounds(tileX, tileY)) {
                throw new ApiException(400, "out_of_bounds", "Drop position is outside the map");
            }
            if (!carried.canPass(tileX, tileY)) {
                throw new ApiException(422, "invalid_drop",
                        "Unit cannot be dropped at " + tileX + "," + tileY);
            }
            dropPxX = tileX * (float) Vars.tilesize;
            dropPxY = tileY * (float) Vars.tilesize;
            targetData = Jval.newObject().put("target", "unit")
                    .put("type", carried.type == null ? "" : carried.type.name)
                    .put("x", tileX).put("y", tileY);
        } else {
            throw new ApiException(422, "unsupported_payload", "Unsupported payload type");
        }
        cancelOps(new String[]{"drop_payload", "pickup_payload", "move_to", "attack", "follow", "repair"},
                "superseded", "Superseded by a new drop_payload");
        if (controller != null) controller.stop();
        controller.setTarget(dropPxX, dropPxY);
        Op op = newOp("drop_payload", request);
        op.payloadKind = kind;
        op.payloadArrived = false;
        op.payloadDropX = dropPxX;
        op.payloadDropY = dropPxY;
        op.payloadTileX = tileX;
        op.payloadTileY = tileY;
        op.payloadRotation = rotation;
        int timeoutTicks = request.has("timeoutTicks")
                ? Math.max(0, Math.min(7200, request.getInt("timeoutTicks", 600))) : 600;
        op.timeoutTick = timeoutTicks > 0 ? currentTick() + timeoutTicks : 0;
        Jval data = Jval.newObject();
        for (String key : targetData.asObject().keys()) data.put(key, targetData.get(key));
        data.put("payloadBefore", payloadStateJson(assistant));
        op.data = data;
        return op.toJson();
    }

    private void updateDropPayload(Op op, long tick) {
        if (assistant == null || assistant.dead || !assistant.isValid()) {
            finishOp(op, "failed", "assistant_lost", "Assistant is no longer available", op.data);
            return;
        }
        if (!(assistant instanceof Payloadc)) {
            finishOp(op, "failed", "no_payload_capability", "Assistant cannot carry payloads", op.data);
            return;
        }
        Payloadc pc = (Payloadc) assistant;
        if (!pc.hasPayload() || pc.payloads() == null || pc.payloads().isEmpty()) {
            finishOp(op, "failed", "no_payload", "Assistant is no longer carrying a payload", op.data);
            return;
        }
        if (op.timeoutTick > 0 && tick >= op.timeoutTick) {
            if (controller != null) controller.stop();
            finishOp(op, "failed", "timeout", "Payload drop did not finish in time", op.data);
            return;
        }
        float distance = (float) Math.hypot(assistant.x - op.payloadDropX, assistant.y - op.payloadDropY);
        float range = Vars.tilesize * 0.35f;
        if (!op.payloadArrived) {
            if (distance <= range) {
                if (controller != null) controller.stop();
                op.payloadArrived = true;
            } else {
                if (controller != null) controller.setTarget(op.payloadDropX, op.payloadDropY);
                return;
            }
        }
        if (distance <= range + 0.5f) {
            Jval before = payloadStateJson(assistant);
            boolean dropped;
            try {
                dropped = pc.dropLastPayload();
            } catch (Throwable error) {
                if (controller != null) controller.stop();
                finishOp(op, "failed", "drop_failed", "Native payload drop failed: " + error.getMessage(), op.data);
                return;
            }
            if (controller != null) controller.stop();
            if (!dropped) {
                finishOp(op, "failed", "invalid_drop",
                        "Payload cannot be dropped at target position (occupied or invalid)", op.data);
                return;
            }
            Jval after = payloadStateJson(assistant);
            Jval data = Jval.newObject()
                    .put("dropped", true)
                    .put("target", op.payloadKind)
                    .put("x", op.payloadTileX)
                    .put("y", op.payloadTileY)
                    .put("rotation", op.payloadRotation)
                    .put("payloadBefore", before)
                    .put("payloadAfter", after)
                    .put("payloadUsedAfter", after.get("payloadUsed"))
                    .put("payloadCount", after.get("payloadCount"))
                    .put("payloadsAfter", after.get("payloads"));
            addEvent("payload.dropped", Jval.newObject()
                    .put("kind", op.payloadKind)
                    .put("x", op.payloadTileX)
                    .put("y", op.payloadTileY));
            finishOp(op, "done", null, null, data);
        }
    }

    private Jval createDeconstructArea(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        int x = integer(request, "x");
        int y = integer(request, "y");
        int w = integer(request, "w");
        int h = integer(request, "h");
        if (w <= 0 || h <= 0) throw new ApiException(400, "bad_request", "w and h must be positive");
        if (w > 64 || h > 64 || w * h > 4096) {
            throw new ApiException(422, "area_too_large", "Area must be at most 64x64 and 4096 tiles");
        }
        if (x < 0 || y < 0 || x + w > Vars.world.width() || y + h > Vars.world.height()) {
            throw new ApiException(400, "out_of_bounds", "Area is outside the map bounds");
        }
        boolean allowPartial = request.has("allowPartial") && !request.get("allowPartial").isNull()
                && request.get("allowPartial").asBool();
        List<Jval> valid = new ArrayList<>();
        Jval skipped = Jval.newArray();
        boolean truncated = false;
        for (int ty = y; ty < y + h; ty++) {
            for (int tx = x; tx < x + w; tx++) {
                Tile tile = Vars.world.tile(tx, ty);
                if (tile == null || tile.build == null || tile.block() == Blocks.air) continue;
                Building building = tile.build;
                if (building.tileX() != tx || building.tileY() != ty) continue;
                String blockName = building.block == null ? "" : building.block.name;
                if (valid.size() >= 64) {
                    truncated = true;
                    continue;
                }
                if (!Build.validBreak(assistant.team, tx, ty)) {
                    skipped.add(Jval.newObject().put("x", tx).put("y", ty).put("block", blockName)
                            .put("reason", "invalid_break"));
                    continue;
                }
                if (assistant.plans != null) {
                    boolean alreadyQueued = false;
                    for (BuildPlan plan : assistant.plans()) {
                        if (plan.x == tx && plan.y == ty && plan.breaking) {
                            alreadyQueued = true;
                            break;
                        }
                    }
                    if (alreadyQueued) {
                        skipped.add(Jval.newObject().put("x", tx).put("y", ty).put("block", blockName)
                                .put("reason", "already_queued"));
                        continue;
                    }
                }
                valid.add(Jval.newObject().put("x", tx).put("y", ty).put("block", blockName));
            }
        }
        if (!allowPartial && !skipped.asArray().isEmpty()) {
            Jval first = skipped.asArray().get(0);
            throw new ApiException(422, "invalid_target",
                    "Cannot deconstruct " + first.getString("block", "building") + " at "
                            + first.getInt("x", 0) + "," + first.getInt("y", 0)
                            + " (use allowPartial=true to skip invalid targets)");
        }
        if (valid.isEmpty()) {
            Jval data = Jval.newObject().put("deconstructed", true).put("count", 0)
                    .put("targets", Jval.newArray()).put("skipped", skipped)
                    .put("skippedCount", skipped.asArray().size).put("truncated", truncated);
            return finishDone("deconstruct_area", request, data);
        }
        Jval targets = Jval.newArray();
        for (Jval item : valid) {
            int tx = item.getInt("x", 0);
            int ty = item.getInt("y", 0);
            assistant.addBuild(new BuildPlan(tx, ty));
            targets.add(item);
        }
        Op op = newOp("deconstruct_area", request);
        op.targets = targets;
        int timeoutTicks = request.has("timeoutTicks")
                ? Math.max(0, Math.min(7200, request.getInt("timeoutTicks", 2400))) : 2400;
        op.timeoutTick = timeoutTicks > 0 ? currentTick() + timeoutTicks : 0;
        op.data = Jval.newObject()
                .put("targets", targets)
                .put("count", targets.asArray().size)
                .put("skipped", skipped)
                .put("skippedCount", skipped.asArray().size)
                .put("allowPartial", allowPartial)
                .put("truncated", truncated);
        return op.toJson();
    }

    private void updateDeconstructArea(Op op, long tick) {
        if (op.targets == null) {
            finishOp(op, "failed", "internal_error", "Area op has no targets", op.data);
            return;
        }
        boolean remaining = false;
        boolean dropped = false;
        Jval results = Jval.newArray();
        for (Jval target : op.targets.asArray()) {
            int x = target.getInt("x", 0);
            int y = target.getInt("y", 0);
            String block = target.getString("block", "");
            boolean stillThere = false;
            if (inBounds(x, y)) {
                Tile tile = Vars.world.tile(x, y);
                if (tile != null && tile.block() != Blocks.air) {
                    stillThere = true;
                    remaining = true;
                    if (findPlan(x, y, null) == null) dropped = true;
                }
            }
            results.add(Jval.newObject().put("x", x).put("y", y).put("block", block)
                    .put("status", stillThere ? "pending" : "done"));
        }
        Jval skipped = op.data == null ? Jval.newArray() : op.data.get("skipped");
        if (skipped == null || skipped.isNull()) skipped = Jval.newArray();
        if (dropped) {
            Jval data = Jval.newObject().put("deconstructed", false).put("partial", true)
                    .put("targets", results).put("skipped", skipped)
                    .put("skippedCount", skipped.asArray().size)
                    .put("count", op.targets.asArray().size);
            finishOp(op, "failed", "deconstruct_dropped",
                    "One or more deconstruct plans were dropped by the game", data);
        } else if (!remaining) {
            Jval data = Jval.newObject().put("deconstructed", true)
                    .put("targets", results).put("skipped", skipped)
                    .put("skippedCount", skipped.asArray().size)
                    .put("count", op.targets.asArray().size);
            finishOp(op, "done", null, null, data);
        } else if (op.timeoutTick > 0 && tick >= op.timeoutTick) {
            Jval pending = Jval.newArray();
            for (Jval item : results.asArray()) {
                if ("pending".equals(item.getString("status", ""))) pending.add(item);
            }
            Jval data = Jval.newObject().put("deconstructed", false).put("partial", true)
                    .put("targets", results).put("pending", pending)
                    .put("skipped", skipped)
                    .put("skippedCount", skipped.asArray().size);
            finishOp(op, "failed", "timeout", "Area deconstruct did not finish in time", data);
        } else {
            emitProgress(op, 0.5f);
        }
    }

    private Jval repairAreaResult(Op op, boolean repaired) {
        int done = 0;
        if (op.targets != null) {
            for (Jval t : op.targets.asArray()) {
                if ("done".equals(t.getString("status", ""))) done++;
            }
        }
        Jval skipped = op.data == null ? Jval.newArray() : op.data.get("skipped");
        if (skipped == null || skipped.isNull()) skipped = Jval.newArray();
        boolean truncated = op.data != null && op.data.get("truncated") != null
                && !op.data.get("truncated").isNull() && op.data.get("truncated").asBool();
        return Jval.newObject()
                .put("repaired", repaired)
                .put("count", op.targets == null ? 0 : op.targets.asArray().size)
                .put("repairedCount", done)
                .put("targets", op.targets == null ? Jval.newArray() : op.targets)
                .put("skipped", skipped)
                .put("skippedCount", skipped.asArray().size)
                .put("truncated", truncated);
    }

    private Jval createRepairArea(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        if (!assistant.canBuild()) {
            throw new ApiException(422, "cannot_build", "Assistant unit cannot build/repair");
        }
        int x = integer(request, "x");
        int y = integer(request, "y");
        int w = integer(request, "w");
        int h = integer(request, "h");
        if (w <= 0 || h <= 0) throw new ApiException(400, "bad_request", "w and h must be positive");
        if (w > 64 || h > 64 || w * h > 4096) {
            throw new ApiException(422, "area_too_large", "Area must be at most 64x64 and 4096 tiles");
        }
        if (x < 0 || y < 0 || x + w > Vars.world.width() || y + h > Vars.world.height()) {
            throw new ApiException(400, "out_of_bounds", "Area is outside the map bounds");
        }
        boolean allowPartial = request.has("allowPartial") && !request.get("allowPartial").isNull()
                && request.get("allowPartial").asBool();
        Jval targets = Jval.newArray();
        Jval skipped = Jval.newArray();
        boolean truncated = false;
        for (int ty = y; ty < y + h; ty++) {
            for (int tx = x; tx < x + w; tx++) {
                Tile tile = Vars.world.tile(tx, ty);
                if (tile == null || tile.build == null || tile.block() == Blocks.air) continue;
                Building building = tile.build;
                if (building.tileX() != tx || building.tileY() != ty) continue;
                String blockName = building.block == null ? "" : building.block.name;
                if (building.team != assistant.team) {
                    skipped.add(Jval.newObject().put("x", tx).put("y", ty).put("block", blockName)
                            .put("reason", "wrong_team"));
                    continue;
                }
                if (building.block == null || building.dead || !building.isValid() || building.health <= 0f) {
                    skipped.add(Jval.newObject().put("x", tx).put("y", ty).put("block", blockName)
                            .put("reason", "invalid_building"));
                    continue;
                }
                if (building.health >= building.maxHealth - 0.001f) {
                    skipped.add(Jval.newObject().put("x", tx).put("y", ty).put("block", blockName)
                            .put("reason", "full_health").put("health", round2(building.health))
                            .put("maxHealth", round2(building.maxHealth)));
                    continue;
                }
                if (targets.asArray().size >= 64) {
                    truncated = true;
                    continue;
                }
                targets.add(Jval.newObject()
                        .put("buildingId", building.id)
                        .put("x", tx)
                        .put("y", ty)
                        .put("block", blockName)
                        .put("healthBefore", round2(building.health))
                        .put("healthMax", round2(building.maxHealth))
                        .put("healthAfter", round2(building.health))
                        .put("status", "pending"));
            }
        }
        Jval blocking = null;
        for (Jval item : skipped.asArray()) {
            if (!"full_health".equals(item.getString("reason", ""))) {
                blocking = item;
                break;
            }
        }
        if (!allowPartial && blocking != null) {
            throw new ApiException(422, "invalid_target",
                    "Cannot repair " + blocking.getString("block", "building") + " at "
                            + blocking.getInt("x", 0) + "," + blocking.getInt("y", 0)
                            + " (" + blocking.getString("reason", "invalid") + "); use allowPartial=true to skip");
        }
        Jval data = Jval.newObject()
                .put("targets", targets)
                .put("count", targets.asArray().size)
                .put("skipped", skipped)
                .put("skippedCount", skipped.asArray().size)
                .put("allowPartial", allowPartial)
                .put("truncated", truncated);
        if (targets.asArray().size == 0) {
            data.put("repaired", true).put("repairedCount", 0);
            return finishDone("repair_area", request, data);
        }
        Op op = newOp("repair_area", request);
        op.targets = targets;
        op.repairAreaIndex = -1;
        op.repairBuilding = null;
        op.repairArrived = false;
        int timeoutTicks = request.has("timeoutTicks")
                ? Math.max(0, Math.min(7200, request.getInt("timeoutTicks", 2400))) : 2400;
        op.timeoutTick = timeoutTicks > 0 ? currentTick() + timeoutTicks : 0;
        op.data = data.put("repaired", false).put("repairedCount", 0);
        return op.toJson();
    }

    private void updateRepairArea(Op op, long tick) {
        if (assistant == null || assistant.dead || !assistant.isValid()) {
            finishOp(op, "failed", "assistant_lost", "Assistant is no longer available",
                    repairAreaResult(op, false));
            return;
        }
        if (op.timeoutTick > 0 && tick >= op.timeoutTick) {
            if (controller != null) controller.stop();
            finishOp(op, "failed", "timeout", "Area repair did not finish in time",
                    repairAreaResult(op, false));
            return;
        }
        if (op.targets == null) {
            finishOp(op, "failed", "internal_error", "Area repair op has no targets", op.data);
            return;
        }
        int total = op.targets.asArray().size;
        for (int guard = 0; guard < total + 2; guard++) {
            if (op.repairBuilding == null) {
                int next = -1;
                for (int i = 0; i < total; i++) {
                    Jval t = op.targets.asArray().get(i);
                    if ("pending".equals(t.getString("status", ""))) {
                        next = i;
                        break;
                    }
                }
                if (next < 0) {
                    if (controller != null) controller.stop();
                    Jval result = repairAreaResult(op, true);
                    int repairedCount = result.getInt("repairedCount", 0);
                    addEvent("repair.area.finished", Jval.newObject()
                            .put("count", total).put("repairedCount", repairedCount));
                    finishOp(op, "done", null, null, result);
                    return;
                }
                op.repairAreaIndex = next;
                Jval t = op.targets.asArray().get(next);
                int bid = t.getInt("buildingId", -1);
                Building target = findBuildingById(bid);
                if (target == null || target.dead || !target.isValid() || target.team != assistant.team
                        || target.health <= 0f) {
                    t.put("status", "failed").put("error", "target_gone");
                    op.repairBuilding = null;
                    continue;
                }
                if (target.health >= target.maxHealth - 0.001f) {
                    t.put("status", "done").put("healthAfter", round2(target.health));
                    op.repairBuilding = null;
                    continue;
                }
                op.repairBuilding = target;
                op.repairStartHealth = target.health;
                op.repairArrived = false;
                t.put("healthMax", round2(target.maxHealth));
                if (controller != null) controller.setTarget(target.x(), target.y());
                continue;
            }
            Building target = op.repairBuilding;
            Jval current = op.targets.asArray().get(
                    Math.max(0, Math.min(op.repairAreaIndex, total - 1)));
            if (target == null || target.dead || !target.isValid() || target.team != assistant.team
                    || target.health <= 0f) {
                current.put("status", "failed").put("error", "target_gone");
                op.repairBuilding = null;
                op.repairArrived = false;
                continue;
            }
            if (target.health >= target.maxHealth - 0.001f) {
                if (controller != null) controller.stop();
                current.put("status", "done").put("healthAfter", round2(target.health));
                op.repairBuilding = null;
                op.repairArrived = false;
                continue;
            }
            float distance = (float) Math.hypot(target.x() - assistant.x, target.y() - assistant.y);
            float range = Math.max(Vars.tilesize * 2f, assistant.type.buildRange * 0.85f);
            if (!op.repairArrived) {
                if (distance <= range) {
                    if (controller != null) controller.stop();
                    op.repairArrived = true;
                } else {
                    if (controller != null) controller.setTarget(target.x(), target.y());
                    return;
                }
            }
            if (distance <= range + Vars.tilesize) {
                float rate = 120f * Math.max(0.1f, assistant.type.buildSpeed)
                        * Math.max(0.1f, assistant.buildSpeedMultiplier)
                        * Vars.state.rules.buildSpeed(assistant.team);
                target.heal(rate * Time.delta);
                current.put("healthAfter", round2(target.health));
                double missing = 0;
                double healed = 0;
                for (Jval item : op.targets.asArray()) {
                    float hb = item.getFloat("healthBefore", 0f);
                    float hm = item.getFloat("healthMax", 0f);
                    float ha = item.getFloat("healthAfter", hb);
                    missing += Math.max(0.0, hm - hb);
                    healed += Math.max(0.0, ha - hb);
                }
                float overall = missing > 0 ? (float) (healed / missing) : 1f;
                emitProgress(op, Math.max(0f, Math.min(0.99f, overall)));
                if (target.health >= target.maxHealth - 0.001f) {
                    if (controller != null) controller.stop();
                    current.put("status", "done").put("healthAfter", round2(target.health));
                    op.repairBuilding = null;
                    op.repairArrived = false;
                    continue;
                }
            }
            return;
        }
        // If the guard loop somehow ends with no active target, finish next tick.
    }

    private void validateBuild(Block block, int x, int y, int rotation) throws ApiException {
        Team team = assistant.team;
        if (!Build.validPlace(block, team, x, y, rotation)) {
            throw new ApiException(422, "invalid_placement", "Build.validPlace returned false at " + x + "," + y);
        }
        float distance = (float) Math.hypot(x * Vars.tilesize + 4f - assistant.x,
                y * Vars.tilesize + 4f - assistant.y);
        if (distance > assistant.type.buildRange) {
            throw new ApiException(422, "out_of_range", "Target tile is outside buildRange");
        }
        if (!assistant.canBuild()) {
            throw new ApiException(422, "cannot_build", "Assistant unit cannot build");
        }
        if (Vars.state.isCampaign() && !block.unlockedNowHost()) {
            throw new ApiException(422, "block_locked", "Block is not unlocked in this campaign: " + block.name);
        }
    }

    private Jval createBuild(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        String blockName = string(request, "block");
        int x = integer(request, "x");
        int y = integer(request, "y");
        int rotation = request.has("rotation") ? request.getInt("rotation", 0) : 0;
        rotation = ((rotation % 4) + 4) % 4;
        if (!inBounds(x, y)) throw new ApiException(400, "out_of_bounds", "Tile is outside the map");
        Block block = Vars.content.block(blockName);
        if (block == null) throw new ApiException(404, "block_not_found", "Unknown block: " + blockName);
        validateBuild(block, x, y, rotation);
        Team team = assistant.team;
        boolean infinite = Vars.state.rules.infiniteResources || team.rules().infiniteResources;
        CoreBuild core = teamCore(team);
        if (!infinite && block.requirements != null && block.requirements.length > 0) {
            boolean enough = core != null && core.items != null && core.items.has(block.requirements);
            if (!enough) {
                throw new ApiException(422, "insufficient_resources", "Not enough resources in the core");
            }
        }
        Object config = null;
        if (request.has("config") && !request.get("config").isNull()) {
            config = resolveConfig(request.get("config"));
        }
        BuildPlan plan = config == null
                ? new BuildPlan(x, y, rotation, block)
                : new BuildPlan(x, y, rotation, block, config);
        assistant.updateBuilding(true);
        assistant.addBuild(plan);
        Op op = newOp("build", request);
        op.buildBlock = block;
        op.buildX = x;
        op.buildY = y;
        int timeoutTicks = request.has("timeoutTicks")
                ? Math.max(0, Math.min(7200, request.getInt("timeoutTicks", 1200))) : 1200;
        op.timeoutTick = timeoutTicks > 0 ? currentTick() + timeoutTicks : 0;
        op.data = Jval.newObject()
                .put("block", block.name)
                .put("x", x).put("y", y).put("rotation", rotation)
                .put("queued", true).put("built", false)
                .put("infiniteResources", infinite);
        return op.toJson();
    }

    static Object resolveConfig(Jval value) {
        if (value == null || value.isNull()) return null;
        if (value.isString()) {
            String name = value.asString();
            Item item = Vars.content.item(name);
            if (item != null) return item;
            Liquid liquid = Vars.content.liquid(name);
            if (liquid != null) return liquid;
            Block block = Vars.content.block(name);
            if (block != null) return block;
            return name;
        }
        if (value.isNumber()) return value.asInt();
        if (value.isBoolean()) return value.asBool();
        return value.asString();
    }

    private Jval createDeconstruct(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        int x = integer(request, "x");
        int y = integer(request, "y");
        if (!inBounds(x, y)) throw new ApiException(400, "out_of_bounds", "Tile is outside the map");
        Tile target = Vars.world.tile(x, y);
        if (target == null || target.block() == Blocks.air) {
            throw new ApiException(404, "building_not_found", "No building at " + x + "," + y);
        }
        if (target.build != null) {
            x = target.build.tileX();
            y = target.build.tileY();
            target = Vars.world.tile(x, y);
        }
        if (!Build.validBreak(assistant.team, x, y)) {
            throw new ApiException(422, "invalid_deconstruct", "Cannot deconstruct " + target.block().name + " at " + x + "," + y);
        }
        String blockName = target.block().name;
        assistant.addBuild(new BuildPlan(x, y));
        Op op = newOp("deconstruct", request);
        int timeoutTicks = request.has("timeoutTicks")
                ? Math.max(0, Math.min(7200, request.getInt("timeoutTicks", 1200))) : 1200;
        op.timeoutTick = timeoutTicks > 0 ? currentTick() + timeoutTicks : 0;
        op.targets = Jval.newArray().add(Jval.newObject().put("x", x).put("y", y));
        op.data = Jval.newObject().put("targets", op.targets).put("x", x).put("y", y).put("block", blockName);
        return op.toJson();
    }

    private Jval createMine(Jval request) throws ApiException {
        requireGame();
        requireAssistant();
        int x = integer(request, "x");
        int y = integer(request, "y");
        if (!inBounds(x, y)) throw new ApiException(400, "out_of_bounds", "Tile is outside the map");
        Tile target = Vars.world.tile(x, y);
        if (target == null) throw new ApiException(404, "tile_not_found", "Tile not found");
        Item drop = target.drop();
        if (drop == null) throw new ApiException(422, "not_mineable", "Tile has no mineable item");
        if (!assistant.canMine(drop)) {
            throw new ApiException(422, "not_mineable", "Assistant cannot mine " + drop.name);
        }
        float distance = (float) Math.hypot(target.worldx() - assistant.x, target.worldy() - assistant.y);
        if (distance > assistant.type.mineRange) {
            throw new ApiException(422, "out_of_range", "Target tile is outside mineRange");
        }
        int until = request.has("untilAmount") ? Math.max(1, request.getInt("untilAmount", 1)) : 1;
        int timeoutTicks = request.has("timeoutTicks")
                ? Math.max(0, Math.min(7200, request.getInt("timeoutTicks", 1200))) : 1200;
        cancelOps(new String[]{"move_to", "follow", "attack", "mine", "repair"}, "superseded", "Superseded by a newer mine");
        if (controller != null) controller.stop();
        assistant.mineTile(target);
        assistant.mineTimer(0f);
        Op op = newOp("mine", request);
        op.mineTile = target;
        op.mineItem = drop;
        op.mineStartAmount = assistant.stack == null ? 0 : assistant.stack.amount;
        op.mineTargetAmount = until;
        op.timeoutTick = timeoutTicks > 0 ? currentTick() + timeoutTicks : 0;
        op.data = Jval.newObject().put("x", x).put("y", y).put("item", drop.name).put("untilAmount", until);
        return op.toJson();
    }

    private void updateOps() {
        long tick = currentTick();
        boolean indexed = false;
        for (Op op : snapshotOps()) {
            if (!isActive(op)) continue;
            try {
                switch (op.kind) {
                    case "move_to":
                        updateMove(op, tick);
                        break;
                    case "build":
                        updateBuildOp(op, tick);
                        break;
                    case "deconstruct":
                        updateDeconstruct(op, tick);
                        break;
                    case "deconstruct_area":
                        updateDeconstructArea(op, tick);
                        break;
                    case "mine":
                        updateMine(op, tick);
                        break;
                    case "attack":
                        updateAttack(op, tick);
                        break;
                    case "follow":
                        updateFollow(op, tick);
                        break;
                    case "schematic_place":
                    case "build_batch":
                        if (!indexed && assistant != null) {
                            for (BuildPlan plan : assistant.plans()) pendingBuilds.add(plan);
                            indexed = true;
                        }
                        updateBuildPlans(op, tick);
                        break;
                    case "repair":
                        updateRepair(op, tick);
                        break;
                    case "repair_area":
                        updateRepairArea(op, tick);
                        break;
                    case "pickup_payload":
                        updatePickupPayload(op, tick);
                        break;
                    case "drop_payload":
                        updateDropPayload(op, tick);
                        break;
                    default:
                        break;
                }
            } catch (Throwable error) {
                Log.err("[minductor] op update failed: " + op.id, error);
                removePendingPlans(op);
                finishOp(op, "failed", "internal_error", String.valueOf(error.getMessage()), op.data);
            }
        }
        if (indexed) pendingBuilds.clear();
    }

    private void updateMove(Op op, long tick) {
        if (assistant == null || assistant.dead || !assistant.isValid()) {
            finishOp(op, "failed", "assistant_lost", "Assistant is no longer available", op.data);
            return;
        }
        float targetPxX = op.targetX * Vars.tilesize;
        float targetPxY = op.targetY * Vars.tilesize;
        float distance = (float) Math.hypot(assistant.x - targetPxX, assistant.y - targetPxY);
        if (distance <= op.tolerance * Vars.tilesize) {
            if (controller != null) controller.stop();
            finishOp(op, "done", null, null, Jval.newObject()
                    .put("x", round2(tile(assistant.x)))
                    .put("y", round2(tile(assistant.y)))
                    .put("distance", round2(tile(distance))));
            return;
        }
        if (op.timeoutTick > 0 && tick >= op.timeoutTick) {
            if (controller != null) controller.stop();
            finishOp(op, "failed", "timeout", "Move did not reach the target in time", op.data);
            return;
        }
        if (op.startDistance > 0f) {
            float progress = 1f - distance / op.startDistance;
            emitProgress(op, Math.max(0f, Math.min(0.99f, progress)));
        }
    }

    private BuildPlan findPlan(int x, int y, Block block) {
        if (assistant == null) return null;
        for (BuildPlan plan : assistant.plans()) {
            if (plan.x == x && plan.y == y && (block == null || plan.block == block)) return plan;
        }
        return null;
    }

    private void updateBuildOp(Op op, long tick) {
        if (op.buildBlock == null) return;
        if (!inBounds(op.buildX, op.buildY)) {
            finishOp(op, "failed", "out_of_bounds", "Build target is outside the map", op.data);
            return;
        }
        Tile tile = Vars.world.tile(op.buildX, op.buildY);
        if (tile != null && tile.block() == op.buildBlock) {
            finishOp(op, "done", null, null, Jval.newObject()
                    .put("block", op.buildBlock.name)
                    .put("x", op.buildX).put("y", op.buildY)
                    .put("queued", false).put("built", true));
            return;
        }
        BuildPlan active = findPlan(op.buildX, op.buildY, op.buildBlock);
        if (active != null) {
            if (op.timeoutTick > 0 && tick >= op.timeoutTick) {
                if (assistant != null) assistant.removeBuild(op.buildX, op.buildY, false);
                finishOp(op, "failed", "timeout", "Build did not finish in time", op.data);
                return;
            }
            emitProgress(op, Math.max(0f, Math.min(0.99f, active.progress)));
            return;
        }
        // A construction site still counts as in progress.
        if (tile != null && tile.block() != null && "construct".equals(tile.block().name)) {
            emitProgress(op, 0.5f);
            return;
        }
        if (op.timeoutTick > 0 && tick >= op.timeoutTick) {
            finishOp(op, "failed", "timeout", "Build did not finish in time", op.data);
            return;
        }
        boolean anyPlanNear = false;
        if (assistant != null) {
            for (BuildPlan plan : assistant.plans()) {
                if (plan.x == op.buildX && plan.y == op.buildY) {
                    anyPlanNear = true;
                    break;
                }
            }
        }
        if (!anyPlanNear) {
            finishOp(op, "failed", "build_dropped", "Build plan was dropped by the game", op.data);
        }
    }

    private void updateDeconstruct(Op op, long tick) {
        if (op.targets == null) return;
        boolean remaining = false;
        boolean dropped = false;
        for (Jval target : op.targets.asArray()) {
            int x = target.getInt("x", 0);
            int y = target.getInt("y", 0);
            if (!inBounds(x, y)) continue;
            Tile tile = Vars.world.tile(x, y);
            if (tile != null && tile.block() != Blocks.air) {
                remaining = true;
                if (findPlan(x, y, null) == null) {
                    dropped = true;
                    break;
                }
            }
        }
        if (dropped) {
            finishOp(op, "failed", "deconstruct_dropped", "Deconstruct plan was dropped by the game", op.data);
        } else if (!remaining) {
            finishOp(op, "done", null, null, Jval.newObject()
                    .put("deconstructed", true)
                    .put("targets", op.targets));
        } else if (op.timeoutTick > 0 && tick >= op.timeoutTick) {
            finishOp(op, "failed", "timeout", "Deconstruct did not finish in time", op.data);
        } else {
            emitProgress(op, 0.5f);
        }
    }

    private void updateMine(Op op, long tick) {
        if (assistant == null || assistant.dead || !assistant.isValid()) {
            finishOp(op, "failed", "assistant_lost", "Assistant is no longer available", op.data);
            return;
        }
        if (assistant.mineTile != op.mineTile) {
            finishOp(op, "failed", "target_gone", "Mining target was cleared or changed", op.data);
            return;
        }
        int amount = (assistant.stack != null && assistant.stack.item == op.mineItem)
                ? assistant.stack.amount : 0;
        int mined = amount - op.mineStartAmount;
        if (mined >= op.mineTargetAmount) {
            assistant.mineTile(null);
            finishOp(op, "done", null, null, Jval.newObject()
                    .put("item", op.mineItem.name)
                    .put("amount", mined));
            return;
        }
        if (op.timeoutTick > 0 && tick >= op.timeoutTick) {
            assistant.mineTile(null);
            finishOp(op, "failed", "timeout", "Mining did not finish in time", op.data);
            return;
        }
        emitProgress(op, Math.max(0f, Math.min(0.99f, (float) mined / (float) op.mineTargetAmount)));
    }

    private void updateAttack(Op op, long tick) {
        if (assistant == null || assistant.dead || !assistant.isValid()) {
            finishOp(op, "failed", "assistant_lost", "Assistant is no longer available", op.data);
            return;
        }
        String kind = op.attackTargetKind == null ? "position" : op.attackTargetKind;
        if ("unit".equals(kind)) {
            Unit target = op.targetUnit;
            if (target == null || target.dead || !target.isValid()) {
                if (controller != null) controller.stopShooting();
                finishOp(op, "done", null, null, Jval.newObject()
                        .put("target", "unit")
                        .put("destroyed", true)
                        .put("unitId", target == null ? -1 : target.id));
                return;
            }
            if (op.timeoutTick > 0 && tick >= op.timeoutTick) {
                if (controller != null) controller.stopShooting();
                finishOp(op, "failed", "timeout", "Attack did not destroy the target in time", op.data);
            }
        } else if ("building".equals(kind)) {
            Building target = op.targetBuilding;
            if (target == null || target.dead || target.health <= 0f || !target.isValid()) {
                if (controller != null) controller.stopShooting();
                finishOp(op, "done", null, null, Jval.newObject()
                        .put("target", "building")
                        .put("destroyed", true)
                        .put("buildingId", target == null ? -1 : target.id));
                return;
            }
            if (op.timeoutTick > 0 && tick >= op.timeoutTick) {
                if (controller != null) controller.stopShooting();
                finishOp(op, "failed", "timeout", "Attack did not destroy the target in time", op.data);
            }
        } else if (op.timeoutTick > 0 && tick >= op.timeoutTick) {
            if (controller != null) controller.stopShooting();
            finishOp(op, "done", null, null, Jval.newObject()
                    .put("target", "position")
                    .put("x", op.attackX)
                    .put("y", op.attackY)
                    .put("durationTicks", tick - op.attackStartedTick));
        }
    }

    private void updateFollow(Op op, long tick) {
        if (assistant == null || assistant.dead || !assistant.isValid()) {
            finishOp(op, "failed", "assistant_lost", "Assistant is no longer available", op.data);
            return;
        }
        Unit target = op.targetUnit;
        if (target == null || target.dead || !target.isValid()) {
            if (controller != null) controller.stop();
            finishOp(op, "failed", "target_gone", "Follow target is no longer available", op.data);
            return;
        }
        if (op.timeoutTick > 0 && tick >= op.timeoutTick) {
            if (controller != null) controller.stop();
            finishOp(op, "failed", "timeout", "Follow timed out", op.data);
        }
    }

    private void emitProgress(Op op, float progress) {
        op.progress = progress;
        op.updatedAt = System.currentTimeMillis();
        if (progress - op.lastEmittedProgress >= 0.15f && progress < 0.999f) {
            op.lastEmittedProgress = progress;
            addEvent("op.progress", Jval.newObject()
                    .put("opId", op.id)
                    .put("kind", op.kind)
                    .put("progress", round2(progress)));
        }
    }

    private void stopOpWork(Op op) {
        switch (op.kind) {
            case "move_to":
                if (controller != null) controller.stop();
                break;
            case "attack":
                if (controller != null) controller.stopShooting();
                break;
            case "follow":
                if (controller != null) controller.stop();
                break;
            case "repair":
            case "repair_area":
                if (controller != null) controller.stop();
                break;
            case "pickup_payload":
            case "drop_payload":
                if (controller != null) controller.stop();
                break;
            case "mine":
                if (assistant != null && assistant.mineTile == op.mineTile) {
                    assistant.mineTile(null);
                    assistant.mineTimer(0f);
                }
                break;
            case "build_batch":
            case "schematic_place":
                removePendingPlans(op);
                break;
            case "build":
                if (assistant != null) assistant.removeBuild(op.buildX, op.buildY, false);
                break;
            case "deconstruct":
            case "deconstruct_area":
                if (assistant != null && op.targets != null) {
                    for (Jval target : op.targets.asArray()) {
                        assistant.removeBuild(target.getInt("x", 0), target.getInt("y", 0), false);
                    }
                }
                break;
            default:
                break;
        }
    }

    private void finishOp(Op op, String status, String code, String message, Jval data) {
        op.buildPlans = null;
        op.builder = null;
        op.status = status;
        op.updatedAt = System.currentTimeMillis();
        if ("done".equals(status)) op.progress = 1f;
        if (code != null) op.errorCode = code;
        if (message != null) op.errorMessage = message;
        if (data != null) op.data = data;
        Jval event = Jval.newObject()
                .put("opId", op.id)
                .put("kind", op.kind)
                .put("status", status)
                .put("progress", round2(op.progress));
        if (code != null) event.put("code", code);
        if (message != null) event.put("message", message);
        addEvent("op." + status, event);
    }

    // ------------------------------------------------------------------
    // Events
    // ------------------------------------------------------------------

    private static final class Event {
        final long seq;
        final String type;
        final Jval payload;
        final String line;

        Event(long seq, String type, Jval payload) {
            this.seq = seq;
            this.type = type;
            this.payload = payload;
            this.line = payload.toString(Jval.Jformat.plain);
        }
    }

    private void addEvent(String type, Jval data) {
        long seq;
        Event event;
        synchronized (eventLock) {
            seq = ++eventSeq;
            long tickValue = lastTick;
            if (tickValue < 0) {
                try {
                    tickValue = (long) Vars.state.tick;
                } catch (Throwable ignored) {
                }
            }
            Jval payload = Jval.newObject()
                    .put("seq", seq)
                    .put("ts", System.currentTimeMillis())
                    .put("tick", tickValue)
                    .put("type", type)
                    .put("data", data == null ? Jval.newObject() : data);
            event = new Event(seq, type, payload);
            events.add(event);
            while (events.size() > MAX_EVENTS) {
                events.remove(0);
            }
            oldestEventSeq = events.get(0).seq;
            eventLock.notifyAll();
        }
    }

    private static Set<String> parseTypes(String raw) {
        if (raw == null || raw.trim().isEmpty()) return null;
        Set<String> result = new HashSet<>();
        for (String part : raw.split(",")) {
            String trimmed = part.trim();
            if (!trimmed.isEmpty()) result.add(trimmed);
        }
        return result.isEmpty() ? null : result;
    }

    private static boolean matches(Set<String> types, String type) {
        if (types == null) return true;
        for (String pattern : types) {
            if (pattern.equals("*") || pattern.equals(type)) return true;
            if (pattern.endsWith("*") && type.startsWith(pattern.substring(0, pattern.length() - 1))) return true;
        }
        return false;
    }

    public long latestSeq() {
        synchronized (eventLock) {
            return eventSeq;
        }
    }

    public Jval eventsBatch(long since, String typesRaw, long timeoutMs, int maxEvents) {
        Set<String> types = parseTypes(typesRaw);
        int max = Math.max(1, Math.min(maxEvents <= 0 ? 100 : maxEvents, 500));
        long deadline = System.currentTimeMillis() + Math.max(0, Math.min(timeoutMs, 30000));
        synchronized (eventLock) {
            long cursor = since < 0 ? eventSeq : since;
            while (true) {
                List<Event> matched = new ArrayList<>();
                for (Event event : events) {
                    if (event.seq > cursor && matches(types, event.type)) {
                        matched.add(event);
                        if (matched.size() > max) break;
                    }
                }
                long now = System.currentTimeMillis();
                if (!matched.isEmpty() || now >= deadline) {
                    Jval array = Jval.newArray();
                    int limit = Math.min(matched.size(), max);
                    for (int i = 0; i < limit; i++) array.add(matched.get(i).payload);
                    long oldest = oldestEventSeq;
                    boolean gap = oldest > 0 && cursor < oldest - 1;
                    return Jval.newObject()
                            .put("latestSeq", eventSeq)
                            .put("oldestSeq", oldest)
                            .put("since", cursor)
                            .put("gap", gap)
                            .put("count", limit)
                            .put("more", matched.size() > max)
                            .put("events", array);
                }
                try {
                    eventLock.wait(Math.max(1L, Math.min(deadline - now, 1000L)));
                } catch (InterruptedException interrupted) {
                    Thread.currentThread().interrupt();
                    return Jval.newObject()
                            .put("latestSeq", eventSeq)
                            .put("oldestSeq", oldestEventSeq)
                            .put("since", cursor)
                            .put("gap", false)
                            .put("count", 0)
                            .put("more", false)
                            .put("events", Jval.newArray());
                }
            }
        }
    }

    /**
     * Streams NDJSON events for an HTTP exchange. The output stream is closed by the caller.
     */
    public void streamEvents(java.io.OutputStream out, long since, String typesRaw,
                             long heartbeatMs, long maxMillis) throws IOException {
        Set<String> types = parseTypes(typesRaw);
        java.io.BufferedWriter writer = new java.io.BufferedWriter(
                new java.io.OutputStreamWriter(out, StandardCharsets.UTF_8));
        long cursor;
        boolean gapSent = false;
        long lastWrite = System.currentTimeMillis();
        long started = lastWrite;
        synchronized (eventLock) {
            cursor = since < 0 ? eventSeq : since;
        }
        try {
            while (true) {
                List<Event> batch = new ArrayList<>();
                long latest;
                long oldest;
                synchronized (eventLock) {
                    for (Event event : events) {
                        if (event.seq > cursor && matches(types, event.type)) batch.add(event);
                    }
                    latest = eventSeq;
                    oldest = oldestEventSeq;
                }
                if (!gapSent && oldest > 0 && cursor < oldest - 1) {
                    Jval gap = Jval.newObject()
                            .put("seq", oldest - 1)
                            .put("ts", System.currentTimeMillis())
                            .put("tick", lastTick)
                            .put("type", "stream.gap")
                            .put("data", Jval.newObject()
                                    .put("oldestSeq", oldest)
                                    .put("requestedSince", cursor));
                    writer.write(gap.toString(Jval.Jformat.plain));
                    writer.write('\n');
                    writer.flush();
                    cursor = oldest - 1;
                    gapSent = true;
                    lastWrite = System.currentTimeMillis();
                    continue;
                }
                if (!batch.isEmpty()) {
                    for (Event event : batch) {
                        if (event.seq <= cursor) continue;
                        writer.write(event.line);
                        writer.write('\n');
                        cursor = event.seq;
                    }
                    writer.flush();
                    lastWrite = System.currentTimeMillis();
                    continue;
                }
                if (cursor < latest) cursor = latest;
                long now = System.currentTimeMillis();
                if (maxMillis > 0 && now - started >= maxMillis) return;
                if (heartbeatMs > 0 && now - lastWrite >= heartbeatMs) {
                    Jval heartbeat = Jval.newObject()
                            .put("seq", latest)
                            .put("ts", now)
                            .put("tick", lastTick)
                            .put("type", "heartbeat")
                            .put("data", Jval.newObject());
                    writer.write(heartbeat.toString(Jval.Jformat.plain));
                    writer.write('\n');
                    writer.flush();
                    lastWrite = now;
                }
                long waitMs = 500;
                if (heartbeatMs > 0) waitMs = Math.min(waitMs, Math.max(1, heartbeatMs - (System.currentTimeMillis() - lastWrite)));
                if (maxMillis > 0) waitMs = Math.min(waitMs, Math.max(1, maxMillis - (System.currentTimeMillis() - started)));
                synchronized (eventLock) {
                    boolean hasNew = false;
                    for (Event event : events) {
                        if (event.seq > cursor && matches(types, event.type)) {
                            hasNew = true;
                            break;
                        }
                    }
                    if (!hasNew) eventLock.wait(Math.max(1, waitMs));
                }
            }
        } catch (InterruptedException interrupted) {
            Thread.currentThread().interrupt();
        }
    }
}
