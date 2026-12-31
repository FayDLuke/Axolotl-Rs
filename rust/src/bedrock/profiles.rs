//! Gzipped big-endian player records. Only rewrite data created by this server.
use super::{inventory::SavedStack, world, Game, Inventory, Player, Pose, Slot};
use crate::config::{GameMode, Settings};
use anyhow::{ensure, Context, Result};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Deserialize, Clone, Copy)]
#[serde(default, rename_all = "kebab-case")]
pub struct Options {
    pub save_player_data: bool,
    pub verify_xuid: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            save_player_data: true,
            verify_xuid: true,
        }
    }
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct Data {
    #[serde(rename = "AxolotlRsVersion")]
    version: i32,
    #[serde(rename = "LastKnownXUID")]
    xuid: String,
    #[serde(rename = "firstPlayed")]
    first: i64,
    #[serde(rename = "lastPlayed")]
    last: i64,
    #[serde(rename = "playerGameType")]
    mode: i32,
    level: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    spawn_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    spawn_x: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    spawn_y: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    spawn_z: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    death_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    death_position_x: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    death_position_y: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    death_position_z: Option<i32>,
    pos: [f64; 3],
    motion: [f64; 3],
    rotation: [f32; 2],
    health: f32,
    #[serde(default)]
    fire: i16,
    #[serde(default)]
    absorption: f32,
    #[serde(default = "default_food", rename = "foodLevel")]
    food: i32,
    #[serde(default = "default_saturation", rename = "foodSaturationLevel")]
    saturation: f32,
    #[serde(default, rename = "foodExhaustionLevel")]
    exhaustion: f32,
    #[serde(default, rename = "foodTickTimer")]
    food_timer: i32,
    #[serde(default)]
    active_effects: Vec<super::effects::Effect>,
    #[serde(default)]
    xp_level: i32,
    #[serde(default, rename = "XpP")]
    xp_progress: f32,
    #[serde(default)]
    xp_total: i32,
    selected_inventory_slot: i32,
    inventory: Vec<SavedStack>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ender_chest_inventory: Vec<SavedStack>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    off_hand_item: Option<SavedStack>,
}
fn default_food() -> i32 {
    20
}
fn default_saturation() -> f32 {
    20.
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
const LIMIT: u64 = 1024 * 1024;
fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    let file = match File::open(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        f => f?,
    };
    let mut raw = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut raw)?;
    ensure!(raw.len() <= LIMIT as usize, "oversized player data");
    Ok(Some(raw))
}
fn decode(bytes: &[u8], xuid: &str, verify: bool) -> Result<Data> {
    let mut raw = Vec::new();
    GzDecoder::new(bytes)
        .take(LIMIT + 1)
        .read_to_end(&mut raw)?;
    ensure!(raw.len() <= LIMIT as usize, "oversized player data");
    let data: Data = fastnbt::from_bytes(&raw).context("invalid or unsupported player file")?;
    ensure!(data.version == 1, "unknown player data version");
    ensure!(!verify || xuid == data.xuid, "XUID does not match");
    Ok(data)
}
impl Data {
    fn spawn(&self, world: &str) -> Result<Option<super::Pos>> {
        match (&self.spawn_level, self.spawn_x, self.spawn_y, self.spawn_z) {
            (None, None, None, None) => Ok(None),
            (Some(level), Some(x), Some(y), Some(z)) if world::valid_spawn([x, y, z]) => {
                Ok((level == world).then_some([x, y, z]))
            }
            _ => anyhow::bail!("invalid saved spawn"),
        }
    }
    fn last_death(&self) -> Result<Option<(String, super::Pos)>> {
        match (
            &self.death_level,
            self.death_position_x,
            self.death_position_y,
            self.death_position_z,
        ) {
            (None, None, None, None) => Ok(None),
            // A void death may be below the build limit. Use the bounds
            // of Pose::read, converting eye height to the feet block.
            (Some(level), Some(x), Some(y), Some(z))
                if !level.is_empty()
                    && x.unsigned_abs() <= 30_000_000
                    && z.unsigned_abs() <= 30_000_000
                    && (-4098..=4094).contains(&y) =>
            {
                Ok(Some((level.clone(), [x, y, z])))
            }
            _ => anyhow::bail!("invalid saved death position"),
        }
    }

    fn pose(&self, world: &str) -> Result<Option<Pose>> {
        if self.level != world {
            return Ok(None);
        }
        let [x, y, z] = self.pos.map(|v| v as f32);
        let y = y + world::EYE_HEIGHT;
        let [yaw, pitch] = self.rotation;
        ensure!(
            x.abs() <= 30_000_000.0
                && z.abs() <= 30_000_000.0
                && y.abs() <= 4096.0
                && pitch.is_finite()
                && yaw.is_finite(),
            "invalid saved pose"
        );
        Ok(Some(Pose {
            position: [x, y, z],
            rotation: [pitch, yaw, yaw],
        }))
    }
}

pub(super) struct Store {
    dir: PathBuf,
    verify: bool,
    // Serialize snapshots with logout. Never hold the player list lock during disk I/O.
    writes: Mutex<()>,
}
pub(super) struct Profile {
    path: PathBuf,
    first: i64,
    pub mode: Option<GameMode>,
    pub spawn: Option<super::Pos>,
    pub dead: bool,
    last_death: Option<(String, super::Pos)>,
    pub xp: super::Experience,
    pub vitals: super::Vitals,
    pub effects: super::Effects,
    revision: Mutex<Option<[u8; 32]>>,
}
impl Store {
    pub fn open(dir: &Path, opts: Options) -> Result<Option<Self>> {
        if !opts.save_player_data {
            return Ok(None);
        }
        fs::create_dir_all(dir)?;
        Ok(Some(Self {
            dir: dir.into(),
            verify: opts.verify_xuid,
            writes: Mutex::new(()),
        }))
    }
    pub fn load(&self, player: &Player, world: &str) -> Result<(Profile, Option<Pose>, Inventory)> {
        let path = self
            .dir
            .join(format!("{}.dat", player.name.to_ascii_lowercase()));
        let mut profile = Profile {
            path,
            first: now(),
            mode: None,
            spawn: None,
            dead: false,
            last_death: None,
            xp: Default::default(),
            vitals: Default::default(),
            effects: Default::default(),
            revision: Mutex::new(None),
        };
        let Some(raw) = read(&profile.path)? else {
            return Ok((profile, None, Inventory::default()));
        };
        let data = decode(&raw, &player.xuid, self.verify)?;
        let pose = data.pose(world)?;
        profile.spawn = data.spawn(world)?;
        profile.last_death = data.last_death()?;
        profile.vitals = super::Vitals {
            health: data.health,
            fire_ticks: data.fire,
            absorption: data.absorption,
            food_level: data.food,
            food_saturation_level: data.saturation,
            food_exhaustion_level: data.exhaustion,
            food_tick_timer: data.food_timer,
            ..Default::default()
        };
        ensure!(profile.vitals.valid(), "invalid player vitals");
        profile.effects = super::Effects::load(data.active_effects)?;
        profile.dead = data.health <= 0.0;
        profile.xp = super::Experience {
            level: data.xp_level,
            progress: data.xp_progress,
            lifetime: data.xp_total,
        };
        ensure!(profile.xp.valid(), "invalid experience");
        let mut inventory = Inventory::restore(
            data.selected_inventory_slot,
            data.inventory,
            data.off_hand_item,
        )?;
        inventory.load_ender(data.ender_chest_inventory)?;
        profile.first = data.first;
        profile.mode = GameMode::from_id(data.mode);
        *profile.revision.get_mut().unwrap() = Some(Sha256::digest(&raw).into());
        Ok((profile, pose, inventory))
    }
    pub fn save(&self, game: &Game) -> Result<()> {
        let _guard = self.writes.lock().unwrap();
        let slots: Vec<_> = game
            .players
            .lock()
            .unwrap()
            .values()
            .filter(|s| s.active)
            .cloned()
            .collect();
        let mut result = Ok(());
        for slot in slots {
            if let Err(e) = slot.save(&game.settings) {
                eprintln!("Failed to save {}: {e:#}", slot.player.name);
                result = Err(e);
            }
        }
        result
    }
    pub fn logout(&self, game: &Game, player: &Player) {
        let _guard = self.writes.lock().unwrap();
        let slot = game.players.lock().unwrap().get_mut(&player.uuid).map(|s| {
            let snapshot = s.clone();
            s.active = false;
            snapshot
        });
        if let Some(slot) = slot.filter(|s| s.active) {
            if let Err(e) = slot.save(&game.settings) {
                eprintln!("Failed to save {}: {e:#}", player.name);
            }
        }
        // A new login can reserve the name only after the write completes.
        game.players.lock().unwrap().remove(&player.uuid);
    }
}
impl Slot {
    fn save(&self, settings: &Settings) -> Result<()> {
        let profile = self.profile.as_ref().context("missing player profile")?;
        let [x, y, z] = self.pose.position;
        let [pitch, yaw, _] = self.pose.rotation;
        let (selected_inventory_slot, inventory, off_hand_item) = self.inventory.save()?;
        // Keep the original world tag if another world is active. A new
        // death in this world replaces the previous location.
        let death = self
            .last_death
            .map(|pos| (settings.world.clone(), pos))
            .or_else(|| profile.last_death.clone());
        let data = Data {
            version: 1,
            xuid: self.player.xuid.clone(),
            first: profile.first,
            last: now(),
            mode: match self.mode {
                GameMode::Spectator => 3,
                _ => world::mode(&self.mode),
            },
            level: settings.world.clone(),
            spawn_level: self.spawn.map(|_| settings.world.clone()),
            spawn_x: self.spawn.map(|p| p[0]),
            spawn_y: self.spawn.map(|p| p[1]),
            spawn_z: self.spawn.map(|p| p[2]),
            death_position_x: death.as_ref().map(|(_, pos)| pos[0]),
            death_position_y: death.as_ref().map(|(_, pos)| pos[1]),
            death_position_z: death.as_ref().map(|(_, pos)| pos[2]),
            death_level: death.map(|(level, _)| level),
            pos: [x, y - world::EYE_HEIGHT, z].map(f64::from),
            motion: [0.0; 3],
            rotation: [yaw, pitch],
            xp_level: self.xp.level,
            xp_progress: self.xp.progress,
            xp_total: self.xp.lifetime,
            health: self.vitals.health,
            fire: self.vitals.fire_ticks,
            absorption: self.vitals.absorption,
            food: self.vitals.food_level,
            saturation: self.vitals.food_saturation_level,
            exhaustion: self.vitals.food_exhaustion_level,
            food_timer: self.vitals.food_tick_timer,
            active_effects: self.effects.save(),
            selected_inventory_slot,
            inventory,
            ender_chest_inventory: self.inventory.save_ender()?,
            off_hand_item,
        };
        profile.write(&data)
    }
}
impl Profile {
    pub(super) fn death_in(&self, world: &str) -> Option<super::Pos> {
        self.last_death
            .as_ref()
            .and_then(|(level, pos)| (level == world).then_some(*pos))
    }

    fn write(&self, data: &Data) -> Result<()> {
        let mut revision = self.revision.lock().unwrap();
        let current = read(&self.path)?.map(|raw| Sha256::digest(raw).into());
        ensure!(current == *revision, "player file changed outside server");
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&fastnbt::to_bytes(data)?)?;
        let bytes = encoder.finish()?;
        super::atomic_write(&self.path, &bytes, revision.is_some())?;
        *revision = Some(Sha256::digest(bytes).into());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn guard_xuid_world_and_external_files() -> Result<()> {
        let dir =
            std::env::temp_dir().join(format!("axolotl-profile-{}", getrandom::u64().unwrap()));
        let opts: Options = serde_yaml::from_str("save-player-data: false")?;
        assert!(Store::open(&dir, opts)?.is_none());
        assert!(!dir.exists());
        let mut store = Store::open(&dir, Options::default())?.unwrap();
        let mut player = Player {
            name: "Test 1".into(),
            uuid: Uuid::nil(),
            xuid: "123".into(),
            skin: vec![],
        };
        let (profile, _, _) = store.load(&player, "flat")?;
        let data = Data {
            version: 1,
            xuid: player.xuid.clone(),
            first: 123,
            last: 456,
            mode: 0,
            health: 20.0,
            fire: 0,
            absorption: 0.,
            food: 20,
            saturation: 20.,
            exhaustion: 0.,
            food_timer: 0,
            active_effects: Vec::new(),
            xp_level: 0,
            xp_progress: 0.0,
            xp_total: 0,
            level: "flat".into(),
            spawn_level: None,
            spawn_x: None,
            spawn_y: None,
            spawn_z: None,
            death_level: None,
            death_position_x: None,
            death_position_y: None,
            death_position_z: None,
            pos: [-35.0, 10.0, 2.25],
            rotation: [10.0, 15.0],
            motion: [0.0; 3],
            selected_inventory_slot: 5,
            inventory: vec![],
            ender_chest_inventory: vec![],
            off_hand_item: None,
        };
        profile.write(&data)?;
        let path = dir.join("test 1.dat");
        let bytes = fs::read(&path)?;
        assert_eq!(&bytes[..2], &[0x1f, 0x8b]);
        let mut raw = Vec::new();
        GzDecoder::new(&bytes[..]).read_to_end(&mut raw)?;
        let fields: std::collections::HashMap<String, fastnbt::Value> = fastnbt::from_bytes(&raw)?;
        assert_eq!(fields["firstPlayed"], fastnbt::Value::Long(123));
        assert_eq!(fields["SelectedInventorySlot"], fastnbt::Value::Int(5));
        assert_eq!(
            fields["Pos"],
            fastnbt::Value::List(data.pos.into_iter().map(fastnbt::Value::Double).collect())
        );
        assert_eq!(
            store.load(&player, "flat")?.1.unwrap().block(),
            [-35, 10, 2]
        );
        assert_eq!(store.load(&player, "other")?.1, None);
        assert!(!fields.contains_key("DeathLevel"));
        let mut data = data;
        data.death_level = Some("flat".into());
        data.death_position_x = Some(-10);
        data.death_position_z = Some(0);
        assert!(data.last_death().is_err());
        data.death_position_y = Some(-81);
        profile.write(&data)?;
        let mut raw = Vec::new();
        GzDecoder::new(File::open(&path)?).read_to_end(&mut raw)?;
        let fields: std::collections::HashMap<String, fastnbt::Value> = fastnbt::from_bytes(&raw)?;
        assert_eq!(fields["DeathLevel"], fastnbt::Value::String("flat".into()));
        assert_eq!(fields["DeathPositionX"], fastnbt::Value::Int(-10));
        assert_eq!(fields["DeathPositionY"], fastnbt::Value::Int(-81));
        assert_eq!(fields["DeathPositionZ"], fastnbt::Value::Int(0));
        assert_eq!(
            store.load(&player, "flat")?.0.death_in("flat"),
            Some([-10, -81, 0])
        );
        data.death_position_x = Some(i32::MIN);
        assert!(data.last_death().is_err());
        player.xuid.clear();
        assert!(store.load(&player, "flat").is_err());
        store.verify = false;
        assert_eq!(store.load(&player, "flat")?.0.first, 123);
        fs::write(&path, b"foreign file")?;
        assert!(profile.write(&data).is_err());
        assert!(store.load(&player, "flat").is_err());
        assert_eq!(fs::read(&path)?, b"foreign file");
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
