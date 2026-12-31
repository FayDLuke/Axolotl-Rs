//! Player::emote and StandardEntityEventBroadcaster::onEmote.
use super::{
    wire::{Packet, Reader},
    Session,
};
use anyhow::{ensure, Result};
use std::sync::Arc;

#[derive(Default, Clone)]
pub(super) struct Emote {
    pub revision: u64,
    pub cooldown: u8,
    id: Arc<str>,
}

impl Emote {
    pub fn packet(&self, actor: u32) -> Packet {
        let mut p = Packet::new(0x8a);
        p.uint(actor);
        p.string(&self.id);
        // Duration, XUID and platform ID are never copied from the sender.
        p.raw(&[0, 0, 0, 3]); // server + mute announcement
        p
    }
}

impl Session<'_> {
    pub(super) fn emote(&self, r: &mut Reader<'_>) -> Result<()> {
        r.ulong()?; // the authenticated slot determines the actor
        let id = r.string()?;
        ensure!(id.len() <= 128, "emote id too long");
        r.uint()?;
        r.string()?;
        r.string()?;
        r.byte()?;
        r.end()?;
        let mut players = self.game.players.lock().unwrap();
        let slot = players
            .get_mut(&self.player.as_ref().unwrap().uuid)
            .unwrap();
        if !slot.dead && slot.emote.cooldown == 0 && !id.is_empty() {
            slot.emote.revision = slot.emote.revision.wrapping_add(1);
            slot.emote.id = Arc::from(id);
            slot.emote.cooldown = 6;
        }
        Ok(())
    }
}
