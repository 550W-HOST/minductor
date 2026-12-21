package minductor;

import arc.math.geom.Vec2;
import mindustry.entities.units.UnitController;
import mindustry.gen.Building;
import mindustry.gen.Unit;
import mindustry.type.Weapon;

/**
 * Unit controller for the agent body. Targets are in world pixels
 * (tile coordinates * Vars.tilesize). At most one behaviour is active at a
 * time: attack, follow, or move-to.
 */
public final class AssistantController implements UnitController {
    private Unit unit;
    private volatile Vec2 target;
    private volatile Unit followTarget;
    private volatile float followDistancePx = 48f;
    private volatile Unit attackUnit;
    private volatile Building attackBuilding;
    private volatile Vec2 attackPosition;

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
        clearFollowAndAttack();
        target = new Vec2(px, py);
    }

    public Vec2 target() {
        return target;
    }

    public void follow(Unit next, float distancePx) {
        clearFollowAndAttack();
        target = null;
        followTarget = next;
        followDistancePx = Math.max(8f, distancePx);
    }

    public Unit followTarget() {
        return followTarget;
    }

    public void attackUnit(Unit next) {
        clearFollowAndAttack();
        target = null;
        attackUnit = next;
    }

    public void attackBuilding(Building next) {
        clearFollowAndAttack();
        target = null;
        attackBuilding = next;
    }

    public void attackPosition(float px, float py) {
        clearFollowAndAttack();
        target = null;
        attackPosition = new Vec2(px, py);
    }

    public Unit attackUnit() {
        return attackUnit;
    }

    public Building attackBuilding() {
        return attackBuilding;
    }

    public Vec2 attackPosition() {
        return attackPosition;
    }

    private void clearFollowAndAttack() {
        followTarget = null;
        attackUnit = null;
        attackBuilding = null;
        attackPosition = null;
    }

    public void stop() {
        target = null;
        clearFollowAndAttack();
        halt();
    }

    public void stopShooting() {
        attackUnit = null;
        attackBuilding = null;
        attackPosition = null;
        Unit current = unit;
        if (current != null && !current.dead) current.isShooting = false;
        halt();
    }

    private void halt() {
        Unit current = unit;
        if (current == null || current.dead) return;
        current.moveAt(new Vec2());
        if (current.vel() != null) current.vel().setZero();
        current.isShooting = false;
    }

    @Override
    public void updateUnit() {
        Unit current = unit;
        if (current == null || current.dead) return;

        if (updateAttack(current)) return;
        if (updateFollow(current)) return;

        Vec2 destination = target;
        if (destination == null) {
            halt();
            return;
        }
        float dx = destination.x - current.x;
        float dy = destination.y - current.y;
        float distance = (float) Math.hypot(dx, dy);
        if (distance < 1f) {
            halt();
            return;
        }
        current.isShooting = false;
        current.moveAt(new Vec2(dx, dy).limit(Math.max(0.05f, current.speed())));
    }

    private boolean updateFollow(Unit current) {
        Unit followed = followTarget;
        if (followed == null) return false;
        if (followed.dead || !followed.isValid()) {
            followTarget = null;
            return false;
        }
        float dx = followed.x - current.x;
        float dy = followed.y - current.y;
        float distance = (float) Math.hypot(dx, dy);
        current.isShooting = false;
        if (distance <= followDistancePx) {
            halt();
            return true;
        }
        current.moveAt(new Vec2(dx, dy).limit(Math.max(0.05f, current.speed())));
        return true;
    }

    private boolean updateAttack(Unit current) {
        Unit targetUnit = attackUnit;
        Building targetBuilding = attackBuilding;
        Vec2 position = attackPosition;
        float tx;
        float ty;
        if (targetUnit != null) {
            if (targetUnit.dead || !targetUnit.isValid()) {
                attackUnit = null;
                return false;
            }
            tx = targetUnit.x;
            ty = targetUnit.y;
        } else if (targetBuilding != null) {
            if (targetBuilding.dead || targetBuilding.health <= 0f || !targetBuilding.isValid()) {
                attackBuilding = null;
                return false;
            }
            tx = targetBuilding.x();
            ty = targetBuilding.y();
        } else if (position != null) {
            tx = position.x;
            ty = position.y;
        } else {
            return false;
        }

        float range = 24f;
        if (current.type != null && current.type.weapons != null) {
            for (Weapon weapon : current.type.weapons) {
                if (weapon != null) range = Math.max(range, weapon.range());
            }
        }
        float dx = tx - current.x;
        float dy = ty - current.y;
        float distance = (float) Math.hypot(dx, dy);
        current.aimX = tx;
        current.aimY = ty;
        current.isShooting = distance <= range * 1.1f;
        if (distance > Math.max(8f, range * 0.8f)) {
            current.moveAt(new Vec2(dx, dy).limit(Math.max(0.05f, current.speed())));
        } else {
            current.moveAt(new Vec2());
            if (current.vel() != null) current.vel().setZero();
        }
        return true;
    }

    @Override
    public void removed(Unit unit) {
        this.unit = null;
    }
}
