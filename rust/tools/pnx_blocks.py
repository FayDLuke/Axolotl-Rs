"""Extract inherited mining rules and compost probabilities from the pinned PNX Java sources."""
from functools import cache
import json
from pathlib import Path
import re
import subprocess
import sys

revision = "9ac06e126a6d6d3788d0ec25e3d76aa34abf4876"
root = Path(sys.argv[1])
assert subprocess.check_output(["git", "-C", root, "rev-parse", "HEAD"]).decode().strip() == revision
src = root / "src/main/java/org/powernukkitx"
output = Path(__file__).resolve().parents[1] / "protocol/2259"
vanilla = json.loads((output / "vanilla.json").read_text())
classes = {p.stem: p.read_text() for p in (src / "block").rglob("*.java")}
registry = (src / "registry/BlockRegistry.java").read_text()
ids = dict(re.findall(r'String (\w+) = "minecraft:(\w+)"', classes["BlockID"]))
items = dict(re.findall(r'String (\w+) = "minecraft:(\w+)"', (src / "item/ItemID.java").read_text()))
bases = {"SOLID": "BlockSolid", "FLOWABLE": "BlockFlowable", "TRANSPARENT": "BlockTransparent",
         "FALLABLE": "BlockFallable", "DEFAULT_DEFINITION": "Block"}
parents = {}
definitions = {}
for cls, text in classes.items():
    parent = re.search(r'class \w+\s+extends\s+(\w+)', text)
    if parent:
        parents[cls] = parent[1]
    for field, base, args in re.findall(
            r'static final BlockDefinition (\w+) = ([\w.]+)\.(?:toBuilder|builder)\(\)(.*?)\.build\(\)', text, re.S):
        definitions[cls, field] = (base, dict(re.findall(r'\.(\w+)\(([-.\w]+)\)', args)))


@cache
def rules(cls, field="DEFINITION"):
    if (cls, field) not in definitions:
        if cls in bases.values() and field == "DEFINITION":
            return rules(cls, next(k for k, v in bases.items() if v == cls))
        return rules(parents[cls], field) if cls in parents else {}
    base, values = definitions[cls, field]
    if base == "BlockDefinition":
        return values
    if "." in base:
        inherited = rules(*base.split("."))
    else:
        inherited = rules(bases[base], base)
    return inherited | values


blocks = {}
for key, cls in re.findall(r'register0\((\w+), (\w+)\.class\)', registry):
    name = ids[key]
    if "minecraft:" + name not in vanilla:
        continue
    rule = rules(cls)
    assert "hardness" in rule, (name, cls)
    hardness = float(rule["hardness"].rstrip("f"))
    tool = rule["toolType"].split("TYPE_")[-1].lower()
    tier = rule["toolTier"].split("TIER_")[-1].lower()
    # Some upstream builders pass a tool type to toolTier instead.
    if tier.startswith("itemtool.type_"):
        if tier == "itemtool.type_shovel":
            tool = "shovel"
        tier = "0"
    blocks[name] = [round(hardness * 100), tool, tier, rule["canHarvestWithHand"] == "true",
                    rule["canSilkTouch"] == "true"]

compost = {}
for kind, chance, values in re.findall(r'register(Items|Blocks)\((\d+),([^;]+)\);', classes["BlockComposter"]):
    for field in values.split(","):
        field = field.strip()
        name = (items if field.startswith("ItemID.") else ids)[field.split(".")[-1]]
        if "minecraft:" + name in vanilla:
            compost[name] = int(chance)

assert len(blocks) > 1100 and blocks["oak_planks"][:2] == [200, "axe"]
assert blocks["stone"][:4] == [150, "pickaxe", "wooden", False] and compost["cake"] == 100
for label, table in [("blocks", blocks), ("compost", compost)]:
    lines = [f'  "{key}": {json.dumps(value)}' for key, value in sorted(table.items())]
    (output / f"pnx_{label}.json").write_text("{\n" + ",\n".join(lines) + "\n}\n")
    print(label, len(table))

fuel = {}
for source, key, duration in re.findall(r'register0\((ItemID|BlockID)\.(\w+), (\d+)\)',
                                        (src / "registry/FuelRegistry.java").read_text()):
    name = (items if source == "ItemID" else ids).get(key)
    if name and "minecraft:" + name in vanilla:
        fuel[name] = int(duration)
(output / "pnx_fuel.json").write_text(json.dumps(fuel, sort_keys=True) + "\n")
