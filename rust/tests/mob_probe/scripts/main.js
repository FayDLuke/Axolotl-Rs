// Opt-in measurements for a disposable BDS world. The operator loads the
// test column and triggers the command. Only remove entities we created.
import { system, world } from "@minecraft/server";

const farm = ["cow", "pig", "sheep", "chicken"];
const undead = ["zombie", "husk", "drowned"];
const others = ["skeleton", "stray", "creeper", "spider", "cave_spider"];

function measure(dimension, name, baby, index, retry = 0) {
    const options = baby
        ? { spawnEvent: farm.includes(name) ? "minecraft:entity_born" : "minecraft:as_baby" }
        : {};
    const entity = dimension.spawnEntity("minecraft:" + name, {
        x: 0.5 + (index % 5) * 3, y: 240, z: 0.5 + Math.floor(index / 5) * 3,
    }, options);
    system.runTimeout(() => {
        try {
            if (entity.hasComponent("is_baby") !== baby) {
                if (retry < 5) measure(dimension, name, baby, index, retry + 1);
                else console.error("Unexpected age for " + name);
                return;
            }
            const box = entity.getAABB().extent;
            const round = n => Math.round(n * 1000) / 1000;
            console.warn("MOBREF " + JSON.stringify({
                name, baby,
                hp: entity.getComponent("health").defaultValue,
                width: round(box.x * 2),
                height: round(box.y * 2),
                movement: round(entity.getComponent("movement").defaultValue),
            }));
        } finally {
            if (entity.isValid) entity.remove();
        }
    }, 4);
}

system.afterEvents.scriptEventReceive.subscribe(event => {
    if (event.id !== "axolotl:measure_mobs") return;
    const dimension = world.getDimension("overworld");
    let index = 0;
    for (const name of [...farm, ...undead, ...others]) {
        measure(dimension, name, false, index++);
        if (!others.includes(name)) measure(dimension, name, true, index++);
    }
});
