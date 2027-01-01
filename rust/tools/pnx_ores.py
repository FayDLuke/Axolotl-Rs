"""Extract inherited Overworld ore rules at the pinned PowerNukkitX revision."""
import json
from pathlib import Path
import re
import subprocess
import sys

revision = "9ac06e126a6d6d3788d0ec25e3d76aa34abf4876"
package = "src/main/java/org/powernukkitx/level/generator/feature/ore/"


def git(*args):
    return subprocess.check_output(["git", "-C", sys.argv[1], *args], text=True)


def get(source, pattern):
    match = re.search(pattern, source)
    if match:
        return match[1]


classes = {}
for path in git("ls-tree", "--name-only", "-r", revision, package).splitlines():
    if path.endswith(".java"):
        classes[Path(path).stem] = git("show", revision + ":" + path)


def inherit(name):
    if name not in classes:
        return ""
    code = classes[name]
    return code + inherit(get(code, r"extends (\w+)"))


def rule(name):
    source = inherit(name)

    def prop(key):
        return get(source, r" " + key + r"\(\)\s*\{\s*return ([^;]+);")

    mineral = name.split("Ore")[0].lower()
    rock = mineral in ("granite", "diorite", "andesite", "gravel", "tuff", "dirt")
    variants = [mineral, mineral] if rock else [mineral + "_ore", "deepslate_" + mineral + "_ore"]
    if mineral == "infested":
        variants = ["infested_stone", "infested_deepslate"]
    return {
        "name": get(source, r'NAME = "([^"]+)"'),
        "states": variants,
        "stone_only": "extends AbstractOreUpperGeneratorFeature" in source,
        "count": int(prop("getClusterCount")),
        "size": int(prop("getClusterSize")),
        "low": int(prop("getMinHeight")),
        "high": int(prop("getMaxHeight")),
        "triangle": prop("getConcentration") == "ConcentrationType.TRIANGLE",
        "rare": prop("isRare") == "true",
        "skip_air": float(prop("getSkipAir").rstrip("fF")),
    }


rules = [rule(name) for name in classes if name.endswith("GenerationFeature")
         and "extends OreGeneratorFeature" in inherit(name)]
assert len(rules) == 30 and all(row["name"] for row in rules)
path = Path(__file__).resolve().parents[1] / "protocol/2259/pnx_ores.json"
path.write_text(json.dumps(rules, indent=2) + "\n")
