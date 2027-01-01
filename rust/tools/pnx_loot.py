"""Extract static Overworld chest rolls from PowerNukkitX. See POWERNUKKITX.md."""
import json
from pathlib import Path
import re
import subprocess
import sys
import zlib

revision = "9ac06e126a6d6d3788d0ec25e3d76aa34abf4876"
base = "src/main/java/org/powernukkitx/level/"
out = Path(__file__).resolve().parents[1] / "protocol/2259"
items = json.loads((out / "vanilla.json").read_text())
tables = {}


def source(path):
    return subprocess.check_output(["git", "-C", sys.argv[1], "show",
                                    f"{revision}:{base}{path}.java"], text=True)


def entries(body):
    result = []
    for args in re.findall(r"(?:new ItemEntry|item)\(([^)]+)\)", body):
        name, *fields = (part.strip() for part in args.split(","))
        name = name.split(".")[-1].lower()
        # Keep the original weight as an empty roll for entries that require
        # custom metadata or are absent from the protocol's item registry.
        if len(fields) == 5:
            fields.pop()
            name = "air"
        if not fields or not fields[-1].isdigit():
            continue
        if len(fields) > 1 and fields[0] != "0":
            name = "air"
        if "minecraft:" + name not in items:
            name = "air"
        upper = int(fields[1]) if len(fields) >= 3 else 1
        lower = int(fields[2]) if len(fields) >= 4 else 1
        lower, upper = sorted((lower, upper))
        result.append([name, lower, upper, int(fields[-1])])
    assert result and all(0 < lo <= hi and weight > 0 for _, lo, hi, weight in result), (name, result)
    return result


village = source("generator/object/structures/jigsaw/village/VillageStructure")
for name, low, high, body in re.findall(
    r"VillageChestLoot (\w+) = create\(\w+, (\d+), (\d+),(.+?)\);", village, re.S
):
    tables[name] = [[int(low), int(high), entries(body)]]

paths = [
    "loot/VanillaLootTables",
    "generator/populator/generic/PopulatorRuinedPortal",
    *("generator/populator/normal/" + name + "Populator" for name in
      ("Igloo", "PillagerOutpost", "Shipwreck", "OceanRuin")),
    *("generator/object/structures/" + name for name in
      ("ObjectJungleTemple", "ObjectDesertPyramid", "ObjectSwampHut", "MineshaftPieces",
       "WoodlandMansionPieces", "jigsaw/trialchambers/TrialChambersStructure")),
]
for path in paths:
    parts = re.split(r"class (\w+) extends RandomizableContainer", source(path))
    for kind, code in zip(parts[1::2], parts[2::2]):
        name = path.split("/")[-1] + "." + kind
        pools = []
        for body, first, second in re.findall(
            r"PoolBuilder \w+ = new PoolBuilder\(\)(.+?)new RollEntry\((\d+), (?:(\d+), )?", code, re.S
        ):
            lo, hi = sorted([int(first), int(second or first)])
            pools.append([lo, hi, entries(body)])
        if pools:
            tables[name] = pools

data = json.dumps(tables, sort_keys=True, separators=(",", ":"))
(out / "pnx_loot.zlib").write_bytes(zlib.compress(data.encode(), 9))
