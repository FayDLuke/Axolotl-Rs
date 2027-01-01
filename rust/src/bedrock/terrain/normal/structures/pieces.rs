//! Original procedural structures for the Rust server. The same plan runs
//! for every intersecting chunk, clipping each box to its local extent.
//! No template files, block entities or loot tables are loaded here.
use super::super::{
    noise::Random, offset, overworld::WATER, surface::block, Chunk, Coords, Pos, AIR, MIN,
};

pub(super) struct Site<'a> {
    chunk: &'a mut Chunk,
    x: i32,
    y: i32,
    z: i32,
}
impl<'a> Site<'a> {
    pub fn new(chunk: &'a mut Chunk, key: Coords, start: Coords, y: i32) -> Self {
        Self {
            chunk,
            x: (start.0 - key.0) * 16 + 8,
            y,
            z: (start.1 - key.1) * 16 + 8,
        }
    }
    pub fn shift(&mut self, x: i32, z: i32) -> Site<'_> {
        Site {
            chunk: self.chunk,
            x: self.x + x,
            y: self.y,
            z: self.z + z,
        }
    }
    fn fill(&mut self, [x, y, z]: Pos, [a, b, c]: Pos, id: u16) {
        let bottom = (self.y + y).max(MIN);
        let top = (self.y + b).min(319);
        for x in (self.x + x).max(0)..=(self.x + a).min(15) {
            for z in (self.z + z).max(0)..=(self.z + c).min(15) {
                for y in bottom..=top {
                    self.chunk.blocks[offset(x as usize, y, z as usize)] = id;
                }
            }
        }
    }
    fn put(&mut self, x: i32, y: i32, z: i32, id: u16) {
        self.fill([x, y, z], [x, y, z], id);
    }
    fn chest(&mut self, x: i32, y: i32, z: i32, table: &'static str) {
        let (u, h, v) = (self.x + x, self.y + y, self.z + z);
        if (0..16).contains(&u) && (MIN..320).contains(&h) && (0..16).contains(&v) {
            self.put(x, y, z, block("chest"));
            self.chunk
                .loot
                .push((offset(u as usize, h, v as usize), table));
        }
    }
    fn air(&mut self, a: Pos, b: Pos) {
        self.fill(a, b, AIR as u16);
    }
    fn pad(&mut self, w: i32, d: i32, material: u16) {
        for x in (self.x - w).max(0)..=(self.x + w).min(15) {
            for z in (self.z - d).max(0)..=(self.z + d).min(15) {
                let i = (x * 16 + z) as usize;
                let ground = self.chunk.ground[i];
                for h in (ground.min(self.y) - 2).max(MIN + 1)..=self.y {
                    self.chunk.blocks[offset(x as usize, h, z as usize)] = material;
                }
                for h in self.y + 1..=(ground + 17).max(self.y + 5).min(319) {
                    self.chunk.blocks[offset(x as usize, h, z as usize)] = AIR as u16;
                }
                self.chunk.ground[i] = self.y;
            }
        }
    }
    pub fn well(&mut self) {
        let s = block("sandstone");
        let slab = block("sandstone_slab");
        self.pad(2, 2, s);
        self.fill([-2, 1, -2], [2, 1, 2], s);
        self.air([-1, 1, -1], [1, 1, 1]);
        self.fill([-1, 0, 0], [1, 0, 0], *WATER);
        self.fill([0, 0, -1], [0, 0, 1], *WATER);
        for x in [-1, 1] {
            self.put(x * 2, 1, 0, slab);
            self.put(0, 1, x * 2, slab);
            for z in [-1i32, 1] {
                self.fill([x, 1, z], [x, 3, z], s);
            }
        }
        self.fill([-1, 4, -1], [1, 4, 1], slab);
        self.put(0, 4, 0, s);
    }
    pub fn village(&mut self, b: u8, r: &mut Random) {
        let (log, wall, roof) = match b {
            2 => ("cut_sandstone", "smooth_sandstone", "sandstone"),
            35 => ("acacia_log", "acacia_planks", "orange_terracotta"),
            5 | 12 | 30 => ("spruce_log", "spruce_planks", "dark_oak_planks"),
            _ => ("oak_log", "oak_planks", "spruce_planks"),
        };
        let table = match b {
            2 => "DESERT_HOUSE",
            35 => "SAVANNA_HOUSE",
            12 | 30 => "SNOWY_HOUSE",
            5 => "TAIGA_HOUSE",
            _ => "PLAINS_HOUSE",
        };
        let materials = [log, wall, roof].map(block);
        let path = block(if b == 2 { "sandstone" } else { "grass_path" });
        self.pad(2, 24, path);
        self.pad(24, 2, path);
        for side in [-1, 1] {
            for d in [-18, -7, 7, 18] {
                let mut lot = self.shift(d, side * 8);
                if r.bound(5) == 0 {
                    lot.garden(materials[0]);
                } else {
                    let professions = [
                        "ARMORER",
                        "BUTCHER",
                        "CARTOGRAPHER",
                        "FLETCHER",
                        "MASON",
                        "SHEPHERD",
                        "TANNERY",
                        "TEMPLE",
                        "TOOLSMITH",
                        "WEAPONSMITH",
                    ];
                    let workshop = r.bound(2) == 0;
                    let profession = professions[r.bound(professions.len() as i32) as usize];
                    lot.house(
                        materials,
                        side,
                        workshop,
                        if workshop { profession } else { table },
                    );
                }
            }
            for x in [-1, 1] {
                self.shift(x * 7, side * 20)
                    .house(materials, side, false, table);
                self.fill(
                    [x * 3, 1, side * 3],
                    [x * 3, 3, side * 3],
                    block("oak_fence"),
                );
                self.put(x * 3, 4, side * 3, block("lantern"));
            }
        }
        self.well();
    }
    fn house(
        &mut self,
        [log, wall, roof]: [u16; 3],
        side: i32,
        workshop: bool,
        table: &'static str,
    ) {
        let stone = block("cobblestone");
        self.pad(4, 5, stone);
        self.fill([-3, 1, -3], [3, 4, 3], wall);
        self.air([-2, 1, -2], [2, 4, 2]);
        for i in [-3, 3] {
            for j in [-3, 3] {
                self.fill([i, 1, j], [i, 4, j], log);
            }
            self.fill([i, 2, -1], [i, 3, 1], block("glass_pane"));
            self.put(i * 2 / 3, 2, side * 3, block("glass_pane"));
        }
        self.air([0, 1, -side * 3], [0, 2, -side * 3]);
        for h in 0..=4 {
            let w = 4 - h;
            self.fill([-w, h + 4, -4], [w, h + 4, 4], roof);
            if w > 1 {
                self.air([1 - w, h + 4, -2], [w - 1, h + 4, 2]);
            }
        }
        self.put(
            -2,
            1,
            2 * side,
            block(if workshop {
                "furnace"
            } else {
                "crafting_table"
            }),
        );
        self.put(2, 1, 2 * side, block("bookshelf"));
        self.put(2, 2, 2 * side, block("lantern"));
        self.chest(-2, 1, 0, table);
    }
    fn garden(&mut self, log: u16) {
        self.pad(4, 5, log);
        self.fill([-3, 0, -4], [3, 0, 4], block("grass_block"));
        self.fill([0, 0, -4], [0, 0, 4], *WATER);
        for x in [-3, 3] {
            self.fill([x, 1, -4], [x, 1, 4], block("hay_block"));
        }
    }
    pub fn pyramid(&mut self) {
        let s = block("sandstone");
        self.pad(10, 10, s);
        for h in 1..=10 {
            let r = 11 - h;
            self.fill([-r, h, -r], [r, h, r], s);
        }
        self.air([-5, 1, -5], [5, 5, 5]);
        self.air([-1, 1, -10], [1, 3, -5]);
        for i in -3i32..=3 {
            for z in -3i32..=3 {
                if i.abs() + z.abs() == 3 {
                    self.put(i, 0, z, block("orange_terracotta"));
                }
            }
        }
        self.put(0, 0, 0, block("blue_terracotta"));
        for x in [-8, 8] {
            self.fill([x - 2, 1, -10], [x + 2, 9, -6], block("smooth_sandstone"));
            self.fill([x, 2, -10], [x, 7, -10], block("orange_terracotta"));
            self.fill([x - 1, 4, -10], [x + 1, 5, -10], block("orange_terracotta"));
            self.put(x, 5, -10, block("chiseled_sandstone"));
        }
        self.chest(3, 1, 3, "ObjectDesertPyramid.ChestPopulator");
    }
    pub fn igloo(&mut self) {
        let snow = block("snow");
        self.pad(4, 4, snow);
        for x in -4i32..=4 {
            for z in -4i32..=4 {
                for y in 1..=5 {
                    let r = x * x + z * z + (y - 1) * (y - 1);
                    if (10..=18).contains(&r) {
                        self.put(x, y, z, snow);
                    }
                }
            }
        }
        self.air([0, 1, -4], [0, 2, -2]);
        self.put(2, 1, 0, block("furnace"));
        self.put(-2, 1, 0, block("crafting_table"));
        self.put(0, 2, 4, block("packed_ice"));
        self.chest(1, 1, 1, "IglooPopulator.ChestPopulator");
    }
    pub fn hut(&mut self) {
        for x in [-3, 3] {
            for z in [-3, 3] {
                self.fill([x, -7, z], [x, 5, z], block("oak_log"));
            }
        }
        self.fill([-3, 2, -3], [3, 5, 3], block("spruce_planks"));
        self.air([-2, 3, -2], [2, 5, 2]);
        self.air([0, 3, -3], [0, 4, -3]);
        self.fill([-4, 6, -4], [4, 6, 4], block("dark_oak_planks"));
        self.put(2, 3, 2, block("crafting_table"));
        self.chest(-2, 3, 2, "ObjectSwampHut.ChestPopulator");
    }
    pub fn temple(&mut self) {
        let stone = block("mossy_cobblestone");
        self.pad(7, 7, stone);
        self.fill([-6, 1, -6], [6, 5, 6], stone);
        self.fill([-4, 6, -4], [4, 8, 4], block("cobblestone"));
        self.air([-4, 1, -4], [4, 4, 4]);
        self.air([-1, 1, -6], [1, 3, -4]);
        for x in [-5, 5] {
            for z in [-5, 5] {
                self.fill([x, 1, z], [x, 9, z], block("chiseled_stone_bricks"));
            }
        }
        self.chest(2, 1, 2, "ObjectJungleTemple.ChestPopulator");
    }
    pub fn tower(&mut self) {
        let wood = block("dark_oak_planks");
        self.pad(5, 5, block("cobblestone"));
        for x in [-3, 3] {
            for z in [-3, 3] {
                self.fill([x, 1, z], [x, 15, z], block("dark_oak_log"));
            }
        }
        for y in [4, 8, 12, 16] {
            let r = if y < 12 { 3 } else { 5 };
            self.fill([-r, y, -r], [r, y, r], wood);
            if y < 16 {
                self.air([-1, y, -1], [0, y, 0]);
            }
        }
        for y in 0..12 {
            let (x, z) = [
                (-2, -2),
                (-1, -2),
                (0, -2),
                (1, -2),
                (2, -2),
                (2, -1),
                (2, 0),
                (2, 1),
                (2, 2),
                (1, 2),
                (0, 2),
                (-1, 2),
            ][y as usize];
            self.put(x, y + 1, z, wood);
        }
        self.chest(-2, 13, 1, "PillagerOutpostPopulator.ChestPopulator");
    }
    pub fn mansion(&mut self) {
        let wood = block("dark_oak_planks");
        self.pad(16, 13, block("cobblestone"));
        for h in [0, 6, 12] {
            let w = if h == 12 { 9 } else { 15 };
            self.fill([-w, h, -12], [w, h + 6, 12], wood);
            self.air([1 - w, h + 1, -11], [w - 1, h + 5, 11]);
            for x in (-w..=w).step_by(6) {
                self.fill([x, h + 1, -12], [x, h + 5, 12], block("dark_oak_log"));
                self.air([x, h + 1, -1], [x, h + 3, 1]);
                if x < w {
                    for z in [-12, 12] {
                        self.fill([x + 2, h + 2, z], [x + 4, h + 4, z], block("glass_pane"));
                    }
                }
            }
            self.fill(
                [-w - 1, h + 6, -13],
                [w + 1, h + 6, 13],
                block("dark_oak_log"),
            );
            if h < 12 {
                for t in 0..6 {
                    self.air([-1, h + t + 2, 4 + t], [1, h + t + 5, 4 + t]);
                    self.fill([-1, h + t + 1, 4 + t], [1, h + t + 1, 4 + t], wood);
                }
            }
        }
        self.air([-1, 1, -12], [1, 3, -12]);
        self.chest(2, 1, 2, "WoodlandMansionPieces.MansionChestLoot");
    }
    pub fn treasure(&mut self) {
        self.chest(0, 0, 0, "ShipwreckPopulator.TreasureChestPopulator");
    }
    pub fn fossil(&mut self) {
        let bone = block("bone_block");
        self.fill([-6, 0, 0], [6, 0, 0], bone);
        for x in (-5..=5).step_by(2) {
            for z in [-1i32, 1] {
                self.fill([x, 0, z.min(z * 3)], [x, 0, z.max(z * 3)], bone);
                self.fill([x, -3, z * 3], [x, 0, z * 3], bone);
            }
        }
    }
    pub fn portal(&mut self) {
        self.pad(4, 3, block("netherrack"));
        let obs = block("obsidian");
        for x in [-2, 2] {
            self.fill([x, 0, 0], [x, 5, 0], obs);
        }
        self.fill([-2, 0, 0], [2, 0, 0], obs);
        self.fill([-2, 5, 0], [0, 5, 0], obs);
        self.put(-2, 2, 0, block("crying_obsidian"));
        self.put(3, 0, 1, block("magma"));
        self.chest(2, 1, 2, "PopulatorRuinedPortal.ChestPopulator");
    }
    pub fn ruin(&mut self, sea: bool) {
        let stone = if sea {
            block("mossy_stone_bricks")
        } else {
            block("brick_block")
        };
        self.fill([-4, -2, -4], [4, 0, 4], stone);
        for x in [-4, 4] {
            for z in [-4, 4] {
                self.fill([x, 0, z], [x, if x == z { 5 } else { 3 }, z], stone);
            }
        }
        self.fill([-4, 1, -4], [4, 2, -4], stone);
        if sea {
            self.chest(1, 1, 2, "OceanRuinPopulator.SmallChestPopulator");
        } else {
            self.fill([0, 0, 0], [0, 10, 0], block("yellow_terracotta"));
        }
    }
    pub fn ship(&mut self) {
        let wood = block("spruce_planks");
        for z in -9i32..=9 {
            let w = 4 - z.abs() / 3;
            self.fill([-w, -1, z], [w, 0, z], wood);
            for x in [-w, w] {
                self.fill([x, 1, z], [x, if z > 4 { 4 } else { 2 }, z], wood);
            }
        }
        self.fill([-3, 4, 5], [3, 4, 8], wood);
        self.fill([0, 1, 1], [0, 10, 1], block("oak_log"));
        self.fill([-4, 8, 1], [4, 8, 1], block("oak_log"));
        self.chest(0, 1, 6, "ShipwreckPopulator.TreasureChestPopulator");
        self.chest(0, 1, -5, "ShipwreckPopulator.SupplyChestPopulator");
    }
    pub fn monument(&mut self) {
        let p = block("prismarine_bricks");
        for h in 0..=12 {
            let w = 24 - h;
            self.fill([-w, h, -w], [w, h, w], p);
            self.fill([2 - w, h, 2 - w], [w - 2, h, w - 2], *WATER);
        }
        self.fill([-12, 13, -12], [12, 14, 12], block("dark_prismarine"));
        self.fill([-2, 1, -24], [2, 5, -12], *WATER);
        for x in [-10, 10] {
            for z in [-10, 10] {
                self.fill([x - 1, 14, z - 1], [x + 1, 20, z + 1], p);
                self.put(x, 21, z, block("sea_lantern"));
            }
        }
    }
    pub fn mine(&mut self) {
        self.air([-16, 1, -1], [16, 3, 1]);
        self.air([-1, 1, -16], [1, 3, 16]);
        self.fill([-1, 0, -16], [1, 0, 16], block("oak_planks"));
        self.fill([0, 1, -16], [0, 1, 16], block("rail"));
        for z in (-15..=15).step_by(5) {
            for x in [-1, 1] {
                self.fill([x, 1, z], [x, 2, z], block("oak_fence"));
            }
            self.fill([-1, 3, z], [1, 3, z], block("oak_planks"));
        }
        self.chest(1, 1, 2, "MineshaftPieces.ChestPopulator");
    }
    fn gallery(&mut self, wall: u16, accent: u16) {
        self.fill([-17, 0, -2], [17, 5, 2], wall);
        self.air([-16, 1, -1], [16, 4, 1]);
        for x in [-16, 0, 16] {
            self.fill([x - 6, 0, -6], [x + 6, 7, 6], wall);
            self.air([x - 5, 1, -5], [x + 5, 6, 5]);
            for a in [-4, 4] {
                for b in [-4, 4] {
                    self.fill([x + a, 1, b], [x + a, 6, b], accent);
                }
            }
        }
        self.air([-17, 1, -1], [17, 3, 1]);
    }
    pub fn stronghold(&mut self) {
        self.gallery(block("stone_bricks"), block("mossy_stone_bricks"));
        self.fill([-20, 1, 4], [-12, 4, 4], block("bookshelf"));
        for a in [-2, 2] {
            for b in -1..=1 {
                self.put(16 + a, 1, b, block("end_portal_frame"));
                self.put(16 + b, 1, a, block("end_portal_frame"));
            }
        }
        self.chest(-16, 1, 3, "VanillaLootTables.StrongholdLibraryLoot");
        self.chest(0, 1, 1, "VanillaLootTables.StrongholdCrossingLoot");
    }
    pub fn chambers(&mut self) {
        self.gallery(block("tuff_bricks"), block("oxidized_copper"));
        for x in [-16, 0, 16] {
            for z in [-4, 4] {
                self.put(x, 3, z, block("copper_bulb"));
            }
        }
        self.chest(0, 1, 2, "TrialChambersStructure.SupplyChestPopulator");
        self.chest(-16, 1, 2, "TrialChambersStructure.EntranceChestPopulator");
    }
    pub fn city(&mut self) {
        self.gallery(block("deepslate_bricks"), block("sculk"));
        self.air([-9, 1, -10], [9, 14, 10]);
        self.fill([-7, 1, 5], [7, 11, 5], block("reinforced_deepslate"));
        self.air([-5, 3, 5], [5, 9, 5]);
        self.fill([-6, 0, -9], [6, 0, 9], block("sculk"));
    }
}
