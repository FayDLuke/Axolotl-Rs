"""Rebuild the normal generator's spline and biome tables from PowerNukkitX.
Use a clean checkout of the pinned revision and Java 21 (offline only).
See rust/POWERNUKKITX.md for attribution and license.
"""
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import zlib

root = Path(sys.argv[1])
rev = "9ac06e126a6d6d3788d0ec25e3d76aa34abf4876"
base = "src/main/java/org/powernukkitx/level/"


def source(name):
    return subprocess.check_output(
        ["git", "-C", root, "show", f"{rev}:{base}{name}.java"], text=True
    )


def splines(kind):
    code = source("generator/densityfunction/Density" + kind).replace("DensityCommon.", "")
    code = code[code.index("private static DensityFunction "):]
    axes = ["continents", "erosion", "ridges", "ridgesFolded"]
    indices = {}
    nodes = []
    for name, axis, body in re.findall(
        r"(?:DensityFunction (\w+) =|return) spline\((\w+),(.*?)\);", code, re.S
    ):
        points = []
        for entry in re.findall(r"p\(([^)]+)\)", body):
            x, value, slope = [part.strip() for part in entry.split(",")]
            child = indices.get(value)
            points.append([float(x), float(value) if child is None else 0, float(slope), child])
        assert len(points) == body.count("p(") >= 2
        assert all(a[0] < b[0] for a, b in zip(points, points[1:]))
        indices[name] = len(nodes)
        nodes.append([axes.index(axis), points])
    assert indices[""] == len(nodes) - 1 and len(nodes) == code.count("spline(")
    return nodes


def biomes():
    # Run only the pure decision methods. Weirdness has 13 slices, with a
    # further sign test in the valley. Java is not required on the server.
    picker = source("generator/biome/OverworldBiomePicker")
    ids = source("biome/BiomeID").split("{", 1)[1].rsplit("}", 1)[0]
    constants = picker[picker.index("public static final int"):picker.index("private final Level")]
    methods = picker[picker.index("protected int getNonInlandBiome"):]
    code = "class Table {\n" + constants + ids + """
    public static void main(String[] args) {
        Table table = new Table();
        for (int c=0;c<7;c++) for (int t=0;t<5;t++) for (int h=0;h<5;h++)
            for (int e=0;e<7;e++) for (float w : new float[]{
                -1,-.85f,-.65f,-.5f,-.3f,-.1f,-.01f,.01f,.1f,.3f,.5f,.65f,.85f,1}) {
                int id = c == 0 ? table.MUSHROOM_ISLAND :
                    c < 3 ? table.getNonInlandBiome(t,c) : table.getInlandBiome(t,h,c,e,w);
                System.out.write(id);
            }
        System.out.flush();
    }
    """ + methods
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp, "Table.java")
        path.write_text(code)
        data = subprocess.check_output(["java", path])
    assert len(data) == 7 * 5 * 5 * 7 * 14
    return list(data)


data = [biomes(), *map(splines, ("Offset", "Factor", "Jaggedness"))]
out = Path(__file__).resolve().parents[1] / "protocol/2259/pnx_world.zlib"
out.write_bytes(zlib.compress(json.dumps(data, separators=(",", ":")).encode(), 9))
