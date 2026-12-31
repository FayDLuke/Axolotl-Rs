//! PlayerSkinPacket for protocol 2259. Rebuild the legacy skin just as at login.
use super::{
    auth, peers,
    wire::{Packet, Reader},
    Player, Session,
};
use anyhow::{ensure, Result};
use std::sync::Arc;

fn image<'a>(r: &mut Reader<'a>) -> Result<&'a [u8]> {
    let w = u32::from_le_bytes(r.take(4)?.try_into()?);
    let h = u32::from_le_bytes(r.take(4)?.try_into()?);
    let pixels = r.bytes()?;
    ensure!(
        w.checked_mul(h).and_then(|v| v.checked_mul(4)) == Some(pixels.len() as u32),
        "invalid skin dimensions"
    );
    Ok(pixels)
}

impl Session<'_> {
    pub(super) fn change_skin(&mut self, r: &mut Reader<'_>) -> Result<()> {
        r.take(16)?; // UUID comes from the session
        let id = r.string()?;
        let patch = r.bytes()?;
        let pixels = image(r)?;
        let animations = r.uint()?;
        ensure!(animations <= 256, "too many skin animations");
        for _ in 0..animations {
            image(r)?;
            r.uint()?;
            r.float()?;
            r.uint()?;
        }
        let cape = image(r)?;
        let geometry = r.bytes()?;
        r.bytes()?; // engine version
        r.bytes()?; // animation data
        r.bytes()?; // cape ID
        let full_id = r.string()?;
        ensure!(full_id.len() <= 32767, "oversized full skin ID");
        r.take(5)?; // arm size and colour
        let pieces = r.uint()?;
        ensure!(pieces <= 1024, "too many persona pieces");
        for _ in 0..pieces {
            r.bytes()?;
            r.take(20)?; // piece type and pack UUID
            r.flag()?;
            r.bytes()?;
        }
        let tints = r.uint()?;
        ensure!(tints <= 1024, "too many persona tints");
        for _ in 0..tints {
            r.bytes()?;
            r.take(16)?; // four ARGB colours
        }
        r.flag()?; // premium
        let persona = r.flag()?;
        let persona_cape = r.flag()?;
        r.flag()?; // primary
        r.flag()?; // override
        for _ in 0..4 {
            r.bytes()?; // client trust, profile hash, new and old names
        }
        r.end()?;
        // A client may resend its skin after receiving the server's conversion.
        if self.last_skin_id.as_deref() == Some(full_id) {
            return Ok(());
        }
        let skin = if persona {
            auth::persona_skin()?
        } else {
            ensure!(!patch.is_empty(), "missing skin resource patch");
            auth::encode_skin(
                id,
                pixels,
                patch,
                if persona_cape { &[] } else { cape },
                geometry,
            )?
        };
        let player = self.player.as_ref().unwrap();
        let updated = Arc::new(Player {
            name: player.name.clone(),
            uuid: player.uuid,
            xuid: player.xuid.clone(),
            skin,
        });
        let mut players = self.game.players.lock().unwrap();
        let slot = players.get_mut(&player.uuid).unwrap();
        slot.player = updated.clone();
        slot.skin_revision = slot.skin_revision.wrapping_add(1);
        self.player = Some(updated);
        self.last_skin_id = Some(full_id.to_owned());
        Ok(())
    }
}

pub(super) fn update(player: &Player) -> Packet {
    let mut p = Packet::new(0x5d);
    peers::uuid(&mut p, player.uuid);
    p.raw(&player.skin);
    p.raw(&[0; 2]); // empty new and old names
    p
}
