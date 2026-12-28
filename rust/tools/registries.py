"""Regenerate protocol 2259 metadata from the BedrockData checkout pinned by composer.lock.

Run python3 rust/tools/registries.py /path/to/BedrockData. No Python at runtime.
Source https://github.com/axolotl-pm/BedrockData (CC0-1.0, see protocol/2259/LICENSE).
"""
import base64
import io
import json
from pathlib import Path
import struct
import subprocess
import sys
import zlib

SOURCE = Path(sys.argv[1])
OUTPUT = Path(__file__).resolve().parents[1] / "protocol/2259"
REVISION = "f02aa5bd4d07417e04e51f51ab0f21a7b6785263"


def read(name):
    return subprocess.check_output(["git", "-C", SOURCE, "show", f"{REVISION}:{name}"])


def uint(n):
    assert n >= 0
    data = bytearray()
    while n >= 128:
        data.append(n & 127 | 128)
        n >>= 7
    return bytes(data) + bytes([n])


def signed(n):
    return uint(2 * n if n >= 0 else -2 * n - 1)


def blob(raw):
    return uint(len(raw)) + raw


def string(s):
    return blob(s.encode())


class Nbt(io.BytesIO):
    """Convert little endian item NBT to network NBT, or read network compounds."""

    def __init__(self, raw, network=False):
        super().__init__(raw)
        self.network = network

    def take(self, n):
        result = self.read(n)
        assert len(result) == n
        return result

    def number(self, width=4):
        if not self.network:
            return int.from_bytes(self.take(width), "little", signed=width != 2)
        value = 0
        for i in range(10):
            b = self.take(1)[0]
            value |= (b & 127) << (7 * i)
            if b < 128:
                return value if width == 2 else (value >> 1) ^ -(value & 1)
        raise ValueError("invalid NBT number")

    def text(self):
        return self.take(self.number(2))

    def compound(self):
        while (tag := self.take(1)[0]):
            yield tag, self.text(), self.payload(tag)

    def payload(self, tag):
        if tag in (1, 2, 5, 6):
            return self.take({1: 1, 2: 2, 5: 4, 6: 8}[tag])
        if tag in (3, 4):
            return signed(self.number(4 if tag == 3 else 8))
        if tag == 8:
            return blob(self.text())
        if tag == 10:
            return b"".join(bytes([t]) + blob(k) + v for t, k, v in self.compound()) + b"\0"
        if tag in (7, 9, 11, 12):
            sub = self.take(1) if tag == 9 else b""
            kind = sub[0] if sub else {7: 1, 11: 3, 12: 4}[tag]
            count = self.number()
            return sub + signed(count) + b"".join(self.payload(kind) for _ in range(count))
        raise ValueError(tag)

    def root(self):
        assert self.take(1) == b"\x0a" and not self.text()
        return {name: value for _, name, value in self.compound()}


def palette():
    nbt = Nbt(read("data_driven_blocks.nbt"), True)
    assert nbt.take(3) == b"\x0a\x00\x09" and nbt.text() == b"blockPalette"
    assert nbt.take(1) == b"\x0a"
    size = nbt.number()
    result = bytearray(uint(size))
    for _ in range(size):
        fields = {name: value for _, name, value in nbt.compound()}
        result += fields[b"name"] + b"\x0a\0" + fields[b"states"]
    assert nbt.read() == b"\0"
    return result


def runtime_ids():
    data = read("canonical_block_states.nbt")
    nbt = Nbt(data, True)
    wanted = ["air", "bedrock", "dirt", "grass_block"]
    found = {}
    i = 0
    while nbt.tell() < len(data):
        fields = nbt.root()
        name = Nbt(fields[b"name"], True).text().decode().removeprefix("minecraft:")
        if name in wanted and name not in found:
            found[name] = i
        i += 1
    return "".join(f"pub const {s.upper()}: i32 = {found[s]};\n" for s in wanted)


def items():
    model = json.loads(read("required_item_list.json"))
    result = bytearray(uint(len(model)))
    for name, item in model.items():
        result += string(name) + struct.pack("<h?", item["runtime_id"], item["component_based"])
        result += signed(item["version"])
        if "component_nbt" in item:
            nbt = Nbt(base64.b64decode(item["component_nbt"]))
            assert nbt.take(1) == b"\x0a" and not nbt.text()
            result += b"\x0a\0" + nbt.payload(10)
            assert not nbt.read()
        else:
            result += b"\x0a\0\0"
    return result


def biomes():
    model = json.loads(read("biome_definitions.json"))
    strings = {}

    def index(key):
        return strings.setdefault(key, len(strings))

    result = bytearray(uint(len(model)))
    for name, b in model.items():
        color = b["mapWaterColour"]
        result += struct.pack("<HHfffff", index(name), b["id"], b["temperature"],
                              b["downfall"], b["foliageSnow"], b["depth"], b["scale"])
        result += bytes(color[c] for c in "bgra")
        result += bytes([b["rain"], bool(b["tags"])])
        if b["tags"]:
            result += uint(len(b["tags"]))
            for tag in b["tags"]:
                result += struct.pack("<H", index(tag))
        result += b"\0"
    return result + uint(len(strings)) + b"".join(map(string, strings))


def shapes():
    model = json.loads(read("voxel_shapes.json"))
    result = bytearray(uint(len(model["shapes"])))
    for shape in model["shapes"]:
        cells = shape["cells"]
        result += bytes(cells[c + "Size"] for c in "xyz") + blob(bytes(cells["storage"]))
        for axis in "xyz":
            values = shape[axis]
            result += uint(len(values)) + struct.pack(f"<{len(values)}f", *values)
    result += uint(len(model["nameMap"]))
    for name, identifier in model["nameMap"].items():
        result += string(name) + struct.pack("<H", identifier)
    return result + b"\0\0"


def batch(*packets):
    data = b"".join(blob(uint(pid) + payload) for pid, payload in packets)
    encoder = zlib.compressobj(level=9, wbits=-15)
    return b"\0" + encoder.compress(data) + encoder.flush()


(OUTPUT / "ids.rs").write_text(runtime_ids())
(OUTPUT / "blocks.bin").write_bytes(palette())
(OUTPUT / "before.batch").write_bytes(batch(
    (0x139, read("jigsaw_structures_data.nbt")), (0x151, shapes())))
(OUTPUT / "after.batch").write_bytes(batch(
    (0xa2, items()), (0x77, read("entity_identifiers.nbt")), (0x7a, biomes())))
