package minductor;

import arc.math.geom.Vec2;
import mindustry.entities.units.UnitController;
import mindustry.gen.Unit;

/**
 * Minimal unit controller used by the agent body.
 * Movement targets are expected in world pixels (tile * Vars.tilesize).
 */
public final class AssistantController implements UnitController {
    private Unit unit;
    private volatile Vec2 target;

    public AssistantController(Unit unit) {
        this.unit = unit;
    }

    @Override
    public void unit(Unit unit) {
        this.unit = unit;
    }

    @Override
    public Unit unit() {
        return unit;
    }

    public void setTarget(float px, float py) {
        target = new Vec2(px, py);
    }

    public Vec2 target() {
        return target;
    }

    public void stop() {
        target = null;
        Unit current = unit;
        if (current != null && !current.dead) {
            current.moveAt(new Vec2());
            if (current.vel() != null) current.vel().setZero();
        }
    }

    @Override
    public void updateUnit() {
        Unit current = unit;
        if (current == null || current.dead) return;
        Vec2 destination = target;
        if (destination == null) {
            current.moveAt(new Vec2());
            if (current.vel() != null) current.vel().setZero();
            return;
        }
        float dx = destination.x - current.x;
        float dy = destination.y - current.y;
        float distance = (float) Math.hypot(dx, dy);
        if (distance < 1f) {
            current.moveAt(new Vec2());
            if (current.vel() != null) current.vel().setZero();
            return;
        }
        float speed = Math.max(0.05f, current.speed());
        current.moveAt(new Vec2(dx, dy).limit(speed));
    }

    @Override
    public void removed(Unit unit) {
        this.unit = null;
    }
}
