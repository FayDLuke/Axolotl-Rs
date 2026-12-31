"""Extract vanilla stack rules from PowerNukkitX (LGPL-3.0, see POWERNUKKITX.md)."""
import json
from pathlib import Path
import re
import subprocess
import sys

REVISION = "9ac06e126a6d6d3788d0ec25e3d76aa34abf4876"
root = Path(sys.argv[1])
assert subprocess.check_output(["git", "-C", root, "rev-parse", "HEAD"]).decode().strip() == REVISION
src = root / "src/main/java/org/powernukkitx"
classes = {p.stem: p.read_text() for p in (src / "item").rglob("*.java")}
names = dict(re.findall(r'String (\w+) = "(minecraft:\w+)"', classes["ItemID"]))
registry = (src / "registry/ItemRegistry.java").read_text()


def limit(cls):
    # Vanilla definitions inherit the base definition unless a subclass overrides it.
    while cls in classes:
        if cls == "ItemBucket":
            return 1  # empty bucket handled separately
        code = classes[cls]
        value = re.search(r'int getMaxStackSize\(\)\s*\{\s*return (\d+);|\.maxStackSize\((\d+)\)', code)
        if value:
            return int(value[1] or value[2])
        parent = re.search(r'class \w+ extends (\w+)', code)
        if not parent:
            break
        cls = parent[1]
    return 64


sizes = {names[key]: limit(cls) for key, cls in re.findall(r'register\((\w+), (\w+)\.class\)', registry)
         if key in names}
assert len(sizes) > 500 and sizes["minecraft:bow"] == 1 and sizes["minecraft:snowball"] == 16
sizes["minecraft:bucket"] = 16
assert ".maxStackSize(1)" in (src / "block/BlockUndyedShulkerBox.java").read_text()
sizes["minecraft:undyed_shulker_box"] = 1
out = Path(__file__).resolve().parents[1] / "protocol/2259/pnx_stacks.json"
out.write_text(json.dumps({k: v for k, v in sizes.items() if v != 64}, sort_keys=True, indent=2) + "\n")
