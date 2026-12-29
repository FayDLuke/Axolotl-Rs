//! ParticleCommand and LevelEventPacket::standardParticle.
use super::{
    inventory::Item,
    teleport::coordinate,
    wire::Packet,
    world::{View, EYE_HEIGHT},
    Game,
};
use tokio::sync::broadcast;

const USAGE: &str = "Usage: /particle <name> <x y z> <dx dy dz> [count] [data]";
const MAX_PARTICLES: usize = 512;

#[derive(Clone, Copy)]
pub(super) struct Particle {
    id: i32,
    position: [f32; 3],
    data: i32,
}

fn color(value: &str) -> Option<i32> {
    let mut fields = value.split('_');
    let mut component = || fields.next()?.parse::<i32>().ok().map(|v| v as u8);
    let (r, g, b) = (component()?, component()?, component()?);
    let a = fields.next().unwrap_or("255").parse::<i32>().ok()? as u8;
    Some(i32::from_be_bytes([a, r, g, b]))
}

fn kind(name: &str, data: Option<&str>) -> Option<(i32, i32)> {
    // Protocol 2259 ParticleIds. ItemBreak uses the item runtime ID in the high word.
    let scale = || data.unwrap_or("0").parse().ok();
    Some(match name {
        "bubble" => (1, 0),
        "crit" => (3, 2),
        "forcefield" => (4, scale()?),
        "smoke" => (5, scale()?),
        "explode" => (6, 0),
        "flame" => (8, 0),
        "lava" => (10, 0),
        "reddust" => (12, data.unwrap_or("1").parse().ok()?),
        "snowballpoof" => (14, 377 << 16),
        "slime" => (14, 391 << 16),
        "itembreak" | "iconcrack" => (14, i32::from(Item::by_name(data?)?.id) << 16),
        "hugeexplosion" => (16, 0),
        "hugeexplosionseed" => (17, 0),
        "mobflame" => (19, 0),
        "heart" => (20, scale()?),
        "terrain" | "blockcrack" => (21, Item::by_name(data?)?.block as i32),
        "townaura" | "spore" => (22, 0),
        "portal" => (23, 0),
        "splash" => (25, 0),
        "wake" | "water" => (27, 0),
        "dripwater" => (28, 0),
        "driplava" => (29, 0),
        "blockdust" => (33, color(data?)?),
        "spell" => (34, -16777216),
        "instantspell" => (36, -16777216),
        "ink" => (37, scale()?),
        "droplet" => (39, 0),
        "angryvillager" => (40, 0),
        "happyvillager" => (41, 0),
        "enchantmenttable" => (42, 0),
        "sonicexplosion" => (85, 0),
        _ => return None,
    })
}
impl Game {
    pub(super) fn particle(
        &self,
        sender: Option<&str>,
        args: &str,
    ) -> Result<String, &'static str> {
        let parts = args.split_whitespace().collect::<Vec<_>>();
        if !(7..=9).contains(&parts.len()) {
            return Err(USAGE);
        }
        let name = parts[0].to_ascii_lowercase();
        let (id, data) =
            kind(&name, parts.get(8).copied()).ok_or("Unknown particle or invalid data")?;
        let count = parts
            .get(7)
            .unwrap_or(&"1")
            .parse::<i32>()
            .map_err(|_| USAGE)?
            .max(1) as usize;
        if count > MAX_PARTICLES {
            return Err("Particle limit is 512 per command");
        }
        let mut origin = [0.; 3];
        if let Some(player) = sender {
            origin = self
                .players
                .lock()
                .unwrap()
                .values()
                .find(|s| s.active && s.player.name.eq_ignore_ascii_case(player))
                .ok_or("Player not found")?
                .pose
                .position;
            origin[1] -= EYE_HEIGHT;
        } else if parts[1..4].iter().any(|s| s.starts_with('~')) {
            return Err("Relative coordinates require a player");
        }
        let mut spread = [0.; 3];
        for axis in 0..3 {
            let (lo, hi) = if axis == 1 {
                (-64., 320.)
            } else {
                (-30_000_000., 30_000_000.)
            };
            origin[axis] = coordinate(parts[1 + axis], origin[axis], lo, hi)?;
            let d = parts[4 + axis].parse::<f32>().map_err(|_| USAGE)?;
            if !d.is_finite() || d.abs() > 30_000_000. {
                return Err(USAGE);
            }
            spread[axis] = d;
        }
        let mut random = vec![0; count * 6];
        getrandom::fill(&mut random).map_err(|_| "Particle randomness unavailable")?;
        for bytes in random.as_chunks::<6>().0 {
            let position = std::array::from_fn(|i| {
                let n = u16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]);
                origin[i] + spread[i] * (f32::from(n) / 32767.5 - 1.)
            });
            let _ = self.particles.send(Particle { id, position, data });
        }
        Ok(format!("Spawned {count} {name} particles"))
    }
}

pub(super) fn receive(rx: &mut broadcast::Receiver<Particle>, view: &View, out: &mut Vec<Packet>) {
    for _ in 0..MAX_PARTICLES {
        let effect = match rx.try_recv() {
            Ok(p) => p,
            Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(_) => break,
        };
        if !view.contains(effect.position.map(|v| v.floor() as i32)) {
            continue;
        }
        let mut p = Packet::new(0x19);
        p.int(0x4000 | effect.id);
        for v in effect.position {
            p.float(v);
        }
        p.int(effect.data);
        out.push(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn particles_match_network_ids_and_argb() {
        assert_eq!(kind("crit", None), Some((3, 2)));
        assert_eq!(
            kind("blockdust", Some("255_32_64")),
            Some((33, 0xffff2040u32 as i32))
        );
        assert_eq!(
            kind("terrain", Some("dirt")),
            Some((21, super::super::world::DIRT))
        );
        assert_eq!(kind("blockdust", Some("1_2")), None);
        assert_eq!(kind("iconcrack", None), None);
    }
}
