package axolotl.tools;

import org.powernukkitx.level.Level;
import org.powernukkitx.plugin.PluginBase;
import org.powernukkitx.scheduler.TaskHandler;

/**
 * Optional offline task for the original PNX server. Only requests chunks
 * through the server API. Placement, population and saving all belong to PNX.
 */
public final class PrepareOverworld extends PluginBase {
    private TaskHandler task;
    private int next;
    private int waiting;

    @Override
    public void onEnable() {
        int radius = Integer.getInteger("axolotl.pnx.radius", -1);
        if (radius < 0 || radius > 24) {
            getLogger().info("Inactive. Set -Daxolotl.pnx.radius=8 before -jar to prepare the default world.");
            return;
        }
        Level level = getServer().getDefaultLevel();
        if (level == null) {
            getLogger().error("No default Overworld loaded.");
            return;
        }
        var spawn = level.getSpawnLocation();
        int x = spawn.getChunkX() - radius;
        int z = spawn.getChunkZ() - radius;
        int width = 2 * radius + 1;
        next = waiting = 0;
        getLogger().info("Preparing " + width * width + " chunks of " + level.getFolderName());
        task = getServer().getScheduler().scheduleRepeatingTask(this,
            () -> prepare(level, x, z, width), 1);
    }

    private void prepare(Level level, int x, int z, int width) {
        try {
            if (next == width * width) {
                task.cancel();
                if (!level.save(true)) {
                    getLogger().error("PNX save failed. Do not import this run.");
                    return;
                }
                getLogger().info("Overworld saved. Type stop and wait for PNX to exit before importing.");
                return;
            }
            int cx = x + next % width;
            int cz = z + next / width;
            if (level.isChunkPopulated(cx, cz)) {
                next++;
                waiting = 0;
                if (next % width == 0) {
                    getLogger().info("Populated " + next + " of " + width * width);
                }
            } else if (waiting++ == 0) {
                level.generateChunk(cx, cz, true);
            } else if (waiting > 2400) {
                task.cancel();
                getLogger().error("PNX generation timed out at " + cx + ", " + cz);
            }
        } catch (RuntimeException error) {
            task.cancel();
            getLogger().error("PNX generation failed", error);
        }
    }

    @Override
    public void onDisable() {
        if (task != null) task.cancel();
    }
}
