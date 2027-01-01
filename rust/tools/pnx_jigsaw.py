"""Extract PNX village pool rules and build block-state lookup tables.

No structure templates are read or distributed. Run after registries.py.
"""
import io
import json
from pathlib import Path
import re
import struct
import subprocess
import sys
import zlib

OUT = Path(__file__).resolve().parents[1] / "protocol/2259"
REV = "9ac06e126a6d6d3788d0ec25e3d76aa34abf4876"
BASE = "src/main/java/org/powernukkitx/level/generator/object/structures/jigsaw/village/"
pools = {}
for style in ("Plains", "Desert", "Savanna", "Taiga", "Snowy"):
    source = subprocess.check_output(["git", "-C", sys.argv[1], "show",
        f"{REV}:{BASE}{style}VillageStructure.java"], text=True)
    source = re.sub(r"//[^\n]*|/\*.*?\*/", "", source, flags=re.S)
    rules = {}
    for name, body in re.findall(r'COLLECTION.put\("([^"]+)", pool\((.*?)\)\);', source, re.S):
        entries = re.findall(r'entry\("([^"]*)",\s*(\d+)\)', body)
        assert entries and body.count("entry(") == len(entries), name
        rules[name] = [key for key, weight in entries for _ in range(int(weight))]
    assert len(rules) == source.count("COLLECTION.put(")
    pools[style.lower()] = rules


def uint(f):
    value = 0
    for shift in range(0, 35, 7):
        b = f.read(1)[0]
        value |= (b & 127) << shift
        if b < 128:
            return value
    raise ValueError("invalid varint")


def text(f):
    return f.read(int.from_bytes(f.read(2), "little")).decode()


def compound(f):
    fields = {}
    while kind := f.read(1)[0]:
        key = text(f)
        if kind == 10:
            fields[key] = compound(f)
        elif kind == 8:
            fields[key] = text(f)
        else:
            fields[key] = f.read({1: 1, 3: 4, 4: 8}[kind])
    return fields


def string(s):
    raw = s.encode()
    return struct.pack("<H", len(raw)) + raw


def state_hash(name, props):
    # HashUtils.computeBlockStateHash uses LE NBT and sorted state names.
    if name == "minecraft:unknown":
        return -2
    b = bytearray(b"\x0a\0\0\x08\x04\0name" + string(name) + b"\x0a\x06\0states")
    for k, v in sorted(props.items()):
        if isinstance(v, str):
            b += b"\x08" + string(k) + string(v)
        else:
            b += bytes([{1: 1, 4: 3}[len(v)]]) + string(k) + v
    h = 2166136261
    for c in b + b"\0\0":
        h = ((h ^ c) * 16777619) & 0xffffffff
    return h if h < 2**31 else h - 2**32


def turn(name, properties):
    # Inverse (counterclockwise) state rotation for PNX ROTATE_90.
    rotated = {}
    dirs = ["north", "east", "south", "west"]
    for key, value in properties.items():
        k = key.removeprefix("minecraft:")
        if isinstance(value, str):
            if value in dirs and k in ("cardinal_direction", "facing_direction",
                                       "torch_facing_direction", "lever_direction"):
                value = dirs[dirs.index(value) - 1]
            elif k == "pillar_axis":
                value = {"x": "z", "z": "x"}.get(value, value)
            elif k == "lever_direction":
                value = value.replace("_east_west", "_TEMP").replace("_north_south", "_east_west").replace("_TEMP", "_north_south")
        else:
            n = int.from_bytes(value, "little")
            if k == "weirdo_direction" or k == "direction" and name.endswith("trapdoor"):
                n = [3, 2, 0, 1][n]
            elif k == "facing_direction" and n < 6:
                n = [0, 1, 4, 5, 3, 2][n]
            elif k in ("direction", "rotation") and n < 4:
                n = (n - 1) % 4
            elif k == "ground_sign_direction":
                n = (n - 4) % 16
            elif k == "rail_direction" and n < 10:
                n = [1, 0, 4, 5, 3, 2, 9, 6, 7, 8][n]
            elif k == "vine_direction_bits":
                n = ((n >> 1) | (n << 3)) & 15
            value = n.to_bytes(len(value), "little")
        for prefix in ("minecraft:connection_", "redstone_", "wall_connection_type_"):
            side = key.removeprefix(prefix)
            if side != key and side in dirs:
                key = prefix + dirs[dirs.index(side) - 1]
                break
        rotated[key] = value
    return rotated


states = {}
for file in ("states.zlib", "pnx_states.zlib"):
    raw = zlib.decompress((OUT / file).read_bytes())
    stream = io.BytesIO(raw)
    while stream.tell() < len(raw):
        index = uint(stream)
        entry = io.BytesIO(stream.read(uint(stream)))
        assert entry.read(3) == b"\x0a\0\0"
        tag = compound(entry)
        states[index] = (tag["name"], tag["states"])

by_hash = {state_hash(*state): i for i, state in states.items()}
assert len(states) == len(by_hash)
rows = []
for h, i in sorted(by_hash.items()):
    name, props = states[i]
    to = by_hash[state_hash(name, turn(name, props))]
    face = -1
    top = 0
    if name == "minecraft:jigsaw":
        face = int.from_bytes(props["facing_direction"], "little")
        top = int.from_bytes(props["rotation"], "little")
    if name in ("minecraft:structure_void", "minecraft:unknown", "minecraft:structure_block"):
        face = -2
    rows.append([h, i, to, face, top])
    # LegacyBlockStateHashes resolves a pre-1.26.50/60/70 state by
    # stripping only the newly-added properties from the default shape.
    added = {k for k in props if k.startswith("minecraft:connection_") or k == "minecraft:corner"}
    if name == "minecraft:redstone_wire":
        added.update(("redstone_east", "redstone_west", "redstone_north", "redstone_south"))
    if name in ("minecraft:powered_repeater", "minecraft:unpowered_repeater"):
        added.add("locked")
    if name == "minecraft:scaffolding":
        added.add("bottom")
    if added and all(props[k] in (b"\0", "none") for k in added):
        legacy = state_hash(name, {k: v for k, v in props.items() if k not in added})
        assert legacy not in by_hash
        rows.append([legacy, i, to, face, top])
    if name == 'minecraft:air':
        print("Air", h, i)
print(len(states), "states,", sum(map(len,pools.values())), "village pools")
(OUT / "pnx_jigsaw.zlib").write_bytes(zlib.compress(
    json.dumps([rows, pools], separators=(",", ":")).encode(), 9))
