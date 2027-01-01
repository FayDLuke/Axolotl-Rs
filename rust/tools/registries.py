"""Regenerate protocol 2259 metadata from the BedrockData checkout pinned by composer.lock.

Run python3 rust/tools/registries.py /path/to/BedrockData. No Python at runtime.
Source https://github.com/axolotl-pm/BedrockData (CC0-1.0, see protocol/2259/LICENSE).
"""
import base64
import io
import json
from pathlib import Path
import re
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


def creative(save_ids):
    """Include block items with concrete Axolotl mappings and a known network state."""
    root = OUTPUT.parents[2]
    php = root / "src/data/bedrock/block/convert/VanillaBlockMappings.php"
    constants = root / "generated/data/bedrock/block/BlockTypeNames.php"
    names = dict(re.findall(r'const (\w+) = "([^"]+)"', constants.read_text()))
    mapped = {names[key] for key in re.findall(r'\bIds::(\w+)', php.read_text()) if key in names}
    for log in re.findall(r'\[Blocks::\w+\(\), "(\w+_(?:log|stem|wood|hyphae))"\]', php.read_text()):
        mapped.update(("minecraft:" + log, "minecraft:stripped_" + log))
    # registerColoredMappings uses a suffix instead of individual Ids for wool.
    if 'mapColored(Blocks::WOOL(), "minecraft:", "_wool")' in php.read_text():
        mapped.update(name for name in names.values() if name.endswith("_wool"))
    block_ids = {item: block for block, item in json.loads(read("block_id_to_item_id_map.json")).items()}
    items = json.loads(read("required_item_list.json"))
    equipment = {f"minecraft:{tier}_{tool}" for tier in
                 ("wooden", "golden", "stone", "copper", "iron", "diamond", "netherite")
                 for tool in ("sword", "pickaxe", "axe", "shovel", "hoe")}
    equipment.update(("minecraft:shears", "minecraft:book", "minecraft:enchanted_book", "minecraft:totem_of_undying"))
    armor = {}
    leather = {"leather_cap": "leather_helmet", "leather_tunic": "leather_chestplate",
               "leather_pants": "leather_leggings"}
    source = (root / "src/item/VanillaItemsInputs.php").read_text()
    for label, defense, durability, slot in re.findall(
            r'registerDelayed\("(\w+)".*?new ArmorTypeInfo\((\d+), (\d+), ArmorInventory::SLOT_(\w+)', source):
        name = "minecraft:" + leather.get(label, label)
        equipment.add(name)
        armor[items[name]["runtime_id"]] = [["HEAD", "CHEST", "LEGS", "FEET"].index(slot),
                                            int(defense), int(durability)]
    assert len(armor) == 29
    (OUTPUT / "armor.json").write_text(json.dumps(armor, sort_keys=True) + "\n", encoding="utf8")
    materials = {"minecraft:" + material for material in (
        "stick", "coal", "charcoal", "diamond", "iron_ingot", "copper_ingot", "gold_ingot",
        "gold_nugget", "iron_nugget", "emerald", "netherite_ingot", "leather", "rabbit_hide",
        "string", "paper", "sugar", "wheat", "clay_ball", "brick", "flint", "feather",
        "quartz", "glowstone_dust", "bone", "bone_meal", "blaze_rod", "blaze_powder", "gunpowder")}
    dyes = {name for name in items if name.endswith("_dye")}
    assert len(dyes) == 16
    materials.update(dyes)
    materials.add("minecraft:lead")
    equipment.update(("minecraft:saddle", "minecraft:carrot_on_a_stick", "minecraft:fishing_rod"))
    equipment.update(materials)
    (OUTPUT / "materials.json").write_text(json.dumps(sorted(items[name]["runtime_id"] for name in materials)) + "\n", encoding="utf8")
    equipment.update(("minecraft:bowl", "minecraft:glass_bottle", "minecraft:bucket", "minecraft:milk_bucket"))
    equipment.add("minecraft:potion")
    food_names = {"clownfish": "tropical_fish", "raw_fish": "cod", "cooked_fish": "cooked_cod",
                  "melon": "melon_slice", "steak": "cooked_beef"}
    foods = {}
    for file in sorted((root / "src/item").glob("*.php")):
        text = file.read_text()
        if "extends Food{" not in text or file.stem == "SuspiciousStew":
            continue
        label = re.sub(r"(?<!^)(?=[A-Z])", "_", file.stem).lower()
        name = "minecraft:" + food_names.get(label, label.removeprefix("raw_"))
        nutrition = re.search(r"getFoodRestore\(\).*?return (\d+);", text, re.S)
        saturation = re.search(r"getSaturationRestore\(\).*?return ([0-9.]+);", text, re.S)
        limit = re.search(r"getMaxStackSize\(\).*?return (\d+);", text, re.S)
        equipment.add(name)
        foods[items[name]["runtime_id"]] = [int(nutrition[1]), float(saturation[1]),
                                            int(limit[1]) if limit else 64]
    equipment.add("minecraft:enchanted_golden_apple")
    foods[items["minecraft:enchanted_golden_apple"]["runtime_id"]] = foods[items["minecraft:golden_apple"]["runtime_id"]]
    print(f"Food items: {len(foods)}")
    (OUTPUT / "food.json").write_text(json.dumps(foods, sort_keys=True) + "\n", encoding="utf8")
    ids = {name: items[name]["runtime_id"] for name in sorted(equipment)}
    (OUTPUT / "equipment.json").write_text(json.dumps(ids, indent=2) + "\n", encoding="utf8")
    states = {}
    blocks = set(block_ids.values())
    data = read("canonical_block_states.nbt")
    nbt = Nbt(data, True)
    index = 0
    while nbt.tell() < len(data):
        fields = nbt.root()
        name = Nbt(fields[b"name"], True).text().decode()
        if name in blocks:
            props = Nbt(fields[b"states"], True).compound()
            states[(name, tuple(sorted(props)))] = index
        index += 1

    def lookup(entry):
        if isinstance(entry, str):
            entry = {"name": entry}
        name = entry["name"]
        if name not in items:
            return None
        item_id = items[name]["runtime_id"]
        meta = entry.get("meta", 0)
        extra = base64.b64decode(entry.get("nbt", ""))
        if name not in block_ids:
            return item_id, 0, name, meta, extra
        props = ()
        if "block_states" in entry:
            tag = Nbt(base64.b64decode(entry["block_states"]))
            assert tag.take(1) == b"\x0a" and not tag.text()
            props = tuple(sorted(tag.compound()))
        block_id = states.get((block_ids[name], props))
        # Some runtime items have a block counterpart but no placeable state.
        assert block_id is not None or not props, name
        return item_id, block_id or 0, name, meta, extra

    def stack(pair, icon=None):
        if not pair:
            return bytes(6)
        item_id, block_id, name, meta, nbt = pair
        extra = b"\xff\xff\x01" + nbt + bytes(8) if nbt else bytes(10)
        if icon is not None:
            key = b"___GroupBugWorkaround___"
            tag = b"\x03" + struct.pack("<H", len(key)) + key + struct.pack("<i", icon)
            extra = b"\xff\xff\x01\x0a\0\0" + tag + bytes(9)
        if name == "minecraft:shield":
            extra += bytes(8)  # ItemStackExtraDataShield::blockingTick
        return signed(item_id) + b"\x01\0" + uint(meta) + signed(block_id) + blob(extra)

    groups = []
    entries = []
    for category, label in enumerate(("construction", "nature", "equipment", "items"), 1):
        anonymous = False
        for group in json.loads(read(f"creative/{label}.json")):
            supported = list(filter(None, map(lookup, group["items"])))
            if not supported:
                continue
            icon = lookup(group["group_icon"]) if group.get("group_icon") else None
            if icon or not anonymous:
                name = group["group_name"] if icon else ""
                groups.append(bytes([category]) + string(name) + stack(icon, len(groups)))
            anonymous = not icon
            for pair in supported:
                if pair[1]:
                    save_ids[pair[1]] = pair[2]
                entries.append(uint(len(entries)) + stack(pair) + uint(len(groups) - 1))
    # Keep existing network recipe IDs stable, append newly supported recipes.
    recipe_blocks = {n for n in save_ids.values() if block_ids[n] in mapped}
    sizes = json.loads((OUTPUT / "pnx_stacks.json").read_text())
    def limit(name):
        if name.endswith("_shulker_box"):
            return sizes["minecraft:undyed_shulker_box"]
        if name == "minecraft:bed":
            return 1
        return sizes.get(name, 64)

    recipes(recipe_blocks | equipment, lookup, save_ids, items, limit)
    vanilla = {k: [v["runtime_id"], limit(k)] for k, v in items.items()}
    (OUTPUT / "vanilla.json").write_text("{\n" + ",\n".join(
        f"  {json.dumps(k)}: {json.dumps(v)}" for k, v in sorted(vanilla.items())) + "\n}\n")
    print(f"Creative inventory: {len(entries)} items across {len(groups)} groups")
    return uint(len(groups)) + b"".join(groups) + uint(len(entries)) + b"".join(entries)


def recipes(supported, lookup, save_ids, items, limit):
    """Personal grid and workbench recipes with a single concrete output."""
    found, extra, cutter = [], [], []
    item_tags = json.loads(read("item_tags.json"))
    # The current crafting transaction supports one output and no residue.
    excluded = {"minecraft:" + key for key in (
        "air", "unknown", "water_bucket", "milk_bucket", "lava_bucket", "honey_bottle",
        "potion", "splash_potion", "lingering_potion", "suspicious_stew", "firework_rocket",
        "firework_star", "written_book", "filled_map", "shield", "banner", "bed")}
    tags = {"minecraft:planks", "minecraft:coals", "minecraft:stone_tool_materials"}
    for kind in ("shaped", "shapeless"):
        for recipe in json.loads(read(f"recipes/{kind}_crafting.json")):
            if recipe["block"] not in ("crafting_table", "stonecutter") or len(recipe["output"]) != 1:
                continue
            result = recipe["output"][0]
            if isinstance(result, str):
                result = {"name": result}
            if "meta" in result or "nbt" in result:
                continue
            output = lookup(result)
            if (not output or output[2] in excluded or result.get("count", 1) > limit(output[2])
                    or (output[1] and save_ids.get(output[1]) != output[2])):
                continue
            old = output[2] in supported
            if not output[1] and output[2] in save_ids.values():
                continue
            width = 0
            inputs = recipe["input"]
            if kind == "shaped":
                shape = recipe["shape"]
                width = len(shape[0])
                if len(shape) > 3 or width > 3:
                    continue
                inputs = [inputs[k] if k != " " else None for k in "".join(shape)]
            if not 1 <= len(inputs) <= 9:
                continue
            names = []
            for entry in inputs:
                if entry is None:
                    names.append("")
                    continue
                if isinstance(entry, str):
                    entry = {"name":entry}
                if entry.get("tag") in item_tags and not set(item_tags[entry["tag"]]) & excluded:
                    old &= entry["tag"] in tags
                    names.append("#" + entry["tag"])
                elif (entry.get("name") in items and entry["name"] not in excluded
                      and entry.get("meta", 32767) in (0, 32767)
                      and not (entry.keys() - {"name", "meta", "block_states"})):
                    # Only collapse a block-state descriptor when it names the
                    # unique item state already available from this catalog.
                    if "block_states" in entry:
                        state = lookup(entry)
                        if not state or save_ids.get(state[1]) != entry["name"]:
                            break
                    old &= entry["name"] in supported and "block_states" not in entry
                    names.append(entry["name"])
                else:
                    break
            else:
                if any(names):
                    target = cutter if recipe["block"] == "stonecutter" else (found if old else extra)
                    target.append([width, names, output[2], output[1], result.get("count",1)])
    found.extend(extra)
    upgrades = []
    for recipe in json.loads(read("recipes/smithing.json")):
        names = [recipe[k]["name"] for k in ("input", "addition", "template")]
        assert all(name in items for name in names + [recipe["output"]])
        upgrades.append([0, names, recipe["output"], 0, 1])
    for name, group in (("stonecutter", cutter), ("smithing", upgrades)):
        print(f"{name} recipes: {len(group)}")
        (OUTPUT / f"{name}.json").write_text("[\n" + ",\n".join(map(json.dumps, group)) + "\n]\n")

    used = {name[1:] for _, inputs, *_ in found for name in inputs if name.startswith("#")}
    (OUTPUT / "recipe_tags.json").write_text(json.dumps(
        {k: item_tags[k] for k in sorted(used)}, indent=2) + "\n")
    print(f"Crafting recipes: {len(found)}")
    (OUTPUT / "recipes.json").write_text("[\n" + ",\n".join(map(json.dumps,found)) + "\n]\n",encoding="utf8")


def persisted_states(save_ids):
    """BlockStateData::toNbt, using the upstream disk schema and LE NBT."""
    def text(raw):
        return struct.pack(endian + "H", len(raw)) + raw

    def entry(tag, name, data):
        return bytes([tag]) + text(name) + data

    def state(tag, key, value):
        if tag == 3:
            value = struct.pack(endian + "i", Nbt(value, True).number())
        elif tag == 8:
            value = text(Nbt(value, True).text())
        else:
            assert tag == 1
        return entry(tag, key, value)

    data = read("canonical_block_states.nbt")
    nbt = Nbt(data, True)
    result = bytearray()
    items = bytearray()
    index = -1
    variants = {}
    imported = bytearray()
    properties = json.loads(read("block_properties_table.json"))
    resistance = bytearray()
    # Store canonical runtime IDs for interactions. Do not add alternate
    # in-world states to the Creative item palette or player profiles.
    interactive = set("""wheat carrots potatoes beetroot sweet_berry_bush nether_wart
        melon_stem pumpkin_stem cocoa torchflower_crop cake composter farmland water lava
        powder_snow cauldron snow_layer pumpkin carved_pumpkin campfire soul_campfire
        lever candle fence_gate trapdoor wooden_door respawn_anchor sea_pickle
        furnace lit_furnace blast_furnace lit_blast_furnace smoker lit_smoker
        chest trapped_chest ender_chest stonecutter_block grindstone
        brewing_stand barrel hopper dispenser dropper redstone_wire redstone_block
        redstone_lamp lit_redstone_lamp unlit_redstone_torch powered_repeater unpowered_repeater
        tnt fire sand red_sand gravel anvil chipped_anvil damaged_anvil dragon_egg
        observer piston sticky_piston piston_arm_collision sticky_piston_arm_collision
        powered_comparator unpowered_comparator daylight_detector daylight_detector_inverted
        redstone_ore lit_redstone_ore deepslate_redstone_ore lit_deepslate_redstone_ore
        bamboo_block stripped_bamboo_block crimson_stem warped_stem stripped_crimson_stem
        stripped_warped_stem bone_block hay_block quartz_pillar basalt polished_basalt
        torch soul_torch redstone_torch copper_torch ladder vine sponge wet_sponge
        reeds cactus cave_vines cave_vines_head_with_berries""".split())
    while nbt.tell() < len(data):
        fields = nbt.root()
        index += 1
        name = Nbt(fields[b"name"], True).text()
        key = name.decode().removeprefix("minecraft:")
        # The property table uses Bedrock blast resistance (stone = 6).
        strength = properties.get(name.decode(), {}).get("blastResistance", 3600000)
        resistance.extend(struct.pack("<f", strength))
        active = key in interactive or key.endswith(("_log", "_wood", "_hyphae", "_slab", "_stairs",
                "_fence_gate", "_trapdoor", "_door", "_candle", "_button", "_candle_cake",
                "_pressure_plate", "_concrete_powder", "copper_bulb", "copper_chest"))
        # PNX terrain can contain non-creative states such as leaf decay flags,
        # waterlogged vegetation and oriented decorations. Keep those separate
        # from the set accepted by the normal player-edit database.
        editable = active or index in save_ids or key in {"air", "bedrock", "dirt", "grass_block"}
        props = list(Nbt(fields[b"states"], True).compound())
        if active:
            values = {k.decode(): (Nbt(v, True).text().decode() if t == 8 else
                      str(Nbt(v, True).number() if t == 3 else v[0])) for t, k, v in props}
            variants[index] = (key, values)
        # Chunk palettes use little-endian NBT. Player .dat files use big endian.
        for endian in ("<", ">"):
            # Preserve the existing player inventory codec. Its item compounds
            # have an empty states map, while chunk palettes carry properties.
            states = b"".join(state(*prop) for prop in props if endian == "<") + b"\0"
            block = (entry(8, b"name", text(name))
                     + entry(3, b"version", struct.pack(endian + "i", 0x01153c21))
                     + entry(10, b"states", states)
                     + entry(4, b"PMMPDataVersion", struct.pack(endian + "q", 1)) + b"\0")
            if endian == "<":
                target = result if editable else imported
                target += uint(index) + blob(b"\x0a\0\0" + block)
            elif index in save_ids:
                items += (entry(3, b"Id", struct.pack(">i", index))
                          + entry(8, b"Name", text(save_ids[index].encode()))
                          + entry(10, b"Block", block) + b"\0")
    root = b"\x0a\0\0" + entry(9, b"Items", b"\x0a" + struct.pack(">i", len(save_ids)) + items) + b"\0"
    (OUTPUT / "item_states.zlib").write_bytes(zlib.compress(root, 9))
    (OUTPUT / "resistance.zlib").write_bytes(zlib.compress(resistance, 9))
    (OUTPUT / "pnx_states.zlib").write_bytes(zlib.compress(imported, 9))
    (OUTPUT / "variants.zlib").write_bytes(zlib.compress(json.dumps(variants).encode(), 9))
    return zlib.compress(result, 9)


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
save_ids = {}
(OUTPUT / "creative.bin").write_bytes(creative(save_ids))
(OUTPUT / "states.zlib").write_bytes(persisted_states(save_ids))

brewing = []
for recipe in json.loads(read("recipes/potion_type.json")):
    assert recipe["input"]["name"] == recipe["output"]["name"]
    if recipe["input"]["name"] == "minecraft:potion":
        brewing.append([recipe["ingredient"]["name"].removeprefix("minecraft:"),
                        recipe["input"].get("meta", 0), recipe["output"].get("meta", 0)])
(OUTPUT / "brewing.json").write_text(json.dumps(brewing) + "\n")
flammable = {name.removeprefix("minecraft:"): data["flammability"]
             for name, data in json.loads(read("block_properties_table.json")).items()
             if data["flammability"]}
(OUTPUT / "flammable.json").write_text(json.dumps(flammable, sort_keys=True) + "\n")
